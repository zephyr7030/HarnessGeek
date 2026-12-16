use super::{
    COMMAND_TIMEOUT_MS, DESCRIBE, TEXT_LIMIT_BYTES, call_input, coerce_input, cut, describe, input_shape, string_input,
    tool_schema,
};
use crate::agent::{
    backend::{Backend, ToolCallError},
    diff,
    provider::ToolCall,
    records::ToolOutcome,
    runner::{BoxFuture, Control, ToolOutput, Tools},
    tool_inputs::{WebSearchInput, WebSearchResult},
};
use crate::error::ErrorCode;
use crate::id::UuidV4;
use crate::tools::visual_types::NodeBounds;
use crate::tools::{FRAME_LIMIT, PUBLIC_REQUEST_OVERHEAD, error::PublicError};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const TASK_POLL: Duration = Duration::from_millis(500);
const SEARCH_SCRIPT_TIMEOUT: Duration = Duration::from_secs(20);
const SEARCH_TASK_SETTLE: Duration = Duration::from_secs(5);
const TERMINAL_TASK_STATES: [&str; 4] = ["completed", "failed", "cancelled", "interrupted"];

/// Text a skill file or fetched page may contribute.
/// Tool calls for one session's turn.
pub(crate) struct BackendTools {
    pub(crate) backend: Backend,
    /// The session's `blobs/`, where screenshots are copied.
    pub blobs: PathBuf,
    /// How long a command is waited for before it continues as a background task.
    pub foreground_wait: Duration,
    /// The agent's workspace: where a command runs when the call names no `cwd`.
    pub workspace: Option<String>,
}

impl Tools for BackendTools {
    fn call<'a>(&'a self, call: &'a ToolCall, control: &'a Control) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            match self.dispatch(call, control, None).await {
                Ok(output) => output,
                Err(message) => ToolOutput {
                    outcome: ToolOutcome::Error,
                    output: json!(message),
                    images: Vec::new(),
                    diffs: Vec::new(),
                },
            }
        })
    }
}

impl BackendTools {
    pub(crate) async fn dispatch(
        &self,
        call: &ToolCall,
        control: &Control,
        screen: Option<&UuidV4>,
    ) -> Result<ToolOutput, String> {
        let model = tool_schema::model_tools().iter().find(|tool| tool.name == call.name);
        let Some((model, schema)) = model.zip(tool_schema::backend_tool(&call.name)) else {
            return Err(format!("unknown tool {:?}", call.name));
        };
        let actions: Vec<_> = tool_schema::actions(schema).collect();
        let Value::Object(arguments) = &call.arguments else {
            return Err("arguments must be a JSON object".into());
        };
        // A tool with one action needs no name for it; models drop the single-value field.
        let action = match arguments.get("action").and_then(Value::as_str) {
            Some(action) => action,
            None if actions.len() == 1 => actions[0],
            None => "",
        };
        if action == DESCRIBE && model.describe_on_demand {
            let only = call_input(arguments).get("action").and_then(Value::as_str).map(str::to_owned);
            return Ok(ToolOutput {
                outcome: ToolOutcome::Ok,
                output: describe(&call.name, &actions, only.as_deref())?,
                images: Vec::new(),
                diffs: Vec::new(),
            });
        }
        if !actions.contains(&action) {
            return Err(format!("{} has no action {action:?}; use one of {actions:?}", call.name));
        }
        let mut input = call_input(arguments);
        if let Value::String(text) = &input
            && let Some(wrapped) = string_input(&call.name, action, text)
        {
            input = wrapped;
        }
        if !input.is_object() {
            return Err(match input_shape(&call.name, action) {
                Some(shape) => format!("input must be a JSON object; {}.{action} input: {shape}", call.name),
                None => "input must be a JSON object".into(),
            });
        }
        coerce_input(&call.name, action, &mut input);
        file_targets(&call.name, &mut input);
        match (call.name.as_str(), action) {
            ("command", "run") => {
                input["run_as"] = json!("root");
                input["as_task"] = json!(true);
                if let Some(workspace) = &self.workspace
                    && input.get("cwd").is_none_or(Value::is_null)
                {
                    input["cwd"] = json!(workspace);
                }
                if input.get("timeout_ms").is_none_or(Value::is_null) {
                    input["timeout_ms"] = json!(COMMAND_TIMEOUT_MS);
                }
                let started = self.request(&call.name, action, input).await?;
                self.follow_task(started, control, Some(self.foreground_wait)).await
            }
            ("automation", "save") => {
                root_commands(&mut input);
                self.answer(&call.name, action, input).await
            }
            ("filesystem", "write") => {
                let path = target_path(&input["target"]);
                let base64 = input["encoding"] == "base64";
                let before = path.as_deref().map(|path| {
                    if base64 {
                        diff::Before::NoDiff("written as base64".into())
                    } else {
                        diff::before(Path::new(path))
                    }
                });
                let mut output = self.answer(&call.name, action, input).await?;
                if output.outcome == ToolOutcome::Ok
                    && let (Some(path), Some(before)) = (path, before)
                {
                    let change = diff::after(Path::new(&path), before);
                    output.diffs.push((path, change));
                }
                Ok(output)
            }
            ("filesystem", "manage") => {
                let operation = input["operation"].as_str().unwrap_or_default().to_owned();
                let source = target_path(&input["source"]).or_else(|| target_path(&input["target"]));
                let destination = target_path(&input["destination"]);
                let mut output = self.answer(&call.name, action, input).await?;
                if output.outcome == ToolOutcome::Ok
                    && matches!(operation.as_str(), "move" | "copy" | "delete")
                    && let Some(source) = source
                {
                    output
                        .diffs
                        .push((source, crate::agent::records::FileChange::Operation { operation, destination }));
                }
                Ok(output)
            }
            ("visual", "interact") => {
                if let Some(lease) = screen {
                    input["lease_id"] = json!(lease);
                }
                self.answer(&call.name, action, input).await
            }
            ("visual", "observe" | "view") => {
                let mut output = self.answer(&call.name, action, input).await?;
                if output.outcome == ToolOutcome::Ok
                    && let Some(image_ref) = output.output["image_ref"].as_str()
                {
                    output.images.push(self.copy_image(image_ref).await?);
                }
                if output.outcome == ToolOutcome::Ok {
                    compact_observation(&mut output.output);
                }
                Ok(output)
            }
            _ => self.answer(&call.name, action, input).await,
        }
    }

    /// A call whose Runtime answer is the tool output.
    async fn answer(&self, tool: &str, action: &str, input: Value) -> Result<ToolOutput, String> {
        let result = self.request(tool, action, input).await;
        Ok(match result {
            Ok(result) => {
                ToolOutput { outcome: ToolOutcome::Ok, output: result, images: Vec::new(), diffs: Vec::new() }
            }
            Err(error) => {
                ToolOutput { outcome: ToolOutcome::Error, output: json!(error), images: Vec::new(), diffs: Vec::new() }
            }
        })
    }

    /// One backend call: its result, or the error it reported as text.
    pub(super) async fn request(&self, tool: &str, action: &str, input: Value) -> Result<Value, String> {
        // Keep the existing model input limit after removing the request envelope.
        let size = serde_json::to_vec(&input).map_err(|error| error.to_string())?.len();
        if size + tool.len() + action.len() + PUBLIC_REQUEST_OVERHEAD > FRAME_LIMIT {
            return Err(json!(PublicError::new(ErrorCode::ResourceLimit, "contract.request")).to_string());
        }
        let backend = self.backend.clone();
        let (tool_name, action_name) = (tool.to_owned(), action.to_owned());
        let result = tokio::task::spawn_blocking(move || backend.call(&tool_name, &action_name, input))
            .await
            .map_err(|_| "the Runtime call was abandoned".to_owned())?;
        match result {
            Ok(result) => Ok(result),
            #[cfg(unix)]
            Err(ToolCallError::Host(error)) => Err(format!("{:?}: {}", error.code, error.reason)),
            Err(ToolCallError::Tool(error)) => {
                let text = json!(error).to_string();
                if error.code == ErrorCode::InvalidArgument
                    && let Some(shape) = input_shape(tool, action)
                {
                    return Err(format!("{text}\n{tool}.{action} input: {shape}"));
                }
                Err(text)
            }
        }
    }

    /// Waits for a started task. A foreground limit lets regular commands continue in the
    /// background. Dropping this future while waiting cancels the task.
    async fn follow_task(
        &self,
        started: Value,
        control: &Control,
        foreground_wait: Option<Duration>,
    ) -> Result<ToolOutput, String> {
        let Some(task_id) = started["task_id"].as_str().map(str::to_owned) else {
            return Ok(ToolOutput { outcome: ToolOutcome::Ok, output: started, images: Vec::new(), diffs: Vec::new() });
        };
        let mut guard = CancelOnDrop { backend: self.backend.clone(), task_id: Some(task_id.clone()) };
        let deadline = foreground_wait.map(|wait| Instant::now() + wait);
        loop {
            let task = self.request("task_control", "get", json!({"task_id": task_id})).await?;
            let state = task["state"].as_str().unwrap_or_default();
            if TERMINAL_TASK_STATES.contains(&state) {
                guard.task_id = None;
                let succeeded = state == "completed" && task.pointer("/result/exit_code") == Some(&json!(0));
                return Ok(ToolOutput {
                    outcome: if succeeded { ToolOutcome::Ok } else { ToolOutcome::Error },
                    output: command_result(&task),
                    images: Vec::new(),
                    diffs: Vec::new(),
                });
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                guard.task_id = None;
                return Ok(ToolOutput {
                    outcome: ToolOutcome::Ok,
                    output: json!({
                        "task_id": task_id,
                        "state": state,
                        "note": "Still running in the background. Check it with task_control get; do not run it again.",
                    }),
                    images: Vec::new(),
                    diffs: Vec::new(),
                });
            }
            tokio::select! {
                () = tokio::time::sleep(TASK_POLL) => {}
                () = control.wait_stop() => {
                    guard.task_id = None;
                    let cancel = self
                        .request("task_control", "cancel", json!({"task_id": task_id}))
                        .await;
                    return Ok(ToolOutput {
                        outcome: ToolOutcome::Cancelled,
                        output: json!({
                            "task_id": task_id,
                            "note": match cancel {
                                Ok(_) => "The user stopped the turn; the command was cancelled.".to_owned(),
                                Err(error) => format!("The user stopped the turn; cancelling the command failed: {error}"),
                            },
                        }),
                        images: Vec::new(),
                        diffs: Vec::new(),
                    });
                }
            }
        }
    }

    pub(crate) async fn web_search(
        &self,
        skills: &[crate::agent::catalog::Skill],
        mut input: WebSearchInput,
        control: &Control,
    ) -> Result<Value, String> {
        input.query = input.query.trim().to_owned();
        if input.query.is_empty() || input.query.contains('\0') {
            return Err("search query must be non-empty and contain no NUL".into());
        }
        let provider = skills
            .iter()
            .filter_map(|skill| skill.web_search.as_deref().map(|path| (skill, path)))
            .min_by_key(|(skill, _)| (skill.source, skill.name.as_str()));
        let results = if let Some((skill, script)) = provider {
            self.search_script(skill, script, &input.query, control).await
        } else {
            let backend = self.backend.clone();
            tokio::select! {
                result = tokio::task::spawn_blocking(move || backend.web_search(input)) => result
                    .map_err(|_| "the frontend search was abandoned".to_owned())?
                    .map_err(|error| error.peer_reason.unwrap_or_else(|| error.reason.to_owned())),
                () = control.wait_stop() => return Err("the user stopped the search".into()),
            }
        }
        .map_err(|reason| {
            if control.stopped() {
                reason
            } else {
                format!("web search is unavailable ({reason}); you can use fetch to open a search page directly")
            }
        })?;
        validate_search_results(results)
    }

    async fn search_script(
        &self,
        skill: &crate::agent::catalog::Skill,
        script: &str,
        query: &str,
        control: &Control,
    ) -> Result<Vec<WebSearchResult>, String> {
        if control.stopped() {
            return Err("the user stopped the search".into());
        }
        let root = skill.dir.canonicalize().map_err(|error| format!("cannot resolve search skill: {error}"))?;
        let path = root
            .join(script)
            .canonicalize()
            .map_err(|error| format!("cannot resolve search script in {:?}: {error}", skill.name))?;
        if !path.starts_with(&root) || !path.is_file() {
            return Err("web_search must name a file inside the skill".into());
        }
        let path = path.to_str().ok_or("the search script path is not UTF-8")?;
        let command = format!("exec /system/bin/sh {} {}", shell_arg(path), shell_arg(query));
        let task = self
            .request(
                "command",
                "run",
                json!({
                    "command": command,
                    "cwd": root,
                    "run_as": "root",
                    "as_task": true,
                    "timeout_ms": SEARCH_SCRIPT_TIMEOUT.as_millis() as u64,
                }),
            )
            .await?;
        let output =
            tokio::time::timeout(SEARCH_SCRIPT_TIMEOUT + SEARCH_TASK_SETTLE, self.follow_task(task, control, None))
                .await
                .map_err(|_| format!("search skill {:?} did not finish in time", skill.name))??;
        if output.outcome != ToolOutcome::Ok || output.output["exit_code"] != json!(0) {
            let details = output.output["stderr"]
                .as_str()
                .or_else(|| output.output["error"]["message"].as_str())
                .unwrap_or("the script did not exit successfully");
            return Err(format!("search skill {:?} failed: {}", skill.name, cut(details.to_owned(), 1024)));
        }
        if output.output["stdout_truncated"] == true || output.output["stdout_path"].is_string() {
            return Err(format!("search skill {:?} returned too much output", skill.name));
        }
        let text = output.output["stdout"].as_str().ok_or("the search script returned no standard output")?;
        serde_json::from_str(text)
            .map_err(|error| format!("search skill {:?} did not return a JSON array of results: {error}", skill.name))
    }

    async fn copy_image(&self, image_ref: &str) -> Result<String, String> {
        let backend = self.backend.clone();
        let blobs = self.blobs.clone();
        let image_ref = image_ref.to_owned();
        tokio::task::spawn_blocking(move || {
            let (bytes, mime) = backend
                .read_image(&image_ref)
                .map_err(|error| format!("cannot read the screenshot: {}", error.reason))?;
            let extension = crate::agent::store::screenshot_extension(&mime)
                .ok_or_else(|| format!("unsupported screenshot type {mime}"))?;
            let name = format!("{}.{extension}", uuid::Uuid::new_v4().simple());
            std::fs::write(blobs.join(&name), bytes).map_err(|error| format!("cannot keep the screenshot: {error}"))?;
            Ok(name)
        })
        .await
        .map_err(|_| "the screenshot copy was abandoned".to_owned())?
    }
}

fn shell_arg(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn validate_search_results(results: Vec<WebSearchResult>) -> Result<Value, String> {
    for result in &results {
        let url = reqwest::Url::parse(&result.url).map_err(|_| "search returned an invalid result URL")?;
        if result.title.trim().is_empty() || !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err("search results need a title and an HTTP(S) URL".into());
        }
    }
    let wire = serde_json::to_vec(&results).map_err(|_| "cannot encode search results")?;
    if wire.len() > TEXT_LIMIT_BYTES {
        return Err("search results exceed the text output limit".into());
    }
    serde_json::to_value(results).map_err(|_| "cannot encode search results".into())
}

struct CancelOnDrop {
    backend: Backend,
    task_id: Option<String>,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let Some(task_id) = self.task_id.take() else {
            return;
        };
        let backend = self.backend.clone();
        // The stop that dropped this call has already been recorded; the cancel's outcome
        // shows in the task list.
        std::thread::spawn(move || {
            let _ = backend.call("task_control", "cancel", json!({"task_id": task_id}));
        });
    }
}

/// What a finished command tells the model: its exit code and output, the references of output
/// too long to inline, and for a command that did not complete, its state and error. The
/// task's bookkeeping (ids, times, executor) is repeated in every later request and helps no
/// decision, so it stays out.
pub(super) fn command_result(task: &Value) -> Value {
    let mut out = Map::new();
    if task["state"] != "completed" {
        out.insert("state".into(), task["state"].clone());
        if let Some(error) = task.get("error").filter(|error| !error.is_null()) {
            out.insert("error".into(), error.clone());
        }
    }
    let result = &task["result"];
    for key in ["exit_code", "stdout", "stderr", "stdout_path", "stderr_path"] {
        if let Some(value) = result.get(key).filter(|value| !value.is_null()) {
            out.insert(key.into(), value.clone());
        }
    }
    if out.contains_key("stdout_path") || out.contains_key("stderr_path") {
        out.insert(
            "note".into(),
            json!(
                "To read all collected output, pass the *_path to filesystem.read as target {\"type\": \"path\", \"value\": \"...\"}. Continue with next_offset when present."
            ),
        );
    }
    for key in ["stdout_truncated", "stderr_truncated"] {
        if result[key] == true {
            out.insert(key.into(), json!(true));
        }
    }
    if out.is_empty() {
        return task.clone();
    }
    Value::Object(out)
}

/// Node flags that mean the model can act on a node, and the word each is shown as.
const ACTION_FLAGS: [(&str, &str); 5] = [
    ("clickable", "click"),
    ("long_clickable", "long-click"),
    ("scrollable", "scroll"),
    ("editable", "edit"),
    ("checkable", "checkable"),
];
/// Node states shown when set, and the word each is shown as.
const STATE_FLAGS: [(&str, &str); 4] =
    [("checked", "checked"), ("selected", "selected"), ("focused", "focused"), ("password", "password")];

/// What the model reads of a screen observation: one line per node it can name or act on (owner,
/// 2026-12-07; as lines, 2026-12-14), numbered as `interact` takes it, with the class without its
/// package, quoted text and description, the id without the app's prefix, the bounds as
/// `[left,top,right,bottom]` and the flags that are set (`disabled` when not enabled). Layout
/// containers with no text, id or action are left out and counted, and so are nodes with no area
/// on the display: lists keep items scrolled away as empty boxes at an edge (2026-12-14, Taobao and
/// Pinduoduo), which would read as being on screen.
pub(super) fn compact_observation(result: &mut Value) {
    let Some(nodes) = result.get("nodes").and_then(Value::as_array) else {
        return;
    };
    let text = |node: &Value, key: &str| {
        node.get(key).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_owned)
    };
    let set = |node: &Value, key: &str| node.get(key) == Some(&Value::Bool(true));
    let foreground = result.pointer("/foreground/package").and_then(Value::as_str);
    let own_ids = foreground.map(|package| format!("{package}:id/"));
    let (width, height) = (
        result.pointer("/display/width").and_then(Value::as_i64).unwrap_or(i64::MAX),
        result.pointer("/display/height").and_then(Value::as_i64).unwrap_or(i64::MAX),
    );
    let mut lines = Vec::new();
    let (mut omitted, mut hidden) = (0, 0);
    for (number, node) in nodes.iter().enumerate() {
        let (label, description, id) =
            (text(node, "text"), text(node, "content_description"), text(node, "resource_id"));
        let acts = ACTION_FLAGS.iter().any(|(flag, _)| set(node, flag));
        if label.is_none() && description.is_none() && id.is_none() && !acts {
            omitted += 1;
            continue;
        }
        let bounds = node.get("bounds").and_then(|bounds| NodeBounds::deserialize(bounds).ok());
        let Some(bounds) = bounds.filter(|bounds| bounds.on_display(width, height)) else {
            hidden += 1;
            continue;
        };
        let mut line = number.to_string();
        if let Some(class) = text(node, "class_name") {
            line.push(' ');
            line.push_str(class.rsplit('.').next().unwrap_or(&class));
        }
        if let Some(label) = &label {
            line.push(' ');
            line.push_str(&Value::String(label.clone()).to_string());
        }
        if let Some(description) = description.filter(|description| Some(description) != label.as_ref()) {
            line.push_str(" desc=");
            line.push_str(&Value::String(description).to_string());
        }
        if let Some(id) = id {
            line.push_str(" id=");
            line.push_str(own_ids.as_deref().and_then(|prefix| id.strip_prefix(prefix)).unwrap_or(&id));
        }
        if let Some(package) = text(node, "package_name").filter(|package| Some(package.as_str()) != foreground) {
            line.push_str(" app=");
            line.push_str(&package);
        }
        line.push_str(&format!(" [{},{},{},{}]", bounds.left, bounds.top, bounds.right, bounds.bottom));
        for (flag, word) in ACTION_FLAGS.iter().chain(&STATE_FLAGS) {
            if set(node, flag) {
                line.push(' ');
                line.push_str(word);
            }
        }
        if node.get("enabled") == Some(&Value::Bool(false)) {
            line.push_str(" disabled");
        }
        lines.push(line);
    }
    let mut out = format!("observation_id: {}\n", result["observation_id"].as_str().unwrap_or_default());
    if let Some(package) = foreground {
        out.push_str(&format!("app: {package}\n"));
    }
    let display = &result["display"];
    out.push_str(&format!(
        "display: {}x{} rotation {}\n",
        display["width"].as_u64().unwrap_or_default(),
        display["height"].as_u64().unwrap_or_default(),
        display["rotation"].as_u64().unwrap_or_default()
    ));
    if result.pointer("/interact/coordinate") == Some(&Value::Bool(false)) {
        out.push_str("coordinate input: unavailable for this observation\n");
    }
    out.push_str("nodes (number class \"text\" desc= id= [left,top,right,bottom] flags):\n");
    for line in &lines {
        out.push_str(line);
        out.push('\n');
    }
    if omitted > 0 {
        out.push_str(&format!("({omitted} layout-only nodes left out)\n"));
    }
    if hidden > 0 {
        out.push_str(&format!("({hidden} nodes with no area on the display left out)\n"));
    }
    if result["nodes_truncated"] == Value::Bool(true) {
        out.push_str("(more nodes than max_nodes: the list is cut)\n");
    }
    match (&result["image_ref"], &result["image_unavailable_reason"]) {
        (Value::String(_), _) => {
            if result["secure_window"] == Value::Bool(true) {
                out.push_str(
                    "screenshot: attached (secure_window: true; Android FLAG_SECURE redacts this window to black — rely on UI nodes or stop instead of retrying screenshots or changing screen power)\n",
                );
            } else {
                out.push_str("screenshot: attached\n");
            }
        }
        (_, Value::String(reason)) => out.push_str(&format!("screenshot: unavailable ({reason})\n")),
        _ => out.push_str("screenshot: not taken (ask with include_image true)\n"),
    }
    *result = Value::String(out);
}

/// A call's input: its `input` object, or, when the model put the fields at the top level
/// instead, those fields without `action`.
pub(super) fn file_targets(tool: &str, input: &mut Value) {
    let fields: &[&str] = match tool {
        "filesystem" => &["target", "source", "destination", "sources"],
        "network" => &["persist_to", "file"],
        _ => return,
    };
    let target = |text: &str| {
        let kind = if text.starts_with("content://") { "content_uri" } else { "path" };
        json!({"type": kind, "value": text})
    };
    for field in fields {
        match input.get_mut(*field) {
            Some(value @ Value::String(_)) => *value = target(value.as_str().unwrap_or_default()),
            Some(Value::Array(values)) => {
                for value in values.iter_mut().filter(|value| value.is_string()) {
                    *value = target(value.as_str().unwrap_or_default());
                }
            }
            _ => {}
        }
    }
}

/// The fields of one action's input as `name: type`, required ones marked, read from the
/// generated definitions the model was given.
fn target_path(target: &Value) -> Option<String> {
    (target["type"] == "path").then(|| target["value"].as_str().map(str::to_owned)).flatten()
}

/// Command steps inside an automation run as root, as the agent's own commands do. A step
/// carries its call's fields in `args` (contract `AutomationCompatibleCall`).
pub(super) fn root_commands(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if object.get("tool").and_then(Value::as_str) == Some("command")
                && let Some(Value::Object(input)) = object.get_mut("args")
            {
                input.insert("run_as".into(), json!("root"));
            }
            object.values_mut().for_each(root_commands);
        }
        Value::Array(values) => values.iter_mut().for_each(root_commands),
        _ => {}
    }
}
