# Notes for agents working on cost-aware routing
- Decision logic belongs in `crates/cost_routing` (pure, no I/O). Keep `crates/router` glue thin.
- Workspace lints forbid indexing, `as` casts, `expect`/`panic` in library code; follow them.
- Never put a full card number in a log, trace or test fixture that is serialised: `PaymentContext::new` truncates to the BIN.
- The router crate does NOT resolve on Windows (a pinned git dependency has a path with a trailing space);
  verify router changes through the `cost-routing` GitHub workflow, not locally.
- Spec first: update `docs/cost_aware_routing/SPEC.md` before changing behaviour.
