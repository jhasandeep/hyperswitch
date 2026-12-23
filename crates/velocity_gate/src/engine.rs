//! Planning (which counters to touch) and deciding (what the counts mean). Pure: no I/O.

use serde::Serialize;

use crate::{signals::sha256_hex, Action, Dimension, Signals, StoreErrorPolicy, VelocityConfig};

/// Prefix of every counter key; the Redis layer adds its own tenant prefix on top.
const KEY_PREFIX: &str = "velocity";

/// One counter the caller must increment (atomically, with `ttl_secs` set on first creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Probe {
    /// Index into `VelocityConfig::rules`.
    pub rule_index: usize,
    pub key: String,
    pub ttl_secs: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Plan {
    pub probes: Vec<Probe>,
    /// Rules that could not be evaluated because a needed signal was missing.
    pub skipped: Vec<String>,
}

/// The gate's verdict, ordered by severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Allow,
    StepUp,
    Block,
}

impl From<Action> for Outcome {
    fn from(action: Action) -> Self {
        match action {
            Action::StepUp => Self::StepUp,
            Action::Block => Self::Block,
        }
    }
}

impl From<StoreErrorPolicy> for Outcome {
    fn from(policy: StoreErrorPolicy) -> Self {
        match policy {
            StoreErrorPolicy::Allow => Self::Allow,
            StoreErrorPolicy::StepUp => Self::StepUp,
            StoreErrorPolicy::Block => Self::Block,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleTrace {
    pub rule: String,
    pub dimensions: Vec<Dimension>,
    pub window_secs: u32,
    pub max_attempts: u32,
    /// Count including this attempt; `None` if the counter could not be read.
    pub observed: Option<u64>,
    pub tripped: bool,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub outcome: Outcome,
    /// `true` if at least one counter could not be read and `on_store_error` was applied.
    pub degraded: bool,
    pub rules: Vec<RuleTrace>,
    pub skipped: Vec<String>,
}

impl Decision {
    pub fn tripped_rules(&self) -> impl Iterator<Item = &RuleTrace> {
        self.rules.iter().filter(|rule| rule.tripped)
    }
}

/// Decide which counters to bump for these `signals`. Empty when the gate is disabled.
pub fn plan(config: &VelocityConfig, signals: &Signals) -> Plan {
    let mut plan = Plan::default();
    if !config.enabled {
        return plan;
    }
    for (rule_index, rule) in config.rules.iter().enumerate() {
        match signals.tuple(&rule.dimensions) {
            Some(tuple) => plan.probes.push(Probe {
                rule_index,
                key: format!("{KEY_PREFIX}:{}:{}", rule.name, sha256_hex(&tuple)),
                ttl_secs: rule.window_secs,
            }),
            None => plan.skipped.push(rule.name.clone()),
        }
    }
    plan
}

/// Turn observed counts into a verdict. `counts[i]` is the post-increment value for
/// `plan.probes[i]`, or `None` if that counter failed (a short slice counts as failures).
pub fn evaluate(config: &VelocityConfig, plan: &Plan, counts: &[Option<u64>]) -> Decision {
    let mut outcome = Outcome::Allow;
    let mut degraded = false;
    let mut rules = Vec::with_capacity(plan.probes.len());

    for (position, probe) in plan.probes.iter().enumerate() {
        let Some(rule) = config.rules.get(probe.rule_index) else {
            // A plan built from a different config: treat as an unreadable counter, never panic.
            degraded = true;
            continue;
        };
        let observed = counts.get(position).copied().flatten();
        let tripped = observed.is_some_and(|count| count > u64::from(rule.max_attempts));
        if observed.is_none() {
            degraded = true;
        }
        if tripped {
            outcome = outcome.max(Outcome::from(rule.action));
        }
        rules.push(RuleTrace {
            rule: rule.name.clone(),
            dimensions: rule.dimensions.clone(),
            window_secs: rule.window_secs,
            max_attempts: rule.max_attempts,
            observed,
            tripped,
            action: rule.action,
        });
    }

    if degraded {
        outcome = outcome.max(Outcome::from(config.on_store_error));
    }

    Decision {
        outcome,
        degraded,
        rules,
        skipped: plan.skipped.clone(),
    }
}
