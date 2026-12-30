//! What a served turn offers beside the workspace's tools: how much its model thinks, and the
//! visuals it draws.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_genui_core::snapshot_core::CapturedImage;
use aiden_json::{Value, json};
use aiden_remote_host::visuals::ServerBrowser;
use aiden_server::daemon_turns::{VisualDrawing, atomic_json};

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, assistant_messages, begin_turn, call_tool, call_tools, reply,
    tool_result_seen,
};

/// rust-only: a turn thinks as asked, else as the profile says for its model, else for every model,
/// else as Pi does by itself
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_thinks_as_asked_or_as_the_profile_says() {
    let reasoning = json!({ "reasoning": true });
    let f = DaemonFixture::new(FixtureOptions { model_patch: Some(reasoning), ..Default::default() }).await;
    let own = json!({ "defaultThinkingLevel": "low", "modelThinkingLevels": { "cli-test/test": "high" } });
    let cases = [
        (json!({}), None, Some("medium")),
        (json!({ "defaultThinkingLevel": "low" }), None, Some("low")),
        (own.clone(), None, Some("high")),
        (own.clone(), Some("minimal"), Some("minimal")),
        (own, Some("off"), None),
    ];
    for (index, (settings, asked, sent)) in cases.into_iter().enumerate() {
        atomic_json(&f.dir.join("settings.json"), &settings).unwrap();
        f.server.push_step(reply("Finished"));
        let chat = format!("thinking-{index}");
        let opts = BeginTurnOpts { thinking_level: asked.map(str::to_owned), ..Default::default() };
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, &chat, opts).await.unwrap();
        f.daemon.wait_for_chat_idle(&chat).await;
        let request = &f.server.request_bodies()[index];
        assert_eq!(request.get("reasoning_effort").and_then(Value::as_str), sent, "{index}: {request:?}");
    }
    f.daemon.stop().await;
}

/// rust-only: a chat goes on thinking as it last did, whatever the profile says by then, until a turn asks
/// for another level; one the model lacks for a while comes back with it (`createAgentSession` and
/// `_recordThinkingLevel` of Pi's coding agent)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_goes_on_thinking_as_it_last_did() {
    let most = json!({ "reasoning": true, "thinkingLevelMap": { "xhigh": "xhigh" } });
    let f = DaemonFixture::new(FixtureOptions { model_patch: Some(most), ..Default::default() }).await;
    let models = f.dir.join("models.json");
    let has_xhigh = std::fs::read_to_string(&models).unwrap();
    let lacks_xhigh = has_xhigh.replacen(r#""xhigh""#, r#""minimal""#, 2);
    assert_ne!(has_xhigh, lacks_xhigh);
    let turns = [
        (json!({ "modelThinkingLevels": { "cli-test/test": "high" } }), &has_xhigh, None, Some("high")),
        (json!({ "defaultThinkingLevel": "minimal" }), &has_xhigh, None, Some("high")),
        (json!({}), &has_xhigh, Some("xhigh"), Some("xhigh")),
        (json!({}), &lacks_xhigh, None, Some("high")),
        (json!({ "defaultThinkingLevel": "low" }), &has_xhigh, None, Some("xhigh")),
        (json!({}), &has_xhigh, Some("off"), None),
        (json!({ "defaultThinkingLevel": "high" }), &has_xhigh, None, None),
    ];
    for (index, (settings, offered, asked, sent)) in turns.into_iter().enumerate() {
        atomic_json(&f.dir.join("settings.json"), &settings).unwrap();
        std::fs::write(&models, offered).unwrap();
        f.server.push_step(reply("Finished"));
        let opts = BeginTurnOpts {
            create: index == 0,
            stream_id: Some(format!("goes-on-{index}")),
            thinking_level: asked.map(str::to_owned),
            ..Default::default()
        };
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "goes-on", opts).await.unwrap();
        f.daemon.wait_for_chat_idle("goes-on").await;
        let request = &f.server.request_bodies()[index];
        assert_eq!(request.get("reasoning_effort").and_then(Value::as_str), sent, "{index}: {request:?}");
    }
    let journal = std::fs::read_to_string(f.daemon.session_path("goes-on")).unwrap();
    assert_eq!(journal.matches("thinking_level_change").count() / 2, 3, "one record for each change: {journal}");
    f.daemon.stop().await;
}

fn drawing(drawn: &Arc<AtomicUsize>) -> VisualDrawing {
    let drawn = Arc::clone(drawn);
    VisualDrawing {
        find_browser: Some(Arc::new(|| ServerBrowser::Found("/usr/bin/chromium".to_owned()))),
        render: Some(Arc::new(move |_| {
            drawn.fetch_add(1, Ordering::SeqCst);
            Some(CapturedImage { bytes: b"\x89PNG\r\n\x1a\n".to_vec(), mime_type: "image/png" })
        })),
    }
}

/// rust-only: a chat may load `render_artifact`, its picture is on the reply, and one reply holds
/// at most four (`extensions/artifacts.ts:64-160`)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drawn_page_is_a_picture_on_the_reply() {
    let drawn = Arc::new(AtomicUsize::new(0));
    let f = DaemonFixture::new(FixtureOptions { visual_drawing: drawing(&drawn), ..Default::default() }).await;
    let page = json!({ "title": "Sales", "html": "<p>1</p>", "layout": "wide" });
    f.server.push_step(call_tool("load_tools", json!({ "names": ["render_artifact", "render_ui"] })));
    f.server.push_step(call_tools(vec![("render_artifact".to_owned(), page); 5]));
    f.server.push_step(reply("Finished"));
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "drawn", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("drawn").await;

    let requests = f.server.request_bodies();
    let offered = requests[1].get("tools").and_then(Value::as_array).unwrap();
    let schema = |name: &str| {
        let function = |tool: &Value| tool.get("function").cloned().unwrap_or(Value::Null);
        let tool = offered.iter().map(function).find(|tool| tool.get("name").and_then(Value::as_str) == Some(name));
        tool.unwrap_or_else(|| panic!("{name} is not offered")).get("parameters").cloned().unwrap()
    };
    assert_eq!(schema("render_artifact").get("required"), Some(&json!(["title", "html"])));
    assert_eq!(schema("render_ui").get("required"), Some(&json!(["title", "markup"])));

    let told = tool_result_seen(&requests[2]);
    assert_eq!(told.matches("Shown as an image: the person sees a still picture of the visual").count(), 4, "{told}");
    assert_eq!(told.matches("At most 4 artifacts may be created per response.").count(), 1, "{told}");
    assert_eq!(drawn.load(Ordering::SeqCst), 4);

    let [saved] = &assistant_messages(&f.daemon, "drawn")[..] else { panic!("one reply") };
    let list = |key: &str| saved.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    assert_eq!((list("htmlArtifacts").len(), list("visualSnapshots").len()), (4, 4));
    let picture = &list("attachments")[0];
    assert_eq!((text(picture, "kind"), text(picture, "name")), ("image".to_owned(), "Sales.png".to_owned()));
    let place = &list("htmlArtifactPlacements")[0];
    assert_eq!((text(place, "toolCallId"), text(place, "layout")), ("call-1".to_owned(), "wide".to_owned()));
    let kept = std::fs::read_dir(f.dir.join("artifacts")).unwrap().count();
    assert_eq!(kept, 4);
    f.daemon.stop().await;
}

/// rust-only: arguments a visual cannot be drawn from are an answer, and nothing is kept
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_visual_without_its_content_is_refused() {
    let drawn = Arc::new(AtomicUsize::new(0));
    let f = DaemonFixture::new(FixtureOptions { visual_drawing: drawing(&drawn), ..Default::default() }).await;
    f.server.push_step(call_tool("render_artifact", json!({ "html": "<p>1</p>" })));
    f.server.push_step(call_tool("render_ui", json!({ "title": "Card" })));
    f.server.push_step(reply("Finished"));
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "refused", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("refused").await;
    let requests = f.server.request_bodies();
    for (request, tool) in [(1, "render_artifact"), (2, "render_ui")] {
        let told = tool_result_seen(&requests[request]);
        assert!(told.contains(&format!(r#"Validation failed for tool \"{tool}\""#)), "{told}");
    }
    assert_eq!(drawn.load(Ordering::SeqCst), 0);
    assert!(!Path::new(&f.dir).join("artifacts").exists());
    f.daemon.stop().await;
}
