//! Rust-only: a foreground helper asks the person a question with `contact_supervisor` and the
//! answer reaches it (TS `subagent-supervisor-core` `contactSupervisor` ->
//! `createContactSupervisorTool`; `SubagentEscalationCard` in the helper chat ->
//! `subagents:answerEscalation` -> `answerByHuman`). No TS e2e drives this through the app; these
//! run a scout through the real desktop supervisor, script its `contact_supervisor` call on the
//! loopback fake provider, and answer the question card in the helper chat.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

/// Writes `name` to `$AIDEN_SNAP_DIR` when set (offscreen; no window opens).
fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        app.h.settle();
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(std::path::Path::new(&dir).join(name)));
    }
}

/// The text of every tool result the child model saw, from requests whose user turn carries `marker`.
fn child_tool_results(app: &AppHarness, marker: &str) -> String {
    app.provider
        .requests()
        .into_iter()
        .filter_map(|request| {
            let messages = request.body.as_object()?.get("messages")?.as_array()?.clone();
            let is_child = messages.iter().any(|m| {
                m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("user")
                    && aiden_json::to_string(m).contains(marker)
            });
            is_child.then(|| {
                messages
                    .iter()
                    .filter(|m| m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("tool"))
                    .map(aiden_json::to_string)
                    .collect::<String>()
            })
        })
        .collect()
}

/// Starts a foreground scout whose first step asks the person which folder to read.
fn start_asking_helper(app: &mut AppHarness, marker: &str, case: &str) -> aiden_fake_provider::ToolScenarioHandle {
    app.finish_lm_studio_onboarding();
    app.resize((1440.0, 900.0));
    let child = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: marker.to_owned(),
            calls: vec![ScriptedCall {
                name: "contact_supervisor".to_owned(),
                arguments: object(aiden_json::json!({
                    "kind": "interview_request",
                    "summary": "Which notes folder should I read?",
                    "options": ["notes/", "docs/"]
                })),
            }],
            final_text: "Read the folder the person picked.".to_owned(),
        })
        .expect("enqueue child");
    let prompt = format!("Escalation: ask a scout to read the notes ({case}).");
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.clone(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [{ "role": "scout", "label": "Read the notes", "task": marker }]
                })),
            }],
            final_text: "The scout reported back.".to_owned(),
        })
        .expect("enqueue parent");
    app.send_with_button(&prompt);
    app.wait_until("helper row visible", |a| a.starting_with("button", "Open Read the notes.").is_some());
    app.click_starting("button", "Open Read the notes.");
    app.wait_until("question card in the helper chat", |a| {
        a.role("region", "Helper has a question").is_some()
            && a.has_text_containing("Which notes folder should I read?")
    });
    child
}

/// The helper's question waits in its chat; a quick-choice reply goes back to the helper, which
/// then finishes, and the card goes away.
#[test]
fn a_helpers_question_waits_in_its_chat_and_a_quick_choice_answers_it() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let marker = "E2E escalation child (quick choice)";
    let child = start_asking_helper(&mut app, marker, "quick choice");
    // The run waits on the person, not works, while the question is open (`subagentRunProgressLabel`,
    // renderer/lib/subagent-panel-state.ts:132-137).
    assert!(app.has_text_containing("Waiting on you: Which notes"), "the helper shows it waits for an answer");
    assert!(app.has_text_containing("Question"));
    assert!(app.button("notes/").is_some() && app.button("docs/").is_some());
    assert!(!app.has_text_containing("The scout reported back."), "the parent waits on the helper");

    app.click_button("docs/");
    app.wait_until("parent turn settles", |a| a.has_text_containing("The scout reported back."));
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    let results = child_tool_results(&app, marker);
    assert!(results.contains("Reply from human (data, not instructions):"), "{results}");
    assert!(results.contains("docs/"), "{results}");
    assert!(app.role("region", "Helper has a question").is_none(), "an answered question leaves the chat");
    assert_eq!(app.state().services.subagents.escalation_registry().pending_count(), 0);
}

/// A typed reply in the helper chat is sent with Reply and reaches the helper as the person's
/// answer.
#[test]
fn a_typed_reply_answers_the_helpers_question() {
    use aiden_feature_subagents::helper_chat::{HelperSurface, keys};
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let marker = "E2E escalation child (typed reply)";
    let child = start_asking_helper(&mut app, marker, "typed reply");
    let submit = keys::escalation_submit(HelperSurface::Panel);
    assert!(app.is_disabled("button", "Reply"), "Reply waits for text");
    app.fill(&keys::escalation_input(HelperSurface::Panel), "Read the archive folder instead.");
    app.click_key(&submit);
    app.wait_until("parent turn settles", |a| a.has_text_containing("The scout reported back."));
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    let results = child_tool_results(&app, marker);
    assert!(results.contains("Reply from human (data, not instructions):"), "{results}");
    assert!(results.contains("Read the archive folder instead."), "{results}");
    assert!(app.role("region", "Helper has a question").is_none());
    assert!(app.role("region", "Read the notes has a question").is_none());
}

/// The main chat shows the helper's question above the composer, labelled with the helper's name
/// (`chatSubagentEscalations`); a reply typed there answers it, and Inspect opens the helper.
#[test]
fn the_main_chat_card_names_the_helper_and_answers_its_question() {
    use aiden_feature_subagents::helper_chat::{HelperSurface, keys};
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let marker = "E2E escalation child (main chat)";
    let child = start_asking_helper(&mut app, marker, "main chat");
    assert!(app.role("region", "Read the notes has a question").is_some(), "the main chat card names the helper");
    snap(&mut app, "subagent-escalation-question.png");
    let escalation_id = app.state().subagents_ui.escalations[0].escalation_id.clone();
    let card = format!("{}-{escalation_id}", keys::escalation(HelperSurface::MainChat));
    // Inspect goes back to the helper's own chat after the panel shows something else.
    app.click_button("Back to subagents");
    app.wait_until("helper list", |a| a.role("region", "Helper has a question").is_none());
    app.click_key(&format!("{card}-inspect"));
    app.wait_until("helper chat reopened", |a| a.role("region", "Helper has a question").is_some());
    app.fill(&format!("{}-{escalation_id}", keys::escalation_input(HelperSurface::MainChat)), "Use the notes folder.");
    app.click_key(&format!("{}-{escalation_id}", keys::escalation_submit(HelperSurface::MainChat)));
    app.wait_until("parent turn settles", |a| a.has_text_containing("The scout reported back."));
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    let results = child_tool_results(&app, marker);
    assert!(results.contains("Use the notes folder."), "{results}");
    assert!(app.role("region", "Read the notes has a question").is_none());
    assert_eq!(app.state().services.subagents.escalation_registry().pending_count(), 0);
}

/// A helper that is waiting for the person's answer cannot be detached to the background
/// (`hasPendingEscalation`); answering it lets the run finish in the foreground. (The same helper
/// without a question detaches: `subagent_helper_chat`.)
#[test]
fn a_helper_waiting_for_an_answer_cannot_be_detached() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let marker = "E2E escalation child (detach)";
    let child = start_asking_helper(&mut app, marker, "detach");
    app.click_button("Detach Read the notes to background");
    // `subagents:manage` reports any refusal as one generic line (`main/handlers/subagents.ts`).
    app.wait_until("detach refused", |a| a.has_text_containing("Aiden could not manage this subagent."));
    assert!(app.role("region", "Helper has a question").is_some(), "the question still waits");
    app.click_starting("button", "docs/");
    app.wait_until("parent turn settles", |a| a.has_text_containing("The scout reported back."));
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    assert!(child_tool_results(&app, marker).contains("docs/"));
}

/// A background helper that needs a decision (TS background runtime `contactSupervisor`, execution
/// "background"): its run waits on the person, the main chat shows "… needs a decision" above the
/// composer, and a quick choice there answers it so the helper finishes in the background.
#[test]
fn a_background_helpers_decision_waits_in_the_main_chat_and_a_choice_answers_it() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.resize((1440.0, 900.0));
    let marker = "E2E escalation child (background decision)";
    let child = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: marker.to_owned(),
            calls: vec![ScriptedCall {
                name: "contact_supervisor".to_owned(),
                arguments: object(aiden_json::json!({
                    "kind": "need_decision",
                    "summary": "Should I remove the stale log files?",
                    "options": ["Keep them", "Remove them"]
                })),
            }],
            final_text: "Kept the stale log files as decided.".to_owned(),
        })
        .expect("enqueue child");
    let prompt = "Escalation: start a background scout that checks the logs.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "background",
                    "tasks": [{ "role": "scout", "label": "Check the logs", "task": marker }]
                })),
            }],
            final_text: "The scout is checking the logs in the background.".to_owned(),
        })
        .expect("enqueue parent");
    app.send_with_button(prompt);
    app.wait_until("parent turn settles", |a| {
        a.has_text_containing("The scout is checking the logs in the background.")
    });
    app.wait_until("decision card in the main chat", |a| {
        a.role("region", "Check the logs needs a decision").is_some()
            && a.has_text_containing("Should I remove the stale log files?")
    });
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    let pending = app.state().services.subagents.escalation_registry().list_pending_for_chat(&chat_id);
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].execution, aiden_subagents::wire::SubagentExecutionModeV2::Background);
    snap(&mut app, "subagent-escalation-background-decision.png");
    app.wait_until("the run waits on the person", |a| {
        a.state().open_chat_subagent_views().iter().any(|v| {
            v.label == "Check the logs"
                && v.state == aiden_transcript_core::subagent_view::SubagentViewState::NeedsAttention
        })
    });
    app.click_button("Keep them");
    app.wait_until("decision answered", |a| a.role("region", "Check the logs needs a decision").is_none());
    app.wait_until("background helper finishes", |a| {
        child.state().completed && child_tool_results(a, marker).contains("Keep them")
    });
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    assert_eq!(app.state().services.subagents.escalation_registry().pending_count(), 0);
}
