//! port-of: main/services/bot-plans/plans.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_bots::plans::{
    AccessIdentity, BOT_PLAN_MAX_MS, BotAccessTarget, BotAdmitOutcome, BotClassifiableAction, BotPlanAuthorization,
    BotPlanCoverCheck, BotPlanDecision, BotPlanEndReason, BotPlanItem, BotPlanProposal, BotPlanRequest,
    BotPlanRequestResult, BotPlanRespondOutcome, BotPlanRuleRef, BotPlanStatus, BotPlanStepMark, BotPlanStepOutcome,
    BotPlanTool, BotPlans, BotPlansOptions, PlanError, PlanFileAccess, PlanRunAccess, PlanSignal, RunAccessGrant,
    RunAccessOwner, RunAccessOwnerKind, Task, bot_plan_proposal_fingerprint, bot_session_directory, create_bot_plans,
};
use aiden_core::{IdSource, RandomIds};
use serde_json::{Value, json};
use tempfile::TempDir;

type KnownFn = Arc<dyn Fn(&str) -> Result<bool, PlanError> + Send + Sync>;
type ValidatorFn = Arc<dyn Fn(&str, &BotPlanProposal) -> Result<(), PlanError> + Send + Sync>;

struct Shared {
    profile: PathBuf,
    time: Arc<AtomicI64>,
    known_flag: Arc<AtomicBool>,
    known: Arc<Mutex<KnownFn>>,
    validator: Arc<Mutex<ValidatorFn>>,
    revoked: Arc<Mutex<Vec<String>>>,
    validated: Arc<Mutex<Vec<String>>>,
}

impl Shared {
    fn new(profile: PathBuf) -> Arc<Self> {
        let known_flag = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&known_flag);
        let validated: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&validated);
        Arc::new(Self {
            profile,
            time: Arc::new(AtomicI64::new(1000)),
            known_flag,
            known: Arc::new(Mutex::new(Arc::new(move |_bot: &str| Ok(flag.load(Ordering::SeqCst))))),
            validator: Arc::new(Mutex::new(Arc::new(move |bot: &str, proposal: &BotPlanProposal| {
                recorder.lock().unwrap().push(format!("{bot}:{}", proposal.authorization.proposal_fingerprint));
                Ok(())
            }))),
            revoked: Arc::new(Mutex::new(Vec::new())),
            validated,
        })
    }

    fn options(&self) -> BotPlansOptions {
        let known = Arc::clone(&self.known);
        let validator = Arc::clone(&self.validator);
        let time = Arc::clone(&self.time);
        let revoked = Arc::clone(&self.revoked);
        BotPlansOptions {
            profile_dir: self.profile.clone(),
            known_bot: Arc::new(move |bot: &str| (known.lock().unwrap())(bot)),
            now: Arc::new(move || time.load(Ordering::SeqCst)),
            revalidate: Arc::new(move |bot: &str, proposal: &BotPlanProposal| {
                (validator.lock().unwrap())(bot, proposal)
            }),
            revoke_access: Arc::new(move |_bot: &str, plan_id: &str| revoked.lock().unwrap().push(plan_id.to_owned())),
        }
    }

    fn set_known(&self, value: bool) {
        self.known_flag.store(value, Ordering::SeqCst);
        let flag = Arc::clone(&self.known_flag);
        *self.known.lock().unwrap() = Arc::new(move |_bot: &str| Ok(flag.load(Ordering::SeqCst)));
    }

    fn set_known_fn(&self, known: KnownFn) {
        *self.known.lock().unwrap() = known;
    }

    fn set_validator(&self, validator: ValidatorFn) {
        *self.validator.lock().unwrap() = validator;
    }

    fn set_time(&self, value: i64) {
        self.time.store(value, Ordering::SeqCst);
    }
}

struct Fixture {
    plans: BotPlans,
    shared: Arc<Shared>,
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let shared = Shared::new(dir.path().to_path_buf());
        let plans = create_bot_plans(shared.options());
        Self { plans, shared, dir }
    }

    fn restart(&self) -> BotPlans {
        create_bot_plans(self.shared.options())
    }

    fn file(&self) -> PathBuf {
        bot_session_directory(&self.shared.profile, "b").join("plans.json")
    }

    fn set_time(&self, value: i64) {
        self.shared.set_time(value);
    }

    fn revoked(&self) -> Vec<String> {
        self.shared.revoked.lock().unwrap().clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Settle any live card before the profile directory is removed, then let `BotPlans` drop
        // stop its workers before `dir` drops.
        let _ = self.plans.forget_bot("b").wait();
        let _ = &self.dir;
    }
}

fn connector_item() -> BotPlanItem {
    BotPlanItem::Connector {
        id: "i1".to_owned(),
        app: "Calendar".to_owned(),
        action: "create events".to_owned(),
        max: 2,
        tools: vec![BotPlanTool {
            model_name: "cal__create_event".to_owned(),
            server_id: "cal".to_owned(),
            remote_name: "create_event".to_owned(),
            title: "Create event".to_owned(),
        }],
    }
}

fn rule_item(id: &str, rule_id: &str, fingerprint: &str) -> BotPlanItem {
    BotPlanItem::Rule {
        id: id.to_owned(),
        rule_id: rule_id.to_owned(),
        rule_fingerprint: fingerprint.to_owned(),
        label: "Purchase".to_owned(),
        max: 2,
    }
}

fn proposal(items: Vec<BotPlanItem>) -> BotPlanProposal {
    let rules = items
        .iter()
        .filter_map(|item| match item {
            BotPlanItem::Rule { rule_id, rule_fingerprint, .. } => {
                Some(BotPlanRuleRef { id: rule_id.clone(), fingerprint: rule_fingerprint.clone() })
            }
            _ => None,
        })
        .collect();
    let mut proposal = BotPlanProposal {
        title: "Plan".to_owned(),
        why: "Do a job".to_owned(),
        steps: vec!["First".to_owned(), "Second".to_owned()],
        items,
        authorization: BotPlanAuthorization {
            policy_revision: "policy-1".to_owned(),
            binding_revision: "binding-1".to_owned(),
            proposal_fingerprint: String::new(),
            rules,
            folder: None,
        },
    };
    proposal.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&proposal);
    proposal
}

fn request(plan_id: &str, proposal: BotPlanProposal) -> BotPlanRequest {
    BotPlanRequest::new("b", plan_id, format!("call-{plan_id}"), proposal, vec!["req-1".to_owned()])
}

fn check(execution_id: &str) -> BotPlanCoverCheck {
    BotPlanCoverCheck {
        execution_id: json!(execution_id),
        operation_fingerprint: json!(format!("op-{execution_id}")),
        tool_name: "cal__create_event".to_owned(),
        request_ids: vec![Some("req-1".to_owned())],
        action: Some(BotClassifiableAction::mcp("cal__create_event", "cal", "create_event", "create event")),
        baseline: true,
        rules: Vec::new(),
    }
}

fn ids(values: &[&str]) -> Vec<Option<String>> {
    values.iter().map(|value| Some((*value).to_owned())).collect()
}

fn owned_ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn waiting(plans: &BotPlans, bot_id: &str, request: BotPlanRequest) -> Task<BotPlanRequestResult> {
    let result = plans.request(request);
    let current = plans.current(bot_id, None).wait().unwrap().unwrap();
    assert_eq!(current.status, BotPlanStatus::Pending);
    result
}

fn approve(plans: &BotPlans, bot_id: &str, request: BotPlanRequest) -> Task<BotPlanRequestResult> {
    let plan_id = request.plan_id.clone();
    let result = waiting(plans, bot_id, request);
    assert_eq!(plans.respond(bot_id, &plan_id, BotPlanDecision::Approve).wait().unwrap(), BotPlanRespondOutcome::Done);
    result
}

fn read_file(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn read_json(path: &std::path::Path) -> Value {
    serde_json::from_str(&read_file(path)).unwrap()
}

fn error_text<T>(task: Task<T>) -> String {
    match task.wait() {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.message,
    }
}

/// ts: approval stores a private 0600 version-one record and changes the live view once
#[test]
fn approval_stores_a_private_0600_version_one_record_and_changes_the_live_view_once() {
    let f = Fixture::new();
    let changes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&changes);
    let off = f.plans.on_change(Arc::new(move |bot| recorder.lock().unwrap().push(bot.to_owned())));
    let w = waiting(&f.plans, "b", request("p1", proposal(vec![connector_item()])));
    assert_eq!(changes.lock().unwrap().len(), 1);
    assert_eq!(f.plans.respond("b", "p1", BotPlanDecision::Approve).wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(w.wait().unwrap(), BotPlanRequestResult::Approved { fresh: true, expires_at: 1000 + BOT_PLAN_MAX_MS });
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Active);
    assert_eq!(changes.lock().unwrap().len(), 2);
    let disk = read_json(&f.file());
    assert_eq!(disk["version"], json!(1));
    assert_eq!(disk["plans"][0]["requestIds"][0], json!("req-1"));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(f.file()).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(f.shared.validated.lock().unwrap()[0].starts_with("b:"));
    off.off();
}

/// ts: Not now resolves declined and creates no store
#[test]
fn not_now_resolves_declined_and_creates_no_store() {
    let f = Fixture::new();
    let w = waiting(&f.plans, "b", request("p1", proposal(vec![connector_item()])));
    assert_eq!(f.plans.respond("b", "p1", BotPlanDecision::NotNow).wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(w.wait().unwrap(), BotPlanRequestResult::Declined);
    assert_eq!(f.plans.current("b", None).wait().unwrap(), None);
    assert!(std::fs::metadata(f.file()).is_err());
}

/// ts: only the original live waiter is fresh; saved approval survives restart without entitlement
#[test]
fn only_the_original_live_waiter_is_fresh_saved_approval_survives_restart_without_entitlement() {
    let f = Fixture::new();
    let w = waiting(&f.plans, "b", request("p1", proposal(vec![connector_item()])));
    let replay = f.plans.request(request("p1", proposal(vec![connector_item()])));
    f.plans.current("b", None).wait().unwrap();
    f.plans.respond("b", "p1", BotPlanDecision::Approve).wait().unwrap();
    assert_eq!(w.wait().unwrap().status(), "approved");
    assert_eq!(
        replay.wait().unwrap(),
        BotPlanRequestResult::Approved { fresh: false, expires_at: 1000 + BOT_PLAN_MAX_MS }
    );
    let restart = f.restart();
    assert_eq!(
        restart.request(request("p1", proposal(vec![connector_item()]))).wait().unwrap(),
        BotPlanRequestResult::Approved { fresh: false, expires_at: 1000 + BOT_PLAN_MAX_MS }
    );
    let grants = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&grants);
    assert_eq!(
        restart
            .grant_fresh_access("b", "p1", move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .wait()
            .unwrap(),
        false
    );
    assert_eq!(grants.load(Ordering::SeqCst), 0);
    assert!(restart.cover("b", check("task-1")).wait().unwrap().is_some());
    restart.end_runs("b", BotPlanEndReason::Finished).wait().unwrap();
}

/// ts: replay binds tool call, run inputs and full immutable proposal identity
#[test]
fn replay_binds_tool_call_run_inputs_and_full_immutable_proposal_identity() {
    let f = Fixture::new();
    let p = proposal(vec![connector_item()]);
    approve(&f.plans, "b", request("p1", p.clone())).wait().unwrap();
    let mut changed = proposal(vec![connector_item()]);
    changed.title = "Changed".to_owned();
    changed.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&changed);
    let mut tool_call = request("p1", proposal(vec![connector_item()]));
    tool_call.tool_call_id = "other".to_owned();
    let mut run_inputs = request("p1", proposal(vec![connector_item()]));
    run_inputs.request_ids = vec!["other-run".to_owned()];
    for replay in [request("p1", changed), tool_call, run_inputs] {
        let error = error_text(f.plans.request(replay));
        assert!(error.to_lowercase().contains("identity") || error.to_lowercase().contains("changed"), "{error}");
    }
    let mut mutated = p;
    mutated.title = "Mutated after request".to_owned();
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().title, "Plan");
}

/// ts: caps reserve atomically per durable task; changed operations cannot replay
#[test]
fn caps_reserve_atomically_per_durable_task_changed_operations_cannot_replay() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    assert!(f.plans.cover("b", check("task-1")).wait().unwrap().is_some());
    assert!(f.plans.cover("b", check("task-1")).wait().unwrap().is_some());
    let mut changed = check("task-1");
    changed.operation_fingerprint = json!("changed");
    assert!(f.plans.cover("b", changed).wait().unwrap().is_none());
    let first = f.plans.cover("b", check("task-2"));
    let second = f.plans.cover("b", check("task-3"));
    let results = [first.wait().unwrap(), second.wait().unwrap()];
    assert_eq!(results.iter().filter(|result| result.is_some()).count(), 1);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().items[0].used, Some(2));
    assert!(f.plans.cover("b", check("task-4")).wait().unwrap().is_none());
}

/// ts: all named Ask first caps and baseline surface caps are conjunctive and atomic
#[test]
fn all_named_ask_first_caps_and_baseline_surface_caps_are_conjunctive_and_atomic() {
    let f = Fixture::new();
    let r1 = BotPlanRuleRef { id: "default.purchase".to_owned(), fingerprint: "rule-fp".to_owned() };
    let r2 = BotPlanRuleRef { id: "custom.two".to_owned(), fingerprint: "second-fp".to_owned() };
    approve(
        &f.plans,
        "b",
        request("p1", proposal(vec![connector_item(), rule_item("i2", "default.purchase", "rule-fp")])),
    )
    .wait()
    .unwrap();
    let mut both = check("x");
    both.rules = vec![r1.clone(), r2.clone()];
    assert!(f.plans.cover("b", both).wait().unwrap().is_none());
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().items[0].used, Some(0));
    let mut edited = check("x");
    edited.rules = vec![BotPlanRuleRef { id: r1.id.clone(), fingerprint: "edited".to_owned() }];
    assert!(f.plans.cover("b", edited).wait().unwrap().is_none());
    let mut rule_only = check("x");
    rule_only.rules = vec![r1.clone()];
    assert!(f.plans.cover("b", rule_only).wait().unwrap().is_some());
    let mut no_surface = check("y");
    if let Some(action) = &mut no_surface.action {
        action.server_id = Some("another".to_owned());
    }
    assert!(f.plans.cover("b", no_surface.clone()).wait().unwrap().is_none());
    let mut rule_after = no_surface;
    rule_after.baseline = false;
    rule_after.rules = vec![r1.clone()];
    assert!(f.plans.cover("b", rule_after).wait().unwrap().is_some());
    let mut depleted = check("z");
    depleted.rules = vec![r1];
    assert!(f.plans.cover("b", depleted).wait().unwrap().is_none());
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().items[0].used, Some(1));
}

/// ts: two matching asks need two rule items; a rule alone cannot cover baseline
#[test]
fn two_matching_asks_need_two_rule_items_a_rule_alone_cannot_cover_baseline() {
    let f = Fixture::new();
    let refs = [
        BotPlanRuleRef { id: "default.purchase".to_owned(), fingerprint: "rule-fp".to_owned() },
        BotPlanRuleRef { id: "custom.two".to_owned(), fingerprint: "second-fp".to_owned() },
    ];
    approve(
        &f.plans,
        "b",
        request(
            "p1",
            proposal(vec![
                connector_item(),
                rule_item("i2", "default.purchase", "rule-fp"),
                rule_item("i3", "custom.two", "second-fp"),
            ]),
        ),
    )
    .wait()
    .unwrap();
    let mut all = check("all");
    all.rules = refs.to_vec();
    assert!(f.plans.cover("b", all).wait().unwrap().is_some());
    approve(&f.plans, "b", request("p2", proposal(vec![rule_item("i1", "default.purchase", "rule-fp")])))
        .wait()
        .unwrap();
    let mut baseline = check("baseline");
    baseline.rules = vec![refs[0].clone()];
    assert!(f.plans.cover("b", baseline).wait().unwrap().is_none());
    let mut rule_only = check("rule-only");
    rule_only.baseline = false;
    rule_only.rules = vec![refs[0].clone()];
    assert!(f.plans.cover("b", rule_only).wait().unwrap().is_some());
    let mut ungated = check("ungated");
    ungated.baseline = false;
    assert!(f.plans.cover("b", ungated).wait().unwrap().is_none());
}

/// ts: joined steer stays covered, other runs and Computer Use do not
#[test]
fn joined_steer_stays_covered_other_runs_and_computer_use_do_not() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let mut later = check("later");
    later.request_ids = ids(&["req-2"]);
    assert!(f.plans.cover("b", later).wait().unwrap().is_none());
    let mut steer = check("steer");
    steer.request_ids = ids(&["req-1", "req-3"]);
    assert!(f.plans.cover("b", steer).wait().unwrap().is_some());
    let mut computer = check("computer");
    computer.tool_name = "computer_use".to_owned();
    assert!(f.plans.cover("b", computer).wait().unwrap().is_none());
}

/// ts: site coverage uses real host boundaries and only HTTP browser actions
#[test]
fn site_coverage_uses_real_host_boundaries_and_only_http_browser_actions() {
    let f = Fixture::new();
    approve(
        &f.plans,
        "b",
        request(
            "p1",
            proposal(vec![BotPlanItem::Site { id: "i1".to_owned(), host: "example.com".to_owned(), max: 4 }]),
        ),
    )
    .wait()
    .unwrap();
    for (url, allowed) in [
        ("https://example.com", true),
        ("https://docs.example.com/path", true),
        ("https://evil-example.com", false),
        ("https://example.com.evil.test", false),
        ("file://example.com/path", false),
    ] {
        let mut probe = check(url);
        probe.tool_name = "browser_click".to_owned();
        probe.action = Some(BotClassifiableAction::browser("browser_click", url));
        assert_eq!(f.plans.cover("b", probe).wait().unwrap().is_some(), allowed, "{url}");
    }
}

/// ts: site coverage excludes payment-provider subdomains without charging the plan
#[test]
fn site_coverage_excludes_payment_provider_subdomains_without_charging_the_plan() {
    let f = Fixture::new();
    for (host, ordinary, payments) in [
        ("google.com", "mail.google.com", ["pay.google.com", "secure.pay.google.com"]),
        ("shopify.com", "admin.shopify.com", ["pay.shopify.com", "checkout.shopify.com"]),
    ] {
        approve(
            &f.plans,
            "b",
            request(
                &format!("plan-{}", host.replace('.', "-")),
                proposal(vec![BotPlanItem::Site { id: "i1".to_owned(), host: host.to_owned(), max: 4 }]),
            ),
        )
        .wait()
        .unwrap();
        let browser = |target: &str| {
            let mut probe = check(target);
            probe.tool_name = "browser_click".to_owned();
            probe.action = Some(BotClassifiableAction::browser("browser_click", &format!("https://{target}/confirm")));
            probe
        };
        assert!(f.plans.cover("b", browser(ordinary)).wait().unwrap().is_some());
        for payment in payments {
            assert!(f.plans.cover("b", browser(payment)).wait().unwrap().is_none(), "{payment}");
            assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().items[0].used, Some(1));
        }
    }
}

/// ts: exact expiry ends authority, revokes before returning and never renews on replay
#[test]
fn exact_expiry_ends_authority_revokes_before_returning_and_never_renews_on_replay() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    f.set_time(1000 + BOT_PLAN_MAX_MS);
    assert!(f.plans.cover("b", check("expired")).wait().unwrap().is_none());
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Expired);
    assert_eq!(
        f.plans.request(request("p1", proposal(vec![connector_item()]))).wait().unwrap(),
        BotPlanRequestResult::Ended
    );
    f.plans.current("b", None).wait().unwrap();
    assert_eq!(f.revoked().len(), 1);
}

/// ts: Stop, idle, all steps done and replacement revoke only the owned plan
#[test]
fn stop_idle_all_steps_done_and_replacement_revoke_only_the_owned_plan() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    assert_eq!(f.plans.respond("b", "p1", BotPlanDecision::Stop).wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Stopped);
    approve(&f.plans, "b", request("p2", proposal(vec![connector_item()]))).wait().unwrap();
    f.plans.end_runs("b", BotPlanEndReason::Finished).wait().unwrap();
    approve(&f.plans, "b", request("p3", proposal(vec![connector_item()]))).wait().unwrap();
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 3, BotPlanStepMark::Done).wait().unwrap(),
        BotPlanStepOutcome::NoStep
    );
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Done).wait().unwrap(),
        BotPlanStepOutcome::Marked
    );
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 2, BotPlanStepMark::Skipped).wait().unwrap(),
        BotPlanStepOutcome::Finished
    );
    assert_eq!(
        f.plans.mark_step("b", &ids(&["other"]), 1, BotPlanStepMark::Done).wait().unwrap(),
        BotPlanStepOutcome::NoPlan
    );
    approve(&f.plans, "b", request("p4", proposal(vec![connector_item()]))).wait().unwrap();
    approve(&f.plans, "b", request("p5", proposal(vec![connector_item()]))).wait().unwrap();
    assert_eq!(f.revoked(), vec!["p1".to_owned(), "p2".to_owned(), "p3".to_owned(), "p4".to_owned()]);
}

/// ts: a plan-specific read keeps an approved plan distinct from another pending card
#[test]
fn a_plan_specific_read_keeps_an_approved_plan_distinct_from_another_pending_card() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let pending = waiting(&f.plans, "b", request("p2", proposal(vec![connector_item()])));
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().plan_id, "p2");
    let approved = f.plans.current("b", Some("p1")).wait().unwrap().unwrap();
    assert_eq!(approved.plan_id, "p1");
    assert_eq!(approved.status, BotPlanStatus::Active);
    assert_eq!(f.plans.current("b", Some("p2")).wait().unwrap().unwrap().status, BotPlanStatus::Pending);
    assert_eq!(f.plans.current("b", Some("absent")).wait().unwrap(), None);
    assert!(f.plans.cover("b", check("still-approved")).wait().unwrap().is_some());
    assert_eq!(f.plans.respond("b", "p1", BotPlanDecision::Stop).wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(f.plans.current("b", Some("p1")).wait().unwrap().unwrap().status, BotPlanStatus::Stopped);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().plan_id, "p2");
    f.plans.respond("b", "p2", BotPlanDecision::NotNow).wait().unwrap();
    assert_eq!(pending.wait().unwrap(), BotPlanRequestResult::Declined);
}

/// ts: conflicting step marks report the stored status without changing it
#[test]
fn conflicting_step_marks_report_the_stored_status_without_changing_it() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Done).wait().unwrap(),
        BotPlanStepOutcome::Marked
    );
    let before = read_file(&f.file());
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    let off = f.plans.on_change(Arc::new(move |_bot| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Skipped).wait().unwrap(),
        BotPlanStepOutcome::AlreadyDone
    );
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Done).wait().unwrap(),
        BotPlanStepOutcome::Marked
    );
    assert_eq!(read_file(&f.file()), before);
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    off.off();
    approve(&f.plans, "b", request("p2", proposal(vec![connector_item()]))).wait().unwrap();
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Skipped).wait().unwrap(),
        BotPlanStepOutcome::Marked
    );
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Done).wait().unwrap(),
        BotPlanStepOutcome::AlreadySkipped
    );
    let statuses: Vec<&str> =
        f.plans.current("b", None).wait().unwrap().unwrap().steps.iter().map(|step| step.status.as_str()).collect();
    assert_eq!(statuses, vec!["skipped", "pending"]);
}

/// ts: an exact final step replay reports finished without another status transition
#[test]
fn an_exact_final_step_replay_reports_finished_without_another_status_transition() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Done).wait().unwrap();
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 2, BotPlanStepMark::Skipped).wait().unwrap(),
        BotPlanStepOutcome::Finished
    );
    let before = read_file(&f.file());
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    let off = f.plans.on_change(Arc::new(move |_bot| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 2, BotPlanStepMark::Skipped).wait().unwrap(),
        BotPlanStepOutcome::Finished
    );
    assert_eq!(
        f.plans.mark_step("b", &ids(&["another-run"]), 2, BotPlanStepMark::Skipped).wait().unwrap(),
        BotPlanStepOutcome::NoPlan
    );
    assert_eq!(read_file(&f.file()), before);
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
    off.off();
}

/// ts: fresh folder entitlement is one-use and serialized against Stop
#[test]
fn fresh_folder_entitlement_is_one_use_and_serialized_against_stop() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let grants = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&grants);
    let reopened = Arc::clone(&grants);
    let again = Arc::clone(&grants);
    let grant = f.plans.grant_fresh_access("b", "p1", move || {
        entered_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    entered_rx.recv().unwrap();
    let stopped = f.plans.respond("b", "p1", BotPlanDecision::Stop);
    release_tx.send(()).unwrap();
    assert_eq!(grant.wait().unwrap(), true);
    stopped.wait().unwrap();
    assert_eq!(
        f.plans
            .grant_fresh_access("b", "p1", move || {
                reopened.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .wait()
            .unwrap(),
        false
    );
    assert_eq!(grants.load(Ordering::SeqCst), 1);
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
    approve(&f.plans, "b", request("p2", proposal(vec![connector_item()]))).wait().unwrap();
    f.plans.respond("b", "p2", BotPlanDecision::Stop).wait().unwrap();
    assert_eq!(
        f.plans
            .grant_fresh_access("b", "p2", move || {
                again.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .wait()
            .unwrap(),
        false
    );
}

/// ts: fresh grant callback failure consumes entitlement and revokes its possible partial grant
#[test]
fn fresh_grant_callback_failure_consumes_entitlement_and_revokes_its_possible_partial_grant() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let error = error_text(f.plans.grant_fresh_access("b", "p1", || Err(PlanError::new("grant failed"))));
    assert!(error.contains("grant failed"), "{error}");
    assert_eq!(f.plans.grant_fresh_access("b", "p1", || Ok(())).wait().unwrap(), false);
    assert!(f.revoked().contains(&"p1".to_owned()));
}

/// ts: plan termination removes a real B grant without revoking a different owner
#[test]
fn plan_termination_removes_a_real_b_grant_without_revoking_a_different_owner() {
    let f = Fixture::new();
    let run_access = Arc::new(PlanRunAccess::new(|| 1000));
    let revoke = Arc::clone(&run_access);
    let options = BotPlansOptions {
        revoke_access: Arc::new(move |bot: &str, plan_id: &str| {
            revoke.revoke_owner(bot, RunAccessOwner { kind: RunAccessOwnerKind::Plan, id: plan_id.to_owned() });
        }),
        ..f.shared.options()
    };
    let plans = create_bot_plans(options);
    approve(&plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let install = Arc::clone(&run_access);
    plans
        .grant_fresh_access("b", "p1", move || {
            install
                .grant(
                    "b",
                    RunAccessGrant {
                        request_ids: owned_ids(&["req-1"]),
                        target: BotAccessTarget::Folder,
                        key: "/outside".to_owned(),
                        root: "/outside".to_owned(),
                        label: "Outside".to_owned(),
                        identity: Some(AccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
                        policy_revision: "p".to_owned(),
                        access: PlanFileAccess::Read,
                        owner: RunAccessOwner { kind: RunAccessOwnerKind::Plan, id: "p1".to_owned() },
                        granted_at: 1000,
                        expires_at: 1000 + BOT_PLAN_MAX_MS,
                    },
                )
                .unwrap();
            Ok(())
        })
        .wait()
        .unwrap();
    use aiden_bots::plans::BotRunAccessPort as _;
    assert_eq!(run_access.location("b", &ids(&["req-1"]), "p").unwrap().access, PlanFileAccess::Read);
    run_access
        .grant(
            "b",
            RunAccessGrant {
                request_ids: owned_ids(&["another-run"]),
                target: BotAccessTarget::Folder,
                key: "/separate".to_owned(),
                root: "/separate".to_owned(),
                label: "Separate".to_owned(),
                identity: Some(AccessIdentity { device: "1".to_owned(), inode: "3".to_owned() }),
                policy_revision: "p".to_owned(),
                access: PlanFileAccess::Write,
                owner: RunAccessOwner { kind: RunAccessOwnerKind::Access, id: "other".to_owned() },
                granted_at: 1000,
                expires_at: 1000 + BOT_PLAN_MAX_MS,
            },
        )
        .unwrap();
    plans.respond("b", "p1", BotPlanDecision::Stop).wait().unwrap();
    assert!(run_access.location("b", &ids(&["req-1"]), "p").is_none());
    assert_eq!(run_access.location("b", &ids(&["another-run"]), "p").unwrap().root, "/separate");
}

/// ts: Stop before admission prevents callback, admission before Stop allows only started effect to finish
#[test]
fn stop_before_admission_prevents_callback_admission_before_stop_allows_only_started_effect_to_finish() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("first")).wait().unwrap().unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    f.plans.respond("b", "p1", BotPlanDecision::Stop).wait().unwrap();
    assert!(matches!(
        f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst)).wait().unwrap(),
        BotAdmitOutcome::NotAdmitted
    ));
    approve(&f.plans, "b", request("p2", proposal(vec![connector_item()]))).wait().unwrap();
    let next = f.plans.cover("b", check("second")).wait().unwrap().unwrap();
    let (finish_tx, finish_rx) = mpsc::channel::<String>();
    let counter = Arc::clone(&effects);
    let admitted = f
        .plans
        .admit(&next, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            finish_rx.recv().unwrap()
        })
        .wait()
        .unwrap();
    let started = match admitted {
        BotAdmitOutcome::Admitted { started } => started,
        BotAdmitOutcome::NotAdmitted => panic!("expected admission"),
    };
    assert_eq!(
        f.plans.respond("b", "p2", BotPlanDecision::Stop).wait().unwrap(),
        BotPlanRespondOutcome::Done,
        "Stop must not await external I/O"
    );
    finish_tx.send("completed".to_owned()).unwrap();
    assert_eq!(started.wait().unwrap().as_str(), "completed");
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: admission is durable, one-use, and cannot be forged or repeated after restart
#[test]
fn admission_is_durable_one_use_and_cannot_be_forged_or_repeated_after_restart() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("task")).wait().unwrap().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let forged = permit.unissued_copy();
    assert!(matches!(
        f.plans.admit(&forged, move || counter.fetch_add(1, Ordering::SeqCst)).wait().unwrap(),
        BotAdmitOutcome::NotAdmitted
    ));
    let file = f.file();
    let counter = Arc::clone(&calls);
    let result = f
        .plans
        .admit(&permit, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            let disk = read_json(&file);
            assert_eq!(disk["plans"][0]["counted"]["task"]["admittedAt"], json!(1000));
            "done".to_owned()
        })
        .wait()
        .unwrap();
    let first_started = match result {
        BotAdmitOutcome::Admitted { started } => started,
        BotAdmitOutcome::NotAdmitted => panic!("expected admission"),
    };
    let counter = Arc::clone(&calls);
    let replay = f
        .plans
        .admit(&permit, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            "duplicate".to_owned()
        })
        .wait()
        .unwrap();
    match replay {
        BotAdmitOutcome::Admitted { started } => {
            assert!(started.is_same(&first_started));
            assert_eq!(started.wait().unwrap().as_str(), "done");
        }
        BotAdmitOutcome::NotAdmitted => panic!("expected the same started effect"),
    }
    let restarted = f.restart();
    let recovered = restarted.cover("b", check("task")).wait().unwrap().unwrap();
    let counter = Arc::clone(&calls);
    assert!(matches!(
        restarted.admit(&recovered, move || counter.fetch_add(1, Ordering::SeqCst)).wait().unwrap(),
        BotAdmitOutcome::NotAdmitted
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    restarted.end_runs("b", BotPlanEndReason::Finished).wait().unwrap();
}

/// ts: an execution reservation never transfers to a replacement plan
#[test]
fn an_execution_reservation_never_transfers_to_a_replacement_plan() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    assert!(f.plans.cover("b", check("task")).wait().unwrap().is_some());
    approve(&f.plans, "b", request("p2", proposal(vec![connector_item()]))).wait().unwrap();
    assert!(f.plans.cover("b", check("task")).wait().unwrap().is_none());
}

/// ts: approval revalidates captured authority immediately before publish and refuses stale answers
#[test]
fn approval_revalidates_captured_authority_immediately_before_publish_and_refuses_stale_answers() {
    let f = Fixture::new();
    let w = waiting(&f.plans, "b", request("p1", proposal(vec![connector_item()])));
    f.shared.set_validator(Arc::new(|_bot, proposal| {
        assert_eq!(proposal.authorization.binding_revision, "binding-1");
        Err(PlanError::new("binding changed"))
    }));
    let error = error_text(f.plans.respond("b", "p1", BotPlanDecision::Approve));
    assert!(error.contains("binding changed"), "{error}");
    let waiter = w.wait().unwrap_err();
    assert!(waiter.message.contains("binding changed"), "{}", waiter.message);
    assert_eq!(f.plans.current("b", None).wait().unwrap(), None);
    assert!(std::fs::metadata(f.file()).is_err());
}

/// ts: abort and deletion during awaited approval validation fence publication
#[test]
fn abort_and_deletion_during_awaited_approval_validation_fence_publication() {
    let f = Fixture::new();
    let abort = PlanSignal::new();
    let mut aborting_request = request("p1", proposal(vec![connector_item()]));
    aborting_request.signal = Some(abort.clone());
    let w = waiting(&f.plans, "b", aborting_request);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        entered_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
        Ok(())
    }));
    let answer = f.plans.respond("b", "p1", BotPlanDecision::Approve);
    entered_rx.recv().unwrap();
    abort.abort();
    release_tx.send(()).unwrap();
    answer.wait().unwrap();
    assert_eq!(w.wait().unwrap(), BotPlanRequestResult::Ended);
    assert!(std::fs::metadata(f.file()).is_err());

    let w2 = waiting(&f.plans, "b", request("p2", proposal(vec![connector_item()])));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        entered_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
        Ok(())
    }));
    let answer2 = f.plans.respond("b", "p2", BotPlanDecision::Approve);
    entered_rx.recv().unwrap();
    let forgetting = f.plans.forget_bot("b");
    release_tx.send(()).unwrap();
    answer2.wait().unwrap();
    forgetting.wait().unwrap();
    assert_eq!(w2.wait().unwrap(), BotPlanRequestResult::Ended);
    assert!(std::fs::metadata(f.file()).is_err());
}

/// ts: unreadable and malformed version-one stores fail closed without overwriting evidence
#[test]
fn unreadable_and_malformed_version_one_stores_fail_closed_without_overwriting_evidence() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.file().parent().unwrap()).unwrap();
    for text in [
        "garbage".to_owned(),
        json!({ "version": 2, "plans": [], "receipts": [] }).to_string(),
        json!({ "version": 1, "plans": [{ "status": "active" }], "receipts": [] }).to_string(),
    ] {
        std::fs::write(f.file(), &text).unwrap();
        assert!(f.plans.cover("b", check("x")).wait().unwrap().is_none());
        assert_eq!(f.plans.current("b", None).wait().unwrap(), None);
        let error = error_text(f.plans.request(request("p1", proposal(vec![connector_item()]))));
        let lowered = error.to_lowercase();
        assert!(lowered.contains("store") || lowered.contains("read") || lowered.contains("invalid"), "{error}");
        assert_eq!(read_file(&f.file()), text);
    }
}

/// ts: unknown and deleted Bots get no writes or pending cards
#[test]
fn unknown_and_deleted_bots_get_no_writes_or_pending_cards() {
    let f = Fixture::new();
    f.shared.set_known(false);
    assert_eq!(
        f.plans.request(request("p1", proposal(vec![connector_item()]))).wait().unwrap(),
        BotPlanRequestResult::Ended
    );
    assert!(std::fs::metadata(f.file()).is_err());
    f.shared.set_known(true);
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    f.plans.forget_bot("b").wait().unwrap();
    assert!(std::fs::metadata(f.file()).is_err());
    assert_eq!(
        f.plans.request(request("p2", proposal(vec![connector_item()]))).wait().unwrap(),
        BotPlanRequestResult::Ended
    );
    assert!(f.plans.cover("b", check("later")).wait().unwrap().is_none());
}

/// ts: history compaction keeps at most twenty full records and hash-only ended replay receipts
#[test]
fn history_compaction_keeps_at_most_twenty_full_records_and_hash_only_ended_replay_receipts() {
    let f = Fixture::new();
    for index in 0..22 {
        approve(&f.plans, "b", request(&format!("p{index}"), proposal(vec![connector_item()]))).wait().unwrap();
        if index == 0 {
            assert!(f.plans.cover("b", check("old-task")).wait().unwrap().is_some());
        }
    }
    let mut disk = read_json(&f.file());
    assert_eq!(disk["plans"].as_array().unwrap().len(), 20);
    assert!(disk["receipts"].as_array().unwrap().iter().any(|receipt| receipt["planId"] == json!("p0")));
    f.set_time(1000 + 25 * 60 * 60_000);
    f.plans.current("b", None).wait().unwrap();
    f.plans.end_runs("b", BotPlanEndReason::Finished).wait().unwrap();
    disk = read_json(&f.file());
    assert!(disk["plans"].as_array().unwrap().len() <= 1);
    let receipts = disk["receipts"].to_string();
    assert!(!receipts.contains("Calendar"));
    assert!(!receipts.contains("Do a job"));
    assert!(!receipts.contains("create_event"));
    assert_eq!(
        f.restart().request(request("p0", proposal(vec![connector_item()]))).wait().unwrap(),
        BotPlanRequestResult::Ended
    );
    let mut changed = proposal(vec![connector_item()]);
    changed.title = "Different".to_owned();
    changed.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&changed);
    let error = error_text(f.plans.request(request("p0", changed)));
    assert!(error.to_lowercase().contains("identity") || error.to_lowercase().contains("changed"), "{error}");
    f.set_time(1000 + 26 * 60 * 60_000);
    approve(&f.plans, "b", request("p-new", proposal(vec![connector_item()]))).wait().unwrap();
    assert!(f.plans.cover("b", check("old-task")).wait().unwrap().is_none());
}

/// ts: expiry crossing the admission write prevents the actual callback
#[test]
fn expiry_crossing_the_admission_write_prevents_the_actual_callback() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("crossing")).wait().unwrap().unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let time = Arc::clone(&f.shared.time);
    f.shared.set_known_fn(Arc::new(move |_bot| {
        if reads.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
            time.store(1000 + BOT_PLAN_MAX_MS, Ordering::SeqCst);
        }
        Ok(true)
    }));
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    assert!(matches!(
        f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst)).wait().unwrap(),
        BotAdmitOutcome::NotAdmitted
    ));
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert!(f.revoked().contains(&"p1".to_owned()));
}

/// ts: deletion requested while admission publication awaits knownBot wins before invocation
#[test]
fn deletion_requested_while_admission_publication_awaits_known_bot_wins_before_invocation() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("deleting")).wait().unwrap().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let reads = Arc::new(AtomicUsize::new(0));
    f.shared.set_known_fn(Arc::new(move |_bot| {
        if reads.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        Ok(true)
    }));
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    let admission = f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst));
    entered_rx.recv().unwrap();
    let forgetting = f.plans.forget_bot("b");
    release_tx.send(()).unwrap();
    assert!(matches!(admission.wait().unwrap(), BotAdmitOutcome::NotAdmitted));
    forgetting.wait().unwrap();
    assert_eq!(effects.load(Ordering::SeqCst), 0);
}

/// ts: approval crossing its last asynchronous publication check cannot publish expired authority
#[test]
fn approval_crossing_its_last_asynchronous_publication_check_cannot_publish_expired_authority() {
    let f = Fixture::new();
    let w = waiting(&f.plans, "b", request("p1", proposal(vec![connector_item()])));
    let reads = Arc::new(AtomicUsize::new(0));
    let time = Arc::clone(&f.shared.time);
    f.shared.set_known_fn(Arc::new(move |_bot| {
        if reads.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
            time.store(1000 + BOT_PLAN_MAX_MS, Ordering::SeqCst);
        }
        Ok(true)
    }));
    assert_eq!(f.plans.respond("b", "p1", BotPlanDecision::Approve).wait().unwrap(), BotPlanRespondOutcome::NotWaiting);
    assert_eq!(w.wait().unwrap(), BotPlanRequestResult::Ended);
    assert!(std::fs::metadata(f.file()).is_err());
}

/// ts: retention always keeps the active plan when many approvals share a timestamp
#[test]
fn retention_always_keeps_the_active_plan_when_many_approvals_share_a_timestamp() {
    let f = Fixture::new();
    for index in 0..22 {
        approve(&f.plans, "b", request(&format!("p{index}"), proposal(vec![connector_item()]))).wait().unwrap();
    }
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().plan_id, "p21");
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Active);
    assert!(f.plans.cover("b", check("latest")).wait().unwrap().is_some());
}

/// ts: final admission held after durable write still rejects expiry before synchronous invocation
#[test]
fn final_admission_held_after_durable_write_still_rejects_expiry_before_synchronous_invocation() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("held")).wait().unwrap().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let validates = Arc::new(AtomicUsize::new(0));
    let file = f.file();
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        if validates.fetch_add(1, Ordering::SeqCst) + 1 != 2 {
            return Ok(());
        }
        let disk = read_json(&file);
        assert_eq!(
            disk["plans"][0]["counted"]["held"]["admittedAt"],
            json!(1000),
            "hold only after the real durable write"
        );
        entered_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
        Ok(())
    }));
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    let admission = f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst));
    entered_rx.recv().unwrap();
    f.set_time(1000 + BOT_PLAN_MAX_MS);
    release_tx.send(()).unwrap();
    assert!(matches!(admission.wait().unwrap(), BotAdmitOutcome::NotAdmitted));
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Expired);
}

/// ts: captured binding drift fails coverage and final admission despite unchanged tool names
#[test]
fn captured_binding_drift_fails_coverage_and_final_admission_despite_unchanged_tool_names() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("reserved")).wait().unwrap().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    f.shared.set_validator(Arc::new(|_bot, proposal| {
        assert_eq!(proposal.authorization.binding_revision, "binding-1");
        Err(PlanError::new("binding-2 is current"))
    }));
    assert!(f.plans.cover("b", check("new")).wait().unwrap().is_none());
    let counter = Arc::clone(&calls);
    assert!(matches!(
        f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst)).wait().unwrap(),
        BotAdmitOutcome::NotAdmitted
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().items[0].used, Some(1));
}

/// ts: corrupting an already observed store revokes its grant and creates no fallback authority
#[test]
fn corrupting_an_already_observed_store_revokes_its_grant_and_creates_no_fallback_authority() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    f.plans.grant_fresh_access("b", "p1", || Ok(())).wait().unwrap();
    std::fs::write(f.file(), "broken").unwrap();
    assert!(f.plans.cover("b", check("later")).wait().unwrap().is_none());
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
    assert_eq!(f.plans.current("b", None).wait().unwrap(), None);
    assert_eq!(read_file(&f.file()), "broken");
}

/// ts: strict store decoding rejects malformed operation identities, unknown caps and over-reservation
#[test]
fn strict_store_decoding_rejects_malformed_operation_identities_unknown_caps_and_over_reservation() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let base = read_json(&f.file());
    let counts = vec![
        json!({ "x": { "operationFingerprint": {}, "itemIds": ["i1"] } }),
        json!({ "x": { "operationFingerprint": 42, "itemIds": ["i1"] } }),
        json!({ "x": { "operationFingerprint": "", "itemIds": ["i1"] } }),
        json!({ "x": { "operationFingerprint": "x".repeat(513), "itemIds": ["i1"] } }),
        json!({ "x": { "operationFingerprint": "op", "itemIds": ["unknown"] } }),
        json!({ "x": { "operationFingerprint": "op", "itemIds": ["i1", "i1"] } }),
        json!({ "x": { "operationFingerprint": "op", "itemIds": [] } }),
        json!({ "x": { "operationFingerprint": "op", "itemIds": ["i1"], "admittedAt": 1000 + BOT_PLAN_MAX_MS } }),
        json!({
            "a": { "operationFingerprint": "op-a", "itemIds": ["i1"] },
            "b": { "operationFingerprint": "op-b", "itemIds": ["i1"] },
            "c": { "operationFingerprint": "op-c", "itemIds": ["i1"] },
        }),
    ];
    for counted in counts {
        let mut bad = base.clone();
        bad["plans"][0]["counted"] = counted.clone();
        std::fs::write(f.file(), serde_json::to_string(&bad).unwrap()).unwrap();
        let restarted = f.restart();
        assert!(restarted.cover("b", check("fresh")).wait().unwrap().is_none(), "{counted}");
        assert_eq!(restarted.current("b", None).wait().unwrap(), None, "{counted}");
    }
}

/// ts: host execution identities cannot exploit object prototypes or change reserved targets
#[test]
fn host_execution_identities_cannot_exploit_object_prototypes_or_change_reserved_targets() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let mut op = check("__proto__");
    op.operation_fingerprint = json!("host canonical identity");
    assert!(f.plans.cover("b", op.clone()).wait().unwrap().is_some());
    let mut changed = op;
    if let Some(action) = &mut changed.action {
        action.server_id = Some("changed-target".to_owned());
    }
    assert!(f.plans.cover("b", changed).wait().unwrap().is_none());
    assert!(f.plans.cover("b", check("constructor")).wait().unwrap().is_some());
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().items[0].used, Some(2));
    assert!(f.plans.cover("b", check("last")).wait().unwrap().is_none());
    let mut malformed = check("bad");
    malformed.operation_fingerprint = json!({});
    assert!(f.plans.cover("b", malformed).wait().unwrap().is_none());
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Active);
}

/// ts: expiry timer revokes independently of another read or call
#[test]
fn expiry_timer_revokes_independently_of_another_read_or_call() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let (ended_tx, ended_rx) = mpsc::channel();
    let revoked = Arc::clone(&f.shared.revoked);
    let off = f.plans.on_change(Arc::new(move |_bot| {
        if revoked.lock().unwrap().iter().any(|plan| plan == "p1") {
            ended_tx.send(()).unwrap();
        }
    }));
    f.set_time(1000 + BOT_PLAN_MAX_MS);
    f.plans.run_due_expirations();
    ended_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
    off.off();
}

/// ts: losing a previously readable store revokes its owner and cannot reopen its approval
#[test]
fn losing_a_previously_readable_store_revokes_its_owner_and_cannot_reopen_its_approval() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    std::fs::remove_file(f.file()).unwrap();
    assert_eq!(f.plans.current("b", None).wait().unwrap(), None);
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
    let error = error_text(f.plans.request(request("p1", proposal(vec![connector_item()]))));
    let lowered = error.to_lowercase();
    assert!(lowered.contains("store") || lowered.contains("read") || lowered.contains("invalid"), "{error}");
}

/// ts: Stop requested while admission awaits its final validator wins before actual invocation
#[test]
fn stop_requested_while_admission_awaits_its_final_validator_wins_before_actual_invocation() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("stop-during-admit")).wait().unwrap().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let validates = Arc::new(AtomicUsize::new(0));
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        if validates.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        Ok(())
    }));
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    let admission = f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst));
    entered_rx.recv().unwrap();
    let stop = f.plans.respond("b", "p1", BotPlanDecision::Stop);
    release_tx.send(()).unwrap();
    assert!(matches!(admission.wait().unwrap(), BotAdmitOutcome::NotAdmitted));
    assert_eq!(stop.wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
}

/// ts: run termination requested during admission also prevents invocation
#[test]
fn run_termination_requested_during_admission_also_prevents_invocation() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("idle-during-admit")).wait().unwrap().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let validates = Arc::new(AtomicUsize::new(0));
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        if validates.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        Ok(())
    }));
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    let admission = f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst));
    entered_rx.recv().unwrap();
    let idle = f.plans.end_runs("b", BotPlanEndReason::Finished);
    release_tx.send(()).unwrap();
    assert!(matches!(admission.wait().unwrap(), BotAdmitOutcome::NotAdmitted));
    idle.wait().unwrap();
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Finished);
}

/// ts: queued final-step and replacement approval also fence held admission
#[test]
fn queued_final_step_and_replacement_approval_also_fence_held_admission() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    f.plans.mark_step("b", &ids(&["req-1"]), 1, BotPlanStepMark::Done).wait().unwrap();
    let permit = f.plans.cover("b", check("last-step")).wait().unwrap().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let validates = Arc::new(AtomicUsize::new(0));
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        if validates.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        Ok(())
    }));
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    let admission = f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst));
    entered_rx.recv().unwrap();
    let marked = f.plans.mark_step("b", &ids(&["req-1"]), 2, BotPlanStepMark::Done);
    release_tx.send(()).unwrap();
    assert!(matches!(admission.wait().unwrap(), BotAdmitOutcome::NotAdmitted));
    assert_eq!(marked.wait().unwrap(), BotPlanStepOutcome::Finished);

    f.shared.set_validator(Arc::new(|_bot, _proposal| Ok(())));
    approve(&f.plans, "b", request("p2", proposal(vec![connector_item()]))).wait().unwrap();
    let old_permit = f.plans.cover("b", check("replacement")).wait().unwrap().unwrap();
    let next = waiting(&f.plans, "b", request("p3", proposal(vec![connector_item()])));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let validates = Arc::new(AtomicUsize::new(0));
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        if validates.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        Ok(())
    }));
    let counter = Arc::clone(&effects);
    let old_admission = f.plans.admit(&old_permit, move || counter.fetch_add(1, Ordering::SeqCst));
    entered_rx.recv().unwrap();
    let replacing = f.plans.respond("b", "p3", BotPlanDecision::Approve);
    release_tx.send(()).unwrap();
    assert!(matches!(old_admission.wait().unwrap(), BotAdmitOutcome::NotAdmitted));
    assert_eq!(replacing.wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(next.wait().unwrap().status(), "approved");
    assert_eq!(effects.load(Ordering::SeqCst), 0);
}

/// ts: overlapping Stop and failed/irrelevant transitions always release their admission fences
#[test]
fn overlapping_stop_and_failed_irrelevant_transitions_always_release_their_admission_fences() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let permit = f.plans.cover("b", check("overlapping")).wait().unwrap().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let validates = Arc::new(AtomicUsize::new(0));
    f.shared.set_validator(Arc::new(move |_bot, _proposal| {
        if validates.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        Ok(())
    }));
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&effects);
    let admission = f.plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst));
    entered_rx.recv().unwrap();
    let stop1 = f.plans.respond("b", "p1", BotPlanDecision::Stop);
    let stop2 = f.plans.respond("b", "p1", BotPlanDecision::Stop);
    release_tx.send(()).unwrap();
    assert!(matches!(admission.wait().unwrap(), BotAdmitOutcome::NotAdmitted));
    assert_eq!(stop1.wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(stop2.wait().unwrap(), BotPlanRespondOutcome::NotWaiting);
    f.plans.respond("b", "missing", BotPlanDecision::Stop).wait().unwrap();
    assert_eq!(
        f.plans.mark_step("b", &ids(&["req-1"]), 8, BotPlanStepMark::Done).wait().unwrap(),
        BotPlanStepOutcome::NoPlan
    );
    let original_known = f.shared.known.lock().unwrap().clone();
    f.shared.set_known_fn(Arc::new(|_bot| Err(PlanError::new("inventory unavailable"))));
    let error = error_text(f.plans.respond("b", "missing", BotPlanDecision::Stop));
    assert!(error.contains("inventory unavailable"), "{error}");
    f.shared.set_known_fn(original_known);
    let next = waiting(&f.plans, "b", request("p2", proposal(vec![connector_item()])));
    f.shared.set_validator(Arc::new(|_bot, _proposal| Err(PlanError::new("stale proposal"))));
    let error = error_text(f.plans.respond("b", "p2", BotPlanDecision::Approve));
    assert!(error.contains("stale proposal"), "{error}");
    let waiter = next.wait().unwrap_err();
    assert!(waiter.message.contains("stale proposal"), "{}", waiter.message);
    f.shared.set_validator(Arc::new(|_bot, _proposal| Ok(())));
    approve(&f.plans, "b", request("p3", proposal(vec![connector_item()]))).wait().unwrap();
    let healthy = f.plans.cover("b", check("healthy")).wait().unwrap().unwrap();
    let counter = Arc::clone(&effects);
    let result = f.plans.admit(&healthy, move || counter.fetch_add(1, Ordering::SeqCst)).wait().unwrap();
    match result {
        BotAdmitOutcome::Admitted { started } => {
            started.wait().unwrap();
        }
        BotAdmitOutcome::NotAdmitted => panic!("expected a healthy admission"),
    }
    assert_eq!(effects.load(Ordering::SeqCst), 1, "no stale counter may fence the next plan");
}

/// ts: a production-minted Bot can approve, replay after restart and reserve its exact cap
#[test]
fn a_production_minted_bot_can_approve_replay_after_restart_and_reserve_its_exact_cap() {
    let dir = TempDir::new().unwrap();
    let bot_id = format!("bot:{}", RandomIds.uuid());
    let expected = bot_id.clone();
    let options = BotPlansOptions::new(
        dir.path(),
        move |id: &str| Ok(id == expected),
        |_bot: &str, _proposal: &BotPlanProposal| Ok(()),
        |_bot: &str, _plan_id: &str| {},
    )
    .with_now(|| 1000);
    let plans = create_bot_plans(options.clone());
    let restarted = create_bot_plans(options);
    let mut r = request("p1", proposal(vec![connector_item()]));
    r.bot_id = bot_id.clone();
    let result = plans.request(r.clone());
    assert_eq!(plans.current(&bot_id, None).wait().unwrap().unwrap().status, BotPlanStatus::Pending);
    assert_eq!(plans.respond(&bot_id, "p1", BotPlanDecision::Approve).wait().unwrap(), BotPlanRespondOutcome::Done);
    assert_eq!(
        result.wait().unwrap(),
        BotPlanRequestResult::Approved { fresh: true, expires_at: 1000 + BOT_PLAN_MAX_MS }
    );
    assert_eq!(
        restarted.request(r.clone()).wait().unwrap(),
        BotPlanRequestResult::Approved { fresh: false, expires_at: 1000 + BOT_PLAN_MAX_MS }
    );
    assert!(restarted.cover(&bot_id, check("production-first")).wait().unwrap().is_some());
    assert!(
        restarted.cover(&bot_id, check("production-first")).wait().unwrap().is_some(),
        "same durable identity reuses one reservation"
    );
    assert!(restarted.cover(&bot_id, check("production-second")).wait().unwrap().is_some());
    assert!(restarted.cover(&bot_id, check("production-over-cap")).wait().unwrap().is_none());
    assert_eq!(restarted.current(&bot_id, None).wait().unwrap().unwrap().items[0].used, Some(2));
    let file = bot_session_directory(dir.path(), &bot_id).join("plans.json");
    assert_eq!(read_json(&file)["plans"][0]["botId"], json!(bot_id));
    for invalid in [
        "../bot".to_owned(),
        "bot/../other".to_owned(),
        "bot\\other".to_owned(),
        "bot:\u{0}escape".to_owned(),
        "bot:\nnext".to_owned(),
        "bot:\u{202e}hidden".to_owned(),
        format!("bot:{}", "x".repeat(157)),
    ] {
        let mut bad = r.clone();
        bad.bot_id = invalid;
        let error = error_text(plans.request(bad));
        assert!(error.contains("Invalid plan request"), "{error}");
    }
}

/// ts: a delivery deadline limits stored approval and cannot be renewed by replay
#[test]
fn a_delivery_deadline_limits_stored_approval_and_cannot_be_renewed_by_replay() {
    let f = Fixture::new();
    let mut r = request("p1", proposal(vec![connector_item()]));
    r.deadline = Some(1100);
    let result = approve(&f.plans, "b", r.clone()).wait().unwrap();
    assert_eq!(result, BotPlanRequestResult::Approved { fresh: true, expires_at: 1100 });
    let restarted = f.restart();
    assert_eq!(
        restarted.request(r.clone()).wait().unwrap(),
        BotPlanRequestResult::Approved { fresh: false, expires_at: 1100 }
    );
    let mut renewed = r.clone();
    renewed.deadline = Some(1200);
    assert!(error_text(restarted.request(renewed)).to_lowercase().contains("identity"));
    f.set_time(1099);
    assert!(restarted.cover("b", check("before-delivery-deadline")).wait().unwrap().is_some());
    f.set_time(1100);
    assert!(restarted.cover("b", check("at-delivery-deadline")).wait().unwrap().is_none());
    assert_eq!(restarted.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Expired);
    assert_eq!(restarted.request(r).wait().unwrap(), BotPlanRequestResult::Ended);
}

/// ts: a delivery deadline reached while a plan waits cannot publish approval
#[test]
fn a_delivery_deadline_reached_while_a_plan_waits_cannot_publish_approval() {
    let f = Fixture::new();
    let mut r = request("p1", proposal(vec![connector_item()]));
    r.deadline = Some(1100);
    let w = waiting(&f.plans, "b", r);
    f.set_time(1100);
    assert_eq!(f.plans.respond("b", "p1", BotPlanDecision::Approve).wait().unwrap(), BotPlanRespondOutcome::NotWaiting);
    assert_eq!(w.wait().unwrap(), BotPlanRequestResult::Ended);
    assert_eq!(f.plans.current("b", None).wait().unwrap(), None);
    assert!(std::fs::metadata(f.file()).is_err());
}

/// ts: a queued Stop prevents fresh folder installation while its store read awaits
#[test]
fn a_queued_stop_prevents_fresh_folder_installation_while_its_store_read_awaits() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let hold = Arc::new(AtomicBool::new(true));
    f.shared.set_known_fn(Arc::new(move |_bot| {
        if hold.swap(false, Ordering::SeqCst) {
            entered_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        Ok(true)
    }));
    let installations = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&installations);
    let installation = f.plans.grant_fresh_access("b", "p1", move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    entered_rx.recv().unwrap();
    let stop = f.plans.respond("b", "p1", BotPlanDecision::Stop);
    release_tx.send(()).unwrap();
    assert_eq!(installation.wait().unwrap(), false);
    stop.wait().unwrap();
    assert_eq!(installations.load(Ordering::SeqCst), 0);
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Stopped);
}

/// ts: fresh folder installation revalidates captured plan binding before applying authority
#[test]
fn fresh_folder_installation_revalidates_captured_plan_binding_before_applying_authority() {
    let f = Fixture::new();
    approve(&f.plans, "b", request("p1", proposal(vec![connector_item()]))).wait().unwrap();
    f.shared.set_validator(Arc::new(|_bot, _proposal| Err(PlanError::new("Provider or effective rules changed"))));
    let error = error_text(f.plans.grant_fresh_access("b", "p1", || Ok(())));
    assert!(error.contains("effective rules changed"), "{error}");
    assert_eq!(f.plans.current("b", None).wait().unwrap().unwrap().status, BotPlanStatus::Stopped);
    assert_eq!(f.revoked(), vec!["p1".to_owned()]);
}
