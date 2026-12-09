//! port-of: main/services/goal/goal-verdict.test.ts

use aiden_goals::{GoalVerdict, GoalVerdictKind, GoalVerdictOptions, parse_goal_verdict};
use serde_json::json;

const OPEN: GoalVerdictOptions = GoalVerdictOptions { allow_wait: false };

/// ts: a fenced JSON verdict parses, with prose around it
#[test]
fn fenced_json_verdict_parses_with_prose() {
    assert_eq!(
        parse_goal_verdict(
            "Looking at the output:\n```json\n{\"verdict\": \"continue\", \"reason\": \"Two tests still fail.\"}\n```\nThat is all.",
            OPEN
        ),
        Some(GoalVerdict { verdict: GoalVerdictKind::Continue, reason: "Two tests still fail.".to_owned() })
    );
    assert_eq!(
        parse_goal_verdict("```\n{\"verdict\":\"DONE\",\"reason\":\"all 41 tests pass\"}\n```", OPEN),
        Some(GoalVerdict { verdict: GoalVerdictKind::Done, reason: "all 41 tests pass".to_owned() })
    );
}

/// ts: a bare JSON object parses and its reason is tidied
#[test]
fn bare_json_parses_and_reason_tidied() {
    assert_eq!(
        parse_goal_verdict("{\"verdict\": \"blocked\", \"reason\": \"  needs\\n the   API key \"}", OPEN),
        Some(GoalVerdict { verdict: GoalVerdictKind::Blocked, reason: "needs the API key".to_owned() })
    );
    let long = parse_goal_verdict(&json!({ "verdict": "continue", "reason": "x".repeat(500) }).to_string(), OPEN)
        .expect("verdict");
    assert_eq!(long.reason.chars().count(), 300);
}

/// ts: anything else is no verdict
#[test]
fn anything_else_is_no_verdict() {
    for answer in [
        "The goal is done.",
        r#"{"verdict": "finished", "reason": "ok"}"#,
        r#"{"verdict": "done"}"#,
        r#"{"verdict": "done", "reason": "   "}"#,
        r#"["done", "ok"]"#,
        "```json\n{not json}\n```",
        "",
    ] {
        assert_eq!(parse_goal_verdict(answer, OPEN), None, "{answer}");
    }
}

/// ts: wait is refused with nothing running in the background
#[test]
fn wait_refused_without_background_jobs() {
    let answer = r#"{"verdict": "wait", "reason": "the build is still running"}"#;
    assert_eq!(parse_goal_verdict(answer, GoalVerdictOptions { allow_wait: false }), None);
    assert_eq!(
        parse_goal_verdict(answer, GoalVerdictOptions { allow_wait: true }),
        Some(GoalVerdict { verdict: GoalVerdictKind::Wait, reason: "the build is still running".to_owned() })
    );
}
