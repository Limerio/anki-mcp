use std::net::SocketAddr;
use std::sync::Arc;

use std::collections::HashMap;

use axum::extract::{Query, Request};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use http::{HeaderMap, StatusCode};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ProtocolVersion, ServerCapabilities, ServerConfig,
};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::tower::StreamableHttpService;
use rmcp::transport::StreamableHttpServerConfig;
use rmcp::{schemars, tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::anki_connect::{AnkiConnect, AnkiConnectClient};
use crate::auth::{
    auth_configured, authenticate, protected_resource_metadata, www_authenticate, AuthError,
};
use crate::oauth_as::{
    allowed_subjects, authorization_server_metadata, begin_authorize, complete_login,
    decide_consent, exchange_token, login_configured, public_url, register_client, ConsentRequest,
    OAuthError, OAuthStore,
};
use crate::tools::{self, ToolError};
use crate::{SERVER_NAME, SERVER_VERSION};

#[derive(Clone)]
pub struct AnkiMcp {
    client: Arc<dyn AnkiConnect>,
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

fn tool_ok(payload: Value) -> CallToolResult {
    let text = tools::tool_result_text(&payload);
    let mut result = CallToolResult::structured(payload);
    result.content = vec![ContentBlock::text(text)];
    result
}

fn tool_err(err: ToolError) -> CallToolResult {
    let payload = err.as_dict();
    let text = tools::tool_result_text(&payload);
    let mut result = CallToolResult::structured_error(payload);
    result.content = vec![ContentBlock::text(text)];
    result
}

fn tool_result(result: Result<Value, ToolError>) -> Result<CallToolResult, McpError> {
    Ok(match result {
        Ok(v) => tool_ok(v),
        Err(e) => tool_err(e),
    })
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
struct EmptyArgs {}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
struct NoteTypeArgs {
    note_type: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
struct FindNotesArgs {
    query: String,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
struct AddNoteArgs {
    deck: String,
    note_type: String,
    fields: Value,
    #[serde(default)]
    tags: Option<Value>,
    #[serde(default)]
    allow_duplicate: Option<bool>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
struct UpdateNoteArgs {
    note_id: i64,
    #[serde(default)]
    fields: Option<Value>,
    #[serde(default)]
    tags: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
struct MiningArgs {
    expression: String,
    meaning: String,
    deck: String,
    #[serde(default)]
    reading: Option<String>,
    #[serde(default)]
    example: Option<String>,
    #[serde(default)]
    example_translation: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    tags: Option<Value>,
    #[serde(default)]
    allow_duplicate: Option<bool>,
    #[serde(default)]
    note_type: Option<String>,
}

#[tool_router]
impl AnkiMcp {
    pub fn new(client: Arc<dyn AnkiConnect>) -> Self {
        Self {
            client,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(description = "List Anki deck names. Use this to pick a mining deck.")]
    async fn list_decks(
        &self,
        Parameters(_args): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(tools::list_decks(self.client.as_ref()).await)
    }

    #[tool(description = "List Anki note types (models).")]
    async fn list_note_types(
        &self,
        Parameters(_args): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(tools::list_note_types(self.client.as_ref()).await)
    }

    #[tool(description = "Get field names for one note type.")]
    async fn get_note_type_fields(
        &self,
        Parameters(args): Parameters<NoteTypeArgs>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(tools::get_note_type_fields(&args.note_type, self.client.as_ref()).await)
    }

    #[tool(
        description = "Find notes with Anki search syntax (e.g. 'deck:\"My Deck\" Vocabulary-Kanji:言葉')."
    )]
    async fn find_notes(
        &self,
        Parameters(args): Parameters<FindNotesArgs>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(tools::find_notes(&args.query, args.limit, self.client.as_ref()).await)
    }

    #[tool(
        description = "Add one note. Exact duplicates (same first field, note type, and deck) return status=existing_duplicate with the existing note_id instead of creating another note. Prefer add_japanese_mining_note for Japanese manga mining."
    )]
    async fn add_note(
        &self,
        Parameters(args): Parameters<AddNoteArgs>,
    ) -> Result<CallToolResult, McpError> {
        let value = serde_json::to_value(&args).unwrap_or(Value::Null);
        tool_result(tools::add_note(&value, self.client.as_ref()).await)
    }

    #[tool(description = "Update fields and/or tags on an existing note.")]
    async fn update_note(
        &self,
        Parameters(args): Parameters<UpdateNoteArgs>,
    ) -> Result<CallToolResult, McpError> {
        let value = serde_json::to_value(&args).unwrap_or(Value::Null);
        tool_result(tools::update_note(&value, self.client.as_ref()).await)
    }

    #[tool(description = "Sync the collection with AnkiWeb.")]
    async fn sync(
        &self,
        Parameters(_args): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(tools::sync(self.client.as_ref()).await)
    }

    #[tool(
        description = "Create a Japanese manga-mining note on Japanese Manga - Kaishi. Pass expression, reading, meaning, example, example_translation, notes, deck, and tags. The local collection is a working copy; full success (status=created or existing_duplicate, synced=true) is returned only after AnkiWeb sync. Local create with failed sync returns created_local_sync_failed and is not success. Exact duplicates (same expression + reading + Japanese Manga - Kaishi + deck) are idempotent. Different readings or inflected forms are not merged."
    )]
    async fn add_japanese_mining_note(
        &self,
        Parameters(args): Parameters<MiningArgs>,
    ) -> Result<CallToolResult, McpError> {
        let value = serde_json::to_value(&args).unwrap_or(Value::Null);
        tool_result(tools::add_japanese_mining_note(&value, self.client.as_ref()).await)
    }
}

#[tool_handler]
impl ServerHandler for AnkiMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, SERVER_VERSION))
            .with_protocol_version(ProtocolVersion::V_2025_03_26)
            .with_instructions(
                "Use add_japanese_mining_note for Japanese manga cards. \
             Full success means the note is synced to AnkiWeb; the local \
             collection is only a working copy. Do not send raw AnkiConnect payloads. \
             Media upload is not enabled yet."
                    .to_string(),
            )
    }
}

#[derive(Clone)]
struct AppState {
    store: OAuthStore,
}

async fn auth_middleware(
    axum::extract::State(state): axum::extract::State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let auth = request
        .headers()
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    match authenticate(auth, &state.store) {
        Ok(_) => next.run(request).await,
        Err(err) => auth_error_response(err),
    }
}

fn auth_error_response(err: AuthError) -> Response {
    let mut headers = HeaderMap::new();
    if err.http_status == 401 {
        let error = if err.message.contains("Missing") {
            "invalid_request"
        } else {
            "invalid_token"
        };
        headers.insert(
            http::header::WWW_AUTHENTICATE,
            www_authenticate(Some(error), Some(&err.message))
                .parse()
                .unwrap_or_else(|_| http::HeaderValue::from_static("Bearer")),
        );
    }
    let status = StatusCode::from_u16(err.http_status).unwrap_or(StatusCode::UNAUTHORIZED);
    (status, headers, Json(err.as_dict())).into_response()
}

fn oauth_error_response(err: OAuthError) -> Response {
    let mut headers = HeaderMap::new();
    if err.http_status == 401 {
        headers.insert(
            http::header::WWW_AUTHENTICATE,
            http::HeaderValue::from_static("Basic realm=\"anki-mcp-oauth\""),
        );
    }
    let status = StatusCode::from_u16(err.http_status).unwrap_or(StatusCode::BAD_REQUEST);
    (status, headers, Json(err.as_dict())).into_response()
}

async fn well_known_protected() -> Json<Value> {
    Json(protected_resource_metadata())
}

async fn well_known_authorization_server() -> Json<Value> {
    Json(authorization_server_metadata())
}

async fn authorize(
    axum::extract::State(state): axum::extract::State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let mut multi: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in query {
        multi.entry(k).or_default().push(v);
    }
    match begin_authorize(&state.store, &multi).await {
        Ok(location) => oauth_redirect(location),
        Err(err) => oauth_error_response(err),
    }
}

async fn oauth_callback(
    axum::extract::State(state): axum::extract::State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let mut multi: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in query {
        multi.entry(k).or_default().push(v);
    }
    match complete_login(&state.store, &multi).await {
        Ok(request) => consent_page(&request),
        Err(err) => oauth_error_response(err),
    }
}

fn oauth_redirect(location: String) -> Response {
    // ChatGPT/Grok clients expect 302, not 303 or 307.
    (StatusCode::FOUND, [(http::header::LOCATION, location)]).into_response()
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn consent_page(request: &ConsentRequest) -> Response {
    let page = format!(
        r#"<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Authorize access to Anki</title>
<style>body{{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem}}
code{{word-break:break-all}}button{{font:inherit;padding:.5rem 1rem;margin-right:.5rem}}</style>
<h1>Allow access to your Anki collection?</h1>
<p><strong>{name}</strong> wants to read, add and edit notes, and sync to AnkiWeb.</p>
<p>You will be sent to <code>{redirect}</code></p>
<p>Deny if you did not just start this connection yourself.</p>
<form method="post" action="consent">
<input type="hidden" name="consent_id" value="{id}">
<button name="decision" value="allow">Allow</button>
<button name="decision" value="deny">Deny</button>
</form>"#,
        name = escape_html(&request.client_name),
        redirect = escape_html(&request.redirect_uri),
        id = escape_html(&request.consent_id),
    );
    (
        [
            (http::header::CACHE_CONTROL, "no-store"),
            (
                http::header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
            ),
        ],
        Html(page),
    )
        .into_response()
}

async fn consent(
    axum::extract::State(state): axum::extract::State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let id = form.get("consent_id").map(String::as_str).unwrap_or("");
    let approved = form.get("decision").is_some_and(|d| d == "allow");
    match decide_consent(&state.store, id, approved) {
        Ok(location) => oauth_redirect(location),
        Err(err) => oauth_error_response(err),
    }
}

async fn register(
    axum::extract::State(state): axum::extract::State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    match register_client(&state.store, &body) {
        Ok(payload) => (StatusCode::CREATED, Json(payload)).into_response(),
        Err(err) => oauth_error_response(err),
    }
}

async fn token(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let mut multi: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in form {
        multi.entry(k).or_default().push(v);
    }
    let authorization = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    match exchange_token(&state.store, &multi, authorization).await {
        Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
        Err(err) => oauth_error_response(err),
    }
}

async fn authenticated_health(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: HeaderMap,
) -> Response {
    let auth = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    match authenticate(auth, &state.store) {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({ "status": "ok", "server": SERVER_NAME })),
        )
            .into_response(),
        Err(err) => auth_error_response(err),
    }
}

pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("MCP_PUBLIC_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .is_none()
    {
        eprintln!("MCP_PUBLIC_URL must be set to the canonical MCP resource URL");
        std::process::exit(1);
    }
    if !auth_configured() {
        eprintln!(
            "MCP_BEARER_TOKEN or OAuth login (MCP_OIDC_CLIENT_ID/SECRET, AUTH/TOKEN/USERINFO_URL) must be configured"
        );
        std::process::exit(1);
    }

    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3141);

    let client: Arc<dyn AnkiConnect> = Arc::new(AnkiConnectClient::from_env());
    let state = AppState {
        store: OAuthStore::new(),
    };
    if login_configured() && allowed_subjects().is_none() {
        tracing::warn!(
            "MCP_OIDC_ALLOWED_SUBJECTS is unset: every user your OIDC provider accepts gets access"
        );
    }
    let mode = if login_configured() {
        "oauth"
    } else {
        "bearer-only"
    };

    let mcp_service: StreamableHttpService<AnkiMcp, LocalSessionManager> =
        StreamableHttpService::new(
            {
                let client = client.clone();
                move || Ok(AnkiMcp::new(client.clone()))
            },
            LocalSessionManager::default().into(),
            StreamableHttpServerConfig::default()
                .with_json_response(true)
                .with_allowed_hosts(allowed_hosts()),
        );

    let protected_mcp = Router::new()
        .nest_service("/mcp", mcp_service.clone())
        .route_service("/", mcp_service)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    let app = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(well_known_protected),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(well_known_authorization_server),
        )
        .route("/authorize", get(authorize))
        .route("/oauth/callback", get(oauth_callback))
        .route("/oauth/consent", post(consent))
        .route("/register", post(register))
        .route("/token", post(token))
        .route("/health", get(authenticated_health))
        .route("/healthz", get(authenticated_health))
        .with_state(state)
        .merge(protected_mcp);

    let hosts = bind_hosts(&host);
    let mut handles = Vec::new();
    for bind_host in hosts {
        let addr: SocketAddr = format!("{bind_host}:{port}").parse()?;
        let listener = TcpListener::bind(addr).await?;
        tracing::info!("{SERVER_NAME} listening on http://{bind_host}:{port}/ auth=on mode={mode}");
        let app = app.clone();
        handles.push(tokio::spawn(
            async move { axum::serve(listener, app).await },
        ));
    }
    futures::future::try_join_all(handles).await?;
    Ok(())
}

/// `Host` headers accepted on the MCP endpoint (DNS rebinding protection):
/// loopback plus the host of `MCP_PUBLIC_URL`.
fn allowed_hosts() -> Vec<String> {
    let mut hosts = StreamableHttpServerConfig::default().allowed_hosts;
    if let Ok(url) = url::Url::parse(&public_url()) {
        hosts.extend(url.host_str().map(str::to_string));
    }
    hosts
}

fn bind_hosts(primary_host: &str) -> Vec<String> {
    let mut hosts = vec![primary_host.to_string()];
    if let Ok(extra) = std::env::var("MCP_BIND_EXTRA") {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            hosts.extend(
                trimmed
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            );
        }
    }
    let mut seen = Vec::new();
    for host in hosts {
        if !seen.contains(&host) {
            seen.push(host);
        }
    }
    seen
}
