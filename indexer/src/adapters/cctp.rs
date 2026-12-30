use alloy::primitives::B256;
use alloy::sol;
use alloy::sol_types::SolEvent;
use chrono::Utc;
use uuid::Uuid;

use seraph_shared::{ChainId, CrossChainEvent, EventDirection, RawLog, TxStatus, types::chain};

use super::evm::account_from_bytes32;

// ── Event signature ───────────────────────────────────────────────────────────
//
// CCTP V2 (Circle's Cross-Chain Transfer Protocol) burns USDC/USYC on the
// source chain and mints it natively on the destination. The TokenMessengerV2
// contract is deployed at the same address on every supported chain.
//
// This is the V2 event. V1 shares the name but has a different signature, and
// is emitted by different contracts that we do not watch.
//
// Indexed → topics[1..3]:
//   burnToken            — the token being burned (USDC or USYC)
//   depositor            — address that initiated the burn
//   minFinalityThreshold — 1000 for a fast transfer, 2000 for a standard one
//
// Non-indexed → data:
//   amount, mintRecipient (bytes32), destinationDomain,
//   destinationTokenMessenger, destinationCaller, maxFee, hookData
//
// Source: https://github.com/circlefin/evm-cctp-contracts/blob/master/src/v2/TokenMessengerV2.sol
sol! {
    event DepositForBurn(
        address indexed burnToken,
        uint256 amount,
        address indexed depositor,
        bytes32 mintRecipient,
        uint32 destinationDomain,
        bytes32 destinationTokenMessenger,
        bytes32 destinationCaller,
        uint256 maxFee,
        uint32 indexed minFinalityThreshold,
        bytes hookData
    );
}

pub struct Cctp;

impl Cctp {
    pub fn parse_event(&self, log: &RawLog) -> Option<CrossChainEvent> {
        let topics: Vec<B256> = log
            .topics
            .iter()
            .filter_map(|t| t.parse::<B256>().ok())
            .collect();

        if topics.first() != Some(&DepositForBurn::SIGNATURE_HASH) {
            return None;
        }

        let decoded = DepositForBurn::decode_raw_log(topics, &log.data).ok()?;

        // V2 does not know the message nonce at burn time: Circle assigns it
        // during attestation, so it appears only in the destination's
        // MessageReceived. Key the event by its own log until the two are joined.
        //
        // This key cannot match a destination event directly. The join needs
        // Circle's attestation API, which maps a source transaction to its
        // nonce. Tracked in #12.
        let correlation_id = format!(
            "cctp:{}:{}:{}",
            log.chain_id,
            log.tx_hash.as_deref().unwrap_or("unknown"),
            log.log_index.unwrap_or_default()
        );

        let dest_chain = cctp_domain_to_chain(decoded.destinationDomain);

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
            sender_address: decoded.depositor.to_string(),
            receiver_address: Some(account_from_bytes32(decoded.mintRecipient)),
            amount: Some(decoded.amount.to_string()),
            token_address: Some(decoded.burnToken.to_string()),
            protocol_id: "cctp".to_string(),
            correlation_id,
            status: TxStatus::Pending,
            metadata: serde_json::json!({
                "destination_domain":     decoded.destinationDomain,
                "max_fee":                decoded.maxFee.to_string(),
                "min_finality_threshold": decoded.minFinalityThreshold,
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

// CCTP domain ID → internal ChainId.
// Domains are assigned by Circle, distinct from EVM chain IDs.
// Source: https://developers.circle.com/stablecoins/docs/supported-domains
fn cctp_domain_to_chain(domain: u32) -> Option<ChainId> {
    match domain {
        0 => Some(chain::ethereum()),
        1 => Some(chain::avalanche()),
        2 => Some(chain::optimism()),
        3 => Some(chain::arbitrum()),
        5 => Some(chain::solana()),
        6 => Some(chain::base()),
        7 => Some(chain::polygon()),
        17 => Some(chain::bsc()),
        _ => None,
    }
}

#[cfg(test)]
#[path = "tests/cctp.rs"]
mod tests;
