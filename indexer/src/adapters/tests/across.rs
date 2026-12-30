use super::*;
use alloy::primitives::U256;
use seraph_shared::types::chain;

use crate::adapters::test_support::{mainnet_log, mainnet_logs};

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

    assert_eq!(event.direction, EventDirection::Source);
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
    assert_eq!(event.metadata["destination_chain_id"], "999999");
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

// ── Fills ─────────────────────────────────────────────────────────────────────

/// A real transfer, Ethereum → Arbitrum: deposit 0x6c55ae1b…, fill 0xe6bfdd0e….
/// It carries a message, so the message hash has to agree on both sides too.
fn real_transfer() -> (RawLog, RawLog) {
    let mut logs = mainnet_logs(include_str!("fixtures/across_deposit_and_fill.json"));
    let mut fill = logs.pop().unwrap();
    fill.chain_id = chain::arbitrum();
    (logs.pop().unwrap(), fill)
}

/// Overwrite the `slot`th 32-byte word of the data.
fn set_slot(log: &mut RawLog, slot: usize, word: [u8; 32]) {
    log.data[slot * 32..][..32].copy_from_slice(&word);
}

#[test]
fn a_real_fill_joins_its_deposit() {
    let (deposit, fill) = real_transfer();
    let sent = Across.parse_event(&deposit).expect("deposit parses");
    let arrived = Across.parse_event(&fill).expect("fill parses");

    assert_eq!(sent.correlation_id, arrived.correlation_id);
    assert_eq!(sent.status, TxStatus::Pending);
    assert_eq!(sent.dest_chain, Some(chain::arbitrum()));

    assert_eq!(arrived.direction, EventDirection::Dest);
    assert_eq!(arrived.status, TxStatus::Completed);
    assert_eq!(arrived.source_chain, chain::arbitrum());
    assert_eq!(
        arrived.source_tx_hash,
        "0xe6bfdd0e609239b050d65597670f09e9e3e9483dfc2caf7c59eeec7f1d32f4d9"
    );
    assert_eq!(arrived.sender_address, sent.sender_address);
    assert_eq!(arrived.receiver_address, sent.receiver_address);
    // What arrived is what the deposit promised, in the destination token.
    assert_eq!(
        arrived.amount.as_deref(),
        sent.metadata["output_amount"].as_str()
    );
    assert_eq!(
        arrived.token_address.as_deref(),
        sent.metadata["output_token"].as_str()
    );
    assert_eq!(arrived.metadata["origin_chain_id"], "1");
    assert_eq!(arrived.metadata["fill_type"], "fast");
    assert_eq!(
        arrived.metadata["input_amount"].as_str(),
        sent.amount.as_deref()
    );
    assert_eq!(
        arrived.metadata["input_token"].as_str(),
        sent.token_address.as_deref()
    );
}

/// The contract accepts a fill for relay data nobody deposited. Reusing a real
/// depositId with any other term changed must not mark that deposit delivered.
#[test]
fn a_forged_fill_does_not_join() {
    let (deposit, fill) = real_transfer();
    let sent = Across.parse_event(&deposit).unwrap();

    // Every term outside the topics: tokens, amounts, deadlines, exclusive
    // relayer, depositor, recipient, message hash. Slot 4 is repaymentChainId,
    // the relayer's own choice, so it is not one of them.
    for slot in [0, 1, 2, 3, 5, 6, 7, 8, 9, 10] {
        let mut forged = fill.clone();
        let mut word = [0u8; 32];
        word[31] = 0x99;
        set_slot(&mut forged, slot, word);
        let arrived = Across.parse_event(&forged).expect("still a valid event");
        assert_ne!(sent.correlation_id, arrived.correlation_id, "slot {slot}");
    }

    let mut wrong_chain = fill;
    wrong_chain.chain_id = chain::base();
    let arrived = Across.parse_event(&wrong_chain).unwrap();
    assert_ne!(sent.correlation_id, arrived.correlation_id);
}

/// A depositor can sign new terms to speed a transfer up. The fill still joins,
/// and reports what was delivered rather than what was first asked for.
#[test]
fn an_updated_fill_joins_and_reports_what_arrived() {
    let (deposit, mut fill) = real_transfer();
    let mut recipient = [0u8; 32];
    recipient[12..].copy_from_slice(&[0xAB; 20]);
    set_slot(&mut fill, 11, recipient);
    set_slot(&mut fill, 13, U256::from(42).to_be_bytes());
    set_slot(&mut fill, 14, U256::from(2).to_be_bytes());

    let sent = Across.parse_event(&deposit).unwrap();
    let arrived = Across.parse_event(&fill).unwrap();

    assert_eq!(sent.correlation_id, arrived.correlation_id);
    assert_eq!(arrived.amount.as_deref(), Some("42"));
    assert_eq!(
        arrived.receiver_address.unwrap().to_lowercase(),
        format!("0x{}", "ab".repeat(20))
    );
    assert_eq!(arrived.metadata["fill_type"], "slow");
}

#[test]
fn an_empty_message_hashes_to_zero() {
    assert_eq!(message_hash(&[]), B256::ZERO);
    assert_eq!(message_hash(&[1]), keccak256([1]));
}

#[test]
fn a_truncated_fill_is_ignored() {
    let (_, mut fill) = real_transfer();
    fill.data.truncate(64);
    assert!(Across.parse_event(&fill).is_none());
}
