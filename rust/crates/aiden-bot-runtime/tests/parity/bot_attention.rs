//! port-of: main/services/bot-runtime/bot-attention.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_access_requests::{BotAccessRequests, create_bot_access_requests};
use aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer;
use aiden_bot_runtime::bot_approvals::{BotApprovalRequest, BotApprovals, BotApprovalsOptions, create_bot_approvals};
use aiden_bot_runtime::bot_attention::{
    BOTS_ATTENTION_CHANNEL, BotAttentionDeps, BotAttentionPayload, BotAttentionSource, BotAttentionStop,
    NoopAttentionSource, wire_bot_attention,
};
use aiden_bot_runtime::bot_handoffs::{BotHandoffAnswerOutcome, BotHandoffRequest, BotHandoffs, create_bot_handoffs};
use aiden_bot_runtime::bot_questions::{
    BotQuestionAnswerOutcome, BotQuestionRequest, BotQuestions, create_bot_questions,
};
use aiden_bot_runtime::contracts::{BotAccessChoice, BotHandoffKind, BotHandoffOutcome, BotHandoffSource};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::issues::service::{
    BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueRaise, BotIssueResumeResult, BotIssueService,
    BotIssueServiceActions, BotIssueServiceDeps,
};
use aiden_bots::issues::store::BotIssueStore;
use aiden_bots::issues::{BotIssueAction, BotIssueKind, BotIssueResolution};
use aiden_bots::plans::lifecycle::BotPlanEndReason;
use aiden_bots::plans::model::{BotPlanAuthorization, BotPlanDecision, BotPlanItem, BotPlanProposal, BotPlanStatus};
use aiden_bots::plans::plans::{BotPlanRequest, BotPlans, BotPlansOptions};
use aiden_bots::plans::validate::bot_plan_proposal_fingerprint;
use aiden_composer_core::ask_user_question::{ASK_USER_QUESTION_VERSION, AskUserQuestion, AskUserQuestionOption};
use serde_json::json;
use tempfile::TempDir;

use crate::support::access_input;

struct StaticFunnel;
impl BotIssueDeliveryFunnel for StaticFunnel {
    fn deliver(&self, _input: BotIssueDeliveryInput) -> Result<String, String> {
        Ok("sent".to_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct BroadcastMsg {
    channel: String,
    payload: BotAttentionPayload,
}

struct Setup {
    _tmp: TempDir,
    questions: BotQuestions,
    approvals: BotApprovals,
    handoffs: BotHandoffs,
    access_requests: BotAccessRequests,
    issues: BotIssueService,
    sent: Arc<Mutex<Vec<BroadcastMsg>>>,
    stop: Option<BotAttentionStop>,
}

fn setup_with_plans(plans: &dyn BotAttentionSource) -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let questions = create_bot_questions();
    let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let handoffs = create_bot_handoffs();
    let access_requests = create_bot_access_requests();
    let issues = BotIssueService::new(BotIssueServiceDeps {
        store: BotIssueStore::new(Arc::new(move || dir.clone())),
        append_entry: Arc::new(|_, _, _| Ok(())),
        funnel: Arc::new(StaticFunnel),
        actions: BotIssueServiceActions {
            allow_folder: None,
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Resumed)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 1_000),
        on_error: None,
    });
    let sent: Arc<Mutex<Vec<BroadcastMsg>>> = Arc::new(Mutex::new(Vec::new()));
    let sent_clone = Arc::clone(&sent);
    let stop = wire_bot_attention(BotAttentionDeps {
        questions: &questions,
        approvals: &approvals,
        handoffs: &handoffs,
        access_requests: &access_requests,
        issues: &issues,
        plans,
        broadcast: Arc::new(move |channel, payload| {
            sent_clone.lock().unwrap().push(BroadcastMsg { channel: channel.to_owned(), payload });
        }),
    });
    Setup { _tmp: tmp, questions, approvals, handoffs, access_requests, issues, sent, stop: Some(stop) }
}

fn setup() -> Setup {
    let noop = NoopAttentionSource;
    setup_with_plans(&noop)
}

fn sample_question(bot_id: &str, wait_id: &str, signal: Option<BotSignal>) -> BotQuestionRequest {
    BotQuestionRequest {
        bot_id: bot_id.to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: format!("call-{wait_id}"),
        questions: vec![AskUserQuestion {
            header: "Color".to_owned(),
            question: "Which banner colour should I use?".to_owned(),
            options: vec![
                AskUserQuestionOption { label: "Blue".to_owned(), description: "Calm".to_owned() },
                AskUserQuestionOption { label: "Red".to_owned(), description: "Bold".to_owned() },
            ],
            multi_select: false,
        }],
        signal,
    }
}

fn option_answer(prompt_id: &str, label: &str) -> aiden_json::Value {
    let value = json!({
        "version": ASK_USER_QUESTION_VERSION,
        "promptId": prompt_id,
        "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": label }],
    });
    aiden_json::to_value(&value).unwrap()
}

/// ts: a question appearing and being answered each tell the sidebar, with only the Bot id
#[tokio::test]
async fn a_question_appearing_and_being_answered_each_tell_the_sidebar_with_only_the_bot_id() {
    let s = setup();
    let answered = s.questions.request(sample_question("bot-a", "w1", None));
    assert_eq!(
        *s.sent.lock().unwrap(),
        vec![BroadcastMsg {
            channel: BOTS_ATTENTION_CHANNEL.to_owned(),
            payload: BotAttentionPayload { bot_id: "bot-a".to_owned() },
        }]
    );
    assert_eq!(s.questions.answer("bot-a", "w1", &option_answer("w1", "Blue")), BotQuestionAnswerOutcome::Answered);
    answered.await.unwrap();
    let sent = s.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[1],
        BroadcastMsg {
            channel: BOTS_ATTENTION_CHANNEL.to_owned(),
            payload: BotAttentionPayload { bot_id: "bot-a".to_owned() },
        }
    );
    assert!(!serde_json::to_string(&sent).unwrap().contains("banner"), "no question text is broadcast");
}

/// ts: a question that is aborted tells the sidebar again
#[tokio::test]
async fn a_question_that_is_aborted_tells_the_sidebar_again() {
    let s = setup();
    let signal = BotSignal::new();
    let withdrawn = s.questions.request(sample_question("bot-a", "w1", Some(signal.clone())));
    signal.abort("aborted");
    assert!(withdrawn.await.is_err());
    let sent = s.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].payload, BotAttentionPayload { bot_id: "bot-a".to_owned() });
}

/// ts: an approval being asked and decided each tell the sidebar, with only the Bot id
#[tokio::test]
async fn an_approval_being_asked_and_decided_each_tell_the_sidebar_with_only_the_bot_id() {
    let s = setup();
    let decided = s.approvals.request(BotApprovalRequest::new(
        "bot-a",
        "a1",
        "call-a1",
        "write_file",
        "Write secret-notes.txt",
        "attention-a1",
    ));
    assert_eq!(
        *s.sent.lock().unwrap(),
        vec![BroadcastMsg {
            channel: BOTS_ATTENTION_CHANNEL.to_owned(),
            payload: BotAttentionPayload { bot_id: "bot-a".to_owned() },
        }]
    );
    assert!(s.approvals.decide("a1", "allow", None, None));
    let res = decided.await.unwrap();
    assert_eq!(res.id, "a1");
    assert_eq!(res.authorization_fingerprint, "attention-a1");
    assert_eq!(res.answer, BotApprovalAnswer::Allow);
    let sent = s.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert!(!serde_json::to_string(&sent).unwrap().contains("secret-notes"), "no approval text is broadcast");
}

/// ts: a second Bot's question carries its own id, and stopping the wiring silences it
#[tokio::test]
async fn a_second_bots_question_carries_its_own_id_and_stopping_the_wiring_silences_it() {
    let mut s = setup();
    let first = s.questions.request(sample_question("bot-a", "w1", None));
    let second = s.questions.request(sample_question("bot-b", "w2", None));
    let payloads: Vec<_> = s.sent.lock().unwrap().iter().map(|m| m.payload.clone()).collect();
    assert_eq!(
        payloads,
        vec![BotAttentionPayload { bot_id: "bot-a".to_owned() }, BotAttentionPayload { bot_id: "bot-b".to_owned() }]
    );
    s.stop.take().unwrap().stop();
    s.questions.answer("bot-a", "w1", &option_answer("w1", "Blue"));
    s.questions.answer("bot-b", "w2", &option_answer("w2", "Red"));
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(s.sent.lock().unwrap().len(), 2, "nothing is broadcast after the unsubscribe");
}

/// ts: a hand-off card opening, being answered and being withdrawn each tell the sidebar, with only the Bot id
#[tokio::test]
async fn a_hand_off_card_opening_being_answered_and_being_withdrawn_each_tell_the_sidebar_with_only_the_bot_id() {
    let mut s = setup();
    let answered = s.handoffs.request(BotHandoffRequest {
        bot_id: "bot-a".to_owned(),
        wait_id: "h1".to_owned(),
        tool_call_id: "call-h1".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code for your bank".to_owned(),
        why: Some("Only you get the code on your phone.".to_owned()),
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    });
    assert_eq!(
        *s.sent.lock().unwrap(),
        vec![BroadcastMsg {
            channel: BOTS_ATTENTION_CHANNEL.to_owned(),
            payload: BotAttentionPayload { bot_id: "bot-a".to_owned() },
        }]
    );
    assert_eq!(s.handoffs.answer("bot-a", "h1", &json!({ "outcome": "done" })), BotHandoffAnswerOutcome::Answered);
    assert_eq!(answered.await.unwrap().outcome, BotHandoffOutcome::Done);
    assert_eq!(s.sent.lock().unwrap().len(), 2);

    let signal = BotSignal::new();
    let withdrawn = s.handoffs.request(BotHandoffRequest {
        bot_id: "bot-b".to_owned(),
        wait_id: "h2".to_owned(),
        tool_call_id: "call-h2".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code for your bank".to_owned(),
        why: Some("Only you get the code on your phone.".to_owned()),
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: Some(signal.clone()),
    });
    signal.abort("aborted");
    assert!(withdrawn.await.is_err());
    let tail: Vec<_> = s.sent.lock().unwrap()[2..].iter().map(|m| m.payload.clone()).collect();
    assert_eq!(
        tail,
        vec![BotAttentionPayload { bot_id: "bot-b".to_owned() }, BotAttentionPayload { bot_id: "bot-b".to_owned() }]
    );
    assert!(!serde_json::to_string(&*s.sent.lock().unwrap()).unwrap().contains("2FA"), "no hand-off text is broadcast");

    s.stop.take().unwrap().stop();
    let late = s.handoffs.request(BotHandoffRequest {
        bot_id: "bot-a".to_owned(),
        wait_id: "h3".to_owned(),
        tool_call_id: "call-h3".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code".to_owned(),
        why: None,
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    });
    s.handoffs.answer("bot-a", "h3", &json!({ "outcome": "skipped" }));
    late.await.unwrap();
    assert_eq!(s.sent.lock().unwrap().len(), 4, "nothing is broadcast after the unsubscribe");
}

/// ts: an issue raised and settled each tell the sidebar, with only the Bot id
#[tokio::test]
async fn an_issue_raised_and_settled_each_tell_the_sidebar_with_only_the_bot_id() {
    let mut s = setup();
    let raised = s
        .issues
        .raise(&BotIssueRaise {
            bot_id: "bot-a".to_owned(),
            kind: BotIssueKind::RoutineFailed,
            dedupe_key: "routine:r1:failed".to_owned(),
            title: "Couldn’t finish the morning briefing".to_owned(),
            body: "The model was unavailable.".to_owned(),
            routine_id: Some("r1".to_owned()),
            actions: vec![BotIssueAction::ResumeRoutine { routine_id: "r1".to_owned() }],
            access: None,
            quiet: false,
        })
        .unwrap();
    assert_eq!(
        *s.sent.lock().unwrap(),
        vec![BroadcastMsg {
            channel: BOTS_ATTENTION_CHANNEL.to_owned(),
            payload: BotAttentionPayload { bot_id: "bot-a".to_owned() },
        }]
    );
    assert!(
        !serde_json::to_string(&*s.sent.lock().unwrap()).unwrap().contains("briefing"),
        "no issue text is broadcast"
    );
    assert!(s.issues.resolve("bot-a", "routine:r1:failed", BotIssueResolution::Fixed).unwrap());
    assert_eq!(s.sent.lock().unwrap().len(), 2);
    assert_eq!(s.sent.lock().unwrap()[1].payload, BotAttentionPayload { bot_id: "bot-a".to_owned() });

    s.stop.take().unwrap().stop();
    s.issues
        .raise(&BotIssueRaise {
            bot_id: raised.bot_id,
            kind: raised.kind,
            dedupe_key: "routine:r2:failed".to_owned(),
            title: raised.title,
            body: raised.body,
            routine_id: Some("r2".to_owned()),
            actions: raised.actions,
            access: None,
            quiet: false,
        })
        .unwrap();
    assert_eq!(s.sent.lock().unwrap().len(), 2, "nothing is broadcast after the unsubscribe");
}

/// ts: an access request opening, answer and withdrawal broadcast only the Bot id and cleanup stops it
#[tokio::test]
async fn an_access_request_opening_answer_and_withdrawal_broadcast_only_the_bot_id_and_cleanup_stops_it() {
    let mut s = setup();
    let asked = s.access_requests.request(access_input(|_| {}));
    let wait_id = s.access_requests.pending(None)[0].wait_id.clone();
    assert_eq!(
        *s.sent.lock().unwrap(),
        vec![BroadcastMsg {
            channel: BOTS_ATTENTION_CHANNEL.to_owned(),
            payload: BotAttentionPayload { bot_id: "bot:a".to_owned() },
        }]
    );
    s.access_requests
        .answer("bot:a", &wait_id, BotAccessChoice::NotNow, crate::support::no_authorize(), None)
        .await
        .unwrap();
    asked.await.unwrap();
    {
        let sent = s.sent.lock().unwrap();
        assert_eq!(sent[1], sent[0]);
    }

    let signal = BotSignal::new();
    let withdrawn = s.access_requests.request(access_input(|i| i.signal = Some(signal.clone())));
    signal.abort("aborted");
    assert!(withdrawn.await.is_err());
    assert_eq!(s.sent.lock().unwrap().len(), 4);

    s.stop.take().unwrap().stop();
    let later = s.access_requests.request(access_input(|_| {}));
    let wait_id2 = s.access_requests.pending(None)[0].wait_id.clone();
    s.access_requests
        .answer("bot:a", &wait_id2, BotAccessChoice::NotNow, crate::support::no_authorize(), None)
        .await
        .unwrap();
    later.await.unwrap();
    assert_eq!(s.sent.lock().unwrap().len(), 4);
}

/// ts: plan opening and settlement broadcast only the Bot id, and teardown silences plan changes
#[tokio::test]
async fn plan_opening_and_settlement_broadcast_only_the_bot_id_and_teardown_silences_plan_changes() {
    let profile_dir = tempfile::tempdir().unwrap();
    let plans =
        BotPlans::new(BotPlansOptions::new(profile_dir.path().to_path_buf(), |_| Ok(true), |_, _| Ok(()), |_, _| {}));
    let mut s = setup_with_plans(&plans);
    let mut proposal = BotPlanProposal {
        title: "Private calendar task".to_owned(),
        why: "Private reason".to_owned(),
        steps: vec!["Private step".to_owned()],
        items: vec![BotPlanItem::Shell { id: "i1".to_owned() }],
        authorization: BotPlanAuthorization {
            policy_revision: "p".to_owned(),
            binding_revision: "b".to_owned(),
            proposal_fingerprint: String::new(),
            rules: Vec::new(),
            folder: None,
        },
    };
    proposal.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&proposal);
    let waiting =
        plans.request(BotPlanRequest::new("bot:a", "p1", "call1", proposal, vec!["private-request".to_owned()]));
    let cur = plans.current("bot:a", None).wait().unwrap().unwrap();
    assert_eq!(cur.status, BotPlanStatus::Pending);
    assert_eq!(
        *s.sent.lock().unwrap(),
        vec![BroadcastMsg {
            channel: BOTS_ATTENTION_CHANNEL.to_owned(),
            payload: BotAttentionPayload { bot_id: "bot:a".to_owned() },
        }]
    );
    plans.respond("bot:a", "p1", BotPlanDecision::Approve).wait().unwrap();
    waiting.wait().unwrap();
    assert_eq!(
        *s.sent.lock().unwrap(),
        vec![
            BroadcastMsg {
                channel: BOTS_ATTENTION_CHANNEL.to_owned(),
                payload: BotAttentionPayload { bot_id: "bot:a".to_owned() },
            },
            BroadcastMsg {
                channel: BOTS_ATTENTION_CHANNEL.to_owned(),
                payload: BotAttentionPayload { bot_id: "bot:a".to_owned() },
            },
        ]
    );
    s.stop.take().unwrap().stop();
    plans.end_runs("bot:a", BotPlanEndReason::Stopped).wait().unwrap();
    assert_eq!(s.sent.lock().unwrap().len(), 2);
}
