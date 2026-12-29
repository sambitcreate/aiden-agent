//! port-of: tests/e2e/subagent-helper-chat.spec.ts

use std::path::Path;

use aiden_desktop::subagents_ui::{
    ENVIRONMENT_SUBAGENTS_PANEL_KEY, EXPANDED_HELPER_CHAT_KEY, EXPANDED_HELPER_HEADING_KEY, HELPER_EXPAND_BTN_KEY,
};
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(Path::new(&dir).join(name)));
    }
}

/// ts: a helper row in the chat card opens that helper's chat in the side panel
#[test]
fn a_helper_row_in_the_chat_card_opens_that_helpers_chat_in_the_side_panel() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    // Wide enough that the Environment panel docks beside the chat (the main pane is at least
    // 1040 points) rather than floating over the expanded helper chat's footer.
    app.resize((1440.0, 900.0));

    // One scout whose reply the test holds open, so it is still running when opened.
    let child = app.provider.enqueue_streamed_reply("E2E helper chat child task").expect("enqueue child");
    let prompt = "Helper chat test: ask one scout to look at the notes.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [{ "role": "scout", "label": "Read the notes", "task": "E2E helper chat child task" }]
                })),
            }],
            final_text: "The scout reported back.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    child.push("Reading the notes folder now.");

    app.wait_until("helper row visible", |a| a.starting_with("button", "Open Read the notes.").is_some());
    app.click_starting("button", "Open Read the notes.");

    app.wait_until("helper chat visible in side panel", |a| {
        a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some()
            && a.role("article", "Read the notes").is_some()
            && a.has_text_containing("Reading the notes folder")
    });
    assert!(app.has_text_containing("E2E helper chat child task"));
    assert!(app.has_text_containing("Running"));
    assert!(app.button("Stop Read the notes").is_some());
    snap(&mut app, "subagent-helper-panel.png");

    // Expand fills the main pane and hides the composer; Back / Esc returns to main chat.
    app.click_button("Expand");
    app.wait_until("expanded helper chat visible", |a| a.h.by_key(EXPANDED_HELPER_CHAT_KEY).is_some());
    assert!(app.button("Send message").is_none(), "composer must be hidden while helper is expanded");
    assert!(app.role("heading", "Showing in the main chat").is_some());
    assert!(app.has_text_containing("\u{201c}Read the notes\u{201d} is open in the main chat."));
    snap(&mut app, "subagent-helper-expanded.png");

    // Only the expanded pane has "Back to main chat" (none in the side panel).
    assert_eq!(app.all("button").iter().filter(|n| n.name() == Some("Back to main chat")).count(), 1);
    app.click_button("Back to main chat");
    app.wait_until("collapsed back to main chat", |a| a.h.by_key(EXPANDED_HELPER_CHAT_KEY).is_none());
    assert!(app.h.by_key(COMPOSER_INPUT_KEY).is_some());
    assert_eq!(app.h.focused().as_deref(), Some(HELPER_EXPAND_BTN_KEY));

    // Re-expand via keyboard Enter -> heading is focused -> Esc returns focus to Expand button.
    app.press("Enter");
    app.pump();
    assert!(app.h.by_key(EXPANDED_HELPER_CHAT_KEY).is_some());
    assert_eq!(app.h.focused().as_deref(), Some(EXPANDED_HELPER_HEADING_KEY));
    app.press("Escape");
    app.pump();
    assert!(app.h.by_key(EXPANDED_HELPER_CHAT_KEY).is_none());
    assert!(app.h.by_key(COMPOSER_INPUT_KEY).is_some());
    assert_eq!(app.h.focused().as_deref(), Some(HELPER_EXPAND_BTN_KEY));

    // When the scout finishes, its chat stays and says it is done.
    child.push(" The notes are fine.");
    child.finish(false);
    app.wait_until("parent settles", |a| a.has_text_containing("The scout reported back."));
    assert!(scenario.state().error.is_none());
    assert!(app.has_text_containing("The notes are fine."));
    assert!(app.has_text_containing("Done"));
    assert!(app.starting_with("button", "Stop ").is_none());

    // Clicking "Follow up" seeds the composer with "Follow up with Read the notes (run-...): " and focuses it.
    app.click_button("Follow up");
    app.pump();
    let seeded = app.state().composer.edit.text.clone();
    assert!(seeded.contains("Follow up with Read the notes (run-"), "unexpected composer seed: {seeded}");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));

    let run_id = app.state().open_chat_subagent_views().first().map(|v| v.run_id.clone()).expect("saved run id");

    // Close the environment panel, expand saved findings in transcript card, then send a follow-up using previousRunId.
    app.click_button("Close environment panel");
    app.pump();
    let findings = format!("subagent-findings-toggle:{run_id}");
    app.wait_until("saved findings toggle", |a| a.h.by_key(&findings).is_some());
    app.click_key(&findings);
    app.wait_until("saved findings open", |a| a.has_text_containing("The notes are fine."));

    let question = format!("{seeded}Which notes did you inspect?");
    let next_task = "E2E continue this scout with the earlier note";
    let next_child = app.provider.enqueue_streamed_reply(next_task).expect("enqueue next child");
    let follow_up = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: question.clone(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "tasks": [{ "role": "scout", "label": "Read the notes", "task": next_task, "previousRunId": run_id }]
                })),
            }],
            final_text: "The same scout answered the follow-up.".to_owned(),
        })
        .expect("enqueue follow_up");

    app.send_with_button(&question);
    next_child.push("I inspected the earlier notes.");
    next_child.finish(false);
    app.wait_until("follow-up settled", |a| {
        a.all("text").into_iter().any(|n| {
            n.name().is_some_and(|raw| {
                let cleaned: String =
                    raw.chars().filter(|c| !matches!(c, '\u{2066}' | '\u{2067}' | '\u{2068}' | '\u{2069}')).collect();
                cleaned.contains("The same scout answered the follow-up.")
            })
        })
    });
    let fu_snap = follow_up.state();
    assert_eq!(fu_snap.results.len(), 1);
    assert!(aiden_json::to_string(&fu_snap.results[0].1).contains("I inspected the earlier notes."));

    // Verify previousRunId replayed prior assistant turn into the follow-up child request.
    let replayed = app.provider.requests().into_iter().any(|req| {
        let Some(messages) = req.body.get("messages").and_then(Value::as_array) else { return false };
        let has_next = messages.iter().any(|m| {
            m.get("role").and_then(Value::as_str) == Some("user")
                && aiden_json::to_string(m.get("content").unwrap_or(&Value::Null)).contains(next_task)
        });
        let has_prior = messages.iter().any(|m| {
            m.get("role").and_then(Value::as_str) == Some("assistant")
                && aiden_json::to_string(m.get("content").unwrap_or(&Value::Null)).contains("The notes are fine.")
        });
        has_next && has_prior
    });
    assert!(replayed, "follow-up child request must replay prior assistant turn from previousRunId");
}

/// ts: the parent answers a steer while a scout works, then receives the scout's actual report
#[test]
fn the_parent_answers_a_steer_while_a_scout_works_then_receives_the_scouts_actual_report() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    std::fs::write(app.workspace_dir().join("appendix.md"), "seven\n").expect("write appendix.md");
    let prompt = "Delegate a check of the build notes.";
    let task = "E2E hold scout while the main chat answers";
    let steer = "Show me a quick status while the scout works.";
    let child = app.provider.enqueue_streamed_reply(task).expect("enqueue held child");
    let fast_task = "E2E check the notes index first";
    let fast_scout = app.provider.enqueue_streamed_reply(fast_task).expect("enqueue fast scout");
    let _orig = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [
                        { "role": "scout", "label": "Notes index", "task": fast_task },
                        { "role": "scout", "label": "Build notes", "task": task }
                    ]
                })),
            }],
            final_text: "The original turn settled.".to_owned(),
        })
        .expect("enqueue original scenario");
    let status = app.provider.enqueue_streamed_reply(steer).expect("enqueue steer status reply");
    let final_text = "The build notes check is complete.";
    let _post_steer = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: steer.to_owned(),
            calls: vec![ScriptedCall {
                name: "read_file".to_owned(),
                arguments: object(aiden_json::json!({ "path": "appendix.md" })),
            }],
            final_text: final_text.to_owned(),
        })
        .expect("enqueue post-steer scenario");

    app.send(prompt);
    fast_scout.push("The notes index lists three appendices.");
    fast_scout.finish(false);

    app.wait_until("held child request reached provider with read_file and without parent prompt", |a| {
        a.provider.requests().into_iter().any(|req| {
            let body = aiden_json::to_string(&req.body);
            body.contains(task) && body.contains("read_file") && !body.contains(prompt)
        })
    });
    // The held child's request reaches the provider from the runner thread, which can be ahead
    // of the app frame that lists the run, so wait for the run like a Playwright locator would.
    app.wait_until("Notes index run listed", |a| {
        a.state().open_chat_subagent_views().iter().any(|v| v.label == "Notes index")
    });
    let index_run =
        app.state().open_chat_subagent_views().into_iter().find(|v| v.label == "Notes index").expect("index run");
    let index_findings = format!("subagent-findings-toggle:{}", index_run.run_id);
    app.wait_until("Notes index findings toggle", |a| a.h.by_key(&index_findings).is_some());
    app.click_key(&index_findings);
    app.wait_until("Notes index findings open", |a| a.has_text_containing("The notes index lists three appendices."));
    app.wait_until("Build notes row visible", |a| a.starting_with("button", "Open Build notes.").is_some());
    assert!(app.button("Follow up with Build notes").is_none());

    // Steer the parent while Build notes is still working, through the composer's mode menu.
    app.fill(COMPOSER_INPUT_KEY, steer);
    app.click_button("Choose message action");
    app.wait_until("the mode menu", |a| a.role("menu", "Choose message action").is_some());
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.pump();
    status.push("I'm waiting for the build scout.");
    status.finish(false);
    app.wait_until("parent answers steer while scout runs", |a| {
        a.all("text").into_iter().any(|n| {
            n.name().is_some_and(|raw| {
                let cleaned: String =
                    raw.chars().filter(|c| !matches!(c, '\u{2066}' | '\u{2067}' | '\u{2068}' | '\u{2069}')).collect();
                cleaned.contains("I'm waiting for the build scout.")
            })
        })
    });

    // Now the held scout finishes with its finding; the parent automatically continues and receives it.
    let finding = "The build notes cite appendix seven.";
    child.push(finding);
    child.finish(false);
    app.wait_until("parent delivers combined final answer", |a| a.has_text_containing(final_text));

    // The report stays in every later request of the reply, not only in the first one.
    let requests = app.provider.requests().into_iter().map(|request| aiden_json::to_string(&request.body));
    let lead: Vec<String> = requests.filter(|body| body.contains(steer)).collect();
    let told = lead.iter().position(|body| body.contains(finding)).expect("the report reached the parent");
    assert!(lead.len() > told + 1, "the parent went on after the report: {told} of {}", lead.len());
    assert!(lead[told..].iter().all(|body| body.contains(finding)), "a later request lost the report");

    let guided_tool_outputs: Vec<String> = app
        .provider
        .requests()
        .into_iter()
        .flat_map(|req| {
            let messages = req.body.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            let has_steer = messages.iter().any(|m| {
                m.get("role").and_then(Value::as_str) == Some("user")
                    && aiden_json::to_string(m.get("content").unwrap_or(&Value::Null)).contains(steer)
            });
            if !has_steer {
                return Vec::new();
            }
            messages
                .into_iter()
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
                .map(|m| aiden_json::to_string(m.get("content").unwrap_or(&Value::Null)))
                .collect()
        })
        .collect();
    assert!(
        guided_tool_outputs.iter().any(|out| out.contains(finding)),
        "steered parent must receive child's actual report in tool output; got {guided_tool_outputs:?}"
    );
}

/// The helper chat's Stop button stops a running foreground scout through the
/// `subagents:manage` control plane: the run settles as stopped, the parent turn
/// still finishes, and no Stop control is left behind.
#[test]
fn stopping_a_running_helper_from_its_chat_settles_it_as_stopped() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.resize((1440.0, 900.0));

    // The child's reply is held open, so the scout is still running when Stop is clicked.
    let child = app.provider.enqueue_streamed_reply("E2E helper stop child task").expect("enqueue child");
    let prompt = "Helper stop test: ask one scout to look at the notes.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [{ "role": "scout", "label": "Read the notes", "task": "E2E helper stop child task" }]
                })),
            }],
            final_text: "The scout was stopped.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    child.push("Reading the notes folder now.");

    app.wait_until("helper row visible", |a| a.starting_with("button", "Open Read the notes.").is_some());
    app.click_starting("button", "Open Read the notes.");
    app.wait_until("running helper with a Stop control", |a| {
        a.has_text_containing("Reading the notes folder") && a.button("Stop Read the notes").is_some()
    });

    app.click_button("Stop Read the notes");
    app.wait_until("helper stopped and parent settled", |a| {
        a.has_text_containing("The scout was stopped.")
            && a.state().open_chat_subagent_views().iter().any(|v| v.label == "Read the notes" && v.terminal)
    });
    let views = app.state().open_chat_subagent_views();
    let stopped = views.iter().find(|v| v.label == "Read the notes").expect("helper view");
    assert_eq!(stopped.state, aiden_transcript_core::subagent_view::SubagentViewState::Stopped);
    assert!(scenario.state().error.is_none());
    assert!(app.starting_with("button", "Stop ").is_none(), "no Stop control remains after the helper stopped");
    assert!(!app.has_text_containing("Aiden could not manage this subagent."));

    // "Run again" retries the stopped helper through the same control plane: a new run that
    // names the stopped one as its source, carries the same task and completes.
    let stopped_run_id = stopped.run_id.clone();
    // The retry carries the same task; the first reply is spent, so match on part of it.
    let retry_child = app.provider.enqueue_streamed_reply("helper stop child task").expect("enqueue retry child");
    app.wait_until("Run again available", |a| a.button("Run Read the notes again").is_some());
    app.click_button("Run Read the notes again");
    retry_child.push("Second look: the notes are fine.");
    retry_child.finish(false);
    app.wait_until("retried helper completed", |a| {
        a.state().open_chat_subagent_views().iter().any(|v| {
            v.run_id != stopped_run_id
                && v.state == aiden_transcript_core::subagent_view::SubagentViewState::Completed
                && matches!(
                    &v.snapshot,
                    Some(aiden_subagents::wire::SubagentRunSnapshot::V2(snap))
                        if snap.retry_of_run_id.as_deref() == Some(stopped_run_id.as_str())
                )
        })
    });
    assert!(!app.has_text_containing("Aiden could not manage this subagent."));
}

/// Guidance sent from a running helper's chat goes through the `subagents:manage` control
/// plane to that child: the steer bar clears without an error, and the child's next provider
/// request carries the guidance.
#[test]
fn steering_a_running_helper_from_its_chat_reaches_the_child() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.resize((1440.0, 900.0));

    let child = app.provider.enqueue_streamed_reply("E2E helper steer child task").expect("enqueue child");
    let guidance = "Also check the README before you report.";
    let steered = app.provider.enqueue_streamed_reply(guidance).expect("enqueue steered turn");
    let prompt = "Helper steer test: ask one scout to look at the notes.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [{ "role": "scout", "label": "Read the notes", "task": "E2E helper steer child task" }]
                })),
            }],
            final_text: "The steered scout reported back.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    child.push("Reading the notes folder now.");

    app.wait_until("helper row visible", |a| a.starting_with("button", "Open Read the notes.").is_some());
    app.click_starting("button", "Open Read the notes.");
    app.wait_until("running helper with a steer bar", |a| {
        a.has_text_containing("Reading the notes folder") && a.h.by_key("subagent-steer-input-panel").is_some()
    });

    app.fill("subagent-steer-input-panel", guidance);
    // A settled steer clears the bar (an error would keep the text), which disables Send.
    assert!(!app.is_disabled("button", "Send guidance to Read the notes"));
    app.click_button("Send guidance to Read the notes");
    app.wait_until("steer accepted", |a| a.is_disabled("button", "Send guidance to Read the notes"));
    assert!(!app.has_text_containing("Aiden could not manage this subagent."));

    // The child finishes its current turn, then answers the guidance in its next request.
    child.push(" First pass done.");
    child.finish(false);
    steered.push("README checked as well.");
    steered.finish(false);
    app.wait_until("parent settles", |a| a.has_text_containing("The steered scout reported back."));
    assert!(scenario.state().error.is_none());
    let delivered = app.provider.requests().into_iter().any(|req| {
        let Some(messages) = req.body.get("messages").and_then(Value::as_array) else { return false };
        let has_task = messages.iter().any(|m| aiden_json::to_string(m).contains("E2E helper steer child task"));
        let has_guidance = messages.iter().any(|m| {
            m.get("role").and_then(Value::as_str) == Some("user") && aiden_json::to_string(m).contains(guidance)
        });
        has_task && has_guidance
    });
    assert!(delivered, "the child's next provider request must carry the panel guidance");
}

/// "Detach to background" on a running foreground helper goes through the `subagents:manage`
/// control plane: the parent turn stops waiting for it and the helper continues as a live
/// background run.
#[test]
fn detaching_a_running_helper_from_its_chat_continues_it_in_the_background() {
    use aiden_subagents::wire::{SubagentExecutionModeV2, SubagentRunSnapshot};
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.resize((1440.0, 900.0));

    let child = app.provider.enqueue_streamed_reply("E2E helper detach child task").expect("enqueue child");
    let prompt = "Helper detach test: ask one scout to look at the notes.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [{ "role": "scout", "label": "Read the notes", "task": "E2E helper detach child task" }]
                })),
            }],
            final_text: "The scout moved to the background.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    child.push("Reading the notes folder now.");

    app.wait_until("helper row visible", |a| a.starting_with("button", "Open Read the notes.").is_some());
    app.click_starting("button", "Open Read the notes.");
    app.wait_until("running helper that can detach", |a| {
        a.has_text_containing("Reading the notes folder") && a.button("Detach Read the notes to background").is_some()
    });

    app.click_button("Detach Read the notes to background");
    let background_run = |a: &AppHarness| {
        a.state().open_chat_subagent_views().into_iter().find(|v| {
            matches!(&v.snapshot, Some(SubagentRunSnapshot::V2(s))
                if s.execution == SubagentExecutionModeV2::Background && s.label == "Read the notes")
        })
    };
    app.wait_until("parent settles while the helper runs in the background", |a| {
        a.has_text_containing("The scout moved to the background.") && background_run(a).is_some_and(|v| !v.terminal)
    });
    assert!(scenario.state().error.is_none());
    assert!(!app.has_text_containing("Aiden could not manage this subagent."));
    // The same live child keeps streaming after the parent settled: when its stream ends the
    // background run completes with the child's real answer (TS `detachToBackground` moves the
    // child out of the parent generation, so finishing the turn does not abort it).
    child.push(" The notes are fine.");
    child.finish(false);
    app.wait_until("the detached helper completes in the background", |a| {
        background_run(a).is_some_and(|v| v.terminal)
    });
    let finished = background_run(&app).expect("background run");
    let Some(SubagentRunSnapshot::V2(snapshot)) = &finished.snapshot else { panic!("V2 background snapshot") };
    assert_eq!(
        snapshot.state,
        aiden_subagents::wire::SubagentRunStateV2::Completed,
        "detached run must complete, got {:?} (error {:?})",
        snapshot.state,
        snapshot.error
    );
    assert!(snapshot.error.is_none(), "no error on the completed background run: {:?}", snapshot.error);
    // TS keeps a background run's answer on its lifecycle record (`terminalReport`).
    let store = app.state().services.subagent_tools.run_store_v2.clone().expect("V2 run store");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let record = rt
        .block_on(store.background_list())
        .ok()
        .and_then(|runs| runs.into_iter().find(|r| r.snapshot.run_id == snapshot.run_id))
        .expect("background lifecycle record");
    assert_eq!(record.snapshot.state, aiden_subagents::wire::SubagentRunStateV2::Completed);
    let answer = record.terminal_report.clone().unwrap_or_default();
    assert!(
        answer.contains("Reading the notes folder now.") && answer.contains("The notes are fine."),
        "background result carries the child's real answer, got {answer:?}"
    );
}
