//! port-of: main/services/chat-generation-start.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use aiden_chat_orchestration::admission::{ChatTurnAdmission, ChatTurnAdmissionOptions, HandoffFailure};
use aiden_chat_orchestration::generation::start::{
    ChatGenerationStartDependencies, ChatGenerationStartParams, ChatTitleStartInput, desktop_chat_execution_options,
    is_explicit_user_stop, start_generation_and_maybe_title,
};

fn params() -> ChatGenerationStartParams {
    ChatGenerationStartParams {
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        provider_id: "openai-codex".to_owned(),
        model: "gpt-5.4".to_owned(),
    }
}

struct MockStartDeps {
    started: bool,
    title_starts: AtomicUsize,
    title_inputs: Mutex<Vec<ChatTitleStartInput>>,
    counted: AtomicUsize,
}

impl MockStartDeps {
    fn new(started: bool) -> Self {
        Self {
            started,
            title_starts: AtomicUsize::new(0),
            title_inputs: Mutex::new(Vec::new()),
            counted: AtomicUsize::new(0),
        }
    }
}

impl ChatGenerationStartDependencies for MockStartDeps {
    fn start<'a>(
        &'a self,
        _stream_id: &'a str,
        _params: &'a ChatGenerationStartParams,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        let started = self.started;
        Box::pin(async move { started })
    }

    fn start_title(&self, input: ChatTitleStartInput) {
        self.title_starts.fetch_add(1, Ordering::SeqCst);
        self.title_inputs.lock().unwrap().push(input);
    }

    fn on_started(&self, _params: &ChatGenerationStartParams) {
        self.counted.fetch_add(1, Ordering::SeqCst);
    }
}

/// ts: does not start title generation when chat initialization was cancelled
#[tokio::test]
async fn does_not_start_title_generation_when_chat_initialization_was_cancelled() {
    let deps = MockStartDeps::new(false);
    let started = start_generation_and_maybe_title(&deps, "stream-1", &params()).await;
    assert!(!started);
    assert_eq!(deps.title_starts.load(Ordering::SeqCst), 0);
}

/// ts: starts one title request only after chat initialization succeeds
#[tokio::test]
async fn starts_one_title_request_only_after_chat_initialization_succeeds() {
    let deps = MockStartDeps::new(true);
    let started = start_generation_and_maybe_title(&deps, "stream-1", &params()).await;
    assert!(started);
    assert_eq!(
        *deps.title_inputs.lock().unwrap(),
        vec![ChatTitleStartInput {
            chat_id: "chat-1".to_owned(),
            provider_id: "openai-codex".to_owned(),
            model: "gpt-5.4".to_owned(),
        }]
    );
}

/// ts: only an explicit visible user Stop origin is acceptance evidence
#[test]
fn only_an_explicit_visible_user_stop_origin_is_acceptance_evidence() {
    assert!(is_explicit_user_stop(Some("user_stop")));
    for origin in [Some("lifecycle"), Some("navigation"), Some("unmount"), Some("stop"), Some(""), None] {
        assert!(!is_explicit_user_stop(origin));
    }
}

/// ts: rapid A to B to A navigation cannot append a newer user turn while A drains
#[test]
fn rapid_a_to_b_to_a_navigation_cannot_append_a_newer_user_turn_while_a_drains() {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let mut messages = vec!["user-1".to_owned()];
    let mut generation_busy = true;
    let append_user = |messages: &mut Vec<String>, message: &str, busy: bool| -> bool {
        let Some(turn) = admission.try_begin("chat-a", message, "renderer", busy) else {
            return false;
        };
        messages.push(message.to_owned());
        let _ = turn.release();
        let _ = turn.settle_async_work(false);
        true
    };

    assert!(!append_user(&mut messages, "user-2", generation_busy));
    assert_eq!(messages, vec!["user-1"]);

    messages.push("assistant-1".to_owned());
    generation_busy = false;
    assert!(append_user(&mut messages, "user-2", generation_busy));
    assert_eq!(messages, vec!["user-1", "assistant-1", "user-2"]);

    let append = admission.try_begin("chat-a", "turn-3", "renderer", false).unwrap();
    assert!(admission.is_admitted("chat-a"));
    assert!(admission.try_begin("chat-a", "turn-4", "scheduler", false).is_none());
    assert!(!admission.is_admitted("chat-b"));

    append.release().unwrap();
    append.settle_async_work(false).unwrap();
    append.release().unwrap();
    assert!(!admission.is_admitted("chat-a"));
    assert!(admission.try_begin("chat-a", "turn-4", "scheduler", false).is_some());
}

/// ts: desktop execution options hand off the appended turn only for its exact owner
#[test]
fn desktop_execution_options_hand_off_the_appended_turn_only_for_its_exact_owner() {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let lease = admission.try_begin("chat-a", "turn-1", "renderer-document-1", false).unwrap();
    let events: Arc<Mutex<Vec<String>>> = Arc::default();
    let events_accept = Arc::clone(&events);
    let options = desktop_chat_execution_options(
        "turn-1",
        Arc::new(move || events_accept.lock().unwrap().push("accepted".to_owned())),
        None,
    );
    lease.settle_async_work(false).unwrap();

    assert_eq!(
        admission.handoff::<String>("chat-a", "wrong-turn", "renderer-document-1", |_, _| {
            events.lock().unwrap().push("stolen".to_owned());
            Ok(())
        }),
        Ok(false)
    );
    assert!(!admission.release_matching("chat-a", "turn-1", "renderer-document-2"));
    assert_eq!(
        admission.handoff::<String>("chat-a", &options.turn_id, "renderer-document-2", |_, _| {
            events.lock().unwrap().push("stolen".to_owned());
            Ok(())
        }),
        Ok(false)
    );
    assert!(events.lock().unwrap().is_empty());
    assert!(admission.is_admitted("chat-a"));

    assert_eq!(
        admission.handoff::<String>("chat-a", &options.turn_id, "renderer-document-1", |_, _| {
            assert!(admission.is_admitted("chat-a"));
            events.lock().unwrap().push("generation-registered".to_owned());
            Ok(())
        }),
        Ok(true)
    );
    assert_eq!(*events.lock().unwrap(), vec!["generation-registered"]);
    assert!(!admission.is_admitted("chat-a"));
    (options.on_turn_accepted)();
    assert_eq!(*events.lock().unwrap(), vec!["generation-registered", "accepted"]);
}

/// ts: renderer and scheduler turns cannot interleave or orphan their transcript order
#[test]
fn renderer_and_scheduler_turns_cannot_interleave_or_orphan_their_transcript_order() {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let mut messages = Vec::new();
    let generation_busy = Arc::new(AtomicBool::new(false));

    let renderer = admission
        .try_begin("chat-a", "renderer-1", "renderer-document", generation_busy.load(Ordering::SeqCst))
        .unwrap();
    messages.push("renderer-user".to_owned());
    renderer.settle_async_work(false).unwrap();
    assert!(
        admission
            .try_begin("chat-a", "schedule-1", "scheduled-owner", generation_busy.load(Ordering::SeqCst))
            .is_none()
    );

    let busy_ref = Arc::clone(&generation_busy);
    assert_eq!(
        admission.handoff::<String>("chat-a", "renderer-1", "renderer-document", |_, _| {
            busy_ref.store(true, Ordering::SeqCst);
            Ok(())
        }),
        Ok(true)
    );
    assert!(
        admission
            .try_begin("chat-a", "schedule-1", "scheduled-owner", generation_busy.load(Ordering::SeqCst))
            .is_none()
    );
    messages.push("renderer-assistant".to_owned());
    generation_busy.store(false, Ordering::SeqCst);

    let scheduled =
        admission.try_begin("chat-a", "schedule-1", "scheduled-owner", generation_busy.load(Ordering::SeqCst)).unwrap();
    messages.push("scheduled-output".to_owned());
    scheduled.release().unwrap();
    scheduled.settle_async_work(false).unwrap();
    assert_eq!(messages, vec!["renderer-user", "renderer-assistant", "scheduled-output"]);
}

/// ts: throwing generation registration fails closed until the owner releases
#[test]
fn throwing_generation_registration_fails_closed_until_the_owner_releases() {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let lease = admission.try_begin("chat-a", "turn-1", "renderer", false).unwrap();
    lease.settle_async_work(false).unwrap();
    let err = admission.handoff::<&str>("chat-a", "turn-1", "renderer", |_, _| Err("registration failed")).unwrap_err();
    assert_eq!(err, HandoffFailure::Registration("registration failed"));
    assert!(admission.is_admitted("chat-a"));
    lease.release().unwrap();
    assert!(!admission.is_admitted("chat-a"));
}

/// ts: a send is counted once, and only for a turn that actually started
#[tokio::test]
async fn a_send_is_counted_once_and_only_for_a_turn_that_actually_started() {
    let p = params();
    let cancelled = MockStartDeps::new(false);
    start_generation_and_maybe_title(&cancelled, "stream-1", &p).await;
    assert_eq!(cancelled.counted.load(Ordering::SeqCst), 0);

    let started = MockStartDeps::new(true);
    start_generation_and_maybe_title(&started, "stream-1", &p).await;
    assert_eq!(started.counted.load(Ordering::SeqCst), 1);
}
