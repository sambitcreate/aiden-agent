//! port-of: renderer/shared/goal.test.ts

use aiden_goals::{
    GOAL_CHECK_MAX_ROUNDS, GOAL_MAX_ROUNDS, GoalCause, GoalCheck, GoalCommand, GoalRecordV1, GoalSource, GoalStatus,
    goal_round_bucket, goal_round_label, goal_view, parse_goal_command, parse_goal_records, parse_goal_view,
    validate_goal_check,
};
use serde_json::{Value, json};

fn saved() -> GoalRecordV1 {
    GoalRecordV1 {
        version: 1,
        id: "goal-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        objective: "Ship it".to_owned(),
        status: GoalStatus::Active,
        rounds: 3,
        max_rounds: 50,
        stalls: 1,
        reason: None,
        cause: None,
        source: GoalSource::Slash,
        set_at: 10,
        updated_at: 20,
        revision: 4,
        boot: "boot-a".to_owned(),
        check: None,
        last_continue_reason: Some("Write the docs".to_owned()),
        unusable_reviews: 1,
        waiting_since: Some(15),
        window_wanted: None,
    }
}

/// ts: /goal commands
#[test]
fn slash_goal_commands() {
    assert_eq!(parse_goal_command("/goal"), Some(GoalCommand::Show));
    assert_eq!(parse_goal_command("  /goal   "), Some(GoalCommand::Show));
    assert_eq!(parse_goal_command("/goal pause"), Some(GoalCommand::Pause));
    assert_eq!(parse_goal_command("/goal Resume"), Some(GoalCommand::Resume));
    assert_eq!(parse_goal_command("/goal clear"), Some(GoalCommand::Clear));
    assert_eq!(
        parse_goal_command("/goal  make CI green\nand ship it "),
        Some(GoalCommand::Set { objective: "make CI green\nand ship it".to_owned() })
    );
    assert_eq!(
        parse_goal_command("/goal pause the music in the demo"),
        Some(GoalCommand::Set { objective: "pause the music in the demo".to_owned() })
    );
    assert_eq!(parse_goal_command("/goals"), None);
    assert_eq!(parse_goal_command("please /goal x"), None);
    assert_eq!(
        parse_goal_command(&format!("/goal {}", "é".repeat(2_000))),
        Some(GoalCommand::Set { objective: "é".repeat(2_000) })
    );
    assert_eq!(
        parse_goal_command(&format!("/goal {}", "é".repeat(2_001))),
        Some(GoalCommand::Invalid { message: "A goal can be up to 2,000 characters.".to_owned() })
    );
}

/// ts: check commands are one line within the limit
#[test]
fn check_commands_one_line_within_limit() {
    assert_eq!(validate_goal_check("  npm test "), Some(GoalCheck { command: "npm test".to_owned() }));
    assert_eq!(validate_goal_check("npm test\nrm -rf /"), None);
    assert_eq!(validate_goal_check(" "), None);
    assert_eq!(validate_goal_check(&"x".repeat(1_001)), None);
}

/// ts: round labels
#[test]
fn round_labels() {
    assert_eq!(goal_round_label(3, 50, false), "round 3 of 50");
    assert_eq!(goal_round_label(1, 5, true), "check 1 of 5");
}

/// ts: saved goals survive a JSON round trip, and malformed ones are dropped
#[test]
fn saved_goals_survive_json_round_trip_and_malformed_dropped() {
    let s = saved();
    let v = serde_json::to_value(&s).expect("val");
    let mut bad_id = v.clone();
    bad_id["id"] = json!(7);
    let mut bad_ver = v.clone();
    bad_ver["version"] = json!(2);
    let mut bad_status = v.clone();
    bad_status["status"] = json!("running");
    let restored = parse_goal_records(&json!([v, bad_id, bad_ver, bad_status, Value::Null]));
    assert_eq!(restored, vec![s.clone()]);
    assert_eq!(parse_goal_records(&json!({ "goals": [s] })), vec![]);
}

/// ts: the renderer's view of a goal leaves out the loop's bookkeeping
#[test]
fn renderer_view_omits_bookkeeping() {
    let s = saved();
    let view = goal_view(&s);
    let view_val = serde_json::to_value(&view).expect("val");
    let obj = view_val.as_object().expect("obj");
    assert!(!obj.contains_key("boot"));
    assert!(!obj.contains_key("lastContinueReason"));
    assert!(!obj.contains_key("waitingSince"));
    assert_eq!(parse_goal_view(&view_val), Some(view));
    let mut bad_rounds = view_val.clone();
    bad_rounds["rounds"] = json!(-1);
    assert_eq!(parse_goal_view(&bad_rounds), None);
    assert_eq!(parse_goal_view(&Value::Null), None);
}

/// ts: settled rounds are bucketed up to the 50-round limit
#[test]
fn settled_rounds_bucketed_up_to_50() {
    let buckets: Vec<&str> = [1, 2, 5, 6, 10, 11, 20, 21, 49, 50].into_iter().map(goal_round_bucket).collect();
    assert_eq!(buckets, vec!["1", "2-5", "2-5", "6-10", "6-10", "11-20", "11-20", "21-49", "21-49", "50"]);
}

/// ts: a saved goal is held to the limits a new one gets, and a chat keeps one goal
#[test]
fn saved_goal_clamped_to_limits_and_one_per_chat() {
    let base = serde_json::to_value(saved()).expect("val");
    let read = |patch: Value| -> Option<GoalRecordV1> {
        let mut entry = base.clone();
        for (k, v) in patch.as_object().expect("obj") {
            entry[k] = v.clone();
        }
        parse_goal_records(&json!([entry])).into_iter().next()
    };
    assert_eq!(read(json!({ "maxRounds": 1_000_000_000 })).expect("some").max_rounds, GOAL_MAX_ROUNDS);
    assert_eq!(read(json!({ "maxRounds": 0 })).expect("some").max_rounds, 1);
    assert_eq!(
        read(json!({ "maxRounds": 40, "check": { "command": "npm test" } })).expect("some").max_rounds,
        GOAL_CHECK_MAX_ROUNDS
    );
    assert_eq!(read(json!({ "cause": "stalled", "status": "paused" })).expect("some").cause, Some(GoalCause::Stalled));
    assert_eq!(read(json!({ "cause": "gremlins", "status": "paused" })), None);
    assert_eq!(read(json!({ "check": { "command": "npm test\nrm -rf ~" } })), None);
    assert_eq!(
        read(json!({ "check": { "command": "  npm test  " } })).expect("some").check.expect("check").command,
        "npm test"
    );

    let mut older = base.clone();
    older["id"] = json!("goal-old");
    older["updatedAt"] = json!(5);
    let mut newer = base.clone();
    newer["id"] = json!("goal-new");
    newer["updatedAt"] = json!(30);
    let mut other = base.clone();
    other["id"] = json!("goal-other");
    other["chatId"] = json!("chat-2");
    let restored = parse_goal_records(&json!([newer, older, other]));
    let pairs: Vec<(String, String)> = restored.into_iter().map(|g| (g.chat_id, g.id)).collect();
    assert_eq!(
        pairs,
        vec![("chat-1".to_owned(), "goal-new".to_owned()), ("chat-2".to_owned(), "goal-other".to_owned()),]
    );
}
