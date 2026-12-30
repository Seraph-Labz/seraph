//! Loads real mainnet logs, so signature mismatches fail a test instead of
//! silently indexing nothing. Fixtures are unedited `eth_getLogs` output.

use seraph_shared::{RawLog, chain};

/// Parse one Ethereum mainnet log, through the same conversion the runner uses.
pub fn mainnet_log(json: &str) -> RawLog {
    let log = serde_json::from_str(json).expect("fixture is a valid RPC log");
    crate::log::to_raw(&log, chain::ethereum())
}

/// Parse an array of Ethereum mainnet logs.
pub fn mainnet_logs(json: &str) -> Vec<RawLog> {
    let logs: Vec<alloy::rpc::types::Log> =
        serde_json::from_str(json).expect("fixture is a list of RPC logs");
    logs.iter()
        .map(|l| crate::log::to_raw(l, chain::ethereum()))
        .collect()
}
