use anki_mcp::duplicates::{
    expression_search_query, is_exact_mining_duplicate, is_same_expression_different_reading,
    mining_duplicate_key, normalize_key_part,
};
use serde_json::{json, Map, Value};

fn fields_from(map: &[(&str, &str)]) -> Map<String, Value> {
    map.iter()
        .map(|(k, v)| ((*k).to_string(), Value::String((*v).to_string())))
        .collect()
}

#[test]
fn canonical_key_normalizes_nfc_and_strip() {
    let key = mining_duplicate_key("  Mining  ", "Japanese", " 巻き込む ", " まきこむ ");
    assert_eq!(key.get("deck").and_then(|v| v.as_str()), Some("Mining"));
    assert_eq!(
        key.get("note_type").and_then(|v| v.as_str()),
        Some("Japanese")
    );
    assert_eq!(
        key.get("expression").and_then(|v| v.as_str()),
        Some("巻き込む")
    );
    assert_eq!(
        key.get("reading").and_then(|v| v.as_str()),
        Some("まきこむ")
    );
    assert_eq!(
        normalize_key_part(Some("か\u{3099}")),
        normalize_key_part(Some("が"))
    );
}

#[test]
fn search_query_scopes_deck_and_note_type() {
    let query = expression_search_query("Japanese::Manga Mining", "Japanese", "巻き込む");
    assert!(query.contains("deck:\"Japanese::Manga Mining\""));
    assert!(query.contains("note:\"Japanese\""));
    assert!(query.contains("Vocabulary-Kanji:\"巻き込む\""));
    assert!(query.contains("Expression:\"巻き込む\""));
}

#[test]
fn exact_match_requires_expression_and_reading() {
    let key = mining_duplicate_key("Mining", "Japanese", "生", "せい");
    let same = fields_from(&[
        ("Vocabulary-Kanji", "生"),
        ("Expression", "生"),
        ("Vocabulary-Kana", "せい"),
        ("Reading", "せい"),
    ]);
    let homograph = fields_from(&[
        ("Vocabulary-Kanji", "生"),
        ("Expression", "生"),
        ("Vocabulary-Kana", "なま"),
        ("Reading", "なま"),
    ]);
    let inflected = fields_from(&[
        ("Vocabulary-Kanji", "巻き込んで"),
        ("Expression", "巻き込んで"),
        ("Vocabulary-Kana", "まきこんで"),
        ("Reading", "まきこんで"),
    ]);
    assert!(is_exact_mining_duplicate(&same, &key));
    assert!(!is_exact_mining_duplicate(&homograph, &key));
    assert!(is_same_expression_different_reading(&homograph, &key));
    let wrap_key = mining_duplicate_key("Mining", "Japanese", "巻き込む", "まきこむ");
    assert!(!is_exact_mining_duplicate(&inflected, &wrap_key));
    assert!(!is_same_expression_different_reading(&inflected, &wrap_key));
    let manga = fields_from(&[("Expression", "生"), ("Reading", "せい")]);
    assert!(is_exact_mining_duplicate(&manga, &key));
    let _ = json!({});
}
