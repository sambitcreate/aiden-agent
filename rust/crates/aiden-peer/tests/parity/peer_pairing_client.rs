//! port-of: main/services/peer-pairing-client.test.ts

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_peer::{
    PeerBootstrapClient, PeerBootstrapRequest, PeerPairingFailure, PeerPairingOutcomeError, PeerPairingRequestInput,
    PeerRemoteError, PeerTransportError, PeerTransportErrorCode, SleepFn, peer_status_error, request_peer_pairing,
};
use aiden_remote_crypto::{
    OsRandom, PairingRequestNonce, RandomSource as _, encode_base64url, pairing_request_commitment,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

const EXPIRES_AT: &str = "2026-10-03T12:02:00.000Z";
const START_MS: i64 = 1_791_028_800_000; // 2026-10-03T12:00:00.000Z

fn request_id() -> String {
    format!("pairreq_{}", "A".repeat(32))
}

fn spki() -> String {
    format!("sha256/{}=", "A".repeat(43))
}

enum Reply {
    Value(Value),
    Err(PeerTransportError),
    Fn(Box<dyn FnMut(&PeerBootstrapRequest) -> Result<Value, PeerTransportError> + Send>),
}

struct ScriptedHost {
    host_nonce: String,
    commitment: String,
    create_reply: Mutex<Option<Reply>>,
    polls: Mutex<VecDeque<Reply>>,
    sent: Mutex<Vec<PeerBootstrapRequest>>,
}

impl ScriptedHost {
    fn new(polls: Vec<Reply>, commitment: Option<String>, create: Option<Reply>) -> Arc<Self> {
        let mut nonce_bytes = [0u8; 32];
        OsRandom.fill(&mut nonce_bytes).unwrap();
        let host_nonce = encode_base64url(&nonce_bytes);
        let commit = commitment.unwrap_or_else(|| {
            pairing_request_commitment(&request_id(), PairingRequestNonce::Base64Url(&host_nonce)).unwrap()
        });
        Arc::new(Self {
            host_nonce,
            commitment: commit,
            create_reply: Mutex::new(create),
            polls: Mutex::new(polls.into()),
            sent: Mutex::new(Vec::new()),
        })
    }

    fn poll_count(&self) -> usize {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|r| r.method.is_none() || r.method.as_deref() == Some("GET"))
            .count()
    }

    fn delete_count(&self) -> usize {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|r| r.method.as_deref() == Some("DELETE"))
            .count()
    }
}

#[async_trait]
impl PeerBootstrapClient for ScriptedHost {
    async fn json(&self, request: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner).push(request.clone());
        if request.method.as_deref() == Some("POST") && request.path == "/pairing/requests" {
            let mut slot = self.create_reply.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(reply) = slot.take() {
                return match reply {
                    Reply::Value(v) => Ok(v),
                    Reply::Err(e) => Err(e),
                    Reply::Fn(mut f) => f(&request),
                };
            }
            return Ok(json!({
                "requestId": request_id(),
                "pollSecret": "s".repeat(43),
                "expiresAt": EXPIRES_AT,
                "hostCommitment": self.commitment,
            }));
        }
        if request.method.as_deref() == Some("POST") {
            return Ok(json!({ "hostNonce": self.host_nonce }));
        }
        if request.method.as_deref() == Some("DELETE") {
            return Ok(json!({ "state": "cancelled" }));
        }
        let next = self.polls.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
        match next {
            None => Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)),
            Some(Reply::Value(v)) => Ok(v),
            Some(Reply::Err(e)) => Err(e),
            Some(Reply::Fn(mut f)) => f(&request),
        }
    }

    fn observed_spki(&self) -> Option<String> {
        Some(spki())
    }
}

async fn run_pairing(
    host: Arc<ScriptedHost>,
    clock: Arc<AtomicI64>,
    signal: CancellationToken,
) -> (Vec<String>, Result<(), PeerPairingOutcomeError>) {
    let codes = Arc::new(Mutex::new(Vec::new()));
    let codes_cb = codes.clone();
    let clock_now = clock.clone();
    let clock_sleep = clock.clone();
    let sleep: SleepFn = Arc::new(move |ms, _sig| {
        let c = clock_sleep.clone();
        Box::pin(async move {
            c.fetch_add(ms as i64, Ordering::SeqCst);
        })
    });
    let res = request_peer_pairing(PeerPairingRequestInput {
        session: host,
        instance_id: "install_host".to_owned(),
        endpoint: None,
        device_name: "Travel MacBook".to_owned(),
        device_type: "mac".to_owned(),
        client_version: "0.60.0".to_owned(),
        signal,
        now: Some(Arc::new(move || clock_now.load(Ordering::SeqCst))),
        sleep: Some(sleep),
        random: None,
        on_match_code: move |code: &str, _exp: &str| {
            codes_cb.lock().unwrap_or_else(PoisonError::into_inner).push(code.to_owned());
        },
        install: |_grant| Box::pin(async move { Ok(()) }),
    })
    .await;
    let out_codes = codes.lock().unwrap_or_else(PoisonError::into_inner).clone();
    (out_codes, res)
}

fn expect_failure(res: Result<(), PeerPairingOutcomeError>) -> PeerPairingFailure {
    res.expect_err("expected pairing to end without a grant").outcome
}

/// ts: a host whose nonce breaks its commitment shows no code and the request is withdrawn
#[tokio::test]
async fn a_host_whose_nonce_breaks_its_commitment_shows_no_code_and_the_request_is_withdrawn() {
    let host = ScriptedHost::new(vec![], Some("c".repeat(43)), None);
    let clock = Arc::new(AtomicI64::new(START_MS));
    let (codes, res) = run_pairing(host.clone(), clock, CancellationToken::new()).await;
    assert!(matches!(expect_failure(res), PeerPairingFailure::Failed { .. }));
    assert_eq!(codes, Vec::<String>::new());
    assert_eq!(host.poll_count(), 0);
    assert_eq!(host.delete_count(), 1);
}

/// ts: a decision on the other device ends the wait with its own outcome
#[tokio::test]
async fn a_decision_on_the_other_device_ends_the_wait_with_its_own_outcome() {
    for (state, expected) in [
        ("denied", PeerPairingFailure::Denied),
        ("expired", PeerPairingFailure::Expired),
        ("cancelled", PeerPairingFailure::Cancelled),
    ] {
        let host = ScriptedHost::new(
            vec![
                Reply::Value(json!({ "requestId": request_id(), "state": "pending" })),
                Reply::Value(json!({ "requestId": request_id(), "state": state })),
            ],
            None,
            None,
        );
        let clock = Arc::new(AtomicI64::new(START_MS));
        let (codes, res) = run_pairing(host.clone(), clock, CancellationToken::new()).await;
        assert_eq!(expect_failure(res), expected);
        let code = codes.first().map(String::as_str).unwrap_or("");
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(host.poll_count(), 2);
    }
}

/// ts: brief outages are retried, a purged request reads as expired, and a lasting outage fails
#[tokio::test]
async fn brief_outages_are_retried_a_purged_request_reads_as_expired_and_a_lasting_outage_fails() {
    let outage =
        || Reply::Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
    let recovered = ScriptedHost::new(
        vec![
            outage(),
            outage(),
            Reply::Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, Some(404), None, None, None, None)),
        ],
        None,
        None,
    );
    let (_, res) = run_pairing(recovered.clone(), Arc::new(AtomicI64::new(START_MS)), CancellationToken::new()).await;
    assert_eq!(expect_failure(res), PeerPairingFailure::Expired);
    assert_eq!(recovered.poll_count(), 3);

    let lasting = ScriptedHost::new(
        vec![outage(), outage(), outage(), Reply::Value(json!({ "requestId": request_id(), "state": "approved" }))],
        None,
        None,
    );
    let (_, res) = run_pairing(lasting.clone(), Arc::new(AtomicI64::new(START_MS)), CancellationToken::new()).await;
    assert!(matches!(expect_failure(res), PeerPairingFailure::Failed { .. }));
    assert_eq!(lasting.poll_count(), 3, "the third consecutive failure ends the wait");
    assert_eq!(lasting.delete_count(), 1);
}

/// ts: a host that never holds the poll is paced and the wait ends after the stated expiry
#[tokio::test]
async fn a_host_that_never_holds_the_poll_is_paced_and_the_wait_ends_after_the_stated_expiry() {
    let clock = Arc::new(AtomicI64::new(START_MS));
    let polls: Vec<Reply> =
        (0..1_000).map(|_| Reply::Value(json!({ "requestId": request_id(), "state": "pending" }))).collect();
    let host = ScriptedHost::new(polls, None, None);
    let (_, res) = run_pairing(host.clone(), clock.clone(), CancellationToken::new()).await;
    assert_eq!(expect_failure(res), PeerPairingFailure::Expired);
    let expires_ms = START_MS + 120_000;
    let window = (expires_ms - START_MS) as usize;
    assert!(host.poll_count() <= window / 1_000 + 16, "{} polls", host.poll_count());
    assert!(clock.load(Ordering::SeqCst) > expires_ms);
    assert_eq!(host.delete_count(), 1);
}

/// ts: refusals before a request exists are typed and leave nothing to withdraw
#[tokio::test]
async fn refusals_before_a_request_exists_are_typed_and_leave_nothing_to_withdraw() {
    let limited = PeerTransportError::new(
        PeerTransportErrorCode::Unavailable,
        Some(429),
        Some(PeerRemoteError {
            code: "rate_limited".to_owned(),
            retryable: true,
            message: None,
            details: Some(aiden_peer::PeerOperationErrorDetails {
                retry_after_seconds: Some(42),
                ..Default::default()
            }),
        }),
        None,
        None,
        None,
    );
    let busy = ScriptedHost::new(vec![], None, Some(Reply::Err(limited)));
    let (_, res) = run_pairing(busy.clone(), Arc::new(AtomicI64::new(START_MS)), CancellationToken::new()).await;
    assert_eq!(expect_failure(res), PeerPairingFailure::RateLimited { retry_after_seconds: Some(42) });
    assert_eq!(busy.delete_count(), 0);

    let older = ScriptedHost::new(
        vec![],
        None,
        Some(Reply::Err(PeerTransportError::new(
            PeerTransportErrorCode::Unavailable,
            Some(404),
            None,
            None,
            None,
            None,
        ))),
    );
    let (_, res) = run_pairing(older.clone(), Arc::new(AtomicI64::new(START_MS)), CancellationToken::new()).await;
    assert_eq!(expect_failure(res), PeerPairingFailure::Unsupported);

    for code in ["pairing_closed", "capability_denied"] {
        let closed = ScriptedHost::new(
            vec![],
            None,
            Some(Reply::Err(peer_status_error(
                403,
                Some(PeerRemoteError { code: code.to_owned(), retryable: false, message: None, details: None }),
            ))),
        );
        let (_, res) = run_pairing(closed.clone(), Arc::new(AtomicI64::new(START_MS)), CancellationToken::new()).await;
        assert_eq!(expect_failure(res), PeerPairingFailure::Closed);
        assert_eq!(closed.delete_count(), 0);
    }
}

/// ts: cancelling while waiting withdraws the request
#[tokio::test]
async fn cancelling_while_waiting_withdraws_the_request() {
    let signal = CancellationToken::new();
    let sig_cb = signal.clone();
    let host = ScriptedHost::new(
        vec![Reply::Fn(Box::new(move |_| {
            sig_cb.cancel();
            Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
        }))],
        None,
        None,
    );
    let (_, res) = run_pairing(host.clone(), Arc::new(AtomicI64::new(START_MS)), signal).await;
    assert_eq!(expect_failure(res), PeerPairingFailure::Cancelled);
    assert_eq!(host.delete_count(), 1);
}
