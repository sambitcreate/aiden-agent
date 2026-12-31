//! Behaviour of the Remote Bot session service that the TypeScript suite does not cover.
//!
//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_bot_runtime::bot_handoffs::create_bot_handoffs;
use aiden_bot_runtime::bot_session_service::{
    BotSendInput, BotSessionService, BotSessionServiceOptions, create_bot_session_service,
};
use aiden_bot_runtime::durable_harness::{DurableModelProvider, DurableModelRef, DurableModelRequest};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::plans::BotPlanView;
use aiden_json::Value;
use aiden_pi_ai::types::AssistantMessage;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::streams::service::Pull;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionRuntime, AidenRemoteBotSessionService, AudienceOptions,
    BotSessionError, BotSessionServiceRuntime, BotSessionState, BotTurnIntents, PlansPort, RuntimeResumeOptions,
    Subscription, project_bot_transcript, redact_remote_error, redact_remote_text,
};
use aiden_remote_server::sse::SseCursor;
use serde_json::{Value as SjValue, json as sjson};

use crate::aiden_remote_bot_session_support::*;

/// A model that never answers until it is stopped.
struct Waiting;
impl DurableModelProvider for Waiting {
    fn generate(
        &self,
        _request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        Box::pin(async move {
            signal.cancelled().await;
            Err("aborted".to_owned())
        })
    }
}

fn real_sessions(profile: &std::path::Path) -> BotSessionService {
    create_bot_session_service(BotSessionServiceOptions {
        profile_dir: profile.to_path_buf(),
        config_dir: None,
        service_dir: None,
        models: Arc::new(|_| Arc::new(Waiting) as Arc<dyn DurableModelProvider>),
        build_registry: None,
        resolve_model: Arc::new(|_| {
            Box::pin(async { Ok(Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() })) })
        }),
        known_bot_ids: Some(Arc::new(|| Box::pin(async { Ok(HashSet::from([BOT_ID.to_owned()])) }))),
        after_paused: Vec::new(),
        delete_effects: Vec::new(),
        on_pause_error: None,
        on_deleted: None,
        now: None,
    })
    .unwrap()
}

/// rust-only: through the real session service, a phone sees the person's waiting message and never a routine's
#[tokio::test]
async fn a_routine_waiting_behind_a_real_run_is_never_shown_as_the_persons_message() {
    let profile = tempfile::tempdir().unwrap();
    let sessions = real_sessions(profile.path());
    let runtime = Arc::new(BotSessionServiceRuntime::new(sessions.clone()));
    let shared: Arc<dyn AidenRemoteBotSessionRuntime> = runtime;
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(
            bots_harness(None, true).bots,
            Arc::new(move || {
                let shared = Arc::clone(&shared);
                Box::pin(async move { Ok(shared) })
            }),
        )
        .with_turn_intents(BotTurnIntents::new()),
    );
    let send = |text: &str, id: &str, label: Option<&str>| BotSendInput {
        request_id: Some(id.to_owned()),
        routine_label: label.map(str::to_owned),
        ..BotSendInput::new(text)
    };
    sessions.send(BOT_ID, send("Start the report", "desk-1", None)).await.unwrap();
    sessions.send(BOT_ID, send("Secret routine prompt", "routine:t1:1", Some("Inbox"))).await.unwrap();
    sessions.send(BOT_ID, send("And add a chart", "desk-2", None)).await.unwrap();
    let options = AudienceOptions { activity: true, ..AudienceOptions::default() };
    let session = service.session(BOT_ID, options).await.unwrap();
    assert_eq!(session.get("state").and_then(Value::as_str), Some("running"));
    let queued = session.get("queued").and_then(Value::as_array).unwrap();
    let texts: Vec<_> = queued.iter().filter_map(|item| item.get("text").and_then(Value::as_str)).collect();
    assert_eq!(texts, ["And add a chart"]);
    let phase = session.get("activity").and_then(|activity| activity.get("phase")).and_then(Value::as_str);
    assert_eq!(phase, Some("preparing"), "a real run says what it is doing");
    service.close().await;
    sessions.shutdown().await.unwrap();
}

/// rust-only: the real session service's refusals reach the phone layer with their own reason
#[tokio::test]
async fn the_real_session_service_keeps_each_refusals_reason() {
    let profile = tempfile::tempdir().unwrap();
    let sessions = real_sessions(profile.path());
    let runtime = BotSessionServiceRuntime::new(sessions.clone());
    let resume = |id: &str| runtime.resume(BOT_ID.to_owned(), id.to_owned(), RuntimeResumeOptions::default());
    // A Resume that could not be recorded is not an unconfirmed charge.
    assert_eq!(resume("not an id!").await.unwrap_err().reason, "model_error");
    let paused = runtime.pause(BOT_ID.to_owned(), "phone".to_owned()).await.unwrap();
    assert!(matches!(paused, BotSessionState::Paused { by, .. } if by == "phone"));
    assert_eq!(resume("resume-1").await.unwrap_err().reason, "paused_by_person");
    sessions.delete_bot(BOT_ID).await.unwrap();
    assert_eq!(runtime.conversation(BOT_ID.to_owned()).await.map(|_| ()).unwrap_err().reason, "bot_deleted");
    sessions.shutdown().await.unwrap();
}

/// rust-only: a refusal keeps its own code; a person's pause is bot_paused only for a hand-off holder
#[tokio::test]
async fn a_session_read_keeps_the_code_of_whatever_refused_it() {
    let fake = fake_runtime(BotSessionState::Idle);
    let refusing = AidenRemoteBotSessionService::new(AidenRemoteBotSessionOptions::new(
        bots_harness(None, false).bots,
        Arc::new(|| Box::pin(async { Err(service_error(ErrorCode::CapabilityDenied, "Not here.", 403)) })),
    ));
    let refused = refusing.session(BOT_ID, AudienceOptions::default()).await;
    expect_error(refused, ErrorCode::CapabilityDenied, 403);

    let runtime = runtime_variant(&fake, None, |hooks| {
        hooks.conversation = Some(Arc::new(|_, _| {
            Box::pin(async { Err(BotSessionError::with_message("paused_by_person", "Paused.")) })
        }));
    });
    let handoffs = create_bot_handoffs();
    let service = service_with_options(runtime, bots_harness(None, false).bots, |options| {
        options.with_handoffs(handoffs_port(&handoffs), Arc::new(|_, _| Box::pin(async { Ok("focused".to_owned()) })))
    });
    expect_error(service.session(BOT_ID, AudienceOptions::default()).await, ErrorCode::OperationStale, 409);
    let holder = AudienceOptions { handoffs: true, ..AudienceOptions::default() };
    expect_error(service.session(BOT_ID, holder).await, ErrorCode::BotPaused, 409);
    expect_error(service.older_entries(BOT_ID, "1", None, holder).await, ErrorCode::BotPaused, 409);

    let broken = runtime_variant(&fake, None, |hooks| {
        hooks.state =
            Some(Arc::new(|_, _| Box::pin(async { Err(BotSessionError::with_message("", "disk I/O error")) })));
    });
    let failed = session_service(broken).session(BOT_ID, AudienceOptions::default()).await.unwrap_err();
    assert_eq!(failed.code(), None, "a storage failure is not a stale operation");
}

/// rust-only: revoking a device drops the frames already waiting for it
#[tokio::test]
async fn a_revoked_device_gets_nothing_more_not_even_frames_already_waiting() {
    let driven = TestConversation::from_entries(vec![user(1, "Hi")]);
    let service = session_service(fake_runtime_with_conversation(BotSessionState::Idle, driven.clone()));
    let mut cursor =
        service.open_events_cursor(DEVICE_ID, BOT_ID, AudienceOptions::default(), None, &|| Ok(())).await.unwrap();
    driven.emit(vec![user(1, "Hi"), assistant(2, "Private answer")]).await;
    service.revoke_device(DEVICE_ID);
    assert!(matches!(cursor.pull(), Pull::End));
    service.close().await;
}

/// rust-only: a device revoked while its stream registers is refused
#[tokio::test]
async fn a_device_revoked_while_its_stream_registers_is_refused() {
    let service = session_service(fake_runtime(BotSessionState::Idle));
    let admitted = AtomicBool::new(true);
    let admit = || {
        if admitted.swap(false, Ordering::SeqCst) {
            Ok(())
        } else {
            Err(service_error(ErrorCode::CredentialRevoked, "This device was removed.", 401))
        }
    };
    let opened = service.open_events_cursor(DEVICE_ID, BOT_ID, AudienceOptions::default(), None, &admit).await;
    assert_eq!(opened.map(|_| ()).unwrap_err().code(), Some(ErrorCode::CredentialRevoked));
    service.close().await;
}

#[derive(Default)]
struct FlakyPlans(Arc<AtomicBool>);
impl PlansPort for FlakyPlans {
    fn current(&self, _bot: String, _plan: Option<String>) -> BoxFut<'static, HostResult<Option<BotPlanView>>> {
        let failing = self.0.load(Ordering::SeqCst);
        Box::pin(async move { if failing { Err(HostError::msg("unreadable")) } else { Ok(None) } })
    }
    fn respond(&self, _bot: String, _plan: String, _decision: String) -> BoxFut<'static, HostResult<String>> {
        Box::pin(async { Ok("not_waiting".to_owned()) })
    }
    fn on_change(&self, _listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        Subscription::new(|| {})
    }
}

/// rust-only: a card that cannot be read holds the update back, and the next read sends it
#[tokio::test]
async fn an_unreadable_card_holds_an_update_back_and_the_next_read_sends_it() {
    let driven = TestConversation::from_entries(vec![user(1, "Hi")]);
    let runtime = fake_runtime_with_conversation(BotSessionState::Idle, driven.clone());
    let plans = FlakyPlans::default();
    let failing = Arc::clone(&plans.0);
    let service =
        service_with_options(runtime, bots_harness(None, false).bots, |options| options.with_plans(Arc::new(plans)));
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| s.frames.len() == 1, "the snapshot").await;
    failing.store(true, Ordering::SeqCst);
    driven.emit(vec![user(1, "Hi"), assistant(2, "Hello")]).await;
    tokio::time::timeout(Duration::from_millis(20), stream.until(|s| s.frames.len() > 1, "nothing")).await.unwrap_err();
    failing.store(false, Ordering::SeqCst);
    service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    stream.until(|s| s.frames.len() == 2, "the held entry").await;
    assert_eq!(frame_type(&stream.frames[1]), "entry");
    assert!(gapless(&stream.frames));
    service.close().await;
}

/// rust-only: streams opened while a reply streams never miss or reorder a frame
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streams_opened_while_a_reply_streams_start_exactly_after_their_snapshot() {
    let driven = TestConversation::from_entries(vec![user(1, "Hi")]);
    let service = session_service(fake_runtime_with_conversation(BotSessionState::Idle, driven.clone()));
    service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    let writer = tokio::spawn(async move {
        for step in 0..200 {
            driven.emit_partial(vec![user(1, "Hi")], Some(&format!("word {step}"))).await;
            tokio::task::yield_now().await;
        }
        driven.emit_partial(vec![user(1, "Hi")], Some("done")).await;
    });
    let mut streams = Vec::new();
    for _ in 0..20 {
        streams.push(open_stream(&service, BOT_ID).await);
        tokio::task::yield_now().await;
    }
    writer.await.unwrap();
    for stream in &mut streams {
        stream.until(|s| s.raw.last().is_some_and(|raw| raw.contains("\"done\"")), "the last words").await;
        assert!(gapless(&stream.frames));
    }
    service.close().await;
}

fn call(id: u64, call_id: &str) -> SjValue {
    let content = sjson!([{ "type": "toolCall", "id": call_id, "name": "bash", "arguments": {} }]);
    assistant_with(id, "", "toolUse", Some(content), None)
}

fn blocked(id: u64, call_id: &str) -> SjValue {
    sjson!({ "id": id, "kind": "pi.tool-result", "model": [{
        "role": "toolResult", "toolCallId": call_id, "toolName": "bash", "isError": true, "content": [], "timestamp": 5,
    }] })
}

fn rule_answer(id: u64, call_id: &str, action: &str) -> SjValue {
    sjson!({ "id": id, "kind": "aiden.handoff-result", "data": {
        "kind": "action", "outcome": "done", "action": action, "toolCallId": call_id,
        "rule": { "id": "rule-1", "label": "Payments" },
    } })
}

/// rust-only: a rule's hand-off answer follows its own call, also when a provider reuses the call id
#[test]
fn a_rules_handoff_answer_shows_after_its_own_call() {
    let shown = project_bot_transcript(&[
        user(1, "Pay it"),
        call(2, "call_1"),
        blocked(3, "call_1"),
        rule_answer(4, "call_1", "Pay the bill"),
        user(5, "Again"),
        call(6, "call_1"),
        rule_answer(7, "call_1", "Pay the rent"),
    ]);
    let rows: Vec<_> = shown
        .iter()
        .filter(|entry| entry["type"] == "handoff_result")
        .map(|entry| (entry["id"].as_str().unwrap(), entry["action"].as_str().unwrap()))
        .collect();
    assert_eq!(rows, [("handoff:call_1", "Pay the bill"), ("handoff:call_1:7", "Pay the rent")]);
}

/// rust-only: text for a phone hides paths and keys exactly where the TypeScript patterns do
#[test]
fn phone_text_hides_paths_and_keys_where_the_typescript_patterns_do() {
    let cases = HashMap::from([
        ("log/Users/alice/secret.txt failed", "log[path] failed"),
        ("see file:///Users/alice/a.txt", "see [path]"),
        ("clean /tmp and ~ first", "clean /tmp and ~ first"),
        ("open ~/Notes/a.md)", "open [path])"),
        ("at C:\\Users\\a.txt", "at [path]"),
        ("key sk-abcdefghijklmnop", "key [redacted]"),
    ]);
    for (text, shown) in cases {
        assert_eq!(redact_remote_text(text, 500), shown, "{text}");
    }
}

/// ts: routine errors consult the shared runtime secret registry
#[test]
fn routine_errors_consult_the_shared_runtime_secret_registry() {
    let opaque = "remote-opaque-runtime-secret-5214";
    aiden_shared::redaction::replace_secret_group("test:remote-routine-registry", [opaque]);
    let redacted = redact_remote_error(&format!("failed with {opaque}"));
    assert!(!redacted.contains(opaque), "{redacted}");
    assert!(redacted.contains("[redacted]"), "{redacted}");
    aiden_shared::redaction::clear_secret_group("test:remote-routine-registry");
}

/// rust-only: Retry after a Stop hook made the Bot go on sends the person's words again, never the
/// hook's, which no row shows either. The Electron app offers the hook's (live-projection.ts:1222, :1295)
#[test]
fn a_failed_answer_after_a_stop_hook_offers_the_persons_words_again() {
    let hook = "[Aiden hook] Stop hook asked you to keep going before you finish:\nThe tests fail.";
    let mut marked = user(3, hook);
    marked["data"] = sjson!({ "answerHook": true });
    for hook in [marked, user(3, hook)] {
        let failed = assistant_with(4, "", "error", Some(sjson!([])), Some("overloaded"));
        let rows = project_bot_transcript(&[user(1, "Fix it"), assistant(2, "Done."), hook, failed]);
        let kinds: Vec<_> = rows.iter().map(|row| row["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["user", "assistant", "failed_turn"], "{rows:?}");
        assert_eq!(rows[2]["retryText"], "Fix it");
    }
}
