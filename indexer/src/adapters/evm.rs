//! Conversions shared by adapters whose events carry raw EVM values.

use alloy::primitives::{Address, B256, U256};

use seraph_shared::{ChainId, types::chain};

/// Raw EVM chain ID → internal ChainId, or `None` for chains we do not index.
///
/// The value is chosen by whoever sent the transaction and can be any uint256,
/// so it must be converted fallibly: `U256::to` panics on overflow, which would
/// take the whole chain's indexing task down.
pub fn chain_from_evm_id(chain_id: U256) -> Option<ChainId> {
    match u64::try_from(chain_id).ok()? {
        1 => Some(chain::ethereum()),
        42161 => Some(chain::arbitrum()),
        10 => Some(chain::optimism()),
        8453 => Some(chain::base()),
        137 => Some(chain::polygon()),
        56 => Some(chain::bsc()),
        43114 => Some(chain::avalanche()),
        _ => None,
    }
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
