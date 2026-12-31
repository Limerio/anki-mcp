use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

pub const EXPRESSION_FIELDS: &[&str] = &["Vocabulary-Kanji", "Expression"];
pub const READING_FIELDS: &[&str] = &["Vocabulary-Kana", "Reading"];

pub fn normalize_key_part(value: Option<&str>) -> String {
    match value {
        None => String::new(),
        Some(v) => v.nfc().collect::<String>().trim().to_string(),
    }
}

pub fn quote_anki_term(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

pub fn mining_duplicate_key(
    deck: &str,
    note_type: &str,
    expression: &str,
    reading: &str,
) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    map.insert("deck".into(), Value::String(normalize_key_part(Some(deck))));
    map.insert(
        "note_type".into(),
        Value::String(normalize_key_part(Some(note_type))),
    );
    map.insert(
        "expression".into(),
        Value::String(normalize_key_part(Some(expression))),
    );
    map.insert(
        "reading".into(),
        Value::String(normalize_key_part(Some(reading))),
    );
    map
}

pub fn expression_search_query(deck: &str, note_type: &str, expression: &str) -> String {
    let expr = normalize_key_part(Some(expression));
    let field_clause = EXPRESSION_FIELDS
        .iter()
        .map(|field| format!("{field}:{}", quote_anki_term(&expr)))
        .collect::<Vec<_>>()
        .join(" OR ");
    format!(
        "deck:{} note:{} ({field_clause})",
        quote_anki_term(&normalize_key_part(Some(deck))),
        quote_anki_term(&normalize_key_part(Some(note_type))),
    )
}

pub fn first_field_search_query(
    deck: &str,
    note_type: &str,
    field_name: &str,
    value: &str,
) -> String {
    format!(
        "deck:{} note:{} {field_name}:{}",
        quote_anki_term(&normalize_key_part(Some(deck))),
        quote_anki_term(&normalize_key_part(Some(note_type))),
        quote_anki_term(&normalize_key_part(Some(value))),
    )
}

fn field_raw(fields: &serde_json::Map<String, Value>, name: &str) -> Option<String> {
    let raw = fields.get(name)?;
    if let Some(obj) = raw.as_object() {
        return Some(
            obj.get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        );
    }
    Some(raw.as_str().unwrap_or("").to_string())
}

pub fn field_value(fields: &serde_json::Map<String, Value>, names: &[&str]) -> String {
    for name in names {
        if let Some(value) = field_raw(fields, name) {
            if !value.is_empty() {
                return normalize_key_part(Some(&value));
            }
        }
    }
    for name in names {
        if let Some(value) = field_raw(fields, name) {
            return normalize_key_part(Some(&value));
        }
    }
    String::new()
}

pub fn is_exact_mining_duplicate(
    fields: &serde_json::Map<String, Value>,
    key: &serde_json::Map<String, Value>,
) -> bool {
    field_value(fields, EXPRESSION_FIELDS)
        == key.get("expression").and_then(|v| v.as_str()).unwrap_or("")
        && field_value(fields, READING_FIELDS)
            == key.get("reading").and_then(|v| v.as_str()).unwrap_or("")
}

pub fn is_same_expression_different_reading(
    fields: &serde_json::Map<String, Value>,
    key: &serde_json::Map<String, Value>,
) -> bool {
    field_value(fields, EXPRESSION_FIELDS)
        == key.get("expression").and_then(|v| v.as_str()).unwrap_or("")
        && field_value(fields, READING_FIELDS)
            != key.get("reading").and_then(|v| v.as_str()).unwrap_or("")
}
