use serde_json::{json, Map, Value};

/// Shared `error` / `message` (+ optional flat details) payload used by auth,
/// tools, and mining validation errors. OAuth protocol errors stay separate.
pub fn error_message_payload(code: &str, message: &str, details: Option<&Value>) -> Value {
    let mut obj = Map::new();
    obj.insert("error".into(), Value::String(code.to_string()));
    obj.insert("message".into(), Value::String(message.to_string()));
    if let Some(Value::Object(details)) = details {
        for (k, v) in details {
            obj.insert(k.clone(), v.clone());
        }
    }
    Value::Object(obj)
}

pub fn oauth_error_payload(error: &str, description: &str) -> Value {
    let mut body = json!({ "error": error });
    if !description.is_empty() {
        body["error_description"] = Value::String(description.to_string());
    }
    body
}
