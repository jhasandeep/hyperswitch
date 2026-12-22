---
description: Show the cost-routing decision trace for a payment id from the router logs
argument-hint: <payment_id>
---
Run `docker compose -f docker-compose.yml -f docker-compose.cost-routing.yml logs hyperswitch-server`,
filter lines containing `cost_routing: decision` and `$ARGUMENTS`, strip ANSI colour codes, pretty-print the
`cost_routing_trace` JSON with `jq`, and explain in two sentences why the chosen connector won
(fee, success rate vs. floor, matched rule index).
