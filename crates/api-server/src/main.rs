use anyhow::{Context, Result};
use api_server::{connect_database, parse_tenant_credentials, router, AppState};
use std::{env, net::SocketAddr};

#[tokio::main]
async fn main() -> Result<()> {
    let database_url = env::var("DATABASE_URL").context("DATABASE_URL must be set")?;
    let credentials = env::var("API_TENANT_TOKENS").context(
        "API_TENANT_TOKENS must use tenant_id:actor_id:token entries separated by semicolons",
    )?;
    let address = env::var("API_BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:3000".to_owned())
        .parse::<SocketAddr>()
        .context("API_BIND_ADDR must be a socket address")?;
    let pool = connect_database(&database_url).await?;
    let state = AppState::new(pool, parse_tenant_credentials(&credentials)?)?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    axum::serve(listener, router(state)).await?;
    Ok(())
}
