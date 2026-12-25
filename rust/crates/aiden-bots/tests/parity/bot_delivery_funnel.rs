//! port-of: main/services/bot-delivery/funnel.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::delivery::{
    AlwaysNowGate, BotDeliveryAppendInput, BotDeliveryClass, BotDeliveryDecision, BotDeliveryFunnel,
    BotDeliveryFunnelDeps, BotDeliveryFunnelGate, BotDeliveryGateInput, BotDeliveryInput, BotDeliveryLog,
    BotDeliveryLogError, BotDeliveryOutcome, BotDeliveryPublication, BotDeliveryRoutineTask, BotDeliveryRow,
    FnPublication, counted_today, decide_bot_delivery, in_quiet_hours, local_day, quiet_hours_end,
};
use aiden_bots::routine_notifications::{BotNotificationFeed, BotNotificationFeedDeps, BotNotificationFeedOptions};
use aiden_bots::types::default_bot_interruptions;
use tempfile::tempdir;

const NOW: i64 = 1_793_091_600_000; // 2026-10-27T09:00:00.000Z
const HOUR: i64 = 60 * 60 * 1_000;

fn routine_result() -> BotDeliveryInput {
    BotDeliveryInput {
        bot_id: "bot:scout".into(),
        class: BotDeliveryClass::RoutineResult,
        required_capability: None,
        dedupe_key: "routine:routine-1:1761555600000".into(),
        title: "Morning brief".into(),
        body: "Your first meeting is at 9:30 with Priya.".into(),
        status: "succeeded".into(),
        routine_task: Some(BotDeliveryRoutineTask { id: "routine-1".into(), notify: true }),
        request_id: Some("routine:routine-1:1761555600000".into()),
        chat_id: None,
        quiet: None,
        publication: None,
    }
}

struct FnGate {
    decide_fn: Arc<dyn Fn(&BotDeliveryInput, i64) -> Result<BotDeliveryDecision, String> + Send + Sync>,
    review_fn: Option<Arc<dyn Fn(&BotDeliveryInput, i64) -> Result<Option<BotDeliveryDecision>, String> + Send + Sync>>,
    quiet_fn: Option<Arc<dyn Fn(&str, i64) -> Result<Option<i64>, String> + Send + Sync>>,
}

impl FnGate {
    fn new(
        decide_fn: impl Fn(&BotDeliveryInput, i64) -> Result<BotDeliveryDecision, String> + Send + Sync + 'static,
    ) -> Self {
        Self { decide_fn: Arc::new(decide_fn), review_fn: None, quiet_fn: None }
    }
}

impl BotDeliveryFunnelGate for FnGate {
    fn decide(&self, input: &BotDeliveryInput, now: i64) -> Result<BotDeliveryDecision, String> {
        (self.decide_fn)(input, now)
    }
    fn review_held(&self, input: &BotDeliveryInput, now: i64) -> Result<Option<BotDeliveryDecision>, String> {
        match &self.review_fn {
            Some(f) => f(input, now),
            None => Ok(None),
        }
    }
    fn quiet_until(&self, bot_id: &str, at: i64) -> Result<Option<i64>, String> {
        match &self.quiet_fn {
            Some(f) => f(bot_id, at),
            None => Ok(None),
        }
    }
}

struct RealGate {
    log: BotDeliveryLog,
    daily_limit: u32,
}

impl BotDeliveryFunnelGate for RealGate {
    fn decide(&self, input: &BotDeliveryInput, now: i64) -> Result<BotDeliveryDecision, String> {
        let mut settings = default_bot_interruptions();
        settings.daily_limit = self.daily_limit;
        let (day_start, _) = local_day(now, "UTC");
        let rows = self.log.list(&input.bot_id).unwrap_or_default();
        let sent_today = counted_today(&rows, day_start, now);
        Ok(decide_bot_delivery(&BotDeliveryGateInput {
            settings: &settings,
            class: input.class,
            bot_id: &input.bot_id,
            now,
            time_zone: "UTC",
            sent_today,
        }))
    }

    fn review_held(&self, input: &BotDeliveryInput, now: i64) -> Result<Option<BotDeliveryDecision>, String> {
        self.decide(input, now).map(Some)
    }

    fn quiet_until(&self, _bot_id: &str, at: i64) -> Result<Option<i64>, String> {
        let settings = default_bot_interruptions();
        if in_quiet_hours(&settings, at, "UTC") { Ok(Some(quiet_hours_end(&settings, at, "UTC"))) } else { Ok(None) }
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    log: BotDeliveryLog,
    funnel: BotDeliveryFunnel,
    mac_calls: Arc<Mutex<Vec<BotDeliveryInput>>>,
    push_calls: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn new(
        gate: Arc<dyn BotDeliveryFunnelGate>,
        mac_extra: Option<Arc<dyn Fn(&BotDeliveryInput) -> Result<(), String> + Send + Sync>>,
        owns_peer_final: Option<Arc<dyn Fn(&str, &str) -> Result<bool, String> + Send + Sync>>,
        in_front: Option<Arc<dyn Fn(&str) -> Result<bool, String> + Send + Sync>>,
    ) -> Self {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
        let mac_calls: Arc<Mutex<Vec<BotDeliveryInput>>> = Arc::new(Mutex::new(Vec::new()));
        let mc = mac_calls.clone();
        let push_calls: Arc<Mutex<Vec<String>>> = Arc::default();
        let pushed = push_calls.clone();
        let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
            log: log.clone(),
            gate,
            mac: Arc::new(move |inp| {
                mc.lock().unwrap().push(inp.clone());
                if let Some(ref f) = mac_extra {
                    f(inp)?;
                }
                Ok(())
            }),
            now: Arc::new(|| NOW),
            owns_peer_final,
            peer_publication: None,
            peer_settled: None,
            peer_pending: None,
            bot_name: None,
            in_front,
            push: Some(Arc::new(move |input| pushed.lock().unwrap().push(input.dedupe_key.clone()))),
        });
        Self { _dir: dir, log, funnel, mac_calls, push_calls }
    }

    fn default_now() -> Self {
        Self::new(Arc::new(AlwaysNowGate), None, None, None)
    }
}

/// ts: sends a routine result to mac, telegram and the phone feed once
#[test]
fn sends_a_routine_result_to_mac_telegram_and_the_phone_feed_once() {
    let h = Harness::default_now();
    let input = routine_result();
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Duplicate);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
    let rows = h.log.due(None, NOW).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].id.is_empty());
    assert_eq!(rows[0].bot_id, "bot:scout");
    assert_eq!(rows[0].class, BotDeliveryClass::RoutineResult);
    assert_eq!(rows[0].dedupe_key, input.dedupe_key);
    assert_eq!(rows[0].routine_id.as_deref(), Some("routine-1"));
    assert_eq!(rows[0].sent_at, Some(NOW));
}

/// rust-only: a message for a Bot whose chat is in front on desktop skips the Mac banner without silencing
/// paired phones (main v0.74 `bot-delivery/funnel.test.ts:117-162`; this branch still has the older test)
#[test]
fn a_message_for_a_bot_whose_chat_is_in_front_skips_the_banner_without_silencing_paired_phones() {
    let gate_asked = Arc::new(AtomicUsize::new(0));
    let ga = gate_asked.clone();
    let h = Harness::new(
        Arc::new(FnGate::new(move |_, _| {
            ga.fetch_add(1, Ordering::SeqCst);
            Ok(BotDeliveryDecision::Now)
        })),
        None,
        None,
        Some(Arc::new(|bot_id| Ok(bot_id == "bot:scout"))),
    );
    let issue = BotDeliveryInput {
        class: BotDeliveryClass::Issue,
        dedupe_key: "issue:i1".into(),
        title: "Morning brief needs you".into(),
        body: "Sign in again.".into(),
        status: "info".into(),
        routine_task: None,
        request_id: None,
        ..routine_result()
    };
    assert_eq!(h.funnel.deliver(&issue).unwrap(), BotDeliveryOutcome::Suppressed);
    assert_eq!(h.funnel.deliver(&routine_result()).unwrap(), BotDeliveryOutcome::Suppressed);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
    assert_eq!(gate_asked.load(Ordering::SeqCst), 0);
    assert_eq!(counted_today(&h.log.list("bot:scout").unwrap(), NOW - HOUR, NOW), 0);
    let rows = h.log.list("bot:scout").unwrap();
    assert!(rows.len() == 2 && rows.iter().all(|row| row.banner_suppressed && !row.quiet && row.sent_at == Some(NOW)));

    let mut other = issue;
    other.bot_id = "bot:ada".into();
    assert_eq!(h.funnel.deliver(&other).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
    let phones = BotNotificationFeed::new(BotNotificationFeedDeps {
        log: h.log.clone(),
        bot_name: Arc::new(|_| Ok(Some("Scout".into()))),
        issue_kind: None,
        now: Arc::new(|| NOW + 1),
    });
    let listed = phones.list(None, BotNotificationFeedOptions { issues: true, ..Default::default() }).unwrap();
    let mut bots: Vec<String> = listed.notifications.into_iter().map(|n| n.bot_id).collect();
    bots.sort();
    assert_eq!(bots, ["bot:ada", "bot:scout", "bot:scout"]);
}

/// rust-only: push fan-out still fires when desktop focus suppresses the local Mac banner
/// (main v0.74 `bot-delivery/funnel.test.ts:1180-1200`)
#[test]
fn push_fan_out_still_fires_when_desktop_focus_suppresses_the_local_mac_banner() {
    let h = Harness::new(Arc::new(AlwaysNowGate), None, None, Some(Arc::new(|_| Ok(true))));
    let focused = BotDeliveryInput { dedupe_key: "focused-1".into(), ..routine_result() };
    let quiet = BotDeliveryInput { dedupe_key: "quiet-1".into(), quiet: Some(true), ..routine_result() };
    for input in [&focused, &focused, &quiet] {
        assert_ne!(h.funnel.deliver(input).unwrap(), BotDeliveryOutcome::Sent);
    }
    assert!(h.mac_calls.lock().unwrap().is_empty());
    assert_eq!(*h.push_calls.lock().unwrap(), ["focused-1"], "once, and never for a quiet message");
}

/// ts: a chat probe that fails counts as not in front, so the person is still told
#[test]
fn a_chat_probe_that_fails_counts_as_not_in_front_so_the_person_is_still_told() {
    let h = Harness::new(Arc::new(AlwaysNowGate), None, None, Some(Arc::new(|_| Err("the window went away".into()))));
    assert_eq!(h.funnel.deliver(&routine_result()).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
}

/// ts: a deferred row is invisible to phones until it is due
#[test]
fn a_deferred_row_is_invisible_to_phones_until_it_is_due() {
    let h = Harness::new(
        Arc::new(FnGate::new(|_, _| Ok(BotDeliveryDecision::Defer { until: NOW + HOUR }))),
        None,
        None,
        None,
    );
    assert_eq!(h.funnel.deliver(&routine_result()).unwrap(), BotDeliveryOutcome::Deferred);
    assert_eq!(h.funnel.deliver(&routine_result()).unwrap(), BotDeliveryOutcome::Deferred);
    assert!(h.log.due(None, NOW).unwrap().is_empty());
    assert!(h.log.due(None, NOW + HOUR).unwrap().is_empty());
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
    h.funnel.flush(NOW + HOUR).unwrap();
    let titles: Vec<String> = h.log.due(None, NOW + HOUR).unwrap().into_iter().map(|r| r.title).collect();
    assert_eq!(titles, vec!["Morning brief"]);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
}

/// ts: suppressed rows are logged but never notified
#[test]
fn suppressed_rows_are_logged_but_never_notified() {
    let h = Harness::new(
        Arc::new(FnGate::new(|_, _| {
            Ok(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: String::new() })
        })),
        None,
        None,
        None,
    );
    let input = routine_result();
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Suppressed);
    assert!(h.log.find(&input.bot_id, &input.dedupe_key).unwrap().unwrap().suppressed);
    assert!(h.log.due(None, NOW).unwrap().is_empty());
    assert!(h.log.due(None, NOW + 24 * HOUR).unwrap().is_empty());
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
}

/// ts: forgetBot removes the Bot's rows
#[test]
fn forgetbot_removes_the_bots_rows() {
    let h = Harness::default_now();
    h.funnel.deliver(&routine_result()).unwrap();
    let mut chef = routine_result();
    chef.bot_id = "bot:chef".into();
    chef.dedupe_key = "routine:routine-2:1".into();
    chef.title = "Dinner".into();
    h.funnel.deliver(&chef).unwrap();
    h.log.forget_bot("bot:scout").unwrap();
    let remaining: Vec<(String, String)> =
        h.log.due(None, NOW).unwrap().into_iter().map(|r| (r.bot_id, r.title)).collect();
    assert_eq!(remaining, vec![("bot:chef".into(), "Dinner".into())]);
}

/// ts: one message is deduped per Bot, not across Bots
#[test]
fn one_message_is_deduped_per_bot_not_across_bots() {
    let h = Harness::default_now();
    assert_eq!(h.funnel.deliver(&routine_result()).unwrap(), BotDeliveryOutcome::Sent);
    let mut chef = routine_result();
    chef.bot_id = "bot:chef".into();
    assert_eq!(h.funnel.deliver(&chef).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(h.log.due(None, NOW).unwrap().len(), 2);
}

/// Rust-only (origin/main #1124): a failed send stays owed until a retry goes out.
#[test]
fn a_failed_send_stays_owed_until_a_retry_goes_out() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let at = attempts.clone();
    let h = Harness::new(
        Arc::new(AlwaysNowGate),
        Some(Arc::new(move |_| {
            if at.fetch_add(1, Ordering::SeqCst) == 0 { Err("The banner is unavailable.".into()) } else { Ok(()) }
        })),
        None,
        None,
    );
    let input = routine_result();
    let err = h.funnel.deliver(&input).unwrap_err();
    assert!(err.contains("banner is unavailable"));
    assert_eq!(h.log.find(&input.bot_id, &input.dedupe_key).unwrap().unwrap().sent_at, None);

    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 2);
    let row = h.log.find(&input.bot_id, &input.dedupe_key).unwrap().unwrap();
    assert_eq!(row.sent_at, Some(NOW));
    assert_eq!(h.log.due(None, NOW).unwrap().len(), 1);
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Duplicate);
}

/// ts: a gate that counts calls is asked once across a delivery and its retry
#[test]
fn a_gate_that_counts_calls_is_asked_once_across_a_delivery_and_its_retry() {
    let gate_calls = Arc::new(AtomicUsize::new(0));
    let hold_new = Arc::new(AtomicBool::new(false));
    let gc = gate_calls.clone();
    let hn = hold_new.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let at = attempts.clone();
    let h = Harness::new(
        Arc::new(FnGate::new(move |_, _| {
            gc.fetch_add(1, Ordering::SeqCst);
            if hn.load(Ordering::SeqCst) {
                Ok(BotDeliveryDecision::Defer { until: NOW + HOUR })
            } else {
                Ok(BotDeliveryDecision::Now)
            }
        })),
        Some(Arc::new(move |_| {
            if at.fetch_add(1, Ordering::SeqCst) == 0 { Err("The banner is unavailable.".into()) } else { Ok(()) }
        })),
        None,
        None,
    );
    let input = routine_result();
    assert!(h.funnel.deliver(&input).is_err());
    hold_new.store(true, Ordering::SeqCst);
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(gate_calls.load(Ordering::SeqCst), 1);
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Duplicate);
    assert_eq!(gate_calls.load(Ordering::SeqCst), 1);
}

/// ts: three held rows produce one digest banner and stay three rows for phones
#[test]
fn three_held_rows_produce_one_digest_banner_and_stay_three_rows_for_phones() {
    let h = Harness::new(
        Arc::new(FnGate::new(|_, _| Ok(BotDeliveryDecision::Defer { until: NOW + HOUR }))),
        None,
        None,
        None,
    );
    for key in ["a", "b", "c"] {
        let mut inp = routine_result();
        inp.dedupe_key = key.into();
        inp.request_id = Some(key.into());
        assert_eq!(h.funnel.deliver(&inp).unwrap(), BotDeliveryOutcome::Deferred);
    }
    assert_eq!(h.funnel.flush(NOW).unwrap(), Some(NOW + HOUR));
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
    assert_eq!(h.funnel.flush(NOW + HOUR).unwrap(), None);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
    assert_eq!(h.mac_calls.lock().unwrap()[0].class, BotDeliveryClass::Digest);
    assert_eq!(h.mac_calls.lock().unwrap()[0].body, "While you were away: 3 updates.");
    assert_eq!(
        h.log.due(None, NOW + HOUR).unwrap().iter().filter(|r| r.class == BotDeliveryClass::RoutineResult).count(),
        3
    );
    assert!(h.log.list("bot:scout").unwrap().iter().all(|r| r.sent_at.is_some()));
    h.funnel.flush(NOW + 2 * HOUR).unwrap();
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
}

/// Rust-only (origin/main #1124): an away digest whose banner keeps failing retries from one stored
/// digest and sends once when recovered.
#[test]
fn an_away_digest_whose_banner_keeps_failing_retries_from_one_stored_digest() {
    let mac_up = Arc::new(AtomicBool::new(false));
    let mu = mac_up.clone();
    let h = Harness::new(
        Arc::new(FnGate::new(|_, _| Ok(BotDeliveryDecision::Defer { until: NOW + HOUR }))),
        Some(Arc::new(
            move |_| {
                if !mu.load(Ordering::SeqCst) { Err("The banner is unavailable.".into()) } else { Ok(()) }
            },
        )),
        None,
        None,
    );
    for key in ["a", "b"] {
        let mut inp = routine_result();
        inp.dedupe_key = key.into();
        inp.request_id = Some(key.into());
        h.funnel.deliver(&inp).unwrap();
    }
    h.funnel.flush(NOW + HOUR).unwrap();
    h.funnel.flush(NOW + HOUR + 5 * 60_000).unwrap();
    h.funnel.flush(NOW + HOUR + 10 * 60_000).unwrap();
    mac_up.store(true, Ordering::SeqCst);
    h.funnel.flush(NOW + HOUR + 15 * 60_000).unwrap();
    h.funnel.flush(NOW + HOUR + 20 * 60_000).unwrap();
    assert_eq!(h.mac_calls.lock().unwrap().len(), 4);
    assert_eq!(h.log.list("bot:scout").unwrap().iter().filter(|r| r.class == BotDeliveryClass::Digest).count(), 1);
    assert_eq!(
        h.log.due(None, NOW + 2 * HOUR).unwrap().iter().filter(|r| r.class == BotDeliveryClass::RoutineResult).count(),
        2
    );
}

/// ts: a held issue is sent on its own, from the stored row
#[test]
fn a_held_issue_is_sent_on_its_own_from_the_stored_row() {
    let h = Harness::new(
        Arc::new(FnGate::new(|_, _| Ok(BotDeliveryDecision::Defer { until: NOW + HOUR }))),
        None,
        None,
        None,
    );
    h.funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot:scout".into(),
            class: BotDeliveryClass::Issue,
            required_capability: None,
            dedupe_key: "issue:1".into(),
            title: "Briefing needs you".into(),
            body: "Sign in again.".into(),
            status: "info".into(),
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();
    h.funnel.deliver(&routine_result()).unwrap();
    h.funnel.flush(NOW + HOUR).unwrap();
    let pairs: Vec<(BotDeliveryClass, String)> =
        h.mac_calls.lock().unwrap().iter().map(|i| (i.class, i.title.clone())).collect();
    assert_eq!(
        pairs,
        vec![
            (BotDeliveryClass::Issue, "Briefing needs you".into()),
            (BotDeliveryClass::RoutineResult, "Morning brief".into()),
        ]
    );
}

/// ts: the first row over the daily limit leaves one note that more is in the chat
#[test]
fn the_first_row_over_the_daily_limit_leaves_one_note_that_more_is_in_the_chat() {
    let h = Harness::new(
        Arc::new(FnGate::new(|_, _| {
            Ok(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "digest:limit:2026-10-27".into() })
        })),
        None,
        None,
        None,
    );
    let mut a = routine_result();
    a.dedupe_key = "a".into();
    let mut b = routine_result();
    b.dedupe_key = "b".into();
    assert_eq!(h.funnel.deliver(&a).unwrap(), BotDeliveryOutcome::Suppressed);
    assert_eq!(h.funnel.deliver(&b).unwrap(), BotDeliveryOutcome::Suppressed);
    let bodies: Vec<String> = h.mac_calls.lock().unwrap().iter().map(|i| i.body.clone()).collect();
    assert_eq!(bodies, vec!["More updates are in the chat."]);
    let classes: Vec<BotDeliveryClass> = h.log.due(None, NOW).unwrap().into_iter().map(|r| r.class).collect();
    assert_eq!(classes, vec![BotDeliveryClass::Digest]);
}

/// ts: two deliveries of one key at once send once
#[test]
fn two_deliveries_of_one_key_at_once_send_once() {
    let h = Harness::default_now();
    let f1 = h.funnel.clone();
    let f2 = h.funnel.clone();
    let t1 = std::thread::spawn(move || f1.deliver(&routine_result()).unwrap());
    let t2 = std::thread::spawn(move || f2.deliver(&routine_result()).unwrap());
    let mut res = vec![t1.join().unwrap(), t2.join().unwrap()];
    res.sort_by_key(|o| format!("{o:?}"));
    assert_eq!(res, vec![BotDeliveryOutcome::Duplicate, BotDeliveryOutcome::Sent]);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
}

/// ts: a delivery after the Bot is forgotten writes nothing and sends nothing
#[test]
fn a_delivery_after_the_bot_is_forgotten_writes_nothing_and_sends_nothing() {
    let h = Harness::default_now();
    h.log.forget_bot("bot:scout").unwrap();
    assert_eq!(h.funnel.deliver(&routine_result()).unwrap(), BotDeliveryOutcome::Duplicate);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
    assert!(h.log.list("bot:scout").unwrap().is_empty());
}

/// ts: a slept-through morning does not release held results on the following quiet night
#[test]
fn a_slept_through_morning_does_not_release_held_results_on_the_following_quiet_night() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clock = Arc::new(AtomicI64::new(1_793_142_000_000)); // 2026-10-27T23:00:00Z
    let c_log = clock.clone();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(move || c_log.load(Ordering::SeqCst)));
    let gate = Arc::new(RealGate { log: log.clone(), daily_limit: default_bot_interruptions().daily_limit });
    let sends: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let open = || {
        let s1 = sends.clone();
        let c = clock.clone();
        BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
            log: log.clone(),
            gate: gate.clone(),
            mac: Arc::new(move |_| {
                s1.lock().unwrap().push("mac");
                Ok(())
            }),
            now: Arc::new(move || c.load(Ordering::SeqCst)),
            owns_peer_final: None,
            peer_publication: None,
            peer_settled: None,
            peer_pending: None,
            bot_name: None,
            in_front: None,
            push: None,
        })
    };
    let input = routine_result();
    assert_eq!(open().deliver(&input).unwrap(), BotDeliveryOutcome::Deferred);
    clock.fetch_add(24 * HOUR, Ordering::SeqCst);
    let now = clock.load(Ordering::SeqCst);
    let next_morning = 1_793_257_200_000; // 2026-10-29T07:00:00Z
    let restarted = open();
    assert!(log.due(None, now).unwrap().is_empty());
    assert_eq!(restarted.deliver(&input).unwrap(), BotDeliveryOutcome::Deferred);
    assert_eq!(restarted.flush(now).unwrap(), Some(next_morning));
    assert!(sends.lock().unwrap().is_empty());
    let phone_cursor = now;
    clock.store(next_morning, Ordering::SeqCst);
    restarted.flush(next_morning).unwrap();
    assert_eq!(*sends.lock().unwrap(), vec!["mac"]);
    let due_keys: Vec<String> =
        log.due(Some(phone_cursor), next_morning).unwrap().into_iter().map(|r| r.dedupe_key).collect();
    assert_eq!(due_keys, vec![input.dedupe_key]);
}

/// ts: several results competing for the last daily slot produce one result and one limit note
#[test]
fn several_results_competing_for_the_last_daily_slot_produce_one_result_and_one_limit_note() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
    let gate = Arc::new(RealGate { log: log.clone(), daily_limit: 1 });
    let banners: Arc<Mutex<Vec<BotDeliveryClass>>> = Arc::new(Mutex::new(Vec::new()));
    let b_c = banners.clone();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log,
        gate,
        mac: Arc::new(move |inp| {
            b_c.lock().unwrap().push(inp.class);
            Ok(())
        }),
        now: Arc::new(|| NOW),
        owns_peer_final: None,
        peer_publication: None,
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    let handles: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|k| {
            let f = funnel.clone();
            std::thread::spawn(move || {
                let mut inp = routine_result();
                inp.dedupe_key = k.into();
                f.deliver(&inp).unwrap()
            })
        })
        .collect();
    let mut results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    results.sort_by_key(|o| format!("{o:?}"));
    assert_eq!(results, vec![BotDeliveryOutcome::Sent, BotDeliveryOutcome::Suppressed, BotDeliveryOutcome::Suppressed]);
    assert_eq!(*banners.lock().unwrap(), vec![BotDeliveryClass::RoutineResult, BotDeliveryClass::Digest]);
}

/// ts: an overdue group released on a full-budget day still sends its issue
#[test]
fn an_overdue_group_released_on_a_full_budget_day_still_sends_its_issue() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clock = Arc::new(AtomicI64::new(1_793_142_000_000)); // 2026-10-27T23:00:00Z
    let c_l = clock.clone();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(move || c_l.load(Ordering::SeqCst)));
    let gate = Arc::new(RealGate { log: log.clone(), daily_limit: 1 });
    let banners: Arc<Mutex<Vec<BotDeliveryClass>>> = Arc::new(Mutex::new(Vec::new()));
    let b_c = banners.clone();
    let c_f = clock.clone();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: log.clone(),
        gate,
        mac: Arc::new(move |inp| {
            b_c.lock().unwrap().push(inp.class);
            Ok(())
        }),
        now: Arc::new(move || c_f.load(Ordering::SeqCst)),
        owns_peer_final: None,
        peer_publication: None,
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    let mut held = routine_result();
    held.dedupe_key = "held".into();
    funnel.deliver(&held).unwrap();
    let mut iss = routine_result();
    iss.dedupe_key = "issue".into();
    iss.class = BotDeliveryClass::Issue;
    funnel.deliver(&iss).unwrap();
    clock.fetch_add(10 * HOUR, Ordering::SeqCst);
    let now = clock.load(Ordering::SeqCst);
    let mut first = routine_result();
    first.dedupe_key = "first".into();
    funnel.deliver(&first).unwrap();
    funnel.flush(now).unwrap();
    assert_eq!(
        *banners.lock().unwrap(),
        vec![BotDeliveryClass::RoutineResult, BotDeliveryClass::Digest, BotDeliveryClass::Issue]
    );
    assert!(log.find("bot:scout", "held").unwrap().unwrap().suppressed);
    assert!(!log.due(None, now).unwrap().iter().any(|r| r.dedupe_key == "held"));
}

/// ts: delegation suppresses the initial routine update and delivers one counted root final; quiet roots send no channels
#[test]
fn delegation_suppresses_the_initial_routine_update_and_delivers_one_counted_root_final_quiet_roots_send_no_channels() {
    let h = Harness::new(
        Arc::new(AlwaysNowGate),
        None,
        Some(Arc::new(|_, req| Ok(req == "routine:routine-1:1761555600000"))),
        None,
    );
    assert_eq!(h.funnel.deliver(&routine_result()).unwrap(), BotDeliveryOutcome::Suppressed);
    assert_eq!(h.log.list("bot:scout").unwrap().len(), 0);
    let mut final_inp = routine_result();
    final_inp.class = BotDeliveryClass::PeerResult;
    final_inp.dedupe_key = "peer-root:accepted-root".into();
    final_inp.routine_task = None;
    final_inp.request_id = Some("accepted-root".into());
    assert_eq!(h.funnel.deliver(&final_inp).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(h.funnel.deliver(&final_inp).unwrap(), BotDeliveryOutcome::Duplicate);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
    assert_eq!(h.log.list("bot:scout").unwrap()[0].class, BotDeliveryClass::PeerResult);
    let mut quiet_inp = final_inp;
    quiet_inp.dedupe_key = "peer-root:quiet-root".into();
    quiet_inp.quiet = Some(true);
    assert_eq!(h.funnel.deliver(&quiet_inp).unwrap(), BotDeliveryOutcome::Suppressed);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
    assert!(h.log.find("bot:scout", "peer-root:quiet-root").unwrap().unwrap().quiet);
}

/// ts: a quiet peer final cannot create a daily-limit digest or enter a later mixed digest
#[test]
fn a_quiet_peer_final_cannot_create_a_daily_limit_digest_or_enter_a_later_mixed_digest() {
    let decisions = Arc::new(AtomicUsize::new(0));
    let dc = decisions.clone();
    let h = Harness::new(
        Arc::new(FnGate::new(move |_, _| {
            dc.fetch_add(1, Ordering::SeqCst);
            Ok(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "daily-limit".into() })
        })),
        None,
        None,
        None,
    );
    let mut inp = routine_result();
    inp.class = BotDeliveryClass::PeerResult;
    inp.dedupe_key = "peer-quiet".into();
    inp.request_id = Some("root-quiet".into());
    inp.quiet = Some(true);
    h.funnel.deliver(&inp).unwrap();
    h.funnel.flush(NOW + HOUR).unwrap();
    assert_eq!(decisions.load(Ordering::SeqCst), 0);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
    let rows = h.log.list("bot:scout").unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].quiet);
    assert_eq!(rows[0].class, BotDeliveryClass::PeerResult);
}

/// ts: a peer final awaiting the delivery gate cannot write or notify a replacement Bot
#[test]
fn a_peer_final_awaiting_the_delivery_gate_cannot_write_or_notify_a_replacement_bot() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
    let channels: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let current = Arc::new(Mutex::new("old"));
    let replace = Arc::new(AtomicBool::new(true));
    let cur_p = current.clone();
    let publication: Arc<dyn BotDeliveryPublication> = Arc::new(FnPublication::new(None, move || {
        if *cur_p.lock().unwrap() != "old" { Err("Previous Bot identity".into()) } else { Ok(()) }
    }));
    let cur_g = current.clone();
    let rep_g = replace.clone();
    let ch1 = channels.clone();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: log.clone(),
        gate: Arc::new(FnGate::new(move |_, _| {
            if rep_g.load(Ordering::SeqCst) {
                *cur_g.lock().unwrap() = "replacement";
            }
            Ok(BotDeliveryDecision::Now)
        })),
        mac: Arc::new(move |_| {
            ch1.lock().unwrap().push("mac");
            Ok(())
        }),
        now: Arc::new(|| NOW),
        owns_peer_final: None,
        peer_publication: None,
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    let input = BotDeliveryInput {
        bot_id: "bot:scout".into(),
        class: BotDeliveryClass::PeerResult,
        required_capability: None,
        dedupe_key: "old-peer-root".into(),
        title: "Private final".into(),
        body: "Old private result".into(),
        status: "succeeded".into(),
        routine_task: None,
        request_id: None,
        chat_id: None,
        quiet: None,
        publication: Some(publication),
    };
    assert!(funnel.deliver(&input).unwrap_err().contains("Previous Bot identity"));
    assert!(log.list(&input.bot_id).unwrap().is_empty());
    assert!(channels.lock().unwrap().is_empty());
    *current.lock().unwrap() = "old";
    replace.store(false, Ordering::SeqCst);
    assert_eq!(funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(log.list(&input.bot_id).unwrap().len(), 1);
    assert_eq!(*channels.lock().unwrap(), vec!["mac"]);
}

/// ts: quiet-hours peer results revalidate their protected original root after reopening and cannot join a replacement digest
#[test]
fn quiet_hours_peer_results_revalidate_their_protected_original_root_after_reopening_and_cannot_join_a_replacement_digest()
 {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let live = Arc::new(AtomicBool::new(true));
    let channels: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let make_funnel = |log: BotDeliveryLog| {
        let l_c = live.clone();
        let ch1 = channels.clone();
        BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
            log,
            gate: Arc::new(FnGate::new(|_, _| Ok(BotDeliveryDecision::Defer { until: NOW + HOUR }))),
            mac: Arc::new(move |_| {
                ch1.lock().unwrap().push("mac");
                Ok(())
            }),
            now: Arc::new(|| NOW),
            owns_peer_final: None,
            peer_publication: Some(Arc::new(move |_, _| {
                if l_c.load(Ordering::SeqCst) {
                    let l2 = l_c.clone();
                    Ok(Some(Arc::new(FnPublication::new(None, move || {
                        if !l2.load(Ordering::SeqCst) { Err("retired root".into()) } else { Ok(()) }
                    }))))
                } else {
                    Ok(None)
                }
            })),
            peer_settled: None,
            peer_pending: None,
            bot_name: None,
            in_front: None,
            push: None,
        })
    };
    let r1 = root.clone();
    let log = BotDeliveryLog::new(Arc::new(move || r1.clone()), Arc::new(|| NOW));
    let funnel = make_funnel(log.clone());
    for req_id in ["first-root", "second-root"] {
        assert_eq!(
            funnel
                .deliver(&BotDeliveryInput {
                    bot_id: "bot:scout".into(),
                    class: BotDeliveryClass::PeerResult,
                    required_capability: None,
                    dedupe_key: req_id.into(),
                    request_id: Some(req_id.into()),
                    title: "Peer result".into(),
                    body: "Private old result".into(),
                    status: "succeeded".into(),
                    routine_task: None,
                    chat_id: None,
                    quiet: None,
                    publication: None,
                })
                .unwrap(),
            BotDeliveryOutcome::Deferred
        );
    }
    live.store(false, Ordering::SeqCst);
    let r2 = root.clone();
    let reopened = make_funnel(BotDeliveryLog::new(Arc::new(move || r2.clone()), Arc::new(|| NOW)));
    reopened.flush(NOW + HOUR).unwrap();
    assert!(channels.lock().unwrap().is_empty());
    assert_eq!(log.list("bot:scout").unwrap().len(), 2);
    live.store(true, Ordering::SeqCst);
    reopened.flush(NOW + HOUR).unwrap();
    assert_eq!(*channels.lock().unwrap(), vec!["mac"]);
    assert_eq!(log.list("bot:scout").unwrap().iter().filter(|r| r.class == BotDeliveryClass::Digest).count(), 1);
    reopened.flush(NOW + HOUR).unwrap();
    assert_eq!(channels.lock().unwrap().len(), 1);
}

/// ts: a peer final held past quiet hours is stopped by a full budget, and its root stays protected until the limit note lands
#[test]
fn a_peer_final_held_past_quiet_hours_is_stopped_by_a_full_budget_and_its_root_stays_protected_until_the_limit_note_lands()
 {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clock = Arc::new(AtomicI64::new(1_793_142_000_000));
    let c_l = clock.clone();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(move || c_l.load(Ordering::SeqCst)));
    let gate = Arc::new(RealGate { log: log.clone(), daily_limit: 1 });
    let banners: Arc<Mutex<Vec<BotDeliveryClass>>> = Arc::new(Mutex::new(Vec::new()));
    let settled: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mac_down = Arc::new(AtomicBool::new(false));
    let b_c = banners.clone();
    let s_c = settled.clone();
    let md = mac_down.clone();
    let c_f = clock.clone();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: log.clone(),
        gate,
        mac: Arc::new(move |inp| {
            if md.load(Ordering::SeqCst) {
                return Err("banner is down".into());
            }
            b_c.lock().unwrap().push(inp.class);
            Ok(())
        }),
        now: Arc::new(move || c_f.load(Ordering::SeqCst)),
        owns_peer_final: None,
        peer_publication: Some(Arc::new(|_, _| Ok(Some(Arc::new(FnPublication::new(None, || Ok(()))))))),
        peer_settled: Some(Arc::new(move |_, root| {
            s_c.lock().unwrap().push(root.to_owned());
            Ok(())
        })),
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    let final_inp = BotDeliveryInput {
        bot_id: "bot:scout".into(),
        class: BotDeliveryClass::PeerResult,
        required_capability: None,
        dedupe_key: "held-final".into(),
        request_id: Some("held-root".into()),
        title: "Peer result".into(),
        body: "Held result".into(),
        status: "succeeded".into(),
        routine_task: None,
        chat_id: None,
        quiet: None,
        publication: None,
    };
    assert_eq!(funnel.deliver(&final_inp).unwrap(), BotDeliveryOutcome::Deferred);
    clock.fetch_add(10 * HOUR, Ordering::SeqCst);
    let now = clock.load(Ordering::SeqCst);
    let mut first = routine_result();
    first.dedupe_key = "first".into();
    funnel.deliver(&first).unwrap();
    mac_down.store(true, Ordering::SeqCst);
    funnel.flush(now).unwrap();
    assert_eq!(*banners.lock().unwrap(), vec![BotDeliveryClass::RoutineResult]);
    assert!(log.find("bot:scout", "held-final").unwrap().unwrap().suppressed);
    assert!(!log.due(None, now).unwrap().iter().any(|r| r.dedupe_key == "held-final"));
    let note = log.list("bot:scout").unwrap().into_iter().find(|r| r.class == BotDeliveryClass::Digest).unwrap();
    assert_eq!(note.peer_root_ids, Some(vec!["held-root".into()]));
    funnel.flush(now).unwrap();
    assert!(settled.lock().unwrap().is_empty());
    mac_down.store(false, Ordering::SeqCst);
    funnel.flush(now).unwrap();
    assert_eq!(*settled.lock().unwrap(), vec!["held-root"]);
    assert_eq!(banners.lock().unwrap().iter().filter(|&&c| c == BotDeliveryClass::Digest).count(), 1);
}

fn run_shared_limit_note_case(second_is_defer: bool) {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
    let settled: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mac_down = Arc::new(AtomicBool::new(true));
    let s_c = settled.clone();
    let md = mac_down.clone();
    let mut gate = FnGate::new(move |inp, _| {
        if inp.dedupe_key == "first" || second_is_defer {
            Ok(BotDeliveryDecision::Defer { until: NOW + if inp.dedupe_key == "first" { HOUR } else { 2 * HOUR } })
        } else {
            Ok(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "digest:limit:today".into() })
        }
    });
    gate.quiet_fn = Some(Arc::new(|_, _| Ok(None)));
    gate.review_fn = Some(Arc::new(|_, _| {
        Ok(Some(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "digest:limit:today".into() }))
    }));
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: log.clone(),
        gate: Arc::new(gate),
        mac: Arc::new(move |_| if md.load(Ordering::SeqCst) { Err("banner is down".into()) } else { Ok(()) }),
        now: Arc::new(|| NOW),
        owns_peer_final: None,
        peer_publication: Some(Arc::new(|_, _| Ok(Some(Arc::new(FnPublication::new(None, || Ok(()))))))),
        peer_settled: Some(Arc::new(move |_, root| {
            s_c.lock().unwrap().push(root.to_owned());
            Ok(())
        })),
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    let mk = |key: &str, root: &str| BotDeliveryInput {
        bot_id: "bot:scout".into(),
        class: BotDeliveryClass::PeerResult,
        required_capability: None,
        dedupe_key: key.into(),
        request_id: Some(root.into()),
        title: "Peer result".into(),
        body: "Held result".into(),
        status: "succeeded".into(),
        routine_task: None,
        chat_id: None,
        quiet: None,
        publication: None,
    };
    funnel.deliver(&mk("first", "first-root")).unwrap();
    funnel.flush(NOW + HOUR).unwrap();
    funnel.deliver(&mk("second", "second-root")).unwrap();
    funnel.flush(NOW + 2 * HOUR).unwrap();
    assert!(log.find("bot:scout", "second").unwrap().unwrap().suppressed);
    funnel.flush(NOW + 2 * HOUR).unwrap();
    assert!(settled.lock().unwrap().is_empty());
    mac_down.store(false, Ordering::SeqCst);
    funnel.flush(NOW + 2 * HOUR).unwrap();
    let mut got = settled.lock().unwrap().clone();
    got.sort();
    assert_eq!(got, vec!["first-root", "second-root"]);
}

/// ts: a later final ${path_} stays protected until the day's shared limit note lands
#[test]
fn a_later_final_held_past_quiet_hours_stays_protected_until_the_days_shared_limit_note_lands() {
    run_shared_limit_note_case(true);
}

/// ts: a later final ${path_} stays protected until the day's shared limit note lands
#[test]
fn a_later_final_stopped_at_admission_stays_protected_until_the_days_shared_limit_note_lands() {
    run_shared_limit_note_case(false);
}

/// ts: a final suppressed after the day's limit note went out settles without waiting on it
#[test]
fn a_final_suppressed_after_the_days_limit_note_went_out_settles_without_waiting_on_it() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
    let settled: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let banners: Arc<Mutex<Vec<BotDeliveryClass>>> = Arc::new(Mutex::new(Vec::new()));
    let s_c = settled.clone();
    let b_c = banners.clone();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: log.clone(),
        gate: Arc::new(FnGate::new(|_, _| {
            Ok(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "digest:limit:today".into() })
        })),
        mac: Arc::new(move |inp| {
            b_c.lock().unwrap().push(inp.class);
            Ok(())
        }),
        now: Arc::new(|| NOW),
        owns_peer_final: None,
        peer_publication: Some(Arc::new(|_, _| Ok(Some(Arc::new(FnPublication::new(None, || Ok(()))))))),
        peer_settled: Some(Arc::new(move |_, root| {
            s_c.lock().unwrap().push(root.to_owned());
            Ok(())
        })),
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    let mk = |key: &str, root: &str| BotDeliveryInput {
        bot_id: "bot:scout".into(),
        class: BotDeliveryClass::PeerResult,
        required_capability: None,
        dedupe_key: key.into(),
        request_id: Some(root.into()),
        title: "Peer result".into(),
        body: "Result".into(),
        status: "succeeded".into(),
        routine_task: None,
        chat_id: None,
        quiet: None,
        publication: None,
    };
    funnel.deliver(&mk("first", "first-root")).unwrap();
    funnel.deliver(&mk("second", "second-root")).unwrap();
    funnel.flush(NOW).unwrap();
    let mut uniq: Vec<String> = settled.lock().unwrap().iter().cloned().collect::<HashSet<_>>().into_iter().collect();
    uniq.sort();
    assert_eq!(uniq, vec!["first-root", "second-root"]);
    assert_eq!(*banners.lock().unwrap(), vec![BotDeliveryClass::Digest]);
    assert_eq!(
        log.find("bot:scout", "digest:limit:today").unwrap().unwrap().peer_root_ids,
        Some(vec!["first-root".into()])
    );
}

/// ts: a note refuses a root past what a stored row can hold, and stays readable
#[test]
fn a_note_refuses_a_root_past_what_a_stored_row_can_hold_and_stays_readable() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r1 = root.clone();
    let log = BotDeliveryLog::new(Arc::new(move || r1.clone()), Arc::new(|| NOW));
    let roots: Vec<String> = (0..200).map(|i| format!("root-{i}")).collect();
    let (row, _) = log
        .append(
            BotDeliveryAppendInput {
                row: BotDeliveryRow {
                    bot_id: "bot:scout".into(),
                    class: BotDeliveryClass::Digest,
                    dedupe_key: "digest:limit:today".into(),
                    title: "Scout".into(),
                    body: "More updates are in the chat.".into(),
                    status: "info".into(),
                    created_at: NOW,
                    deliver_after: NOW,
                    peer_root_ids: Some(roots.clone()),
                    ..BotDeliveryRow::default()
                },
                stamp_now: false,
            },
            None,
        )
        .unwrap();
    log.add_peer_roots("bot:scout", &row.id, &["root-0".into()], None).unwrap();
    assert!(matches!(
        log.add_peer_roots("bot:scout", &row.id, &["root-200".into()], None),
        Err(BotDeliveryLogError::HistoryFull(_))
    ));
    let reopened = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
    assert_eq!(reopened.find("bot:scout", "digest:limit:today").unwrap().unwrap().peer_root_ids, Some(roots));
}

fn run_retired_during_review_case(suppress_on_review: bool) {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
    let channels: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let live = Arc::new(AtomicBool::new(true));
    let retire_on_review = Arc::new(AtomicBool::new(true));

    let mut gate = FnGate::new(|_, _| Ok(BotDeliveryDecision::Defer { until: NOW + HOUR }));
    gate.quiet_fn = Some(Arc::new(|_, _| Ok(None)));
    let l_r = live.clone();
    let rr = retire_on_review.clone();
    gate.review_fn = Some(Arc::new(move |_, _| {
        if rr.load(Ordering::SeqCst) {
            l_r.store(false, Ordering::SeqCst);
        }
        if suppress_on_review {
            Ok(Some(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "digest:limit:today".into() }))
        } else {
            Ok(Some(BotDeliveryDecision::Now))
        }
    }));
    let l_p = live.clone();
    let ch1 = channels.clone();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: log.clone(),
        gate: Arc::new(gate),
        mac: Arc::new(move |_| {
            ch1.lock().unwrap().push("mac");
            Ok(())
        }),
        now: Arc::new(|| NOW),
        owns_peer_final: None,
        peer_publication: Some(Arc::new(move |_, _| {
            if l_p.load(Ordering::SeqCst) {
                let l2 = l_p.clone();
                Ok(Some(Arc::new(FnPublication::new(None, move || {
                    if !l2.load(Ordering::SeqCst) { Err("retired root".into()) } else { Ok(()) }
                }))))
            } else {
                Ok(None)
            }
        })),
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    funnel
        .deliver(&BotDeliveryInput {
            class: BotDeliveryClass::PeerResult,
            dedupe_key: "held-final".into(),
            request_id: Some("held-root".into()),
            title: "Peer result".into(),
            body: "Private old result".into(),
            routine_task: None,
            ..routine_result()
        })
        .unwrap();
    funnel.flush(NOW + HOUR).unwrap();
    let list = log.list("bot:scout").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].released_at, None);
    assert!(!list[0].suppressed);
    assert!(log.due(None, NOW + 2 * HOUR).unwrap().is_empty());
    assert!(channels.lock().unwrap().is_empty());
    live.store(true, Ordering::SeqCst);
    retire_on_review.store(false, Ordering::SeqCst);
    funnel.flush(NOW + HOUR).unwrap();
    assert!(log.find("bot:scout", "held-final").unwrap().unwrap().released_at.is_some());
}

/// ts: a peer root retired during the flush's gate review cannot publish a held row ${name}
#[test]
fn a_peer_root_retired_during_the_flushs_gate_review_cannot_publish_a_held_row_released() {
    run_retired_during_review_case(false);
}

/// ts: a peer root retired during the flush's gate review cannot publish a held row ${name}
#[test]
fn a_peer_root_retired_during_the_flushs_gate_review_cannot_publish_a_held_row_stopped_by_the_budget() {
    run_retired_during_review_case(true);
}

/// ts: delivery history preserves 200 owed peer finals and admits a new row only after a delivery settles
#[test]
fn delivery_history_preserves_200_owed_peer_finals_and_admits_a_new_row_only_after_a_delivery_settles() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::new(|| NOW));
    for n in 0..200 {
        log.append(
            BotDeliveryAppendInput {
                row: BotDeliveryRow {
                    bot_id: "bot:scout".into(),
                    class: if n == 0 { BotDeliveryClass::Digest } else { BotDeliveryClass::PeerResult },
                    peer_root_ids: Some(vec![format!("root-{n}")]),
                    request_id: Some(format!("root-{n}")),
                    dedupe_key: format!("root-{n}"),
                    title: "Owed final".into(),
                    body: "Result".into(),
                    status: "succeeded".into(),
                    created_at: NOW,
                    deliver_after: NOW + HOUR,
                    ..BotDeliveryRow::default()
                },
                stamp_now: false,
            },
            None,
        )
        .unwrap();
    }
    let pending = log.list("bot:scout").unwrap();
    let oldest = pending[199].clone();
    let new_row = BotDeliveryAppendInput {
        row: BotDeliveryRow {
            bot_id: "bot:scout".into(),
            class: BotDeliveryClass::PeerResult,
            peer_root_ids: Some(vec!["new-root".into()]),
            request_id: Some("new-root".into()),
            dedupe_key: "new-root".into(),
            title: "New final".into(),
            body: "New".into(),
            status: "succeeded".into(),
            created_at: NOW,
            deliver_after: NOW + HOUR,
            ..BotDeliveryRow::default()
        },
        stamp_now: false,
    };
    let err = log.append(new_row.clone(), None).unwrap_err();
    assert!(err.to_string().contains("No owed result was discarded"));
    log.mark_sent("bot:scout", &oldest.id, NOW + HOUR, None).unwrap();
    log.settle_peer_references(
        "bot:scout",
        &oldest.id,
        |facts| {
            assert!(facts.pending.is_empty());
            assert_eq!(facts.settled, vec!["root-0"]);
            Ok(())
        },
        NOW + HOUR,
    )
    .unwrap();
    log.append(new_row, None).unwrap();
    assert_eq!(log.list("bot:scout").unwrap().len(), 200);
    assert!(log.find("bot:scout", &oldest.dedupe_key).unwrap().is_none());
    assert!(log.find("bot:scout", "root-1").unwrap().is_some());
    assert!(log.find("bot:scout", "new-root").unwrap().is_some());
}

/// ts: a full queue of 200 owed peer finals drains without digest headroom and preserves an incomplete digest
#[test]
fn a_full_queue_of_200_owed_peer_finals_drains_without_digest_headroom_and_preserves_an_incomplete_digest() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r1 = root.clone();
    let log = BotDeliveryLog::new(Arc::new(move || r1.clone()), Arc::new(|| NOW));
    let owed: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let channels: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    for n in 0..200 {
        owed.lock().unwrap().insert(format!("root-{n}"));
        log.append(
            BotDeliveryAppendInput {
                row: BotDeliveryRow {
                    bot_id: "bot:scout".into(),
                    class: BotDeliveryClass::PeerResult,
                    peer_root_ids: Some(vec![format!("root-{n}")]),
                    request_id: Some(format!("root-{n}")),
                    dedupe_key: format!("root-{n}"),
                    title: "Owed".into(),
                    body: "Result".into(),
                    status: "succeeded".into(),
                    created_at: NOW,
                    deliver_after: NOW + HOUR,
                    ..BotDeliveryRow::default()
                },
                stamp_now: false,
            },
            None,
        )
        .unwrap();
    }
    let fail_digest = Arc::new(AtomicBool::new(true));
    let make_funnel = |l: BotDeliveryLog| {
        let ow = owed.clone();
        let ch1 = channels.clone();
        let fd = fail_digest.clone();
        BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
            log: l,
            gate: Arc::new(AlwaysNowGate),
            mac: Arc::new(move |inp| {
                if inp.class == BotDeliveryClass::Digest && fd.load(Ordering::SeqCst) {
                    return Err("Temporary digest failure".into());
                }
                ch1.lock().unwrap().push(format!("mac:{}", inp.class.as_str()));
                Ok(())
            }),
            now: Arc::new(|| NOW + HOUR),
            owns_peer_final: None,
            peer_publication: Some(Arc::new(|_, _| Ok(Some(Arc::new(FnPublication::new(None, || Ok(()))))))),
            peer_settled: Some(Arc::new(move |_, root| {
                ow.lock().unwrap().remove(root);
                Ok(())
            })),
            peer_pending: None,
            bot_name: None,
            in_front: None,
            push: None,
        })
    };
    make_funnel(log.clone()).flush(NOW + HOUR).unwrap();
    assert_eq!(*channels.lock().unwrap(), vec!["mac:peer_result"]);
    assert_eq!(owed.lock().unwrap().len(), 199);
    let digest = log.list("bot:scout").unwrap().into_iter().find(|r| r.class == BotDeliveryClass::Digest).unwrap();
    assert_eq!(digest.sent_at, None);
    assert_eq!(digest.peer_root_ids.as_ref().map(Vec::len), Some(199));
    assert_eq!(log.list("bot:scout").unwrap().len(), 200);
    assert!(
        log.append(
            BotDeliveryAppendInput {
                row: BotDeliveryRow {
                    bot_id: "bot:scout".into(),
                    class: BotDeliveryClass::PeerResult,
                    peer_root_ids: Some(vec!["next".into()]),
                    request_id: Some("next".into()),
                    dedupe_key: "next".into(),
                    title: "Next".into(),
                    body: "Next".into(),
                    status: "succeeded".into(),
                    created_at: NOW,
                    deliver_after: NOW + HOUR,
                    ..BotDeliveryRow::default()
                },
                stamp_now: false,
            },
            None,
        )
        .unwrap_err()
        .to_string()
        .contains("No owed result was discarded")
    );
    fail_digest.store(false, Ordering::SeqCst);
    let r2 = root.clone();
    make_funnel(BotDeliveryLog::new(Arc::new(move || r2.clone()), Arc::new(|| NOW))).flush(NOW + HOUR).unwrap();
    assert_eq!(owed.lock().unwrap().len(), 0);
    assert_eq!(*channels.lock().unwrap(), vec!["mac:peer_result", "mac:digest"]);
    make_funnel(log.clone()).flush(NOW + HOUR).unwrap();
    assert_eq!(channels.lock().unwrap().len(), 2);
    for n in 0..2 {
        log.append(
            BotDeliveryAppendInput {
                row: BotDeliveryRow {
                    bot_id: "bot:scout".into(),
                    class: BotDeliveryClass::PeerResult,
                    peer_root_ids: Some(vec![format!("later-{n}")]),
                    request_id: Some(format!("later-{n}")),
                    dedupe_key: format!("later-{n}"),
                    title: "Later".into(),
                    body: "Later".into(),
                    status: "succeeded".into(),
                    created_at: NOW + HOUR,
                    deliver_after: NOW + 2 * HOUR,
                    ..BotDeliveryRow::default()
                },
                stamp_now: false,
            },
            None,
        )
        .unwrap();
    }
    assert_eq!(log.list("bot:scout").unwrap().len(), 200);
}

/// ts: a later pending row re-arms a shared passive root and settlement waits for every current reference
#[test]
fn a_later_pending_row_re_arms_a_shared_passive_root_and_settlement_waits_for_every_current_reference() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r1 = root.clone();
    let log = BotDeliveryLog::new(Arc::new(move || r1.clone()), Arc::new(|| NOW));
    let channels: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let settled = Arc::new(AtomicBool::new(false));
    let fail = Arc::new(AtomicBool::new(true));
    let make_funnel = |l: BotDeliveryLog| {
        let ch1 = channels.clone();
        let s1 = settled.clone();
        let s2 = settled.clone();
        let f_c = fail.clone();
        BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
            log: l,
            gate: Arc::new(AlwaysNowGate),
            mac: Arc::new(move |_| {
                if f_c.load(Ordering::SeqCst) {
                    return Err("Temporary failure".into());
                }
                ch1.lock().unwrap().push("mac");
                Ok(())
            }),
            now: Arc::new(|| NOW),
            owns_peer_final: None,
            peer_publication: Some(Arc::new(|_, _| Ok(Some(Arc::new(FnPublication::new(None, || Ok(()))))))),
            peer_settled: Some(Arc::new(move |_, _| {
                s1.store(true, Ordering::SeqCst);
                Ok(())
            })),
            peer_pending: Some(Arc::new(move |_, _| {
                s2.store(false, Ordering::SeqCst);
                Ok(())
            })),
            bot_name: None,
            in_front: None,
            push: None,
        })
    };
    log.append(
        BotDeliveryAppendInput {
            row: BotDeliveryRow {
                bot_id: "bot:scout".into(),
                class: BotDeliveryClass::Digest,
                peer_root_ids: Some(vec!["shared-root".into()]),
                dedupe_key: "old-note".into(),
                title: "Old note".into(),
                body: "Updates".into(),
                status: "info".into(),
                created_at: NOW,
                deliver_after: NOW,
                sent_at: Some(NOW),
                peer_settled_at: Some(NOW),
                ..BotDeliveryRow::default()
            },
            stamp_now: false,
        },
        None,
    )
    .unwrap();
    settled.store(true, Ordering::SeqCst);
    log.append(
        BotDeliveryAppendInput {
            row: BotDeliveryRow {
                bot_id: "bot:scout".into(),
                class: BotDeliveryClass::Digest,
                peer_root_ids: Some(vec!["shared-root".into()]),
                dedupe_key: "new-note".into(),
                title: "New note".into(),
                body: "Updates".into(),
                status: "info".into(),
                created_at: NOW,
                deliver_after: NOW,
                ..BotDeliveryRow::default()
            },
            stamp_now: false,
        },
        None,
    )
    .unwrap();
    make_funnel(log.clone())
        .deliver(&BotDeliveryInput {
            bot_id: "bot:scout".into(),
            class: BotDeliveryClass::PeerResult,
            required_capability: None,
            request_id: Some("shared-root".into()),
            dedupe_key: "suppressed-result".into(),
            title: "Result".into(),
            body: "Result".into(),
            status: "succeeded".into(),
            routine_task: None,
            chat_id: None,
            quiet: Some(true),
            publication: None,
        })
        .unwrap();
    assert!(!settled.load(Ordering::SeqCst));
    assert!(channels.lock().unwrap().is_empty());
    assert_eq!(log.find("bot:scout", "new-note").unwrap().unwrap().peer_settled_at, None);
    fail.store(false, Ordering::SeqCst);
    let r2 = root.clone();
    make_funnel(BotDeliveryLog::new(Arc::new(move || r2.clone()), Arc::new(|| NOW))).flush(NOW).unwrap();
    assert!(settled.load(Ordering::SeqCst));
    assert_eq!(*channels.lock().unwrap(), vec!["mac"]);
    assert!(log.list("bot:scout").unwrap().iter().all(|r| r.peer_settled_at.is_some()));
}

/// ts: bot_message final delivery is durable and deduplicated
#[test]
fn bot_message_final_delivery_is_durable_and_deduplicated() {
    let h = Harness::default_now();
    let input = BotDeliveryInput {
        bot_id: "bot:scout".into(),
        class: BotDeliveryClass::BotMessage,
        required_capability: None,
        dedupe_key: "message:delivery:final".into(),
        title: "Scouts reply".into(),
        body: "The final answer".into(),
        status: "info".into(),
        routine_task: None,
        request_id: None,
        chat_id: None,
        quiet: None,
        publication: None,
    };
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Sent);
    assert_eq!(h.funnel.deliver(&input).unwrap(), BotDeliveryOutcome::Duplicate);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
    assert_eq!(h.log.list(&input.bot_id).unwrap()[0].class, BotDeliveryClass::BotMessage);
}

/// ts: a deferred access issue retains its audience gate when flushed from the durable log
#[test]
fn a_deferred_access_issue_retains_its_audience_gate_when_flushed_from_the_durable_log() {
    let h = Harness::new(
        Arc::new(FnGate::new(|_, _| Ok(BotDeliveryDecision::Defer { until: NOW + HOUR }))),
        None,
        None,
        None,
    );
    h.funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot:scout".into(),
            class: BotDeliveryClass::Issue,
            required_capability: Some("bot:access-requests".into()),
            dedupe_key: "issue:access_gate".into(),
            title: "Allow Reports".into(),
            body: "Prepare a summary.".into(),
            status: "info".into(),
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
    h.funnel.flush(NOW + HOUR).unwrap();
    assert_eq!(h.mac_calls.lock().unwrap().len(), 1);
    assert_eq!(h.mac_calls.lock().unwrap()[0].required_capability.as_deref(), Some("bot:access-requests"));
    assert_eq!(
        h.log.find("bot:scout", "issue:access_gate").unwrap().unwrap().required_capability.as_deref(),
        Some("bot:access-requests")
    );
}

#[test]
fn rows_from_a_release_with_separate_channel_stamps_load_and_are_never_sent_again() {
    let h = Harness::default_now();
    let log_dir = aiden_bots::issues::store::bot_session_directory(h._dir.path(), "bot:scout").unwrap();
    std::fs::create_dir_all(&log_dir).unwrap();
    let row = |id: &str, key: &str, extra: serde_json::Value| {
        let mut obj = serde_json::json!({
            "id": id,
            "botId": "bot:scout",
            "class": "digest",
            "dedupeKey": key,
            "title": "Scout",
            "body": "Updates",
            "status": "info",
            "createdAt": NOW,
            "deliverAfter": NOW + HOUR
        });
        if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        obj
    };
    let legacy = serde_json::json!([
        row("r1", "banner-only", serde_json::json!({ "macSentAt": NOW })),
        row("r2", "both", serde_json::json!({ "macSentAt": NOW, "telegramSentAt": NOW, "sentAt": NOW })),
        row("r3", "bad-stamp", serde_json::json!({ "macSentAt": NOW, "telegramSentAt": "x", "sentAt": NOW })),
    ]);
    std::fs::write(log_dir.join("deliveries.json"), serde_json::to_string(&legacy).unwrap()).unwrap();

    h.funnel.flush(NOW + 2 * HOUR).unwrap();
    let outcome = h
        .funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot:scout".into(),
            class: BotDeliveryClass::Digest,
            required_capability: None,
            dedupe_key: "banner-only".into(),
            title: "Scout".into(),
            body: "Updates".into(),
            status: "info".into(),
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();
    assert_eq!(outcome, BotDeliveryOutcome::Duplicate);
    assert_eq!(h.mac_calls.lock().unwrap().len(), 0);
    let rows = h.log.list("bot:scout").unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.sent_at == Some(NOW)));
}
