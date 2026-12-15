//! port-of: main/services/bot-plans/lifecycle.test.ts

use std::sync::{Arc, Mutex};

use aiden_bots::plans::{
    BotPlanEndReason, BotPlanLifecycleDeps, BotPlanRequest, BotPlanRequestResult, BotPlanRunEndPort, BotPlans,
    BotPlansOptions, BotSessionKind, BotSessionState, PlanError, create_bot_plan_lifecycle, create_bot_plans,
};
use tempfile::TempDir;

struct FakeEnd {
    ended: Arc<Mutex<Vec<String>>>,
    failure: Option<PlanError>,
}

impl BotPlanRunEndPort for FakeEnd {
    fn end_runs(&self, bot_id: &str, reason: BotPlanEndReason) -> Result<(), PlanError> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        self.ended.lock().unwrap().push(format!("{bot_id}:{}", reason.as_str()));
        Ok(())
    }
}

fn fake_lifecycle(ended: Arc<Mutex<Vec<String>>>) -> aiden_bots::plans::BotPlanLifecycle {
    create_bot_plan_lifecycle(BotPlanLifecycleDeps {
        plans: Arc::new(FakeEnd { ended, failure: None }),
        on_error: None,
    })
}

fn shell_proposal(title: &str, why: &str, steps: &[&str]) -> aiden_bots::plans::BotPlanProposal {
    let mut proposal = aiden_bots::plans::BotPlanProposal {
        title: title.to_owned(),
        why: why.to_owned(),
        steps: steps.iter().map(|step| (*step).to_owned()).collect(),
        items: vec![aiden_bots::plans::BotPlanItem::Shell { id: "i1".to_owned() }],
        authorization: aiden_bots::plans::BotPlanAuthorization {
            policy_revision: "policy-1".to_owned(),
            binding_revision: "binding-1".to_owned(),
            proposal_fingerprint: String::new(),
            rules: Vec::new(),
            folder: None,
        },
    };
    proposal.authorization.proposal_fingerprint = aiden_bots::plans::bot_plan_proposal_fingerprint(&proposal);
    proposal
}

fn real_plans(profile: &TempDir, revoked: Arc<Mutex<Vec<String>>>) -> Arc<BotPlans> {
    Arc::new(create_bot_plans(
        BotPlansOptions::new(
            profile.path(),
            |_bot| Ok(true),
            |_bot, _proposal| Ok(()),
            move |_bot, plan_id| revoked.lock().unwrap().push(plan_id.to_owned()),
        )
        .with_now(|| 1000),
    ))
}

/// ts: initial idle reads preserve recoverable plans, and observed running to idle ends them
#[test]
fn initial_idle_reads_preserve_recoverable_plans_and_observed_running_to_idle_ends_them() {
    let ended = Arc::new(Mutex::new(Vec::new()));
    let lifecycle = fake_lifecycle(Arc::clone(&ended));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Idle));
    assert_eq!(*ended.lock().unwrap(), Vec::<String>::new());
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Running));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Idle));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Idle));
    assert_eq!(*ended.lock().unwrap(), vec!["b:finished".to_owned()]);
}

/// ts: actual projection settlement ends a plan even without a published running state
#[test]
fn actual_projection_settlement_ends_a_plan_even_without_a_published_running_state() {
    let ended = Arc::new(Mutex::new(Vec::new()));
    let lifecycle = fake_lifecycle(Arc::clone(&ended));
    lifecycle.settled("b", BotSessionState::new(BotSessionKind::Idle));
    assert_eq!(*ended.lock().unwrap(), vec!["b:finished".to_owned()]);
}

/// ts: Stop clears the observed run and no later idle read changes it to finished
#[test]
fn stop_clears_the_observed_run_and_no_later_idle_read_changes_it_to_finished() {
    let ended = Arc::new(Mutex::new(Vec::new()));
    let lifecycle = fake_lifecycle(Arc::clone(&ended));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Running));
    lifecycle.stopped("b");
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Idle));
    assert_eq!(*ended.lock().unwrap(), vec!["b:stopped".to_owned()]);
}

/// ts: termination failures are reported without an unhandled rejection or a blocked caller
#[test]
fn termination_failures_are_reported_without_an_unhandled_rejection_or_a_blocked_caller() {
    let failure = PlanError::new("store unavailable");
    let reports: Arc<Mutex<Vec<PlanError>>> = Arc::new(Mutex::new(Vec::new()));
    let lifecycle = create_bot_plan_lifecycle(BotPlanLifecycleDeps {
        plans: Arc::new(FakeEnd { ended: Arc::new(Mutex::new(Vec::new())), failure: Some(failure.clone()) }),
        on_error: Some(Arc::new({
            let reports = Arc::clone(&reports);
            move |_bot: &str, error: PlanError| reports.lock().unwrap().push(error)
        })),
    });
    lifecycle.stopped("b");
    assert_eq!(*reports.lock().unwrap(), vec![failure]);
}

/// ts: forget and shutdown clear observed runs without ending persisted approvals
#[test]
fn forget_and_shutdown_clear_observed_runs_without_ending_persisted_approvals() {
    let ended = Arc::new(Mutex::new(Vec::new()));
    let lifecycle = fake_lifecycle(Arc::clone(&ended));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Running));
    lifecycle.forget("b");
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Idle));
    lifecycle.state_changed("c", BotSessionState::new(BotSessionKind::Running));
    lifecycle.clear();
    lifecycle.state_changed("c", BotSessionState::new(BotSessionKind::Idle));
    assert_eq!(*ended.lock().unwrap(), Vec::<String>::new());
}

/// ts: an observed run ending ${terminal} finishes its real plan, while initial/recoverable states preserve it
#[test]
fn observed_run_ending_needs_model_finishes_its_real_plan_while_initial_and_recoverable_states_preserve_it() {
    observed_run_terminal_plan(BotSessionKind::NeedsModel);
}

/// ts: an observed run ending ${terminal} finishes its real plan, while initial/recoverable states preserve it
#[test]
fn observed_run_ending_model_error_finishes_its_real_plan_while_initial_and_recoverable_states_preserve_it() {
    observed_run_terminal_plan(BotSessionKind::ModelError);
}

fn observed_run_terminal_plan(terminal: BotSessionKind) {
    let profile = TempDir::new().unwrap();
    let revoked = Arc::new(Mutex::new(Vec::new()));
    let plans = real_plans(&profile, Arc::clone(&revoked));
    let waiting = plans.request(BotPlanRequest::new(
        "b",
        "p1",
        "plan-call",
        shell_proposal("Prepare a report", "Review the notes", &["Read notes", "Write a report"]),
        vec!["person-1".to_owned()],
    ));
    assert_eq!(plans.current("b", None).wait().unwrap().unwrap().status, aiden_bots::plans::BotPlanStatus::Pending);
    assert_eq!(
        plans.respond("b", "p1", aiden_bots::plans::BotPlanDecision::Approve).wait().unwrap(),
        aiden_bots::plans::BotPlanRespondOutcome::Done
    );
    assert_eq!(waiting.wait().unwrap().status(), "approved");
    let lifecycle = create_bot_plan_lifecycle(BotPlanLifecycleDeps { plans: plans.clone(), on_error: None });
    lifecycle.state_changed("b", BotSessionState::new(terminal));
    assert_eq!(
        plans.current("b", None).wait().unwrap().unwrap().status,
        aiden_bots::plans::BotPlanStatus::Active,
        "an initial model-state read cannot discard recoverable approval"
    );
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Running));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Paused));
    lifecycle.settled("b", BotSessionState::new(BotSessionKind::Interrupted));
    assert_eq!(
        plans.current("b", None).wait().unwrap().unwrap().status,
        aiden_bots::plans::BotPlanStatus::Active,
        "pause and interruption preserve recovery"
    );
    lifecycle.state_changed("b", BotSessionState::new(terminal));
    assert_eq!(plans.current("b", None).wait().unwrap().unwrap().status, aiden_bots::plans::BotPlanStatus::Finished);
    assert_eq!(*revoked.lock().unwrap(), vec!["p1".to_owned()]);
}

/// ts: actual projection settlement at ${terminal} ends the run without an observed running event
#[test]
fn actual_projection_settlement_at_needs_model_ends_the_run_without_an_observed_running_event() {
    projected_terminal_plan(BotSessionKind::NeedsModel);
}

/// ts: actual projection settlement at ${terminal} ends the run without an observed running event
#[test]
fn actual_projection_settlement_at_model_error_ends_the_run_without_an_observed_running_event() {
    projected_terminal_plan(BotSessionKind::ModelError);
}

fn projected_terminal_plan(terminal: BotSessionKind) {
    let ended = Arc::new(Mutex::new(Vec::new()));
    let lifecycle = fake_lifecycle(Arc::clone(&ended));
    lifecycle.settled("b", BotSessionState::new(terminal));
    assert_eq!(*ended.lock().unwrap(), vec!["b:finished".to_owned()]);
}

/// ts: synchronous endRuns throws are reported and still clear observed running state
#[test]
fn synchronous_end_runs_throws_are_reported_and_still_clear_observed_running_state() {
    let boom = PlanError::new("sync failure");
    let reports: Arc<Mutex<Vec<(String, PlanError)>>> = Arc::new(Mutex::new(Vec::new()));
    struct ThrowingEnd {
        calls: Arc<Mutex<usize>>,
        boom: PlanError,
    }
    impl BotPlanRunEndPort for ThrowingEnd {
        fn end_runs(&self, _bot_id: &str, _reason: BotPlanEndReason) -> Result<(), PlanError> {
            *self.calls.lock().unwrap() += 1;
            Err(self.boom.clone())
        }
    }
    let calls = Arc::new(Mutex::new(0));
    let lifecycle = create_bot_plan_lifecycle(BotPlanLifecycleDeps {
        plans: Arc::new(ThrowingEnd { calls: Arc::clone(&calls), boom: boom.clone() }),
        on_error: Some(Arc::new({
            let reports = Arc::clone(&reports);
            move |bot: &str, error: PlanError| reports.lock().unwrap().push((bot.to_owned(), error))
        })),
    });
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Running));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Idle));
    lifecycle.state_changed("b", BotSessionState::new(BotSessionKind::Idle));
    assert_eq!(*calls.lock().unwrap(), 1, "cleared running entry must not re-fire endRuns on repeated idle");
    assert_eq!(*reports.lock().unwrap(), vec![("b".to_owned(), boom)]);
}

/// ts: forgetBot settles a waiting plan request as ended and clears the visible pending card
#[test]
fn forget_bot_settles_a_waiting_plan_request_as_ended_and_clears_the_visible_pending_card() {
    let profile = TempDir::new().unwrap();
    let revoked = Arc::new(Mutex::new(Vec::new()));
    let plans = real_plans(&profile, Arc::clone(&revoked));
    let pending = plans.request(BotPlanRequest::new(
        "b",
        "p-forget",
        "plan-call",
        shell_proposal("Delete race", "Check forgetBot while waiting", &["Run check"]),
        vec!["person-1".to_owned()],
    ));
    assert_eq!(plans.current("b", None).wait().unwrap().unwrap().status, aiden_bots::plans::BotPlanStatus::Pending);
    plans.forget_bot("b").wait().unwrap();
    assert_eq!(pending.wait().unwrap(), BotPlanRequestResult::Ended);
    assert_eq!(plans.current("b", None).wait().unwrap(), None);
}
