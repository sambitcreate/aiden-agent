//! port-of: main/services/desktop-stream-handoff.test.ts
//!
//! The handoff ticket store is covered in `aiden-shell-core`.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::coordinator::{
    ApprovalOutcome, ApprovalRequest, DecisionPayload, DecisionPayloadInput, ToolApprovalCoordinator,
};
use aiden_chat_orchestration::owed_turns::{ChatOwedTurns, OwedTurnHost, OwedTurnPlan, OwedTurnRun};
use aiden_composer_core::ask_user_question::{AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionOption};
use aiden_core::Clock;
use aiden_extensions::ask_user_question::{
    AskUserQuestionCoordinator, AskUserQuestionRespondOutcome, QuestionRequestDescriptor,
};
use aiden_json::{Value, json};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

type Ids = Arc<Mutex<Vec<String>>>;

fn approvals() -> (ToolApprovalCoordinator, Ids) {
    let published: Ids = Arc::default();
    let sink = Arc::clone(&published);
    let coordinator = ToolApprovalCoordinator::new(
        Box::new(move |prompt| {
            sink.lock().unwrap().push(prompt.approval_id.clone());
            Ok(())
        }),
        None,
        None,
        None,
    );
    (coordinator, published)
}

fn owner(id: &str) -> Option<String> {
    Some(id.to_owned())
}

/// ts: ToolApprovalCoordinator.rebindStreamOwner transfers ownership and rejects stale owner decisions
#[test]
fn rebind_stream_owner_transfers_ownership_and_rejects_stale_owner_decisions() {
    let (coordinator, published) = approvals();
    let preview: Value = json!({ "kind": "command", "command": "ls -la" });
    let pending = coordinator.request(
        ApprovalRequest {
            stream_id: "stream-1".into(),
            tool_call_id: "tc-1".into(),
            tool_name: "run_command".into(),
            summary: "Run ls".into(),
            preview: Some(preview.clone()),
            auto_would_judge: true,
            scopes: Some(vec![ToolApprovalScope::Once, ToolApprovalScope::Workspace]),
            ..ApprovalRequest::default()
        },
        None,
        owner("floating-doc"),
    );
    let id = published.lock().unwrap()[0].clone();

    let rebound = coordinator.rebind_stream_owner("stream-1", "floating-doc", "main-doc");
    assert_eq!(rebound.len(), 1);
    assert_eq!(rebound[0].approval_id, id);
    assert_eq!(rebound[0].preview, Some(preview));
    assert!(rebound[0].auto_would_judge);

    // The old owner can no longer decide; the new one can.
    assert!(!coordinator.decide(&id, true, Some("floating-doc"), None));
    let payload = DecisionPayloadInput { scope: Some("workspace".into()), ..DecisionPayloadInput::default() };
    assert!(coordinator.decide(&id, true, Some("main-doc"), Some(payload)));
    assert_eq!(pending.outcome(), Some(ApprovalOutcome::Allowed));
    assert_eq!(
        coordinator.take_decision_payload("stream-1", "tc-1"),
        Some(DecisionPayload { form_fill_excluded_orders: None, scope: Some(ToolApprovalScope::Workspace) })
    );
}

/// ts: ToolApprovalCoordinator preserves denied effects across rebindStreamOwner
#[test]
fn tool_approval_coordinator_preserves_denied_effects_across_rebind_stream_owner() {
    let (coordinator, published) = approvals();
    let request = |call: &str| ApprovalRequest {
        stream_id: "stream-deny".into(),
        tool_call_id: call.into(),
        tool_name: "run_command".into(),
        summary: "rm -rf build".into(),
        effect: Some("cmd:rm-build".into()),
        ..ApprovalRequest::default()
    };
    let first = coordinator.request(request("tc-1"), None, owner("floating-doc"));
    let id = published.lock().unwrap()[0].clone();
    assert!(coordinator.decide(&id, false, Some("floating-doc"), None));
    assert_eq!(first.outcome(), Some(ApprovalOutcome::Denied));

    coordinator.rebind_stream_owner("stream-deny", "floating-doc", "main-doc");
    let repeat = coordinator.request(request("tc-2"), None, owner("main-doc"));
    assert_eq!(repeat.outcome(), Some(ApprovalOutcome::Denied));
    assert_eq!(published.lock().unwrap().len(), 1, "a denied effect must not ask again after the handoff");
}

/// A clock that only moves when the test moves it.
struct TestClock(AtomicI64);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    fn monotonic(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.now_ms()).unwrap_or(0))
    }
}

fn questions(stream_id: &str, timeout_ms: Option<f64>) -> QuestionRequestDescriptor {
    let option = |label: &str, description: &str| AskUserQuestionOption {
        label: label.to_owned(),
        description: description.to_owned(),
    };
    QuestionRequestDescriptor {
        stream_id: stream_id.to_owned(),
        tool_call_id: "tc-q".to_owned(),
        questions: vec![AskUserQuestion {
            header: "Mode".to_owned(),
            question: "Which target?".to_owned(),
            multi_select: false,
            options: vec![option("Dev", "Local dev"), option("Prod", "Production")],
        }],
        timeout_ms,
    }
}

fn dev_answer(prompt_id: &str) -> Value {
    json!({
        "version": 1,
        "promptId": prompt_id,
        "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": "Dev" }],
    })
}

/// ts: AskUserQuestionCoordinator.rebindStreamOwner transfers pending questions to the new window
#[tokio::test]
async fn rebind_stream_owner_transfers_pending_questions_to_the_new_window() {
    let published: Ids = Arc::default();
    let sink = Arc::clone(&published);
    let publish = move |prompt: &aiden_composer_core::ask_user_question::AskUserQuestionPrompt| {
        sink.lock().unwrap().push(prompt.prompt_id.clone());
        Ok(())
    };
    let coordinator = AskUserQuestionCoordinator::new(Arc::new(publish), None, None);
    let answer = coordinator.request(questions("stream-q", None), "floating-doc", None);
    let id = published.lock().unwrap()[0].clone();

    let rebound = coordinator.rebind_stream_owner("stream-q", "floating-doc", "main-doc");
    assert_eq!(rebound.iter().map(|prompt| prompt.prompt_id.as_str()).collect::<Vec<_>>(), [id.as_str()]);

    let payload = dev_answer(&id);
    assert_eq!(
        coordinator.respond_with_outcome(&id, &payload, "floating-doc"),
        AskUserQuestionRespondOutcome::Rejected
    );
    assert_eq!(coordinator.respond_with_outcome(&id, &payload, "main-doc"), AskUserQuestionRespondOutcome::Answered);
    let response = answer.await;
    assert!(!response.cancelled);
    assert!(
        matches!(&response.answers[0], AskUserQuestionAnswer::Option { answer, .. } if answer == "Dev"),
        "{:?}",
        response.answers
    );
}

/// ts: AskUserQuestionCoordinator preserves expired lookup for new owner after rebindStreamOwner
#[tokio::test]
async fn ask_user_question_coordinator_preserves_expired_lookup_for_new_owner_after_rebind_stream_owner() {
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let coordinator =
        AskUserQuestionCoordinator::with_clock(Arc::new(|_| Ok(())), None, None, Arc::clone(&clock) as Arc<dyn Clock>);
    let pending = coordinator.request(questions("stream-exp", Some(60_000.0)), "floating-doc", None);
    let rebound = coordinator.rebind_stream_owner("stream-exp", "floating-doc", "main-doc");
    assert_eq!(rebound.len(), 1);
    clock.0.fetch_add(60_001, Ordering::SeqCst);
    coordinator.expire_due_prompts();
    assert!(pending.await.timed_out);

    let id = &rebound[0].prompt_id;
    let late = dev_answer(id);
    assert_eq!(coordinator.respond_with_outcome(id, &late, "main-doc"), AskUserQuestionRespondOutcome::Expired);
    assert_eq!(coordinator.respond_with_outcome(id, &late, "floating-doc"), AskUserQuestionRespondOutcome::Rejected);
}

struct Host;

impl OwedTurnHost<(), &'static str> for Host {
    fn refuses(&self, _chat_id: &str) -> bool {
        false
    }
    fn start(&self, _plan: OwedTurnPlan<(), &'static str>) -> Result<(), String> {
        Ok(())
    }
}

/// ts: createChatOwedTurns.rebindOwner transfers stop ownership to the new window
#[test]
fn rebind_owner_transfers_stop_ownership_to_the_new_window() {
    let owed = ChatOwedTurns::new(Arc::new(Host));
    owed.open(
        "stream-owed",
        OwedTurnRun { chat_id: "chat-1".to_owned(), owner_document_id: "floating-doc".to_owned(), context: () },
    );
    owed.rebind_owner("stream-owed", "floating-doc", "main-doc");
    assert!(!owed.stop("stream-owed", "user_stop", Some("floating-doc")));
    assert!(owed.stop("stream-owed", "user_stop", Some("main-doc")));
}
