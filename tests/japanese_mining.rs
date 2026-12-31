use anki_mcp::japanese_mining::{map_japanese_fields, parse_mining_args, FIELD_MAP};
use serde_json::json;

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

#[test]
fn maps_onto_manga_kaishi_schema() {
    let note = parse_mining_args(&json!({
        "expression": "巻き込む",
        "reading": "まきこむ",
        "meaning": "to involve",
        "example": "俺のせいで巻き込んじまってすいません。",
        "example_translation": "I'm sorry I ended up dragging you into this.",
        "notes": "casual contraction",
        "deck": "Japanese::Manga Mining",
        "tags": ["manga", "mining"],
    }))
    .unwrap();
    let fields: Vec<String> = LIVE_MANGA_KAISHI_FIELDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mapped = map_japanese_fields(&note, &fields).unwrap();
    assert_eq!(mapped["Expression"], "巻き込む");
    assert_eq!(mapped["Reading"], "まきこむ");
    assert_eq!(mapped["Meaning"], "to involve");
    assert_eq!(mapped["Example"], "俺のせいで巻き込んじまってすいません。");
    assert_eq!(
        mapped["Example Meaning"],
        "I'm sorry I ended up dragging you into this."
    );
    assert_eq!(mapped["Notes"], "casual contraction");
    assert!(!mapped.contains_key("Expression Audio"));
    assert!(!mapped.contains_key("Picture"));
}

#[test]
fn requires_expression_meaning_deck() {
    let err = parse_mining_args(&json!({ "reading": "あ" })).unwrap_err();
    assert_eq!(err.code, "missing_required_fields");
    let missing = err.details["missing"].as_array().unwrap();
    let missing: Vec<&str> = missing.iter().filter_map(|v| v.as_str()).collect();
    assert!(missing.contains(&"expression"));
    assert!(missing.contains(&"meaning"));
    assert!(missing.contains(&"deck"));
}

#[test]
fn missing_anki_fields_are_named() {
    let note = parse_mining_args(&json!({
        "expression": "猫",
        "meaning": "cat",
        "deck": "Mining",
    }))
    .unwrap();
    let err = map_japanese_fields(&note, &["Front".into(), "Back".into()]).unwrap_err();
    assert_eq!(err.code, "field_mapping_error");
    let missing: Vec<&str> = err.details["missing_mappings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item.get("anki_field")?.as_str())
        .collect();
    assert!(missing.contains(&"Expression"));
    assert!(missing.contains(&"Meaning"));
    assert_eq!(err.details["actual_fields"], json!(["Front", "Back"]));
    assert_eq!(
        err.details["expected_map"]["expression"],
        json!(
            FIELD_MAP
                .iter()
                .find(|(k, _)| *k == "expression")
                .unwrap()
                .1
        )
    );
}
