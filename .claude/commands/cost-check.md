---
description: Run the cost-aware routing checks (tests, config sanity) and summarise failures
---
Verify the cost-aware routing work end to end. Do these in order and stop at the first failure:

1. `cargo test -p cost_routing` — report the pass/fail count; on failure show the failing test and the
   minimal fix, do not weaken an assertion to make it pass.
2. Confirm `config/docker_compose.toml` `[cost_routing]` still deserialises (run the `config_deserialises_*`
   test, or parse it with the `toml` crate in a scratch example).
3. `git grep -n "cost_routing" -- crates/router/src` and confirm the only call site is
   `decide_connector` in `core/payments.rs`, guarded by `has_straight_through_routing`.
4. Remind me which parts are NOT verified locally (router compile, docker demo) and link the latest
   `gh run list --workflow cost-routing.yml` result.
