//! Velocity-based fraud gate.
//!
//! Counts payment attempts per (card, IP, device) tuple over a window and, when a rule's threshold is
//! exceeded, asks the caller to step up authentication or block the payment.
//!
//! The crate is pure: [`plan`] says which counters to increment, the caller increments them
//! (atomically, in whatever store it has), and [`evaluate`] turns the counts into a [`Decision`] with a
//! full trace. See `docs/velocity_gate/SPEC.md`.

mod config;
mod engine;
mod signals;

pub use config::{Action, ConfigError, Dimension, Rule, StoreErrorPolicy, VelocityConfig};
pub use engine::{evaluate, plan, Decision, Outcome, Plan, Probe, RuleTrace};
pub use signals::{DeviceParts, Signals};
