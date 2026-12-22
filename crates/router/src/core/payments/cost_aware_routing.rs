//! Adapter between the payments routing pipeline and the pure [`cost_routing`] crate.
//!
//! The decision logic lives in `crates/cost_routing`; this file only (1) extracts the facts about
//! the payment, (2) re-orders the connector list the pipeline already produced, and (3) emits the
//! decision trace and a metric. See `docs/cost_aware_routing/SPEC.md`.

use api_models::routing::RoutableConnectorChoice;
use cost_routing::{decide, CostRoutingConfig, DecisionTrace, Outcome, PaymentContext};
use router_env::logger;

use crate::{core::routing::PaymentsDslInput, routes::metrics};

/// Build the facts cost-aware routing needs. Only the 6-digit BIN is extracted from the card,
/// never the PAN (enforced again by [`PaymentContext::new`]).
fn payment_context(input: &PaymentsDslInput<'_>) -> PaymentContext {
    let card_iin = input
        .payment_method_data
        .and_then(|payment_method_data| payment_method_data.get_card_iin());
    PaymentContext::new(
        input.currency.to_string(),
        input.payment_attempt.get_total_amount().get_amount_as_i64(),
        card_iin.as_deref(),
    )
}

/// Put the cheapest connector (above the success-rate floor) first.
///
/// Never adds or drops a connector, so eligibility and merchant configuration stay authoritative.
/// A no-op (and no log line) when the feature is disabled.
pub fn apply(
    config: &CostRoutingConfig,
    input: &PaymentsDslInput<'_>,
    connectors: Vec<RoutableConnectorChoice>,
) -> Vec<RoutableConnectorChoice> {
    if !config.enabled {
        return connectors;
    }

    let names: Vec<String> = connectors
        .iter()
        .map(|choice| choice.connector.to_string())
        .collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();

    let trace = decide(config, &payment_context(input), &name_refs);
    record(input, &trace);
    trace.apply(connectors)
}

fn record(input: &PaymentsDslInput<'_>, trace: &DecisionTrace) {
    match serde_json::to_string(trace) {
        Ok(trace_json) => logger::info!(
            payment_id = %input.payment_attempt.payment_id.get_string_repr(),
            chosen = ?trace.chosen(),
            cost_routing_trace = %trace_json,
            "cost_routing: decision"
        ),
        Err(error) => logger::warn!(?error, "cost_routing: failed to serialise decision trace"),
    }

    let outcome = match trace.outcome {
        Outcome::CostOptimised => "cost_optimised",
        Outcome::SuccessFallback => "success_fallback",
        Outcome::Passthrough(_) => "passthrough",
    };
    metrics::COST_ROUTING_DECISIONS.add(
        1,
        router_env::metric_attributes!(
            ("outcome", outcome),
            ("connector", trace.chosen().unwrap_or("none").to_owned())
        ),
    );
}
