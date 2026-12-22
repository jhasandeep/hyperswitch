//! Behavioural tests for `cost_routing::decide`, through the public API only.

use std::collections::HashMap;

use cost_routing::{
    decide, CandidateStatus, CostRoutingConfig, FeeRule, Outcome, PassthroughReason,
    PaymentContext,
};

fn rule(connector: &str, bps: u32, fixed: i64) -> FeeRule {
    FeeRule {
        connector: connector.to_owned(),
        currency: None,
        bin_prefix: None,
        min_amount: None,
        max_amount: None,
        percent_bps: bps,
        fixed_minor: fixed,
    }
}

fn config(rules: Vec<FeeRule>, rates: &[(&str, f64)]) -> CostRoutingConfig {
    CostRoutingConfig {
        enabled: true,
        min_success_rate: 0.90,
        default_success_rate: 0.95,
        success_rates: rates
            .iter()
            .map(|(name, rate)| ((*name).to_owned(), *rate))
            .collect::<HashMap<_, _>>(),
        fee_rules: rules,
    }
}

fn usd(amount_minor: i64) -> PaymentContext {
    PaymentContext::new("USD", amount_minor, Some("411111"))
}

fn names(trace: &cost_routing::DecisionTrace) -> Vec<&str> {
    trace.candidates.iter().map(|c| c.connector.as_str()).collect()
}

// ---- happy path -------------------------------------------------------------------------------

#[test]
fn cheapest_eligible_connector_goes_first() {
    // 100.00 USD: stripe = ceil(290 bps) 290 + 30 = 320, adyen = 250 + 10 = 260
    let cfg = config(vec![rule("stripe", 290, 30), rule("adyen", 250, 10)], &[]);
    let trace = decide(&cfg, &usd(10_000), &["stripe", "adyen"]);

    assert_eq!(trace.outcome, Outcome::CostOptimised);
    assert_eq!(trace.chosen(), Some("adyen"));
    assert_eq!(names(&trace), ["adyen", "stripe"]);
    assert_eq!(trace.candidates.first().and_then(|c| c.fee_minor), Some(260));
    assert_eq!(trace.order(), [1, 0]);
}

// ---- decision boundary ------------------------------------------------------------------------

#[test]
fn cheapest_connector_below_success_floor_is_demoted() {
    let cfg = config(
        vec![rule("stripe", 290, 30), rule("adyen", 250, 10)],
        &[("adyen", 0.80), ("stripe", 0.97)],
    );
    let trace = decide(&cfg, &usd(10_000), &["adyen", "stripe"]);

    assert_eq!(trace.outcome, Outcome::CostOptimised);
    assert_eq!(names(&trace), ["stripe", "adyen"]);
    let adyen = trace.candidates.get(1);
    assert_eq!(adyen.map(|c| c.status), Some(CandidateStatus::BelowFloor));
}

#[test]
fn rate_exactly_at_floor_is_eligible() {
    let cfg = config(
        vec![rule("stripe", 290, 30), rule("adyen", 250, 10)],
        &[("adyen", 0.90)],
    );
    let trace = decide(&cfg, &usd(10_000), &["stripe", "adyen"]);
    assert_eq!(trace.chosen(), Some("adyen"));
}

#[test]
fn more_specific_rule_wins_for_matching_bin_only() {
    let mut rupay = rule("razorpay", 80, 0);
    rupay.bin_prefix = Some("60".to_owned());
    let cfg = config(vec![rule("razorpay", 200, 0), rupay, rule("stripe", 150, 0)], &[]);

    let rupay_card = PaymentContext::new("INR", 100_000, Some("608001"));
    let trace = decide(&cfg, &rupay_card, &["stripe", "razorpay"]);
    assert_eq!(trace.chosen(), Some("razorpay"));
    assert_eq!(trace.candidates.first().and_then(|c| c.matched_rule), Some(1));

    let visa = PaymentContext::new("INR", 100_000, Some("411111"));
    let trace = decide(&cfg, &visa, &["razorpay", "stripe"]);
    assert_eq!(trace.chosen(), Some("stripe"));
}

#[test]
fn amount_band_and_currency_filters_are_respected() {
    let mut small_usd = rule("adyen", 100, 0);
    small_usd.currency = Some("usd".to_owned()); // case-insensitive
    small_usd.max_amount = Some(5_000);
    let cfg = config(vec![small_usd, rule("adyen", 300, 0), rule("stripe", 200, 0)], &[]);

    // inside the band: 1% beats stripe's 2%
    assert_eq!(decide(&cfg, &usd(4_000), &["stripe", "adyen"]).chosen(), Some("adyen"));
    // above the band: falls back to adyen's 3% rule, stripe wins
    assert_eq!(decide(&cfg, &usd(6_000), &["adyen", "stripe"]).chosen(), Some("stripe"));
    // other currency: band rule does not apply either
    let eur = PaymentContext::new("EUR", 4_000, None);
    assert_eq!(decide(&cfg, &eur, &["adyen", "stripe"]).chosen(), Some("stripe"));
}

#[test]
fn bin_scoped_rule_never_matches_unknown_bin() {
    let mut scoped = rule("adyen", 1, 0);
    scoped.bin_prefix = Some("4".to_owned());
    let cfg = config(vec![scoped, rule("stripe", 200, 0)], &[]);
    let ctx = PaymentContext::new("USD", 10_000, None);
    let trace = decide(&cfg, &ctx, &["adyen", "stripe"]);
    assert_eq!(trace.chosen(), Some("stripe"));
}

#[test]
fn ties_are_broken_by_success_rate_then_original_position() {
    let cfg = config(
        vec![rule("a", 200, 0), rule("b", 200, 0), rule("c", 200, 0)],
        &[("a", 0.95), ("b", 0.99), ("c", 0.95)],
    );
    let trace = decide(&cfg, &usd(10_000), &["a", "b", "c"]);
    assert_eq!(names(&trace), ["b", "a", "c"]);
    // and it is stable across calls
    assert_eq!(decide(&cfg, &usd(10_000), &["a", "b", "c"]), trace);
}

// ---- graceful degradation ---------------------------------------------------------------------

#[test]
fn unpriced_connectors_stay_available_at_the_tail() {
    let cfg = config(vec![rule("stripe", 290, 30)], &[]);
    let trace = decide(&cfg, &usd(10_000), &["razorpay", "stripe", "paypal"]);

    assert_eq!(trace.outcome, Outcome::CostOptimised);
    assert_eq!(names(&trace), ["stripe", "razorpay", "paypal"]);
    assert_eq!(trace.candidates.get(1).map(|c| c.status), Some(CandidateStatus::Unpriced));
}

#[test]
fn when_every_priced_connector_is_below_floor_success_rate_decides() {
    let cfg = config(
        vec![rule("stripe", 290, 30), rule("adyen", 250, 10)],
        &[("stripe", 0.70), ("adyen", 0.50)],
    );
    let trace = decide(&cfg, &usd(10_000), &["adyen", "stripe"]);

    assert_eq!(trace.outcome, Outcome::SuccessFallback);
    assert_eq!(names(&trace), ["stripe", "adyen"]);
}

#[test]
fn nothing_priced_keeps_original_order() {
    let cfg = config(vec![rule("stripe", 290, 30)], &[]);
    let trace = decide(&cfg, &usd(10_000), &["adyen", "razorpay"]);

    assert_eq!(trace.outcome, Outcome::Passthrough(PassthroughReason::NothingPriced));
    assert_eq!(trace.order(), [0, 1]);
}

#[test]
fn disabled_config_is_a_passthrough() {
    let mut cfg = config(vec![rule("stripe", 290, 30), rule("adyen", 250, 10)], &[]);
    cfg.enabled = false;
    let trace = decide(&cfg, &usd(10_000), &["stripe", "adyen"]);

    assert_eq!(trace.outcome, Outcome::Passthrough(PassthroughReason::Disabled));
    assert_eq!(names(&trace), ["stripe", "adyen"]);
}

#[test]
fn non_positive_amount_is_a_passthrough() {
    let cfg = config(vec![rule("stripe", 290, 30), rule("adyen", 250, 10)], &[]);
    for amount in [0, -1, i64::MIN] {
        let trace = decide(&cfg, &usd(amount), &["stripe", "adyen"]);
        assert_eq!(trace.outcome, Outcome::Passthrough(PassthroughReason::InvalidAmount));
        assert_eq!(trace.order(), [0, 1]);
    }
}

#[test]
fn empty_candidate_list_does_not_panic() {
    let cfg = config(vec![rule("stripe", 290, 30)], &[]);
    let trace = decide(&cfg, &usd(10_000), &[]);
    assert_eq!(trace.outcome, Outcome::Passthrough(PassthroughReason::NoCandidates));
    assert_eq!(trace.chosen(), None);
}

#[test]
fn corrupt_nan_success_rate_counts_as_below_floor() {
    let cfg = config(
        vec![rule("stripe", 290, 30), rule("adyen", 1, 0)],
        &[("adyen", f64::NAN)],
    );
    let trace = decide(&cfg, &usd(10_000), &["adyen", "stripe"]);
    assert_eq!(trace.chosen(), Some("stripe"));
}

#[test]
fn huge_amount_saturates_instead_of_overflowing() {
    let cfg = config(vec![rule("stripe", 10_000, i64::MAX), rule("adyen", 1, 0)], &[]);
    let trace = decide(&cfg, &usd(i64::MAX), &["stripe", "adyen"]);
    assert_eq!(trace.chosen(), Some("adyen"));
    let stripe_fee = trace.candidates.get(1).and_then(|c| c.fee_minor);
    assert_eq!(stripe_fee, Some(i64::MAX));
}

// ---- invariants / hygiene ---------------------------------------------------------------------

#[test]
fn order_is_always_a_permutation_of_the_input() {
    let cfg = config(
        vec![rule("a", 100, 0), rule("b", 50, 0)],
        &[("b", 0.1), ("c", 0.99)],
    );
    let input = ["a", "b", "c", "b"];
    let trace = decide(&cfg, &usd(10_000), &input);
    let mut order = trace.order();
    order.sort_unstable();
    assert_eq!(order, [0, 1, 2, 3]);
}

#[test]
fn apply_reorders_arbitrary_items_and_never_loses_one() {
    let cfg = config(vec![rule("stripe", 290, 30), rule("adyen", 250, 10)], &[]);
    let trace = decide(&cfg, &usd(10_000), &["stripe", "adyen"]);

    assert_eq!(trace.apply(vec!["S", "A"]), ["A", "S"]);
    // a list of a different length than the one decided on is returned unchanged
    assert_eq!(trace.apply(vec!["S", "A", "X"]), ["S", "A", "X"]);
    assert_eq!(trace.apply(vec!["only"]), ["only"]);
}

#[test]
fn context_never_retains_more_than_the_bin() {
    let ctx = PaymentContext::new("USD", 100, Some("4111 1111 1111 1111"));
    assert_eq!(ctx.card_bin.as_deref(), Some("411111"));
    assert_eq!(PaymentContext::new("USD", 100, Some("")).card_bin, None);
    assert_eq!(PaymentContext::new("USD", 100, Some("abc")).card_bin, None);
}

#[test]
fn trace_serialises_without_the_full_card_number() {
    let cfg = config(vec![rule("stripe", 290, 30)], &[]);
    let ctx = PaymentContext::new("USD", 10_000, Some("4111111111111111"));
    let json = serde_json::to_string(&decide(&cfg, &ctx, &["stripe"])).unwrap_or_default();
    assert!(json.contains("411111"));
    assert!(!json.contains("4111111111"));
    assert!(json.contains("cost_optimised"));
}

#[test]
fn config_deserialises_from_partial_json_with_safe_defaults() {
    let cfg: CostRoutingConfig = serde_json::from_str(
        r#"{ "enabled": true,
             "fee_rules": [ { "connector": "stripe", "percent_bps": 290, "fixed_minor": 30 } ] }"#,
    )
    .unwrap_or_default();
    assert!(cfg.enabled);
    assert!((cfg.min_success_rate - 0.90).abs() < f64::EPSILON);
    assert_eq!(cfg.fee_rules.len(), 1);
    assert!(!CostRoutingConfig::default().enabled);
}
