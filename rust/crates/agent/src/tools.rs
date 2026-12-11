//! Tool definitions as the model sees them, and their calls (architecture.md §4.4).
//!
//! Runtime tools are projected from the contract's generated definitions: the root becomes
//! `{action, input}` (Anthropic rejects a top-level `oneOf`), or the input itself for a tool
//! with one action, the fields the agent fixes are hidden, and the descriptions are this
//! module's own.

use crate::diff;
use crate::provider::{ToolCall, ToolSpec};
use crate::runner::{BoxFuture, Control, ToolOutput, Tools};
use contract::{
    ErrorCode, PUBLIC_REQUEST_OVERHEAD, PublicError, ToolOutcome, UuidV4, WEB_SEARCH_OPERATION,
    WebSearchInput, WebSearchResult,
};
use domain::DomainError;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// Fields the agent fixes: root identity, task mode, and the internal screen lease.
const HIDDEN_FIELDS: [&str; 3] = ["run_as", "as_task", "lease_id"];
/// The root deadline, the agent's default for commands (architecture.md §4.4).
const COMMAND_TIMEOUT_MS: u64 = 3_600_000;
const TASK_POLL: Duration = Duration::from_millis(500);
const SEARCH_SCRIPT_TIMEOUT: Duration = Duration::from_secs(20);
const SEARCH_TASK_SETTLE: Duration = Duration::from_secs(5);
const TERMINAL_TASK_STATES: [&str; 4] = ["completed", "failed", "cancelled", "interrupted"];

/// The Runtime tools offered to the model, their actions and descriptions. `context`,
/// `filesystem.archive` and `visual.lease` are not offered (agent.md §3.1).
const RUNTIME_TOOLS: [(&str, &[&str], &str); 7] = [
    (
        "filesystem",
        &["inspect", "read", "write", "manage", "download"],
        "Files anywhere on the device, as root. inspect: metadata or a directory listing. read: \
         text or base64; page with offset until truncated is false. write: create a new file, \
         replace a whole file, or edit exact text (prefer edit for changes; writes are shown to \
         the user as a diff). manage: move, copy, delete, mkdir (modes and owners: use a \
         command). download: fetch a URL to a file as a background task.",
    ),
    (
        "command",
        &["run"],
        "Run a shell command as root (sh). Waits for the result up to \
         the foreground limit; a command still running after that continues as a background task \
         and its task_id is returned: follow it with task_control, never start it again. No \
         interactive input.",
    ),
    (
        "visual",
        &["observe", "view", "interact"],
        "The screen. observe: UI nodes with text, description, id or an action (layout-only \
         nodes are left out and counted), bounds as [left, top, right, bottom], flags only when \
         set; and a screenshot when the model can see images. view: look at an image file or a region. interact: tap or \
         long_press using observation_id, x, y (bounds center from the latest observation), swipe \
         using observation_id, from_x, from_y, to_x, to_y, type text (tap the editor first; \
         include observation_id), or press keys; observe again afterwards to confirm.",
    ),
    (
        "android",
        &["package", "launch", "intent", "clipboard", "notification"],
        "Packages (list, details), launching apps and activities, sending intents, the clipboard \
         and posted notifications.",
    ),
    (
        "automation",
        &["list", "get", "save", "set_enabled", "delete", "run"],
        "Automations that run without a conversation: triggers (time, interval, calendar rules, \
         events) and steps (tool calls, conditions, loops, delays). Read the current record and \
         pass its revision when saving or deleting. run starts one now and returns a task_id.",
    ),
    (
        "task_control",
        &["list", "get", "cancel"],
        "Background tasks (long commands, downloads, captures, automation runs): list them, get \
         one's state, output and result, or cancel it. A cancel is confirmed only by a terminal \
         state.",
    ),
    (
        "network",
        &["inspect", "capture", "packet", "diagnose"],
        "Network interfaces and routes, connectivity diagnosis (connectivity, DNS, TCP, TLS, \
         route), packet capture as a background task, and packet injection.",
    ),
];

/// The tools the agent subsystem implements, their actions and descriptions; the schemas are
/// the contract's (`contract::agent_tool_schema`).
const AGENT_TOOLS: [(&str, &[&str], &str); 5] = [
    (
        "ask_user",
        &["ask"],
        "Ask the user a question and wait for the answer. Give short options when the choice is \
         closed; the user can always answer in their own words. Not available in automation runs.",
    ),
    (
        "skill",
        &["load"],
        "Load a skill listed in the system prompt: its SKILL.md, or a file it refers to.",
    ),
    (
        "fetch",
        &["get"],
        "Fetch a web page or text resource over http(s); HTML comes back as Markdown, cut at 64 KB.",
    ),
    (
        WEB_SEARCH_OPERATION,
        &["query"],
        "Search the web by query. Returns result titles, HTTP(S) URLs and snippets.",
    ),
    (
        "session",
        &[
            "list", "read", "create", "rename", "compact", "stop", "delete",
        ],
        "Other conversations on this device. list: all of them. read: a conversation's summary \
         and latest records, this one without id; seq gives one record (a folded output's); \
         wait_ms first waits for its run to end. create: start a new conversation that runs on \
         its own; for its result, read it with wait_ms instead of sleeping. rename. compact: \
         summarize a conversation (your own one after this turn ends). stop: stop another \
         conversation's run. delete: delete another conversation for good (stop it first if it \
         runs).",
    ),
];

/// Text a skill file or fetched page may contribute.
pub const TEXT_LIMIT_BYTES: usize = 65_536;

/// Runtime tools whose inputs are large and seldom needed (automation's step tree, network's
/// packets): offered with their actions only, the inputs fetched by a `describe` call (owner,
/// 2026-12-07; about a third of every request's fixed tokens).
const DESCRIBED_ON_DEMAND: [&str; 2] = ["automation", "network"];
const DESCRIBE: &str = "describe";

/// A Runtime tool's generated `{oneOf: [{action, input}]}` schema.
fn runtime_schema(tool: &str) -> Result<Value, DomainError> {
    let generated = runtime::tool_definitions()
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "tool definitions are invalid"))?;
    generated
        .as_array()
        .and_then(|tools| tools.iter().find(|definition| definition["name"] == tool))
        .map(|definition| definition["inputSchema"].clone())
        .ok_or_else(|| DomainError::new(ErrorCode::InternalError, "a Runtime tool is missing"))
}

/// The answer to `describe` on a tool described on demand: each action's input schema as the
/// tool checks it, or only `only`'s.
fn describe(tool: &str, actions: &[&str], only: Option<&str>) -> Result<Value, String> {
    let schema = runtime_schema(tool).map_err(|error| error.reason.to_owned())?;
    let mut inputs = Map::new();
    for action in actions.iter().filter(|action| only.is_none_or(|only| only == **action)) {
        let projected = project(tool, &[action], &schema).map_err(|error| error.reason.to_owned())?;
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

/// Every tool definition the model may receive, Runtime tools first.
pub fn tool_specs() -> Result<Vec<ToolSpec>, DomainError> {
    let mut specs = Vec::new();
    for (name, actions, description) in RUNTIME_TOOLS {
        if DESCRIBED_ON_DEMAND.contains(&name) {
            let mut offered = actions.to_vec();
            offered.push(DESCRIBE);
            specs.push(ToolSpec {
                name: name.to_owned(),
                description: format!(
                    "{description} Inputs are not listed here: before the first other call in a \
                     conversation, call action describe (input {{\"action\": NAME}} for one \
                     action) and follow the schema it returns."
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": offered},
                        "input": {"type": "object", "description": "As describe returns for the action."},
                    },
                    "required": ["action"],
                    "additionalProperties": false,
                }),
            });
            continue;
        }
        specs.push(ToolSpec {
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema: project(name, actions, &runtime_schema(name)?)?,
        });
    }
    for (name, actions, description) in AGENT_TOOLS {
        let schema = contract::agent_tool_schema(name).ok_or_else(|| {
            DomainError::new(ErrorCode::InternalError, "an agent tool schema is missing")
        })?;
        let schema = serde_json::to_value(schema).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "an agent tool schema is invalid")
        })?;
        specs.push(ToolSpec {
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema: project(name, actions, &schema)?,
        });
    }
    Ok(specs)
}

/// One generated `{oneOf: [{action: const, input: $ref}]}` schema as `{action, input}`.
fn project(tool: &str, actions: &[&str], schema: &Value) -> Result<Value, DomainError> {
    let invalid = || {
        DomainError::new(
            ErrorCode::InternalError,
            "a generated tool schema is unexpected",
        )
    };
    let mut inputs = Vec::new();
    for action in actions {
        let branch = schema["oneOf"]
            .as_array()
            .and_then(|branches| {
                branches.iter().find(|branch| {
                    branch.pointer("/properties/action/const") == Some(&json!(action))
                })
            })
            .ok_or_else(invalid)?;
        inputs.push(
            branch
                .pointer("/properties/input")
                .cloned()
                .ok_or_else(invalid)?,
        );
    }
    let mut definitions = schema["$defs"].as_object().cloned().unwrap_or_default();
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
        let root = match input
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|reference| reference.strip_prefix("#/$defs/"))
        {
            Some(name) => definitions.get(name).cloned(),
            None => Some(input.clone()),
        };
        if let Some(mut root) =
            root.filter(|root| root["type"] == "object" && root["properties"].is_object())
        {
            hide_fields(&mut root);
            let used = referenced_definitions(&root, &definitions);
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
    let used = referenced_definitions(&projected, &definitions);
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
fn referenced_definitions(root: &Value, definitions: &Map<String, Value>) -> BTreeSet<String> {
    fn collect(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(object) => {
                if let Some(name) = object
                    .get("$ref")
                    .and_then(Value::as_str)
                    .and_then(|reference| reference.strip_prefix("#/$defs/"))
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
    collect(root, &mut pending);
    while let Some(name) = pending.pop() {
        if used.insert(name.clone())
            && let Some(definition) = definitions.get(&name)
        {
            collect(definition, &mut pending);
        }
    }
    used
}

/// The daemon's Runtime, as the agent reaches it.
pub trait ScreenLease: Send + Sync {
    fn id(&self) -> &UuidV4;
}

pub trait RuntimePort: Send + Sync {
    fn acquire_screen(&self) -> BoxFuture<'_, Result<Option<Box<dyn ScreenLease>>, DomainError>> {
        Box::pin(async { Ok(None) })
    }

    /// Calls one daemon tool. Blocks.
    fn call(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolCallError>;
    /// The bytes and MIME type of a Runtime image artifact. Blocks.
    fn read_image(&self, image_ref: &str) -> Result<(Vec<u8>, String), DomainError>;
    /// The frontend browser's search response. Blocks until the link answers or times out.
    fn web_search(&self, _input: WebSearchInput) -> Result<Vec<WebSearchResult>, DomainError> {
        Err(DomainError::new(
            ErrorCode::CapabilityUnavailable,
            "frontend web search is unavailable",
        ))
    }
}

#[derive(Debug)]
pub enum ToolCallError {
    Tool(PublicError),
    Host(DomainError),
}

/// Runtime tool calls for one session's turn.
pub struct RuntimeTools {
    pub port: Arc<dyn RuntimePort>,
    /// The session's `blobs/`, where screenshots are copied.
    pub blobs: PathBuf,
    /// How long a command is waited for before it continues as a background task.
    pub foreground_wait: Duration,
    /// The agent's workspace: where a command runs when the call names no `cwd`.
    pub workspace: Option<String>,
}

impl Tools for RuntimeTools {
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

impl RuntimeTools {
    pub(crate) async fn dispatch(
        &self,
        call: &ToolCall,
        control: &Control,
        screen: Option<&UuidV4>,
    ) -> Result<ToolOutput, String> {
        let Some((_, actions, _)) = RUNTIME_TOOLS.iter().find(|(name, ..)| *name == call.name)
        else {
            return Err(format!("unknown tool {:?}", call.name));
        };
        let Value::Object(arguments) = &call.arguments else {
            return Err("arguments must be a JSON object".into());
        };
        // A tool with one action needs no name for it; models drop the single-value field.
        let action = match arguments.get("action").and_then(Value::as_str) {
            Some(action) => action,
            None if actions.len() == 1 => actions[0],
            None => "",
        };
        if action == DESCRIBE && DESCRIBED_ON_DEMAND.contains(&call.name.as_str()) {
            let only = call_input(arguments)
                .get("action")
                .and_then(Value::as_str)
                .map(str::to_owned);
            return Ok(ToolOutput {
                outcome: ToolOutcome::Ok,
                output: describe(&call.name, actions, only.as_deref())?,
                images: Vec::new(),
                diffs: Vec::new(),
            });
        }
        if !actions.contains(&action) {
            return Err(format!(
                "{} has no action {action:?}; use one of {actions:?}",
                call.name
            ));
        }
        let mut input = call_input(arguments);
        if let Value::String(text) = &input
            && let Some(wrapped) = string_input(&call.name, action, text)
        {
            input = wrapped;
        }
        if !input.is_object() {
            return Err(match input_shape(&call.name, action) {
                Some(shape) => format!(
                    "input must be a JSON object; {}.{action} input: {shape}",
                    call.name
                ),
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
                self.follow_task(started, control, Some(self.foreground_wait))
                    .await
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
                let source =
                    target_path(&input["source"]).or_else(|| target_path(&input["target"]));
                let destination = target_path(&input["destination"]);
                let mut output = self.answer(&call.name, action, input).await?;
                if output.outcome == ToolOutcome::Ok
                    && matches!(operation.as_str(), "move" | "copy" | "delete")
                    && let Some(source) = source
                {
                    output.diffs.push((
                        source,
                        contract::FileChange::Operation {
                            operation,
                            destination,
                        },
                    ));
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
            Ok(result) => ToolOutput {
                outcome: ToolOutcome::Ok,
                output: result,
                images: Vec::new(),
                diffs: Vec::new(),
            },
            Err(error) => ToolOutput {
                outcome: ToolOutcome::Error,
                output: json!(error),
                images: Vec::new(),
                diffs: Vec::new(),
            },
        })
    }

    /// One backend call: its result, or the error it reported as text.
    async fn request(&self, tool: &str, action: &str, input: Value) -> Result<Value, String> {
        // Keep the existing model input limit after removing the request envelope.
        let size = serde_json::to_vec(&input)
            .map_err(|error| error.to_string())?
            .len();
        if size + tool.len() + action.len() + PUBLIC_REQUEST_OVERHEAD > runtime::UI_ENVELOPE_LIMIT_BYTES
        {
            return Err(json!(PublicError::new(ErrorCode::ResourceLimit, "contract.request"))
                .to_string());
        }
        let port = Arc::clone(&self.port);
        let (tool_name, action_name) = (tool.to_owned(), action.to_owned());
        let result = tokio::task::spawn_blocking(move || port.call(&tool_name, &action_name, input))
            .await
            .map_err(|_| "the Runtime call was abandoned".to_owned())?;
        match result {
            Ok(result) => Ok(result),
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
            return Ok(ToolOutput {
                outcome: ToolOutcome::Ok,
                output: started,
                images: Vec::new(),
                diffs: Vec::new(),
            });
        };
        let mut guard = CancelOnDrop {
            port: Arc::clone(&self.port),
            task_id: Some(task_id.clone()),
        };
        let deadline = foreground_wait.map(|wait| Instant::now() + wait);
        loop {
            let task = self
                .request("task_control", "get", json!({"task_id": task_id}))
                .await?;
            let state = task["state"].as_str().unwrap_or_default();
            if TERMINAL_TASK_STATES.contains(&state) {
                guard.task_id = None;
                let succeeded =
                    state == "completed" && task.pointer("/result/exit_code") == Some(&json!(0));
                return Ok(ToolOutput {
                    outcome: if succeeded {
                        ToolOutcome::Ok
                    } else {
                        ToolOutcome::Error
                    },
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
        skills: &[crate::catalog::Skill],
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
            self.search_script(skill, script, &input.query, control)
                .await
        } else {
            let port = Arc::clone(&self.port);
            tokio::select! {
                result = tokio::task::spawn_blocking(move || port.web_search(input)) => result
                    .map_err(|_| "the frontend search was abandoned".to_owned())?
                    .map_err(|error| error.peer_reason.unwrap_or_else(|| error.reason.to_owned())),
                () = control.wait_stop() => return Err("the user stopped the search".into()),
            }
        }
        .map_err(|reason| {
            if control.stopped() {
                reason
            } else {
                format!(
                    "web search is unavailable ({reason}); you can use fetch to open a search page directly"
                )
            }
        })?;
        validate_search_results(results)
    }

    async fn search_script(
        &self,
        skill: &crate::catalog::Skill,
        script: &str,
        query: &str,
        control: &Control,
    ) -> Result<Vec<WebSearchResult>, String> {
        if control.stopped() {
            return Err("the user stopped the search".into());
        }
        let root = skill
            .dir
            .canonicalize()
            .map_err(|error| format!("cannot resolve search skill: {error}"))?;
        let path = root.join(script).canonicalize().map_err(|error| {
            format!("cannot resolve search script in {:?}: {error}", skill.name)
        })?;
        if !path.starts_with(&root) || !path.is_file() {
            return Err("web_search must name a file inside the skill".into());
        }
        let path = path.to_str().ok_or("the search script path is not UTF-8")?;
        let command = format!(
            "exec /system/bin/sh {} {}",
            shell_arg(path),
            shell_arg(query)
        );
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
        let output = tokio::time::timeout(
            SEARCH_SCRIPT_TIMEOUT + SEARCH_TASK_SETTLE,
            self.follow_task(task, control, None),
        )
        .await
        .map_err(|_| format!("search skill {:?} did not finish in time", skill.name))??;
        if output.outcome != ToolOutcome::Ok || output.output["exit_code"] != json!(0) {
            let details = output.output["stderr"]
                .as_str()
                .or_else(|| output.output["error"]["message"].as_str())
                .unwrap_or("the script did not exit successfully");
            return Err(format!(
                "search skill {:?} failed: {}",
                skill.name,
                cut(details.to_owned(), 1024)
            ));
        }
        if output.output["stdout_truncated"] == true || output.output["stdout_path"].is_string() {
            return Err(format!(
                "search skill {:?} returned too much output",
                skill.name
            ));
        }
        let text = output.output["stdout"]
            .as_str()
            .ok_or("the search script returned no standard output")?;
        serde_json::from_str(text).map_err(|error| {
            format!(
                "search skill {:?} did not return a JSON array of results: {error}",
                skill.name
            )
        })
    }

    async fn copy_image(&self, image_ref: &str) -> Result<String, String> {
        let port = Arc::clone(&self.port);
        let blobs = self.blobs.clone();
        let image_ref = image_ref.to_owned();
        tokio::task::spawn_blocking(move || {
            let (bytes, mime) = port
                .read_image(&image_ref)
                .map_err(|error| format!("cannot read the screenshot: {}", error.reason))?;
            let extension = crate::store::screenshot_extension(&mime)
                .ok_or_else(|| format!("unsupported screenshot type {mime}"))?;
            let name = format!("{}.{extension}", uuid::Uuid::new_v4().simple());
            std::fs::write(blobs.join(&name), bytes)
                .map_err(|error| format!("cannot keep the screenshot: {error}"))?;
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
        let url = reqwest::Url::parse(&result.url)
            .map_err(|_| "search returned an invalid result URL")?;
        if result.title.trim().is_empty()
            || !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
        {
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
    port: Arc<dyn RuntimePort>,
    task_id: Option<String>,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let Some(task_id) = self.task_id.take() else {
            return;
        };
        let port = Arc::clone(&self.port);
        // The stop that dropped this call has already been recorded; the cancel's outcome
        // shows in the task list.
        std::thread::spawn(move || {
            let _ = port.call("task_control", "cancel", json!({"task_id": task_id}));
        });
    }
}

/// What a finished command tells the model: its exit code and output, the references of output
/// too long to inline, and for a command that did not complete, its state and error. The
/// task's bookkeeping (ids, times, executor) is repeated in every later request and helps no
/// decision, so it stays out.
fn command_result(task: &Value) -> Value {
    let mut out = Map::new();
    if task["state"] != "completed" {
        out.insert("state".into(), task["state"].clone());
        if let Some(error) = task.get("error").filter(|error| !error.is_null()) {
            out.insert("error".into(), error.clone());
        }
    }
    let result = &task["result"];
    for key in [
        "exit_code",
        "stdout",
        "stderr",
        "stdout_path",
        "stderr_path",
    ] {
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

/// Node flags that mean the model can act on a node.
const ACTION_FLAGS: [&str; 5] = ["clickable", "long_clickable", "scrollable", "editable", "checkable"];

/// What the model reads of a screen observation (owner, 2026-12-07): the nodes it can name or
/// act on, flags only when set (`enabled` only when not), bounds as `[left, top, right,
/// bottom]` and class names without their package. Layout containers with no text, id or action
/// are left out and counted; a page of them cost about 10 KB for a few dozen nodes.
fn compact_observation(result: &mut Value) {
    let foreground = result
        .pointer("/foreground/package")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let Some(nodes) = result.get_mut("nodes").and_then(Value::as_array_mut) else {
        return;
    };
    let total = nodes.len();
    let kept: Vec<Value> = nodes
        .drain(..)
        .filter_map(|node| {
            let Value::Object(node) = node else {
                return None;
            };
            let named = ["text", "content_description", "resource_id"]
                .iter()
                .any(|key| node.get(*key).and_then(Value::as_str).is_some_and(|value| !value.is_empty()));
            let acts = ACTION_FLAGS.iter().any(|flag| node.get(*flag) == Some(&Value::Bool(true)));
            if !named && !acts {
                return None;
            }
            let mut compact = Map::new();
            for (key, value) in node {
                match (key.as_str(), value) {
                    ("enabled", Value::Bool(true)) => {}
                    ("enabled", Value::Bool(false)) => {
                        compact.insert(key, Value::Bool(false));
                    }
                    (_, Value::Bool(false)) => {}
                    ("class_name", Value::String(name)) => {
                        let short = name.rsplit('.').next().unwrap_or(&name).to_owned();
                        compact.insert(key, Value::String(short));
                    }
                    ("package_name", Value::String(package))
                        if foreground.as_deref() == Some(package.as_str()) => {}
                    ("bounds", bounds) => {
                        let edge = |side: &str| bounds.get(side).cloned().unwrap_or(Value::Null);
                        compact.insert(
                            key,
                            json!([edge("left"), edge("top"), edge("right"), edge("bottom")]),
                        );
                    }
                    (_, value) => {
                        compact.insert(key, value);
                    }
                }
            }
            Some(Value::Object(compact))
        })
        .collect();
    let omitted = total - kept.len();
    *nodes = kept;
    if omitted > 0 {
        result["nodes_omitted"] = json!(omitted);
    }
}

/// A call's input: its `input` object, or, when the model put the fields at the top level
/// instead, those fields without `action`.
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

/// The input schema of one action of a Runtime or agent tool, as the generated definitions
/// give it (`{oneOf: [{action: const, input}]}`), with a top-level reference resolved.
fn action_input_schema(tool: &str, action: &str) -> Option<Value> {
    let schema = match contract::agent_tool_schema(tool) {
        Some(schema) => serde_json::to_value(schema).ok()?,
        None => runtime::tool_definitions()
            .ok()?
            .as_array()?
            .iter()
            .find(|definition| definition["name"] == tool)?["inputSchema"]
            .clone(),
    };
    let branch = schema["oneOf"]
        .as_array()?
        .iter()
        .find(|branch| branch.pointer("/properties/action/const") == Some(&json!(action)))?;
    let input = branch.pointer("/properties/input")?;
    Some(
        match input["$ref"]
            .as_str()
            .and_then(|r| r.strip_prefix("#/$defs/"))
        {
            Some(name) => schema["$defs"][name].clone(),
            None => input.clone(),
        },
    )
}

/// An input given as a bare string (`{"input": "ls -l"}`) is the value of the action's only
/// required field when that field is a string. A string holding a JSON object is that object,
/// written as text by the model: as a command it would run `{"command": …}` as root.
fn string_input(tool: &str, action: &str, text: &str) -> Option<Value> {
    if let Ok(object @ Value::Object(_)) = serde_json::from_str::<Value>(text) {
        return Some(object);
    }
    let schema = action_input_schema(tool, action)?;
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
    field["type"].as_str().or_else(|| {
        field["type"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .find(|kind| *kind != "null")
    })
}

/// Top-level input values the model wrote as strings although the schema wants a number, a
/// boolean, an array or an object (`"timeout_ms": "30000"`, `"options": "[\"a\"]"`) become
/// that value; anything that does not parse is left for the tool to refuse.
fn coerce_input(tool: &str, action: &str, input: &mut Value) {
    let Some(schema) = action_input_schema(tool, action) else {
        return;
    };
    let (Some(fields), Value::Object(values)) = (schema["properties"].as_object(), input) else {
        return;
    };
    for (name, value) in values.iter_mut() {
        let (Some(kind), Value::String(text)) = (fields.get(name).and_then(declared_type), &*value)
        else {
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
            "array" => serde_json::from_str::<Value>(text)
                .ok()
                .filter(Value::is_array),
            "object" => serde_json::from_str::<Value>(text)
                .ok()
                .filter(Value::is_object),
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
fn file_targets(tool: &str, input: &mut Value) {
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
fn input_shape(tool: &str, action: &str) -> Option<String> {
    let input = &action_input_schema(tool, action)?;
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
                .or_else(|| {
                    field["$ref"]
                        .as_str()
                        .map(|r| r.trim_start_matches("#/$defs/").to_owned())
                })
                .unwrap_or_else(|| "object".to_owned());
            let mark = if required.contains(&name.as_str()) {
                " (required)"
            } else {
                ""
            };
            format!("{name}: {kind}{mark}")
        })
        .collect();
    Some(format!(
        "{{\"action\": \"{action}\", \"input\": {{{}}}}}",
        fields.join(", ")
    ))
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
    if let Some(actions) = AGENT_TOOLS
        .iter()
        .find(|(name, ..)| *name == call.name)
        .map(|(_, actions, _)| *actions)
        && let Value::Object(object) = &mut arguments
        && let Some(Value::String(text)) = object.get("input").cloned()
    {
        let action = object
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or(actions[0])
            .to_owned();
        if let Some(wrapped) = string_input(&call.name, &action, &text) {
            object.insert("input".into(), wrapped);
        }
    }
    if let Some(actions) = AGENT_TOOLS
        .iter()
        .find(|(name, ..)| *name == call.name)
        .map(|(_, actions, _)| *actions)
        && actions.len() == 1
        && let Value::Object(object) = &mut arguments
        && !object.contains_key("action")
    {
        object.insert("action".into(), json!(actions[0]));
    }
    if let Value::Object(object) = &mut arguments
        && let Some(action) = object
            .get("action")
            .and_then(Value::as_str)
            .map(str::to_owned)
        && let Some(input) = object.get_mut("input")
    {
        coerce_input(&call.name, &action, input);
    }
    serde_json::from_value(arguments.clone()).map_err(|error| {
        let (field, reason) =
            contract::diagnose_agent_tool_error(&call.name, &arguments, &error.to_string());
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let operation = if action.is_empty() {
            call.name.clone()
        } else {
            format!("{}.{action}", call.name)
        };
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
pub fn load_skill(
    skills: &[crate::catalog::Skill],
    name: &str,
    file: Option<&str>,
) -> Result<String, Value> {
    let skill_error = |code: contract::ErrorCode, field: Option<&str>, reason: String| {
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
        skill_error(
            contract::ErrorCode::NotFound,
            None,
            format!("no available skill is named {name:?}"),
        )
    })?;
    let relative = file.unwrap_or(crate::catalog::SKILL_FILE);
    if Path::new(relative).is_absolute() || relative.split(['/', '\\']).any(|part| part == "..") {
        return Err(skill_error(
            contract::ErrorCode::InvalidArgument,
            Some("file"),
            "file must be a path inside the skill".to_owned(),
        ));
    }
    std::fs::read_to_string(skill.dir.join(relative))
        .map(|text| cut(text, TEXT_LIMIT_BYTES))
        .map_err(|error| {
            let code = if error.kind() == std::io::ErrorKind::NotFound {
                contract::ErrorCode::NotFound
            } else {
                contract::ErrorCode::IoError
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
        .map_err(|error| format!("fetch failed: {}", crate::provider::error_chain(&error)))?;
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
        return Err(format!(
            "{url} is not text ({content_type}); use filesystem download"
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("fetch failed: {}", crate::provider::error_chain(&error)))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > DOWNLOAD_LIMIT {
            body.truncate(DOWNLOAD_LIMIT);
            break;
        }
    }
    let text = String::from_utf8_lossy(&body).into_owned();
    let html = content_type.contains("html")
        || (content_type.is_empty() && text.trim_start().starts_with('<'));
    let text = if html {
        htmd::convert(&text).map_err(|error| format!("cannot convert the page: {error}"))?
    } else {
        text
    };
    let heading = if status.is_success() {
        String::new()
    } else {
        format!("HTTP {status}\n\n")
    };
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
    format!(
        "{}\n\n[cut at {limit} bytes of {}]",
        &text[..end],
        text.len()
    )
}

/// The path a `FileTarget` names, when it names one (not a content URI).
fn target_path(target: &Value) -> Option<String> {
    (target["type"] == "path")
        .then(|| target["value"].as_str().map(str::to_owned))
        .flatten()
}

/// Command steps inside an automation run as root, as the agent's own commands do. A step
/// carries its call's fields in `args` (contract `AutomationCompatibleCall`).
fn root_commands(value: &mut Value) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// What the model receives: every tool definition and every `describe` answer.
    fn model_facing() -> Value {
        let tools = tool_specs()
            .unwrap()
            .into_iter()
            .map(|spec| {
                json!({"name": spec.name, "description": spec.description, "input_schema": spec.input_schema})
            })
            .collect::<Vec<_>>();
        let mut described = Map::new();
        for (name, actions, _) in RUNTIME_TOOLS {
            if DESCRIBED_ON_DEMAND.contains(&name) {
                described.insert(name.to_owned(), describe(name, actions, None).unwrap());
            }
        }
        json!({"tools": tools, "describe": described})
    }

    /// The definitions change only on purpose: rewrite the fixture with
    /// `cargo test -p agent --lib write_model_facing -- --ignored` and review its diff.
    #[test]
    fn the_model_facing_definitions_match_the_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/model-tools.json"
        )))
        .unwrap();
        assert!(model_facing() == fixture);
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
        let mut copy = json!({"operation": "copy", "source": "content://media/1", "destination": {"type": "path", "value": "/b"}});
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
        for name in DESCRIBED_ON_DEMAND {
            let spec = specs.iter().find(|spec| spec.name == name).unwrap();
            assert!(spec.input_schema.get("$defs").is_none(), "{name}");
            assert!(spec.input_schema.to_string().len() < 1_000, "{name}");
            assert!(
                spec.input_schema["properties"]["action"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(DESCRIBE))
            );
        }
        let all = describe("automation", &["list", "get", "save", "set_enabled", "delete", "run"], None).unwrap();
        assert_eq!(all["inputs"].as_object().unwrap().len(), 6);
        let save = describe("automation", &["list", "get", "save", "set_enabled", "delete", "run"], Some("save")).unwrap();
        let text = save["inputs"]["save"].to_string();
        assert!(text.contains("trigger") && text.contains("$defs"), "{text}");
        assert!(describe("network", &["inspect"], Some("nope")).is_err());
    }

    #[test]
    fn an_observation_keeps_what_the_model_can_name_or_act_on() {
        let bounds = json!({"left": 0, "top": 10, "right": 100, "bottom": 60});
        let mut result = json!({
            "observation_id": "o",
            "foreground": {"package": "com.example"},
            "nodes": [
                {"class_name": "android.widget.FrameLayout", "package_name": "com.example",
                 "bounds": bounds, "clickable": false, "enabled": true, "focused": false},
                {"text": "OK", "class_name": "android.widget.Button", "package_name": "com.example",
                 "bounds": bounds, "clickable": true, "enabled": true, "checked": false},
                {"class_name": "android.view.View", "package_name": "com.android.systemui",
                 "bounds": bounds, "scrollable": true, "enabled": false},
            ],
        });
        compact_observation(&mut result);
        assert_eq!(
            result["nodes"],
            json!([
                {"text": "OK", "class_name": "Button", "bounds": [0, 10, 100, 60], "clickable": true},
                {"class_name": "View", "package_name": "com.android.systemui",
                 "bounds": [0, 10, 100, 60], "scrollable": true, "enabled": false},
            ])
        );
        assert_eq!(result["nodes_omitted"], 1);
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
                assert!(
                    !text.contains(&format!("\"{hidden}\"")),
                    "{} shows {hidden}",
                    spec.name
                );
            }
            assert!(
                !text.contains("archive") && !text.contains("VisualLeaseInput"),
                "{}",
                spec.name
            );
            // Every reference resolves inside the projected schema.
            let mut used = Vec::new();
            let definitions = schema["$defs"].as_object().cloned().unwrap_or_default();
            for name in referenced_definitions(schema, &Map::new()) {
                used.push(name.clone());
                assert!(
                    definitions.contains_key(&name),
                    "{} misses {name}",
                    spec.name
                );
            }
            assert!(
                definitions
                    .keys()
                    .all(|name| referenced_definitions(schema, &definitions).contains(name))
            );
            assert!(!spec.description.is_empty());
        }
        // One action: the arguments are the input itself.
        let command = &specs[1].input_schema;
        assert!(command["properties"].get("action").is_none());
        assert_eq!(command["required"], json!(["command"]));
        assert_eq!(
            command["properties"]["timeout_ms"]["default"],
            COMMAND_TIMEOUT_MS
        );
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
                && visual.description.contains("observation_id, from_x, from_y, to_x, to_y"),
            "{}",
            visual.description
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
        assert_eq!(
            call_input(wrapped.as_object().unwrap()),
            json!({"command": "id"})
        );
        let call = ToolCall {
            id: "c".into(),
            name: "fetch".into(),
            arguments: json!({"url": "https://example.com"}),
        };
        assert_eq!(
            parse_call::<contract::FetchCall>(&call).unwrap(),
            contract::FetchCall::Get(contract::FetchGetInput {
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
            parse_call::<contract::AskUserCall>(&ask).unwrap(),
            contract::AskUserCall::Ask(contract::AskUserInput {
                question: "Which?".into(),
                options: vec!["Via".into(), "Jelly".into()],
            })
        );
        assert_eq!(
            string_input("command", "run", "ls -l"),
            Some(json!({"command": "ls -l"}))
        );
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
        assert!(parse_call::<contract::FetchCall>(&encoded).is_ok());
        let bare = ToolCall {
            id: "f".into(),
            name: "fetch".into(),
            arguments: json!({"input": "https://example.com"}),
        };
        assert!(parse_call::<contract::FetchCall>(&bare).is_ok());
        let mut input = json!({"command": "id", "timeout_ms": "30000", "cwd": "123"});
        coerce_input("command", "run", &mut input);
        assert_eq!(
            input,
            json!({"command": "id", "timeout_ms": 30000, "cwd": "123"})
        );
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
        let call: contract::AutomationCompatibleCall =
            serde_json::from_value(children[0].clone()).unwrap();
        assert!(matches!(
            call,
            contract::AutomationCompatibleCall::Command { .. }
        ));
    }

    /// A Runtime whose command never finishes, recording each request.
    struct EndlessCommand(std::sync::Mutex<Vec<String>>);

    impl RuntimePort for EndlessCommand {
        fn call(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolCallError> {
            self.0.lock().unwrap().push(format!("{tool}.{action}"));
            if let Some(cwd) = input["cwd"].as_str() {
                self.0.lock().unwrap().push(format!("cwd={cwd}"));
            }
            Ok(json!({"task_id": "t1", "state": "running"}))
        }

        fn read_image(&self, _: &str) -> Result<(Vec<u8>, String), DomainError> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn direct_calls_preserve_the_model_input_limit() {
        let port = Arc::new(EndlessCommand(std::sync::Mutex::default()));
        let tools = RuntimeTools {
            port: port.clone(),
            blobs: PathBuf::new(),
            foreground_wait: Duration::ZERO,
            workspace: None,
        };
        let old_request = |input: &Value| json!({
            "protocol_version": contract::PROTOCOL_VERSION,
            "request_id": "00000000-0000-4000-8000-000000000001",
            "payload": {"tool": "command", "action": "run", "input": input},
        });
        let input_overhead = old_request(&json!({"command": "\n"})).to_string().len();
        let padding = "x".repeat(runtime::UI_ENVELOPE_LIMIT_BYTES - input_overhead);
        let at_limit = json!({"command": format!("{padding}\n")});
        let over_limit = json!({"command": format!("{padding}\n!")});
        assert_eq!(old_request(&at_limit).to_string().len(), runtime::UI_ENVELOPE_LIMIT_BYTES);
        assert!(tools.request("command", "run", at_limit).await.is_ok());
        let error = tools.request("command", "run", over_limit).await.unwrap_err();
        assert_eq!(serde_json::from_str::<Value>(&error).unwrap()["code"], "RESOURCE_LIMIT");
        assert_eq!(*port.0.lock().unwrap(), ["command.run"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_cancels_the_command_it_finds_running() {
        let port = Arc::new(EndlessCommand(std::sync::Mutex::default()));
        let tools = RuntimeTools {
            port: port.clone(),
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
        assert_eq!(
            calls.last().map(String::as_str),
            Some("task_control.cancel")
        );
    }

    #[test]
    fn b5_agent_tool_invalid_arguments_report_field_and_reason() {
        fn check<T: serde::de::DeserializeOwned + std::fmt::Debug>(
            name: &str,
            arguments: Value,
            expected_field: &str,
        ) {
            let call = ToolCall {
                id: "call".into(),
                name: name.into(),
                arguments,
            };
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

        check::<contract::AskUserCall>("ask_user", json!({"options": ["a"]}), "question");
        check::<contract::SkillCall>("skill", json!({"action": "load", "input": {}}), "name");
        check::<contract::FetchCall>(
            "fetch",
            json!({"action": "get", "input": {"url": "https://a", "extra": 1}}),
            "extra",
        );
        check::<contract::WebSearchCall>(
            "web_search",
            json!({"action": "query", "input": {"limit": "ten"}}),
            "query",
        );
        check::<contract::SessionCall>(
            "session",
            json!({"action": "rename", "input": {"title": "ten"}}),
            "id",
        );
        check::<contract::SessionCall>(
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
        assert!(
            err["details"]["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("nonexistent-skill"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn b9_failed_web_search_suggests_fetch() {
        struct OfflineSearch;
        impl RuntimePort for OfflineSearch {
            fn call(&self, _: &str, _: &str, _: Value) -> Result<Value, ToolCallError> {
                unreachable!()
            }
            fn read_image(&self, _: &str) -> Result<(Vec<u8>, String), DomainError> {
                unreachable!()
            }
            fn web_search(&self, _: WebSearchInput) -> Result<Vec<WebSearchResult>, DomainError> {
                Err(DomainError {
                    code: ErrorCode::IoError,
                    reason: "frontend failed",
                    os_error: None,
                    peer_reason: Some("Bing page failed to load (-2)".into()),
                })
            }
        }
        let tools = RuntimeTools {
            port: Arc::new(OfflineSearch),
            blobs: PathBuf::new(),
            foreground_wait: Duration::from_secs(1),
            workspace: None,
        };
        let err = tools
            .web_search(
                &[],
                WebSearchInput {
                    query: "android".into(),
                },
                &Control::default(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("web search is unavailable"), "{err}");
        assert!(err.contains("Bing page failed to load (-2)"), "{err}");
        assert!(err.contains("fetch"), "{err}");
    }
}
