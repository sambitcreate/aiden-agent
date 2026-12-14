//! Port of `main/services/peer-pairing-client.ts`: requester-side pairing-request handshake
//! (create -> commit check -> reveal -> match code -> long-poll -> open grant -> install, with
//! guaranteed DELETE withdrawal on any non-installed exit).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_crypto::{
    MatchCodeInput, OsRandom, PAIRING_NONCE_BYTES, RandomSource, generate_pairing_request_key_pair,
    pairing_request_commitment, pairing_request_match_code,
};
use aiden_remote_host::pairing_requests::sanitize_pairing_request_device_name;
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use crate::bootstrap::{PeerBootstrapClient, PeerBootstrapRequest};
use crate::pairing::{PeerPairingRequestGrant, open_peer_pairing_request_grant, parse_iso_ms, peer_record, peer_text};
use crate::transport::{PeerTransportError, PeerTransportErrorCode};
use crate::types::PeerPairingFailure;

const POLL_TIMEOUT_MS: u64 = 35_000;
const CANCEL_TIMEOUT_MS: u64 = 3_000;
const MAX_POLL_FAILURES: usize = 3;
const POLL_RETRY_MS: u64 = 1_000;
const EXPIRY_GRACE_MS: i64 = 15_000;

/// Typed pairing outcome error (`PeerPairingOutcomeError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", format_outcome(.outcome))]
pub struct PeerPairingOutcomeError {
    pub outcome: PeerPairingFailure,
}

fn format_outcome(outcome: &PeerPairingFailure) -> String {
    match outcome {
        PeerPairingFailure::Failed { message } => message.clone(),
        PeerPairingFailure::Denied => "Pairing denied.".to_owned(),
        PeerPairingFailure::Expired => "Pairing expired.".to_owned(),
        PeerPairingFailure::Cancelled => "Pairing cancelled.".to_owned(),
        PeerPairingFailure::RateLimited { .. } => "Pairing rate_limited.".to_owned(),
        PeerPairingFailure::Closed => "Pairing closed.".to_owned(),
        PeerPairingFailure::Unsupported => "Pairing unsupported.".to_owned(),
        PeerPairingFailure::InvalidCode => "Pairing invalid_code.".to_owned(),
    }
}

impl PeerPairingOutcomeError {
    /// Creates an error wrapping `outcome`.
    pub fn new(outcome: PeerPairingFailure) -> Self {
        Self { outcome }
    }
}

/// Maps a transport error to a typed [`PeerPairingFailure`] (`peerPairingFailure`).
pub fn peer_pairing_failure(error: &PeerTransportError) -> PeerPairingFailure {
    if let Some(remote) = &error.remote {
        match remote.code.as_str() {
            "rate_limited" => {
                return PeerPairingFailure::RateLimited {
                    retry_after_seconds: remote.details.as_ref().and_then(|d| d.retry_after_seconds),
                };
            }
            "pairing_closed" | "capability_denied" => return PeerPairingFailure::Closed,
            "pairing_expired" => return PeerPairingFailure::Expired,
            "pairing_already_used" => {
                return PeerPairingFailure::Failed {
                    message: "That code was already used. Ask the other device for a new one.".to_owned(),
                };
            }
            _ => {}
        }
    }
    match error.code {
        PeerTransportErrorCode::IdentityChanged => PeerPairingFailure::Failed {
            message: "The other device's identity changed during pairing. Try again.".to_owned(),
        },
        PeerTransportErrorCode::Unavailable => {
            PeerPairingFailure::Failed { message: "The other device could not be reached.".to_owned() }
        }
        _ => PeerPairingFailure::Failed { message: "The other device could not complete pairing.".to_owned() },
    }
}

fn is_valid_request_id(id: &str) -> bool {
    id.starts_with("pairreq_")
        && (16..=64).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_client_version(value: &str) -> Option<&str> {
    if (1..=40).contains(&value.len()) && value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        Some(value)
    } else {
        None
    }
}

/// Pluggable sleep callback for tests.
pub type SleepFn = Arc<dyn Fn(u64, CancellationToken) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

fn default_sleep() -> SleepFn {
    Arc::new(|ms: u64, signal: CancellationToken| {
        Box::pin(async move {
            tokio::select! {
                () = signal.cancelled() => {}
                () = tokio::time::sleep(Duration::from_millis(ms)) => {}
            }
        })
    })
}

fn default_now_ms() -> i64 {
    crate::system_now_ms()
}

/// Input for [`request_peer_pairing`].
pub struct PeerPairingRequestInput<'a, T, FMatch, FInstall>
where
    FMatch: FnMut(&str, &str) + Send,
    FInstall: FnOnce(PeerPairingRequestGrant) -> Pin<Box<dyn Future<Output = Result<T, PeerPairingOutcomeError>> + Send + 'a>>
        + Send,
{
    pub session: Arc<dyn PeerBootstrapClient>,
    pub instance_id: String,
    pub endpoint: Option<String>,
    pub device_name: String,
    pub device_type: String,
    pub client_version: String,
    pub signal: CancellationToken,
    pub on_match_code: FMatch,
    pub install: FInstall,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub sleep: Option<SleepFn>,
    pub random: Option<Arc<dyn RandomSource>>,
}

/// Runs the requester side of the pairing-request handshake (`requestPeerPairing`).
pub async fn request_peer_pairing<'a, T, FMatch, FInstall>(
    mut input: PeerPairingRequestInput<'a, T, FMatch, FInstall>,
) -> Result<T, PeerPairingOutcomeError>
where
    FMatch: FnMut(&str, &str) + Send,
    FInstall: FnOnce(PeerPairingRequestGrant) -> Pin<Box<dyn Future<Output = Result<T, PeerPairingOutcomeError>> + Send + 'a>>
        + Send,
{
    let now_fn = input.now.unwrap_or_else(|| Arc::new(default_now_ms));
    let sleep_fn = input.sleep.unwrap_or_else(default_sleep);
    let random: Arc<dyn RandomSource> = input.random.unwrap_or_else(|| Arc::new(OsRandom));
    let session = Arc::clone(&input.session);
    let signal = input.signal.clone();

    let keys = generate_pairing_request_key_pair(random.as_ref()).map_err(|_| {
        PeerPairingOutcomeError::new(PeerPairingFailure::Failed {
            message: "The other device could not complete pairing.".to_owned(),
        })
    })?;

    let mut created: Option<(String, String)> = None;
    let outcome: Result<T, PeerPairingOutcomeError> = async {
        if signal.is_cancelled() {
            return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled));
        }
        let device_name = sanitize_pairing_request_device_name(Some(&Value::from(input.device_name.as_str())))
            .unwrap_or_else(|| "Aiden desktop".to_owned());
        let mut create_body = aiden_json::Object::new();
        create_body.insert("deviceName", device_name.into());
        create_body.insert("deviceType", input.device_type.as_str().into());
        create_body.insert("publicKey", keys.public_key.as_str().into());
        if let Some(version) = valid_client_version(&input.client_version) {
            create_body.insert("clientVersion", version.into());
        }

        let create_resp = session
            .json(PeerBootstrapRequest {
                method: Some("POST".to_owned()),
                path: "/pairing/requests".to_owned(),
                body: Some(Value::Object(create_body)),
                signal: Some(signal.clone()),
                ..PeerBootstrapRequest::default()
            })
            .await
            .map_err(|err| {
                if signal.is_cancelled() {
                    PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled)
                } else if err.status == Some(404) {
                    PeerPairingOutcomeError::new(PeerPairingFailure::Unsupported)
                } else {
                    PeerPairingOutcomeError::new(peer_pairing_failure(&err))
                }
            })?;
        let record = peer_record(&create_resp).map_err(|_| failed_generic())?;
        let request_id = peer_text(record.get("requestId"), 64).map_err(|_| failed_generic())?;
        let poll_secret = peer_text(record.get("pollSecret"), 43).map_err(|_| failed_generic())?;
        let expires_at = peer_text(record.get("expiresAt"), 40).map_err(|_| failed_generic())?;
        let host_commitment = peer_text(record.get("hostCommitment"), 43).map_err(|_| failed_generic())?;
        let Some(expires_ms) = parse_iso_ms(&expires_at) else {
            return Err(failed_generic());
        };
        if !is_valid_request_id(&request_id)
            || poll_secret.len() != 43
            || !poll_secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(failed_generic());
        }
        created = Some((request_id.clone(), poll_secret.clone()));

        let Some(server_spki) = session.observed_spki() else {
            return Err(failed_generic());
        };

        let requester_nonce = random.bytes(PAIRING_NONCE_BYTES).map_err(|_| failed_generic())?;
        let requester_nonce_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&requester_nonce);
        let reveal_resp = session
            .json(PeerBootstrapRequest {
                method: Some("POST".to_owned()),
                path: format!("/pairing/requests/{request_id}/reveal"),
                pairing_secret: Some(poll_secret.clone()),
                body: Some(json!({ "requesterNonce": requester_nonce_b64.as_str() })),
                signal: Some(signal.clone()),
                ..PeerBootstrapRequest::default()
            })
            .await
            .map_err(|err| map_err_or_cancel(err, &signal))?;
        let revealed = peer_record(&reveal_resp).map_err(|_| failed_generic())?;
        let host_nonce_b64 = peer_text(revealed.get("hostNonce"), 43).map_err(|_| failed_generic())?;
        let host_nonce =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&host_nonce_b64).map_err(|_| failed_generic())?;
        let computed_commit =
            pairing_request_commitment(&request_id, host_nonce.as_slice()).map_err(|_| failed_generic())?;
        if computed_commit != host_commitment {
            return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Failed {
                message: "The other device's answer did not match its commitment.".to_owned(),
            }));
        }
        let match_code = pairing_request_match_code(&MatchCodeInput {
            requester_public_key: &keys.public_key,
            server_spki_sha256: &server_spki,
            request_id: &request_id,
            requester_nonce: requester_nonce.as_slice().into(),
            host_nonce: host_nonce.as_slice().into(),
        })
        .map_err(|_| failed_generic())?;
        (input.on_match_code)(&match_code, &expires_at);

        let deadline = expires_ms.saturating_add(EXPIRY_GRACE_MS);
        let mut failures: usize = 0;
        loop {
            if signal.is_cancelled() {
                return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled));
            }
            if now_fn() > deadline {
                return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Expired));
            }
            let started = now_fn();
            let poll_res = session
                .json(PeerBootstrapRequest {
                    method: Some("GET".to_owned()),
                    path: format!("/pairing/requests/{request_id}"),
                    pairing_secret: Some(poll_secret.clone()),
                    signal: Some(signal.clone()),
                    timeout_ms: Some(POLL_TIMEOUT_MS),
                    ..PeerBootstrapRequest::default()
                })
                .await;
            let status_val = match poll_res {
                Ok(val) => {
                    failures = 0;
                    val
                }
                Err(err) => {
                    if signal.is_cancelled() {
                        return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled));
                    }
                    if err.status == Some(404) {
                        return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Expired));
                    }
                    if err.code == PeerTransportErrorCode::Unavailable {
                        failures += 1;
                        if failures < MAX_POLL_FAILURES {
                            sleep_fn(POLL_RETRY_MS, signal.clone()).await;
                            continue;
                        }
                    }
                    return Err(PeerPairingOutcomeError::new(peer_pairing_failure(&err)));
                }
            };
            let status = peer_record(&status_val).map_err(|_| failed_generic())?;
            if status.get("requestId").and_then(Value::as_str) != Some(request_id.as_str()) {
                return Err(failed_generic());
            }
            match status.get("state").and_then(Value::as_str) {
                Some("pending") => {
                    let elapsed = (now_fn() - started).max(0) as u64;
                    if elapsed < POLL_RETRY_MS {
                        sleep_fn(POLL_RETRY_MS - elapsed, signal.clone()).await;
                    }
                }
                Some("denied") => return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Denied)),
                Some("expired") => return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Expired)),
                Some("cancelled") => return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled)),
                Some("approved") => {
                    let envelope = status.get("envelope").ok_or_else(failed_generic)?;
                    let grant = open_peer_pairing_request_grant(
                        envelope,
                        &request_id,
                        &keys,
                        input.endpoint.as_deref(),
                        &server_spki,
                    )
                    .map_err(|_| failed_generic())?;
                    if grant.instance_id != input.instance_id {
                        return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Failed {
                            message: "A different device answered this request.".to_owned(),
                        }));
                    }
                    let installed = (input.install)(grant).await?;
                    created = None;
                    return Ok(installed);
                }
                _ => return Err(failed_generic()),
            }
        }
    }
    .await;

    if let Some((request_id, poll_secret)) = created {
        let _ignored = session
            .json(PeerBootstrapRequest {
                method: Some("DELETE".to_owned()),
                path: format!("/pairing/requests/{request_id}"),
                pairing_secret: Some(poll_secret),
                timeout_ms: Some(CANCEL_TIMEOUT_MS),
                ..PeerBootstrapRequest::default()
            })
            .await;
    }

    outcome
}

fn failed_generic() -> PeerPairingOutcomeError {
    PeerPairingOutcomeError::new(PeerPairingFailure::Failed {
        message: "The other device could not complete pairing.".to_owned(),
    })
}

fn map_err_or_cancel(err: PeerTransportError, signal: &CancellationToken) -> PeerPairingOutcomeError {
    if signal.is_cancelled() {
        PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled)
    } else {
        PeerPairingOutcomeError::new(peer_pairing_failure(&err))
    }
}
