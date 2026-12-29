//! Rust-only: the saved compaction engine reaches a chat's automatic compaction and its helpers'
//! (`llm-client.ts` reads `compactionEngine` per turn and hands it to the subagent supervisor).
//! Settings are written the way the app writes them; the loopback fake shows what was sent.

use aiden_e2e::{
    AppHarness, E2E_ASSISTANT_RESPONSE, E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID, Options, ScriptedCall, ToolScenario,
};
use aiden_json::{Value, json};

/// What every VCC checkpoint ends with, so a request carrying it was compacted locally.
const VCC_NOTE: &str = "Use `vcc_recall` to search for prior work";

fn launched() -> AppHarness {
    let options = Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

fn save_engine(app: &mut AppHarness, engine: &str) {
    let patch = json!({ "compactionEngine": engine });
    app.h.update(move |s, _| {
        s.services.config.set_settings(&patch).expect("save the engine");
    });
    app.pump();
}

/// About `chars` characters of distinct prose lines.
fn notes(topic: &str, chars: usize) -> String {
    let mut out = String::new();
    let mut line = 0;
    while out.len() < chars {
        line += 1;
        out.push_str(&format!("{topic} note {line}: the importer reads row {line} and keeps its total. "));
    }
    out
}

fn bodies(app: &AppHarness) -> Vec<String> {
    let completions = app.provider.requests().into_iter().filter(|r| r.url.ends_with("/chat/completions"));
    completions.map(|r| aiden_json::to_string(&r.body)).collect()
}

/// The engine of each checkpoint in the open chat's journal.
fn engines(app: &AppHarness) -> Vec<String> {
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let branch = app.state().services.sessions.branch_values(&chat_id).expect("the journal branch");
    branch
        .iter()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("compaction"))
        .filter_map(|entry| entry.get("details")?.get("engine")?.as_str().map(str::to_owned))
        .collect()
}

/// Saves a larger context length for the fake's model, as Settings → Providers does.
fn save_context_length(app: &mut AppHarness, tokens: usize) {
    app.h.update(move |s, _| {
        let mut provider =
            s.providers.list.iter().find(|p| p.id == LM_STUDIO_PROVIDER_ID).cloned().expect("the LM Studio provider");
        let models = provider.model_metadata.as_mut().expect("discovered models");
        models.get_mut(E2E_MODEL_ID).expect("the fake's model").overrides = Some(json!({ "contextLength": tokens }));
        aiden_desktop::providers::save_provider(&s.services.stores, &provider).expect("save the context length");
        s.reload_providers();
    });
    app.pump();
}

/// The chat's own requests: the ones with tools, unlike title and summary requests.
fn chat_requests(app: &AppHarness) -> Vec<Value> {
    let completions = app.provider.requests().into_iter().filter(|r| r.url.ends_with("/chat/completions"));
    completions
        .map(|r| r.body)
        .filter(|body| body.get("tools").and_then(Value::as_array).is_some_and(|tools| !tools.is_empty()))
        .collect()
}

/// About how many tokens the system prompt and tools take in a request the provider got.
fn fixed_tokens(request: &Value) -> usize {
    let messages = request.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let is_system = |m: &&Value| matches!(m.get("role").and_then(Value::as_str), Some("system" | "developer"));
    let system: usize = messages.iter().filter(is_system).map(|m| aiden_json::to_string(m).len()).sum();
    (system + request.get("tools").map_or(0, |tools| aiden_json::to_string(tools).len())) / 4
}

/// On a 65 536-token window compaction starts above 49 152 tokens. One ~22 500-token message fits;
/// two don't. The kept tail alone would hold both, so the older one moves into the summary and the
/// newer one stays word for word.
#[test]
fn a_chat_filled_by_two_long_messages_compacts_and_keeps_the_newer_one() {
    const THRESHOLD_TOKENS: usize = 49_152;
    let mut app = launched();
    save_context_length(&mut app, 65_536);
    let (first, second) = (notes("First", 90_000), notes("Second", 90_000));
    app.send(&first);
    app.wait_until("the reply", |a| {
        !chat_requests(a).is_empty() && a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty()
    });
    let sent = chat_requests(&app).remove(0);
    let (fixed, both) = (fixed_tokens(&sent), (first.len() + second.len()) / 4);
    let in_full = aiden_json::to_string(&sent).contains(first.trim());
    assert!(in_full, "one long message fits beside {fixed} fixed tokens");
    assert_eq!(engines(&app), Vec::<String>::new());
    assert!(fixed + both > THRESHOLD_TOKENS, "both would fit: {fixed} fixed + {both} message tokens");

    app.send(&second);
    app.wait_until("an automatic checkpoint", |a| !engines(a).is_empty() && a.state().turns.live.is_empty());
    assert_eq!(engines(&app), ["llm"]);

    app.send("Continue from there.");
    let next = |a: &AppHarness| {
        chat_requests(a).iter().map(aiden_json::to_string).find(|body| body.contains("Continue from there."))
    };
    app.wait_until("the next request", |a| next(a).is_some() && a.state().turns.live.is_empty());
    let body = next(&app).expect("the next request");
    assert!(body.contains(second.trim()), "the newer message is sent in full");
    assert!(!body.contains("First note 300:"), "the older message is only summarized");
}

/// Two ~5 000-token messages fit in the kept tail, so there is nothing to summarize. The third,
/// ~9 000 tokens, pushes the first one out.
#[test]
fn an_engine_saved_mid_chat_writes_the_next_automatic_checkpoint() {
    let mut app = launched();
    for topic in ["First", "Second"] {
        app.send(&notes(topic, 20_000));
        app.wait_until("the reply", |a| {
            a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty()
        });
    }
    assert_eq!(engines(&app), Vec::<String>::new(), "still under the threshold");

    save_engine(&mut app, "vcc");
    app.send(&notes("Third", 36_000));
    app.wait_until("an automatic checkpoint", |a| !engines(a).is_empty() && a.state().turns.live.is_empty());
    assert!(engines(&app).iter().all(|engine| engine == "vcc"), "{:?}", engines(&app));
    assert!(bodies(&app).iter().all(|body| !body.contains("context summarization assistant")));
}

/// What the open chat's meter says below its numbers, with a picture of it in light and dark when
/// `AIDEN_SNAP_DIR` is set.
fn meter_note(app: &mut AppHarness, shot: &str) -> String {
    let details = |a: &AppHarness| a.h.by_key("context-meter-details").is_some();
    app.click_key("context-meter");
    app.wait_until("the meter's details", details);
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).expect("snap dir");
        let modes = [(aiden_theme::AppearanceMode::Dark, "dark"), (aiden_theme::AppearanceMode::Light, "light")];
        for (mode, suffix) in modes {
            app.h.update(move |s, _| {
                let mut appearance = s.appearance.clone();
                appearance.mode = mode;
                drop(aiden_feature_settings::SettingsHost::save_appearance(s, &appearance));
            });
            app.advance_clock(600);
            app.pump();
            drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{shot}-{suffix}.png"))));
        }
    }
    let note = app.h.by_key("context-meter-state").and_then(|node| node.info.text).expect("the note");
    app.press("Escape");
    app.wait_until("the details to close", |a| !details(a));
    note
}

/// v0.75.0 (generation-context.ts, `projectChatContextPressure`): the meter counts what the next request starts from, which after a
/// compaction is the summary, and says so for as long as the chat goes on from it.
#[test]
fn the_meter_of_a_compacted_chat_says_so_also_after_the_app_starts_again() {
    const NOTE: &str =
        "Context compacted. For a new task, start a new chat so Aiden starts clean instead of from a summary.";
    let mut app = launched();
    save_engine(&mut app, "vcc");
    for topic in ["First", "Second"] {
        app.send(&notes(topic, 20_000));
        app.wait_until("the reply", |a| {
            a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty()
        });
    }
    let context = |a: &AppHarness| a.state().composer_snap.context.clone();
    app.wait_until("the meter", |a| context(a).is_some());
    let before = context(&app).unwrap();
    assert_eq!(before.compacted, None);
    assert!(!meter_note(&mut app, "context-meter-before").contains("Context compacted."));

    app.send(&notes("Third", 36_000));
    app.wait_until("an automatic checkpoint", |a| !engines(a).is_empty() && a.state().turns.live.is_empty());
    let compacted = |a: &AppHarness| context(a).is_some_and(|context| context.compacted == Some(true));
    app.wait_until("the meter to follow", compacted);
    let after = context(&app).unwrap();
    let sent = (3 * 20_000 + 16_000) / 4;
    assert!(after.message_tokens < f64::from(sent), "the summarized message no longer counts: {after:?}");
    assert!(meter_note(&mut app, "context-meter-compacted").contains(NOTE));

    let mut app = app.relaunch();
    app.wait_until("the meter after the relaunch", compacted);
    assert_eq!(context(&app).unwrap().message_tokens, after.message_tokens, "nothing was sent since");
    assert!(meter_note(&mut app, "context-meter-reopened").contains(NOTE));

    // A new chat has no summary behind it.
    app.press("mod+n");
    app.send("Something else.");
    app.wait_until("the new chat's reply", |a| {
        a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty()
    });
    app.wait_until("the new chat's meter", |a| context(a).is_some_and(|context| context.compacted.is_none()));
}

/// A helper reading large files crosses its own window's threshold between tool calls.
#[test]
fn a_helper_compacts_with_the_saved_engine() {
    let mut app = launched();
    save_engine(&mut app, "vcc");
    for index in 0..6 {
        let text = notes(&format!("File {index}"), 40_000).replace(". ", ".\n");
        std::fs::write(app.workspace_dir().join(format!("notes-{index}.md")), text).expect("write notes");
    }
    let task = "Compaction helper: read every notes file.";
    let read = |index: usize| ScriptedCall {
        name: "read_file".to_owned(),
        arguments: json!({ "path": format!("notes-{index}.md") }).as_object().cloned().expect("object"),
    };
    let _helper = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: task.to_owned(),
            calls: (0..6).map(read).collect(),
            final_text: "Read them all.".to_owned(),
        })
        .expect("helper scenario");
    let tasks =
        json!({ "execution": "foreground", "tasks": [{ "role": "scout", "label": "Read notes", "task": task }] });
    let _lead = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Send a helper through the notes.".to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: tasks.as_object().cloned().expect("object"),
            }],
            final_text: "The helper reported back.".to_owned(),
        })
        .expect("lead scenario");

    app.send_with_button("Send a helper through the notes.");
    app.wait_until("the helper continuing from a local checkpoint", |a| {
        bodies(a).iter().any(|body| body.contains(VCC_NOTE))
    });
    assert!(bodies(&app).iter().all(|body| !body.contains("context summarization assistant")));
}

/// Saving `compactionModelOverrides` mid-chat lowers the automatic compaction threshold for the
/// next turn without restarting the app.
#[test]
fn a_saved_model_reserve_triggers_automatic_compaction_without_a_restart() {
    let mut app = launched();
    for topic in ["Alpha", "Beta"] {
        app.send(&notes(topic, 20_000));
        app.wait_until("the reply", |a| {
            a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty()
        });
    }
    assert_eq!(engines(&app), Vec::<String>::new(), "still well under the default threshold");

    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let meta = app.state().services.chats.get_meta(&chat_id).expect("chat meta").expect("saved chat");
    let model_key = format!("{LM_STUDIO_PROVIDER_ID}/{E2E_MODEL_ID}");
    assert_eq!(
        format!(
            "{}/{}",
            meta.get("providerId").and_then(Value::as_str).unwrap_or_default(),
            meta.get("model").and_then(Value::as_str).unwrap_or_default()
        ),
        model_key,
    );

    // Fake LM Studio model has a 32 768-token window (default threshold 24 576 after feasibility
    // clamp; default preflight budget 24 577). Reserving 20 000 with keepRecentTokens=1 000 leaves
    // a 12 768-token input budget (comfortably above the ~7 000 tokens of prompt and declared
    // tools, yet below the ~17 000-token chat), so the next turn compacts automatically without restart.
    let patch = json!({
        "compactionModelOverrides": {
            model_key: { "reserveTokens": 20_000, "keepRecentTokens": 1_000 }
        }
    });
    app.h.update(move |s, _| {
        s.services.config.set_settings(&patch).expect("save the model budget");
    });
    app.pump();

    app.send("Summarize what we covered so far.");
    app.wait_until("an automatic checkpoint", |a| !engines(a).is_empty() && a.state().turns.live.is_empty());
    assert!(engines(&app).iter().all(|engine| engine == "llm"), "{:?}", engines(&app));
    assert!(bodies(&app).iter().any(|body| body.contains("context summarization assistant")));
}

/// Manual `/compact` (no explicit engine override) reads `compactionEngine` and
/// `compactionModelOverrides` from the nested `settings` object in `settings.json`.
#[test]
fn manual_compact_uses_the_saved_engine_from_nested_settings() {
    let mut app = launched();
    for topic in ["First", "Second"] {
        app.send(&notes(topic, 12_000));
        app.wait_until("the reply", |a| {
            a.has_text_containing(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty()
        });
    }
    assert_eq!(engines(&app), Vec::<String>::new(), "still under the automatic threshold");

    let model_key = format!("{LM_STUDIO_PROVIDER_ID}/{E2E_MODEL_ID}");
    let patch = json!({
        "compactionEngine": "vcc",
        "compactionModelOverrides": {
            model_key: { "keepRecentTokens": 300 }
        }
    });
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let compact_id = chat_id.clone();
    app.h.update(move |s, _| {
        s.services.config.set_settings(&patch).expect("save vcc settings");
        s.compact_chat(&compact_id, None).expect("start manual compaction");
    });
    app.pump();
    app.wait_until("manual vcc checkpoint", |a| !engines(a).is_empty() && a.state().turns.manual_compacting.is_empty());
    assert_eq!(engines(&app), vec!["vcc"]);
    assert!(bodies(&app).iter().all(|body| !body.contains("context summarization assistant")));
}
