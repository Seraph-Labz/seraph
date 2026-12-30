//! Folds raw bridge events into the journeys people ask about.
//!
//! The indexer stores one row per log. A single transfer can produce several:
//! a Stargate send also logs the LayerZero packet that carries it, and the
//! arrival is a separate transaction on another chain. Events that share a
//! correlation id describe the same journey, so they are joined here, on read.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};
use seraph_shared::{
    EventDirection, TxStatus, chain,
    db::{self, CrossChainEventRow},
};
use serde::Serialize;

/// Whether the indexer would see this event's transfer arrive. If not, its
/// `pending` means "sent", not "still on its way", and clients must not present
/// it as a transfer in motion.
///
/// Only Across and CCTP arrivals are indexed today; the other adapters parse the
/// source event alone (#12).
fn delivery_tracked(e: &CrossChainEventRow) -> bool {
    // Rows indexed before arrivals were have the older `{protocol}:{chain}:...`
    // form, which no arrival can match.
    db::TRACKED_PREFIXES
        .iter()
        .any(|p| e.correlation_id.starts_with(p))
        && e.dest_chain
            .as_deref()
            .is_some_and(|c| db::TRACKED_CHAINS.contains(&c))
        // Without it a missed arrival could never be told from a late one.
        && (e.protocol_id != "across"
            || is_dest(e)
            || e.metadata.get("relay_hash").is_some())
}

/// What a transfer's state depends on besides its own events.
#[derive(Debug, Clone)]
pub struct Now {
    pub time: DateTime<Utc>,
    /// Last block swept, by chain.
    pub tips: HashMap<String, i64>,
}

/// How long the bridge waits on the source chain before it acts.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Finality {
    /// Blocks seen on top of the deposit, and how many are needed. Null when the
    /// wait is counted in another chain's blocks.
    pub confirmations: Option<i64>,
    pub required: Option<i64>,
    /// The bridge's own estimate of the longest usual wait.
    pub typical_seconds: i64,
}

/// Circle signs a burn only once its block is final enough, and nothing can move
/// until it does. Null for bridges that do not make the user wait.
///
/// Source: https://developers.circle.com/cctp/concepts/finality-and-block-confirmations
fn finality(e: &CrossChainEventRow, now: &Now) -> Option<Finality> {
    if e.protocol_id != "cctp" {
        return None;
    }
    let threshold = e.metadata.get("min_finality_threshold")?.as_i64()?;
    let fast = threshold <= 1000;
    let (required, typical_seconds) = match e.source_chain.as_str() {
        chain::ETHEREUM if fast => (Some(2), 20),
        chain::ETHEREUM => (Some(65), 19 * 60),
        // These finalize quickly, so Circle has no separate fast mode for them.
        chain::AVALANCHE => (Some(1), 8),
        chain::POLYGON => (Some(3), 8),
        chain::BSC => (Some(3), 2),
        chain::HYPEREVM => (Some(1), 5),
        _ if fast => (Some(1), 8),
        // Rollups: about 65 Ethereum blocks after the batch is posted.
        _ => (None, 19 * 60),
    };
    let confirmations = required.and_then(|n| {
        let tip = now.tips.get(&e.source_chain)?;
        Some((tip - e.block_number?).clamp(0, n))
    });
    Some(Finality {
        confirmations,
        required,
        typical_seconds,
    })
}

impl Finality {
    /// The clock decides when the blocks cannot: for rollups, and if the indexer
    /// has fallen behind.
    fn reached(&self, sent: Option<DateTime<Utc>>, now: &Now) -> bool {
        (self.required.is_some() && self.confirmations == self.required)
            || sent.is_none_or(|t| now.time - t >= TimeDelta::seconds(self.typical_seconds))
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Transfer {
    /// The key that joins both sides of the journey.
    pub correlation_id: String,
    pub protocol: String,
    /// `pending`: the bridge is waiting for the source chain to finalize.
    /// `inflight`: it is free to deliver, and has not yet.
    pub status: String,
    /// Whether Seraph would notice this transfer arriving. When false, `status`
    /// cannot move past `pending`.
    pub delivery_tracked: bool,
    /// Set while the bridge waits for the source chain.
    pub finality: Option<Finality>,
    /// Null when only the arrival has been indexed.
    pub source: Option<Leg>,
    /// Null until an arrival is indexed.
    pub destination: Option<Leg>,
    /// Where the transfer is headed. Null if the event does not say, or names a
    /// chain Seraph does not index.
    pub dest_chain: Option<String>,
    pub sender: String,
    pub recipient: Option<String>,
    /// What was sent, in the token's smallest unit, as a string because it can
    /// exceed 2^53. Known even without a source leg if the arrival states it.
    pub amount_raw: Option<String>,
    pub token_address: Option<String>,
    /// What reached the recipient, in the destination token's smallest unit.
    /// Null until an arrival is indexed.
    pub received_raw: Option<String>,
    pub received_token_address: Option<String>,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Leg {
    pub chain: String,
    pub tx_hash: String,
    pub block: Option<i64>,
    pub time: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Event {
    pub protocol: String,
    pub direction: String,
    pub chain: String,
    pub tx_hash: String,
    /// Null on rows written before log indexes were recorded.
    pub log_index: Option<i64>,
    pub block: Option<i64>,
    pub time: Option<DateTime<Utc>>,
    pub metadata: serde_json::Value,
}

fn is_dest(e: &CrossChainEventRow) -> bool {
    e.direction == EventDirection::Dest.to_string()
}

impl From<&CrossChainEventRow> for Leg {
    fn from(e: &CrossChainEventRow) -> Self {
        Self {
            chain: e.source_chain.clone(),
            tx_hash: e.source_tx_hash.clone(),
            block: e.block_number,
            time: e.block_time,
        }
    }
}

impl From<&CrossChainEventRow> for Event {
    fn from(e: &CrossChainEventRow) -> Self {
        Self {
            protocol: e.protocol_id.clone(),
            direction: e.direction.clone(),
            chain: e.source_chain.clone(),
            tx_hash: e.source_tx_hash.clone(),
            log_index: e.log_index.filter(|i| *i >= 0),
            block: e.block_number,
            time: e.block_time,
            metadata: e.metadata.clone(),
        }
    }
}

/// Group `own` events into transfers, completing each from `related`.
///
/// `own` are the events the caller asked about, and decide which transfers come
/// back and in what order. `related` are all events sharing their correlation
/// ids, and may include `own` again.
pub fn assemble(
    own: &[CrossChainEventRow],
    related: &[CrossChainEventRow],
    now: &Now,
) -> Vec<Transfer> {
    let mut seen = HashSet::new();
    own.iter()
        .filter(|e| seen.insert((&e.correlation_id, &e.source_chain, &e.source_tx_hash)))
        .filter_map(|e| build(e, own, related, now))
        .collect()
}

fn build(
    anchor: &CrossChainEventRow,
    own: &[CrossChainEventRow],
    related: &[CrossChainEventRow],
    now: &Now,
) -> Option<Transfer> {
    let same_tx = |e: &CrossChainEventRow| {
        e.source_tx_hash == anchor.source_tx_hash && e.source_chain == anchor.source_chain
    };

    let mut ids = HashSet::new();
    let mut events: Vec<_> = own
        .iter()
        .filter(|e| same_tx(e))
        .chain(related)
        .filter(|e| e.correlation_id == anchor.correlation_id && ids.insert(e.id))
        .collect();

    // A correlation id is not always unique: Axelar's is a payload hash, and
    // CCTP's covers only the terms of the burn, so two identical ones share it. When several source transactions, or several
    // arrivals, claim the same id there is no telling which belong together.
    // Report only what the requested transaction itself proves.
    let distinct_txs = |dest: bool| {
        events
            .iter()
            .filter(|e| is_dest(e) == dest)
            .map(|e| (&e.source_chain, &e.source_tx_hash))
            .collect::<HashSet<_>>()
            .len()
    };
    let ambiguous = distinct_txs(false) > 1 || distinct_txs(true) > 1;
    if ambiguous {
        events.retain(|e| same_tx(e));
    }
    events.sort_by_key(|e| (is_dest(e), e.block_time, e.log_index));

    // The event that carries an amount describes the transfer. The bare message
    // underneath it names the bridge's contracts as sender and recipient.
    let pick = |dest: bool| {
        let side = || events.iter().copied().filter(move |e| is_dest(e) == dest);
        side()
            .find(|e| e.amount.is_some())
            .or_else(|| side().next())
    };
    let source = pick(false);
    let dest = pick(true);
    let main = source.or(dest)?;

    // Told apart by nothing, an ambiguous transfer may have arrived unnoticed.
    let delivery_tracked = delivery_tracked(main) && !ambiguous;
    let waiting = finality(main, now)
        .filter(|f| source.is_some() && dest.is_none() && !f.reached(main.block_time, now));
    let status = match status(&events) {
        TxStatus::Pending if delivery_tracked && waiting.is_none() => TxStatus::Inflight,
        s => s,
    };
    let stated = |key: &str| {
        let value = dest?.metadata.get(key)?.as_str()?;
        Some(value.to_owned())
    };
    let (amount_raw, token_address) = match source {
        Some(e) => (e.amount.clone(), e.token_address.clone()),
        None => (stated("input_amount"), stated("input_token")),
    };

    Some(Transfer {
        correlation_id: main.correlation_id.clone(),
        protocol: main.protocol_id.clone(),
        status: status.to_string(),
        delivery_tracked,
        finality: waiting.filter(|_| status == TxStatus::Pending),
        source: source.map(Leg::from),
        destination: dest.map(Leg::from),
        dest_chain: dest
            .map(|e| e.source_chain.clone())
            .or_else(|| events.iter().find_map(|e| e.dest_chain.clone())),
        sender: main.sender_address.clone(),
        recipient: main
            .receiver_address
            .clone()
            .or_else(|| dest.and_then(|e| e.receiver_address.clone())),
        amount_raw,
        token_address,
        received_raw: dest.and_then(|e| e.amount.clone()),
        received_token_address: dest.and_then(|e| e.token_address.clone()),
        events: events.into_iter().map(Event::from).collect(),
    })
}

/// The furthest state any event proves. Failure wins: it is terminal, and the
/// source event still reads `pending` after it.
fn status(events: &[&CrossChainEventRow]) -> TxStatus {
    let any = |s: TxStatus| events.iter().any(|e| e.status == s.to_string());
    if any(TxStatus::Failed) {
        TxStatus::Failed
    } else if any(TxStatus::Completed) {
        TxStatus::Completed
    } else if any(TxStatus::Inflight) {
        TxStatus::Inflight
    } else {
        TxStatus::Pending
    }
}

#[cfg(test)]
#[path = "tests/transfer.rs"]
mod tests;
