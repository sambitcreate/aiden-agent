//! port-of: main/services/chat-triage.test.ts

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::triage::{MAX_CHAT_TRIAGE_ENTRIES, SNOOZE_WAKE_CHECK_MS};
use aiden_chats::{
    AttentionRun, AttentionRunSource, ChatTriageStore, Subscription, TriageEntry, TriagePatch, TriageResult,
    TriageSnapshot, inverse_triage_patch, is_chat_triage_patch, parse_chat_triage_request,
    set_chat_triage_from_renderer, snooze_options, wake_triage_on_attention,
};
use aiden_core::{Clock, FakeClock};
use aiden_json::{Object, Value, json};

use crate::support::Scratch;

fn fixed(now: i64) -> Option<Arc<dyn Clock>> {
    Some(Arc::new(FakeClock::new(now)))
}

fn pin() -> TriagePatch {
    TriagePatch { pinned: Some(true), ..Default::default() }
}

fn done(value: bool) -> TriagePatch {
    TriagePatch { done: Some(value), ..Default::default() }
}

fn snooze(until: f64) -> TriagePatch {
    TriagePatch { snooze_until: Some(Some(until)), ..Default::default() }
}

fn entry_of(snapshot: &TriageSnapshot, id: &str) -> Option<TriageEntry> {
    snapshot.chats.iter().find(|(chat, _)| chat == id).map(|(_, e)| e.clone())
}

/// ts: pin, done and snooze are independent fields that persist across restarts
#[test]
fn pin_done_and_snooze_are_independent_fields_that_persist_across_restarts() {
    let root = Scratch::new("aiden-chat-triage-");
    let clock = Arc::new(FakeClock::new(1_000));
    let published: Arc<Mutex<Vec<TriageSnapshot>>> = Arc::default();
    let sink = published.clone();
    let store = ChatTriageStore::new(
        root.path(),
        Some(clock.clone()),
        Some(Arc::new(move |s| sink.lock().unwrap().push(s.clone()))),
    );

    assert!(matches!(store.set("chat-a", &pin(), None).unwrap(), TriageResult::Ok(_)));
    clock.set_now_ms(2_000);
    store.set("chat-a", &done(true), None).unwrap();
    clock.set_now_ms(3_000);
    store.set("chat-a", &snooze(10_000.0), None).unwrap();

    let entry = store.get("chat-a").unwrap();
    let expected = TriageEntry {
        revision: 3.0,
        updated_at: 3_000.0,
        pinned_at: Some(1_000.0),
        done_at: Some(2_000.0),
        snoozed_until: Some(10_000.0),
    };
    assert_eq!(entry, Some(expected));
    let published = published.lock().unwrap().clone();
    assert_eq!(published.len(), 3);
    assert!(published[2].revision > published[0].revision);

    // Pinning again keeps the original pin time, so the shelf order is stable.
    clock.set_now_ms(4_000);
    store.set("chat-a", &pin(), None).unwrap();
    assert_eq!(store.get("chat-a").unwrap().unwrap().pinned_at, Some(1_000.0));

    let reopened = ChatTriageStore::new(root.path(), None, None);
    assert_eq!(reopened.get("chat-a").unwrap().unwrap().done_at, Some(2_000.0));
    assert_eq!(reopened.get("chat-a").unwrap().unwrap().revision, 4.0);
}

/// ts: ifRevision only lands when nothing else changed the chat
#[test]
fn if_revision_only_lands_when_nothing_else_changed_the_chat() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = ChatTriageStore::new(root.path(), fixed(50), None);

    // A chat with no triage reads as revision 0.
    let TriageResult::Ok(first) = store.set("chat-a", &done(true), Some(0.0)).unwrap() else { panic!("refused") };
    assert_eq!(first.revision, 1.0);

    // Another surface pins it meanwhile, so an Undo built on revision 1 is refused.
    store.set("chat-a", &pin(), None).unwrap();
    let undo = store.set("chat-a", &done(false), Some(1.0)).unwrap();
    let TriageResult::RevisionConflict { entry, current_revision } = undo else { panic!("expected a conflict") };
    assert_eq!(entry.map(|e| e.revision), Some(2.0));
    assert_eq!(current_revision, 2.0);
    assert_eq!(store.get("chat-a").unwrap().unwrap().done_at, Some(50.0));

    assert!(matches!(store.set("chat-a", &done(false), Some(2.0)).unwrap(), TriageResult::Ok(_)));
    assert_eq!(store.get("chat-a").unwrap().unwrap().done_at, None);
}

/// ts: bad ids, empty patches and out-of-range snoozes are refused
#[test]
fn bad_ids_empty_patches_and_out_of_range_snoozes_are_refused() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = ChatTriageStore::new(root.path(), fixed(1_000), None);
    assert_eq!(store.set("../escape", &done(true), None).unwrap(), TriageResult::Invalid);
    assert_eq!(store.set("chat-a", &TriagePatch::default(), None).unwrap(), TriageResult::Invalid);
    assert_eq!(store.set("chat-a", &snooze(1_000.0 + 367.0 * 86_400_000.0), None).unwrap(), TriageResult::Invalid);
    assert_eq!(store.set("chat-a", &snooze(1.5), None).unwrap(), TriageResult::Invalid);
    assert!(store.snapshot().unwrap().chats.is_empty());

    // A snooze already in the past simply clears the snooze.
    store.set("chat-a", &snooze(5_000.0), None).unwrap();
    store.set("chat-a", &snooze(500.0), None).unwrap();
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, None);
}

/// ts: a corrupt or foreign file loads as empty and bad entries are dropped
#[test]
fn a_corrupt_or_foreign_file_loads_as_empty_and_bad_entries_are_dropped() {
    let root = Scratch::new("aiden-chat-triage-");
    root.write(
        "chat-triage.json",
        &aiden_json::to_string(&json!({
            "version": 1,
            "chats": { "good": { "revision": 2, "updatedAt": 10, "doneAt": 9 }, "../bad": { "revision": 1, "updatedAt": 1 },
                       "zero": { "revision": 0, "updatedAt": 1 }, "junk": "nope" }
        })),
    );
    let store = ChatTriageStore::new(root.path(), None, None);
    let ids: Vec<_> = store.snapshot().unwrap().chats.into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["good"]);

    let other = Scratch::new("aiden-chat-triage-");
    other.write("chat-triage.json", "{not json");
    let corrupt = ChatTriageStore::new(other.path(), fixed(5), None);
    assert!(corrupt.snapshot().unwrap().chats.is_empty());
    assert!(matches!(corrupt.set("chat-a", &pin(), None).unwrap(), TriageResult::Ok(_)));
}

fn write_chats(root: &Scratch, chats: Object) {
    root.write("chat-triage.json", &aiden_json::to_string(&json!({ "version": 1, "chats": Value::Object(chats) })));
}

/// ts: the map stays bounded and drops empty entries before set ones
#[test]
fn the_map_stays_bounded_and_drops_empty_entries_before_set_ones() {
    let root = Scratch::new("aiden-chat-triage-");
    let mut chats = Object::new();
    for index in 0..MAX_CHAT_TRIAGE_ENTRIES {
        let entry = if index == 0 {
            json!({ "revision": 1, "updatedAt": 1 })
        } else {
            json!({ "revision": 1, "updatedAt": 1, "doneAt": 1 })
        };
        chats.insert(format!("chat-{index}"), entry);
    }
    write_chats(&root, chats);
    let store = ChatTriageStore::new(root.path(), fixed(100), None);
    store.set("newcomer", &pin(), None).unwrap();
    let after = store.snapshot().unwrap();
    assert_eq!(after.chats.len(), MAX_CHAT_TRIAGE_ENTRIES);
    assert_eq!(entry_of(&after, "newcomer").unwrap().pinned_at, Some(100.0));
    assert_eq!(entry_of(&after, "chat-0"), None);
    assert_eq!(entry_of(&after, "chat-1").unwrap().done_at, Some(1.0));
}

/// ts: a full map drops Done marks and passed snoozes before pins and live snoozes
#[test]
fn a_full_map_drops_done_marks_and_passed_snoozes_before_pins_and_live_snoozes() {
    let root = Scratch::new("aiden-chat-triage-");
    let mut chats = Object::new();
    // Pins and live snoozes are the oldest entries, so recency alone would drop them first.
    chats.insert("pinned-old", json!({ "revision": 1, "updatedAt": 1, "pinnedAt": 1 }));
    chats.insert("snoozed-old", json!({ "revision": 1, "updatedAt": 1, "snoozedUntil": 10_000 }));
    chats.insert("woke-old", json!({ "revision": 1, "updatedAt": 2, "snoozedUntil": 50 }));
    for index in 3..MAX_CHAT_TRIAGE_ENTRIES {
        let at = 10 + index;
        chats.insert(format!("done-{index}"), json!({ "revision": 1, "updatedAt": at, "doneAt": at }));
    }
    write_chats(&root, chats);
    let now = AtomicI64::new(100);
    let store = ChatTriageStore::new(root.path(), fixed(now.load(Ordering::SeqCst)), None);
    store.set("newcomer", &done(true), None).unwrap();
    store.set("another", &done(true), None).unwrap();
    let after = store.snapshot().unwrap();
    assert_eq!(after.chats.len(), MAX_CHAT_TRIAGE_ENTRIES);
    assert_eq!(entry_of(&after, "pinned-old").unwrap().pinned_at, Some(1.0));
    assert_eq!(entry_of(&after, "snoozed-old").unwrap().snoozed_until, Some(10_000.0));
    // The passed snooze and then the oldest Done mark made room.
    assert_eq!(entry_of(&after, "woke-old"), None);
    assert_eq!(entry_of(&after, "done-3"), None);
    assert_eq!(entry_of(&after, "done-4").unwrap().done_at, Some(14.0));
    assert!(entry_of(&after, "newcomer").is_some() && entry_of(&after, "another").is_some());
}

/// ts: remove forgets a deleted chat
#[test]
fn remove_forgets_a_deleted_chat() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = ChatTriageStore::new(root.path(), fixed(1), None);
    store.set("chat-a", &done(true), None).unwrap();
    store.remove("chat-a").unwrap();
    assert_eq!(store.get("chat-a").unwrap(), None);
}

/// Manual timers (`manualTimers()`), fired by the test.
#[derive(Default)]
struct ManualTimer {
    next: AtomicU64,
    slots: Mutex<Vec<TimerSlot>>,
}

struct TimerSlot {
    handle: u64,
    callback: Arc<dyn Fn() + Send + Sync>,
    ms: u64,
    cleared: bool,
}

impl ManualTimer {
    fn live(&self) -> Vec<(u64, u64)> {
        self.slots.lock().unwrap().iter().filter(|s| !s.cleared).map(|s| (s.handle, s.ms)).collect()
    }

    fn fire_first(&self) {
        let callback = {
            let mut slots = self.slots.lock().unwrap();
            let Some(slot) = slots.iter_mut().find(|s| !s.cleared) else { panic!("no timer armed") };
            slot.cleared = true;
            slot.callback.clone()
        };
        callback();
    }
}

impl aiden_chats::TriageTimer for ManualTimer {
    fn set(&self, callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> u64 {
        let handle = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.slots.lock().unwrap().push(TimerSlot { handle, callback, ms, cleared: false });
        handle
    }

    fn clear(&self, handle: u64) {
        let mut slots = self.slots.lock().unwrap();
        if let Some(slot) = slots.iter_mut().find(|s| s.handle == handle) {
            slot.cleared = true;
        }
    }
}

fn timer_store(root: &Scratch, clock: Arc<FakeClock>, timers: &Arc<ManualTimer>) -> ChatTriageStore {
    ChatTriageStore::with_options(
        root.path(),
        aiden_chats::ChatTriageStoreOptions { clock: Some(clock), timer: Some(timers.clone()), ..Default::default() },
    )
}

/// ts: one timer wakes the next snooze and wake() brings a chat back early
#[test]
fn one_timer_wakes_the_next_snooze_and_wake_brings_a_chat_back_early() {
    let root = Scratch::new("aiden-chat-triage-");
    let clock = Arc::new(FakeClock::new(1_000));
    let timers = Arc::new(ManualTimer::default());
    let published = Arc::new(Mutex::new(0usize));
    let counter = published.clone();
    let store = ChatTriageStore::with_options(
        root.path(),
        aiden_chats::ChatTriageStoreOptions {
            clock: Some(clock.clone()),
            timer: Some(timers.clone()),
            on_change: Some(Arc::new(move |_| *counter.lock().unwrap() += 1)),
            ..Default::default()
        },
    );
    store.start().unwrap();
    assert!(timers.live().is_empty());

    store.set("late", &snooze(9_000.0), None).unwrap();
    store.set("soon", &snooze(4_000.0), None).unwrap();
    assert_eq!(timers.live().len(), 1);
    assert_eq!(timers.live()[0].1, 3_000);

    clock.set_now_ms(4_000);
    timers.fire_first();
    assert_eq!(store.get("soon").unwrap().unwrap().snoozed_until, None);
    assert_eq!(store.get("late").unwrap().unwrap().snoozed_until, Some(9_000.0));
    assert_eq!(timers.live().len(), 1);
    assert_eq!(timers.live()[0].1, 5_000);

    // An approval arrives on the snoozed chat: it wakes now and its revision moves,
    // so an Undo of the snooze built on the old revision is refused.
    let before = store.get("late").unwrap().unwrap().revision;
    assert!(store.wake("late").unwrap());
    assert_eq!(store.get("late").unwrap().unwrap().snoozed_until, None);
    assert_eq!(store.get("late").unwrap().unwrap().revision, before + 1.0);
    assert!(!store.wake("late").unwrap());
    assert!(!store.wake("unknown").unwrap());
    assert!(timers.live().is_empty());
    assert!(*published.lock().unwrap() >= 4);
}

/// ts: start() clears snoozes that passed while the app was closed
#[test]
fn start_clears_snoozes_that_passed_while_the_app_was_closed() {
    let root = Scratch::new("aiden-chat-triage-");
    let first = ChatTriageStore::with_options(
        root.path(),
        aiden_chats::ChatTriageStoreOptions { clock: fixed(1_000), ..Default::default() },
    );
    let mut patch = snooze(2_000.0);
    patch.pinned = Some(true);
    first.set("chat-a", &patch, None).unwrap();

    let timers = Arc::new(ManualTimer::default());
    let reopened = timer_store(&root, Arc::new(FakeClock::new(3_000)), &timers);
    reopened.start().unwrap();
    let entry = reopened.get("chat-a").unwrap().unwrap();
    assert_eq!(entry.snoozed_until, None);
    assert_eq!(entry.pinned_at, Some(1_000.0));
}

/// A fake `HostRunRegistry.onChange`.
type FakeListener = Arc<dyn Fn(&AttentionRun, bool) + Send + Sync>;

#[derive(Default)]
struct FakeRuns {
    listeners: Arc<Mutex<Vec<FakeListener>>>,
}

impl FakeRuns {
    fn emit(&self, chat_id: &str, state: &str, approvals: &[&str], questions: &[&str], removed: bool) {
        let summary = AttentionRun {
            run_id: format!("run-{chat_id}"),
            chat_id: chat_id.to_owned(),
            state: state.to_owned(),
            pending_approval_ids: approvals.iter().map(|s| (*s).to_owned()).collect(),
            pending_question_ids: questions.iter().map(|s| (*s).to_owned()).collect(),
        };
        let listeners: Vec<_> = self.listeners.lock().unwrap().clone();
        for listener in listeners {
            listener(&summary, removed);
        }
    }
}

impl AttentionRunSource for FakeRuns {
    fn on_change(&self, listener: aiden_chats::AttentionListener) -> Subscription {
        self.listeners.lock().unwrap().push(listener.clone());
        let listeners = self.listeners.clone();
        Subscription::new(move || {
            let mut guard = listeners.lock().unwrap();
            if let Some(index) = guard.iter().position(|l| Arc::ptr_eq(l, &listener)) {
                guard.remove(index);
            }
        })
    }
}

/// ts: a run that needs approval, input or has failed wakes its snoozed chat
#[test]
fn a_run_that_needs_approval_input_or_has_failed_wakes_its_snoozed_chat() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = Arc::new(ChatTriageStore::new(root.path(), fixed(1_000), None));
    let runs = Arc::new(FakeRuns::default());
    let stop = wake_triage_on_attention(runs.clone(), store.clone());
    // Every chat is snoozed, so a wake shows as a cleared snooze.
    for chat in ["a", "b", "c", "d", "e", "f", "g"] {
        store.set(chat, &snooze(60_000.0), None).unwrap();
    }
    runs.emit("a", "working", &[], &[], false);
    runs.emit("b", "needs_approval", &["approval-b"], &[], false);
    runs.emit("c", "needs_input", &[], &["question-c"], false);
    runs.emit("d", "failed", &[], &[], false);
    runs.emit("e", "done", &[], &[], false);
    runs.emit("f", "failed", &[], &[], true);
    let snoozed = |chat: &str| store.get(chat).unwrap().unwrap().snoozed_until;
    assert_eq!(snoozed("b"), None);
    assert_eq!(snoozed("c"), None);
    assert_eq!(snoozed("d"), None);
    assert_eq!(snoozed("a"), Some(60_000.0));
    assert_eq!(snoozed("e"), Some(60_000.0));
    assert_eq!(snoozed("f"), Some(60_000.0));
    stop.unsubscribe();
    runs.emit("g", "failed", &[], &[], false);
    assert_eq!(snoozed("g"), Some(60_000.0));
}

/// ts: answering one of two approvals keeps a snooze set while the run waits; a new ask wakes it
#[test]
fn answering_one_of_two_approvals_keeps_a_snooze_set_while_the_run_waits_a_new_ask_wakes_it() {
    let root = Scratch::new("aiden-chat-triage-");
    let clock = Arc::new(FakeClock::new(1_000));
    let timers = Arc::new(ManualTimer::default());
    let store = Arc::new(timer_store(&root, clock.clone(), &timers));
    store.start().unwrap();
    let runs = Arc::new(FakeRuns::default());
    let stop = wake_triage_on_attention(runs.clone(), store.clone());

    // The run asks two approvals, then the person snoozes the chat anyway.
    runs.emit("chat-a", "needs_approval", &["approval-1", "approval-2"], &[], false);
    clock.set_now_ms(2_000);
    store.set("chat-a", &snooze(60_000.0), None).unwrap();

    // One is answered: still waiting, nothing new asked. The snooze stays.
    runs.emit("chat-a", "needs_approval", &["approval-2"], &[], false);
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, Some(60_000.0));

    // A new approval arrives: the chat comes back.
    runs.emit("chat-a", "needs_approval", &["approval-2", "approval-3"], &[], false);
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, None);

    // Snoozed again, then the run moves on and comes back to waiting: that wakes it too.
    store.set("chat-a", &snooze(60_000.0), None).unwrap();
    runs.emit("chat-a", "working", &[], &[], false);
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, Some(60_000.0));
    runs.emit("chat-a", "needs_input", &[], &["question-1"], false);
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, None);
    stop.unsubscribe();
}

/// ts: answering an approval while the run's question still waits keeps a snooze set during the wait
#[test]
fn answering_an_approval_while_the_runs_question_still_waits_keeps_a_snooze_set_during_the_wait() {
    let root = Scratch::new("aiden-chat-triage-");
    let clock = Arc::new(FakeClock::new(1_000));
    let timers = Arc::new(ManualTimer::default());
    let store = Arc::new(timer_store(&root, clock.clone(), &timers));
    store.start().unwrap();
    let runs = Arc::new(FakeRuns::default());
    let stop = wake_triage_on_attention(runs.clone(), store.clone());

    // The run waits on an approval and a question; the person snoozes the chat.
    runs.emit("chat-a", "needs_approval", &["approval-1"], &["question-1"], false);
    clock.set_now_ms(2_000);
    store.set("chat-a", &snooze(60_000.0), None).unwrap();

    // The approval is answered and the run reads as waiting on its answer: the same wait, nothing new asked.
    runs.emit("chat-a", "needs_input", &[], &["question-1"], false);
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, Some(60_000.0));

    // The run fails: that wakes it.
    runs.emit("chat-a", "failed", &[], &[], false);
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, None);
    stop.unsubscribe();
}

/// ts: a listener that throws on a write is logged, and never fails the write or stops the next snooze
#[test]
fn a_listener_that_throws_on_a_write_is_logged_and_never_fails_the_write_or_stops_the_next_snooze() {
    let root = Scratch::new("aiden-chat-triage-");
    let timers = Arc::new(ManualTimer::default());
    let fail = Arc::new(AtomicBool::new(false));
    let logged: Arc<Mutex<Vec<String>>> = Arc::default();
    let (flag, errors) = (fail.clone(), logged.clone());
    let store = ChatTriageStore::with_options(
        root.path(),
        aiden_chats::ChatTriageStoreOptions {
            clock: fixed(1_000),
            timer: Some(timers.clone()),
            on_change_result: Some(Arc::new(move |_| {
                if flag.load(Ordering::SeqCst) { Err("broadcast failed".to_owned()) } else { Ok(()) }
            })),
            log_error: Some(Arc::new(move |_, error| errors.lock().unwrap().push(error.to_owned()))),
            ..Default::default()
        },
    );
    store.start().unwrap();
    store.set("later", &snooze(9_000.0), None).unwrap();
    store.set("soon", &snooze(5_000.0), None).unwrap();
    assert_eq!(timers.live().len(), 1);
    assert_eq!(timers.live()[0].1, 4_000);

    // Waking the sooner chat, or forgetting it, leaves the later one armed even when the broadcast fails.
    fail.store(true, Ordering::SeqCst);
    let live = || timers.live().iter().map(|(_, ms)| *ms).collect::<Vec<_>>();
    assert!(store.wake("soon").unwrap());
    assert_eq!(store.get("soon").unwrap().unwrap().snoozed_until, None);
    assert_eq!(live(), [8_000]);
    assert!(matches!(store.set("other", &snooze(3_000.0), None).unwrap(), TriageResult::Ok(_)));
    assert_eq!(store.get("other").unwrap().unwrap().snoozed_until, Some(3_000.0));
    assert_eq!(live(), [2_000]);
    store.remove("other").unwrap();
    assert_eq!(store.get("other").unwrap(), None);
    assert_eq!(live(), [8_000]);
    assert_eq!(logged.lock().unwrap().len(), 3, "each failed announcement is logged");
}

/// ts: a failed clear still re-arms, and a wake check after a clock jump clears a passed snooze
#[test]
fn a_failed_clear_still_re_arms_and_a_wake_check_after_a_clock_jump_clears_a_passed_snooze() {
    let root = Scratch::new("aiden-chat-triage-");
    let clock = Arc::new(FakeClock::new(1_000));
    let timers = Arc::new(ManualTimer::default());
    let fail = Arc::new(AtomicBool::new(false));
    let logged: Arc<Mutex<Vec<String>>> = Arc::default();
    let (flag, errors) = (fail.clone(), logged.clone());
    let store = ChatTriageStore::with_options(
        root.path(),
        aiden_chats::ChatTriageStoreOptions {
            clock: Some(clock.clone()),
            timer: Some(timers.clone()),
            on_change_result: Some(Arc::new(move |_| {
                if flag.load(Ordering::SeqCst) { Err("broadcast failed".to_owned()) } else { Ok(()) }
            })),
            log_error: Some(Arc::new(move |_, error| errors.lock().unwrap().push(error.to_owned()))),
            ..Default::default()
        },
    );
    store.start().unwrap();
    store.set("soon", &snooze(5_000.0), None).unwrap();
    store.set("later", &snooze(500_000.0), None).unwrap();
    assert_eq!(timers.live().len(), 1);
    assert_eq!(timers.live()[0].1, 4_000);

    // The clear that the timer runs fails part-way: the next snooze is still armed.
    clock.set_now_ms(5_000);
    fail.store(true, Ordering::SeqCst);
    timers.fire_first();
    assert_eq!(timers.live().len(), 1);
    fail.store(false, Ordering::SeqCst);
    assert_eq!(store.get("soon").unwrap().unwrap().snoozed_until, None);
    assert_eq!(logged.lock().unwrap().len(), 1, "the failed announcement of the snooze ending is logged");
    // A far snooze is checked at least once a minute, so a clock change is caught.
    assert_eq!(timers.live()[0].1, SNOOZE_WAKE_CHECK_MS);

    // The clock jumps past the later snooze (sleep, a manual change) before the
    // timer fires; the resume or unlock check clears it at once.
    clock.set_now_ms(600_000);
    store.check_snoozes().unwrap();
    assert_eq!(store.get("later").unwrap().unwrap().snoozed_until, None);
    assert!(timers.live().is_empty());
}

/// ts: a failed snooze clear waits before retrying and recovers once storage is writable
#[test]
fn a_failed_snooze_clear_waits_before_retrying_and_recovers_once_storage_is_writable() {
    let root = Scratch::new("aiden-chat-triage-");
    let clock = Arc::new(FakeClock::new(100));
    let timers = Arc::new(ManualTimer::default());
    let store = timer_store(&root, clock.clone(), &timers);
    store.start().unwrap();
    store.set("chat-a", &snooze(200.0), None).unwrap();
    let file = root.join("chat-triage.json");
    fs::rename(&file, format!("{}.saved", file.display())).unwrap();
    fs::create_dir(&file).unwrap();
    clock.set_now_ms(200);
    assert!(store.check_snoozes().is_err());
    assert_eq!(timers.live().iter().map(|(_, ms)| *ms).collect::<Vec<_>>(), [SNOOZE_WAKE_CHECK_MS]);
    fs::remove_dir(&file).unwrap();
    fs::rename(format!("{}.saved", file.display()), &file).unwrap();
    store.check_snoozes().unwrap();
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, None);
}

/// ts: inverse patches restore only the fields an action touched
#[test]
fn inverse_patches_restore_only_the_fields_an_action_touched() {
    assert_eq!(inverse_triage_patch(None, &done(true), None).to_value(), json!({ "done": false }));
    let pinned = TriageEntry { revision: 2.0, updated_at: 1.0, pinned_at: Some(1.0), ..Default::default() };
    assert_eq!(
        inverse_triage_patch(Some(&pinned), &TriagePatch { pinned: Some(false), ..Default::default() }, None)
            .to_value(),
        json!({ "pinned": true })
    );
    let snoozed = TriageEntry { revision: 2.0, updated_at: 1.0, snoozed_until: Some(500.0), ..Default::default() };
    assert_eq!(inverse_triage_patch(Some(&snoozed), &snooze(900.0), None).to_value(), json!({ "snoozeUntil": 500 }));
    assert_eq!(inverse_triage_patch(None, &snooze(900.0), None).to_value(), json!({ "snoozeUntil": null }));
}

/// ts: patch validation accepts only known, well-formed fields
#[test]
fn patch_validation_accepts_only_known_well_formed_fields() {
    assert!(is_chat_triage_patch(&json!({ "done": true })));
    assert!(is_chat_triage_patch(&json!({ "snoozeUntil": null })));
    assert!(!is_chat_triage_patch(&json!({})));
    assert!(!is_chat_triage_patch(&json!({ "done": "yes" })));
    assert!(!is_chat_triage_patch(&json!({ "snoozeUntil": -1 })));
    assert!(!is_chat_triage_patch(&json!({ "archived": true })));
}

/// ts: snooze presets land on the acting device's local clock
#[test]
fn snooze_presets_land_on_the_acting_devices_local_clock() {
    // A Wednesday afternoon (2026-11-04 14:30 UTC).
    let wednesday = 1_793_802_600_000;
    let options = snooze_options(wednesday, 0);
    assert_eq!(options.iter().map(|o| o.preset).collect::<Vec<_>>(), ["hour", "evening", "tomorrow", "next_week"]);
    let at = |preset: &str| options.iter().find(|o| o.preset == preset).unwrap().until;
    assert_eq!(at("hour") - wednesday as f64, 3_600_000.0);
    assert_eq!(at("evening"), 1_793_815_200_000.0);
    assert_eq!(at("tomorrow"), 1_793_869_200_000.0);
    assert_eq!(at("next_week"), 1_794_214_800_000.0);

    // After 18:00 there is no "This evening".
    let late = snooze_options(1_793_815_200_000, 0);
    assert!(!late.iter().any(|o| o.preset == "evening"));

    // At 17:30 "This evening" would land before "1 hour", so it drops out and
    // the presets stay earliest first.
    let half_past_five = snooze_options(1_793_813_400_000, 0);
    assert_eq!(half_past_five.iter().map(|o| o.preset).collect::<Vec<_>>(), ["hour", "tomorrow", "next_week"]);
    for list in [&options, &half_past_five, &late] {
        let times: Vec<f64> = list.iter().map(|o| o.until).collect();
        let mut sorted = times.clone();
        sorted.sort_by(f64::total_cmp);
        assert_eq!(times, sorted);
    }

    // On a Monday, next week means the following Monday, not today.
    let monday = snooze_options(1_793_606_400_000, 0);
    let next_monday = monday.iter().find(|o| o.preset == "next_week").unwrap().until;
    assert_eq!(next_monday, 1_794_214_800_000.0);
    // On a Sunday, tomorrow is already Monday, so next week is the Monday after (8 days on).
    let sunday = snooze_options(1_794_168_000_000, 0);
    let sunday_next = sunday.iter().find(|o| o.preset == "next_week").unwrap().until;
    let sunday_tomorrow = sunday.iter().find(|o| o.preset == "tomorrow").unwrap().until;
    assert_eq!(sunday_next, 1_794_819_600_000.0);
    assert_eq!(sunday_tomorrow, 1_794_214_800_000.0);
    // On a Saturday, Monday is two days away and counts as next week.
    let saturday = snooze_options(1_794_045_600_000, 0);
    assert_eq!(saturday.iter().find(|o| o.preset == "next_week").unwrap().until, 1_794_214_800_000.0);

    // The same wall clock on a device five and a half hours east keeps the local presets:
    // 14:30 local is 09:00 UTC, and every preset comes back on that device's clock.
    let offset = 5 * 3_600_000 + 30 * 60_000;
    let now = 1_793_782_800_000; // 14:30 at UTC+05:30
    let local = snooze_options(now, offset);
    assert_eq!(local[0].until, (now + 3_600_000) as f64);
    assert_eq!(local.iter().find(|o| o.preset == "evening").unwrap().until, (1_793_815_200_000 - offset) as f64);
    assert_eq!(local.iter().find(|o| o.preset == "tomorrow").unwrap().until, (1_793_869_200_000 - offset) as f64);
}

/// ts: the desktop IPC parser copies only known fields and refuses bad input
#[test]
fn the_desktop_ipc_parser_copies_only_known_fields_and_refuses_bad_input() {
    let request = parse_chat_triage_request(&json!("chat-a"), &json!({ "done": true }), Some(&json!(3))).unwrap();
    assert_eq!(request.chat_id, "chat-a");
    assert_eq!(request.patch, json!({ "done": true }));
    assert_eq!(request.if_revision, Some(3.0));
    let no_revision = parse_chat_triage_request(&json!("chat-a"), &json!({ "snoozeUntil": null }), None).unwrap();
    assert_eq!(no_revision.patch, json!({ "snoozeUntil": null }));
    assert!(parse_chat_triage_request(&json!("../x"), &json!({ "done": true }), None).is_err());
    assert!(parse_chat_triage_request(&json!("chat-a"), &json!({ "done": true, "extra": 1 }), None).is_err());
    assert!(parse_chat_triage_request(&json!("chat-a"), &json!({ "done": true }), Some(&json!(-1))).is_err());
    assert!(parse_chat_triage_request(&json!("chat-a"), &json!({ "done": true }), Some(&json!("2"))).is_err());
}

/// ts: the desktop IPC refuses chats this host doesn't list, Bot chats and feature-owned chats, as the Remote route does
#[test]
fn the_desktop_ipc_refuses_chats_this_host_doesnt_list_bot_chats_and_feature_owned_chats_as_the_remote_route_does() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = ChatTriageStore::new(root.path(), fixed(100), None);
    let chats = vec![
        json!({ "id": "chat-a" }).as_object().unwrap().clone(),
        json!({ "id": "assistant-chat", "workspaceId": "assistant" }).as_object().unwrap().clone(),
        json!({ "id": "bot-chat", "botId": "bot-1" }).as_object().unwrap().clone(),
        json!({ "id": "design-chat", "owner": { "kind": "design-project", "projectId": "project-1" } })
            .as_object()
            .unwrap()
            .clone(),
    ];
    let ok = |id: &str, patch: Value| set_chat_triage_from_renderer(&chats, &store, &json!(id), &patch, None);
    assert!(matches!(ok("chat-a", json!({ "pinned": true })).unwrap(), TriageResult::Ok(_)));
    assert!(matches!(ok("assistant-chat", json!({ "done": true })).unwrap(), TriageResult::Ok(_)));
    assert!(ok("gone", json!({ "pinned": true })).unwrap_err().contains("no longer exists"));
    assert!(ok("bot-chat", json!({ "done": true })).unwrap_err().contains("no longer exists"));
    assert!(ok("design-chat", json!({ "pinned": true })).unwrap_err().contains("no longer exists"));
    let mut ids: Vec<_> = store.snapshot().unwrap().chats.into_iter().map(|(id, _)| id).collect();
    ids.sort();
    assert_eq!(ids, ["assistant-chat", "chat-a"]);
}
