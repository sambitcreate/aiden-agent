//! port-of: main/services/peer-remote-chat-control.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_composer_core::ask_user_question::{AskUserQuestionAnswer, AskUserQuestionResponse};
use aiden_json::{Value, json};
use aiden_peer::PEER_WAKE_COALESCE_MS;
use aiden_peer::hosts::chat_intent_ledger::ChatIntentKind;
use aiden_peer::hosts::chat_intent_ledger::ChatIntentLedger;
use aiden_peer::hosts::chat_session_control::{ChatSendExtras, ChatSessionControl, ChatSessionRef};
use aiden_peer::hosts::host_chat_adapter::{
    ChatRunInputMode, HostAvailability, HostChatAdapter as _, HostChatApprovalInput, HostChatApprovalResult,
    HostChatCapability, HostChatQuestionInput, is_outcome_unknown,
};
use aiden_peer::hosts::remote_host_adapter::{ChatTriagePatch, ChatTriageResult};
use aiden_peer::hosts::remote_stream_translator::RemoteRunStatus;
use aiden_peer::hosts::sidebar_remote_groups::ChatTriageEntry;
use aiden_peer::{PeerTransportError, PeerTransportErrorCode};
use aiden_remote_host::host_runs::{
    HostRunOptions, HostRunOrigin, HostRunPromptResolution, HostRunRegistry, HostRunState, RunInputMode,
};
use tokio::sync::Notify;

use super::remote_chat_support::{
    FakeHost, FakeHostEffects, SetupHarness, host_controls, iso_ms, numbered, settle, setup,
};

fn approval_payload() -> Value {
    json!({ "approvalId": "ap-1", "summary": "Run the release script", "toolCallId": "call-1", "toolName": "shell" })
}

fn question_payload() -> Value {
    json!({
        "version": 1,
        "promptId": "q-1",
        "streamId": "run-1",
        "toolCallId": "call-q",
        "questions": [{
            "question": "Which branch should I target?",
            "header": "Branch",
            "options": [
                { "label": "main", "description": "The default branch." },
                { "label": "release", "description": "The release branch." },
            ],
        }],
    })
}

fn control_for(harness: &SetupHarness, ledger: Arc<ChatIntentLedger>) -> Arc<ChatSessionControl> {
    let ctrl =
        ChatSessionControl::new(harness.adapter.clone(), ChatSessionRef::new("host_b", "chat-1"), ledger).unwrap();
    let _ignored = ctrl.attach();
    ctrl
}

async fn sent_copies(harness: &SetupHarness, text: &str) -> usize {
    let (other_a, other_s) = harness.open_another().await;
    let count = other_s.get_snapshot().transcript.messages.iter().filter(|m| m.content.as_str() == text).count();
    other_s.dispose();
    other_a.dispose();
    count
}

/// ts: a host that cannot say how a turn ended keeps the send unresolved under its key
#[tokio::test]
async fn a_host_that_cannot_say_how_a_turn_ended_keeps_the_send_unresolved_under_its_key() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));

    host.state.lock().unwrap().unresolved_turns = 1;
    let err = ctrl.send("Ship the release", ChatSendExtras::default()).await.unwrap_err();
    assert!(is_outcome_unknown(&err));
    let first = ctrl.get_snapshot().unresolved.expect("unresolved");
    assert_eq!(first.kind, ChatIntentKind::Send);
    assert_eq!(first.text.as_deref(), Some("Ship the release"));

    host.state.lock().unwrap().unresolved_turns = 1;
    let err2 = ctrl.retry_unresolved().await.unwrap_err();
    assert!(is_outcome_unknown(&err2));
    assert_eq!(ctrl.get_snapshot().unresolved.unwrap().idempotency_key, first.idempotency_key);

    ctrl.retry_unresolved().await.unwrap();
    assert!(ctrl.get_snapshot().unresolved.is_none());
    assert_eq!(host.state.lock().unwrap().turns, vec!["Ship the release"]);
    harness.close();
}

/// ts: a lost send acknowledgement retried with the same key starts exactly one turn
#[tokio::test]
async fn a_lost_send_acknowledgement_retried_with_the_same_key_starts_exactly_one_turn() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));

    host.state.lock().unwrap().drop_acks = 1;
    let err = ctrl.send("Ship the release", ChatSendExtras::default()).await.unwrap_err();
    assert!(is_outcome_unknown(&err));
    assert_eq!(host.state.lock().unwrap().turns, vec!["Ship the release"]);
    let u = ctrl.get_snapshot().unresolved.expect("unresolved");
    assert_eq!(u.kind, ChatIntentKind::Send);
    assert_eq!(u.text.as_deref(), Some("Ship the release"));

    assert_eq!(ctrl.send("Another thought", ChatSendExtras::default()).await.unwrap_err().code, "unresolved");
    assert_eq!(host.turn_requests().len(), 1);

    ctrl.retry_unresolved().await.unwrap();
    assert_eq!(host.turn_requests().len(), 2);
    assert_eq!(host.state.lock().unwrap().turns, vec!["Ship the release"]);
    assert!(ctrl.get_snapshot().unresolved.is_none());
    assert_eq!(sent_copies(&harness, "Ship the release").await, 1);

    host.runs.publish("run-turn-1", "chat:done", &json!({}));
    ctrl.send("Another thought", ChatSendExtras::default()).await.unwrap();
    assert_eq!(host.state.lock().unwrap().turns, vec!["Ship the release", "Another thought"]);
    harness.close();
}

/// ts: leaving a chat whose message may not have been sent, then reopening it, keeps the message and its retry key
#[tokio::test]
async fn leaving_a_chat_whose_message_may_not_have_been_sent_then_reopening_it_keeps_the_message_and_its_retry_key() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let ledger = Arc::new(ChatIntentLedger::default());
    let first = harness.adapter_for().await;
    let leaving =
        ChatSessionControl::new(first.clone(), ChatSessionRef::new("host_b", "chat-1"), ledger.clone()).unwrap();
    let detach = leaving.attach();
    host.state.lock().unwrap().drop_acks = 1;
    assert!(is_outcome_unknown(&leaving.send("Ship the release", ChatSendExtras::default()).await.unwrap_err()));

    detach();
    first.dispose();

    let second = harness.adapter_for().await;
    let reopened = ChatSessionControl::new(second, ChatSessionRef::new("host_b", "chat-1"), ledger).unwrap();
    let _d2 = reopened.attach();
    assert_eq!(reopened.get_snapshot().unresolved.as_ref().and_then(|u| u.text.as_deref()), Some("Ship the release"));
    assert_eq!(reopened.send("Ship the release", ChatSendExtras::default()).await.unwrap_err().code, "unresolved");

    reopened.retry_unresolved().await.unwrap();
    assert_eq!(host.state.lock().unwrap().turns, vec!["Ship the release"]);
    assert!(reopened.get_snapshot().unresolved.is_none());
    assert_eq!(sent_copies(&harness, "Ship the release").await, 1);
    harness.close();
}

/// ts: leaving a chat while its message is in flight records the lost answer for the reopened chat
#[tokio::test]
async fn leaving_a_chat_while_its_message_is_in_flight_records_the_lost_answer_for_the_reopened_chat() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let ledger = Arc::new(ChatIntentLedger::default());
    let first = harness.adapter_for().await;
    let leaving =
        ChatSessionControl::new(first.clone(), ChatSessionRef::new("host_b", "chat-1"), ledger.clone()).unwrap();
    let detach = leaving.attach();

    let gate = Arc::new(Notify::new());
    host.state.lock().unwrap().turn_gate = Some(gate.clone());
    let l_c = leaving.clone();
    let sent = tokio::spawn(async move { l_c.send("Tag the build", ChatSendExtras::default()).await });
    settle().await;
    assert_eq!(host.state.lock().unwrap().turns, vec!["Tag the build"]);

    detach();
    first.dispose();
    let second = harness.adapter_for().await;
    let reopened = ChatSessionControl::new(second, ChatSessionRef::new("host_b", "chat-1"), ledger).unwrap();
    let _d2 = reopened.attach();
    assert!(reopened.get_snapshot().sending);

    host.state.lock().unwrap().turn_gate = None;
    gate.notify_waiters();
    assert!(is_outcome_unknown(&sent.await.unwrap().unwrap_err()));
    assert!(leaving.get_snapshot().unresolved.is_none());
    assert!(!reopened.get_snapshot().sending);
    assert_eq!(reopened.get_snapshot().unresolved.as_ref().and_then(|u| u.text.as_deref()), Some("Tag the build"));

    reopened.retry_unresolved().await.unwrap();
    assert_eq!(host.state.lock().unwrap().turns, vec!["Tag the build"]);
    assert_eq!(sent_copies(&harness, "Tag the build").await, 1);
    harness.close();
}

/// ts: an answer that lands after the connection changed is fenced, and its same-key retry starts no second turn
#[tokio::test]
async fn an_answer_that_lands_after_the_connection_changed_is_fenced_and_its_same_key_retry_starts_no_second_turn() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));
    let generation = harness.adapter.status().generation;

    let gate = Arc::new(Notify::new());
    host.state.lock().unwrap().turn_gate = Some(gate.clone());
    let c1 = ctrl.clone();
    let sent = tokio::spawn(async move { c1.send("Summarize the changelog", ChatSendExtras::default()).await });
    settle().await;
    assert_eq!(host.state.lock().unwrap().turns, vec!["Summarize the changelog"]);

    host.down.store(true, Ordering::SeqCst);
    harness.manager.wake();
    harness.timers.advance(PEER_WAKE_COALESCE_MS as i64);
    settle().await;
    host.down.store(false, Ordering::SeqCst);
    let _ignored = harness.manager.reconnect(&host.id, false).await;
    settle().await;
    host.state.lock().unwrap().turn_gate = None;
    gate.notify_waiters();
    assert!(is_outcome_unknown(&sent.await.unwrap().unwrap_err()));
    assert!(harness.adapter.status().generation > generation);
    assert_eq!(
        ctrl.get_snapshot().unresolved.as_ref().and_then(|u| u.text.as_deref()),
        Some("Summarize the changelog")
    );

    ctrl.retry_unresolved().await.unwrap();
    assert_eq!(host.state.lock().unwrap().turns, vec!["Summarize the changelog"]);
    assert!(ctrl.get_snapshot().unresolved.is_none());
    harness.close();
}

/// ts: stopping a run that was started on the host ends it there
#[tokio::test]
async fn stopping_a_run_that_was_started_on_the_host_ends_it_there() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    host.start("run-1").await;
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "Drafting the notes" }));
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));
    let observed = harness.session.get_snapshot().run;
    assert_eq!(observed.run_id.as_deref(), Some("run-1"));
    assert_eq!(observed.status, RemoteRunStatus::Running);

    assert!(ctrl.cancel("run-1").await.unwrap());
    assert_eq!(host.effects.lock().unwrap().cancels, vec!["run-1"]);
    assert_eq!(host.runs.summary("run-1").unwrap().state, HostRunState::Cancelled);
    assert!(!ctrl.get_snapshot().stopping);

    settle().await;
    harness.session.idle().await;
    let after = harness.session.get_snapshot().run;
    assert_eq!(after.status, RemoteRunStatus::Cancelled);
    assert!(after.ended);
    harness.close();
}

/// ts: two Macs answering the same approval resolve it exactly once, and the loser learns who won
#[tokio::test]
async fn two_macs_answering_the_same_approval_resolve_it_exactly_once_and_the_loser_learns_who_won() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let first = setup(host.clone(), "desktop-a", None).await;
    let second = setup(host.clone(), "desktop-c", None).await;
    host.start("run-1").await;
    host.runs.publish("run-1", "chat:approval", &approval_payload());
    first.open().await;
    second.open().await;
    assert_eq!(first.session.get_snapshot().run.approvals.len(), 1);
    let a = control_for(&first, Arc::new(ChatIntentLedger::default()));
    let c = control_for(&second, Arc::new(ChatIntentLedger::default()));

    let (from_a, from_c) = tokio::join!(
        a.respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "ap-1".into(),
            decision: "allow".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        }),
        c.respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "ap-1".into(),
            decision: "deny".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        }),
    );
    let from_a = from_a.unwrap().unwrap();
    let from_c = from_c.unwrap().unwrap();
    assert_eq!(host.effects.lock().unwrap().approvals.len(), 1);
    let winner = host.effects.lock().unwrap().approvals[0].split(':').nth(1).unwrap().to_owned();
    let (loser_res, loser, winner_ctrl) = match (&from_a, &from_c) {
        (HostChatApprovalResult::Elsewhere { .. }, HostChatApprovalResult::Applied) => (&from_a, &a, &c),
        (HostChatApprovalResult::Applied, HostChatApprovalResult::Elsewhere { .. }) => (&from_c, &c, &a),
        other => panic!("expected one Applied and one Elsewhere, got {other:?}"),
    };
    assert_eq!(loser_res, &HostChatApprovalResult::Elsewhere { decision: Some(winner.clone()) });
    let notice = loser.get_snapshot().elsewhere.expect("loser notice");
    assert_eq!(
        (notice.kind.as_str(), notice.id.as_str(), notice.decision.as_deref()),
        ("approval", "ap-1", Some(winner.as_str()))
    );
    assert!(winner_ctrl.get_snapshot().elsewhere.is_none());

    settle().await;
    first.session.idle().await;
    second.session.idle().await;
    assert!(first.session.get_snapshot().run.approvals.is_empty());
    assert!(second.session.get_snapshot().run.approvals.is_empty());
    first.close();
    second.close();
}

/// ts: a command too long to show in full can be denied from this Mac but not allowed
#[tokio::test]
async fn a_command_too_long_to_show_in_full_can_be_denied_from_this_mac_but_not_allowed() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    host.start("run-1").await;
    let command = format!("Run command: echo {}; rm -rf ~/work", "x".repeat(2_100));
    host.runs.publish(
        "run-1",
        "chat:approval",
        &json!({
            "approvalId": "ap-1",
            "summary": command,
            "toolCallId": "call-1",
            "toolName": "run_command",
        }),
    );
    harness.open().await;
    let shown = &harness.session.get_snapshot().run.approvals[0];
    assert!(!shown.summary.contains("rm -rf"));
    assert!(!shown.can_allow);

    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));
    assert!(
        ctrl.respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "ap-1".into(),
            decision: "allow".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        })
        .await
        .is_err()
    );
    assert!(host.effects.lock().unwrap().approvals.is_empty());

    let denied = ctrl
        .respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "ap-1".into(),
            decision: "deny".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(denied, Some(HostChatApprovalResult::Applied));
    assert_eq!(host.effects.lock().unwrap().approvals, vec!["ap-1:deny"]);
    harness.close();
}

/// ts: answers and steering from this Mac reach the run on the host
#[tokio::test]
async fn answers_and_steering_from_this_mac_reach_the_run_on_the_host() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    host.start("run-1").await;
    host.runs.publish("run-1", "chat:questionnaire", &question_payload());
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));

    let answered = ctrl
        .answer_question(HostChatQuestionInput {
            source: None,
            saved_intent: None,
            run_id: Some("run-1".into()),
            prompt_id: "q-1".into(),
            response: AskUserQuestionResponse {
                prompt_id: "q-1".into(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "main".into() }],
                timed_out: false,
            },
            idempotency_key: None,
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answered.status.as_deref(), Some("answered"));
    assert_eq!(host.effects.lock().unwrap().answers.len(), 1);
    assert!(host.effects.lock().unwrap().answers[0].contains("\"answer\":\"main\""));

    let steered = ctrl.submit_input("run-1", ChatRunInputMode::Steer, "Use tables", None).await.unwrap();
    assert!(steered.admitted);
    assert_eq!(steered.queue.as_deref(), Some("steer"));
    assert_eq!(host.effects.lock().unwrap().inputs, vec!["run-1:steer:Use tables"]);
    harness.close();
}

/// ts: a host that takes no run input or questions (aiden serve) keeps Stop and approvals but offers no steer or answers
#[tokio::test]
async fn a_host_that_takes_no_run_input_or_questions_aiden_serve_keeps_stop_and_approvals_but_offers_no_steer_or_answers()
 {
    let host = FakeHost::new("host_b", numbered(2), None);
    host.state.lock().unwrap().features.retain(|t| t != "chat-run-input-v1" && t != "chat-question-prompts-v1");
    let harness = setup(host.clone(), "desktop", None).await;
    host.start("run-1").await;
    host.runs.publish("run-1", "chat:approval", &approval_payload());
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));
    let granted = harness.adapter.capabilities();
    assert!(granted.contains(&HostChatCapability::Cancel));
    assert!(granted.contains(&HostChatCapability::RespondApproval));
    assert!(!granted.contains(&HostChatCapability::Steer));
    assert!(!granted.contains(&HostChatCapability::AnswerQuestion));
    assert!(ctrl.refusal(HostChatCapability::Steer).is_some());
    assert!(ctrl.refusal(HostChatCapability::AnswerQuestion).is_some());

    assert_eq!(
        ctrl.submit_input("run-1", ChatRunInputMode::Steer, "Use tables", None).await.unwrap_err().code,
        "unsupported"
    );
    assert!(host.effects.lock().unwrap().inputs.is_empty());
    let approved = ctrl
        .respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "ap-1".into(),
            decision: "allow".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(approved, Some(HostChatApprovalResult::Applied));
    assert!(ctrl.cancel("run-1").await.unwrap());
    assert_eq!(host.effects.lock().unwrap().cancels, vec!["run-1"]);
    harness.close();
}

/// ts: a chat renamed from this Mac can be deleted from it next, and a stale delete rereads instead of overwriting
#[tokio::test]
async fn a_chat_renamed_from_this_mac_can_be_deleted_from_it_next_and_a_stale_delete_rereads_instead_of_overwriting() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));

    let rev1 = harness.session.get_snapshot().transcript.revision.clone();
    ctrl.rename("Release checklist", rev1).await.unwrap();
    assert_eq!(host.state.lock().unwrap().title, "Release checklist");
    settle().await;
    harness.session.idle().await;

    {
        let mut st = host.state.lock().unwrap();
        st.title = "Renamed on the host".into();
        st.updated_at += 1;
    }
    let stale = harness.session.get_snapshot().transcript.revision.clone();
    let err = ctrl.remove(stale.as_deref()).await.unwrap_err();
    assert_eq!(err.remote_code.as_deref(), Some("revision_conflict"));
    assert!(!host.state.lock().unwrap().removed);
    settle().await;
    harness.session.idle().await;
    let fresh = harness.session.get_snapshot().transcript.revision.clone();
    assert_ne!(fresh, stale);

    ctrl.remove(fresh.as_deref()).await.unwrap();
    assert!(host.state.lock().unwrap().removed);
    harness.close();
}

/// ts: a chat renamed from its sidebar row rereads in the open pane, so the pane's next change is not refused
#[tokio::test]
async fn a_chat_renamed_from_its_sidebar_row_rereads_in_the_open_pane_so_the_panes_next_change_is_not_refused() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));
    let before = harness.session.get_snapshot().transcript.revision.clone();

    let sidebar = harness.adapter_for().await;
    sidebar
        .rename(
            "chat-1",
            aiden_peer::hosts::host_chat_adapter::HostChatRenameInput {
                title: "From the sidebar".into(),
                revision: before.clone(),
            },
        )
        .await
        .unwrap();
    sidebar.dispose();
    assert_eq!(host.state.lock().unwrap().title, "From the sidebar");
    settle().await;
    harness.session.idle().await;
    let after = harness.session.get_snapshot().transcript.revision.clone();
    assert_ne!(after, before);

    ctrl.rename("From the pane", after).await.unwrap();
    assert_eq!(host.state.lock().unwrap().title, "From the pane");
    harness.close();
}

/// ts: an unreachable host refuses every mutation, and nothing is sent once it is back
#[tokio::test]
async fn an_unreachable_host_refuses_every_mutation_and_nothing_is_sent_once_it_is_back() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    host.start("run-1").await;
    harness.open().await;
    let ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));

    host.down.store(true, Ordering::SeqCst);
    harness.manager.wake();
    harness.timers.advance(PEER_WAKE_COALESCE_MS as i64);
    settle().await;
    assert_ne!(harness.adapter.status().availability, HostAvailability::Online);
    assert!(ctrl.refusal(HostChatCapability::Send).is_some());
    assert_eq!(ctrl.send("Are you there?", ChatSendExtras::default()).await.unwrap_err().code, "host_unavailable");
    assert_eq!(ctrl.cancel("run-1").await.unwrap_err().code, "host_unavailable");
    assert_eq!(
        ctrl.submit_input("run-1", ChatRunInputMode::Steer, "Use tables", None).await.unwrap_err().code,
        "host_unavailable"
    );

    host.down.store(false, Ordering::SeqCst);
    let _ignored = harness.manager.reconnect(&host.id, false).await;
    settle().await;
    harness.adapter.ready().await;
    assert_eq!(harness.adapter.status().availability, HostAvailability::Online);
    assert!(host.turn_requests().is_empty());
    assert_eq!(*host.effects.lock().unwrap(), FakeHostEffects::default());
    harness.close();
}

/// ts: triage from this Mac lands once on the host across a lost answer, and a stale Undo is refused
#[tokio::test]
async fn triage_from_this_mac_lands_once_on_the_host_across_a_lost_answer_and_a_stale_undo_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let now_ms = 1_793_613_600_000i64; // 2026-11-02T10:00:00.000Z
    let store = Arc::new(aiden_chats::triage::ChatTriageStore::new(
        directory.path(),
        Some(Arc::new(aiden_core::FakeClock::new(now_ms))),
        None,
    ));
    let host = FakeHost::new("host_b", numbered(2), None);
    let drop_next = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(AtomicUsize::new(0));
    {
        let mut st = host.state.lock().unwrap();
        st.features.push("chat-triage-v1".into());
        let host_w = Arc::downgrade(&host);
        let (store, drop_next, writes) = (store.clone(), drop_next.clone(), writes.clone());
        st.custom_route = Some(Arc::new(move |input, device_id| {
            let (host_w, store, drop_next, writes) = (host_w.clone(), store.clone(), drop_next.clone(), writes.clone());
            Box::pin(async move {
                if input.path != "/chats/chat-1/triage" || input.method.as_deref() != Some("POST") {
                    return None;
                }
                let host = host_w.upgrade()?;
                let body = input.body.clone().unwrap_or(Value::Null);
                let scope = aiden_remote_host::operations::contract::OperationScope::new(
                    &device_id,
                    "POST /chats/{id}/triage",
                    "chat-1",
                    input.idempotency_key.as_deref().unwrap_or(""),
                );
                let entry = host
                    .idempotent(&scope, &body, async {
                        writes.fetch_add(1, Ordering::SeqCst);
                        let patch = aiden_chats::triage::TriagePatch {
                            pinned: body.get("pinned").and_then(Value::as_bool),
                            done: body.get("done").and_then(Value::as_bool),
                            snooze_until: body.get("snoozeUntil").map(|until| {
                                until.as_str().map(|at| {
                                    time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339)
                                        .map(|t| (t.unix_timestamp_nanos() / 1_000_000) as f64)
                                        .unwrap()
                                })
                            }),
                            restore_done_at: None,
                        };
                        let if_revision = body.get("ifRevision").and_then(Value::as_f64);
                        match store.set("chat-1", &patch, if_revision).unwrap() {
                            aiden_chats::triage::TriageResult::Ok(entry) => {
                                Ok(aiden_remote_server::chats::project_chat_triage("chat-1", Some(&entry)))
                            }
                            aiden_chats::triage::TriageResult::RevisionConflict { current_revision, .. } => {
                                Err(aiden_remote_host::operations::contract::ActionError::Failed(
                                    aiden_remote_host::ServiceError::new(
                                        aiden_remote_proto::ErrorCode::RevisionConflict,
                                        "Changed.",
                                        409,
                                    )
                                    .detail("currentRevision", current_revision.to_string())
                                    .into(),
                                ))
                            }
                            aiden_chats::triage::TriageResult::Invalid => {
                                Err(aiden_remote_host::operations::contract::ActionError::Failed(
                                    aiden_remote_host::HostError::msg("invalid"),
                                ))
                            }
                        }
                    })
                    .await;
                if drop_next.load(Ordering::SeqCst) > 0 {
                    drop_next.fetch_sub(1, Ordering::SeqCst);
                    return Some(Err(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )));
                }
                Some(entry)
            })
        }));
    }
    let harness = setup(host, "desktop", None).await;
    assert!(harness.adapter.capabilities().contains(&HostChatCapability::Triage));
    // The answer is lost after the host applied it; the retry replays it.
    drop_next.store(1, Ordering::SeqCst);
    let snooze_until = 1_793_642_400_000i64; // 2026-11-02T18:00:00.000Z
    let snoozed = harness
        .adapter
        .set_triage("chat-1", ChatTriagePatch { snooze_until: Some(Some(snooze_until)), ..Default::default() }, Some(0))
        .await
        .unwrap();
    assert_eq!(
        snoozed,
        ChatTriageResult::Ok(ChatTriageEntry {
            revision: 1,
            updated_at: now_ms,
            pinned_at: None,
            done_at: None,
            snoozed_until: Some(snooze_until),
        })
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1, "the host applied the snooze once");

    // Another device marks it done; an Undo of the snooze built on revision 1 is refused.
    store.set("chat-1", &aiden_chats::triage::TriagePatch { done: Some(true), ..Default::default() }, None).unwrap();
    let undo = harness
        .adapter
        .set_triage("chat-1", ChatTriagePatch { snooze_until: Some(None), ..Default::default() }, Some(1))
        .await
        .unwrap();
    // The host names only the revision it holds, so the refusal carries no entry of its own making.
    assert_eq!(undo, ChatTriageResult::RevisionConflict { current_revision: Some(2) });
    assert_eq!(
        store.get("chat-1").unwrap().and_then(|e| e.snoozed_until),
        Some(snooze_until as f64),
        "the stale Undo changed nothing"
    );
    harness.close();
}

/// ts: the same session control drives a chat on this Mac and one on another Mac to the same outcome
#[tokio::test]
async fn the_same_session_control_drives_a_chat_on_this_mac_and_one_on_another_mac_to_the_same_outcome() {
    let mut opts = HostRunOptions::new(Arc::new(|| 5_000.0));
    opts.epoch = Some("runs_local".into());
    let local_runs = Arc::new(HostRunRegistry::new(opts));
    let local_effects = Arc::new(Mutex::new(FakeHostEffects::default()));
    // NOTE O-peers8: a chat on this Mac has no session control in the Rust desktop (one process,
    // no `LocalHostAdapter` over IPC): the window drives its own run through the host-run controls
    // the desktop wires to its generation service (`remote_api.rs` `HostRunControls`), the same
    // controls a paired Mac's requests reach through `HostRunService`.
    let controls = host_controls(local_runs.clone(), local_effects.clone());
    local_runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    local_runs.publish("run-1", "chat:approval", &approval_payload());

    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    host.start("run-1").await;
    host.runs.publish("run-1", "chat:approval", &approval_payload());
    harness.open().await;
    let remote_ctrl = control_for(&harness, Arc::new(ChatIntentLedger::default()));

    async fn run_seq(ctrl: &ChatSessionControl) -> (Option<HostChatApprovalResult>, bool, Option<String>, bool) {
        let approval = ctrl
            .respond_approval(HostChatApprovalInput {
                saved_intent: None,
                run_id: Some("run-1".into()),
                approval_id: "ap-1".into(),
                decision: "allow".into(),
                scope: None,
                form_fill_excluded_orders: None,
                source: None,
                idempotency_key: None,
            })
            .await
            .unwrap();
        let input = ctrl.submit_input("run-1", ChatRunInputMode::Steer, "Use tables", None).await.unwrap();
        let stopped = ctrl.cancel("run-1").await.unwrap();
        (approval, input.admitted, input.queue, stopped)
    }

    // This Mac: the pane's approval, steer and Stop on the window's own run.
    let here = {
        let approved = (controls.approve)("run-1", "chat-1", "ap-1", true, None);
        let input = (controls.admit_input)("run-1", "chat-1", RunInputMode::Steer, "Use tables").await.unwrap();
        let stopped = (controls.cancel)("run-1");
        (approved.then_some(HostChatApprovalResult::Applied), input.admitted, input.queue, stopped)
    };
    let there = run_seq(&remote_ctrl).await;
    assert_eq!(there, here);
    assert_eq!(here, (Some(HostChatApprovalResult::Applied), true, Some("steer".into()), true));
    // hostOutcome(runs, effects): the run's state, the approval's recorded decision and the effects.
    let host_outcome = |runs: &HostRunRegistry, effects: &Mutex<FakeHostEffects>| {
        let approval = runs.resolution("ap-1").and_then(|r| match r.resolution {
            HostRunPromptResolution::Approval { decision } => Some(decision),
            HostRunPromptResolution::Question { .. } => None,
        });
        (runs.summary("run-1").map(|s| s.state), approval, effects.lock().unwrap().clone())
    };
    assert_eq!(host_outcome(&host.runs, &host.effects), host_outcome(&local_runs, &local_effects));
    assert_eq!(
        host_outcome(&host.runs, &host.effects),
        (
            Some(HostRunState::Cancelled),
            Some("allow"),
            FakeHostEffects {
                cancels: vec!["run-1".into()],
                approvals: vec!["ap-1:allow".into()],
                answers: vec![],
                inputs: vec!["run-1:steer:Use tables".into()],
            }
        )
    );
    harness.close();
}

/// ts: a paired Inbox acknowledges only the displayed reply, including on legacy summary hosts
#[tokio::test]
async fn a_paired_inbox_acknowledges_only_the_displayed_reply_including_on_legacy_summary_hosts() {
    let host = FakeHost::new("host_b", numbered(4), None);
    let revision = Arc::new(Mutex::new(format!("rev_{}", "A".repeat(43))));
    let rev_c = revision.clone();
    host.state.lock().unwrap().custom_route = Some(Arc::new(move |input, _| {
        let rev_c = rev_c.clone();
        Box::pin(async move {
            if input.path == "/chat-summaries" {
                let rev = rev_c.lock().unwrap().clone();
                return Some(Ok(json!({
                    "summaries": [{
                        "id": "chat-1", "workspaceId": "ws", "title": "Release notes", "titlePending": false,
                        "createdAt": iso_ms(1_000), "updatedAt": iso_ms(2_000), "revision": rev, "activity": "idle",
                    }]
                })));
            }
            None
        })
    }));
    let harness = setup(host.clone(), "desktop", None).await;
    let rev1 = revision.lock().unwrap().clone();
    assert!(harness.adapter.mark_summary_read("chat-1", Some("m1"), Some(&rev1)).await.is_ok());
    assert_eq!(host.state.lock().unwrap().reads, vec![json!({ "throughMessageId": "m1" })]);

    assert!(harness.adapter.mark_summary_read("chat-1", None, Some(&rev1)).await.is_ok());
    let displayed = rev1;
    *revision.lock().unwrap() = format!("rev_{}", "B".repeat(43));
    assert!(harness.adapter.mark_summary_read("chat-1", None, Some(&displayed)).await.is_err());
    assert_eq!(
        host.state.lock().unwrap().reads,
        vec![json!({ "throughMessageId": "m1" }), json!({ "throughMessageId": "m3" })]
    );
    harness.close();
}

/// ts: a paired Inbox reads legacy hosts without message windows and refuses stale summaries
#[tokio::test]
async fn a_paired_inbox_reads_legacy_hosts_without_message_windows_and_refuses_stale_summaries() {
    let host = FakeHost::new("host_b", numbered(4), None);
    host.state.lock().unwrap().features.retain(|f| f != "chat-messages-window-v1");
    let revision = Arc::new(Mutex::new(format!("rev_{}", "A".repeat(43))));
    let window_reqs = Arc::new(AtomicUsize::new(0));
    let rev_c = revision.clone();
    let win_c = window_reqs.clone();
    host.state.lock().unwrap().custom_route = Some(Arc::new(move |input, _| {
        let rev_c = rev_c.clone();
        let win_c = win_c.clone();
        Box::pin(async move {
            if input.path.starts_with("/chats/chat-1/messages") {
                win_c.fetch_add(1, Ordering::SeqCst);
                return None;
            }
            if input.path == "/chat-summaries" {
                let rev = rev_c.lock().unwrap().clone();
                return Some(Ok(json!({
                    "summaries": [{
                        "id": "chat-1", "workspaceId": "ws", "title": "Release notes", "titlePending": false,
                        "createdAt": iso_ms(1_000), "updatedAt": iso_ms(2_000), "revision": rev, "activity": "idle",
                    }]
                })));
            }
            None
        })
    }));
    let harness = setup(host.clone(), "desktop", None).await;
    let rev1 = revision.lock().unwrap().clone();
    assert!(harness.adapter.mark_summary_read("chat-1", None, Some(&rev1)).await.is_ok());
    assert_eq!(host.state.lock().unwrap().reads, vec![json!({ "throughMessageId": "m3" })]);

    let displayed = rev1;
    *revision.lock().unwrap() = format!("rev_{}", "B".repeat(43));
    assert!(harness.adapter.mark_summary_read("chat-1", None, Some(&displayed)).await.is_err());
    assert_eq!(host.state.lock().unwrap().reads, vec![json!({ "throughMessageId": "m3" })]);
    assert_eq!(window_reqs.load(Ordering::SeqCst), 0);
    harness.close();
}
