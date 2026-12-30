//! Integration tests for event identity in cross_chain_events.
//!
//! These need a real Postgres, so they are `#[ignore]`d by default. Run them
//! with `make test-db`.
use chrono::{DateTime, Utc};
use seraph_shared::db::{self, CrossChainEventRow};
use sqlx::PgPool;
use uuid::Uuid;

async fn setup() -> PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set for these tests");
    let pool = db::connect(&url).await.expect("failed to connect");
    db::run_migrations(&pool)
        .await
        .expect("failed to run migrations");
    pool
}

/// An event with a unique tx hash and sender, so tests never see each other's rows.
fn event() -> CrossChainEventRow {
    let now = Utc::now();
    CrossChainEventRow {
        id: Uuid::new_v4(),
        source_tx_hash: format!("test-tx-{}", Uuid::new_v4()),
        source_chain: "ethereum".into(),
        log_index: Some(1),
        block_number: Some(21_000_000),
        block_time: DateTime::from_timestamp(1_700_000_000, 0),
        direction: "source".into(),
        dest_chain: None,
        sender_address: format!("test-sender-{}", Uuid::new_v4()),
        receiver_address: None,
        amount: None,
        token_address: None,
        protocol_id: "stargate".into(),
        correlation_id: "test".into(),
        status: "pending".into(),
        metadata: serde_json::json!({}),
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn two_events_in_one_transaction_are_both_stored() {
    let pool = setup().await;
    let first = event();
    let second = CrossChainEventRow {
        id: Uuid::new_v4(),
        log_index: Some(2),
        ..first.clone()
    };

    // Inserted out of order to show that reads come back in log order.
    db::insert_event(&pool, &second).await.unwrap();
    db::insert_event(&pool, &first).await.unwrap();

    let stored = db::get_events_by_tx_hash(&pool, &first.source_tx_hash)
        .await
        .unwrap();
    let ids: Vec<_> = stored.iter().map(|e| e.id).collect();
    assert_eq!(ids, [first.id, second.id]);
    assert_eq!(stored[0].block_time, first.block_time);
    assert_eq!(stored[0].block_number, first.block_number);
    assert_eq!(stored[0].direction, "source");
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn the_same_log_is_stored_once() {
    let pool = setup().await;
    let first = event();
    let again = CrossChainEventRow {
        id: Uuid::new_v4(),
        ..first.clone()
    };

    db::insert_event(&pool, &first).await.unwrap();
    db::insert_event(&pool, &again).await.unwrap();

    let stored = db::get_events_by_tx_hash(&pool, &first.source_tx_hash)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, first.id);
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn wallet_history_is_ordered_by_block_time() {
    let pool = setup().await;
    let newer = event();
    // Older on chain but indexed later, as happens during a backfill.
    let older = CrossChainEventRow {
        id: Uuid::new_v4(),
        source_tx_hash: format!("test-tx-{}", Uuid::new_v4()),
        block_time: DateTime::from_timestamp(1_600_000_000, 0),
        created_at: newer.created_at + chrono::Duration::hours(1),
        ..newer.clone()
    };

    db::insert_event(&pool, &newer).await.unwrap();
    db::insert_event(&pool, &older).await.unwrap();

    let history = db::get_events_by_sender(&pool, &newer.sender_address, 10, 0)
        .await
        .unwrap();
    let ids: Vec<_> = history.iter().map(|e| e.id).collect();
    assert_eq!(ids, [newer.id, older.id]);
}
