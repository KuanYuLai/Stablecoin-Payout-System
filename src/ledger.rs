//! In-memory ledger.
//!
//! Two responsibilities, kept separate on purpose:
//!
//! 1. **Payouts** — instructions created by clients, keyed by
//!    `idempotency_key` so a retried request never creates a second
//!    payout (and never debits twice).
//! 2. **Balances** — derived purely from ingested USDC `Transfer`
//!    events: `balance = received - sent`. Events are deduplicated by
//!    `(tx_hash, log_index)` because chain indexers redeliver logs.
//!
//! Everything is guarded by one `RwLock` held by the application
//! state (`Arc<RwLock<Ledger>>`). A single lock is the right call
//! here: the operations are tiny, and one lock means the
//! check-then-insert in `create_payout` and `ingest_event` is atomic
//! — no two concurrent requests can both pass the "not seen yet"
//! check. A production service would replace this with Postgres
//! rows + a unique constraint on the idempotency key and on
//! `(tx_hash, log_index)`, which gives the same guarantee across
//! processes.

use std::collections::HashMap;

use uuid::Uuid;

use crate::domain::{format_usdc, Chain, EvmAddress, Payout, TransferEvent, TxHash};
use crate::error::ApiError;

/// Result of ingesting a Transfer event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestOutcome {
    /// `true` if this `(tx_hash, log_index)` was already ingested.
    pub duplicate: bool,
    pub event: TransferEvent,
}

#[derive(Debug, Default)]
pub struct Ledger {
    payouts: HashMap<Uuid, Payout>,
    /// idempotency_key -> payout id. The lookup that makes retries safe.
    by_idempotency_key: HashMap<String, Uuid>,
    /// (tx_hash, log_index) of every event already applied.
    seen_events: std::collections::HashSet<(String, u64)>,
    /// Net balance per address, in minor units. Kept as `i128` so an
    /// outgoing event that arrives before its incoming counterpart
    /// does not underflow — it just goes negative, which is visible
    /// instead of silently wrapping.
    balances: HashMap<EvmAddress, i128>,
}

impl Ledger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a payout, or return the existing one for the same
    /// idempotency key. This is the whole idempotency contract:
    /// the key is checked and inserted under the same lock hold, so
    /// concurrent retries cannot create duplicates.
    ///
    /// If the same key is replayed with *different* parameters, that
    /// is a client bug, not a retry — it is rejected rather than
    /// silently returning the old payout.
    pub fn create_payout(
        &mut self,
        idempotency_key: String,
        from: EvmAddress,
        to: EvmAddress,
        amount_minor: u64,
        chain: Chain,
    ) -> Result<(Payout, bool), ApiError> {
        if let Some(id) = self.by_idempotency_key.get(&idempotency_key) {
            let existing = self
                .payouts
                .get(id)
                .expect("idempotency index always points at a payout");
            if existing.from != from
                || existing.to != to
                || existing.amount_minor != amount_minor
                || existing.chain != chain
            {
                return Err(ApiError::validation(
                    "Idempotency-Key was already used with different payout parameters",
                ));
            }
            return Ok((existing.clone(), false));
        }
        let payout = Payout::new(idempotency_key.clone(), from, to, amount_minor, chain);
        self.by_idempotency_key.insert(idempotency_key, payout.id);
        self.payouts.insert(payout.id, payout.clone());
        Ok((payout, true))
    }

    pub fn get_payout(&self, id: &Uuid) -> Option<Payout> {
        self.payouts.get(id).cloned()
    }

    pub fn list_payouts(&self) -> Vec<Payout> {
        let mut payouts: Vec<Payout> = self.payouts.values().cloned().collect();
        payouts.sort_by_key(|a| a.created_at);
        payouts
    }

    /// Apply a Transfer event exactly once. A duplicate
    /// `(tx_hash, log_index)` is reported, not applied — balances
    /// do not move a second time.
    pub fn ingest_event(&mut self, event: TransferEvent) -> IngestOutcome {
        let key = (event.tx_hash.to_string(), event.log_index);
        if !self.seen_events.insert(key) {
            return IngestOutcome {
                duplicate: true,
                event,
            };
        }
        let value = event.value_minor as i128;
        *self.balances.entry(event.to.clone()).or_insert(0) += value;
        *self.balances.entry(event.from.clone()).or_insert(0) -= value;
        IngestOutcome {
            duplicate: false,
            event,
        }
    }

    /// Balance derived from events: received minus sent.
    pub fn balance_minor(&self, address: &EvmAddress) -> i128 {
        self.balances.get(address).copied().unwrap_or(0)
    }

    pub fn balance_usdc(&self, address: &EvmAddress) -> String {
        format_usdc(self.balance_minor(address))
    }
}

// Keep TxHash used so the dedup key type stays explicit in one place.
#[allow(dead_code)]
fn _tx_hash_key(hash: &TxHash, log_index: u64) -> (String, u64) {
    (hash.to_string(), log_index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::EvmAddress;
    use std::str::FromStr;

    fn addr(s: &str) -> EvmAddress {
        EvmAddress::from_str(s).unwrap()
    }

    const ALICE: &str = "0x1111111111111111111111111111111111111111";
    const BOB: &str = "0x2222222222222222222222222222222222222222";

    #[test]
    fn same_idempotency_key_returns_the_same_payout() {
        let mut ledger = Ledger::new();
        let (first, created) = ledger
            .create_payout(
                "key-1".into(),
                addr(ALICE),
                addr(BOB),
                1_000_000,
                Chain::Base,
            )
            .unwrap();
        assert!(created);
        let (second, created_again) = ledger
            .create_payout(
                "key-1".into(),
                addr(ALICE),
                addr(BOB),
                1_000_000,
                Chain::Base,
            )
            .unwrap();
        assert!(!created_again);
        assert_eq!(first.id, second.id);
        assert_eq!(ledger.list_payouts().len(), 1);
    }

    #[test]
    fn same_key_with_different_amount_is_rejected() {
        let mut ledger = Ledger::new();
        ledger
            .create_payout(
                "key-1".into(),
                addr(ALICE),
                addr(BOB),
                1_000_000,
                Chain::Base,
            )
            .unwrap();
        let err = ledger
            .create_payout(
                "key-1".into(),
                addr(ALICE),
                addr(BOB),
                2_000_000,
                Chain::Base,
            )
            .unwrap_err();
        assert!(err.to_string().contains("Idempotency-Key"));
    }

    #[test]
    fn duplicate_transfer_event_does_not_double_count() {
        let mut ledger = Ledger::new();
        let event = TransferEvent {
            tx_hash: format!("0x{}", "ab".repeat(32)).parse().unwrap(),
            log_index: 0,
            from: addr(ALICE),
            to: addr(BOB),
            value_minor: 5_000_000,
            block_number: 100,
            chain: Chain::Base,
        };
        assert!(!ledger.ingest_event(event.clone()).duplicate);
        assert!(ledger.ingest_event(event).duplicate);
        assert_eq!(ledger.balance_minor(&addr(BOB)), 5_000_000);
        assert_eq!(ledger.balance_minor(&addr(ALICE)), -5_000_000);
    }

    #[test]
    fn balance_is_received_minus_sent() {
        let mut ledger = Ledger::new();
        let mut n = 0;
        for (from, to, value) in [(ALICE, BOB, 10_000_000u64), (BOB, ALICE, 3_000_000u64)] {
            n += 1;
            ledger.ingest_event(TransferEvent {
                tx_hash: format!("0x{:064x}", n).parse().unwrap(),
                log_index: 0,
                from: addr(from),
                to: addr(to),
                value_minor: value,
                block_number: 100,
                chain: Chain::Base,
            });
        }
        assert_eq!(ledger.balance_minor(&addr(BOB)), 7_000_000);
        assert_eq!(ledger.balance_usdc(&addr(BOB)), "7.000000");
    }
}
