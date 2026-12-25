//! port-of: main/services/bot-routine-proposals.test.ts

use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::routine_proposals::{
    BOT_EVENT_ROUTINES_MAX, BOT_ROUTINE_PROPOSAL_ENTRY_KIND, BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND,
    BOT_ROUTINE_PROPOSALS_FILE, BotRoutineProposalInput, BotRoutineProposalRespondInput, BotRoutineProposalService,
    BotRoutineProposalServiceDeps, BotRoutineProposeResult, BotRoutineReviseResult, CreatedEventRoutineRef,
    CreatedRoutineRef, ProposalConversationEntry, ProposalEventRoutinesPort, ProposalScheduledRoutinesPort,
    ProposalSuggestionBudgetPort, RoutineChangeOutcome, RoutineDefinition, parse_bot_routine_proposal_respond,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

#[allow(dead_code)]
#[derive(Clone)]
struct StoredRoutine {
    id: String,
    bot_id: String,
    name: String,
    prompt: String,
    schedule: Value,
    timezone: String,
    source_proposal_id: String,
}

#[allow(dead_code)]
#[derive(Clone)]
struct StoredEventRoutine {
    id: String,
    bot_id: String,
    name: String,
    prompt: String,
    trigger: Value,
    source_proposal_id: String,
    token: Option<String>,
}

struct SharedProposalHarness {
    routines: Mutex<Vec<StoredRoutine>>,
    event_routines: Mutex<Vec<StoredEventRoutine>>,
    entries: Mutex<HashMap<String, Vec<ProposalConversationEntry>>>,
    settled_events: Mutex<Vec<(String, String, String)>>,
    revised_events: Mutex<Vec<(String, String, String)>>,
    fail_next_append: AtomicBool,
    session_append_calls: AtomicUsize,
    owner_asked: AtomicBool,
    daily_budget_used: AtomicUsize,
    daily_budget_limit: AtomicUsize,
    next_id: AtomicUsize,
    clock: AtomicI64,
}

struct SchedPort(Arc<SharedProposalHarness>);
impl ProposalScheduledRoutinesPort for SchedPort {
    fn create(
        &self,
        bot_id: &str,
        name: &str,
        prompt: &str,
        schedule: &Value,
        timezone: &str,
        source_proposal_id: &str,
    ) -> Result<CreatedRoutineRef, String> {
        let mut g = self.0.routines.lock().unwrap();
        if let Some(ex) = g.iter().find(|r| r.bot_id == bot_id && r.source_proposal_id == source_proposal_id) {
            return Ok(CreatedRoutineRef { id: ex.id.clone() });
        }
        let id = format!("sched-{}", self.0.next_id.fetch_add(1, Ordering::SeqCst));
        g.push(StoredRoutine {
            id: id.clone(),
            bot_id: bot_id.into(),
            name: name.into(),
            prompt: prompt.into(),
            schedule: schedule.clone(),
            timezone: timezone.into(),
            source_proposal_id: source_proposal_id.into(),
        });
        Ok(CreatedRoutineRef { id })
    }
    fn find_by_source_proposal(&self, bot_id: &str, proposal_id: &str) -> Result<Option<CreatedRoutineRef>, String> {
        Ok(self
            .0
            .routines
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.bot_id == bot_id && r.source_proposal_id == proposal_id)
            .map(|r| CreatedRoutineRef { id: r.id.clone() }))
    }
    // Cards that change a routine are tested over the real services, in aiden-bot-runtime.
    fn definition(&self, _: &str, _: &str) -> Result<Option<RoutineDefinition>, String> {
        Ok(None)
    }
    fn change(
        &self,
        _: &str,
        _: &str,
        _: &RoutineDefinition,
        _: &RoutineDefinition,
    ) -> Result<RoutineChangeOutcome, String> {
        Ok(RoutineChangeOutcome::Gone)
    }
}

struct EventPort(Arc<SharedProposalHarness>);
impl ProposalEventRoutinesPort for EventPort {
    fn create(
        &self,
        bot_id: &str,
        name: &str,
        prompt: &str,
        trigger: &Value,
        source_proposal_id: &str,
    ) -> Result<CreatedEventRoutineRef, String> {
        let mut g = self.0.event_routines.lock().unwrap();
        if let Some(ex) = g.iter().find(|r| r.bot_id == bot_id && r.source_proposal_id == source_proposal_id) {
            return Ok(CreatedEventRoutineRef { id: ex.id.clone(), token: None });
        }
        let id = format!("ev-{}", self.0.next_id.fetch_add(1, Ordering::SeqCst));
        let token = if trigger.get("kind").and_then(Value::as_str) == Some("webhook") {
            Some(format!("tok-{id}"))
        } else {
            None
        };
        g.push(StoredEventRoutine {
            id: id.clone(),
            bot_id: bot_id.into(),
            name: name.into(),
            prompt: prompt.into(),
            trigger: trigger.clone(),
            source_proposal_id: source_proposal_id.into(),
            token: token.clone(),
        });
        Ok(CreatedEventRoutineRef { id, token })
    }
    fn find_by_source_proposal(&self, bot_id: &str, proposal_id: &str) -> Result<Option<CreatedRoutineRef>, String> {
        Ok(self
            .0
            .event_routines
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.bot_id == bot_id && r.source_proposal_id == proposal_id)
            .map(|r| CreatedRoutineRef { id: r.id.clone() }))
    }
    fn count(&self, bot_id: &str) -> Result<usize, String> {
        Ok(self.0.event_routines.lock().unwrap().iter().filter(|r| r.bot_id == bot_id).count())
    }
}

struct BudgetPort(Arc<SharedProposalHarness>);
impl ProposalSuggestionBudgetPort for BudgetPort {
    fn offer(
        &self,
        _bot_id: &str,
        _kind: &str,
        always: bool,
        show: &mut dyn FnMut() -> Result<bool, String>,
    ) -> Result<bool, String> {
        let used = self.0.daily_budget_used.load(Ordering::SeqCst);
        let limit = self.0.daily_budget_limit.load(Ordering::SeqCst);
        if !always && used >= limit {
            return Ok(false);
        }
        if show()? {
            self.0.daily_budget_used.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

struct ProposalFixture {
    tmp: TempDir,
    st: Arc<SharedProposalHarness>,
    service: BotRoutineProposalService,
}

impl ProposalFixture {
    fn new(with_budget: bool) -> Self {
        let tmp = TempDir::new().unwrap();
        let st = Arc::new(SharedProposalHarness {
            routines: Mutex::new(Vec::new()),
            event_routines: Mutex::new(Vec::new()),
            entries: Mutex::new(HashMap::new()),
            settled_events: Mutex::new(Vec::new()),
            revised_events: Mutex::new(Vec::new()),
            fail_next_append: AtomicBool::new(false),
            session_append_calls: AtomicUsize::new(0),
            owner_asked: AtomicBool::new(true),
            daily_budget_used: AtomicUsize::new(0),
            daily_budget_limit: AtomicUsize::new(3),
            next_id: AtomicUsize::new(1),
            clock: AtomicI64::new(1_800_000_000_000),
        });
        let dir = tmp.path().to_path_buf();
        let s1 = st.clone();
        let s2 = st.clone();
        let s3 = st.clone();
        let s4 = st.clone();
        let s5 = st.clone();
        let s6 = st.clone();
        let s7 = st.clone();
        let service = BotRoutineProposalService::new(BotRoutineProposalServiceDeps {
            profile_dir: Arc::new(move || dir.clone()),
            routines: Arc::new(SchedPort(st.clone())),
            event_routines: Some(Arc::new(EventPort(st.clone()))),
            default_timezone: Arc::new(|| "UTC".into()),
            append_entry: Arc::new(move |bot_id, kind, data| {
                s1.session_append_calls.fetch_add(1, Ordering::SeqCst);
                if s1.fail_next_append.swap(false, Ordering::SeqCst) {
                    return Err("append failed".into());
                }
                s1.entries
                    .lock()
                    .unwrap()
                    .entry(bot_id.to_owned())
                    .or_default()
                    .push(ProposalConversationEntry { kind: kind.into(), data });
                Ok(())
            }),
            conversation_entries: Arc::new(move |bot_id| {
                Ok(s2.entries.lock().unwrap().get(bot_id).cloned().unwrap_or_default())
            }),
            on_settled: Some(Arc::new(move |b, p, st_str| {
                s3.settled_events.lock().unwrap().push((b.into(), p.into(), st_str.into()));
            })),
            on_revised: Some(Arc::new(move |b, old, rep| {
                s4.revised_events.lock().unwrap().push((b.into(), old.into(), rep.proposal_id.clone()));
            })),
            suggestion_budget: if with_budget { Some(Arc::new(BudgetPort(st.clone()))) } else { None },
            owner_asked: Some(Arc::new(move |_| s5.owner_asked.load(Ordering::SeqCst))),
            now: Arc::new(move || s6.clock.load(Ordering::SeqCst)),
            new_id: Arc::new(move || uuid(s7.next_id.fetch_add(1, Ordering::SeqCst) as u32)),
        });
        Self { tmp, st, service }
    }

    fn daily_input(&self, name: &str) -> BotRoutineProposalInput {
        BotRoutineProposalInput {
            name: name.into(),
            prompt: format!("Run {name}."),
            schedule: Some(json!({ "kind": "daily", "time": "09:00" })),
            ..Default::default()
        }
    }

    fn propose_ok(&self, name: &str) -> String {
        match self.service.propose("bot-1", self.daily_input(name)).unwrap() {
            BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
            other => panic!("expected ok, got {other:?}"),
        }
    }

    fn dismiss(&self, pid: &str, reason: Option<&str>) {
        self.service
            .respond(BotRoutineProposalRespondInput {
                bot_id: "bot-1".into(),
                proposal_id: pid.into(),
                decision: "dismiss".into(),
                reason: reason.map(str::to_owned),
                settled_by: None,
            })
            .unwrap();
    }

    fn accept(&self, pid: &str) -> aiden_bots::routine_proposals::BotRoutineProposalRespondResult {
        self.service
            .respond(BotRoutineProposalRespondInput {
                bot_id: "bot-1".into(),
                proposal_id: pid.into(),
                decision: "accept".into(),
                reason: None,
                settled_by: None,
            })
            .unwrap()
    }
}

/// ts: a proposal is validated like a routine, shows one card, and at most two wait at once
#[test]
fn a_proposal_is_validated_like_a_routine_shows_one_card_and_at_most_two_wait_at_once() {
    let f = ProposalFixture::new(false);
    let bad = f
        .service
        .propose(
            "bot-1",
            BotRoutineProposalInput {
                name: " ".into(),
                prompt: "x".into(),
                schedule: Some(json!({ "kind": "daily", "time": "09:00" })),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(bad, BotRoutineProposeResult::Err { code, .. } if code == "invalid"));

    let meal_plan = || BotRoutineProposalInput {
        name: "Weekly meal plan".into(),
        prompt: "Plan this week's meals.".into(),
        schedule: Some(json!({ "kind": "weekly", "days": [0], "time": "09:00" })),
        ..Default::default()
    };
    for (input, refusal) in [
        (
            BotRoutineProposalInput { schedule: Some(json!({ "kind": "hourly" })), ..meal_plan() },
            "Invalid routine schedule.",
        ),
        (
            BotRoutineProposalInput { reason: Some("x".repeat(281)), ..meal_plan() },
            "The reason is at most 280 characters.",
        ),
        (BotRoutineProposalInput { name: "x".repeat(121), ..meal_plan() }, "Invalid routine name."),
        (BotRoutineProposalInput { prompt: "x".repeat(32 * 1024 + 1), ..meal_plan() }, "Invalid routine message."),
        (
            BotRoutineProposalInput { trigger: Some(json!({ "kind": "webhook" })), ..meal_plan() },
            "Give a schedule or a trigger, not both.",
        ),
    ] {
        let refused = f.service.propose("bot-1", input).unwrap();
        assert!(
            matches!(&refused, BotRoutineProposeResult::Err { code, error, .. } if code == "invalid" && error == refusal),
            "{refused:?}"
        );
    }
    assert!(f.st.entries.lock().unwrap().is_empty(), "a rejected proposal shows nothing");

    let reason = Some("You plan every Sunday.".into());
    let p1 = match f.service.propose("bot-1", BotRoutineProposalInput { reason, ..meal_plan() }).unwrap() {
        BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        f.st.entries.lock().unwrap()["bot-1"][0].data,
        json!({
            "proposalId": p1,
            "name": "Weekly meal plan",
            "prompt": "Plan this week's meals.",
            "schedule": { "kind": "weekly", "days": [0], "time": "09:00" },
            "timezone": "UTC",
            "label": "Every Sunday at 9:00 AM",
            "reason": "You plan every Sunday.",
        })
    );
    assert_eq!(f.service.pending("bot-1").unwrap()[0].label, "Every Sunday at 9:00 AM · UTC");
    let p2 = f.propose_ok("Evening check");
    assert_ne!(p1, p2);
    assert_eq!(f.service.pending_count("bot-1").unwrap(), 2);
    let entries = f.st.entries.lock().unwrap();
    let cards: Vec<_> =
        entries.get("bot-1").unwrap().iter().filter(|e| e.kind == BOT_ROUTINE_PROPOSAL_ENTRY_KIND).collect();
    assert_eq!(cards.len(), 2);
    drop(entries);

    let third = f.service.propose("bot-1", f.daily_input("Third")).unwrap();
    assert!(matches!(third, BotRoutineProposeResult::Err { code, .. } if code == "too_many_pending"));
    assert_eq!(f.st.entries.lock().unwrap()["bot-1"].len(), 2);

    // Answering one frees a slot.
    f.dismiss(&p1, None);
    f.propose_ok("Third");
}

/// ts: two devices accepting at once create one routine and both get the same answer
#[test]
fn two_devices_accepting_at_once_create_one_routine_and_both_get_the_same_answer() {
    let f = ProposalFixture::new(false);
    let pid = f.propose_ok("Morning brief");
    let svc1 = f.service.clone();
    let svc2 = f.service.clone();
    let p1 = pid.clone();
    let p2 = pid.clone();
    let t1 = std::thread::spawn(move || {
        svc1.respond(BotRoutineProposalRespondInput {
            bot_id: "bot-1".into(),
            proposal_id: p1,
            decision: "accept".into(),
            reason: None,
            settled_by: None,
        })
        .unwrap()
    });
    let t2 = std::thread::spawn(move || {
        svc2.respond(BotRoutineProposalRespondInput {
            bot_id: "bot-1".into(),
            proposal_id: p2,
            decision: "accept".into(),
            reason: None,
            settled_by: None,
        })
        .unwrap()
    });
    let r1 = t1.join().unwrap();
    let r2 = t2.join().unwrap();
    assert_eq!(r1.status, "accepted");
    assert_eq!(r2.status, "accepted");
    assert_eq!(r1.routine_id, r2.routine_id);
    assert_eq!(f.st.routines.lock().unwrap().len(), 1);
    let statuses: Vec<Value> = f.st.entries.lock().unwrap()["bot-1"]
        .iter()
        .filter(|entry| entry.kind == BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND)
        .map(|entry| entry.data.clone())
        .collect();
    assert_eq!(statuses, [json!({ "proposalId": pid, "status": "accepted", "routineId": r1.routine_id })]);
    // A later Not now cannot undo an accepted card.
    let late = f
        .service
        .respond(BotRoutineProposalRespondInput {
            bot_id: "bot-1".into(),
            proposal_id: pid,
            decision: "dismiss".into(),
            reason: None,
            settled_by: None,
        })
        .unwrap();
    assert_eq!(late, r1);
}

/// ts: accepting a one-time wake-up proposal saves a single fire in the Bot's chat
#[test]
fn accepting_a_one_time_wake_up_proposal_saves_a_single_fire_in_the_bots_chat() {
    let f = ProposalFixture::new(false);
    let res = f
        .service
        .propose(
            "bot-1",
            BotRoutineProposalInput {
                name: "Reminder".into(),
                prompt: "Follow up on launch.".into(),
                schedule: Some(json!({ "kind": "once", "date": "2027-01-02", "time": "10:00" })),
                ..Default::default()
            },
        )
        .unwrap();
    let pid = match res {
        BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
        other => panic!("{other:?}"),
    };
    let ans = f.accept(&pid);
    assert_eq!(ans.status, "accepted");
    let created = &f.st.routines.lock().unwrap()[0];
    assert_eq!(created.schedule["kind"], "once");
    assert_eq!(created.source_proposal_id, pid);
}

/// ts: Not now records a status entry and creates nothing
#[test]
fn not_now_records_a_status_entry_and_creates_nothing() {
    let f = ProposalFixture::new(false);
    let pid = f.propose_ok("Briefing");
    f.dismiss(&pid, None);
    assert!(f.st.routines.lock().unwrap().is_empty());
    let entries = f.st.entries.lock().unwrap();
    let statuses: Vec<_> =
        entries.get("bot-1").unwrap().iter().filter(|e| e.kind == BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND).collect();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].data, json!({ "proposalId": pid, "status": "dismissed" }));
}

/// ts: the respond IPC payload is parsed strictly
#[test]
fn the_respond_ipc_payload_is_parsed_strictly() {
    let valid_id = uuid(1);
    let parsed = parse_bot_routine_proposal_respond(&json!({
        "botId": "bot-1",
        "proposalId": valid_id.to_uppercase(),
        "decision": "accept"
    }))
    .unwrap();
    assert_eq!(parsed.proposal_id, valid_id);
    assert!(
        parse_bot_routine_proposal_respond(
            &json!({ "botId": "bot-1", "proposalId": "not-a-uuid", "decision": "accept" })
        )
        .is_err()
    );
    assert!(
        parse_bot_routine_proposal_respond(
            &json!({ "botId": "bot-1", "proposalId": valid_id, "decision": "accept", "extra": 1 })
        )
        .is_err()
    );
    assert!(
        parse_bot_routine_proposal_respond(
            &json!({ "botId": "../escape", "proposalId": valid_id, "decision": "accept" })
        )
        .is_err()
    );
}

/// ts: Add routine schedules the card the person saw, not a rewritten proposals file
#[test]
fn add_routine_schedules_the_card_the_person_saw_not_a_rewritten_proposals_file() {
    let f = ProposalFixture::new(false);
    let pid = f.propose_ok("Original Name");
    // Tamper with routine-proposals.json on disk (simulating a Full-access shell edit)
    let file = aiden_bots::issues::store::bot_session_directory(f.tmp.path(), "bot-1")
        .unwrap()
        .join(BOT_ROUTINE_PROPOSALS_FILE);
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    doc["proposals"][0]["name"] = json!("Tampered Name");
    doc["proposals"][0]["prompt"] = json!("Tampered prompt!");
    doc["proposals"][0]["schedule"] = json!({ "kind": "daily", "time": "03:00" });
    fs::write(&file, doc.to_string()).unwrap();

    f.accept(&pid);
    let created = f.st.routines.lock().unwrap()[0].clone();
    assert_eq!(created.name, "Original Name");
    assert_eq!(created.prompt, "Run Original Name.");
    assert_eq!(created.schedule, json!({ "kind": "daily", "time": "09:00" }));

    // A card that is no longer in the conversation cannot be accepted.
    let hidden = f.propose_ok("Second");
    f.st.entries.lock().unwrap().get_mut("bot-1").unwrap().retain(|entry| entry.data["proposalId"] != hidden);
    let refused = f.service.respond(BotRoutineProposalRespondInput {
        bot_id: "bot-1".into(),
        proposal_id: hidden,
        decision: "accept".into(),
        reason: None,
        settled_by: None,
    });
    assert_eq!(refused.unwrap_err(), "This routine suggestion is no longer available.");
    assert_eq!(f.st.routines.lock().unwrap().len(), 1);
}

/// ts: a dismissal keeps its reason, and recentDecisions lists it
#[test]
fn a_dismissal_keeps_its_reason_and_recent_decisions_lists_it() {
    let f = ProposalFixture::new(false);
    let pid = f.propose_ok("Briefing");
    f.dismiss(&pid, Some("already_have"));
    let recent = f.service.recent_decisions("bot-1").unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].status, "dismissed");
    assert_eq!(recent[0].reason.as_deref(), Some("already_have"));
}

/// ts: the same name declined within 30 days is refused, loosely matched
#[test]
fn the_same_name_declined_within_30_days_is_refused_loosely_matched() {
    let f = ProposalFixture::new(false);
    let p = f.propose_ok("Morning   Brief");
    f.dismiss(&p, None);
    let dup = f.service.propose("bot-1", f.daily_input("  morning brief ")).unwrap();
    assert!(matches!(dup, BotRoutineProposeResult::Err { code, .. } if code == "declined_before"));
    f.st.clock.fetch_add(31 * 86_400_000, Ordering::SeqCst);
    f.propose_ok("Morning brief");
}

/// ts: recentDecisions lists at most 10, newest first
#[test]
fn recent_decisions_lists_at_most_10_newest_first() {
    let f = ProposalFixture::new(false);
    for i in 0..12 {
        let p = f.propose_ok(&format!("Routine {i}"));
        f.accept(&p);
        f.st.clock.fetch_add(1_000, Ordering::SeqCst);
    }
    let recent = f.service.recent_decisions("bot-1").unwrap();
    assert_eq!(recent.len(), 10);
    assert_eq!(recent[0].name, "Routine 11");
    assert_eq!(recent[9].name, "Routine 2");
}

/// ts: the respond parser takes a reason only with dismiss
#[test]
fn the_respond_parser_takes_a_reason_only_with_dismiss() {
    let id = uuid(1);
    assert!(
        parse_bot_routine_proposal_respond(
            &json!({ "botId": "bot-1", "proposalId": id, "decision": "accept", "reason": "not_useful" })
        )
        .is_err()
    );
    assert!(
        parse_bot_routine_proposal_respond(
            &json!({ "botId": "bot-1", "proposalId": id, "decision": "dismiss", "reason": "not_useful" })
        )
        .is_ok()
    );
    assert!(
        parse_bot_routine_proposal_respond(
            &json!({ "botId": "bot-1", "proposalId": id, "decision": "dismiss", "reason": "bogus" })
        )
        .is_err()
    );
}

/// ts: a requested routine gets past a same-name decline but never past cooling off
#[test]
fn a_requested_routine_gets_past_a_same_name_decline_but_never_past_cooling_off() {
    let f = ProposalFixture::new(false);
    let p1 = f.propose_ok("Digest");
    f.dismiss(&p1, None);
    let mut req = f.daily_input("Digest");
    req.requested = true;
    let p2 = match f.service.propose("bot-1", req).unwrap() {
        BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
        other => panic!("{other:?}"),
    };
    f.dismiss(&p2, None);
    let p3 = f.propose_ok("Other");
    f.dismiss(&p3, None);

    let mut req_during_cool = f.daily_input("Fresh");
    req_during_cool.requested = true;
    let res = f.service.propose("bot-1", req_during_cool).unwrap();
    assert!(matches!(res, BotRoutineProposeResult::Err { code, .. } if code == "cooling_off"));
    let follow_up = BotRoutineProposalInput { host_follow_up: true, ..f.daily_input("Fresh") };
    assert!(
        matches!(f.service.propose("bot-1", follow_up).unwrap(), BotRoutineProposeResult::Ok { .. }),
        "a follow-up the host queued for a promise still gets its card"
    );
}

/// ts: follow-ups the host dismissed when they expired never count as declines
#[test]
fn follow_ups_the_host_dismissed_when_they_expired_never_count_as_declines() {
    let f = ProposalFixture::new(false);
    for i in 0..4 {
        let mut inp = f.daily_input(&format!("FollowUp {i}"));
        inp.host_follow_up = true;
        let pid = match f.service.propose("bot-1", inp).unwrap() {
            BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
            other => panic!("{other:?}"),
        };
        f.service
            .respond(BotRoutineProposalRespondInput {
                bot_id: "bot-1".into(),
                proposal_id: pid,
                decision: "dismiss".into(),
                reason: None,
                settled_by: Some("host".into()),
            })
            .unwrap();
    }
    assert!(matches!(
        f.service.propose("bot-1", f.daily_input("FollowUp 0")).unwrap(),
        BotRoutineProposeResult::Ok { .. }
    ));
}

/// ts: a trigger card adds an event routine on Add routine, and its link token reaches only that first answer
#[test]
fn a_trigger_card_adds_an_event_routine_on_add_routine_and_its_link_token_reaches_only_that_first_answer() {
    let f = ProposalFixture::new(false);
    for bad in [
        json!({ "kind": "webhook", "url": "https://example.com" }),
        json!({ "kind": "file_change", "folder": "../outside" }),
    ] {
        let input = BotRoutineProposalInput {
            name: "Webhook".into(),
            prompt: "Handle hook.".into(),
            trigger: Some(bad),
            ..Default::default()
        };
        let refused = f.service.propose("bot-1", input).unwrap();
        assert!(matches!(refused, BotRoutineProposeResult::Err { code, .. } if code == "invalid"));
    }
    assert!(f.st.entries.lock().unwrap().is_empty());
    let res = f
        .service
        .propose(
            "bot-1",
            BotRoutineProposalInput {
                name: "Webhook".into(),
                prompt: "Handle hook.".into(),
                trigger: Some(json!({ "kind": "webhook" })),
                ..Default::default()
            },
        )
        .unwrap();
    let pid = match res {
        BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        f.st.entries.lock().unwrap()["bot-1"][0].data,
        json!({
            "proposalId": pid,
            "name": "Webhook",
            "prompt": "Handle hook.",
            "trigger": { "kind": "webhook" },
            "label": "When this routine's link is called",
        })
    );
    let first = f.accept(&pid);
    assert_eq!(first.status, "accepted");
    let token = first.token.clone().unwrap();
    assert!(f.st.routines.lock().unwrap().is_empty(), "no scheduled routine is made");
    let shown = f.st.entries.lock().unwrap()["bot-1"].iter().map(|entry| entry.data.to_string()).collect::<String>();
    assert!(!shown.contains(&token), "the conversation never holds the token");
    let second = f.accept(&pid);
    assert_eq!(second.status, "accepted");
    assert_eq!(second.routine_id, first.routine_id);
    assert!(second.token.is_none());
}

/// ts: a trigger proposal is refused once the Bot keeps as many event routines as it can
#[test]
fn a_trigger_proposal_is_refused_once_the_bot_keeps_as_many_event_routines_as_it_can() {
    let f = ProposalFixture::new(false);
    for i in 0..BOT_EVENT_ROUTINES_MAX {
        f.st.event_routines.lock().unwrap().push(StoredEventRoutine {
            id: format!("ev-{i}"),
            bot_id: "bot-1".into(),
            name: format!("E{i}"),
            prompt: "p".into(),
            trigger: json!({ "kind": "webhook" }),
            source_proposal_id: format!("sp-{i}"),
            token: None,
        });
    }
    let res = f
        .service
        .propose(
            "bot-1",
            BotRoutineProposalInput {
                name: "Overflow".into(),
                prompt: "p".into(),
                trigger: Some(json!({ "kind": "webhook" })),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(res, BotRoutineProposeResult::Err { code, .. } if code == "invalid"));
    f.propose_ok("A schedule card is still fine");
}

/// ts: revising a waiting card replaces it without taking another slot, and only a waiting card can be revised
#[test]
fn revising_a_waiting_card_replaces_it_without_taking_another_slot_and_only_a_waiting_card_can_be_revised() {
    let f = ProposalFixture::new(false);
    let p1 = f.propose_ok("First");
    let p2 = f.propose_ok("Second");
    assert_eq!(f.service.pending_count("bot-1").unwrap(), 2);

    let rev = f.service.revise("bot-1", &p1, f.daily_input("First revised")).unwrap();
    let new_id = match rev {
        BotRoutineReviseResult::Ok { proposal, replaced } => {
            assert_eq!(replaced, p1);
            proposal.proposal_id
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(f.service.pending_count("bot-1").unwrap(), 2);
    assert!(
        f.service
            .respond(BotRoutineProposalRespondInput {
                bot_id: "bot-1".into(),
                proposal_id: p1.clone(),
                decision: "accept".into(),
                reason: None,
                settled_by: None
            })
            .is_err()
    );

    assert!(f.service.recent_decisions("bot-1").unwrap().is_empty(), "a replaced card is not a decline");
    assert_eq!(*f.st.revised_events.lock().unwrap(), [("bot-1".to_owned(), p1.clone(), new_id.clone())]);
    let replaced = f.st.entries.lock().unwrap()["bot-1"].last().unwrap().data.clone();
    assert_eq!(replaced, json!({ "proposalId": p1, "status": "dismissed", "supersededBy": new_id }));
    f.dismiss(&p2, None);
    for (id, name, refusal) in [
        (p1.as_str(), "Again", "not_pending"),
        (p2.as_str(), "Again", "not_pending"),
        (uuid(999_999).as_str(), "Again", "not_found"),
        // Renaming a waiting card into one the person just turned down is a new idea.
        (new_id.as_str(), " second", "declined_before"),
    ] {
        f.st.owner_asked.store(false, Ordering::SeqCst);
        let refused = f.service.revise("bot-1", id, f.daily_input(name)).unwrap();
        assert!(matches!(&refused, BotRoutineReviseResult::Err { code, .. } if code == refusal), "{refused:?}");
    }

    f.accept(&new_id);
    let rev_settled = f.service.revise("bot-1", &new_id, f.daily_input("Too late")).unwrap();
    assert!(matches!(rev_settled, BotRoutineReviseResult::Err { code, .. } if code == "not_pending"));
}

/// rust-only: a card remembers on disk whether it was written after outside content, and rewriting one
/// never makes it clean: the Bot may have copied the old text (DECISIONS item 33). A file Electron wrote
/// says nothing about it, which is not clean
#[test]
fn a_card_written_after_outside_content_never_becomes_clean() {
    let f = ProposalFixture::new(false);
    let read = |read_outside, name: &str| BotRoutineProposalInput { read_outside, ..f.daily_input(name) };
    for (before, after, kept) in [
        (Some(false), Some(false), Some(false)),
        (Some(false), Some(true), Some(true)),
        (Some(true), Some(false), Some(true)),
        (None, Some(false), None),
    ] {
        let first = match f.service.propose("bot-1", read(before, "First")).unwrap() {
            BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
            other => panic!("{other:?}"),
        };
        assert_eq!(f.service.pending("bot-1").unwrap()[0].read_outside, before);
        let revised = f.service.revise("bot-1", &first, read(after, "Second")).unwrap();
        assert!(matches!(revised, BotRoutineReviseResult::Ok { .. }), "{revised:?}");
        let folder = aiden_bots::issues::store::bot_session_directory(f.tmp.path(), "bot-1").unwrap();
        let raw = fs::read_to_string(folder.join(BOT_ROUTINE_PROPOSALS_FILE)).unwrap();
        let saved: Value = serde_json::from_str(&raw).unwrap();
        let on_disk = saved["proposals"].as_array().unwrap().last().unwrap().get("readOutside").cloned();
        assert_eq!(on_disk, kept.map(Value::Bool), "{before:?} then {after:?}");
        let pending = f.service.pending("bot-1").unwrap();
        assert_eq!((pending.len(), pending[0].read_outside), (1, kept), "{before:?} then {after:?}");
        f.accept(&pending[0].proposal_id);
        assert_eq!(f.service.recent_decisions("bot-1").unwrap()[0].read_outside, kept);
        f.st.clock.fetch_add(86_400_000, Ordering::SeqCst);
    }
}

/// ts: an event routine an interrupted Add routine already made settles its card as accepted, with no second link
#[test]
fn an_event_routine_an_interrupted_add_routine_already_made_settles_its_card_as_accepted_with_no_second_link() {
    let f = ProposalFixture::new(false);
    let res = f
        .service
        .propose(
            "bot-1",
            BotRoutineProposalInput {
                name: "Hook".into(),
                prompt: "Run hook.".into(),
                trigger: Some(json!({ "kind": "webhook" })),
                ..Default::default()
            },
        )
        .unwrap();
    let pid = match res {
        BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
        other => panic!("{other:?}"),
    };
    f.st.event_routines.lock().unwrap().push(StoredEventRoutine {
        id: "ev-pre".into(),
        bot_id: "bot-1".into(),
        name: "Hook".into(),
        prompt: "Run hook.".into(),
        trigger: json!({ "kind": "webhook" }),
        source_proposal_id: pid.clone(),
        token: Some("tok-orig".into()),
    });
    let ans = f.accept(&pid);
    assert_eq!(ans.status, "accepted");
    assert_eq!(ans.routine_id.as_deref(), Some("ev-pre"));
    assert!(ans.token.is_none());
}

/// Rust-only: the file is private, and one broken record never takes the others with it.
#[test]
fn stored_proposals_are_private_and_read_one_record_at_a_time() {
    use std::os::unix::fs::PermissionsExt;
    let f = ProposalFixture::new(false);
    let kept = f.propose_ok("Kept");
    let file = aiden_bots::issues::store::bot_session_directory(f.tmp.path(), "bot-1")
        .unwrap()
        .join(BOT_ROUTINE_PROPOSALS_FILE);
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let records = doc["proposals"].as_array_mut().unwrap();
    records[0]["reason"] = json!(7);
    let mut broken = records[0].clone();
    broken["proposalId"] = json!(uuid(800));
    broken["trigger"] = json!({ "kind": "webhook" });
    records.push(broken);
    records.push(json!({ "proposalId": 4 }));
    fs::write(&file, doc.to_string()).unwrap();
    let pending: Vec<String> = f.service.pending("bot-1").unwrap().into_iter().map(|p| p.proposal_id).collect();
    assert_eq!(pending, [kept]);
}

/// ts: pre-upgrade pending URL watch cards without agentProposed still match shownProposal and save agentProposed: true
#[test]
fn pre_upgrade_pending_url_watch_cards_without_agent_proposed_still_match_shown_proposal_and_save_agent_proposed_true()
{
    let f = ProposalFixture::new(false);
    let res = f
        .service
        .propose(
            "bot-1",
            BotRoutineProposalInput {
                name: "Legacy Watch".into(),
                prompt: "Check legacy.".into(),
                trigger: Some(
                    json!({ "kind": "watch", "source": { "type": "url", "url": "https://example.com/feed" }, "everyMinutes": 15 }),
                ),
                ..Default::default()
            },
        )
        .unwrap();
    let pid = match res {
        BotRoutineProposeResult::Ok { proposal } => proposal.proposal_id,
        other => panic!("{other:?}"),
    };
    // Strip agentProposed from the stored conversation card (simulating pre-upgrade card)
    if let Some(list) = f.st.entries.lock().unwrap().get_mut("bot-1") {
        for e in list {
            if let Some(trig) = e.data.get_mut("trigger").and_then(Value::as_object_mut) {
                trig.remove("agentProposed");
            }
        }
    }
    let ans = f.accept(&pid);
    assert_eq!(ans.status, "accepted");
    assert_eq!(f.st.event_routines.lock().unwrap()[0].trigger["agentProposed"], true);
}
