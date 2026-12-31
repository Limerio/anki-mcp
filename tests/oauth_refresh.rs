//! Regression: an expired access token must not take its refresh token with it.
//! Lives in its own test binary because it changes process-wide env.

use anki_mcp::oauth_as::{
    exchange_token, issue_tokens, lookup_access_token, register_client, OAuthStore,
};
use serde_json::json;

#[tokio::test]
async fn refresh_token_survives_access_token_expiry() {
    let resource = "https://anki-mcp.example.test";
    std::env::set_var("MCP_PUBLIC_URL", resource);
    std::env::set_var("MCP_OAUTH_ACCESS_TTL", "0");
    for key in [
        "CLIENT_ID",
        "CLIENT_SECRET",
        "AUTH_URL",
        "TOKEN_URL",
        "USERINFO_URL",
    ] {
        std::env::set_var(format!("MCP_OIDC_{key}"), "test");
    }
    let store = OAuthStore::new();
    let client = register_client(
        &store,
        &json!({ "redirect_uris": ["https://client.example/callback"] }),
    )
    .unwrap();
    let client_id = client["client_id"].as_str().unwrap();
    let tokens = issue_tokens(&store, client_id, "user", "mcp", resource);
    let access = tokens["access_token"].as_str().unwrap();
    assert!(lookup_access_token(&store, access).is_none());

    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), vec![v.to_string()]))
    .collect();
    let refreshed = exchange_token(&store, &form, None).await;
    assert!(refreshed.is_ok(), "{refreshed:?}");
}
