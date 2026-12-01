//! The tool catalog the Agent presents to a model, projected from the generated Contract: tool
//! names, usage descriptions, call examples, input and output schemas, and what to do next after a
//! Runtime failure. It owns no Runtime truth; the Contract artifacts are its only source.

use contract::ErrorCode;
use domain::DomainError;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// The R-TOOL-001 mother tools in their fixed `tools/list` order.
pub const TOOL_NAMES: [&str; 8] = [
    "context",
    "filesystem",
    "command",
    "network",
    "visual",
    "android",
    "automation",
    "task_control",
];

/// What each mother tool tells an AI client before it is called: display title, usage points and
/// the MCP behavior hints. A tool with any mutating action is not read-only; hints are advisory.
struct ToolPresentation {
    title: &'static str,
    description: &'static str,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
}

const fn presentation(name: &str) -> ToolPresentation {
    let (title, description, read_only, destructive, idempotent, open_world) = match name.as_bytes()
    {
        b"context" => (
            "Device context",
            concat!(
                "- Check device, Runtime readiness and capabilities with status.\n",
                "- Use detail=\"full\" for versions, grants and compatibility.\n",
                "- Use catalog for capability details."
            ),
            true,
            false,
            true,
            false,
        ),
        b"filesystem" => (
            "Files",
            concat!(
                "- Inspect, read, write, manage, archive and download files.\n",
                "- Paged reads: encoding=\"base64\"; advance by returned_bytes until truncated=false.\n",
                "- Async operations return task_id."
            ),
            false,
            true,
            false,
            true,
        ),
        b"command" => (
            "Shell commands",
            concat!(
                "- Run commands with an explicit, supported run_as.\n",
                "- Use as_task=true for long-running commands.\n",
                "- Success: state=\"completed\" and exit_code=0, including the nested command result."
            ),
            false,
            true,
            false,
            true,
        ),
        b"network" => (
            "Network",
            concat!(
                "- Inspect networks, diagnose connections, capture or inject packets.\n",
                "- Capture: select an interface, filter and limits; retain capture_id and task_id.\n",
                "- Stop the capture, confirm Task completion, then read the retained capture."
            ),
            false,
            true,
            false,
            true,
        ),
        b"visual" => (
            "Screen",
            concat!(
                "- Observe, view images or interact. observe already includes any available image.\n",
                "- Screenshot-only: include_image=true, include_nodes=false.\n",
                "- Coordinates: current observation_id and native display pixels.\n",
                "- Text without node_ref and keys other than Wake Up need the observation_id they follow.\n",
                "- Text: focus the editor first. Verify the UI after interactions.\n",
                "- lease acquire takes screen input until release or ttl; send its lease_id with every interaction."
            ),
            false,
            true,
            false,
            false,
        ),
        b"android" => (
            "Android apps",
            concat!(
                "- Inspect packages, launch apps/intents, access clipboard and notifications.\n",
                "- Use package_name when known; verify the resulting UI after launch."
            ),
            false,
            true,
            false,
            false,
        ),
        b"automation" => (
            "Automations",
            concat!(
                "- List, inspect, save, enable, delete and run automations.\n",
                "- Read current records; supply expected_revision where required.\n",
                "- element resolves targets by text at run time. run returns task_id."
            ),
            false,
            true,
            false,
            false,
        ),
        _ => (
            "Tasks",
            concat!(
                "- List, inspect or cancel Tasks by task_id.\n",
                "- Poll get until completed, failed, cancelled or interrupted; inspect result/error.\n",
                "- cancel_requested=true alone does not confirm cancellation; check the terminal state."
            ),
            false,
            true,
            false,
            false,
        ),
    };
    ToolPresentation {
        title,
        description,
        read_only,
        destructive,
        idempotent,
        open_world,
    }
}
pub fn tool_examples(name: &str) -> Result<Value, DomainError> {
    Ok(match name {
        "context" => json!([
            {
                "action": "status",
                "input": {}
            },
            {
                "action": "status",
                "input": {
                    "detail": "full"
                }
            }
        ]),
        "filesystem" => json!([
            {
                "action": "read",
                "input": {
                    "target": {
                        "type": "path",
                        "value": "/sdcard/Download/example.txt"
                    },
                    "encoding": "base64",
                    "offset": 0,
                    "max_bytes": 1024
                }
            }
        ]),
        "command" => json!([
            {
                "action": "run",
                "input": {
                    "command": "id",
                    "run_as": "shell"
                }
            },
            {
                "action": "run",
                "input": {
                    "command": "id",
                    "run_as": "shell",
                    "as_task": true
                }
            }
        ]),
        "network" => json!([
            {
                "action": "inspect",
                "input": {
                    "scope": "interfaces",
                    "max_entries": 20
                }
            }
        ]),
        "visual" => json!([
            {
                "action": "observe",
                "input": {
                    "include_image": true,
                    "include_nodes": false
                }
            },
            {
                "action": "interact",
                "input": {
                    "operation": "tap",
                    "target": "coordinate",
                    "observation_id": "11111111-1111-4111-8111-111111111111",
                    "x": 320,
                    "y": 900
                }
            },
            {
                "action": "interact",
                "input": {
                    "operation": "text",
                    "text": "Test message",
                    "observation_id": "11111111-1111-4111-8111-111111111111"
                }
            },
            {
                "action": "interact",
                "input": {
                    "operation": "key",
                    "key_code": 4,
                    "observation_id": "11111111-1111-4111-8111-111111111111"
                }
            }
        ]),
        "android" => json!([
            {
                "action": "package",
                "input": {
                    "operation": "list",
                    "include_system": false,
                    "limit": 10
                }
            }
        ]),
        "automation" => json!([
            {
                "action": "list",
                "input": {
                    "limit": 10
                }
            }
        ]),
        "task_control" => json!([
            {
                "action": "get",
                "input": {
                    "task_id": "11111111-1111-4111-8111-111111111111"
                }
            },
            {
                "action": "list",
                "input": {
                    "states": [
                        "running"
                    ],
                    "limit": 20
                }
            }
        ]),
        _ => return Err(generated_contract_invalid()),
    })
}

/// Adds what an AI client should do next to a Runtime failure that does not already say it. A
/// client that only sees a code guesses; one told the next step takes it. Only codes with a
/// concrete next step get one, and a message the Runtime wrote itself is never replaced.
pub fn with_next_step(mut error: Value, arguments: &Map<String, Value>) -> Value {
    let Some(object) = error.as_object_mut() else {
        return error;
    };
    if object.contains_key("message") {
        return error;
    }
    let code = object
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(step) = text_step(code, arguments).or_else(|| next_step(code)) {
        object.insert("message".to_owned(), Value::from(step));
    }
    error
}

/// Focused text and keys name no node, so the observation they were chosen from is what holds them
/// to the app the caller saw. Wake Up is the one key sent when there is no screen to observe.
pub fn focused_input_names_observation(tool: &str, arguments: &Map<String, Value>) -> bool {
    const KEYCODE_WAKEUP: i64 = 224;
    if tool != "visual" || arguments.get("action").and_then(Value::as_str) != Some("interact") {
        return true;
    }
    let Some(input) = arguments.get("input") else {
        return true;
    };
    let needs_observation = match input.get("operation").and_then(Value::as_str) {
        Some("text") => input.get("node_ref").is_none(),
        Some("key") => input.get("key_code").and_then(Value::as_i64) != Some(KEYCODE_WAKEUP),
        _ => false,
    };
    !needs_observation || input.get("observation_id").is_some()
}

/// Typing fails for reasons the code alone does not name: the target is not an editor, or no editor
/// has input focus. Focusing one is left to the caller, because nothing an unfocused input exposes
/// tells it apart from a control that acts when tapped.
fn text_step(code: &str, arguments: &Map<String, Value>) -> Option<&'static str> {
    let input = arguments.get("input")?;
    if arguments.get("action")?.as_str()? != "interact"
        || input.get("operation")?.as_str()? != "text"
    {
        return None;
    }
    match (code, input.get("node_ref").is_some()) {
        ("UNSUPPORTED", true) => Some(concat!(
            "That node does not accept text. If it is an input's placeholder, tap it to focus ",
            "the editor, observe again, then send text without node_ref to type into the focused ",
            "editor."
        )),
        ("CAPABILITY_UNAVAILABLE", false) => Some(concat!(
            "No editor has input focus. Observe, tap the input field, then send the text again ",
            "without node_ref. If that still fails, call context status to check text input."
        )),
        _ => None,
    }
}

fn next_step(code: &str) -> Option<&'static str> {
    Some(match code {
        "STALE_REFERENCE" => concat!(
            "The screen changed after that observation, or that observation could not address the ",
            "screen (see its interact facts). Call visual observe again and act on the new ",
            "observation's node_ref or coordinates; the old ones will not be accepted again."
        ),
        "STALE_AUTHORITY" => concat!(
            "The display or execution backend changed while this call was handled. Observe or ",
            "query again, then retry with fresh values."
        ),
        "CAPABILITY_UNAVAILABLE" => concat!(
            "That capability is not available right now. Call context status to see which ",
            "capabilities are available and why."
        ),
        "UNSUPPORTED" => concat!(
            "The current backend does not support this. Call context status to see what this ",
            "device supports, or choose another action."
        ),
        "RUN_AS_UNAVAILABLE" => concat!(
            "That run_as identity is not available. Call context status and use an identity it ",
            "lists as available."
        ),
        "PERMISSION_DENIED" => concat!(
            "The device refused this operation. Call context status to see which permission or ",
            "backend it needs."
        ),
        "NOT_FOUND" => {
            "The referenced item does not exist or has expired. Obtain a fresh reference first."
        }
        "TIMEOUT" => concat!(
            "It did not finish in time. For a long command, set a larger timeout_ms (root allows ",
            "up to 3600000) and run it with as_task, following the task with task_control."
        ),
        "RESOURCE_LIMIT" => concat!(
            "A size or count limit was reached. Ask for less, for example fewer nodes, no image ",
            "or a smaller file."
        ),
        "HOST_TRANSITION_PENDING" => {
            "HarnessGeek is switching its execution backend. Retry in a few seconds."
        }
        _ => return None,
    })
}

fn collect_schema_definitions(
    value: &Value,
    names: &mut BTreeSet<String>,
) -> Result<(), DomainError> {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "$ref" {
                    let name = value
                        .as_str()
                        .and_then(|reference| reference.strip_prefix("#/$defs/"))
                        .filter(|name| !name.is_empty() && !name.contains('/'))
                        .ok_or_else(generated_contract_invalid)?;
                    names.insert(name.replace("~1", "/").replace("~0", "~"));
                } else {
                    collect_schema_definitions(value, names)?;
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                collect_schema_definitions(value, names)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn reachable_schema_definitions(
    schema: &Map<String, Value>,
    definitions: &Map<String, Value>,
) -> Result<Map<String, Value>, DomainError> {
    let mut pending = BTreeSet::new();
    collect_schema_definitions(&Value::Object(schema.clone()), &mut pending)?;
    let mut reachable = Map::new();
    while let Some(name) = pending.pop_first() {
        if reachable.contains_key(&name) {
            continue;
        }
        let definition = definitions
            .get(&name)
            .ok_or_else(generated_contract_invalid)?;
        collect_schema_definitions(definition, &mut pending)?;
        reachable.insert(name, definition.clone());
    }
    Ok(reachable)
}

pub fn tool_definitions() -> Result<Value, DomainError> {
    let bundle: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tools/fixtures/contract/contract-schema.v1.json"
    )))
    .map_err(|_| generated_contract_invalid())?;
    let metadata: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tools/fixtures/contract/contract-metadata.v1.json"
    )))
    .map_err(|_| generated_contract_invalid())?;
    let schemas = bundle
        .get("schemas")
        .and_then(Value::as_object)
        .ok_or_else(generated_contract_invalid)?;
    let request = schemas
        .get("public_request")
        .and_then(Value::as_object)
        .ok_or_else(generated_contract_invalid)?;
    let dialect = request
        .get("$schema")
        .cloned()
        .ok_or_else(generated_contract_invalid)?;
    let request_defs = request
        .get("$defs")
        .and_then(Value::as_object)
        .ok_or_else(generated_contract_invalid)?;
    let variants = request_defs
        .get("PublicPayload")
        .and_then(|payload| payload.get("oneOf"))
        .and_then(Value::as_array)
        .ok_or_else(generated_contract_invalid)?;
    let bindings = metadata
        .get("result_schema_bindings")
        .and_then(Value::as_object)
        .ok_or_else(generated_contract_invalid)?;
    let mut tools = Vec::with_capacity(TOOL_NAMES.len());
    for name in TOOL_NAMES {
        let mut input = variants
            .iter()
            .find(|variant| variant.pointer("/properties/tool/const") == Some(&json!(name)))
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(generated_contract_invalid)?;
        // The caller's arguments are the payload with `tool` fixed by the Tool name.
        if let Some(Value::Object(properties)) = input.get_mut("properties") {
            properties.remove("tool");
            if properties.is_empty() {
                input.remove("properties");
            }
        }
        if let Some(Value::Array(required)) = input.get_mut("required") {
            required.retain(|field| field != "tool");
            if required.is_empty() {
                input.remove("required");
            }
        }
        input.insert("$schema".to_owned(), dialect.clone());
        let definitions = reachable_schema_definitions(&input, request_defs)?;
        input.insert("$defs".to_owned(), Value::Object(definitions));
        input.insert("examples".to_owned(), tool_examples(name)?);

        let mut output_defs = Map::new();
        let mut branches = Vec::new();
        let mut schema_names = Vec::new();
        for spec in contract::ACTION_SPECS
            .iter()
            .filter(|spec| spec.tool == name)
        {
            let names = bindings
                .get(&format!("{}.{}", spec.tool, spec.action))
                .and_then(Value::as_array)
                .ok_or_else(generated_contract_invalid)?;
            for schema_name in names {
                let schema_name = schema_name
                    .as_str()
                    .ok_or_else(generated_contract_invalid)?;
                if !schema_names.contains(&schema_name) {
                    schema_names.push(schema_name);
                }
            }
        }
        schema_names.push("public_error");
        for schema_name in schema_names {
            let mut schema = schemas
                .get(schema_name)
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(generated_contract_invalid)?;
            schema.remove("$schema");
            if let Some(Value::Object(defs)) = schema.remove("$defs") {
                for (def_name, def) in defs {
                    match output_defs.get(&def_name) {
                        Some(existing) if existing != &def => {
                            return Err(generated_contract_invalid());
                        }
                        _ => {
                            output_defs.insert(def_name, def);
                        }
                    }
                }
            }
            branches.push(Value::Object(schema));
        }
        let mut output = Map::new();
        output.insert("$schema".to_owned(), dialect.clone());
        output.insert("anyOf".to_owned(), Value::Array(branches));
        if !output_defs.is_empty() {
            output.insert("$defs".to_owned(), Value::Object(output_defs));
        }
        let shown = presentation(name);
        tools.push(json!({
            "name": name,
            "title": shown.title,
            "description": shown.description,
            "inputSchema": Value::Object(input),
            "outputSchema": Value::Object(output),
            "annotations": {
                "title": shown.title,
                "readOnlyHint": shown.read_only,
                "destructiveHint": shown.destructive,
                "idempotentHint": shown.idempotent,
                "openWorldHint": shown.open_world,
            },
        }));
    }
    Ok(Value::Array(tools))
}

fn generated_contract_invalid() -> DomainError {
    DomainError::new(
        ErrorCode::InternalError,
        "generated Contract artifacts cannot project tool schemas",
    )
}

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn keeps_transitive_and_recursive_definitions_without_unused_ones() {
        let schema = json!({"$ref": "#/$defs/Tree"});
        let definitions = json!({
            "Tree": {"type": "object", "properties": {
                "leaf": {"$ref": "#/$defs/Leaf"},
                "version": {"$ref": "#/$defs/Version"}
            }},
            "Leaf": {"type": "object", "properties": {"parent": {"$ref": "#/$defs/Tree"}}},
            "Version": {"type": "integer", "minimum": 1},
            "Unused": {"$ref": "#/$defs/Missing"}
        });
        let actual = reachable_schema_definitions(
            schema.as_object().unwrap(),
            definitions.as_object().unwrap(),
        )
        .unwrap();
        assert_eq!(
            actual.keys().map(String::as_str).collect::<Vec<_>>(),
            ["Leaf", "Tree", "Version"]
        );
        for (name, value) in actual {
            assert_eq!(value, definitions[&name]);
        }
    }

    #[test]
    fn refuses_missing_or_unsupported_references() {
        for reference in [
            json!("#/$defs/Missing"),
            json!("https://example.com/schema"),
            json!("#/$defs/"),
            json!("#/$defs/Type/properties/value"),
            json!(1),
        ] {
            let schema = json!({"$ref": reference});
            let error =
                reachable_schema_definitions(schema.as_object().unwrap(), &Map::new()).unwrap_err();
            assert_eq!(error.code, ErrorCode::InternalError);
        }
    }
}
