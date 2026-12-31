//! Desktop end-to-end tests for the v0.2 extensions wired into `aiden-desktop`:
//! - `ask_user_question` composer card + `answer_question`
//! - `rpiv-todo` runtime + composer todo panel
//! - `/btw` service + mounted `BtwCard`
//! - `display_image` extension + artifact staging
//! - `AGENTS.md` refresher + truncation notice toast
//! - `advisor` extension declaration on desktop turns

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// A tool-free scripted reply to `prompt`.
fn script_reply(app: &AppHarness, prompt: &str, reply: &str) {
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: Vec::new(),
            final_text: reply.to_owned(),
        })
        .expect("script reply");
}

#[test]
fn ask_user_question_composer_card_answers_and_completes_turn() {
    let mut app = launched();

    let mut args = Object::new();
    args.insert(
        "questions",
        json!([{
            "question": "Which format should we use?",
            "header": "Format",
            "options": [
                { "label": "JSON", "description": "Structured JSON output." },
                { "label": "YAML", "description": "Human-friendly YAML." }
            ]
        }]),
    );
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Ask me about the format".to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: "Using JSON format as requested.".to_owned(),
        })
        .expect("enqueue ask_user_question scenario");

    app.send("Ask me about the format");
    app.wait_until("question composer heading visible", |a| a.role("heading", "Which format should we use?").is_some());

    // Click the first option ("JSON") and submit via the real composer question card.
    app.click_key(&aiden_feature_composer::option_key(0, 0));
    app.pump();
    app.click_button("Submit");

    app.wait_until("ask_user_question scenario completed", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["ask_user_question".to_owned()]);
    let tool_result = state.results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(tool_result.contains("JSON"), "expected chosen option in tool result, got: {tool_result}");
    app.wait_for_reply("Using JSON format as requested.");
    assert!(app.state().composer_snap.question.is_none(), "answered question card must close");
}

/// Stopping a turn that waits on a questionnaire settles it, and its card leaves with the turn.
#[test]
fn stopping_a_turn_closes_its_pending_question_card() {
    let mut app = launched();
    let mut args = Object::new();
    args.insert(
        "questions",
        json!([{
            "question": "Which region should we deploy to?",
            "header": "Region",
            "options": [
                { "label": "EU", "description": "Frankfurt." },
                { "label": "US", "description": "Virginia." }
            ]
        }]),
    );
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Ask me about the region".to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: "Deploying.".to_owned(),
        })
        .expect("enqueue ask_user_question scenario");
    app.send("Ask me about the region");
    app.wait_until("question card", |a| a.role("heading", "Which region should we deploy to?").is_some());
    // The question composer replaces the send/stop control; the Stop Reply command still ends the
    // turn.
    app.h.update(|s, _| s.stop());
    app.pump();
    app.wait_until("question card closed", |a| {
        a.state().composer_snap.question.is_none() && a.role("heading", "Which region should we deploy to?").is_none()
    });
    let _ = scenario;
    assert!(!app.has_text("Deploying."), "a stopped turn never continues past its question");
}

#[test]
fn rpiv_todo_runtime_feeds_the_composer_todo_panel() {
    let mut app = launched();

    let mut args = Object::new();
    args.insert("action", Value::from("create"));
    args.insert("subject", Value::from("Ship desktop extensions"));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Track our extension work".to_owned(),
            calls: vec![ScriptedCall { name: "todo".to_owned(), arguments: args }],
            final_text: "Tracked the task.".to_owned(),
        })
        .expect("enqueue todo scenario");

    app.send("Track our extension work");
    app.wait_until("todo scenario completed", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["todo".to_owned()]);

    app.wait_until("todo snapshot populated on composer", |a| {
        a.state()
            .composer_snap
            .todo
            .as_ref()
            .is_some_and(|snap| snap.tasks.iter().any(|t| t.subject == "Ship desktop extensions"))
    });
    app.wait_until("todo panel announces the task", |a| a.has_text_containing("Task progress: 0 of 1 completed."));
}

/// `loadDurableTodoSnapshot`: a chat's tasks come back from its journal after a relaunch, both
/// in the composer panel and as the state the next `todo` call builds on.
#[test]
fn rpiv_todo_state_replays_from_the_journal_after_relaunch() {
    let mut app = launched();
    let mut args = Object::new();
    args.insert("action", Value::from("create"));
    args.insert("subject", Value::from("Survive a relaunch"));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Track the relaunch work".to_owned(),
            calls: vec![ScriptedCall { name: "todo".to_owned(), arguments: args }],
            final_text: "Tracked it.".to_owned(),
        })
        .expect("enqueue todo scenario");
    app.send("Track the relaunch work");
    app.wait_until("todo scenario completed", |_| scenario.state().completed);
    app.wait_for_reply("Tracked it.");
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();

    let mut app = app.relaunch();
    app.wait_until("the chat reopens", |a| a.state().open_chat_id() == Some(chat_id.as_str()));
    let mut args = Object::new();
    args.insert("action", Value::from("create"));
    args.insert("subject", Value::from("Second task"));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Add another task".to_owned(),
            calls: vec![ScriptedCall { name: "todo".to_owned(), arguments: args }],
            final_text: "Added it.".to_owned(),
        })
        .expect("enqueue second todo scenario");
    app.send("Add another task");
    app.wait_until("second todo scenario completed", |_| scenario.state().completed);
    assert_eq!(scenario.state().error, None);
    app.wait_until("both tasks on the composer", |a| {
        a.state().composer_snap.todo.as_ref().is_some_and(|snap| {
            let subjects: Vec<&str> = snap.tasks.iter().map(|t| t.subject.as_str()).collect();
            subjects == ["Survive a relaunch", "Second task"]
        })
    });
    let snap = app.state().composer_snap.todo.clone().expect("todo snapshot");
    assert_eq!(snap.tasks.iter().map(|t| t.id).collect::<Vec<_>>(), vec![1, 2], "ids continue from the journal");
}

/// The prompt prefix a chat's requests share (system messages, then tool declarations) stays
/// byte-identical from turn to turn and across a relaunch with every desktop extension and a
/// workspace `AGENTS.md` active, and each request extends the one before it.
#[test]
fn extension_turns_keep_the_prompt_prefix_byte_stable_across_turns_and_relaunch() {
    let mut app = launched();
    std::fs::write(app.workspace_dir().join("AGENTS.md"), "Prefer short answers. PREFIX_SENTINEL_7.\n")
        .expect("write AGENTS.md");
    for (prompt, reply) in [("First prefix turn", "Reply one."), ("Second prefix turn", "Reply two.")] {
        script_reply(&app, prompt, reply);
        app.send(prompt);
        app.wait_for_reply(reply);
    }
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    let mut app = app.relaunch();
    app.wait_until("the chat reopens", |a| a.state().open_chat_id() == Some(chat_id.as_str()));
    script_reply(&app, "Third prefix turn", "Reply three.");
    app.send("Third prefix turn");
    app.wait_for_reply("Reply three.");

    let requests = app.provider.requests();
    let chat: Vec<&Value> = requests
        .iter()
        .map(|r| &r.body)
        .filter(|body| aiden_json::to_string(body).contains("PREFIX_SENTINEL_7"))
        .collect();
    assert_eq!(chat.len(), 3, "three chat turns reached the model");
    let tools = |body: &Value| aiden_json::to_string(body.get("tools").expect("tools declared"));
    let messages = |body: &Value| body.get("messages").and_then(Value::as_array).cloned().expect("messages");
    // These are named by `load_tools` (on-demand-tools.ts:33-54 at v0.75.0).
    for tool_name in ["ask_user_question", "load_tools"] {
        assert!(tools(chat[0]).contains(&format!("\"{tool_name}\"")), "{tool_name} is declared");
    }
    for tool_name in ["display_image", "advisor", "todo"] {
        assert!(tools(chat[0]).contains(&format!("- {tool_name}:")), "{tool_name} is offered");
    }
    for pair in chat.windows(2) {
        assert_eq!(tools(pair[0]), tools(pair[1]), "tool declarations are byte-identical");
        let (earlier, later) = (messages(pair[0]), messages(pair[1]));
        assert!(later.len() > earlier.len());
        for (index, message) in earlier.iter().enumerate() {
            assert_eq!(
                aiden_json::to_string(message),
                aiden_json::to_string(&later[index]),
                "message {index} of the earlier request is the later request's prefix"
            );
        }
    }
}

/// v0.75 (#1246): the to-do list, web search and memory wait behind `load_tools` with one line each.
/// The to-do guidance is in no request until its load answers with it, and from then on the chat
/// keeps the tool while the start of the prompt does not move.
#[test]
fn todo_web_search_and_memory_wait_for_a_load_and_the_prompt_start_stays_put() {
    const TODO_GUIDANCE: &str = "at least three distinct, verifiable checkpoints";
    const HELD_BACK: [(&str, &str); 5] = [
        ("todo", "Manage multi-step task checklist (3+ checkpoints)"),
        ("web_search", "Search the web"),
        ("recall_memory", "Search saved memory"),
        ("remember_fact", "Save a memory fact"),
        ("forget_fact", "Delete a memory fact"),
    ];
    let mut app = launched();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "memoryEnabled": true })).expect("memory setting");
        s.reload_settings();
    });
    let search = crate::helper_permissions::web_search::search_service();
    crate::helper_permissions::web_search::turn_on(&mut app, &search, "exa", "anonymous");
    app.pump();
    script_reply(&app, "First on-demand turn", "Reply one.");
    app.send("First on-demand turn");
    app.wait_for_reply("Reply one.");
    let arguments = json!({ "action": "create", "subject": "Ship it" }).as_object().cloned().expect("object");
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Track the on-demand work".to_owned(),
            calls: vec![ScriptedCall { name: "todo".to_owned(), arguments }],
            final_text: "Tracked.".to_owned(),
        })
        .expect("enqueue todo scenario");
    app.send("Track the on-demand work");
    app.wait_until("the todo scenario completed", |_| scenario.state().completed);
    assert_eq!(scenario.state().error, None);
    app.wait_for_reply("Tracked.");
    script_reply(&app, "Third on-demand turn", "Reply three.");
    app.send("Third on-demand turn");
    app.wait_for_reply("Reply three.");

    let chat: Vec<Value> = app
        .provider
        .requests()
        .into_iter()
        .map(|request| request.body)
        .filter(|body| {
            let text = aiden_json::to_string(body);
            text.contains("\"load_tools\"") && text.contains("First on-demand turn")
        })
        .collect();
    // One request, then the load, the call and the answer, then one more.
    assert_eq!(chat.len(), 5);
    let functions = |body: &Value| -> Vec<Object> {
        let tools = body.get("tools").and_then(Value::as_array).expect("tools");
        tools.iter().filter_map(|tool| tool.get("function").and_then(Value::as_object).cloned()).collect()
    };
    let field = |function: &Object, key: &str| function.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let names = |body: &Value| functions(body).iter().map(|function| field(function, "name")).collect::<Vec<_>>();
    let system = |body: &Value| -> String {
        let messages = body.get("messages").and_then(Value::as_array).expect("messages");
        let role = |message: &&Value| message.get("role").and_then(Value::as_str) == Some("system");
        messages.iter().take_while(role).map(aiden_json::to_string).collect()
    };

    let first = functions(&chat[0]);
    let loader = first.iter().find(|function| field(function, "name") == "load_tools").expect("load_tools");
    for (name, line) in HELD_BACK {
        assert!(!names(&chat[0]).contains(&name.to_owned()), "{name} waits");
        let entry = format!("- {name}: {line}");
        assert!(field(loader, "description").lines().any(|listed| listed == entry), "{entry}");
    }
    assert!(!aiden_json::to_string(&chat[0]).contains(TODO_GUIDANCE), "guidance comes with the load");
    // Memory has no guidance of its own to load, so the prompt says when to save.
    assert!(system(&chat[0]).contains("save each rule and decision with remember_fact"), "{}", system(&chat[0]));

    assert_eq!(names(&chat[1]), names(&chat[0]));
    assert!(aiden_json::to_string(&chat[2]).contains(TODO_GUIDANCE), "the load explains the tool");
    let mut loaded = names(&chat[0]);
    loaded.push("todo".to_owned());
    for (index, body) in chat.iter().enumerate() {
        assert_eq!(system(body), system(&chat[0]), "request {index}: the prompt does not move");
        if index >= 2 {
            assert_eq!(names(body), loaded, "request {index}: the loaded tool is added at the end and kept");
        }
    }
}

/// An `AGENTS.md` edit mid-chat changes only the instructions block: the base prompt and every
/// earlier message keep their bytes, so the turn's cached prefix misses at most once (the file,
/// not the head, is what changed).
#[test]
fn an_agents_md_edit_mid_chat_extends_the_cached_prefix_at_its_tail() {
    let mut app = launched();
    std::fs::write(app.workspace_dir().join("AGENTS.md"), "Use tabs. AGENTS_V1_SENTINEL.\n").expect("write AGENTS.md");
    for (prompt, reply) in [("First agents turn", "Reply one."), ("Second agents turn", "Reply two.")] {
        script_reply(&app, prompt, reply);
        app.send(prompt);
        app.wait_for_reply(reply);
    }
    std::fs::write(app.workspace_dir().join("AGENTS.md"), "Use spaces. AGENTS_V2_SENTINEL.\n").expect("edit AGENTS.md");
    script_reply(&app, "Third agents turn", "Reply three.");
    app.send("Third agents turn");
    app.wait_for_reply("Reply three.");

    let requests = app.provider.requests();
    let chat: Vec<&Value> = requests
        .iter()
        .map(|r| &r.body)
        .filter(|body| {
            let text = aiden_json::to_string(body);
            text.contains("AGENTS_V1_SENTINEL") || text.contains("AGENTS_V2_SENTINEL")
        })
        .collect();
    assert_eq!(chat.len(), 3, "three agents turns reached the model");
    let system = |body: &Value| {
        body.get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| messages.first())
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .expect("the leading system message")
            .to_owned()
    };
    let messages = |body: &Value| body.get("messages").and_then(Value::as_array).cloned().expect("messages");
    let base = |text: &str| aiden_chat_orchestration::generation::without_agents_instructions(text);

    // Before the edit the head is byte-stable, as it always is.
    assert_eq!(system(chat[0]), system(chat[1]));
    assert!(system(chat[0]).contains("AGENTS_V1_SENTINEL"));
    // After the edit the head's base prompt is unchanged; only the instructions block differs.
    assert_eq!(base(&system(chat[1])), base(&system(chat[2])));
    assert!(system(chat[2]).contains("AGENTS_V2_SENTINEL"));
    assert!(!system(chat[2]).contains("AGENTS_V1_SENTINEL"), "the stale instructions are gone");
    // Every message after the system block is an exact prefix extension of the previous turn.
    let before = messages(chat[1]);
    let after = messages(chat[2]);
    assert!(after.len() > before.len());
    for index in 1..before.len() {
        assert_eq!(
            aiden_json::to_string(&after[index]),
            aiden_json::to_string(&before[index]),
            "message {index} of the earlier request is the later request's prefix"
        );
    }
}

#[test]
fn btw_slash_command_streams_answer_into_btw_card_and_closes() {
    let mut app = launched();
    app.send("First message in chat");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    app.provider
        .answer_tool_free_completions("What is the quick side answer?", "Here is the quick side answer.", Some(1))
        .expect("script btw completion");

    app.send("/btw What is the quick side answer?");
    app.wait_until("btw answer rendered in BtwCard", |a| a.has_text_containing("Here is the quick side answer."));

    // It counts in Usage and spending, as a side question.
    let usage = app.paths().user_data.join("usage.json");
    app.wait_until("the side question is in the usage", |_| {
        std::fs::read_to_string(&usage).is_ok_and(|text| text.contains("\"btw\""))
    });

    app.click_key(aiden_feature_composer::BTW_CLOSE_KEY);
    app.pump();
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    assert!(app.state().turns.btw.view_for(&chat_id).is_none(), "Close button must dismiss BtwCard");
}

/// `btw-runtime`'s busy check: a chat that is still answering takes no side question.
#[test]
fn a_side_question_waits_until_the_chat_has_answered() {
    let mut app = launched();
    app.send("First message in chat");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.provider.hold_completions();
    app.send("Second message in chat");
    app.wait_until("the reply is running", |a| a.role("button", "Stop generating").is_some());

    app.with_app(|s| aiden_desktop::turns::btw::start_btw_from_slash(s, "What is the quick side answer?"));
    app.wait_until("the refusal", |a| {
        a.has_text_containing("Finish the current response before asking a side question.")
    });
    assert_eq!(app.state().composer.edit.text, "/btw What is the quick side answer?");
    let asked = |r: &aiden_fake_provider::CapturedRequest| format!("{:?}", r.body).contains("quick side answer");
    assert!(!app.provider.requests().iter().any(asked), "nothing was asked");
    app.provider.release_completions();
}

#[test]
fn display_image_extension_stages_workspace_png_through_real_turn() {
    let mut app = launched();
    let ws_root = app.workspace_dir().to_path_buf();
    // Valid 1x1 PNG image.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00,
        0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18,
        0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    std::fs::write(ws_root.join("chart.png"), PNG_1X1).expect("write chart.png");

    let mut args = Object::new();
    args.insert("path", Value::from("chart.png"));
    args.insert("alt", Value::from("Sample chart"));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Show me the chart".to_owned(),
            calls: vec![ScriptedCall { name: "display_image".to_owned(), arguments: args }],
            final_text: "Displayed the chart.".to_owned(),
        })
        .expect("enqueue display_image scenario");

    app.send("Show me the chart");
    app.wait_until("display_image scenario completed", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["display_image".to_owned()]);
    let tool_result = state.results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(
        !tool_result.contains("not available") && !tool_result.contains("outside the workspace"),
        "unexpected display_image tool error: {tool_result}"
    );
    app.wait_for_reply("Displayed the chart.");

    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    let saved_chat = app.state().services.chats.get(&chat_id).expect("read chat").expect("chat exists");
    let assistant = saved_chat
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|msgs| msgs.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("assistant")))
        .expect("saved assistant message");
    let saved_attachments =
        assistant.get("attachments").and_then(Value::as_array).expect("assistant reply has attachments");
    assert_eq!(saved_attachments.len(), 1, "expected 1 displayed image on saved reply");
    let saved_name = saved_attachments[0].get("name").and_then(Value::as_str).expect("attachment name").to_owned();
    assert_eq!(saved_attachments[0].get("mimeType").and_then(Value::as_str), Some("image/png"));
    // The reply records which call displayed the image, at the renderer-safe public id.
    let placements = assistant
        .get("imagePlacements")
        .and_then(Value::as_array)
        .expect("the saved reply records where its image was displayed");
    assert_eq!(placements.len(), 1);
    assert_eq!(
        placements[0].get("attachmentId").and_then(Value::as_str),
        saved_attachments[0].get("id").and_then(Value::as_str)
    );
    let display_calls: Vec<&str> = assistant
        .get("timeline")
        .and_then(|t| t.get("steps"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|step| step.get("toolName").and_then(Value::as_str) == Some("display_image"))
        .filter_map(|step| step.get("toolCallId").and_then(Value::as_str))
        .collect();
    assert!(
        display_calls.contains(&placements[0].get("toolCallId").and_then(Value::as_str).unwrap_or_default()),
        "the placement names the display_image step, got {display_calls:?}"
    );
    assert!(
        !app.state().services.display_image_artifacts.has_pending(&chat_id).unwrap_or(true),
        "committed display-image artifacts must be removed from the staging store"
    );
    app.wait_until("displayed image renders in transcript", |a| a.role("image", &saved_name).is_some());

    let mut app = app.relaunch();
    app.wait_until("chat reopens after relaunch", |a| a.state().open_chat_id() == Some(chat_id.as_str()));
    app.wait_until("displayed image renders in transcript after relaunch", |a| a.role("image", &saved_name).is_some());
}

#[test]
fn agents_md_refresher_injects_instructions_and_surfaces_oversized_notice() {
    let mut app = launched();
    let ws_root = app.workspace_dir().to_path_buf();
    // Write an AGENTS.md > 16 KiB so both injection and the truncation notice fire.
    let mut content = String::from("Always greet with AGENTS_SENTINEL_42.\n");
    while content.len() <= 17_000 {
        content.push_str("Additional workspace instruction line for truncation test.\n");
    }
    std::fs::write(ws_root.join("AGENTS.md"), &content).expect("write oversized AGENTS.md");

    app.send("Hello with AGENTS.md");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    let sent_bodies: String =
        app.provider.requests().into_iter().map(|r| aiden_json::to_string(&r.body)).collect::<Vec<_>>().join("\n");
    assert!(sent_bodies.contains("AGENTS_SENTINEL_42"), "workspace AGENTS.md content must reach the model request");
    app.wait_until("AGENTS truncation notice toast shown", |a| {
        a.state().live_toasts().iter().any(|t| t.contains("This workspace's AGENTS.md"))
    });
}

#[test]
fn advisor_extension_is_declared_on_desktop_turns_with_candidates() {
    let mut app = launched();
    app.send("Check declared tools");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    // `advisor` waits behind `load_tools` until the model loads it (main/services/on-demand-tools.ts:33).
    let listed = app.provider.requests().into_iter().any(|r| {
        r.body.get("tools").and_then(Value::as_array).is_some_and(|tools| {
            tools.iter().filter_map(|t| t.get("function")).any(|f| {
                f.get("name").and_then(Value::as_str) == Some("load_tools")
                    && f.get("description").and_then(Value::as_str).is_some_and(|text| text.contains("- advisor:"))
            })
        })
    });
    assert!(listed, "desktop turn with ready provider candidates must offer the advisor tool");
}

#[test]
fn advisor_consultation_records_usage_in_the_desktop_usage_ledger() {
    // Without chat titles: the title request is also tool-free and carries the same prompt, so it
    // would take the one scripted advisor completion.
    let mut app =
        AppHarness::launch(Options { chat_titles: false, ..Options::default().with_workspace("Aiden E2E workspace") });
    app.finish_lm_studio_onboarding();
    let (provider_id, model_id) = {
        let p = app
            .state()
            .services
            .providers
            .all()
            .into_iter()
            .find(|p| p.id == "custom:lmstudio")
            .expect("configured lmstudio provider");
        let model = p.default_model.clone().or_else(|| p.models.first().cloned()).expect("configured model");
        (p.id, model)
    };

    app.provider
        // The review's own request ends with this instruction; the chat's prompt is further back,
        // behind the step that loaded `advisor` (main/services/on-demand-tools.ts:33).
        .answer_tool_free_completions(
            "Please advise on the executor's situation above.",
            "Proceed with a canary deployment first.",
            Some(1),
        )
        .expect("script advisor completion");

    let mut args = Object::new();
    args.insert("providerId", Value::from(provider_id.as_str()));
    args.insert("modelId", Value::from(model_id.as_str()));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Review the rollout plan".to_owned(),
            calls: vec![ScriptedCall { name: "advisor".to_owned(), arguments: args }],
            final_text: "Following the advisor guidance, we will start with a canary.".to_owned(),
        })
        .expect("enqueue advisor scenario");

    app.send("Review the rollout plan");
    app.wait_until("advisor scenario completed", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["advisor".to_owned()]);
    let tool_result = state.results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(tool_result.contains("canary deployment"), "expected advisor guidance in tool result, got: {tool_result}");
    app.wait_for_reply("Following the advisor guidance, we will start with a canary.");

    let usage_path = app.paths().user_data.join("usage.json");
    app.wait_until("advisor usage persisted to usage.json", |_| {
        std::fs::read_to_string(&usage_path).is_ok_and(|raw| raw.contains("\"advisor\""))
    });
    let raw = std::fs::read_to_string(&usage_path).expect("read usage.json");
    let doc = aiden_json::parse(&raw).expect("parse usage.json");
    let buckets = doc.get("buckets").and_then(Value::as_array).expect("usage buckets");
    let advisor_requests: f64 = buckets
        .iter()
        .filter(|b| b.get("source").and_then(Value::as_str) == Some("advisor"))
        .filter(|b| b.get("providerId").and_then(Value::as_str) == Some(provider_id.as_str()))
        .filter(|b| b.get("modelId").and_then(Value::as_str) == Some(model_id.as_str()))
        .filter_map(|b| b.get("requests").and_then(Value::as_f64))
        .sum();
    assert!(
        advisor_requests >= 1.0,
        "expected at least 1 recorded advisor request in usage.json, got {advisor_requests} (doc: {raw})"
    );
}

#[test]
fn portable_credential_snapshot_reconciles_on_desktop_skill_and_mcp_mutations() {
    use aiden_feature_settings::SettingsHost as _;
    use aiden_feature_settings::mcp::{McpHostCall, McpSaveOptions};
    use aiden_mcp::secrets::mcp_field_secret_id;
    use aiden_mcp::server::{McpServer, McpTransport};
    use std::collections::BTreeMap;

    let mut app = launched();
    let server = McpServer {
        id: "e2e-snap-mcp".to_owned(),
        name: "E2E Snapshot MCP".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://mcp.example.com/e2e".to_owned()),
        headers: BTreeMap::from([("Authorization".to_owned(), "Bearer e2e-secret-value".to_owned())]),
        enabled: true,
        ..McpServer::default()
    };
    let secret_id = mcp_field_secret_id(&server.id);
    app.h.update(|s, _| {
        let saved = match s.mcp_save(&server, McpSaveOptions { approve_launch: false, from_editor: false }) {
            McpHostCall::Ready(result) => result.expect("mcp_save succeeds"),
            McpHostCall::Pending => panic!("desktop mcp_save is synchronous"),
        };
        assert_eq!(saved.id, "e2e-snap-mcp");
        assert!(
            s.services.provider_services.key_store.get_key_strict(&secret_id).unwrap().is_some(),
            "mcp_save stored sealed header secret"
        );
        // External edit removes the MCP server from config.json.
        s.services
            .stores
            .portable
            .update(
                |doc| {
                    if let Some(arr) =
                        doc.as_object_mut().and_then(|o| o.get_mut("mcpServers")).and_then(Value::as_array_mut)
                    {
                        arr.clear();
                    }
                    Ok(())
                },
                &|| true,
                None,
            )
            .unwrap();
        // Saving and removing a skill runs through PortableCredentialSnapshot::mutate_and_sync,
        // reconciling the external MCP removal and pruning the orphaned field secret.
        let skill = json!({
            "id": "e2e-snap-skill",
            "name": "E2E Snapshot Skill",
            "description": "Verifies credential snapshot wiring",
            "instructions": "Test skill.",
            "enabled": true
        });
        aiden_desktop::turns::skills::save_skill(s, &skill).expect("save_skill succeeds");
        assert!(
            s.services.provider_services.key_store.get_key_strict(&secret_id).unwrap().is_none(),
            "skill save via mutate_and_sync reconciled external MCP removal and pruned secret"
        );
        aiden_desktop::turns::skills::remove_skill(s, "e2e-snap-skill").expect("remove_skill succeeds");
    });
}
