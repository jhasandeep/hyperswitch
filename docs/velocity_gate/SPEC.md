# Velocity-based fraud gate — spec (written before the code)

## Goal
Before a payment is sent to a connector, count how often the same **card**, **IP** and **device**
(and combinations of them) have attempted payments in a recent window. When a configured threshold is
exceeded, **step up** authentication (force 3-D Secure) or **block** the payment. Card testing,
credential stuffing and single-source floods all show up as velocity before they show up as chargebacks.

## Where it plugs in
`call_connector_service_prerequisite`-style code in `crates/router/src/core/payments.rs`, directly
after `blocklist_guard(...)`. That is the earliest point where (a) the card fingerprint has been
computed, (b) the connector is not yet called, and (c) we can still fail the attempt or change the
authentication type. The blocklist is the closest existing analogue; we mirror its failure handling.

Decision logic lives in a new dependency-light crate `crates/velocity_gate` (pure: no I/O, no async).
`crates/router/src/core/payments/velocity_guard.rs` is the adapter: payment -> `Signals`, run the
Redis counters, apply the outcome (set 3DS / fail the attempt), log a trace, emit a metric.

## Signals (pseudonymised — nothing raw is ever stored or logged)
- **card**: `payment_attempt.fingerprint_id` (Hyperswitch's per-merchant HMAC of the PAN) when the blocklist path set it, otherwise a local HMAC-SHA512 of the PAN keyed by the merchant's fingerprint secret. The PAN is never stored or logged.
- **ip**: `browser_info.ip_address`, SHA-256'd before it is used in a key or a log line.
- **device**: SHA-256 of `user_agent` + `device_model` + `os_type` + `os_version` — a coarse fingerprint
  (there is no true device id in the API); good enough to separate a botnet UA from a real one.
A missing signal means rules that need it are **skipped** (not treated as zero, not as an error).

## Rules
```toml
[[velocity_gate.rules]]
name = "card_burst"        # unique; part of the counter key
dimensions = ["card"]      # one or more of card | ip | device; the *tuple* is counted
window_secs = 300
max_attempts = 3           # trips when the count INCLUDING this attempt is > max_attempts
action = "step_up"         # step_up | block
```
A rule with several dimensions counts the combination (e.g. `["card","ip"]` = this card from this IP).
Counters are Redis keys `velocity:{rule}:{sha256(values)}` with TTL = `window_secs`, incremented
atomically with `increment_key_with_expiry` (window starts at the first attempt and resets when the key
expires — a fixed window, not a true sliding one; see DECISIONS.md).

## Decision (pure, deterministic)
1. `enabled = false` -> **Allow** (no Redis calls at all).
2. For each rule whose dimensions are all present, produce a **probe** (key, ttl).
3. The adapter increments each probe and passes back `Result<count, ()>` per probe.
4. A rule *trips* when `count > max_attempts`. Outcome = the most severe tripped action
   (`Block` > `StepUp` > `Allow`). Every tripped rule is listed in the trace.
5. A counter that **errors** does not trip anything; the decision is marked `degraded` and
   `on_store_error` (`allow` default | `step_up` | `block`) is applied as a floor. Redis being down must
   never silently take payments down unless the operator explicitly chose fail-closed.

## Idempotency
Counting the same attempt twice (client retry, re-confirm) would inflate counters and block honest
customers. The adapter marks each attempt with `SET NX velocity:seen:{attempt_id}` (TTL = longest
window); an attempt seen before reads the counters but does **not** increment them.

## Application of the outcome
- `StepUp`: set the attempt's authentication type to `three_ds` (only if it was `no_three_ds`).
- `Block`: fail the intent + attempt exactly like the blocklist (`HE-03`-style error, reason
  `VelocityLimitExceeded`) and return `PaymentBlockedError`; the connector is never called.

## Out of scope (deliberate)
- Sliding-window accuracy, per-merchant/profile rule sets (config is global), allow-lists/VIP cards,
  a decision-trace endpoint, ML scoring, persistence of trips for analysts.

## Tests required (pure crate)
Under/at/over threshold boundary · most-severe-wins · multi-dimension keys differ per tuple · missing
signal skips rule · store error degrades per `on_store_error` · disabled = no probes · keys/traces
contain no raw IP/device/PAN · key stability (same input -> same key) · config parsing & validation
(empty dimensions, zero window, duplicate rule names rejected).
