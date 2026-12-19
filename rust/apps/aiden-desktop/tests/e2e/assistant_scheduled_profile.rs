//! port-of: tests/e2e/assistant-scheduled-profile.spec.ts
//!
//! Aiden Live setup, Scheduled, Profile and About, then scheduling by conversation. The phone case
//! uses a real paired phone on the loopback Remote instead of replaced channels.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_PROFILE_NAME, Options, ScriptedCall, ToolScenario, read_json};
use aiden_feature_composer::{CUSTOM_INPUT_KEY, QUESTION_KEY, option_key};
use aiden_feature_settings::profile::{
    PROFILE_NAME_CANCEL_KEY, PROFILE_NAME_EDIT_KEY, PROFILE_NAME_INPUT_KEY, PROFILE_NAME_SAVE_KEY,
};
use aiden_json::{Object, Value, json};
use aiden_shell::sidebar::SIDEBAR_KEY;
use aiden_shell::top_bar::TOP_BAR_KEY;

use crate::remote_window_question::{create_chat, launch_and_pair, post, stream_until_end};

const COMPOSER: &str = aiden_feature_composer::COMPOSER_INPUT_KEY;
const APPROVAL: &str = "Save this scheduled task?";

fn object(value: Value) -> Object {
    match value {
        Value::Object(object) => object,
        other => panic!("tool arguments are an object: {other:?}"),
    }
}

fn call(name: &str, arguments: Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: object(arguments) }
}

fn workspace_app() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn draft(app: &AppHarness) -> String {
    app.state().composer.edit.text.clone()
}

/// `[x, y, width, height]` of `key`, once its layout has settled.
fn rect(app: &AppHarness, key: &str) -> [f32; 4] {
    app.h.by_key(key).unwrap_or_else(|| panic!("{key} is shown")).info.rect
}

fn bottom([_, y, _, height]: [f32; 4]) -> f32 {
    y + height
}

fn settle(app: &mut AppHarness) {
    for _ in 0..60 {
        app.pump();
    }
}

fn text_rect(app: &AppHarness, text: &str) -> [f32; 4] {
    app.h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(text) && !e.exiting)
        .unwrap_or_else(|| panic!("{text:?} is shown"))
        .rect
}

/// ts: local Aiden Live, Scheduled, Profile, and About surfaces stay safe to explore
#[test]
fn local_aiden_live_scheduled_profile_and_about_surfaces_stay_safe_to_explore() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    // An empty draft's send button sets up Aiden Live; use the keyboard path.
    app.wait_until("the Live setup entry", |a| a.button("Set up Aiden Live").is_some());
    assert!(app.button("Send message").is_none());
    app.advance_clock(400); // the press guard after Send swaps to Live
    app.h.focus("composer-live-button");
    app.press("Enter");
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());
    for text in ["Beta", "Google Live model", "Microphone", "Scheduled tasks"] {
        assert!(app.has_text(text), "{text}");
    }
    assert_eq!(app.has_text("Screen and Accessibility"), cfg!(target_os = "macos"));
    assert_eq!(app.has_text_containing("Linux doesn’t ask apps for microphone permission"), cfg!(target_os = "linux"));
    app.click_button("Not now");
    app.wait_until("the dialog closes", |a| a.role("dialog", "Set up Aiden Live").is_none());
    assert!(app.button("Set up Aiden Live").is_some());
    // Typing turns it into Send.
    app.fill(COMPOSER, "Hello");
    app.wait_until("Send", |a| a.button("Set up Aiden Live").is_none() && a.button("Send message").is_some());
    assert!(!app.is_disabled("button", "Send message"));
    app.fill(COMPOSER, "");

    // Scheduled: search, filters, and drafts that save nothing.
    app.click_button("Scheduled");
    app.wait_until("Scheduled", |a| a.role("searchbox", "Search scheduled tasks").is_some());
    assert!(app.has_text("Scheduled tasks"));
    let search = aiden_feature_scheduled::task_view::SEARCH_KEY;
    app.fill(search, "definitely-not-a-schedule");
    app.wait_until("no match", |a| a.has_text("No matching tasks"));
    app.click_button("Clear scheduled task search");
    app.wait_until("the cleared search", |a| !a.has_text("No matching tasks"));
    assert!(app.button("Clear scheduled task search").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(format!("{search}-input").as_str()));
    for filter in ["Active", "Paused", "All"] {
        app.click_role("radio", filter);
        assert!(app.has_state("radio", filter, "checked"), "{filter}");
    }
    assert!(!app.is_disabled("button", "Create with Aiden"));
    app.click_button("Create with Aiden");
    app.wait_until("the seeded draft", |a| draft(a) == "Create an automation that ");
    app.click_button("Scheduled");
    app.wait_until("the suggestions", |a| a.starting_with("button", "Daily brief").is_some());
    app.click_starting("button", "Daily brief");
    app.wait_until("the suggested draft", |a| draft(a).starts_with("Create an automation named \"Daily brief\""));
    let suggested = draft(&app);
    let summarize = suggested.find("Summarize").expect("the draft says what to do");
    assert!(suggested[summarize..].contains("Schedule:"), "{suggested}");
    assert!(app.all("dialog").is_empty());
    assert!(
        aiden_e2e::read_optional_json(&app.paths().user_data.join("schedules.json"))
            .is_none_or(|tasks| tasks.as_array().is_some_and(|tasks| tasks.is_empty())),
        "suggestions save no task"
    );

    // Profile: a blank name cannot be saved, and Cancel keeps the old one.
    app.click_button("Profile");
    app.wait_until("the profile", |a| a.role("heading", E2E_PROFILE_NAME).is_some());
    assert!(app.role("heading", "Profile").is_some());
    assert_eq!(app.role("heading", E2E_PROFILE_NAME).and_then(|n| n.info.level), Some(2));
    assert!(!app.is_disabled("button", "Edit profile name"));
    app.click_key(PROFILE_NAME_EDIT_KEY);
    app.fill(PROFILE_NAME_INPUT_KEY, "   ");
    assert!(app.role("textbox", "Profile name").is_some());
    assert!(app.is_disabled("button", "Save profile name"));
    app.fill(PROFILE_NAME_INPUT_KEY, "Temporary E2E name");
    assert!(!app.is_disabled("button", "Save profile name"));
    assert!(app.h.by_key(PROFILE_NAME_SAVE_KEY).is_some());
    app.click_key(PROFILE_NAME_CANCEL_KEY);
    app.wait_until("the kept name", |a| a.role("heading", E2E_PROFILE_NAME).is_some());

    // About: diagnostics stay local, and both confirmations can be cancelled.
    app.click_button("Settings");
    app.wait_until("settings", |a| a.has_text("All settings"));
    if app.button("About").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("About");
    app.wait_until("About", |a| a.role("heading", "About").is_some());
    assert!(
        app.h
            .elements()
            .iter()
            .any(|e| { e.text.as_deref().is_some_and(|text| text.starts_with("Version ") && text.contains(" Beta")) })
    );
    assert!(app.has_text("Diagnostics"));
    assert!(app.has_text_containing("Nothing is uploaded automatically"));
    assert!(app.button("Reveal").is_some());
    assert!(app.button("Export…").is_some());
    for (button, says) in [("Enable…", "never uploaded automatically"), ("Delete…", "does not delete chats")] {
        app.click_button(button);
        app.wait_until(button, |a| !a.all("alertdialog").is_empty() && a.has_text_containing(says));
        app.click_button("Cancel");
        app.wait_until("the confirmation closes", |a| a.all("alertdialog").is_empty());
    }

    app.click_button("Back to app");
    app.wait_until("back on Profile", |a| a.role("heading", "Profile").is_some());
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.h.by_key(COMPOSER).is_some() && draft(a).is_empty());
    assert!(
        app.all("button")
            .iter()
            .any(|b| b.name().is_some_and(|n| n.starts_with("Selected model: ") && n.ends_with(". Choose a model."))),
        "a model is selected"
    );
}

/// ts: answers a visible question and saves the approved task with its chosen model
#[test]
fn answers_a_visible_question_and_saves_the_approved_task_with_its_chosen_model() {
    let mut app = workspace_app();
    let prompt = "Schedule audit: ask about timing, then prepare my workspace brief.";
    let instructions = "Summarize important workspace changes without modifying files.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call(
                    "ask_user_question",
                    json!({ "questions": [{
                        "question": "When should the workspace brief run?", "header": "Timing",
                        "options": [
                            { "label": "Weekdays", "description": "Every weekday morning at nine." },
                            { "label": "Weekly", "description": "Every Friday morning at nine." }
                        ]
                    }] }),
                ),
                call(
                    "schedule_task",
                    json!({
                        "action": "create", "name": "Audit workspace brief", "cron": "0 9 * * 1-5",
                        "timezone": "America/New_York", "prompt": instructions
                    }),
                ),
            ],
            final_text: "Your workspace brief has been saved.".to_owned(),
        })
        .expect("enqueue the schedule scenario");
    app.send_with_button(prompt);
    app.wait_until("the question", |a| a.role("heading", "When should the workspace brief run?").is_some());
    app.click_key(&option_key(0, 0));
    app.click_button("Submit");
    app.wait_until("the approval", |a| a.role("region", APPROVAL).is_some());
    assert!(app.has_text_containing(instructions));
    app.click_button("Allow once");
    app.wait_until("the final answer", |a| a.has_text("Your workspace brief has been saved."));

    let recap = app.role("list", "Your answers").expect("the recap");
    let items = app.within(&recap.info.path, "listitem");
    assert_eq!(items.len(), 1);
    let inside = format!("{}/", items[0].info.path);
    let recap_text: String =
        app.h.elements().into_iter().filter(|e| e.path.starts_with(&inside)).filter_map(|e| e.text).collect();
    assert!(
        recap_text.contains("When should the workspace brief run?") && recap_text.contains("Weekdays"),
        "{recap_text}"
    );

    let state = scenario.state();
    assert_eq!(state.error, None);
    let tasks = read_json(&app.paths().user_data.join("schedules.json"));
    let tasks = tasks.as_array().expect("saved tasks");
    assert_eq!(tasks.len(), 1);
    let field = |key: &str| tasks[0].get(key).and_then(Value::as_str).unwrap_or_default();
    assert_eq!(field("name"), "Audit workspace brief");
    assert_eq!(field("cron"), "0 9 * * 1-5");
    assert_eq!(field("permission"), "read-only");
    assert!(!field("providerId").is_empty());
    assert!(!field("model").is_empty());
    assert!(aiden_json::to_string(&state.results[0].1).contains("Weekdays"));
    assert!(aiden_json::to_string(&state.results[1].1).contains("Audit workspace brief"));
}

/// ts: question tabs preserve answers and replace the composer in a short desktop window
#[test]
fn question_tabs_preserve_answers_and_replace_the_composer_in_a_short_desktop_window() {
    let mut app = workspace_app();
    app.resize((740.0, 520.0));
    let prompt = "Question audit: ask me to choose a detailed schedule.";
    let options: Vec<Value> = ["Morning", "Afternoon", "Evening", "Weekly"]
        .iter()
        .map(|label| {
            let detail = "Review changes and choose when you have time to act on the report. ".repeat(4);
            json!({ "label": *label, "description": format!("{label}: {detail}").as_str() })
        })
        .collect();
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call(
                "ask_user_question",
                json!({ "questions": [
                    {
                        "question": "Which schedule best fits your working day and the time you want to review the results?",
                        "header": "Schedule", "options": (Value::Array(options))
                    },
                    {
                        "question": "How detailed should the report be?", "header": "Detail",
                        "options": [
                            { "label": "Brief", "description": "Just the highlights." },
                            { "label": "Full", "description": "Include all changes." }
                        ]
                    }
                ] }),
            )],
            final_text: "I received your custom schedule.".to_owned(),
        })
        .expect("enqueue the question scenario");
    app.send_with_button(prompt);
    app.wait_until("the question", |a| a.button("Type your own answer").is_some());
    app.wait_for_toasts_to_clear();
    app.click_button("Type your own answer");
    assert!(app.button("Send message").is_none());
    app.wait_until("the custom answer", |a| a.starting_with("textbox", "Custom answer for").is_some());
    app.fill(CUSTOM_INPUT_KEY, "Every Tuesday at noon");
    app.click_starting("tab", "2. Detail");
    app.wait_until("the second question", |a| a.starting_with("heading", "Which schedule best").is_none());
    app.click_key(&option_key(1, 0));
    app.click_starting("tab", "1. Schedule");
    app.wait_until("the kept answer", |a| a.has_text("Every Tuesday at noon"));
    let first = app.starting_with("tab", "1. Schedule").expect("the first tab").key().to_owned();
    let second = app.starting_with("tab", "2. Detail").expect("the second tab").key().to_owned();
    app.h.focus(&first);
    app.press("ArrowRight");
    assert_eq!(app.h.focused().as_deref(), Some(second.as_str()));
    let brief = app.h.by_key(&option_key(1, 0)).and_then(|n| n.name().map(str::to_owned)).expect("the Brief option");
    assert!(brief.contains("Brief") && brief.contains("Just the highlights"), "{brief}");
    assert!(app.has_state("button", &brief, "checked"), "the first answer is still chosen");

    // Nothing slides under the sidebar, Submit is on screen, and the bottom inset stays.
    settle(&mut app);
    let submit = app.button("Submit").expect("Submit");
    assert!(app.hittable(&submit) && bottom(submit.info.rect) <= 520.0);
    assert!(app.role("region", "How detailed should the report be?").is_some());
    let shell = rect(&app, QUESTION_KEY);
    let sidebar = rect(&app, SIDEBAR_KEY);
    assert!(shell[0] - sidebar[0] - sidebar[2] >= 0.0, "{shell:?} {sidebar:?}");
    assert!(520.0 - bottom(shell) >= 16.0, "{shell:?}");

    app.click_button("Submit");
    app.wait_until("the final answer", |a| a.has_text("I received your custom schedule."));
    let results: String = scenario.state().results.iter().map(|(_, value)| aiden_json::to_string(value)).collect();
    assert!(results.contains("Every Tuesday at noon") && results.contains("Brief"), "{results}");
    assert!(app.composer_primary_button().is_some());
}

/// ts: a long scheduled-task review keeps its question, every fact and the buttons on screen in a short window
#[test]
fn a_long_scheduled_task_review_keeps_its_question_every_fact_and_the_buttons_on_screen_in_a_short_window() {
    const DETAILS: &str = "schedule-task-details";
    const BODY: &str = "schedule-task-body";
    let mut app = workspace_app();
    app.resize((740.0, 520.0));
    let prompt = "Schedule audit: propose a long nightly review.";
    let steps: Vec<String> = (1..=24)
        .map(|n| format!("{n}. Review the changes in area {n} and note anything that needs a person."))
        .collect();
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call(
                "schedule_task",
                json!({
                    "action": "create", "name": "Long nightly review", "cron": "0 22 * * *",
                    "timezone": "America/New_York", "prompt": (steps.join("\n").as_str())
                }),
            )],
            final_text: "The nightly review has been saved.".to_owned(),
        })
        .expect("enqueue the long schedule");
    app.send_with_button(prompt);
    app.wait_until("the approval", |a| a.role("region", APPROVAL).is_some());
    settle(&mut app);
    let card = app.role("region", APPROVAL).expect("the approval").key().to_owned();
    let toolbar = bottom(rect(&app, TOP_BAR_KEY));
    assert!(toolbar > 0.0);
    let fits = |what: [f32; 4], limit: f32, name: &str| {
        assert!(what[1] >= toolbar - 0.5 && bottom(what) <= limit + 0.5, "{name}: {what:?} in {toolbar}..{limit}");
    };
    fits(rect(&app, &card), 520.0, "the card");
    fits(text_rect(&app, APPROVAL), 520.0, "the question");
    fits(text_rect(&app, "Long nightly review"), 520.0, "the task name");
    app.wait_for_toasts_to_clear();
    let allow = app.button("Allow once").expect("Allow once");
    fits(allow.info.rect, 520.0, "Allow once");
    assert!(app.hittable(&allow), "{:?} in {:?}", allow.info, rect(&app, &card));
    // The rest scrolls inside the card, down to the last line.
    assert!(app.h.wheel(DETAILS, -10_000.0));
    settle(&mut app);
    assert_eq!(app.h.by_key(BODY).and_then(|n| n.info.label).as_deref(), Some("Instructions"));
    let details = rect(&app, DETAILS);
    assert!(bottom(rect(&app, BODY)) <= bottom(details) + 0.5, "{:?} {details:?}", rect(&app, BODY));
    fits(text_rect(&app, APPROVAL), 520.0, "the question after scrolling");

    // A long follow-up grows the composer; the card gives up room and stays below the toolbar.
    let follow_up: Vec<String> = (1..=10).map(|n| format!("Follow-up line {n}")).collect();
    app.h.focus(COMPOSER);
    app.fill(COMPOSER, &follow_up.join("\n"));
    settle(&mut app);
    let composer = rect(&app, COMPOSER);
    assert!(composer[3] > 150.0, "{composer:?}");
    fits(rect(&app, &card), composer[1], "the cramped card");
    assert!(text_rect(&app, APPROVAL)[1] >= toolbar - 0.5);
    app.h.wheel(DETAILS, -10_000.0);
    settle(&mut app);
    // What no longer fits is reached by scrolling the card itself.
    let details = rect(&app, DETAILS);
    assert!(details[3] > 48.0, "{details:?}");
    assert!(bottom(rect(&app, BODY)) <= bottom(details) + 0.5);
    let [x, y, width, height] = rect(&app, &card);
    for _ in 0..40 {
        // `scrollIntoViewIfNeeded`: the whole button inside the card.
        if bottom(app.button("Allow once").expect("Allow once").info.rect) <= y + height {
            break;
        }
        app.h.rt.wheel(x + width / 2.0, y + 4.0, -40.0);
        settle(&mut app);
    }
    let allow = app.button("Allow once").expect("Allow once");
    fits(allow.info.rect, composer[1], "Allow once beside a long draft");
    assert!(app.hittable(&allow));

    app.fill(COMPOSER, "");
    settle(&mut app);
    app.click_button("Allow once");
    app.wait_until("the final answer", |a| a.has_text("The nightly review has been saved."));
}

/// ts: desktop displays a phone-owned question and sends the answer through host authority
#[test]
fn desktop_displays_a_phone_owned_question_and_sends_the_answer_through_host_authority() {
    const QUESTION: &str = "Which cadence should I use from your phone?";
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true);
    app.send("Create a conversation for the phone question audit.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    let chat_id = create_chat(port, &credential);
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Plan from the phone".to_owned(),
            calls: vec![call(
                "ask_user_question",
                json!({ "questions": [{
                    "question": QUESTION, "header": "Cadence",
                    "options": [
                        { "label": "Daily", "description": "Every day." },
                        { "label": "Weekly", "description": "Every Friday." }
                    ]
                }] }),
            )],
            final_text: "Weekly it is.".to_owned(),
        })
        .expect("enqueue the phone's question");
    // The question arrives while the window shows Scheduled, not the chat.
    app.click_button("Scheduled");
    app.wait_until("Scheduled", |a| a.role("searchbox", "Search scheduled tasks").is_some());
    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-phone0001",
        &json!({"text": "Plan from the phone"}),
    );
    assert_eq!(status, 202, "turn start: {start:?}");
    let stream = start.get("streamId").and_then(Value::as_str).expect("a stream").to_owned();
    app.wait_until("the phone's question is pending", |a| {
        a.state().services.extensions.remote_pending_question(&chat_id).is_some()
    });
    assert!(app.role("heading", QUESTION).is_none(), "Scheduled shows no chat question");

    let open = chat_id.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.wait_until("the question in the window", |a| a.role("heading", QUESTION).is_some());
    app.click_key(&option_key(0, 1));
    app.click_button("Submit");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "{events}");
    app.wait_until("the question leaves", |a| a.role("heading", QUESTION).is_none());
    assert!(app.h.by_key(COMPOSER).is_some());
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(aiden_json::to_string(&state.results[0].1).contains("Weekly"), "{:?}", state.results);
}
