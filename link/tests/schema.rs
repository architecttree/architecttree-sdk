//! protocol.schema.json and the messages the agent reads agree.

use architecttree_link::protocol::ClientMessage;
use serde_json::{Value as Json, json};

fn validator(def: &str) -> jsonschema::Validator {
    let text =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/protocol.schema.json"))
            .unwrap();
    let mut s: Json = serde_json::from_str(&text).unwrap();
    s["$ref"] = json!(format!("#/$defs/{def}"));
    s.as_object_mut().unwrap().remove("oneOf");
    jsonschema::validator_for(&s).unwrap()
}

#[test]
fn the_schema_is_valid_json_schema() {
    let text =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/protocol.schema.json"))
            .unwrap();
    let s: Json = serde_json::from_str(&text).unwrap();
    jsonschema::meta::validate(&s).unwrap();
}

#[test]
fn client_messages_of_the_schema_are_read() {
    let v = validator("clientMessage");
    for m in [
        json!({"op": "hello", "protocol": 1}),
        json!({"op": "hello", "protocol": 1, "token": "atl_x"}),
        json!({"op": "pair", "code": "123456"}),
        json!({"op": "graph"}),
        json!({"op": "types", "definitions": {"std_msgs/msg/String": "string data\n"}}),
        json!({"op": "subscribe", "id": 7, "endpoint": {"kind": "ros2.topic", "name": "/scan", "type": "sensor_msgs/msg/LaserScan"}, "maxRate": 10}),
        json!({"op": "subscribe", "id": 8, "endpoint": {"kind": "ros2.topic", "name": "/image"}, "maxRate": 0, "summary": false}),
        json!({"op": "unsubscribe", "id": 7}),
        json!({"op": "publish", "endpoint": {"kind": "ros2.topic", "name": "/cmd_vel", "type": "geometry_msgs/msg/Twist"}, "value": {"linear": {"x": 0.2}}}),
        json!({"op": "call", "id": 8, "endpoint": {"kind": "ros2.service", "name": "/plan", "type": "nav_msgs/srv/GetPlan"}, "request": {}, "timeout": 2}),
        json!({"op": "param", "id": 9, "node": "/planner", "set": {"rate": 5.0}}),
        json!({"op": "param", "id": 10, "node": "/planner", "get": ["rate"]}),
        json!({"op": "record", "id": 11, "name": "run", "endpoints": [{"kind": "ros2.topic", "name": "/scan"}]}),
        json!({"op": "record_stop", "id": 11}),
        json!({"op": "recordings", "id": 12}),
        json!({"op": "assist_start", "id": 14, "text": "Add a motor", "context": {"project": "me/robot@dev", "diagram": "d1", "selection": ["e1"]}, "branch": true}),
        json!({"op": "assist_start", "id": 15, "text": "Hi", "context": {}}),
        json!({"op": "assist_stop", "id": 14}),
        json!({"op": "replay", "id": 13, "file": "run-20261211-101500.mcap", "endpoints": ["/scan"], "from": 1.5, "to": 2.5, "speed": 2, "summary": false}),
    ] {
        let errors: Vec<String> = v.iter_errors(&m).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{m}: {errors:?}");
        serde_json::from_value::<ClientMessage>(m.clone()).unwrap_or_else(|e| panic!("{m}: {e}"));
    }
}

#[test]
fn wrong_client_messages_are_refused_by_both() {
    let v = validator("clientMessage");
    for m in [
        json!({"op": "fly"}),
        json!({"op": "hello"}),
        json!({"op": "subscribe", "id": 7}),
        json!({"op": "graph", "extra": 1}),
        json!({"op": "unsubscribe", "id": -1}),
        json!({"op": "assist_start", "id": 1, "context": {}}),
        json!({"op": "assist_start", "id": 1, "text": "x", "context": {"extra": 1}}),
    ] {
        assert!(!v.is_valid(&m), "{m}");
        assert!(
            serde_json::from_value::<ClientMessage>(m.clone()).is_err(),
            "{m}"
        );
    }
}
