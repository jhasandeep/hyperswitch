//! Configuration and fee model for cost-aware routing.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::PaymentContext;

const BPS_DENOMINATOR: i128 = 10_000;

/// Top level settings, deserialised from the `[cost_routing]` table of the router config.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CostRoutingConfig {
    /// Master switch. When `false` the connector order is left untouched.
    pub enabled: bool,
    /// A connector only competes on price if its success rate is `>=` this value (0.0 - 1.0).
    pub min_success_rate: f64,
    /// Success rate assumed for a connector that has no entry in `success_rates`.
    pub default_success_rate: f64,
    /// Baseline success rates keyed by connector name (e.g. `stripe`).
    pub success_rates: HashMap<String, f64>,
    /// Fee schedule. A connector without any matching rule is "unpriced".
    pub fee_rules: Vec<FeeRule>,
}

impl Default for CostRoutingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_success_rate: 0.90,
            default_success_rate: 0.95,
            success_rates: HashMap::new(),
            fee_rules: Vec::new(),
        }
    }
}

impl CostRoutingConfig {
    /// Success rate for `connector`, falling back to `default_success_rate`.
    pub fn success_rate(&self, connector: &str) -> f64 {
        self.success_rates
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(connector))
            .map_or(self.default_success_rate, |(_, rate)| *rate)
    }

    /// Cheapest-specific matching rule for `connector`: `(index into fee_rules, fee in minor units)`.
    pub fn price(&self, connector: &str, ctx: &PaymentContext) -> Option<(usize, i64)> {
        self.fee_rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.connector.eq_ignore_ascii_case(connector))
            .filter_map(|(idx, rule)| rule.specificity(ctx).map(|spec| (spec, idx, rule)))
            // Highest specificity wins; `max_by_key` keeps the *last* maximum, so compare on
            // `Reverse(idx)` to make the first rule in config order win a tie.
            .max_by_key(|(spec, idx, _)| (*spec, std::cmp::Reverse(*idx)))
            .map(|(_, idx, rule)| (idx, rule.fee(ctx.amount_minor)))
    }
}

/// One line of a connector's price list, with optional applicability filters.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct FeeRule {
    pub connector: String,
    /// ISO currency code; rule applies to every currency when absent.
    #[serde(default)]
    pub currency: Option<String>,
    /// Rule applies only if the card BIN starts with this prefix.
    #[serde(default)]
    pub bin_prefix: Option<String>,
    /// Inclusive lower bound of the amount band, in minor units.
    #[serde(default)]
    pub min_amount: Option<i64>,
    /// Inclusive upper bound of the amount band, in minor units.
    #[serde(default)]
    pub max_amount: Option<i64>,
    /// Percentage fee in basis points (100 bps = 1%).
    #[serde(default)]
    pub percent_bps: u32,
    /// Flat fee in minor units.
    #[serde(default)]
    pub fixed_minor: i64,
}

/// Ordering key for rule precedence: longer BIN prefix, then currency pinned, then amount band.
type Specificity = (usize, bool, bool);

impl FeeRule {
    /// `None` if the rule does not apply to `ctx`, otherwise how specific the match is.
    fn specificity(&self, ctx: &PaymentContext) -> Option<Specificity> {
        let bin_len = match (&self.bin_prefix, &ctx.card_bin) {
            (None, _) => 0,
            (Some(prefix), Some(bin)) if bin.starts_with(prefix.as_str()) => prefix.len(),
            // A BIN-scoped rule can never match a payment whose BIN is unknown.
            (Some(_), _) => return None,
        };
        let currency_pinned = match &self.currency {
            None => false,
            Some(currency) if currency.eq_ignore_ascii_case(&ctx.currency) => true,
            Some(_) => return None,
        };
        let amount_ok = self.min_amount.is_none_or(|min| ctx.amount_minor >= min)
            && self.max_amount.is_none_or(|max| ctx.amount_minor <= max);
        if !amount_ok {
            return None;
        }
        let band_pinned = self.min_amount.is_some() || self.max_amount.is_some();
        Some((bin_len, currency_pinned, band_pinned))
    }

    /// `ceil(amount * bps / 10_000) + fixed`, computed in `i128` so it cannot overflow,
    /// then saturated into `i64`.
    pub fn fee(&self, amount_minor: i64) -> i64 {
        let percent = (i128::from(amount_minor) * i128::from(self.percent_bps) + BPS_DENOMINATOR
            - 1)
            / BPS_DENOMINATOR;
        let total = percent + i128::from(self.fixed_minor);
        i64::try_from(total).unwrap_or(if total.is_negative() {
            i64::MIN
        } else {
            i64::MAX
        })
    }
}
