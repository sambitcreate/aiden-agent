//! Inline visuals through the real desktop app: a visual's stored height, `preview_visual`, the
//! On request setting with `/visualize`, and a visual whose reply was cut off before it was saved.
//! Connectors' apps are in `connector_apps.rs`.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, json};

const PREVIEW_UI_MARKUP: &str = r#"<Visual title="Latency">
  <Stat label="p95" value={42} unit="ms" />
</Visual>"#;

#[test]
fn stored_visual_height_persists_across_reopen_and_clears_on_delete() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let (chat_id, media_id) = {
        let mut out = (String::new(), String::new());
        app.h.update(|s, _| {
            let cid = s.transcript.chat_id.clone();
            let store = s.services.extensions.generative_ui_artifacts();
            let html = "<div style=\"height:520px\">Chart</div>";
            let art = aiden_chats::generative_ui_store::ChatHtmlArtifact {
                id: "art-height-1".to_owned(),
                title: "Height Test".to_owned(),
                mime_type: "text/html".to_owned(),
                size: html.len() as u64,
                media_id: "media-height-1".to_owned(),
            };
            store
                .stage(aiden_chats::generative_ui_store::StageHtmlInput {
                    chat_id: &cid,
                    generation_id: "gen-height-1",
                    model: None,
                    artifact: art,
                    html,
                })
                .expect("stage html");
            store.commit(&cid, &["media-height-1"]).expect("commit html");
            assert!(store.remember_height(&cid, "media-height-1", 520).expect("remember height"));
            out = (cid, "media-height-1".to_owned());
        });
        out
    };

    // Preview response carries the stored height so reopening avoids a 160px jump.
    let preview = {
        let mut out = None;
        app.h.update(|s, _| {
            out = aiden_desktop::html_guests::artifact_preview(s, &chat_id, &media_id, &serde_json::json!({}))
                .expect("preview");
        });
        out.expect("preview present")
    };
    assert_eq!(preview.height, Some(520.0));

    // Deleting the chat clears its stored heights too.
    app.h.update(|s, _| {
        s.services.extensions.generative_ui_artifacts().delete_chat(&chat_id).expect("delete chat");
    });
    let after = app.h.state().services.extensions.generative_ui_artifacts().height_for(&chat_id, &media_id);
    assert_eq!(after, None);
}

#[test]
fn preview_visual_checks_drawn_visual_once_per_version_through_desktop_turn() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let prompt = "Draw a Latency stat visual and preview it.";
    let mut draw_args = Object::new();
    draw_args.insert("title", json!("Latency"));
    draw_args.insert("markup", json!(PREVIEW_UI_MARKUP));

    let mut preview_args = Object::new();
    preview_args.insert("title", json!("Latency"));

    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                ScriptedCall { name: "render_ui".to_owned(), arguments: draw_args },
                ScriptedCall { name: "preview_visual".to_owned(), arguments: preview_args.clone() },
                ScriptedCall { name: "preview_visual".to_owned(), arguments: preview_args },
            ],
            final_text: "Latency visual checked.".to_owned(),
        })
        .expect("enqueue preview scenario");

    app.send(prompt);
    app.wait_for_reply("Latency visual checked.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(
        state.issued_tool_names,
        vec!["render_ui".to_owned(), "preview_visual".to_owned(), "preview_visual".to_owned()]
    );
    app.wait_until("Latency figure visible", |a| a.role("figure", "Latency").is_some());
}

fn draw(app: &AppHarness, prompt: &str, title: &str, reply: &str) -> aiden_fake_provider::ToolScenarioHandle {
    let mut arguments = Object::new();
    arguments.insert("title", json!(title));
    arguments.insert("html", json!("<p>1,460 users</p>"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "render_artifact".to_owned(), arguments }],
            final_text: reply.to_owned(),
        })
        .expect("script the turn")
}

fn visuals(app: &AppHarness) -> Vec<String> {
    app.state().transcript_ui.html_frames.frames.values().map(|frame| frame.title.clone()).collect()
}

/// rust-only: with Inline visuals On request, a turn draws only when the person used /visualize
/// (`generative-ui-extension.ts` `onRequest`, `composer.tsx` `visualize`)
#[test]
fn with_visuals_on_request_only_a_visualize_turn_draws() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let mut patch = Object::new();
    patch.insert("appearance", json!({ "inlineVisuals": "on_request" }));
    app.state().services.stores.patch_settings(patch).expect("settings saved");

    let refused = draw(&app, "Tell me the weekly total", "Refused total", "It is 1,460.");
    app.send("Tell me the weekly total");
    app.wait_for_reply("It is 1,460.");
    let answer = refused.state().results.iter().map(|(_, value)| aiden_json::to_string(value)).collect::<String>();
    assert!(answer.contains("/visualize"), "{answer}");
    assert!(visuals(&app).is_empty(), "nothing was drawn");

    let drawn = draw(&app, "Draw the weekly total", "Weekly total", "Here it is.");
    app.send("/visualize Draw the weekly total");
    app.wait_for_reply("Here it is.");
    assert_eq!(drawn.state().error, None);
    app.wait_until("the visual", |a| visuals(a) == ["Weekly total"]);
}

/// rust-only: a visual whose reply was lost is put back at the next launch, and a chat whose
/// staged visuals can't be read refuses a turn that may draw (main `index.ts`, `llm-client.ts`)
#[test]
fn a_visual_from_a_lost_reply_comes_back_and_unreadable_staging_refuses_a_drawing_turn() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Hello there".to_owned(),
            calls: Vec::new(),
            final_text: "Hello back.".to_owned(),
        })
        .expect("script the turn");
    app.send("Hello there");
    app.wait_for_reply("Hello back.");
    let chat_id = app.state().transcript.chat_id.clone();
    let html = "<p>Kept</p>";
    let store = std::sync::Arc::clone(app.state().services.extensions.generative_ui_artifacts());
    store
        .stage(aiden_chats::generative_ui_store::StageHtmlInput {
            chat_id: &chat_id,
            generation_id: "gen-lost",
            model: Some("test-model"),
            artifact: aiden_chats::generative_ui_store::ChatHtmlArtifact {
                id: "media-lost".to_owned(),
                title: "Lost total".to_owned(),
                mime_type: "text/html".to_owned(),
                size: html.len() as u64,
                media_id: "media-lost".to_owned(),
            },
            html,
        })
        .expect("stage the visual");
    drop(store);

    let mut app = app.relaunch();
    assert!(!app.state().services.extensions.generative_ui_artifacts().has_pending(&chat_id).expect("readable"));
    let open = chat_id.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.wait_until("the visual is back", |a| visuals(a) == ["Lost total"]);

    let file = app.paths().user_data.join(aiden_chats::generative_ui_store::GENERATIVE_UI_ARTIFACT_FILE);
    let mut app = app.relaunch_with(move |_| std::fs::write(&file, "{").expect("break the staging file"));
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &chat_id, tx));
    let before = app.provider.requests().len();
    app.send("Draw the weekly total");
    app.wait_until("the turn says why it can't start", |a| a.has_text_containing("needs repair"));
    assert_eq!(app.provider.requests().len(), before, "the model was not asked");
}
