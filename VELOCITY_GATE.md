# Velocity-based fraud gate on Hyperswitch

Counts payment attempts per **card**, **IP** and **device** (and combinations) over a time window and,
when a threshold is exceeded, **steps up** to 3-D Secure or **blocks** the payment before any connector
is called. Card testing and credential stuffing look like velocity long before they look like chargebacks.

Spec: [docs/velocity_gate/SPEC.md](docs/velocity_gate/SPEC.md) · Trade-offs and known gaps: [DECISIONS.md](DECISIONS.md)

## 1. Run the tests (no Docker, ~30 s)

```bash
make velocity-gate-test        # = cargo test -p velocity_gate
```

Needs a Rust toolchain (`rustup`, stable). 19 tests: threshold boundary, severity ordering, per-tuple
counter keys, missing signals, Redis-down policy, PII hygiene, config validation.

## 2. See it block real requests (Docker, a few minutes)

Prerequisites: Docker (Compose v2), `curl`, `jq`.

```bash
git clone https://github.com/jhasandeep/hyperswitch-cost-routing hyperswitch-velocity-gate
cd hyperswitch-velocity-gate
make demo
```

`make demo` starts Postgres, Redis and the router (prebuilt fork image from GHCR, no Rust build),
creates a merchant with a dummy test connector (no PSP keys needed), sends payments that trip the
rules and **checks the outcome of every one**, exiting non-zero if the gate misbehaves. Tear down with
`make demo-down`. To build the image from your checkout: `make demo-build` (slow, 30+ min cold).

Expected output (thresholds in `[velocity_gate]` of `config/docker_compose.toml`, window 5 min):

| Scenario | Attempts | What the gate does |
|---|---|---|
| Same card | 1–3 | allowed |
| | 4–5 | `card_burst` trips → **3DS forced** (`authentication_type=three_ds`; the dummy connector approves without a real challenge) |
| | 6 | `card_flood` trips → **blocked** (`PaymentBlockedError`, reason `VelocityLimitExceeded`) |
| 7 different cards, one IP | 1–6 | allowed (each card is new) |
| | 7 | `ip_spray` trips → **blocked** |
| Unrelated card + IP | 1 | untouched — counters are per tuple |

## 3. Reading a decision

Every evaluated payment logs one line (`velocity_gate: decision`) with a JSON trace:

```json
{"outcome":"step_up","degraded":false,"skipped":["device_spray"],
 "rules":[{"rule":"card_burst","dimensions":["card"],"window_secs":300,"max_attempts":3,
           "observed":4,"tripped":true,"action":"step_up"}]}
```

```bash
docker compose -f docker-compose.yml -f docker-compose.velocity-gate.yml logs hyperswitch-server | grep "velocity_gate: decision"
```

Metric: `VELOCITY_GATE_DECISIONS{outcome,rule}`.

## Configuration

```toml
[velocity_gate]
enabled = true                  # default false: nothing is counted, nothing changes
on_store_error = "allow"        # Redis down: allow (fail open, default) | step_up | block

[[velocity_gate.rules]]
name = "card_ip"                # unique; part of the counter key
dimensions = ["card", "ip"]     # card | ip | device — the tuple is counted
window_secs = 300
max_attempts = 3                # trips when the count including this attempt is > 3
action = "step_up"              # step_up | block
```

A rule whose signals are missing from the request (e.g. no `browser_info.ip_address`) is **skipped**,
not tripped. Invalid rule tables (duplicate names, no dimensions, zero window) stop the router at startup.

## Where the code is

| Path | What |
|---|---|
| `crates/velocity_gate/` | pure decision engine + tests (no I/O) |
| `crates/router/src/core/payments/velocity_guard.rs` | adapter: Redis counters, retry de-duplication, apply 3DS / block, log, metric |
| `crates/router/src/core/payments.rs` | the one-line hook after `blocklist_guard` |
| `scripts/velocity_gate_demo.sh` | self-checking end-to-end demo |
