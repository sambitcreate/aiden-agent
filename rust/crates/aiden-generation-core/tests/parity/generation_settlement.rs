//! port-of: main/services/generation-settlement.test.ts

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use aiden_generation_core::contracts::GenerationOwnerKind;
use aiden_generation_core::settlement::{
    EmptyCancelledReply, FinishedTimeline, GenerationOwnershipEntry, GenerationOwnershipPorts,
    GenerationRuntimeOutcome, GenerationTerminalDecision, GenerationTerminalInput, Step, StepError, StepResult,
    VisibleAssistantOutput, decide_generation_terminal, run_admitted_generation, run_every_step,
    settle_generation_ownership,
};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{Value, json};
use aiden_protocol::GenerationCancellationOrigin;

use crate::support::block_on;

type Held = Arc<Mutex<BTreeSet<&'static str>>>;
type Owners = Mutex<HashMap<String, GenerationOwnershipEntry>>;

fn release(held: &Held, name: &'static str) -> StepResult {
    held.lock().unwrap().remove(name);
    Ok(())
}

fn fail(message: &str) -> StepResult {
    Err(message.into())
}

type PortFn = Box<dyn Fn() -> StepResult>;

struct Ports {
    forget: PortFn,
    approvals: PortFn,
    questions: PortFn,
    broadcast: PortFn,
}

impl GenerationOwnershipPorts for Ports {
    fn forget_approved_artifacts(&self) -> StepResult {
        (self.forget)()
    }
    fn release_approvals(&self) -> StepResult {
        (self.approvals)()
    }
    fn release_questionnaires(&self) -> StepResult {
        (self.questions)()
    }
    fn broadcast_settled(&self) -> StepResult {
        (self.broadcast)()
    }
}

struct Harness {
    held: Held,
    owners: Arc<Owners>,
    broadcasts: Arc<Mutex<Vec<&'static str>>>,
    entry: GenerationOwnershipEntry,
}

#[derive(Default)]
struct Overrides {
    approvals: Option<PortFn>,
    broadcast: Option<PortFn>,
}

impl Harness {
    fn new() -> Self {
        let held: Held = Arc::new(Mutex::new(
            ["skill", "bot", "artifacts", "owner-listener", "approvals", "questions"].into_iter().collect(),
        ));
        let (skill, bot, listener) = (held.clone(), held.clone(), held.clone());
        let entry = GenerationOwnershipEntry::new(
            None,
            Box::new(move || release(&skill, "skill")),
            Box::new(move || release(&bot, "bot")),
            Box::new(move || release(&listener, "owner-listener")),
        );
        let owners: Arc<Owners> = Arc::default();
        owners.lock().unwrap().insert("stream-1".into(), entry.clone());
        Self { held, owners, broadcasts: Arc::default(), entry }
    }

    fn settle_with(&self, overrides: Overrides) -> Result<bool, StepError> {
        let (artifacts, approvals, questions) = (self.held.clone(), self.held.clone(), self.held.clone());
        let broadcasts = self.broadcasts.clone();
        let ports = Ports {
            forget: Box::new(move || release(&artifacts, "artifacts")),
            approvals: overrides.approvals.unwrap_or_else(|| Box::new(move || release(&approvals, "approvals"))),
            questions: Box::new(move || release(&questions, "questions")),
            broadcast: overrides.broadcast.unwrap_or_else(|| {
                Box::new(move || {
                    broadcasts.lock().unwrap().push("settled");
                    Ok(())
                })
            }),
        };
        settle_generation_ownership("stream-1", &self.entry, &self.owners, &ports)
    }

    fn settle(&self) -> Result<bool, StepError> {
        self.settle_with(Overrides::default())
    }
}

/// ts: settling releases everything the run held and announces it once
#[test]
fn settling_releases_everything_the_run_held_and_announces_it_once() {
    let h = Harness::new();
    assert!(h.settle().unwrap());
    assert!(!h.settle().unwrap());
    assert!(h.held.lock().unwrap().is_empty());
    assert_eq!(h.owners.lock().unwrap().len(), 0);
    assert_eq!(*h.broadcasts.lock().unwrap(), vec!["settled"]);
}

/// ts: the chat stops being busy before anyone is told it settled
#[test]
fn the_chat_stops_being_busy_before_anyone_is_told_it_settled() {
    let h = Harness::new();
    let busy_at_broadcast: Arc<Mutex<Option<bool>>> = Arc::default();
    let (seen, owners) = (busy_at_broadcast.clone(), h.owners.clone());
    h.settle_with(Overrides {
        broadcast: Some(Box::new(move || {
            *seen.lock().unwrap() = Some(owners.lock().unwrap().contains_key("stream-1"));
            Ok(())
        })),
        ..Overrides::default()
    })
    .unwrap();
    assert_eq!(*busy_at_broadcast.lock().unwrap(), Some(false));
}

/// ts: a failing step leaves nothing held and still surfaces the first failure
#[test]
fn a_failing_step_leaves_nothing_held_and_still_surfaces_the_first_failure() {
    let h = Harness::new();
    h.entry.set_release_skill_reservation(Box::new(|| fail("skill release failed")));
    let error = h
        .settle_with(Overrides { approvals: Some(Box::new(|| fail("approvals failed"))), ..Overrides::default() })
        .unwrap_err();
    assert!(error.to_string().contains("skill release failed"));
    assert_eq!(h.held.lock().unwrap().iter().copied().collect::<Vec<_>>(), vec!["approvals", "skill"]);
    assert_eq!(h.owners.lock().unwrap().len(), 0, "A failed step cannot keep the chat busy");
    assert_eq!(*h.broadcasts.lock().unwrap(), vec!["settled"]);
}

/// ts: a late settle from the old run cannot end its replacement on the same stream
#[test]
fn a_late_settle_from_the_old_run_cannot_end_its_replacement_on_the_same_stream() {
    for settled_before_replacement in [true, false] {
        let h = Harness::new();
        if settled_before_replacement {
            h.settle().unwrap();
        }
        let replacement =
            GenerationOwnershipEntry::new(None, Box::new(|| Ok(())), Box::new(|| Ok(())), Box::new(|| Ok(())));
        h.owners.lock().unwrap().insert("stream-1".into(), replacement.clone());
        h.settle().unwrap();
        assert_eq!(h.owners.lock().unwrap().get("stream-1"), Some(&replacement));
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RunError(&'static str);

/// ts: a throw after admission ends the run instead of leaving the chat busy
#[test]
fn a_throw_after_admission_ends_the_run_instead_of_leaving_the_chat_busy() {
    let h = Harness::new();
    let mut reported: Vec<StepError> = Vec::new();
    let result: Result<(), RunError> = block_on(run_admitted_generation(
        || async { Err(RunError("the accepted callback failed")) },
        || async {
            h.settle()?;
            Ok::<(), StepError>(())
        },
        |error| reported.push(error),
    ));
    assert_eq!(result, Err(RunError("the accepted callback failed")));
    assert_eq!(h.owners.lock().unwrap().len(), 0);
    assert!(reported.is_empty());
}

/// ts: a run that settled itself before failing is not settled twice
#[test]
fn a_run_that_settled_itself_before_failing_is_not_settled_twice() {
    let h = Harness::new();
    let result: Result<(), RunError> = block_on(run_admitted_generation(
        || async {
            h.settle().unwrap();
            Err(RunError("initialization failed"))
        },
        || async {
            h.settle()?;
            Ok::<(), StepError>(())
        },
        |_error| panic!("Nothing failed while settling"),
    ));
    assert_eq!(result, Err(RunError("initialization failed")));
    assert_eq!(*h.broadcasts.lock().unwrap(), vec!["settled"]);
}

/// ts: a failure while settling is reported and never replaces the run's error
#[test]
fn a_failure_while_settling_is_reported_and_never_replaces_the_run_s_error() {
    let mut reported: Vec<String> = Vec::new();
    let result: Result<(), RunError> = block_on(run_admitted_generation(
        || async { Err(RunError("original")) },
        || async { Err::<(), _>("settling failed") },
        |error| reported.push(error.to_owned()),
    ));
    assert_eq!(result, Err(RunError("original")));
    assert!(reported[0].contains("settling failed"));
}

/// ts: a run that starts normally is left to its completion task
#[test]
fn a_run_that_starts_normally_is_left_to_its_completion_task() {
    let result: Result<bool, RunError> = block_on(run_admitted_generation(
        || async { Ok(true) },
        || async { panic!("A started run has an owner") },
        |_: ()| {},
    ));
    assert_eq!(result, Ok(true));
}

/// ts: every teardown step runs and the first failure surfaces after them
#[test]
fn every_teardown_step_runs_and_the_first_failure_surfaces_after_them() {
    let ran = Mutex::new(Vec::new());
    let push = |name: &'static str| ran.lock().unwrap().push(name);
    let steps: Vec<Step<'_>> = vec![
        Box::new(|| {
            push("a");
            Ok(())
        }),
        Box::new(|| {
            push("b");
            fail("first")
        }),
        Box::new(|| {
            push("c");
            fail("second")
        }),
        Box::new(|| {
            push("d");
            Ok(())
        }),
    ];
    let error = run_every_step(steps).unwrap_err();
    assert!(error.to_string().contains("first"));
    assert_eq!(*ran.lock().unwrap(), vec!["a", "b", "c", "d"]);
}

fn clean() -> GenerationTerminalInput {
    GenerationTerminalInput {
        runtime: GenerationRuntimeOutcome::Completed,
        emergency_error: None,
        spending_refusal: None,
        was_cancelled: false,
    }
}

fn provider_failed(reason: Option<&str>) -> GenerationRuntimeOutcome {
    GenerationRuntimeOutcome::ProviderFailed { reason: reason.map(str::to_owned) }
}

fn failed_message(decision: &GenerationTerminalDecision) -> &str {
    match decision {
        GenerationTerminalDecision::Failed { message, .. } => message,
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// ts: a completed or stopped reply finishes with the matching timeline
#[test]
fn a_completed_or_stopped_reply_finishes_with_the_matching_timeline() {
    assert_eq!(
        decide_generation_terminal(&clean(), || true),
        GenerationTerminalDecision::Finished { timeline: FinishedTimeline::Completed }
    );
    let stopped =
        GenerationTerminalInput { runtime: GenerationRuntimeOutcome::AppCancelled, was_cancelled: true, ..clean() };
    assert_eq!(
        decide_generation_terminal(&stopped, || false),
        GenerationTerminalDecision::Finished { timeline: FinishedTimeline::Cancelled },
        "A Stop before any output is not an empty response"
    );
}

/// ts: a failure is reported even if visible output cannot be read
#[test]
fn a_failure_is_reported_even_if_visible_output_cannot_be_read() {
    let input = GenerationTerminalInput { runtime: provider_failed(Some("output-limit")), ..clean() };
    let decision = decide_generation_terminal(&input, || panic!("visible output unavailable"));
    assert_eq!(failed_message(&decision), "The model reached its output limit.");
}

/// ts: an empty reply is its own failure only when nobody stopped it
#[test]
fn an_empty_reply_is_its_own_failure_only_when_nobody_stopped_it() {
    assert_eq!(decide_generation_terminal(&clean(), || false), GenerationTerminalDecision::Empty);
}

/// ts: provider failures name their reason, and unknown reasons stay generic
#[test]
fn provider_failures_name_their_reason_and_unknown_reasons_stay_generic() {
    let message = |reason: Option<&str>| {
        let decision = decide_generation_terminal(
            &GenerationTerminalInput { runtime: provider_failed(reason), ..clean() },
            || true,
        );
        failed_message(&decision).to_owned()
    };
    assert!(message(Some("output-limit")).contains("output limit"));
    assert!(message(Some("context-overflow")).contains("context was too large"));
    assert!(message(Some("compaction-failed")).contains("could not be compacted"));
    assert!(message(Some("interrupted")).contains("interrupted"));
    assert!(message(Some("anything-else")).contains("could not complete this response"));
    assert!(message(None).contains("could not complete this response"));
}

/// ts: a failure beats a Stop that arrived during it
#[test]
fn a_failure_beats_a_stop_that_arrived_during_it() {
    let input =
        GenerationTerminalInput { runtime: GenerationRuntimeOutcome::HostFailed, was_cancelled: true, ..clean() };
    assert!(matches!(decide_generation_terminal(&input, || true), GenerationTerminalDecision::Failed { .. }));
}

/// ts: the emergency error outranks a spending refusal, which outranks the provider's reason
#[test]
fn the_emergency_error_outranks_a_spending_refusal_which_outranks_the_provider_s_reason() {
    let provider_failed = GenerationTerminalInput {
        runtime: provider_failed(Some("output-limit")),
        spending_refusal: Some("Spending limit reached.".into()),
        ..clean()
    };
    assert_eq!(
        decide_generation_terminal(&provider_failed, || true),
        GenerationTerminalDecision::Failed {
            message: "Spending limit reached.".into(),
            attach_provider_failure: false
        }
    );
    let emergency = GenerationTerminalInput { emergency_error: Some("Too large.".into()), ..provider_failed };
    assert_eq!(failed_message(&decide_generation_terminal(&emergency, || true)), "Too large.");
}

/// ts: a stale spending refusal does not fail a reply the provider completed
#[test]
fn a_stale_spending_refusal_does_not_fail_a_reply_the_provider_completed() {
    let input = GenerationTerminalInput { spending_refusal: Some("Spending limit reached.".into()), ..clean() };
    assert_eq!(
        decide_generation_terminal(&input, || true),
        GenerationTerminalDecision::Finished { timeline: FinishedTimeline::Completed }
    );
}

/// rust-only: #1161: thinking-only reasoning streams do not count as visible output and allow opted-in early-stop take-back
#[test]
fn a_thinking_only_reply_is_not_visible_and_lets_an_opted_in_early_stop_take_the_prompt_back() {
    let stopped = |record: &dyn Fn(&mut GenerationTimelineProjector)| {
        let mut projector = GenerationTimelineProjector::new("stream", Box::new(|_| {}), Box::new(|| 1.0));
        projector.thinking_started();
        record(&mut projector);
        projector.finish("cancelled", Some("user_stop"))
    };
    let steps = |timeline: &Value| timeline.get("steps").and_then(Value::as_array).cloned().unwrap();

    let thinking_only = steps(&stopped(&|_| {}));
    assert_eq!(thinking_only.len(), 1);
    assert_eq!(thinking_only[0].get("kind").and_then(Value::as_str), Some("thinking"));
    let thinking = VisibleAssistantOutput { content: "   ", timeline_steps: &thinking_only, ..Default::default() };
    assert!(!thinking.is_visible());

    // Any tool step, visible text, image, artifact, subagent or failure is visible.
    let with_tool = steps(&stopped(&|p| p.tool_started("call-1", "read_file", Some(&json!({ "path": "README.md" })))));
    let nothing = VisibleAssistantOutput::default();
    for visible in [
        VisibleAssistantOutput { timeline_steps: &with_tool, ..nothing },
        VisibleAssistantOutput { content: "Hello", ..thinking },
        VisibleAssistantOutput { has_subagents: true, ..nothing },
        VisibleAssistantOutput { has_provider_failure: true, ..nothing },
        VisibleAssistantOutput { attachment_count: 1, ..nothing },
        VisibleAssistantOutput { html_artifact_count: 1, ..nothing },
        VisibleAssistantOutput { ui_visual_count: 1, ..nothing },
        VisibleAssistantOutput { app_panel_count: 1, ..nothing },
    ] {
        assert!(visible.is_visible(), "{visible:?}");
    }

    let eligible = EmptyCancelledReply {
        has_visible_output: thinking.is_visible(),
        timeline_status: "cancelled",
        cancellation_origin: Some(GenerationCancellationOrigin::UserStop),
        take_back_on_empty: true,
        mid_flight_input_committed: false,
        undelivered_guidance_count: 0,
        owed_committed_count: 0,
        owner_kind: GenerationOwnerKind::Renderer,
        owner_gone: false,
    };
    assert!(eligible.is_skipped());
    // Every other surface, origin and run with later input keeps its cancelled reply.
    for kept in [
        EmptyCancelledReply { has_visible_output: true, ..eligible },
        EmptyCancelledReply { take_back_on_empty: false, ..eligible },
        EmptyCancelledReply { owner_kind: GenerationOwnerKind::Remote, ..eligible },
        EmptyCancelledReply { owner_kind: GenerationOwnerKind::Headless, ..eligible },
        EmptyCancelledReply { owner_gone: true, ..eligible },
        EmptyCancelledReply { mid_flight_input_committed: true, ..eligible },
        EmptyCancelledReply { undelivered_guidance_count: 1, ..eligible },
        EmptyCancelledReply { owed_committed_count: 1, ..eligible },
        EmptyCancelledReply {
            cancellation_origin: Some(GenerationCancellationOrigin::ApplicationShutdown),
            ..eligible
        },
        EmptyCancelledReply { cancellation_origin: Some(GenerationCancellationOrigin::ChatDeletion), ..eligible },
        EmptyCancelledReply { timeline_status: "completed", ..eligible },
    ] {
        assert!(!kept.is_skipped(), "{kept:?}");
    }
}
