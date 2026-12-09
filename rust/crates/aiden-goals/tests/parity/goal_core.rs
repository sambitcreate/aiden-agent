//! port-of: main/services/goal/goal-core.test.ts

use aiden_goals::{
    ASSISTANT_WORKSPACE_ID, CreateGoalInput, GOAL_WINDOW_WANTED_DETAIL, GoalCause, GoalChatInfo, GoalCheck, GoalNext,
    GoalRecordV1, GoalRef, GoalRoundActivity, GoalSettleInput, GoalSettleStep, GoalSource, GoalStatus, GoalVerdict,
    GoalVerdictKind, apply_goal_check, apply_goal_verdict, compare_and_set_goal, create_goal, goal_after_settle,
    goal_bar_view, goal_chat_refusal, goal_prompt_unanswered, goal_view, goal_wait_expired, goal_window_wanted,
    pause_goal, restore_goal, resume_goal,
};

const BOOT: &str = "boot-1";
const MINUTE: i64 = 60_000;
const BUSY: GoalRoundActivity = GoalRoundActivity { tool_calls: 3, new_text_chars: 80 };
const QUIET: GoalRoundActivity = GoalRoundActivity { tool_calls: 0, new_text_chars: 40 };

fn goal(check: Option<&str>) -> GoalRecordV1 {
    create_goal(CreateGoalInput {
        id: "goal-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        objective: "Make the tests pass".to_owned(),
        source: GoalSource::Slash,
        boot: BOOT.to_owned(),
        now: 0,
        check: check.map(|c| GoalCheck { command: c.to_owned() }),
    })
    .expect("goal")
}

fn verdict(kind: GoalVerdictKind, reason: &str) -> GoalVerdict {
    GoalVerdict { verdict: kind, reason: reason.to_owned() }
}

fn run(start: GoalRecordV1, steps: &[(Option<GoalVerdict>, GoalRoundActivity)]) -> (GoalRecordV1, Vec<GoalNext>) {
    let mut current = start;
    let mut nexts = Vec::new();
    for (idx, (answer, activity)) in steps.iter().enumerate() {
        let step = apply_goal_verdict(&current, answer.as_ref(), *activity, (idx as i64 + 1) * MINUTE);
        current = step.goal;
        nexts.push(step.next);
    }
    (current, nexts)
}

/// ts: a new goal starts active at round 1 of 50; a command goal gets 5 checks
#[test]
fn new_goal_defaults_and_command_goal_5_checks() {
    let reviewed = goal(None);
    assert_eq!(reviewed.status, GoalStatus::Active);
    assert_eq!(reviewed.rounds, 1);
    assert_eq!(reviewed.max_rounds, 50);

    let command = goal(Some("npm test"));
    assert_eq!(command.max_rounds, 5);
    assert_eq!(command.check, Some(GoalCheck { command: "npm test".to_owned() }));

    assert_eq!(
        create_goal(CreateGoalInput {
            id: "g".to_owned(),
            chat_id: "c".to_owned(),
            objective: "x".repeat(2_001),
            source: GoalSource::Menu,
            boot: BOOT.to_owned(),
            now: 0,
            check: None,
        }),
        Err("A goal can be up to 2,000 characters.".to_owned())
    );
}

/// ts: verdict scenarios
#[test]
fn verdict_scenarios() {
    let cases: Vec<(
        &str,
        Vec<(Option<GoalVerdict>, GoalRoundActivity)>,
        GoalStatus,
        Option<GoalCause>,
        u32,
        Vec<GoalNext>,
    )> = vec![
        (
            "done settles Done",
            vec![(Some(verdict(GoalVerdictKind::Done, "reason for done")), BUSY)],
            GoalStatus::Done,
            Some(GoalCause::Done),
            1,
            vec![GoalNext::Settled],
        ),
        (
            "blocked needs the person",
            vec![(Some(verdict(GoalVerdictKind::Blocked, "reason for blocked")), BUSY)],
            GoalStatus::NeedsYou,
            Some(GoalCause::Blocked),
            1,
            vec![GoalNext::Settled],
        ),
        (
            "paused when the person asked",
            vec![(Some(verdict(GoalVerdictKind::Paused, "reason for paused")), BUSY)],
            GoalStatus::Paused,
            Some(GoalCause::Asked),
            1,
            vec![GoalNext::Settled],
        ),
        (
            "continue with progress starts the next round",
            vec![
                (Some(verdict(GoalVerdictKind::Continue, "tests still fail")), BUSY),
                (Some(verdict(GoalVerdictKind::Continue, "one test left")), BUSY),
            ],
            GoalStatus::Active,
            None,
            3,
            vec![GoalNext::Round, GoalNext::Round],
        ),
        (
            "the same reason three times pauses as stalled",
            vec![
                (Some(verdict(GoalVerdictKind::Continue, "Tests still fail.")), BUSY),
                (Some(verdict(GoalVerdictKind::Continue, "tests still fail")), BUSY),
                (Some(verdict(GoalVerdictKind::Continue, "Tests  still fail")), BUSY),
                (Some(verdict(GoalVerdictKind::Continue, "tests still fail!")), BUSY),
            ],
            GoalStatus::Paused,
            Some(GoalCause::Stalled),
            4,
            vec![GoalNext::Round, GoalNext::Round, GoalNext::Round, GoalNext::Settled],
        ),
        (
            "three rounds with no tool calls and little text pause",
            vec![
                (Some(verdict(GoalVerdictKind::Continue, "a")), QUIET),
                (Some(verdict(GoalVerdictKind::Continue, "b")), QUIET),
                (Some(verdict(GoalVerdictKind::Continue, "c")), QUIET),
            ],
            GoalStatus::Paused,
            Some(GoalCause::Stalled),
            3,
            vec![GoalNext::Round, GoalNext::Round, GoalNext::Settled],
        ),
        (
            "substantial new text without tool calls is progress",
            (1..=4)
                .map(|n| {
                    (
                        Some(verdict(GoalVerdictKind::Continue, &format!("section {n} still missing"))),
                        GoalRoundActivity { tool_calls: 0, new_text_chars: 2_400 },
                    )
                })
                .collect(),
            GoalStatus::Active,
            None,
            5,
            vec![GoalNext::Round, GoalNext::Round, GoalNext::Round, GoalNext::Round],
        ),
        (
            "progress between stalls resets the count",
            vec![
                (Some(verdict(GoalVerdictKind::Continue, "a")), QUIET),
                (Some(verdict(GoalVerdictKind::Continue, "b")), QUIET),
                (Some(verdict(GoalVerdictKind::Continue, "c")), BUSY),
                (Some(verdict(GoalVerdictKind::Continue, "d")), QUIET),
                (Some(verdict(GoalVerdictKind::Continue, "e")), QUIET),
            ],
            GoalStatus::Active,
            None,
            6,
            vec![GoalNext::Round, GoalNext::Round, GoalNext::Round, GoalNext::Round, GoalNext::Round],
        ),
        (
            "one unusable answer retries, two pause",
            vec![(None, BUSY), (None, BUSY)],
            GoalStatus::Paused,
            Some(GoalCause::Reviewer),
            1,
            vec![GoalNext::RetryReview, GoalNext::Settled],
        ),
        (
            "a usable answer clears the unusable count",
            vec![(None, BUSY), (Some(verdict(GoalVerdictKind::Continue, "x")), BUSY), (None, BUSY)],
            GoalStatus::Active,
            None,
            2,
            vec![GoalNext::RetryReview, GoalNext::Round, GoalNext::RetryReview],
        ),
        (
            "wait stays active without a new round",
            vec![(Some(verdict(GoalVerdictKind::Wait, "build still running")), BUSY)],
            GoalStatus::Active,
            None,
            1,
            vec![GoalNext::Wait],
        ),
    ];

    for (name, steps, status, cause, rounds, nexts) in cases {
        let (res, got_nexts) = run(goal(None), &steps);
        assert_eq!(res.status, status, "{name}");
        assert_eq!(res.cause, cause, "{name}");
        assert_eq!(res.rounds, rounds, "{name}");
        assert_eq!(got_nexts, nexts, "{name}");
    }
}

/// ts: the reviewer's reason is shown, and a pause names its cause
#[test]
fn reviewer_reason_shown_and_pause_names_cause() {
    assert_eq!(
        run(goal(None), &[(Some(verdict(GoalVerdictKind::Continue, "two tests fail")), BUSY)]).0.reason.as_deref(),
        Some("two tests fail")
    );
    assert_eq!(
        run(goal(None), &[(Some(verdict(GoalVerdictKind::Blocked, "needs an API key")), BUSY)]).0.reason.as_deref(),
        Some("needs an API key")
    );
    let (stalled, _) = run(
        goal(None),
        &[
            (Some(verdict(GoalVerdictKind::Continue, "a")), QUIET),
            (Some(verdict(GoalVerdictKind::Continue, "b")), QUIET),
            (Some(verdict(GoalVerdictKind::Continue, "c")), QUIET),
        ],
    );
    assert_eq!(stalled.reason.as_deref(), Some("Not making progress"));
}

/// ts: round 50 pauses at the limit; Keep going starts again at round 1 of 50 with no stalls
#[test]
fn round_50_pauses_and_keep_going_resets_to_round_1() {
    let mut steps: Vec<(Option<GoalVerdict>, GoalRoundActivity)> =
        (0..50).map(|i| (Some(verdict(GoalVerdictKind::Continue, &format!("step {i}"))), BUSY)).collect();
    steps[48] = (Some(verdict(GoalVerdictKind::Continue, "step 48")), QUIET);
    let (current, nexts) = run(goal(None), &steps);
    assert_eq!(nexts.iter().filter(|n| **n == GoalNext::Round).count(), 49);
    assert_eq!(current.status, GoalStatus::Paused);
    assert_eq!(current.cause, Some(GoalCause::RoundLimit));
    assert_eq!(current.reason.as_deref(), Some("Reached the limit of 50 rounds"));
    assert_eq!(current.rounds, 50);

    let resumed = resume_goal(&current, 100 * MINUTE, "boot-2");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.rounds, 1);
    assert_eq!(resumed.max_rounds, 50);
    assert_eq!(resumed.stalls, 0);
    assert_eq!(resumed.boot, "boot-2");
    assert_eq!(resumed.reason, None);
    assert_eq!(resumed.revision, current.revision + 1);
    assert_eq!(run(resumed, &[(Some(verdict(GoalVerdictKind::Continue, "step 49")), BUSY)]).0.stalls, 0);
}

/// ts: a done verdict on the last round still wins over the limit
#[test]
fn done_verdict_on_last_round_wins_over_limit() {
    let mut current = goal(None);
    for idx in 0..49 {
        current =
            apply_goal_verdict(&current, Some(&verdict(GoalVerdictKind::Continue, &format!("s{idx}"))), BUSY, idx).goal;
    }
    assert_eq!(current.rounds, 50);
    assert_eq!(
        apply_goal_verdict(&current, Some(&verdict(GoalVerdictKind::Done, "all green")), BUSY, 99).goal.status,
        GoalStatus::Done
    );
}

/// ts: pre-checks before a review
#[test]
fn pre_checks_before_review() {
    let active = goal(None);
    let base = GoalSettleInput { now: 1, boot: BOOT, stopped: false, last_run_failed: false, helper_running: false };
    assert_eq!(goal_after_settle(&active, base.clone()), GoalSettleStep::Review);

    let step = goal_after_settle(&active, GoalSettleInput { boot: "boot-2", ..base.clone() });
    assert!(matches!(step, GoalSettleStep::Paused { goal } if goal.cause == Some(GoalCause::Restart)));

    let step = goal_after_settle(&active, GoalSettleInput { stopped: true, ..base.clone() });
    assert!(matches!(step, GoalSettleStep::Paused { goal } if goal.cause == Some(GoalCause::Stopped)));

    let step = goal_after_settle(&active, GoalSettleInput { last_run_failed: true, ..base.clone() });
    assert!(matches!(step, GoalSettleStep::Paused { goal } if goal.cause == Some(GoalCause::Failed)));

    assert_eq!(
        goal_after_settle(&goal(Some("make")), base.clone()),
        GoalSettleStep::Check { command: "make".to_owned() }
    );

    let (done, _) = run(active, &[(Some(verdict(GoalVerdictKind::Done, "done")), BUSY)]);
    assert_eq!(goal_after_settle(&done, base), GoalSettleStep::Idle);
}

/// ts: a running helper skips reviews for up to 30 minutes, then pauses
#[test]
fn running_helper_skips_reviews_up_to_30_minutes_then_pauses() {
    let first = goal_after_settle(
        &goal(None),
        GoalSettleInput { now: 0, boot: BOOT, stopped: false, last_run_failed: false, helper_running: true },
    );
    let GoalSettleStep::Skip { goal: waiting } = first else { panic!("expected skip") };
    assert_eq!(waiting.waiting_since, Some(0));
    assert!(matches!(
        goal_after_settle(
            &waiting,
            GoalSettleInput {
                now: 29 * MINUTE,
                boot: BOOT,
                stopped: false,
                last_run_failed: false,
                helper_running: true,
            }
        ),
        GoalSettleStep::Skip { .. }
    ));
    let late = goal_after_settle(
        &waiting,
        GoalSettleInput { now: 30 * MINUTE, boot: BOOT, stopped: false, last_run_failed: false, helper_running: true },
    );
    assert!(matches!(late, GoalSettleStep::Paused { goal } if goal.cause == Some(GoalCause::WaitLimit)));
    assert_eq!(goal_wait_expired(&waiting, 10 * MINUTE), None);
    assert_eq!(goal_wait_expired(&waiting, 31 * MINUTE).and_then(|g| g.cause), Some(GoalCause::WaitLimit));
    let reviewed =
        apply_goal_verdict(&waiting, Some(&verdict(GoalVerdictKind::Continue, "next")), BUSY, 5 * MINUTE).goal;
    assert_eq!(reviewed.waiting_since, None);
}

/// ts: wait verdicts keep their first start, and pause after 30 minutes
#[test]
fn wait_verdicts_keep_first_start_and_pause_after_30_min() {
    let first = apply_goal_verdict(&goal(None), Some(&verdict(GoalVerdictKind::Wait, "waiting")), BUSY, 0).goal;
    let second = apply_goal_verdict(&first, Some(&verdict(GoalVerdictKind::Wait, "waiting")), BUSY, 20 * MINUTE).goal;
    assert_eq!(second.waiting_since, Some(0));
    let third = apply_goal_verdict(&second, Some(&verdict(GoalVerdictKind::Wait, "waiting")), BUSY, 30 * MINUTE);
    assert_eq!(third.goal.cause, Some(GoalCause::WaitLimit));
    assert_eq!(third.next, GoalNext::Settled);
}

/// ts: a command goal is done on exit 0 and pauses after 5 checks; Keep going grants 5 more
#[test]
fn command_goal_done_on_exit_0_pauses_after_5_checks() {
    let mut current = goal(Some("npm test"));
    let mut nexts = Vec::new();
    for idx in 0..5 {
        let step = apply_goal_check(&current, false, "exit 1", idx);
        current = step.goal;
        nexts.push(step.next);
    }
    assert_eq!(nexts, vec![GoalNext::Round, GoalNext::Round, GoalNext::Round, GoalNext::Round, GoalNext::Settled]);
    assert_eq!(current.reason.as_deref(), Some("Check still failing after 5 checks"));
    current = resume_goal(&current, 10, BOOT);
    assert_eq!(current.rounds, 1);
    assert_eq!(current.max_rounds, 5);
    let passed = apply_goal_check(&current, true, "exit 0", 11);
    assert_eq!(passed.goal.status, GoalStatus::Done);
    assert_eq!(passed.goal.reason.as_deref(), Some("exit 0"));
}

/// ts: compare-and-set refuses a stale write, so the person's pause wins
#[test]
fn compare_and_set_refuses_stale_write() {
    let active = goal(None);
    let read = GoalRef { id: active.id.clone(), revision: active.revision };
    let paused = pause_goal(&active, 5, GoalCause::Person, None);
    assert_eq!(paused.status, GoalStatus::Paused);
    assert_eq!(paused.reason.as_deref(), Some("Paused"));
    assert_eq!(
        compare_and_set_goal(Some(&paused), &read, |c| {
            apply_goal_verdict(c, Some(&verdict(GoalVerdictKind::Continue, "x")), BUSY, 6).goal
        }),
        None
    );
    assert_eq!(compare_and_set_goal(None, &read, Clone::clone), None);
    let mut replaced = goal(None);
    replaced.id = "goal-2".to_owned();
    assert_eq!(compare_and_set_goal(Some(&replaced), &read, Clone::clone), None);
    let fresh = compare_and_set_goal(Some(&active), &read, |c| {
        apply_goal_verdict(c, Some(&verdict(GoalVerdictKind::Done, "ok")), BUSY, 6).goal
    })
    .expect("fresh");
    assert_eq!(fresh.revision, active.revision + 1);
}

/// ts: pausing or resuming in the wrong state changes nothing
#[test]
fn pausing_or_resuming_wrong_state_changes_nothing() {
    let active = goal(None);
    assert_eq!(resume_goal(&active, 1, BOOT), active);
    let (done, _) = run(active, &[(Some(verdict(GoalVerdictKind::Done, "ok")), BUSY)]);
    assert_eq!(pause_goal(&done, 2, GoalCause::Person, None), done);
    assert_eq!(apply_goal_verdict(&done, Some(&verdict(GoalVerdictKind::Continue, "x")), BUSY, 3).goal, done);
}

/// ts: a goal left active by another process comes back paused
#[test]
fn goal_left_active_by_another_process_comes_back_paused() {
    let active = goal(None);
    assert_eq!(restore_goal(&active, 1, BOOT), active);
    let restored = restore_goal(&active, 1, "boot-2");
    assert_eq!(restored.status, GoalStatus::Paused);
    assert_eq!(restored.reason.as_deref(), Some("Aiden restarted"));
    let paused = pause_goal(&active, 1, GoalCause::Person, None);
    assert_eq!(restore_goal(&paused, 2, "boot-2"), paused);
}

/// ts: Continue here is offered only while the stop came from a round that wanted the window
#[test]
fn continue_here_offered_only_when_stop_from_window_wanted_round() {
    let wanted = goal_window_wanted(&goal(None), true, MINUTE);
    let detail = |record: &GoalRecordV1| goal_bar_view(&goal_view(record)).detail;

    let blocked = apply_goal_verdict(
        &wanted,
        Some(&verdict(GoalVerdictKind::Blocked, "I need the browser to sign in")),
        BUSY,
        2 * MINUTE,
    )
    .goal;
    assert_eq!(detail(&blocked), GOAL_WINDOW_WANTED_DETAIL);

    let (stalled, _) = run(
        wanted.clone(),
        &[
            (Some(verdict(GoalVerdictKind::Continue, "same")), QUIET),
            (Some(verdict(GoalVerdictKind::Continue, "same")), QUIET),
            (Some(verdict(GoalVerdictKind::Continue, "same")), QUIET),
        ],
    );
    assert_eq!(stalled.cause, Some(GoalCause::Stalled));
    assert_eq!(stalled.window_wanted, None);

    let stopped_stop = match goal_after_settle(
        &wanted,
        GoalSettleInput { now: 2 * MINUTE, boot: BOOT, stopped: true, last_run_failed: false, helper_running: false },
    ) {
        GoalSettleStep::Paused { goal } => goal,
        _ => panic!("paused"),
    };
    let stopped_fail = match goal_after_settle(
        &wanted,
        GoalSettleInput { now: 2 * MINUTE, boot: BOOT, stopped: false, last_run_failed: true, helper_running: false },
    ) {
        GoalSettleStep::Paused { goal } => goal,
        _ => panic!("paused"),
    };

    for (label, stopped) in [
        ("your Pause", pause_goal(&wanted, 2 * MINUTE, GoalCause::Person, None)),
        ("Stop", stopped_stop),
        ("a failed answer", stopped_fail),
        ("an unanswered approval", goal_prompt_unanswered(&wanted, 2 * MINUTE)),
        ("the spending limit", pause_goal(&wanted, 2 * MINUTE, GoalCause::Spending, None)),
    ] {
        assert_ne!(stopped.status, GoalStatus::Active, "{label}");
        assert_ne!(detail(&stopped), GOAL_WINDOW_WANTED_DETAIL, "{label}");
        assert_eq!(stopped.window_wanted, None, "{label}");
    }

    let resumed = resume_goal(&blocked, 3 * MINUTE, BOOT);
    assert_eq!(resumed.window_wanted, None);
    let later = apply_goal_verdict(
        &resumed,
        Some(&verdict(GoalVerdictKind::Blocked, "The API key is missing")),
        BUSY,
        4 * MINUTE,
    )
    .goal;
    assert_eq!(detail(&later), "The API key is missing");
}

/// ts: which chats can have a goal
#[test]
fn which_chats_can_have_a_goal() {
    let chat = GoalChatInfo {
        workspace_id: Some("ws-1".to_owned()),
        provider_id: Some("anthropic".to_owned()),
        model: Some("claude".to_owned()),
        ..GoalChatInfo::default()
    };
    assert_eq!(goal_chat_refusal(Some(&chat)), None);
    assert_eq!(goal_chat_refusal(Some(&GoalChatInfo { workspace_id: None, ..chat.clone() })), None);
    assert!(goal_chat_refusal(None).unwrap_or("").contains("no longer exists"));
    assert!(
        goal_chat_refusal(Some(&GoalChatInfo { bot_id: Some("bot-1".to_owned()), ..chat.clone() }))
            .unwrap_or("")
            .contains("Bots")
    );
    assert!(
        goal_chat_refusal(Some(&GoalChatInfo {
            workspace_id: Some(ASSISTANT_WORKSPACE_ID.to_owned()),
            ..chat.clone()
        }))
        .unwrap_or("")
        .contains("Assistant")
    );
    assert!(
        goal_chat_refusal(Some(&GoalChatInfo { model: None, ..chat.clone() })).unwrap_or("").contains("Choose a model")
    );
    assert!(
        goal_chat_refusal(Some(&GoalChatInfo { owner: Some("schedule".to_owned()), ..chat.clone() }))
            .unwrap_or("")
            .contains("runs its own way")
    );
    assert!(
        goal_chat_refusal(Some(&GoalChatInfo { ephemeral: Some(true), ..chat.clone() }))
            .unwrap_or("")
            .contains("Save this Temporary chat or attach it")
    );
    assert_eq!(goal_chat_refusal(Some(&GoalChatInfo { workspace_id: None, ephemeral: None, ..chat })), None);
}
