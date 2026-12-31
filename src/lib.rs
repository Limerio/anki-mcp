pub mod anki_connect;
pub mod auth;
pub mod duplicates;
pub mod error_json;
pub mod health;
pub mod japanese_mining;
pub mod oauth_as;
pub mod server;
pub mod tools;

pub const SERVER_NAME: &str = "anki-mining-mcp";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
