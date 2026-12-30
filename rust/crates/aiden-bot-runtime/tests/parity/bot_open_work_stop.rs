//! port-of: main/services/bot-open-work/stop.test.ts

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_linked_work::{
    LINKED_STOP_DEADLINE, LinkedWorkEvidenceKind, inspect_linked_bot_work, read_linked_bot_work_evidence,
    stop_linked_bot_work,
};
use aiden_bot_runtime::bot_session_service::{
    BotSendInput, BotSessionServiceHooks, BotSessionServiceOptions, create_bot_session_service_with_hooks,
};
use aiden_bot_runtime::durable_harness::{
    DurableConversation, DurableExtension, DurableHarness, DurableHarnessOptions, DurableModelProvider,
    DurableModelRequest, DurableRegistry, DurableTool, SqliteDurableStorage, SubmitInput, ToolExecutionResult,
    ToolReplay,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::open_work::stop::{BotLinkedInput, BotLinkedWorkInspection, BotLinkedWorkStopOutcome};
use aiden_pi_ai::types::AssistantMessage;
use serde_json::json;
use tokio::sync::Semaphore;

use crate::support::{faux_call, faux_config, faux_model, faux_text, faux_tool_use, wait_until};

enum Step {
    Say(&'static str),
    Call(&'static str),
    /// Answers once the gate has a permit, or ends when stopped.
    Held(Arc<Semaphore>, &'static str),
}

struct GatedModels {
    steps: Mutex<VecDeque<Step>>,
    calls: AtomicUsize,
}

impl GatedModels {
    fn new(steps: Vec<Step>) -> Arc<Self> {
        Arc::new(Self { steps: Mutex::new(steps.into()), calls: AtomicUsize::new(0) })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DurableModelProvider for GatedModels {
    fn generate(
        &self,
        _request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let step = self.steps.lock().unwrap().pop_front();
        Box::pin(async move {
            match step.ok_or("No more faux responses queued")? {
                Step::Say(text) => Ok(faux_text(text)),
                Step::Call(tool) => Ok(faux_tool_use(vec![faux_call("call-1", tool, json!({}))])),
                Step::Held(gate, text) => tokio::select! {
                    permit = gate.acquire() => {
                        permit.unwrap().forget();
                        Ok(faux_text(text))
                    }
                    () = signal.cancelled() => Err("aborted".to_owned()),
                },
            }
        })
    }
}

/// A gate nothing opens: the turn runs until it is stopped.
fn until_stopped() -> Step {
    Step::Held(Arc::new(Semaphore::new(0)), "never")
}

fn open(
    storage: Arc<SqliteDurableStorage>,
    models: &Arc<GatedModels>,
    registry: DurableRegistry,
) -> (DurableHarness, DurableConversation) {
    let models = Arc::clone(models) as Arc<dyn DurableModelProvider>;
    let harness = DurableHarness::open(storage, DurableHarnessOptions::new(models, registry));
    let root = harness.root(faux_config()).unwrap();
    (harness, root)
}

fn memory() -> Arc<SqliteDurableStorage> {
    SqliteDurableStorage::open_memory().unwrap()
}

fn status(root: &DurableConversation, id: u64) -> String {
    root.submission_by_id(id).unwrap().unwrap().status
}

async fn stop(root: &DurableConversation, id: u64) -> BotLinkedWorkStopOutcome {
    stop_linked_bot_work(root, &id.to_string(), LINKED_STOP_DEADLINE).await
}

fn evidence(root: &DurableConversation, id: u64, kind: LinkedWorkEvidenceKind) -> Option<String> {
    read_linked_bot_work_evidence(root, &id.to_string(), kind).unwrap().map(|found| found.text)
}

/// ts: stopping linked A preserves B and person followups without a conversation abort
#[tokio::test]
async fn stopping_linked_a_preserves_b_and_person_followups_without_a_conversation_abort() {
    let models = GatedModels::new(vec![until_stopped(), Step::Say("B answer"), Step::Say("person answer")]);
    let (harness, root) = open(memory(), &models, DurableRegistry::new());
    let follow_up =
        |text: &str, request: &str| SubmitInput::input(text).with_request_id(request).with_when_busy("followUp");
    let a = root.submit(SubmitInput::input("A").with_request_id("person-A")).await.unwrap();
    wait_until(|| models.calls() == 1).await;
    let b = root.submit(follow_up("B", "person-B")).await.unwrap();
    let person = root.submit(follow_up("person", "person-C")).await.unwrap();
    let inspected = inspect_linked_bot_work(&root, &a.record.id.to_string()).unwrap();
    assert!(matches!(inspected, BotLinkedWorkInspection::Running { .. }), "{inspected:?}");

    assert_eq!(stop(&root, a.record.id).await, BotLinkedWorkStopOutcome::Stopped);
    assert_eq!(status(&root, a.record.id), "unanswered");
    assert_ne!(status(&root, b.record.id), "unanswered");
    assert_ne!(status(&root, person.record.id), "unanswered");
    let (b_id, person_id) = (b.record.id, person.record.id);
    assert_eq!(b.wait().await.unwrap().status, "done");
    assert_eq!(person.wait().await.unwrap().status, "done");
    assert_eq!(models.calls(), 3);
    assert_eq!(evidence(&root, b_id, LinkedWorkEvidenceKind::Result).as_deref(), Some("B answer"));
    assert_eq!(evidence(&root, person_id, LinkedWorkEvidenceKind::Result).as_deref(), Some("person answer"));
    assert_eq!(stop(&root, a.record.id).await, BotLinkedWorkStopOutcome::Stopped);
    assert_eq!(models.calls(), 3, "replayed Stop never creates another queued model turn");
    harness.close().await.unwrap();
}

/// ts: withdrawing linked queued B leaves running A and another queued input untouched
#[tokio::test]
async fn withdrawing_linked_queued_b_leaves_running_a_and_another_queued_input_untouched() {
    let gate = Arc::new(Semaphore::new(0));
    let models = GatedModels::new(vec![Step::Held(Arc::clone(&gate), "A done"), Step::Say("C done")]);
    let (harness, root) = open(memory(), &models, DurableRegistry::new());
    let a = root.submit(SubmitInput::input("A")).await.unwrap();
    wait_until(|| models.calls() == 1).await;
    let b = root.submit(SubmitInput::input("B").with_when_busy("followUp")).await.unwrap();
    let c = root.submit(SubmitInput::input("C").with_when_busy("followUp")).await.unwrap();
    assert_eq!(stop(&root, b.record.id).await, BotLinkedWorkStopOutcome::Stopped);
    assert_eq!(status(&root, a.record.id), "placed");
    assert_eq!(status(&root, c.record.id), "queued");
    gate.add_permits(1);
    assert_eq!(a.wait().await.unwrap().status, "done");
    assert_eq!(c.wait().await.unwrap().status, "done");
    assert_eq!(models.calls(), 2);
    harness.close().await.unwrap();
}

/// ts: a mixed active run refuses per-input Stop rather than silently stopping its other input
#[tokio::test]
async fn a_mixed_active_run_refuses_per_input_stop_rather_than_silently_stopping_its_other_input() {
    let (tool_gate, request_gate) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
    let tool_entered = Arc::new(AtomicBool::new(false));
    let models = GatedModels::new(vec![Step::Call("hold"), Step::Held(Arc::clone(&request_gate), "both done")]);
    let registry = DurableRegistry::new();
    let (gate, entered) = (Arc::clone(&tool_gate), Arc::clone(&tool_entered));
    let hold = DurableTool {
        name: "hold".to_owned(),
        description: "local barrier".to_owned(),
        parameters: json!({ "type": "object", "properties": {} }),
        replay: ToolReplay::Safe,
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |_, _, _| {
            let (gate, entered) = (Arc::clone(&gate), Arc::clone(&entered));
            Box::pin(async move {
                entered.store(true, Ordering::SeqCst);
                gate.acquire().await.unwrap().forget();
                let output = vec![json!({ "type": "text", "text": "done" })];
                Ok(ToolExecutionResult { output, ..ToolExecutionResult::default() })
            })
        }),
    };
    registry.install(DurableExtension { name: "hold".to_owned(), tools: vec![hold] });
    let (harness, root) = open(memory(), &models, registry);
    let a = root.submit(SubmitInput::input("A")).await.unwrap();
    wait_until(|| tool_entered.load(Ordering::SeqCst)).await;
    let steer = root.submit(SubmitInput::input("steer").with_when_busy("steer")).await.unwrap();
    tool_gate.add_permits(1);
    wait_until(|| models.calls() == 2).await;
    assert_eq!(stop(&root, a.record.id).await, BotLinkedWorkStopOutcome::MixedInputs);
    assert_eq!(status(&root, a.record.id), "placed");
    assert_eq!(status(&root, steer.record.id), "placed");
    request_gate.add_permits(1);
    assert_eq!(a.wait().await.unwrap().status, "done");
    harness.close().await.unwrap();
}

/// ts: source and result evidence uses original owned entries after the visible context was reset
#[tokio::test]
async fn source_and_result_evidence_uses_original_owned_entries_after_the_visible_context_was_reset() {
    let models = GatedModels::new(vec![Step::Say("the actual result")]);
    let storage = memory();
    let (harness, root) = open(Arc::clone(&storage), &models, DurableRegistry::new());
    let source = root.submit(SubmitInput::input("original explicit request")).await.unwrap();
    let id = source.record.id.to_string();
    assert_eq!(source.wait().await.unwrap().status, "done");
    root.reset("new context").unwrap();
    assert_eq!(root.context(None).unwrap().entries.len(), 1);
    let input = read_linked_bot_work_evidence(&root, &id, LinkedWorkEvidenceKind::Source).unwrap().unwrap();
    let result = read_linked_bot_work_evidence(&root, &id, LinkedWorkEvidenceKind::Result).unwrap().unwrap();
    assert_eq!(input.text, "original explicit request");
    assert_eq!(result.text, "the actual result");
    assert_ne!(result.entry_id, input.entry_id);
    storage.ensure_conversation("other", &faux_config()).unwrap();
    let (foreign, _) = storage.create_submission("other", &SubmitInput::input("not yours"), "queued").unwrap();
    let foreign = foreign.id.to_string();
    assert_eq!(read_linked_bot_work_evidence(&root, &foreign, LinkedWorkEvidenceKind::Source).unwrap(), None);
    assert_eq!(inspect_linked_bot_work(&root, &foreign).unwrap(), BotLinkedWorkInspection::Missing);
    harness.close().await.unwrap();
}

/// ts: Stop on a reopened paused harness does not resume unrelated compaction or its preserved queue
#[tokio::test]
async fn stop_on_a_reopened_paused_harness_does_not_resume_unrelated_compaction_or_its_preserved_queue() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("session.sqlite");
    let before = GatedModels::new(vec![until_stopped(), until_stopped()]);
    let (harness, root) = open(SqliteDurableStorage::open_file(&file).unwrap(), &before, DurableRegistry::new());
    for n in 0..4 {
        let is_assistant = n % 2 == 1;
        let kind = if is_assistant { "pi.assistant" } else { "pi.user" };
        let body = "older history ".repeat(50);
        let msg = if is_assistant {
            serde_json::json!({ "role": "assistant", "content": [{ "type": "text", "text": body }], "stopReason": "stop" })
        } else {
            serde_json::json!({ "role": "user", "content": body })
        };
        root.append_entry(kind, None, vec![msg]).unwrap();
    }
    let a = root.submit(SubmitInput::input("A")).await.unwrap().record.id;
    wait_until(|| before.calls() == 1).await;
    let active = inspect_linked_bot_work(&root, &a.to_string()).unwrap();
    assert!(matches!(active, BotLinkedWorkInspection::Running { .. }));
    let b = root.submit(SubmitInput::input("B").with_when_busy("followUp")).await.unwrap().record.id;
    let compaction = root.compact().unwrap();
    wait_until(|| before.calls() == 2).await;
    harness.close().await.unwrap();
    drop((harness, root));

    let after =
        GatedModels::new(vec![Step::Say("must not resume unrelated compaction"), Step::Say("must not request B")]);
    let (harness, root) = open(SqliteDurableStorage::open_file(&file).unwrap(), &after, DurableRegistry::new());
    for _ in 0..2 {
        assert_eq!(
            stop(&root, a).await,
            BotLinkedWorkStopOutcome::Uncertain,
            "an abort mark without cleanup acknowledgement is not a confirmed Stop"
        );
        let untouched = harness.get_task(compaction).unwrap().unwrap();
        assert_eq!(untouched.status, "pending");
        assert!(!untouched.abort_requested);
        let marked = root.submission_by_id(a).unwrap().unwrap();
        assert!(marked.abort_requested);
        assert_eq!(marked.status, "placed");
        assert_eq!(status(&root, b), "queued");
        assert_eq!(after.calls(), 0);
    }
    harness.close().await.unwrap();
}

/// ts: continued queued requests still pass the Bot spending gate before any provider effect
#[tokio::test]
async fn continued_queued_requests_still_pass_the_bot_spending_gate_before_any_provider_effect() {
    let profile = tempfile::tempdir().unwrap();
    let models = GatedModels::new(vec![until_stopped(), Step::Say("must be blocked")]);
    let provider = Arc::clone(&models) as Arc<dyn DurableModelProvider>;
    let refuse = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&refuse);
    let options = BotSessionServiceOptions {
        profile_dir: profile.path().to_path_buf(),
        config_dir: None,
        service_dir: None,
        models: Arc::new(move |_| Arc::clone(&provider)),
        build_registry: None,
        resolve_model: Arc::new(|_| Box::pin(async { Ok(Some(faux_model())) })),
        known_bot_ids: None,
        after_paused: Vec::new(),
        delete_effects: Vec::new(),
        on_pause_error: None,
        on_deleted: None,
        now: None,
    };
    let hooks = BotSessionServiceHooks {
        spending_refusal: Some(Arc::new(move |_, _| {
            let refused = gate.load(Ordering::SeqCst).then(|| "Bot budget exhausted".to_owned());
            Box::pin(async move { Ok(refused) })
        })),
        ..BotSessionServiceHooks::default()
    };
    let service = create_bot_session_service_with_hooks(options, hooks).unwrap();
    let send =
        |text: &str, request: &str| BotSendInput { request_id: Some(request.to_owned()), ..BotSendInput::new(text) };
    let a = service.send("bot:one", send("A", "person-A")).await.unwrap();
    wait_until(|| models.calls() == 1).await;
    let b = service.send("bot:one", send("B", "person-B")).await.unwrap();
    refuse.store(true, Ordering::SeqCst);
    let stopped = service.stop_linked_work("bot:one", BotLinkedInput::in_chat(&a.submission_id)).await.unwrap();
    assert_eq!(stopped, BotLinkedWorkStopOutcome::Stopped);
    let root = service.conversation("bot:one").await.unwrap();
    let b: u64 = b.submission_id.parse().unwrap();
    assert_eq!(root.settled(b).await.unwrap().unwrap().status, "unanswered");
    assert_eq!(models.calls(), 1);
    service.shutdown().await.unwrap();
}
