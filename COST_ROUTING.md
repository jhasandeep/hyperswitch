# Cost-aware routing on Hyperswitch

Pick the **cheapest connector** for the `(BIN, currency, amount)` of a payment — but only among
connectors whose success rate clears a floor. Cheap-but-flaky never wins; if nothing clears the floor
the system falls back to "highest success rate", and if it has no data it leaves routing alone.

Spec: [docs/cost_aware_routing/SPEC.md](docs/cost_aware_routing/SPEC.md) · Trade-offs: [DECISIONS.md](DECISIONS.md)

## 1. Run the tests (no Docker, ~30 s)

```bash
make cost-routing-test        # = cargo test -p cost_routing
```

Needs a Rust toolchain (`rustup`, stable). 20 tests: happy path, BIN / currency / amount-band
specificity, success-floor boundary, degradation modes, tie-breaks, overflow, PAN hygiene.

## 2. See it route real requests (Docker, a few minutes)

Prerequisites: Docker (with Compose v2), `curl`, `jq`.

```bash
git clone https://github.com/jhasandeep/hyperswitch-cost-routing && cd hyperswitch-cost-routing
make demo
```

`make demo` starts Postgres, Redis and the router (prebuilt fork image from GHCR — no Rust build),
creates a merchant with three dummy connectors (`stripe_test`, `fauxpay`, `pretendpay`; no PSP keys
needed), sends four payments and prints the connector each one was routed to plus the decision trace.
Tear down with `make demo-down`. To build the image from your checkout instead: `make demo-build`
(slow: 30+ min cold).

Expected output (amounts in USD; fees come from `[cost_routing]` in `config/docker_compose.toml`):

| Payment | Winner | Why |
|---|---|---|
| Visa $100 | `fauxpay` | 2.5% + 10 = 260 beats stripe 2.9% + 30 = 320 |
| Mastercard $100 | `stripe_test` | BIN prefix `5` makes fauxpay 3.2% + 10 = 330 |
| Visa $2000 | `stripe_test` | volume tier 2.2% + 30 beats fauxpay |
| Visa $50 | `fauxpay` | `pretendpay` is cheapest (1.5%) but its 0.80 success rate is under the 0.90 floor |

Without cost routing the first-created connector (`stripe_test`) would win all four.

## 3. Try it by hand

```bash
curl -s localhost:8080/payments -H "api-key: $API_KEY" -H 'Content-Type: application/json' -d '{
  "amount": 10000, "currency": "USD", "confirm": true, "profile_id": "'$PROFILE_ID'",
  "payment_method": "card", "payment_method_type": "credit",
  "payment_method_data": {"card": {"card_number": "4111111111111111", "card_exp_month": "03",
    "card_exp_year": "2030", "card_holder_name": "Demo", "card_cvc": "737"}}}' | jq '{payment_id, connector, status}'

docker compose -f docker-compose.yml -f docker-compose.cost-routing.yml logs hyperswitch-server | grep "cost_routing: decision"
```

The log line carries one JSON trace: inputs (currency, amount, 6-digit BIN), every candidate's fee,
success rate, matched rule and status (`eligible` / `below_floor` / `unpriced`), the outcome
(`cost_optimised` / `success_fallback` / `passthrough`) and the final order.

## Configuration

```toml
[cost_routing]
enabled = true              # default false: routing is untouched unless you opt in
min_success_rate = 0.90     # connectors below this never win on price
default_success_rate = 0.95 # used for connectors with no entry below
[cost_routing.success_rates]
stripe_test = 0.97
[[cost_routing.fee_rules]]  # first match by specificity: longer bin_prefix > currency > amount band
connector = "stripe_test"
currency = "USD"            # optional filters: currency, bin_prefix, min_amount, max_amount
percent_bps = 290           # 2.90%
fixed_minor = 30            # + 0.30
```

## Where the code is

| Path | What |
|---|---|
| `crates/cost_routing/` | pure decision engine + tests (no I/O) |
| `crates/router/src/core/payments/cost_aware_routing.rs` | adapter: payment → context, reorder, log, metric |
| `crates/router/src/core/payments.rs` (`decide_connector`) | the 6-line hook |
| `scripts/cost_routing_demo.sh` | end-to-end demo |
| metric `COST_ROUTING_DECISIONS{outcome,connector}` | decisions per outcome and chosen connector |
