//! The desktop runs the `aiden-goals` keep-going loop (`main/services/goal/goal-main.ts`):
//! behaviours the earlier desktop-only engine did not have, through the app as a person uses it.
//! Rust-only (the TS e2e suite reaches these through `goal-loop.test.ts`).

use std::fs;

use aiden_chat_orchestration::goal::GoalStatus;
use aiden_chats::NewChat;
use aiden_desktop::App;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_MODEL_ID, E2E_WORKSPACE_ID, LM_STUDIO_PROVIDER_ID, Options};
use aiden_json::Value;
use aiden_shell_core::route::Route;

pub(crate) const REVIEW_PROMPT: &str = "You are now checking whether the goal set in this chat is done";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn snap(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    for _ in 0..40 {
        app.pump();
    }
    app.h.settle();
    if let Some(snap) = app.h.snap() {
        let dir = std::path::PathBuf::from(dir);
        fs::create_dir_all(&dir).expect("snap dir");
        snap.write_png(&dir.join(format!("{name}.png"))).expect("write snap");
    }
}

fn open_chat_id(app: &AppHarness) -> String {
    app.state().open_chat_id().unwrap_or_default().to_owned()
}

fn request_texts(app: &AppHarness, needle: &str) -> Vec<String> {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .map(|r| aiden_json::to_string(&r.body))
        .filter(|body| body.contains(needle))
        .collect()
}

fn create_chat(app: &mut AppHarness) -> String {
    fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let receipt = app.paths().user_data.join("empty-workspace-chats-migration-v1.json");
    if !receipt.exists() {
        fs::write(&receipt, r#"{"version":1,"pending":null,"complete":true}"#).expect("write migration receipt");
    }
    let mut id = String::new();
    app.h.update(|s, _| {
        let chat = s
            .services
            .chats
            .create(NewChat {
                workspace_id: Some(E2E_WORKSPACE_ID.to_owned()),
                provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
                model: Some(E2E_MODEL_ID.to_owned()),
                ..NewChat::default()
            })
            .expect("create chat");
        id = chat.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        s.reload_chats();
        s.sync();
    });
    app.pump();
    id
}

/// A failed `/until` check starts the next round with the check's own output (TS
/// `applyGoalCheck` → `goalContinuationNote`), instead of stopping the goal.
#[test]
fn a_failed_until_check_starts_the_next_round_with_the_checks_output() {
    let mut app = launched();
    let chat_id = create_chat(&mut app);
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: chat_id.clone() }));
    app.pump();
    app.h.update(|s, _| {
        s.set_goal_check(&chat_id, "echo still-red; exit 3").expect("set /until goal");
    });
    app.wait_until("the round after the failed check asked the model", |a| {
        !request_texts(a, "Last check: `echo still-red; exit 3` failed (exit code 3).").is_empty()
    });
    let round = request_texts(&app, "Last check:").remove(0);
    assert!(round.contains("Keep going · check 2 of 5"), "the round names its check: {round}");
    assert!(round.contains("still-red"), "the round carries the check's output: {round}");
    let goal = app.state().goal_for(&chat_id).expect("goal");
    assert_eq!(goal.status, GoalStatus::Active, "a failed check keeps the goal going: {goal:?}");
    assert!(goal.rounds >= 2, "the failed check counted a round: {goal:?}");
    app.h.update(|s, _| s.clear_goal(&chat_id));
}

/// The reviewer reads the conversation it judges (`reviewGoal` isolated path: the chat's
/// messages, then the review prompt), with none of the chat's tools.
#[test]
fn the_reviewer_reads_the_conversation_with_no_tools() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, r#"{"verdict": "done", "reason": "The notes exist."}"#, None)
        .expect("script reviewer");
    app.send("/goal Write the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("reviewer called", |a| !request_texts(a, REVIEW_PROMPT).is_empty());
    let review = request_texts(&app, REVIEW_PROMPT).remove(0);
    assert!(review.contains(E2E_ASSISTANT_RESPONSE), "the reviewer sees the round's answer: {review}");
    assert!(!review.contains("\"tools\":[{"), "the reviewer gets no tools: {review}");
    let chat_id = open_chat_id(&app);
    app.wait_until("goal done", |a| a.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::Done));
    assert_eq!(notices(&app), [], "the focused window shows the chat already");
}

fn notices(app: &AppHarness) -> Vec<(String, String)> {
    app.state().goals.engine.notifications().into_iter().map(|notice| (notice.title, notice.body)).collect()
}

/// A goal that settles while its chat is off screen posts a system notification
/// (`goal-notification.ts`): "Goal done" with the reviewer's reason.
fn settles_after(leave: impl FnOnce(&mut App)) {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "done", "reason": "The release notes are written."}"#,
            None,
        )
        .expect("script reviewer");
    app.send("/goal Write the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = open_chat_id(&app);
    // Hold the review (it starts 1.5 s after the answer settles) while the window leaves.
    app.provider.hold_completions();
    app.h.update(|s, _| leave(s));
    app.pump();
    app.provider.release_completions();
    app.wait_until("goal done off screen", |a| {
        a.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::Done)
    });
    app.wait_until("notification posted", |a| !notices(a).is_empty());
    assert_eq!(notices(&app), [("Goal done".to_owned(), "The release notes are written.".to_owned())]);
}

#[test]
fn a_goal_that_settles_off_screen_posts_its_notification() {
    settles_after(|s| s.navigate(Route::Home));
}

/// `goal-main.ts` `settled`: a window that shows the chat but is not in front, or is closed, does
/// not count as showing it.
#[test]
fn a_goal_that_settles_behind_another_window_or_with_none_open_posts_its_notification() {
    settles_after(|s| {
        s.terminal.window_active = false;
        s.sync();
    });
    settles_after(|s| {
        s.shell_cores.window.destroyed = true;
        s.sync();
    });
}

/// The reviewer's "blocked" verdict stops at Needs you, and the bar says so with its reason;
/// Keep going resumes it (`goal-bar.tsx` Needs you state).
#[test]
fn a_blocked_review_stops_at_needs_you_and_keep_going_resumes_it() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "blocked", "reason": "Needs the signing key from you."}"#,
            Some(1),
        )
        .expect("first review blocked");
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, r#"{"verdict": "done", "reason": "Signed."}"#, None)
        .expect("second review done");
    app.send("/goal Sign the release");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = open_chat_id(&app);
    app.wait_until("needs you", |a| a.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::NeedsYou));
    app.wait_until("the bar says why", |a| a.has_text("Needs the signing key from you."));
    assert!(app.state().goal_needs_you(&chat_id).is_some(), "the Inbox lists the goal");
    snap(&mut app, "goal-bar-needs-you");
    app.click_button("Keep going");
    // `resumeGoal` starts the count again.
    app.wait_until("the resumed round asked", |a| {
        !request_texts(a, "Keep going · round 1 of 50. The goal set earlier in this chat is not done yet.").is_empty()
    });
    app.wait_until("goal done", |a| a.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::Done));
    snap(&mut app, "goal-bar-done");
}

/// A keep-going round's notice shows as the notice card in place of the person's bubble
/// (`agent-notice-card.tsx`): source label and title as its name, the reason under it, and
/// Details opens what Aiden told the agent.
#[test]
fn a_keep_going_rounds_notice_shows_as_a_notice_card_with_details() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "continue", "reason": "The outline is not drafted yet."}"#,
            Some(1),
        )
        .expect("first review continue");
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, r#"{"verdict": "done", "reason": "Drafted."}"#, None)
        .expect("second review done");
    app.send("/goal Draft the outline");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let card = "Keep going: Keep going · round 2 of 50";
    app.wait_until("the round's notice card", |a| a.role("note", card).is_some());
    assert!(app.has_text("The outline is not drafted yet."), "the card shows the reviewer's reason");
    assert!(!app.has_text("What Aiden told the agent"), "Details starts closed");
    let chat_id = open_chat_id(&app);
    app.wait_until("goal done", |a| a.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::Done));
    app.click_button("Details");
    app.wait_until("details open", |a| a.has_text("What Aiden told the agent"));
    assert!(app.has_text_containing("The goal set earlier in this chat is not done yet."), "Details shows the note");
    snap(&mut app, "notice-card-goal-details");
}
