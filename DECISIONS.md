# DECISIONS — cost-aware routing

## What I built
Cheapest-connector-above-a-success-floor ordering for `(BIN, currency, amount)`, inside
`decide_connector`. Given the connectors the pipeline already allows, it prices each from a fee
schedule (`percent_bps` + fixed, filterable by currency / BIN prefix / amount band, most specific rule
wins), drops those below `min_success_rate` to the tail, and sorts the rest by `(fee, success desc,
original position)`. Every decision emits one JSON trace line and a Prometheus/OTel counter.
Spec: `docs/cost_aware_routing/SPEC.md` (committed before the code).

**Decision boundary and degradation**: eligible & priced → `cost_optimised`; priced but all below floor
→ `success_fallback` (trust success rate, ignore price); nothing priced / disabled / bad amount →
`passthrough` (original order). A corrupt (NaN) success rate counts as below the floor. A connector is
never added or removed — only re-ordered — so eligibility and MCA config stay authoritative.

## Why this shape
- **Pure crate + thin adapter.** Hyperswitch is ~5k files and needs Postgres+Redis to run; the logic
  that matters (fee math, floor, tie-breaks) lives in `crates/cost_routing` and is tested in 30 s with no
  infrastructure. The router change is one call in `decide_connector`.
- **Re-order, don't replace.** Plugging in after eligibility means I inherit Hyperswitch's
  connector/PM/currency filtering for free and the reordered tail doubles as the retry/fallback list.
- **Explicit merchant routing wins.** If the request carries straight-through routing I skip the
  re-order: a merchant who named a connector did not ask us to be clever.
- **Production instinct (PII + determinism).** The context type keeps at most the 6-digit BIN no matter
  what you pass in (tested with a full PAN), so a trace can never leak a card number. The function is
  pure, so a retry of the same payment gets the same decision — no flip-flopping between attempts.

## What I skipped (on purpose)
- **Live success rates.** Rates are config baselines. Hyperswitch already has success-based routing
  (`perform_success_based_routing`); feeding its scores in is the obvious next step but needs Redis/gRPC
  to demo, which would have cost the <10-minute run.
- **`GET /v1/payments/{id}/routing-trace`.** Trace is in logs only. Persisting it needs a storage choice
  (Redis TTL vs DB migration) I didn't want to make in a hurry.
- FX normalisation, per-merchant/profile fee schedules via the routing API, v2 API path, payouts.
- Load test (100 RPS / p99 < 200 ms): not run — see below.

## What's broken, hacky or unverified — read this first
- **I could not compile or run the router on my machine.** It is Windows without Docker/WSL, and the
  workspace does not even resolve on Windows (a pinned `connector-service` git dependency contains a file
  path with a trailing space). So: `cost_routing` was built and tested locally (20 tests green, then again
  in-workspace on CI with `--locked`); the router glue was type-checked **only by GitHub Actions**
  (`cost-routing.yml`, job *router type-check*), and `make demo` has **not been run end to end by me**.
  Status of those two is in the submission email, not here, because it changes after this file is written.
- `Cargo.lock` was patched by hand (3 lines for the new crate) for the same reason; `--locked` CI passing is
  the evidence it is right.
- BIN comes from `payment_method_data` only. Saved-card payments where the DSL input has no card data fall
  back to `unknown BIN`, so BIN-scoped rules never match them (the existing euclid input has an extra
  fallback through `payment_attempt.payment_method_data` that I did not copy).
- Amount is `get_total_amount()` (order + shipping + tax + surcharge). Fees are single-currency: a rule
  without `currency` applies to every currency at the same bps, which is only sane for percent-only rules.
- Config is global (one `[cost_routing]` table), not per merchant — acceptable for a demo, wrong for a platform.
- The metric label `connector` is bounded by the connector enum, but it is not exercised by any test.

## With another 4 hours
1. Feed `success_rates` from the existing success-based routing / a Redis sliding window, with a staleness
   cut-off that falls back to the baseline (the exact failure mode to test: stale stats must not pin a
   connector below the floor forever).
2. Persist the trace (Redis, 24 h TTL) and add `GET /v1/payments/{id}/routing-trace`; add the k6 load test
   (the decision is O(connectors × rules) pure computation, so the budget is dominated by the rest of
   `/payments`).
3. Per-profile fee schedules through the routing API + a dry-run endpoint ("what would we pick for this
   payment?") so finance can validate fee tables before enabling.
