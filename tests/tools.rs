use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anki_mcp::anki_connect::{AnkiConnect, AnkiConnectError, ALLOWED_ACTIONS};
use anki_mcp::tools::{self, ToolError};
use async_trait::async_trait;
use serde_json::{json, Value};

const LIVE_JAPANESE_FIELDS: &[&str] = &[
    "Vocabulary-Kanji",
    "Vocabulary-Furigana",
    "Vocabulary-Kana",
    "Vocabulary-English",
    "Vocabulary-Audio",
    "Vocabulary-Pos",
    "Caution",
    "Expression",
    "Reading",
    "Sentence-Kana",
    "Sentence-English",
    "Sentence-Clozed",
    "Sentence-Audio",
    "Sentence-Image",
    "Notes",
    "Core-Index",
    "Optimized-Voc-Index",
    "Optimized-Sent-Index",
];

const LIVE_MANGA_KAISHI_FIELDS: &[&str] = &[
    "Expression",
    "Reading",
    "Meaning",
    "Example",
    "Example Meaning",
    "Notes",
    "Expression Furigana",
    "Expression Audio",
    "Example Furigana",
    "Example Audio",
    "Pitch Accent",
    "Pitch Accent Notes",
    "Picture",
];

#[derive(Default)]
struct FakeState {
    decks: Vec<String>,
    models: Vec<String>,
    model_fields: HashMap<String, Vec<String>>,
    notes: Vec<Value>,
    add_calls: usize,
    sync_calls: usize,
    sync_fail: bool,
    next_id: i64,
}

struct FakeAnki {
    state: Mutex<FakeState>,
}

impl FakeAnki {
    fn new() -> Self {
        let mut model_fields = HashMap::new();
        model_fields.insert(
            "Japanese".into(),
            LIVE_JAPANESE_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        );
        model_fields.insert(
            "Japanese Manga - Kaishi".into(),
            LIVE_MANGA_KAISHI_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        );
        Self {
            state: Mutex::new(FakeState {
                decks: vec!["Mining".into()],
                models: vec!["Japanese".into(), "Japanese Manga - Kaishi".into()],
                model_fields,
                notes: Vec::new(),
                add_calls: 0,
                sync_calls: 0,
                sync_fail: false,
                next_id: 100,
            }),
        }
    }
}

#[async_trait]
impl AnkiConnect for FakeAnki {
    async fn invoke(&self, action: &str, params: Option<Value>) -> Result<Value, AnkiConnectError> {
        let params = params.unwrap_or_else(|| json!({}));
        let mut state = self.state.lock().unwrap();
        match action {
            "deckNames" => Ok(json!(state.decks)),
            "modelNames" => Ok(json!(state.models)),
            "modelFieldNames" => {
                let name = params["modelName"].as_str().unwrap_or_default();
                Ok(json!(state
                    .model_fields
                    .get(name)
                    .cloned()
                    .unwrap_or_default()))
            }
            "findNotes" => {
                let query = params["query"].as_str().unwrap_or_default().to_string();
                let mut ids = Vec::new();
                for note in &state.notes {
                    let expr = note["fields"]
                        .get("Vocabulary-Kanji")
                        .or_else(|| note["fields"].get("Expression"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let deck = note["deck"].as_str().unwrap_or("");
                    let note_type = note["note_type"].as_str().unwrap_or("");
                    if !expr.is_empty()
                        && query.contains(expr)
                        && query.contains(deck)
                        && query.contains(note_type)
                    {
                        ids.push(note["note_id"].as_i64().unwrap());
                    }
                }
                Ok(json!(ids))
            }
            "notesInfo" => {
                let wanted: Vec<i64> = params["notes"]
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .filter_map(|v| v.as_i64())
                    .collect();
                let mut out = Vec::new();
                for note in &state.notes {
                    let id = note["note_id"].as_i64().unwrap();
                    if !wanted.contains(&id) {
                        continue;
                    }
                    let mut fields = serde_json::Map::new();
                    if let Some(obj) = note["fields"].as_object() {
                        for (k, v) in obj {
                            fields.insert(k.clone(), json!({ "value": v }));
                        }
                    }
                    out.push(json!({
                        "noteId": id,
                        "modelName": note["note_type"],
                        "tags": note["tags"],
                        "fields": fields,
                        "cards": [id],
                    }));
                }
                Ok(json!(out))
            }
            "addNote" => {
                state.add_calls += 1;
                let note = &params["note"];
                let note_id = state.next_id;
                state.next_id += 1;
                state.notes.push(json!({
                    "note_id": note_id,
                    "deck": note["deckName"],
                    "note_type": note["modelName"],
                    "fields": note["fields"],
                    "tags": note.get("tags").cloned().unwrap_or_else(|| json!([])),
                }));
                Ok(json!(note_id))
            }
            "updateNote" => {
                let payload = &params["note"];
                let note_id = payload["id"].as_i64().unwrap();
                for note in &mut state.notes {
                    if note["note_id"].as_i64() != Some(note_id) {
                        continue;
                    }
                    if let Some(fields) = payload.get("fields").and_then(|v| v.as_object()) {
                        if let Some(dest) = note["fields"].as_object_mut() {
                            for (k, v) in fields {
                                dest.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    if let Some(tags) = payload.get("tags") {
                        note["tags"] = tags.clone();
                    }
                }
                Ok(Value::Null)
            }
            "sync" => {
                state.sync_calls += 1;
                if state.sync_fail {
                    return Err(AnkiConnectError::new("anki_error", "cannot sync"));
                }
                Ok(Value::Null)
            }
            other => panic!("unexpected action {other}"),
        }
    }
}

#[test]
fn destructive_actions_are_not_allowed() {
    let blocked = [
        "deleteNotes",
        "deleteDecks",
        "addNotes",
        "createModel",
        "createDeck",
        "guiExitAnki",
        "storeMediaFile",
        "updateModelTemplates",
        "modelFieldRemove",
    ];
    for action in blocked {
        assert!(!ALLOWED_ACTIONS.contains(action));
    }
}

#[tokio::test]
async fn client_rejects_non_allowlisted_action() {
    let client = anki_mcp::anki_connect::AnkiConnectClient::new("http://127.0.0.1:9", "x");
    let err = client
        .invoke("deleteNotes", Some(json!({ "notes": [1] })))
        .await
        .unwrap_err();
    assert_eq!(err.code, "action_not_allowed");
}

#[test]
fn mcp_surface_is_least_privilege() {
    assert_eq!(
        tools::TOOL_NAMES
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        [
            "list_decks",
            "list_note_types",
            "get_note_type_fields",
            "find_notes",
            "add_note",
            "update_note",
            "sync",
            "add_japanese_mining_note",
        ]
        .into_iter()
        .collect()
    );
}

#[tokio::test]
async fn unknown_deck_and_note_type() {
    struct MapClient {
        decks: Vec<String>,
        models: Vec<String>,
    }
    #[async_trait]
    impl AnkiConnect for MapClient {
        async fn invoke(
            &self,
            action: &str,
            _params: Option<Value>,
        ) -> Result<Value, AnkiConnectError> {
            match action {
                "deckNames" => Ok(json!(self.decks)),
                "modelNames" => Ok(json!(self.models)),
                other => panic!("{other}"),
            }
        }
    }
    let client = Arc::new(MapClient {
        decks: vec!["Default".into()],
        models: vec!["Basic".into()],
    });
    let err = tools::dispatch(
        "add_japanese_mining_note",
        &json!({ "expression": "猫", "meaning": "cat", "deck": "Nope" }),
        client.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "unknown_deck");
    assert!(err.details["available_decks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("Default")));

    let client = Arc::new(MapClient {
        decks: vec!["Mining".into()],
        models: vec!["Basic".into()],
    });
    let err = tools::dispatch(
        "add_japanese_mining_note",
        &json!({ "expression": "猫", "meaning": "cat", "deck": "Mining" }),
        client,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "unknown_note_type");
    assert!(err.details["available_note_types"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("Basic")));
}

#[tokio::test]
async fn add_note_rejects_unknown_fields() {
    struct MapClient;
    #[async_trait]
    impl AnkiConnect for MapClient {
        async fn invoke(
            &self,
            action: &str,
            _params: Option<Value>,
        ) -> Result<Value, AnkiConnectError> {
            match action {
                "deckNames" => Ok(json!(["Mining"])),
                "modelNames" => Ok(json!(["Japanese"])),
                "modelFieldNames" => Ok(json!(["Vocabulary-Kanji", "Vocabulary-English"])),
                other => panic!("{other}"),
            }
        }
    }
    let err = tools::dispatch(
        "add_note",
        &json!({
            "deck": "Mining",
            "note_type": "Japanese",
            "fields": { "Front": "x" }
        }),
        Arc::new(MapClient),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "unknown_note_fields");
    assert_eq!(err.details["unknown_fields"], json!(["Front"]));
}

#[tokio::test]
async fn retry_returns_existing_note_without_creating() {
    std::env::set_var("ANKI_SYNC_RETRIES", "1");
    std::env::set_var("ANKI_SYNC_RETRY_DELAY", "0");
    let client = Arc::new(FakeAnki::new());
    let args = json!({
        "expression": "巻き込む",
        "reading": "まきこむ",
        "meaning": "to involve",
        "example": "first sentence",
        "deck": "Mining",
        "tags": ["manga"],
    });
    let first = tools::dispatch("add_japanese_mining_note", &args, client.clone())
        .await
        .unwrap();
    assert_eq!(first["created"], true);
    assert_eq!(first["status"], "created");
    assert_eq!(first["synced"], true);
    assert_eq!(first["note_type"], "Japanese Manga - Kaishi");
    assert_eq!(first["fields"]["Expression"], "巻き込む");
    assert_eq!(first["fields"]["Reading"], "まきこむ");
    assert_eq!(first["fields"]["Meaning"], "to involve");
    assert_eq!(first["fields"]["Example"], "first sentence");
    assert!(first["fields"].get("Vocabulary-Kanji").is_none());
    assert_eq!(client.state.lock().unwrap().sync_calls, 1);

    let mut retry_args = args.clone();
    retry_args["example"] = json!("other sentence from later page");
    let retry = tools::dispatch("add_japanese_mining_note", &retry_args, client.clone())
        .await
        .unwrap();
    assert_eq!(retry["created"], false);
    assert_eq!(retry["status"], "existing_duplicate");
    assert_eq!(retry["note_id"], first["note_id"]);
    let state = client.state.lock().unwrap();
    assert_eq!(state.add_calls, 1);
    assert_eq!(state.notes.len(), 1);
}

#[tokio::test]
async fn homograph_and_inflection_are_not_merged() {
    std::env::set_var("ANKI_SYNC_RETRIES", "1");
    std::env::set_var("ANKI_SYNC_RETRY_DELAY", "0");
    let client = Arc::new(FakeAnki::new());
    let sei = tools::dispatch(
        "add_japanese_mining_note",
        &json!({ "expression": "生", "reading": "せい", "meaning": "life", "deck": "Mining" }),
        client.clone(),
    )
    .await
    .unwrap();
    let nama = tools::dispatch(
        "add_japanese_mining_note",
        &json!({ "expression": "生", "reading": "なま", "meaning": "raw", "deck": "Mining" }),
        client.clone(),
    )
    .await
    .unwrap();
    let inflected = tools::dispatch(
        "add_japanese_mining_note",
        &json!({
            "expression": "巻き込んで",
            "reading": "まきこんで",
            "meaning": "involving",
            "deck": "Mining"
        }),
        client.clone(),
    )
    .await
    .unwrap();
    assert!(sei["created"].as_bool().unwrap());
    assert!(nama["created"].as_bool().unwrap());
    assert!(inflected["created"].as_bool().unwrap());
    assert_ne!(sei["note_id"], nama["note_id"]);
    let state = client.state.lock().unwrap();
    assert_eq!(state.add_calls, 3);
    assert_eq!(state.notes.len(), 3);
    assert_eq!(state.sync_calls, 3);
}

#[tokio::test]
async fn sync_failure_is_partial_and_retry_does_not_duplicate() {
    std::env::set_var("ANKI_SYNC_RETRIES", "1");
    std::env::set_var("ANKI_SYNC_RETRY_DELAY", "0");
    let client = Arc::new(FakeAnki::new());
    client.state.lock().unwrap().sync_fail = true;
    let args = json!({ "expression": "猫", "reading": "ねこ", "meaning": "cat", "deck": "Mining" });
    let err = tools::dispatch("add_japanese_mining_note", &args, client.clone())
        .await
        .unwrap_err();
    assert_eq!(err.code, "created_local_sync_failed");
    assert_eq!(err.details["status"], "created_local_sync_failed");
    assert_eq!(err.details["created"], true);
    assert_eq!(err.details["synced"], false);
    assert_eq!(client.state.lock().unwrap().add_calls, 1);
    let note_id = err.details["note_id"].clone();
    client.state.lock().unwrap().sync_fail = false;
    let retry = tools::dispatch("add_japanese_mining_note", &args, client.clone())
        .await
        .unwrap();
    assert_eq!(retry["created"], false);
    assert_eq!(retry["status"], "existing_duplicate");
    assert_eq!(retry["synced"], true);
    assert_eq!(retry["note_id"], note_id);
    let state = client.state.lock().unwrap();
    assert_eq!(state.add_calls, 1);
    assert_eq!(state.notes.len(), 1);
}

#[tokio::test]
async fn sample_tool_payloads_succeed() {
    std::env::set_var("ANKI_SYNC_RETRIES", "1");
    std::env::set_var("ANKI_SYNC_RETRY_DELAY", "0");
    let client = Arc::new(FakeAnki::new());
    let _ = tools::dispatch("list_decks", &json!({}), client.clone())
        .await
        .unwrap();
    let _ = tools::dispatch("list_note_types", &json!({}), client.clone())
        .await
        .unwrap();
    let _ = tools::dispatch(
        "get_note_type_fields",
        &json!({ "note_type": "Japanese Manga - Kaishi" }),
        client.clone(),
    )
    .await
    .unwrap();
    let _ = tools::dispatch(
        "find_notes",
        &json!({ "query": "deck:Mining" }),
        client.clone(),
    )
    .await
    .unwrap();
    let added = tools::dispatch(
        "add_note",
        &json!({
            "deck": "Mining",
            "note_type": "Japanese",
            "fields": { "Vocabulary-Kanji": "猫" }
        }),
        client.clone(),
    )
    .await
    .unwrap();
    let _ = tools::dispatch(
        "update_note",
        &json!({ "note_id": added["note_id"], "tags": ["manga"] }),
        client.clone(),
    )
    .await
    .unwrap();
    let _ = tools::dispatch("sync", &json!({}), client.clone())
        .await
        .unwrap();
    let _ = tools::dispatch(
        "add_japanese_mining_note",
        &json!({
            "expression": "犬",
            "reading": "いぬ",
            "meaning": "dog",
            "deck": "Mining"
        }),
        client,
    )
    .await
    .unwrap();
    let _ = ToolError::new("unknown_deck", "Unknown deck");
}
