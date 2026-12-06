//! port-of: main/services/pi-agent-runtime-harness.test.ts

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentError, AgentEvent, AgentHooks, AgentListener, AgentMessage, CancelSignal, CompletedTurn, TurnAction,
};
use aiden_agent_runtime::harness::{BeforeQueuedUser, HarnessExtras, QueueOptions, SteeringReceiptEvent};
use aiden_agent_runtime::session::{
    CompactionAppend, EntryKind, MemorySession, SessionContext, SessionEntry, SessionError, SessionPort,
};
use aiden_agent_runtime::{HostFaultKind, OutcomeKind, QueueKind, QueueReceipt, QueueRejection, RunInput, RunOptions};
use aiden_agent_testkit::{FakeTool, FauxStep, error_reply, llm_text, message_text, text_reply, tool_reply, user};
use aiden_json::{Value, json};
use aiden_pi_ai::Message;
use async_trait::async_trait;
use tokio::sync::{Notify, oneshot};

use crate::support::{Managed, managed, prompt};

fn steps(replies: Vec<aiden_pi_ai::AssistantMessage>) -> Vec<FauxStep> {
    replies.into_iter().map(FauxStep::Reply).collect()
}

fn append(text: &str) -> RunInput {
    RunInput::AppendAndRun { message: prompt(text), following: Vec::new() }
}

fn user_text(message: &AgentMessage) -> Option<String> {
    match message {
        AgentMessage::User(_) => Some(message_text(message)),
        _ => None,
    }
}

fn steer_wait_tool() -> (Arc<FakeTool>, Arc<Notify>, Arc<Notify>) {
    let release = Arc::new(Notify::new());
    let tool = Arc::new(FakeTool::text("wait_for_steer", "ready").gated(release.clone()));
    let started = tool.started();
    (tool, started, release)
}

type AsyncProjectFn = Arc<
    dyn Fn(AgentMessage, CancelSignal) -> Pin<Box<dyn Future<Output = Result<String, AgentError>> + Send>>
        + Send
        + Sync,
>;

struct FnProjector(AsyncProjectFn);

#[async_trait]
impl BeforeQueuedUser for FnProjector {
    async fn project(&self, message: &AgentMessage, signal: &CancelSignal) -> Result<String, AgentError> {
        (self.0)(message.clone(), signal.clone()).await
    }
}

fn sync_projector<F>(f: F) -> Arc<dyn BeforeQueuedUser>
where
    F: Fn(&AgentMessage, &CancelSignal) -> Result<String, AgentError> + Send + Sync + 'static,
{
    let f = Arc::new(f);
    Arc::new(FnProjector(Arc::new(move |msg, sig| {
        let f = f.clone();
        Box::pin(async move { f(&msg, &sig) })
    })))
}

struct FnListener(Arc<dyn Fn(&AgentEvent) + Send + Sync>);

#[async_trait]
impl AgentListener for FnListener {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        (self.0)(event);
        Ok(())
    }
}

/// `createWorkspaceChatHooks(...).extension({ inputContext: contexts.lookup })` over
/// `createRunInputContexts()`: entries are keyed by the queued input's timestamp and answer only a
/// user message with that input's exact text, so another message sharing the millisecond never
/// picks one up.
struct HookContextByMessage {
    contexts: Arc<Mutex<HashMap<u64, (String, String)>>>,
}

#[async_trait]
impl AgentHooks for HookContextByMessage {
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        let map = self.contexts.lock().unwrap();
        let out = messages
            .into_iter()
            .map(|msg| match msg {
                AgentMessage::User(ref u) => {
                    let t = message_text(&msg);
                    match map.get(&(u.timestamp as u64)) {
                        Some((text, ctx)) if *text == t => AgentMessage::user_text(format!("{t}\n{ctx}"), u.timestamp),
                        _ => msg,
                    }
                }
                other => other,
            })
            .collect();
        Ok(out)
    }
}

struct EndRunHooks;

#[async_trait]
impl AgentHooks for EndRunHooks {
    async fn finish_turn(
        &self,
        _turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        Ok(Some(TurnAction::End))
    }
}

struct FailingBranchSession {
    inner: Arc<MemorySession>,
    fail_next_branch: Arc<Mutex<bool>>,
}

#[async_trait]
impl SessionPort for FailingBranchSession {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        self.inner.append_message(message).await
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        self.inner.append_compaction(compaction).await
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.inner.append_branch_summary(from_id, summary).await
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.inner.append_custom_entry(custom_type, data).await
    }
    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        self.inner.build_context().await
    }
    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        let should_fail = {
            let mut fail = self.fail_next_branch.lock().unwrap();
            let v = *fail;
            *fail = false;
            v
        };
        if should_fail {
            return Err(SessionError("injected journal read failure".to_owned()));
        }
        self.inner.branch().await
    }
    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.inner.entries().await
    }
    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        self.inner.leaf_id().await
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        self.inner.move_to(id).await
    }
}

fn has_chat_message_marker(branch: &[SessionEntry], expected_id: &str) -> bool {
    branch.iter().any(|entry| match &entry.kind {
        EntryKind::Custom { custom_type, data } => {
            custom_type == "aiden.chat-message.v1"
                && data.get("chatMessageId").and_then(Value::as_str) == Some(expected_id)
        }
        _ => false,
    })
}

/// One visible chat row: `(id, role, content)`.
type VisibleRow = (String, String, String);

/// `admittedInputFixture`: a managed harness whose `beforeQueuedUser` projection mirrors
/// llm-client (every queued user without a committed id becomes a new `projected-N` row), plus
/// the visible chat the admission commits into before it queues.
struct AdmittedFixture {
    m: crate::support::ManagedHarness,
    visible_chat: Arc<Mutex<Vec<VisibleRow>>>,
    at_tool: Arc<Notify>,
    release: Arc<Notify>,
}

fn admitted_fixture(replies: Vec<aiden_pi_ai::AssistantMessage>, host: Option<Arc<dyn AgentHooks>>) -> AdmittedFixture {
    let (tool, at_tool, release) = steer_wait_tool();
    let visible_chat = Arc::new(Mutex::new(Vec::<VisibleRow>::new()));
    let projected_ids = Arc::new(Mutex::new(0usize));
    let m = managed(
        steps(replies),
        Managed {
            tools: vec![tool],
            host,
            extras: HarnessExtras {
                before_queued_user: Some(sync_projector({
                    let visible_chat = visible_chat.clone();
                    move |msg, _| {
                        let mut n = projected_ids.lock().unwrap();
                        *n += 1;
                        let id = format!("projected-{}", *n);
                        visible_chat.lock().unwrap().push((
                            id.clone(),
                            "user".to_owned(),
                            user_text(msg).unwrap_or_default(),
                        ));
                        Ok(id)
                    }
                })),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    AdmittedFixture { m, visible_chat, at_tool, release }
}

/// The admission's result (`ChatRunInputAdmissionResult`) for an admitted input.
#[derive(Debug, PartialEq, Eq)]
struct Admitted {
    admitted: bool,
    queue: QueueKind,
    committed: bool,
    message_id: String,
}

/// The harness side of `createChatRunInputAdmission.admit` with `newMessageId: () =>
/// "committed-steer"`: the admission commits the visible message first, then queues it with that
/// id. (The admission service itself lives in aiden-chat-orchestration, which this crate cannot
/// depend on; its own parity tests cover it.)
fn admit(fixture: &AdmittedFixture, queue: QueueKind, text: &str) -> Admitted {
    let message_id = "committed-steer".to_owned();
    fixture.visible_chat.lock().unwrap().push((message_id.clone(), "user".to_owned(), text.to_owned()));
    let options = QueueOptions { visible_chat_message_id: Some(message_id.clone()) };
    let receipt = match queue {
        QueueKind::Steer => fixture.m.harness.queue_steer_with_options(user(text), options),
        QueueKind::FollowUp => fixture.m.harness.queue_follow_up_with_options(user(text), options),
    };
    match receipt {
        QueueReceipt::Accepted(kind) => Admitted { admitted: true, queue: kind, committed: true, message_id },
        QueueReceipt::Rejected(reason) => panic!("admission refused: {reason:?}"),
    }
}

fn visible_ids(fixture: &AdmittedFixture) -> Vec<String> {
    fixture.visible_chat.lock().unwrap().iter().map(|(id, _, _)| id.clone()).collect()
}

fn committed_steer(queue: QueueKind) -> Admitted {
    Admitted { admitted: true, queue, committed: true, message_id: "committed-steer".to_owned() }
}

/// ts: managed steering is accepted only while active and queued input is durable
#[tokio::test]
async fn managed_steering_is_accepted_only_while_active_and_queued_input_is_durable() {
    let projected = Arc::new(Mutex::new(Vec::<String>::new()));
    let receipts = Arc::new(Mutex::new(Vec::<SteeringReceiptEvent>::new()));
    let (tool, at_tool, release) = steer_wait_tool();
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "wait_for_steer", json!({}))])),
            FauxStep::Reply(text_reply("steered")),
        ],
        Managed {
            tools: vec![tool],
            extras: HarnessExtras {
                before_queued_user: Some(sync_projector({
                    let projected = projected.clone();
                    move |msg, _| {
                        let txt = user_text(msg).ok_or_else(|| AgentError::new("Unexpected queued message."))?;
                        projected.lock().unwrap().push(txt);
                        Ok("visible-steer-message".to_owned())
                    }
                })),
                on_steering_receipt: Some(Arc::new({
                    let receipts = receipts.clone();
                    move |e| receipts.lock().unwrap().push(e.clone())
                })),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    assert_eq!(m.harness.queue_steer(user("too early")), QueueReceipt::Rejected(QueueRejection::NotActive));
    let running = tokio::spawn({
        let h = m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    at_tool.notified().await;
    assert!(!m.harness.has_undelivered_steer());
    assert_eq!(m.harness.queue_steer(user("new instruction")), QueueReceipt::Accepted(QueueKind::Steer));
    // Pi holds steering until the running tool returns.
    assert!(m.harness.has_undelivered_steer());
    release.notify_one();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::Completed);
    assert!(!m.harness.has_undelivered_steer());
    let users: Vec<_> = m.session.build_context().await.unwrap().messages.iter().filter_map(user_text).collect();
    assert_eq!(users, vec!["start", "new instruction"]);
    assert_eq!(*projected.lock().unwrap(), vec!["new instruction"]);
    assert!(has_chat_message_marker(&m.session.branch().await.unwrap(), "visible-steer-message"));
    let undelivered = m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.messages.is_empty());
    assert!(undelivered.committed.is_empty());
    assert!(undelivered.late.is_none());
    assert_eq!(receipts.lock().unwrap().len(), 2);
}

/// ts: Stop before Pi emits accepted steering reports it as undelivered
#[tokio::test]
async fn stop_before_pi_emits_accepted_steering_reports_it_as_undelivered() {
    let projected = Arc::new(Mutex::new(Vec::<String>::new()));
    let (tool, at_tool, _release) = steer_wait_tool();
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "wait_for_steer", json!({}))])),
            FauxStep::Reply(text_reply("never reached")),
        ],
        Managed {
            tools: vec![tool],
            extras: HarnessExtras {
                before_queued_user: Some(sync_projector({
                    let projected = projected.clone();
                    move |msg, _| {
                        projected.lock().unwrap().push(user_text(msg).unwrap_or_default());
                        Ok("visible".to_owned())
                    }
                })),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let running = tokio::spawn({
        let h = m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    at_tool.notified().await;
    assert_eq!(m.harness.queue_steer(user("keep this guidance")), QueueReceipt::Accepted(QueueKind::Steer));
    m.harness.cancel_and_settle().await;
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
    assert!(projected.lock().unwrap().is_empty());
    let undelivered = m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.late.is_none());
    assert_eq!(undelivered.messages.iter().filter_map(user_text).collect::<Vec<_>>(), vec!["keep this guidance"]);
    // Taking is one-shot, and nothing reached the journal.
    let second = m.harness.take_undelivered_queued().unwrap();
    assert!(second.messages.is_empty());
    assert!(second.committed.is_empty());
    assert!(second.late.is_none());
    assert!(
        !m.session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| user_text(m).as_deref() == Some("keep this guidance"))
    );
}

/// ts: admitted steering appears once in the visible chat and journals its committed id
#[tokio::test]
async fn admitted_steering_appears_once_in_the_visible_chat_and_journals_its_committed_id() {
    let fixture =
        admitted_fixture(vec![tool_reply(&[("c1", "wait_for_steer", json!({}))]), text_reply("steered")], None);
    let running = tokio::spawn({
        let h = fixture.m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    fixture.at_tool.notified().await;
    assert_eq!(admit(&fixture, QueueKind::Steer, "shorter please"), committed_steer(QueueKind::Steer));
    fixture.release.notify_one();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::Completed);
    let matches: Vec<_> = fixture
        .visible_chat
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, _, content)| content == "shorter please")
        .map(|(id, _, _)| id.clone())
        .collect();
    assert_eq!(matches, vec!["committed-steer"]);
    let users: Vec<_> =
        fixture.m.session.build_context().await.unwrap().messages.iter().filter_map(user_text).collect();
    assert_eq!(users, vec!["start", "shorter please"]);
    assert!(has_chat_message_marker(&fixture.m.session.branch().await.unwrap(), "committed-steer"));
    let undelivered = fixture.m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.messages.is_empty());
    assert!(undelivered.committed.is_empty());
    assert!(undelivered.late.is_none());
}

/// ts: two inputs admitted in the same millisecond each reach the model with only their own hook context
#[tokio::test]
async fn two_inputs_admitted_in_the_same_millisecond_each_reach_the_model_with_only_their_own_hook_context() {
    // The run's prompt shares that millisecond too, and an input the queue refuses leaves no
    // context behind for a later message to pick up.
    let contexts = Arc::new(Mutex::new(HashMap::<u64, (String, String)>::new()));
    let user_texts = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let (tool, at_tool, release) = steer_wait_tool();
    let rec = |out: Arc<Mutex<Vec<Vec<String>>>>| {
        FauxStep::Build(Box::new(move |msgs: &[Message]| {
            let users: Vec<String> = msgs.iter().filter(|m| matches!(m, Message::User(_))).map(llm_text).collect();
            out.lock().unwrap().push(users);
            text_reply("done")
        }))
    };
    // Pi hands over one steer per turn boundary, so each input gets a request.
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "wait_for_steer", json!({}))])),
            rec(user_texts.clone()),
            rec(user_texts.clone()),
        ],
        Managed {
            tools: vec![tool],
            host: Some(Arc::new(HookContextByMessage { contexts: contexts.clone() })),
            extras: HarnessExtras {
                before_queued_user: Some(sync_projector(|_, _| Ok("visible".to_owned()))),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let running = tokio::spawn({
        let h = m.harness.clone();
        async move {
            h.run_managed(
                RunInput::AppendAndRun { message: AgentMessage::user_text("start", 5.0), following: Vec::new() },
                RunOptions::default(),
            )
            .await
        }
    });
    at_tool.notified().await;
    // The admission (`now: () => 5`) gives queued input `max(now, last queued + 1)` and attaches
    // its screened context only after the queue accepts it; a refused input's timestamp is not
    // remembered, so the next input reuses it.
    let mut ids = 0;
    let mut last_queued_at = f64::NEG_INFINITY;
    let mut admit = |text: &str, refuse_for_capacity: bool| -> bool {
        let timestamp = f64::max(5.0, last_queued_at + 1.0);
        ids += 1;
        let options = QueueOptions { visible_chat_message_id: Some(format!("committed-{ids}")) };
        // TS's agent adapter answers `{ accepted: false, reason: "capacity" }` for gamma.
        if refuse_for_capacity {
            return false;
        }
        let receipt = m.harness.queue_steer_with_options(AgentMessage::user_text(text, timestamp), options);
        if !matches!(receipt, QueueReceipt::Accepted(QueueKind::Steer)) {
            return false;
        }
        last_queued_at = timestamp;
        contexts.lock().unwrap().insert(timestamp as u64, (text.to_owned(), format!("context-for-{text}")));
        true
    };
    assert!(admit("alpha", false));
    assert!(!admit("gamma", true));
    assert!(admit("beta", false));
    release.notify_one();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::Completed);

    let captured = user_texts.lock().unwrap();
    let final_users = captured.last().unwrap();
    let [start, alpha, beta, rest @ ..] = final_users.as_slice() else { panic!("expected three user messages") };
    assert!(rest.is_empty(), "the refused input never reached the model");
    assert_eq!(start, "start");
    assert!(alpha.starts_with("alpha\n") && alpha.ends_with("context-for-alpha"), "{alpha}");
    assert!(!alpha.contains("context-for-beta") && !alpha.contains("context-for-gamma"));
    assert!(beta.starts_with("beta\n") && beta.ends_with("context-for-beta"), "{beta}");
    assert!(!beta.contains("context-for-alpha") && !beta.contains("context-for-gamma"));
}

/// ts: Stop before Pi reads admitted steering keeps it as history, not undelivered guidance
#[tokio::test]
async fn stop_before_pi_reads_admitted_steering_keeps_it_as_history_not_undelivered_guidance() {
    let fixture =
        admitted_fixture(vec![tool_reply(&[("c1", "wait_for_steer", json!({}))]), text_reply("never reached")], None);
    let running = tokio::spawn({
        let h = fixture.m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    fixture.at_tool.notified().await;
    assert!(admit(&fixture, QueueKind::Steer, "committed early").admitted);
    fixture.m.harness.cancel_and_settle().await;
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
    assert_eq!(visible_ids(&fixture), vec!["committed-steer"]);
    let undelivered = fixture.m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.messages.is_empty());
    assert_eq!(undelivered.committed, vec!["committed-steer"]);
    assert!(undelivered.late.is_none());
}

/// ts: Stop after a queued follow-up is admitted keeps it as history and never runs it
#[tokio::test]
async fn stop_after_a_queued_follow_up_is_admitted_keeps_it_as_history_and_never_runs_it() {
    // Remote "Queue to run next" enters Pi's follow-up queue through the shared admission. Stop
    // must not run it later, return it to a draft, or duplicate it.
    let fixture = admitted_fixture(
        vec![tool_reply(&[("c1", "wait_for_steer", json!({}))]), text_reply("answered the next turn")],
        None,
    );
    let running = tokio::spawn({
        let h = fixture.m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    fixture.at_tool.notified().await;
    assert_eq!(admit(&fixture, QueueKind::FollowUp, "then do this"), committed_steer(QueueKind::FollowUp));
    fixture.m.harness.cancel_and_settle().await;
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
    assert_eq!(fixture.m.model.call_count(), 1);
    assert_eq!(
        *fixture.visible_chat.lock().unwrap(),
        vec![("committed-steer".to_owned(), "user".to_owned(), "then do this".to_owned())]
    );
    let undelivered = fixture.m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.messages.is_empty());
    assert_eq!(undelivered.committed, vec!["committed-steer"]);
    assert!(undelivered.late.is_none());

    // Production starts the next turn by syncing the persisted chat into Pi. Pi never read the
    // stopped follow-up, so it has no journal marker and enters the model's context once, as
    // earlier history. It is never run as its own turn: the next request costs exactly one more
    // model call, and the only new answer responds to that request.
    // (`syncChatMessagesToPiSession` is the chat-sync port of D11; until it lands this appends
    // the visible rows the way it does: the message, then its chat-message marker.)
    fixture.m.harness.reset().unwrap();
    let rows = fixture.visible_chat.lock().unwrap().clone();
    for (id, _, content) in rows {
        fixture.m.session.append_message(&AgentMessage::user_text(content, 2.0)).await.unwrap();
        fixture.m.session.append_custom_entry("aiden.chat-message.v1", json!({ "chatMessageId": id })).await.unwrap();
    }
    let next = fixture.m.harness.run_managed(append("new request"), RunOptions::default()).await.unwrap();
    assert_eq!(next.kind, OutcomeKind::Completed);
    assert_eq!(fixture.m.model.call_count(), 2);
    let ctx = fixture.m.session.build_context().await.unwrap().messages;
    let users: Vec<_> = ctx.iter().filter_map(user_text).collect();
    assert_eq!(users, vec!["start", "then do this", "new request"]);
    let last = ctx.last().unwrap();
    assert_eq!(last.role(), "assistant");
    assert_eq!(message_text(last), "answered the next turn");
    assert_eq!(visible_ids(&fixture), vec!["committed-steer"]);
}

/// ts: a committed follow-up a run ends without draining is reported as owed, not silently dropped
#[tokio::test]
async fn a_committed_follow_up_a_run_ends_without_draining_is_reported_as_owed_not_silently_dropped() {
    // A turn-end vote of "end" (a spending limit, a report-only extension) ends the run without
    // polling Pi's follow-up queue. The person's input is saved and was told it runs next, so the
    // host must start it.
    let fixture = admitted_fixture(
        vec![tool_reply(&[("c1", "wait_for_steer", json!({}))]), text_reply("never reached")],
        Some(Arc::new(EndRunHooks)),
    );
    let running = tokio::spawn({
        let h = fixture.m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    fixture.at_tool.notified().await;
    assert_eq!(admit(&fixture, QueueKind::FollowUp, "then do this"), committed_steer(QueueKind::FollowUp));
    fixture.release.notify_one();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::Completed);
    assert_eq!(fixture.m.model.call_count(), 1, "the run ended without answering the follow-up");
    let undelivered = fixture.m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.messages.is_empty());
    assert_eq!(undelivered.committed, vec!["committed-steer"]);
    assert!(undelivered.late.is_none());
    // Taking is one-shot.
    let second = fixture.m.harness.take_undelivered_queued().unwrap();
    assert!(second.messages.is_empty());
    assert!(second.committed.is_empty());
    assert!(second.late.is_none());
}

/// ts: a failed visible projection of queued input is a managed session failure with recovery
#[tokio::test]
async fn a_failed_visible_projection_of_queued_input_is_a_managed_session_failure_with_recovery() {
    let faults = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let (tool, at_tool, release) = steer_wait_tool();
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "wait_for_steer", json!({}))])),
            FauxStep::Reply(text_reply("must not run")),
        ],
        Managed {
            tools: vec![tool],
            extras: HarnessExtras {
                before_queued_user: Some(sync_projector({
                    let faults = faults.clone();
                    move |_, _| {
                        faults.lock().unwrap().push("projection");
                        Err(AgentError::new("chat store unavailable"))
                    }
                })),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let running = tokio::spawn({
        let h = m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    at_tool.notified().await;
    assert_eq!(m.harness.queue_steer(user("failed guidance")), QueueReceipt::Accepted(QueueKind::Steer));
    release.notify_one();
    let outcome = running.await.unwrap().unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Session));
    assert_eq!(*faults.lock().unwrap(), vec!["projection"]);
    let undelivered = m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.late.is_none());
    assert_eq!(undelivered.messages.iter().filter_map(user_text).collect::<Vec<_>>(), vec!["failed guidance"]);
    assert!(
        !m.session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| user_text(m).as_deref() == Some("failed guidance"))
    );
}

/// ts: cancellation does not wait on a stalled queued projection (${lateResult} later)
#[tokio::test]
async fn cancellation_does_not_wait_on_a_stalled_queued_projection_late_result_later() {
    for late_result in ["saved", "failed"] {
        let (tool, at_tool, release) = steer_wait_tool();
        let at_projection = Arc::new(Notify::new());
        let projection_signal = Arc::new(Mutex::new(None::<CancelSignal>));
        let (finish_tx, finish_rx) = oneshot::channel::<Result<String, AgentError>>();
        let finish_rx = Arc::new(Mutex::new(Some(finish_rx)));
        let m = managed(
            vec![
                FauxStep::Reply(tool_reply(&[("c1", "wait_for_steer", json!({}))])),
                FauxStep::Reply(text_reply("must not run")),
            ],
            Managed {
                tools: vec![tool],
                extras: HarnessExtras {
                    before_queued_user: Some(Arc::new(FnProjector(Arc::new({
                        let at_projection = at_projection.clone();
                        let projection_signal = projection_signal.clone();
                        let finish_rx = finish_rx.clone();
                        move |_, signal| {
                            *projection_signal.lock().unwrap() = Some(signal);
                            at_projection.notify_one();
                            let rx = finish_rx.lock().unwrap().take().unwrap();
                            Box::pin(async move { rx.await.unwrap_or_else(|_| Err(AgentError::new("dropped"))) })
                        }
                    })))),
                    ..HarnessExtras::default()
                },
                ..Managed::default()
            },
        );
        let running = tokio::spawn({
            let h = m.harness.clone();
            async move { h.run_managed(append("start"), RunOptions::default()).await }
        });
        at_tool.notified().await;
        assert_eq!(m.harness.queue_steer(user("in flight")), QueueReceipt::Accepted(QueueKind::Steer));
        release.notify_one();
        at_projection.notified().await;
        m.harness.cancel_and_settle().await;
        assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
        assert!(projection_signal.lock().unwrap().as_ref().is_some_and(CancelSignal::is_cancelled));
        let quarantine = m.harness.pending_durability_settlement();
        assert!(quarantine.is_some(), "the in-flight projection is quarantined as detached durability");
        let undelivered = m.harness.take_undelivered_queued().unwrap();
        assert!(undelivered.messages.is_empty());
        let late = undelivered.late.expect("the unresolved projection is reported separately");
        let mut late_handle = tokio::spawn(late);
        tokio::task::yield_now().await;
        assert!(!late_handle.is_finished());
        assert!(m.harness.take_undelivered_queued().unwrap().messages.is_empty());
        let outcome = if late_result == "saved" {
            Ok("late-visible-id".to_owned())
        } else {
            Err(AgentError::new("late failure"))
        };
        finish_tx.send(outcome).ok();
        quarantine.unwrap().await;
        let late_msgs = (&mut late_handle).await.unwrap();
        let expected: Vec<String> = if late_result == "saved" { Vec::new() } else { vec!["in flight".to_owned()] };
        assert_eq!(late_msgs.iter().filter_map(user_text).collect::<Vec<_>>(), expected);
    }
}

/// ts: a queued projection saved just after cancellation still forces transaction recovery
#[tokio::test]
async fn a_queued_projection_saved_just_after_cancellation_still_forces_transaction_recovery() {
    let (tool, at_tool, release) = steer_wait_tool();
    let at_projection = Arc::new(Notify::new());
    let (finish_tx, finish_rx) = oneshot::channel::<Result<String, AgentError>>();
    let finish_rx = Arc::new(Mutex::new(Some(finish_rx)));
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "wait_for_steer", json!({}))])),
            FauxStep::Reply(text_reply("must not run")),
        ],
        Managed {
            tools: vec![tool],
            extras: HarnessExtras {
                before_queued_user: Some(Arc::new(FnProjector(Arc::new({
                    let at_projection = at_projection.clone();
                    let finish_rx = finish_rx.clone();
                    move |_, _| {
                        at_projection.notify_one();
                        let rx = finish_rx.lock().unwrap().take().unwrap();
                        Box::pin(async move { rx.await.unwrap_or_else(|_| Err(AgentError::new("dropped"))) })
                    }
                })))),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let running = tokio::spawn({
        let h = m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    at_tool.notified().await;
    assert_eq!(m.harness.queue_steer(user("saved late")), QueueReceipt::Accepted(QueueKind::Steer));
    release.notify_one();
    at_projection.notified().await;
    let cancelling = tokio::spawn({
        let h = m.harness.clone();
        async move { h.cancel_and_settle().await }
    });
    tokio::task::yield_now().await;
    finish_tx.send(Ok("late-visible-id".to_owned())).ok();
    cancelling.await.unwrap();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
    tokio::task::yield_now().await;
    let settlement = m.harness.pending_durability_settlement();
    assert!(settlement.is_some(), "the settled late save must still require transaction recovery");
    settlement.unwrap().await;
    assert!(
        !m.session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| user_text(m).as_deref() == Some("saved late"))
    );
    let undelivered = m.harness.take_undelivered_queued().unwrap();
    assert!(undelivered.messages.is_empty());
    assert!(undelivered.late.unwrap().await.is_empty());
}

/// ts: queueAdmissionBlocked mirrors receipt rejection without consuming capacity
#[tokio::test]
async fn queue_admission_blocked_mirrors_receipt_rejection_without_consuming_capacity() {
    let (tool, at_tool, release) = steer_wait_tool();
    let cancel = CancelSignal::new();
    let m = managed(
        vec![FauxStep::Reply(tool_reply(&[("c1", "wait_for_steer", json!({}))]))],
        Managed {
            tools: vec![tool],
            extras: HarnessExtras { parent_signal: Some(cancel.clone()), ..HarnessExtras::default() },
            ..Managed::default()
        },
    );
    assert_eq!(m.harness.queue_admission_blocked(), Some(QueueRejection::NotActive));
    let running = tokio::spawn({
        let h = m.harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    at_tool.notified().await;
    assert_eq!(m.harness.queue_admission_blocked(), None);
    assert_eq!(m.harness.queue_admission_blocked(), None);
    assert_eq!(m.harness.queue_steer(user("first")), QueueReceipt::Accepted(QueueKind::Steer));
    while matches!(m.harness.queue_follow_up(user("fill")), QueueReceipt::Accepted(_)) {}
    assert_eq!(m.harness.queue_admission_blocked(), Some(QueueRejection::Capacity));
    cancel.cancel();
    assert_eq!(m.harness.queue_admission_blocked(), Some(QueueRejection::Cancelled));
    release.notify_one();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
    assert_eq!(m.harness.queue_admission_blocked(), Some(QueueRejection::NotActive));
    assert_eq!(m.harness.queue_follow_up(user("too late")), QueueReceipt::Rejected(QueueRejection::NotActive));
}

/// ts: managed queues reject agent-end input after the final durable drain
#[tokio::test]
async fn managed_queues_reject_agent_end_input_after_the_final_durable_drain() {
    let m = managed(steps(vec![text_reply("done")]), Managed::default());
    let receipt = Arc::new(Mutex::new(None::<QueueReceipt>));
    m.harness.subscribe(Arc::new(FnListener(Arc::new({
        let h = m.harness.clone();
        let receipt = receipt.clone();
        move |event| {
            if matches!(event, AgentEvent::AgentEnd { .. }) {
                *receipt.lock().unwrap() = Some(h.queue_follow_up(user("too late")));
            }
        }
    }))));
    let outcome = m.harness.run_managed(append("start"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(*receipt.lock().unwrap(), Some(QueueReceipt::Rejected(QueueRejection::NotActive)));
    let users: Vec<_> = m.session.build_context().await.unwrap().messages.iter().filter_map(user_text).collect();
    assert_eq!(users, vec!["start"]);
}

/// ts: managed queues close before a terminal provider-error turn can accept lost input
#[tokio::test]
async fn managed_queues_close_before_a_terminal_provider_error_turn_can_accept_lost_input() {
    let m = managed(steps(vec![error_reply("", "request failed")]), Managed::default());
    let receipt = Arc::new(Mutex::new(None::<QueueReceipt>));
    m.harness.subscribe(Arc::new(FnListener(Arc::new({
        let h = m.harness.clone();
        let receipt = receipt.clone();
        move |event| {
            if matches!(event, AgentEvent::TurnEnd { .. }) {
                *receipt.lock().unwrap() = Some(h.queue_follow_up(user("must not be accepted")));
            }
        }
    }))));
    let outcome = m.harness.run_managed(append("start"), RunOptions::default()).await.unwrap();
    assert!(matches!(outcome.kind, OutcomeKind::ProviderFailed(_)));
    assert_eq!(*receipt.lock().unwrap(), Some(QueueReceipt::Rejected(QueueRejection::NotActive)));
    let users: Vec<_> = m.session.build_context().await.unwrap().messages.iter().filter_map(user_text).collect();
    assert_eq!(users, vec!["start"]);
}

/// ts: managed queues replay already-accepted input after a terminal provider error
#[tokio::test]
async fn managed_queues_replay_already_accepted_input_after_a_terminal_provider_error() {
    let m =
        managed(steps(vec![error_reply("", "insufficient_quota"), text_reply("follow-up answer")]), Managed::default());
    let receipt = Arc::new(Mutex::new(None::<QueueReceipt>));
    m.harness.subscribe(Arc::new(FnListener(Arc::new({
        let h = m.harness.clone();
        let receipt = receipt.clone();
        move |event| {
            if matches!(event, AgentEvent::AgentStart) {
                let mut slot = receipt.lock().unwrap();
                if slot.is_none() {
                    *slot = Some(h.queue_follow_up(user("accepted before provider failure")));
                }
            }
        }
    }))));
    let outcome = m.harness.run_managed(append("start"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(*receipt.lock().unwrap(), Some(QueueReceipt::Accepted(QueueKind::FollowUp)));
    let users: Vec<_> = m.session.build_context().await.unwrap().messages.iter().filter_map(user_text).collect();
    assert_eq!(users, vec!["start", "accepted before provider failure"]);
}

/// ts: managed queues never override a terminal journal failure
#[tokio::test]
async fn managed_queues_never_override_a_terminal_journal_failure() {
    let fail_next = Arc::new(Mutex::new(false));
    static FAIL_FLAG: Mutex<Option<Arc<Mutex<bool>>>> = Mutex::new(None);
    *FAIL_FLAG.lock().unwrap() = Some(fail_next.clone());
    fn wrap(inner: Arc<MemorySession>) -> Arc<dyn SessionPort> {
        let fail_flag = FAIL_FLAG.lock().unwrap().as_ref().unwrap().clone();
        Arc::new(FailingBranchSession { inner, fail_next_branch: fail_flag })
    }
    let m = managed(
        steps(vec![error_reply("", "insufficient_quota"), text_reply("must not run")]),
        Managed { shared_session: Some(wrap), ..Managed::default() },
    );
    let receipt = Arc::new(Mutex::new(None::<QueueReceipt>));
    m.harness.subscribe(Arc::new(FnListener(Arc::new({
        let h = m.harness.clone();
        let receipt = receipt.clone();
        let fail_next = fail_next.clone();
        move |event| match event {
            AgentEvent::AgentStart => {
                let mut slot = receipt.lock().unwrap();
                if slot.is_none() {
                    *slot = Some(h.queue_follow_up(user("accepted before journal failure")));
                }
            }
            AgentEvent::MessageEnd { message: AgentMessage::Assistant(_) } => {
                *fail_next.lock().unwrap() = true;
            }
            _ => {}
        }
    }))));
    let outcome = m.harness.run_managed(append("start"), RunOptions::default()).await.unwrap();
    assert_eq!(*receipt.lock().unwrap(), Some(QueueReceipt::Accepted(QueueKind::FollowUp)));
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Session));
    assert_eq!(m.model.call_count(), 1);
}
