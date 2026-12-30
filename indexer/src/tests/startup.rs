use super::{
    DEFAULT_CHUNK_SIZE, DEFAULT_RECONCILE_INTERVAL_SECS, MIN_RECONCILE_INTERVAL_SECS,
    parse_chunk_size, parse_reconcile_interval,
};
use std::time::Duration;

#[test]
fn unset_uses_the_default() {
    assert_eq!(
        parse_reconcile_interval(None),
        Duration::from_secs(DEFAULT_RECONCILE_INTERVAL_SECS)
    );
}

#[test]
fn a_valid_value_is_used_as_given() {
    assert_eq!(
        parse_reconcile_interval(Some("120")),
        Duration::from_secs(120)
    );
}

#[test]
fn garbage_falls_back_to_the_default() {
    assert_eq!(
        parse_reconcile_interval(Some("soon")),
        Duration::from_secs(DEFAULT_RECONCILE_INTERVAL_SECS)
    );
}

#[test]
fn zero_is_clamped_to_the_floor() {
    // tokio::time::interval panics on a zero period, so this must never be zero.
    assert_eq!(
        parse_reconcile_interval(Some("0")),
        Duration::from_secs(MIN_RECONCILE_INTERVAL_SECS)
    );
    assert!(!parse_reconcile_interval(Some("0")).is_zero());
}

#[test]
fn chunk_size_uses_a_valid_value_and_otherwise_the_default() {
    assert_eq!(parse_chunk_size(Some("2000")), 2_000);
    assert_eq!(parse_chunk_size(None), DEFAULT_CHUNK_SIZE);
    assert_eq!(parse_chunk_size(Some("")), DEFAULT_CHUNK_SIZE);
    assert_eq!(parse_chunk_size(Some("lots")), DEFAULT_CHUNK_SIZE);
}

#[test]
fn zero_chunk_size_is_clamped_so_a_sweep_always_advances() {
    assert_eq!(parse_chunk_size(Some("0")), 1);
}
