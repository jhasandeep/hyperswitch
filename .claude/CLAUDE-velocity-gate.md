# Notes for agents working on the velocity gate
- Decision logic belongs in `crates/velocity_gate` (pure, no I/O). Keep `crates/router` glue thin.
- Workspace lints forbid indexing, `as` casts and `expect`/`panic` in library code; follow them.
- Never put a raw PAN, IP or device string in a Redis key, log line or serialised trace. `Signals::new` hashes IP/device;
  the card signal is Hyperswitch's `fingerprint_id`.
- The router crate does NOT resolve on Windows (a pinned git dependency has a path with a trailing space);
  verify router changes through the `velocity-gate` GitHub workflow, not locally.
- Spec first: update `docs/velocity_gate/SPEC.md` before changing behaviour.
