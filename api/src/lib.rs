//! The Seraph REST API. Reads what the indexer writes; never writes itself.

pub mod error;
pub mod input;
pub mod routes;
pub mod transfer;

use axum::{Router, routing::get};
use sqlx::PgPool;

pub fn router(pool: PgPool) -> Router {
    Router::new()
        .route("/health", get(routes::health))
        .route("/v1/tx/{hash}", get(routes::transaction))
        .route("/v1/wallet/{address}", get(routes::wallet))
        .route("/v1/overview", get(routes::overview))
        .route("/v1/route", get(routes::route))
        .fallback(routes::unknown_route)
        .with_state(pool)
}
