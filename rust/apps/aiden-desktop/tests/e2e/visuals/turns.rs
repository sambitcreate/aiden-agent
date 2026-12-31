//! Inline visuals through the real desktop app: a visual's stored height, `preview_visual`, the
//! On request setting with `/visualize`, and a visual whose reply was cut off before it was saved.
//! Connectors' apps are in `connector_apps.rs`.
//!
//! port-of: main/services/acp/generative-ui-bridge.test.ts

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

/// A streamed answer that only calls `name`.
fn call(reply: &aiden_fake_provider::StreamedReplyController, id: &str, name: &str, arguments: &Object) {
    let arguments = aiden_json::to_string(&aiden_json::Value::Object(arguments.clone()));
    reply.push_delta(json!({
        "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": { "name": name, "arguments": arguments } }]
    }));
    reply.finish(true);
}

/// rust-only: `preview_visual` draws a native visual with the images the reply has shown by then
/// (`llm-client.ts:4079-4090`, `visualSnapshotImages(visual.visual, responseImages())`)
#[test]
fn a_previewed_native_visual_shows_the_replys_own_image() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let picture = image::RgbImage::from_pixel(30, 300, image::Rgb([200, 30, 30]));
    picture.save(app.workspace_dir().join("tower.png")).expect("write the picture");

    // One answer per step: each scripted prompt is a part of the message, taken in order.
    let answers = ["Load the tools", "show the tower", "then draw it", "then look at it", "then finish"]
        .map(|part| app.provider.enqueue_streamed_reply(part).expect("a streamed reply"));
    app.send("Load the tools, show the tower, then draw it, then look at it, then finish");
    let [load, show, draw, look, finish] = &answers;
    // A chat has these only once its model asks for them (on-demand-tools.ts:44).
    let names = [("names", json!(["display_image", "render_ui", "preview_visual"]))].into_iter().collect();
    call(load, "call-load", "load_tools", &names);

    let one = |key: &str, value: &str| -> Object { [(key, json!(value))].into_iter().collect() };
    call(show, "call-show", "display_image", &one("path", "tower.png"));
    let shown = |a: &AppHarness| {
        let placed = a.state().services.extensions.live_image_placements(&a.state().composer_chat_id());
        placed.into_keys().next()
    };
    app.wait_until("the picture is shown", |a| shown(a).is_some());
    let id = shown(&app).expect("the picture's id");
    let markup = format!(r#"<Visual title="Tower"><Image attachment="{id}" alt="The tower" /></Visual>"#);
    let mut arguments = one("title", "Tower");
    arguments.insert("markup", json!(markup));
    call(draw, "call-draw", "render_ui", &arguments);
    call(look, "call-look", "preview_visual", &one("title", "Tower"));
    finish.push("Looked.");
    finish.finish(false);
    app.wait_for_reply("Looked.");

    let requests = app.provider.requests();
    let sent: Vec<String> = requests.iter().map(|request| aiden_json::to_string(&request.body)).collect();
    let body = sent.iter().rfind(|body| body.contains("Preview of")).expect("the preview reached the model");
    let from = body.find("in the light theme: ").expect("the measured height") + "in the light theme: ".len();
    let height: u32 = body[from..].split("px").next().and_then(|n| n.parse().ok()).expect("a height");
    assert!(height >= 300, "the picture is in the preview, not its alt text: {height}px");
}

/// rust-only: what a visual asks to send is words, never one of Aiden's commands
#[test]
fn a_visuals_follow_up_never_runs_a_command() {
    use aiden_feature_transcript::host::TranscriptActions as _;

    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let ran = app.workspace_dir().join("ran");
    let until = format!("/until touch {}", ran.display());
    let markup = format!(r#"<Visual title="Plan"><Button action={{sendPrompt("{until}")}}>Go on</Button></Visual>"#);
    let arguments = [("title", json!("Plan")), ("markup", json!(markup))].into_iter().collect();
    let script = |prompt: &str, calls: Vec<ScriptedCall>, reply: &str| {
        let script = ToolScenario { prompt: prompt.to_owned(), calls, final_text: reply.to_owned() };
        app.provider.enqueue_tool_scenario(script).expect("script the turn")
    };
    script("Draw the plan", vec![ScriptedCall { name: "render_ui".to_owned(), arguments }], "Here is the plan.");
    script(&until, Vec::new(), "Read as words.");
    script("/goal Ship the plan", Vec::new(), "Read as words too.");

    app.send("Draw the plan");
    app.wait_for_reply("Here is the plan.");
    app.click_button("Go on");
    app.click_button("Send");
    app.wait_for_reply("Read as words.");
    let chat = app.state().composer_chat_id();
    assert!(app.state().goal_for(&chat).is_none(), "no check was set");

    // An HTML visual's confirmed follow-up ends in the same call.
    app.h.update(|s, tx| s.send_visual_prompt("/goal Ship the plan", tx));
    app.wait_for_reply("Read as words too.");
    assert!(app.state().goal_for(&chat).is_none(), "no goal was set");
    assert!(!ran.exists(), "nothing ran");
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

/// ts: an agent harness draws an inline visual on an ordinary turn, with Aiden's visual guidance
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
