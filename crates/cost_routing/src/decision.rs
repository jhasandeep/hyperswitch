//! The decision procedure and its trace.

use std::cmp::Ordering;

use serde::Serialize;

use crate::{CostRoutingConfig, PaymentContext};

/// Why the original order was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PassthroughReason {
    Disabled,
    NoCandidates,
    InvalidAmount,
    /// No candidate has a matching fee rule, so there is nothing to compare.
    NothingPriced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "reason", rename_all = "snake_case")]
pub enum Outcome {
    /// Cheapest connector above the success-rate floor was placed first.
    CostOptimised,
    /// Every priced connector is below the floor; ordered by success rate, cost ignored.
    SuccessFallback,
    /// Original order kept.
    Passthrough(PassthroughReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateStatus {
    /// Priced and at/above the success-rate floor.
    Eligible,
    /// Priced but below the floor; kept as a fallback behind the eligible ones.
    BelowFloor,
    /// No fee rule matched; kept as a fallback.
    Unpriced,
    /// Decision was a passthrough, so the candidate was not scored.
    NotEvaluated,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CandidateTrace {
    pub connector: String,
    /// Position in the list handed to [`decide`].
    pub original_index: usize,
    pub fee_minor: Option<i64>,
    /// Index into `CostRoutingConfig::fee_rules` of the rule that priced this candidate.
    pub matched_rule: Option<usize>,
    pub success_rate: f64,
    pub status: CandidateStatus,
}

/// Everything needed to explain a decision after the fact.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DecisionTrace {
    pub outcome: Outcome,
    pub context: PaymentContext,
    pub min_success_rate: f64,
    /// Candidates in their *final* order.
    pub candidates: Vec<CandidateTrace>,
}

impl DecisionTrace {
    /// Original indices in final order. Always a permutation of `0..candidates.len()`.
    pub fn order(&self) -> Vec<usize> {
        self.candidates.iter().map(|c| c.original_index).collect()
    }

    /// The connector that ended up first.
    pub fn chosen(&self) -> Option<&str> {
        self.candidates.first().map(|c| c.connector.as_str())
    }

    /// Re-order `items` (the same list that was passed to [`decide`]) to match this decision.
    ///
    /// If the trace does not describe `items` (different length, or an index out of range) the
    /// input is returned untouched: failing to optimise must never lose a connector.
    pub fn apply<T: Clone>(&self, items: Vec<T>) -> Vec<T> {
        let reordered: Vec<T> = self
            .candidates
            .iter()
            .filter_map(|c| items.get(c.original_index).cloned())
            .collect();
        if reordered.len() == items.len() {
            reordered
        } else {
            items
        }
    }
}

/// Re-order `connectors` (current priority order) for `ctx`.
pub fn decide(
    config: &CostRoutingConfig,
    ctx: &PaymentContext,
    connectors: &[&str],
) -> DecisionTrace {
    let passthrough = |reason: PassthroughReason, evaluated: Vec<CandidateTrace>| DecisionTrace {
        outcome: Outcome::Passthrough(reason),
        context: ctx.clone(),
        min_success_rate: config.min_success_rate,
        candidates: evaluated,
    };
    let unevaluated = || {
        connectors
            .iter()
            .enumerate()
            .map(|(original_index, name)| CandidateTrace {
                connector: (*name).to_owned(),
                original_index,
                fee_minor: None,
                matched_rule: None,
                success_rate: config.success_rate(name),
                status: CandidateStatus::NotEvaluated,
            })
            .collect::<Vec<_>>()
    };

    if !config.enabled {
        return passthrough(PassthroughReason::Disabled, unevaluated());
    }
    if connectors.is_empty() {
        return passthrough(PassthroughReason::NoCandidates, Vec::new());
    }
    if ctx.amount_minor <= 0 {
        return passthrough(PassthroughReason::InvalidAmount, unevaluated());
    }

    let mut eligible = Vec::new();
    let mut below_floor = Vec::new();
    let mut unpriced = Vec::new();
    for (original_index, name) in connectors.iter().enumerate() {
        let success_rate = config.success_rate(name);
        let priced = config.price(name, ctx);
        let mut candidate = CandidateTrace {
            connector: (*name).to_owned(),
            original_index,
            fee_minor: priced.map(|(_, fee)| fee),
            matched_rule: priced.map(|(rule, _)| rule),
            success_rate,
            status: CandidateStatus::Unpriced,
        };
        // `>=` is false for NaN, so a corrupt rate counts as below the floor.
        let bucket = match priced {
            None => &mut unpriced,
            Some(_) if success_rate >= config.min_success_rate => {
                candidate.status = CandidateStatus::Eligible;
                &mut eligible
            }
            Some(_) => {
                candidate.status = CandidateStatus::BelowFloor;
                &mut below_floor
            }
        };
        bucket.push(candidate);
    }

    if eligible.is_empty() && below_floor.is_empty() {
        let evaluated = unpriced;
        return passthrough(PassthroughReason::NothingPriced, evaluated);
    }

    let (outcome, candidates) = if eligible.is_empty() {
        // Damage limitation: nobody priced clears the floor, so trust success rate over price.
        let mut all: Vec<_> = below_floor.into_iter().chain(unpriced).collect();
        all.sort_by(by_success_then_position);
        (Outcome::SuccessFallback, all)
    } else {
        eligible.sort_by(|a, b| {
            a.fee_minor
                .cmp(&b.fee_minor)
                .then_with(|| by_success_then_position(a, b))
        });
        below_floor.sort_by(by_success_then_position);
        let ordered = eligible
            .into_iter()
            .chain(below_floor)
            .chain(unpriced)
            .collect();
        (Outcome::CostOptimised, ordered)
    };

    DecisionTrace {
        outcome,
        context: ctx.clone(),
        min_success_rate: config.min_success_rate,
        candidates,
    }
}

/// Higher success rate first; original position breaks exact ties so the result is total.
fn by_success_then_position(a: &CandidateTrace, b: &CandidateTrace) -> Ordering {
    b.success_rate
        .total_cmp(&a.success_rate)
        .then_with(|| a.original_index.cmp(&b.original_index))
}
