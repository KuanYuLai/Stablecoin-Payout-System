//! Domain types.
//!
//! The most important rule in this file: **money is never a float**.
//! USDC has 6 decimals, so every amount is a `u64` count of the smallest
//! unit (1 USDC = 1_000_000 minor units). `f64` cannot represent money
//! exactly (e.g. 0.1 + 0.2 != 0.3), so it is never used for amounts.
//! Formatting to a human-readable string happens only at the edge,
//! in [`format_usdc`], using integer division.

use std::{fmt, str::FromStr};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::error::ApiError;

/// USDC has 6 decimals: 1 USDC = 1_000_000 minor units.
pub const USDC_DECIMALS: u32 = 6;
pub const USDC_MINOR_PER_UNIT: u64 = 1_000_000;

/// Format an amount in minor units as a decimal string, e.g.
/// `1_500_000` -> `"1.500000"`, `50` -> `"0.000050"`.
/// Negative balances (possible when only outgoing events were ingested)
/// are formatted with a leading `-`.
pub fn format_usdc(amount_minor: i128) -> String {
    let sign = if amount_minor < 0 { "-" } else { "" };
    let abs = amount_minor.unsigned_abs();
    let whole = abs / USDC_MINOR_PER_UNIT as u128;
    let frac = abs % USDC_MINOR_PER_UNIT as u128;
    format!("{sign}{whole}.{frac:06}")
}

/// An Ethereum address: `0x` followed by exactly 40 hex characters.
/// Stored normalised to lowercase so `0xAB...` and `0xab...` are the
/// same address everywhere (comparisons, map keys, balances).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EvmAddress(String);

impl EvmAddress {
    /// The zero address, useful in tests.
    pub fn zero() -> Self {
        Self("0x0000000000000000000000000000000000000000".to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for EvmAddress {
    type Err = ApiError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let hex = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .ok_or_else(|| ApiError::validation(format!("address must start with 0x: {s}")))?;
        if hex.len() != 40 {
            return Err(ApiError::validation(format!(
                "address must have 40 hex characters after 0x, got {}: {s}",
                hex.len()
            )));
        }
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ApiError::validation(format!(
                "address must contain only hex characters: {s}"
            )));
        }
        Ok(Self(format!("0x{}", hex.to_ascii_lowercase())))
    }
}

impl fmt::Display for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for EvmAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for EvmAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// A transaction hash: `0x` followed by exactly 64 hex characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TxHash(String);

impl FromStr for TxHash {
    type Err = ApiError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let hex = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .ok_or_else(|| ApiError::validation(format!("tx_hash must start with 0x: {s}")))?;
        if hex.len() != 64 {
            return Err(ApiError::validation(format!(
                "tx_hash must have 64 hex characters after 0x, got {}",
                hex.len()
            )));
        }
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ApiError::validation(
                "tx_hash must contain only hex characters",
            ));
        }
        Ok(Self(format!("0x{}", hex.to_ascii_lowercase())))
    }
}

impl fmt::Display for TxHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for TxHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TxHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Chains this service understands. The allow-list is deliberate:
/// accepting any free-form string would let typos silently create a
/// new "chain". Normalised case-insensitively, stored canonically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Chain {
    Ethereum,
    Base,
    Polygon,
    Arbitrum,
    Optimism,
    Bsc,
}

impl Chain {
    pub fn parse(s: &str) -> Result<Self, ApiError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ethereum" | "eth" | "mainnet" => Ok(Self::Ethereum),
            "base" => Ok(Self::Base),
            "polygon" | "matic" => Ok(Self::Polygon),
            "arbitrum" => Ok(Self::Arbitrum),
            "optimism" | "op" => Ok(Self::Optimism),
            "bsc" | "bnb" | "binance" => Ok(Self::Bsc),
            other => Err(ApiError::validation(format!(
                "unsupported chain '{other}'; use Ethereum, Base, Polygon, Arbitrum, Optimism or Bsc"
            ))),
        }
    }
}

/// Lifecycle of a payout instruction. This demo keeps payouts as
/// `Created` — settlement is driven by on-chain Transfer events
/// ingested through `/ledger/events`, not by mutating this status
/// in place. A production service would add a worker that moves
/// `Created -> Settled` once the transfer is confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutStatus {
    Created,
    Settled,
    Failed,
}

/// A payout instruction: move `amount_minor` USDC from `from` to `to`
/// on `chain`. The `idempotency_key` is supplied by the client and is
/// what makes retries safe (see `Ledger::create_payout`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Payout {
    pub id: Uuid,
    pub idempotency_key: String,
    pub from: EvmAddress,
    pub to: EvmAddress,
    /// Amount in USDC minor units (6 decimals). Never a float.
    pub amount_minor: u64,
    /// Human-readable form, derived from `amount_minor` at creation.
    pub amount_usdc: String,
    pub currency: String,
    pub chain: Chain,
    pub status: PayoutStatus,
    pub created_at: DateTime<Utc>,
}

impl Payout {
    pub fn new(
        idempotency_key: String,
        from: EvmAddress,
        to: EvmAddress,
        amount_minor: u64,
        chain: Chain,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            idempotency_key,
            from,
            to,
            amount_minor,
            amount_usdc: format_usdc(amount_minor as i128),
            currency: "USDC".to_string(),
            chain,
            status: PayoutStatus::Created,
            created_at: Utc::now(),
        }
    }
}

/// A USDC `Transfer(from, to, value)` event as emitted by the token
/// contract. Identity is `(tx_hash, log_index)`: the same log can be
/// delivered more than once by an RPC indexer, and it must only ever
/// be counted once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferEvent {
    pub tx_hash: TxHash,
    pub log_index: u64,
    pub from: EvmAddress,
    pub to: EvmAddress,
    /// Amount in USDC minor units. Never a float.
    pub value_minor: u64,
    pub block_number: u64,
    pub chain: Chain,
}

/// Request body for `POST /payouts`. `currency` is accepted as a
/// string so a wrong value can be rejected with a clear 422 instead
/// of a deserialization error.
#[derive(Debug, Deserialize)]
pub struct CreatePayoutRequest {
    pub from: EvmAddress,
    pub to: EvmAddress,
    pub amount_minor: u64,
    pub currency: String,
    pub chain: String,
}

impl CreatePayoutRequest {
    /// Validate business rules that serde cannot express.
    pub fn validate(self) -> Result<(EvmAddress, EvmAddress, u64, Chain), ApiError> {
        if self.amount_minor == 0 {
            return Err(ApiError::validation("amount_minor must be greater than 0"));
        }
        if !self.currency.trim().eq_ignore_ascii_case("USDC") {
            return Err(ApiError::validation(format!(
                "currency must be USDC, got '{}'",
                self.currency
            )));
        }
        if self.from == self.to {
            return Err(ApiError::validation(
                "from and to must be different addresses",
            ));
        }
        let chain = Chain::parse(&self.chain)?;
        Ok((self.from, self.to, self.amount_minor, chain))
    }
}

/// Request body for `POST /ledger/events`.
#[derive(Debug, Deserialize)]
pub struct IngestEventRequest {
    pub tx_hash: TxHash,
    pub log_index: u64,
    pub from: EvmAddress,
    pub to: EvmAddress,
    pub value_minor: u64,
    pub block_number: u64,
    pub chain: String,
}

impl IngestEventRequest {
    pub fn validate(self) -> Result<TransferEvent, ApiError> {
        if self.value_minor == 0 {
            return Err(ApiError::validation("value_minor must be greater than 0"));
        }
        if self.from == self.to {
            return Err(ApiError::validation(
                "from and to must be different addresses",
            ));
        }
        Ok(TransferEvent {
            tx_hash: self.tx_hash,
            log_index: self.log_index,
            from: self.from,
            to: self.to,
            value_minor: self.value_minor,
            block_number: self.block_number,
            chain: Chain::parse(&self.chain)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_must_start_with_0x_and_be_40_hex_chars() {
        assert!("0x742d35Cc6634C0532925a3b844Bc454e4438f44e"
            .parse::<EvmAddress>()
            .is_ok());
        // Normalised to lowercase.
        let a: EvmAddress = "0x742D35CC6634C0532925A3B844BC454E4438F44E"
            .parse()
            .unwrap();
        assert_eq!(a.as_str(), "0x742d35cc6634c0532925a3b844bc454e4438f44e");
        assert!("742d35cc6634c0532925a3b844bc454e4438f44e"
            .parse::<EvmAddress>()
            .is_err());
        assert!("0x1234".parse::<EvmAddress>().is_err());
        assert!("0xZZZZ35cc6634c0532925a3b844bc454e4438f44e"
            .parse::<EvmAddress>()
            .is_err());
    }

    #[test]
    fn tx_hash_must_be_64_hex_chars() {
        let ok = format!("0x{}", "ab".repeat(32));
        assert!(ok.parse::<TxHash>().is_ok());
        assert!("0x1234".parse::<TxHash>().is_err());
    }

    #[test]
    fn money_is_formatted_from_integers_not_floats() {
        assert_eq!(format_usdc(1_500_000), "1.500000");
        assert_eq!(format_usdc(50), "0.000050");
        assert_eq!(format_usdc(0), "0.000000");
        assert_eq!(format_usdc(-2_000_000), "-2.000000");
    }

    #[test]
    fn chain_names_are_case_insensitive() {
        assert_eq!(Chain::parse("base").unwrap(), Chain::Base);
        assert_eq!(Chain::parse("BASE").unwrap(), Chain::Base);
        assert!(Chain::parse("solana").is_err());
    }
}
