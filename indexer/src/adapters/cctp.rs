use alloy::primitives::{B256, U256, b256, keccak256};
use alloy::sol;
use alloy::sol_types::{SolEvent, SolValue};
use chrono::Utc;
use uuid::Uuid;

use seraph_shared::{ChainId, CrossChainEvent, EventDirection, RawLog, TxStatus, types::chain};

use super::evm::account_from_bytes32;

// ── Event signatures ───────────────────────────────────────────────────────────
//
// CCTP V2 (Circle's Cross-Chain Transfer Protocol) burns USDC/USYC on the
// source chain and mints it natively on the destination. The TokenMessengerV2
// contract is deployed at the same address on every supported chain.
//
// These are the V2 events. V1 shares the names but has different signatures, and
// is emitted by different contracts that we do not watch.
//
// DepositForBurn, on the source chain:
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

    // Emitted by MessageTransmitterV2 on the destination chain once Circle's
    // attestation is accepted. The mint happens in the same call, so this is the
    // arrival.
    //
    // Source: https://github.com/circlefin/evm-cctp-contracts/blob/master/src/v2/MessageTransmitterV2.sol
    event MessageReceived(
        address indexed caller,
        uint32 sourceDomain,
        bytes32 indexed nonce,
        bytes32 sender,
        uint32 indexed finalityThresholdExecuted,
        bytes messageBody
    );

    /// The terms of a burn that both sides log.
    struct BurnKey {
        uint32 sourceDomain;
        uint32 destinationDomain;
        bytes32 burnToken;
        bytes32 mintRecipient;
        uint256 amount;
        bytes32 messageSender;
        uint256 maxFee;
        bytes32 hookDataHash;
    }
}

impl BurnKey {
    /// V2 does not know the message nonce at burn time: Circle assigns it during
    /// attestation, so only the arrival has it. These terms are what the two
    /// events share.
    ///
    /// They are not unique: the same wallet can repeat a burn exactly. Readers
    /// must treat an id with several burns or several mints as ambiguous, as the
    /// API does. Asking Circle's API for each nonce would settle it (#12).
    fn correlation_id(&self) -> String {
        format!("cctp:{}", keccak256(self.abi_encode()))
    }
}

/// The part of MessageReceived.messageBody we read.
///
/// Source: https://github.com/circlefin/evm-cctp-contracts/blob/master/src/messages/v2/BurnMessageV2.sol
struct BurnMessage<'a> {
    burn_token: B256,
    mint_recipient: B256,
    amount: U256,
    message_sender: B256,
    max_fee: U256,
    fee_executed: U256,
    hook_data: &'a [u8],
}

impl<'a> BurnMessage<'a> {
    /// Fixed-width fields packed without padding: a 4-byte version, seven
    /// 32-byte words, then the hook data. The seventh word, expirationBlock, is
    /// not read.
    fn parse(body: &'a [u8]) -> Option<Self> {
        let hook_data = body.get(4 + 7 * 32..)?;
        let word = |i: usize| B256::from_slice(&body[4 + i * 32..4 + (i + 1) * 32]);
        Some(Self {
            burn_token: word(0),
            mint_recipient: word(1),
            amount: word(2).into(),
            message_sender: word(3),
            max_fee: word(4).into(),
            fee_executed: word(5).into(),
            hook_data,
        })
    }
}

/// TokenMessengerV2, at the same address on every EVM chain.
const EVM_MESSENGER: B256 =
    b256!("00000000000000000000000028b5a0e9c621a5badaa536219b3a228c8168cf5d");
/// Its Solana program, CCTPV2vPZJS2u2BBsUoscuikbYjnpFmbFsvVuJdgUMQe.
const SOLANA_MESSENGER: B256 =
    b256!("a65fc81d0fefa8860cb3b83f089b0224be8a6687b7ae49f594c0b9b4d7e93893");
const SOLANA_DOMAIN: u32 = 5;
const BSC_DOMAIN: u32 = 17;

/// MessageTransmitter carries messages for anyone, not only token burns. Any
/// other sender can write whatever it likes in the body, including a burn that
/// never happened.
fn is_token_messenger(domain: u32, sender: B256) -> bool {
    sender
        == if domain == SOLANA_DOMAIN {
            SOLANA_MESSENGER
        } else {
            EVM_MESSENGER
        }
}

pub struct Cctp;

impl Cctp {
    pub fn parse_event(&self, log: &RawLog) -> Option<CrossChainEvent> {
        let topics: Vec<B256> = log
            .topics
            .iter()
            .filter_map(|t| t.parse::<B256>().ok())
            .collect();

        match *topics.first()? {
            DepositForBurn::SIGNATURE_HASH => {
                burn(log, DepositForBurn::decode_raw_log(topics, &log.data).ok()?)
            }
            MessageReceived::SIGNATURE_HASH => mint(
                log,
                MessageReceived::decode_raw_log(topics, &log.data).ok()?,
            ),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn correlation_id(&self, event: &CrossChainEvent) -> String {
        event.correlation_id.clone()
    }
}

fn burn(log: &RawLog, e: DepositForBurn) -> Option<CrossChainEvent> {
    let correlation_id = BurnKey {
        sourceDomain: cctp_chain_to_domain(&log.chain_id)?,
        destinationDomain: e.destinationDomain,
        burnToken: e.burnToken.into_word(),
        mintRecipient: e.mintRecipient,
        amount: e.amount,
        messageSender: e.depositor.into_word(),
        maxFee: e.maxFee,
        hookDataHash: keccak256(&e.hookData),
    }
    .correlation_id();

    Some(CrossChainEvent {
        direction: EventDirection::Source,
        dest_chain: cctp_domain_to_chain(e.destinationDomain),
        sender_address: e.depositor.to_string(),
        receiver_address: Some(account_from_bytes32(e.mintRecipient)),
        amount: Some(e.amount.to_string()),
        token_address: Some(e.burnToken.to_string()),
        status: TxStatus::Pending,
        metadata: serde_json::json!({
            "destination_domain":     e.destinationDomain,
            "max_fee":                e.maxFee.to_string(),
            "min_finality_threshold": e.minFinalityThreshold,
        }),
        ..base(log, correlation_id)
    })
}

fn mint(log: &RawLog, e: MessageReceived) -> Option<CrossChainEvent> {
    if !is_token_messenger(e.sourceDomain, e.sender) {
        return None;
    }
    let body = BurnMessage::parse(&e.messageBody)?;
    let domain = cctp_chain_to_domain(&log.chain_id)?;

    let correlation_id = BurnKey {
        sourceDomain: e.sourceDomain,
        destinationDomain: domain,
        burnToken: body.burn_token,
        mintRecipient: body.mint_recipient,
        amount: body.amount,
        messageSender: body.message_sender,
        maxFee: body.max_fee,
        hookDataHash: keccak256(body.hook_data),
    }
    .correlation_id();

    // The event names the token burned, not the one minted. This messenger only
    // carries USDC, except to and from BNB Chain, where it is USYC.
    let minted = if domain == BSC_DOMAIN || e.sourceDomain == BSC_DOMAIN {
        None
    } else {
        native_usdc(&log.chain_id)
    };

    Some(CrossChainEvent {
        direction: EventDirection::Dest,
        dest_chain: Some(log.chain_id.clone()),
        sender_address: account_from_bytes32(body.message_sender),
        receiver_address: Some(account_from_bytes32(body.mint_recipient)),
        // The fee is taken out of the amount burned.
        amount: Some(body.amount.saturating_sub(body.fee_executed).to_string()),
        token_address: minted.map(str::to_string),
        status: TxStatus::Completed,
        metadata: serde_json::json!({
            "source_domain": e.sourceDomain,
            "nonce":         e.nonce.to_string(),
            "fee_executed":  body.fee_executed.to_string(),
            "input_amount":  body.amount.to_string(),
            "input_token":   account_from_bytes32(body.burn_token),
            "finality_threshold_executed": e.finalityThresholdExecuted,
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
        protocol_id: "cctp".to_string(),
        correlation_id,
        status: TxStatus::Pending,
        metadata: serde_json::Value::Null,
        created_at: now,
        updated_at: now,
    }
}

/// Circle's own USDC on each chain CCTP mints it on.
/// Source: https://developers.circle.com/stablecoins/usdc-contract-addresses
fn native_usdc(chain_id: &ChainId) -> Option<&'static str> {
    Some(match chain_id.0.as_str() {
        chain::ETHEREUM => "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48",
        chain::ARBITRUM => "0xaf88d065e77c8cC2239327C5EDb3A432268e5831",
        chain::OPTIMISM => "0x0b2C639c533813f4Aa9D7837CAf62653d097Ff85",
        chain::BASE => "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
        chain::POLYGON => "0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359",
        chain::AVALANCHE => "0xB97EF9Ef8734C71904D8002F8b6Bc66Dd9c48a6E",
        chain::HYPEREVM => "0xb88339CB7199b77E23DB6E890353E22632Ba630f",
        _ => return None,
    })
}

/// Internal ChainId → CCTP domain, for the chains we index.
fn cctp_chain_to_domain(chain_id: &ChainId) -> Option<u32> {
    (0..=35).find(|d| cctp_domain_to_chain(*d).as_ref() == Some(chain_id))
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
        19 => Some(chain::hyperevm()),
        // Read from localDomain() on its MessageTransmitterV2.
        35 => Some(chain::robinhood()),
        _ => None,
    }
}

#[cfg(test)]
#[path = "tests/cctp.rs"]
mod tests;
