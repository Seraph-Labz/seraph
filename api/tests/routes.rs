//! End-to-end tests of the HTTP routes.
//!
//! Those that need a real Postgres are `#[ignore]`d. Run them with
//! `make test-db`.
use alloy_primitives::Address;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use chrono::{DateTime, TimeDelta, Utc};
use seraph_shared::db::{self, CrossChainEventRow};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn setup() -> PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set for these tests");
    let pool = db::connect(&url).await.expect("failed to connect");
    db::run_migrations(&pool)
        .await
        .expect("failed to run migrations");
    pool
}

async fn get(pool: &PgPool, uri: &str) -> (StatusCode, Value) {
    let request = Request::get(uri).body(Body::empty()).unwrap();
    let response = api::router(pool.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).expect("body is JSON"))
}

/// Unique per call, so tests never see each other's rows.
fn hash() -> String {
    format!("0x{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn wallet() -> String {
    Address::left_padding_from(Uuid::new_v4().as_bytes()).to_string()
}

fn event(secs: i64) -> CrossChainEventRow {
    let now = Utc::now();
    CrossChainEventRow {
        id: Uuid::new_v4(),
        source_tx_hash: hash(),
        source_chain: "ethereum".into(),
        log_index: Some(1),
        block_number: Some(21_000_000),
        block_time: DateTime::from_timestamp(1_700_000_000 + secs, 0),
        direction: "source".into(),
        dest_chain: Some("base".into()),
        sender_address: wallet(),
        receiver_address: Some(wallet()),
        amount: Some("115792089237316195423570985008687907853".into()),
        token_address: None,
        protocol_id: "across".into(),
        correlation_id: Uuid::new_v4().to_string(),
        status: "pending".into(),
        metadata: serde_json::json!({}),
        created_at: now,
        updated_at: now,
    }
}

/// A pool that never connects: enough for requests rejected before any query,
/// and for showing what a dead database looks like from outside.
fn unreachable_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(300))
        .connect_lazy("postgres://nobody:secret@127.0.0.1:1/none")
        .unwrap()
}

#[tokio::test]
async fn bad_requests_are_explained() {
    let pool = unreachable_pool();
    let w = wallet();
    for (uri, status, code) in [
        ("/v1/tx/nope".to_owned(), 400, "invalid_hash"),
        ("/v1/wallet/nope".to_owned(), 400, "invalid_address"),
        (format!("/v1/wallet/{w}?limit=0"), 400, "invalid_limit"),
        (format!("/v1/wallet/{w}?limit=101"), 400, "invalid_limit"),
        (format!("/v1/wallet/{w}?limit=x"), 400, "invalid_limit"),
        (format!("/v1/wallet/{w}?before=x"), 400, "invalid_cursor"),
        ("/v1/route?protocol=hop".to_owned(), 400, "invalid_route"),
        ("/v1/nothing".to_owned(), 404, "route_not_found"),
    ] {
        let (got, body) = get(&pool, &uri).await;
        assert_eq!(got.as_u16(), status, "{uri}");
        assert_eq!(body["error"]["code"], code, "{uri}");
    }
}

#[tokio::test]
async fn a_dead_database_is_reported_without_details() {
    let pool = unreachable_pool();
    let (status, _) = get(&pool, "/health").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let (status, body) = get(&pool, &format!("/v1/tx/{}", hash())).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "internal");
    let text = body.to_string().to_lowercase();
    assert!(!text.contains("pool") && !text.contains("127.0.0.1"));
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn a_transaction_is_found_in_any_case() {
    let pool = setup().await;
    let e = event(0);
    db::insert_event(&pool, &e).await.unwrap();

    let typed = e.source_tx_hash.to_uppercase();
    let (status, body) = get(&pool, &format!("/v1/tx/{typed}")).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hash"], e.source_tx_hash);
    let t = &body["transfers"][0];
    assert_eq!(t["amount_raw"], "115792089237316195423570985008687907853");
    assert_eq!(t["source"]["chain"], "ethereum");
    assert_eq!(t["source"]["time"], "2023-11-14T22:13:20Z");
    assert_eq!(t["dest_chain"], "base");
    assert_eq!(t["destination"], Value::Null);
    assert_eq!(t["delivery_tracked"], false);
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn either_hash_finds_the_whole_crossing() {
    let pool = setup().await;
    let sent = event(0);
    let arrived = CrossChainEventRow {
        source_chain: "base".into(),
        direction: "dest".into(),
        status: "completed".into(),
        correlation_id: sent.correlation_id.clone(),
        ..event(60)
    };
    db::insert_event(&pool, &sent).await.unwrap();
    db::insert_event(&pool, &arrived).await.unwrap();

    for hash in [&sent.source_tx_hash, &arrived.source_tx_hash] {
        let (_, body) = get(&pool, &format!("/v1/tx/{hash}")).await;
        let t = &body["transfers"][0];
        assert_eq!(t["source"]["tx_hash"], sent.source_tx_hash);
        assert_eq!(t["destination"]["tx_hash"], arrived.source_tx_hash);
        assert_eq!(t["status"], "completed");
    }
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn an_unknown_transaction_is_404_and_an_unknown_wallet_is_empty() {
    let pool = setup().await;
    let (status, body) = get(&pool, &format!("/v1/tx/{}", hash())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "tx_not_found");

    let (status, body) = get(&pool, &format!("/v1/wallet/{}", wallet())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["transfers"], serde_json::json!([]));
    assert_eq!(body["next_cursor"], Value::Null);
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn wallet_history_pages_through_everything_once() {
    let pool = setup().await;
    let me = wallet();
    let sent = |secs| CrossChainEventRow {
        sender_address: me.clone(),
        ..event(secs)
    };
    let received = |secs| CrossChainEventRow {
        receiver_address: Some(me.clone()),
        ..event(secs)
    };
    let to_self = CrossChainEventRow {
        receiver_address: Some(me.clone()),
        ..sent(10)
    };
    // Two share a second, so the id has to break the tie across a page break.
    let mut rows = [sent(50), received(40), sent(30), received(30), to_self];
    for row in &rows {
        db::insert_event(&pool, row).await.unwrap();
    }
    rows.sort_by_key(|r| std::cmp::Reverse((r.block_time, r.id)));
    let want: Vec<_> = rows.iter().map(|r| r.source_tx_hash.clone()).collect();

    let mut got = Vec::new();
    let mut before = String::new();
    for _ in 0..want.len() {
        let uri = format!("/v1/wallet/{}?limit=1{before}", me.to_lowercase());
        let (status, body) = get(&pool, &uri).await;
        assert_eq!(status, StatusCode::OK);
        let page = body["transfers"].as_array().unwrap();
        assert_eq!(page.len(), 1);
        got.push(page[0]["source"]["tx_hash"].as_str().unwrap().to_owned());
        match body["next_cursor"].as_str() {
            Some(cursor) => before = format!("&before={cursor}"),
            None => break,
        }
    }
    assert_eq!(got, want);
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn wallet_history_includes_arrivals_whose_source_is_unknown() {
    let pool = setup().await;
    let me = wallet();
    let arrival = |secs| CrossChainEventRow {
        direction: "dest".into(),
        status: "completed".into(),
        receiver_address: Some(me.clone()),
        ..event(secs)
    };
    let from_elsewhere = arrival(20);
    // This one has a source event, so it must be listed once, not twice.
    let known = arrival(10);
    let its_source = CrossChainEventRow {
        receiver_address: Some(me.clone()),
        correlation_id: known.correlation_id.clone(),
        ..event(5)
    };
    for row in [&from_elsewhere, &known, &its_source] {
        db::insert_event(&pool, row).await.unwrap();
    }

    let (_, body) = get(&pool, &format!("/v1/wallet/{me}")).await;
    let transfers = body["transfers"].as_array().unwrap();
    assert_eq!(transfers.len(), 2);
    assert_eq!(transfers[0]["source"], Value::Null);
    assert_eq!(
        transfers[0]["destination"]["tx_hash"],
        from_elsewhere.source_tx_hash
    );
    assert_eq!(transfers[1]["source"]["tx_hash"], its_source.source_tx_hash);
}

/// A transfer sent `ago` seconds ago and, if `took` is given, delivered.
async fn cross(pool: &PgPool, id: &str, ago: i64, took: Option<i64>) -> CrossChainEventRow {
    let now = Utc::now();
    let at = |secs: i64| Some(now - TimeDelta::seconds(secs));
    let sent = CrossChainEventRow {
        correlation_id: format!("{id}{}", hash()),
        block_time: at(ago),
        metadata: serde_json::json!({ "relay_hash": "0x1" }),
        ..event(0)
    };
    db::insert_event(pool, &sent).await.unwrap();
    if let Some(took) = took {
        let arrived = CrossChainEventRow {
            source_chain: "base".into(),
            direction: "dest".into(),
            status: "completed".into(),
            correlation_id: sent.correlation_id.clone(),
            block_time: at(ago - took),
            ..event(0)
        };
        db::insert_event(pool, &arrived).await.unwrap();
    }
    sent
}

/// One test for both routes: they aggregate over the whole table, so separate
/// ones would count each other's rows.
#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn overview_and_route_describe_the_last_day() {
    let pool = setup().await;
    sqlx::query("DELETE FROM cross_chain_events WHERE block_time > NOW() - INTERVAL '2 days'")
        .execute(&pool)
        .await
        .unwrap();

    for took in [10, 20, 90] {
        cross(&pool, "across:", 7_200, Some(took)).await;
    }
    cross(&pool, "across:", 90_000, None).await; // yesterday
    let untracked = cross(&pool, "old:", 50, None).await;
    let moving = cross(&pool, "across:", 40, None).await;
    let done = cross(&pool, "across:", 30, Some(5)).await;

    let (status, body) = get(&pool, "/v1/overview").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["crossings"], 6);
    assert_eq!(body["corridors"][0]["source_chain"], "ethereum");
    assert_eq!(body["corridors"][0]["dest_chain"], "base");
    assert_eq!(body["corridors"][0]["crossings"], 6);

    let protocols = body["protocols"].as_array().unwrap();
    assert_eq!(protocols.len(), 8, "idle protocols are listed too");
    assert_eq!(protocols[0]["protocol"], "across");
    assert_eq!(protocols[0]["crossings"], 6);
    assert_eq!(protocols[0]["median_seconds"], 15.0);
    assert_eq!(protocols[7]["last_seen"], Value::Null);

    let hashes = |list: &str| -> Vec<String> {
        let list = body[list].as_array().unwrap();
        list.iter()
            .map(|t| t["source"]["tx_hash"].as_str().unwrap().to_owned())
            .collect()
    };
    let latest = hashes("latest");
    assert_eq!(
        latest[..3],
        [
            done.source_tx_hash,
            moving.source_tx_hash.clone(),
            untracked.source_tx_hash
        ],
        "each transfer once, newest first"
    );
    assert_eq!(body["latest"][0]["status"], "completed");
    assert_eq!(hashes("in_motion"), [moving.source_tx_hash]);
    assert_eq!(body["in_motion"][0]["status"], "inflight");

    let (_, route) = get(&pool, "/v1/route?protocol=across&from=ethereum&to=base").await;
    assert_eq!(route["median_seconds"], 15.0);
    assert_eq!(route["arrived"], 4);
    assert_eq!(route["sent_last_hour"], 3);
    assert_eq!(route["failed"], 0);

    let (status, route) = get(&pool, "/v1/route?protocol=hop&from=base&to=bsc").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(route["arrived"], 0);
    assert_eq!(route["median_seconds"], Value::Null);
}

#[tokio::test]
#[ignore = "requires a live Postgres"]
async fn only_deposits_past_their_deadline_are_overdue() {
    let pool = setup().await;
    // A chain name of its own keeps other tests' rows out.
    let dest = hash();
    let deposit = |deadline_in: i64| CrossChainEventRow {
        dest_chain: Some(dest.clone()),
        metadata: serde_json::json!({
            "relay_hash": "0x1",
            "fill_deadline": Utc::now().timestamp() + deadline_in,
        }),
        ..event(0)
    };
    let (open, just_closed, overdue, filled) =
        (deposit(600), deposit(-30), deposit(-600), deposit(-600));
    let fill = CrossChainEventRow {
        direction: "dest".into(),
        correlation_id: filled.correlation_id.clone(),
        ..event(60)
    };
    for row in [&open, &just_closed, &overdue, &filled, &fill] {
        db::insert_event(&pool, row).await.unwrap();
    }

    let found = db::get_overdue_deposits(&pool, &dest, 10).await.unwrap();
    assert_eq!(found.iter().map(|e| e.id).collect::<Vec<_>>(), [overdue.id]);

    db::update_event_status(&pool, overdue.id, "failed")
        .await
        .unwrap();
    assert!(
        db::get_overdue_deposits(&pool, &dest, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let (_, body) = get(&pool, &format!("/v1/tx/{}", overdue.source_tx_hash)).await;
    assert_eq!(body["transfers"][0]["status"], "failed");
}
