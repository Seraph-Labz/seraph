use alloy::primitives::B256;
use alloy::sol;
use alloy::sol_types::SolEvent;
use chrono::Utc;
use uuid::Uuid;

use seraph_shared::{CrossChainEvent, EventDirection, RawLog, TxStatus};

use super::evm::{account_from_bytes32, chain_from_evm_id};

// ── Event signature ───────────────────────────────────────────────────────────
//
// The Across SpokePool emits FundsDeposited on the source chain for every
// deposit. It replaced V3FundsDeposited, which the deployed contracts no longer
// emit: accounts widened from address to bytes32 to support non-EVM chains, and
// depositId from uint32 to uint256.
//
// Indexed → topics[1..3]:
//   destinationChainId — EVM chain ID of the target chain
//   depositId          — a small per-SpokePool counter, or a full 256-bit hash
//                        for deposits made through unsafeDeposit
//   depositor          — account that owns the deposit
//
// Non-indexed → ABI-encoded data field:
//   inputToken, outputToken, inputAmount, outputAmount,
//   quoteTimestamp, fillDeadline, exclusivityDeadline,
//   recipient, exclusiveRelayer, message
//
// Source: https://github.com/across-protocol/contracts/blob/master/contracts/interfaces/V3SpokePoolInterface.sol
sol! {
    event FundsDeposited(
        bytes32 inputToken,
        bytes32 outputToken,
        uint256 inputAmount,
        uint256 outputAmount,
        uint256 indexed destinationChainId,
        uint256 indexed depositId,
        uint32 quoteTimestamp,
        uint32 fillDeadline,
        uint32 exclusivityDeadline,
        bytes32 indexed depositor,
        bytes32 recipient,
        bytes32 exclusiveRelayer,
        bytes message
    );
}

pub struct Across;

impl Across {
    pub fn parse_event(&self, log: &RawLog) -> Option<CrossChainEvent> {
        // ── Step 1: signature check ───────────────────────────────────────────
        let topics: Vec<B256> = log
            .topics
            .iter()
            .filter_map(|t| t.parse::<B256>().ok())
            .collect();

        if topics.first() != Some(&FundsDeposited::SIGNATURE_HASH) {
            return None;
        }

        // ── Step 2: decode indexed + non-indexed params in one call ───────────
        //
        // Unlike PacketSent (which had no indexed params), this event splits
        // fields across topics and data. decode_raw_log merges both automatically:
        // topics[1] → destinationChainId, topics[2] → depositId,
        // topics[3] → depositor; everything else comes from the data bytes.
        let decoded = FundsDeposited::decode_raw_log(topics, &log.data).ok()?;

        // ── Step 3: build correlation_id ──────────────────────────────────────
        //
        // depositId is per-SpokePool, not globally unique. Two chains can both
        // have a depositId of 1. Prefixing with the source chain makes it unique
        // without needing a secondary join key in the stitcher.
        let correlation_id = format!("across:{}:{}", log.chain_id, decoded.depositId);

        // ── Step 4: map EVM chainId → internal ChainId ───────────────────────
        //
        // destinationChainId in the event is the raw EVM chain ID (uint256).
        // We convert it to our string-keyed ChainId for storage.
        let dest_chain = chain_from_evm_id(decoded.destinationChainId);

        let now = Utc::now();

        Some(CrossChainEvent {
            id: Uuid::new_v4(),
            source_tx_hash: log.tx_hash.clone().unwrap_or_default(),
            source_chain: log.chain_id.clone(),
            log_index: log.log_index,
            block_number: log.block_number,
            block_time: log.block_time,
            direction: EventDirection::Source,
            dest_chain,
            sender_address: account_from_bytes32(decoded.depositor),
            receiver_address: Some(account_from_bytes32(decoded.recipient)),
            // inputAmount is what the user sends; outputAmount is what the
            // recipient receives (slightly less due to relayer fee).
            // We store inputAmount as the canonical transfer amount.
            amount: Some(decoded.inputAmount.to_string()),
            token_address: Some(account_from_bytes32(decoded.inputToken)),
            protocol_id: "across".to_string(),
            correlation_id,
            status: TxStatus::Pending,
            metadata: serde_json::json!({
                // A string because it can exceed what a JSON number holds.
                "deposit_id":    decoded.depositId.to_string(),
                "output_token":  account_from_bytes32(decoded.outputToken),
                "output_amount": decoded.outputAmount.to_string(),
                "fill_deadline": decoded.fillDeadline,
                "quote_timestamp": decoded.quoteTimestamp,
                "exclusive_relayer": account_from_bytes32(decoded.exclusiveRelayer),
            }),
            created_at: now,
            updated_at: now,
        })
    }

    #[allow(dead_code)]
    pub fn correlation_id(&self, event: &CrossChainEvent) -> String {
        event.correlation_id.clone()
    }
}

#[cfg(test)]
#[path = "tests/across.rs"]
mod tests;
