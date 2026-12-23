# DECISIONS — velocity-based fraud gate for Hyperswitch

One page. Spec first (`docs/velocity_gate/SPEC.md`, committed before any code), then code, then demo.

## What I built
A pre-connector gate in the payments flow (`crates/router/src/core/payments/velocity_guard.rs`, hooked in right after
`blocklist_guard`). For each attempt it counts activity per **card fingerprint**, **client IP** and **device** over a
fixed window, evaluates a configurable rule table, and returns `allow`, `step_up` (force 3DS) or
`block` (reject with `VelocityLimitExceeded`, same path as blocklist rejects). The decision logic is a **pure crate**
(`crates/velocity_gate`) with no I/O, so it is tested without Redis or a router: 19 tests.

Every decision logs a JSON trace (rule, count, limit, action, degraded?) and bumps `VELOCITY_GATE_DECISIONS{outcome,rule}`.
IPs/devices are SHA-256 hashed before they reach Redis or a log. Cards are identified by a per-merchant keyed HMAC, computed
locally when the vault call gives none (the demo exposed this: card rules silently never fired). The PAN is never stored or logged.

## Why this, and the overlap
I built cost-aware routing first, then replaced it with the fraud gate (history kept; first attempt on branch `attempt-1`): it
has more real decisions to make (store outage, retries, spoofable signals). Hyperswitch already ships a `CardTestingGuard`
(per-profile, counts *failures*, block-only). Mine counts all attempts and adds IP/device, step-up, a rule table, a fail policy,
retry de-duplication and a trace.

## Production-instinct choices
- **Idempotent counting:** a per-attempt `SET NX` marker means a retried/replayed request reads counters without incrementing
  (no self-inflicted retry storm / double count).
- **Fail policy is explicit:** `on_store_error = allow | step_up | block` (default `allow`: a Redis blip must not take payments
  down). The trace is flagged `degraded` when it applies.
- **No PII in keys, logs or traces** (asserted by a test).
- Config is validated at startup (duplicate rule names, zero window, no dimensions → router refuses to boot).

## What I skipped (on purpose)
Per-profile/per-merchant thresholds (global config only) · sliding-window counters (fixed window) · a trace *endpoint*
(logs + a metric instead) · load test / 100 RPS · dashboards · decay of block decisions · v2 API path.

## What is broken, hacky or unproven — read this
- **Fixed window:** anchored at the first attempt, so up to ~2× the limit can pass across a boundary.
- **Marker + counter are separate Redis ops** (not one atomic script); a crash between them can under- or over-count by one.
- **IP comes from client-supplied `browser_info`** → spoofable, and shared-NAT users can false-positive. Device = coarse UA hash.
- **Step-up only helps if the connector honours 3DS.** The dummy test connector may ignore it; the demo asserts the
  *attempt's* `authentication_type`, not that a real challenge happened.
- **The published image is a `dev`-profile build.** Release/LTO builds were OOM-killed on free runners. Dev builds overflow
  the default 2 MiB stack on the payments flow (found by the smoke run), so the compose overlay sets `RUST_MIN_STACK`.
  Don't ship that image.
- **No local router build:** my machine is Windows and the full workspace can't resolve there (a pinned git dependency has a
  path with a trailing space). Router code was type-checked and built **only in GitHub Actions**; the pure crate's tests ran
  locally *and* in CI.
- **Upstream compose is broken at this commit** and I worked around it in `docker-compose.velocity-gate.yml` rather than
  editing upstream files: bash-only loop under `sh`, a `diesel.toml` that needs `patch`, and missing `payment_callback`
  seed rows. These are upstream bugs, not mine, but the demo depends on the workarounds.
- `Cargo.lock` was patched by hand (same Windows limitation); CI's `--locked` build confirms it is valid.

## How the demo is verified
`make demo` asserts every outcome in three scenarios and exits non-zero on a mismatch. Against an image without the gate it
fails as expected (run `51295639579`), so a pass is not accidental.

## With 4 more hours
1. Sliding-window (or two-bucket) counters via one Lua script → closes the boundary burst and the marker race.
2. Per-profile rules through Hyperswitch's config/superposition instead of global TOML.
3. `GET /velocity/trace/{payment_id}` backed by a short-TTL Redis list; Prometheus panel + 100 RPS `k6` run.
4. Release build on a bigger runner; drop the stack workaround.
5. Shadow mode (`action = log_only`) so rules can be tuned on real traffic before they block anyone.
