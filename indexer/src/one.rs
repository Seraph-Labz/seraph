//! Indexes a single transaction on request, for looking at one that happened
//! before the indexer was watching.

use alloy::primitives::B256;
use alloy::providers::Provider;
use anyhow::{Context, Result, anyhow};
use sqlx::PgPool;
use tracing::info;

use seraph_shared::{ChainId, db};

use crate::adapters::{self, contracts};
use crate::runner::ChainRunner;
use crate::{Endpoint, provider, settle};

pub async fn index(chain: &str, hash: &str, endpoints: &[Endpoint], pool: &PgPool) -> Result<()> {
    let find = |id: &str| endpoints.iter().find(|e| e.chain_id.0 == id);
    let endpoint = find(chain).ok_or_else(|| anyhow!("{chain} is not a chain we index"))?;
    let hash: B256 = hash.parse().context("not a transaction hash")?;

    let provider = provider::connect(&endpoint.url).await?;
    let receipt = provider
        .get_transaction_receipt(hash)
        .await?
        .ok_or_else(|| anyhow!("{hash} is not on {chain}"))?;

    let runner = ChainRunner {
        chain_id: endpoint.chain_id.clone(),
        provider,
        adapters: adapters::all(),
        watched_addresses: contracts::all_addresses(chain),
        start_block: None,
        reconcile_interval: endpoint.reconcile_interval,
        chunk_size: endpoint.chunk_size,
        subscribes: false,
        pool: pool.clone(),
    };
    // A receipt holds every contract's logs. The sweep only ever sees ours, and
    // an adapter trusts that.
    for log in receipt.inner.logs() {
        if runner.watched_addresses.contains(&log.address()) {
            runner.process(log).await?;
        }
    }

    let events = db::get_events_by_tx_hash(pool, &hash.to_string()).await?;
    info!(events = events.len(), "indexed {hash}");
    for dest in events.iter().filter_map(|e| e.dest_chain.as_deref()) {
        if let Some(endpoint) = find(dest).filter(|e| e.chain_id.0 != chain) {
            let provider = provider::connect(&endpoint.url).await?;
            settle::settle(&provider, &ChainId::new(dest), pool).await?;
        }
    }
    Ok(())
}
