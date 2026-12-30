use super::*;
use uuid::Uuid;

fn event(tx: &str, chain: &str, direction: &str) -> CrossChainEventRow {
    let time = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    CrossChainEventRow {
        id: Uuid::new_v4(),
        source_tx_hash: tx.into(),
        source_chain: chain.into(),
        log_index: Some(1),
        block_number: Some(100),
        block_time: Some(time),
        direction: direction.into(),
        dest_chain: None,
        sender_address: "sender".into(),
        receiver_address: None,
        amount: None,
        token_address: None,
        protocol_id: "layerzero-v2".into(),
        correlation_id: "guid".into(),
        status: "pending".into(),
        metadata: serde_json::json!({}),
        created_at: time,
        updated_at: time,
    }
}

/// Ten seconds after every test event, with the chain two blocks on.
fn now() -> Now {
    Now {
        time: DateTime::from_timestamp(1_700_000_010, 0).unwrap(),
        tips: HashMap::from([("ethereum".to_owned(), 102)]),
    }
}

#[test]
fn a_stargate_send_and_its_packet_are_one_transfer() {
    let packet = CrossChainEventRow {
        sender_address: "oapp".into(),
        dest_chain: Some("base".into()),
        ..event("0xa", "ethereum", "source")
    };
    let send = CrossChainEventRow {
        id: Uuid::new_v4(),
        log_index: Some(2),
        protocol_id: "stargate".into(),
        sender_address: "user".into(),
        amount: Some("5000000".into()),
        ..packet.clone()
    };
    let own = [packet, send];

    let transfers = assemble(&own, &own, &now());

    assert_eq!(transfers.len(), 1);
    let t = &transfers[0];
    assert_eq!(t.protocol, "stargate");
    assert_eq!(t.sender, "user");
    assert_eq!(t.received_raw, None);
    assert_eq!(t.amount_raw.as_deref(), Some("5000000"));
    assert_eq!(t.dest_chain.as_deref(), Some("base"));
    assert_eq!(t.events.len(), 2, "related rows must not be counted twice");
    assert_eq!(t.status, "pending");
    assert_eq!(t.destination, None);
    assert!(!t.delivery_tracked);
}

#[test]
fn an_arrival_completes_the_transfer_from_either_side() {
    let sent = event("0xa", "ethereum", "source");
    let arrived = CrossChainEventRow {
        status: "completed".into(),
        amount: Some("99".into()),
        token_address: Some("0xdest".into()),
        ..event("0xb", "base", "dest")
    };
    let all = [sent.clone(), arrived.clone()];

    let from_source = assemble(&[sent], &all, &now());
    let from_dest = assemble(&[arrived], &all, &now());

    assert_eq!(from_source, from_dest);
    let t = &from_source[0];
    assert_eq!(t.status, "completed");
    assert_eq!(t.source.as_ref().unwrap().tx_hash, "0xa");
    assert_eq!(t.destination.as_ref().unwrap().tx_hash, "0xb");
    assert_eq!(t.dest_chain.as_deref(), Some("base"));
    assert_eq!(t.amount_raw, None, "the source event did not say");
    assert_eq!(t.received_raw.as_deref(), Some("99"));
    assert_eq!(t.received_token_address.as_deref(), Some("0xdest"));
}

#[test]
fn an_arrival_without_a_known_source_is_still_reported() {
    let arrived = event("0xb", "base", "dest");
    let t = &assemble(std::slice::from_ref(&arrived), &[], &now())[0];
    assert_eq!(t.source, None);
    assert_eq!(t.sender, "sender");
    assert_eq!(t.destination.as_ref().unwrap().tx_hash, "0xb");
}

#[test]
fn a_shared_correlation_id_never_mixes_two_transactions() {
    let mine = event("0xa", "ethereum", "source");
    let stranger = event("0xc", "ethereum", "source");
    let arrived = CrossChainEventRow {
        status: "completed".into(),
        ..event("0xb", "base", "dest")
    };
    let all = [mine.clone(), stranger.clone(), arrived];

    let t = &assemble(std::slice::from_ref(&mine), &all, &now())[0];
    assert_eq!(t.events.len(), 1);
    assert_eq!(t.status, "pending", "the arrival may be the stranger's");

    // A wallet that sent both keeps both.
    let both = assemble(&[mine, stranger], &all, &now());
    assert_eq!(both.len(), 2);
}

#[test]
fn one_transaction_can_hold_several_transfers() {
    let first = event("0xa", "ethereum", "source");
    let second = CrossChainEventRow {
        id: Uuid::new_v4(),
        log_index: Some(9),
        correlation_id: "other".into(),
        ..first.clone()
    };
    assert_eq!(assemble(&[first, second], &[], &now()).len(), 2);
}

#[test]
fn failure_outranks_completion() {
    let done = CrossChainEventRow {
        status: "completed".into(),
        ..event("0xa", "ethereum", "source")
    };
    let failed = CrossChainEventRow {
        status: "failed".into(),
        ..event("0xb", "base", "dest")
    };
    let t = &assemble(std::slice::from_ref(&done), &[failed], &now())[0];
    assert_eq!(t.status, "failed");
}

#[test]
fn legacy_log_index_is_reported_as_unknown() {
    let legacy = CrossChainEventRow {
        log_index: Some(-1),
        ..event("0xa", "ethereum", "source")
    };
    let t = &assemble(&[legacy], &[], &now())[0];
    assert_eq!(t.events[0].log_index, None);
}

#[test]
fn only_transfers_whose_arrival_is_indexed_are_tracked() {
    let across = |correlation_id: &str, dest: Option<&str>| CrossChainEventRow {
        protocol_id: "across".into(),
        correlation_id: correlation_id.into(),
        dest_chain: dest.map(Into::into),
        metadata: serde_json::json!({ "relay_hash": "0x1" }),
        ..event("0xa", "ethereum", "source")
    };
    let tracked = |e| assemble(&[e], &[], &now())[0].delivery_tracked;

    assert!(tracked(across("across:0xab", Some("base"))));
    assert!(!tracked(across("across:0xab", None)), "unindexed chain");
    assert!(!tracked(across("across:0xab", Some("solana"))));
    assert!(!tracked(across("across:ethereum:7", Some("base"))));
    assert!(!tracked(event("0xa", "ethereum", "source")));
}

fn burn(chain: &str, threshold: u32) -> CrossChainEventRow {
    CrossChainEventRow {
        protocol_id: "cctp".into(),
        correlation_id: "cctp:0xab".into(),
        dest_chain: Some("base".into()),
        metadata: serde_json::json!({ "min_finality_threshold": threshold }),
        ..event("0xa", chain, "source")
    }
}

#[test]
fn a_burn_is_pending_until_its_block_is_final_then_in_flight() {
    let at = |secs: i64, tip: i64| {
        let now = Now {
            time: DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap(),
            tips: HashMap::from([("ethereum".to_owned(), tip)]),
        };
        let t = assemble(&[burn("ethereum", 2000)], &[], &now).remove(0);
        (t.status, t.finality.map(|f| (f.confirmations, f.required)))
    };
    let waiting = |have| ("pending".to_owned(), Some((Some(have), Some(65))));
    let left = ("inflight".to_owned(), None);

    assert_eq!(at(10, 99), waiting(0), "the sweep may trail live logs");
    assert_eq!(at(500, 141), waiting(41));
    assert_eq!(at(790, 165), left);
    assert_eq!(at(19 * 60, 141), left, "a stalled indexer must not hold it");
}

#[test]
fn each_chain_waits_as_long_as_the_bridge_does_there() {
    let status = |chain, threshold| assemble(&[burn(chain, threshold)], &[], &now())[0].clone();

    assert_eq!(status("ethereum", 1000).status, "inflight", "two blocks");
    assert_eq!(status("polygon", 2000).status, "inflight", "eight seconds");
    let rollup = status("arbitrum", 2000);
    assert_eq!(rollup.status, "pending");
    assert_eq!(rollup.finality.unwrap().required, None);
}

#[test]
fn an_undelivered_across_deposit_is_in_flight_at_once() {
    let deposit = CrossChainEventRow {
        protocol_id: "across".into(),
        correlation_id: "across:0xab".into(),
        dest_chain: Some("base".into()),
        metadata: serde_json::json!({ "relay_hash": "0x1" }),
        ..event("0xa", "ethereum", "source")
    };
    let t = &assemble(&[deposit], &[], &now())[0];
    assert_eq!((t.status.as_str(), &t.finality), ("inflight", &None));
}

/// Two identical burns: one may have arrived, and nothing says which.
#[test]
fn an_ambiguous_burn_is_not_called_in_flight() {
    let mine = burn("polygon", 2000);
    let twin = CrossChainEventRow {
        source_tx_hash: "0xc".into(),
        ..burn("polygon", 2000)
    };
    let arrived = CrossChainEventRow {
        status: "completed".into(),
        ..CrossChainEventRow {
            source_tx_hash: "0xb".into(),
            source_chain: "base".into(),
            direction: "dest".into(),
            ..burn("base", 2000)
        }
    };
    let t = &assemble(&[mine], &[twin, arrived], &now())[0];
    assert_eq!(t.status, "pending");
    assert!(!t.delivery_tracked);
}

#[test]
fn an_arrival_states_what_was_sent_when_the_source_is_unknown() {
    let arrived = CrossChainEventRow {
        amount: Some("99".into()),
        token_address: Some("0xdest".into()),
        metadata: serde_json::json!({ "input_amount": "100", "input_token": "0xsent" }),
        ..event("0xb", "base", "dest")
    };
    let t = &assemble(&[arrived], &[], &now())[0];
    assert_eq!(t.amount_raw.as_deref(), Some("100"));
    assert_eq!(t.token_address.as_deref(), Some("0xsent"));
    assert_eq!(t.received_raw.as_deref(), Some("99"));

    let silent = &assemble(&[event("0xb", "base", "dest")], &[], &now())[0];
    assert_eq!(silent.amount_raw, None);
}

/// The chain itself said so, though no arrival was indexed.
#[test]
fn a_settled_deposit_keeps_the_state_the_chain_gave_it() {
    for state in ["failed", "completed"] {
        let deposit = CrossChainEventRow {
            protocol_id: "across".into(),
            correlation_id: "across:0xab".into(),
            dest_chain: Some("base".into()),
            status: state.into(),
            ..event("0xa", "ethereum", "source")
        };
        let t = &assemble(&[deposit], &[], &now())[0];
        assert_eq!(t.status, state);
        assert_eq!(t.destination, None);
    }
}
