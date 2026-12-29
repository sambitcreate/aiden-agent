//! rust-only: a call whose caller (an external agent) goes away while it waits for approval.

use aiden_chat_orchestration::service::DroppedCalls;

use super::*;

/// [`AskForCommands`] in a host that knows which calls were dropped.
struct Droppable(Arc<DroppedCalls>);

impl ApprovalPolicy for Droppable {
    fn review(&self, chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        AskForCommands.review(chat_id, tool_name, args)
    }

    fn dropped_calls(&self) -> Option<Arc<DroppedCalls>> {
        Some(Arc::clone(&self.0))
    }
}

fn droppable_rig(steps: Vec<FauxStep>, tool: Arc<FakeTool>) -> (Rig, Arc<DroppedCalls>) {
    let dropped = Arc::new(DroppedCalls::default());
    let model = FauxModel::new(steps);
    let (tx, events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let limits = Arc::new(FakeLimits::default());
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(vec![tool])),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(Droppable(Arc::clone(&dropped))),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: limits.clone(),
        spending: None,
        usage: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    (Rig { model, commands: service.start(), service, events, limits, _data: data }, dropped)
}

#[tokio::test(start_paused = true)]
async fn a_dropped_call_takes_its_card_along_and_never_runs_while_other_calls_still_ask() {
    let tool = Arc::new(FakeTool::text("run_command", "ran"));
    let calls = tool.calls();
    let steps = vec![command_call("c1", "rm -rf build"), command_call("c2", "npm test"), text("Done.")];
    let (mut rig, dropped) = droppable_rig(steps, tool);

    rig.start("s1", "chat-1", "clean up").await.unwrap();
    let id = approval_id(&rig.until(|b| matches!(b, GenerationEventBody::Approval(_))).await);
    dropped.drop_call("another-call");
    dropped.drop_call("c1");

    let asked = rig.until(|b| matches!(b, GenerationEventBody::Approval(_))).await;
    let withdrawn =
        GenerationEventBody::ApprovalWithdrawn { approval_id: id.clone(), outcome: ApprovalOutcome::Cancelled };
    assert!(asked.contains(&withdrawn), "{asked:?}");
    assert!(calls.lock().unwrap().is_empty(), "the dropped call never ran");
    assert!(!rig.approve(&id, "doc-1", ApprovalDecision::Allow { scope: ToolApprovalScope::Once }).await);

    let next = approval_id(&asked);
    assert!(rig.approve(&next, "doc-1", ApprovalDecision::Allow { scope: ToolApprovalScope::Once }).await);
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "Done.");
    assert!(!end.cancelled, "only the call ended, not the run");
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_call_dropped_before_its_card_opened_never_waits_for_the_person() {
    let tool = Arc::new(FakeTool::text("run_command", "must not run"));
    let calls = tool.calls();
    let (mut rig, dropped) = droppable_rig(vec![command_call("c1", "npm test"), text("Done.")], tool);
    dropped.drop_call("c1");
    rig.start("s1", "chat-1", "run the tests").await.unwrap();
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "Done.");
    assert!(calls.lock().unwrap().is_empty());
}
