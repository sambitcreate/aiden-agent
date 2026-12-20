//! port-of: renderer/lib/codex-auth-session.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_providers::auth_flow::{
    AUTH_DONE_CHANNEL, AUTH_ERROR_CHANNEL, AUTH_EVENT_CHANNEL, AUTH_PROMPT_CHANNEL, AuthResponseRequest, CancelOutcome,
    RemoveListener,
};
use aiden_providers::codex_auth_session::{
    Answer, CodexAuthDone, CodexAuthError, CodexAuthRequest, CodexAuthSession, CodexAuthSessionApi,
    CodexAuthSessionHandlers, NotificationHandler, handle_codex_auth_terminal, release_codex_auth_session,
};
use aiden_providers::codex_auth_view_state::{CodexAuthEvent, CodexAuthPrompt};

const FLOW_ID: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_FLOW_ID: &str = "22222222-2222-4222-8222-222222222222";
const PROMPT_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const NEXT_PROMPT_ID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

type Listeners = Arc<Mutex<Vec<(usize, &'static str, NotificationHandler)>>>;

struct FakeApi {
    order: Mutex<Vec<&'static str>>,
    responses: Mutex<Vec<AuthResponseRequest>>,
    cancellations: Mutex<Vec<CodexAuthRequest>>,
    listeners: Listeners,
    next_listener: AtomicUsize,
    reject_start: AtomicBool,
    reject_event_subscription: AtomicBool,
    cancel_result: Mutex<Result<CancelOutcome, String>>,
    /// Requests whose answer the test gives itself.
    hold: AtomicBool,
    held_responses: Mutex<Vec<Answer<()>>>,
    held_cancellations: Mutex<Vec<Answer<CancelOutcome>>>,
}

impl FakeApi {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            order: Mutex::default(),
            responses: Mutex::default(),
            cancellations: Mutex::default(),
            listeners: Listeners::default(),
            next_listener: AtomicUsize::new(0),
            reject_start: AtomicBool::new(false),
            reject_event_subscription: AtomicBool::new(false),
            cancel_result: Mutex::new(Ok(CancelOutcome::Cancelled)),
            hold: AtomicBool::new(false),
            held_responses: Mutex::default(),
            held_cancellations: Mutex::default(),
        })
    }
    fn emit(&self, channel: &str, payload: &Value) {
        let listeners: Vec<_> = self.listeners.lock().unwrap().iter().map(|(_, on, h)| (*on, h.clone())).collect();
        for (_, handler) in listeners.into_iter().filter(|(on, _)| *on == channel) {
            handler(payload);
        }
    }
    fn prompt(&self, flow_id: &str, prompt_id: &str) {
        let payload = json!({
            "flowId": flow_id, "providerId": "openai-codex", "promptId": prompt_id,
            "type": "text", "message": "Continue",
        });
        self.emit(AUTH_PROMPT_CHANNEL, &payload);
    }
    fn progress(&self, message: &str) {
        let payload =
            json!({ "flowId": FLOW_ID, "providerId": "openai-codex", "type": "progress", "message": message });
        self.emit(AUTH_EVENT_CHANNEL, &payload);
    }
    fn done(&self) {
        let payload = json!({ "flowId": FLOW_ID, "providerId": "openai-codex", "cancelled": false });
        self.emit(AUTH_DONE_CHANNEL, &payload);
    }
    fn listener_count(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
    fn accept_held_response(&self) {
        let answer = self.held_responses.lock().unwrap().remove(0);
        answer(Ok(()));
    }
}

impl CodexAuthSessionApi for FakeApi {
    fn start(&self, _: CodexAuthRequest, answer: Answer<()>) {
        self.order.lock().unwrap().push("start");
        answer(if self.reject_start.load(Ordering::SeqCst) { Err("start failed".to_owned()) } else { Ok(()) });
    }
    fn respond(&self, request: AuthResponseRequest, answer: Answer<()>) {
        self.responses.lock().unwrap().push(request);
        if self.hold.load(Ordering::SeqCst) {
            self.held_responses.lock().unwrap().push(answer);
        } else {
            answer(Ok(()));
        }
    }
    fn cancel(&self, request: CodexAuthRequest, answer: Answer<CancelOutcome>) {
        self.cancellations.lock().unwrap().push(request);
        if self.hold.load(Ordering::SeqCst) {
            self.held_cancellations.lock().unwrap().push(answer);
        } else {
            let result = self.cancel_result.lock().unwrap().clone();
            answer(result);
        }
    }
    fn subscribe(&self, channel: &'static str, handler: NotificationHandler) -> Result<RemoveListener, String> {
        self.order.lock().unwrap().push(channel);
        if channel == AUTH_EVENT_CHANNEL && self.reject_event_subscription.load(Ordering::SeqCst) {
            return Err("subscription failed".to_owned());
        }
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().push((id, channel, handler));
        let listeners = self.listeners.clone();
        Ok(Box::new(move || listeners.lock().unwrap().retain(|(other, _, _)| *other != id)))
    }
}

#[derive(Default)]
struct Received(Mutex<Vec<&'static str>>);

impl Received {
    fn all(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().clone()
    }
}

impl CodexAuthSessionHandlers for Received {
    fn on_prompt(&self, _: CodexAuthPrompt) {
        self.0.lock().unwrap().push("prompt");
    }
    fn on_event(&self, _: CodexAuthEvent) {
        self.0.lock().unwrap().push("event");
    }
    fn on_done(&self, _: CodexAuthDone) {
        self.0.lock().unwrap().push("done");
    }
    fn on_error(&self, _: CodexAuthError) {
        self.0.lock().unwrap().push("error");
    }
}

fn session(api: &Arc<FakeApi>) -> (CodexAuthSession, Arc<Received>) {
    let received = Arc::new(Received::default());
    let session = CodexAuthSession::new(api.clone(), received.clone(), FLOW_ID.to_owned()).unwrap();
    (session, received)
}

/// Where a request's answer arrives.
struct Pending<T>(Arc<Mutex<Option<Result<T, String>>>>);

impl<T: Send + 'static> Pending<T> {
    fn of(request: impl FnOnce(Answer<T>)) -> Self {
        let slot = Arc::new(Mutex::new(None));
        let answer = slot.clone();
        request(Box::new(move |result| *answer.lock().unwrap() = Some(result)));
        Self(slot)
    }
    fn is_pending(&self) -> bool {
        self.0.lock().unwrap().is_none()
    }
    fn settled(self) -> Result<T, String> {
        self.0.lock().unwrap().take().expect("an answer")
    }
}

fn start(session: &CodexAuthSession) -> Result<(), String> {
    Pending::of(|answer| session.start(answer)).settled()
}
fn respond(session: &CodexAuthSession, value: &str) -> Pending<()> {
    Pending::of(|answer| session.respond(PROMPT_ID, value, answer))
}
fn cancel(session: &CodexAuthSession) -> Pending<CancelOutcome> {
    Pending::of(|answer| session.cancel(answer))
}
fn assert_unavailable<T: std::fmt::Debug>(result: Result<T, String>) {
    assert!(result.unwrap_err().contains("unavailable"));
}

/// ts: subscribes to every notification before starting and filters by flow id
#[test]
fn subscribes_before_starting_and_filters_by_flow() {
    let api = FakeApi::new();
    let (session, received) = session(&api);
    start(&session).unwrap();
    assert_eq!(
        *api.order.lock().unwrap(),
        [AUTH_PROMPT_CHANNEL, AUTH_EVENT_CHANNEL, AUTH_DONE_CHANNEL, AUTH_ERROR_CHANNEL, "start"]
    );
    api.prompt(OTHER_FLOW_ID, PROMPT_ID);
    api.progress("Signing in");
    assert_eq!(received.all(), ["event"]);
}

/// ts: routes responses and cancellation only through the session identifiers
#[test]
fn routes_requests_through_the_session_identifiers() {
    let api = FakeApi::new();
    let (session, _) = session(&api);
    start(&session).unwrap();
    api.prompt(FLOW_ID, PROMPT_ID);

    respond(&session, "option-1").settled().unwrap();
    cancel(&session).settled().unwrap();

    assert_eq!(
        *api.responses.lock().unwrap(),
        [AuthResponseRequest {
            flow_id: FLOW_ID.into(),
            provider_id: "openai-codex".into(),
            prompt_id: PROMPT_ID.into(),
            value: "option-1".into(),
        }]
    );
    assert_eq!(
        *api.cancellations.lock().unwrap(),
        [CodexAuthRequest { flow_id: FLOW_ID.into(), provider_id: "openai-codex".into() }]
    );
}

/// ts: cancellation tombstones prompts, events, and responses before and after acknowledgement
#[test]
fn cancellation_tombstones_the_flow() {
    let api = FakeApi::new();
    api.hold.store(true, Ordering::SeqCst);
    let (session, received) = session(&api);
    start(&session).unwrap();
    api.prompt(FLOW_ID, PROMPT_ID);
    assert_eq!(received.all(), ["prompt"]);

    let first = cancel(&session);
    let joined = cancel(&session);
    assert!(session.is_cancelling());
    assert!(!session.is_current_prompt(PROMPT_ID));
    api.prompt(FLOW_ID, NEXT_PROMPT_ID);
    api.progress("Late progress");
    assert_unavailable(respond(&session, "late").settled());
    assert_eq!(received.all(), ["prompt"]);

    assert!(first.is_pending());
    let acknowledge = api.held_cancellations.lock().unwrap().remove(0);
    acknowledge(Ok(CancelOutcome::Cancelled));
    assert_eq!(first.settled(), Ok(CancelOutcome::Cancelled));
    assert_eq!(joined.settled(), Ok(CancelOutcome::Cancelled));
    api.prompt(FLOW_ID, PROMPT_ID);
    api.progress("Later progress");
    assert_eq!(received.all(), ["prompt"]);
    // An acknowledged cancellation is not sent again.
    assert_eq!(cancel(&session).settled(), Ok(CancelOutcome::Cancelled));
    assert_eq!(api.cancellations.lock().unwrap().len(), 1);
}

/// ts: a failed cancellation can be retried without reopening the tombstoned session
#[test]
fn a_failed_cancellation_can_be_retried() {
    let api = FakeApi::new();
    *api.cancel_result.lock().unwrap() = Err("cancel failed".to_owned());
    let (session, received) = session(&api);
    start(&session).unwrap();
    api.prompt(FLOW_ID, PROMPT_ID);

    assert_eq!(cancel(&session).settled(), Err("cancel failed".to_owned()));
    api.prompt(FLOW_ID, NEXT_PROMPT_ID);
    api.progress("Late progress");
    assert_unavailable(respond(&session, "late").settled());

    *api.cancel_result.lock().unwrap() = Ok(CancelOutcome::Cancelled);
    assert_eq!(cancel(&session).settled(), Ok(CancelOutcome::Cancelled));
    assert_eq!(api.cancellations.lock().unwrap().len(), 2);
    assert_eq!(received.all(), ["prompt"]);
}

/// ts: tracks prompt replacement and terminal disposal while a response is in flight
#[test]
fn tracks_prompt_replacement_while_a_response_is_in_flight() {
    let api = FakeApi::new();
    api.hold.store(true, Ordering::SeqCst);
    let (session, _) = session(&api);
    start(&session).unwrap();
    api.prompt(FLOW_ID, PROMPT_ID);
    let response = respond(&session, "first");

    api.prompt(FLOW_ID, NEXT_PROMPT_ID);
    assert!(!session.is_current_prompt(PROMPT_ID));
    assert!(session.is_current_prompt(NEXT_PROMPT_ID));
    api.accept_held_response();
    response.settled().unwrap();

    api.done();
    assert!(!session.is_active());
    assert!(!session.is_current_prompt(NEXT_PROMPT_ID));
}

/// ts: rejects a duplicate response while the first IPC request is still pending
#[test]
fn rejects_a_duplicate_response() {
    let api = FakeApi::new();
    api.hold.store(true, Ordering::SeqCst);
    let (session, _) = session(&api);
    start(&session).unwrap();
    api.prompt(FLOW_ID, PROMPT_ID);

    let first = respond(&session, "first");
    assert_unavailable(respond(&session, "duplicate").settled());
    assert_eq!(api.responses.lock().unwrap().len(), 1);
    api.accept_held_response();
    first.settled().unwrap();
}

/// ts: terminal delivery invalidates a response operation before its IPC settles
#[test]
fn terminal_delivery_invalidates_a_response_before_it_settles() {
    let api = FakeApi::new();
    api.hold.store(true, Ordering::SeqCst);
    let (session, _) = session(&api);
    start(&session).unwrap();
    api.prompt(FLOW_ID, PROMPT_ID);
    let response = respond(&session, "first");

    api.done();
    assert!(!session.is_active());
    api.accept_held_response();
    response.settled().unwrap();
    assert!(!session.is_current_prompt(PROMPT_ID));
}

/// ts: terminal delivery removes all listeners before notifying the consumer
#[test]
fn terminal_delivery_removes_listeners_first() {
    struct CountOnDone {
        api: Arc<FakeApi>,
        listeners_on_done: Mutex<Vec<usize>>,
    }
    impl CodexAuthSessionHandlers for CountOnDone {
        fn on_prompt(&self, _: CodexAuthPrompt) {}
        fn on_event(&self, _: CodexAuthEvent) {}
        fn on_done(&self, _: CodexAuthDone) {
            self.listeners_on_done.lock().unwrap().push(self.api.listener_count());
        }
        fn on_error(&self, _: CodexAuthError) {
            panic!("ignored after completion");
        }
    }
    let api = FakeApi::new();
    let handlers = Arc::new(CountOnDone { api: api.clone(), listeners_on_done: Mutex::default() });
    let session = CodexAuthSession::new(api.clone(), handlers.clone(), FLOW_ID.to_owned()).unwrap();
    start(&session).unwrap();

    api.done();
    assert_eq!(*handlers.listeners_on_done.lock().unwrap(), [0]);
    assert_eq!(api.listener_count(), 0);
    assert_unavailable(cancel(&session).settled());
    let late = json!({
        "flowId": FLOW_ID, "providerId": "openai-codex", "code": "sign_in_failed",
        "message": "Ignored after completion",
    });
    api.emit(AUTH_ERROR_CHANNEL, &late);
    assert_eq!(handlers.listeners_on_done.lock().unwrap().len(), 1);
    assert_unavailable(start(&session));
}

/// ts: a rejected start and explicit disposal both remove every listener
#[test]
fn a_rejected_start_and_disposal_remove_every_listener() {
    let rejected_api = FakeApi::new();
    rejected_api.reject_start.store(true, Ordering::SeqCst);
    let (rejected, _) = session(&rejected_api);
    assert_eq!(start(&rejected), Err("start failed".to_owned()));
    assert_eq!(rejected_api.listener_count(), 0);

    let disposed_api = FakeApi::new();
    let (disposed, _) = session(&disposed_api);
    disposed.dispose();
    assert_eq!(disposed_api.listener_count(), 0);

    let partial_api = FakeApi::new();
    partial_api.reject_event_subscription.store(true, Ordering::SeqCst);
    let refused = CodexAuthSession::new(partial_api.clone(), Arc::new(Received::default()), FLOW_ID.to_owned());
    assert_eq!(refused.unwrap_err(), "subscription failed");
    assert_eq!(partial_api.listener_count(), 0);
}

/// ts: unmount keeps terminal cache reconciliation alive across the commit boundary
#[test]
fn unmount_keeps_terminal_reconciliation_alive() {
    #[derive(Default)]
    struct Surface {
        mounted: AtomicBool,
        refreshes: AtomicUsize,
        updates: AtomicUsize,
    }
    impl CodexAuthSessionHandlers for Surface {
        fn on_prompt(&self, _: CodexAuthPrompt) {}
        fn on_event(&self, _: CodexAuthEvent) {}
        fn on_done(&self, _: CodexAuthDone) {
            handle_codex_auth_terminal(
                || _ = self.refreshes.fetch_add(1, Ordering::SeqCst),
                self.mounted.load(Ordering::SeqCst),
                || _ = self.updates.fetch_add(1, Ordering::SeqCst),
            );
        }
        fn on_error(&self, _: CodexAuthError) {}
    }
    let api = FakeApi::new();
    *api.cancel_result.lock().unwrap() = Ok(CancelOutcome::Finishing);
    let surface = Arc::new(Surface::default());
    surface.mounted.store(true, Ordering::SeqCst);
    let session = CodexAuthSession::new(api.clone(), surface.clone(), FLOW_ID.to_owned()).unwrap();
    start(&session).unwrap();
    surface.mounted.store(false, Ordering::SeqCst);

    release_codex_auth_session(Some(&session));
    release_codex_auth_session(Some(&session));
    assert_eq!(api.cancellations.lock().unwrap().len(), 1);
    assert_eq!(api.listener_count(), 4);

    api.done();
    assert_eq!(api.listener_count(), 0);
    assert_eq!(surface.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(surface.updates.load(Ordering::SeqCst), 0);
    assert!(!session.is_active());
}

/// ts: unmount removes listeners when cancellation IPC cannot promise a terminal event
#[test]
fn unmount_removes_listeners_when_cancellation_fails() {
    let api = FakeApi::new();
    *api.cancel_result.lock().unwrap() = Err("cancel failed".to_owned());
    let (session, _) = session(&api);
    start(&session).unwrap();

    release_codex_auth_session(Some(&session));
    assert_eq!(api.cancellations.lock().unwrap().len(), 1);
    assert_eq!(api.listener_count(), 0);
    assert!(!session.is_active());
}

#[test]
fn device_code_event_propagates_expiry_seconds() {
    use aiden_providers::codex_auth_view_state::CodexAuthNotice;
    #[derive(Default)]
    struct Capture(Mutex<Vec<CodexAuthEvent>>);
    impl CodexAuthSessionHandlers for Capture {
        fn on_prompt(&self, _: CodexAuthPrompt) {}
        fn on_event(&self, event: CodexAuthEvent) {
            self.0.lock().unwrap().push(event);
        }
        fn on_done(&self, _: CodexAuthDone) {}
        fn on_error(&self, _: CodexAuthError) {}
    }
    let api = FakeApi::new();
    let capture = Arc::new(Capture::default());
    let session = CodexAuthSession::new(api.clone(), capture.clone(), FLOW_ID.to_owned()).unwrap();
    start(&session).unwrap();
    api.emit(
        "providers:auth:event",
        &json!({
            "flowId": FLOW_ID,
            "providerId": "openai-codex",
            "type": "device_code",
            "userCode": "ABCD-EFGH",
            "verificationUri": "https://auth.openai.com/codex/device",
            "expiresInSeconds": 900,
        }),
    );
    let events = capture.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].notice,
        CodexAuthNotice::DeviceCode {
            user_code: "ABCD-EFGH".to_owned(),
            verification_uri: "https://auth.openai.com/codex/device".to_owned(),
            expires_in_seconds: Some(900),
        }
    );
}
