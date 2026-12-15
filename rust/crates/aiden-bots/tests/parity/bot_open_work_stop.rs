//! port-of: main/services/bot-open-work/stop.test.ts

use aiden_bots::open_work::stop::{
    BotLinkedWorkInspection, BotLinkedWorkStopOptions, BotLinkedWorkStopOutcome, HarnessSubmissionStatus,
    LinkedWorkHarness, inspect_linked_bot_work, read_linked_bot_work_evidence, stop_linked_bot_work,
};

/// ts: stopping linked A preserves B and person followups without a conversation abort
#[test]
fn stopping_linked_a_preserves_b_and_person_followups_without_a_conversation_abort() {
    let harness = LinkedWorkHarness::new(vec!["B answer".into(), "person answer".into()]);
    let a = harness.submit_input(1, "A", "person-A", None, true);
    let b = harness.submit_input(1, "B", "person-B", Some("followUp"), false);
    let person = harness.submit_input(1, "person", "person-C", Some("followUp"), false);

    assert!(matches!(inspect_linked_bot_work(&harness, 1, &a.to_string()), BotLinkedWorkInspection::Running { .. }));
    let allow = || true;
    assert_eq!(
        stop_linked_bot_work(
            &harness,
            1,
            &a.to_string(),
            BotLinkedWorkStopOptions { intent_id: Some("stable-stop"), may_continue: Some(&allow) },
        ),
        BotLinkedWorkStopOutcome::Stopped
    );
    assert_eq!(harness.submission_status(a), Some(HarnessSubmissionStatus::Unanswered));
    assert_eq!(harness.submission_status(b), Some(HarnessSubmissionStatus::Done));
    assert_eq!(harness.submission_status(person), Some(HarnessSubmissionStatus::Done));
    assert_eq!(harness.model_calls(), 3);
    assert_eq!(read_linked_bot_work_evidence(&harness, 1, &b.to_string(), "result").unwrap().text, "B answer");
    assert_eq!(
        read_linked_bot_work_evidence(&harness, 1, &person.to_string(), "result").unwrap().text,
        "person answer"
    );

    // Replayed Stop never creates another queued model turn.
    assert_eq!(
        stop_linked_bot_work(
            &harness,
            1,
            &a.to_string(),
            BotLinkedWorkStopOptions { intent_id: Some("stable-stop"), may_continue: Some(&allow) },
        ),
        BotLinkedWorkStopOutcome::Stopped
    );
    assert_eq!(harness.model_calls(), 3);
}

/// ts: withdrawing linked queued B leaves running A and another queued input untouched
#[test]
fn withdrawing_linked_queued_b_leaves_running_a_and_another_queued_input_untouched() {
    let harness = LinkedWorkHarness::new(vec!["A done".into(), "C done".into()]);
    let a = harness.submit_input(1, "A", "req-A", None, true);
    let b = harness.submit_input(1, "B", "req-B", Some("followUp"), false);
    let c = harness.submit_input(1, "C", "req-C", Some("followUp"), false);

    assert_eq!(
        stop_linked_bot_work(
            &harness,
            1,
            &b.to_string(),
            BotLinkedWorkStopOptions { intent_id: None, may_continue: None }
        ),
        BotLinkedWorkStopOutcome::Stopped
    );
    assert_eq!(harness.submission_status(a), Some(HarnessSubmissionStatus::Placed));
    assert_eq!(harness.submission_status(c), Some(HarnessSubmissionStatus::Queued));
    harness.complete_active_run(1);
    assert_eq!(harness.submission_status(a), Some(HarnessSubmissionStatus::Done));
    assert_eq!(harness.submission_status(c), Some(HarnessSubmissionStatus::Done));
    assert_eq!(harness.model_calls(), 2);
}

/// ts: a mixed active run refuses per-input Stop rather than silently stopping its other input
#[test]
fn a_mixed_active_run_refuses_per_input_stop_rather_than_silently_stopping_its_other_input() {
    let harness = LinkedWorkHarness::new(vec!["both done".into()]);
    let a = harness.submit_input(1, "A", "req-A", None, true);
    let steer = harness.submit_input(1, "steer", "req-steer", Some("steer"), false);

    assert_eq!(
        stop_linked_bot_work(
            &harness,
            1,
            &a.to_string(),
            BotLinkedWorkStopOptions { intent_id: None, may_continue: None }
        ),
        BotLinkedWorkStopOutcome::MixedInputs
    );
    assert_eq!(harness.submission_status(a), Some(HarnessSubmissionStatus::Placed));
    assert_eq!(harness.submission_status(steer), Some(HarnessSubmissionStatus::Placed));
    harness.complete_active_run(1);
    assert_eq!(harness.submission_status(a), Some(HarnessSubmissionStatus::Done));
}

/// ts: source and result evidence uses original owned entries after the visible context was reset
#[test]
fn source_and_result_evidence_uses_original_owned_entries_after_the_visible_context_was_reset() {
    let harness = LinkedWorkHarness::new(vec!["the actual result".into()]);
    let source = harness.submit_input(1, "original explicit request", "req-1", None, false);
    harness.write_context_reset("new context");

    let input = read_linked_bot_work_evidence(&harness, 1, &source.to_string(), "source").unwrap();
    let result = read_linked_bot_work_evidence(&harness, 1, &source.to_string(), "result").unwrap();
    assert_eq!(input.text, "original explicit request");
    assert_eq!(result.text, "the actual result");
    assert_ne!(result.entry_id, input.entry_id);
    assert_eq!(read_linked_bot_work_evidence(&harness, 2, &source.to_string(), "source"), None);
}

/// ts: Stop on a reopened paused harness does not resume unrelated compaction or its preserved queue
#[test]
fn stop_on_a_reopened_paused_harness_does_not_resume_unrelated_compaction_or_its_preserved_queue() {
    let harness = LinkedWorkHarness::new(vec!["must not run".into()]);
    let a = harness.submit_input(1, "A", "req-A", None, true);
    let active = inspect_linked_bot_work(&harness, 1, &a.to_string());
    let task_id = match active {
        BotLinkedWorkInspection::Running { task_id, .. } => task_id.parse::<u64>().unwrap(),
        other => panic!("expected running, got {other:?}"),
    };
    let b = harness.submit_input(1, "B", "req-B", Some("followUp"), false);
    let compaction = harness.add_pending_compaction();

    // Simulate reopen in paused scheduling state.
    harness.pause();
    let calls_before = harness.model_calls();
    assert_eq!(harness.scheduling(), "paused");

    let deny = || false;
    assert_eq!(
        stop_linked_bot_work(
            &harness,
            1,
            &a.to_string(),
            BotLinkedWorkStopOptions { intent_id: Some("paused-stop"), may_continue: Some(&deny) },
        ),
        BotLinkedWorkStopOutcome::Uncertain
    );
    assert_eq!(harness.scheduling(), "paused");
    let untouched = harness.get_task(compaction).unwrap();
    assert_eq!(untouched.status, "pending");
    assert!(!untouched.abort_requested);
    let marked = harness.get_task(task_id).unwrap();
    assert!(marked.abort_requested);
    assert_ne!(marked.status, "terminal");
    assert_eq!(harness.submission_status(b), Some(HarnessSubmissionStatus::Queued));
    assert_eq!(harness.model_calls(), calls_before);

    let allow = || true;
    assert_eq!(
        stop_linked_bot_work(
            &harness,
            1,
            &a.to_string(),
            BotLinkedWorkStopOptions { intent_id: Some("paused-stop"), may_continue: Some(&allow) },
        ),
        BotLinkedWorkStopOutcome::Uncertain
    );
    assert_eq!(harness.scheduling(), "paused");
    assert_eq!(harness.model_calls(), calls_before);
}

/// ts: continued queued requests still pass the Bot spending gate before any provider effect
#[test]
fn continued_queued_requests_still_pass_the_bot_spending_gate_before_any_provider_effect() {
    let harness = LinkedWorkHarness::new(vec!["must be blocked".into()]);
    let a = harness.submit_input(1, "A", "person-A", None, true);
    let b = harness.submit_input(1, "B", "person-B", Some("followUp"), false);
    harness.set_spending_refusal(Some("Bot budget exhausted".into()));

    let allow = || true;
    assert_eq!(
        stop_linked_bot_work(
            &harness,
            1,
            &a.to_string(),
            BotLinkedWorkStopOptions { intent_id: Some("budget-stop"), may_continue: Some(&allow) },
        ),
        BotLinkedWorkStopOutcome::Stopped
    );
    assert_eq!(harness.submission_status(b), Some(HarnessSubmissionStatus::Unanswered));
    assert_eq!(harness.model_calls(), 1);
}
