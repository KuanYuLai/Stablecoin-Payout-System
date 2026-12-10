# stablecoin-payouts

A side project for practicing Rust. It's a tiny HTTP service that pretends
to handle USDC payouts and tracks balances from on-chain transfer events.
Everything is in memory.

## Architecture

```
 HTTP request
      │
      ▼
 handlers.rs   ── axum routes, parse JSON, map errors
      │
      ▼
 ledger.rs     ── in-memory state behind Arc<RwLock<Ledger>>
      │             - payouts (deduped by Idempotency-Key)
      │             - transfer events (deduped by tx_hash + log_index)
      │             - balances = received - sent
      ▼
 domain.rs     ── types + validation (EvmAddress, TxHash, Chain, Payout...)

 error.rs      ── ApiError -> JSON error response
 lib.rs        ── build_app() wires the router (also used by tests)
 main.rs       ── starts the server on :3000
```

Routes:

- `GET  /health`
- `POST /payouts` (needs `Idempotency-Key` header), `GET /payouts`, `GET /payouts/:id`
- `POST /ledger/events`
- `GET  /balances/:address`

Amounts are `u64` minor units (1 USDC = 1_000_000), no floats.

## Run

```bash
cargo run    # http://localhost:3000
cargo test
```
