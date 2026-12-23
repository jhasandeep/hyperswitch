---
description: Run the velocity gate checks (tests, config sanity) and summarise failures
---
Verify the velocity gate work end to end. Do these in order and stop at the first failure:

1. `cargo test -p velocity_gate` - report pass/fail counts; on failure show the failing test and the
   minimal fix, never weaken an assertion to make it pass.
2. Confirm the `[velocity_gate]` table in `config/docker_compose.toml` still passes
   `VelocityConfig::validate` (parse it with the `toml` crate in a scratch example).
3. `git grep -n "velocity_guard" -- crates/router/src` - the only call site must be
   `call_connector_service_prerequisites` in `core/payments.rs`, directly after `blocklist_guard`.
4. Remind me which parts are NOT verified locally (router compile, docker demo) and show the latest
   `gh run list --workflow velocity-gate.yml` and `velocity-gate-demo.yml` results.
