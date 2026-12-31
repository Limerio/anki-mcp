use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use thiserror::Error;

use crate::anki_connect::{AnkiConnect, AnkiConnectError};
use crate::duplicates::{
    expression_search_query, first_field_search_query, is_exact_mining_duplicate,
    is_same_expression_different_reading, mining_duplicate_key, normalize_key_part,
};
use crate::error_json::error_message_payload;
use crate::japanese_mining::{
    map_japanese_fields, parse_mining_args, MiningValidationError, JAPANESE_NOTE_TYPE,
};

pub const TOOL_NAMES: &[&str] = &[
    "list_decks",
    "list_note_types",
    "get_note_type_fields",
    "find_notes",
    "add_note",
    "update_note",
    "sync",
    "add_japanese_mining_note",
];

#[derive(Debug, Error, Clone)]
#[error("{message}")]
pub struct ToolError {
    pub message: String,
    pub code: String,
    pub details: Value,
}

impl ToolError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn with_details(
        code: impl Into<String>,
        message: impl Into<String>,
        details: Value,
    ) -> Self {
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

impl From<AnkiConnectError> for ToolError {
    fn from(err: AnkiConnectError) -> Self {
        Self::new(err.code, err.message)
    }
}

impl From<MiningValidationError> for ToolError {
    fn from(err: MiningValidationError) -> Self {
        Self::with_details(err.code, err.message, err.details)
    }
}

fn flatten_note(info: &Value) -> Value {
    let fields_in = info.get("fields").and_then(|v| v.as_object());
    let mut fields = Map::new();
    if let Some(fields_in) = fields_in {
        for (name, spec) in fields_in {
            let value = if let Some(obj) = spec.as_object() {
                obj.get("value")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                spec.as_str().unwrap_or("").to_string()
            };
            fields.insert(name.clone(), Value::String(value));
        }
    }
    json!({
        "note_id": info.get("noteId").cloned().unwrap_or(Value::Null),
        "note_type": info.get("modelName").cloned().unwrap_or(Value::Null),
        "tags": info.get("tags").cloned().unwrap_or_else(|| json!([])),
        "fields": fields,
        "card_ids": info.get("cards").cloned().unwrap_or_else(|| json!([])),
    })
}

async fn require_deck(client: &dyn AnkiConnect, deck: &str) -> Result<Vec<String>, ToolError> {
    let decks = value_to_string_list(client.invoke("deckNames", None).await?);
    if !decks.iter().any(|d| d == deck) {
        return Err(ToolError::with_details(
            "unknown_deck",
            format!(
                "Unknown deck '{deck}'. Available decks: {}",
                if decks.is_empty() {
                    "(none)".into()
                } else {
                    decks.join(", ")
                }
            ),
            json!({ "deck": deck, "available_decks": decks }),
        ));
    }
    Ok(decks)
}

async fn require_note_type(
    client: &dyn AnkiConnect,
    note_type: &str,
) -> Result<Vec<String>, ToolError> {
    let models = value_to_string_list(client.invoke("modelNames", None).await?);
    if !models.iter().any(|m| m == note_type) {
        return Err(ToolError::with_details(
            "unknown_note_type",
            format!(
                "Unknown note type '{note_type}'. Available note types: {}",
                if models.is_empty() {
                    "(none)".into()
                } else {
                    models.join(", ")
                }
            ),
            json!({ "note_type": note_type, "available_note_types": models }),
        ));
    }
    Ok(models)
}

async fn model_fields(client: &dyn AnkiConnect, note_type: &str) -> Result<Vec<String>, ToolError> {
    require_note_type(client, note_type).await?;
    let fields = value_to_string_list(
        client
            .invoke("modelFieldNames", Some(json!({ "modelName": note_type })))
            .await?,
    );
    if fields.is_empty() {
        return Err(ToolError::with_details(
            "empty_note_type_fields",
            format!("Note type '{note_type}' has no fields"),
            json!({ "note_type": note_type }),
        ));
    }
    Ok(fields)
}

fn validate_fields(
    fields: &Value,
    model_fields: &[String],
    note_type: &str,
) -> Result<Map<String, Value>, ToolError> {
    let Some(obj) = fields.as_object() else {
        return Err(ToolError::with_details(
            "invalid_fields",
            "fields must be a non-empty object of field name to string",
            json!({ "note_type": note_type, "actual_fields": model_fields }),
        ));
    };
    if obj.is_empty() {
        return Err(ToolError::with_details(
            "invalid_fields",
            "fields must be a non-empty object of field name to string",
            json!({ "note_type": note_type, "actual_fields": model_fields }),
        ));
    }
    let mut unknown: Vec<String> = obj
        .keys()
        .filter(|name| !model_fields.iter().any(|f| f == *name))
        .cloned()
        .collect();
    unknown.sort();
    if !unknown.is_empty() {
        return Err(ToolError::with_details(
            "unknown_note_fields",
            format!(
                "Unknown fields for note type '{note_type}': {}. Actual fields: {}",
                unknown.join(", "),
                model_fields.join(", ")
            ),
            json!({
                "note_type": note_type,
                "unknown_fields": unknown,
                "actual_fields": model_fields,
            }),
        ));
    }
    let mut out = Map::new();
    for (name, value) in obj {
        let s = match value {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            other => other.to_string().trim_matches('"').to_string(),
        };
        out.insert(name.clone(), Value::String(s));
    }
    Ok(out)
}

fn value_to_string_list(value: Value) -> Vec<String> {
    value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn value_to_i64_list(value: Value) -> Vec<i64> {
    value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_tags(value: Option<&Value>) -> Vec<String> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => s
            .replace(',', " ")
            .split_whitespace()
            .map(str::to_string)
            .filter(|t| !t.is_empty())
            .collect(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|t| !t.is_empty())
            .collect(),
        Some(_) => Vec::new(),
    }
}

async fn notes_for_query(client: &dyn AnkiConnect, query: &str) -> Result<Vec<Value>, ToolError> {
    let note_ids = value_to_i64_list(
        client
            .invoke("findNotes", Some(json!({ "query": query })))
            .await?,
    );
    if note_ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw = client
        .invoke("notesInfo", Some(json!({ "notes": note_ids })))
        .await?
        .as_array()
        .cloned()
        .unwrap_or_default();
    Ok(raw
        .into_iter()
        .filter(|item| !item.is_null())
        .map(|item| flatten_note(&item))
        .collect())
}

async fn insert_note(
    client: &dyn AnkiConnect,
    deck: &str,
    note_type: &str,
    fields: &Map<String, Value>,
    tags: &[String],
    allow_duplicate: bool,
) -> Result<i64, ToolError> {
    match client
        .invoke(
            "addNote",
            Some(json!({
                "note": {
                    "deckName": deck,
                    "modelName": note_type,
                    "fields": fields,
                    "tags": tags,
                    "options": { "allowDuplicate": allow_duplicate },
                }
            })),
        )
        .await
    {
        Ok(Value::Null) | Ok(Value::Bool(false)) => Ok(0),
        Ok(value) => Ok(value
            .as_i64()
            .or_else(|| value.as_u64().map(|n| n as i64))
            .unwrap_or(0)),
        Err(err) if err.message.to_lowercase().contains("duplicate") => Ok(0),
        Err(err) => Err(err.into()),
    }
}

#[allow(clippy::too_many_arguments)]
fn created_payload(
    note_id: i64,
    deck: &str,
    note_type: &str,
    fields: Map<String, Value>,
    tags: Vec<String>,
    status: &str,
    newly_created: bool,
    duplicate_key: Option<Value>,
    extra: Option<Map<String, Value>>,
    synced: bool,
) -> Value {
    let mut payload = json!({
        "note_id": note_id,
        "deck": deck,
        "note_type": note_type,
        "fields": fields,
        "tags": tags,
        "created": newly_created,
        "status": status,
        "synced": synced,
        "durable_store": "ankiweb",
        "local_store": "working_copy",
    });
    if let Some(key) = duplicate_key {
        payload["duplicate_key"] = key;
    }
    if let Some(extra) = extra {
        if let Some(obj) = payload.as_object_mut() {
            for (k, v) in extra {
                obj.insert(k, v);
            }
        }
    }
    payload
}

async fn verify_local_note(client: &dyn AnkiConnect, note_id: i64) -> Result<Value, ToolError> {
    let infos = client
        .invoke("notesInfo", Some(json!({ "notes": [note_id] })))
        .await?
        .as_array()
        .cloned()
        .unwrap_or_default();
    if infos.is_empty() || infos[0].is_null() {
        return Err(ToolError::with_details(
            "local_note_missing",
            format!("Local working copy is missing note_id {note_id} after write"),
            json!({ "note_id": note_id, "local_store": "working_copy" }),
        ));
    }
    Ok(flatten_note(&infos[0]))
}

async fn sync_to_ankiweb(client: &dyn AnkiConnect) -> Result<(), AnkiConnectError> {
    let attempts = std::env::var("ANKI_SYNC_RETRIES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(3)
        .max(1);
    let delay = std::env::var("ANKI_SYNC_RETRY_DELAY")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(1.0);
    let mut last = None;
    for attempt in 1..=attempts {
        match client.invoke("sync", None).await {
            Ok(_) => return Ok(()),
            Err(err) => {
                last = Some(err);
                if attempt < attempts {
                    tokio::time::sleep(Duration::from_secs_f64(delay * attempt as f64)).await;
                }
            }
        }
    }
    Err(last.expect("at least one sync attempt"))
}

#[allow(clippy::too_many_arguments)]
async fn commit_write(
    client: &dyn AnkiConnect,
    newly_created: bool,
    note_id: i64,
    deck: &str,
    note_type: &str,
    fields: Map<String, Value>,
    tags: Vec<String>,
    duplicate_key: Option<Value>,
    extra: Option<Map<String, Value>>,
) -> Result<Value, ToolError> {
    let verified = verify_local_note(client, note_id).await?;
    let local_fields = verified
        .get("fields")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or(fields);
    let local_tags = verified
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or(tags);
    match sync_to_ankiweb(client).await {
        Ok(()) => Ok(created_payload(
            note_id,
            deck,
            note_type,
            local_fields,
            local_tags,
            if newly_created {
                "created"
            } else {
                "existing_duplicate"
            },
            newly_created,
            duplicate_key,
            extra,
            true,
        )),
        Err(exc) => {
            let status = if newly_created {
                "created_local_sync_failed"
            } else {
                "existing_local_sync_failed"
            };
            let mut details = created_payload(
                note_id,
                deck,
                note_type,
                local_fields,
                local_tags,
                status,
                newly_created,
                duplicate_key,
                extra,
                false,
            );
            details["sync_error"] = Value::String(exc.message.clone());
            Err(ToolError::with_details(
                status,
                format!(
                    "Note {note_id} is in the local working copy but AnkiWeb sync failed: {exc}"
                ),
                details,
            ))
        }
    }
}

pub async fn list_decks(client: &dyn AnkiConnect) -> Result<Value, ToolError> {
    Ok(json!({ "decks": value_to_string_list(client.invoke("deckNames", None).await?) }))
}

pub async fn list_note_types(client: &dyn AnkiConnect) -> Result<Value, ToolError> {
    Ok(json!({ "note_types": value_to_string_list(client.invoke("modelNames", None).await?) }))
}

pub async fn get_note_type_fields(
    note_type: &str,
    client: &dyn AnkiConnect,
) -> Result<Value, ToolError> {
    let note_type = note_type.trim();
    if note_type.is_empty() {
        return Err(ToolError::with_details(
            "missing_required_fields",
            "note_type is required",
            json!({ "missing": ["note_type"] }),
        ));
    }
    let fields = model_fields(client, note_type).await?;
    Ok(json!({ "note_type": note_type, "fields": fields }))
}

pub async fn find_notes(
    query: &str,
    limit: Option<i64>,
    client: &dyn AnkiConnect,
) -> Result<Value, ToolError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(ToolError::with_details(
            "missing_required_fields",
            "query is required",
            json!({ "missing": ["query"] }),
        ));
    }
    let limit = match limit {
        None => 50,
        Some(n) => n.clamp(1, 100) as usize,
    };
    let note_ids = value_to_i64_list(
        client
            .invoke("findNotes", Some(json!({ "query": query })))
            .await?,
    );
    let truncated: Vec<i64> = note_ids.iter().copied().take(limit).collect();
    let mut notes = Vec::new();
    if !truncated.is_empty() {
        let raw = client
            .invoke("notesInfo", Some(json!({ "notes": truncated })))
            .await?
            .as_array()
            .cloned()
            .unwrap_or_default();
        notes = raw.iter().map(flatten_note).collect();
    }
    Ok(json!({
        "query": query,
        "count": note_ids.len(),
        "returned": notes.len(),
        "notes": notes,
    }))
}

pub async fn add_note(args: &Value, client: &dyn AnkiConnect) -> Result<Value, ToolError> {
    let deck = args
        .get("deck")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let note_type = args
        .get("note_type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut missing = Vec::new();
    if deck.is_empty() {
        missing.push("deck");
    }
    if note_type.is_empty() {
        missing.push("note_type");
    }
    if !missing.is_empty() {
        return Err(ToolError::with_details(
            "missing_required_fields",
            format!("Missing required fields: {}", missing.join(", ")),
            json!({ "missing": missing }),
        ));
    }
    require_deck(client, &deck).await?;
    let model = model_fields(client, &note_type).await?;
    let fields = validate_fields(args.get("fields").unwrap_or(&json!({})), &model, &note_type)?;
    let tags = parse_tags(args.get("tags"));
    let allow_duplicate = args
        .get("allow_duplicate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let first_field = model[0].clone();
    let first_value = normalize_key_part(fields.get(&first_field).and_then(|v| v.as_str()));
    let duplicate_key = json!({
        "deck": deck,
        "note_type": note_type,
        "field": first_field,
        "value": first_value,
    });
    if !first_value.is_empty() && !allow_duplicate {
        let candidates = notes_for_query(
            client,
            &first_field_search_query(&deck, &note_type, &first_field, &first_value),
        )
        .await?;
        let exact: Vec<&Value> = candidates
            .iter()
            .filter(|note| {
                normalize_key_part(
                    note.get("fields")
                        .and_then(|f| f.get(&first_field))
                        .and_then(|v| v.as_str()),
                ) == first_value
            })
            .collect();
        if let Some(existing) = exact.iter().min_by_key(|n| {
            n.get("note_id")
                .and_then(|v| v.as_i64())
                .unwrap_or(i64::MAX)
        }) {
            return commit_write(
                client,
                false,
                existing
                    .get("note_id")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                &deck,
                &note_type,
                existing
                    .get("fields")
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or_else(|| fields.clone()),
                existing
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_else(|| tags.clone()),
                Some(duplicate_key.clone()),
                None,
            )
            .await;
        }
    }
    let note_id = insert_note(client, &deck, &note_type, &fields, &tags, allow_duplicate).await?;
    if note_id == 0 && !first_value.is_empty() {
        let candidates = notes_for_query(
            client,
            &first_field_search_query(&deck, &note_type, &first_field, &first_value),
        )
        .await?;
        let exact: Vec<&Value> = candidates
            .iter()
            .filter(|note| {
                normalize_key_part(
                    note.get("fields")
                        .and_then(|f| f.get(&first_field))
                        .and_then(|v| v.as_str()),
                ) == first_value
            })
            .collect();
        if let Some(existing) = exact.iter().min_by_key(|n| {
            n.get("note_id")
                .and_then(|v| v.as_i64())
                .unwrap_or(i64::MAX)
        }) {
            return commit_write(
                client,
                false,
                existing
                    .get("note_id")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                &deck,
                &note_type,
                existing
                    .get("fields")
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or(fields),
                existing
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or(tags),
                Some(duplicate_key),
                None,
            )
            .await;
        }
    }
    if note_id == 0 {
        return Err(ToolError::new(
            "add_note_failed",
            "Anki did not create the note (duplicate or invalid)",
        ));
    }
    commit_write(
        client,
        true,
        note_id,
        &deck,
        &note_type,
        fields,
        tags,
        Some(duplicate_key),
        None,
    )
    .await
}

pub async fn update_note(args: &Value, client: &dyn AnkiConnect) -> Result<Value, ToolError> {
    let note_id = args
        .get("note_id")
        .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
        .ok_or_else(|| {
            ToolError::new(
                "invalid_note_id",
                "note_id is required and must be an integer",
            )
        })?;
    let infos = client
        .invoke("notesInfo", Some(json!({ "notes": [note_id] })))
        .await?
        .as_array()
        .cloned()
        .unwrap_or_default();
    if infos.is_empty() || infos[0].is_null() {
        return Err(ToolError::with_details(
            "unknown_note",
            format!("Unknown note_id {note_id}"),
            json!({ "note_id": note_id }),
        ));
    }
    let info = &infos[0];
    let note_type = info
        .get("modelName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let model = model_fields(client, &note_type).await?;
    let mut payload = json!({ "id": note_id });
    let mut updated = Map::new();
    if args.get("fields").is_some() && !args.get("fields").unwrap().is_null() {
        let fields = validate_fields(args.get("fields").unwrap(), &model, &note_type)?;
        payload["fields"] = Value::Object(fields.clone());
        updated.insert("fields".into(), Value::Object(fields));
    }
    if args.get("tags").is_some() && !args.get("tags").unwrap().is_null() {
        let tags = parse_tags(args.get("tags"));
        payload["tags"] = json!(tags);
        updated.insert("tags".into(), json!(tags));
    }
    if updated.is_empty() {
        return Err(ToolError::new(
            "missing_update_payload",
            "Provide fields and/or tags to update",
        ));
    }
    client
        .invoke("updateNote", Some(json!({ "note": payload })))
        .await?;
    verify_local_note(client, note_id).await?;
    if let Err(exc) = sync_to_ankiweb(client).await {
        return Err(ToolError::with_details(
            "updated_local_sync_failed",
            format!(
                "Note {note_id} was updated in the local working copy but AnkiWeb sync failed: {exc}"
            ),
            json!({
                "note_id": note_id,
                "note_type": note_type,
                "updated": updated,
                "synced": false,
                "durable_store": "ankiweb",
                "local_store": "working_copy",
                "sync_error": exc.message,
            }),
        ));
    }
    Ok(json!({
        "note_id": note_id,
        "updated": updated,
        "note_type": note_type,
        "synced": true,
        "status": "updated",
        "durable_store": "ankiweb",
        "local_store": "working_copy",
    }))
}

pub async fn sync(client: &dyn AnkiConnect) -> Result<Value, ToolError> {
    client.invoke("sync", None).await?;
    Ok(json!({ "ok": true, "synced": true }))
}

pub async fn add_japanese_mining_note(
    args: &Value,
    client: &dyn AnkiConnect,
) -> Result<Value, ToolError> {
    let note_type = args
        .get("note_type")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| std::env::var("ANKI_JAPANESE_NOTE_TYPE").ok())
        .unwrap_or_else(|| JAPANESE_NOTE_TYPE.to_string())
        .trim()
        .to_string();
    let mining = parse_mining_args(args)?;
    require_deck(client, &mining.deck).await?;
    let model = match model_fields(client, &note_type).await {
        Ok(fields) => fields,
        Err(err) if err.code == "unknown_note_type" => {
            let available = err
                .details
                .get("available_note_types")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let list = available
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            return Err(ToolError::with_details(
                "unknown_note_type",
                format!(
                    "Japanese mining note type '{note_type}' was not found. Available note types: {list}"
                ),
                {
                    let mut details = err.details;
                    if let Some(obj) = details.as_object_mut() {
                        obj.insert(
                            "expected_note_type".into(),
                            Value::String(JAPANESE_NOTE_TYPE.into()),
                        );
                    }
                    details
                },
            ));
        }
        Err(err) => return Err(err),
    };
    let fields = map_japanese_fields(&mining, &model)?;
    let key = mining_duplicate_key(
        &mining.deck,
        &note_type,
        &mining.expression,
        &mining.reading,
    );
    let mut mapped_fields: Vec<String> = fields.keys().cloned().collect();
    mapped_fields.sort();
    let extra = Map::from_iter([(
        "mining".into(),
        json!({
            "expression": mining.expression,
            "reading": mining.reading,
            "meaning": mining.meaning,
            "mapped_fields": mapped_fields,
        }),
    )]);
    let candidates = notes_for_query(
        client,
        &expression_search_query(&mining.deck, &note_type, &mining.expression),
    )
    .await?;
    let exact: Vec<&Value> = candidates
        .iter()
        .filter(|note| {
            note.get("fields")
                .and_then(|f| f.as_object())
                .map(|f| is_exact_mining_duplicate(f, &key))
                .unwrap_or(false)
        })
        .collect();
    if !exact.is_empty() && !mining.allow_duplicate {
        let existing = exact
            .iter()
            .min_by_key(|n| {
                n.get("note_id")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(i64::MAX)
            })
            .unwrap();
        return commit_write(
            client,
            false,
            existing
                .get("note_id")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            &mining.deck,
            &note_type,
            existing
                .get("fields")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_else(|| fields.clone()),
            existing
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_else(|| mining.tags.clone()),
            Some(Value::Object(key.clone())),
            Some(extra.clone()),
        )
        .await;
    }
    let near = candidates.iter().any(|note| {
        note.get("fields")
            .and_then(|f| f.as_object())
            .map(|f| is_same_expression_different_reading(f, &key))
            .unwrap_or(false)
    });
    let allow_anki_duplicate = mining.allow_duplicate || near;
    let note_id = insert_note(
        client,
        &mining.deck,
        &note_type,
        &fields,
        &mining.tags,
        allow_anki_duplicate,
    )
    .await?;
    if note_id == 0 {
        let candidates = notes_for_query(
            client,
            &expression_search_query(&mining.deck, &note_type, &mining.expression),
        )
        .await?;
        let exact: Vec<&Value> = candidates
            .iter()
            .filter(|note| {
                note.get("fields")
                    .and_then(|f| f.as_object())
                    .map(|f| is_exact_mining_duplicate(f, &key))
                    .unwrap_or(false)
            })
            .collect();
        if let Some(existing) = exact.iter().min_by_key(|n| {
            n.get("note_id")
                .and_then(|v| v.as_i64())
                .unwrap_or(i64::MAX)
        }) {
            return commit_write(
                client,
                false,
                existing
                    .get("note_id")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                &mining.deck,
                &note_type,
                existing
                    .get("fields")
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or(fields),
                existing
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or(mining.tags),
                Some(Value::Object(key)),
                Some(extra),
            )
            .await;
        }
        return Err(ToolError::new(
            "add_note_failed",
            "Anki did not create the note (duplicate or invalid)",
        ));
    }
    commit_write(
        client,
        true,
        note_id,
        &mining.deck,
        &note_type,
        fields,
        mining.tags,
        Some(Value::Object(key)),
        Some(extra),
    )
    .await
}

pub async fn dispatch(
    name: &str,
    args: &Value,
    client: Arc<dyn AnkiConnect>,
) -> Result<Value, ToolError> {
    match name {
        "list_decks" => list_decks(client.as_ref()).await,
        "list_note_types" => list_note_types(client.as_ref()).await,
        "get_note_type_fields" => {
            let note_type = args.get("note_type").and_then(|v| v.as_str()).unwrap_or("");
            get_note_type_fields(note_type, client.as_ref()).await
        }
        "find_notes" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let limit = match args.get("limit") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_i64()
                        .or_else(|| v.as_u64().map(|n| n as i64))
                        .ok_or_else(|| {
                            ToolError::new("invalid_limit", "limit must be an integer")
                        })?,
                ),
            };
            find_notes(query, limit, client.as_ref()).await
        }
        "add_note" => add_note(args, client.as_ref()).await,
        "update_note" => update_note(args, client.as_ref()).await,
        "sync" => sync(client.as_ref()).await,
        "add_japanese_mining_note" => add_japanese_mining_note(args, client.as_ref()).await,
        _ => Err(ToolError::with_details(
            "unknown_tool",
            format!(
                "Unknown tool '{name}'. Available: {}",
                TOOL_NAMES.join(", ")
            ),
            json!({ "available_tools": TOOL_NAMES }),
        )),
    }
}

pub fn tool_result_text(payload: &Value) -> String {
    serde_json::to_string_pretty(payload).unwrap_or_else(|_| payload.to_string())
}
