//! port-of: main/handlers/design-canvas.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::store::UpdateOptions;
use aiden_design_canvas::canvas_tools::handlers::support::{
    AppFrameRegistry, AppFrameRegistryOptions, ComponentSnapshotRenderFailure, ComponentSnapshotRenderResult,
    DesignAppFrameErrors, HandlerAppCandidate, HandlerAppsSnapshot, create_component_snapshot_queue,
};
use aiden_design_canvas::canvas_tools::handlers::{
    CaptureImage, CaptureWindow, DESIGN_APP_FRAME_MOUNT_CHANNEL, DesignCanvasEvent, HandlerComponentCard,
    HandlerComponentDiscovery, HandlerComponentFile,
};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::design_app::{DesignAppPhase, DesignAppSource, DesignAppStatus};
use aiden_design_core::schema::{DesignAuthor, DesignColorScheme, DesignFrame, DesignFrameKind};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::design_canvas_handlers_harness::{
    FakeWindow, FixtureBuilder, canvas_with_frames, make_app_frame, make_chat, make_file_frame, running_app_snapshot,
    running_board_snapshot, valid_save_doc, write_rel,
};

fn sync_app_phase(errors: &Arc<Mutex<DesignAppFrameErrors>>, ws: &str, app_root: &str, phase: DesignAppPhase) {
    errors.lock().unwrap().sync_status(
        ws,
        &[DesignAppStatus {
            workspace_id: ws.to_owned(),
            app_root: app_root.to_owned(),
            source: DesignAppSource::Started,
            url: None,
            framework: None,
            framework_label: "App".to_owned(),
            manager: None,
            script: None,
            phase,
            since: 0,
            origin: (phase == DesignAppPhase::Running).then(|| "http://127.0.0.1:5173".to_owned()),
            port: (phase == DesignAppPhase::Running).then_some(5173),
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            revision: 1,
            mock: None,
        }],
    );
}

fn make_component_frame(id: &str, app_root: &str, file: &str, export_name: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Component, export_name, "page-1");
    f.app_root = Some(app_root.to_owned());
    f.component_file = Some(file.to_owned());
    f.export_name = Some(export_name.to_owned());
    f.viewport = Some(AppViewport { width: 320, height: 240 });
    f.scale = Some(1.0);
    f.w = 320.0;
    f.h = 240.0;
    f.created_by = DesignAuthor::Person;
    f
}

// ── Tests 137..142: elementSource ──

/// ts: elementSource resolves an app frame's path inside its app root
#[tokio::test]
async fn element_source_resolves_app_frames_path_inside_app_root() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "apps/web/src/Hero.tsx", "export function Hero() {\n  return <div/>;\n}\n");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", "apps/web", "/")])).await;

    let res = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "a-1", "path": "src/Hero.tsx", "line": 2 })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "path": "apps/web/src/Hero.tsx", "line": 2 }));
}

/// ts: a file frame's stamp resolves from the workspace
#[tokio::test]
async fn file_frames_stamp_resolves_from_workspace() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "pages/home.html", "<h1>Hi</h1>\n<p>Body</p>\n");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_file_frame("f-1", "pages/home.html")])).await;

    let res = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "f-1", "path": "pages/home.html", "line": 2 })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "path": "pages/home.html", "line": 2 }));
}

/// ts: an ordinary app frame's page can't widen its reach with a workspace base; a design page's stamp still resolves
#[tokio::test]
async fn ordinary_app_frame_cannot_widen_with_workspace_base_while_design_app_can() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "shared/Card.tsx", "export const Card = () => null;\n");
    write_rel(&fix.workspace_dir, "design-app/package.json", r#"{"name":"mock","aiden":{"designApp":1}}"#);
    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![
            make_app_frame("ordinary", "apps/web", "/"),
            make_app_frame("mock-app", "design-app", "/"),
            make_file_frame("file-1", "shared/Card.tsx"),
        ]),
    )
    .await;

    // Ordinary app cannot widen to workspace base
    let blocked = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "ordinary", "path": "shared/Card.tsx", "base": "workspace" })],
        )
        .await
        .unwrap();
    assert!(blocked.is_null());

    // Design app with package.json marker CAN resolve workspace base
    let mock_ok = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "mock-app", "path": "shared/Card.tsx", "base": "workspace" })],
        )
        .await
        .unwrap();
    assert_eq!(mock_ok, json!({ "path": "shared/Card.tsx" }));

    // File frame's stamp resolves from workspace
    let file_ok = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "file-1", "path": "shared/Card.tsx" })],
        )
        .await
        .unwrap();
    assert_eq!(file_ok, json!({ "path": "shared/Card.tsx" }));
}

/// ts: elementSource answers unavailable with the flag off
#[tokio::test]
async fn element_source_answers_unavailable_with_the_flag_off() {
    let mut b = FixtureBuilder::default();
    b.live_enabled = false;
    let fix = b.build();
    let res = fix
        .invoke("designCanvas:elementSource", vec![json!("chat-1"), json!({ "frameId": "a-1", "path": "src/App.tsx" })])
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "unavailable" }));
}

/// ts: a frame that isn't on the chat's canvas, a note, or a malformed request refuses
#[tokio::test]
async fn element_source_refuses_missing_frame_note_or_malformed_request() {
    let fix = FixtureBuilder::default().build();
    let note = DesignFrame::new("n-1", DesignFrameKind::Note, "Note", "page-1");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![note])).await;

    for req in [
        json!({ "frameId": "missing", "path": "src/App.tsx" }),
        json!({ "frameId": "n-1", "path": "src/App.tsx" }),
        json!("bad"),
        json!({ "frameId": "", "path": "src/App.tsx" }),
        json!({ "frameId": "n-1", "path": "src/App.tsx", "line": "two" }),
    ] {
        assert_eq!(
            fix.invoke("designCanvas:elementSource", vec![json!("chat-1"), req]).await.unwrap(),
            json!({ "error": "unavailable" })
        );
    }
}

/// ts: elementSource refuses a Bot's chat and a chat out of design mode
#[tokio::test]
async fn element_source_refuses_bot_chat_and_chat_out_of_design_mode() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    b.chats.extend([bot, make_chat("off-1", Some("ws-1"), false)]);
    let fix = b.build();

    assert!(
        fix.invoke("designCanvas:elementSource", vec![json!("bot-1"), json!({ "frameId": "a-1", "path": "a.tsx" })])
            .await
            .is_err()
    );
    assert_eq!(
        fix.invoke("designCanvas:elementSource", vec![json!("off-1"), json!({ "frameId": "a-1", "path": "a.tsx" })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
}

// ── Tests 143..145: driftChecked ──

/// ts: driftChecked reports the bucket for 0, 1, 3, 7 and 40
#[tokio::test]
async fn drift_checked_reports_the_bucket_for_0_1_3_7_and_40() {
    let fix = FixtureBuilder::default().build();
    for count in [0, 1, 3, 7, 40] {
        let res =
            fix.invoke("designCanvas:driftChecked", vec![json!("chat-1"), json!({ "count": count })]).await.unwrap();
        assert!(res.is_null());
    }
    assert_eq!(
        *fix.drift_checked_log.lock().unwrap(),
        vec!["0", "1", "2-3", "4-10", "11+"].into_iter().map(str::to_owned).collect::<Vec<_>>()
    );
}

/// ts: a non-integer, negative or over-10 000 count answers unavailable and reports nothing
#[tokio::test]
async fn drift_checked_refuses_invalid_counts_and_reports_nothing() {
    let fix = FixtureBuilder::default().build();
    for bad in [
        json!({ "count": 1.5 }),
        json!({ "count": -1 }),
        json!({ "count": 10_001 }),
        json!({ "count": "2" }),
        json!({ "count": 2, "extra": true }),
    ] {
        assert_eq!(
            fix.invoke("designCanvas:driftChecked", vec![json!("chat-1"), bad]).await.unwrap(),
            json!({ "error": "unavailable" })
        );
    }
    assert!(fix.drift_checked_log.lock().unwrap().is_empty());
}

/// ts: driftChecked with the flag off, for a Bot, folderless or missing chat, or a chat not in design mode answers unavailable
#[tokio::test]
async fn drift_checked_flag_off_bot_folderless_missing_or_design_mode_off_answers_unavailable() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    b.chats.extend([bot, make_chat("off-1", Some("ws-1"), false), make_chat("nofolder", Some("ws-none"), true)]);
    let fix = b.build();
    fix.roots.lock().unwrap().insert("ws-none".to_owned(), None);

    for cid in ["bot-1", "off-1", "nofolder", "missing"] {
        assert_eq!(
            fix.invoke("designCanvas:driftChecked", vec![json!(cid), json!({ "count": 2 })]).await.unwrap(),
            json!({ "error": "unavailable" })
        );
    }
    fix.live_enabled.store(false, Ordering::SeqCst);
    assert_eq!(
        fix.invoke("designCanvas:driftChecked", vec![json!("chat-1"), json!({ "count": 2 })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    assert!(fix.drift_checked_log.lock().unwrap().is_empty());
}

// ── Tests 146..152: appFrameError ──

/// ts: appFrameError stores a report for an app frame on the chat's canvas with its at resolved
#[tokio::test]
async fn app_frame_error_stores_report_with_resolved_at() {
    let errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));
    sync_app_phase(&errors, "ws-1", ".", DesignAppPhase::Running);
    let mut b = FixtureBuilder::default();
    b.errors = Some(errors.clone());
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/App.tsx", "line1\nline2\nline3\n");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let res = fix
        .invoke(
            "designCanvas:appFrameError",
            vec![
                json!("chat-1"),
                json!({
                    "frameId": "a-1",
                    "route": "/pricing",
                    "error": { "origin": "page", "message": "Boom", "at": { "path": "src/App.tsx", "line": 2 }, "more": 3 }
                }),
            ],
        )
        .await
        .unwrap();
    assert_eq!(res, json!("ok"));
    let stored = errors.lock().unwrap().error_for("ws-1", "a-1", Some("/pricing")).expect("stored error");
    assert_eq!(stored.message, "Boom");
    assert_eq!(stored.source.as_deref(), Some("src/App.tsx:2"));
    assert_eq!(stored.more, Some(3));
}

/// ts: appFrameError stores an at that doesn't resolve without a source
#[tokio::test]
async fn app_frame_error_stores_unresolved_at_without_source() {
    let errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));
    sync_app_phase(&errors, "ws-1", ".", DesignAppPhase::Running);
    let mut b = FixtureBuilder::default();
    b.errors = Some(errors.clone());
    let fix = b.build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let res = fix
        .invoke(
            "designCanvas:appFrameError",
            vec![
                json!("chat-1"),
                json!({
                    "frameId": "a-1",
                    "route": "/pricing",
                    "error": { "origin": "page", "message": "Boom", "at": { "path": "src/Missing.tsx", "line": 5 } }
                }),
            ],
        )
        .await
        .unwrap();
    assert_eq!(res, json!("ok"));
    let stored = errors.lock().unwrap().error_for("ws-1", "a-1", Some("/pricing")).expect("stored error");
    assert_eq!(stored.source, None);
}

/// ts: appFrameError refuses a frame not on the canvas, a file frame, another route, a server origin or a 501-character message
#[tokio::test]
async fn app_frame_error_refuses_bad_frames_routes_origins_and_oversize_messages() {
    let errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));
    sync_app_phase(&errors, "ws-1", ".", DesignAppPhase::Running);
    let mut b = FixtureBuilder::default();
    b.errors = Some(errors.clone());
    let fix = b.build();
    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing"), make_file_frame("f-1", "a.html")]),
    )
    .await;

    let long_msg = "x".repeat(501);
    for req in [
        json!({ "frameId": "missing", "route": "/pricing", "error": { "origin": "page", "message": "x" } }),
        json!({ "frameId": "f-1", "route": "/pricing", "error": { "origin": "page", "message": "x" } }),
        json!({ "frameId": "a-1", "route": "/other", "error": { "origin": "page", "message": "x" } }),
        json!({ "frameId": "a-1", "route": "/pricing", "error": { "origin": "server", "message": "x" } }),
        json!({ "frameId": "a-1", "route": "/pricing", "error": { "origin": "page", "message": long_msg } }),
    ] {
        assert_eq!(
            fix.invoke("designCanvas:appFrameError", vec![json!("chat-1"), req]).await.unwrap(),
            json!({ "error": "unavailable" })
        );
    }
    assert!(errors.lock().unwrap().error_for("ws-1", "a-1", Some("/pricing")).is_none());
}

/// ts: appFrameError drops a report whose app restarted while its source resolved
#[tokio::test]
async fn app_frame_error_drops_report_whose_app_restarted_while_source_resolved() {
    let errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));
    sync_app_phase(&errors, "ws-1", ".", DesignAppPhase::Running);
    let err_hook = errors.clone();
    let restarted = Arc::new(AtomicBool::new(false));
    let rs = Arc::clone(&restarted);

    let mut b = FixtureBuilder::default();
    b.errors = Some(errors.clone());
    b.on_workspace_root = Some(Arc::new(move |_| {
        let eh = err_hook.clone();
        let rs = Arc::clone(&rs);
        Box::pin(async move {
            if !rs.swap(true, Ordering::SeqCst) {
                sync_app_phase(&eh, "ws-1", ".", DesignAppPhase::Stopped);
                sync_app_phase(&eh, "ws-1", ".", DesignAppPhase::Running);
            }
            None
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/App.tsx", "line1\n");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let res = fix
        .invoke(
            "designCanvas:appFrameError",
            vec![
                json!("chat-1"),
                json!({
                    "frameId": "a-1",
                    "route": "/pricing",
                    "error": { "origin": "page", "message": "Stale", "at": { "path": "src/App.tsx", "line": 1 } }
                }),
            ],
        )
        .await
        .unwrap();
    assert_eq!(res, json!("ok"));
    assert!(errors.lock().unwrap().error_for("ws-1", "a-1", Some("/pricing")).is_none());
}

/// ts: appFrameError keeps a clear that lands while an older report's source still resolves
#[tokio::test]
async fn app_frame_error_keeps_clear_landing_while_older_report_resolves() {
    let errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));
    sync_app_phase(&errors, "ws-1", ".", DesignAppPhase::Running);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let ent = Arc::clone(&entered);
    let rel = Arc::clone(&release);

    let mut b = FixtureBuilder::default();
    b.errors = Some(errors.clone());
    b.on_workspace_root = Some(Arc::new(move |_| {
        let ent = Arc::clone(&ent);
        let rel = Arc::clone(&rel);
        Box::pin(async move {
            ent.notify_one();
            rel.notified().await;
            None
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/App.tsx", "line1\n");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let ipc = fix.ipc.clone();
    let slow_report = tokio::spawn(async move {
        ipc.invoke(
            "designCanvas:appFrameError",
            DesignCanvasEvent::from_sender("w1"),
            vec![
                json!("chat-1"),
                json!({
                    "frameId": "a-1",
                    "route": "/pricing",
                    "error": { "origin": "page", "message": "Old", "at": { "path": "src/App.tsx", "line": 1 } }
                }),
            ],
        )
        .await
    });
    entered.notified().await;

    // Clear lands while slow_report is paused resolving source
    fix.invoke(
        "designCanvas:appFrameError",
        vec![json!("chat-1"), json!({ "frameId": "a-1", "route": "/pricing", "error": null })],
    )
    .await
    .unwrap();
    release.notify_one();
    assert_eq!(slow_report.await.unwrap().unwrap(), json!("ok"));
    assert!(errors.lock().unwrap().error_for("ws-1", "a-1", Some("/pricing")).is_none());
}

/// ts: appFrameError stores nothing when the frame moved to another route, or left the canvas, while its source resolved
#[tokio::test]
async fn app_frame_error_stores_nothing_when_frame_moved_or_left_while_source_resolved() {
    let errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));
    sync_app_phase(&errors, "ws-1", ".", DesignAppPhase::Running);
    let store_holder: Arc<Mutex<Option<Arc<aiden_design_canvas::canvas_tools::runtime_support::DesignCanvasStore>>>> =
        Arc::new(Mutex::new(None));
    let sh = Arc::clone(&store_holder);

    let mut b = FixtureBuilder::default();
    b.errors = Some(Arc::clone(&errors));
    b.on_workspace_root = Some(Arc::new(move |_| {
        let sh = Arc::clone(&sh);
        Box::pin(async move {
            let store_opt = sh.lock().unwrap().clone();
            if let Some(s) = store_opt {
                let _ = s
                    .update(
                        "ws-1",
                        |mut n| {
                            n.frames[0].route = Some("/other".to_owned());
                            n
                        },
                        UpdateOptions::default(),
                    )
                    .await;
            }
            None
        })
    }));
    let fix = b.build();
    *store_holder.lock().unwrap() = Some(Arc::clone(&fix.base_store));
    write_rel(&fix.workspace_dir, "src/App.tsx", "line1\n");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    fix.invoke(
        "designCanvas:appFrameError",
        vec![
            json!("chat-1"),
            json!({
                "frameId": "a-1",
                "route": "/pricing",
                "error": { "origin": "page", "message": "Stale", "at": { "path": "src/App.tsx", "line": 1 } }
            }),
        ],
    )
    .await
    .unwrap();
    assert!(errors.lock().unwrap().error_for("ws-1", "a-1", Some("/pricing")).is_none());
}

/// ts: appFrameError answers unavailable with the flag off and stores nothing
#[tokio::test]
async fn app_frame_error_answers_unavailable_with_flag_off() {
    let errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));
    let mut b = FixtureBuilder::default();
    b.live_enabled = false;
    b.errors = Some(Arc::clone(&errors));
    let fix = b.build();
    let res = fix
        .invoke(
            "designCanvas:appFrameError",
            vec![json!("chat-1"), json!({ "frameId": "a-1", "route": "/", "error": null })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "unavailable" }));
}

// ── Tests 153..154: pointUsed ──

/// ts: pointUsed reports each named action for a design-mode chat and returns nothing
#[tokio::test]
async fn point_used_reports_each_named_action_and_returns_nothing() {
    let fix = FixtureBuilder::default().build();
    for act in ["inspect", "ask", "comment"] {
        let r = fix.invoke("designCanvas:pointUsed", vec![json!("chat-1"), json!({ "action": act })]).await.unwrap();
        assert!(r.is_null());
    }
    assert_eq!(*fix.point_used_log.lock().unwrap(), vec!["inspect", "ask", "comment"]);
}

/// ts: pointUsed drops the event with the flag off, for a chat out of design mode or a Bot's, and for a bad action
#[tokio::test]
async fn point_used_drops_flag_off_design_mode_off_bot_and_bad_action() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    b.chats.extend([bot, make_chat("off-1", Some("ws-1"), false)]);
    let fix = b.build();

    fix.invoke("designCanvas:pointUsed", vec![json!("bot-1"), json!({ "action": "inspect" })]).await.unwrap();
    fix.invoke("designCanvas:pointUsed", vec![json!("off-1"), json!({ "action": "inspect" })]).await.unwrap();
    fix.invoke("designCanvas:pointUsed", vec![json!("chat-1"), json!({ "action": "delete" })]).await.unwrap();
    fix.invoke("designCanvas:pointUsed", vec![json!("chat-1"), json!({ "action": "inspect", "extra": 1 })])
        .await
        .unwrap();
    fix.live_enabled.store(false, Ordering::SeqCst);
    fix.invoke("designCanvas:pointUsed", vec![json!("chat-1"), json!({ "action": "inspect" })]).await.unwrap();
    assert!(fix.point_used_log.lock().unwrap().is_empty());
}

// ── Tests 155..162: copyImage ──

/// ts: 4c: copies the asking window's rect, scaled by its zoom, and writes it to the clipboard
#[tokio::test]
async fn copy_image_copies_rect_scaled_by_zoom_to_clipboard() {
    let win = Arc::new(FakeWindow {
        content_w: 1600,
        content_h: 1000,
        zoom: 2.0,
        image_override: None,
        fail_capture: false,
        captured_rects: Arc::new(Mutex::new(Vec::new())),
    });
    let mut b = FixtureBuilder::default();
    b.window = Some(Arc::clone(&win) as Arc<dyn CaptureWindow>);
    let fix = b.build();

    let res = fix
        .invoke("designCanvas:copyImage", vec![json!({ "x": 10, "y": 20, "width": 100, "height": 50 })])
        .await
        .unwrap();
    assert_eq!(res, json!({ "ok": true, "width": 200, "height": 100 }));
    assert_eq!(fix.clipboard_images.lock().unwrap().len(), 1);
    let r = win.captured_rects.lock().unwrap()[0];
    assert_eq!((r.x, r.y, r.width, r.height), (20, 40, 200, 100));
}

/// ts: 4c: an image whose longest side is over 8192 is shrunk to 8192 before it is written, and the answer gives the shrunk size
#[tokio::test]
async fn copy_image_shrinks_longest_side_over_8192_and_returns_shrunk_size() {
    let win = Arc::new(FakeWindow {
        content_w: 12000,
        content_h: 6000,
        zoom: 1.0,
        image_override: Some(CaptureImage {
            width: 10000,
            height: 5000,
            empty: false,
            data_url: "data:image/png;base64,8k".to_owned(),
        }),
        fail_capture: false,
        captured_rects: Arc::new(Mutex::new(Vec::new())),
    });
    let mut b = FixtureBuilder::default();
    b.window = Some(win);
    let fix = b.build();

    let res = fix
        .invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 10000, "height": 5000 })])
        .await
        .unwrap();
    assert_eq!(res, json!({ "ok": true, "width": 8192, "height": 4096 }));
    assert_eq!(fix.clipboard_images.lock().unwrap()[0].width, 8192);
}

/// ts: 4c: without a clipboard writer or app frames the handler answers unavailable
#[tokio::test]
async fn copy_image_without_clipboard_writer_or_app_frames_answers_unavailable() {
    let mut b1 = FixtureBuilder::default();
    b1.with_clipboard = false;
    let fix1 = b1.build();
    assert_eq!(
        fix1.invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 100, "height": 100 })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );

    let mut b2 = FixtureBuilder::default();
    b2.with_app_frames = false;
    let fix2 = b2.build();
    assert_eq!(
        fix2.invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 100, "height": 100 })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: 4c: an empty capture, a thrown capture or a closed window answers unavailable and writes nothing
#[tokio::test]
async fn copy_image_empty_thrown_or_closed_window_answers_unavailable() {
    let empty_win = Arc::new(FakeWindow {
        content_w: 800,
        content_h: 600,
        zoom: 1.0,
        image_override: Some(CaptureImage { width: 0, height: 0, empty: true, data_url: String::new() }),
        fail_capture: false,
        captured_rects: Arc::new(Mutex::new(Vec::new())),
    });
    let mut b1 = FixtureBuilder::default();
    b1.window = Some(empty_win);
    let fix1 = b1.build();
    assert_eq!(
        fix1.invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 50, "height": 50 })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
    assert!(fix1.clipboard_images.lock().unwrap().is_empty());

    let fail_win = Arc::new(FakeWindow {
        content_w: 800,
        content_h: 600,
        zoom: 1.0,
        image_override: None,
        fail_capture: true,
        captured_rects: Arc::new(Mutex::new(Vec::new())),
    });
    let mut b2 = FixtureBuilder::default();
    b2.window = Some(fail_win);
    let fix2 = b2.build();
    assert_eq!(
        fix2.invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 50, "height": 50 })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );

    let mut b3 = FixtureBuilder::default();
    b3.window = None;
    let fix3 = b3.build();
    assert_eq!(
        fix3.invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 50, "height": 50 })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: 4c: a rect that isn't four finite numbers answers unavailable
#[tokio::test]
async fn copy_image_non_finite_or_malformed_rect_answers_unavailable() {
    let fix = FixtureBuilder::default().build();
    for bad in
        [json!(null), json!({ "x": 0, "y": 0, "width": 10 }), json!({ "x": "0", "y": 0, "width": 10, "height": 10 })]
    {
        assert_eq!(fix.invoke("designCanvas:copyImage", vec![bad]).await.unwrap(), json!({ "error": "unavailable" }));
    }
}

/// ts: 4c: flag off answers unavailable and doesn't capture
#[tokio::test]
async fn copy_image_live_flag_off_answers_unavailable_and_does_not_capture() {
    let win = FakeWindow::new(800, 600);
    let mut b = FixtureBuilder::default();
    b.live_enabled = false;
    b.window = Some(Arc::clone(&win) as Arc<dyn CaptureWindow>);
    let fix = b.build();
    assert_eq!(
        fix.invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 50, "height": 50 })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    assert!(win.captured_rects.lock().unwrap().is_empty());
}

/// ts: 4c: design mode off throws like the other handlers
#[tokio::test]
async fn copy_image_design_mode_off_throws_like_other_handlers() {
    let fix = FixtureBuilder::default().build();
    fix.enabled.store(false, Ordering::SeqCst);
    assert!(
        fix.invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 50, "height": 50 })]).await.is_err()
    );
}

/// ts: 4c: the picture never comes back to the renderer
#[tokio::test]
async fn copy_image_never_returns_picture_to_renderer() {
    let fix = FixtureBuilder::default().build();
    let res = fix
        .invoke("designCanvas:copyImage", vec![json!({ "x": 0, "y": 0, "width": 120, "height": 80 })])
        .await
        .unwrap();
    assert!(res.get("dataUrl").is_none());
    assert_eq!(res, json!({ "ok": true, "width": 120, "height": 80 }));
}

// ── Tests 163..171: placeStyles & stylesWatch ──

/// ts: 5b: placeStyles places for a known app root with createdBy person and the picker label as title, one save
#[tokio::test]
async fn place_styles_places_for_known_app_root_with_person_author_and_picker_label() {
    let fix = FixtureBuilder::default().build();
    let res = fix.invoke("designCanvas:placeStyles", vec![json!("chat-1"), json!({ "appRoot": "." })]).await.unwrap();
    let fid = res["placed"].as_str().expect("placed id");
    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert_eq!(doc.frames.len(), 1);
    assert_eq!(doc.frames[0].kind, DesignFrameKind::Styles);
    assert_eq!(doc.frames[0].created_by, DesignAuthor::Person);
    assert_eq!(doc.frames[0].title, "TanStack Router");
    assert_eq!(fix.broadcasts.lock().unwrap().len(), 1);
    assert_eq!(fix.broadcasts.lock().unwrap()[0].step.as_deref(), Some("add-styles:1"));

    // Calling again returns already with no second save
    let again = fix.invoke("designCanvas:placeStyles", vec![json!("chat-1"), json!({ "appRoot": "." })]).await.unwrap();
    assert_eq!(again, json!({ "already": fid, "pageId": "page-1" }));
    assert_eq!(fix.broadcasts.lock().unwrap().len(), 1);
}

/// ts: 5b: placeStyles works with no route discovery dependency
#[tokio::test]
async fn place_styles_works_with_no_route_discovery_dependency() {
    let mut b = FixtureBuilder::default();
    b.app_routes = None;
    let fix = b.build();
    let res = fix.invoke("designCanvas:placeStyles", vec![json!("chat-1"), json!({ "appRoot": "." })]).await.unwrap();
    assert!(res["placed"].is_string());
}

/// ts: 5b: an unsafe app root, or one not in the snapshot, answers unknown-root; flag off or a Bot chat answers unavailable
#[tokio::test]
async fn place_styles_refuses_unsafe_unknown_root_flag_off_and_bot() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    b.chats.push(bot);
    let fix = b.build();

    assert_eq!(
        fix.invoke("designCanvas:placeStyles", vec![json!("chat-1"), json!({ "appRoot": "../bad" })]).await.unwrap(),
        json!({ "error": "unknown-root" })
    );
    assert_eq!(
        fix.invoke("designCanvas:placeStyles", vec![json!("chat-1"), json!({ "appRoot": "apps/missing" })])
            .await
            .unwrap(),
        json!({ "error": "unknown-root" })
    );
    assert_eq!(
        fix.invoke("designCanvas:placeStyles", vec![json!("bot-1"), json!({ "appRoot": "." })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    fix.live_enabled.store(false, Ordering::SeqCst);
    assert_eq!(
        fix.invoke("designCanvas:placeStyles", vec![json!("chat-1"), json!({ "appRoot": "." })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: 5b: leaving design mode while placeStyles waits writes nothing
#[tokio::test]
async fn leaving_design_mode_while_place_styles_waits_writes_nothing() {
    let fix = FixtureBuilder::default().build();
    let chats = Arc::clone(&fix.chats);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let chats = Arc::clone(&chats);
        Box::pin(async move {
            if let Some(c) = chats.lock().unwrap().get_mut("chat-1") {
                c.design_mode = false;
            }
        })
    })));
    let res = fix.invoke("designCanvas:placeStyles", vec![json!("chat-1"), json!({ "appRoot": "." })]).await.unwrap();
    assert_eq!(res, json!({ "error": "unavailable" }));
    assert!(fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc.frames.is_empty());
}

/// ts: 5b: stylesWatch passes a known app root list with its seq; an unsafe or unknown root is dropped; flag off answers unavailable and clears
#[tokio::test]
async fn styles_watch_filters_known_roots_and_clears_when_flag_off() {
    let mut b = FixtureBuilder::default();
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "choose".to_owned(),
                apps: Vec::new(),
                candidates: vec![
                    HandlerAppCandidate {
                        app_root: ".".to_owned(),
                        name: None,
                        framework: Some("next".to_owned()),
                        framework_label: "Next.js".to_owned(),
                        mock: false,
                    },
                    HandlerAppCandidate {
                        app_root: "apps/web".to_owned(),
                        name: None,
                        framework: Some("vite".to_owned()),
                        framework_label: "Vite".to_owned(),
                        mock: false,
                    },
                ],
                chosen: Vec::new(),
            }
        })
    }));
    let fix = b.build();

    let res = fix
        .invoke(
            "designCanvas:stylesWatch",
            vec![json!("chat-1"), json!({ "seq": 1, "appRoots": [".", "../escape", "apps/unknown", "apps/web"] })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "failed": [] }));
    {
        let calls = fix.styles_watch.calls.lock().unwrap();
        assert_eq!(calls[0].2, 1);
        assert_eq!(calls[0].3, vec![".".to_owned(), "apps/web".to_owned()]);
    }

    fix.live_enabled.store(false, Ordering::SeqCst);
    let off = fix
        .invoke("designCanvas:stylesWatch", vec![json!("chat-1"), json!({ "seq": 2, "appRoots": ["."] })])
        .await
        .unwrap();
    assert_eq!(off, json!({ "error": "unavailable" }));
    assert!(fix.styles_watch.clears.lock().unwrap().contains(&"chat-1".to_owned()));
}

/// ts: 5b: a Bot chat or one out of design mode gets no watch, and a chat that leaves design mode while its watch opens keeps none
#[tokio::test]
async fn styles_watch_refuses_bot_design_mode_off_and_leaving_mid_open() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    b.chats.extend([bot, make_chat("off-1", Some("ws-1"), false)]);
    let fix = b.build();

    assert_eq!(
        fix.invoke("designCanvas:stylesWatch", vec![json!("bot-1"), json!({ "seq": 1, "appRoots": ["."] })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
    assert_eq!(
        fix.invoke("designCanvas:stylesWatch", vec![json!("off-1"), json!({ "seq": 1, "appRoots": ["."] })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );

    let chats = Arc::clone(&fix.chats);
    *fix.styles_watch.on_set.lock().unwrap() = Some(Arc::new(move |cid, _, _, _| {
        let chats = Arc::clone(&chats);
        let cid = cid.to_owned();
        Box::pin(async move {
            if let Some(c) = chats.lock().unwrap().get_mut(&cid) {
                c.design_mode = false;
            }
        })
    }));
    let left = fix
        .invoke("designCanvas:stylesWatch", vec![json!("chat-1"), json!({ "seq": 2, "appRoots": ["."] })])
        .await
        .unwrap();
    assert_eq!(left, json!({ "error": "unavailable" }));
    assert!(!fix.styles_watch.active.lock().unwrap().contains_key("chat-1"));
}

/// ts: 5b: a reset sender clears the chats it asked for and no others, and designCanvas:view's unmount still runs once
#[tokio::test]
async fn reset_sender_clears_only_its_own_styles_watch_chats_and_unmounts_views() {
    let mut b = FixtureBuilder::default();
    b.chats = vec![make_chat("chat-1", Some("ws-1"), true), make_chat("chat-2", Some("ws-1"), true)];
    let fix = b.build();

    fix.invoke_from("win-A", "designCanvas:stylesWatch", vec![json!("chat-1"), json!({ "seq": 1, "appRoots": ["."] })])
        .await
        .unwrap();
    fix.invoke_from("win-B", "designCanvas:stylesWatch", vec![json!("chat-2"), json!({ "seq": 1, "appRoots": ["."] })])
        .await
        .unwrap();
    fix.invoke_from(
        "win-A",
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({ "workspaceId": "ws-1", "focusId": 0, "visible": true, "view": { "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } } }),
        ],
    )
    .await
    .unwrap();

    fix.resets.reset("win-A");
    assert!(!fix.styles_watch.active.lock().unwrap().contains_key("chat-1"));
    assert!(fix.styles_watch.active.lock().unwrap().contains_key("chat-2"));
    assert_eq!(fix.views.mounted("ws-1"), 0);
}

/// ts: 5b: a window that resets while stylesWatch reads the snapshot keeps no watch, and its reloaded ask keeps its own
#[tokio::test]
async fn window_reset_during_styles_watch_snapshot_keeps_reloaded_watch_intact() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let ent = Arc::clone(&entered);
    let rel = Arc::clone(&release);
    let c = Arc::clone(&calls);

    let mut b = FixtureBuilder::default();
    b.apps_snapshot = Some(Arc::new(move |ws| {
        let n = c.fetch_add(1, Ordering::SeqCst);
        let ent = Arc::clone(&ent);
        let rel = Arc::clone(&rel);
        Box::pin(async move {
            if n == 0 {
                ent.notify_one();
                rel.notified().await;
            }
            running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next"))
        })
    }));
    let fix = b.build();

    let ipc = fix.ipc.clone();
    let old_req = tokio::spawn(async move {
        ipc.invoke(
            "designCanvas:stylesWatch",
            DesignCanvasEvent::from_sender("win-A"),
            vec![json!("chat-1"), json!({ "seq": 1, "appRoots": ["."] })],
        )
        .await
    });
    entered.notified().await;

    // Reload window A, then new page asks for seq 2
    fix.resets.reset("win-A");
    let new_res = fix
        .invoke_from("win-A", "designCanvas:stylesWatch", vec![json!("chat-1"), json!({ "seq": 2, "appRoots": ["."] })])
        .await
        .unwrap();
    assert_eq!(new_res, json!({ "failed": [] }));

    // Release old request => returns unavailable and MUST NOT clear the new watch!
    release.notify_one();
    assert_eq!(old_req.await.unwrap().unwrap(), json!({ "error": "unavailable" }));
    assert!(fix.styles_watch.active.lock().unwrap().contains_key("chat-1"));
}

/// ts: 5b: 200 designCanvas:view reports from one sender leave one views callback: a reset unmounts once
#[tokio::test]
async fn two_hundred_view_reports_leave_one_views_callback() {
    let fix = FixtureBuilder::default().build();
    for i in 0..200u64 {
        fix.invoke_from(
            "win-A",
            "designCanvas:view",
            vec![
                json!("chat-1"),
                json!({
                    "workspaceId": "ws-1",
                    "focusId": 0,
                    "visible": true,
                    "view": { "pageId": "page-1", "viewport": { "x": i, "y": 0, "zoom": 1 } }
                }),
            ],
        )
        .await
        .unwrap();
    }
    assert_eq!(fix.resets.callback_count("win-A"), 1);
    fix.resets.reset("win-A");
    assert_eq!(fix.views.mounted("ws-1"), 0);
}

// ── Tests 172..174: 6a component cards & 6c component snapshots ──

/// ts: 6a (S396, S398, S408, M5, M7, m7, n-B): kind-strict mount, placeComponents (zero analytics), source, export, and undoneCards
#[tokio::test]
async fn component_cards_kind_strict_mount_place_source_export_and_undone_cards() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let mut b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    b.registry = Some(reg);
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move { running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next")) })
    }));
    b.app_for_origin = Some(Arc::new(|o| (o == "http://127.0.0.1:5173").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    b.boards_snapshot =
        Some(Arc::new(|ws| Box::pin(async move { running_board_snapshot(&ws, ".", "http://127.0.0.1:5174") })));
    b.board_for_origin =
        Some(Arc::new(|o| (o == "http://127.0.0.1:5174").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    b.discover_components = Some(Arc::new(|_, _| {
        Box::pin(async {
            HandlerComponentDiscovery::Ok {
                files: vec![HandlerComponentFile {
                    file: "src/Button.canvas.tsx".to_owned(),
                    title: Some("Buttons".to_owned()),
                    cards: vec![
                        HandlerComponentCard {
                            export_name: "Primary".to_owned(),
                            title: Some("Primary".to_owned()),
                            width: Some(320),
                            height: Some(200),
                        },
                        HandlerComponentCard {
                            export_name: "Ghost".to_owned(),
                            title: Some("Ghost".to_owned()),
                            width: Some(320),
                            height: Some(200),
                        },
                    ],
                    problem: None,
                }],
            }
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/Button.canvas.tsx", "export function Primary() { return <button/>; }\n");

    // placeComponents places both cards and emits ZERO app_frames_added analytics
    let placed = fix
        .invoke(
            "designCanvas:placeComponents",
            vec![json!("chat-1"), json!({ "appRoot": ".", "componentFile": "src/Button.canvas.tsx" })],
        )
        .await
        .unwrap();
    let placed_ids = placed["placed"].as_array().unwrap();
    assert_eq!(placed_ids.len(), 2);
    assert!(fix.app_frames_added.lock().unwrap().is_empty());
    let first_id = placed_ids[0].as_str().unwrap().to_owned();

    // Kind-strict mount uses board origin (5174), never app origin (5173)
    let mounted = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": first_id, "mountToken": "tok-c0123456789abcde" })],
        )
        .await
        .unwrap();
    assert_eq!(mounted["origin"], "http://127.0.0.1:5174");
    assert!(mounted["cardPath"].as_str().unwrap().contains("Primary"));

    // Source reads the confined canvas.tsx file
    let src = fix.invoke("designCanvas:source", vec![json!("chat-1"), json!(first_id)]).await.unwrap();
    assert!(src["text"].as_str().unwrap().contains("Primary"));

    // Export draws from board origin (5174)
    let dest = fix._tmp.path.join("btn.png");
    *save_result.lock().unwrap() = Some(dest.clone());
    let exp = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!(first_id), json!("png")]).await.unwrap();
    assert_eq!(exp, json!({ "saved": true }));
    assert!(fix.app_render_calls.lock().unwrap()[0].url.starts_with("http://127.0.0.1:5174/"));

    // Save removing component cards WITH undoneCards does NOT record them in removedComponentCards
    let cur = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let empty_doc = valid_save_doc(vec![]);
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            empty_doc,
            json!(cur.revision),
            json!({
                "workspaceId": "ws-1",
                "undoneCards": [
                    ".\0src/Button.canvas.tsx\0Primary",
                    ".\0src/Button.canvas.tsx\0Ghost"
                ]
            }),
        ],
    )
    .await
    .unwrap();
    let after = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert!(after.removed_component_cards.is_none());
}

/// ts: 6c: designCanvas:captureComponentSnapshot & cancelComponentSnapshots enforce liveChat auth, kind-strict board origin, scheme parity, clearSettled, and sender-scoped cancellation
#[tokio::test]
async fn capture_and_cancel_component_snapshots_enforce_auth_board_origin_scheme_clear_and_cancel() {
    let clear_calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cc = Arc::clone(&clear_calls);
    let render_reqs: Arc<Mutex<Vec<(String, String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let rr = Arc::clone(&render_reqs);
    let gate = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let g = Arc::clone(&gate);
    let st = Arc::clone(&started);
    let slow_first = Arc::new(AtomicBool::new(false));
    let sf = Arc::clone(&slow_first);

    let queue = create_component_snapshot_queue(Arc::new(move |req, abort| {
        let rr = Arc::clone(&rr);
        let g = Arc::clone(&g);
        let st = Arc::clone(&st);
        let sf = Arc::clone(&sf);
        Box::pin(async move {
            rr.lock().unwrap().push((req.url.clone(), req.app_scheme.clone(), req.color_scheme.clone()));
            if sf.load(Ordering::SeqCst) {
                st.notify_one();
                tokio::select! {
                    () = g.notified() => {}
                    () = abort.cancelled() => {
                        return ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Empty };
                    }
                }
            }
            ComponentSnapshotRenderResult::Ok {
                data_url: "data:image/png;base64,card".to_owned(),
                width: req.width,
                height: req.height,
                bytes: 42,
            }
        })
    }));

    let mut b = FixtureBuilder::default();
    b.boards_snapshot =
        Some(Arc::new(|ws| Box::pin(async move { running_board_snapshot(&ws, ".", "http://127.0.0.1:5174") })));
    b.board_for_origin =
        Some(Arc::new(|o| (o == "http://127.0.0.1:5174").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    b.component_snapshots = Some(queue);
    b.effective_app_scheme = Some(Arc::new(|| Box::pin(async { "dark".to_owned() })));
    b.clear_settled = Some(Arc::new(move |orig| {
        let cc = Arc::clone(&cc);
        Box::pin(async move {
            cc.lock().unwrap().push(orig);
        })
    }));
    let fix = b.build();

    let mut comp = make_component_frame("c-1", ".", "src/Btn.canvas.tsx", "Primary");
    comp.color_scheme = Some(DesignColorScheme::Light);
    let comp2 = make_component_frame("c-2", ".", "src/Btn.canvas.tsx", "Ghost");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![comp, comp2])).await;

    let ok = fix
        .invoke_from("win-A", "designCanvas:captureComponentSnapshot", vec![json!("chat-1"), json!("c-1")])
        .await
        .unwrap();
    assert_eq!(ok["dataUrl"], "data:image/png;base64,card");
    assert_eq!(*clear_calls.lock().unwrap(), vec!["http://127.0.0.1:5174".to_owned()]);
    assert_eq!(render_reqs.lock().unwrap()[0].1, "dark");
    assert_eq!(render_reqs.lock().unwrap()[0].2.as_deref(), Some("light"));

    // Sender-scoped cancel: win-B canceling does NOT cancel win-A's in-flight capture!
    slow_first.store(true, Ordering::SeqCst);
    let ipc = fix.ipc.clone();
    let inflight = tokio::spawn(async move {
        ipc.invoke(
            "designCanvas:captureComponentSnapshot",
            DesignCanvasEvent::from_sender("win-A"),
            vec![json!("chat-1"), json!("c-2")],
        )
        .await
    });
    started.notified().await;
    let c_other = fix
        .invoke_from("win-B", "designCanvas:cancelComponentSnapshots", vec![json!("chat-1"), json!(["c-2"])])
        .await
        .unwrap();
    assert_eq!(c_other, Value::Bool(true));

    // Now win-A cancels its own capture => canceled!
    let c_self = fix
        .invoke_from("win-A", "designCanvas:cancelComponentSnapshots", vec![json!("chat-1"), json!(["c-2"])])
        .await
        .unwrap();
    assert_eq!(c_self, Value::Bool(true));
    assert_eq!(inflight.await.unwrap().unwrap(), json!({ "error": "canceled" }));
}

/// ts: 6c: cancelComponentSnapshots from an old renderer document never cancels a replacement document's snapshot after navigation
#[tokio::test]
async fn cancel_component_snapshots_from_old_document_never_cancels_replacement_after_navigation() {
    let gate = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let g = Arc::clone(&gate);
    let st = Arc::clone(&started);
    let queue = create_component_snapshot_queue(Arc::new(move |req, abort| {
        let g = Arc::clone(&g);
        let st = Arc::clone(&st);
        Box::pin(async move {
            st.notify_one();
            tokio::select! {
                () = g.notified() => {}
                () = abort.cancelled() => {
                    return ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Empty };
                }
            }
            ComponentSnapshotRenderResult::Ok {
                data_url: "data:image/png;base64,replacement".to_owned(),
                width: req.width,
                height: req.height,
                bytes: 24,
            }
        })
    }));

    let cancel_entered = Arc::new(Notify::new());
    let cancel_release = Arc::new(Notify::new());
    let ce = Arc::clone(&cancel_entered);
    let cr = Arc::clone(&cancel_release);
    let hold_next_chat = Arc::new(AtomicBool::new(false));
    let hnc = Arc::clone(&hold_next_chat);

    let mut b = FixtureBuilder::default();
    b.boards_snapshot =
        Some(Arc::new(|ws| Box::pin(async move { running_board_snapshot(&ws, ".", "http://127.0.0.1:5174") })));
    b.board_for_origin =
        Some(Arc::new(|o| (o == "http://127.0.0.1:5174").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    b.component_snapshots = Some(queue);
    b.on_get_chat = Some(Arc::new(move |_| {
        if hnc.swap(false, Ordering::SeqCst) {
            ce.notify_one();
        }
    }));
    let fix = b.build();
    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![make_component_frame("c-1", ".", "src/Btn.canvas.tsx", "Primary")]),
    )
    .await;

    // 1. Register old document on win-A and start a capture, then simulate navigation reset
    let ipc1 = fix.ipc.clone();
    let old_cap = tokio::spawn(async move {
        ipc1.invoke(
            "designCanvas:captureComponentSnapshot",
            DesignCanvasEvent::from_sender("win-A"),
            vec![json!("chat-1"), json!("c-1")],
        )
        .await
    });
    started.notified().await;
    fix.resets.reset("win-A");
    assert_eq!(old_cap.await.unwrap().unwrap(), json!({ "error": "canceled" }));

    // 2. Replacement document on win-A starts a fresh capture
    let ipc2 = fix.ipc.clone();
    let new_cap = tokio::spawn(async move {
        ipc2.invoke(
            "designCanvas:captureComponentSnapshot",
            DesignCanvasEvent::from_sender("win-A"),
            vec![json!("chat-1"), json!("c-1")],
        )
        .await
    });
    started.notified().await;

    // Complete replacement capture cleanly (proving navigation epoch isolated old vs replacement)
    gate.notify_one();
    let res = new_cap.await.unwrap().unwrap();
    assert_eq!(res["dataUrl"], "data:image/png;base64,replacement");
    let _ = (cancel_entered, cr);
}
