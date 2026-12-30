use std::{collections::HashSet, time::Duration};

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use chrono::{DateTime, TimeDelta, Utc};
use seraph_shared::db::{self, Corridor, CrossChainEventRow, ProtocolActivity, RouteActivity};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::timeout;
use tracing::error;

use crate::{
    error::ApiError,
    input::{self, Cursor},
    transfer::{Now, Transfer, assemble},
};

const DEFAULT_PAGE: i64 = 25;
const MAX_PAGE: i64 = 100;

/// Ceiling on events pulled in through shared correlation ids.
const MAX_RELATED: i64 = 1_000;

const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

type ApiResult<T> = Result<Json<T>, ApiError>;

#[derive(Debug, Serialize)]
pub struct TransactionResponse {
    pub hash: String,
    /// Usually one. A transaction that calls several bridges has several.
    pub transfers: Vec<Transfer>,
}

#[derive(Debug, Serialize)]
pub struct WalletResponse {
    pub address: String,
    pub transfers: Vec<Transfer>,
    /// Pass as `before` for the next page. Null on the last one.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Page {
    limit: Option<i64>,
    before: Option<String>,
}

/// 200 when the database answers, 503 when it does not.
pub async fn health(State(pool): State<PgPool>) -> (StatusCode, Json<Value>) {
    // Without a deadline this waits out the pool's 30s acquire timeout, by which
    // time whoever is probing has given up.
    let probe = timeout(HEALTH_TIMEOUT, sqlx::query("SELECT 1").execute(&pool)).await;
    let reason = match probe {
        Ok(Ok(_)) => return (StatusCode::OK, Json(json!({ "status": "ok" }))),
        Ok(Err(e)) => e.to_string(),
        Err(_) => "timed out".to_owned(),
    };
    error!(reason, "health check failed");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "status": "unavailable" })),
    )
}

/// Accepts the hash of either side of a crossing.
pub async fn transaction(
    State(pool): State<PgPool>,
    Path(hash): Path<String>,
) -> ApiResult<TransactionResponse> {
    let hash = input::tx_hash(&hash)?;
    let own = db::get_events_by_tx_hash(&pool, &hash).await?;
    if own.is_empty() {
        return Err(ApiError::NotFound {
            code: "tx_not_found",
            message: "Transaction not found. It may be too recent, or from a bridge Seraph does not monitor.",
        });
    }
    Ok(Json(TransactionResponse {
        hash,
        transfers: complete(&pool, &own).await?,
    }))
}

/// Transfers a wallet sent or received, newest first. A wallet Seraph has never
/// seen is an empty list, not an error.
pub async fn wallet(
    State(pool): State<PgPool>,
    Path(address): Path<String>,
    page: Result<Query<Page>, QueryRejection>,
) -> ApiResult<WalletResponse> {
    let address = input::address(&address)?;
    let Query(page) = page.map_err(|_| invalid_limit())?;
    let limit = page.limit.unwrap_or(DEFAULT_PAGE);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(invalid_limit());
    }
    let before = page
        .before
        .map(|raw| raw.parse::<Cursor>())
        .transpose()?
        .map(|c| (c.time, c.id));

    // One extra row reveals whether another page exists.
    let mut own = db::get_wallet_events(&pool, &address, before, limit + 1).await?;
    let more = own.len() as i64 > limit;
    own.truncate(limit as usize);
    let next_cursor = own.last().filter(|_| more).and_then(|e| {
        Some(
            Cursor {
                time: e.block_time?,
                id: e.id,
            }
            .to_string(),
        )
    });

    Ok(Json(WalletResponse {
        address,
        transfers: complete(&pool, &own).await?,
        next_cursor,
    }))
}

/// The last 24 hours across everything Seraph indexes.
#[derive(Debug, Serialize)]
pub struct OverviewResponse {
    pub since: DateTime<Utc>,
    pub crossings: i64,
    pub corridors: Vec<Corridor>,
    pub protocols: Vec<ProtocolActivity>,
    /// Newest first.
    pub latest: Vec<Transfer>,
    /// The newest transfers that have not arrived, whatever their age today.
    pub in_motion: Vec<Transfer>,
}

const LATEST: usize = 8;
const IN_MOTION: usize = 20;

pub async fn overview(State(pool): State<PgPool>) -> ApiResult<OverviewResponse> {
    let since = Utc::now() - TimeDelta::days(1);
    // Both sides of a transfer may be among the newest events, so read enough to
    // fill the list after they are joined.
    let (crossings, corridors, protocols, newest, undelivered) = tokio::try_join!(
        db::count_crossings(&pool, since),
        db::get_corridors(&pool, since),
        db::get_protocol_activity(&pool, since),
        db::get_latest_events(&pool, 4 * LATEST as i64),
        db::get_undelivered_events(&pool, since, 2 * IN_MOTION as i64),
    )?;

    let mut listed = HashSet::new();
    let mut latest = complete(&pool, &newest).await?;
    latest.retain(|t| {
        let first = t.source.as_ref().or(t.destination.as_ref());
        listed.insert(first.map(|leg| (leg.tx_hash.clone(), t.correlation_id.clone())))
    });
    latest.truncate(LATEST);

    let mut in_motion = complete(&pool, &undelivered).await?;
    in_motion.retain(|t| t.delivery_tracked);
    in_motion.truncate(IN_MOTION);

    Ok(Json(OverviewResponse {
        since,
        crossings,
        corridors,
        protocols,
        latest,
        in_motion,
    }))
}

#[derive(Debug, Deserialize)]
pub struct Route {
    protocol: String,
    from: String,
    to: String,
}

/// How a protocol has performed between two chains over the last 24 hours. A
/// route nobody has used is zeros, not an error.
pub async fn route(
    State(pool): State<PgPool>,
    route: Result<Query<Route>, QueryRejection>,
) -> ApiResult<RouteActivity> {
    let Query(r) = route.map_err(|_| ApiError::BadRequest {
        code: "invalid_route",
        message: "`protocol`, `from` and `to` are required.".to_owned(),
    })?;
    let since = Utc::now() - TimeDelta::days(1);
    Ok(Json(
        db::get_route_activity(&pool, &r.protocol, &r.from, &r.to, since).await?,
    ))
}

pub async fn unknown_route() -> ApiError {
    ApiError::NotFound {
        code: "route_not_found",
        message: "This route does not exist.",
    }
}

fn invalid_limit() -> ApiError {
    ApiError::BadRequest {
        code: "invalid_limit",
        message: format!("`limit` must be a number from 1 to {MAX_PAGE}."),
    }
}

/// Join events to the other side of their transfers.
async fn complete(pool: &PgPool, own: &[CrossChainEventRow]) -> Result<Vec<Transfer>, ApiError> {
    if own.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids: Vec<String> = own.iter().map(|e| e.correlation_id.clone()).collect();
    ids.sort_unstable();
    ids.dedup();
    let (related, tips) = tokio::try_join!(
        db::get_events_by_correlation_ids(pool, &ids, MAX_RELATED),
        db::get_chain_tips(pool),
    )?;
    let now = Now {
        time: Utc::now(),
        tips: tips.into_iter().collect(),
    };
    Ok(assemble(own, &related, &now))
}
