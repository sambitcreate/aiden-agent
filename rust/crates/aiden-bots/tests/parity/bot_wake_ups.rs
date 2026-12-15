//! port-of: main/services/bot-wake-ups/wake-ups.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use aiden_bots::scheduled_routines::{
    BotRoutine, BotRoutineCatchUp, BotRoutineCreateInput, BotRoutineDeleteInput, BotRoutineSchedule, BotRoutineService,
    BotRoutineServiceDeps, ScheduleServiceCore, ScheduleServiceCoreDeps, ScheduleStore, ScheduledRun, ScheduledTask,
};
use aiden_bots::wake_ups::{
    BOT_WAKE_UP_ENTRY_KIND, BotWakeUp, BotWakeUpDependencies, BotWakeUpWhen, BotWakeUps, ResolvedBotWakeUpTime,
    WakeUpToolOutput, bot_wake_up_when, execute_wake_up_tool, resolve_bot_wake_up_time, wake_up_tool_declaration,
};
use serde_json::{Value, json};
use time::macros::datetime;

const MINUTE: i64 = 60_000;

type Cleanup = Arc<dyn Fn(String, String) + Send + Sync>;

/// The routine store and service wake-ups are kept in; nothing ever fires by itself.
struct Harness {
    store: ScheduleStore,
    scheduler: ScheduleServiceCore,
    routines: BotRoutineService,
    wake_ups: BotWakeUps,
}

impl std::ops::Deref for Harness {
    type Target = BotWakeUps;
    fn deref(&self) -> &BotWakeUps {
        &self.wake_ups
    }
}

impl Harness {
    fn add_user_routine(&self, bot_id: &str, name: &str) -> String {
        self.routines
            .create(BotRoutineCreateInput {
                bot_id: bot_id.into(),
                name: name.into(),
                schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
                prompt: "Anything due today?".into(),
                timezone: None,
                source_proposal_id: None,
                wake_up: None,
                enabled: None,
            })
            .unwrap()
            .id
    }

    fn get(&self, id: &str) -> Option<ScheduledTask> {
        self.store.get(id)
    }

    fn list_routines(&self, bot_id: &str) -> Vec<BotRoutine> {
        self.routines.list(bot_id)
    }

    fn spend(&self, id: &str, at: i64, result: &str) {
        self.store.set_enabled(id, false).unwrap();
        self.store.update_runtime(id, Some(None), Some(Some(at)), Some(Some(result.into())), None).unwrap();
    }

    fn set_ok(&self, bot_id: &str, minutes: f64, note: &str) -> BotWakeUp {
        self.set(bot_id, &BotWakeUpWhen::InMinutes(minutes), note).unwrap().unwrap()
    }

    fn refusal(&self, bot_id: &str, minutes: f64, note: &str) -> &'static str {
        self.set(bot_id, &BotWakeUpWhen::InMinutes(minutes), note).unwrap().unwrap_err().code
    }
}

fn run(wake_ups: &BotWakeUps, params: Value) -> WakeUpToolOutput {
    execute_wake_up_tool("bot-chef", wake_ups, &params, |_, _| Ok(())).unwrap()
}

fn skipped_run(task_id: &str, at: i64) -> ScheduledRun {
    serde_json::from_value(json!({
        "id": "run-1", "taskId": task_id, "startedAt": at, "finishedAt": at,
        "result": "skipped", "reason": "bot_paused", "output": "",
    }))
    .unwrap()
}

fn utc_ms(dt: time::OffsetDateTime) -> i64 {
    dt.unix_timestamp() * 1_000
}

fn make_harness(
    now_ms: i64,
    on_deleted: Option<Cleanup>,
) -> (Arc<Harness>, Arc<Mutex<HashMap<String, bool>>>, Arc<AtomicI64>) {
    let switches = Arc::new(Mutex::new(HashMap::<String, bool>::new()));
    let clock = Arc::new(AtomicI64::new(now_ms));
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = {
        let clock = clock.clone();
        Arc::new(move || clock.load(Ordering::SeqCst))
    };
    let store = ScheduleStore::memory(Some(now.clone()));
    let scheduler = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
        store: store.clone(),
        claim_routine_execution: None,
        run: Arc::new(|task, _, _, _| Ok(skipped_run(&task.id, 0))),
        now: Some(now.clone()),
    });
    let routines = BotRoutineService::new(BotRoutineServiceDeps {
        store: store.clone(),
        scheduler: scheduler.clone(),
        bot_exists: Arc::new(|_| true),
        is_paused: Some(Arc::new(|_| Ok(false))),
        default_timezone: Arc::new(|| "UTC".into()),
        notify_changed: None,
        routine_deleted: on_deleted.map(|cleanup| {
            Arc::new(move |bot: &str, id: &str| {
                cleanup(bot.into(), id.into());
                Ok(())
            }) as Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>
        }),
        routine_resumed: None,
        now: Some(now.clone()),
    });
    let wake_ups = BotWakeUps::new(BotWakeUpDependencies {
        list: Arc::new({
            let store = store.clone();
            move || store.list()
        }),
        routines: routines.clone(),
        timezone: Arc::new(|| "UTC".into()),
        generation: Arc::new({
            let switches = switches.clone();
            move |bot_id| Ok((switches.lock().unwrap().get(bot_id) != Some(&false)).then(String::new))
        }),
        now,
    });
    (Arc::new(Harness { store, scheduler, routines, wake_ups }), switches, clock)
}

/// ts: in_minutes is bounded to 1 through 1440 and lands on a whole minute ahead of now
#[test]
fn in_minutes_is_bounded_to_1_through_1440_and_lands_on_a_whole_minute_ahead_of_now() {
    let now = utc_ms(datetime!(2026-10-28 14:00:00 UTC));
    let (wake_ups, _, _) = make_harness(now, None);
    for mins in [0.0, -5.0, 1441.0, 2.5] {
        assert_eq!(wake_ups.refusal("bot-chef", mins, "Check the oven."), "invalid_time");
    }
    let soon = wake_ups.set_ok("bot-chef", 1.0, "Check the oven.");
    let late = wake_ups.set_ok("bot-chef", 1440.0, "Ask how the bake went.");
    assert_eq!(soon.fire_at % MINUTE, 0);
    assert!(soon.fire_at >= now + 30_000 && soon.fire_at <= now + MINUTE + 30_000);
    assert!(late.fire_at <= now + 1440 * MINUTE && late.fire_at > now + 1439 * MINUTE - 1_000);
    let routines = wake_ups.list_routines("bot-chef");
    assert_eq!(routines.len(), 2);
    assert!(routines.iter().all(|r| r.name == "Wake-up" && r.wake_up.is_some() && r.enabled));
}

/// ts: a local time means its next occurrence within a day, in the host's zone
#[test]
fn a_local_time_means_its_next_occurrence_within_a_day_in_the_hosts_zone() {
    let now = utc_ms(datetime!(2026-10-28 14:00:00 UTC)); // 10:00 EDT in New York
    assert_eq!(
        resolve_bot_wake_up_time(&BotWakeUpWhen::At("15:10".into()), now, "America/New_York"),
        Some(ResolvedBotWakeUpTime {
            fire_at: utc_ms(datetime!(2026-10-28 19:10:00 UTC)),
            schedule: BotRoutineSchedule::Once { date: "2026-10-28".into(), time: "15:10".into() },
        })
    );
    assert_eq!(
        resolve_bot_wake_up_time(&BotWakeUpWhen::At("09:00".into()), now, "America/New_York").unwrap().schedule,
        BotRoutineSchedule::Once { date: "2026-10-29".into(), time: "09:00".into() }
    );
    for bad in ["24:00", "9:00", "3:10 PM", "tomorrow", ""] {
        assert_eq!(resolve_bot_wake_up_time(&BotWakeUpWhen::At(bad.into()), now, "UTC"), None);
    }
}

/// ts: in_minutes never lands on a minute less than 30 seconds away
#[test]
fn in_minutes_never_lands_on_a_minute_less_than_30_seconds_away() {
    let t1 = utc_ms(datetime!(2026-10-28 14:00:45 UTC));
    assert_eq!(
        resolve_bot_wake_up_time(&BotWakeUpWhen::InMinutes(1.0), t1, "UTC").unwrap().fire_at,
        utc_ms(datetime!(2026-10-28 14:02:00 UTC))
    );
    let t2 = utc_ms(datetime!(2026-10-28 14:00:20 UTC));
    assert_eq!(
        resolve_bot_wake_up_time(&BotWakeUpWhen::InMinutes(1.0), t2, "UTC").unwrap().fire_at,
        utc_ms(datetime!(2026-10-28 14:01:00 UTC))
    );
}

/// ts: a delay into the repeated hour of a daylight-saving change is refused instead of firing an hour early
#[test]
fn a_delay_into_the_repeated_hour_of_a_daylight_saving_change_is_refused_instead_of_firing_an_hour_early() {
    let now = utc_ms(datetime!(2026-11-01 04:45:00 UTC));
    assert_eq!(resolve_bot_wake_up_time(&BotWakeUpWhen::InMinutes(105.0), now, "America/New_York"), None);
    assert_eq!(
        resolve_bot_wake_up_time(&BotWakeUpWhen::InMinutes(45.0), now, "America/New_York"),
        Some(ResolvedBotWakeUpTime {
            fire_at: utc_ms(datetime!(2026-11-01 05:30:00 UTC)),
            schedule: BotRoutineSchedule::Once { date: "2026-11-01".into(), time: "01:30".into() },
        })
    );
    assert_eq!(
        resolve_bot_wake_up_time(&BotWakeUpWhen::InMinutes(135.0), now, "America/New_York"),
        Some(ResolvedBotWakeUpTime {
            fire_at: utc_ms(datetime!(2026-11-01 07:00:00 UTC)),
            schedule: BotRoutineSchedule::Once { date: "2026-11-01".into(), time: "02:00".into() },
        })
    );
}

/// ts: the note is required and at most 500 characters
#[test]
fn the_note_is_required_and_at_most_500_characters() {
    let (wake_ups, _, _) = make_harness(utc_ms(datetime!(2026-10-28 14:00:00 UTC)), None);
    for note in ["", "   ", &"x".repeat(501)] {
        assert_eq!(wake_ups.refusal("bot-chef", 5.0, note), "invalid_note");
    }
    wake_ups.set_ok("bot-chef", 5.0, &"x".repeat(500));
}

/// ts: a fourth pending wake-up is refused with the three it would join, and cancelling one makes room
#[test]
fn a_fourth_pending_wake_up_is_refused_with_the_three_it_would_join_and_cancelling_one_makes_room() {
    let (wake_ups, _, _) = make_harness(utc_ms(datetime!(2026-10-28 14:00:00 UTC)), None);
    let mut ids = Vec::new();
    for mins in [30.0, 10.0, 20.0] {
        ids.push(wake_ups.set_ok("bot-chef", mins, &format!("In {mins}")).id);
    }
    wake_ups.set_ok("bot-scout", 5.0, "Mine.");

    let refused = wake_ups.set("bot-chef", &BotWakeUpWhen::InMinutes(5.0), "One more.").unwrap().unwrap_err();
    assert_eq!(refused.code, "too_many_pending");
    assert_eq!(refused.message, "You already have 3 wake-ups pending. Cancel one before setting another.");
    let notes: Vec<String> = refused.pending.unwrap().into_iter().map(|w| w.note).collect();
    assert_eq!(notes, vec!["In 10", "In 20", "In 30"]);

    assert_eq!(wake_ups.cancel("bot-chef", "no-such-wake-up").unwrap().unwrap_err().code, "not_found");
    assert_eq!(wake_ups.cancel("bot-scout", &ids[0]).unwrap().unwrap_err().code, "not_found");
    assert_eq!(wake_ups.cancel("bot-chef", &ids[0]).unwrap().unwrap().note, "In 30");
    assert_eq!(wake_ups.get(&ids[0]), None);
    wake_ups.set_ok("bot-chef", 5.0, "Now there's room.");
}

/// ts: two wake-ups set at once cannot both slip past the cap
#[test]
fn two_wake_ups_set_at_once_cannot_both_slip_past_the_cap() {
    let (wake_ups, _, _) = make_harness(utc_ms(datetime!(2026-10-28 14:00:00 UTC)), None);
    let handles: Vec<_> = (1..=5)
        .map(|m| {
            let w = wake_ups.clone();
            thread::spawn(move || w.set("bot-chef", &BotWakeUpWhen::InMinutes(m as f64), &format!("n{m}")))
        })
        .collect();
    let ok_count = handles.into_iter().map(|h| h.join().unwrap()).filter(|o| matches!(o, Ok(Ok(_)))).count();
    assert_eq!(ok_count, 3);
    assert_eq!(wake_ups.pending("bot-chef").len(), 3);
}

/// ts: with the Bot's switch off nothing is set, and turning it off cancels its wake-ups but not its routines
#[test]
fn with_the_bots_switch_off_nothing_is_set_and_turning_it_off_cancels_its_wake_ups_but_not_its_routines() {
    let (wake_ups, switches, _) = make_harness(utc_ms(datetime!(2026-10-28 14:00:00 UTC)), None);
    let routine_id = wake_ups.add_user_routine("bot-chef", "Morning check");
    wake_ups.set_ok("bot-chef", 15.0, "Check the oven.");
    wake_ups.set_ok("bot-chef", 45.0, "Ask about dessert.");

    switches.lock().unwrap().insert("bot-chef".into(), false);
    assert_eq!(wake_ups.cancel_all("bot-chef"), Ok(2));
    let remaining: Vec<String> = wake_ups.list_routines("bot-chef").into_iter().map(|r| r.id).collect();
    assert_eq!(remaining, vec![routine_id]);
    assert_eq!(wake_ups.refusal("bot-chef", 15.0, "Check again."), "off");
    assert!(wake_ups.pending("bot-chef").is_empty());
}

/// ts: turning the switch off still cancels the rest when the person removed one a moment before
#[test]
fn turning_the_switch_off_still_cancels_the_rest_when_the_person_removed_one_a_moment_before() {
    let (wake_ups, _, _) = make_harness(utc_ms(datetime!(2026-10-28 14:00:00 UTC)), None);
    let first = wake_ups.set_ok("bot-chef", 15.0, "Check the oven.");
    let second = wake_ups.set_ok("bot-chef", 45.0, "Ask about dessert.");
    // The switch read the list just before the person's Cancel from the chat landed.
    let before = Mutex::new(Some(wake_ups.store.list()));
    wake_ups
        .routines
        .delete(BotRoutineDeleteInput { bot_id: "bot-chef".into(), id: first.id, expected_updated_at: None })
        .unwrap();
    let store = wake_ups.store.clone();
    let racing = BotWakeUps::new(BotWakeUpDependencies {
        list: Arc::new(move || before.lock().unwrap().take().unwrap_or_else(|| store.list())),
        routines: wake_ups.routines.clone(),
        timezone: Arc::new(|| "UTC".into()),
        generation: Arc::new(|_| Ok(None)),
        now: Arc::new(|| 0),
    });
    assert_eq!(racing.cancel_all("bot-chef"), Ok(1));
    assert!(wake_ups.pending("bot-chef").is_empty());
    assert_eq!(wake_ups.get(&second.id), None);
}

/// ts: turning the switch off also removes a wake-up that fired while the Bot was paused, so Resume can't run it
#[test]
fn turning_the_switch_off_also_removes_a_wake_up_that_fired_while_the_bot_was_paused_so_resume_cant_run_it() {
    let now = utc_ms(datetime!(2026-10-28 14:00:00 UTC));
    let (wake_ups, switches, _) = make_harness(now, None);
    let set = wake_ups.set_ok("bot-chef", 15.0, "Check the oven.");
    // Its fire was claimed while the Bot was paused: spent, skipped, owed a catch-up.
    wake_ups.spend(&set.id, now, "skipped");
    wake_ups.store.record_run(skipped_run(&set.id, now)).unwrap();
    let catch_up =
        BotRoutineCatchUp::new(wake_ups.store.clone(), wake_ups.scheduler.clone(), Some(Arc::new(move || now)));
    assert_eq!(catch_up.catch_up("bot-chef").len(), 1, "while the switch is on, Resume would run it");

    switches.lock().unwrap().insert("bot-chef".into(), false);
    assert_eq!(wake_ups.cancel_all("bot-chef"), Ok(1));
    assert!(catch_up.catch_up("bot-chef").is_empty());
    assert_eq!(wake_ups.get(&set.id), None);
}

/// ts: the Bot's own cancel and set return while a removed wake-up's cleanup waits for the Bot's chat
#[test]
fn the_bots_own_cancel_and_set_return_while_a_removed_wake_ups_cleanup_waits_for_the_bots_chat() {
    let now = utc_ms(datetime!(2026-10-28 14:00:00 UTC));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let cleaned = Arc::new(Mutex::new(Vec::<String>::new()));
    let cleaned_done = Arc::new((Mutex::new(0usize), Condvar::new()));
    let g1 = gate.clone();
    let cl1 = cleaned.clone();
    let cd1 = cleaned_done.clone();

    let (wake_ups, _, _) = make_harness(
        now,
        Some(Arc::new(move |_bot, rid| {
            {
                let mut open = g1.0.lock().unwrap();
                while !*open {
                    open = g1.1.wait(open).unwrap();
                }
            }
            cl1.lock().unwrap().push(rid);
            let mut cnt = cd1.0.lock().unwrap();
            *cnt += 1;
            cd1.1.notify_all();
        })),
    );
    let old = wake_ups.set_ok("bot-chef", 15.0, "Long ago.");
    let current = wake_ups.set_ok("bot-chef", 30.0, "Soon.");
    wake_ups.spend(&old.id, now - 8 * 24 * 60 * MINUTE, "success");

    let cancelled = run(&wake_ups, json!({ "action": "cancel", "id": current.id }));
    assert!(!cancelled.is_error);
    let again = run(&wake_ups, json!({ "action": "set", "in_minutes": 45, "note": "Later." }));
    assert!(!again.is_error);
    assert_eq!(wake_ups.get(&old.id), None);
    assert!(cleaned.lock().unwrap().is_empty());

    {
        let mut open = gate.0.lock().unwrap();
        *open = true;
        gate.1.notify_all();
    }
    {
        let mut cnt = cleaned_done.0.lock().unwrap();
        while *cnt < 2 {
            cnt = cleaned_done.1.wait(cnt).unwrap();
        }
    }
    let mut got = cleaned.lock().unwrap().clone();
    got.sort();
    let mut expected = vec![current.id, old.id];
    expected.sort();
    assert_eq!(got, expected);
}

/// ts: turning the switch off returns while the removed wake-ups' cleanup waits, and a call queued behind it answers off
#[test]
fn turning_the_switch_off_returns_while_the_removed_wake_ups_cleanup_waits_and_a_call_queued_behind_it_answers_off() {
    let now = utc_ms(datetime!(2026-10-28 14:00:00 UTC));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let cleaned = Arc::new(Mutex::new(Vec::<String>::new()));
    let cleaned_done = Arc::new((Mutex::new(0usize), Condvar::new()));
    let g1 = gate.clone();
    let cl1 = cleaned.clone();
    let cd1 = cleaned_done.clone();

    let (wake_ups, switches, _) = make_harness(
        now,
        Some(Arc::new(move |_bot, rid| {
            {
                let mut open = g1.0.lock().unwrap();
                while !*open {
                    open = g1.1.wait(open).unwrap();
                }
            }
            cl1.lock().unwrap().push(rid);
            let mut cnt = cd1.0.lock().unwrap();
            *cnt += 1;
            cd1.1.notify_all();
        })),
    );
    let routine_id = wake_ups.add_user_routine("bot-chef", "Morning check");
    let first = wake_ups.set_ok("bot-chef", 15.0, "Check the oven.");
    let second = wake_ups.set_ok("bot-chef", 45.0, "Ask about dessert.");

    switches.lock().unwrap().insert("bot-chef".into(), false);
    assert_eq!(wake_ups.cancel_all("bot-chef"), Ok(2));
    let queued = run(&wake_ups, json!({ "action": "set", "in_minutes": 20, "note": "Check again." }));
    assert_eq!(queued.body["code"], "off");
    let remaining: Vec<String> = wake_ups.list_routines("bot-chef").into_iter().map(|r| r.id).collect();
    assert_eq!(remaining, vec![routine_id]);
    assert!(cleaned.lock().unwrap().is_empty());

    {
        let mut open = gate.0.lock().unwrap();
        *open = true;
        gate.1.notify_all();
    }
    {
        let mut cnt = cleaned_done.0.lock().unwrap();
        while *cnt < 2 {
            cnt = cleaned_done.1.wait(cnt).unwrap();
        }
    }
    let mut got = cleaned.lock().unwrap().clone();
    got.sort();
    let mut expected = vec![first.id, second.id];
    expected.sort();
    assert_eq!(got, expected);
}

/// ts: the tool sets a wake-up with a chat chip, lists it, and cancels it by id
#[test]
fn the_tool_sets_a_wake_up_with_a_chat_chip_lists_it_and_cancels_it_by_id() {
    let now = utc_ms(datetime!(2026-10-28 14:00:00 UTC));
    let (wake_ups, _, _) = make_harness(now, None);
    let mut chips: Vec<(String, Value)> = Vec::new();

    let both = execute_wake_up_tool(
        "bot-chef",
        &wake_ups,
        &json!({ "action": "set", "in_minutes": 5, "at": "15:10", "note": "Check." }),
        |k, d| {
            chips.push((k.into(), d));
            Ok(())
        },
    )
    .unwrap();
    assert!(both.is_error && both.body["code"] == "invalid_time");
    let neither = execute_wake_up_tool("bot-chef", &wake_ups, &json!({ "action": "set", "note": "Check." }), |k, d| {
        chips.push((k.into(), d));
        Ok(())
    })
    .unwrap();
    assert_eq!(neither.body["code"], "invalid_time");
    assert!(chips.is_empty());

    let set = execute_wake_up_tool(
        "bot-chef",
        &wake_ups,
        &json!({ "action": "set", "in_minutes": 20, "note": "  See if the dough rose.  " }),
        |k, d| {
            chips.push((k.into(), d));
            Ok(())
        },
    )
    .unwrap();
    assert!(!set.is_error);
    let w = &set.body["wakeUp"];
    let wid = w["id"].as_str().unwrap().to_owned();
    assert_eq!(w["note"], "See if the dough rose.");
    assert_eq!(w["at"], "2026-10-28 14:20");
    assert_eq!(chips.len(), 1);
    assert_eq!(chips[0].0, BOT_WAKE_UP_ENTRY_KIND);
    assert_eq!(chips[0].1["wakeUpId"], wid);
    assert_eq!(chips[0].1["fireAt"], wake_ups.get(&wid).unwrap().next_run_at.unwrap());

    let listed = run(&wake_ups, json!({ "action": "list" }));
    assert_eq!(listed.body["pending"], json!([w]));

    let cancelled = run(&wake_ups, json!({ "action": "cancel", "id": wid }));
    assert!(!cancelled.is_error);
    assert_eq!(run(&wake_ups, json!({ "action": "list" })).body["pending"], json!([]));
    let again = run(&wake_ups, json!({ "action": "cancel", "id": wid }));
    assert!(again.is_error && again.body["code"] == "not_found");
}

/// ts: the chip names when the wake-up fires the way the person reads a clock
#[test]
fn the_chip_names_when_the_wake_up_fires_the_way_the_person_reads_a_clock() {
    let now = utc_ms(datetime!(2026-10-28 14:00:00 UTC));
    assert_eq!(bot_wake_up_when(utc_ms(datetime!(2026-10-28 15:10:00 UTC)), now, "UTC"), "at 3:10 PM");
    assert_eq!(bot_wake_up_when(utc_ms(datetime!(2026-10-29 09:00:00 UTC)), now, "UTC"), "tomorrow at 9:00 AM");
    assert_eq!(bot_wake_up_when(utc_ms(datetime!(2026-10-31 09:00:00 UTC)), now, "UTC"), "on Oct 31 at 9:00 AM");
}

/// Rust-only: the model reads the same declaration, refusals and chip kind as from the TS app.
#[test]
fn the_tool_declaration_refusals_and_chip_kind_match_the_ts_app() {
    let golden: Value = serde_json::from_str(include_str!("../fixtures/bot-tools.json")).unwrap();
    assert_eq!(serde_json::to_value(wake_up_tool_declaration()).unwrap(), golden["wake_up"]);
    assert_eq!(BOT_WAKE_UP_ENTRY_KIND, "aiden.wake-up");
    let (wake_ups, switches, _) = make_harness(utc_ms(datetime!(2026-10-28 14:00:00 UTC)), None);
    let message = |params: Value| run(&wake_ups, params).body["message"].as_str().unwrap().to_owned();
    assert_eq!(message(json!({ "action": "cancel" })), "cancel needs the id of a pending wake-up.");
    assert_eq!(message(json!({ "action": "set", "in_minutes": "5" })), "in_minutes is a number and at is \"HH:MM\".");
    assert_eq!(message(json!({ "action": "nap" })), "Use set, list or cancel.");
    switches.lock().unwrap().insert("bot-chef".into(), false);
    assert_eq!(
        message(json!({ "action": "set", "in_minutes": 5, "note": "Check." })),
        "The person turned off wake-ups for this Bot."
    );
}
