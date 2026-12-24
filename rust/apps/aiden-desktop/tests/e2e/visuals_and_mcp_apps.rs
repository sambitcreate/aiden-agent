//! Inline visuals through the real desktop app: a visual's stored height, and `preview_visual`.
//! Connectors' apps are in `connector_apps.rs`.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};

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
