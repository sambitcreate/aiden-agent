//! port-of: main/services/bot-commitments/proposer.test.ts

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::commitments::{
    BOT_COMMITMENTS_FILE, BotCommitmentAddOutcome, BotCommitmentPatch, BotCommitmentProposer, BotCommitmentStatus,
    BotCommitmentStore, CommitmentProposalError, CommitmentProposalInput, CommitmentProposalPort,
    execute_note_follow_up_tool,
};
use aiden_bots::issues::store::bot_session_directory;
use aiden_schedule::bot_routine::bot_routine_cron;
use aiden_schedule::cron::next_scheduled_run;
use aiden_schedule::types::BotRoutineSchedule;
use serde_json::{Value, json};
use tempfile::tempdir;
use time::macros::datetime;

struct StubProposals {
    proposed: Mutex<Vec<CommitmentProposalInput>>,
    dismissed: Mutex<Vec<String>>,
    pending: AtomicUsize,
    seq: AtomicUsize,
    fixed_id: Option<String>,
}

impl StubProposals {
    fn new(fixed_id: Option<&str>) -> Self {
        Self {
            proposed: Mutex::new(Vec::new()),
            dismissed: Mutex::new(Vec::new()),
            pending: AtomicUsize::new(0),
            seq: AtomicUsize::new(0),
            fixed_id: fixed_id.map(str::to_owned),
        }
    }
}

impl CommitmentProposalPort for StubProposals {
    fn propose(&self, _: &str, input: CommitmentProposalInput) -> Result<String, CommitmentProposalError> {
        if self.fixed_id.is_none() && self.pending.load(Ordering::SeqCst) >= 2 {
            return Err(CommitmentProposalError::Refused("too_many_pending".into()));
        }
        self.pending.fetch_add(1, Ordering::SeqCst);
        self.proposed.lock().unwrap().push(input);
        if let Some(ref fid) = self.fixed_id {
            return Ok(fid.clone());
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(format!("p{n}"))
    }
    fn pending_count(&self, _: &str) -> Result<usize, String> {
        Ok(if self.fixed_id.is_some() { 0 } else { self.pending.load(Ordering::SeqCst) })
    }
    fn dismiss(&self, _: &str, proposal_id: &str) -> Result<(), String> {
        self.dismissed.lock().unwrap().push(proposal_id.to_owned());
        Ok(())
    }
}

fn utc_ms(dt: time::OffsetDateTime) -> i64 {
    dt.unix_timestamp() * 1_000
}

fn make_store(at: i64) -> (tempfile::TempDir, BotCommitmentStore, Arc<AtomicI64>) {
    let dir = tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(at));
    let c1 = clock.clone();
    let store = BotCommitmentStore::new(
        dir.path().to_path_buf(),
        Box::new(move || c1.load(Ordering::SeqCst)),
        Box::new(|| "UTC".to_owned()),
    );
    (dir, store, clock)
}

/// ts: tool rejects a due date in the past or more than 60 days ahead
#[test]
fn tool_rejects_a_due_date_in_the_past_or_more_than_60_days_ahead() {
    let (_dir, store, _) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    assert_eq!(
        execute_note_follow_up_tool(
            "bot-a",
            &store,
            &json!({ "text": "Check the invoice", "due_date": "2026-10-27" }),
            || {}
        )
        .unwrap()["ok"],
        false
    );
    assert_eq!(
        execute_note_follow_up_tool(
            "bot-a",
            &store,
            &json!({ "text": "Check the invoice", "due_date": "2026-12-27" }),
            || {}
        )
        .unwrap()["ok"],
        false
    );
    assert!(store.add("bot-a", "Check the invoice", "2026-10-30", None).unwrap().is_ok());
}

/// ts: proposes the oldest waiting commitment while fewer than two proposals are pending
#[test]
fn proposes_the_oldest_waiting_commitment_while_fewer_than_two_proposals_are_pending() {
    let (_dir, store, clock) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    for (text, due) in [("First", "2026-10-29"), ("Second", "2026-10-30"), ("Third", "2026-10-31")] {
        assert!(store.add("bot-a", text, due, None).unwrap().is_ok());
        clock.fetch_add(1_000, Ordering::SeqCst);
    }
    let proposals = StubProposals::new(None);
    let c2 = clock.clone();
    let proposer = BotCommitmentProposer::new(
        &store,
        &proposals,
        2,
        Box::new(|| "UTC".into()),
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    proposer.pump("bot-a").unwrap();
    let proposed = proposals.proposed.lock().unwrap();
    let names: Vec<&str> = proposed.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Follow up: First", "Follow up: Second"]);
    assert_eq!(proposed[0].schedule, BotRoutineSchedule::Once { date: "2026-10-29".into(), time: "09:00".into() });
    assert_eq!(proposed[0].reason, "You asked me to follow up on this.");
    let statuses: Vec<BotCommitmentStatus> = store.list("bot-a").into_iter().map(|r| r.status).collect();
    assert_eq!(
        statuses,
        vec![BotCommitmentStatus::Proposed, BotCommitmentStatus::Proposed, BotCommitmentStatus::Waiting]
    );
}

/// ts: waits while two proposals are pending and proposes when one settles
#[test]
fn waits_while_two_proposals_are_pending_and_proposes_when_one_settles() {
    let (_dir, store, clock) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    for text in ["A", "B", "C"] {
        assert!(store.add("bot-a", text, "2026-11-02", None).unwrap().is_ok());
    }
    let proposals = StubProposals::new(None);
    let c2 = clock.clone();
    let proposer = BotCommitmentProposer::new(
        &store,
        &proposals,
        2,
        Box::new(|| "UTC".into()),
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    proposer.pump("bot-a").unwrap();
    assert_eq!(proposals.proposed.lock().unwrap().len(), 2);
    proposals.pending.fetch_sub(1, Ordering::SeqCst);
    proposer.on_proposal_settled("bot-a", "p1", true).unwrap();
    let names: Vec<String> = proposals.proposed.lock().unwrap().iter().map(|p| p.name.clone()).collect();
    assert_eq!(names, vec!["Follow up: A", "Follow up: B", "Follow up: C"]);
    assert_eq!(
        store.list("bot-a").into_iter().find(|r| r.proposal_id.as_deref() == Some("p1")).unwrap().status,
        BotCommitmentStatus::Accepted
    );
}

/// ts: an expired commitment is never proposed
#[test]
fn an_expired_commitment_is_never_proposed() {
    let (_dir, store, clock) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    assert!(store.add("bot-a", "Late", "2026-10-29", None).unwrap().is_ok());
    clock.store(utc_ms(datetime!(2026-10-29 12:00 UTC)), Ordering::SeqCst);
    let proposals = StubProposals::new(None);
    let c2 = clock.clone();
    let proposer = BotCommitmentProposer::new(
        &store,
        &proposals,
        2,
        Box::new(|| "UTC".into()),
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    proposer.pump("bot-a").unwrap();
    assert!(proposals.proposed.lock().unwrap().is_empty());
    assert_eq!(store.list("bot-a")[0].status, BotCommitmentStatus::Expired);
}

/// ts: duplicate text and due date is refused
#[test]
fn duplicate_text_and_due_date_is_refused() {
    let (_dir, store, _) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    assert!(store.add("bot-a", "Call  the plumber", "2026-11-01", None).unwrap().is_ok());
    assert!(matches!(
        store.add("bot-a", "call the plumber", "2026-11-01", None).unwrap(),
        BotCommitmentAddOutcome::Err { ref code, .. } if code == "duplicate"
    ));
}

/// ts: a 28 December promise due 3 January is accepted by the schedule store
#[test]
fn a_28_december_promise_due_3_january_is_accepted_by_the_schedule_store() {
    let (_dir, store, clock) = make_store(utc_ms(datetime!(2026-12-28 12:00 UTC)));
    assert!(store.add("bot-a", "Year-end check", "2027-01-03", None).unwrap().is_ok());
    let proposals = StubProposals::new(None);
    let c2 = clock.clone();
    let proposer = BotCommitmentProposer::new(
        &store,
        &proposals,
        2,
        Box::new(|| "UTC".into()),
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    proposer.pump("bot-a").unwrap();
    let sched = proposals.proposed.lock().unwrap()[0].schedule.clone();
    assert_eq!(sched, BotRoutineSchedule::Once { date: "2027-01-03".into(), time: "09:00".into() });
    let cron = bot_routine_cron(&sched).unwrap();
    assert_eq!(
        next_scheduled_run(&cron, "UTC", clock.load(Ordering::SeqCst)),
        Ok(utc_ms(datetime!(2027-01-03 09:00 UTC)))
    );
}

/// ts: a follow-up card nobody answered by its day is settled, freeing its slot
#[test]
fn a_follow_up_card_nobody_answered_by_its_day_is_settled_freeing_its_slot() {
    let (_dir, store, clock) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    let proposals = StubProposals::new(Some("p-late"));
    let c2 = clock.clone();
    let proposer = BotCommitmentProposer::new(
        &store,
        &proposals,
        2,
        Box::new(|| "UTC".into()),
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    assert!(store.add("bot-a", "Invoice", "2026-10-29", None).unwrap().is_ok());
    proposer.pump("bot-a").unwrap();
    assert_eq!(store.list("bot-a")[0].status, BotCommitmentStatus::Proposed);
    clock.store(utc_ms(datetime!(2026-10-30 12:00 UTC)), Ordering::SeqCst);
    proposer.pump("bot-a").unwrap();
    assert_eq!(*proposals.dismissed.lock().unwrap(), vec!["p-late"]);
    assert_eq!(store.list("bot-a")[0].status, BotCommitmentStatus::Expired);
}

/// ts: a follow-up card revised to a later day expires on that day, not the original one
#[test]
fn a_follow_up_card_revised_to_a_later_day_expires_on_that_day_not_the_original_one() {
    let (_dir, store, clock) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    let proposals = StubProposals::new(Some("p-first"));
    let c2 = clock.clone();
    let proposer = BotCommitmentProposer::new(
        &store,
        &proposals,
        2,
        Box::new(|| "UTC".into()),
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    assert!(store.add("bot-a", "Invoice", "2026-10-29", None).unwrap().is_ok());
    proposer.pump("bot-a").unwrap();
    proposer
        .on_proposal_revised(
            "bot-a",
            "p-first",
            "p-later",
            Some(&BotRoutineSchedule::Once { date: "2026-11-10".into(), time: "14:00".into() }),
        )
        .unwrap();
    clock.store(utc_ms(datetime!(2026-10-30 12:00 UTC)), Ordering::SeqCst);
    proposer.pump("bot-a").unwrap();
    assert!(proposals.dismissed.lock().unwrap().is_empty());
    assert_eq!(store.list("bot-a")[0].status, BotCommitmentStatus::Proposed);
    clock.store(utc_ms(datetime!(2026-11-11 12:00 UTC)), Ordering::SeqCst);
    proposer.pump("bot-a").unwrap();
    assert_eq!(*proposals.dismissed.lock().unwrap(), vec!["p-later"]);
    assert_eq!(store.list("bot-a")[0].status, BotCommitmentStatus::Expired);
}

/// ts: a follow-up card revised into a repeating schedule or a trigger never expires by date
#[test]
fn a_follow_up_card_revised_into_a_repeating_schedule_or_a_trigger_never_expires_by_date() {
    let (_dir, store, clock) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    let proposals = StubProposals::new(Some("p-first"));
    let c2 = clock.clone();
    let proposer = BotCommitmentProposer::new(
        &store,
        &proposals,
        2,
        Box::new(|| "UTC".into()),
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    assert!(store.add("bot-a", "Invoice", "2026-10-29", None).unwrap().is_ok());
    assert!(store.add("bot-a", "Report", "2026-10-29", None).unwrap().is_ok());
    proposer.pump("bot-a").unwrap();
    let list = store.list("bot-a");
    let invoice_id = list[0].id.clone();
    let report_id = list[1].id.clone();
    store
        .update("bot-a", &report_id, BotCommitmentPatch { proposal_id: Some("p-second".into()), ..Default::default() })
        .unwrap();
    proposer
        .on_proposal_revised("bot-a", "p-first", "p-daily", Some(&BotRoutineSchedule::Daily { time: "09:00".into() }))
        .unwrap();
    proposer.on_proposal_revised("bot-a", "p-second", "p-link", None).unwrap();

    clock.store(utc_ms(datetime!(2026-12-01 12:00 UTC)), Ordering::SeqCst);
    proposer.pump("bot-a").unwrap();
    assert!(proposals.dismissed.lock().unwrap().is_empty());
    let statuses: Vec<BotCommitmentStatus> = store.list("bot-a").into_iter().map(|r| r.status).collect();
    assert_eq!(statuses, vec![BotCommitmentStatus::Proposed, BotCommitmentStatus::Proposed]);
    proposer.on_proposal_settled("bot-a", "p-daily", true).unwrap();
    assert_eq!(
        store.list("bot-a").into_iter().find(|r| r.id == invoice_id).unwrap().status,
        BotCommitmentStatus::Accepted
    );
}

/// Rust-only: follow-ups survive a restart in the TS file shape, and one bad record costs only itself.
#[test]
fn follow_ups_persist_in_the_ts_file_shape() {
    let (dir, store, _) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    assert!(store.add("bot-a", " Check the invoice ", "2026-10-30", Some("14:30")).unwrap().is_ok());
    let file = bot_session_directory(dir.path(), "bot-a").unwrap().join(BOT_COMMITMENTS_FILE);
    let text = std::fs::read_to_string(&file).unwrap();
    let id = store.list("bot-a")[0].id.clone();
    assert_eq!(
        text,
        format!(
            r#"[{{"id":"{id}","botId":"bot-a","text":"Check the invoice","dueDate":"2026-10-30","dueTime":"14:30","createdAt":{},"status":"waiting"}}]"#,
            utc_ms(datetime!(2026-10-27 12:00 UTC))
        )
    );
    let mut records: Vec<Value> = serde_json::from_str(&text).unwrap();
    records.push(json!({ "id": "bad", "botId": "bot-a", "text": "x", "dueDate": "2026-02-31", "createdAt": 1, "status": "waiting" }));
    records.push(json!({ "id": "other", "botId": "bot-b", "text": "x", "dueDate": "2026-10-31", "createdAt": 1, "status": "waiting" }));
    std::fs::write(&file, serde_json::to_string(&records).unwrap()).unwrap();
    let reopened = BotCommitmentStore::new(dir.path().to_path_buf(), Box::new(|| 0), Box::new(|| "UTC".into()));
    assert_eq!(reopened.list("bot-a").iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![id.as_str()]);
    reopened.forget_bot("bot-a").unwrap();
    assert!(!file.exists());
}

/// Rust-only: the refusals carry the TS codes and words, and the tool's answer never echoes the record.
#[test]
fn refusals_carry_the_ts_codes_and_words() {
    let (_dir, store, _) = make_store(utc_ms(datetime!(2026-10-27 12:00 UTC)));
    let call = |args: Value| execute_note_follow_up_tool("bot-a", &store, &args, || {}).unwrap();
    assert_eq!(call(json!({ "text": "A", "due_date": "2026-10-28" })), json!({ "ok": true }));
    for (args, code, error) in [
        (
            json!({ "text": "x".repeat(201), "due_date": "2026-10-28" }),
            "invalid",
            "Say the promise in at most 200 characters.",
        ),
        (json!({ "text": "B", "due_date": "28 Oct" }), "invalid", "due_date must be YYYY-MM-DD."),
        (
            json!({ "text": "B", "due_date": "2026-10-27" }),
            "invalid",
            "The follow-up must be between tomorrow and 60 days from now.",
        ),
        (json!({ "text": "B", "due_date": "2026-10-28", "due_time": "24:00" }), "invalid", "due_time must be HH:MM."),
        (json!({ "text": " a ", "due_date": "2026-10-28" }), "duplicate", "That follow-up is already noted."),
    ] {
        assert_eq!(call(args), json!({ "ok": false, "code": code, "error": error }));
    }
    for index in 1..32 {
        assert_eq!(call(json!({ "text": format!("f{index}"), "due_date": "2026-10-28" }))["ok"], true);
    }
    assert_eq!(
        call(json!({ "text": "one more", "due_date": "2026-10-28" })),
        json!({ "ok": false, "code": "full", "error": "Too many follow-ups are waiting." })
    );
}

/// Rust-only: a refused card expires its follow-up instead of being offered again on every pump.
#[test]
fn a_refused_card_expires_its_follow_up() {
    struct Refuses;
    impl CommitmentProposalPort for Refuses {
        fn propose(&self, _: &str, input: CommitmentProposalInput) -> Result<String, CommitmentProposalError> {
            assert!(input.host_follow_up);
            Err(CommitmentProposalError::Refused("declined_before".into()))
        }
        fn pending_count(&self, _: &str) -> Result<usize, String> {
            Ok(0)
        }
    }
    let at = utc_ms(datetime!(2026-10-27 12:00 UTC));
    let (_dir, store, _) = make_store(at);
    assert!(store.add("bot-a", "Invoice", "2026-10-29", None).unwrap().is_ok());
    BotCommitmentProposer::new(&store, &Refuses, 2, Box::new(|| "UTC".into()), Box::new(move || at))
        .pump("bot-a")
        .unwrap();
    assert_eq!(store.list("bot-a")[0].status, BotCommitmentStatus::Expired);
}
