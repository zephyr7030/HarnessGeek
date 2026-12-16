use crate::{
    id::UuidV4,
    tools::{error::PublicError, payload::PublicPayload},
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

const MAX_VALIDATION_DEPTH: usize = 64;

#[derive(Deserialize)]
pub struct ModelTool {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub describe_on_demand: bool,
}

#[derive(Deserialize)]
struct Schemas {
    model: Vec<ModelTool>,
    public_request: Value,
    agent: BTreeMap<String, Value>,
    #[serde(rename = "$defs")]
    definitions: Map<String, Value>,
}

fn schemas() -> &'static Schemas {
    static SCHEMAS: OnceLock<Schemas> = OnceLock::new();
    SCHEMAS.get_or_init(|| serde_json::from_str(include_str!("schema.json")).expect("tool schema data must be valid"))
}

pub fn model_tools() -> &'static [ModelTool] {
    &schemas().model
}

pub fn backend_tool(tool: &str) -> Option<&'static Value> {
    definitions()["PublicPayload"]["oneOf"]
        .as_array()?
        .iter()
        .find(|variant| variant["properties"]["tool"]["const"].as_str() == Some(tool))
}

pub fn agent_tool(tool: &str) -> Option<&'static Value> {
    schemas().agent.get(tool)
}

pub fn actions(schema: &Value) -> impl Iterator<Item = &str> {
    action_branches(schema).map(|(action, _)| action)
}

fn action_branches(schema: &Value) -> impl Iterator<Item = (&str, &Value)> {
    schema["oneOf"].as_array().into_iter().flatten().filter_map(|branch| {
        Some((branch["properties"]["action"]["const"].as_str()?, branch.pointer("/properties/input")?))
    })
}

pub fn action_input<'a>(schema: &'a Value, action: &str) -> Option<&'a Value> {
    action_branches(schema).find_map(|(name, input)| (name == action).then_some(input))
}

pub fn resolved_action_input(tool: &str, action: &str) -> Option<&'static Value> {
    let input = action_input(agent_tool(tool).or_else(|| backend_tool(tool))?, action)?;
    match input["$ref"].as_str().and_then(|r| r.strip_prefix("#/$defs/")) {
        Some(name) => definitions().get(name),
        None => Some(input),
    }
}

pub fn definitions() -> &'static Map<String, Value> {
    &schemas().definitions
}

#[derive(Clone, Debug)]
struct SchemaFailure {
    path: String,
    reason: String,
    depth: usize,
}

impl SchemaFailure {
    fn at(path: impl Into<String>, reason: impl Into<String>) -> Self {
        let path = path.into();
        let depth = path_depth(&path);
        Self { path, reason: reason.into(), depth }
    }
}

fn path_depth(path: &str) -> usize {
    if path.is_empty() || path == "$" {
        return 0;
    }
    path.split('.').count() + path.matches('[').count()
}

/// Diagnose why `value` failed to deserialize as a `PublicRequest`, returning `(field_path, reason)`.
pub fn diagnose_public_request_error(value: &Value, serde_error: &str) -> (String, String) {
    diagnose(value, &schemas().public_request, "$", serde_error)
}

/// Parse a tool's arguments and preserve the field paths clients already receive.
pub fn decode_tool_call(tool: &str, action: &str, input: Value) -> Result<PublicPayload, PublicError> {
    let mut call = Value::Object(Map::from_iter([
        ("action".to_owned(), Value::String(action.to_owned())),
        ("input".to_owned(), input),
    ]));
    PublicPayload::decode(tool, &call).map_err(|error| {
        call["tool"] = Value::String(tool.to_owned());
        let (field, reason) = diagnose(&call, &definitions()["PublicPayload"], "payload", &error.to_string());
        PublicError::invalid_argument(tool_operation(tool, action), field, reason)
    })
}

pub fn tool_operation(tool: &str, action: &str) -> String {
    if backend_tool(tool).and_then(|schema| action_input(schema, action)).is_some() {
        format!("{tool}.{action}")
    } else {
        "contract.request".to_owned()
    }
}

/// Diagnose why an agent tool argument value (`{action, input}`) failed to deserialize, returning
/// `(field_path, reason)`.
pub fn diagnose_agent_tool_error(tool: &str, value: &Value, serde_error: &str) -> (String, String) {
    match agent_tool(tool) {
        Some(schema) => diagnose(value, schema, "$", serde_error),
        None => ("$".to_owned(), serde_error.to_owned()),
    }
}

fn diagnose(value: &Value, root_schema: &Value, root_path: &str, serde_error: &str) -> (String, String) {
    match validate_node(value, root_schema, definitions(), root_path, &BTreeSet::new(), 0) {
        Ok(()) => (root_path.to_owned(), serde_error.to_owned()),
        Err(failure) => (failure.path, failure.reason),
    }
}

fn join_path(base: &str, key: &str) -> String {
    if base.is_empty() || base == "$" { key.to_owned() } else { format!("{base}.{key}") }
}

fn resolve_ref<'a>(
    schema: &'a Value,
    defs: &'a Map<String, Value>,
    visited: &BTreeSet<String>,
) -> Option<(&'a str, &'a Value)> {
    let name = schema.get("$ref")?.as_str()?.strip_prefix("#/$defs/")?;
    if visited.contains(name) {
        return None;
    }
    defs.get(name).map(|resolved| (name, resolved))
}

fn effective_node<'a>(
    mut schema: &'a Value,
    defs: &'a Map<String, Value>,
    visited: &mut BTreeSet<String>,
) -> (Option<String>, &'a Value) {
    let mut last_name = None;
    while let Some((name, resolved)) = resolve_ref(schema, defs, visited) {
        visited.insert(name.to_owned());
        last_name = Some(name.to_owned());
        schema = resolved;
    }
    (last_name, schema)
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn validate_special_def(def_name: Option<&str>, value: &Value, path: &str) -> Result<(), SchemaFailure> {
    match def_name {
        Some("UuidV4") if value.as_str().is_some_and(|text| UuidV4::parse(text).is_err()) => {
            return Err(SchemaFailure::at(path, "must be a lowercase UUID v4"));
        }
        Some("ProtocolVersion1") if value.as_u64() != Some(1) => {
            return Err(SchemaFailure::at(path, "protocol_version must be 1"));
        }
        Some("True") if value.as_bool() != Some(true) => {
            return Err(SchemaFailure::at(path, "value must be true"));
        }
        _ => {}
    }
    Ok(())
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => true,
    }
}

fn check_type(schema: &Value, value: &Value, path: &str) -> Result<(), SchemaFailure> {
    let Some(ty) = schema.get("type") else {
        return Ok(());
    };
    match ty {
        Value::String(expected) => {
            if !type_matches(expected, value) {
                return Err(SchemaFailure::at(path, format!("expected {expected}, got {}", json_kind(value))));
            }
        }
        Value::Array(allowed) => {
            let names: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
            if !names.is_empty() && !names.iter().any(|expected| type_matches(expected, value)) {
                return Err(SchemaFailure::at(
                    path,
                    format!("expected {}, got {}", names.join(" or "), json_kind(value)),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_scalars(schema: &Value, value: &Value, path: &str) -> Result<(), SchemaFailure> {
    if let Some(expected) = schema.get("const")
        && value != expected
    {
        return Err(SchemaFailure::at(path, format!("expected {expected}, got {value}")));
    }
    if let Some(Value::Array(allowed)) = schema.get("enum")
        && !allowed.contains(value)
    {
        let rendered: Vec<String> = allowed.iter().map(Value::to_string).collect();
        return Err(SchemaFailure::at(path, format!("invalid value {value}; expected one of {}", rendered.join(", "))));
    }
    if let Some(text) = value.as_str() {
        if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
            && (text.chars().count() as u64) < min
        {
            return Err(SchemaFailure::at(path, format!("length must be at least {min}")));
        }
        if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
            && (text.chars().count() as u64) > max
        {
            return Err(SchemaFailure::at(path, format!("length must be at most {max}")));
        }
    }
    if let Some(num) = value.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
            && num < min
        {
            return Err(SchemaFailure::at(path, format!("must be at least {min}")));
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
            && num > max
        {
            return Err(SchemaFailure::at(path, format!("must be at most {max}")));
        }
    }
    Ok(())
}

fn validate_node(
    value: &Value,
    schema: &Value,
    defs: &Map<String, Value>,
    path: &str,
    visited_in: &BTreeSet<String>,
    depth: usize,
) -> Result<(), SchemaFailure> {
    if depth > MAX_VALIDATION_DEPTH {
        return Ok(());
    }
    let mut visited = visited_in.clone();
    let (def_name, schema) = effective_node(schema, defs, &mut visited);

    check_type(schema, value, path)?;
    validate_special_def(def_name.as_deref(), value, path)?;
    check_scalars(schema, value, path)?;

    if let Some(branches) = schema.get("oneOf").or_else(|| schema.get("anyOf")).and_then(Value::as_array) {
        return validate_with_union(value, schema, branches, defs, path, &visited, depth + 1);
    }

    if let Some(obj) = value.as_object() {
        let mut allowed = BTreeSet::new();
        validate_object_members(obj, schema, defs, path, depth + 1, &mut allowed)?;
        if schema.get("additionalProperties") == Some(&Value::Bool(false))
            || schema.get("unevaluatedProperties") == Some(&Value::Bool(false))
        {
            if let Some(unknown) = obj.keys().find(|key| !allowed.contains(key.as_str())) {
                return Err(SchemaFailure::at(join_path(path, unknown), format!("unknown field `{unknown}`")));
            }
        } else if let Some(addl) = schema.get("additionalProperties").filter(|s| s.is_object()) {
            let fresh = BTreeSet::new();
            for (k, v) in obj {
                if !allowed.contains(k.as_str()) {
                    validate_node(v, addl, defs, &join_path(path, k), &fresh, depth + 1)?;
                }
            }
        }
    }

    if let Some(items) = value.as_array() {
        if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
            && (items.len() as u64) < min
        {
            return Err(SchemaFailure::at(path, format!("must have at least {min} item(s)")));
        }
        if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
            && (items.len() as u64) > max
        {
            return Err(SchemaFailure::at(path, format!("must have at most {max} item(s)")));
        }
        if let Some(item_schema) = schema.get("items") {
            let fresh = BTreeSet::new();
            for (index, item) in items.iter().enumerate() {
                validate_node(item, item_schema, defs, &format!("{path}[{index}]"), &fresh, depth + 1)?;
            }
        }
    }

    Ok(())
}

fn validate_object_members(
    obj: &Map<String, Value>,
    schema: &Value,
    defs: &Map<String, Value>,
    path: &str,
    depth: usize,
    allowed: &mut BTreeSet<String>,
) -> Result<(), SchemaFailure> {
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for key in props.keys() {
            allowed.insert(key.clone());
        }
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for req in required.iter().filter_map(Value::as_str) {
                if !obj.contains_key(req) {
                    return Err(SchemaFailure::at(join_path(path, req), format!("missing required field `{req}`")));
                }
            }
        }
        let fresh = BTreeSet::new();
        for (key, prop_schema) in props {
            if let Some(child) = obj.get(key) {
                validate_node(child, prop_schema, defs, &join_path(path, key), &fresh, depth)?;
            }
        }
    } else if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for req in required.iter().filter_map(Value::as_str) {
            if !obj.contains_key(req) {
                return Err(SchemaFailure::at(join_path(path, req), format!("missing required field `{req}`")));
            }
        }
    }
    Ok(())
}

fn validate_with_union(
    value: &Value,
    parent_schema: &Value,
    branches: &[Value],
    defs: &Map<String, Value>,
    path: &str,
    visited: &BTreeSet<String>,
    depth: usize,
) -> Result<(), SchemaFailure> {
    // Handle nullable `anyOf: [{...}, {"type": "null"}]` transparently.
    if value.is_null() {
        for branch in branches {
            let mut v = visited.clone();
            let (_, resolved) = effective_node(branch, defs, &mut v);
            if resolved.get("type").and_then(Value::as_str) == Some("null") {
                return Ok(());
            }
        }
    }
    let non_null_branches: Vec<&Value> = branches
        .iter()
        .filter(|b| {
            let mut v = visited.clone();
            let (_, resolved) = effective_node(b, defs, &mut v);
            resolved.get("type").and_then(Value::as_str) != Some("null")
        })
        .collect();
    if non_null_branches.len() == 1 && !value.is_null() {
        return validate_node(value, non_null_branches[0], defs, path, visited, depth);
    }

    let Some(obj) = value.as_object() else {
        // Non-object value against a union of schemas: validate against the first non-null branch
        // or return any union failure.
        let mut best: Option<SchemaFailure> = None;
        for branch in branches {
            match validate_node(value, branch, defs, path, visited, depth) {
                Ok(()) => return Ok(()),
                Err(err) => {
                    if best.as_ref().is_none_or(|cur| err.depth > cur.depth) {
                        best = Some(err);
                    }
                }
            }
        }
        return Err(best.unwrap_or_else(|| SchemaFailure::at(path, format!("invalid value for `{path}`"))));
    };

    // First validate parent-level required/properties (e.g. `tool` in PublicPayload).
    let mut parent_allowed = BTreeSet::new();
    validate_object_members(obj, parent_schema, defs, path, depth, &mut parent_allowed)?;

    validate_with_union_allowed(
        value,
        branches,
        defs,
        path,
        visited,
        depth,
        &[parent_schema],
        &parent_allowed,
    )
}

#[allow(clippy::too_many_arguments)]
fn validate_with_union_allowed(
    value: &Value,
    branches: &[Value],
    defs: &Map<String, Value>,
    path: &str,
    visited: &BTreeSet<String>,
    depth: usize,
    outer_schemas: &[&Value],
    outer_allowed: &BTreeSet<String>,
) -> Result<(), SchemaFailure> {
    let obj = value.as_object().expect("object validated before union");
    // Check if branches share a discriminator property (`const` on `tool`, `action`, `operation`,
    // `type`, `action_type`, etc.).
    if let Some(selected) = select_discriminated_branch(obj, branches, defs, path, visited) {
        let branch = selected?;
        let mut branch_visited = visited.clone();
        let (def_name, branch_schema) = effective_node(branch, defs, &mut branch_visited);
        validate_special_def(def_name.as_deref(), value, path)?;

        let mut allowed = outer_allowed.clone();
        validate_object_members(obj, branch_schema, defs, path, depth, &mut allowed)?;

        let mut schemas = outer_schemas.to_vec();
        schemas.push(branch_schema);

        if let Some(nested) =
            branch_schema.get("oneOf").or_else(|| branch_schema.get("anyOf")).and_then(Value::as_array)
        {
            return validate_with_union_allowed(
                value,
                nested,
                defs,
                path,
                &branch_visited,
                depth + 1,
                &schemas,
                &allowed,
            );
        }

        check_unknown_fields(obj, &schemas, &allowed, path)?;
        return Ok(());
    }

    // Untagged object union (e.g., VisualSource `{path} | {content_uri} | {image_ref}`):
    let mut best: Option<(usize, SchemaFailure)> = None;
    let mut matched = 0usize;
    for branch in branches {
        let mut branch_visited = visited.clone();
        let (def_name, branch_schema) = effective_node(branch, defs, &mut branch_visited);
        let mut allowed = outer_allowed.clone();
        let mut schemas = outer_schemas.to_vec();
        schemas.push(branch_schema);
        let res: Result<(), SchemaFailure> = (|| {
            validate_special_def(def_name.as_deref(), value, path)?;
            validate_object_members(obj, branch_schema, defs, path, depth, &mut allowed)?;
            if let Some(nested) =
                branch_schema.get("oneOf").or_else(|| branch_schema.get("anyOf")).and_then(Value::as_array)
            {
                return validate_with_union_allowed(
                    value,
                    nested,
                    defs,
                    path,
                    &branch_visited,
                    depth + 1,
                    &schemas,
                    &allowed,
                );
            }
            check_unknown_fields(obj, &schemas, &allowed, path)?;
            Ok(())
        })();
        match res {
            Ok(()) => matched += 1,
            Err(err) => {
                let prop_hits = branch_schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .map(|p| p.keys().filter(|k| obj.contains_key(k.as_str())).count())
                    .unwrap_or(0);
                let score = prop_hits * 100 + err.depth;
                if best.as_ref().is_none_or(|(cur, _)| score > *cur) {
                    best = Some((score, err));
                }
            }
        }
    }
    if matched == 1 {
        return Ok(());
    }
    if matched > 1 {
        return Err(SchemaFailure::at(path, "ambiguous input: matched multiple alternatives".to_owned()));
    }
    Err(best.map(|(_, err)| err).unwrap_or_else(|| SchemaFailure::at(path, format!("invalid input at `{path}`"))))
}

fn check_unknown_fields(
    obj: &Map<String, Value>,
    schemas: &[&Value],
    allowed: &BTreeSet<String>,
    path: &str,
) -> Result<(), SchemaFailure> {
    let closed = schemas.iter().any(|schema| {
        schema.get("additionalProperties") == Some(&Value::Bool(false))
            || schema.get("unevaluatedProperties") == Some(&Value::Bool(false))
    });
    if closed && let Some(unknown) = obj.keys().find(|key| !allowed.contains(key.as_str())) {
        return Err(SchemaFailure::at(join_path(path, unknown), format!("unknown field `{unknown}`")));
    }
    Ok(())
}

fn branch_const_map<'a>(
    branch: &'a Value,
    defs: &'a Map<String, Value>,
    visited: &BTreeSet<String>,
) -> BTreeMap<&'a str, &'a Value> {
    let mut v = visited.clone();
    let (_, resolved) = effective_node(branch, defs, &mut v);
    let mut map = BTreeMap::new();
    if let Some(props) = resolved.get("properties").and_then(Value::as_object) {
        for (k, prop) in props {
            if let Some(c) = prop.get("const") {
                map.insert(k.as_str(), c);
            }
        }
    }
    map
}

fn select_discriminated_branch<'a>(
    obj: &Map<String, Value>,
    branches: &'a [Value],
    defs: &'a Map<String, Value>,
    path: &str,
    visited: &BTreeSet<String>,
) -> Option<Result<&'a Value, SchemaFailure>> {
    let maps: Vec<BTreeMap<&str, &Value>> = branches.iter().map(|b| branch_const_map(b, defs, visited)).collect();
    if maps.iter().any(|m| m.is_empty()) {
        return None;
    }
    // Find a common discriminator key shared by all branches (e.g. `tool`, `action`, `operation`, `type`).
    let first = &maps[0];
    let disc_key = first.keys().copied().find(|key| maps.iter().all(|m| m.contains_key(key)))?;

    let Some(actual) = obj.get(disc_key) else {
        return Some(Err(SchemaFailure::at(join_path(path, disc_key), format!("missing required field `{disc_key}`"))));
    };
    let matching: Vec<(usize, &Value)> =
        branches.iter().enumerate().filter(|(i, _)| maps[*i].get(disc_key) == Some(&actual)).collect();
    match matching.as_slice() {
        [(_, only)] => Some(Ok(*only)),
        [] => {
            let expected: Vec<String> = maps.iter().filter_map(|m| m.get(disc_key).map(|v| v.to_string())).collect();
            Some(Err(SchemaFailure::at(
                join_path(path, disc_key),
                format!("invalid `{disc_key}` value {actual}; expected one of {}", expected.join(", ")),
            )))
        }
        many => {
            // Multiple branches share the primary discriminator (rare): pick the first branch that
            // matches any secondary const, or fall back to None.
            for (_, candidate) in many {
                let m = branch_const_map(candidate, defs, visited);
                if m.iter().all(|(k, v)| obj.get(*k) == Some(*v)) {
                    return Some(Ok(*candidate));
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::error::ErrorDetailValue;
    use serde_json::json;

    #[test]
    fn nested_three_level_automation_call_reports_real_inner_error() {
        // automation.save -> Create -> action (type="call") -> tool="command", action="run",
        // args missing required `command` field. Must report the missing inner field rather than
        // misreporting `unknown field 'action'` from premature union closure.
        let input = json!({
            "name": "test",
            "enabled": true,
            "trigger": {"type": "manual"},
            "action": {
                "type": "call",
                "tool": "command",
                "action": "run",
                "args": {}
            }
        });
        let err = decode_tool_call("automation", "save", input).unwrap_err();
        let reason = match err.details.as_ref().and_then(|d| d.get("reason")) {
            Some(ErrorDetailValue::String(s)) => s.as_str(),
            _ => "",
        };
        assert!(
            !reason.contains("unknown field `action`"),
            "unexpected bogus unknown-field error: {err:?}"
        );
        assert!(
            reason.contains("command"),
            "expected missing `command` field error, got: {err:?}"
        );
    }
}
