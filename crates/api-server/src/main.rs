use anyhow::{Context, Result};
use api_server::{connect_database, parse_tenant_credentials, router, AppState};
use std::{env, net::SocketAddr};

#[tokio::main]
async fn main() -> Result<()> {
    let database_url = env::var("DATABASE_URL").context("DATABASE_URL must be set")?;
    let credentials = env::var("API_TENANT_TOKENS")
        .ok()
        .map(|value| parse_tenant_credentials(&value))
        .transpose()?;
    let address = env::var("API_BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:3000".to_owned())
        .parse::<SocketAddr>()
        .context("API_BIND_ADDR must be a socket address")?;
    let token_hash_key = env::var("API_TOKEN_HASH_KEY")
        .context("API_TOKEN_HASH_KEY must be set to a stable secret of at least 32 bytes")?
        .into_bytes();
    let pool = connect_database(&database_url).await?;
    let mut state = AppState::new(pool, token_hash_key)?;
    if let Some(credentials) = credentials {
        state.bootstrap_tokens(credentials).await?;
    }
    // Document ingestion needs both provider keys (JEV_API_KEY,
    // GEMINI_API_KEY, plus JEV_API_URL). Without them the server still
    // starts, but POST /documents answers 503.
    let storage_dir = env::var("STORAGE_DIR").unwrap_or_else(|_| "storage".to_owned());
    state = state.with_storage_dir(storage_dir.clone().into());
    match api_server::ingestion::Ingestion::from_env(storage_dir.into()) {
        Ok(ingestion) => state = state.with_ingestion(ingestion),
        Err(error) => eprintln!("warning: document ingestion disabled: {error}"),
    }
    let listener = tokio::net::TcpListener::bind(address).await?;
    axum::serve(listener, router(state)).await?;
    Ok(())
}
