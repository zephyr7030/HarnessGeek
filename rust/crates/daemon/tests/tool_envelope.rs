use daemon::host::envelope::{PublicRequest, PublicResponse};
use daemon::tools::automation_types::AutomationAction;
use daemon::tools::schema as tool_schema;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const REQUEST_ID: &str = "018f47f2-26a8-4f26-8a65-728feb0e8461";

fn request(payload: Value) -> Value {
    json!({
        "protocol_version": 1,
        "request_id": REQUEST_ID,
        "payload": payload,
    })
}

#[test]
fn request_and_response_envelopes_are_exclusive_and_versioned() {
    let parsed: PublicRequest = serde_json::from_value(request(json!({
        "tool": "context",
        "action": "status",
        "input": {"detail": "compact"},
    })))
    .expect("valid request");
    assert_eq!(serde_json::to_value(&parsed).unwrap()["protocol_version"], 1);

    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool": "context", "action": "status", "input": {}, "extra": true
        })))
        .is_err()
    );
    assert!(
        serde_json::from_value::<PublicRequest>(json!({
            "protocol_version": 2, "request_id": REQUEST_ID,
            "payload": {"tool":"context","action":"status","input":{}}
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<PublicRequest>(json!({
            "protocol_version": 1, "request_id": REQUEST_ID.to_uppercase(),
            "payload": {"tool":"context","action":"status","input":{}}
        }))
        .is_err()
    );

    let success = json!({
        "protocol_version":1,"request_id":REQUEST_ID,"outcome":"success","result":{}
    });
    let error = json!({
        "protocol_version":1,"request_id":REQUEST_ID,"outcome":"error",
        "error":{"code":"INVALID_ARGUMENT","operation":"context.status","retryable":false}
    });
    assert!(serde_json::from_value::<PublicResponse<Value>>(success.clone()).is_ok());
    assert!(serde_json::from_value::<PublicResponse<Value>>(error.clone()).is_ok());
    let mut invalid_success = success;
    invalid_success.as_object_mut().unwrap().insert("error".into(), json!({}));
    assert!(serde_json::from_value::<PublicResponse<Value>>(invalid_success).is_err());
    let mut invalid_error = error;
    invalid_error.as_object_mut().unwrap().insert("result".into(), json!({}));
    assert!(serde_json::from_value::<PublicResponse<Value>>(invalid_error).is_err());
    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool": "context", "action": "catalog", "input": {}
        })))
        .is_err()
    );
}

#[test]
fn dispatch_and_nested_domain_unions_are_unambiguous() {
    let coordinate: PublicRequest = serde_json::from_value(request(json!({
        "tool":"visual","action":"interact","input":{
            "operation":"tap","observation_id":REQUEST_ID,"x":10,"y":20
        }
    })))
    .unwrap();
    assert_eq!(serde_json::to_value(coordinate).unwrap()["payload"]["input"]["operation"], "tap");
    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool":"visual","action":"interact","input":{
                "operation":"tap","target":"coordinate","observation_id":REQUEST_ID,"x":10,"y":20
            }
        })))
        .is_err()
    );

    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool":"visual","action":"interact","input":{
                "operation":"tap","target":"node","node_ref":"node-1",
                "observation_id":REQUEST_ID,"x":10,"y":20
            }
        })))
        .is_err()
    );
    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool":"filesystem","action":"read","input":{
                "target":{"type":"path","value":"/tmp/a"},"data_ref":"data-1"
            }
        })))
        .is_err()
    );
    serde_json::from_value::<PublicRequest>(request(json!({
        "tool":"filesystem","action":"read","input":{
            "target":{"type":"content_uri","value":"content://media/external/downloads/1"},
            "offset":0,"max_bytes":64,"encoding":"utf8"
        }
    })))
    .unwrap();
    serde_json::from_value::<PublicRequest>(request(json!({
        "tool":"visual","action":"view","input":{"path":"/tmp/image.png"}
    })))
    .unwrap();
    serde_json::from_value::<PublicRequest>(request(json!({
        "tool":"visual","action":"return_to_chat","input":{}
    })))
    .unwrap();
    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool":"visual","action":"return_to_chat","input":{"extra":true}
        })))
        .is_err()
    );
    serde_json::from_value::<PublicRequest>(request(json!({
        "tool":"network","action":"capture","input":{
            "operation":"read","file":{"type":"path","value":"/tmp/capture.pcap"},"offset_packet":0,
            "max_packets":200,"include_payload":false
        }
    })))
    .unwrap();
    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool":"visual","action":"view","input":{
                "path":"/tmp/image.png","image_ref":"dbref:image:1"
            }
        })))
        .is_err()
    );
    assert!(
        serde_json::from_value::<PublicRequest>(request(json!({
            "tool":"network","action":"capture","input":{
                "operation":"read","capture_ref":"capture-1",
                "file":{"type":"path","value":"/tmp/capture.pcap"}
            }
        })))
        .is_err()
    );

    let automation_call = json!({
        "type":"call","tool":"visual","action":"interact","args":{
            "operation":"tap","observation_id":REQUEST_ID,"x":10,"y":20
        }
    });
    serde_json::from_value::<AutomationAction>(automation_call).unwrap();
    assert!(
        serde_json::from_value::<AutomationAction>(json!({
            "type":"call","tool":"visual","action":"interact","args":{
                "operation":"tap","observation_id":REQUEST_ID,"x":10,"y":20
            },"extra":true
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<AutomationAction>(json!({
            "type":"call","tool":"context","action":"status","args":{}
        }))
        .is_err()
    );
}

/// A connector that hoists a union nested beside `properties` loses the parent's `operation`;
/// every visual-interaction alternative therefore stands alone and is told apart by constants.
#[test]
fn visual_interaction_alternatives_are_flat_and_disjoint() {
    let alternatives = tool_schema::definitions()["VisualInteractInput"]["oneOf"].as_array().unwrap();
    let mut keys = BTreeSet::new();
    for alternative in alternatives {
        assert!(alternative.get("oneOf").is_none() && alternative.get("anyOf").is_none());
        assert_eq!(alternative["additionalProperties"], false);
        let properties = &alternative["properties"];
        let operation = properties["operation"]["const"].as_str().unwrap();
        assert!(properties.get("target").is_none());
        let required: Vec<_> = alternative["required"].as_array().unwrap().iter().collect();
        assert!(required.contains(&&json!("operation")));
        if matches!(operation, "tap" | "long_press" | "swipe") {
            assert!(required.contains(&&json!("observation_id")));
        }
        assert!(keys.insert(operation), "{operation} repeats");
    }
    assert_eq!(keys.len(), 5);
}
