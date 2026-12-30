use alloy::primitives::{B256, keccak256};
use alloy::sol;
use alloy::sol_types::{SolEvent, SolValue};
use chrono::Utc;
use uuid::Uuid;

use seraph_shared::{CrossChainEvent, EventDirection, RawLog, TxStatus};

use super::evm::{account_from_bytes32, chain_from_evm_id, evm_id_from_chain};

// ── Event signatures ───────────────────────────────────────────────────────────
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
// It emits FilledRelay on the destination chain when a relayer pays the
// recipient. That is the arrival: the user has their funds at this point.
//
// Indexed → topics[1..3]: originChainId, depositId, relayer.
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

    /// What the relayer actually delivered. Differs from the deposit when the
    /// depositor signed an update to speed the transfer up.
    struct RelayExecution {
        bytes32 updatedRecipient;
        bytes32 updatedMessageHash;
        uint256 updatedOutputAmount;
        // An enum in the contract, which the ABI encodes as uint8.
        uint8 fillType;
    }

    event FilledRelay(
        bytes32 inputToken,
        bytes32 outputToken,
        uint256 inputAmount,
        uint256 outputAmount,
        uint256 repaymentChainId,
        uint256 indexed originChainId,
        uint256 indexed depositId,
        uint32 fillDeadline,
        uint32 exclusivityDeadline,
        bytes32 exclusiveRelayer,
        bytes32 indexed relayer,
        bytes32 depositor,
        bytes32 recipient,
        bytes32 messageHash,
        RelayExecution relayExecutionInfo
    );

    /// The contract's own identity for a relay, hashed with the destination chain.
    struct RelayData {
        bytes32 depositor;
        bytes32 recipient;
        bytes32 exclusiveRelayer;
        bytes32 inputToken;
        bytes32 outputToken;
        uint256 inputAmount;
        uint256 outputAmount;
        uint256 originChainId;
        uint256 depositId;
        uint32 fillDeadline;
        uint32 exclusivityDeadline;
        bytes message;
    }

    /// Everything that identifies one relay, in terms both events can supply.
    struct RelayKey {
        bytes32 depositor;
        bytes32 recipient;
        bytes32 exclusiveRelayer;
        bytes32 inputToken;
        bytes32 outputToken;
        uint256 inputAmount;
        uint256 outputAmount;
        uint256 originChainId;
        uint256 depositId;
        uint32 fillDeadline;
        uint32 exclusivityDeadline;
        bytes32 messageHash;
        uint256 destinationChainId;
    }
}

impl RelayKey {
    /// depositId alone cannot join a fill to its deposit. The contract accepts a
    /// fill for any relay data at all, including a deposit that was never made,
    /// so anyone could "deliver" another user's transfer with a worthless token.
    /// Across treats a fill as valid only if every field matches the deposit, and
    /// hashing them all applies the same rule here.
    ///
    /// This is our own key, not the contract's relay hash: that one covers the
    /// full message, and a fill logs only the message's hash.
    fn correlation_id(&self) -> String {
        format!("across:{}", keccak256(self.abi_encode()))
    }
}

/// How the contract hashes a message: an empty one is zero, not keccak256("").
fn message_hash(message: &[u8]) -> B256 {
    if message.is_empty() {
        B256::ZERO
    } else {
        keccak256(message)
    }
}

fn fill_type(raw: u8) -> &'static str {
    match raw {
        0 => "fast",
        1 => "replaced_slow",
        2 => "slow",
        _ => "unknown",
    }
}

pub struct Across;

impl Across {
    pub fn parse_event(&self, log: &RawLog) -> Option<CrossChainEvent> {
        let topics: Vec<B256> = log
            .topics
            .iter()
            .filter_map(|t| t.parse::<B256>().ok())
            .collect();

        // decode_raw_log merges the indexed topics with the data bytes.
        match *topics.first()? {
            FundsDeposited::SIGNATURE_HASH => {
                deposit(log, FundsDeposited::decode_raw_log(topics, &log.data).ok()?)
            }
            FilledRelay::SIGNATURE_HASH => {
                fill(log, FilledRelay::decode_raw_log(topics, &log.data).ok()?)
            }
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn correlation_id(&self, event: &CrossChainEvent) -> String {
        event.correlation_id.clone()
    }
}

fn deposit(log: &RawLog, e: FundsDeposited) -> Option<CrossChainEvent> {
    let relay_hash = keccak256(
        (
            RelayData {
                depositor: e.depositor,
                recipient: e.recipient,
                exclusiveRelayer: e.exclusiveRelayer,
                inputToken: e.inputToken,
                outputToken: e.outputToken,
                inputAmount: e.inputAmount,
                outputAmount: e.outputAmount,
                originChainId: evm_id_from_chain(&log.chain_id)?,
                depositId: e.depositId,
                fillDeadline: e.fillDeadline,
                exclusivityDeadline: e.exclusivityDeadline,
                message: e.message.clone(),
            },
            e.destinationChainId,
        )
            .abi_encode_params(),
    );
    let correlation_id = RelayKey {
        depositor: e.depositor,
        recipient: e.recipient,
        exclusiveRelayer: e.exclusiveRelayer,
        inputToken: e.inputToken,
        outputToken: e.outputToken,
        inputAmount: e.inputAmount,
        outputAmount: e.outputAmount,
        originChainId: evm_id_from_chain(&log.chain_id)?,
        depositId: e.depositId,
        fillDeadline: e.fillDeadline,
        exclusivityDeadline: e.exclusivityDeadline,
        messageHash: message_hash(&e.message),
        destinationChainId: e.destinationChainId,
    }
    .correlation_id();

    Some(CrossChainEvent {
        direction: EventDirection::Source,
        dest_chain: chain_from_evm_id(e.destinationChainId),
        sender_address: account_from_bytes32(e.depositor),
        receiver_address: Some(account_from_bytes32(e.recipient)),
        // inputAmount is what the user sends; outputAmount is what the
        // recipient receives (slightly less due to relayer fee).
        // We store inputAmount as the canonical transfer amount.
        amount: Some(e.inputAmount.to_string()),
        token_address: Some(account_from_bytes32(e.inputToken)),
        status: TxStatus::Pending,
        metadata: serde_json::json!({
            // A string because it can exceed what a JSON number holds.
            "deposit_id":    e.depositId.to_string(),
            // Raw, because the destination may be a chain we do not index.
            "destination_chain_id": e.destinationChainId.to_string(),
            "output_token":  account_from_bytes32(e.outputToken),
            "output_amount": e.outputAmount.to_string(),
            "fill_deadline": e.fillDeadline,
            // Lets the destination contract say whether this was ever filled.
            "relay_hash": relay_hash.to_string(),
            "quote_timestamp": e.quoteTimestamp,
            "exclusive_relayer": account_from_bytes32(e.exclusiveRelayer),
        }),
        ..base(log, correlation_id)
    })
}

fn fill(log: &RawLog, e: FilledRelay) -> Option<CrossChainEvent> {
    // The key uses the deposit's own terms. Any signed update is reported below
    // but must not affect the join.
    let correlation_id = RelayKey {
        depositor: e.depositor,
        recipient: e.recipient,
        exclusiveRelayer: e.exclusiveRelayer,
        inputToken: e.inputToken,
        outputToken: e.outputToken,
        inputAmount: e.inputAmount,
        outputAmount: e.outputAmount,
        originChainId: e.originChainId,
        depositId: e.depositId,
        fillDeadline: e.fillDeadline,
        exclusivityDeadline: e.exclusivityDeadline,
        messageHash: e.messageHash,
        destinationChainId: evm_id_from_chain(&log.chain_id)?,
    }
    .correlation_id();

    let delivered = e.relayExecutionInfo;

    Some(CrossChainEvent {
        direction: EventDirection::Dest,
        dest_chain: Some(log.chain_id.clone()),
        sender_address: account_from_bytes32(e.depositor),
        receiver_address: Some(account_from_bytes32(delivered.updatedRecipient)),
        amount: Some(delivered.updatedOutputAmount.to_string()),
        token_address: Some(account_from_bytes32(e.outputToken)),
        status: TxStatus::Completed,
        metadata: serde_json::json!({
            "deposit_id": e.depositId.to_string(),
            // Raw, because the deposit may be on a chain we do not index.
            "origin_chain_id": e.originChainId.to_string(),
            // Without these, a deposit from a chain we do not index would arrive
            // with no record of what was sent.
            "input_token":  account_from_bytes32(e.inputToken),
            "input_amount": e.inputAmount.to_string(),
            "relayer":   account_from_bytes32(e.relayer),
            "fill_type": fill_type(delivered.fillType),
        }),
        ..base(log, correlation_id)
    })
}

/// The fields that come from the log itself. Callers override the rest.
fn base(log: &RawLog, correlation_id: String) -> CrossChainEvent {
    let now = Utc::now();
    CrossChainEvent {
        id: Uuid::new_v4(),
        source_tx_hash: log.tx_hash.clone().unwrap_or_default(),
        source_chain: log.chain_id.clone(),
        log_index: log.log_index,
        block_number: log.block_number,
        block_time: log.block_time,
        direction: EventDirection::Source,
        dest_chain: None,
        sender_address: String::new(),
        receiver_address: None,
        amount: None,
        token_address: None,
        protocol_id: "across".to_string(),
        correlation_id,
        status: TxStatus::Pending,
        metadata: serde_json::Value::Null,
        created_at: now,
        updated_at: now,
    }
}

#[cfg(test)]
#[path = "tests/across.rs"]
mod tests;
