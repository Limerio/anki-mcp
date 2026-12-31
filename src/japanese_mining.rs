use serde_json::{json, Value};
use thiserror::Error;

use crate::error_json::error_message_payload;

pub const JAPANESE_NOTE_TYPE: &str = "Japanese Manga - Kaishi";

pub const FIELD_MAP: &[(&str, &[&str])] = &[
    ("expression", &["Expression"]),
    ("reading", &["Reading"]),
    ("meaning", &["Meaning"]),
    ("example", &["Example"]),
    ("example_translation", &["Example Meaning"]),
    ("notes", &["Notes"]),
];

const REQUIRED_MINING_FIELDS: &[&str] = &["expression", "meaning"];
const ALL_MINING_FIELDS: &[&str] = &[
    "expression",
    "meaning",
    "reading",
    "example",
    "example_translation",
    "notes",
];

#[derive(Debug, Error, Clone)]
#[error("{message}")]
pub struct MiningValidationError {
    pub message: String,
    pub code: String,
    pub details: Value,
}

impl MiningValidationError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }

    pub fn as_dict(&self) -> Value {
        error_message_payload(&self.code, &self.message, Some(&self.details))
    }
}

#[derive(Debug, Clone)]
pub struct MiningNote {
    pub expression: String,
    pub meaning: String,
    pub deck: String,
    pub reading: String,
    pub example: String,
    pub example_translation: String,
    pub notes: String,
    pub tags: Vec<String>,
    pub allow_duplicate: bool,
}

fn clean(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => other.to_string().trim_matches('"').trim().to_string(),
    }
}

pub fn parse_mining_args(args: &Value) -> Result<MiningNote, MiningValidationError> {
    let obj = args.as_object().cloned().unwrap_or_default();
    let mut missing = Vec::new();
    for name in REQUIRED_MINING_FIELDS {
        if clean(obj.get(*name)).is_empty() {
            missing.push((*name).to_string());
        }
    }
    let deck = clean(obj.get("deck"));
    if deck.is_empty() {
        missing.push("deck".into());
    }
    if !missing.is_empty() {
        let mut required: Vec<String> = REQUIRED_MINING_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        required.push("deck".into());
        return Err(MiningValidationError::new(
            "missing_required_fields",
            format!("Missing required mining fields: {}", missing.join(", ")),
            json!({ "missing": missing, "required": required }),
        ));
    }

    let allowed = [
        ALL_MINING_FIELDS,
        &["deck", "tags", "allow_duplicate", "note_type"][..],
    ]
    .concat();
    let mut unknown: Vec<String> = obj
        .keys()
        .filter(|k| !allowed.contains(&k.as_str()))
        .cloned()
        .collect();
    unknown.sort();
    if !unknown.is_empty() {
        let mut allowed_list: Vec<&str> = ALL_MINING_FIELDS.to_vec();
        allowed_list.extend(["deck", "tags", "allow_duplicate"]);
        return Err(MiningValidationError::new(
            "unknown_mining_fields",
            format!("Unknown mining fields: {}", unknown.join(", ")),
            json!({ "unknown": unknown, "allowed": allowed_list }),
        ));
    }

    let tags = match obj.get("tags") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => s
            .replace(',', " ")
            .split_whitespace()
            .map(str::to_string)
            .filter(|t| !t.is_empty())
            .collect(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| clean(Some(v)))
            .filter(|t| !t.is_empty())
            .collect(),
        Some(_) => {
            return Err(MiningValidationError::new(
                "invalid_tags",
                "tags must be a list of strings or a space-separated string",
                Value::Null,
            ));
        }
    };

    Ok(MiningNote {
        expression: clean(obj.get("expression")),
        meaning: clean(obj.get("meaning")),
        deck,
        reading: clean(obj.get("reading")),
        example: clean(obj.get("example")),
        example_translation: clean(obj.get("example_translation")),
        notes: clean(obj.get("notes")),
        tags,
        allow_duplicate: obj
            .get("allow_duplicate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    })
}

pub fn map_japanese_fields(
    note: &MiningNote,
    model_fields: &[String],
) -> Result<serde_json::Map<String, Value>, MiningValidationError> {
    let values = [
        ("expression", note.expression.as_str()),
        ("reading", note.reading.as_str()),
        ("meaning", note.meaning.as_str()),
        ("example", note.example.as_str()),
        ("example_translation", note.example_translation.as_str()),
        ("notes", note.notes.as_str()),
    ];
    let mut missing_dest = Vec::new();
    let mut mapped = serde_json::Map::new();
    for (param, destinations) in FIELD_MAP {
        let value = values
            .iter()
            .find(|(name, _)| name == param)
            .map(|(_, v)| *v)
            .unwrap_or("");
        if value.is_empty() {
            continue;
        }
        for dest in *destinations {
            if !model_fields.iter().any(|f| f == dest) {
                missing_dest.push(json!({
                    "mining_field": param,
                    "anki_field": dest,
                }));
            } else {
                mapped.insert((*dest).to_string(), Value::String(value.to_string()));
            }
        }
    }
    if !missing_dest.is_empty() {
        let expected_map: serde_json::Map<String, Value> = FIELD_MAP
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_string(),
                    Value::Array(v.iter().map(|s| Value::String((*s).to_string())).collect()),
                )
            })
            .collect();
        return Err(MiningValidationError::new(
            "field_mapping_error",
            format!(
                "Japanese note type is missing mapped fields: {}",
                missing_dest
                    .iter()
                    .filter_map(|item| {
                        Some(format!(
                            "{}->{}",
                            item.get("mining_field")?.as_str()?,
                            item.get("anki_field")?.as_str()?
                        ))
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            json!({
                "note_type": JAPANESE_NOTE_TYPE,
                "missing_mappings": missing_dest,
                "actual_fields": model_fields,
                "expected_map": expected_map,
            }),
        ));
    }
    if mapped.is_empty() {
        return Err(MiningValidationError::new(
            "empty_field_mapping",
            "No Japanese fields were populated from the mining input",
            Value::Null,
        ));
    }
    Ok(mapped)
}
