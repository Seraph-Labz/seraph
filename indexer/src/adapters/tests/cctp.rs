use super::*;
use seraph_shared::types::chain;

use crate::adapters::test_support::mainnet_log;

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

/// V2 burns carry no nonce, so the key must come from the log itself and still
/// tell apart two burns in one transaction and equal logs on two chains.
#[test]
fn correlation_id_is_unique_per_log() {
    let id = |log: &RawLog| Cctp.parse_event(log).unwrap().correlation_id;

    let first = evm_burn();
    let mut same_tx = evm_burn();
    same_tx.log_index = Some(0x3f);
    let mut other_chain = evm_burn();
    other_chain.chain_id = chain::arbitrum();

    assert_eq!(id(&first), id(&evm_burn()), "must be deterministic");
    assert_ne!(id(&first), id(&same_tx));
    assert_ne!(id(&first), id(&other_chain));
}
