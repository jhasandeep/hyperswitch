//! Adapter between the payments flow and the pure [`velocity_gate`] crate.
//!
//! The crate decides *which* counters matter and what their values mean; this file does the I/O
//! (Redis counters, retry de-duplication) and applies the verdict: force 3-D Secure, or fail the
//! attempt the same way the blocklist does. See `docs/velocity_gate/SPEC.md`.

use common_enums::MerchantDecision;
use error_stack::ResultExt;
use redis_interface::SetnxReply;
use router_env::logger;
use velocity_gate::{DeviceParts, Outcome, Plan, Signals, VelocityConfig};

use super::{OperationSessionGetters, OperationSessionSetters};
use crate::{
    core::errors::{self, RouterResult, StorageErrorExt},
    routes::{metrics, SessionState},
    types::{domain, storage},
    utils::crypto::{self, SignMessage},
};

/// Value stored under the per-attempt marker key; only its existence matters.
const SEEN_MARKER: &str = "1";

/// Evaluate the velocity rules for the attempt in `payment_data` and enforce the verdict.
///
/// Returns `Ok(())` when the payment may proceed (possibly with 3-D Secure forced on) and a
/// `PaymentBlockedError` when it must not. A no-op when the gate is disabled.
pub async fn enforce<F, D>(
    state: &SessionState,
    processor: &domain::Processor,
    payment_data: &mut D,
) -> RouterResult<()>
where
    F: Send + Clone + Sync,
    D: OperationSessionGetters<F> + OperationSessionSetters<F> + Send + Sync + Clone,
{
    let config = &state.conf.velocity_gate;
    if !config.enabled {
        return Ok(());
    }

    let card = card_signal::<F, D>(state, processor, payment_data).await;
    let signals = signals_for(payment_data.get_payment_attempt(), card.as_deref());
    let plan = velocity_gate::plan(config, &signals);
    let counts = observe(state, config, &plan, payment_data.get_payment_attempt()).await;
    let decision = velocity_gate::evaluate(config, &plan, &counts);

    record(payment_data.get_payment_attempt(), &decision);

    match decision.outcome {
        Outcome::Allow => Ok(()),
        Outcome::StepUp => {
            step_up(payment_data);
            Ok(())
        }
        Outcome::Block => block(state, processor, payment_data).await,
    }
}

/// Pseudonymous card signal: the PAN fingerprint when the blocklist path already computed one,
/// otherwise a local keyed hash.
///
/// The blocklist fingerprint is produced by a call to the card vault, which fails or is mocked in
/// many deployments (and `POST /payments` with `confirm=true` can skip it), and without a card
/// signal every per-card rule would be silently skipped. So when it is absent we compute an
/// HMAC-SHA512 of the card number keyed by the merchant's fingerprint secret (the same primitive
/// the card-testing guard uses). The PAN itself is never logged or stored; only the digest is.
async fn card_signal<F, D>(
    state: &SessionState,
    processor: &domain::Processor,
    payment_data: &D,
) -> Option<String>
where
    F: Send + Clone + Sync,
    D: OperationSessionGetters<F> + Send + Sync,
{
    if let Some(existing) = payment_data.get_payment_attempt().fingerprint_id.clone() {
        return Some(existing);
    }
    let domain::PaymentMethodData::Card(card) = payment_data.get_payment_method_data()? else {
        return None;
    };
    let secret =
        match crate::core::utils::get_merchant_fingerprint_secret(state, processor.get_account())
            .await
        {
            Ok(secret) => secret,
            Err(error) => {
                logger::warn!(?error, "velocity_gate: no fingerprint secret, card rules skipped");
                return None;
            }
        };
    match crypto::HmacSha512.sign_message(secret.as_bytes(), card.card_number.get_card_no().as_bytes())
    {
        Ok(digest) => Some(hex::encode(digest)),
        Err(error) => {
            logger::warn!(?error, "velocity_gate: card hash failed, card rules skipped");
            None
        }
    }
}

/// Pseudonymous signals for the attempt: the card digest from [`card_signal`], plus hashed
/// client IP / device taken from the request's `browser_info`.
fn signals_for(attempt: &storage::PaymentAttempt, card: Option<&str>) -> Signals {
    let browser_field = |name: &str| {
        attempt
            .browser_info
            .as_ref()
            .and_then(|browser_info| browser_info.get(name))
            .and_then(serde_json::Value::as_str)
    };
    Signals::new(
        card,
        browser_field("ip_address"),
        DeviceParts {
            user_agent: browser_field("user_agent"),
            device_model: browser_field("device_model"),
            os_type: browser_field("os_type"),
            os_version: browser_field("os_version"),
        },
    )
}

/// Post-increment counts for each probe in `plan`, `None` where Redis failed.
///
/// An attempt that was already counted (client retry, re-confirm) reads the counters without
/// incrementing them, so retries cannot push an honest customer over a threshold.
async fn observe(
    state: &SessionState,
    config: &VelocityConfig,
    plan: &Plan,
    attempt: &storage::PaymentAttempt,
) -> Vec<Option<u64>> {
    if plan.probes.is_empty() {
        return Vec::new();
    }
    let unavailable = || vec![None; plan.probes.len()];

    let redis_conn = match state.store.get_redis_conn() {
        Ok(redis_conn) => redis_conn,
        Err(error) => {
            logger::error!(?error, "velocity_gate: no redis connection, counters unavailable");
            return unavailable();
        }
    };

    let marker_key = format!(
        "velocity:seen:{}:{}",
        attempt.merchant_id.get_string_repr(),
        attempt.attempt_id
    );
    let first_time = match redis_conn
        .set_key_if_not_exists_with_expiry(
            &marker_key.as_str().into(),
            SEEN_MARKER,
            Some(i64::from(config.longest_window_secs())),
        )
        .await
    {
        Ok(reply) => matches!(reply, SetnxReply::KeySet),
        // If we cannot tell, count: an over-count is the safer error for a fraud control.
        Err(error) => {
            logger::warn!(?error, "velocity_gate: attempt marker failed, counting anyway");
            true
        }
    };

    let mut counts = Vec::with_capacity(plan.probes.len());
    for probe in &plan.probes {
        let key = probe.key.as_str().into();
        let count = if first_time {
            redis_conn
                .increment_key_with_expiry(&key, i64::from(probe.ttl_secs))
                .await
                .map(Some)
        } else {
            redis_conn.get_key::<Option<i64>>(&key).await
        };
        counts.push(match count {
            Ok(count) => count.and_then(|count| u64::try_from(count).ok()),
            Err(error) => {
                logger::error!(?error, rule_key = %probe.key, "velocity_gate: counter unavailable");
                None
            }
        });
    }
    counts
}

/// Force 3-D Secure unless the attempt already uses it.
fn step_up<F, D>(payment_data: &mut D)
where
    F: Send + Clone + Sync,
    D: OperationSessionGetters<F> + OperationSessionSetters<F> + Send + Sync + Clone,
{
    if payment_data.get_payment_attempt().authentication_type
        != Some(storage::enums::AuthenticationType::ThreeDs)
    {
        payment_data
            .set_authentication_type_in_attempt(Some(storage::enums::AuthenticationType::ThreeDs));
    }
}

/// Fail the intent and attempt (mirroring the blocklist) and return the blocked error.
async fn block<F, D>(
    state: &SessionState,
    processor: &domain::Processor,
    payment_data: &mut D,
) -> RouterResult<()>
where
    F: Send + Clone + Sync,
    D: OperationSessionGetters<F> + OperationSessionSetters<F> + Send + Sync + Clone,
{
    const MESSAGE: &str = "Payment blocked: too many recent attempts";

    state
        .store
        .update_payment_intent(
            payment_data.get_payment_intent().clone(),
            storage::PaymentIntentUpdate::RejectUpdate {
                status: common_enums::IntentStatus::Failed,
                merchant_decision: Some(MerchantDecision::Rejected.to_string()),
                updated_by: processor.get_account().storage_scheme.to_string(),
            },
            processor.get_key_store(),
            processor.get_storage_scheme(),
        )
        .await
        .to_not_found_response(errors::ApiErrorResponse::PaymentNotFound)
        .attach_printable("velocity_gate: failed to fail the payment intent")?;

    state
        .store
        .update_payment_attempt_with_attempt_id(
            payment_data.get_payment_attempt().clone(),
            storage::PaymentAttemptUpdate::BlocklistUpdate {
                status: common_enums::AttemptStatus::Failure,
                error_code: Some(Some("HE-04".to_string())),
                error_message: Some(Some(MESSAGE.to_string())),
                updated_by: processor.get_account().storage_scheme.to_string(),
            },
            processor.get_storage_scheme(),
            processor.get_key_store(),
        )
        .await
        .to_not_found_response(errors::ApiErrorResponse::PaymentNotFound)
        .attach_printable("velocity_gate: failed to fail the payment attempt")?;

    Err(errors::ApiErrorResponse::PaymentBlockedError {
        code: 200,
        message: MESSAGE.to_string(),
        status: "Failed".to_string(),
        reason: "VelocityLimitExceeded".to_string(),
    }
    .into())
}

/// One structured log line with the full decision, plus a counter.
fn record(attempt: &storage::PaymentAttempt, decision: &velocity_gate::Decision) {
    match serde_json::to_string(decision) {
        Ok(trace) => logger::info!(
            payment_id = %attempt.payment_id.get_string_repr(),
            attempt_id = %attempt.attempt_id,
            outcome = ?decision.outcome,
            velocity_trace = %trace,
            "velocity_gate: decision"
        ),
        Err(error) => logger::warn!(?error, "velocity_gate: failed to serialise decision"),
    }

    let outcome = match decision.outcome {
        Outcome::Allow => "allow",
        Outcome::StepUp => "step_up",
        Outcome::Block => "block",
    };
    let first_tripped = decision
        .tripped_rules()
        .next()
        .map_or("none", |rule| rule.rule.as_str())
        .to_owned();
    metrics::VELOCITY_GATE_DECISIONS.add(
        1,
        router_env::metric_attributes!(("outcome", outcome), ("rule", first_tripped)),
    );
}
