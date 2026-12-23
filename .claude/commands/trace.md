---
description: Show the velocity gate decision traces for a payment id from the router logs
argument-hint: <payment_id>
---
Run `docker compose -f docker-compose.yml -f docker-compose.velocity-gate.yml logs hyperswitch-server`,
keep lines containing `velocity_gate: decision` and `$ARGUMENTS`, strip ANSI codes, pretty-print the
`velocity_trace` JSON with `jq`, and explain in two sentences which rule tripped (observed vs max_attempts)
and why the outcome was allow / step_up / block.
