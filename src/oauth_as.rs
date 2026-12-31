//! MCP OAuth 2.1 authorization server for anki-mcp.
//!
//! This process is the authorization server for its own MCP resource. The
//! upstream OpenID Connect provider only authenticates humans during
//! `/authorize`. Access tokens for MCP calls are opaque tokens issued here,
//! never the provider's access tokens.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::error_json::oauth_error_payload;

fn access_ttl() -> u64 {
    std::env::var("MCP_OAUTH_ACCESS_TTL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3600)
}

fn refresh_ttl() -> u64 {
    std::env::var("MCP_OAUTH_REFRESH_TTL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30 * 24 * 3600)
}

const CODE_TTL: u64 = 300;
const LOGIN_TTL: u64 = 600;

fn dcr_limit() -> usize {
    std::env::var("MCP_OAUTH_DCR_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500)
}

#[derive(Debug, Error, Clone)]
#[error("{description}")]
pub struct OAuthError {
    pub error: String,
    pub description: String,
    pub http_status: u16,
}

impl OAuthError {
    pub fn new(error: impl Into<String>, description: impl Into<String>, http_status: u16) -> Self {
        Self {
            error: error.into(),
            description: description.into(),
            http_status,
        }
    }

    pub fn as_dict(&self) -> Value {
        oauth_error_payload(&self.error, &self.description)
    }
}

/// Canonical MCP resource URL. Required, with no default.
pub fn public_url() -> String {
    std::env::var("MCP_PUBLIC_URL")
        .expect("MCP_PUBLIC_URL must be set")
        .trim_end_matches('/')
        .to_string()
}

pub fn issuer() -> String {
    std::env::var("MCP_OAUTH_ISSUER")
        .unwrap_or_else(|_| public_url())
        .trim_end_matches('/')
        .to_string()
}

pub fn login_configured() -> bool {
    [
        "MCP_OIDC_CLIENT_ID",
        "MCP_OIDC_CLIENT_SECRET",
        "MCP_OIDC_AUTH_URL",
        "MCP_OIDC_TOKEN_URL",
        "MCP_OIDC_USERINFO_URL",
    ]
    .iter()
    .all(|name| std::env::var(name).is_ok_and(|v| !v.trim().is_empty()))
}

/// `sub` claims allowed to sign in. `None` means every user the provider accepts.
pub fn allowed_subjects() -> Option<Vec<String>> {
    let raw = std::env::var("MCP_OIDC_ALLOWED_SUBJECTS").ok()?;
    let subjects: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    (!subjects.is_empty()).then_some(subjects)
}

fn oidc_auth_url() -> Result<String, OAuthError> {
    std::env::var("MCP_OIDC_AUTH_URL").map_err(|_| {
        OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        )
    })
}

fn oidc_token_url() -> Result<String, OAuthError> {
    std::env::var("MCP_OIDC_TOKEN_URL").map_err(|_| {
        OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        )
    })
}

fn oidc_userinfo_url() -> Result<String, OAuthError> {
    std::env::var("MCP_OIDC_USERINFO_URL").map_err(|_| {
        OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        )
    })
}

fn oidc_client_id() -> Result<String, OAuthError> {
    std::env::var("MCP_OIDC_CLIENT_ID").map_err(|_| {
        OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        )
    })
}

fn oidc_client_secret() -> Result<String, OAuthError> {
    std::env::var("MCP_OIDC_CLIENT_SECRET").map_err(|_| {
        OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        )
    })
}

fn oidc_redirect_url() -> String {
    std::env::var("MCP_OIDC_REDIRECT_URL")
        .unwrap_or_else(|_| format!("{}/oauth/callback", public_url()))
}

fn oidc_scopes() -> String {
    std::env::var("MCP_OIDC_SCOPES").unwrap_or_else(|_| "openid profile email".into())
}

fn store_path() -> Option<PathBuf> {
    let path = std::env::var("MCP_OAUTH_STORE_PATH")
        .ok()?
        .trim()
        .to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(data)
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn hash_value(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    hex::encode(hasher.finalize())
}

fn b64url(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

fn pkce_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    b64url(&hasher.finalize())
}

fn token_urlsafe(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("os entropy");
    URL_SAFE_NO_PAD.encode(buf)
}

pub fn authorization_server_metadata() -> Value {
    let base = issuer();
    json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": [
            "none",
            "client_secret_post",
            "client_secret_basic",
        ],
        "scopes_supported": ["mcp"],
        "resource_indicators_supported": true,
    })
}

#[derive(Debug, Clone)]
pub struct AccessPrincipal {
    pub sub: String,
    pub client_id: String,
    pub resource: String,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientRecord {
    client_id: String,
    client_secret_hash: Option<String>,
    client_name: String,
    redirect_uris: Vec<String>,
    grant_types: Vec<String>,
    response_types: Vec<String>,
    token_endpoint_auth_method: String,
    created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LoginRecord {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    code_challenge_method: String,
    scope: String,
    resource: String,
    state: Option<String>,
    expires_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CodeRecord {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    code_challenge_method: String,
    scope: String,
    resource: String,
    sub: String,
    expires_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccessRecord {
    sub: String,
    client_id: String,
    scope: String,
    resource: String,
    expires_at: f64,
    refresh_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RefreshRecord {
    sub: String,
    client_id: String,
    scope: String,
    resource: String,
    expires_at: f64,
    access_hash: String,
}

/// A signed-in user who has not yet approved the requesting client.
#[derive(Debug, Clone)]
struct ConsentRecord {
    code: CodeRecord,
    state: Option<String>,
    expires_at: f64,
}

/// What the consent page shows before an authorization code is released.
#[derive(Debug, Clone)]
pub struct ConsentRequest {
    pub consent_id: String,
    pub client_name: String,
    pub redirect_uri: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedStore {
    clients: HashMap<String, ClientRecord>,
    access: HashMap<String, AccessRecord>,
    refresh: HashMap<String, RefreshRecord>,
}

#[derive(Default)]
struct StoreInner {
    clients: HashMap<String, ClientRecord>,
    logins: HashMap<String, LoginRecord>,
    codes: HashMap<String, CodeRecord>,
    consents: HashMap<String, ConsentRecord>,
    access: HashMap<String, AccessRecord>,
    refresh: HashMap<String, RefreshRecord>,
}

#[derive(Clone)]
pub struct OAuthStore {
    inner: Arc<Mutex<StoreInner>>,
}

impl Default for OAuthStore {
    fn default() -> Self {
        Self::new()
    }
}

impl OAuthStore {
    pub fn new() -> Self {
        let mut inner = StoreInner::default();
        if let Some(path) = store_path() {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(persisted) = serde_json::from_str::<PersistedStore>(&raw) {
                    inner.clients = persisted.clients;
                    inner.access = persisted.access;
                    inner.refresh = persisted.refresh;
                }
            }
        }
        Self {
            inner: Arc::new(Mutex::new(inner)),
        }
    }

    fn persist(inner: &StoreInner) {
        let Some(path) = store_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let payload = PersistedStore {
            clients: inner.clients.clone(),
            access: inner.access.clone(),
            refresh: inner.refresh.clone(),
        };
        let Ok(json) = serde_json::to_string(&payload) else {
            return;
        };
        let temporary = PathBuf::from(format!("{}.tmp", path.display()));
        let written =
            write_private(&temporary, json.as_bytes()).and_then(|()| fs::rename(&temporary, &path));
        if let Err(err) = written {
            tracing::warn!("could not persist OAuth store: {err}");
        }
    }

    fn purge_expired(inner: &mut StoreInner) {
        let now = now_secs();
        inner.logins.retain(|_, v| v.expires_at > now);
        inner.codes.retain(|_, v| v.expires_at > now);
        inner.consents.retain(|_, v| v.expires_at > now);
        let before = (inner.access.len(), inner.refresh.len());
        // An expired access token leaves its refresh token usable.
        inner.access.retain(|_, v| v.expires_at > now);
        let access = &mut inner.access;
        inner.refresh.retain(|_, v| {
            let live = v.expires_at > now;
            if !live {
                access.remove(&v.access_hash);
            }
            live
        });
        if before != (inner.access.len(), inner.refresh.len()) {
            Self::persist(inner);
        }
    }

    /// Test helper: inject an authorization code for PKCE exchange tests.
    pub fn insert_code_for_test(&self, code: &str, record: Value) {
        let mut inner = self.inner.lock().unwrap();
        inner.codes.insert(
            code.to_string(),
            CodeRecord {
                client_id: record["client_id"].as_str().unwrap().into(),
                redirect_uri: record["redirect_uri"].as_str().unwrap().into(),
                code_challenge: record["code_challenge"].as_str().unwrap().into(),
                code_challenge_method: record["code_challenge_method"].as_str().unwrap().into(),
                scope: record["scope"].as_str().unwrap().into(),
                resource: record["resource"].as_str().unwrap().into(),
                sub: record["sub"].as_str().unwrap().into(),
                expires_at: record["expires_at"].as_f64().unwrap_or(1e12),
            },
        );
    }

    pub fn take_login_for_test(&self, login_id: &str) -> Option<Value> {
        let inner = self.inner.lock().unwrap();
        inner.logins.get(login_id).map(|pending| {
            json!({
                "client_id": pending.client_id,
                "redirect_uri": pending.redirect_uri,
                "code_challenge": pending.code_challenge,
                "code_challenge_method": pending.code_challenge_method,
                "scope": pending.scope,
                "resource": pending.resource,
                "state": pending.state,
            })
        })
    }
}

fn canonical_resource(resource: Option<&str>) -> Result<String, OAuthError> {
    let expected = public_url();
    let Some(resource) = resource.filter(|r| !r.is_empty()) else {
        return Ok(expected);
    };
    let normalized = resource.trim_end_matches('/');
    if normalized != expected && resource != format!("{expected}/") {
        return Err(OAuthError::new(
            "invalid_target",
            "resource must identify this MCP server",
            400,
        ));
    }
    Ok(expected)
}

fn resolve_token_resource(
    issued_resource: &str,
    requested: Option<&str>,
) -> Result<String, OAuthError> {
    let mut expected = issued_resource.to_string();
    if let Some(resource) = requested {
        expected = canonical_resource(Some(resource))?;
        if expected != issued_resource {
            return Err(OAuthError::new("invalid_target", "resource mismatch", 400));
        }
    }
    Ok(expected)
}

fn validate_redirect(uri: &str) -> Result<(), OAuthError> {
    let parsed = url::Url::parse(uri).map_err(|_| {
        OAuthError::new(
            "invalid_redirect_uri",
            "redirect_uri must be https or localhost",
            400,
        )
    })?;
    if parsed.scheme() == "https" {
        return Ok(());
    }
    if parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1"))
    {
        return Ok(());
    }
    Err(OAuthError::new(
        "invalid_redirect_uri",
        "redirect_uri must be https or localhost",
        400,
    ))
}

pub fn register_client(store: &OAuthStore, body: &Value) -> Result<Value, OAuthError> {
    if !login_configured() {
        return Err(OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        ));
    }
    let redirect_uris = body
        .get("redirect_uris")
        .and_then(|v| v.as_array())
        .ok_or_else(|| OAuthError::new("invalid_client_metadata", "redirect_uris required", 400))?;
    if redirect_uris.is_empty() || !redirect_uris.iter().all(|u| u.is_string()) {
        return Err(OAuthError::new(
            "invalid_client_metadata",
            "redirect_uris required",
            400,
        ));
    }
    let redirect_uris: Vec<String> = redirect_uris
        .iter()
        .map(|u| u.as_str().unwrap().to_string())
        .collect();
    for uri in &redirect_uris {
        validate_redirect(uri)?;
    }
    let grant_types = body
        .get("grant_types")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec!["authorization_code".into(), "refresh_token".into()]);
    let response_types = body
        .get("response_types")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec!["code".into()]);
    if !grant_types.iter().any(|g| g == "authorization_code")
        || !response_types.iter().any(|r| r == "code")
    {
        return Err(OAuthError::new(
            "invalid_client_metadata",
            "authorization_code / code required",
            400,
        ));
    }
    let token_auth = body
        .get("token_endpoint_auth_method")
        .and_then(|v| v.as_str())
        .unwrap_or("none");
    if !matches!(
        token_auth,
        "none" | "client_secret_post" | "client_secret_basic"
    ) {
        return Err(OAuthError::new(
            "invalid_client_metadata",
            "unsupported token_endpoint_auth_method",
            400,
        ));
    }
    let client_id = token_urlsafe(24);
    let client_secret = if token_auth != "none" {
        Some(token_urlsafe(32))
    } else {
        None
    };
    let created_at = now_secs();
    let record = ClientRecord {
        client_id: client_id.clone(),
        client_secret_hash: client_secret.as_ref().map(|s| hash_value(s)),
        client_name: body
            .get("client_name")
            .and_then(|v| v.as_str())
            .unwrap_or("mcp-client")
            .to_string(),
        redirect_uris: redirect_uris.clone(),
        grant_types: grant_types.clone(),
        response_types: response_types.clone(),
        token_endpoint_auth_method: token_auth.to_string(),
        created_at,
    };
    {
        let mut inner = store.inner.lock().unwrap();
        OAuthStore::purge_expired(&mut inner);
        let limit = dcr_limit();
        if inner.clients.len() >= limit {
            let mut oldest: Vec<(String, f64)> = inner
                .clients
                .iter()
                .map(|(k, v)| (k.clone(), v.created_at))
                .collect();
            oldest.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            let remove_n = (oldest.len() / 10).max(1);
            for (id, _) in oldest.into_iter().take(remove_n) {
                inner.clients.remove(&id);
            }
        }
        inner.clients.insert(client_id.clone(), record.clone());
        OAuthStore::persist(&inner);
    }
    let mut response = json!({
        "client_id": client_id,
        "client_id_issued_at": created_at as i64,
        "redirect_uris": redirect_uris,
        "grant_types": grant_types,
        "response_types": response_types,
        "token_endpoint_auth_method": token_auth,
        "client_name": record.client_name,
    });
    if let Some(secret) = client_secret {
        response["client_secret"] = Value::String(secret);
    }
    Ok(response)
}

fn get_client(store: &OAuthStore, client_id: &str) -> Result<ClientRecord, OAuthError> {
    let inner = store.inner.lock().unwrap();
    inner
        .clients
        .get(client_id)
        .cloned()
        .ok_or_else(|| OAuthError::new("invalid_client", "unknown client_id", 401))
}

fn first_query<'a>(query: &'a HashMap<String, Vec<String>>, name: &str) -> Option<&'a str> {
    query.get(name).and_then(|v| v.first()).map(String::as_str)
}

pub async fn begin_authorize(
    store: &OAuthStore,
    query: &HashMap<String, Vec<String>>,
) -> Result<String, OAuthError> {
    if !login_configured() {
        return Err(OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        ));
    }
    let client_id = first_query(query, "client_id");
    let redirect_uri = first_query(query, "redirect_uri");
    let response_type = first_query(query, "response_type");
    let code_challenge = first_query(query, "code_challenge");
    let code_challenge_method = first_query(query, "code_challenge_method").unwrap_or("plain");
    let state = first_query(query, "state").map(str::to_string);
    let scope = first_query(query, "scope").unwrap_or("mcp");
    let resource = first_query(query, "resource");
    let (Some(client_id), Some(redirect_uri)) = (client_id, redirect_uri) else {
        return Err(OAuthError::new(
            "invalid_request",
            "client_id and redirect_uri are required",
            400,
        ));
    };
    if response_type != Some("code") {
        return Err(OAuthError::new(
            "unsupported_response_type",
            "only response_type=code is supported",
            400,
        ));
    }
    let Some(code_challenge) = code_challenge else {
        return Err(OAuthError::new(
            "invalid_request",
            "PKCE code_challenge is required",
            400,
        ));
    };
    if code_challenge_method != "S256" {
        return Err(OAuthError::new(
            "invalid_request",
            "code_challenge_method must be S256",
            400,
        ));
    }
    let client = get_client(store, client_id)?;
    if !client.redirect_uris.iter().any(|u| u == redirect_uri) {
        return Err(OAuthError::new(
            "invalid_request",
            "redirect_uri is not registered for this client",
            400,
        ));
    }
    let resource = canonical_resource(resource)?;
    let login_id = token_urlsafe(24);
    {
        let mut inner = store.inner.lock().unwrap();
        OAuthStore::purge_expired(&mut inner);
        inner.logins.insert(
            login_id.clone(),
            LoginRecord {
                client_id: client_id.to_string(),
                redirect_uri: redirect_uri.to_string(),
                code_challenge: code_challenge.to_string(),
                code_challenge_method: code_challenge_method.to_string(),
                scope: scope.to_string(),
                resource,
                state,
                expires_at: now_secs() + LOGIN_TTL as f64,
            },
        );
    }
    let mut url = url::Url::parse(&oidc_auth_url()?)
        .map_err(|_| OAuthError::new("server_error", "invalid MCP_OIDC_AUTH_URL", 500))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("client_id", &oidc_client_id()?);
        pairs.append_pair("response_type", "code");
        pairs.append_pair("scope", &oidc_scopes());
        pairs.append_pair("redirect_uri", &oidc_redirect_url());
        pairs.append_pair("state", &login_id);
    }
    Ok(url.into())
}

async fn http_form(url: &str, data: &[(&str, &str)]) -> Result<Value, OAuthError> {
    let timeout = Duration::from_secs_f64(
        std::env::var("MCP_OIDC_TIMEOUT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10.0),
    );
    let http = reqwest::Client::new();
    let response = http
        .post(url)
        .timeout(timeout)
        .header("Accept", "application/json")
        .form(data)
        .send()
        .await
        .map_err(|err| {
            OAuthError::new(
                "server_error",
                format!("upstream token exchange failed: {err}"),
                502,
            )
        })?;
    let status = response.status().as_u16();
    let raw = response.text().await.unwrap_or_default();
    if !(200..300).contains(&status) {
        let detail: String = raw.chars().take(200).collect();
        return Err(OAuthError::new(
            "server_error",
            format!("upstream token exchange failed: HTTP {status} {detail}"),
            502,
        ));
    }
    if raw.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&raw).map_err(|err| {
        OAuthError::new(
            "server_error",
            format!("upstream token exchange failed: {err}"),
            502,
        )
    })
}

async fn http_get_json(url: &str, authorization: &str) -> Result<Value, OAuthError> {
    let timeout = Duration::from_secs_f64(
        std::env::var("MCP_OIDC_TIMEOUT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10.0),
    );
    let http = reqwest::Client::new();
    let response = http
        .get(url)
        .timeout(timeout)
        .header("Authorization", authorization)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|err| {
            OAuthError::new(
                "server_error",
                format!("upstream userinfo failed: {err}"),
                502,
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(OAuthError::new(
            "server_error",
            format!("upstream userinfo failed: HTTP {}", status.as_u16()),
            502,
        ));
    }
    let raw = response.text().await.unwrap_or_default();
    serde_json::from_str(&raw).map_err(|err| {
        OAuthError::new(
            "server_error",
            format!("upstream userinfo failed: {err}"),
            502,
        )
    })
}

pub async fn complete_login(
    store: &OAuthStore,
    query: &HashMap<String, Vec<String>>,
) -> Result<ConsentRequest, OAuthError> {
    if let Some(error) = first_query(query, "error") {
        return Err(OAuthError::new(
            "access_denied",
            first_query(query, "error_description").unwrap_or(error),
            400,
        ));
    }
    let login_id = first_query(query, "state");
    let code = first_query(query, "code");
    let (Some(login_id), Some(code)) = (login_id, code) else {
        return Err(OAuthError::new(
            "invalid_request",
            "code and state are required",
            400,
        ));
    };
    let pending = {
        let mut inner = store.inner.lock().unwrap();
        OAuthStore::purge_expired(&mut inner);
        inner.logins.remove(login_id)
    };
    let Some(pending) = pending else {
        return Err(OAuthError::new(
            "invalid_request",
            "login state expired or unknown",
            400,
        ));
    };
    let redirect = oidc_redirect_url();
    let client_id = oidc_client_id()?;
    let client_secret = oidc_client_secret()?;
    let token = http_form(
        &oidc_token_url()?,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &redirect),
            ("client_id", &client_id),
            ("client_secret", &client_secret),
        ],
    )
    .await?;
    let access = token
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if access.is_empty() {
        return Err(OAuthError::new(
            "server_error",
            "upstream token response missing access_token",
            502,
        ));
    }
    let info = http_get_json(&oidc_userinfo_url()?, &format!("Bearer {access}")).await?;
    let sub = info
        .get("sub")
        .and_then(|v| v.as_str())
        .filter(|sub| !sub.is_empty())
        .ok_or_else(|| OAuthError::new("server_error", "upstream userinfo missing sub", 502))?
        .to_string();
    if allowed_subjects().is_some_and(|allowed| !allowed.contains(&sub)) {
        tracing::warn!("sign-in refused: sub {sub:?} is not in MCP_OIDC_ALLOWED_SUBJECTS");
        return Err(OAuthError::new(
            "access_denied",
            "this user is not allowed to use this server",
            403,
        ));
    }
    let client = get_client(store, &pending.client_id)?;
    let consent_id = token_urlsafe(32);
    let redirect_uri = pending.redirect_uri.clone();
    {
        let mut inner = store.inner.lock().unwrap();
        inner.consents.insert(
            consent_id.clone(),
            ConsentRecord {
                code: CodeRecord {
                    client_id: pending.client_id,
                    redirect_uri: pending.redirect_uri,
                    code_challenge: pending.code_challenge,
                    code_challenge_method: pending.code_challenge_method,
                    scope: pending.scope,
                    resource: pending.resource,
                    sub,
                    expires_at: 0.0,
                },
                state: pending.state,
                expires_at: now_secs() + CODE_TTL as f64,
            },
        );
    }
    Ok(ConsentRequest {
        consent_id,
        client_name: client.client_name,
        redirect_uri,
    })
}

/// Release (or refuse) the authorization code. Returns the client redirect URL.
pub fn decide_consent(
    store: &OAuthStore,
    consent_id: &str,
    approved: bool,
) -> Result<String, OAuthError> {
    let mut inner = store.inner.lock().unwrap();
    OAuthStore::purge_expired(&mut inner);
    let consent = inner
        .consents
        .remove(consent_id)
        .ok_or_else(|| OAuthError::new("invalid_request", "consent expired or unknown", 400))?;
    let mut url = url::Url::parse(&consent.code.redirect_uri)
        .map_err(|_| OAuthError::new("server_error", "invalid redirect_uri", 500))?;
    {
        let mut pairs = url.query_pairs_mut();
        if approved {
            let auth_code = token_urlsafe(32);
            let mut record = consent.code;
            record.expires_at = now_secs() + CODE_TTL as f64;
            pairs.append_pair("code", &auth_code);
            inner.codes.insert(auth_code, record);
        } else {
            pairs.append_pair("error", "access_denied");
        }
        if let Some(state) = consent.state {
            pairs.append_pair("state", &state);
        }
    }
    Ok(url.into())
}

fn client_secret_from_request(
    form: &HashMap<String, Vec<String>>,
    authorization: Option<&str>,
) -> Option<String> {
    if let Some(secret) = first_query(form, "client_secret") {
        return Some(secret.to_string());
    }
    let authorization = authorization?;
    if !authorization.to_ascii_lowercase().starts_with("basic ") {
        return None;
    }
    let encoded = authorization.split_once(' ')?.1;
    let decoded = STANDARD.decode(encoded).ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (_, secret) = decoded.split_once(':')?;
    Some(secret.to_string())
}

async fn authenticate_client(
    store: &OAuthStore,
    form: &HashMap<String, Vec<String>>,
    authorization: Option<&str>,
) -> Result<ClientRecord, OAuthError> {
    let mut client_id = first_query(form, "client_id").map(str::to_string);
    if client_id.is_none() {
        if let Some(authorization) = authorization {
            if authorization.to_ascii_lowercase().starts_with("basic ") {
                let encoded = authorization
                    .split_once(' ')
                    .map(|(_, e)| e)
                    .ok_or_else(|| {
                        OAuthError::new("invalid_client", "malformed client authentication", 401)
                    })?;
                let decoded = STANDARD.decode(encoded).map_err(|_| {
                    OAuthError::new("invalid_client", "malformed client authentication", 401)
                })?;
                let decoded = String::from_utf8(decoded).map_err(|_| {
                    OAuthError::new("invalid_client", "malformed client authentication", 401)
                })?;
                client_id = Some(decoded.split(':').next().unwrap_or("").to_string());
            }
        }
    }
    let Some(client_id) = client_id.filter(|s| !s.is_empty()) else {
        return Err(OAuthError::new("invalid_client", "client_id required", 401));
    };
    let client = get_client(store, &client_id)?;
    let secret = client_secret_from_request(form, authorization);
    let method = client.token_endpoint_auth_method.as_str();
    if method == "none" {
        return Ok(client);
    }
    let expected = client.client_secret_hash.as_deref().unwrap_or("");
    let Some(secret) = secret else {
        return Err(OAuthError::new(
            "invalid_client",
            "client authentication failed",
            401,
        ));
    };
    let actual = hash_value(&secret);
    if expected.is_empty() || !bool::from(actual.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(OAuthError::new(
            "invalid_client",
            "client authentication failed",
            401,
        ));
    }
    Ok(client)
}

pub fn issue_tokens(
    store: &OAuthStore,
    client_id: &str,
    sub: &str,
    scope: &str,
    resource: &str,
) -> Value {
    let access = token_urlsafe(32);
    let refresh = token_urlsafe(32);
    let now = now_secs();
    let access_hash = hash_value(&access);
    let refresh_hash = hash_value(&refresh);
    {
        let mut inner = store.inner.lock().unwrap();
        inner.access.insert(
            access_hash.clone(),
            AccessRecord {
                sub: sub.to_string(),
                client_id: client_id.to_string(),
                scope: scope.to_string(),
                resource: resource.to_string(),
                expires_at: now + access_ttl() as f64,
                refresh_hash: refresh_hash.clone(),
            },
        );
        inner.refresh.insert(
            refresh_hash,
            RefreshRecord {
                sub: sub.to_string(),
                client_id: client_id.to_string(),
                scope: scope.to_string(),
                resource: resource.to_string(),
                expires_at: now + refresh_ttl() as f64,
                access_hash,
            },
        );
        OAuthStore::persist(&inner);
    }
    json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": access_ttl(),
        "refresh_token": refresh,
        "scope": scope,
    })
}

pub async fn exchange_token(
    store: &OAuthStore,
    form: &HashMap<String, Vec<String>>,
    authorization: Option<&str>,
) -> Result<Value, OAuthError> {
    if !login_configured() {
        return Err(OAuthError::new(
            "temporarily_unavailable",
            "OAuth login is not configured",
            503,
        ));
    }
    let grant_type = first_query(form, "grant_type");
    let client = authenticate_client(store, form, authorization).await?;
    match grant_type {
        Some("authorization_code") => {
            let code = first_query(form, "code");
            let redirect_uri = first_query(form, "redirect_uri");
            let code_verifier = first_query(form, "code_verifier");
            let resource = first_query(form, "resource");
            let (Some(code), Some(redirect_uri), Some(code_verifier)) =
                (code, redirect_uri, code_verifier)
            else {
                return Err(OAuthError::new(
                    "invalid_request",
                    "code, redirect_uri, and code_verifier are required",
                    400,
                ));
            };
            let record = {
                let mut inner = store.inner.lock().unwrap();
                OAuthStore::purge_expired(&mut inner);
                inner.codes.remove(code)
            };
            let Some(record) = record else {
                return Err(OAuthError::new(
                    "invalid_grant",
                    "authorization code is invalid or expired",
                    400,
                ));
            };
            if record.client_id != client.client_id {
                return Err(OAuthError::new(
                    "invalid_grant",
                    "authorization code was not issued to this client",
                    400,
                ));
            }
            if record.redirect_uri != redirect_uri {
                return Err(OAuthError::new(
                    "invalid_grant",
                    "redirect_uri mismatch",
                    400,
                ));
            }
            if record.code_challenge_method != "S256" {
                return Err(OAuthError::new(
                    "invalid_grant",
                    "unsupported code_challenge_method",
                    400,
                ));
            }
            let challenge = pkce_challenge(code_verifier);
            if !bool::from(challenge.as_bytes().ct_eq(record.code_challenge.as_bytes())) {
                return Err(OAuthError::new(
                    "invalid_grant",
                    "PKCE verification failed",
                    400,
                ));
            }
            let expected = resolve_token_resource(&record.resource, resource)?;
            Ok(issue_tokens(
                store,
                &client.client_id,
                &record.sub,
                &record.scope,
                &expected,
            ))
        }
        Some("refresh_token") => {
            let refresh = first_query(form, "refresh_token");
            let resource = first_query(form, "resource");
            let Some(refresh) = refresh else {
                return Err(OAuthError::new(
                    "invalid_request",
                    "refresh_token is required",
                    400,
                ));
            };
            let refresh_hash = hash_value(refresh);
            let record = {
                let mut inner = store.inner.lock().unwrap();
                OAuthStore::purge_expired(&mut inner);
                let record = inner.refresh.remove(&refresh_hash);
                if let Some(ref rec) = record {
                    inner.access.remove(&rec.access_hash);
                    OAuthStore::persist(&inner);
                }
                record
            };
            let Some(record) = record else {
                return Err(OAuthError::new(
                    "invalid_grant",
                    "refresh token is invalid or expired",
                    400,
                ));
            };
            if record.client_id != client.client_id {
                return Err(OAuthError::new(
                    "invalid_grant",
                    "refresh token was not issued to this client",
                    400,
                ));
            }
            let expected = resolve_token_resource(&record.resource, resource)?;
            Ok(issue_tokens(
                store,
                &client.client_id,
                &record.sub,
                &record.scope,
                &expected,
            ))
        }
        _ => Err(OAuthError::new(
            "unsupported_grant_type",
            "supported: authorization_code, refresh_token",
            400,
        )),
    }
}

pub fn lookup_access_token(store: &OAuthStore, token: &str) -> Option<AccessPrincipal> {
    let mut inner = store.inner.lock().unwrap();
    OAuthStore::purge_expired(&mut inner);
    let record = inner.access.get(&hash_value(token))?;
    if record.expires_at <= now_secs() {
        return None;
    }
    Some(AccessPrincipal {
        sub: record.sub.clone(),
        client_id: record.client_id.clone(),
        resource: record.resource.clone(),
        scope: record.scope.clone(),
    })
}
