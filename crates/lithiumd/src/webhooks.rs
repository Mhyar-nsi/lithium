//! Repository webhook receiver with signature verification and replay protection.

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Duration, Utc};
use hmac::{Hmac, Mac};
use lithium_core::model::Trigger;
use lithium_core::LithiumError;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::constant_time_eq;
use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

enum SignatureCheck {
    Valid,
    Invalid,
    Missing,
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn verify_hmac(secret: &str, body: &[u8], provided_hex: &str) -> bool {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    let expected = hex::encode(mac.finalize().into_bytes());
    constant_time_eq(expected.as_bytes(), provided_hex.trim().as_bytes())
}

fn signature(headers: &HeaderMap, secret: &str, body: &[u8]) -> (SignatureCheck, String) {
    // GitHub: X-Hub-Signature-256: sha256=<hex>
    if let Some(value) = header(headers, "x-hub-signature-256") {
        let provided = value.strip_prefix("sha256=").unwrap_or(value);
        let valid = verify_hmac(secret, body, provided);
        return (
            if valid {
                SignatureCheck::Valid
            } else {
                SignatureCheck::Invalid
            },
            value.to_string(),
        );
    }
    // Gitea: X-Gitea-Signature (hex HMAC-SHA256) or X-Hub-Signature.
    if let Some(value) = header(headers, "x-gitea-signature") {
        let valid = verify_hmac(secret, body, value);
        return (
            if valid {
                SignatureCheck::Valid
            } else {
                SignatureCheck::Invalid
            },
            value.to_string(),
        );
    }
    if let Some(value) = header(headers, "x-hub-signature") {
        let provided = value.strip_prefix("sha1=").unwrap_or(value);
        // SHA-1 signatures are not accepted; repositories must use SHA-256.
        let valid = verify_hmac(secret, body, provided);
        return (
            if valid {
                SignatureCheck::Valid
            } else {
                SignatureCheck::Invalid
            },
            value.to_string(),
        );
    }
    // GitLab: X-Gitlab-Token is the shared secret itself.
    if let Some(value) = header(headers, "x-gitlab-token") {
        let valid = constant_time_eq(value.as_bytes(), secret.as_bytes());
        return (
            if valid {
                SignatureCheck::Valid
            } else {
                SignatureCheck::Invalid
            },
            value.to_string(),
        );
    }
    (SignatureCheck::Missing, String::new())
}

fn delivery_id(headers: &HeaderMap, body: &[u8]) -> String {
    for name in [
        "x-github-delivery",
        "x-gitea-delivery",
        "x-gitlab-event-uuid",
    ] {
        if let Some(value) = header(headers, name) {
            if !value.is_empty() && value.len() <= 128 {
                return value.to_string();
            }
        }
    }
    // Without a provider delivery id, derive one from the payload digest.
    let digest = Sha256::digest(body);
    format!("sha256:{}", hex::encode(digest))
}

fn is_push_event(headers: &HeaderMap) -> bool {
    if let Some(event) = header(headers, "x-github-event") {
        return event == "push";
    }
    if let Some(event) = header(headers, "x-gitea-event") {
        return event == "push";
    }
    if let Some(event) = header(headers, "x-gitlab-event") {
        return event == "Push Hook" || event == "push";
    }
    // No event header: accept signed payloads and rely on the ref check.
    true
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

/// `POST /webhooks/{app_id}` — trigger a deployment for a push event.
pub async fn receive(
    State(state): State<AppState>,
    AxumPath(app_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let app = match state.db.get_application(&app_id) {
        Ok(app) => app,
        Err(_) => {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": "application not found" }),
            )
        }
    };
    let secret = match state.db.get_webhook_secret(&app_id) {
        Ok(Some(secret)) => secret,
        Ok(None) => {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": "webhooks are not enabled for this application" }),
            )
        }
        Err(_) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "cannot read webhook configuration" }),
            )
        }
    };
    match signature(&headers, &secret, &body) {
        (SignatureCheck::Valid, _) => {}
        (SignatureCheck::Invalid, _) => {
            tracing::warn!(app = %app_id, "rejected webhook with invalid signature");
            let _ = state.db.add_audit(
                "webhook",
                "webhook.rejected",
                &format!("app={app_id} reason=invalid_signature"),
            );
            return json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "invalid signature" }),
            );
        }
        (SignatureCheck::Missing, _) => {
            return json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "missing webhook signature" }),
            );
        }
    }
    if !is_push_event(&headers) {
        return json_response(
            StatusCode::OK,
            json!({ "status": "ignored", "reason": "event is not a push" }),
        );
    }
    // Branch filter when the payload carries a ref.
    if let Ok(payload) = serde_json::from_slice::<Value>(&body) {
        if let Some(reference) = payload.get("ref").and_then(Value::as_str) {
            let expected = format!("refs/heads/{}", app.branch);
            if reference != expected {
                return json_response(
                    StatusCode::OK,
                    json!({ "status": "ignored", "reason": "push is for a different branch" }),
                );
            }
        }
    } else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "payload is not valid JSON" }),
        );
    }

    // Replay protection: a delivery id is accepted once.
    let delivery = delivery_id(&headers, &body);
    match state.db.record_webhook_delivery(&app_id, &delivery) {
        Ok(true) => {}
        Ok(false) => {
            return json_response(
                StatusCode::ACCEPTED,
                json!({ "status": "duplicate", "message": "delivery already processed" }),
            )
        }
        Err(_) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "cannot record webhook delivery" }),
            )
        }
    }
    // Bound the delivery table: remove entries older than 48 hours.
    let cutoff = Utc::now() - Duration::hours(48);
    if let Err(error) = state.db.prune_webhook_deliveries(cutoff) {
        tracing::warn!(%error, "cannot prune webhook deliveries");
    }

    match state
        .engine
        .enqueue(&app_id, Trigger::Webhook, &format!("webhook:{app_id}"))
    {
        Ok(deployment) => {
            if let Err(error) = state.db.add_audit(
                "webhook",
                "deployment.queued",
                &format!("app={app_id} deployment={} trigger=webhook", deployment.id),
            ) {
                tracing::warn!(%error, "cannot write audit event");
            }
            json_response(
                StatusCode::ACCEPTED,
                json!({ "status": "queued", "deployment_id": deployment.id }),
            )
        }
        Err(LithiumError::Conflict(message)) if message.contains("already in progress") => {
            // Do not consume the delivery id: a later provider redelivery must
            // be able to trigger a deployment once the active one finishes.
            let _ = state.db.remove_webhook_delivery(&app_id, &delivery);
            json_response(
                StatusCode::ACCEPTED,
                json!({ "status": "already_deploying", "message": message }),
            )
        }
        Err(error) => {
            let _ = state.db.remove_webhook_delivery(&app_id, &delivery);
            tracing::warn!(app = %app_id, %error, "webhook deployment could not be queued");
            json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "deployment could not be queued" }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &str, body: &[u8]) -> String {
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        hex::encode(mac.finalize().into_bytes())
    }

    #[test]
    fn verifies_hmac_signatures() {
        let body = b"{\"ref\":\"refs/heads/main\"}";
        let signature = sign("topsecret", body);
        assert!(verify_hmac("topsecret", body, &signature));
        assert!(!verify_hmac("topsecret", body, "deadbeef"));
        assert!(!verify_hmac("other", body, &signature));
    }

    #[test]
    fn recognizes_provider_headers() {
        let body = b"{}";
        let signature_value = format!("sha256={}", sign("s", body));
        let mut headers = HeaderMap::new();
        headers.insert("x-hub-signature-256", signature_value.parse().unwrap());
        assert!(matches!(
            signature(&headers, "s", body).0,
            SignatureCheck::Valid
        ));
        assert!(matches!(
            signature(&headers, "wrong", body).0,
            SignatureCheck::Invalid
        ));

        let mut headers = HeaderMap::new();
        headers.insert("x-gitlab-token", "secret-token".parse().unwrap());
        assert!(matches!(
            signature(&headers, "secret-token", body).0,
            SignatureCheck::Valid
        ));
        assert!(matches!(
            signature(&headers, "other", body).0,
            SignatureCheck::Invalid
        ));

        let headers = HeaderMap::new();
        assert!(matches!(
            signature(&headers, "s", body).0,
            SignatureCheck::Missing
        ));
    }

    #[test]
    fn delivery_ids_are_stable_and_bounded() {
        let mut headers = HeaderMap::new();
        headers.insert("x-github-delivery", "abc-123".parse().unwrap());
        assert_eq!(delivery_id(&headers, b"body"), "abc-123");
        let headers = HeaderMap::new();
        let id = delivery_id(&headers, b"body");
        assert_eq!(id, delivery_id(&headers, b"body"));
        assert!(id.starts_with("sha256:"));
    }

    #[test]
    fn events_are_classified() {
        let mut headers = HeaderMap::new();
        headers.insert("x-github-event", "ping".parse().unwrap());
        assert!(!is_push_event(&headers));
        headers.insert("x-github-event", "push".parse().unwrap());
        assert!(is_push_event(&headers));
        assert!(is_push_event(&HeaderMap::new()));
    }
}
