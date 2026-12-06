//! port-of: main/services/chat-turn-admission.test.ts

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::admission::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnError, ChatTurnLease, HandoffFailure, LeaseTimerId,
    LeaseTimers, PreparedSkillInvocation, SkillReservationRelease,
};
use aiden_shared::skill_provenance::SkillProvenanceV1;

fn prepared_skill() -> PreparedSkillInvocation {
    PreparedSkillInvocation {
        formatted_prompt: "x".repeat(256),
        provenance: SkillProvenanceV1 { name: "Review".to_owned(), source: "configured" },
        workspace_id: "workspace-1".to_owned(),
        user_message_id: "message-1".to_owned(),
    }
}

fn options() -> ChatTurnAdmissionOptions {
    ChatTurnAdmissionOptions::default()
}

type TimerCallback = Box<dyn FnOnce() + Send + Sync>;

/// `t.mock.timers`: expiries fire only when the test advances the clock.
#[derive(Default)]
struct MockTimers {
    now: Mutex<f64>,
    next: AtomicU64,
    timers: Mutex<Vec<(LeaseTimerId, f64, Option<TimerCallback>)>>,
}

impl MockTimers {
    fn tick(&self, milliseconds: f64) {
        let now = {
            let mut now = self.now.lock().unwrap();
            *now += milliseconds;
            *now
        };
        let due: Vec<_> = {
            let mut timers = self.timers.lock().unwrap();
            let mut due = Vec::new();
            let mut index = 0;
            while index < timers.len() {
                if timers[index].1 <= now {
                    due.push(timers.remove(index).2);
                } else {
                    index += 1;
                }
            }
            due
        };
        for callback in due.into_iter().flatten() {
            callback();
        }
    }
}

impl LeaseTimers for MockTimers {
    fn schedule(&self, delay_ms: f64, callback: Box<dyn FnOnce() + Send + Sync>) -> LeaseTimerId {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let due = *self.now.lock().unwrap() + delay_ms;
        self.timers.lock().unwrap().push((id, due, Some(callback)));
        id
    }

    fn cancel(&self, id: LeaseTimerId) {
        self.timers.lock().unwrap().retain(|(timer, _, _)| *timer != id);
    }
}

fn admission_with_timers(timers: &Arc<MockTimers>) -> ChatTurnAdmission {
    ChatTurnAdmission::with_timers(options(), timers.clone())
}

fn begin(admission: &ChatTurnAdmission, chat: &str, turn: &str, owner: &str) -> ChatTurnLease {
    admission.try_begin(chat, turn, owner, false).expect("lease")
}

/// ts: append payload admission bounds concurrent distinct-chat retention and releases exactly
#[test]
fn append_payload_admission_bounds_concurrent_distinct_chat_retention_and_releases_exactly() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_append_turns: 2.0, max_append_bytes: 100.0, ..options() },
        timers,
    );
    let first = admission.try_begin("chat-1", "turn-1", "owner", false);
    let second = admission.try_begin("chat-2", "turn-2", "owner", false);
    let rejected = admission.try_begin("chat-3", "turn-3", "owner", false);
    assert!(first.is_some() && second.is_some() && rejected.is_some());
    let (first, second, rejected) = (first.unwrap(), second.unwrap(), rejected.unwrap());

    assert_eq!(first.reserve_append_payload(60.0), Ok(()));
    assert_eq!(second.reserve_append_payload(40.0), Ok(()));
    assert_eq!(rejected.reserve_append_payload(1.0), Err(ChatTurnError::AppendCapacity));
    assert_eq!(first.reserve_append_payload(1.0), Err(ChatTurnError::AppendUnavailable));

    assert_eq!(first.release(), Ok(()));
    assert_eq!(rejected.reserve_append_payload(60.0), Err(ChatTurnError::AppendCapacity));
    assert_eq!(first.settle_async_work(false), Ok(()));
    assert_eq!(rejected.reserve_append_payload(60.0), Ok(()));
    assert_eq!(second.release(), Ok(()));
    assert_eq!(second.settle_async_work(false), Ok(()));
    assert_eq!(rejected.release(), Ok(()));
    assert_eq!(rejected.settle_async_work(false), Ok(()));

    let recovered = admission.try_begin("chat-4", "turn-4", "owner", false);
    assert!(recovered.is_some());
    let recovered = recovered.unwrap();
    assert_eq!(recovered.reserve_append_payload(100.0), Ok(()));
    assert_eq!(recovered.release(), Ok(()));
    assert_eq!(recovered.settle_async_work(false), Ok(()));
}

/// ts: append payload admission rejects byte overflow without leaking its lease budget
#[test]
fn append_payload_admission_rejects_byte_overflow_without_leaking_its_lease_budget() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_append_turns: 1.0, max_append_bytes: 10.0, ..options() },
        timers,
    );
    let oversized = admission.try_begin("chat-1", "turn-1", "owner", false);
    assert!(oversized.is_some());
    let oversized = oversized.unwrap();
    assert_eq!(oversized.reserve_append_payload(11.0), Err(ChatTurnError::AppendCapacity));
    assert_eq!(oversized.release(), Ok(()));
    assert_eq!(oversized.settle_async_work(false), Ok(()));

    let exact = admission.try_begin("chat-2", "turn-2", "owner", false);
    assert!(exact.is_some());
    let exact = exact.unwrap();
    assert_eq!(exact.reserve_append_payload(10.0), Ok(()));
    assert_eq!(exact.release(), Ok(()));
    assert_eq!(exact.settle_async_work(false), Ok(()));
}

/// ts: generation handoff remains closed until append async work has settled
#[test]
fn generation_handoff_remains_closed_until_append_async_work_has_settled() {
    let timers = Arc::new(MockTimers::default());
    let admission = admission_with_timers(&timers);
    let lease = begin(&admission, "chat-1", "turn-1", "owner-1");
    let registrations = std::cell::Cell::new(0usize);

    assert!(!admission.owns("chat-1", "turn-1", "owner-1"));
    assert_eq!(
        admission.handoff("chat-1", "turn-1", "owner-1", |_skill, _refund| {
            registrations.set(registrations.get() + 1);
            Ok::<(), ()>(())
        }),
        Ok(false),
    );
    assert_eq!(registrations.get(), 0);
    assert!(lease.is_active());

    assert_eq!(lease.settle_async_work(false), Ok(()));
    assert!(admission.owns("chat-1", "turn-1", "owner-1"));
    assert_eq!(
        admission.handoff("chat-1", "turn-1", "owner-1", |_skill, _refund| {
            registrations.set(registrations.get() + 1);
            Ok::<(), ()>(())
        }),
        Ok(true),
    );
    assert_eq!(registrations.get(), 1);
    assert!(!admission.is_admitted("chat-1"));
}

/// ts: settled cached receipts remain byte-budgeted while allowing generation handoff
#[test]
fn settled_cached_receipts_remain_byte_budgeted_while_allowing_generation_handoff() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_append_turns: 2.0, max_append_bytes: 100.0, ..options() },
        timers,
    );
    let first = admission.try_begin("chat-1", "turn-1", "owner", false);
    let second = admission.try_begin("chat-2", "turn-2", "owner", false);
    assert!(first.is_some() && second.is_some());
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.reserve_append_payload(100.0), Ok(()));
    assert_eq!(first.settle_async_work(true), Ok(()));
    assert!(admission.owns("chat-1", "turn-1", "owner"));
    assert_eq!(second.reserve_append_payload(1.0), Err(ChatTurnError::AppendCapacity));
    assert_eq!(admission.handoff("chat-1", "turn-1", "owner", |_skill, _refund| Ok::<(), ()>(())), Ok(true));
    assert_eq!(second.reserve_append_payload(100.0), Ok(()));
    assert_eq!(second.settle_async_work(true), Ok(()));
    assert_eq!(second.release(), Ok(()));
    let third = admission.try_begin("chat-3", "turn-3", "owner", false);
    assert!(third.is_some());
    let third = third.unwrap();
    assert_eq!(third.reserve_append_payload(100.0), Ok(()));
    assert_eq!(third.release(), Ok(()));
    assert_eq!(third.settle_async_work(false), Ok(()));
}

/// ts: a lease that ends before, during or after its append keeps bytes charged to the actual holder
#[test]
fn a_lease_that_ends_before_during_or_after_its_append_keeps_bytes_charged_to_the_actual_holder() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { lease_ttl_ms: 10.0, max_append_turns: 1.0, max_append_bytes: 10.0, ..options() },
        timers.clone(),
    );
    let probe = || {
        let lease = admission.try_begin("chat-probe", "turn-probe", "probe", false).expect("probe lease");
        let admitted = lease.reserve_append_payload(10.0).is_ok();
        let _ = lease.release();
        let _ = lease.settle_async_work(false);
        admitted
    };

    let before = admission.try_begin("chat-before", "turn", "owner", false);
    assert!(before.is_some());
    let before = before.unwrap();
    assert_eq!(before.release(), Ok(()));
    assert_eq!(before.reserve_append_payload(10.0), Err(ChatTurnError::AppendUnavailable));
    assert_eq!(before.settle_async_work(false), Ok(()));
    assert!(probe(), "A lease revoked before reserving never held capacity");

    let during = admission.try_begin("chat-during", "turn", "owner", false);
    assert!(during.is_some());
    let during = during.unwrap();
    assert_eq!(during.reserve_append_payload(10.0), Ok(()));
    timers.tick(10.0);
    assert!(!during.is_active());
    assert!(admission.is_admitted("chat-during"), "Unsettled IO still occupies the chat");
    assert!(!probe(), "The in-flight append still holds its bytes after expiry");
    assert_eq!(during.settle_async_work(false), Ok(()));
    assert!(!admission.is_admitted("chat-during"));
    assert!(probe());

    let after = admission.try_begin("chat-after", "turn", "owner", false);
    assert!(after.is_some());
    let after = after.unwrap();
    assert_eq!(after.reserve_append_payload(10.0), Ok(()));
    assert_eq!(after.settle_async_work(true), Ok(()));
    assert!(!probe(), "A cached receipt holds its bytes while the lease is live");
    timers.tick(10.0);
    assert!(!admission.is_admitted("chat-after"));
    assert!(probe(), "Expiry of a settled lease is the receipt's real release");
}

/// ts: a stale lease cannot change the replacement turn on the same chat
#[test]
fn a_stale_lease_cannot_change_the_replacement_turn_on_the_same_chat() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_append_turns: 2.0, max_append_bytes: 100.0, ..options() },
        timers,
    );
    let stale = admission.try_begin("chat-1", "turn-1", "owner-a", false);
    assert!(stale.is_some());
    let stale = stale.unwrap();
    assert_eq!(stale.reserve_append_payload(60.0), Ok(()));
    assert_eq!(stale.release(), Ok(()));
    assert_eq!(stale.settle_async_work(false), Ok(()));

    let replacement = admission.try_begin("chat-1", "turn-2", "owner-b", false);
    assert!(replacement.is_some());
    let replacement = replacement.unwrap();
    assert_eq!(replacement.reserve_append_payload(100.0), Ok(()));

    assert_eq!(stale.release(), Ok(()));
    assert_eq!(stale.settle_async_work(false), Ok(()));
    assert_eq!(stale.reserve_append_payload(1.0), Err(ChatTurnError::AppendUnavailable));
    assert!(!admission.release_matching("chat-1", "turn-1", "owner-a"));
    assert_eq!(
        admission.handoff::<()>("chat-1", "turn-1", "owner-a", |_skill, _refund| {
            panic!("A stale identity cannot register a generation");
        }),
        Ok(false),
    );
    assert!(replacement.is_active());
    assert!(admission.is_admitted("chat-1"));
    let rival = admission.try_begin("chat-2", "turn-3", "owner-c", false);
    assert!(rival.is_some());
    assert_eq!(rival.unwrap().reserve_append_payload(1.0), Err(ChatTurnError::AppendCapacity));
}

/// ts: competing owners for one chat get one lease and the loser disturbs nothing
#[test]
fn competing_owners_for_one_chat_get_one_lease_and_the_loser_disturbs_nothing() {
    let timers = Arc::new(MockTimers::default());
    let admission = admission_with_timers(&timers);
    let winner = admission.try_begin("chat-1", "turn-renderer-a", "renderer-a", false);
    assert!(winner.is_some());
    let winner = winner.unwrap();
    assert!(admission.try_begin("chat-1", "turn-renderer-b", "renderer-b", false).is_none());
    assert!(admission.try_begin("chat-1", "turn-schedule", "scheduler", false).is_none());
    assert!(admission.try_begin("chat-1", "turn-remote", "remote", false).is_none());
    assert!(admission.try_begin("chat-2", "turn-busy", "renderer-a", true).is_none());
    assert_eq!(winner.settle_async_work(false), Ok(()));
    assert!(!admission.owns("chat-1", "turn-renderer-b", "renderer-b"));
    assert!(!admission.owns("chat-1", "turn-renderer-a", "renderer-b"));
    assert_eq!(
        admission.handoff::<()>("chat-1", "turn-renderer-a", "renderer-b", |_skill, _refund| {
            panic!("A mismatched owner cannot register a generation");
        }),
        Ok(false),
    );
    assert_eq!(
        admission.handoff("chat-1", "turn-renderer-a", "renderer-a", |_skill, _refund| Ok::<(), ()>(())),
        Ok(true)
    );
    assert!(!winner.is_active());
    assert!(!admission.is_admitted("chat-1"));
}

/// ts: release callbacks run once, after authority is gone, and late registrations run at once
#[test]
fn release_callbacks_run_once_after_authority_is_gone_and_late_registrations_run_at_once() {
    let timers = Arc::new(MockTimers::default());
    let admission = admission_with_timers(&timers);
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let first_order = order.clone();
    let first_lease = lease.clone();
    assert_eq!(
        lease.on_released(move || {
            first_order.lock().unwrap().push(format!("first:{}", first_lease.is_active()));
            let nested_order = first_order.clone();
            let _ = first_lease.on_released(move || {
                nested_order.lock().unwrap().push("nested".to_owned());
                Ok(())
            });
            let _ = first_lease.release();
            Ok(())
        }),
        Ok(()),
    );
    let second_order = order.clone();
    assert_eq!(
        lease.on_released(move || {
            second_order.lock().unwrap().push("second".to_owned());
            Ok(())
        }),
        Ok(()),
    );
    assert_eq!(lease.release(), Ok(()));
    assert_eq!(lease.release(), Ok(()));
    assert_eq!(*order.lock().unwrap(), ["first:false", "nested", "second"]);
    let late_order = order.clone();
    assert_eq!(
        lease.on_released(move || {
            late_order.lock().unwrap().push("late".to_owned());
            Ok(())
        }),
        Ok(()),
    );
    assert_eq!(*order.lock().unwrap(), ["first:false", "nested", "second", "late"]);
}

/// ts: a failed registration leaves the turn and its skill charge with the lease
#[test]
fn a_failed_registration_leaves_the_turn_and_its_skill_charge_with_the_lease() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_prepared_turns: 1.0, max_prepared_bytes: 1024.0 * 1024.0, ..options() },
        timers,
    );
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    assert_eq!(lease.reserve_skill_preparation(), Ok(()));
    assert_eq!(lease.prepare_skill_invocation(prepared_skill()), Ok(()));
    assert_eq!(lease.settle_async_work(false), Ok(()));

    let failed_release = Arc::new(Mutex::new(None::<SkillReservationRelease>));
    let captured = failed_release.clone();
    assert_eq!(
        admission.handoff("chat-1", "turn-1", "owner", move |_skill, refund| {
            *captured.lock().unwrap() = Some(refund.clone());
            refund.release();
            Err("registration failed")
        }),
        Err(HandoffFailure::Registration("registration failed")),
    );
    assert!(lease.is_active());
    assert!(admission.owns("chat-1", "turn-1", "owner"));
    let rival = admission.try_begin("chat-2", "turn-2", "owner", false);
    assert!(rival.is_some());
    let rival = rival.unwrap();
    assert_eq!(rival.reserve_skill_preparation(), Err(ChatTurnError::SkillCapacity));
    failed_release.lock().unwrap().as_ref().unwrap().release();
    assert_eq!(
        rival.reserve_skill_preparation(),
        Err(ChatTurnError::SkillCapacity),
        "A failed registration's release callback no longer owns the charge",
    );

    let seen = Arc::new(Mutex::new(None::<PreparedSkillInvocation>));
    let captured = seen.clone();
    let retry_release = Arc::new(Mutex::new(None::<SkillReservationRelease>));
    let captured_release = retry_release.clone();
    assert_eq!(
        admission.handoff("chat-1", "turn-1", "owner", move |skill, refund| {
            *captured.lock().unwrap() = skill.cloned();
            *captured_release.lock().unwrap() = Some(refund.clone());
            refund.release();
            Ok::<(), ()>(())
        }),
        Ok(true),
        "The caller may retry while the lease is intact",
    );
    assert_eq!(*seen.lock().unwrap(), Some(prepared_skill()));
    failed_release.lock().unwrap().as_ref().unwrap().release();
    assert_eq!(rival.reserve_skill_preparation(), Ok(()));
    let third = admission.try_begin("chat-3", "turn-3", "owner", false);
    assert!(third.is_some());
    assert_eq!(
        third.unwrap().reserve_skill_preparation(),
        Err(ChatTurnError::SkillCapacity),
        "The retry released the one slot exactly once",
    );
}

/// ts: an ended turn reports itself unavailable before looking at the skill payload
#[test]
fn an_ended_turn_reports_itself_unavailable_before_looking_at_the_skill_payload() {
    let timers = Arc::new(MockTimers::default());
    let admission = admission_with_timers(&timers);
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    assert_eq!(lease.release(), Ok(()));
    assert_eq!(lease.settle_async_work(false), Ok(()));
    assert_eq!(lease.prepare_skill_invocation(prepared_skill()), Err(ChatTurnError::SkillUnavailable));
}

/// ts: a skill release requested during registration completes exactly once at transfer
#[test]
fn a_skill_release_requested_during_registration_completes_exactly_once_at_transfer() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_prepared_turns: 1.0, max_prepared_bytes: 1024.0 * 1024.0, ..options() },
        timers,
    );
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    assert_eq!(lease.reserve_skill_preparation(), Ok(()));
    assert_eq!(lease.prepare_skill_invocation(prepared_skill()), Ok(()));
    assert_eq!(lease.settle_async_work(false), Ok(()));
    let release = Arc::new(Mutex::new(None::<SkillReservationRelease>));
    let captured = release.clone();
    assert_eq!(
        admission.handoff("chat-1", "turn-1", "owner", move |_skill, refund| {
            *captured.lock().unwrap() = Some(refund.clone());
            refund.release();
            Ok::<(), ()>(())
        }),
        Ok(true),
    );
    release.lock().unwrap().as_ref().unwrap().release();
    let next = admission.try_begin("chat-2", "turn-2", "owner", false);
    let rival = admission.try_begin("chat-3", "turn-3", "owner", false);
    assert!(next.is_some() && rival.is_some());
    let (next, rival) = (next.unwrap(), rival.unwrap());
    assert_eq!(next.reserve_skill_preparation(), Ok(()));
    assert_eq!(rival.reserve_skill_preparation(), Err(ChatTurnError::SkillCapacity));
}

/// ts: a release during registration leaves the skill charge with the generation, refunded once
#[test]
fn a_release_during_registration_leaves_the_skill_charge_with_the_generation_refunded_once() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_prepared_turns: 2.0, max_prepared_bytes: 64.0 * 1024.0 * 1024.0, ..options() },
        timers,
    );
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    assert_eq!(lease.reserve_skill_preparation(), Ok(()));
    assert_eq!(lease.prepare_skill_invocation(prepared_skill()), Ok(()));
    assert_eq!(lease.settle_async_work(false), Ok(()));
    let release_active_skill = Arc::new(Mutex::new(None::<SkillReservationRelease>));
    let captured = release_active_skill.clone();
    let admission_ref = admission.clone();
    let lease_ref = lease.clone();
    assert_eq!(
        admission.handoff("chat-1", "turn-1", "owner", move |_skill, refund| {
            *captured.lock().unwrap() = Some(refund.clone());
            admission_ref.release_chat("chat-1");
            assert!(!lease_ref.is_active());
            Ok::<(), ()>(())
        }),
        Ok(true),
    );
    assert!(!admission.is_admitted("chat-1"));

    let first = admission.try_begin("chat-a", "a", "owner", false);
    let second = admission.try_begin("chat-b", "b", "owner", false);
    assert!(first.is_some() && second.is_some());
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.reserve_skill_preparation(), Ok(()));
    assert_eq!(
        second.reserve_skill_preparation(),
        Err(ChatTurnError::SkillCapacity),
        "The generation still holds its prompt after the lease ended",
    );
    release_active_skill.lock().unwrap().as_ref().unwrap().release();
    release_active_skill.lock().unwrap().as_ref().unwrap().release();
    assert_eq!(second.reserve_skill_preparation(), Ok(()));
    let third = admission.try_begin("chat-c", "c", "owner", false);
    assert!(third.is_some());
    assert_eq!(
        third.unwrap().reserve_skill_preparation(),
        Err(ChatTurnError::SkillCapacity),
        "A double refund would have admitted a third prepared skill",
    );
}

/// ts: one lease cannot register two generations when handoff is re-entered
#[test]
fn one_lease_cannot_register_two_generations_when_handoff_is_reentered() {
    let timers = Arc::new(MockTimers::default());
    let admission = admission_with_timers(&timers);
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    assert_eq!(lease.settle_async_work(false), Ok(()));
    let registrations = std::cell::Cell::new(0usize);
    let nested = std::cell::Cell::new(None::<bool>);
    let handed_off = admission.handoff("chat-1", "turn-1", "owner", |_skill, _refund| {
        registrations.set(registrations.get() + 1);
        nested.set(Some(
            admission
                .handoff("chat-1", "turn-1", "owner", |_skill, _refund| {
                    registrations.set(registrations.get() + 1);
                    Ok::<(), ()>(())
                })
                .expect("nested handoff"),
        ));
        Ok::<(), ()>(())
    });
    assert_eq!(handed_off, Ok(true));
    assert_eq!(nested.get(), Some(false));
    assert_eq!(registrations.get(), 1);
}

/// ts: a release callback that throws cannot stop pending work from settling
#[test]
fn a_release_callback_that_throws_cannot_stop_pending_work_from_settling() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_append_turns: 1.0, max_append_bytes: 10.0, ..options() },
        timers,
    );
    let lease = admission.try_begin("chat-1", "turn-1", "owner", false);
    let rival = admission.try_begin("chat-2", "turn-2", "owner", false);
    assert!(lease.is_some() && rival.is_some());
    let (lease, rival) = (lease.unwrap(), rival.unwrap());
    assert_eq!(lease.reserve_append_payload(10.0), Ok(()));
    assert_eq!(lease.on_released(|| Err("release callback failed".to_owned())), Ok(()),);

    // Failure paths run release() and then settleAsyncWork() with no guard.
    let failure_path = || lease.release().and_then(|()| lease.settle_async_work(false));
    assert_eq!(failure_path(), Err(ChatTurnError::ReleaseCallback("release callback failed".to_owned())));

    assert!(!admission.is_admitted("chat-1"));
    assert_eq!(rival.reserve_append_payload(10.0), Ok(()));
    assert!(admission.try_begin("chat-1", "turn-3", "owner", false).is_some());
}

/// ts: a release callback failure is reported once
#[test]
fn a_release_callback_failure_is_reported_once() {
    let timers = Arc::new(MockTimers::default());
    let admission = admission_with_timers(&timers);
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    assert_eq!(lease.on_released(|| Err("release callback failed".to_owned())), Ok(()),);
    assert_eq!(lease.release(), Ok(()));
    assert_eq!(
        lease.settle_async_work(false),
        Err(ChatTurnError::ReleaseCallback("release callback failed".to_owned())),
    );
    assert_eq!(lease.settle_async_work(false), Ok(()));
    assert_eq!(lease.release(), Ok(()));
}

/// ts: a release callback that throws cannot strand the chat or skip the other callbacks
#[test]
fn a_release_callback_that_throws_cannot_strand_the_chat_or_skip_the_other_callbacks() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_append_turns: 1.0, max_append_bytes: 10.0, ..options() },
        timers,
    );
    let lease = begin(&admission, "chat-1", "turn-1", "owner");
    assert_eq!(lease.reserve_append_payload(10.0), Ok(()));
    assert_eq!(lease.settle_async_work(true), Ok(()));
    let ran = Arc::new(Mutex::new(Vec::<String>::new()));
    let first = ran.clone();
    assert_eq!(
        lease.on_released(move || {
            first.lock().unwrap().push("first".to_owned());
            Err("cleanup failed".to_owned())
        }),
        Ok(()),
    );
    let second = ran.clone();
    assert_eq!(
        lease.on_released(move || {
            second.lock().unwrap().push("second".to_owned());
            Ok(())
        }),
        Ok(()),
    );

    assert_eq!(lease.release(), Err(ChatTurnError::ReleaseCallback("cleanup failed".to_owned())));
    assert_eq!(*ran.lock().unwrap(), ["first", "second"]);
    assert!(!admission.is_admitted("chat-1"));
    let next = admission.try_begin("chat-1", "turn-2", "owner", false);
    assert!(next.is_some(), "The chat accepts a new turn");
    assert_eq!(next.unwrap().reserve_append_payload(10.0), Ok(()));
}

/// ts: handed-off skill prompts remain globally charged until generation cleanup
#[test]
fn handed_off_skill_prompts_remain_globally_charged_until_generation_cleanup() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { max_prepared_turns: 1.0, max_prepared_bytes: 1024.0 * 1024.0, ..options() },
        timers,
    );
    let first = admission.try_begin("chat-1", "turn-1", "owner-1", false);
    assert!(first.is_some());
    let first = first.unwrap();
    assert_eq!(first.reserve_skill_preparation(), Ok(()));
    assert_eq!(first.prepare_skill_invocation(prepared_skill()), Ok(()));
    assert_eq!(first.settle_async_work(false), Ok(()));
    let release_active_skill = Arc::new(Mutex::new(None::<SkillReservationRelease>));
    let captured = release_active_skill.clone();
    assert_eq!(
        admission.handoff("chat-1", "turn-1", "owner-1", move |_skill, refund| {
            *captured.lock().unwrap() = Some(refund);
            Ok::<(), ()>(())
        }),
        Ok(true),
    );

    let second = admission.try_begin("chat-2", "turn-2", "owner-2", false);
    assert!(second.is_some());
    let second = second.unwrap();
    assert_eq!(second.reserve_skill_preparation(), Err(ChatTurnError::SkillCapacity));
    release_active_skill.lock().unwrap().as_ref().unwrap().release();
    release_active_skill.lock().unwrap().as_ref().unwrap().release();
    assert_eq!(second.reserve_skill_preparation(), Ok(()));
    assert_eq!(second.release(), Ok(()));
    assert_eq!(second.settle_async_work(false), Ok(()));
}

/// ts: lease expiry revokes authority without releasing retained append bytes early
#[test]
fn lease_expiry_revokes_authority_without_releasing_retained_append_bytes_early() {
    let timers = Arc::new(MockTimers::default());
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions { lease_ttl_ms: 15.0, max_append_turns: 1.0, max_append_bytes: 10.0, ..options() },
        timers.clone(),
    );
    let stalled = admission.try_begin("chat-stalled", "turn-stalled", "owner-a", false);
    assert!(stalled.is_some());
    let stalled = stalled.unwrap();
    assert_eq!(stalled.reserve_append_payload(10.0), Ok(()));
    timers.tick(15.0);
    assert!(!stalled.is_active());

    let next = admission.try_begin("chat-next", "turn-next", "owner-b", false);
    assert!(next.is_some());
    let next = next.unwrap();
    assert_eq!(next.reserve_append_payload(10.0), Err(ChatTurnError::AppendCapacity));
    assert_eq!(stalled.settle_async_work(false), Ok(()));
    assert_eq!(next.reserve_append_payload(10.0), Ok(()));
    assert_eq!(next.release(), Ok(()));
    assert_eq!(next.settle_async_work(false), Ok(()));
}

/// ts: indeterminate append fences the renderer document until process restart
#[test]
fn indeterminate_append_fences_the_renderer_document_until_process_restart() {
    let timers = Arc::new(MockTimers::default());
    let admission = admission_with_timers(&timers);
    assert!(!admission.requires_append_reconciliation("owner-a"));
    admission.mark_append_reconciliation_required("owner-a");
    assert!(admission.requires_append_reconciliation("owner-a"));
    assert!(!admission.requires_append_reconciliation("owner-b"));
    assert!(admission.try_begin("chat-fenced", "turn-fenced", "owner-a", false).is_none());

    // Releasing ordinary turn state must not accidentally clear the durability fence. Only
    // constructing a new process-owned admission instance does.
    admission.release_all();
    assert!(admission.requires_append_reconciliation("owner-a"));
    admission.clear_append_reconciliation_required("owner-a");
    assert!(!admission.requires_append_reconciliation("owner-a"));
    assert!(!admission_with_timers(&timers).requires_append_reconciliation("owner-a"));
}
