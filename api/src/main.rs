use anyhow::Context;
use seraph_shared::db;
use tokio::{net::TcpListener, signal};
use tracing::info;

/// Matches the default documented on `seraph_shared::Config::port`.
const DEFAULT_PORT: u16 = 3000;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // Not `Config::from_env`: that also demands the Alchemy and Helius keys. A
    // public-facing process should not hold secrets it has no use for.
    let database_url = std::env::var("DATABASE_URL").context("DATABASE_URL is not set")?;
    let port = match std::env::var("PORT") {
        Ok(raw) => raw.parse().context("PORT is not a valid port number")?,
        Err(_) => DEFAULT_PORT,
    };

    // Migrations belong to the indexer. The API only reads, so it can run with a
    // read-only database role.
    let pool = db::connect(&database_url)
        .await
        .context("failed to connect to database")?;

    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("failed to bind port {port}"))?;
    info!(port, "api listening");

    axum::serve(listener, api::router(pool.clone()))
        .with_graceful_shutdown(shutdown())
        .await
        .context("server error")?;

    pool.close().await;
    Ok(())
}

/// Resolves on Ctrl+C, or on the SIGTERM Railway sends before replacing a deploy.
async fn shutdown() {
    let ctrl_c = async {
        signal::ctrl_c().await.expect("failed to listen for Ctrl+C");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to listen for SIGTERM")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    info!("shutting down");
}
