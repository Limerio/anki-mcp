use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use anki_mcp::auth::{authenticate, protected_resource_metadata, www_authenticate};
use anki_mcp::oauth_as::{
    authorization_server_metadata, begin_authorize, exchange_token, issue_tokens, register_client,
    OAuthStore,
};
use base64::Engine;
use serde_json::json;
use sha2::Digest;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn setup_bearer_only() {
    std::env::set_var("MCP_BEARER_TOKEN", "test-secret-token");
    std::env::set_var("MCP_PUBLIC_URL", "https://anki-mcp.example.test");
    std::env::set_var("MCP_OAUTH_ISSUER", "https://anki-mcp.example.test");
    for key in [
        "MCP_OIDC_CLIENT_ID",
        "MCP_OIDC_CLIENT_SECRET",
        "MCP_OIDC_AUTH_URL",
        "MCP_OIDC_TOKEN_URL",
        "MCP_OIDC_USERINFO_URL",
        "MCP_OAUTH_STORE_PATH",
    ] {
        std::env::remove_var(key);
    }
}

fn setup_oauth_login() {
    setup_bearer_only();
    std::env::set_var("MCP_OIDC_CLIENT_ID", "anki-mcp");
    std::env::set_var("MCP_OIDC_CLIENT_SECRET", "secret");
    std::env::set_var("MCP_OIDC_AUTH_URL", "https://auth.example/authorize");
    std::env::set_var("MCP_OIDC_TOKEN_URL", "https://auth.example/token");
    std::env::set_var("MCP_OIDC_USERINFO_URL", "https://auth.example/userinfo");
}

#[test]
fn missing_header_is_unauthorized() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer_only();
    let store = OAuthStore::new();
    let err = authenticate(None, &store).unwrap_err();
    assert_eq!(err.http_status, 401);
    assert!(www_authenticate(None, None).contains("Bearer"));
}

#[test]
fn valid_bearer_token() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer_only();
    let store = OAuthStore::new();
    let principal = authenticate(Some("Bearer test-secret-token"), &store).unwrap();
    assert_eq!(principal["method"], "bearer_token");
}

#[test]
fn wrong_token_rejected() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer_only();
    let store = OAuthStore::new();
    let err = authenticate(Some("Bearer other"), &store).unwrap_err();
    assert_eq!(err.code, "unauthorized");
}

#[test]
fn oauth_access_token_accepted() {
    let _guard = env_lock().lock().unwrap();
    setup_oauth_login();
    let store = OAuthStore::new();
    let tokens = issue_tokens(
        &store,
        "client",
        "user-1",
        "mcp",
        "https://anki-mcp.example.test",
    );
    let principal = authenticate(
        Some(&format!(
            "Bearer {}",
            tokens["access_token"].as_str().unwrap()
        )),
        &store,
    )
    .unwrap();
    assert_eq!(principal["method"], "oauth");
    assert_eq!(principal["sub"], "user-1");
}

#[test]
fn upstream_shaped_jwt_is_not_accepted() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer_only();
    let store = OAuthStore::new();
    assert!(authenticate(Some("Bearer aaa.bbb.ccc"), &store).is_err());
}

#[test]
fn protected_resource_metadata_points_at_self() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer_only();
    let meta = protected_resource_metadata();
    assert_eq!(meta["resource"], "https://anki-mcp.example.test");
    assert_eq!(
        meta["authorization_servers"],
        json!(["https://anki-mcp.example.test"])
    );
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn dcr_and_pkce_token_exchange() {
    // Guard must span awaits so parallel tests cannot mutate process env mid-flow.
    let _guard = env_lock().lock().unwrap();
    setup_oauth_login();
    let store = OAuthStore::new();
    let registered = register_client(
        &store,
        &json!({
            "client_name": "test",
            "redirect_uris": ["http://127.0.0.1:8765/callback"],
            "token_endpoint_auth_method": "none",
        }),
    )
    .unwrap();
    let verifier = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";
    let mut hasher = sha2::Sha256::new();
    hasher.update(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hasher.finalize());
    let mut query = HashMap::new();
    query.insert(
        "client_id".into(),
        vec![registered["client_id"].as_str().unwrap().to_string()],
    );
    query.insert(
        "redirect_uri".into(),
        vec!["http://127.0.0.1:8765/callback".into()],
    );
    query.insert("response_type".into(), vec!["code".into()]);
    query.insert("code_challenge".into(), vec![challenge.clone()]);
    query.insert("code_challenge_method".into(), vec!["S256".into()]);
    query.insert("state".into(), vec!["client-state".into()]);
    query.insert(
        "resource".into(),
        vec!["https://anki-mcp.example.test".into()],
    );
    let location = begin_authorize(&store, &query).await.unwrap();
    let parsed = url::Url::parse(&location).unwrap();
    assert_eq!(parsed.scheme(), "https");
    assert_eq!(parsed.host_str(), Some("auth.example"));
    let login_state = parsed
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.to_string())
        .unwrap();
    let pending = store.take_login_for_test(&login_state).unwrap();
    store.insert_code_for_test(
        "test-auth-code",
        json!({
            "client_id": pending["client_id"],
            "redirect_uri": pending["redirect_uri"],
            "code_challenge": pending["code_challenge"],
            "code_challenge_method": pending["code_challenge_method"],
            "scope": pending["scope"],
            "resource": pending["resource"],
            "sub": "akadmin",
            "expires_at": 1e12,
        }),
    );
    let mut form = HashMap::new();
    form.insert("grant_type".into(), vec!["authorization_code".into()]);
    form.insert("code".into(), vec!["test-auth-code".into()]);
    form.insert(
        "redirect_uri".into(),
        vec!["http://127.0.0.1:8765/callback".into()],
    );
    form.insert(
        "client_id".into(),
        vec![registered["client_id"].as_str().unwrap().to_string()],
    );
    form.insert("code_verifier".into(), vec![verifier.into()]);
    form.insert(
        "resource".into(),
        vec!["https://anki-mcp.example.test".into()],
    );
    let tokens = exchange_token(&store, &form, None).await.unwrap();
    assert_eq!(tokens["token_type"], "Bearer");
    assert!(tokens.get("access_token").is_some());
    assert!(tokens.get("refresh_token").is_some());
    let principal = authenticate(
        Some(&format!(
            "Bearer {}",
            tokens["access_token"].as_str().unwrap()
        )),
        &store,
    )
    .unwrap();
    assert_eq!(principal["sub"], "akadmin");

    let mut refresh_form = HashMap::new();
    refresh_form.insert("grant_type".into(), vec!["refresh_token".into()]);
    refresh_form.insert(
        "refresh_token".into(),
        vec![tokens["refresh_token"].as_str().unwrap().to_string()],
    );
    refresh_form.insert(
        "client_id".into(),
        vec![registered["client_id"].as_str().unwrap().to_string()],
    );
    refresh_form.insert(
        "resource".into(),
        vec!["https://anki-mcp.example.test".into()],
    );
    let refreshed = exchange_token(&store, &refresh_form, None).await.unwrap();
    assert_ne!(refreshed["access_token"], tokens["access_token"]);
    assert!(authenticate(
        Some(&format!(
            "Bearer {}",
            tokens["access_token"].as_str().unwrap()
        )),
        &store,
    )
    .is_err());
    authenticate(
        Some(&format!(
            "Bearer {}",
            refreshed["access_token"].as_str().unwrap()
        )),
        &store,
    )
    .unwrap();
}

#[test]
fn metadata_advertises_pkce_and_dcr() {
    let _guard = env_lock().lock().unwrap();
    setup_oauth_login();
    let meta = authorization_server_metadata();
    assert_eq!(meta["issuer"], "https://anki-mcp.example.test");
    assert!(meta["code_challenge_methods_supported"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("S256")));
    assert!(meta["registration_endpoint"]
        .as_str()
        .unwrap()
        .ends_with("/register"));
}
