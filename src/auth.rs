use std::sync::Arc;

use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::error_json::error_message_payload;
use crate::oauth_as::{issuer, login_configured, lookup_access_token, public_url, OAuthStore};

pub const AUTH_REALM: &str = "anki-mcp";

#[derive(Debug, Error, Clone)]
#[error("{message}")]
pub struct AuthError {
    pub message: String,
    pub code: String,
    pub http_status: u16,
}

impl AuthError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, http_status: u16) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            http_status,
        }
    }

    pub fn as_dict(&self) -> Value {
        error_message_payload(&self.code, &self.message, None)
    }
}

pub fn bearer_token() -> String {
    std::env::var("MCP_BEARER_TOKEN").unwrap_or_default()
}

pub fn auth_configured() -> bool {
    !bearer_token().is_empty() || login_configured()
}

pub fn protected_resource_metadata() -> Value {
    json!({
        "resource": public_url(),
        "authorization_servers": [issuer()],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["mcp"],
        "resource_documentation": format!("{}/", public_url()),
    })
}

pub fn www_authenticate(error: Option<&str>, description: Option<&str>) -> String {
    let mut parts = vec![
        format!("Bearer realm=\"{AUTH_REALM}\""),
        format!(
            "resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
            public_url()
        ),
    ];
    if let Some(error) = error {
        parts.push(format!("error=\"{error}\""));
    }
    if let Some(description) = description {
        let escaped = description.replace('"', "'");
        parts.push(format!("error_description=\"{escaped}\""));
    }
    parts.join(", ")
}

fn extract_bearer(authorization: Option<&str>) -> Option<String> {
    let authorization = authorization?;
    let (scheme, rest) = authorization.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn token_matches_shared_secret(token: &str) -> bool {
    let expected = bearer_token();
    if expected.is_empty() {
        return false;
    }
    bool::from(token.as_bytes().ct_eq(expected.as_bytes()))
}

pub fn authenticate(authorization: Option<&str>, store: &OAuthStore) -> Result<Value, AuthError> {
    if !auth_configured() {
        return Err(AuthError::new(
            "auth_not_configured",
            "MCP authentication is not configured on the server",
            503,
        ));
    }
    let token = extract_bearer(authorization).ok_or_else(|| {
        AuthError::new(
            "unauthorized",
            "Missing or malformed Authorization Bearer token",
            401,
        )
    })?;
    if token_matches_shared_secret(&token) {
        return Ok(json!({ "method": "bearer_token", "sub": "mcp-bearer" }));
    }
    if let Some(principal) = lookup_access_token(store, &token) {
        if principal.resource.trim_end_matches('/') != public_url().trim_end_matches('/') {
            return Err(AuthError::new(
                "invalid_token",
                "Token was not issued for this resource",
                401,
            ));
        }
        return Ok(json!({
            "method": "oauth",
            "sub": principal.sub,
            "client_id": principal.client_id,
            "scope": principal.scope,
        }));
    }
    Err(AuthError::new("unauthorized", "Invalid bearer token", 401))
}

pub type SharedStore = Arc<OAuthStore>;
