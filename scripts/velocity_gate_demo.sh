#!/usr/bin/env bash
# Velocity gate demo. Creates a merchant with one dummy connector, then sends payments that trip the
# thresholds in [velocity_gate] (config/docker_compose.toml) and shows what the gate did to each one.
#
# Prereqs: a running router on $HS_URL (default http://localhost:8080), curl, jq.
# Usage:   bash scripts/velocity_gate_demo.sh
set -euo pipefail

HS_URL="${HS_URL:-http://localhost:8080}"
ADMIN_KEY="${ADMIN_API_KEY:-test_admin}"
COMPOSE="${COMPOSE:-docker compose -f docker-compose.yml -f docker-compose.velocity-gate.yml}"
MERCHANT_ID="velocity_demo_$(date +%s)"
# Fresh merchant => fresh card fingerprints; fresh IPs per run => counters from earlier runs don't leak in.
RUN_OCTET=$(( $(date +%s) % 200 + 20 ))

for tool in curl jq; do
  command -v "$tool" >/dev/null || { echo "missing prerequisite: $tool" >&2; exit 1; }
done

# Admin routes (create merchant / api key) read `Authorization: admin-api-key=<key>`; merchant routes use `api-key:`.
ADMIN_AUTH="admin-api-key=$ADMIN_KEY"
api() { # api <METHOD> <PATH> <API_KEY | $ADMIN_AUTH> [JSON_BODY]  (fails on HTTP errors)
  local method="$1" path="$2" key="$3" body="${4:-}" hdr
  if [ "$key" = "$ADMIN_AUTH" ]; then hdr="Authorization: $key"; else hdr="api-key: $key"; fi
  local args=(-sS --fail-with-body -X "$method" "$HS_URL$path" -H "$hdr" -H "Content-Type: application/json")
  [ -n "$body" ] && args+=(-d "$body")
  curl "${args[@]}"
}

echo "==> waiting for router at $HS_URL"
for _ in $(seq 1 150); do
  curl -sf "$HS_URL/health" >/dev/null && break
  sleep 2
done
curl -sf "$HS_URL/health" >/dev/null || { echo "router did not become healthy" >&2; exit 1; }

echo "==> creating merchant $MERCHANT_ID with a dummy connector"
api POST /accounts "$ADMIN_AUTH" "{
  \"merchant_id\": \"$MERCHANT_ID\", \"merchant_name\": \"Velocity Gate Demo\",
  \"return_url\": \"https://example.com\",
  \"primary_business_details\": [{\"country\": \"US\", \"business\": \"default\"}]
}" >/dev/null
API_KEY=$(api POST "/api_keys/$MERCHANT_ID" "$ADMIN_AUTH" \
  '{"name":"velocity demo","description":"velocity gate demo","expiration":"never"}' | jq -r '.api_key')
PROFILE_ID=$(api GET "/account/$MERCHANT_ID/business_profile" "$API_KEY" | jq -r 'if type=="array" then .[0].profile_id else .profile_id end')
[ -n "$API_KEY" ] && [ -n "$PROFILE_ID" ] || { echo "could not obtain api key / profile" >&2; exit 1; }

api POST "/account/$MERCHANT_ID/connectors" "$API_KEY" "{
  \"connector_type\": \"payment_processor\", \"connector_name\": \"stripe_test\",
  \"profile_id\": \"$PROFILE_ID\", \"test_mode\": true, \"disabled\": false,
  \"connector_account_details\": {\"auth_type\": \"HeaderKey\", \"api_key\": \"demo_key\"},
  \"payment_methods_enabled\": [{\"payment_method\": \"card\", \"payment_method_types\": [
    {\"payment_method_type\": \"credit\", \"card_networks\": [\"Visa\", \"Mastercard\", \"AmericanExpress\", \"Discover\", \"JCB\"],
     \"minimum_amount\": 1, \"maximum_amount\": 99999999, \"recurring_enabled\": true,
     \"installment_payment_enabled\": false}]}]
}" >/dev/null

pay() { # pay <label> <card_number> <client_ip>
  local label="$1" card="$2" ip="$3" resp
  resp=$(curl -sS -X POST "$HS_URL/payments" -H "api-key: $API_KEY" -H "Content-Type: application/json" -d "{
    \"amount\": 6540, \"currency\": \"USD\", \"confirm\": true, \"capture_method\": \"automatic\",
    \"profile_id\": \"$PROFILE_ID\", \"authentication_type\": \"no_three_ds\",
    \"return_url\": \"https://example.com/return\",
    \"payment_method\": \"card\", \"payment_method_type\": \"credit\",
    \"payment_method_data\": {\"card\": {\"card_number\": \"$card\", \"card_exp_month\": \"03\",
      \"card_exp_year\": \"2030\", \"card_holder_name\": \"Demo\", \"card_cvc\": \"737\"}},
    \"browser_info\": {\"ip_address\": \"$ip\", \"user_agent\": \"Mozilla/5.0 (demo)\", \"accept_header\": \"text/html\",
      \"language\": \"en-US\", \"color_depth\": 24, \"screen_height\": 1080, \"screen_width\": 1920,
      \"time_zone\": 0, \"java_enabled\": true, \"java_script_enabled\": true}
  }")
  if jq -e '.error' >/dev/null 2>&1 <<<"$resp"; then
    VERDICT=blocked
    printf '%-44s -> BLOCKED  %s\n' "$label" "$(jq -r '.error.message' <<<"$resp")"
  elif [ "$(jq -r '.authentication_type' <<<"$resp")" = "three_ds" ]; then
    VERDICT=stepped_up
    printf '%-44s -> %-26s 3ds=FORCED  connector=%s\n' "$label" "$(jq -r '.status' <<<"$resp")" "$(jq -r '.connector' <<<"$resp")"
  else
    VERDICT=allowed
    printf '%-44s -> %-26s 3ds=no      connector=%s\n' "$label" "$(jq -r '.status' <<<"$resp")" "$(jq -r '.connector' <<<"$resp")"
  fi
}

FAILURES=0
expect() { # expect <expected verdict> (checks the verdict of the payment just sent)
  if [ "$VERDICT" != "$1" ]; then
    echo "   !! expected $1 but the gate did $VERDICT" >&2
    FAILURES=$((FAILURES + 1))
  fi
}

IP_A="203.0.113.$RUN_OCTET"
IP_B="198.51.100.$RUN_OCTET"
IP_C="192.0.2.$RUN_OCTET"

echo
echo "==> Scenario 1: the same card, 6 attempts (card_burst: >3 steps up, card_flood: >5 blocks)"
for n in 1 2 3 4 5 6; do
  pay "same card, attempt $n" 4111111111111111 "$IP_A"
  case $n in 1|2|3) expect allowed ;; 4|5) expect stepped_up ;; 6) expect blocked ;; esac
done

echo
echo "==> Scenario 2: card testing - 7 different cards from one IP (ip_spray: >6 blocks)"
# (The dummy connector only approves a few test cards, so several of these are declined - realistic for card testing;
#  the gate counts attempts, not outcomes.)
n=0
for card in 4242424242424242 4000056655665556 378282246310005 6011111111111117 3530111333300000 5105105105105100 4012888888881881; do
  n=$((n + 1)); pay "different card #$n from the same IP" "$card" "$IP_B"
  if [ "$n" -le 6 ]; then expect allowed; else expect blocked; fi
done

echo
echo "==> Control: an unrelated card from an unrelated IP is untouched"
pay "new card, new IP" 5555555555554444 "$IP_C"
expect allowed

echo
echo "==> why: decision traces from the router log (every step-up and block; observed/limit per rule)"
TRACES=$($COMPOSE logs --no-log-prefix --since 10m hyperswitch-server 2>/dev/null \
  | sed 's/\x1b\[[0-9;]*m//g' | grep "velocity_gate: decision" | grep -F "\"$MERCHANT_ID\"" \
  | jq -Rr 'fromjson? | .extra
      | (.velocity_trace | fromjson) as $t
      | select($t.outcome != "allow")
      | "\($t.outcome)\t\(.payment_id)\t" + ([$t.rules[]
          | "\(.rule)[\(.dimensions | join("+"))]=\(.observed)/\(.max_attempts)\(if .tripped then " TRIPPED" else "" end)"]
          | join("  "))' || true)
if [ -n "$TRACES" ]; then
  echo "$TRACES"
else
  echo "   !! no decision traces found; try: $COMPOSE logs hyperswitch-server | grep velocity_gate" >&2
  FAILURES=$((FAILURES + 1))
fi

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "PASS: the gate behaved as specified in every scenario"
else
  echo "FAIL: $FAILURES check(s) did not match the specification" >&2
  exit 1
fi
