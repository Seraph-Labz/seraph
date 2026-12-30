pub mod models;

pub use models::{CrossChainEventRow, ProtocolAdapterRow, StitchedTransactionRow};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

use crate::{
    chain,
    error::{Result, SeraphError},
};

// ── Pool ──────────────────────────────────────────────────────────────────────

pub async fn connect(database_url: &str) -> Result<PgPool> {
    PgPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await
        .map_err(SeraphError::Database)
}

/// Run all pending migrations from `shared/migrations/`.
pub async fn run_migrations(pool: &PgPool) -> Result<()> {
    sqlx::migrate!()
        .run(pool)
        .await
        .map_err(SeraphError::Migration)
}

// ── cross_chain_events ────────────────────────────────────────────────────────

/// Insert a new event.  Silently skips a log that is already stored, so the live
/// subscription and the reconcile sweep can safely overlap.
pub async fn insert_event(pool: &PgPool, row: &CrossChainEventRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO cross_chain_events (
            id, source_tx_hash, source_chain, dest_chain, sender_address,
            receiver_address, amount, token_address, protocol_id,
            correlation_id, status, metadata, created_at, updated_at,
            log_index, block_number, block_time, direction
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)
        ON CONFLICT (source_chain, source_tx_hash, log_index) DO NOTHING",
    )
    .bind(row.id)
    .bind(&row.source_tx_hash)
    .bind(&row.source_chain)
    .bind(&row.dest_chain)
    .bind(&row.sender_address)
    .bind(&row.receiver_address)
    .bind(&row.amount)
    .bind(&row.token_address)
    .bind(&row.protocol_id)
    .bind(&row.correlation_id)
    .bind(&row.status)
    .bind(&row.metadata)
    .bind(row.created_at)
    .bind(row.updated_at)
    .bind(row.log_index)
    .bind(row.block_number)
    .bind(row.block_time)
    .bind(&row.direction)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(SeraphError::Database)
}

/// All events emitted by a transaction, in log order.
pub async fn get_events_by_tx_hash(
    pool: &PgPool,
    tx_hash: &str,
) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM cross_chain_events
         WHERE source_tx_hash = $1
         ORDER BY log_index ASC",
    )
    .bind(tx_hash)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

pub async fn get_events_by_correlation_id(
    pool: &PgPool,
    correlation_id: &str,
) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM cross_chain_events
         WHERE correlation_id = $1
         ORDER BY block_time ASC",
    )
    .bind(correlation_id)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

pub async fn get_events_by_sender(
    pool: &PgPool,
    address: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM cross_chain_events
         WHERE sender_address = $1
         ORDER BY block_time DESC
         LIMIT $2 OFFSET $3",
    )
    .bind(address)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

/// Every event sharing any of the given correlation ids, oldest first.
///
/// Capped at `limit`: an Axelar correlation id is a payload hash, so a popular
/// payload can match any number of unrelated transactions.
pub async fn get_events_by_correlation_ids(
    pool: &PgPool,
    correlation_ids: &[String],
    limit: i64,
) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM cross_chain_events
         WHERE correlation_id = ANY($1)
         ORDER BY block_time ASC, id ASC
         LIMIT $2",
    )
    .bind(correlation_ids)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

/// One event per transfer a wallet sent or received, newest first: the source
/// event, or the arrival when no source event is stored (the transfer came from
/// a chain we do not index, or left before we began).
///
/// `before` is the `(block_time, id)` of the last row already seen. Keyset
/// rather than OFFSET, so new events arriving between two pages neither repeat
/// nor hide a row.
pub async fn get_wallet_events(
    pool: &PgPool,
    address: &str,
    before: Option<(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> Result<Vec<CrossChainEventRow>> {
    let (before_time, before_id) = before.unzip();

    // Separate branches instead of an OR so that each one walks its own index.
    // The second skips self-transfers, which the first already returned.
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM (
            (SELECT * FROM cross_chain_events
             WHERE sender_address = $1
               AND direction = 'source'
               AND ($2::timestamptz IS NULL OR (block_time, id) < ($2, $3::uuid))
             ORDER BY block_time DESC, id DESC
             LIMIT $4)
            UNION ALL
            (SELECT * FROM cross_chain_events
             WHERE receiver_address = $1
               AND sender_address <> $1
               AND direction = 'source'
               AND ($2::timestamptz IS NULL OR (block_time, id) < ($2, $3::uuid))
             ORDER BY block_time DESC, id DESC
             LIMIT $4)
            UNION ALL
            (SELECT * FROM cross_chain_events d
             WHERE receiver_address = $1
               AND direction = 'dest'
               AND NOT EXISTS (
                   SELECT 1 FROM cross_chain_events s
                   WHERE s.correlation_id = d.correlation_id AND s.direction = 'source')
               AND ($2::timestamptz IS NULL OR (block_time, id) < ($2, $3::uuid))
             ORDER BY block_time DESC, id DESC
             LIMIT $4)
         ) e
         ORDER BY block_time DESC, id DESC
         LIMIT $4",
    )
    .bind(address)
    .bind(before_time)
    .bind(before_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

/// Correlation ids whose arrival the indexer can recognise, by prefix.
pub const TRACKED_PREFIXES: [&str; 2] = ["across:0x", "cctp:0x"];

/// Chains whose arrivals the indexer sees, for those protocols.
pub const TRACKED_CHAINS: [&str; 9] = [
    chain::ETHEREUM,
    chain::ARBITRUM,
    chain::OPTIMISM,
    chain::BASE,
    chain::POLYGON,
    chain::BSC,
    chain::AVALANCHE,
    chain::HYPEREVM,
    chain::ROBINHOOD,
];

/// The newest events that name an amount and a route, one per side of a transfer.
pub async fn get_latest_events(pool: &PgPool, limit: i64) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM cross_chain_events
         WHERE amount IS NOT NULL AND dest_chain IS NOT NULL
         ORDER BY block_time DESC, id DESC
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

/// The newest transfers since `since` that should arrive on a chain we index and
/// have not.
pub async fn get_undelivered_events(
    pool: &PgPool,
    since: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM cross_chain_events s
         WHERE direction = 'source'
           AND block_time >= $1
           AND EXISTS (SELECT 1 FROM UNNEST($2::text[]) p WHERE starts_with(correlation_id, p))
           AND dest_chain = ANY($3)
           AND status = 'pending'
           AND NOT EXISTS (
               SELECT 1 FROM cross_chain_events d
               WHERE d.correlation_id = s.correlation_id AND d.direction = 'dest')
         ORDER BY block_time DESC, id DESC
         LIMIT $4",
    )
    .bind(since)
    .bind(TRACKED_PREFIXES.as_slice())
    .bind(TRACKED_CHAINS.as_slice())
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

/// Across deposits bound for `chain` whose deadline has passed with no fill
/// indexed. The two minutes let a last-second fill, and a slow node, catch up.
pub async fn get_overdue_deposits(
    pool: &PgPool,
    chain: &str,
    limit: i64,
) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT * FROM cross_chain_events s
         WHERE protocol_id = 'across' AND direction = 'source' AND status = 'pending'
           AND dest_chain = $1
           AND metadata ? 'relay_hash'
           AND TO_TIMESTAMP((metadata->>'fill_deadline')::bigint) < NOW() - INTERVAL '2 minutes'
           AND NOT EXISTS (
               SELECT 1 FROM cross_chain_events d
               WHERE d.correlation_id = s.correlation_id AND d.direction = 'dest')
         ORDER BY block_time
         LIMIT $2",
    )
    .bind(chain)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

/// Crossings between two chains, counted by the transfers that left.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Corridor {
    pub source_chain: String,
    pub dest_chain: String,
    pub crossings: i64,
}

pub async fn get_corridors(pool: &PgPool, since: DateTime<Utc>) -> Result<Vec<Corridor>> {
    sqlx::query_as::<_, Corridor>(
        "SELECT source_chain, dest_chain, COUNT(DISTINCT correlation_id) AS crossings
         FROM cross_chain_events
         WHERE direction = 'source' AND block_time >= $1
           AND dest_chain IS NOT NULL AND dest_chain <> source_chain
         GROUP BY source_chain, dest_chain
         ORDER BY crossings DESC, source_chain, dest_chain",
    )
    .bind(since)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ProtocolActivity {
    pub protocol: String,
    pub crossings: i64,
    pub last_seen: Option<DateTime<Utc>>,
    /// Half of the arrivals took no longer than this. Null unless both sides of
    /// some transfer were indexed.
    pub median_seconds: Option<f64>,
}

/// Pairs each arrival since `$1` with the one deposit that can have caused it.
/// Ids shared by several deposits or arrivals prove no pairing and are left out.
const PAIRED: &str = "
    WITH pairs AS (
        SELECT MIN(protocol_id) AS protocol,
               MIN(source_chain) FILTER (WHERE direction = 'source') AS from_chain,
               MIN(source_chain) FILTER (WHERE direction = 'dest')   AS to_chain,
               GREATEST(0, EXTRACT(EPOCH FROM
                   MIN(block_time) FILTER (WHERE direction = 'dest')
                 - MIN(block_time) FILTER (WHERE direction = 'source')))::float8 AS seconds
        FROM cross_chain_events
        WHERE correlation_id IN (
            SELECT correlation_id FROM cross_chain_events
            WHERE direction = 'dest' AND block_time >= $1)
        GROUP BY correlation_id
        HAVING COUNT(*) FILTER (WHERE direction = 'source') = 1
           AND COUNT(*) FILTER (WHERE direction = 'dest') = 1
    )";

/// Activity of every enabled protocol, including those not seen at all.
pub async fn get_protocol_activity(
    pool: &PgPool,
    since: DateTime<Utc>,
) -> Result<Vec<ProtocolActivity>> {
    sqlx::query_as::<_, ProtocolActivity>(&format!(
        "{PAIRED},
         seen AS (
             SELECT protocol_id, COUNT(DISTINCT correlation_id) AS crossings,
                    MAX(block_time) AS last_seen
             FROM cross_chain_events WHERE block_time >= $1 GROUP BY protocol_id),
         timed AS (
             SELECT protocol, PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY seconds) AS median
             FROM pairs GROUP BY protocol)
         SELECT p.id AS protocol, COALESCE(s.crossings, 0) AS crossings,
                s.last_seen, t.median AS median_seconds
         FROM protocol_adapters p
         LEFT JOIN seen s ON s.protocol_id = p.id
         LEFT JOIN timed t ON t.protocol = p.id
         WHERE p.enabled
         ORDER BY crossings DESC, p.id"
    ))
    .bind(since)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

/// Transfers seen since `since`, counting each once however many logs it made.
pub async fn count_crossings(pool: &PgPool, since: DateTime<Utc>) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(DISTINCT correlation_id) FROM cross_chain_events WHERE block_time >= $1",
    )
    .bind(since)
    .fetch_one(pool)
    .await
    .map_err(SeraphError::Database)
}

/// How one protocol has performed between two chains.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RouteActivity {
    pub sent_last_hour: i64,
    pub arrived: i64,
    /// Deposits that were never delivered. Only Across failures can be seen.
    pub failed: i64,
    pub median_seconds: Option<f64>,
}

pub async fn get_route_activity(
    pool: &PgPool,
    protocol: &str,
    from: &str,
    to: &str,
    since: DateTime<Utc>,
) -> Result<RouteActivity> {
    sqlx::query_as::<_, RouteActivity>(&format!(
        "{PAIRED}
         SELECT (SELECT COUNT(DISTINCT correlation_id) FROM cross_chain_events
                 WHERE protocol_id = $2 AND source_chain = $3 AND dest_chain = $4
                   AND direction = 'source'
                   AND block_time >= NOW() - INTERVAL '1 hour') AS sent_last_hour,
                COUNT(*) AS arrived,
                (SELECT COUNT(*) FROM cross_chain_events
                 WHERE protocol_id = $2 AND source_chain = $3 AND dest_chain = $4
                   AND direction = 'source' AND status = 'failed'
                   AND block_time >= $1) AS failed,
                PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY seconds) AS median_seconds
         FROM pairs WHERE protocol = $2 AND from_chain = $3 AND to_chain = $4"
    ))
    .bind(since)
    .bind(protocol)
    .bind(from)
    .bind(to)
    .fetch_one(pool)
    .await
    .map_err(SeraphError::Database)
}

/// Returns events not yet joined to a stitched_transaction — used by the stitcher.
pub async fn get_unstitched_events(pool: &PgPool) -> Result<Vec<CrossChainEventRow>> {
    sqlx::query_as::<_, CrossChainEventRow>(
        "SELECT e.* FROM cross_chain_events e
         LEFT JOIN stitched_transactions s ON s.correlation_id = e.correlation_id
         WHERE s.id IS NULL
           AND e.status != 'failed'
         ORDER BY e.block_time ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

pub async fn update_event_status(pool: &PgPool, id: Uuid, status: &str) -> Result<()> {
    sqlx::query(
        "UPDATE cross_chain_events
         SET status = $1, updated_at = NOW()
         WHERE id = $2",
    )
    .bind(status)
    .bind(id)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(SeraphError::Database)
}

// ── stitched_transactions ─────────────────────────────────────────────────────

/// Insert or update a stitched transaction.  On conflict, updates status,
/// dest_event_id, dest_chain, and receiver_address — handles the common case
/// where the destination event arrives after the initial stitch.
pub async fn upsert_stitched_tx(pool: &PgPool, row: &StitchedTransactionRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO stitched_transactions (
            id, correlation_id, source_chain, dest_chain, sender_address,
            receiver_address, amount, token_address, protocol_id, status,
            source_event_id, dest_event_id, created_at, updated_at
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)
        ON CONFLICT (correlation_id) DO UPDATE SET
            status           = EXCLUDED.status,
            dest_chain       = EXCLUDED.dest_chain,
            dest_event_id    = EXCLUDED.dest_event_id,
            receiver_address = EXCLUDED.receiver_address,
            updated_at       = NOW()",
    )
    .bind(row.id)
    .bind(&row.correlation_id)
    .bind(&row.source_chain)
    .bind(&row.dest_chain)
    .bind(&row.sender_address)
    .bind(&row.receiver_address)
    .bind(&row.amount)
    .bind(&row.token_address)
    .bind(&row.protocol_id)
    .bind(&row.status)
    .bind(row.source_event_id)
    .bind(row.dest_event_id)
    .bind(row.created_at)
    .bind(row.updated_at)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(SeraphError::Database)
}

pub async fn get_stitched_tx_by_correlation_id(
    pool: &PgPool,
    correlation_id: &str,
) -> Result<Option<StitchedTransactionRow>> {
    sqlx::query_as::<_, StitchedTransactionRow>(
        "SELECT * FROM stitched_transactions WHERE correlation_id = $1",
    )
    .bind(correlation_id)
    .fetch_optional(pool)
    .await
    .map_err(SeraphError::Database)
}

pub async fn get_stitched_txs_by_sender(
    pool: &PgPool,
    address: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<StitchedTransactionRow>> {
    sqlx::query_as::<_, StitchedTransactionRow>(
        "SELECT * FROM stitched_transactions
         WHERE sender_address = $1
         ORDER BY created_at DESC
         LIMIT $2 OFFSET $3",
    )
    .bind(address)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

// ── chain_cursors ─────────────────────────────────────────────────────────────

/// Last block fully swept for a chain, if the indexer has ever recorded one.
pub async fn get_chain_cursor(pool: &PgPool, chain_id: &str) -> Result<Option<u64>> {
    let row =
        sqlx::query_as::<_, (i64,)>("SELECT last_block FROM chain_cursors WHERE chain_id = $1")
            .bind(chain_id)
            .fetch_optional(pool)
            .await
            .map_err(SeraphError::Database)?;

    // The CHECK constraint keeps last_block non-negative, so the cast is safe.
    Ok(row.map(|(block,)| block as u64))
}

/// Last block swept for every chain.
pub async fn get_chain_tips(pool: &PgPool) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT chain_id, last_block FROM chain_cursors")
        .fetch_all(pool)
        .await
        .map_err(SeraphError::Database)
}

/// Record the last block fully swept.  Never moves a cursor backwards: a runner
/// restarting mid-sweep would otherwise rewind progress another runner already
/// made, causing the same range to be re-scanned indefinitely.
pub async fn upsert_chain_cursor(pool: &PgPool, chain_id: &str, last_block: u64) -> Result<()> {
    let block = i64::try_from(last_block).map_err(|_| {
        SeraphError::Parse(format!("block number {last_block} does not fit in BIGINT"))
    })?;

    sqlx::query(
        "INSERT INTO chain_cursors (chain_id, last_block)
         VALUES ($1, $2)
         ON CONFLICT (chain_id) DO UPDATE SET
             last_block = GREATEST(chain_cursors.last_block, EXCLUDED.last_block),
             updated_at = NOW()",
    )
    .bind(chain_id)
    .bind(block)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(SeraphError::Database)
}

// ── protocol_adapters ─────────────────────────────────────────────────────────

pub async fn get_protocol_adapter(pool: &PgPool, id: &str) -> Result<Option<ProtocolAdapterRow>> {
    sqlx::query_as::<_, ProtocolAdapterRow>("SELECT * FROM protocol_adapters WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(SeraphError::Database)
}

pub async fn list_enabled_adapters(pool: &PgPool) -> Result<Vec<ProtocolAdapterRow>> {
    sqlx::query_as::<_, ProtocolAdapterRow>(
        "SELECT * FROM protocol_adapters WHERE enabled = true ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .map_err(SeraphError::Database)
}

pub async fn get_protocol_stats(pool: &PgPool, protocol_id: &str) -> Result<ProtocolStats> {
    let row = sqlx::query_as::<_, (i64, i64, i64, i64)>(
        "SELECT
            COUNT(*) FILTER (WHERE status = 'completed') AS completed,
            COUNT(*) FILTER (WHERE status = 'pending')   AS pending,
            COUNT(*) FILTER (WHERE status = 'inflight')  AS inflight,
            COUNT(*) FILTER (WHERE status = 'failed')    AS failed
         FROM stitched_transactions
         WHERE protocol_id = $1",
    )
    .bind(protocol_id)
    .fetch_one(pool)
    .await
    .map_err(SeraphError::Database)?;

    Ok(ProtocolStats {
        protocol_id: protocol_id.to_owned(),
        completed: row.0,
        pending: row.1,
        inflight: row.2,
        failed: row.3,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolStats {
    pub protocol_id: String,
    pub completed: i64,
    pub pending: i64,
    pub inflight: i64,
    pub failed: i64,
}
