//! Finds out what became of Across deposits that no fill event completed.
//!
//! The destination SpokePool records every relay it has filled. A deposit it has
//! not filled by the deadline never will be, and the sender is refunded.

use alloy::primitives::{Address, B256};
use alloy::providers::Provider;
use alloy::sol;
use anyhow::Result;
use sqlx::PgPool;
use tracing::info;

use seraph_shared::{
    ChainId, TxStatus,
    db::{self, CrossChainEventRow},
};

use crate::adapters::contracts;

sol! {
    #[sol(rpc)]
    interface SpokePool {
        function fillStatuses(bytes32 relayHash) external view returns (uint256);
    }
}

/// `FillStatus.Filled`. The others are Unfilled (0) and RequestedSlowFill (1).
const FILLED: u64 = 2;
const BATCH: i64 = 50;

/// Settle the deposits bound for `chain_id` that are overdue there.
pub async fn settle<P: Provider>(provider: &P, chain_id: &ChainId, pool: &PgPool) -> Result<()> {
    let Some(spoke) = contracts::across(&chain_id.0).first().copied() else {
        return Ok(());
    };
    for deposit in db::get_overdue_deposits(pool, &chain_id.0, BATCH).await? {
        settle_one(provider, spoke, &deposit, pool).await?;
    }
    Ok(())
}

async fn settle_one<P: Provider>(
    provider: &P,
    spoke: Address,
    deposit: &CrossChainEventRow,
    pool: &PgPool,
) -> Result<()> {
    let Some(hash) = deposit.metadata["relay_hash"]
        .as_str()
        .and_then(|h| h.parse::<B256>().ok())
    else {
        return Ok(());
    };
    let filled = SpokePool::new(spoke, provider)
        .fillStatuses(hash)
        .call()
        .await?
        == alloy::primitives::U256::from(FILLED);
    // Filled without an event means it landed before we watched this chain.
    let status = if filled {
        TxStatus::Completed
    } else {
        TxStatus::Failed
    };
    db::update_event_status(pool, deposit.id, &status.to_string()).await?;
    info!(tx = %deposit.source_tx_hash, %status, "settled an overdue deposit");
    Ok(())
}
