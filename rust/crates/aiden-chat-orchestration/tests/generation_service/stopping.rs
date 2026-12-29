//! rust-only: a Stop that arrives while the turn is still being prepared, and one that arrives
//! while the person's hooks run (`initializing`, `initialization.controller.signal` and the
//! `signal` of every hook dispatch in `llm-client.ts`).

use std::time::Duration;

use aiden_chat_orchestration::service::{ChatHooksRequest, PersonTurnHook, TurnChatHooks, owed_turn_extra};
use aiden_generation_core::contracts::CancelOrigin;
use aiden_hooks::{
    HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookScope, WorkspaceChatHookOptions,
    WorkspaceChatHookTarget, WorkspaceChatHooks,
};

use super::*;

/// How long the slow parts below take when nothing stops them.
const SLOW: Duration = Duration::from_secs(20);
/// How soon a Stop must be over.
pub(super) const SOON: Duration = Duration::from_secs(5);

/// One chat's MCP server that does not answer; every other chat has none.
struct SilentServer {
    chat_id: &'static str,
    connecting: mpsc::UnboundedSender<()>,
}

impl ToolCatalog for SilentServer {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        Vec::new()
    }

    fn mcp_turn(&self, chat_id: &str, turn: &TurnToolContext<'_>) -> Result<McpTurnTools, String> {
        if chat_id == self.chat_id {
            self.connecting.send(()).ok();
            let wait = Duration::from_millis(5);
            for _ in 0..SLOW.as_millis() / wait.as_millis() {
                if turn.stop.is_some_and(|stop| stop.is_cancelled()) {
                    break;
                }
                std::thread::park_timeout(wait);
            }
        }
        Ok(McpTurnTools::default())
    }
}

pub(super) fn silent_rig(steps: Vec<FauxStep>) -> (Rig, mpsc::UnboundedReceiver<()>) {
    let (connecting, connects) = mpsc::unbounded_channel();
    let rig = rig_over(steps, Arc::new(SilentServer { chat_id: "slow", connecting }), None, |sink| Arc::new(sink));
    (rig, connects)
}

impl Rig {
    /// Sends `StartTurn` without waiting for its answer.
    pub(super) fn send_start(
        &self,
        stream_id: &str,
        chat_id: &str,
        extra: Object,
    ) -> oneshot::Receiver<Result<StartReceipt, AgentCommandError>> {
        let (tx, rx) = oneshot::channel();
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(StartTurnParams {
                chat_id: chat_id.to_owned(),
                provider_id: "faux".to_owned(),
                model: "faux".to_owned(),
                thinking_level: None,
                content: JsString::from("hello"),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: None,
                extra,
            }),
            reply: Box::new(move |result| {
                tx.send(result).ok();
            }),
        }));
        rx
    }

    pub(super) fn stop(&self, stream_id: &str, owner_id: &str, origin: CancelOrigin) {
        assert!(self.commands.send(AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: owner(owner_id),
            origin,
        }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_waiting_for_its_servers_holds_up_no_other_chat_and_stops_at_once() {
    let (mut rig, mut connects) = silent_rig(vec![text("From the other chat.")]);
    let mut slow = rig.send_start("s-slow", "slow", Object::new());
    connects.recv().await.unwrap();
    assert!(rig.service.is_busy("slow"));
    assert_eq!(rig.service.stream_id_for_chat("slow").as_deref(), Some("s-slow"));

    // Another chat starts and answers while the first still waits for its server.
    tokio::time::timeout(SOON, rig.start("s-quick", "quick", "hi")).await.expect("the other chat starts").unwrap();
    let (_, quick) = tokio::time::timeout(SOON, rig.until_end()).await.expect("and answers");
    assert_eq!(content(&quick), "From the other chat.");
    assert!(slow.try_recv().is_err(), "the first chat is still starting");

    // Someone else's Stop is not this window's.
    rig.stop("s-slow", "doc-2", CancelOrigin::UserStop);
    rig.stop("s-slow", "doc-1", CancelOrigin::UserStopTakeBack);
    assert_eq!(tokio::time::timeout(SOON, slow).await.expect("the Stop is read").unwrap().unwrap().stream_id, "s-slow");
    let (_, end) = tokio::time::timeout(SOON, rig.until_end()).await.expect("the turn ends");
    assert!(end.cancelled);
    assert_eq!(end.cancellation_origin, Some(GenerationCancellationOrigin::UserStop));
    assert!(end.empty_output, "nothing was answered, so the composer gets its prompt back");
    assert_eq!(rig.model.requests().len(), 1, "the stopped turn never reached the model");
    assert!(!rig.service.is_busy("slow"));
    assert!(!rig.service.has_unsettled_runs());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_ends_a_turn_that_is_still_starting() {
    let (rig, mut connects) = silent_rig(Vec::new());
    let slow = rig.send_start("s-slow", "slow", Object::new());
    connects.recv().await.unwrap();
    assert!(rig.service.has_unsettled_runs());

    assert!(rig.service.shutdown(SOON).await, "the quit does not wait for the server");
    assert_eq!(slow.await.unwrap(), Err(AgentCommandError::Failed(QUITTING.to_owned())));
}

/// The person's hooks: `event` runs until its signal goes off; the others answer at once. As with
/// a hook's process, its end does not depend on anyone waiting for the answer.
struct HangingHook {
    event: HookEvent,
    running: mpsc::UnboundedSender<()>,
    ended_by_stop: mpsc::UnboundedSender<bool>,
}

#[async_trait::async_trait]
impl HookDispatcher for HangingHook {
    async fn dispatch(
        &self,
        event: HookEvent,
        _payload: HookPayload,
        context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        if event == self.event {
            self.running.send(()).ok();
            let signal = context.signal.unwrap_or_default();
            let ended = self.ended_by_stop.clone();
            let process = tokio::spawn(async move {
                ended.send(tokio::time::timeout(SLOW, signal.cancelled()).await.is_ok()).ok();
            });
            process.await.unwrap();
        }
        Ok(HookOutcome::default())
    }

    fn has_hooks(&self, event: HookEvent, _scopes: &[HookScope], _tool_name: Option<&str>) -> bool {
        event == self.event
    }
}

/// Runs a turn whose `event` hook hangs, stops it there and checks that the Stop ended the hook.
async fn stop_during(event: HookEvent, steps: Vec<FauxStep>) -> (Rig, GenerationEnd) {
    let (running, mut runs) = mpsc::unbounded_channel();
    let (ended_by_stop, mut ends) = mpsc::unbounded_channel();
    let dispatcher: Arc<dyn HookDispatcher> = Arc::new(HangingHook { event, running, ended_by_stop });
    let mut rig = rig_into(steps, vec![Arc::new(FakeTool::text("lookup", "found"))], None, |sink| Arc::new(sink));
    drop(rig.service.clone().with_chat_hooks(Arc::new(move |request: &ChatHooksRequest<'_>| {
        let dispatcher = dispatcher.clone();
        Some(TurnChatHooks {
            hooks: WorkspaceChatHooks::new(
                WorkspaceChatHookTarget { chat_id: request.chat_id.to_owned(), workspace_root: None },
                "/Users/aiden",
                Arc::new(move || dispatcher.clone()),
                WorkspaceChatHookOptions::default(),
            ),
            tool_service: None,
        })
    })));
    rig.start("s1", &format!("chat-{event:?}"), "go").await.unwrap();
    tokio::time::timeout(SOON, runs.recv()).await.expect("the hook runs").unwrap();
    rig.stop("s1", "doc-1", CancelOrigin::UserStop);
    let (_, end) = tokio::time::timeout(SOON, rig.until_end()).await.expect("the Stop ends the turn at once");
    assert!(end.cancelled, "{event:?}");
    assert_eq!(end.cancellation_origin, Some(GenerationCancellationOrigin::UserStop));
    let ended = tokio::time::timeout(SOON, ends.recv()).await;
    assert_eq!(ended, Ok(Some(true)), "{event:?}: the Stop ends the hook itself");
    (rig, end)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_hook_that_reads_the_prompt_and_the_model_never_sees_the_turn() {
    for event in [HookEvent::SessionStart, HookEvent::UserPromptSubmit] {
        let (rig, end) = stop_during(event, Vec::new()).await;
        assert!(rig.model.requests().is_empty());
        assert_eq!(content(&end), "");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_hooks_around_a_tool_call_and_the_stop_hook() {
    let lookup = || FauxStep::Reply(tool_reply(&[("c1", "lookup", json!({}))]));
    for event in [HookEvent::PreToolUse, HookEvent::PostToolUse] {
        let (rig, _) = stop_during(event, vec![lookup(), text("Never read.")]).await;
        assert_eq!(rig.model.requests().len(), 1, "{event:?}: the run ended with the Stop");
    }
    stop_during(HookEvent::Stop, vec![text("All of it.")]).await;
}

/// What the host was told, in order.
#[derive(Default)]
struct PersonLog(Mutex<Vec<String>>);

impl PersonTurnHook for PersonLog {
    fn stopped(&self, chat_id: &str) {
        self.0.lock().unwrap().push(format!("stopped {chat_id}"));
    }

    fn wrote_turn(&self, chat_id: &str) {
        self.0.lock().unwrap().push(format!("wrote {chat_id}"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_host_hears_of_a_persons_stop_and_turn_and_of_nobody_elses() {
    let (mut rig, mut connects) = silent_rig(Vec::new());
    let log = Arc::new(PersonLog::default());
    drop(rig.service.clone().with_person_turns(log.clone()));
    let heard = || std::mem::take(&mut *log.0.lock().unwrap());

    // The person's turn, stopped twice: one Stop is told, and told after the turn.
    let started = rig.send_start("s1", "slow", Object::new());
    connects.recv().await.unwrap();
    rig.stop("s1", "doc-2", CancelOrigin::UserStop);
    rig.stop("s1", "doc-1", CancelOrigin::UserStop);
    rig.stop("s1", "doc-1", CancelOrigin::UserStop);
    started.await.unwrap().unwrap();
    rig.until_end().await;
    assert_eq!(heard(), ["wrote slow", "stopped slow"]);

    // The app's own reasons to stop a run are not a person's.
    let started = rig.send_start("s2", "slow", Object::new());
    connects.recv().await.unwrap();
    rig.stop("s2", "doc-1", CancelOrigin::Lifecycle(GenerationCancellationOrigin::WorkspaceAuthorityChange));
    started.await.unwrap().unwrap();
    rig.until_end().await;
    assert_eq!(heard(), ["wrote slow"]);

    // `personWroteChatTurn`: turns Aiden starts itself.
    for (index, key) in ["goalRound", "leadChatTurn", "scheduledRun", "unattended"].into_iter().enumerate() {
        let mut extra = Object::new();
        extra.insert(key, Value::from(true));
        let stream_id = format!("s-{index}");
        let started = rig.send_start(&stream_id, "slow", extra);
        connects.recv().await.unwrap();
        rig.stop(&stream_id, "doc-1", CancelOrigin::UserStop);
        started.await.unwrap().unwrap();
        rig.until_end().await;
        assert_eq!(heard(), ["stopped slow"], "{key}");
    }

    // `screenedPromptAnswersPerson`: a turn for input no run read is the person's when they wrote
    // that input, and nobody's when it is a helper's news.
    for (stream_id, for_person) in [("s-news", false), ("s-message", true)] {
        let started = rig.send_start(stream_id, "slow", owed_turn_extra("input-1", None, for_person));
        connects.recv().await.unwrap();
        rig.stop(stream_id, "doc-1", CancelOrigin::Lifecycle(GenerationCancellationOrigin::WorkspaceAuthorityChange));
        started.await.unwrap().unwrap();
        rig.until_end().await;
        assert_eq!(heard(), if for_person { vec!["wrote slow"] } else { Vec::new() }, "{stream_id}");
    }
}
