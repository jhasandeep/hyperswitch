# Cost-aware routing — spec (written before the code)

## Goal
Among the connectors that the existing Hyperswitch routing + eligibility pipeline already
allows for a payment, put the **cheapest one first** for the tuple `(BIN, currency, amount)`,
**but only if its success rate is above a floor**. Cheapest-but-flaky must never win.

## Where it plugs in
`route_connector_v1_for_payments` (`crates/router/src/core/payments.rs`) builds `final_connectors`
(ordered list, after static/dynamic routing and MCA eligibility). We re-order that list just before
it is converted into `ConnectorData`. We never *add* a connector the pipeline did not already allow,
so eligibility, merchant config and straight-through routing stay authoritative.

Decision logic lives in a new dependency-light crate `crates/cost_routing` (pure, no I/O, no async)
so it is unit-testable without Postgres/Redis. `crates/router/src/core/payments/cost_routing.rs` is a
thin adapter: payment -> `PaymentContext`, `Decision` -> reordered list + trace log.

## Inputs
- `PaymentContext { currency, amount_minor, card_bin (first 6 digits only), card_network? }`
- `Vec<Candidate>` — connectors in their current order
- `CostRoutingConfig` — `enabled`, `min_success_rate`, `default_success_rate`, `fee_rules[]`, `success_rates{}`

## Fee model
A `FeeRule` = `connector` + optional filters (`currency`, `bin_prefix`, `min_amount`, `max_amount`)
+ price (`percent_bps`, `fixed_minor`). `fee = ceil(amount * bps / 10_000) + fixed` in minor units (i128 math).
If several rules match a connector, the **most specific** wins
(longest `bin_prefix` > currency set > amount band); on an exact specificity tie the first rule in config order wins.

## Decision algorithm (deterministic, total order)
1. `enabled == false` or invalid input (amount <= 0, empty candidates) -> **Passthrough** (original order).
2. Price each candidate; look up success rate (`success_rates[c]`, else `default_success_rate`).
3. Partition: `eligible` = priced AND rate >= floor; `below_floor`; `unpriced`.
4. `eligible` non-empty -> **CostOptimised**: sort by `(fee asc, success_rate desc, original index asc)`.
   Order out = `eligible` ++ `below_floor` (by success desc) ++ `unpriced` (original order).
   Non-eligible connectors stay at the tail so retries/fallbacks still have somewhere to go.
5. `eligible` empty but some candidate has a rate -> **SuccessFallback**: all candidates by `success_rate desc`
   (cost ignored — we are in damage-limitation mode), stable on original order.
6. Nothing priced and nothing known -> **Passthrough**.

## Trace
Every decision returns a `DecisionTrace` (inputs, per-candidate fee/rate/status, outcome, chosen) and is
logged as one structured line `cost_routing_decision`. Only the 6-digit BIN is recorded — never a PAN.

## Out of scope (deliberate)
- Live success rates (config baseline only; interface `SuccessRates` allows swapping in Hyperswitch's
  success-based routing scores later).
- FX normalisation across currencies, per-merchant fee schedules, persisting traces to the DB.

## Tests required
Happy path (cheapest eligible wins) · BIN/currency/amount specificity · floor excludes cheapest ·
all-below-floor degradation · unpriced connectors kept at tail · disabled / zero amount passthrough ·
tie-break determinism · i64::MAX amount does not overflow.
