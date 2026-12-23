#!/usr/bin/env bash
# Cost-aware routing demo: configures a merchant with three dummy connectors, sends four payments
# and shows which connector each one was routed to, plus the decision trace from the router log.
#
# Prereqs: a running router on $HS_URL (default http://localhost:8080), curl, jq.
# Usage:   scripts/cost_routing_demo.sh
set -euo pipefail

HS_URL="${HS_URL:-http://localhost:8080}"
ADMIN_KEY="${ADMIN_API_KEY:-test_admin}"
COMPOSE="${COMPOSE:-docker compose -f docker-compose.yml -f docker-compose.cost-routing.yml}"
MERCHANT_ID="cost_demo_$(date +%s)"

for tool in curl jq; do
  command -v "$tool" >/dev/null || { echo "missing prerequisite: $tool" >&2; exit 1; }
done

api() { # api <METHOD> <PATH> <API_KEY> [JSON_BODY]
  local method="$1" path="$2" key="$3" body="${4:-}"
  local args=(-sS --fail-with-body -X "$method" "$HS_URL$path" -H "api-key: $key" -H "Content-Type: application/json")
  [ -n "$body" ] && args+=(-d "$body")
  curl "${args[@]}"
}

echo "==> waiting for router at $HS_URL"
for _ in $(seq 1 150); do
  curl -sf "$HS_URL/health" >/dev/null && break
  sleep 2
done
curl -sf "$HS_URL/health" >/dev/null || { echo "router did not become healthy" >&2; exit 1; }

echo "==> creating merchant $MERCHANT_ID"
api POST /accounts "$ADMIN_KEY" "{
  \"merchant_id\": \"$MERCHANT_ID\", \"merchant_name\": \"Cost Routing Demo\",
  \"return_url\": \"https://example.com\",
  \"primary_business_details\": [{\"country\": \"US\", \"business\": \"default\"}]
}" >/dev/null

API_KEY=$(api POST "/api_keys/$MERCHANT_ID" "$ADMIN_KEY" \
  '{"name":"cost demo","description":"cost routing demo","expiration":"never"}' | jq -r '.api_key')
PROFILE_ID=$(api GET "/account/$MERCHANT_ID/business_profile" "$API_KEY" | jq -r 'if type=="array" then .[0].profile_id else .profile_id end')
[ -n "$API_KEY" ] && [ -n "$PROFILE_ID" ] || { echo "could not obtain api key / profile" >&2; exit 1; }

# Connector creation order is the *baseline* order: without cost routing, stripe_test would always win.
for connector in stripe_test fauxpay pretendpay; do
  echo "==> adding connector $connector"
  api POST "/account/$MERCHANT_ID/connectors" "$API_KEY" "{
    \"connector_type\": \"payment_processor\", \"connector_name\": \"$connector\",
    \"profile_id\": \"$PROFILE_ID\", \"test_mode\": true, \"disabled\": false,
    \"connector_account_details\": {\"auth_type\": \"HeaderKey\", \"api_key\": \"demo_key\"},
    \"payment_methods_enabled\": [{\"payment_method\": \"card\", \"payment_method_types\": [
      {\"payment_method_type\": \"credit\", \"card_networks\": [\"Visa\", \"Mastercard\"],
       \"minimum_amount\": 1, \"maximum_amount\": 99999999, \"recurring_enabled\": true,
       \"installment_payment_enabled\": false}]}]
  }" >/dev/null
done

pay() { # pay <label> <amount_minor> <card_number>
  local label="$1" amount="$2" card="$3" resp
  resp=$(api POST /payments "$API_KEY" "{
    \"amount\": $amount, \"currency\": \"USD\", \"confirm\": true, \"capture_method\": \"automatic\",
    \"profile_id\": \"$PROFILE_ID\", \"authentication_type\": \"no_three_ds\",
    \"payment_method\": \"card\", \"payment_method_type\": \"credit\",
    \"payment_method_data\": {\"card\": {\"card_number\": \"$card\", \"card_exp_month\": \"03\",
      \"card_exp_year\": \"2030\", \"card_holder_name\": \"Demo\", \"card_cvc\": \"737\"}}
  }")
  printf '%-34s -> connector=%-12s status=%-10s payment_id=%s\n' "$label" \
    "$(jq -r '.connector // "?"' <<<"$resp")" "$(jq -r '.status' <<<"$resp")" "$(jq -r '.payment_id' <<<"$resp")"
}

echo
echo "==> payments (expected winner in brackets)"
pay "Visa  \$100  [fauxpay: cheaper]"        10000  4111111111111111
pay "Mastercard \$100 [stripe_test: BIN rule]" 10000  5555555555554444
pay "Visa  \$2000 [stripe_test: volume tier]" 200000 4111111111111111
pay "Visa  \$50   [fauxpay; pretendpay<floor]" 5000  4111111111111111

echo
echo "==> decision traces from the router log (pretendpay is always cheapest but below the success floor)"
$COMPOSE logs --no-log-prefix --since 5m hyperswitch-server 2>/dev/null \
  | grep "cost_routing: decision" | sed 's/\x1b\[[0-9;]*m//g' | tail -n 4 || \
  echo "(could not read router logs; run: $COMPOSE logs hyperswitch-server | grep cost_routing)"
