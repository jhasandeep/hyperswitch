//! Rule configuration, deserialised from the `[velocity_gate]` table of the router config.

use std::{collections::HashSet, fmt};

use serde::{Deserialize, Serialize};

/// A thing we count attempts for. A rule counts the *tuple* of its dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Card,
    Ip,
    Device,
}

/// What a tripped rule asks for. Ordered by severity: `Block` outranks `StepUp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    StepUp,
    Block,
}

/// What to do when a counter cannot be read (e.g. Redis is down).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreErrorPolicy {
    /// Fail open: a broken counter store must not take payments down.
    #[default]
    Allow,
    StepUp,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Rule {
    /// Unique, stable name: part of the counter key and shown in traces.
    pub name: String,
    pub dimensions: Vec<Dimension>,
    /// Length of the counting window in seconds.
    pub window_secs: u32,
    /// The rule trips when the count *including the current attempt* exceeds this.
    pub max_attempts: u32,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct VelocityConfig {
    /// Master switch. When `false` nothing is counted and every payment is allowed.
    pub enabled: bool,
    pub on_store_error: StoreErrorPolicy,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    DuplicateRuleName(String),
    EmptyRuleName,
    NoDimensions(String),
    DuplicateDimension(String),
    ZeroWindow(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateRuleName(name) => write!(f, "velocity rule name `{name}` is used twice"),
            Self::EmptyRuleName => write!(f, "velocity rule has an empty name"),
            Self::NoDimensions(name) => write!(f, "velocity rule `{name}` has no dimensions"),
            Self::DuplicateDimension(name) => {
                write!(f, "velocity rule `{name}` lists a dimension twice")
            }
            Self::ZeroWindow(name) => write!(f, "velocity rule `{name}` has window_secs = 0"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl VelocityConfig {
    /// Reject configurations that would produce colliding counters or rules that can never work.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut names = HashSet::new();
        for rule in &self.rules {
            if rule.name.trim().is_empty() {
                return Err(ConfigError::EmptyRuleName);
            }
            if !names.insert(rule.name.as_str()) {
                return Err(ConfigError::DuplicateRuleName(rule.name.clone()));
            }
            if rule.dimensions.is_empty() {
                return Err(ConfigError::NoDimensions(rule.name.clone()));
            }
            let distinct: HashSet<_> = rule.dimensions.iter().collect();
            if distinct.len() != rule.dimensions.len() {
                return Err(ConfigError::DuplicateDimension(rule.name.clone()));
            }
            if rule.window_secs == 0 {
                return Err(ConfigError::ZeroWindow(rule.name.clone()));
            }
        }
        Ok(())
    }

    /// Longest window among the rules (how long an attempt marker must live), 0 if there are none.
    pub fn longest_window_secs(&self) -> u32 {
        self.rules
            .iter()
            .map(|rule| rule.window_secs)
            .max()
            .unwrap_or(0)
    }
}
