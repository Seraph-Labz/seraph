use super::*;

#[test]
fn oversized_chain_id_is_unknown_rather_than_a_panic() {
    assert_eq!(chain_from_evm_id(U256::MAX), None);
    assert_eq!(
        chain_from_evm_id(U256::from(u64::MAX) + U256::from(1)),
        None
    );
    // Must not wrap around to a chain we know.
    assert_eq!(
        chain_from_evm_id((U256::from(1) << 64) + U256::from(1)),
        None
    );
}

#[test]
fn padded_account_is_an_evm_address() {
    let addr = Address::repeat_byte(0xAB);
    assert_eq!(account_from_bytes32(addr.into_word()), addr.to_string());
}

#[test]
fn full_width_account_is_not_truncated() {
    let raw = B256::repeat_byte(0xCD);
    assert_eq!(account_from_bytes32(raw), format!("0x{}", "cd".repeat(32)));
}

#[test]
fn indexed_chains_convert_both_ways() {
    for (id, name) in EVM_CHAINS {
        let chain = chain_from_evm_id(U256::from(id)).unwrap();
        assert_eq!(chain.0, name);
        assert_eq!(evm_id_from_chain(&chain), Some(U256::from(id)));
    }
    assert_eq!(evm_id_from_chain(&chain::solana()), None);
}
