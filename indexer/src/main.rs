mod adapters;
mod backoff;
mod log;
mod one;
mod provider;
mod runner;
mod settle;
mod supervisor;

use std::time::Duration;

use anyhow::Context;
use seraph_shared::{ChainId, Config, chain, db};
use tracing::{info, warn};

use supervisor::ChainConfig;

/// How often each chain re-scans from its cursor to the tip.
const DEFAULT_RECONCILE_INTERVAL_SECS: u64 = 30;

/// Floor for the reconcile interval. tokio::time::interval panics on a zero
/// period, and a sub-second sweep would hammer the RPC provider regardless.
const MIN_RECONCILE_INTERVAL_SECS: u64 = 1;

/// Blocks per eth_getLogs call. Alchemy's free tier rejects anything larger, so
/// the default works on every plan; paid plans should raise it.
const DEFAULT_CHUNK_SIZE: u64 = 10;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    dotenvy::dotenv().ok();

    let config = Config::from_env().context("failed to load config")?;

    info!("connecting to database");
    let pool = db::connect(&config.database_url)
        .await
        .context("failed to connect to database")?;

    info!("running migrations");
    db::run_migrations(&pool)
        .await
        .context("failed to run migrations")?;

    // Cold-start block, used only the first time a chain is indexed. Once a
    // cursor exists in chain_cursors it wins, so restarts resume where they
    // left off regardless of what this is set to. Block numbers mean different
    // times on each chain, so the public endpoints ignore it.
    let start_block: Option<u64> = std::env::var("EVM_START_BLOCK")
        .ok()
        .and_then(|v| v.parse().ok());

    let reconcile_interval =
        parse_reconcile_interval(std::env::var("EVM_RECONCILE_INTERVAL_SECS").ok().as_deref());

    let chunk_size = parse_chunk_size(std::env::var("EVM_CHUNK_SIZE").ok().as_deref());
    info!(chunk_size, "eth_getLogs block range per call");

    let endpoints = endpoints(&config.alchemy_api_key, reconcile_interval, chunk_size);

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {}
        ["tx", chain, hash] => return one::index(chain, hash, &endpoints, &pool).await,
        _ => anyhow::bail!("usage: indexer [tx <chain> <hash>]"),
    }

    let handles: Vec<_> = endpoints
        .into_iter()
        .filter_map(|endpoint| {
            let chain_id = endpoint.chain_id;
            // Only the bridge contracts we have adapters for. Without this the
            // filter is unconstrained and every log on the chain is pulled —
            // which the reconcile sweep would then repeat on every tick.
            let watched_addresses = adapters::contracts::all_addresses(&chain_id.0);
            if watched_addresses.is_empty() {
                warn!(chain = %chain_id, "no watched contracts for this chain — not indexing it");
                return None;
            }
            info!(
                chain = %chain_id,
                contracts = watched_addresses.len(),
                "watching bridge contracts"
            );

            let chain = ChainConfig {
                chain_id,
                url: endpoint.url,
                watched_addresses,
                start_block: start_block.filter(|_| !endpoint.public),
                reconcile_interval: endpoint.reconcile_interval,
                chunk_size: endpoint.chunk_size,
            };
            let pool = pool.clone();

            // supervise() owns reconnection and never returns, so a chain whose
            // connection drops recovers on its own instead of going dark.
            Some(tokio::spawn(supervisor::supervise(chain, pool)))
        })
        .collect();

    info!("indexer running — press Ctrl+C to stop");
    tokio::signal::ctrl_c()
        .await
        .context("failed to listen for Ctrl+C")?;

    info!("shutting down");
    for handle in handles {
        handle.abort();
    }
    pool.close().await;

    Ok(())
}

/// How to reach one chain.
pub struct Endpoint {
    pub chain_id: ChainId,
    pub url: String,
    pub reconcile_interval: Duration,
    pub chunk_size: u64,
    /// The chain's own free node, which allows wide ranges but cannot push logs.
    pub public: bool,
}

/// With no live subscription the sweep is what finds events, so it runs often.
const PUBLIC_INTERVAL: Duration = Duration::from_secs(5);
/// Robinhood Chain makes a block every 0.13s; ten at a time would never catch up.
const PUBLIC_CHUNK_SIZE: u64 = 500;

fn endpoints(key: &str, reconcile_interval: Duration, chunk_size: u64) -> Vec<Endpoint> {
    let alchemy = [
        (chain::ethereum(), "eth"),
        (chain::arbitrum(), "arb"),
        (chain::optimism(), "opt"),
        (chain::base(), "base"),
        (chain::polygon(), "polygon"),
        (chain::bsc(), "bnb"),
        (chain::avalanche(), "avax"),
    ]
    .map(|(chain_id, network)| Endpoint {
        chain_id,
        url: format!("wss://{network}-mainnet.g.alchemy.com/v2/{key}"),
        reconcile_interval,
        chunk_size,
        public: false,
    });
    // Alchemy leaves these off until each is enabled for the app.
    let public = [
        (chain::hyperevm(), "https://rpc.hyperliquid.xyz/evm"),
        (
            chain::robinhood(),
            "https://rpc.mainnet.chain.robinhood.com",
        ),
    ]
    .map(|(chain_id, url)| Endpoint {
        chain_id,
        url: url.to_owned(),
        reconcile_interval: PUBLIC_INTERVAL,
        chunk_size: PUBLIC_CHUNK_SIZE,
        public: true,
    });
    alchemy.into_iter().chain(public).collect()
}

/// Parse EVM_RECONCILE_INTERVAL_SECS, falling back to the default when unset or
/// unparseable and clamping to a non-zero floor.
fn parse_reconcile_interval(raw: Option<&str>) -> Duration {
    let secs = raw
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_RECONCILE_INTERVAL_SECS)
        .max(MIN_RECONCILE_INTERVAL_SECS);

    Duration::from_secs(secs)
}

/// Parse EVM_CHUNK_SIZE, falling back to the default when unset or unparseable.
/// Zero is clamped to one block: a zero-width chunk would never advance.
fn parse_chunk_size(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_CHUNK_SIZE)
        .max(1)
}

#[cfg(test)]
#[path = "tests/startup.rs"]
mod tests;
