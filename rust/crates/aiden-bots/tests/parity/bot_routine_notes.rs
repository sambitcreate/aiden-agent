//! port-of: main/services/bot-routine-notes.test.ts

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_bots::issues::store::bot_session_directory;
use aiden_bots::routine_notes::{
    BOT_ROUTINE_NOTES_FILE, BOT_ROUTINE_NOTES_MAX_KEYS, BOT_ROUTINE_NOTES_MAX_VALUE_CHARS, BotRoutineNotesStore,
    BotRoutineNotesWriteResult, ROUTINE_NOTES_TOOL_NAME, RoutineCallEntry, bot_ingress_allows_tool,
    routine_task_id_of_call,
};
use aiden_bots::scheduled_routines::{bot_routine_message, bot_routine_prompt_of};
use serde_json::json;
use tempfile::tempdir;

fn make_store() -> (tempfile::TempDir, BotRoutineNotesStore) {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clock = Arc::new(AtomicI64::new(1_000));
    let store = BotRoutineNotesStore::new(
        Arc::new(move || root.clone()),
        Arc::new(move || clock.fetch_add(1, Ordering::SeqCst) + 1),
    );
    (dir, store)
}

/// ts: routine notes are offered only to runs made entirely of routine inputs
#[test]
fn routine_notes_are_offered_only_to_runs_made_entirely_of_routine_inputs() {
    let cases: &[(&[Option<&str>], bool)] = &[
        (&[Some("routine:task-1:1700000000000")], true),
        (&[Some("routine:task-1:1700000000000"), Some("routine:task-2:manual-x")], true),
        (&[Some("desktop:abc")], false),
        (&[Some("tg:bot:1:0:5")], false),
        (&[Some("intro:bot")], false),
        (&[Some("routine:task-1:1700000000000"), Some("remote:device:key")], false),
        (&[None], false),
        (&[], false),
    ];
    for &(ids, allowed) in cases {
        assert_eq!(bot_ingress_allows_tool(ROUTINE_NOTES_TOOL_NAME, ids), allowed);
    }
    assert!(!bot_ingress_allows_tool("routines", &[Some("routine:task-1:1")]));
    assert!(bot_ingress_allows_tool("routines", &[Some("desktop:abc")]));
}

/// ts: notes round-trip through the file and render only for their own routine
#[test]
fn notes_round_trip_through_the_file_and_render_only_for_their_own_routine() {
    let (_dir, notes) = make_store();
    assert_eq!(notes.render("bot-a", "task-1").unwrap(), "");
    assert!(matches!(
        notes.set("bot-a", "task-1", "last headline", "Rates held at 5%").unwrap(),
        BotRoutineNotesWriteResult::Ok { .. }
    ));
    assert!(matches!(
        notes.set("bot-a", "task-1", "week", "Oct 6\nsecond line").unwrap(),
        BotRoutineNotesWriteResult::Ok { .. }
    ));
    assert!(matches!(
        notes.set("bot-a", "task-2", "other", "Not for task 1").unwrap(),
        BotRoutineNotesWriteResult::Ok { .. }
    ));

    assert_eq!(
        notes.render("bot-a", "task-1").unwrap(),
        "Notes you kept from earlier runs of this routine:\n- last headline: Rates held at 5%\n- week: Oct 6 second line"
    );
    assert_eq!(notes.render("bot-b", "task-1").unwrap(), "");
    assert!(matches!(notes.delete("bot-a", "task-1", "week").unwrap(), BotRoutineNotesWriteResult::Ok { .. }));
    assert_eq!(notes.read("bot-a", "task-1").unwrap().keys().cloned().collect::<Vec<_>>(), vec!["last headline"]);
    notes.clear("bot-a", "task-1").unwrap();
    assert_eq!(notes.render("bot-a", "task-1").unwrap(), "");
    assert_eq!(notes.read("bot-a", "task-2").unwrap().keys().cloned().collect::<Vec<_>>(), vec!["other"]);
}

/// ts: a write over a cap returns notes_full and changes nothing
#[test]
fn a_write_over_a_cap_returns_notes_full_and_changes_nothing() {
    let (_dir, notes) = make_store();
    for i in 0..BOT_ROUTINE_NOTES_MAX_KEYS {
        assert!(matches!(
            notes.set("bot-a", "task-1", &format!("key {i}"), "v").unwrap(),
            BotRoutineNotesWriteResult::Ok { .. }
        ));
    }
    let before = notes.read("bot-a", "task-1").unwrap();
    let seventeenth = notes.set("bot-a", "task-1", "one too many", "v").unwrap();
    assert!(matches!(seventeenth, BotRoutineNotesWriteResult::Err { ref code, .. } if code == "notes_full"));
    assert_eq!(notes.read("bot-a", "task-1").unwrap(), before);
    assert!(matches!(notes.set("bot-a", "task-1", "key 0", "updated").unwrap(), BotRoutineNotesWriteResult::Ok { .. }));

    let (_dir2, bytes) = make_store();
    for i in 0..3 {
        assert!(matches!(
            bytes.set("bot-a", "task-1", &format!("k{i}"), &"x".repeat(2_000)).unwrap(),
            BotRoutineNotesWriteResult::Ok { .. }
        ));
    }
    let snap = bytes.read("bot-a", "task-1").unwrap();
    let full = bytes.set("bot-a", "task-1", "k3", &"x".repeat(2_000)).unwrap();
    assert!(matches!(full, BotRoutineNotesWriteResult::Err { ref code, .. } if code == "notes_full"));
    assert_eq!(bytes.read("bot-a", "task-1").unwrap(), snap);

    let inv = bytes.set("bot-a", "task-1", "", "x").unwrap();
    assert!(matches!(inv, BotRoutineNotesWriteResult::Err { ref code, .. } if code == "invalid"));
    let too_long = bytes.set("bot-a", "task-1", "fine", &"y".repeat(BOT_ROUTINE_NOTES_MAX_VALUE_CHARS + 1)).unwrap();
    assert!(matches!(too_long, BotRoutineNotesWriteResult::Err { ref code, .. } if code == "invalid"));
}

/// ts: the tool writes the calling run's routine and nothing outside a routine run
#[test]
fn the_tool_writes_the_calling_runs_routine_and_nothing_outside_a_routine_run() {
    let (_dir, notes) = make_store();
    let saved = notes
        .execute_tool("bot-a", Some("task-7"), &json!({ "action": "set", "key": "seen", "value": "Story 42" }))
        .unwrap();
    assert_eq!(saved, json!({ "ok": true, "notes": { "seen": "Story 42" } }));
    assert_eq!(
        notes.render("bot-a", "task-7").unwrap(),
        "Notes you kept from earlier runs of this routine:\n- seen: Story 42"
    );

    let outside = notes.execute_tool("bot-a", None, &json!({ "action": "set", "key": "seen", "value": "x" })).unwrap();
    assert_eq!(outside["ok"], false);
    assert_eq!(outside["code"], "unavailable");
    assert_eq!(notes.read("bot-a", "task-7").unwrap().get("seen").unwrap().value, "Story 42");

    let deleted = notes.execute_tool("bot-a", Some("task-7"), &json!({ "action": "delete", "key": "seen" })).unwrap();
    assert_eq!(deleted, json!({ "ok": true, "notes": {} }));
}

/// ts: a call is bound to the routine whose input its run serves, not the newest routine
#[test]
fn a_call_is_bound_to_the_routine_whose_input_its_run_serves_not_the_newest_routine() {
    let notice = |req: &str| RoutineCallEntry { kind: "aiden.bot-notice".into(), request_id: Some(req.into()) };
    let a = "routine:task-a:1700000000000";
    let b = "routine:task-b:1700000000000";
    let entries = vec![notice(b), RoutineCallEntry { kind: "pi.user".into(), request_id: None }, notice(a)];

    let m1 = HashMap::from([(a, "placed"), (b, "queued")]);
    assert_eq!(routine_task_id_of_call(&entries, &|id| m1.get(id).copied()).as_deref(), Some("task-a"));
    let m2 = HashMap::from([(a, "done"), (b, "placed")]);
    assert_eq!(routine_task_id_of_call(&entries, &|id| m2.get(id).copied()).as_deref(), Some("task-b"));
    let m3 = HashMap::from([(a, "done"), (b, "done")]);
    assert_eq!(routine_task_id_of_call(&entries, &|id| m3.get(id).copied()), None);
    assert_eq!(routine_task_id_of_call(&[], &|_| None), None);

    let current = "routine:task-now:1700000000000";
    let mut big = vec![notice(current)];
    let mut m4: HashMap<String, &'static str> = HashMap::new();
    m4.insert(current.into(), "placed");
    for i in 0..40 {
        let req = format!("routine:task-{i}:1700000000000");
        big.push(notice(&req));
        m4.insert(req, "done");
    }
    assert_eq!(routine_task_id_of_call(&big, &|id| m4.get(id).copied()).as_deref(), Some("task-now"));
}

/// ts: a routine's notes open its own input message, and deleting the routine clears them
#[test]
fn a_routines_notes_open_its_own_input_message_and_deleting_the_routine_clears_them() {
    let (_dir, notes) = make_store();
    notes.set("bot-a", "brief", "last story", "Rates held").unwrap();
    let brief_input = bot_routine_message("Brief me.", &notes.render("bot-a", "brief").unwrap(), "");
    let plan_input = bot_routine_message("Plan the day.", &notes.render("bot-a", "plan").unwrap(), "");

    assert!(
        brief_input
            .starts_with("Notes you kept from earlier runs of this routine:\n- last story: Rates held\n\nBrief me.")
    );
    assert_eq!(bot_routine_prompt_of(&brief_input), "Brief me.");
    assert!(!plan_input.contains("Notes you kept"));

    notes.clear("bot-a", "brief").unwrap();
    assert_eq!(notes.render("bot-a", "brief").unwrap(), "");
}

/// Rust-only: one malformed note costs only itself, and an unreadable file is never overwritten.
#[test]
fn malformed_notes_are_dropped_one_at_a_time_and_unreadable_ones_stop_the_write() {
    let (dir, notes) = make_store();
    notes.set("bot-a", "task-1", "zebra", "first").unwrap();
    notes.set("bot-a", "task-1", "apple", "second").unwrap();
    let file = bot_session_directory(dir.path(), "bot-a").unwrap().join(BOT_ROUTINE_NOTES_FILE);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        r#"{"task-1":{"zebra":{"value":"first","updatedAt":1001},"apple":{"value":"second","updatedAt":1002}}}"#
    );
    std::fs::write(
        &file,
        r#"{"task-1":{"good":{"value":"kept","updatedAt":1},"bad":{"value":7}},"task-2":[],"task-3":{"x":null}}"#,
    )
    .unwrap();
    assert_eq!(notes.read("bot-a", "task-1").unwrap().keys().cloned().collect::<Vec<_>>(), vec!["good"]);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert!(notes.set("bot-a", "task-1", "k", "v").is_err());
    assert!(notes.read("bot-a", "task-1").is_err());
}

/// Rust-only: the tool takes `set` with a value or `delete` without one, and nothing else.
#[test]
fn the_tool_refuses_mismatched_arguments() {
    let (_dir, notes) = make_store();
    for args in [
        json!({ "action": "set", "key": "k" }),
        json!({ "action": "delete", "key": "k", "value": "v" }),
        json!({ "action": "read", "key": "k" }),
    ] {
        assert_eq!(
            notes.execute_tool("bot-a", Some("task-1"), &args).unwrap(),
            json!({ "ok": false, "code": "invalid", "error": "Use set with key and value, or delete with key.", "notes": {} })
        );
    }
}
