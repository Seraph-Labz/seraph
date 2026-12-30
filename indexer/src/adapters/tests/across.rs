use super::*;
use alloy::primitives::U256;
use seraph_shared::types::chain;

use crate::adapters::test_support::mainnet_log;

// Parameters for a synthetic FundsDeposited log.
struct DepositParams {
    input_token: [u8; 20],
    output_token: [u8; 20],
    input_amount: u128,
    output_amount: u128,
    destination_chain_id: u64,
    deposit_id: U256,
    quote_timestamp: u32,
    fill_deadline: u32,
    exclusivity_deadline: u32,
    depositor: [u8; 20],
    recipient: [u8; 20],
    exclusive_relayer: [u8; 20],
}

// Build a RawLog that mirrors what alloy produces when indexing a real
// FundsDeposited event.
//
// Topics layout (4 topics total):
//   [0] FundsDeposited::SIGNATURE_HASH
//   [1] destinationChainId — uint256, left-padded to 32 bytes
//   [2] depositId          — uint256
//   [3] depositor          — bytes32, an EVM address left-padded
//
// Data layout — ABI-encoded non-indexed params (9 static + 1 dynamic):
//   slot  0: inputToken        (bytes32, EVM address right-aligned)
//   slot  1: outputToken       (bytes32, EVM address right-aligned)
//   slot  2: inputAmount       (uint256)
//   slot  3: outputAmount      (uint256)
//   slot  4: quoteTimestamp    (uint32, right-aligned)
//   slot  5: fillDeadline      (uint32, right-aligned)
//   slot  6: exclusivityDeadline (uint32, right-aligned)
//   slot  7: recipient         (bytes32, EVM address right-aligned)
//   slot  8: exclusiveRelayer  (bytes32, EVM address right-aligned)
//   slot  9: offset to message (= 10 * 32 = 320)
//   slot 10: message length    (= 0, empty message)
fn make_log(p: &DepositParams) -> RawLog {
    // ── topics ────────────────────────────────────────────────────────────────
    let mut topic1 = [0u8; 32];
    topic1[24..].copy_from_slice(&p.destination_chain_id.to_be_bytes());

    let topic2 = p.deposit_id.to_be_bytes::<32>();

    let mut topic3 = [0u8; 32];
    topic3[12..].copy_from_slice(&p.depositor);

    let topics = vec![
        format!("{}", FundsDeposited::SIGNATURE_HASH),
        format!("0x{}", hex::encode(topic1)),
        format!("0x{}", hex::encode(topic2)),
        format!("0x{}", hex::encode(topic3)),
    ];

    // ── data ─────────────────────────────────────────────────────────────────
    let mut data = Vec::<u8>::new();

    let mut slot = |bytes: &[u8]| {
        let mut s = [0u8; 32];
        let offset = 32 - bytes.len();
        s[offset..].copy_from_slice(bytes);
        data.extend_from_slice(&s);
    };

    slot(&p.input_token); // inputToken (bytes32)
    slot(&p.output_token); // outputToken (bytes32)
    slot(&p.input_amount.to_be_bytes()); // inputAmount (uint256 low 128 bits)
    slot(&p.output_amount.to_be_bytes()); // outputAmount

    let mut u32_bytes = [0u8; 4];

    u32_bytes.copy_from_slice(&p.quote_timestamp.to_be_bytes());
    slot(&u32_bytes); // quoteTimestamp

    u32_bytes.copy_from_slice(&p.fill_deadline.to_be_bytes());
    slot(&u32_bytes); // fillDeadline

    u32_bytes.copy_from_slice(&p.exclusivity_deadline.to_be_bytes());
    slot(&u32_bytes); // exclusivityDeadline

    slot(&p.recipient); // recipient (bytes32)
    slot(&p.exclusive_relayer); // exclusiveRelayer (bytes32)

    // offset to message tail = 10 slots * 32 bytes = 320
    slot(&320u64.to_be_bytes()); // message offset

    // message tail: length = 0 (empty message)
    data.extend_from_slice(&[0u8; 32]);

    RawLog {
        address: "0x5c7BCd6E7De5423a257D81B442095A1a6ced35C5".to_string(),
        topics,
        data,
        block_number: Some(21_000_000),
        tx_hash: Some("0xcafebabe".to_string()),
        log_index: Some(0),
        block_time: None,
        chain_id: chain::ethereum(),
    }
}

// ── helpers ───────────────────────────────────────────────────────────────────

// hex::encode is from the `hex` crate but alloy re-exports it as alloy::hex::encode.
// To avoid adding a direct dep we use the alloy re-export.
mod hex {
    pub fn encode(b: impl AsRef<[u8]>) -> String {
        alloy::primitives::hex::encode(b)
    }
}

fn default_params() -> DepositParams {
    DepositParams {
        input_token: [0x11; 20],
        output_token: [0x22; 20],
        input_amount: 1_000_000, // 1 USDC (6 decimals)
        output_amount: 999_000,
        destination_chain_id: 42161, // Arbitrum
        deposit_id: U256::from(7),
        quote_timestamp: 1_700_000_000,
        fill_deadline: 1_700_003_600,
        exclusivity_deadline: 0,
        depositor: [0xDD; 20],
        recipient: [0xEE; 20],
        exclusive_relayer: [0x00; 20],
    }
}

// ── Test 1: happy path ────────────────────────────────────────────────────────
#[test]
fn parses_valid_deposit() {
    let p = default_params();
    let log = make_log(&p);
    let event = Across
        .parse_event(&log)
        .expect("should parse FundsDeposited");

    assert_eq!(event.protocol_id, "across");
    assert_eq!(event.source_chain, chain::ethereum());
    assert_eq!(event.dest_chain, Some(chain::arbitrum()));

    assert_eq!(
        event.sender_address.to_lowercase(),
        format!("0x{}", "dd".repeat(20))
    );
    assert_eq!(
        event.receiver_address.as_deref().map(str::to_lowercase),
        Some(format!("0x{}", "ee".repeat(20)))
    );

    assert_eq!(event.amount, Some("1000000".to_string()));
    assert_eq!(
        event.token_address.as_deref().map(str::to_lowercase),
        Some(format!("0x{}", "11".repeat(20)))
    );

    // correlation_id must scope depositId to the source chain
    assert_eq!(event.correlation_id, "across:ethereum:7");
    assert_eq!(event.status, TxStatus::Pending);
    assert_eq!(event.metadata["deposit_id"], "7");
    assert_eq!(event.metadata["fill_deadline"], 1_700_003_600u64);
}

// ── Test 2: wrong topic ───────────────────────────────────────────────────────
#[test]
fn rejects_wrong_topic() {
    let mut log = make_log(&default_params());
    log.topics[0] =
        "0x0000000000000000000000000000000000000000000000000000000000000000".to_string();
    assert!(Across.parse_event(&log).is_none());
}

// ── Test 3: unknown destination chain ────────────────────────────────────────
#[test]
fn unknown_chain_id_gives_none_dest_chain() {
    let mut p = default_params();
    p.destination_chain_id = 999_999;
    let event = Across
        .parse_event(&make_log(&p))
        .expect("should still parse with unknown chain");
    assert!(event.dest_chain.is_none());
}

// ── Test 4: correlation_id scopes depositId to source chain ──────────────────
// Two deposits with the same depositId on different source chains must produce
// different correlation IDs so the stitcher never cross-joins them.
#[test]
fn correlation_id_includes_source_chain() {
    let p = default_params(); // depositId = 7, source = ethereum

    let mut log_eth = make_log(&p);
    log_eth.chain_id = chain::ethereum();

    let mut log_arb = make_log(&p);
    log_arb.chain_id = chain::arbitrum();
    // Make it look like an Arbitrum SpokePool address
    log_arb.address = "0xe35e9842fceaCA96570B734083f4a58e8F7C5f2A".to_string();

    let event_eth = Across.parse_event(&log_eth).unwrap();
    let event_arb = Across.parse_event(&log_arb).unwrap();

    assert_ne!(event_eth.correlation_id, event_arb.correlation_id);
    assert_eq!(event_eth.correlation_id, "across:ethereum:7");
    assert_eq!(event_arb.correlation_id, "across:arbitrum:7");
}

// ── Test 5: large amounts don't overflow ──────────────────────────────────────
#[test]
fn handles_large_amount() {
    let mut p = default_params();
    p.input_amount = u128::MAX; // 340_282_366_920_938_463_463_374_607_431_768_211_455
    let event = Across
        .parse_event(&make_log(&p))
        .expect("should parse large amount");
    assert_eq!(event.amount, Some(U256::from(u128::MAX).to_string()));
}

// ── Test 6: a real mainnet deposit ────────────────────────────────────────────
// Ethereum → Base, tx 0x35eaefe9…. Its depositId is a full 256-bit hash.
#[test]
fn parses_a_real_mainnet_deposit() {
    let log = mainnet_log(include_str!("fixtures/across_funds_deposited.json"));
    let event = Across.parse_event(&log).expect("should parse a real log");

    let deposit_id = U256::from_str_radix(
        "3bbf8096fa571f3c8f1814b9922605c78204e8b75dea35d3aec086ad4f094377",
        16,
    )
    .unwrap();

    assert_eq!(event.dest_chain, Some(chain::base()));
    assert_eq!(
        event.correlation_id,
        format!("across:ethereum:{deposit_id}")
    );
    assert_eq!(event.metadata["deposit_id"], deposit_id.to_string());
    assert_eq!(
        event.sender_address.to_lowercase(),
        "0xcdf752a617ba308142ea2e52a867c27f13fc3db5"
    );
    assert_eq!(
        event.receiver_address.unwrap().to_lowercase(),
        "0xf0f516fa15b2e2c70a63804141bf28b078c09310"
    );
    // WETH
    assert_eq!(
        event.token_address.unwrap(),
        "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
    );
    assert_eq!(event.amount.unwrap(), "4000000000000000000");
    assert_eq!(event.log_index, Some(0x2c3));
    assert_eq!(event.block_number, Some(0x1980a0e));
    assert_eq!(event.block_time.unwrap().timestamp(), 0x6b34a16f);
}

// ── Test 7: hostile destination chain ─────────────────────────────────────────
// destinationChainId is caller-supplied, so any uint256 can appear on chain.
#[test]
fn oversized_destination_chain_does_not_panic() {
    let mut log = make_log(&default_params());
    log.topics[1] = format!("0x{}", "ff".repeat(32));

    let event = Across.parse_event(&log).expect("should still parse");
    assert!(event.dest_chain.is_none());
}
