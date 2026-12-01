use serde_json::Value;

fn assert_schema_refs_resolve(schema: &Value, value: &Value) {
    match value {
        Value::Object(fields) => {
            if let Some(reference) = fields.get("$ref") {
                let pointer = reference.as_str().unwrap().strip_prefix('#').unwrap();
                assert!(
                    schema.pointer(pointer).is_some(),
                    "unresolved reference {pointer}"
                );
            }
            for field in fields.values() {
                assert_schema_refs_resolve(schema, field);
            }
        }
        Value::Array(values) => {
            for value in values {
                assert_schema_refs_resolve(schema, value);
            }
        }
        _ => {}
    }
}

#[test]
fn i10_tool_definitions_are_projected_from_the_generated_contract() {
    let tools = runtime::tool_definitions().unwrap();
    let tools = tools.as_array().unwrap();
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        runtime::TOOL_NAMES.to_vec()
    );
    let artifact = contract::generated_artifacts()
        .into_iter()
        .find(|artifact| artifact.relative_path == "contract-schema.v1.json")
        .unwrap();
    let contract_schema: Value = serde_json::from_slice(&artifact.bytes).unwrap();
    let definitions = &contract_schema["schemas"]["public_request"]["$defs"];
    for tool in tools {
        for schema in [&tool["inputSchema"], &tool["outputSchema"]] {
            assert_schema_refs_resolve(schema, schema);
        }
        for (name, definition) in tool["inputSchema"]["$defs"].as_object().unwrap() {
            assert_eq!(
                definition, &definitions[name],
                "retained definition {name} changed"
            );
        }
        assert!(tool["inputSchema"]["$defs"].get("PublicPayload").is_none());
        let examples = tool["inputSchema"]["examples"].as_array().unwrap();
        assert!(!examples.is_empty());
        for example in examples {
            let mut payload = example.as_object().unwrap().clone();
            payload.insert("tool".to_owned(), tool["name"].clone());
            serde_json::from_value::<contract::PublicPayload>(Value::Object(payload))
                .expect("advertised example must deserialize as the actual tool");
        }
        // The caller never supplies `tool`; the root is the generated `{action,input}` union.
        assert!(tool["inputSchema"].pointer("/properties/tool").is_none());
        assert_eq!(
            tool["inputSchema"]["oneOf"].as_array().unwrap().len(),
            contract::ACTION_SPECS
                .iter()
                .filter(|spec| spec.tool == tool["name"])
                .count()
        );
        assert_eq!(tool["inputSchema"]["unevaluatedProperties"], false);
        assert_eq!(
            tool["outputSchema"]["anyOf"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["title"],
            "PublicError"
        );
    }
}
