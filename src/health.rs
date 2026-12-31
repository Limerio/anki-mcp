use std::net::SocketAddr;
use std::time::Duration;

use axum::routing::get;
use axum::{Json, Router};
use http::StatusCode;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::anki_connect::{AnkiConnect, AnkiConnectClient, AnkiConnectEnv};

async fn mcp_up(timeout: Duration) -> (bool, String, u16) {
    let mcp_host = std::env::var("MCP_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let mcp_port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3141);
    let up = matches!(
        tokio::time::timeout(
            timeout,
            tokio::net::TcpStream::connect((mcp_host.as_str(), mcp_port)),
        )
        .await,
        Ok(Ok(_))
    );
    (up, mcp_host, mcp_port)
}

async fn anki_status(timeout: Duration) -> Value {
    let client = AnkiConnectClient::from_config(AnkiConnectEnv::from_env()).with_timeout(timeout);
    match client.invoke("version", None).await {
        Ok(version) => json!({ "ok": true, "version": version }),
        Err(err) => json!({ "ok": false, "error": err.message }),
    }
}

fn probe_timeout() -> Duration {
    Duration::from_secs_f64(
        std::env::var("HEALTH_PROBE_TIMEOUT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2.0),
    )
}

async fn live() -> (StatusCode, Json<Value>) {
    let (up, host, port) = mcp_up(probe_timeout()).await;
    let code = if up {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(json!({
            "status": if up { "ok" } else { "down" },
            "mcp": { "host": host, "port": port, "up": up },
        })),
    )
}

async fn ready() -> (StatusCode, Json<Value>) {
    let timeout = probe_timeout();
    let (mcp_up, _, _) = mcp_up(timeout).await;
    let anki = anki_status(timeout).await;
    let ready = mcp_up && anki.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let code = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(json!({
            "status": if ready { "ready" } else { "not_ready" },
            "mcp": { "up": mcp_up },
            "ankiConnect": anki,
        })),
    )
}

async fn not_found() -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "not found", "paths": ["/health", "/ready"] })),
    )
}

pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let host = std::env::var("HEALTH_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("HEALTH_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3142);
    let app = Router::new()
        .route("/health", get(live))
        .route("/healthz", get(live))
        .route("/live", get(live))
        .route("/ready", get(ready))
        .route("/readyz", get(ready))
        .fallback(not_found);
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("health listening on http://{host}:{port}/health");
    axum::serve(listener, app).await?;
    Ok(())
}
