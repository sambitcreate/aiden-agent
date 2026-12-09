//! port-of: renderer/main/chat-transition.test.tsx
//!
//! The 5 remaining v0.3 `chat-transition` cases exercised through the real desktop app
//! (`AppHarness`):
//! 1. Question countdown (`AskUserQuestionCountdown`) stays singular across chat updates,
//!    preserves selections and custom drafts on same-prompt updates, resets on replacement, and
//!    disappears after answering or dismissing.
//! 2. Recovered question answer in flight on one chat leaves another chat's question usable, and
//!    a failed send frees the first chat's question again.
//! 3. Dismissing a recovered question persists across leaving and reopening the chat (Resume
//!    remains visible, the question stays gone).
//! 4. Quick Chat's Expand hands a live reply to the main window: text that streams while the
//!    handoff runs is kept, the run's approval card is there, the typed draft moves into the main
//!    composer, and the reply settles on done. (React buffers `chat:delta` between
//!    `chat:claimHandoff` and its subscription; Rune's Quick Chat shares the in-process turn
//!    runner, so the same guarantee is asserted through the real Expand path.)
//! 5. A reply that finishes while Expand runs leaves no live handle behind, and leaving the chat
//!    cancels nothing.

use aiden_agent_runtime::effects::{Lane, OperationState, StartOperation};
use aiden_chat_orchestration::interrupted_wait::InterruptedWait;
use aiden_composer_core::ask_user_question::{AskUserQuestion, AskUserQuestionOption, AskUserQuestionPrompt};
use aiden_core::Clock;
use aiden_desktop::quick_chat::view::{EXPAND_MODAL_KEY, INPUT_KEY};
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{CUSTOM_INPUT_KEY, option_key};
use aiden_json::{Object, Value, json};
use aiden_shell_core::route::Route;

fn format_utc_iso(epoch_ms: i64) -> String {
    let total_secs = epoch_ms.div_euclid(1_000);
    let millis = epoch_ms.rem_euclid(1_000);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn create_persisted_chat(app: &mut AppHarness, title: &str) -> String {
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let mut chat_id = String::new();
    app.h.update(|s, _| {
        let ws_id =
            s.workspaces.iter().find(|w| !w.no_workspace).map(|w| w.id.clone()).unwrap_or_else(|| "default".to_owned());
        let chat = s
            .services
            .chats
            .create(aiden_chats::NewChat {
                title: Some(title.to_owned()),
                workspace_id: Some(ws_id),
                ..Default::default()
            })
            .expect("create chat");
        let id = chat.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        let now = s.env.clock.now_ms() as f64;
        s.services
            .chats
            .append_message(
                &id,
                &json!({
                    "id": format!("u-{id}"),
                    "role": "user",
                    "content": format!("Hello from {title}"),
                    "createdAt": now,
                }),
                aiden_chats::AppendMeta::default(),
            )
            .expect("append the seeded message");
        chat_id = id;
        s.reload_chats();
        s.sync();
    });
    chat_id
}

fn seed_interrupted_question(app: &mut AppHarness, chat_id: &str, wait_id: &str) {
    app.h.update(|s, _| {
        s.services.effects.initialize().expect("the effects journal initializes");
        let op_id = format!("op-{wait_id}");
        let op = s
            .services
            .effects
            .start_operation(&StartOperation {
                operation_id: op_id.clone(),
                run_id: format!("run-{wait_id}"),
                session_id: format!("sess-{wait_id}"),
                chat_id: chat_id.to_owned(),
                lane: Lane::Foreground,
                contribution_revision: 0,
            })
            .expect("start operation");
        s.services.effects.finish_operation(&op_id, OperationState::Interrupted).expect("finish interrupted");
        s.services.interrupted_waits.remember(
            chat_id,
            InterruptedWait::Question {
                wait_id: wait_id.to_owned(),
                asked_at: op.started_at + 1.0,
                questions: vec![AskUserQuestion {
                    header: "Database".to_owned(),
                    question: "Which database?".to_owned(),
                    multi_select: false,
                    options: vec![
                        AskUserQuestionOption {
                            label: "SQLite".to_owned(),
                            description: "Local embedded file.".to_owned(),
                        },
                        AskUserQuestionOption {
                            label: "Postgres".to_owned(),
                            description: "Network server.".to_owned(),
                        },
                    ],
                }],
            },
        );
        s.sync();
    });
}

/// Whether the first option of the open questionnaire is pressed (`aria-pressed`, which AccessKit
/// reports as the `checked` state of a toggle button).
fn option_pressed(app: &AppHarness) -> bool {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&app.h.a11y(), &option_key(0, 0))
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .any(|v| v.as_str() == Some("checked"))
}

fn countdown_count(app: &AppHarness) -> usize {
    app.h
        .elements()
        .iter()
        .filter(|e| e.text.as_deref().is_some_and(|t| t.contains("Aiden continues on its own in ")))
        .count()
}

/// ts: question countdown stays singular across chat updates and is removed after answering
#[test]
fn question_countdown_stays_singular_across_chat_updates_and_is_removed_after_answering() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let chat_id = create_persisted_chat(&mut app, "Countdown chat");

    let expires_at = format_utc_iso(app.clock.now_ms() + 180_000);
    let make_prompt = |prompt_id: &str| AskUserQuestionPrompt {
        prompt_id: prompt_id.to_owned(),
        stream_id: format!("stream-{prompt_id}"),
        tool_call_id: format!("call-{prompt_id}"),
        expires_at: Some(expires_at.clone()),
        questions: vec![AskUserQuestion {
            header: "URL".to_owned(),
            question: "Where should the monitor connect?".to_owned(),
            multi_select: false,
            options: vec![AskUserQuestionOption {
                label: "Set later".to_owned(),
                description: "Use a placeholder for now.".to_owned(),
            }],
        }],
    };

    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: chat_id.clone() });
        s.turns.pending_questions.insert(chat_id.clone(), make_prompt("question-1"));
        s.sync();
    });
    app.wait_until("countdown visible once", |a| countdown_count(a) == 1);
    assert!(app.has_text_containing("Aiden continues on its own in 3:00"), "the countdown starts at the deadline");
    // `AskUserQuestionCountdown` owns a one-second tick: time passing alone moves it.
    app.clock.advance(2_000);
    app.wait_until("the countdown ticks", |a| a.has_text_containing("Aiden continues on its own in 2:58"));
    assert_eq!(countdown_count(&app), 1);

    // Offscreen screenshot (scratch profile) when AIDEN_SNAP_DIR is set, once the onboarding exit
    // and the route change have finished animating.
    let snap_env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    if let Some(dir) = snap_env.get("AIDEN_SNAP_DIR") {
        for _ in 0..90 {
            app.pump();
        }
        let _ = app.h.snap_to(std::path::Path::new(dir).join("question-countdown.png"));
    }

    // Select "Set later" and run 6 chat updates: countdown stays singular and selection stays pressed.
    app.click_key(&option_key(0, 0));
    for _ in 0..6 {
        app.h.update(|s, _| s.sync());
        app.pump();
        assert_eq!(countdown_count(&app), 1, "A chat update must not append another countdown");
        assert!(option_pressed(&app), "Updates preserve the selected answer");
    }

    // Submit the answer: countdown and questionnaire disappear.
    app.click_button("Submit");
    app.wait_until("countdown removed after answering", |a| countdown_count(a) == 0);
    assert!(app.button("Close questionnaire").is_none());

    // A later question starts with one countdown and resets selection; custom draft survives updates.
    app.h.update(|s, _| {
        s.turns.pending_questions.insert(chat_id.clone(), make_prompt("question-2"));
        s.sync();
    });
    app.wait_until("second question countdown visible once", |a| countdown_count(a) == 1);
    assert!(!option_pressed(&app), "A new prompt resets the selection");

    app.click_button("Type your own answer");
    app.h.focus(CUSTOM_INPUT_KEY);
    app.h.type_text("https://monitor.local");
    app.pump();
    app.h.update(|s, _| s.sync());
    app.pump();
    assert_eq!(countdown_count(&app), 1);
    assert_eq!(
        app.state().composer.question.custom_drafts.get(&0).map(|e| e.text.as_str()),
        Some("https://monitor.local"),
        "Updates preserve a typed custom answer"
    );

    // Replacing with question-3 keeps one countdown, clears the custom draft, and dismissing removes it.
    app.h.update(|s, _| {
        s.turns.pending_questions.insert(chat_id.clone(), make_prompt("question-3"));
        s.sync();
    });
    app.pump();
    assert_eq!(countdown_count(&app), 1, "Replacing an open prompt removes the old countdown");
    assert!(!app.state().composer.question.custom_open, "A replacement prompt does not inherit the custom draft");
    assert!(!option_pressed(&app));

    app.click_button("Close questionnaire");
    app.wait_until("countdown removed after dismiss", |a| countdown_count(a) == 0);
}

/// ts: a recovered answer still sending in one chat leaves another chat's question usable
#[test]
fn a_recovered_answer_still_sending_in_one_chat_leaves_another_chats_question_usable() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let chat_a = create_persisted_chat(&mut app, "Chat A");
    let chat_b = create_persisted_chat(&mut app, "Chat B");
    seed_interrupted_question(&mut app, &chat_a, "wait-chat-a");
    seed_interrupted_question(&mut app, &chat_b, "wait-chat-b");

    // Hold chat A's recovered answer in flight.
    app.h.update(|s, _| {
        s.turns.hold_recovered_answer_chats.insert(chat_a.clone());
        s.navigate(Route::Chat { chat_id: chat_a.clone() });
        s.sync();
    });
    app.wait_until("chat A recovered question visible", |a| a.has_text_containing("Which database?"));
    app.click_key(&option_key(0, 0));
    app.click_button("Submit");
    app.pump();
    assert!(app.state().composer.question.submitting, "chat A answer is in flight");

    // Navigate to chat B: its question must stay usable (Close questionnaire not disabled).
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: chat_b.clone() });
        s.sync();
    });
    app.wait_until("chat B recovered question visible", |a| a.has_text_containing("Which database?"));
    assert!(app.button("Close questionnaire").is_some(), "chat B close button");
    assert!(!app.is_disabled("button", "Close questionnaire"), "Chat B must not inherit chat A's pending answer");

    // Reject chat A's append and return to chat A: its question is usable again.
    app.h.update(|s, _| {
        aiden_desktop::turns::interrupted::finish_held_recovered_answer(s, &chat_a, "wait-chat-a", false);
        s.navigate(Route::Chat { chat_id: chat_a.clone() });
        s.sync();
    });
    app.pump();
    assert!(app.button("Close questionnaire").is_some(), "chat A close button");
    assert!(!app.is_disabled("button", "Close questionnaire"), "a failed answer frees chat A's question again");
}

/// ts: a dismissed recovered question stays gone when the chat opens again
#[test]
fn a_dismissed_recovered_question_stays_gone_when_the_chat_opens_again() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let chat_a = create_persisted_chat(&mut app, "Chat A");
    let chat_other = create_persisted_chat(&mut app, "Chat Other");
    seed_interrupted_question(&mut app, &chat_a, "wait-chat-a");

    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: chat_a.clone() });
        s.sync();
    });
    app.wait_until("recovered question visible", |a| a.has_text_containing("Which database?"));

    app.click_button("Close questionnaire");
    app.wait_until("recovered question dismissed", |a| !a.has_text_containing("Which database?"));

    // Leave the chat and come back: Resume is offered and the dismissed question stays gone.
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: chat_other.clone() });
        s.sync();
    });
    app.pump();
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: chat_a.clone() });
        s.sync();
    });
    app.wait_until("Resume button visible after reopening", |a| a.button("Resume").is_some());
    assert!(!app.has_text_containing("Which database?"), "dismissed recovered question stays gone");
}

fn open_quick_chat(app: &mut AppHarness) {
    app.h.update(|s, _| {
        assert!(
            aiden_desktop::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Command),
            "quickChat:toggle must open Quick Chat"
        );
    });
    app.pump();
    assert!(app.quick_chat_visible(), "Quick Chat window is open");
}

fn quick_chat_send(app: &mut AppHarness, text: &str) {
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text(text);
    app.quick_chat.press("Enter");
    app.pump();
}

fn qc_text(app: &AppHarness) -> String {
    app.quick_chat.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

fn quick_chat_id(app: &AppHarness) -> String {
    app.quick_chat_state().chat.as_ref().expect("Quick Chat has a chat").id.clone()
}

fn chat_was_cancelled(app: &AppHarness, chat_id: &str) -> bool {
    app.state()
        .services
        .effects
        .operations_by_chat(chat_id)
        .unwrap_or_default()
        .iter()
        .any(|op| op.state == OperationState::AppCancelled)
}

/// ts: ChatPane claims a pending desktop handoff, replays gap deltas, renders approval, and settles on done
#[test]
fn chat_pane_claims_a_pending_desktop_handoff_replays_gap_deltas_renders_approval_and_settles_on_done() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    // A live reply in Quick Chat, with a follow-up draft typed while it streams.
    let prompt = "Stream from floating, then expand";
    let stream = app.provider.enqueue_streamed_reply(prompt).expect("streamed reply");
    open_quick_chat(&mut app);
    quick_chat_send(&mut app, prompt);
    stream.push("Streaming from floating");
    app.wait_until("Quick Chat streams", |a| qc_text(a).contains("Streaming from floating"));
    let chat_id = quick_chat_id(&app);
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("Follow-up draft from floating");

    // A delta lands while Expand hands the chat over; the main window must keep it.
    stream.push(" and gap text");
    assert!(app.quick_chat.click(EXPAND_MODAL_KEY), "Expand");
    app.pump();
    assert!(!app.quick_chat_visible(), "Quick Chat hides after the handoff");
    assert_eq!(app.state().open_chat_id(), Some(chat_id.as_str()), "the main window opens the handed-off chat");
    app.wait_until("handed-off streaming text + gap delta visible", |a| {
        a.has_text_containing("Streaming from floating and gap text")
    });
    assert_eq!(app.state().composer.edit.text, "Follow-up draft from floating", "the draft moves to the main composer");
    assert!(app.state().turns.live.contains_key(&chat_id), "the run keeps going in the main window");

    stream.push("!");
    stream.finish(false);
    app.wait_until("settled handoff", |a| {
        !a.state().turns.live.contains_key(&chat_id) && a.has_text_containing("Streaming from floating and gap text!")
    });
    assert!(!chat_was_cancelled(&app, &chat_id), "the handoff never cancels the run");

    // A run parked on an approval in Quick Chat shows its card in the main window after Expand.
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("Ask mode saved");
    });
    let approval_prompt = "Run the tests from floating";
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("true"));
    arguments.insert("description", Value::from("Run npm test"));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: approval_prompt.to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
            final_text: "Tests ran.".to_owned(),
        })
        .expect("tool scenario");
    open_quick_chat(&mut app);
    quick_chat_send(&mut app, approval_prompt);
    // Rune's Quick Chat has no approval card yet (see R-misc3 report); the run is parked once the
    // scenario has issued `run_command` and nothing has answered it.
    app.wait_until("the approval parks the Quick Chat run", |_| {
        let state = scenario.state();
        state.issued_tool_names == ["run_command"] && state.results.is_empty()
    });
    let approval_chat = quick_chat_id(&app);
    assert!(app.quick_chat.click(EXPAND_MODAL_KEY), "Expand");
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some(approval_chat.as_str()));
    app.wait_until("the approval card in the main window", |a| a.button("Allow once").is_some());
    assert!(app.has_text_containing("Run npm test"), "expected pending approval card");
    app.click_button("Allow once");
    app.wait_for_reply("Tests ran.");
    assert_eq!(scenario.state().issued_tool_names, ["run_command"]);
    assert!(!app.state().turns.live.contains_key(&approval_chat));
}

/// ts: ChatPane buffered chat:done during claimHandoff does not leave a stale handle on route departure
#[test]
fn chat_pane_buffered_chat_done_during_claim_handoff_does_not_leave_a_stale_handle_on_route_departure() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let chat_other = create_persisted_chat(&mut app, "Other chat");

    let prompt = "Finish while expanding";
    let stream = app.provider.enqueue_streamed_reply(prompt).expect("streamed reply");
    open_quick_chat(&mut app);
    quick_chat_send(&mut app, prompt);
    stream.push("Finished");
    app.wait_until("Quick Chat streams", |a| qc_text(a).contains("Finished"));
    let chat_id = quick_chat_id(&app);

    // The reply completes while Expand runs.
    stream.push(" during claim gap!");
    stream.finish(false);
    assert!(app.quick_chat.click(EXPAND_MODAL_KEY), "Expand");
    app.pump();
    app.wait_until("settled gap done text visible", |a| {
        a.has_text_containing("Finished during claim gap!") && !a.state().turns.live.contains_key(&chat_id)
    });
    assert!(app.state().turns.live.is_empty(), "an already-settled handoff leaves no live handle");

    // Leaving the chat: no stale handle and nothing cancelled.
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: chat_other.clone() });
        s.sync();
    });
    app.pump();
    assert!(app.state().turns.live.is_empty());
    assert!(!chat_was_cancelled(&app, &chat_id), "route departure cancels nothing");
}
