//! port-of: main/services/tool-approval.test.ts
//!
//! A TS promise is an [`Approval`] here: every settlement in these tests is synchronous, so
//! `await pending` is `pending.outcome()` read after the deciding call.

use std::sync::{Arc, Mutex, OnceLock};

use aiden_approvals::coordinator::{
    AbortSignal, Approval, ApprovalOutcome, ApprovalRequest, DecisionPayload, DecisionPayloadInput, Publish,
    ToolApprovalCoordinator, ToolApprovalPrompt, Withdraw, tool_call_approval_effect,
};
use aiden_json::{Value, json};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use ApprovalOutcome::{Allowed, Cancelled, Denied, Detached, Unavailable};

type Prompts = Arc<Mutex<Vec<ToolApprovalPrompt>>>;

fn req(stream: &str, call: &str, tool: &str, summary: &str) -> ApprovalRequest {
    ApprovalRequest {
        stream_id: stream.into(),
        tool_call_id: call.into(),
        tool_name: tool.into(),
        summary: summary.into(),
        ..Default::default()
    }
}

fn with_id(mut request: ApprovalRequest, id: &str) -> ApprovalRequest {
    request.approval_id = Some(id.into());
    request
}

fn recorder() -> (Prompts, Publish) {
    let prompts: Prompts = Arc::default();
    let sink = Arc::clone(&prompts);
    (
        prompts,
        Box::new(move |prompt| {
            sink.lock().unwrap().push(prompt.clone());
            Ok(())
        }),
    )
}

fn recording() -> (ToolApprovalCoordinator, Prompts) {
    let (prompts, publish) = recorder();
    (ToolApprovalCoordinator::new(publish, None, None, None), prompts)
}

fn id_at(prompts: &Prompts, index: usize) -> String {
    prompts.lock().unwrap()[index].approval_id.clone()
}

fn last_id(prompts: &Prompts) -> String {
    prompts.lock().unwrap().last().unwrap().approval_id.clone()
}

fn count(prompts: &Prompts) -> usize {
    prompts.lock().unwrap().len()
}

fn get(approval: &Approval) -> ApprovalOutcome {
    approval.outcome().expect("settled")
}

fn scope(value: &str) -> Option<DecisionPayloadInput> {
    Some(DecisionPayloadInput { scope: Some(Value::from(value)), ..Default::default() })
}

type WithdrawnLog = Arc<Mutex<Vec<(String, &'static str)>>>;

fn withdrawn_log() -> (WithdrawnLog, Withdraw) {
    let log: WithdrawnLog = Arc::default();
    let sink = Arc::clone(&log);
    (
        log,
        Box::new(move |id, outcome| {
            sink.lock().unwrap().push((id.to_owned(), outcome.as_str()));
            Ok(())
        }),
    )
}

fn delayed() -> ApprovalRequest {
    req("cancelled-generation", "delayed-child-call", "write_file", "write after asynchronous preparation")
}

fn doc(owner: &str) -> Option<String> {
    Some(owner.to_owned())
}

/// A coordinator whose callbacks can reach the coordinator itself.
fn reentrant(
    publish: impl Fn(&ToolApprovalCoordinator, &ToolApprovalPrompt) -> Result<(), String> + Send + Sync + 'static,
    withdraw: Option<Withdraw>,
) -> ToolApprovalCoordinator {
    let cell: Arc<OnceLock<ToolApprovalCoordinator>> = Arc::default();
    let handle = Arc::clone(&cell);
    let coordinator = ToolApprovalCoordinator::new(
        Box::new(move |prompt| publish(handle.get().expect("coordinator"), prompt)),
        withdraw,
        None,
        None,
    );
    cell.set(coordinator.clone()).ok();
    coordinator
}

/// ts: approval decisions are one-shot and remove abort listeners
#[test]
fn approval_decisions_are_one_shot_and_remove_abort_listeners() {
    let (approvals, prompts) = recording();
    let signal = AbortSignal::new();
    let pending =
        approvals.request(req("stream", "call-one", "computer_use", "click element 0"), Some(signal.clone()), None);
    assert_eq!(approvals.pending_count(), 1);
    assert_eq!(signal.listener_count(), 1);
    assert!(approvals.decide(&id_at(&prompts, 0), true, None, None));
    assert_eq!(get(&pending), Allowed);
    assert_eq!(approvals.pending_count(), 0);
    assert_eq!(signal.listener_count(), 0);
    assert!(!approvals.decide(&id_at(&prompts, 0), true, None, None));
}

/// ts: deny, abort, stream cancellation, and shutdown leave no pending state
#[test]
fn deny_abort_stream_cancellation_and_shutdown_leave_no_pending_state() {
    let (approvals, prompts) = recording();
    let denied = approvals.request(req("deny", "call-deny", "write_file", "write"), None, None);
    approvals.decide(&last_id(&prompts), false, None, None);
    assert_eq!(get(&denied), Denied);

    let signal = AbortSignal::new();
    let aborted = approvals.request(req("abort", "call-abort", "computer_use", "type"), Some(signal.clone()), None);
    signal.abort();
    assert_eq!(get(&aborted), Cancelled);
    assert_eq!(signal.listener_count(), 0);

    let cancelled = approvals.request(req("cancel", "call-cancel", "edit_file", "edit"), None, None);
    approvals.cancel_stream("cancel");
    assert_eq!(get(&cancelled), Cancelled);

    let shutdown = approvals.request(req("shutdown", "call-shutdown", "run_command", "run"), None, None);
    approvals.shutdown();
    assert_eq!(get(&shutdown), Cancelled);
    assert_eq!(approvals.pending_count(), 0);
}

/// ts: an already-aborted request publishes nothing
#[test]
fn an_already_aborted_request_publishes_nothing() {
    let (approvals, prompts) = recording();
    let signal = AbortSignal::new();
    signal.abort();
    assert_eq!(
        get(&approvals.request(req("stream", "call-aborted", "computer_use", "click"), Some(signal), None)),
        Cancelled
    );
    assert_eq!(count(&prompts), 0);
    assert_eq!(approvals.pending_count(), 0);
}

/// ts: only the renderer document that received a prompt can decide it
#[test]
fn only_the_renderer_document_that_received_a_prompt_can_decide_it() {
    let (approvals, prompts) = recording();
    let pending = approvals.request(req("stream", "call-owned", "computer_use", "click"), None, doc("document-one"));
    assert!(!approvals.decide(&id_at(&prompts, 0), true, Some("document-two"), None));
    assert_eq!(approvals.pending_count(), 1);
    assert!(approvals.decide(&id_at(&prompts, 0), true, Some("document-one"), None));
    assert_eq!(get(&pending), Allowed);
}

/// ts: an allow scope is honored only when the prompt offered it
#[test]
fn an_allow_scope_is_honored_only_when_the_prompt_offered_it() {
    use ToolApprovalScope::{Always, Chat, Once};
    let (approvals, prompts) = recording();
    let ask = |call: &str, scopes: Option<Vec<ToolApprovalScope>>| {
        let mut request = req("stream", call, "run_command", "npm test");
        request.scopes = scopes;
        approvals.request(request, None, None)
    };
    let decide_latest = |pending: Approval, allowed: bool, requested: &str| {
        let prompt = prompts.lock().unwrap().last().cloned().unwrap();
        approvals.decide(&prompt.approval_id, allowed, None, scope(requested));
        pending.outcome().unwrap();
        approvals.take_decision_payload("stream", &prompt.tool_call_id).and_then(|p| p.scope)
    };
    let all = || Some(vec![Once, Chat, Always]);
    assert_eq!(decide_latest(ask("offered", all()), true, "always"), Some(Always));
    assert_eq!(decide_latest(ask("chat", all()), true, "chat"), Some(Chat));
    // Not offered: a specialized card or a bot turn only allows once.
    assert_eq!(decide_latest(ask("not-offered", None), true, "always"), None);
    assert_eq!(decide_latest(ask("partial", Some(vec![Once, Chat])), true, "always"), None);
    // A deny never records a scope, and unknown names are ignored.
    assert_eq!(decide_latest(ask("denied", all()), false, "always"), None);
    assert_eq!(decide_latest(ask("unknown", all()), true, "forever"), None);
}

/// ts: detaching a renderer denies pending and future approvals without aborting the stream
#[test]
fn detaching_a_renderer_denies_pending_and_future_approvals_without_aborting_the_stream() {
    let (approvals, prompts) = recording();
    let pending = approvals.request(req("detached", "call-pending", "write_file", "write"), None, None);
    approvals.detach_stream("detached");
    assert_eq!(get(&pending), Detached);
    assert_eq!(approvals.pending_count(), 0);
    assert_eq!(get(&approvals.request(req("detached", "call-future", "run_command", "run"), None, None)), Detached);
    assert_eq!(count(&prompts), 1);
    approvals.release_stream("detached");
    let resumed = approvals.request(req("detached", "call-released", "edit_file", "edit"), None, None);
    assert_eq!(count(&prompts), 2);
    approvals.decide(&id_at(&prompts, 1), true, None, None);
    assert_eq!(get(&resumed), Allowed);
}

/// ts: an approval asked after a detach reports itself unpublished; cancelled or released streams do not
#[test]
fn an_approval_asked_after_a_detach_reports_itself_unpublished_cancelled_or_released_streams_do_not() {
    let published: Arc<Mutex<Vec<String>>> = Arc::default();
    let short: Arc<Mutex<Vec<(String, String, String)>>> = Arc::default();
    let (sink, short_sink) = (Arc::clone(&published), Arc::clone(&short));
    let approvals = ToolApprovalCoordinator::new(
        Box::new(move |prompt| {
            sink.lock().unwrap().push(prompt.approval_id.clone());
            Ok(())
        }),
        None,
        Some(Box::new(move |prompt| {
            short_sink.lock().unwrap().push((
                prompt.stream_id.clone(),
                prompt.approval_id.clone(),
                prompt.summary.clone(),
            ));
            Ok(())
        })),
        None,
    );
    let ask = |stream: &str, summary: &str| {
        approvals.request(req(stream, &format!("call-{summary}"), "run_command", summary), None, None)
    };
    approvals.detach_stream("left");
    assert_eq!(get(&ask("left", "npm test")), Detached);
    {
        let short = short.lock().unwrap();
        assert_eq!(short.len(), 1);
        assert_eq!(short[0].0, "left");
        assert_eq!(short[0].2, "npm test");
        assert!(!short[0].1.is_empty());
    }
    assert!(published.lock().unwrap().is_empty());
    // Stop, not a detach: the person ended the run, so nothing waits on them.
    approvals.cancel_stream("stopped");
    assert_eq!(get(&ask("stopped", "rm -rf build")), Cancelled);
    approvals.detach_stream("stopped");
    assert_eq!(get(&ask("stopped", "ls")), Cancelled);
    approvals.release_stream("left");
    let live = ask("left", "git push");
    assert_eq!(published.lock().unwrap().len(), 1);
    let id = published.lock().unwrap()[0].clone();
    approvals.decide(&id, true, None, None);
    assert_eq!(get(&live), Allowed);
    assert_eq!(short.lock().unwrap().len(), 1);
}

/// ts: a throwing short-circuit observer still settles the approval
#[test]
fn a_throwing_short_circuit_observer_still_settles_the_approval() {
    let approvals = ToolApprovalCoordinator::new(
        Box::new(|_| Ok(())),
        None,
        Some(Box::new(|_| Err("log unavailable".into()))),
        None,
    );
    approvals.detach_stream("left");
    assert_eq!(get(&approvals.request(req("left", "call", "write_file", "write"), None, None)), Detached);
}

/// ts: publication failures are distinct from user denial
#[test]
fn publication_failures_are_distinct_from_user_denial() {
    let approvals = ToolApprovalCoordinator::new(Box::new(|_| Err("renderer unavailable".into())), None, None, None);
    assert_eq!(
        get(&approvals.request(req("unavailable", "call-unavailable", "share_image", "share"), None, None)),
        Unavailable
    );
    assert_eq!(approvals.pending_count(), 0);
}

/// ts: abort withdraws a published Live approval immediately
#[test]
fn abort_withdraws_a_published_live_approval_immediately() {
    let (prompts, publish) = recorder();
    let (withdrawn, withdraw) = withdrawn_log();
    let coordinator = ToolApprovalCoordinator::new(publish, Some(withdraw), None, None);
    let abort = AbortSignal::new();
    let decision = coordinator.request(
        req("live:session-1", "call-1", "computer_use", "click exact target"),
        Some(abort.clone()),
        doc("document-1"),
    );
    assert_eq!(count(&prompts), 1);
    abort.abort();
    assert_eq!(get(&decision), Cancelled);
    let ids: Vec<String> = withdrawn.lock().unwrap().iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(ids, vec![id_at(&prompts, 0)]);
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: owner loss still settles when the withdrawal channel is gone
#[test]
fn owner_loss_still_settles_when_the_withdrawal_channel_is_gone() {
    let coordinator = ToolApprovalCoordinator::new(
        Box::new(|_| Ok(())),
        Some(Box::new(|_, _| Err("renderer document gone".into()))),
        None,
        None,
    );
    let abort = AbortSignal::new();
    let decision = coordinator.request(
        req("live:session-1", "call-1", "computer_use", "click exact target"),
        Some(abort.clone()),
        doc("document-1"),
    );
    abort.abort();
    assert_eq!(get(&decision), Cancelled);
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: stream cancellation rejects delayed child approvals with a fresh signal
#[test]
fn stream_cancellation_rejects_delayed_child_approvals_with_a_fresh_signal() {
    let (coordinator, prompts) = recording();
    let first = coordinator.request(delayed(), None, None);
    coordinator.cancel_stream(&delayed().stream_id);
    assert_eq!(get(&first), Cancelled);
    let child = AbortSignal::new();
    let late = coordinator.request(delayed(), Some(child.clone()), doc("owner"));
    assert_eq!(count(&prompts), 1, "cancellation must close admission, not only drain pending prompts");
    assert_eq!(get(&late), Cancelled);
    assert_eq!(child.listener_count(), 0);
    assert_eq!(coordinator.pending_count(), 0);
    assert!(!coordinator.decide(&id_at(&prompts, 0), true, None, None));
}

/// ts: cancelling before the first approval still closes that stream only
#[test]
fn cancelling_before_the_first_approval_still_closes_that_stream_only() {
    let (coordinator, prompts) = recording();
    coordinator.cancel_stream(&delayed().stream_id);
    let late = coordinator.request(delayed(), None, None);
    assert_eq!(count(&prompts), 0);
    assert_eq!(get(&late), Cancelled);
    let other = coordinator.request(ApprovalRequest { stream_id: "other-generation".into(), ..delayed() }, None, None);
    assert_eq!(count(&prompts), 1);
    assert!(coordinator.decide(&id_at(&prompts, 0), true, None, None));
    assert_eq!(get(&other), Allowed);
}

/// ts: renderer detachment cannot downgrade a cancelled stream
#[test]
fn renderer_detachment_cannot_downgrade_a_cancelled_stream() {
    let (coordinator, prompts) = recording();
    coordinator.cancel_stream(&delayed().stream_id);
    coordinator.detach_stream(&delayed().stream_id);
    assert_eq!(get(&coordinator.request(delayed(), None, None)), Cancelled);
    assert_eq!(count(&prompts), 0);
}

/// ts: release removes a cancelled stream fence after generation settlement
#[test]
fn release_removes_a_cancelled_stream_fence_after_generation_settlement() {
    let (coordinator, prompts) = recording();
    coordinator.cancel_stream(&delayed().stream_id);
    coordinator.release_stream(&delayed().stream_id);
    let next = coordinator.request(delayed(), None, None);
    assert_eq!(count(&prompts), 1);
    coordinator.decide(&id_at(&prompts, 0), false, None, None);
    assert_eq!(get(&next), Denied);
}

/// ts: shutdown rejects future requests even after stream release
#[test]
fn shutdown_rejects_future_requests_even_after_stream_release() {
    let (coordinator, prompts) = recording();
    coordinator.detach_stream(&delayed().stream_id);
    coordinator.shutdown();
    coordinator.release_stream(&delayed().stream_id);
    coordinator.shutdown();
    let child = AbortSignal::new();
    let late = coordinator.request(delayed(), Some(child.clone()), None);
    assert_eq!(count(&prompts), 0);
    assert_eq!(get(&late), Cancelled);
    assert_eq!(child.listener_count(), 0);
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: ${boundary} closes admission before withdrawal callbacks can reenter
#[test]
fn boundary_closes_admission_before_withdrawal_callbacks_can_reenter() {
    for boundary in ["cancelStream", "shutdown"] {
        let (prompts, publish) = recorder();
        let reentered: Arc<Mutex<Option<Approval>>> = Arc::default();
        let cell: Arc<OnceLock<ToolApprovalCoordinator>> = Arc::default();
        let (handle, slot) = (Arc::clone(&cell), Arc::clone(&reentered));
        let coordinator = ToolApprovalCoordinator::new(
            publish,
            Some(Box::new(move |_, _| {
                *slot.lock().unwrap() = Some(handle.get().unwrap().request(delayed(), None, None));
                Ok(())
            })),
            None,
            None,
        );
        cell.set(coordinator.clone()).ok();
        let signal = AbortSignal::new();
        let pending = coordinator.request(delayed(), Some(signal.clone()), None);
        if boundary == "cancelStream" {
            coordinator.cancel_stream(&delayed().stream_id);
        } else {
            coordinator.shutdown();
        }
        assert_eq!(count(&prompts), 1, "{boundary}");
        assert_eq!(get(&pending), Cancelled);
        assert_eq!(get(reentered.lock().unwrap().as_ref().unwrap()), Cancelled);
        assert_eq!(coordinator.pending_count(), 0);
        assert_eq!(signal.listener_count(), 0);
    }
}

/// ts: aborting one tool request does not close its generation
#[test]
fn aborting_one_tool_request_does_not_close_its_generation() {
    let (coordinator, prompts) = recording();
    let abort = AbortSignal::new();
    let first = coordinator.request(delayed(), Some(abort.clone()), None);
    abort.abort();
    assert_eq!(get(&first), Cancelled);
    let next = coordinator.request(ApprovalRequest { tool_call_id: "next-call".into(), ..delayed() }, None, None);
    assert_eq!(count(&prompts), 2);
    coordinator.decide(&id_at(&prompts, 1), true, None, None);
    assert_eq!(get(&next), Allowed);
}

/// ts: a caller-supplied approval id is published and answered under that id; re-asking it withdraws the older ask
#[test]
fn a_caller_supplied_approval_id_is_published_and_answered_under_that_id_re_asking_it_withdraws_the_older_ask() {
    let (prompts, publish) = recorder();
    let (withdrawn, withdraw) = withdrawn_log();
    let coordinator = ToolApprovalCoordinator::new(publish, Some(withdraw), None, None);
    let first = coordinator.request(with_id(delayed(), "wait-1"), None, None);
    let second = coordinator.request(with_id(delayed(), "wait-1"), None, None);
    let ids: Vec<String> = prompts.lock().unwrap().iter().map(|p| p.approval_id.clone()).collect();
    assert_eq!(ids, vec!["wait-1", "wait-1"]);
    assert_eq!(get(&first), Cancelled);
    assert!(coordinator.decide_as_host("wait-1", true, None, true));
    assert_eq!(get(&second), Allowed);
    assert_eq!(*withdrawn.lock().unwrap(), vec![("wait-1".to_owned(), "cancelled"), ("wait-1".to_owned(), "allowed")]);
    assert!(!coordinator.decide_as_host("wait-1", true, None, true), "an answered id cannot be answered again");
}

/// ts: a prompt answered from inside its own publication is still withdrawn exactly once
#[test]
fn a_prompt_answered_from_inside_its_own_publication_is_still_withdrawn_exactly_once() {
    let (withdrawn, withdraw) = withdrawn_log();
    let coordinator = reentrant(
        |coordinator, prompt| {
            coordinator.decide(&prompt.approval_id, true, Some("document-one"), None);
            Ok(())
        },
        Some(withdraw),
    );
    let outcome = coordinator.request(with_id(req("s-sync", "c", "write", "x"), "a-sync"), None, doc("document-one"));
    assert_eq!(get(&outcome), Allowed);
    assert_eq!(*withdrawn.lock().unwrap(), vec![("a-sync".to_owned(), "allowed")]);
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: a same-id replacement that settles during its own publication is withdrawn exactly once
#[test]
fn a_same_id_replacement_that_settles_during_its_own_publication_is_withdrawn_exactly_once() {
    for settle_first in [false, true] {
        let (withdrawn, withdraw) = withdrawn_log();
        let replacement: Arc<Mutex<Option<Approval>>> = Arc::default();
        let slot = Arc::clone(&replacement);
        let ask = |coordinator: &ToolApprovalCoordinator, call: &str| {
            coordinator.request(with_id(req("s-same", call, "write", "x"), "same"), None, doc("document-one"))
        };
        let coordinator = reentrant(
            move |coordinator, prompt| {
                if prompt.tool_call_id == "second" {
                    coordinator.decide("same", true, Some("document-one"), None);
                    return Ok(());
                }
                if settle_first {
                    coordinator.decide("same", false, Some("document-one"), None);
                }
                *slot.lock().unwrap() = Some(ask(coordinator, "second"));
                Ok(())
            },
            Some(withdraw),
        );
        let first = ask(&coordinator, "first");
        assert_eq!(get(&first), if settle_first { Denied } else { Cancelled });
        assert_eq!(get(replacement.lock().unwrap().as_ref().unwrap()), Allowed);
        assert_eq!(*withdrawn.lock().unwrap(), vec![("same".to_owned(), "allowed")], "settle_first={settle_first}");
    }
}

/// ts: a same-id replacement that fails to publish leaves the shown original to be withdrawn
#[test]
fn a_same_id_replacement_that_fails_to_publish_leaves_the_shown_original_to_be_withdrawn() {
    let (withdrawn, withdraw) = withdrawn_log();
    let replacement: Arc<Mutex<Option<Approval>>> = Arc::default();
    let slot = Arc::clone(&replacement);
    let ask = |coordinator: &ToolApprovalCoordinator, call: &str| {
        coordinator.request(with_id(req("s-same", call, "write", "x"), "same"), None, doc("document-one"))
    };
    let coordinator = reentrant(
        move |coordinator, prompt| {
            if prompt.tool_call_id == "second" {
                return Err("surface gone".into());
            }
            *slot.lock().unwrap() = Some(ask(coordinator, "second"));
            Ok(())
        },
        Some(withdraw),
    );
    assert_eq!(get(&ask(&coordinator, "first")), Cancelled);
    assert_eq!(get(replacement.lock().unwrap().as_ref().unwrap()), Unavailable);
    assert_eq!(*withdrawn.lock().unwrap(), vec![("same".to_owned(), "cancelled")]);
}

/// ts: a publication that throws after settling its own prompt keeps the outcome and still withdraws
#[test]
fn a_publication_that_throws_after_settling_its_own_prompt_keeps_the_outcome_and_still_withdraws() {
    let (withdrawn, withdraw) = withdrawn_log();
    let coordinator = reentrant(
        |coordinator, prompt| {
            coordinator.decide(&prompt.approval_id, false, Some("document-one"), None);
            Err("channel lost after the answer".into())
        },
        Some(withdraw),
    );
    let outcome = coordinator.request(with_id(req("s-throw", "c", "write", "x"), "a-throw"), None, doc("document-one"));
    assert_eq!(get(&outcome), Denied);
    let ids: Vec<String> = withdrawn.lock().unwrap().iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(ids, vec!["a-throw"]);
}

/// ts: concurrent answers across the owner and a paired host settle once, first answer wins
#[test]
fn concurrent_answers_across_the_owner_and_a_paired_host_settle_once_first_answer_wins() {
    let (withdrawn, withdraw) = withdrawn_log();
    let coordinator = ToolApprovalCoordinator::new(Box::new(|_| Ok(())), Some(withdraw), None, None);
    let pending = coordinator.request(with_id(req("s-race", "c", "write", "x"), "a-race"), None, doc("document-one"));
    assert!(coordinator.decide_as_host("a-race", false, None, true));
    assert!(!coordinator.decide("a-race", true, Some("document-one"), None));
    assert!(!coordinator.decide_as_host("a-race", true, None, true));
    assert_eq!(get(&pending), Denied);
    let outcomes: Vec<&str> = withdrawn.lock().unwrap().iter().map(|(_, o)| *o).collect();
    assert_eq!(outcomes, vec!["denied"]);
}

/// ts: an answer after abort or cancellation cannot settle the prompt as allowed
#[test]
fn an_answer_after_abort_or_cancellation_cannot_settle_the_prompt_as_allowed() {
    let coordinator = ToolApprovalCoordinator::new(Box::new(|_| Ok(())), None, None, None);
    let signal = AbortSignal::new();
    let aborted =
        coordinator.request(with_id(req("s-a", "c", "write", "x"), "a-a"), Some(signal.clone()), doc("document-one"));
    signal.abort();
    assert!(!coordinator.decide("a-a", true, Some("document-one"), None));
    assert_eq!(get(&aborted), Cancelled);
    let cancelled = coordinator.request(with_id(req("s-b", "c", "write", "x"), "a-b"), None, doc("document-one"));
    coordinator.cancel_stream("s-b");
    assert!(!coordinator.decide_as_host("a-b", true, None, true));
    assert_eq!(get(&cancelled), Cancelled);
}

/// ts: a scope granted with an answer does not survive the stream's cancellation
#[test]
fn a_scope_granted_with_an_answer_does_not_survive_the_streams_cancellation() {
    let coordinator = ToolApprovalCoordinator::new(Box::new(|_| Ok(())), None, None, None);
    let mut request = with_id(req("s-scope", "c-scope", "write", "x"), "a-scope");
    request.scopes = Some(vec![ToolApprovalScope::Once, ToolApprovalScope::Always]);
    let pending = coordinator.request(request, None, doc("document-one"));
    assert!(coordinator.decide("a-scope", true, Some("document-one"), scope("always")));
    assert_eq!(get(&pending), Allowed);
    coordinator.cancel_stream("s-scope");
    assert_eq!(coordinator.take_decision_payload("s-scope", "c-scope"), None);
}

fn effect(tool: &str, args: Value) -> Option<String> {
    tool_call_approval_effect(tool, Some(&args), None)
}

/// ts: identical parallel calls in one run share one card, and its answer reaches every call
#[test]
fn identical_parallel_calls_in_one_run_share_one_card_and_its_answer_reaches_every_call() {
    use ToolApprovalScope::{Always, Chat, Once};
    let (approvals, prompts) = recording();
    let card = |call: &str| ApprovalRequest {
        scopes: Some(vec![Once, Chat, Always]),
        effect: effect("run_command", json!({ "command": "npm test" })),
        ..req("run", call, "run_command", "Run command: npm test")
    };
    let first = approvals.request(card("call-1"), None, doc("doc"));
    let second = approvals.request(card("call-2"), None, doc("doc"));
    let other = approvals.request(
        ApprovalRequest {
            summary: "Run command: npm run lint".into(),
            effect: effect("run_command", json!({ "command": "npm run lint" })),
            ..card("call-3")
        },
        None,
        doc("doc"),
    );
    let calls: Vec<String> = prompts.lock().unwrap().iter().map(|p| p.tool_call_id.clone()).collect();
    assert_eq!(calls, vec!["call-1", "call-3"], "the identical call joins the first card");
    assert!(
        prompts.lock().unwrap().iter().all(|p| p.to_value().get("effect").is_none()),
        "the effect key never reaches the card"
    );
    assert!(approvals.decide(&id_at(&prompts, 0), true, Some("doc"), scope("chat")));
    assert_eq!((get(&first), get(&second)), (Allowed, Allowed));
    let chat = Some(DecisionPayload { scope: Some(Chat), ..Default::default() });
    assert_eq!(approvals.take_decision_payload("run", "call-1"), chat);
    assert_eq!(
        approvals.take_decision_payload("run", "call-2"),
        chat,
        "the shared answer's scope applies to both calls"
    );
    approvals.decide(&id_at(&prompts, 1), true, Some("doc"), None);
    assert_eq!(get(&other), Allowed);
}

/// ts: a denied action is not asked again in the same run
#[test]
fn a_denied_action_is_not_asked_again_in_the_same_run() {
    let (approvals, prompts) = recording();
    let card = |call: &str| ApprovalRequest {
        effect: effect("write_file", json!({ "path": "notes.md", "content": "hi" })),
        ..req("run", call, "write_file", "Create or replace file: notes.md")
    };
    let first = approvals.request(card("call-1"), None, None);
    approvals.decide(&id_at(&prompts, 0), false, None, None);
    assert_eq!(get(&first), Denied);
    assert_eq!(get(&approvals.request(card("call-2"), None, None)), Denied);
    assert_eq!(count(&prompts), 1, "no second card for the same action");
    let different = approvals.request(
        ApprovalRequest {
            summary: "Create or replace file: todo.md".into(),
            effect: effect("write_file", json!({ "path": "todo.md", "content": "hi" })),
            ..card("call-3")
        },
        None,
        None,
    );
    assert_eq!(count(&prompts), 2, "a different action still asks");
    approvals.decide(&id_at(&prompts, 1), true, None, None);
    assert_eq!(get(&different), Allowed);
    let next_run = approvals.request(ApprovalRequest { stream_id: "next-run".into(), ..card("call-4") }, None, None);
    assert_eq!(count(&prompts), 3, "the next run asks again");
    approvals.decide(&id_at(&prompts, 2), true, None, None);
    assert_eq!(get(&next_run), Allowed);
    approvals.release_stream("run");
    let after_release = approvals.request(card("call-5"), None, None);
    assert_eq!(count(&prompts), 4, "a released run's stream id starts fresh");
    approvals.decide(&id_at(&prompts, 3), false, None, None);
    assert_eq!(get(&after_release), Denied);
}

/// ts: a shared card withdrawn for its own call alone asks again for the calls still waiting
#[test]
fn a_shared_card_withdrawn_for_its_own_call_alone_asks_again_for_the_calls_still_waiting() {
    let (approvals, prompts) = recording();
    let card = |call: &str, summary: &str, command: &str| ApprovalRequest {
        effect: effect("run_command", json!({ "command": command })),
        ..req("run", call, "run_command", summary)
    };
    let leader_stop = AbortSignal::new();
    let leader = approvals.request(card("call-1", "Run command: make", "make"), Some(leader_stop.clone()), None);
    let follower = approvals.request(card("call-2", "Run command: make", "make"), None, None);
    assert_eq!(count(&prompts), 1);
    leader_stop.abort();
    assert_eq!(get(&leader), Cancelled);
    let calls: Vec<String> = prompts.lock().unwrap().iter().map(|p| p.tool_call_id.clone()).collect();
    assert_eq!(calls, vec!["call-1", "call-2"], "the waiting call gets its own card");
    approvals.decide(&id_at(&prompts, 1), true, None, None);
    assert_eq!(get(&follower), Allowed);

    let follower_stop = AbortSignal::new();
    let shared = approvals.request(card("call-3", "Run command: make test", "make test"), None, None);
    let leaving =
        approvals.request(card("call-4", "Run command: make test", "make test"), Some(follower_stop.clone()), None);
    follower_stop.abort();
    assert_eq!(get(&leaving), Cancelled, "a waiting call can stop on its own");
    approvals.decide(&id_at(&prompts, 2), true, None, None);
    assert_eq!(get(&shared), Allowed);
}

/// ts: calls whose card reads the same but whose arguments differ each get their own card and answer
#[test]
fn calls_whose_card_reads_the_same_but_whose_arguments_differ_each_get_their_own_card_and_answer() {
    let (approvals, prompts) = recording();
    let summary = "Run JavaScript on this page\nhttps://example.com/";
    let card = |call: &str, script: &str, tab: &str| ApprovalRequest {
        effect: tool_call_approval_effect(
            "browser_evaluate",
            Some(&json!({ "script": script })),
            Some(&json!({ "tabId": tab })),
        ),
        ..req("run", call, "browser_evaluate", summary)
    };
    let read = approvals.request(card("call-1", "document.title", "tab-1"), None, None);
    let wipe = approvals.request(card("call-2", "localStorage.clear()", "tab-1"), None, None);
    assert_eq!(count(&prompts), 2, "one Allow cannot approve a different script");
    approvals.decide(&id_at(&prompts, 1), false, None, None);
    assert_eq!(get(&wipe), Denied);
    approvals.decide(&id_at(&prompts, 0), true, None, None);
    assert_eq!(get(&read), Allowed, "denying one script does not deny the other");
    let again = approvals.request(card("call-3", "document.title", "tab-1"), None, None);
    assert_eq!(count(&prompts), 3, "an allowed action is asked again: only a deny is remembered");
    approvals.decide(&id_at(&prompts, 2), true, None, None);
    assert_eq!(get(&again), Allowed);
    let other_tab = approvals.request(card("call-4", "localStorage.clear()", "tab-2"), None, None);
    assert_eq!(count(&prompts), 4, "the denied script on another tab is a different action");
    approvals.decide(&id_at(&prompts, 3), true, None, None);
    assert_eq!(get(&other_tab), Allowed);
}

/// ts: a call its caller cannot name exactly is never shared or remembered
#[test]
fn a_call_its_caller_cannot_name_exactly_is_never_shared_or_remembered() {
    let (approvals, prompts) = recording();
    let card = |call: &str| req("run", call, "mail__send_email", "mail__send_email");
    let first = approvals.request(card("call-1"), None, None);
    let second = approvals.request(card("call-2"), None, None);
    assert_eq!(count(&prompts), 2);
    approvals.decide(&id_at(&prompts, 0), false, None, None);
    approvals.decide(&id_at(&prompts, 1), true, None, None);
    assert_eq!((get(&first), get(&second)), (Denied, Allowed));
    let third = approvals.request(card("call-3"), None, None);
    assert_eq!(count(&prompts), 3, "a deny without an exact action is not carried to the next call");
    approvals.decide(&id_at(&prompts, 2), true, None, None);
    assert_eq!(get(&third), Allowed);
}

/// ts: an action's effect ignores key order and is absent for values that are not JSON
#[test]
fn an_actions_effect_ignores_key_order_and_is_absent_for_values_that_are_not_json() {
    assert_eq!(
        effect("edit_file", json!({ "path": "a.ts", "edits": [{ "old": "x", "new": "y" }] })),
        effect("edit_file", json!({ "edits": [{ "new": "y", "old": "x" }], "path": "a.ts" })),
    );
    assert_ne!(effect("edit_file", json!({ "path": "a.ts" })), effect("write_file", json!({ "path": "a.ts" })));
    // A BigInt in TS; a non-finite number is the value JSON cannot hold here.
    let mut object = aiden_json::Object::new();
    object.insert("n", Value::Number(f64::INFINITY));
    assert_eq!(tool_call_approval_effect("x", Some(&Value::Object(object)), None), None);
}

/// ts: cards a caller names (Bot waits) are never shared or skipped after a deny
#[test]
fn cards_a_caller_names_bot_waits_are_never_shared_or_skipped_after_a_deny() {
    let (approvals, prompts) = recording();
    let card = |id: &str| with_id(req("bot:b1", id, "send_email", "Send email"), id);
    let first = approvals.request(card("w1"), None, None);
    let second = approvals.request(card("w2"), None, None);
    assert_eq!(count(&prompts), 2);
    approvals.decide_as_host("w1", false, None, true);
    approvals.decide_as_host("w2", false, None, true);
    assert_eq!((get(&first), get(&second)), (Denied, Denied));
    let third = approvals.request(card("w3"), None, None);
    assert_eq!(count(&prompts), 3);
    approvals.decide_as_host("w3", true, None, true);
    assert_eq!(get(&third), Allowed);
}

/// ts: re-asking an id from inside its publication leaves the replacement pending and answerable
#[tokio::test]
async fn re_asking_an_id_from_inside_its_publication_leaves_the_replacement_pending_and_answerable() {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::OnceLock;

    use aiden_bot_runtime::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision};
    use aiden_bot_runtime::bot_approvals::{
        BotApprovalRequest, BotApprovals, BotApprovalsOptions, create_bot_approvals,
    };
    use aiden_bot_runtime::error::{BotResult, BotSignal};

    type PendingDecision = Pin<Box<dyn Future<Output = BotResult<BotApprovalDecision>> + Send>>;

    let withdrawn: Arc<Mutex<Vec<(String, &'static str)>>> = Arc::new(Mutex::new(Vec::new()));
    let replacement: Arc<Mutex<Option<PendingDecision>>> = Arc::new(Mutex::new(None));
    let bridge_cell: Arc<OnceLock<BotApprovals>> = Arc::new(OnceLock::new());

    let make_req = |tool_call_id: &str| BotApprovalRequest {
        bot_id: "b".to_owned(),
        wait_id: "same".to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "write".to_owned(),
        summary: "x".to_owned(),
        authorization_fingerprint: tool_call_id.to_owned(),
        signal: Some(BotSignal::new()),
        always: None,
        auto_would_judge: false,
        allow_list: None,
        owner: None,
        arguments_hash: None,
        run_hash: None,
        reading: None,
        assert_current: None,
        prepare_allow_list_release: None,
    };

    let bridge_for_publish = Arc::clone(&bridge_cell);
    let replacement_for_publish = Arc::clone(&replacement);
    let withdrawn_for_cb = Arc::clone(&withdrawn);
    let approvals = create_bot_approvals(
        BotApprovalsOptions::new(move |prompt| {
            if prompt.tool_call_id == "first" {
                let bridge = bridge_for_publish.get().expect("bridge initialized");
                let fut = Box::pin(bridge.request(make_req("second")));
                *replacement_for_publish.lock().unwrap() = Some(fut);
            }
            Ok(())
        })
        .with_withdraw(move |prompt, outcome| {
            withdrawn_for_cb.lock().unwrap().push((prompt.tool_call_id.clone(), outcome.as_str()));
        }),
    );
    assert!(bridge_cell.set(approvals.clone()).is_ok());

    let first_err = approvals.request(make_req("first")).await.unwrap_err();
    assert!(
        first_err.message().to_lowercase().contains("replaced"),
        "expected replaced error, got: {}",
        first_err.message()
    );
    let pending_ids: Vec<String> = approvals.pending(Some("b")).into_iter().map(|p| p.tool_call_id).collect();
    assert_eq!(pending_ids, vec!["second"]);
    assert!(withdrawn.lock().unwrap().is_empty());

    assert!(approvals.decide("same", "allow", None, None));
    let replacement_fut = replacement.lock().unwrap().take().expect("replacement request started");
    let decision = replacement_fut.await.unwrap();
    assert_eq!(decision.answer, BotApprovalAnswer::Allow);
    assert!(approvals.pending(Some("b")).is_empty());
    assert_eq!(*withdrawn.lock().unwrap(), vec![("second".to_owned(), "allowed")]);
}
