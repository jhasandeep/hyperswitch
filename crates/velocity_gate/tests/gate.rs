//! Behavioural tests for the velocity gate, through the public API only.

use velocity_gate::{
    evaluate, plan, Action, ConfigError, DeviceParts, Dimension, Outcome, Rule, Signals,
    StoreErrorPolicy, VelocityConfig,
};

fn rule(name: &str, dimensions: &[Dimension], max_attempts: u32, action: Action) -> Rule {
    Rule {
        name: name.to_owned(),
        dimensions: dimensions.to_vec(),
        window_secs: 300,
        max_attempts,
        action,
    }
}

fn config(rules: Vec<Rule>) -> VelocityConfig {
    VelocityConfig {
        enabled: true,
        on_store_error: StoreErrorPolicy::Allow,
        rules,
    }
}

fn signals() -> Signals {
    Signals::new(
        Some("fp_card_1"),
        Some("203.0.113.7"),
        DeviceParts {
            user_agent: Some("Mozilla/5.0 (X11; Linux)"),
            device_model: Some("pixel"),
            ..DeviceParts::default()
        },
    )
}

/// Plan, pretend every probe came back with `count`, evaluate.
fn run(cfg: &VelocityConfig, sig: &Signals, count: u64) -> velocity_gate::Decision {
    let plan = plan(cfg, sig);
    let counts = vec![Some(count); plan.probes.len()];
    evaluate(cfg, &plan, &counts)
}

fn burst_and_flood() -> VelocityConfig {
    config(vec![
        rule("card_burst", &[Dimension::Card], 3, Action::StepUp),
        rule("card_flood", &[Dimension::Card], 5, Action::Block),
    ])
}

// ---- happy path + decision boundary -----------------------------------------------------------

#[test]
fn escalates_allow_then_step_up_then_block_as_the_count_grows() {
    let cfg = burst_and_flood();
    let sig = signals();

    // `max_attempts` is inclusive: the 3rd attempt is still fine, the 4th is over.
    assert_eq!(run(&cfg, &sig, 1).outcome, Outcome::Allow);
    assert_eq!(run(&cfg, &sig, 3).outcome, Outcome::Allow);
    assert_eq!(run(&cfg, &sig, 4).outcome, Outcome::StepUp);
    assert_eq!(run(&cfg, &sig, 5).outcome, Outcome::StepUp);
    assert_eq!(run(&cfg, &sig, 6).outcome, Outcome::Block);
}

#[test]
fn most_severe_tripped_rule_wins_and_all_tripped_rules_are_listed() {
    let cfg = burst_and_flood();
    let decision = run(&cfg, &signals(), 9);

    assert_eq!(decision.outcome, Outcome::Block);
    let tripped: Vec<_> = decision.tripped_rules().map(|r| r.rule.as_str()).collect();
    assert_eq!(tripped, ["card_burst", "card_flood"]);
}

#[test]
fn trace_records_observed_count_and_limit_for_every_rule() {
    let decision = run(&burst_and_flood(), &signals(), 4);
    let burst = decision.rules.first();
    assert_eq!(burst.map(|r| (r.observed, r.max_attempts, r.tripped)), Some((Some(4), 3, true)));
    let flood = decision.rules.get(1);
    assert_eq!(flood.map(|r| (r.observed, r.max_attempts, r.tripped)), Some((Some(4), 5, false)));
}

// ---- counter keys -----------------------------------------------------------------------------

#[test]
fn different_cards_get_different_counters_and_same_card_gets_the_same_one() {
    let cfg = burst_and_flood();
    let other = Signals::new(Some("fp_card_2"), Some("203.0.113.7"), DeviceParts::default());

    let key_a = plan(&cfg, &signals()).probes.first().map(|p| p.key.clone());
    let key_a_again = plan(&cfg, &signals()).probes.first().map(|p| p.key.clone());
    let key_b = plan(&cfg, &other).probes.first().map(|p| p.key.clone());

    assert!(key_a.is_some());
    assert_eq!(key_a, key_a_again, "keys must be stable across calls");
    assert_ne!(key_a, key_b);
}

#[test]
fn rules_over_the_same_dimensions_do_not_share_a_counter() {
    let probes = plan(&burst_and_flood(), &signals()).probes;
    let keys: Vec<_> = probes.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys.first(), keys.get(1));
}

#[test]
fn multi_dimension_rule_counts_the_tuple_not_each_part() {
    let cfg = config(vec![rule("card_ip", &[Dimension::Card, Dimension::Ip], 1, Action::Block)]);
    let same_card_new_ip = Signals::new(Some("fp_card_1"), Some("198.51.100.9"), DeviceParts::default());

    let key_1 = plan(&cfg, &signals()).probes.first().map(|p| p.key.clone());
    let key_2 = plan(&cfg, &same_card_new_ip).probes.first().map(|p| p.key.clone());
    assert_ne!(key_1, key_2);
}

#[test]
fn counter_ttl_is_the_rule_window() {
    let mut r = rule("card_burst", &[Dimension::Card], 3, Action::StepUp);
    r.window_secs = 900;
    let probes = plan(&config(vec![r]), &signals()).probes;
    assert_eq!(probes.first().map(|p| p.ttl_secs), Some(900));
}

// ---- graceful degradation ---------------------------------------------------------------------

#[test]
fn rules_needing_a_missing_signal_are_skipped_not_tripped() {
    let cfg = config(vec![
        rule("card_burst", &[Dimension::Card], 3, Action::StepUp),
        rule("ip_spray", &[Dimension::Ip], 3, Action::Block),
        rule("device_spray", &[Dimension::Device], 3, Action::Block),
    ]);
    let no_ip_no_device = Signals::new(Some("fp_card_1"), None, DeviceParts::default());

    let plan = plan(&cfg, &no_ip_no_device);
    assert_eq!(plan.probes.len(), 1);
    assert_eq!(plan.skipped, ["ip_spray", "device_spray"]);

    let decision = evaluate(&cfg, &plan, &[Some(100)]);
    assert_eq!(decision.outcome, Outcome::StepUp, "only the evaluable rule applies");
    assert_eq!(decision.skipped, ["ip_spray", "device_spray"]);
}

#[test]
fn blank_signals_count_as_missing() {
    let sig = Signals::new(Some("  "), Some(""), DeviceParts { user_agent: Some(" "), ..DeviceParts::default() });
    assert!(plan(&burst_and_flood(), &sig).probes.is_empty());
}

#[test]
fn unreadable_counter_fails_open_by_default() {
    let cfg = burst_and_flood();
    let plan = plan(&cfg, &signals());
    let decision = evaluate(&cfg, &plan, &[None, None]);

    assert_eq!(decision.outcome, Outcome::Allow);
    assert!(decision.degraded);
}

#[test]
fn unreadable_counter_follows_the_configured_policy_as_a_floor() {
    let mut cfg = burst_and_flood();
    let plan = plan(&cfg, &signals());

    cfg.on_store_error = StoreErrorPolicy::StepUp;
    assert_eq!(evaluate(&cfg, &plan, &[None, None]).outcome, Outcome::StepUp);

    cfg.on_store_error = StoreErrorPolicy::Block;
    assert_eq!(evaluate(&cfg, &plan, &[None, Some(1)]).outcome, Outcome::Block);

    // the floor never *lowers* a tripped rule's verdict
    cfg.on_store_error = StoreErrorPolicy::Allow;
    assert_eq!(evaluate(&cfg, &plan, &[Some(99), None]).outcome, Outcome::StepUp);
}

#[test]
fn short_counts_slice_is_treated_as_failures_not_a_panic() {
    let cfg = burst_and_flood();
    let plan = plan(&cfg, &signals());
    let decision = evaluate(&cfg, &plan, &[]);
    assert!(decision.degraded);
    assert_eq!(decision.outcome, Outcome::Allow);
}

#[test]
fn plan_from_another_config_does_not_panic() {
    let big = burst_and_flood();
    let plan = plan(&big, &signals());
    let small = config(vec![rule("only", &[Dimension::Card], 3, Action::Block)]);
    let decision = evaluate(&small, &plan, &[Some(10), Some(10)]);
    assert!(decision.degraded);
}

#[test]
fn disabled_gate_plans_nothing_and_allows() {
    let mut cfg = burst_and_flood();
    cfg.enabled = false;
    let plan = plan(&cfg, &signals());
    assert!(plan.probes.is_empty());
    assert_eq!(evaluate(&cfg, &plan, &[]).outcome, Outcome::Allow);
    assert!(!evaluate(&cfg, &plan, &[]).degraded);
}

#[test]
fn huge_count_does_not_overflow() {
    assert_eq!(run(&burst_and_flood(), &signals(), u64::MAX).outcome, Outcome::Block);
}

// ---- PII hygiene ------------------------------------------------------------------------------

#[test]
fn keys_and_traces_never_contain_the_raw_ip_or_device_strings() {
    let cfg = config(vec![
        rule("ip_spray", &[Dimension::Ip], 1, Action::Block),
        rule("device_spray", &[Dimension::Device], 1, Action::Block),
    ]);
    let sig = signals();
    let plan = plan(&cfg, &sig);
    let decision = evaluate(&cfg, &plan, &[Some(2), Some(2)]);

    let dump = format!(
        "{}{}{:?}",
        serde_json::to_string(&plan).unwrap_or_default(),
        serde_json::to_string(&decision).unwrap_or_default(),
        sig
    );
    assert!(!dump.contains("203.0.113.7"));
    assert!(!dump.contains("Mozilla"));
    assert!(!dump.contains("pixel"));
    assert!(dump.contains("ip_spray"), "sanity: the dump does contain the rule names");
}

// ---- config -----------------------------------------------------------------------------------

#[test]
fn config_parses_from_json_with_safe_defaults() {
    let cfg: VelocityConfig = serde_json::from_str(
        r#"{ "enabled": true,
             "rules": [ { "name": "card_burst", "dimensions": ["card"],
                          "window_secs": 300, "max_attempts": 3, "action": "step_up" } ] }"#,
    )
    .unwrap_or_default();
    assert!(cfg.enabled);
    assert_eq!(cfg.on_store_error, StoreErrorPolicy::Allow);
    assert_eq!(cfg.rules.len(), 1);
    assert_eq!(cfg.validate(), Ok(()));
    assert!(!VelocityConfig::default().enabled);
}

#[test]
fn validation_rejects_rules_that_cannot_work() {
    let dup = config(vec![
        rule("a", &[Dimension::Card], 1, Action::Block),
        rule("a", &[Dimension::Ip], 1, Action::Block),
    ]);
    assert_eq!(dup.validate(), Err(ConfigError::DuplicateRuleName("a".to_owned())));

    let none = config(vec![rule("a", &[], 1, Action::Block)]);
    assert_eq!(none.validate(), Err(ConfigError::NoDimensions("a".to_owned())));

    let twice = config(vec![rule("a", &[Dimension::Ip, Dimension::Ip], 1, Action::Block)]);
    assert_eq!(twice.validate(), Err(ConfigError::DuplicateDimension("a".to_owned())));

    let mut zero = rule("a", &[Dimension::Ip], 1, Action::Block);
    zero.window_secs = 0;
    assert_eq!(config(vec![zero]).validate(), Err(ConfigError::ZeroWindow("a".to_owned())));

    assert_eq!(config(vec![rule("  ", &[Dimension::Ip], 1, Action::Block)]).validate(), Err(ConfigError::EmptyRuleName));
}

#[test]
fn longest_window_is_the_marker_ttl() {
    let mut slow = rule("slow", &[Dimension::Card], 1, Action::Block);
    slow.window_secs = 3600;
    let cfg = config(vec![rule("fast", &[Dimension::Card], 1, Action::Block), slow]);
    assert_eq!(cfg.longest_window_secs(), 3600);
    assert_eq!(VelocityConfig::default().longest_window_secs(), 0);
}
