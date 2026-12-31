use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use thiserror::Error;

pub static ALLOWED_ACTIONS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "version",
        "deckNames",
        "modelNames",
        "modelFieldNames",
        "findNotes",
        "notesInfo",
        "cardsInfo",
        "addNote",
        "updateNote",
        "updateNoteFields",
        "updateNoteTags",
        "sync",
    ])
});

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(8);
const SYNC_TIMEOUT: Duration = Duration::from_secs(60);

/// Parse `ANKI_CONNECT_TIMEOUT`: values &lt; 100 are seconds; ≥100 are milliseconds
/// (legacy Python env accepted both).
pub fn parse_anki_connect_timeout_seconds_or_ms(raw: &str) -> Duration {
    let n: f64 = raw.parse().unwrap_or(8.0);
    if n >= 100.0 {
        Duration::from_secs_f64(n / 1000.0)
    } else {
        Duration::from_secs_f64(n)
    }
}

#[derive(Debug, Clone)]
pub struct AnkiConnectEnv {
    pub url: String,
    pub api_key: String,
    pub version: i64,
    pub timeout: Duration,
}

impl AnkiConnectEnv {
    pub fn from_env() -> Self {
        let url = std::env::var("ANKI_CONNECT_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8765".into())
            .trim_end_matches('/')
            .to_string();
        let api_key = std::env::var("ANKI_CONNECT_API_KEY").unwrap_or_default();
        let version = std::env::var("ANKI_CONNECT_VERSION")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(6);
        let timeout = match std::env::var("ANKI_CONNECT_TIMEOUT") {
            Ok(raw) => parse_anki_connect_timeout_seconds_or_ms(&raw),
            Err(_) => DEFAULT_TIMEOUT,
        };
        Self {
            url,
            api_key,
            version,
            timeout,
        }
    }
}

#[derive(Debug, Error, Clone)]
#[error("{message}")]
pub struct AnkiConnectError {
    pub message: String,
    pub code: String,
}

impl AnkiConnectError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[async_trait]
pub trait AnkiConnect: Send + Sync {
    async fn invoke(&self, action: &str, params: Option<Value>) -> Result<Value, AnkiConnectError>;
}

#[derive(Clone)]
pub struct AnkiConnectClient {
    url: String,
    api_key: String,
    version: i64,
    timeout: Duration,
    http: reqwest::Client,
}

impl AnkiConnectClient {
    pub fn from_env() -> Self {
        Self::from_config(AnkiConnectEnv::from_env())
    }

    pub fn from_config(env: AnkiConnectEnv) -> Self {
        Self {
            url: env.url,
            api_key: env.api_key,
            version: env.version,
            timeout: env.timeout,
            http: reqwest::Client::new(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn new(url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            url: url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            version: 6,
            timeout: DEFAULT_TIMEOUT,
            http: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl AnkiConnect for AnkiConnectClient {
    async fn invoke(&self, action: &str, params: Option<Value>) -> Result<Value, AnkiConnectError> {
        if !ALLOWED_ACTIONS.contains(action) {
            return Err(AnkiConnectError::new(
                "action_not_allowed",
                format!("AnkiConnect action '{action}' is not allowed by the MCP allowlist"),
            ));
        }
        let mut payload = json!({
            "action": action,
            "version": self.version,
        });
        if !self.api_key.is_empty() {
            payload["key"] = Value::String(self.api_key.clone());
        }
        if let Some(params) = params {
            payload["params"] = params;
        }
        let wait = if action == "sync" {
            SYNC_TIMEOUT
        } else {
            self.timeout
        };
        let response = self
            .http
            .post(&self.url)
            .timeout(wait)
            .json(&payload)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    AnkiConnectError::new("anki_timeout", "AnkiConnect timed out")
                } else if err.is_status() {
                    AnkiConnectError::new(
                        "anki_http_error",
                        format!(
                            "AnkiConnect HTTP {}",
                            err.status()
                                .map(|s| s.as_u16().to_string())
                                .unwrap_or_else(|| "?".into())
                        ),
                    )
                } else {
                    AnkiConnectError::new(
                        "anki_unavailable",
                        format!("AnkiConnect unavailable: {err}"),
                    )
                }
            })?;
        if !response.status().is_success() {
            return Err(AnkiConnectError::new(
                "anki_http_error",
                format!("AnkiConnect HTTP {}", response.status().as_u16()),
            ));
        }
        let body: Value = response.json().await.map_err(|err| {
            AnkiConnectError::new(
                "anki_bad_response",
                format!("AnkiConnect returned invalid JSON: {err}"),
            )
        })?;
        let Some(obj) = body.as_object() else {
            return Err(AnkiConnectError::new(
                "anki_bad_response",
                "AnkiConnect returned a non-object response",
            ));
        };
        if let Some(error) = obj.get("error").filter(|e| !e.is_null()) {
            return Err(AnkiConnectError::new(
                "anki_error",
                error.to_string().trim_matches('"').to_string(),
            ));
        }
        Ok(obj.get("result").cloned().unwrap_or(Value::Null))
    }
}
