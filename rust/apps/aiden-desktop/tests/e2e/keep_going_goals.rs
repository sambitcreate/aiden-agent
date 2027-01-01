//! port-of: tests/e2e/keep-going-goals.spec.ts

use aiden_chat_orchestration::goal::GoalStatus;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};

use crate::local_host_adapter::{create_chat, launch_and_pair, open_chat, phone_turn};

const REVIEW_PROMPT: &str = "You are now checking whether the goal set in this chat is done";

const LONG_OBJECTIVE: &str = "Finish the settings migration: move every remaining preference into the new store, keep reading the old file until the copy is verified, delete the old file only after a successful read, and note anything that could not be moved";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn set_goal(app: &mut AppHarness, objective: &str) {
    app.wait_until("idle before setting goal", |a| a.button("Stop generating").is_none());
    app.send(&format!("/goal {objective}"));
    app.wait_until("objective message visible", |a| a.has_text_containing(objective));
}

/// The names of the buttons inside the goal bar named `name` (`bar.getByRole("button")`).
fn bar_buttons(app: &AppHarness, name: &str) -> Vec<String> {
    let Some(bar) = app.role("group", name) else { return Vec::new() };
    app.within(&bar.info.path, "button").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn review_requests(app: &AppHarness) -> Vec<Value> {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions" && aiden_json::to_string(&r.body).contains(REVIEW_PROMPT))
        .map(|r| r.body)
        .collect()
}

/// ts: /goal as a new chat's first message creates the chat, the bar follows the round to Done, and Clear removes it
#[test]
fn goal_as_a_new_chats_first_message_creates_the_chat_the_bar_follows_the_round_to_done_and_clear_removes_it() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "done", "reason": "The release notes are written."}"#,
            None,
        )
        .expect("script reviewer");

    set_goal(&mut app, "Write the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("goal bar visible", |a| a.role("group", "Goal: Write the release notes").is_some());

    // Review goes out without the chat's tools.
    app.wait_until("reviewer called", |a| !review_requests(a).is_empty());
    let reviews = review_requests(&app);
    let tools_len = reviews[0].get("tools").and_then(Value::as_array).map_or(0, Vec::len);
    assert_eq!(tools_len, 0, "reviewer call must be tool-free");

    // Reviewer judges it done, and the bar says so with its reason.
    app.wait_until("goal done", |a| {
        let chat_id = a.state().open_chat_id().unwrap_or_default();
        a.state().goal_for(chat_id).is_some_and(|g| g.status == GoalStatus::Done)
    });
    // `await expect(bar).toContainText(...)` retries until the bar repaints.
    app.wait_until("bar says Done", |a| a.has_text("Done") && a.has_text("The release notes are written."));
    assert_eq!(bar_buttons(&app, "Goal: Write the release notes"), vec!["Clear".to_owned()]);

    // Keyboard reaches the action, and Clear removes the bar at once.
    let bar = app.role("group", "Goal: Write the release notes").expect("goal bar");
    let clear = app.within(&bar.info.path, "button").into_iter().next().expect("Clear button");
    let clear_key = clear.info.key.clone().expect("Clear button key");
    app.h.focus(&clear_key);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(clear_key.as_str()), "Clear is focused");
    // Rune presses a focused button with Space (AppKit; Return goes to the default button).
    app.press("Space");
    app.wait_until("goal bar removed", |a| a.role("group", "Goal: Write the release notes").is_none());
}

/// ts: Pause and Resume from the bar, and /goal clear from the composer
#[test]
fn pause_and_resume_from_the_bar_and_goal_clear_from_the_composer() {
    let mut app = launched();
    app.send("Hello there");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    app.provider.hold_completions();
    set_goal(&mut app, "Tidy the changelog");
    app.wait_until("goal bar working", |a| {
        a.role("group", "Goal: Tidy the changelog").is_some() && a.has_text("Working · round 1 of 50")
    });

    app.click_button("Pause");
    app.wait_until("goal paused", |a| {
        let chat_id = a.state().open_chat_id().unwrap_or_default();
        a.state().goal_for(chat_id).is_some_and(|g| g.status == GoalStatus::Paused)
    });
    assert_eq!(bar_buttons(&app, "Goal: Tidy the changelog"), vec!["Resume".to_owned(), "Clear".to_owned()]);

    app.click_button("Resume");
    app.wait_until("goal active again", |a| {
        let chat_id = a.state().open_chat_id().unwrap_or_default();
        a.state().goal_for(chat_id).is_some_and(|g| g.status == GoalStatus::Active)
            && a.has_text("Working · round 1 of 50")
    });

    app.provider.release_completions();
    app.wait_until("turn settled", |a| a.button("Stop generating").is_none());

    app.send("/goal clear");
    app.wait_until("goal cleared", |a| a.role("group", "Goal: Tidy the changelog").is_none());
}

/// ts: a round due while the chat is on screen starts in its window, where it can use the window's tools
#[test]
fn a_round_due_while_the_chat_is_on_screen_starts_in_its_window_where_it_can_use_the_windows_tools() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "continue", "reason": "The outline is not drafted yet."}"#,
            Some(1),
        )
        .expect("first review continue");
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "done", "reason": "The outline is drafted."}"#,
            None,
        )
        .expect("second review done");

    let mut args = Object::new();
    args.insert("action", Value::from("create"));
    args.insert("subject", Value::from("Draft the outline"));
    let round = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Keep going · round 2 of 50".to_owned(),
            calls: vec![ScriptedCall { name: "todo".to_owned(), arguments: args }],
            final_text: "The outline is drafted.".to_owned(),
        })
        .expect("enqueue todo scenario");

    set_goal(&mut app, "Draft the outline");
    app.wait_until("goal bar visible", |a| a.role("group", "Goal: Draft the outline").is_some());

    app.wait_until("round 2 completed", |_| round.state().completed);
    let state = round.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["todo".to_owned()]);
    let first_result = state.results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(!first_result.contains("not available in this"), "unexpected tool refusal: {first_result}");
    app.wait_until("round 2 prompt visible", |a| a.has_text_containing("Keep going · round 2 of 50"));
    app.wait_until("round 2 reply visible", |a| a.has_text_containing("The outline is drafted."));
    app.wait_until("goal done after round 2", |a| {
        let chat_id = a.state().open_chat_id().unwrap_or_default();
        a.state().goal_for(chat_id).is_some_and(|g| g.status == GoalStatus::Done)
    });
}

/// ts: a round on screen keeps running while its window shows Settings, and goes on to Done
#[test]
fn a_round_on_screen_keeps_running_while_its_window_shows_settings_and_goes_on_to_done() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "continue", "reason": "The outline style is not chosen yet."}"#,
            Some(1),
        )
        .expect("first review continue");
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "done", "reason": "The outline is drafted."}"#,
            None,
        )
        .expect("second review done");

    let mut args = Object::new();
    args.insert(
        "questions",
        json!([{
            "question": "Which outline style?",
            "header": "Style",
            "options": [
                { "label": "Bullets", "description": "Short bullet points." },
                { "label": "Prose", "description": "Full paragraphs." }
            ]
        }]),
    );
    let round = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Keep going · round 2 of 50".to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: "The outline is drafted.".to_owned(),
        })
        .expect("enqueue question scenario");

    set_goal(&mut app, "Draft the outline");
    app.wait_until("question heading visible", |a| a.role("heading", "Which outline style?").is_some());

    app.click_button("Settings");
    app.wait_until("Settings nav visible", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Back to app");

    app.wait_until("round 2 completed after visiting Settings", |_| round.state().completed);
    let state = round.state();
    assert_eq!(state.error, None);
    app.wait_until("goal done", |a| {
        let chat_id = a.state().open_chat_id().unwrap_or_default();
        a.state().goal_for(chat_id).is_some_and(|g| g.status == GoalStatus::Done)
    });
    assert!(!app.has_text_containing("The chat was closed"));
}

/// ts: Aiden suggests a goal: Not now dismisses it, and Start sends the objective as your message and sets the goal
#[test]
fn aiden_suggests_a_goal_not_now_dismisses_it_and_start_sends_the_objective_as_your_message_and_sets_the_goal() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "done", "reason": "The settings store is migrated."}"#,
            None,
        )
        .expect("reviewer done");

    let mut args1 = Object::new();
    args1.insert("objective", Value::from("Tidy every page in the docs folder"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Tidy the docs folder".to_owned(),
            calls: vec![ScriptedCall { name: "propose_goal".to_owned(), arguments: args1 }],
            final_text: "I suggested a goal for this.".to_owned(),
        })
        .expect("enqueue proposal 1");

    let mut args2 = Object::new();
    args2.insert("objective", Value::from(LONG_OBJECTIVE));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Migrate the settings store".to_owned(),
            calls: vec![ScriptedCall { name: "propose_goal".to_owned(), arguments: args2 }],
            final_text: "I suggested a goal for this.".to_owned(),
        })
        .expect("enqueue proposal 2");

    app.send("Tidy the docs folder");
    app.wait_until("declined proposal visible", |a| {
        a.role("group", "Suggested goal: Tidy every page in the docs folder").is_some()
    });
    app.wait_until("idle after proposal 1", |a| a.button("Stop generating").is_none());
    app.click_button("Not now");
    app.wait_until("declined proposal gone", |a| {
        a.role("group", "Suggested goal: Tidy every page in the docs folder").is_none()
    });
    assert!(app.role("group", "Goal: Tidy every page in the docs folder").is_none());

    app.send("Migrate the settings store");
    let card_name = format!("Suggested goal: {LONG_OBJECTIVE}");
    app.wait_until("long proposal visible", |a| a.role("group", &card_name).is_some());
    app.wait_until("idle after proposal 2", |a| a.button("Stop generating").is_none());
    assert!(app.has_text("Keep going until:"));
    assert!(app.has_text(LONG_OBJECTIVE));
    let objective_el = app
        .h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(LONG_OBJECTIVE))
        .expect("long objective text element rendered");
    assert!(
        objective_el.rect[2] > 0.0 && objective_el.rect[3] > 0.0,
        "long objective must wrap visibly without collapsing: {:?}",
        objective_el.rect
    );

    app.click_button("Start");
    app.wait_until("proposal card dismissed", |a| a.role("group", &card_name).is_none());
    app.wait_until("objective sent as user message", |a| a.has_text_containing("Finish the settings migration"));
    let bar_name = format!("Goal: {LONG_OBJECTIVE}");
    app.wait_until("goal bar visible", |a| a.role("group", &bar_name).is_some());
    app.wait_until("goal reaches done", |a| {
        let chat_id = a.state().open_chat_id().unwrap_or_default();
        a.state().goal_for(chat_id).is_some_and(|g| g.status == GoalStatus::Done)
    });
}

/// ts: a round on screen stops, pausing the goal as closed, when its window opens a Bot's conversation
#[test]
fn a_round_on_screen_stops_pausing_the_goal_as_closed_when_its_window_opens_a_bots_conversation() {
    use aiden_bots::application_service::CreateBotApplicationInput;
    use aiden_bots::types::BotCreateInput;

    let mut app = launched();
    let bot = app
        .state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some("bot-planner".to_owned()),
            bot: BotCreateInput::new("Planner", "Plan the week."),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .expect("create Planner Bot");

    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "continue", "reason": "The outline style is not chosen yet."}"#,
            Some(1),
        )
        .expect("script reviewer continue");

    let mut args = Object::new();
    args.insert(
        "questions",
        json!([{
            "question": "Which outline style?",
            "header": "Style",
            "options": [
                { "label": "Bullets", "description": "Short bullet points." },
                { "label": "Prose", "description": "Full paragraphs." }
            ]
        }]),
    );
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Keep going · round 2 of 50".to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: "The outline is drafted.".to_owned(),
        })
        .expect("enqueue question scenario");

    set_goal(&mut app, "Draft the outline");
    app.wait_until("question heading visible", |a| a.role("heading", "Which outline style?").is_some());

    let chat_id = app.state().open_chat_id().expect("open chat id").to_owned();
    assert!(
        app.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::Active),
        "goal is active before opening Bot conversation"
    );

    app.provider.hold_completions();
    app.h.update(|s, _| s.open_bot_route(&bot.id));
    app.pump();

    assert_eq!(app.state().bots_ui.active_bot_id.as_deref(), Some(bot.id.as_str()));
    app.wait_until("Bot pane and composer visible from live feed", |a| {
        a.state().bots_ui.chat_pane.snapshot().is_some() && a.role("textbox", "Message Planner").is_some()
    });
    app.wait_until("goal paused when opening Bot conversation", |a| {
        a.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::Paused)
    });
    app.provider.release_completions();
}

/// rust-only: Start on a goal the model suggested sends its words and sets that goal, also when the
/// words read like a command (`chat-pane.tsx:3536` sends the objective as text)
#[test]
fn a_suggested_goal_that_reads_like_a_command_runs_nothing() {
    let mut app = launched();
    let temp = tempfile::tempdir().expect("a folder");
    let ran = temp.path().join("ran");
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, r#"{"verdict": "done", "reason": "Nothing to do."}"#, None)
        .expect("reviewer done");
    for (n, objective) in [format!("/until touch {}", ran.display()), "/goal clear".to_owned()].iter().enumerate() {
        let prompt = format!("Suggest something {n}");
        let arguments = [("objective", Value::from(objective.as_str()))].into_iter().collect();
        app.provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.clone(),
                calls: vec![ScriptedCall { name: "propose_goal".to_owned(), arguments }],
                final_text: "I suggested a goal for this.".to_owned(),
            })
            .expect("enqueue the proposal");
        app.send(&prompt);
        let card = format!("Suggested goal: {objective}");
        app.wait_until("the suggestion", |a| a.role("group", &card).is_some());
        app.wait_until("idle after the suggestion", |a| a.button("Stop generating").is_none());
        app.click_button("Start");
        app.wait_until("the goal is judged", |a| {
            let goal = a.state().goal_for(a.state().open_chat_id().unwrap_or_default());
            goal.is_some_and(|goal| {
                goal.status == GoalStatus::Done && goal.objective == *objective && goal.check.is_none()
            })
        });
        let sent = app.provider.requests().iter().any(|request| {
            let messages = request.body.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            let user = |message: &&Value| message.get("role").and_then(Value::as_str) == Some("user");
            messages.iter().filter(user).any(|message| aiden_json::to_string(message).contains(objective.as_str()))
        });
        assert!(sent, "{objective} reached the model as words");
    }
    assert!(!ran.exists(), "nothing ran");
}

/// `turns: (turn) => aidenStartedTurn(turn) || turn.remoteAudience` (chat-turn-tool-policy.ts:499): a
/// paired phone's turn has the tool and is refused its call, so no card appears at the computer. The
/// next turn, sent at the computer in the same chat, may suggest one.
#[test]
fn a_paired_phones_turn_suggests_no_goal_and_the_next_turn_at_the_computer_may() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    let suggests = |app: &AppHarness, prompt: &str, objective: &str| {
        let arguments = [("objective", Value::from(objective))].into_iter().collect();
        app.provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.to_owned(),
                calls: vec![ScriptedCall { name: "propose_goal".to_owned(), arguments }],
                final_text: format!("Answered: {prompt}"),
            })
            .expect("enqueue the proposal")
    };

    let from_phone = suggests(&app, "Tidy the docs from the phone", "Tidy every page in the docs folder");
    phone_turn(port, &credential, &chat_id, "turn-start-key-goal0001", "Tidy the docs from the phone");
    app.wait_until("the phone's turn is answered", |a| {
        from_phone.state().completed && a.has_text_containing("Answered: Tidy the docs from the phone")
    });
    app.wait_until("idle after the phone's turn", |a| a.button("Stop generating").is_none());
    let results = from_phone.state().results;
    let told = results.first().map(|(_, value)| aiden_json::to_string(value)).unwrap_or_default();
    assert!(told.contains("propose_goal is not available in this turn"), "{told}");
    assert!(told.contains("a goal is suggested only to the person at this computer"), "{told}");
    assert!(app.role("group", "Suggested goal: Tidy every page in the docs folder").is_none());

    suggests(&app, "Tidy the docs from here", "Tidy the docs until they build");
    app.send("Tidy the docs from here");
    app.wait_until("the suggestion of the turn sent here", |a| {
        a.role("group", "Suggested goal: Tidy the docs until they build").is_some()
    });
}
