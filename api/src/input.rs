//! Turns what a caller typed into exactly what the indexer stored.

use alloy_primitives::Address;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::error::ApiError;

const BASE58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

fn is_base58(s: &str) -> bool {
    s.chars().all(|c| BASE58.contains(c))
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn strip_0x(s: &str) -> Option<&str> {
    s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))
}

/// EVM hashes are stored lowercase with a 0x prefix. Solana signatures are
/// case-sensitive, so they pass through untouched.
pub fn tx_hash(raw: &str) -> Result<String, ApiError> {
    let raw = raw.trim();
    let hex = strip_0x(raw).unwrap_or(raw);
    if is_hex(hex, 64) {
        return Ok(format!("0x{}", hex.to_ascii_lowercase()));
    }
    if (86..=88).contains(&raw.len()) && is_base58(raw) {
        return Ok(raw.to_owned());
    }
    Err(ApiError::BadRequest {
        code: "invalid_hash",
        message: "A transaction hash is 0x followed by 64 hex characters, or a Solana signature."
            .to_owned(),
    })
}

/// The indexer stores EVM addresses in EIP-55 checksum case, so any casing is
/// accepted and converted. A mis-cased checksum is not rejected: the caller is
/// reading, not sending funds.
pub fn address(raw: &str) -> Result<String, ApiError> {
    let raw = raw.trim();
    if let Some(hex) = strip_0x(raw)
        && is_hex(hex, 40)
        && let Ok(address) = hex.parse::<Address>()
    {
        return Ok(address.to_string());
    }
    if (32..=44).contains(&raw.len()) && is_base58(raw) {
        return Ok(raw.to_owned());
    }
    Err(ApiError::BadRequest {
        code: "invalid_address",
        message: "A wallet address is 0x followed by 40 hex characters, or a Solana address."
            .to_owned(),
    })
}

/// Position in a wallet's history: the last row the caller has seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub time: DateTime<Utc>,
    pub id: Uuid,
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Microseconds, which is all Postgres keeps.
        write!(f, "{}_{}", self.time.timestamp_micros(), self.id)
    }
}

impl std::str::FromStr for Cursor {
    type Err = ApiError;

    fn from_str(s: &str) -> Result<Self, ApiError> {
        s.split_once('_')
            .and_then(|(time, id)| {
                Some(Self {
                    time: DateTime::from_timestamp_micros(time.parse().ok()?)?,
                    id: id.parse().ok()?,
                })
            })
            .ok_or_else(|| ApiError::BadRequest {
                code: "invalid_cursor",
                message: "Pass `before` exactly as `next_cursor` returned it.".to_owned(),
            })
    }
}

#[cfg(test)]
#[path = "tests/input.rs"]
mod tests;
