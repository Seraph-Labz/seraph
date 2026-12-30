use super::*;

const SOLANA_SIG: &str =
    "5VERv8NMvzbJMEkV8xnrLkEaWRtSz9CosKDYjCJjBRnbJLgp8uirBgmQpjKhoR4tjF3ZpRzrFmBV6UjKdiSZkQUW";

fn code<T: std::fmt::Debug>(r: Result<T, ApiError>) -> &'static str {
    match r.unwrap_err() {
        ApiError::BadRequest { code, .. } => code,
        other => panic!("expected a bad request, got {other:?}"),
    }
}

#[test]
fn evm_hash_is_normalised_to_stored_form() {
    let stored = format!("0x{}", "ab".repeat(32));
    for typed in [
        stored.clone(),
        "AB".repeat(32),
        format!("0X{}", "Ab".repeat(32)),
        format!("  {stored}\n"),
    ] {
        assert_eq!(tx_hash(&typed).unwrap(), stored);
    }
}

#[test]
fn solana_signature_keeps_its_case() {
    assert_eq!(tx_hash(SOLANA_SIG).unwrap(), SOLANA_SIG);
}

#[test]
fn malformed_hashes_are_rejected() {
    for bad in ["", "0x", "hello", &"zz".repeat(32), &"ab".repeat(20), "é"] {
        assert_eq!(code(tx_hash(bad)), "invalid_hash", "{bad}");
    }
}

#[test]
fn evm_address_is_checksummed_from_any_case() {
    // Reference vector from EIP-55.
    let stored = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";
    assert_eq!(address(&stored.to_lowercase()).unwrap(), stored);
    assert_eq!(address(&stored.to_uppercase()).unwrap(), stored);
    assert_eq!(address(stored).unwrap(), stored);
}

#[test]
fn malformed_addresses_are_rejected() {
    // `0`, `O`, `I` and `l` are not in the base58 alphabet.
    for bad in [
        "",
        "0x1234",
        "vitalik.eth",
        &"O".repeat(40),
        &"0".repeat(40),
    ] {
        assert_eq!(code(address(bad)), "invalid_address", "{bad}");
    }
}

#[test]
fn cursor_round_trips() {
    let cursor = Cursor {
        time: DateTime::from_timestamp_micros(1_700_000_000_123_456).unwrap(),
        id: Uuid::from_u128(7),
    };
    assert_eq!(cursor.to_string().parse::<Cursor>().unwrap(), cursor);
}

#[test]
fn malformed_cursors_are_rejected() {
    for bad in ["", "_", "123", "abc_def", "9223372036854775807_x"] {
        assert_eq!(code(bad.parse::<Cursor>()), "invalid_cursor", "{bad}");
    }
}
