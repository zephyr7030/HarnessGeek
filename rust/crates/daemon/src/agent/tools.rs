//! Tool definitions as the model sees them, and their calls (architecture.md §4.4).
//!
//! Tools are projected from the daemon's input schemas as `{action, input}`, or as the input
//! itself for a tool with one action. The fields the agent fixes are hidden.

use crate::agent::provider::{ToolCall, ToolSpec};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::tools::schema as tool_schema;
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, path::Path, time::Duration};

/// Fields the agent fixes: root identity, task mode, and the internal screen lease.
#[cfg(any(unix, test))]
mod execution;
#[cfg(any(unix, test))]
pub(crate) use execution::BackendTools;

/// The root deadline, the agent's default for commands (architecture.md §4.4).
const COMMAND_TIMEOUT_MS: u64 = 3_600_000;

const HIDDEN_FIELDS: [&str; 3] = ["run_as", "as_task", "lease_id"];
pub const TEXT_LIMIT_BYTES: usize = 65_536;

const DESCRIBE: &str = "describe";

/// The answer to `describe` on a tool described on demand: each action's input schema as the
/// tool checks it, or only `only`'s.
#[cfg(any(unix, test))]
fn describe(tool: &str, actions: &[&str], only: Option<&str>) -> Result<Value, String> {
    let schema = tool_schema::backend_tool(tool).ok_or_else(|| format!("unknown tool {tool:?}"))?;
    let mut inputs = Map::new();
    for action in actions.iter().filter(|action| only.is_none_or(|only| only == **action)) {
        let projected = project(tool, &[action], schema).map_err(|error| error.reason.to_owned())?;
        // A plain object input is the projection itself; a union stays under `input`.
        let input = match projected.pointer("/properties/input") {
            Some(input) if projected.pointer("/properties/action").is_some() => {
                let mut input = input.clone();
                if let Some(definitions) = projected.get("$defs") {
                    input["$defs"] = definitions.clone();
                }
                input
            }
            _ => projected,
        };
        inputs.insert((*action).to_owned(), input);
    }
    if inputs.is_empty() {
        return Err(format!("{tool} has no action {only:?}; use one of {actions:?}"));
    }
    Ok(json!({
        "call_as": {"action": "ACTION", "input": "an object matching the schema below"},
        "inputs": inputs,
    }))
}

/// Every tool definition the model may receive, in schema order.
pub fn tool_specs() -> Result<Vec<ToolSpec>, ToolError> {
    let mut specs = Vec::new();
    for tool in tool_schema::model_tools() {
        let name = &tool.name;
        let schema = tool_schema::backend_tool(name)
            .or_else(|| tool_schema::agent_tool(name))
            .ok_or_else(|| ToolError::new(ErrorCode::InternalError, "a model tool schema is missing"))?;
        let mut actions: Vec<_> = tool_schema::actions(schema).collect();
        let input_schema = if tool.describe_on_demand {
            actions.push(DESCRIBE);
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": actions},
                    "input": {"type": "object", "description": "As describe returns for the action."},
                },
                "required": ["action"],
                "additionalProperties": false,
            })
        } else {
            project(name, &actions, schema)?
        };
        specs.push(ToolSpec { name: name.clone(), description: tool.description.clone(), input_schema });
    }
    Ok(specs)
}

/// One generated `{oneOf: [{action: const, input: $ref}]}` schema as `{action, input}`.
fn project(tool: &str, actions: &[&str], schema: &Value) -> Result<Value, ToolError> {
    let invalid = || ToolError::new(ErrorCode::InternalError, "a generated tool schema is unexpected");
    let inputs = actions
        .iter()
        .map(|action| tool_schema::action_input(schema, action).cloned().ok_or_else(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let shared = tool_schema::definitions();
    let mut definitions: Map<_, _> = referenced_definitions(&inputs, shared)
        .into_iter()
        .map(|name| {
            let definition = shared[&name].clone();
            (name, definition)
        })
        .collect();
    for definition in definitions.values_mut() {
        hide_fields(definition);
    }
    if tool == "command"
        && let Some(timeout) = definitions
            .get_mut("CommandRunInput")
            .and_then(|definition| definition.pointer_mut("/properties/timeout_ms"))
    {
        timeout["description"] = json!(
            "Hard deadline in milliseconds, 3600000 (one hour) unless set; at the deadline the command and everything it started are stopped."
        );
        timeout["default"] = json!(COMMAND_TIMEOUT_MS);
    }
    // A tool with one action takes that action's input as its arguments: the wrapper only made
    // models misplace fields (owner, 2026-12-07). Calls are read either way (`call_input`).
    if let [input] = inputs.as_slice() {
        let root =
            match input.get("$ref").and_then(Value::as_str).and_then(|reference| reference.strip_prefix("#/$defs/")) {
                Some(name) => definitions.get(name).cloned(),
                None => Some(input.clone()),
            };
        if let Some(mut root) = root.filter(|root| root["type"] == "object" && root["properties"].is_object()) {
            hide_fields(&mut root);
            let used = referenced_definitions([&root], &definitions);
            definitions.retain(|name, _| used.contains(name));
            if !definitions.is_empty() {
                root["$defs"] = Value::Object(definitions);
            }
            return Ok(root);
        }
    }
    let mut projected = json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "enum": actions},
            "input": {"anyOf": inputs},
        },
        "required": ["action", "input"],
        "additionalProperties": false,
    });
    let used = referenced_definitions([&projected], &definitions);
    definitions.retain(|name, _| used.contains(name));
    if !definitions.is_empty() {
        projected["$defs"] = Value::Object(definitions);
    }
    Ok(projected)
}

fn hide_fields(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if let Some(Value::Object(properties)) = object.get_mut("properties") {
                for field in HIDDEN_FIELDS {
                    properties.remove(field);
                }
            }
            if let Some(Value::Array(required)) = object.get_mut("required") {
                required.retain(|field| !HIDDEN_FIELDS.iter().any(|hidden| field == hidden));
            }
            for child in object.values_mut() {
                hide_fields(child);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(hide_fields),
        _ => {}
    }
}

/// The definitions reachable from `root` through `#/$defs/` references.
fn referenced_definitions<'a>(
    roots: impl IntoIterator<Item = &'a Value>,
    definitions: &Map<String, Value>,
) -> BTreeSet<String> {
    fn collect(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(object) => {
                if let Some(name) =
                    object.get("$ref").and_then(Value::as_str).and_then(|reference| reference.strip_prefix("#/$defs/"))
                {
                    found.push(name.to_owned());
                }
                object.values().for_each(|child| collect(child, found));
            }
            Value::Array(values) => values.iter().for_each(|child| collect(child, found)),
            _ => {}
        }
    }
    let mut used = BTreeSet::new();
    let mut pending = Vec::new();
    for root in roots {
        collect(root, &mut pending);
    }
    while let Some(name) = pending.pop() {
        if used.insert(name.clone())
            && let Some(definition) = definitions.get(&name)
        {
            collect(definition, &mut pending);
        }
    }
    used
}

fn call_input(arguments: &Map<String, Value>) -> Value {
    match arguments.get("input") {
        Some(input) => input.clone(),
        None => Value::Object(
            arguments
                .iter()
                .filter(|(key, _)| key.as_str() != "action")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
    }
}

/// An input given as a bare string (`{"input": "ls -l"}`) is the value of the action's only
/// required field when that field is a string. A string holding a JSON object is that object,
/// written as text by the model: as a command it would run `{"command": …}` as root.
fn string_input(tool: &str, action: &str, text: &str) -> Option<Value> {
    if let Ok(object @ Value::Object(_)) = serde_json::from_str::<Value>(text) {
        return Some(object);
    }
    let schema = tool_schema::resolved_action_input(tool, action)?;
    // Fields the agent fills itself (run_as) are not the model's to give.
    let required: Vec<&str> = schema["required"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|field| !HIDDEN_FIELDS.contains(field))
        .collect();
    let [field] = required.as_slice() else {
        return None;
    };
    let field = *field;
    (declared_type(&schema["properties"][field]) == Some("string")).then(|| json!({field: text}))
}

/// A field's declared type; optional fields are generated as `["integer", "null"]`.
fn declared_type(field: &Value) -> Option<&str> {
    field["type"]
        .as_str()
        .or_else(|| field["type"].as_array()?.iter().filter_map(Value::as_str).find(|kind| *kind != "null"))
}

/// Top-level input values the model wrote as strings although the schema wants a number, a
/// boolean, an array or an object (`"timeout_ms": "30000"`, `"options": "[\"a\"]"`) become
/// that value; anything that does not parse is left for the tool to refuse.
fn coerce_input(tool: &str, action: &str, input: &mut Value) {
    let Some(schema) = tool_schema::resolved_action_input(tool, action) else {
        return;
    };
    let (Some(fields), Value::Object(values)) = (schema["properties"].as_object(), input) else {
        return;
    };
    for (name, value) in values.iter_mut() {
        let (Some(kind), Value::String(text)) = (fields.get(name).and_then(declared_type), &*value) else {
            continue;
        };
        let parsed = match kind {
            "integer" => text.trim().parse::<i64>().ok().map(Value::from),
            "number" => text.trim().parse::<f64>().ok().map(Value::from),
            "boolean" => match text.trim() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            "array" => serde_json::from_str::<Value>(text).ok().filter(Value::is_array),
            "object" => serde_json::from_str::<Value>(text).ok().filter(Value::is_object),
            _ => None,
        };
        if let Some(parsed) = parsed {
            *value = parsed;
        }
    }
}

/// A path given alone where a file target is wanted (`"target": "/sdcard/a.txt"`) becomes
/// `{"type": "path", "value": …}` (a `content://` URI its own type). Only the fields that are
/// file targets in these tools: elsewhere a `target` can be something else (visual.interact).
fn input_shape(tool: &str, action: &str) -> Option<String> {
    let input = tool_schema::resolved_action_input(tool, action)?;
    let required: Vec<&str> = input["required"]
        .as_array()
        .map(|fields| fields.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let fields: Vec<String> = input["properties"]
        .as_object()?
        .iter()
        .filter(|(name, _)| !HIDDEN_FIELDS.contains(&name.as_str()))
        .map(|(name, field)| {
            let kind = declared_type(field)
                .map(str::to_owned)
                .or_else(|| field["$ref"].as_str().map(|r| r.trim_start_matches("#/$defs/").to_owned()))
                .unwrap_or_else(|| "object".to_owned());
            let mark = if required.contains(&name.as_str()) { " (required)" } else { "" };
            format!("{name}: {kind}{mark}")
        })
        .collect();
    Some(format!("{{\"action\": \"{action}\", \"input\": {{{}}}}}", fields.join(", ")))
}

/// One `{action, input}` call of an agent tool, typed by the contract. A single-action tool
/// takes its action when the model leaves it out, and fields given at the top level are its
/// input.
pub fn parse_call<T: serde::de::DeserializeOwned>(call: &ToolCall) -> Result<T, String> {
    let mut arguments = call.arguments.clone();
    if let Value::Object(object) = &mut arguments
        && !object.contains_key("input")
    {
        let input = call_input(object);
        object.retain(|key, _| key == "action");
        object.insert("input".into(), input);
    }
    if let Some(schema) = tool_schema::agent_tool(&call.name)
        && let Value::Object(object) = &mut arguments
    {
        let mut actions = tool_schema::actions(schema);
        if let Some(first) = actions.next() {
            if let Some(Value::String(text)) = object.get("input") {
                let action = object.get("action").and_then(Value::as_str).unwrap_or(first);
                if let Some(wrapped) = string_input(&call.name, action, text) {
                    object.insert("input".into(), wrapped);
                }
            }
            if actions.next().is_none() && !object.contains_key("action") {
                object.insert("action".into(), json!(first));
            }
        }
    }
    if let Value::Object(object) = &mut arguments
        && let Some(action) = object.get("action").and_then(Value::as_str).map(str::to_owned)
        && let Some(input) = object.get_mut("input")
    {
        coerce_input(&call.name, &action, input);
    }
    serde_json::from_value(arguments.clone()).map_err(|error| {
        let (field, reason) = tool_schema::diagnose_agent_tool_error(&call.name, &arguments, &error.to_string());
        let action = arguments.get("action").and_then(Value::as_str).unwrap_or_default();
        let operation = if action.is_empty() { call.name.clone() } else { format!("{}.{action}", call.name) };
        let payload = json!({
            "code": "INVALID_ARGUMENT",
            "operation": operation,
            "details": {
                "field": field,
                "reason": reason,
            }
        });
        match input_shape(&call.name, action) {
            Some(shape) => format!("{payload}\n{}.{action} input: {shape}", call.name),
            None => payload.to_string(),
        }
    })
}

/// `skill.load`: the skill's `SKILL.md`, or a file inside its directory.
pub fn load_skill(skills: &[crate::agent::catalog::Skill], name: &str, file: Option<&str>) -> Result<String, Value> {
    let skill_error = |code: crate::error::ErrorCode, field: Option<&str>, reason: String| {
        let mut details = Map::from_iter([("reason".to_owned(), json!(reason))]);
        if let Some(field) = field {
            details.insert("field".to_owned(), json!(field));
        }
        json!({
            "code": code,
            "operation": "skill.load",
            "retryable": false,
            "details": details,
        })
    };
    let skill = skills.iter().find(|skill| skill.name == name).ok_or_else(|| {
        skill_error(crate::error::ErrorCode::NotFound, None, format!("no available skill is named {name:?}"))
    })?;
    let relative = file.unwrap_or(crate::agent::catalog::SKILL_FILE);
    if Path::new(relative).is_absolute() || relative.split(['/', '\\']).any(|part| part == "..") {
        return Err(skill_error(
            crate::error::ErrorCode::InvalidArgument,
            Some("file"),
            "file must be a path inside the skill".to_owned(),
        ));
    }
    std::fs::read_to_string(skill.dir.join(relative)).map(|text| cut(text, TEXT_LIMIT_BYTES)).map_err(|error| {
        let code = if error.kind() == std::io::ErrorKind::NotFound {
            crate::error::ErrorCode::NotFound
        } else {
            crate::error::ErrorCode::IoError
        };
        skill_error(code, None, format!("cannot read {relative}: {error}"))
    })
}

/// `fetch.get`: a page as Markdown (HTML) or as text.
pub async fn fetch(client: &reqwest::Client, url: &str) -> Result<String, String> {
    const DOWNLOAD_LIMIT: usize = 4 * 1_048_576;
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("the URL must start with http:// or https://".into());
    }
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|error| format!("fetch failed: {}", crate::agent::provider::error_chain(&error)))?;
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let textual = content_type.is_empty()
        || content_type.starts_with("text/")
        || content_type.contains("json")
        || content_type.contains("xml")
        || content_type.contains("javascript");
    if !textual {
        return Err(format!("{url} is not text ({content_type}); use filesystem download"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("fetch failed: {}", crate::agent::provider::error_chain(&error)))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > DOWNLOAD_LIMIT {
            body.truncate(DOWNLOAD_LIMIT);
            break;
        }
    }
    let text = String::from_utf8_lossy(&body).into_owned();
    let html = content_type.contains("html") || (content_type.is_empty() && text.trim_start().starts_with('<'));
    let text =
        if html { htmd::convert(&text).map_err(|error| format!("cannot convert the page: {error}"))? } else { text };
    let heading = if status.is_success() { String::new() } else { format!("HTTP {status}\n\n") };
    Ok(cut(format!("{heading}{text}"), TEXT_LIMIT_BYTES))
}

/// `text` cut to at most `limit` bytes on a character boundary, saying so when cut.
fn cut(text: String, limit: usize) -> String {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n\n[cut at {limit} bytes of {}]", &text[..end], text.len())
}

/// The path a `FileTarget` names, when it names one (not a content URI).
#[cfg(test)]
mod tests {
    use super::{execution::*, *};
    use crate::agent::backend::{Backend, TestBackend, ToolCallError};
    use crate::agent::records::ToolOutcome;
    use crate::agent::runner::{Control, Tools};
    use crate::agent::tool_inputs::{WebSearchInput, WebSearchResult};
    use crate::tools::FRAME_LIMIT;
    use std::{path::PathBuf, sync::Arc, time::Duration};

    /// What the model receives: every tool definition and every `describe` answer.
    fn model_facing() -> Value {
        let tools = tool_specs()
            .unwrap()
            .into_iter()
            .map(|spec| json!({"name": spec.name, "description": spec.description, "input_schema": spec.input_schema}))
            .collect::<Vec<_>>();
        let mut described = Map::new();
        for tool in tool_schema::model_tools().iter().filter(|tool| tool.describe_on_demand) {
            let schema = tool_schema::backend_tool(&tool.name).unwrap();
            let actions: Vec<_> = tool_schema::actions(schema).collect();
            described.insert(tool.name.clone(), describe(&tool.name, &actions, None).unwrap());
        }
        json!({"tools": tools, "describe": described})
    }

    /// The definitions change only on purpose: rewrite the fixture with
    /// `cargo test -p agent --lib write_model_facing -- --ignored` and review its diff.
    #[test]
    fn the_model_facing_definitions_match_the_fixture() {
        let fixture = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/model-tools.json"));
        let actual = serde_json::to_string_pretty(&model_facing()).unwrap() + "\n";
        assert!(actual == fixture);
    }

    #[test]
    #[ignore]
    fn write_model_facing() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/model-tools.json");
        std::fs::write(path, serde_json::to_string_pretty(&model_facing()).unwrap() + "\n").unwrap();
    }

    #[test]
    fn a_path_alone_becomes_a_file_target_only_where_one_is_wanted() {
        let mut write = json!({"mode": "create", "target": "/sdcard/a.txt", "content": "x"});
        file_targets("filesystem", &mut write);
        assert_eq!(write["target"], json!({"type": "path", "value": "/sdcard/a.txt"}));
        let mut copy =
            json!({"operation": "copy", "source": "content://media/1", "destination": {"type": "path", "value": "/b"}});
        file_targets("filesystem", &mut copy);
        assert_eq!(copy["source"]["type"], "content_uri");
        assert_eq!(copy["destination"]["value"], "/b");
        let mut tap = json!({"target": "coordinate", "x": 1, "y": 2});
        file_targets("visual", &mut tap);
        assert_eq!(tap["target"], "coordinate");
    }

    #[test]
    fn automation_and_network_inputs_come_from_describe() {
        let specs = tool_specs().unwrap();
        for name in ["automation", "network"] {
            let spec = specs.iter().find(|spec| spec.name == name).unwrap();
            assert!(spec.input_schema.get("$defs").is_none(), "{name}");
            assert!(spec.input_schema.to_string().len() < 1_000, "{name}");
            assert!(spec.input_schema["properties"]["action"]["enum"].as_array().unwrap().contains(&json!(DESCRIBE)));
        }
        let all = describe("automation", &["list", "get", "save", "set_enabled", "delete", "run"], None).unwrap();
        assert_eq!(all["inputs"].as_object().unwrap().len(), 6);
        let save =
            describe("automation", &["list", "get", "save", "set_enabled", "delete", "run"], Some("save")).unwrap();
        let text = save["inputs"]["save"].to_string();
        assert!(text.contains("trigger") && text.contains("$defs"), "{text}");
        assert!(describe("network", &["inspect"], Some("nope")).is_err());
    }

    #[test]
    fn an_observation_reads_as_one_numbered_line_per_node_the_model_can_name_or_act_on() {
        let bounds = json!({"left": 0, "top": 10, "right": 100, "bottom": 60});
        let mut result = json!({
            "observation_id": "o",
            "display": {"width": 1080, "height": 2400, "rotation": 0},
            "foreground": {"package": "com.example"},
            "interact": {"coordinate": true, "ttl_ms": 300000},
            "nodes": [
                {"class_name": "android.widget.FrameLayout", "package_name": "com.example",
                 "bounds": bounds, "clickable": false, "enabled": true, "focused": false},
                {"text": "OK \"now\"", "content_description": "OK \"now\"", "resource_id": "com.example:id/ok",
                 "class_name": "android.widget.Button", "package_name": "com.example",
                 "bounds": bounds, "clickable": true, "enabled": true, "checked": false},
                {"content_description": "Wi-Fi", "resource_id": "android:id/toggle", "class_name": "android.widget.Switch",
                 "package_name": "com.example", "bounds": bounds, "checkable": true, "checked": true},
                {"class_name": "android.view.View", "package_name": "com.android.systemui",
                 "bounds": bounds, "scrollable": true, "enabled": false},
                {"text": "Scrolled away", "class_name": "android.widget.TextView", "package_name": "com.example",
                 "bounds": {"left": 39, "top": 2400, "right": 618, "bottom": 2400}},
                {"text": "Hidden tab", "class_name": "android.view.View", "package_name": "com.example",
                 "bounds": {"left": 0, "top": 0, "right": 0, "bottom": 0}},
                {"text": "Below", "class_name": "android.widget.TextView", "package_name": "com.example",
                 "bounds": {"left": 0, "top": 2500, "right": 100, "bottom": 2600}},
            ],
            "nodes_truncated": false,
            "image_ref": "image:x",
        });
        compact_observation(&mut result);
        assert_eq!(
            result.as_str().unwrap(),
            "observation_id: o\n\
             app: com.example\n\
             display: 1080x2400 rotation 0\n\
             nodes (number class \"text\" desc= id= [left,top,right,bottom] flags):\n\
             1 Button \"OK \\\"now\\\"\" id=ok [0,10,100,60] click\n\
             2 Switch desc=\"Wi-Fi\" id=android:id/toggle [0,10,100,60] checkable checked\n\
             3 View app=com.android.systemui [0,10,100,60] scroll disabled\n\
             (1 layout-only nodes left out)\n\
             (3 nodes with no area on the display left out)\n\
             screenshot: attached\n"
        );
    }

    #[test]
    fn projected_schemas_have_no_top_level_union_hidden_fields_or_dropped_actions() {
        let specs = tool_specs().unwrap();
        let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "filesystem",
                "command",
                "visual",
                "android",
                "automation",
                "task_control",
                "network",
                "ask_user",
                "skill",
                "fetch",
                "web_search",
                "session"
            ]
        );
        for spec in &specs {
            let schema = &spec.input_schema;
            assert_eq!(schema["type"], "object");
            assert!(schema.get("oneOf").is_none() && schema.get("anyOf").is_none());
            let text = schema.to_string();
            for hidden in HIDDEN_FIELDS {
                assert!(!text.contains(&format!("\"{hidden}\"")), "{} shows {hidden}", spec.name);
            }
            assert!(!text.contains("archive") && !text.contains("VisualLeaseInput"), "{}", spec.name);
            // Every reference resolves inside the projected schema.
            let mut used = Vec::new();
            let definitions = schema["$defs"].as_object().cloned().unwrap_or_default();
            for name in referenced_definitions([schema], &Map::new()) {
                used.push(name.clone());
                assert!(definitions.contains_key(&name), "{} misses {name}", spec.name);
            }
            assert!(definitions.keys().all(|name| referenced_definitions([schema], &definitions).contains(name)));
            assert!(!spec.description.is_empty());
        }
        // One action: the arguments are the input itself.
        let command = &specs[1].input_schema;
        assert!(command["properties"].get("action").is_none());
        assert_eq!(command["required"], json!(["command"]));
        assert_eq!(command["properties"]["timeout_ms"]["default"], COMMAND_TIMEOUT_MS);
        assert!(!command.to_string().contains("RunAs"));
        for flat in ["command", "ask_user", "skill", "fetch", "web_search"] {
            let spec = specs.iter().find(|spec| spec.name == flat).unwrap();
            assert!(spec.input_schema["properties"].get("input").is_none(), "{flat}");
        }
        let session = specs.iter().find(|spec| spec.name == "session").unwrap();
        assert!(session.input_schema["properties"]["action"]["enum"].is_array());
        let visual = specs.iter().find(|spec| spec.name == "visual").unwrap();
        assert!(
            !visual.description.contains("target=\"coordinate\"")
                && visual.description.contains("observation_id, x, y")
                && visual.description.contains("observation_id, from_x, from_y, to_x, to_y")
                && visual.description.contains("return_to_chat")
                && visual.description.contains("ui-operation"),
            "{}",
            visual.description
        );
        assert!(
            visual.input_schema["properties"]["action"]["enum"].as_array().unwrap().contains(&json!("return_to_chat"))
        );
    }

    #[test]
    fn a_finished_command_keeps_only_its_outcome() {
        let task = json!({"task_id": "t", "state": "completed", "created_at": "x", "execution_class": "magisk",
            "result": {"exit_code": 0, "stdout": "ok
", "stderr": "", "stdout_truncated": false, "duration_ms": 9, "actual_run_as": "root"}});
        assert_eq!(
            command_result(&task),
            json!({"exit_code": 0, "stdout": "ok
", "stderr": ""})
        );
        let long = json!({"state": "completed", "result": {"exit_code": 0, "stdout_path": "/tmp/outputs/task.stdout", "stderr": ""}});
        let kept = command_result(&long);
        assert_eq!(kept["stdout_path"], "/tmp/outputs/task.stdout");
        assert!(kept["note"].as_str().unwrap().contains("next_offset"));
        let failed = json!({"state": "failed", "error": {"code": "TIMEOUT"}, "result": {"exit_code": 124, "stdout": "", "stderr": "", "stderr_truncated": true}});
        assert_eq!(
            command_result(&failed),
            json!({"state": "failed", "error": {"code": "TIMEOUT"}, "exit_code": 124, "stdout": "", "stderr": "", "stderr_truncated": true})
        );
    }

    #[test]
    fn fields_given_without_input_are_the_input() {
        let flat = json!({"command": "id", "timeout_ms": 5000});
        assert_eq!(call_input(flat.as_object().unwrap()), flat);
        let wrapped = json!({"action": "run", "input": {"command": "id"}});
        assert_eq!(call_input(wrapped.as_object().unwrap()), json!({"command": "id"}));
        let call = ToolCall { id: "c".into(), name: "fetch".into(), arguments: json!({"url": "https://example.com"}) };
        assert_eq!(
            parse_call::<crate::agent::tool_inputs::FetchCall>(&call).unwrap(),
            crate::agent::tool_inputs::FetchCall::Get(crate::agent::tool_inputs::FetchGetInput {
                url: "https://example.com".into()
            })
        );
        // DeepSeek writes typed values as strings; they arrive typed.
        let ask = ToolCall {
            id: "a".into(),
            name: "ask_user".into(),
            arguments: json!({"question": "Which?", "options": "[\"Via\", \"Jelly\"]"}),
        };
        assert_eq!(
            parse_call::<crate::agent::tool_inputs::AskUserCall>(&ask).unwrap(),
            crate::agent::tool_inputs::AskUserCall::Ask(crate::agent::tool_inputs::AskUserInput {
                question: "Which?".into(),
                options: vec!["Via".into(), "Jelly".into()],
            })
        );
        assert_eq!(string_input("command", "run", "ls -l"), Some(json!({"command": "ls -l"})));
        // An input written as JSON text is its object, never a command line.
        assert_eq!(
            string_input("command", "run", r#"{"command": "id", "timeout_ms": 30000}"#),
            Some(json!({"command": "id", "timeout_ms": 30000}))
        );
        let encoded = ToolCall {
            id: "g".into(),
            name: "fetch".into(),
            arguments: json!({"input": r#"{"url": "https://example.com"}"#}),
        };
        assert!(parse_call::<crate::agent::tool_inputs::FetchCall>(&encoded).is_ok());
        let bare =
            ToolCall { id: "f".into(), name: "fetch".into(), arguments: json!({"input": "https://example.com"}) };
        assert!(parse_call::<crate::agent::tool_inputs::FetchCall>(&bare).is_ok());
        let mut input = json!({"command": "id", "timeout_ms": "30000", "cwd": "123"});
        coerce_input("command", "run", &mut input);
        assert_eq!(input, json!({"command": "id", "timeout_ms": 30000, "cwd": "123"}));
        let shape = input_shape("command", "run").unwrap();
        assert!(shape.contains("command: string (required)"), "{shape}");
        assert!(!shape.contains("run_as"), "{shape}");
        assert!(shape.contains("timeout_ms: integer"), "{shape}");
    }

    #[test]
    fn automation_command_steps_run_as_root() {
        let mut input = json!({"automation": {"action": {"type": "sequence", "children": [
            {"type": "call", "tool": "command", "action": "run", "args": {"command": "id", "cwd": null, "stdin": null}},
            {"type": "call", "tool": "network", "action": "diagnose", "args": {}},
        ]}}});
        root_commands(&mut input);
        let children = &input["automation"]["action"]["children"];
        assert_eq!(children[0]["args"]["run_as"], "root");
        assert!(children[1]["args"].get("run_as").is_none());
        // The step the model wrote, with the identity filled in, is one the Runtime accepts.
        let call: crate::tools::automation_types::AutomationCompatibleCall =
            serde_json::from_value(children[0].clone()).unwrap();
        assert!(matches!(call, crate::tools::automation_types::AutomationCompatibleCall::Command { .. }));
    }

    /// A Runtime whose command never finishes, recording each request.
    struct EndlessCommand(std::sync::Mutex<Vec<String>>);

    impl TestBackend for EndlessCommand {
        fn call(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolCallError> {
            self.0.lock().unwrap().push(format!("{tool}.{action}"));
            if let Some(cwd) = input["cwd"].as_str() {
                self.0.lock().unwrap().push(format!("cwd={cwd}"));
            }
            Ok(json!({"task_id": "t1", "state": "running"}))
        }

        fn read_image(&self, _: &str) -> Result<(Vec<u8>, String), ToolError> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn direct_calls_preserve_the_model_input_limit() {
        let port = Arc::new(EndlessCommand(std::sync::Mutex::default()));
        let tools = BackendTools {
            backend: Backend::Fake(port.clone()),
            blobs: PathBuf::new(),
            foreground_wait: Duration::ZERO,
            workspace: None,
        };
        let old_request = |input: &Value| {
            json!({
                "protocol_version": 1,
                "request_id": "00000000-0000-4000-8000-000000000001",
                "payload": {"tool": "command", "action": "run", "input": input},
            })
        };
        let input_overhead = old_request(&json!({"command": "\n"})).to_string().len();
        let padding = "x".repeat(FRAME_LIMIT - input_overhead);
        let at_limit = json!({"command": format!("{padding}\n")});
        let over_limit = json!({"command": format!("{padding}\n!")});
        assert_eq!(old_request(&at_limit).to_string().len(), FRAME_LIMIT);
        assert!(tools.request("command", "run", at_limit).await.is_ok());
        let error = tools.request("command", "run", over_limit).await.unwrap_err();
        assert_eq!(serde_json::from_str::<Value>(&error).unwrap()["code"], "RESOURCE_LIMIT");
        assert_eq!(*port.0.lock().unwrap(), ["command.run"]);
    }

    #[tokio::test]
    async fn visual_return_to_chat_dispatches_with_or_without_input() {
        let port = Arc::new(EndlessCommand(std::sync::Mutex::default()));
        let tools = BackendTools {
            backend: Backend::Fake(port.clone()),
            blobs: PathBuf::new(),
            foreground_wait: Duration::ZERO,
            workspace: None,
        };
        let control = Control::default();
        for arguments in [json!({"action": "return_to_chat"}), json!({"action": "return_to_chat", "input": {}})] {
            let call = ToolCall { id: "v".into(), name: "visual".into(), arguments };
            let output = tools.call(&call, &control).await;
            assert_eq!(output.outcome, ToolOutcome::Ok, "{:?}", output.output);
        }
        assert_eq!(*port.0.lock().unwrap(), ["visual.return_to_chat", "visual.return_to_chat"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_cancels_the_command_it_finds_running() {
        let port = Arc::new(EndlessCommand(std::sync::Mutex::default()));
        let tools = BackendTools {
            backend: Backend::Fake(port.clone()),
            blobs: PathBuf::new(),
            foreground_wait: Duration::from_secs(600),
            workspace: Some("/data/local/tmp/work".into()),
        };
        let control = Control::default();
        let call = ToolCall {
            id: "c".into(),
            name: "command".into(),
            arguments: json!({"action": "run", "input": {"command": "sleep 1000"}}),
        };
        let (output, ()) = tokio::join!(tools.call(&call, &control), async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            control.stop();
        });
        assert_eq!(output.outcome, ToolOutcome::Cancelled);
        let calls = port.0.lock().unwrap().clone();
        assert_eq!(calls.first().map(String::as_str), Some("command.run"));
        // A command without its own cwd runs in the agent's workspace.
        assert_eq!(calls[1], "cwd=/data/local/tmp/work");
        assert_eq!(calls.last().map(String::as_str), Some("task_control.cancel"));
    }

    #[test]
    fn b5_agent_tool_invalid_arguments_report_field_and_reason() {
        fn check<T: serde::de::DeserializeOwned + std::fmt::Debug>(name: &str, arguments: Value, expected_field: &str) {
            let call = ToolCall { id: "call".into(), name: name.into(), arguments };
            let error = parse_call::<T>(&call).unwrap_err();
            let json_line = error.lines().next().unwrap();
            let parsed: Value = serde_json::from_str(json_line)
                .unwrap_or_else(|e| panic!("{name}: expected JSON error line `{json_line}`: {e}"));
            assert_eq!(parsed["code"], "INVALID_ARGUMENT", "{name}: {parsed}");
            let field = parsed["details"]["field"].as_str().unwrap_or_default();
            let reason = parsed["details"]["reason"].as_str().unwrap_or_default();
            assert!(
                field.contains(expected_field),
                "{name}: expected `{field}` to contain `{expected_field}` in {parsed}"
            );
            assert!(!reason.is_empty(), "{name}: missing reason in {parsed}");
        }

        check::<crate::agent::tool_inputs::AskUserCall>("ask_user", json!({"options": ["a"]}), "question");
        check::<crate::agent::tool_inputs::SkillCall>("skill", json!({"action": "load", "input": {}}), "name");
        check::<crate::agent::tool_inputs::FetchCall>(
            "fetch",
            json!({"action": "get", "input": {"url": "https://a", "extra": 1}}),
            "extra",
        );
        check::<crate::agent::tool_inputs::WebSearchCall>(
            "web_search",
            json!({"action": "query", "input": {"limit": "ten"}}),
            "query",
        );
        check::<crate::agent::tool_inputs::SessionCall>(
            "session",
            json!({"action": "rename", "input": {"title": "ten"}}),
            "id",
        );
        check::<crate::agent::tool_inputs::SessionCall>(
            "session",
            json!({"action": "read", "input": {"limit": "ten"}}),
            "limit",
        );
    }

    #[test]
    fn b6_skill_load_missing_returns_structured_not_found() {
        let err = load_skill(&[], "nonexistent-skill", None).unwrap_err();
        assert_eq!(err["code"], "NOT_FOUND", "{err}");
        assert_eq!(err["operation"], "skill.load", "{err}");
        assert!(err["details"]["reason"].as_str().unwrap_or_default().contains("nonexistent-skill"), "{err}");
    }

    #[tokio::test]
    async fn b9_failed_web_search_suggests_fetch() {
        struct OfflineSearch;
        impl TestBackend for OfflineSearch {
            fn call(&self, _: &str, _: &str, _: Value) -> Result<Value, ToolCallError> {
                unreachable!()
            }
            fn read_image(&self, _: &str) -> Result<(Vec<u8>, String), ToolError> {
                unreachable!()
            }
            fn web_search(&self, _: WebSearchInput) -> Result<Vec<WebSearchResult>, ToolError> {
                Err(ToolError {
                    code: ErrorCode::IoError,
                    reason: "frontend failed",
                    os_error: None,
                    peer_reason: Some("Bing page failed to load (-2)".into()),
                })
            }
        }
        let tools = BackendTools {
            backend: Backend::Fake(Arc::new(OfflineSearch)),
            blobs: PathBuf::new(),
            foreground_wait: Duration::from_secs(1),
            workspace: None,
        };
        let err =
            tools.web_search(&[], WebSearchInput { query: "android".into() }, &Control::default()).await.unwrap_err();
        assert!(err.contains("web search is unavailable"), "{err}");
        assert!(err.contains("Bing page failed to load (-2)"), "{err}");
        assert!(err.contains("fetch"), "{err}");
    }
}
