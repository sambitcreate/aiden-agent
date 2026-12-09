//! port-of: main/services/follow-through/check-backs.test.ts

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_github::follow_through::check_backs::{
    CheckBackFailureCode, CheckBackOutcome, CheckBackPost, CheckBackRecord, CheckBackState, CheckBackTimers,
    CheckBackTool, CheckBacks, CheckBacksDeps, TimerCallback,
};
use aiden_github::follow_through::wake_up_time::WakeUpWhen;
use aiden_github::follow_through::{AgentNoticeOutcome, AgentNoticeSource, AgentNoticeTone};
use serde_json::{Value, json};

const MINUTE: i64 = 60_000;
/// 2026-11-22 14:50:00 UTC.
const START: i64 = 1_795_359_000_000;

struct FakeTimerEntry {
    id: u64,
    at: i64,
    live: bool,
    cb: Option<TimerCallback>,
}

struct FakeTimers {
    now: Arc<AtomicI64>,
    next_id: AtomicUsize,
    entries: Mutex<Vec<FakeTimerEntry>>,
}

impl FakeTimers {
    fn new(now: Arc<AtomicI64>) -> Self {
        Self { now, next_id: AtomicUsize::new(1), entries: Mutex::new(Vec::new()) }
    }

    fn live_ats(&self) -> Vec<i64> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|e| e.live)
            .map(|e| e.at)
            .collect()
    }

    fn take_due(&self, now: i64) -> Vec<TimerCallback> {
        let mut g = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut due = Vec::new();
        for e in g.iter_mut() {
            if e.live && e.at <= now {
                e.live = false;
                if let Some(cb) = e.cb.take() {
                    due.push(cb);
                }
            }
        }
        due
    }
}

impl CheckBackTimers for FakeTimers {
    fn set(&self, callback: TimerCallback, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) as u64;
        let at = self.now.load(Ordering::SeqCst) + ms as i64;
        self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(FakeTimerEntry {
            id,
            at,
            live: true,
            cb: Some(callback),
        });
        id
    }

    fn clear(&self, handle: u64) {
        let mut g = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for e in g.iter_mut() {
            if e.id == handle {
                e.live = false;
                e.cb = None;
            }
        }
    }
}

struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn new(initially_open: bool) -> Self {
        Self { open: Mutex::new(initially_open), cv: Condvar::new() }
    }

    fn wait(&self) {
        let mut g = self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*g {
            g = self.cv.wait(g).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn release(&self) {
        let mut g = self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *g = true;
        self.cv.notify_all();
    }
}

struct HarnessOpts {
    enabled: bool,
    hold_posts: bool,
    enabled_read: Option<Arc<dyn Fn() -> Result<bool, String> + Send + Sync>>,
    flush: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    outcome: Option<Arc<dyn Fn(&CheckBackPost) -> AgentNoticeOutcome + Send + Sync>>,
}

impl Default for HarnessOpts {
    fn default() -> Self {
        Self { enabled: true, hold_posts: false, enabled_read: None, flush: None, outcome: None }
    }
}

struct Harness {
    check_backs: CheckBacks,
    now: Arc<AtomicI64>,
    enabled: Arc<AtomicBool>,
    posts: Arc<Mutex<Vec<CheckBackPost>>>,
    saved: Arc<Mutex<Vec<Vec<CheckBackRecord>>>>,
    logs: Arc<Mutex<Vec<String>>>,
    changed: Arc<Mutex<Vec<String>>>,
    timers: Arc<FakeTimers>,
    post_gate: Arc<Gate>,
}

impl Harness {
    fn new(opts: HarnessOpts) -> Self {
        let now = Arc::new(AtomicI64::new(START));
        let enabled = Arc::new(AtomicBool::new(opts.enabled));
        let posts = Arc::new(Mutex::new(Vec::new()));
        let saved = Arc::new(Mutex::new(Vec::new()));
        let logs = Arc::new(Mutex::new(Vec::new()));
        let changed = Arc::new(Mutex::new(Vec::new()));
        let timers = Arc::new(FakeTimers::new(Arc::clone(&now)));
        let post_gate = Arc::new(Gate::new(!opts.hold_posts));
        let next_id = Arc::new(AtomicUsize::new(0));

        let saved_c = Arc::clone(&saved);
        let posts_c = Arc::clone(&posts);
        let gate_c = Arc::clone(&post_gate);
        let logs_c = Arc::clone(&logs);
        let changed_c = Arc::clone(&changed);
        let enabled_c = Arc::clone(&enabled);
        let now_c = Arc::clone(&now);
        let outcome = opts.outcome;
        let enabled_read = opts.enabled_read;

        let check_backs = CheckBacks::new(CheckBacksDeps {
            persist: Arc::new(move |recs| {
                saved_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(recs);
            }),
            flush: opts.flush,
            post: Arc::new(move |post| {
                let out = outcome.as_ref().map(|f| f(&post)).unwrap_or(AgentNoticeOutcome::Delivered);
                posts_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(post);
                gate_c.wait();
                Ok(out)
            }),
            on_change: Arc::new(move |chat| {
                changed_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(chat.to_owned());
            }),
            enabled: Arc::new(move || match &enabled_read {
                Some(f) => f(),
                None => Ok(enabled_c.load(Ordering::SeqCst)),
            }),
            timezone: Arc::new(|| "UTC".into()),
            now: Arc::new(move || now_c.load(Ordering::SeqCst)),
            timers: Arc::clone(&timers) as Arc<dyn CheckBackTimers>,
            new_id: Some(Arc::new(move || format!("cb_{}", next_id.fetch_add(1, Ordering::SeqCst) + 1))),
            log: Some(Arc::new(move |msg| {
                logs_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(msg.to_owned());
            })),
        });

        Self { check_backs, now, enabled, posts, saved, logs, changed, timers, post_gate }
    }

    fn set_enabled(&self, v: bool) {
        self.enabled.store(v, Ordering::SeqCst);
    }

    fn advance(&self, ms: i64) {
        let t = self.now.fetch_add(ms, Ordering::SeqCst) + ms;
        for cb in self.timers.take_due(t) {
            cb();
        }
    }

    fn advance_bg(&self, ms: i64) -> Vec<std::thread::JoinHandle<()>> {
        let t = self.now.fetch_add(ms, Ordering::SeqCst) + ms;
        self.timers.take_due(t).into_iter().map(std::thread::spawn).collect()
    }

    fn sleep(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn last_saved(&self) -> Vec<CheckBackRecord> {
        self.saved.lock().unwrap_or_else(std::sync::PoisonError::into_inner).last().cloned().unwrap_or_default()
    }

    fn posts(&self) -> Vec<CheckBackPost> {
        self.posts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn logs(&self) -> Vec<String> {
        self.logs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn changed(&self) -> Vec<String> {
        self.changed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

fn wait_until(pred: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !pred() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "timed out waiting");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// ts: a check-back fires once at its minute, waking the chat with the note
#[test]
fn a_check_back_fires_once_at_its_minute_waking_the_chat_with_the_note() {
    let h = Harness::new(HarnessOpts::default());
    let set = h.check_backs.set("chat-1", WakeUpWhen::InMinutes(20), "See whether the deploy finished", Some("turn-1"));
    assert!(matches!(set, CheckBackOutcome::Ok(_)));
    let list = h.check_backs.list("chat-1");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].fire_at, START + 20 * MINUTE);
    assert_eq!(list[0].note, "See whether the deploy finished");
    assert_eq!(h.last_saved()[0].set_by_turn_id.as_deref(), Some("turn-1"));
    assert_eq!(h.changed(), vec!["chat-1"]);

    h.advance(19 * MINUTE);
    assert_eq!(h.posts().len(), 0);
    h.advance(MINUTE);
    let posts = h.posts();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].wake);
    assert_eq!(posts[0].chat_id, "chat-1");
    assert_eq!(posts[0].notice.version, 1);
    assert_eq!(posts[0].notice.source, AgentNoticeSource::CheckBack);
    assert_eq!(posts[0].notice.tone, AgentNoticeTone::Info);
    assert_eq!(posts[0].notice.title, "Checking back");
    assert_eq!(posts[0].notice.summary, "See whether the deploy finished");
    assert!(posts[0].text.contains(
        "You said you would check back at 3:10 PM (set at 2:50 PM): See whether the deploy finished. It is now 3:10 PM. Do what the note says; if nothing is left to do, say so in one line."
    ));
    assert!(h.check_backs.list("chat-1").is_empty());
    assert_eq!(h.last_saved()[0].state, CheckBackState::Fired);
    h.advance(60 * MINUTE);
    assert_eq!(h.posts().len(), 1);
}

/// ts: a check-back is saved as claimed before its notice goes out, so a quit mid-delivery cannot fire it twice
#[test]
fn a_check_back_is_saved_as_claimed_before_its_notice_goes_out() {
    let h = Harness::new(HarnessOpts { hold_posts: true, ..Default::default() });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    let handles = h.advance_bg(5 * MINUTE);
    wait_until(|| h.posts().len() == 1);
    assert_eq!(h.last_saved()[0].state, CheckBackState::Claimed);

    let saved_json: Vec<Value> = h.last_saved().iter().map(|r| serde_json::to_value(r).expect("json")).collect();
    let relaunch = Harness::new(HarnessOpts::default());
    relaunch.check_backs.restore(&saved_json);
    let posts = relaunch.posts();
    assert_eq!(posts.len(), 1);
    assert!(!posts[0].wake);
    assert_eq!(posts[0].notice.title, "Check-back interrupted (due 2:55 PM)");
    assert!(posts[0].text.contains("may not have finished. Look at the chat above before redoing anything"));
    assert_eq!(relaunch.last_saved()[0].state, CheckBackState::Fired);
    relaunch.advance(24 * 60 * MINUTE);
    assert_eq!(relaunch.posts().len(), 1);

    h.post_gate.release();
    for handle in handles {
        handle.join().expect("join");
    }
}

/// ts: found up to 2 hours late it still wakes the chat and says it is late; later than that it only leaves a card
#[test]
fn found_up_to_2_hours_late_wakes_and_later_leaves_card() {
    let h = Harness::new(HarnessOpts::default());
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(10), "Check the queue", None);
    h.check_backs.set("chat-2", WakeUpWhen::InMinutes(10), "Check the logs", None);
    h.sleep(100 * MINUTE);
    h.check_backs.rearm();
    let posts = h.posts();
    assert_eq!(posts.len(), 2);
    for p in &posts {
        assert!(p.wake);
        assert_eq!(p.notice.title, "Checking back (due 3:00 PM)");
        assert!(p.text.contains("It is now 4:30 PM, so this check-back is 90 minutes late"));
    }

    let old = Harness::new(HarnessOpts::default());
    old.check_backs.set("chat-1", WakeUpWhen::InMinutes(10), "Check the queue", None);
    old.sleep(10 * MINUTE + 2 * 60 * MINUTE + MINUTE);
    old.check_backs.rearm();
    let old_posts = old.posts();
    assert_eq!(old_posts.len(), 1);
    assert!(!old_posts[0].wake);
    assert_eq!(old_posts[0].notice.title, "Missed check-back (due 3:00 PM)");
    assert_eq!(old_posts[0].notice.summary, "Check the queue");
}

/// ts: a chat keeps at most 3 pending and Aiden at most 20, even when sets race
#[test]
fn a_chat_keeps_at_most_3_pending_and_aiden_at_most_20() {
    let h = Harness::new(HarnessOpts::default());
    let raced: Vec<_> = std::thread::scope(|s| {
        (0..5)
            .map(|i| {
                let cb = h.check_backs.clone();
                s.spawn(move || cb.set("chat-1", WakeUpWhen::InMinutes(10 + i), &format!("note {i}"), None))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().expect("join"))
            .collect()
    });
    assert_eq!(raced.iter().filter(|o| matches!(o, CheckBackOutcome::Ok(_))).count(), 3);
    let refused = raced.iter().find(|o| matches!(o, CheckBackOutcome::Err { .. })).expect("refused");
    match refused {
        CheckBackOutcome::Err { code, pending, .. } => {
            assert_eq!(*code, CheckBackFailureCode::TooManyPending);
            assert_eq!(pending.as_ref().map(Vec::len), Some(3));
        }
        _ => panic!("expected err"),
    }

    for chat in 2..=7 {
        for _ in 0..3 {
            let _ = h.check_backs.set(&format!("chat-{chat}"), WakeUpWhen::InMinutes(30), "n", None);
        }
    }
    assert_eq!(h.check_backs.pending_all().len(), 20);
    let over = h.check_backs.set("chat-8", WakeUpWhen::InMinutes(30), "n", None);
    assert!(matches!(over, CheckBackOutcome::Err { code: CheckBackFailureCode::TooManyPending, .. }));
    let first = h.check_backs.list("chat-1")[0].id.clone();
    assert!(matches!(h.check_backs.cancel("chat-1", &first), CheckBackOutcome::Ok(_)));
    assert!(matches!(h.check_backs.set("chat-8", WakeUpWhen::InMinutes(30), "n", None), CheckBackOutcome::Ok(_)));
}

/// ts: cancel removes only a pending check-back of that chat
#[test]
fn cancel_removes_only_a_pending_check_back_of_that_chat() {
    let h = Harness::new(HarnessOpts::default());
    let CheckBackOutcome::Ok(cb) = h.check_backs.set("chat-1", WakeUpWhen::InMinutes(10), "n", None) else {
        panic!("expected ok");
    };
    assert!(matches!(
        h.check_backs.cancel("chat-2", &cb.id),
        CheckBackOutcome::Err { code: CheckBackFailureCode::NotFound, .. }
    ));
    assert!(matches!(h.check_backs.cancel("chat-1", &cb.id), CheckBackOutcome::Ok(_)));
    assert!(h.check_backs.list("chat-1").is_empty());
    assert!(matches!(
        h.check_backs.cancel("chat-1", &cb.id),
        CheckBackOutcome::Err { code: CheckBackFailureCode::NotFound, .. }
    ));
    assert!(h.timers.live_ats().is_empty());
    h.advance(20 * MINUTE);
    assert!(h.posts().is_empty());
}

/// ts: the switch: off refuses new check-backs and cancels every pending one
#[test]
fn the_switch_off_refuses_new_and_cancels_pending() {
    let h = Harness::new(HarnessOpts::default());
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(10), "a", None);
    h.check_backs.set("chat-2", WakeUpWhen::InMinutes(20), "b", None);
    h.set_enabled(false);
    assert!(matches!(
        h.check_backs.set("chat-1", WakeUpWhen::InMinutes(10), "c", None),
        CheckBackOutcome::Err { code: CheckBackFailureCode::Off, .. }
    ));
    assert_eq!(h.check_backs.cancel_all(), 2);
    assert!(h.check_backs.pending_all().is_empty());
    h.set_enabled(true);
    h.advance(30 * MINUTE);
    assert!(h.posts().is_empty());

    let closed = Harness::new(HarnessOpts::default());
    closed.check_backs.set("chat-1", WakeUpWhen::InMinutes(10), "a", None);
    closed.set_enabled(false);
    closed.advance(10 * MINUTE);
    assert!(closed.posts().is_empty());
    assert_eq!(closed.last_saved()[0].state, CheckBackState::Cancelled);
}

/// ts: deleting a chat drops its check-backs
#[test]
fn deleting_a_chat_drops_its_check_backs() {
    let h = Harness::new(HarnessOpts::default());
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(10), "a", None);
    h.check_backs.set("chat-2", WakeUpWhen::InMinutes(15), "b", None);
    h.check_backs.delete_chat("chat-1");
    assert_eq!(h.last_saved().iter().map(|r| r.chat_id.as_str()).collect::<Vec<_>>(), vec!["chat-2"]);
    h.advance(20 * MINUTE);
    assert_eq!(h.posts().iter().map(|p| p.chat_id.as_str()).collect::<Vec<_>>(), vec!["chat-2"]);
}

/// ts: times and notes are bounded
#[test]
fn times_and_notes_are_bounded() {
    let h = Harness::new(HarnessOpts::default());
    for when in [
        WakeUpWhen::InMinutes(0),
        WakeUpWhen::InMinutes(1441),
        WakeUpWhen::At("25:00".into()),
        WakeUpWhen::At("3pm".into()),
    ] {
        assert!(matches!(
            h.check_backs.set("chat-1", when, "n", None),
            CheckBackOutcome::Err { code: CheckBackFailureCode::InvalidTime, .. }
        ));
    }
    for note in ["   ".to_owned(), "x".repeat(501)] {
        assert!(matches!(
            h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), &note, None),
            CheckBackOutcome::Err { code: CheckBackFailureCode::InvalidNote, .. }
        ));
    }
    let CheckBackOutcome::Ok(cb) = h.check_backs.set("chat-1", WakeUpWhen::At("09:00".into()), "Morning check", None)
    else {
        panic!("expected ok");
    };
    // 2026-11-23 09:00:00 UTC = START (2026-11-22 14:50) + 18h10m
    assert_eq!(cb.fire_at, START + (18 * 60 + 10) * MINUTE);
}

/// ts: the tool sets, lists and cancels, and answers with the documented codes
#[test]
fn the_tool_sets_lists_and_cancels_with_documented_codes() {
    let h = Harness::new(HarnessOpts::default());
    let tool = CheckBackTool {
        chat_id: "chat-1".into(),
        turn_id: Some("turn-9".into()),
        check_backs: h.check_backs.clone(),
        timezone: Arc::new(|| "UTC".into()),
        refusal: None,
    };
    let set = tool
        .execute(&json!({ "action": "set", "in_minutes": 20, "note": "See whether CI passed" }), None)
        .expect("set");
    assert!(!set.is_error);
    assert_eq!(set.fire_at, Some(START + 20 * MINUTE));
    let set_body: Value = serde_json::from_str(&set.text).expect("json");
    assert_eq!(set_body["checkBack"]["at"], "3:10 PM");
    assert_eq!(h.last_saved()[0].set_by_turn_id.as_deref(), Some("turn-9"));

    let listed = tool.execute(&json!({ "action": "list" }), None).expect("list");
    let listed_body: Value = serde_json::from_str(&listed.text).expect("json");
    let pending = listed_body["pending"].as_array().expect("arr");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["note"], "See whether CI passed");
    let first_id = pending[0]["id"].as_str().expect("id").to_owned();

    let both =
        tool.execute(&json!({ "action": "set", "in_minutes": 5, "at": "16:00", "note": "x" }), None).expect("both");
    assert_eq!(serde_json::from_str::<Value>(&both.text).unwrap()["code"], "invalid_time");
    let empty_note = tool.execute(&json!({ "action": "set", "in_minutes": 5, "note": "" }), None).expect("empty");
    assert_eq!(serde_json::from_str::<Value>(&empty_note.text).unwrap()["code"], "invalid_note");
    let nf = tool.execute(&json!({ "action": "cancel", "id": "cb_404" }), None).expect("nf");
    assert_eq!(serde_json::from_str::<Value>(&nf.text).unwrap()["code"], "not_found");

    for _ in 0..2 {
        let _ = tool.execute(&json!({ "action": "set", "in_minutes": 30, "note": "more" }), None);
    }
    let full = tool.execute(&json!({ "action": "set", "in_minutes": 30, "note": "one too many" }), None).expect("full");
    assert!(full.is_error);
    assert_eq!(serde_json::from_str::<Value>(&full.text).unwrap()["code"], "too_many_pending");

    let cancelled = tool.execute(&json!({ "action": "cancel", "id": first_id }), None).expect("cancel");
    assert_eq!(serde_json::from_str::<Value>(&cancelled.text).unwrap()["ok"], true);
    h.set_enabled(false);
    let off = tool.execute(&json!({ "action": "set", "in_minutes": 5, "note": "x" }), None).expect("off");
    assert_eq!(serde_json::from_str::<Value>(&off.text).unwrap()["code"], "off");
}

/// ts: the tool refuses set in a turn the policy refuses it, but still lists and cancels
#[test]
fn the_tool_refuses_set_when_policy_refuses_but_lists_and_cancels() {
    let h = Harness::new(HarnessOpts::default());
    let tool = CheckBackTool {
        chat_id: "chat-1".into(),
        turn_id: Some("turn-9".into()),
        check_backs: h.check_backs.clone(),
        timezone: Arc::new(|| "UTC".into()),
        refusal: Some(Arc::new(|args| {
            if args.get("action").and_then(Value::as_str) == Some("set") { Some("refused here".into()) } else { None }
        })),
    };
    let err = tool.execute(&json!({ "action": "set", "in_minutes": 5, "note": "x" }), None).expect_err("refused");
    assert!(err.contains("refused here"));
    assert!(h.check_backs.pending_all().is_empty());
    let listed = tool.execute(&json!({ "action": "list" }), None).expect("list");
    assert_eq!(serde_json::from_str::<Value>(&listed.text).unwrap()["ok"], true);
}

/// ts: a check-back set before the clock jumped back waits with an hourly recheck, never a tight loop
#[test]
fn clock_jump_waits_with_hourly_recheck() {
    let h = Harness::new(HarnessOpts::default());
    h.check_backs.restore(&[json!({
        "id": "cb_far",
        "chatId": "chat-1",
        "fireAt": START + 40 * 24 * 60 * MINUTE,
        "note": "Look again",
        "setAt": START + 40 * 24 * 60 * MINUTE - 20 * MINUTE,
        "state": "pending",
    })]);
    let timers = h.timers.live_ats();
    assert_eq!(timers.len(), 1);
    assert!(timers[0] - START <= 60 * MINUTE && timers[0] - START > 0);
    h.advance(60 * MINUTE);
    assert!(h.posts().is_empty());
    let timers2 = h.timers.live_ats();
    assert_eq!(timers2.len(), 1);
    assert!(timers2[0] - (START + 60 * MINUTE) >= 59 * MINUTE);
}

/// ts: a check-back due while reading the setting failed is tried again a minute later
#[test]
fn setting_read_failure_retries_a_minute_later() {
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_c = Arc::clone(&reads);
    let h = Harness::new(HarnessOpts {
        enabled_read: Some(Arc::new(move || {
            let n = reads_c.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 2 { Err("settings unreadable".into()) } else { Ok(true) }
        })),
        ..Default::default()
    });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    h.advance(5 * MINUTE);
    assert!(h.posts().is_empty());
    let timers = h.timers.live_ats();
    assert_eq!(timers.len(), 1);
    assert!(timers[0] - (START + 5 * MINUTE) >= MINUTE);
    h.advance(MINUTE);
    assert_eq!(h.posts().len(), 1);
    assert_eq!(h.posts()[0].notice.title, "Checking back");
}

/// ts: quitting while a check-back is being delivered waits for it, so it is saved as fired
#[test]
fn quitting_while_delivering_waits_for_it() {
    let h = Harness::new(HarnessOpts { hold_posts: true, ..Default::default() });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    let handles = h.advance_bg(5 * MINUTE);
    wait_until(|| h.posts().len() == 1);
    assert_eq!(h.last_saved()[0].state, CheckBackState::Claimed);

    let quit_done = Arc::new(AtomicBool::new(false));
    let quit_done_c = Arc::clone(&quit_done);
    let cb = h.check_backs.clone();
    let shut_thread = std::thread::spawn(move || {
        cb.shutdown(Some(2_000));
        quit_done_c.store(true, Ordering::SeqCst);
    });
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(!quit_done.load(Ordering::SeqCst));
    h.post_gate.release();
    shut_thread.join().expect("shutdown");
    for handle in handles {
        handle.join().expect("join");
    }
    assert!(quit_done.load(Ordering::SeqCst));
    assert_eq!(h.last_saved()[0].state, CheckBackState::Fired);
}

/// ts: a restored note is trimmed to the note limit
#[test]
fn a_restored_note_is_trimmed_to_the_note_limit() {
    let h = Harness::new(HarnessOpts::default());
    h.check_backs.restore(&[json!({
        "id": "cb_long",
        "chatId": "chat-1",
        "fireAt": START + 30 * MINUTE,
        "note": "x".repeat(1_200),
        "setAt": START,
        "state": "pending",
    })]);
    assert_eq!(h.check_backs.list("chat-1")[0].note.len(), 500);
}

/// ts: turning check-backs off while one is claimed and still saving cancels it before its notice goes out
#[test]
fn turning_off_during_flush_cancels_before_posting() {
    let flush_gate = Arc::new(Gate::new(false));
    let flushing = Arc::new(AtomicBool::new(false));
    let fg_c = Arc::clone(&flush_gate);
    let fl_c = Arc::clone(&flushing);
    let h = Harness::new(HarnessOpts {
        flush: Some(Arc::new(move || {
            fl_c.store(true, Ordering::SeqCst);
            fg_c.wait();
            Ok(())
        })),
        ..Default::default()
    });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    let handles = h.advance_bg(5 * MINUTE);
    wait_until(|| flushing.load(Ordering::SeqCst));
    assert_eq!(h.last_saved()[0].state, CheckBackState::Claimed);

    h.set_enabled(false);
    assert_eq!(h.check_backs.cancel_all(), 1);
    assert_eq!(h.last_saved()[0].state, CheckBackState::Cancelled);
    flush_gate.release();
    for handle in handles {
        handle.join().expect("join");
    }
    assert!(h.posts().is_empty());
    assert_eq!(h.last_saved()[0].state, CheckBackState::Cancelled);
}

/// ts: a switch turned off during the claim's save is read again before posting, even without the settings callback
#[test]
fn switch_turned_off_during_flush_is_reread_before_posting() {
    let flush_gate = Arc::new(Gate::new(false));
    let flushing = Arc::new(AtomicBool::new(false));
    let fg_c = Arc::clone(&flush_gate);
    let fl_c = Arc::clone(&flushing);
    let h = Harness::new(HarnessOpts {
        flush: Some(Arc::new(move || {
            fl_c.store(true, Ordering::SeqCst);
            fg_c.wait();
            Ok(())
        })),
        ..Default::default()
    });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    let handles = h.advance_bg(5 * MINUTE);
    wait_until(|| flushing.load(Ordering::SeqCst));
    h.set_enabled(false);
    flush_gate.release();
    for handle in handles {
        handle.join().expect("join");
    }
    assert!(h.posts().is_empty());
    assert_eq!(h.last_saved()[0].state, CheckBackState::Cancelled);
}

/// ts: a check-back the chat could not take is tried again a minute later, and recorded once it lands
#[test]
fn dropped_check_back_retries_a_minute_later() {
    let attempt = Arc::new(AtomicUsize::new(0));
    let att_c = Arc::clone(&attempt);
    let h = Harness::new(HarnessOpts {
        outcome: Some(Arc::new(move |_| {
            if att_c.fetch_add(1, Ordering::SeqCst) == 0 {
                AgentNoticeOutcome::Dropped { reason: "The chat stayed busy.".into(), gone: false }
            } else {
                AgentNoticeOutcome::Recorded
            }
        })),
        ..Default::default()
    });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    h.advance(5 * MINUTE);
    assert_eq!(h.posts().len(), 1);
    assert_eq!(h.last_saved()[0].state, CheckBackState::Pending);
    assert_eq!(h.last_saved()[0].attempts, Some(1));
    assert_eq!(h.check_backs.list("chat-1").len(), 1);

    h.advance(30_000);
    assert_eq!(h.posts().len(), 1);
    h.advance(30_000);
    assert_eq!(h.posts().len(), 2);
    assert_eq!(h.posts()[1].notice.title, "Checking back");
    assert_eq!(h.last_saved()[0].state, CheckBackState::Fired);
    h.advance(60 * MINUTE);
    assert_eq!(h.posts().len(), 2);
}

/// ts: a check-back whose chat is gone is cancelled, not retried
#[test]
fn gone_chat_cancels_check_back() {
    let h = Harness::new(HarnessOpts {
        outcome: Some(Arc::new(|_| AgentNoticeOutcome::Dropped { reason: "The chat was deleted.".into(), gone: true })),
        ..Default::default()
    });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    h.advance(5 * MINUTE);
    assert_eq!(h.last_saved()[0].state, CheckBackState::Cancelled);
    h.advance(10 * MINUTE);
    assert_eq!(h.posts().len(), 1);
}

/// ts: a check-back dropped three times is logged and left as a not-delivered card
#[test]
fn dropped_three_times_logs_and_leaves_card() {
    let h = Harness::new(HarnessOpts {
        outcome: Some(Arc::new(|post| {
            if post.wake {
                AgentNoticeOutcome::Dropped { reason: "The notice could not be saved.".into(), gone: false }
            } else {
                AgentNoticeOutcome::Recorded
            }
        })),
        ..Default::default()
    });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    h.advance(5 * MINUTE);
    h.advance(MINUTE);
    h.advance(MINUTE);
    let posts = h.posts();
    assert_eq!(posts.iter().filter(|p| p.wake).count(), 3);
    let card = posts.iter().find(|p| !p.wake).expect("card");
    assert_eq!(card.notice.title, "Check-back not delivered (due 2:55 PM)");
    assert_eq!(h.last_saved()[0].state, CheckBackState::Fired);
    assert!(h.logs().iter().any(|l| l.contains("not delivered after 3 attempts")));
    h.advance(60 * MINUTE);
    assert_eq!(h.posts().iter().filter(|p| p.wake).count(), 3);
}

/// ts: a check-back waiting to be tried again keeps its attempts across a restart
#[test]
fn retry_attempts_survive_restart() {
    let h = Harness::new(HarnessOpts {
        outcome: Some(Arc::new(|_| AgentNoticeOutcome::Dropped {
            reason: "The notice could not be saved.".into(),
            gone: false,
        })),
        ..Default::default()
    });
    h.check_backs.set("chat-1", WakeUpWhen::InMinutes(5), "Look at the build", None);
    h.advance(5 * MINUTE);
    h.advance(MINUTE);
    assert_eq!(h.last_saved()[0].attempts, Some(2));
    let saved_json: Vec<Value> = h.last_saved().iter().map(|r| serde_json::to_value(r).expect("json")).collect();

    let relaunch = Harness::new(HarnessOpts {
        outcome: Some(Arc::new(|post| {
            if post.wake {
                AgentNoticeOutcome::Dropped { reason: "still".into(), gone: false }
            } else {
                AgentNoticeOutcome::Recorded
            }
        })),
        ..Default::default()
    });
    relaunch.sleep(7 * MINUTE);
    relaunch.check_backs.restore(&saved_json);
    let posts = relaunch.posts();
    assert_eq!(posts.iter().filter(|p| p.wake).count(), 1);
    assert_eq!(
        posts.iter().find(|p| !p.wake).map(|p| p.notice.title.as_str()),
        Some("Check-back not delivered (due 2:55 PM)")
    );
}
