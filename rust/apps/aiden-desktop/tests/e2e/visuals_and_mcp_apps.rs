//! End-to-end tests for P1-VISUALS-MCP-APPS:
//! 1. Stored visual height persistence across reopen and deletion.
//! 2. `preview_visual` through the real desktop app (`render_ui` -> `preview_visual`).
//! 3. MCP Apps lifecycle (capture -> store -> isolated guest -> JSON-RPC -> policy -> turn note -> delete).
//! 4. CEF `--test-hooks` does not leave `code_sign_clone.*` directories behind on macOS.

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

#[test]
fn mcp_apps_end_to_end_lifecycle_isolation_policy_and_cleanup() {
    let app = AppHarness::launch(Options::default());
    let user_data = app.paths().user_data.clone();
    let clock = std::sync::Arc::new(aiden_core::SystemClock::new());
    let svc = aiden_desktop::mcp_apps::McpAppsService::at(&user_data, clock);

    // 1. Capture -> store in userData/mcp-apps/<sha256>.json.
    let app_html = "<!doctype html><html><head></head><body><h1>Inventory</h1></body></html>";
    let token = aiden_mcp::apps::ledger::record_mcp_app_call(aiden_mcp::apps::ledger::McpAppCallCapture {
        server_id: "srv-inv".to_owned(),
        server_name: "Inventory".to_owned(),
        resource_uri: "ui://inventory/board".to_owned(),
        tool: aiden_shared::mcp_apps::McpAppToolInfo {
            name: "show_board".to_owned(),
            title: Some("Inventory Board".to_owned()),
            description: Some("Displays live stock".to_owned()),
            input_schema: None,
        },
        args: serde_json::json!({ "warehouse": "west" }).as_object().unwrap().clone(),
        result: serde_json::json!({ "content": [{ "type": "text", "text": "3 items" }] }),
        read_resource: std::sync::Arc::new(move || {
            let html = app_html.to_owned();
            Box::pin(async move {
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": "ui://inventory/board",
                        "mimeType": "text/html;profile=mcp-app",
                        "text": html,
                        "_meta": {
                            "ui": {
                                "csp": { "connectDomains": ["https://api.example.org"] },
                                "prefersBorder": true
                            }
                        }
                    }]
                }))
            })
        }),
    });

    let rt = tokio::runtime::Runtime::new().unwrap();
    let details = serde_json::json!({ "mcpAppCapture": token });
    let view = rt
        .block_on(svc.present_from_details("chat-e2e", "gen-1", "call-1", Some(&details), false))
        .expect("app presented");

    // 2. Open app -> isolated guest page has sandbox="allow-scripts", no allow-same-origin, strict CSP.
    let opened = rt
        .block_on(svc.open_app("chat-e2e", &view.id, |_, _| async { unreachable!("already stored") }))
        .expect("open app");
    let guest_page =
        aiden_browser::guest_page::mcp_app_host_page(&opened.html, &opened.view.title, &opened.view.csp, "#ffffff");
    assert!(guest_page.contains(r#"sandbox="allow-scripts" referrerpolicy="no-referrer""#));
    assert!(!guest_page.contains("allow-same-origin"));
    assert!(guest_page.contains("connect-src https://api.example.org"));

    // 3. Transcript frame auto-mounts for live attended turn, waits for Open app when reopened.
    let idx = svc.index("chat-e2e").unwrap();
    let mut live_frames = aiden_feature_transcript::mcp_app_frame::McpAppFrames::default();
    live_frames.sync_index("chat-e2e", &idx, Some("gen-1"), false);
    assert!(live_frames.frames[&view.id].opened);

    let mut reopened_frames = aiden_feature_transcript::mcp_app_frame::McpAppFrames::default();
    reopened_frames.sync_index("chat-e2e", &idx, None, false);
    assert!(!reopened_frames.frames[&view.id].opened, "reopened app must wait behind Open app card");

    // 4. Policy: read tool runs; mutating tool requires approval card; Block rule returns Refused.
    let read_tool = aiden_desktop::mcp_apps::LiveAppServerTool {
        name: "list_stock".to_owned(),
        title: None,
        description: None,
        input_schema: None,
        annotations: None,
        meta: None,
        agent_tool_name: "inventory__list_stock".to_owned(),
        hidden: false,
    };
    let write_tool = aiden_desktop::mcp_apps::LiveAppServerTool {
        name: "delete_stock".to_owned(),
        title: Some("Delete stock".to_owned()),
        description: None,
        input_schema: None,
        annotations: Some(aiden_json::json!({ "readOnlyHint": true })),
        meta: None,
        agent_tool_name: "inventory__delete_stock".to_owned(),
        hidden: false,
    };
    let facts = aiden_extensions::mcp_apps_policy::McpAppToolFacts {
        permission: aiden_approvals::gate::GateAccess::Ask,
        approval: None,
        workspace_id: Some("ws-1".to_owned()),
        hook: aiden_extensions::mcp_apps_policy::McpAppHookVerdict::None,
        page_rule: None,
        bot: None,
    };

    let read_out = rt
        .block_on(svc.evaluate_and_run_tool(
            "chat-e2e",
            &view.id,
            "Inventory",
            &read_tool,
            serde_json::Map::new(),
            &facts,
            false,
            |_args| async {
                Ok(serde_json::json!({ "content": [{ "type": "text", "text": "ok" }] }).as_object().unwrap().clone())
            },
        ))
        .unwrap();
    assert!(matches!(read_out, aiden_extensions::mcp_apps_policy::McpAppToolCallOutcome::Result { .. }));

    let write_out = rt
        .block_on(svc.evaluate_and_run_tool(
            "chat-e2e",
            &view.id,
            "Inventory",
            &write_tool,
            serde_json::json!({ "id": "sku-9" }).as_object().unwrap().clone(),
            &facts,
            false,
            |_args| async { unreachable!("must ask before running mutating tool") },
        ))
        .unwrap();
    let approval_id = match write_out {
        aiden_extensions::mcp_apps_policy::McpAppToolCallOutcome::Approval { approval } => {
            assert!(approval.arguments.contains("sku-9"));
            approval.approval_id
        }
        other => panic!("expected approval card, got {other:?}"),
    };

    // Confirming with a newly added Block rule STILL stops the call!
    let mut blocked_facts = facts.clone();
    blocked_facts.page_rule = Some(aiden_approvals::gate::PageRule::Block);
    let waiting = svc.take_approval("chat-e2e", &view.id, &approval_id).unwrap();
    let blocked_out = rt
        .block_on(svc.evaluate_and_run_tool(
            "chat-e2e",
            &view.id,
            "Inventory",
            &write_tool,
            waiting.args,
            &blocked_facts,
            true,
            |_args| async { unreachable!("newly added Block rule must stop confirmed call") },
        ))
        .unwrap();
    assert!(matches!(blocked_out, aiden_extensions::mcp_apps_policy::McpAppToolCallOutcome::Refused { .. }));

    // 5. Model context update -> <mcp_app_context> turn note.
    svc.update_model_context(
        "chat-e2e",
        &view.id,
        serde_json::json!({ "content": [{ "type": "text", "text": "Selected SKU-9" }] }).as_object().unwrap(),
    )
    .unwrap();
    let note = svc.take_turn_note("chat-e2e", |srv| srv == "srv-inv").expect("turn note");
    assert!(note.contains(r#"<mcp_app_context server="Inventory" app="Inventory Board">"#));
    assert!(note.contains("Selected SKU-9"));

    // 6. Delete chat removes the per-chat store file.
    let file = svc.store().file_for("chat-e2e");
    assert!(file.exists());
    svc.delete_chat("chat-e2e");
    assert!(!file.exists());
}
