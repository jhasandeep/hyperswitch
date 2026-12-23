//! Cost-aware connector ordering.
//!
//! Given the connectors a payment is already allowed to use (in their current priority order),
//! [`decide`] returns a new order with the cheapest connector first - provided its success rate
//! clears a floor. The function is pure and deterministic: same inputs, same output, so retries of
//! the same payment never flip-flop. See `docs/cost_aware_routing/SPEC.md`.

mod config;
mod decision;

pub use config::{CostRoutingConfig, FeeRule};
pub use decision::{
    decide, CandidateStatus, CandidateTrace, DecisionTrace, Outcome, PassthroughReason,
};

use serde::Serialize;

/// Number of leading card digits retained. Six is the classic BIN; we never keep more so that
/// nothing derived from a [`PaymentContext`] can leak a PAN into logs.
pub const BIN_LENGTH: usize = 6;

/// The facts about a payment that cost-aware routing looks at.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PaymentContext {
    pub currency: String,
    pub amount_minor: i64,
    /// First [`BIN_LENGTH`] digits of the card, if known.
    pub card_bin: Option<String>,
}

impl PaymentContext {
    /// `card_number_or_bin` may be a full PAN or an ISIN/BIN; only leading digits are kept
    /// (at most [`BIN_LENGTH`]) so the PAN cannot be retained by accident.
    pub fn new(
        currency: impl Into<String>,
        amount_minor: i64,
        card_number_or_bin: Option<&str>,
    ) -> Self {
        let card_bin = card_number_or_bin
            .map(|raw| {
                raw.chars()
                    .filter(char::is_ascii_digit)
                    .take(BIN_LENGTH)
                    .collect::<String>()
            })
            .filter(|bin| !bin.is_empty());
        Self {
            currency: currency.into(),
            amount_minor,
            card_bin,
        }
    }
}
