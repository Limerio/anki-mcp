//! Local smoke contract covering the PR acceptance checklist without a live Anki:
//! bearer auth, well-known metadata, and the eight-tool surface.

use std::sync::{Mutex, OnceLock};

use anki_mcp::auth::{authenticate, protected_resource_metadata, www_authenticate};
use anki_mcp::oauth_as::{authorization_server_metadata, login_configured, OAuthStore};
use anki_mcp::tools::TOOL_NAMES;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn setup_bearer() {
    std::env::set_var("MCP_BEARER_TOKEN", "smoke-secret");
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

#[test]
fn eight_tools_are_exported() {
    assert_eq!(TOOL_NAMES.len(), 8);
    assert!(TOOL_NAMES.contains(&"add_japanese_mining_note"));
}

#[test]
fn bearer_401_and_200() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer();
    let store = OAuthStore::new();
    let missing = authenticate(None, &store).unwrap_err();
    assert_eq!(missing.http_status, 401);
    assert!(www_authenticate(Some("invalid_request"), Some(&missing.message)).contains("Bearer"));

    let ok = authenticate(Some("Bearer smoke-secret"), &store).unwrap();
    assert_eq!(ok["method"], "bearer_token");
}

#[test]
fn well_known_metadata_shapes() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer();
    let resource = protected_resource_metadata();
    assert_eq!(resource["resource"], "https://anki-mcp.example.test");
    assert!(resource["authorization_servers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("https://anki-mcp.example.test")));

    let as_meta = authorization_server_metadata();
    assert_eq!(as_meta["issuer"], "https://anki-mcp.example.test");
    assert!(as_meta["authorization_endpoint"]
        .as_str()
        .unwrap()
        .ends_with("/authorize"));
    assert!(as_meta["token_endpoint"]
        .as_str()
        .unwrap()
        .ends_with("/token"));
    assert!(as_meta["registration_endpoint"]
        .as_str()
        .unwrap()
        .ends_with("/register"));
}

#[test]
fn oauth_login_requires_userinfo_url() {
    let _guard = env_lock().lock().unwrap();
    setup_bearer();
    std::env::set_var("MCP_OIDC_CLIENT_ID", "id");
    std::env::set_var("MCP_OIDC_CLIENT_SECRET", "secret");
    std::env::set_var("MCP_OIDC_AUTH_URL", "https://auth.example/authorize");
    std::env::set_var("MCP_OIDC_TOKEN_URL", "https://auth.example/token");
    std::env::remove_var("MCP_OIDC_USERINFO_URL");
    assert!(!login_configured());
    std::env::set_var("MCP_OIDC_USERINFO_URL", "https://auth.example/userinfo");
    assert!(login_configured());
}
