use super::*;
use seraph_shared::types::chain;

use crate::adapters::test_support::{mainnet_log, mainnet_logs};

/// Ethereum → Arbitrum, tx 0x58c8fbc0….
fn evm_burn() -> RawLog {
    mainnet_log(include_str!("fixtures/cctp_deposit_for_burn_evm.json"))
}

/// Ethereum → Solana, tx 0xbd453c45….
fn solana_burn() -> RawLog {
    mainnet_log(include_str!("fixtures/cctp_deposit_for_burn_solana.json"))
}

/// Overwrite `destinationDomain`, the third word of the event data.
fn with_domain(mut log: RawLog, domain: u32) -> RawLog {
    log.data[92..96].copy_from_slice(&domain.to_be_bytes());
    log
}

#[test]
fn parses_a_real_burn_to_an_evm_chain() {
    let event = Cctp.parse_event(&evm_burn()).expect("should parse");

    assert_eq!(event.protocol_id, "cctp");
    assert_eq!(event.source_chain, chain::ethereum());
    assert_eq!(event.dest_chain, Some(chain::arbitrum()));
    assert_eq!(
        event.sender_address.to_lowercase(),
        "0xf761cb9bd97c1c4854c79be75dfd46f9b050cd09"
    );
    assert_eq!(event.receiver_address, Some(event.sender_address.clone()));
    // USDC
    assert_eq!(
        event.token_address.unwrap(),
        "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
    );
    assert_eq!(event.amount.unwrap(), 0x2_2d88_424c_u64.to_string());
    assert_eq!(event.metadata["destination_domain"], 3);
    assert_eq!(event.metadata["min_finality_threshold"], 1000);
    assert_eq!(event.log_index, Some(0x3e));
    assert_eq!(event.block_time.unwrap().timestamp(), 0x6b34807b);
}

/// A Solana recipient uses all 32 bytes; cutting it to 20 would show the user an
/// address that does not exist.
#[test]
fn solana_recipient_is_kept_whole() {
    let event = Cctp.parse_event(&solana_burn()).expect("should parse");

    assert_eq!(event.dest_chain, Some(chain::solana()));
    assert_eq!(
        event.receiver_address.unwrap(),
        "0x71adfcc01283b07664e85ba35f35576db3b0b256ca8a5594f4219dcd2f8a50c7"
    );
}

#[test]
fn rejects_wrong_topic() {
    let mut log = evm_burn();
    log.topics[0] = format!("0x{}", "00".repeat(32));
    assert!(Cctp.parse_event(&log).is_none());
}

#[test]
fn unknown_dest_domain_gives_none_dest_chain() {
    let event = Cctp
        .parse_event(&with_domain(evm_burn(), 99))
        .expect("should still parse");
    assert!(event.dest_chain.is_none());
}

/// Arbitrum → Polygon with a fee: tx 0x16aea0de…, and its mint 0xe64e5ef0….
fn burn_and_mint() -> [RawLog; 2] {
    let mut logs = mainnet_logs(include_str!("fixtures/cctp_burn_and_mint.json"));
    logs[0].chain_id = chain::arbitrum();
    logs[1].chain_id = chain::polygon();
    logs.try_into().unwrap()
}

#[test]
fn a_real_mint_joins_its_burn() {
    let [burn, mint] = burn_and_mint();
    let sent = Cctp.parse_event(&burn).expect("should parse");
    let arrived = Cctp.parse_event(&mint).expect("should parse");

    assert_eq!(sent.correlation_id, arrived.correlation_id);
    assert!(sent.correlation_id.starts_with("cctp:0x"));
    assert_eq!(sent.direction, EventDirection::Source);
    assert_eq!(arrived.direction, EventDirection::Dest);
    assert_eq!(arrived.status, TxStatus::Completed);
    assert_eq!(arrived.dest_chain, Some(chain::polygon()));
    assert_eq!(arrived.sender_address, sent.sender_address);
    assert_eq!(arrived.receiver_address, sent.receiver_address);
    assert_eq!(
        arrived.metadata["input_amount"],
        0x1_205e_0580_u64.to_string()
    );
    assert_eq!(arrived.metadata["fee_executed"], 0xa_55c8.to_string());
    assert_eq!(
        arrived.amount.unwrap(),
        (0x1_205e_0580_u64 - 0xa_55c8).to_string()
    );
    assert_eq!(
        arrived.token_address.unwrap(),
        "0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359"
    );
}

/// Anyone can send a message through the same contract with a body that looks
/// like a burn.
#[test]
fn a_message_from_another_sender_is_not_a_mint() {
    let [_, mut mint] = burn_and_mint();
    // The last byte of `sender`, the second word.
    mint.data[63] ^= 1;
    assert!(Cctp.parse_event(&mint).is_none());
}

/// Every length from empty to one byte short of a whole burn message.
#[test]
fn a_short_message_body_is_ignored() {
    let [_, mint] = burn_and_mint();
    // `messageBody`'s length is the fourth word.
    for len in 0..228u32 {
        let mut short = mint.clone();
        short.data[124..128].copy_from_slice(&len.to_be_bytes());
        assert!(Cctp.parse_event(&short).is_none(), "{len} bytes");
    }
}

#[test]
fn every_indexed_chain_has_a_domain() {
    for (chain, domain) in [
        (chain::ethereum(), 0),
        (chain::avalanche(), 1),
        (chain::optimism(), 2),
        (chain::arbitrum(), 3),
        (chain::base(), 6),
        (chain::polygon(), 7),
        (chain::bsc(), 17),
        (chain::hyperevm(), 19),
        (chain::robinhood(), 35),
    ] {
        assert_eq!(cctp_chain_to_domain(&chain), Some(domain));
    }
}

/// The key covers the terms both sides log, so two different burns must differ
/// and the same terms from another chain must too.
#[test]
fn correlation_id_covers_the_terms_of_the_burn() {
    let id = |log: &RawLog| Cctp.parse_event(log).unwrap().correlation_id;

    let first = evm_burn();
    let mut other_amount = evm_burn();
    other_amount.data[31] ^= 1;
    let mut other_chain = evm_burn();
    other_chain.chain_id = chain::arbitrum();

    assert_eq!(id(&first), id(&evm_burn()), "must be deterministic");
    assert_ne!(id(&first), id(&other_amount));
    assert_ne!(id(&first), id(&other_chain));
    assert_ne!(id(&first), id(&with_domain(evm_burn(), 6)));
}
