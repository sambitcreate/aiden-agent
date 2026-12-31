//! port-of: main/services/peer-host-manager.test.ts
//!
//! What a paired computer says about its own pauses, asked for when it is back (main #1227).

use aiden_peer::types::PeerHostEventLoopStall;
use pretty_assertions::assert_eq;

use super::*;

const HOST: &str = "host_freeze";

fn stall_json() -> Value {
    json!({ "detectedAt": "2026-12-19T21:10:00.000Z", "durationMs": 6_200, "loadAverage": 11.2, "cpuCount": 8 })
}

fn stall() -> PeerHostEventLoopStall {
    PeerHostEventLoopStall {
        detected_at: "2026-12-19T21:10:00.000Z".to_owned(),
        duration_ms: 6_200.0,
        load_average: Some(11.2),
        cpu_count: 8,
        clock_ahead_ms: 0,
    }
}

fn times_out(host: &FakeHost) {
    host.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                Some(PeerConnectionFailure::Timeout),
                None,
                None,
            ))
        })
    }));
}

fn answers_again(host: &FakeHost, capabilities: &'static [&'static str]) {
    host.set_server(Arc::new(move || {
        Box::pin(async move {
            Ok(json!({
                "protocolVersion": 1, "instanceId": HOST, "capabilities": capabilities, "features": FEATURES,
            }))
        })
    }));
}

/// What `GET /health?detail=host` says about the last pause; `None` leaves the field out.
fn health(host: &FakeHost, stall: Option<Value>) {
    host.set_json(Arc::new(move |input| {
        let mut body = json!({
            "ok": true, "protocolVersion": 1, "instanceId": HOST, "displayName": "Freeze Lab",
            "contractRevision": 77, "pairingRequests": false,
        });
        if let (Some(stall), Value::Object(body)) = (stall.clone(), &mut body) {
            body.insert("lastEventLoopStall", stall);
        }
        assert_eq!((input.path.as_str(), input.timeout_ms), ("/health?detail=host", Some(3_000)));
        Box::pin(async move { Ok(body) })
    }));
}

fn questions(host: &FakeHost) -> usize {
    host.calls_snapshot().iter().filter(|call| *call == "GET /health?detail=host").count()
}

async fn in_backoff(host: &Arc<FakeHost>) -> Harness {
    times_out(host);
    let harness = Harness::new(vec![Arc::clone(host)], None, None);
    harness.manager.when_ready().await;
    settle().await;
    assert!(matches!(harness.status(HOST).state, PeerSupervisorState::Backoff { .. }));
    assert_eq!(harness.status(HOST).failure, Some(PeerConnectionFailure::Timeout));
    harness
}

async fn next_attempt(harness: &Harness) {
    let PeerSupervisorState::Backoff { retry_at, .. } = harness.status(HOST).state else { panic!("no retry") };
    harness.advance(retry_at - harness.timers.now_ms()).await;
    settle().await;
}

/// ts: reconnecting after a failure propagates lastEventLoopStall onto PeerHostStatus
#[tokio::test]
async fn reconnecting_after_a_failure_propagates_the_event_loop_stall_onto_the_status() {
    let host = FakeHost::new(HOST, "Freeze Lab");
    health(&host, Some(stall_json()));
    let harness = in_backoff(&host).await;
    assert_eq!(questions(&host), 0);

    answers_again(&host, CAPABILITIES);
    next_attempt(&harness).await;
    let status = harness.status(HOST);
    assert_connected(&status.state);
    assert_eq!(status.last_event_loop_stall, Some(stall()));
    assert_eq!(harness.statuses(HOST).last().unwrap().last_event_loop_stall, Some(stall()));
    assert_eq!(questions(&host), 1);

    // After the next lost connection it has nothing to report any more.
    health(&host, None);
    times_out(&host);
    harness.manager.wake();
    harness.advance(PEER_WAKE_COALESCE_MS as i64).await;
    answers_again(&host, CAPABILITIES);
    next_attempt(&harness).await;
    assert_connected(&harness.status(HOST).state);
    assert_eq!(harness.status(HOST).last_event_loop_stall, None);
    harness.close();
}

/// rust-only: Reconnect starts counting failures anew, and the person who presses it wants to know
/// most (main asks nothing there).
#[tokio::test]
async fn a_pressed_reconnect_asks_as_well() {
    let host = FakeHost::new(HOST, "Freeze Lab");
    health(&host, Some(stall_json()));
    let harness = in_backoff(&host).await;
    answers_again(&host, CAPABILITIES);
    harness.manager.reconnect(HOST, false).await.unwrap();
    settle().await;
    assert_eq!(harness.status(HOST).last_event_loop_stall, Some(stall()));
    harness.close();
}

/// rust-only: a first connection asks nothing; an older computer and one that answers nonsense are
/// connected as ever.
#[tokio::test]
async fn no_answer_or_a_bad_one_leaves_the_connection_alone() {
    let host = FakeHost::new(HOST, "Freeze Lab");
    let harness = Harness::new(vec![Arc::clone(&host)], None, None);
    harness.manager.when_ready().await;
    settle().await;
    assert_connected(&harness.status(HOST).state);
    assert_eq!(questions(&host), 0);
    harness.close();

    let bad = |key: &str, value: Value| {
        let mut stall = stall_json();
        if let Value::Object(stall) = &mut stall {
            stall.insert(key, value);
        }
        stall
    };
    for reported in [
        // `None` keeps the harness's 404 of an older host.
        None,
        Some(Value::Null),
        Some(json!([])),
        Some(bad("detectedAt", "yesterday".into())),
        Some(bad("detectedAt", format!("2026-12-19T21:10:00.{}Z", "0".repeat(64)).as_str().into())),
        Some(bad("durationMs", 0.into())),
        Some(bad("durationMs", "6200".into())),
        Some(bad("loadAverage", Value::Null)),
        Some(bad("loadAverage", (-1).into())),
        Some(bad("cpuCount", 7.5.into())),
        Some(bad("cpuCount", 0.into())),
    ] {
        let host = FakeHost::new(HOST, "Freeze Lab");
        if let Some(reported) = reported.clone() {
            health(&host, Some(reported));
        }
        let harness = in_backoff(&host).await;
        answers_again(&host, CAPABILITIES);
        next_attempt(&harness).await;
        assert_connected(&harness.status(HOST).state);
        assert_eq!(questions(&host), 1);
        assert_eq!(harness.status(HOST).last_event_loop_stall, None, "{reported:?}");
        harness.close();
    }
}

/// Answers `POST /device/capabilities` with a pause, and everything else like the host.
struct NegotiatingClient(Arc<dyn PeerClient>);

#[async_trait]
impl PeerClient for NegotiatingClient {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        if input.path == "/device/capabilities" {
            return Ok(json!({ "capabilities": CAPABILITIES, "lastEventLoopStall": stall_json() }));
        }
        self.0.json(input).await
    }
    async fn events(
        &self,
        input: PeerRequest,
        on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<PeerStreamEnd, PeerTransportError> {
        self.0.events(input, on_frame).await
    }
}

/// rust-only: the pause in the answer about grants, which comes once and is used once.
#[tokio::test]
async fn a_pause_in_the_answer_about_grants_is_kept_for_that_connection() {
    let host = FakeHost::new(HOST, "Freeze Lab");
    answers_again(&host, &["chat:read", "chat:write", "host:events", "runs:observe"]);
    let harness = Harness::new(
        vec![Arc::clone(&host)],
        None,
        Some(Arc::new(|host: Arc<FakeHost>, _: &PeerTrust| Arc::new(NegotiatingClient(host.client())) as _)),
    );
    harness.manager.when_ready().await;
    settle().await;
    assert_connected(&harness.status(HOST).state);
    assert_eq!(harness.status(HOST).last_event_loop_stall, Some(stall()));
    assert_eq!(harness.registry.take_event_loop_stall(HOST), None);
    harness.close();
}

/// rust-only: the time a computer says it has when it is back tells how its pause's time is to be read,
/// for both ways a pause is told.
#[tokio::test]
async fn a_pause_carries_how_far_the_other_clock_is_ahead() {
    const AHEAD: i64 = 3 * 3_600_000;
    let answers = |host: &FakeHost, capabilities: &'static [&'static str]| {
        host.set_server(Arc::new(move || {
            let theirs = aiden_remote_proto::time::iso_millis(real_now_ms() + AHEAD);
            Box::pin(async move {
                Ok(json!({
                    "protocolVersion": 1, "instanceId": HOST, "capabilities": capabilities, "features": FEATURES,
                    "serverTime": theirs,
                }))
            })
        }));
    };
    let ahead = |harness: &Harness| harness.status(HOST).last_event_loop_stall.expect("the pause").clock_ahead_ms;

    let asked = FakeHost::new(HOST, "Freeze Lab");
    health(&asked, Some(stall_json()));
    let harness = in_backoff(&asked).await;
    answers(&asked, CAPABILITIES);
    next_attempt(&harness).await;
    assert!((ahead(&harness) - AHEAD).abs() < 60_000, "{}", ahead(&harness));
    harness.close();

    let told = FakeHost::new(HOST, "Freeze Lab");
    answers(&told, &["chat:read", "chat:write", "host:events", "runs:observe"]);
    let harness = Harness::new(
        vec![Arc::clone(&told)],
        None,
        Some(Arc::new(|host: Arc<FakeHost>, _: &PeerTrust| Arc::new(NegotiatingClient(host.client())) as _)),
    );
    harness.manager.when_ready().await;
    settle().await;
    assert!((ahead(&harness) - AHEAD).abs() < 60_000, "{}", ahead(&harness));
    harness.close();
}

fn real_now_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    i64::try_from(since.as_millis()).unwrap()
}
