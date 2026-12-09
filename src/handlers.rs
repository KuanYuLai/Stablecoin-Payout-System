//! HTTP handlers. Each handler is small: parse + validate the input,
//! take the ledger lock for one short critical section, return JSON.
//! No handler holds the lock across an `.await` — the lock is taken,
//! the work is done synchronously, and it is released before the
//! response is built. (Holding a `std::sync::RwLock` across an await
//! point would block the Tokio executor.)

use std::{str::FromStr, sync::Arc};

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::{header::HeaderMap, StatusCode},
    Json,
};
use serde::Serialize;
use serde_json::json;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::{
    domain::{format_usdc, CreatePayoutRequest, EvmAddress, IngestEventRequest, Payout},
    error::{ApiError, ApiResult},
    ledger::Ledger,
};

pub type AppState = Arc<RwLock<Ledger>>;

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub service: &'static str,
    pub version: &'static str,
}

pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "stablecoin-payouts",
        version: env!("CARGO_PKG_VERSION"),
    })
}

fn require_idempotency_key(headers: &HeaderMap) -> ApiResult<String> {
    let value = headers
        .get("Idempotency-Key")
        .ok_or_else(|| ApiError::validation("missing required header: Idempotency-Key"))?
        .to_str()
        .map_err(|_| ApiError::validation("Idempotency-Key header is not valid UTF-8"))?;
    let key = value.trim();
    if key.is_empty() {
        return Err(ApiError::validation(
            "Idempotency-Key header must not be empty",
        ));
    }
    if key.len() > 128 {
        return Err(ApiError::validation(
            "Idempotency-Key header must be at most 128 characters",
        ));
    }
    Ok(key.to_string())
}

pub async fn create_payout(
    State(state): State<AppState>,
    headers: HeaderMap,
    // Take the body as a Result so a malformed body (e.g. an invalid
    // address, which fails during deserialization) is reported in the
    // same JSON error envelope as every other validation failure,
    // instead of Axum's default plain-text rejection.
    body: Result<Json<CreatePayoutRequest>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Payout>)> {
    let Json(body) = body.map_err(|e| ApiError::validation(format!("invalid JSON body: {e}")))?;
    let key = require_idempotency_key(&headers)?;
    let (from, to, amount_minor, chain) = body.validate()?;
    let mut ledger = state.write().await;
    let (payout, created) = ledger.create_payout(key, from, to, amount_minor, chain)?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(payout)))
}

pub async fn get_payout(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Payout>> {
    let ledger = state.read().await;
    ledger
        .get_payout(&id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("payout {id} not found")))
}

pub async fn list_payouts(State(state): State<AppState>) -> Json<Vec<Payout>> {
    let ledger = state.read().await;
    Json(ledger.list_payouts())
}

#[derive(Serialize)]
pub struct IngestResponse {
    pub duplicate: bool,
    pub tx_hash: String,
    pub log_index: u64,
    pub to_balance_minor: i128,
    pub to_balance_usdc: String,
}

pub async fn ingest_event(
    State(state): State<AppState>,
    body: Result<Json<IngestEventRequest>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<IngestResponse>)> {
    let Json(body) = body.map_err(|e| ApiError::validation(format!("invalid JSON body: {e}")))?;
    let event = body.validate()?;
    let mut ledger = state.write().await;
    let outcome = ledger.ingest_event(event);
    let balance = ledger.balance_minor(&outcome.event.to);
    let status = if outcome.duplicate {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(IngestResponse {
            duplicate: outcome.duplicate,
            tx_hash: outcome.event.tx_hash.to_string(),
            log_index: outcome.event.log_index,
            to_balance_minor: balance,
            to_balance_usdc: format_usdc(balance),
        }),
    ))
}

#[derive(Serialize)]
pub struct BalanceResponse {
    pub address: EvmAddress,
    pub currency: &'static str,
    pub balance_minor: i128,
    pub balance_usdc: String,
}

pub async fn get_balance(
    State(state): State<AppState>,
    Path(address): Path<String>,
) -> ApiResult<Json<BalanceResponse>> {
    let address = EvmAddress::from_str(&address)?;
    let ledger = state.read().await;
    let balance = ledger.balance_minor(&address);
    Ok(Json(BalanceResponse {
        address,
        currency: "USDC",
        balance_minor: balance,
        balance_usdc: format_usdc(balance),
    }))
}

/// Fallback for unknown routes, so clients get JSON, not an empty 404.
pub async fn not_found() -> ApiError {
    ApiError::not_found("route not found")
}

/// A tiny JSON error body for malformed JSON, used by the app's
/// `DefaultBodyLimit` / extractor rejection layer via `axum::Json`.
/// (Axum's built-in JSON rejection already returns a readable body;
/// this helper is kept for the explicit 404 fallback above.)
pub fn error_body(code: &str, message: &str) -> serde_json::Value {
    json!({ "error": { "code": code, "message": message } })
}
