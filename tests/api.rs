//! Integration tests: drive the real Axum router in-process with
//! `tower::ServiceExt::oneshot` — no real TCP server, no network.
//! Covers idempotency, exactly-once event ingestion, address validation, and balance math.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use stablecoin_payouts::{build_app, new_state};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const ALICE: &str = "0x1111111111111111111111111111111111111111";
const BOB: &str = "0x2222222222222222222222222222222222222222";

async fn body_json(res: axum::response::Response) -> Value {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn post(path: &str, key: Option<&str>, body: Value) -> Request<Body> {
    let mut req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    if let Some(k) = key {
        req.headers_mut()
            .insert("Idempotency-Key", k.parse().unwrap());
    }
    req
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn health_returns_ok() {
    let app = build_app(new_state());
    let res = app.oneshot(get("/health")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn idempotent_payout_replay_returns_same_payout_and_no_duplicate() {
    let app = build_app(new_state());
    let payload = json!({
        "from": ALICE, "to": BOB,
        "amount_minor": 2_500_000,
        "currency": "USDC", "chain": "Base"
    });

    let res = app
        .clone()
        .oneshot(post("/payouts", Some("order-123"), payload.clone()))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let first = body_json(res).await;
    let id = first["id"].as_str().unwrap().to_string();
    assert_eq!(first["amount_minor"], 2_500_000);
    assert_eq!(first["amount_usdc"], "2.500000");
    assert_eq!(first["status"], "created");

    // Replay with the same key: 200, same id, no second payout.
    let res = app
        .clone()
        .oneshot(post("/payouts", Some("order-123"), payload))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let second = body_json(res).await;
    assert_eq!(second["id"].as_str().unwrap(), id);

    let res = app.oneshot(get("/payouts")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list = body_json(res).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn missing_idempotency_key_is_rejected() {
    let app = build_app(new_state());
    let payload = json!({
        "from": ALICE, "to": BOB,
        "amount_minor": 1_000_000,
        "currency": "USDC", "chain": "Base"
    });
    let res = app.oneshot(post("/payouts", None, payload)).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(res).await;
    assert_eq!(body["error"]["code"], "validation_error");
}

#[tokio::test]
async fn invalid_address_and_zero_amount_are_rejected() {
    let app = build_app(new_state());

    // Bad address: serde validation rejects it before the handler runs.
    let bad_addr = json!({
        "from": "not-an-address", "to": BOB,
        "amount_minor": 1_000_000,
        "currency": "USDC", "chain": "Base"
    });
    let res = app
        .clone()
        .oneshot(post("/payouts", Some("k-bad-addr"), bad_addr))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(res).await;
    assert_eq!(body["error"]["code"], "validation_error");

    // Zero amount.
    let zero = json!({
        "from": ALICE, "to": BOB,
        "amount_minor": 0,
        "currency": "USDC", "chain": "Base"
    });
    let res = app
        .clone()
        .oneshot(post("/payouts", Some("k-zero"), zero))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Wrong currency.
    let wrong_ccy = json!({
        "from": ALICE, "to": BOB,
        "amount_minor": 1_000_000,
        "currency": "USDT", "chain": "Base"
    });
    let res = app
        .oneshot(post("/payouts", Some("k-ccy"), wrong_ccy))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn unknown_payout_returns_404() {
    let app = build_app(new_state());
    let res = app
        .oneshot(get("/payouts/00000000-0000-0000-0000-000000000000"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn duplicate_transfer_event_is_ignored_and_balance_is_correct() {
    let app = build_app(new_state());
    let tx = format!("0x{}", "cd".repeat(32));
    let event = json!({
        "tx_hash": tx, "log_index": 0,
        "from": ALICE, "to": BOB,
        "value_minor": 5_000_000,
        "block_number": 12_345, "chain": "Base"
    });

    let res = app
        .clone()
        .oneshot(post("/ledger/events", None, event.clone()))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let first = body_json(res).await;
    assert_eq!(first["duplicate"], false);
    assert_eq!(first["to_balance_minor"], 5_000_000);

    // Same (tx_hash, log_index) again: 200, duplicate, balance unchanged.
    let res = app
        .clone()
        .oneshot(post("/ledger/events", None, event))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let second = body_json(res).await;
    assert_eq!(second["duplicate"], true);
    assert_eq!(second["to_balance_minor"], 5_000_000);

    let res = app.oneshot(get(&format!("/balances/{BOB}"))).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let balance = body_json(res).await;
    assert_eq!(balance["balance_minor"], 5_000_000);
    assert_eq!(balance["balance_usdc"], "5.000000");
    assert_eq!(balance["currency"], "USDC");
}

#[tokio::test]
async fn balance_is_received_minus_sent() {
    let app = build_app(new_state());
    for (i, (from, to, value)) in [(ALICE, BOB, 10_000_000u64), (BOB, ALICE, 3_000_000u64)]
        .iter()
        .enumerate()
    {
        let event = json!({
            "tx_hash": format!("0x{:064x}", i + 1),
            "log_index": 0,
            "from": from, "to": to,
            "value_minor": value,
            "block_number": 100, "chain": "Ethereum"
        });
        let res = app
            .clone()
            .oneshot(post("/ledger/events", None, event))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
    }
    let res = app.oneshot(get(&format!("/balances/{BOB}"))).await.unwrap();
    let balance = body_json(res).await;
    assert_eq!(balance["balance_minor"], 7_000_000);
    assert_eq!(balance["balance_usdc"], "7.000000");
}

#[tokio::test]
async fn invalid_balance_address_is_rejected() {
    let app = build_app(new_state());
    let res = app.oneshot(get("/balances/not-an-address")).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
