//! stablecoin-payouts — a small stablecoin payout service, written to practice Rust.
//!
//! Payouts are created with an idempotency key, and balances are derived
//! from USDC `Transfer` events on an EVM chain.

pub mod domain;
pub mod error;
pub mod handlers;
pub mod ledger;

use std::sync::Arc;

use axum::{routing::get, Router};
use tokio::sync::RwLock;

use handlers::AppState;
use ledger::Ledger;

/// Build the Axum router. Kept in the library (not `main.rs`) so the
/// integration tests in `tests/` can build the same app and drive it
/// with `tower::ServiceExt::oneshot` without starting a real server.
pub fn build_app(state: AppState) -> Router {
    Router::new()
        .route("/health", get(handlers::health))
        .route(
            "/payouts",
            get(handlers::list_payouts).post(handlers::create_payout),
        )
        .route("/payouts/:id", get(handlers::get_payout))
        .route(
            "/ledger/events",
            axum::routing::post(handlers::ingest_event),
        )
        .route("/balances/:address", get(handlers::get_balance))
        .fallback(handlers::not_found)
        .with_state(state)
}

/// Fresh, empty application state.
pub fn new_state() -> AppState {
    Arc::new(RwLock::new(Ledger::new()))
}
