//! port-of: tests/e2e/inline-visuals.spec.ts
//!
//! Case 1 runs end to end against the real desktop app (`AppHarness`): `render_ui` and
//! `render_artifact` go through the real Pi runtime, and the test checks inline rendering, the
//! interactive Tabs, the follow-up confirmation, the HTML visual's frame, the native visual's
//! offscreen PNG snapshot, and the restored native visual after a relaunch.
//!
//! Deviations (recorded in docs/plans/rust-rune-port/transcript.md "Generative UI in v0.3"):
//! guest HTML needs the v0.4 browser sidecar, so the HTML visual draws React's loading frame
//! (figure + 160px well + caption) with no live guest page and no snapshot. Only the native
//! visual's snapshot is stored (1, where the TS test expects 2). The wide-breakout geometry and
//! the design-mode tail are v0.6 (design mode). The other three cases (live containment, runaway
//! timeout, workspace Actions menu) stay excluded in the desktop ledger shard.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use base64::Engine as _;

const MARKUP: &str = r#"<Visual title="Plan options" state={{plan: "team"}}>
  <Tabs bind="plan" label="Plan" options={[{value:"solo",label:"Solo"},{value:"team",label:"Team"}]} />
  <If test={$plan == "solo"}><Stat label="Price" value={12} format="currency" /></If>
  <If test={$plan == "team"}><Stat label="Price" value={60} format="currency" /></If>
  <Button variant="accent" action={sendPrompt("Start the " + $plan + " plan")}>Choose plan</Button>
</Visual>"#;

const HTML: &str = r#"<div style="padding:12px"><h2 style="margin:0">Weekly total</h2><p>1,460 users</p></div>"#;

/// An image's bytes: inline in older chats, otherwise from its file beside the chats.
fn stored_image_data(root: &std::path::Path, attachment: &Value) -> Vec<u8> {
    if let Some(data) = attachment.get("data").and_then(Value::as_str) {
        return base64::engine::general_purpose::STANDARD.decode(data).expect("base64 image data");
    }
    let sha = attachment.get("sha256").and_then(Value::as_str).expect("image sha256");
    std::fs::read(root.join("chats").join("images").join(&sha[..2]).join(sha)).expect("stored image file")
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n", "valid PNG header");
    (
        u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
    )
}

fn latest_assistant(app: &AppHarness) -> Option<Value> {
    let index_path = app.paths().user_data.join("chats").join("index.json");
    let metas = aiden_e2e::read_optional_json(&index_path)?;
    let arr = metas.as_array()?;
    for meta in arr {
        if meta.get("botId").is_some() || meta.get("workspaceId").and_then(Value::as_str) == Some("assistant") {
            continue;
        }
        let Some(id) = meta.get("id").and_then(Value::as_str) else { continue };
        let chat_path = app.paths().user_data.join("chats").join(format!("{id}.json"));
        let Some(chat) = aiden_e2e::read_optional_json(&chat_path) else { continue };
        let Some(msgs) = chat.get("messages").and_then(Value::as_array) else { continue };
        if let Some(assistant) = msgs.iter().rev().find(|m| {
            m.get("role").and_then(Value::as_str) == Some("assistant")
                && (m.get("uiVisuals").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                    || m.get("htmlArtifacts").and_then(Value::as_array).is_some_and(|a| !a.is_empty()))
        }) {
            return Some(assistant.clone());
        }
    }
    None
}

/// ts: a reply draws native and HTML visuals inline, and both get snapshots for phones
#[test]
fn a_reply_draws_native_and_html_visuals_inline_and_both_get_snapshots_for_phones() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let prompt = "Inline visuals scenario: show my plan options and weekly total.";
    let mut ui_args = Object::new();
    ui_args.insert("title", json!("Plan options"));
    ui_args.insert("markup", json!(MARKUP));
    let mut html_args = Object::new();
    html_args.insert("title", json!("Weekly total"));
    html_args.insert("layout", json!("wide"));
    html_args.insert("html", json!(HTML));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                ScriptedCall { name: "render_ui".to_owned(), arguments: ui_args },
                ScriptedCall { name: "render_artifact".to_owned(), arguments: html_args },
            ],
            final_text: "Here are your plan options and weekly total.".to_owned(),
        })
        .expect("enqueue inline visuals scenario");

    app.send(prompt);
    app.wait_for_reply("Here are your plan options and weekly total.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["render_ui".to_owned(), "render_artifact".to_owned()]);
    // A visual's local state changed while it is still streaming resets when the reply settles,
    // so wait for generation to finish before interacting with it.
    app.wait_until("Stop generating hidden", |a| a.button("Stop generating").is_none());

    // The native visual draws with Aiden's components and works without the model.
    app.wait_until("Plan options figure visible", |a| a.role("figure", "Plan options").is_some());
    app.wait_until("team price $60.00", |a| a.has_text("$60.00"));
    app.click_role("tab", "Solo");
    app.wait_until("solo price $12.00", |a| a.has_text("$12.00"));
    assert!(!app.has_text("$60.00"), "the Team branch is gone once Solo is chosen");
    // A follow-up waits for the user's confirmation.
    let requests_before = app.provider.requests().len();
    app.click_button("Choose plan");
    app.wait_until("follow-up group", |a| a.role("group", "Follow-up suggested by Plan options").is_some());
    assert!(app.has_text_containing("Start the solo plan"), "the follow-up quotes the evaluated prompt");
    assert_eq!(app.provider.requests().len(), requests_before, "an unconfirmed follow-up never reaches the model");

    // The HTML visual draws its frame (v0.3: React's loading frame; the guest page is v0.4).
    app.wait_until("Weekly total figure", |a| a.role("figure", "Weekly total").is_some());
    assert!(app.button("Export Weekly total").is_some(), "the HTML visual's caption offers Export");

    // The native visual gets a snapshot image, stored as a reserved attachment.
    app.wait_until("1 visual snapshot saved", |a| {
        latest_assistant(a).and_then(|m| m.get("visualSnapshots").and_then(Value::as_array).map(Vec::len)) == Some(1)
    });
    let message = latest_assistant(&app).expect("persisted assistant message with visuals");
    let ui_visual_id = message
        .get("uiVisuals")
        .and_then(Value::as_array)
        .and_then(|v| v.first())
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        .expect("ui visual id")
        .to_owned();
    let snaps = message.get("visualSnapshots").and_then(Value::as_array).expect("visualSnapshots");
    let attachments = message.get("attachments").and_then(Value::as_array).expect("attachments");
    for snap in snaps {
        assert_eq!(snap.get("visualId").and_then(Value::as_str), Some(ui_visual_id.as_str()));
        let att_id = snap.get("attachmentId").and_then(Value::as_str).expect("attachmentId");
        let att = attachments
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(att_id))
            .expect("snapshot attachment");
        assert_eq!(att.get("kind").and_then(Value::as_str), Some("image"));
        assert_eq!(att.get("mimeType").and_then(Value::as_str), Some("image/png"));
        let (w, h) = png_size(&stored_image_data(&app.paths().user_data, att));
        assert!(w >= 720, "snapshot width {w} >= 720");
        assert!(h > 64, "snapshot height {h} > 64");
    }
    // The desktop never shows the snapshot as a second image.
    assert!(app.role("img", "Plan options").is_none(), "no snapshot image in the transcript");
    assert!(
        !app.h
            .elements()
            .iter()
            .any(|e| e.role == "img" && e.label.as_deref().is_some_and(|l| l.contains("Plan options"))),
        "no image named after the visual"
    );

    // Move these real visuals into older history and relaunch.
    let user_data = app.paths().user_data.clone();
    // The later history is newer than anything the app wrote, on the app's own (fake) clock.
    let mut later_at = 0.0;
    app.h.update(|s, _| later_at = aiden_core::Clock::now_ms(&*s.env.clock) as f64 + 60_000.0);
    let mut reopened = app.relaunch_with(|_| {
        let metas = aiden_e2e::read_optional_json(&user_data.join("chats").join("index.json")).expect("chat index");
        let meta = metas
            .as_array()
            .expect("index array")
            .iter()
            .find(|m| m.get("botId").is_none() && m.get("workspaceId").and_then(Value::as_str) != Some("assistant"))
            .expect("the chat")
            .clone();
        let file = user_data.join("chats").join(format!("{}.json", meta.get("id").and_then(Value::as_str).unwrap()));
        let mut chat = aiden_e2e::read_optional_json(&file).expect("chat file");
        let now = later_at;
        if let Some(Value::Array(messages)) = chat.as_object_mut().and_then(|o| o.get_mut("messages")) {
            for i in 0..64 {
                let mut m = Object::new();
                m.insert("id", json!(format!("later-{i}")));
                m.insert("role", json!(if i % 2 == 1 { "assistant" } else { "user" }));
                m.insert("content", json!(format!("Later history {i}.")));
                m.insert("createdAt", json!(now + f64::from(i)));
                messages.push(Value::Object(m));
            }
        }
        std::fs::write(&file, aiden_json::to_string(&chat)).expect("write chat");
    });
    reopened.resize((1800.0, 1100.0));
    reopened.wait_until("the reopened chat shows its newest history", |a| a.has_text("Later history 63."));
    // `scrollIntoViewIfNeeded`: scroll the older history up until the restored visuals draw.
    for _ in 0..80 {
        if reopened.role("figure", "Plan options").is_some() && reopened.role("figure", "Weekly total").is_some() {
            break;
        }
        reopened.h.wheel(aiden_feature_transcript::list::SCROLL_KEY, 600.0);
        reopened.pump();
    }
    reopened.wait_until("restored Plan options", |a| a.role("figure", "Plan options").is_some());
    reopened.wait_until("restored Weekly total", |a| a.role("figure", "Weekly total").is_some());
    // Bring the restored native visual's tabs clear of the top bar and the composer.
    for _ in 0..40 {
        let Some(tab) = reopened.role("tab", "Team") else { break };
        let top = tab.info.rect[1];
        let height = 1100.0; // the window was resized to 1800×1100 above
        if reopened.hittable(&tab) && top > 160.0 && top < height - 260.0 {
            break;
        }
        reopened.h.wheel(aiden_feature_transcript::list::SCROLL_KEY, if top <= 160.0 { 200.0 } else { -200.0 });
        reopened.pump();
    }
    reopened.click_role("tab", "Team");
    reopened.wait_until("restored team price $60.00", |a| a.has_text("$60.00"));
}
