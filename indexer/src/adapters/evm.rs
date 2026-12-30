//! Conversions shared by adapters whose events carry raw EVM values.

use alloy::primitives::{Address, B256, U256};

use seraph_shared::{ChainId, types::chain};

/// Every EVM chain we index, with its EIP-155 chain ID.
const EVM_CHAINS: [(u64, &str); 9] = [
    (1, chain::ETHEREUM),
    (42161, chain::ARBITRUM),
    (10, chain::OPTIMISM),
    (8453, chain::BASE),
    (137, chain::POLYGON),
    (56, chain::BSC),
    (43114, chain::AVALANCHE),
    (999, chain::HYPEREVM),
    (4663, chain::ROBINHOOD),
];

/// Raw EVM chain ID → internal ChainId, or `None` for chains we do not index.
///
/// The value is chosen by whoever sent the transaction and can be any uint256,
/// so it must be converted fallibly: `U256::to` panics on overflow, which would
/// take the whole chain's indexing task down.
pub fn chain_from_evm_id(chain_id: U256) -> Option<ChainId> {
    let id = u64::try_from(chain_id).ok()?;
    EVM_CHAINS
        .iter()
        .find(|(evm_id, _)| *evm_id == id)
        .map(|(_, name)| ChainId::new(*name))
}

/// Internal ChainId → raw EVM chain ID. `None` for non-EVM chains.
pub fn evm_id_from_chain(chain_id: &ChainId) -> Option<U256> {
    EVM_CHAINS
        .iter()
        .find(|(_, name)| *name == chain_id.0)
        .map(|(evm_id, _)| U256::from(*evm_id))
}

/// Render a cross-VM `bytes32` account.
///
/// EVM addresses are left-padded with 12 zero bytes and come back checksummed.
/// Anything else (e.g. a Solana account) uses all 32 bytes, so it is kept whole
/// as hex rather than truncated into an address that does not exist.
pub fn account_from_bytes32(raw: B256) -> String {
    if raw[..12].iter().all(|b| *b == 0) {
        Address::from_word(raw).to_string()
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
#[path = "tests/evm.rs"]
mod tests;
