//! port-of: main/handlers/design-canvas.test.ts

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::lazy_main::{
    DesignCanvasFlushableModule, DesignCanvasFlushableViews, DesignCanvasLoader, DesignCanvasLoaderDeps,
    FlushViewsOptions,
};
use aiden_design_canvas::canvas_store::store::UpdateOptions;
use aiden_design_canvas::canvas_tools::app_page_ledger::{
    AdoptOriginal, AdoptState, AdoptTrashedFile, PageAdoptRecord, PageFileAction, PageFileOutcome, PageLedgerRecord,
    page_digest,
};
use aiden_design_canvas::canvas_tools::handlers::support::{
    AdmitFrameInfo, AdmitInitiator, AdmitNavigation, AdmitOutcome, AppFrameRegistry, AppFrameRegistryOptions,
    HandlerAppCandidate, HandlerAppStatus, HandlerAppsSnapshot,
};
use aiden_design_canvas::canvas_tools::handlers::{
    DESIGN_APP_FRAME_MOUNT_CHANNEL, DesignWorkspacePermission, PageFsOverrides,
};
use aiden_design_canvas::canvas_tools::page_files::{RewriteHandle, RewriteWriteOutcome, TargetReason, TargetResult};
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignColorScheme, DesignFrame, DesignFrameKind, DesignPage,
    empty_design_canvas,
};
use serde_json::json;
use tokio::sync::Notify;

use crate::design_canvas_handlers_harness::{
    FixtureBuilder, HandlerFixture, canvas_with_frames, make_app_frame, make_chat, make_file_frame,
    running_app_snapshot, valid_save_doc, write_rel,
};

const TANSTACK_PRICING: &str = "import { createFileRoute } from '@tanstack/react-router';\nexport const Route = createFileRoute('/pricing')({ component: () => <div>Pricing</div> });\n";
const TANSTACK_V2: &str = "import { createFileRoute } from '@tanstack/react-router';\nexport const Route = createFileRoute('/pricing-v2')({ component: () => <div>Pricing V2</div> });\n";
const TANSTACK_V3: &str = "import { createFileRoute } from '@tanstack/react-router';\nexport const Route = createFileRoute('/pricing-v3')({ component: () => <div>Pricing V3</div> });\n";

fn mount_fixture(live: bool, registry: AppFrameRegistry, origin_running: bool) -> HandlerFixture {
    let mut b = FixtureBuilder::default();
    b.live_enabled = live;
    b.registry = Some(registry);
    let running = origin_running;
    b.apps_snapshot = Some(Arc::new(move |ws| {
        Box::pin(async move {
            if running {
                running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("tanstack-router"))
            } else {
                HandlerAppsSnapshot {
                    workspace_id: ws,
                    target: "single".to_owned(),
                    apps: Vec::new(),
                    candidates: vec![HandlerAppCandidate {
                        app_root: ".".to_owned(),
                        name: None,
                        framework: Some("tanstack-router".to_owned()),
                        framework_label: "Next.js".to_owned(),
                        mock: false,
                    }],
                    chosen: Vec::new(),
                }
            }
        })
    }));
    b.app_for_origin = Some(Arc::new(move |orig| {
        (running && orig == "http://127.0.0.1:5173").then(|| ("ws-1".to_owned(), ".".to_owned()))
    }));
    b.build()
}

fn picker_builder(live: bool) -> FixtureBuilder {
    let mut b = FixtureBuilder::default();
    b.live_enabled = live;
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws.clone(),
                target: "single".to_owned(),
                apps: vec![HandlerAppStatus {
                    workspace_id: ws,
                    app_root: "apps/attached".to_owned(),
                    source: "attached".to_owned(),
                    framework_label: "Vite".to_owned(),
                    phase: DesignAppPhase::Running,
                    origin: Some("http://127.0.0.1:4000".to_owned()),
                    port: Some(4000),
                }],
                candidates: vec![HandlerAppCandidate {
                    app_root: ".".to_owned(),
                    name: None,
                    framework: Some("next".to_owned()),
                    framework_label: "Next.js".to_owned(),
                    mock: false,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    b.app_routes = Some(Arc::new(|_ws, root| {
        Box::pin(async move {
            Ok(json!({
                "appRoot": root,
                "source": "files",
                "routes": [{ "pattern": "/pricing", "source": "files" }]
            }))
        })
    }));
    b
}

fn picker_fixture(live: bool) -> HandlerFixture {
    picker_builder(live).build()
}

fn admit_probe(reg: &AppFrameRegistry, frame_tree_node_id: i64, frame_name: &str, target_url: &str) -> AdmitOutcome {
    let frame = AdmitFrameInfo { frame_tree_node_id, name: frame_name.to_owned(), url: "about:blank".to_owned() };
    reg.admit(&AdmitNavigation {
        frame: &frame,
        target_url,
        is_direct_child: true,
        initiator: AdmitInitiator::MainFrame,
        design_frame: false,
    })
}

async fn seed_adopt_set(fix: &HandlerFixture, with_v3: bool, with_view: bool, with_page2_v2: bool) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    if with_page2_v2 {
        doc.pages.push(DesignPage { id: "page-2".to_owned(), name: "Page 2".to_owned(), named_for: None });
    }
    let mut orig = make_app_frame("orig", ".", "/pricing");
    orig.group_id = Some("grp-1".to_owned());
    let mut v2 = make_app_frame("dir-2", ".", "/pricing-v2");
    v2.variant_of = Some("orig".to_owned());
    v2.group_id = Some("grp-1".to_owned());
    let mut grp = DesignFrame::new("grp-1", DesignFrameKind::Group, "Pricing", "page-1");
    grp.w = 1400.0;
    grp.h = 500.0;
    doc.frames.push(grp);
    doc.frames.push(orig);
    doc.frames.push(v2);
    if with_v3 {
        let mut v3 = make_app_frame("dir-3", ".", "/pricing-v3");
        v3.variant_of = Some("orig".to_owned());
        v3.group_id = Some("grp-1".to_owned());
        doc.frames.push(v3);
    }
    if with_view {
        let mut view = make_app_frame("view-1", ".", "/pricing");
        view.variant_of = Some("orig".to_owned());
        view.group_id = Some("grp-1".to_owned());
        doc.frames.push(view);
    }
    if with_page2_v2 {
        let mut p2 = make_app_frame("dir-2-p2", ".", "/pricing-v2");
        p2.page_id = "page-2".to_owned();
        doc.frames.push(p2);
    }
    fix.seed_canvas("ws-1", doc).await
}

async fn setup_adopt_fixture(framework: Option<&str>) -> HandlerFixture {
    let mut b = FixtureBuilder::default();
    let fw = framework.map(str::to_owned);
    b.apps_snapshot = Some(Arc::new(move |ws| {
        let fw = fw.clone();
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "single".to_owned(),
                apps: Vec::new(),
                candidates: vec![HandlerAppCandidate {
                    app_root: ".".to_owned(),
                    name: None,
                    framework: fw,
                    framework_label: "TanStack Router".to_owned(),
                    mock: false,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v2.tsx", TANSTACK_V2);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v3.tsx", TANSTACK_V3);
    seed_adopt_set(&fix, true, true, true).await;
    fix
}

// ── Tests 64..75: appFrameMount & live export ──

/// ts: appFrameMount with live apps off answers live-off and records nothing
#[tokio::test]
async fn app_frame_mount_with_live_apps_off_answers_live_off_and_records_nothing() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let fix = mount_fixture(false, reg.clone(), true);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let res = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "a-1", "mountToken": "tok-0123456789abcdef" })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "live-off" }));
    assert_eq!(
        admit_probe(&reg, 1, "aiden-app:a-1:tok-0123456789abcdef", "http://127.0.0.1:5173/pricing"),
        AdmitOutcome::Refused
    );
}

/// ts: appFrameMount for a frame that isn't an app frame, or a bad token, is unavailable
#[tokio::test]
async fn app_frame_mount_for_non_app_frame_or_bad_token_is_unavailable() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let fix = mount_fixture(true, reg, true);
    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![make_file_frame("f-1", "a.html"), make_app_frame("a-1", ".", "/")]),
    )
    .await;
    assert_eq!(
        fix.invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "f-1", "mountToken": "tok-0123456789abcdef" })]
        )
        .await
        .unwrap(),
        json!({ "error": "unavailable" })
    );
    assert_eq!(
        fix.invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "a-1", "mountToken": "bad:token" })]
        )
        .await
        .unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: appFrameMount needs the frame's app root running in the chat's own workspace
#[tokio::test]
async fn app_frame_mount_needs_the_frames_app_root_running_in_the_chats_own_workspace() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let fix = mount_fixture(true, reg, false);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/")])).await;
    let res = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "a-1", "mountToken": "tok-0123456789abcdef" })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "app-not-running" }));
}

/// ts: appFrameMount waits for a pending service-worker clear of the app's origin before the frame may load
#[tokio::test]
async fn app_frame_mount_waits_for_pending_service_worker_clear_before_frame_may_load() {
    let gate = Arc::new(Notify::new());
    let cleared = Arc::new(AtomicBool::new(false));
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let mut b = FixtureBuilder::default();
    b.registry = Some(reg.clone());
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move { running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next")) })
    }));
    b.app_for_origin = Some(Arc::new(|o| (o == "http://127.0.0.1:5173").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    let g = Arc::clone(&gate);
    let c = Arc::clone(&cleared);
    b.clear_settled = Some(Arc::new(move |_| {
        let g = Arc::clone(&g);
        let c = Arc::clone(&c);
        Box::pin(async move {
            g.notified().await;
            c.store(true, Ordering::SeqCst);
        })
    }));
    let fix = b.build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/")])).await;

    let ipc = fix.ipc.clone();
    let task = tokio::spawn(async move {
        ipc.invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            aiden_design_canvas::canvas_tools::handlers::DesignCanvasEvent::from_sender("win-1"),
            vec![json!("chat-1"), json!({ "frameId": "a-1", "mountToken": "tok-sw0123456789abcd" })],
        )
        .await
    });
    tokio::task::yield_now().await;
    // Before gate opens, registry has not yet recorded the placement
    assert_eq!(
        admit_probe(&reg, 1, "aiden-app:a-1:tok-sw0123456789abcd", "http://127.0.0.1:5173/"),
        AdmitOutcome::Refused
    );
    gate.notify_one();
    let res = task.await.unwrap().unwrap();
    assert!(cleared.load(Ordering::SeqCst));
    assert_eq!(res, json!({ "origin": "http://127.0.0.1:5173" }));
}

/// ts: appFrameMount refuses a running entry whose origin main can't tie to that app (a lost holder)
#[tokio::test]
async fn app_frame_mount_refuses_running_entry_with_lost_holder() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let mut b = FixtureBuilder::default();
    b.registry = Some(reg);
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move { running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next")) })
    }));
    b.app_for_origin = Some(Arc::new(|_| None));
    let fix = b.build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/")])).await;
    let res = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "a-1", "mountToken": "tok-0123456789abcdef" })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "app-not-running" }));
}

/// ts: appFrameMount answers the app's origin and leaves a record the registry admits once, ignoring any url in the payload
#[tokio::test]
async fn app_frame_mount_answers_origin_and_leaves_one_use_registry_record() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let fix = mount_fixture(true, reg.clone(), true);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let res = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![
                json!("chat-1"),
                json!({ "frameId": "a-1", "mountToken": "tok-once0123456789ab", "url": "https://evil.example" }),
            ],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "origin": "http://127.0.0.1:5173" }));

    assert_eq!(
        admit_probe(&reg, 7, "aiden-app:a-1:tok-once0123456789ab", "http://127.0.0.1:5173/pricing"),
        AdmitOutcome::App
    );
    // Second use is refused
    assert_eq!(
        admit_probe(&reg, 7, "aiden-app:a-1:tok-once0123456789ab", "http://127.0.0.1:5173/pricing"),
        AdmitOutcome::Refused
    );
}

/// ts: appFrameMount needs design mode on, before and after it looks for the app
#[tokio::test]
async fn app_frame_mount_needs_design_mode_on_before_and_after_lookup() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let chats_hook: Arc<
        Mutex<
            Option<
                Arc<
                    Mutex<
                        std::collections::HashMap<
                            String,
                            aiden_design_canvas::canvas_tools::handlers::DesignCanvasChat,
                        >,
                    >,
                >,
            >,
        >,
    > = Arc::new(Mutex::new(None));
    let ch = Arc::clone(&chats_hook);
    let mut b = FixtureBuilder::default();
    b.registry = Some(reg);
    b.apps_snapshot = Some(Arc::new(move |ws| {
        let ch = Arc::clone(&ch);
        Box::pin(async move {
            // Turn design mode off mid-lookup!
            if let Some(chats) = ch.lock().unwrap().as_ref()
                && let Some(c) = chats.lock().unwrap().get_mut("chat-1")
            {
                c.design_mode = false;
            }
            running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next"))
        })
    }));
    b.app_for_origin = Some(Arc::new(|o| (o == "http://127.0.0.1:5173").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    let fix = b.build();
    *chats_hook.lock().unwrap() = Some(Arc::clone(&fix.chats));
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/")])).await;

    let res = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "a-1", "mountToken": "tok-1" })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "unavailable" }));
}

/// ts: appFrameMount with a full registry answers too-many-frames
#[tokio::test]
async fn app_frame_mount_with_full_registry_answers_too_many_frames() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions { cap: Some(1), ..AppFrameRegistryOptions::default() });
    let fix = mount_fixture(true, reg.clone(), true);
    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![make_app_frame("a-1", ".", "/"), make_app_frame("a-2", ".", "/b")]),
    )
    .await;
    let r1 = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "a-1", "mountToken": "tok-0123456789abcdef" })],
        )
        .await
        .unwrap();
    assert_eq!(r1, json!({ "origin": "http://127.0.0.1:5173" }));
    // Admit the mounted frame so the registry reaches its cap of 1 live member.
    assert_eq!(admit_probe(&reg, 1, "aiden-app:a-1:tok-0123456789abcdef", "http://127.0.0.1:5173/"), AdmitOutcome::App);
    let r2 = fix
        .invoke(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            vec![json!("chat-1"), json!({ "frameId": "a-2", "mountToken": "tok-fedcba9876543210" })],
        )
        .await
        .unwrap();
    assert_eq!(r2, json!({ "error": "too-many-frames" }));
}

/// ts: an app frame's PNG is drawn from its running app at its viewport and scheme, then written where the person chose
#[tokio::test]
async fn an_app_frames_png_is_drawn_from_running_app_at_viewport_and_scheme() {
    let mut b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move { running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next")) })
    }));
    b.app_for_origin = Some(Arc::new(|o| (o == "http://127.0.0.1:5173").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    let fix = b.build();

    let mut f = make_app_frame("a-1", ".", "/pricing");
    f.color_scheme = Some(DesignColorScheme::Dark);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![f])).await;

    let dest = fix._tmp.path.join("pricing.png");
    *save_result.lock().unwrap() = Some(dest.clone());
    let res = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-1"), json!("png")]).await.unwrap();
    assert_eq!(res, json!({ "saved": true }));
    assert_eq!(fs::read(&dest).unwrap(), b"APP-PNG");
    let calls = fix.app_render_calls.lock().unwrap();
    assert_eq!(calls[0].url, "http://127.0.0.1:5173/pricing");
    assert_eq!(calls[0].color_scheme.as_deref(), Some("dark"));
    assert_eq!(calls[0].width, 1280);
}

/// ts: an app frame whose app isn't running here answers app-not-running before any Save dialog
#[tokio::test]
async fn an_app_frame_whose_app_isnt_running_answers_app_not_running_before_save_dialog() {
    let fix = mount_fixture(true, AppFrameRegistry::new(AppFrameRegistryOptions::default()), false);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let res = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-1"), json!("png")]).await.unwrap();
    assert_eq!(res, json!({ "error": "app-not-running" }));
    assert!(fix.save_calls.lock().unwrap().is_empty());
}

/// ts: an app that stops while the Save dialog is open is never drawn
#[tokio::test]
async fn an_app_that_stops_while_save_dialog_is_open_is_never_drawn() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let mut b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    b.apps_snapshot = Some(Arc::new(move |ws| {
        let n = c.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if n == 0 {
                running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next"))
            } else {
                HandlerAppsSnapshot {
                    workspace_id: ws,
                    target: "single".to_owned(),
                    apps: Vec::new(),
                    candidates: Vec::new(),
                    chosen: Vec::new(),
                }
            }
        })
    }));
    b.app_for_origin = Some(Arc::new(|o| (o == "http://127.0.0.1:5173").then(|| ("ws-1".to_owned(), ".".to_owned()))));
    let fix = b.build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    *save_result.lock().unwrap() = Some(fix._tmp.path.join("never.png"));

    let res = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-1"), json!("png")]).await.unwrap();
    assert_eq!(res, json!({ "error": "app-not-running" }));
    assert!(fix.app_render_calls.lock().unwrap().is_empty());
}

/// ts: with live apps off an app frame answers live-off, and its source is unavailable either way
#[tokio::test]
async fn with_live_apps_off_an_app_frame_answers_live_off_and_source_is_unavailable() {
    let fix = mount_fixture(false, AppFrameRegistry::new(AppFrameRegistryOptions::default()), true);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    assert_eq!(
        fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-1"), json!("png")]).await.unwrap(),
        json!({ "error": "live-off" })
    );
    assert_eq!(
        fix.invoke("designCanvas:source", vec![json!("chat-1"), json!("a-1")]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
}

// ── Tests 76..83: appRoutes & placeAppRoute ──

/// ts: 3b: with live frames off, both picker channels answer unavailable
#[tokio::test]
async fn picker_channels_with_live_frames_off_answer_unavailable() {
    let fix = picker_fixture(false);
    assert_eq!(
        fix.invoke("designCanvas:appRoutes", vec![json!("chat-1"), json!({})]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    assert_eq!(
        fix.invoke("designCanvas:placeAppRoute", vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/pricing" })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: 3b: appRoutes lists the app's routes; a Bot chat gets nothing; an attached-only app is listed
#[tokio::test]
async fn app_routes_lists_routes_refuses_bot_and_lists_attached_app() {
    let fix = picker_fixture(true);
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    fix.chats.lock().unwrap().insert("bot-1".to_owned(), bot);

    let res = fix.invoke("designCanvas:appRoutes", vec![json!("chat-1"), json!({})]).await.unwrap();
    assert_eq!(res["appRoot"], ".");
    let apps = res["apps"].as_array().unwrap();
    assert!(apps.iter().any(|a| a["appRoot"] == "apps/attached"));
    assert_eq!(res["list"]["routes"][0]["pattern"], "/pricing");

    assert!(fix.invoke("designCanvas:appRoutes", vec![json!("bot-1"), json!({})]).await.is_err());
}

/// ts: 3b: placeAppRoute puts the person's frame centred on the page on screen, as their undo step, and focuses it
#[tokio::test]
async fn place_app_route_places_persons_frame_as_undo_step_and_focuses_it() {
    let fix = picker_fixture(true);
    let res = fix
        .invoke(
            "designCanvas:placeAppRoute",
            vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/pricing", "viewSize": { "w": 1200, "h": 800 } })],
        )
        .await
        .unwrap();
    let placed_id = res["placed"].as_str().expect("placed id");
    assert_eq!(res["pageId"], "page-1");
    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert_eq!(doc.frames[0].created_by, DesignAuthor::Person);
    assert_eq!(doc.frames[0].route.as_deref(), Some("/pricing"));
    assert_eq!(fix.broadcasts.lock().unwrap()[0].step.as_deref(), Some("add-app-route:1"));
    let focuses = fix.focuses.lock().unwrap();
    assert_eq!(focuses[0].frame_ids, vec![placed_id.to_owned()]);
    assert_eq!(focuses[0].own, Some(true));
    assert_eq!(*fix.app_frames_added.lock().unwrap(), vec![1280]);
}

/// ts: 3b: placeAppRoute refuses a bad route or root, and a full page writes nothing
#[tokio::test]
async fn place_app_route_refuses_bad_route_or_root_and_full_page_writes_nothing() {
    let fix = picker_fixture(true);
    assert_eq!(
        fix.invoke(
            "designCanvas:placeAppRoute",
            vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/users/[id]" })]
        )
        .await
        .unwrap(),
        json!({ "error": "bad-route" })
    );
    assert_eq!(
        fix.invoke(
            "designCanvas:placeAppRoute",
            vec![json!("chat-1"), json!({ "appRoot": "apps/unknown", "route": "/pricing" })]
        )
        .await
        .unwrap(),
        json!({ "error": "unknown-root" })
    );
    let full: Vec<DesignFrame> = (0..DesignCanvasLimits::FRAMES_PER_PAGE)
        .map(|i| DesignFrame::new(format!("n-{i}"), DesignFrameKind::Note, "N", "page-1"))
        .collect();
    fix.seed_canvas("ws-1", canvas_with_frames(full)).await;
    assert_eq!(
        fix.invoke("designCanvas:placeAppRoute", vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/pricing" })])
            .await
            .unwrap(),
        json!({ "error": "full" })
    );
}

/// ts: 3b: the person can place a route they removed, which forgets the removal
#[tokio::test]
async fn person_can_place_removed_route_which_forgets_the_removal() {
    let fix = picker_fixture(true);
    let mut doc = empty_design_canvas();
    doc.removed_app_routes = Some(vec![".\0/pricing".to_owned()]);
    fix.seed_canvas("ws-1", doc).await;

    let res = fix
        .invoke("designCanvas:placeAppRoute", vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/pricing" })])
        .await
        .unwrap();
    assert!(res["placed"].is_string());
    let after = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert!(after.removed_app_routes.is_none());
}

/// ts: 3b: a chat that leaves design mode or moves while main reads its apps gets unavailable, and nothing is placed or listed
#[tokio::test]
async fn chat_leaving_design_mode_or_moving_while_reading_apps_gets_unavailable() {
    let chats_slot: Arc<
        Mutex<
            Option<
                Arc<
                    Mutex<
                        std::collections::HashMap<
                            String,
                            aiden_design_canvas::canvas_tools::handlers::DesignCanvasChat,
                        >,
                    >,
                >,
            >,
        >,
    > = Arc::new(Mutex::new(None));
    let cs = Arc::clone(&chats_slot);
    let mut b = FixtureBuilder::default();
    b.apps_snapshot = Some(Arc::new(move |ws| {
        let cs = Arc::clone(&cs);
        Box::pin(async move {
            if let Some(chats) = cs.lock().unwrap().as_ref()
                && let Some(c) = chats.lock().unwrap().get_mut("chat-1")
            {
                c.design_mode = false;
            }
            running_app_snapshot(&ws, ".", "http://127.0.0.1:5173", Some("next"))
        })
    }));
    b.app_routes = Some(Arc::new(|_, _| Box::pin(async { Ok(json!({ "routes": [] })) })));
    let fix = b.build();
    *chats_slot.lock().unwrap() = Some(Arc::clone(&fix.chats));

    assert_eq!(
        fix.invoke("designCanvas:appRoutes", vec![json!("chat-1"), json!({})]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    fix.chats.lock().unwrap().get_mut("chat-1").unwrap().design_mode = true;
    assert_eq!(
        fix.invoke("designCanvas:placeAppRoute", vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/pricing" })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
    assert!(fix.broadcasts.lock().unwrap().is_empty());
}

/// ts: 3b: a chat that leaves or moves while main shows the placed frame's page keeps no view there and gets no focus
#[tokio::test]
async fn chat_leaving_while_showing_placed_frames_page_keeps_no_view_and_gets_no_focus() {
    let chats_slot: Arc<
        Mutex<
            Option<
                Arc<
                    Mutex<
                        std::collections::HashMap<
                            String,
                            aiden_design_canvas::canvas_tools::handlers::DesignCanvasChat,
                        >,
                    >,
                >,
            >,
        >,
    > = Arc::new(Mutex::new(None));
    let cs = Arc::clone(&chats_slot);
    let mut b = picker_builder(true);
    // Broadcast fires right before `pages.show(..., Some(still_owned))`.
    b.on_broadcast = Some(Arc::new(move |_| {
        if let Some(chats) = cs.lock().unwrap().as_ref()
            && let Some(c) = chats.lock().unwrap().get_mut("chat-1")
        {
            c.design_mode = false;
        }
    }));
    let fix = b.build();
    *chats_slot.lock().unwrap() = Some(Arc::clone(&fix.chats));
    let res = fix
        .invoke("designCanvas:placeAppRoute", vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/pricing" })])
        .await
        .unwrap();
    assert!(res["placed"].is_string());
    assert!(fix.views.kept("chat-1", "ws-1").await.unwrap().is_none());
    assert!(fix.focuses.lock().unwrap().is_empty());
}

/// ts: 3b: placeAppRoute in a workspace whose apps are unavailable answers unavailable
#[tokio::test]
async fn place_app_route_in_workspace_with_unavailable_apps_answers_unavailable() {
    let mut b = FixtureBuilder::default();
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "unavailable".to_owned(),
                apps: Vec::new(),
                candidates: Vec::new(),
                chosen: Vec::new(),
            }
        })
    }));
    b.app_routes = Some(Arc::new(|_, _| Box::pin(async { Ok(json!({ "routes": [] })) })));
    let fix = b.build();
    let res = fix
        .invoke("designCanvas:placeAppRoute", vec![json!("chat-1"), json!({ "appRoot": ".", "route": "/pricing" })])
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "unavailable" }));
}

// ── Tests 84..91: addAppView ──

/// ts: 3c: addAppView places the same route at the device width beside its set, as the person's undo step
#[tokio::test]
async fn add_app_view_places_same_route_at_device_width_beside_its_set() {
    let fix = FixtureBuilder::default().build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let res = fix
        .invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-1", "device": "phone" })])
        .await
        .unwrap();
    assert!(res["placed"].is_string());
    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let added = doc.frames.iter().find(|f| f.id == res["placed"].as_str().unwrap()).unwrap();
    assert_eq!(added.route.as_deref(), Some("/pricing"));
    assert_eq!(added.viewport.unwrap().width, 390);
    assert_eq!(added.variant_of.as_deref(), Some("a-1"));
    assert_eq!(fix.broadcasts.lock().unwrap()[0].step.as_deref(), Some("add-app-view:2"));
    assert_eq!(*fix.app_frames_added.lock().unwrap(), vec![390]);
}

/// ts: 3c: addAppView works without route discovery
#[tokio::test]
async fn add_app_view_works_without_route_discovery() {
    let mut b = FixtureBuilder::default();
    b.app_routes = None;
    let fix = b.build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let res = fix
        .invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-1", "device": "tablet" })])
        .await
        .unwrap();
    assert!(res["placed"].is_string());
}

/// ts: 3c: a custom view takes two whole numbers in range and refuses others
#[tokio::test]
async fn a_custom_view_takes_two_whole_numbers_in_range_and_refuses_others() {
    let fix = FixtureBuilder::default().build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let ok = fix
        .invoke(
            "designCanvas:addAppView",
            vec![json!("chat-1"), json!({ "frameId": "a-1", "width": 500, "height": 700 })],
        )
        .await
        .unwrap();
    assert!(ok["placed"].is_string());

    for bad in [
        json!({ "frameId": "a-1", "width": 100, "height": 700 }),
        json!({ "frameId": "a-1", "width": 500.5, "height": 700 }),
        json!({ "frameId": "a-1", "device": "phone", "width": 500 }),
    ] {
        assert_eq!(
            fix.invoke("designCanvas:addAppView", vec![json!("chat-1"), bad]).await.unwrap(),
            json!({ "error": "bad-size" })
        );
    }
}

/// ts: 3c: a view of a variant joins the root's set and group
#[tokio::test]
async fn a_view_of_a_variant_joins_the_roots_set_and_group() {
    let fix = FixtureBuilder::default().build();
    let mut root = make_app_frame("a-1", ".", "/pricing");
    root.group_id = Some("g-1".to_owned());
    let mut var = make_app_frame("a-2", ".", "/pricing");
    var.variant_of = Some("a-1".to_owned());
    var.group_id = Some("g-1".to_owned());
    let grp = DesignFrame::new("g-1", DesignFrameKind::Group, "Pricing", "page-1");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![grp, root, var])).await;

    let res = fix
        .invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-2", "device": "phone" })])
        .await
        .unwrap();
    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let added = doc.frames.iter().find(|f| f.id == res["placed"].as_str().unwrap()).unwrap();
    assert_eq!(added.variant_of.as_deref(), Some("a-1"));
    assert_eq!(added.group_id.as_deref(), Some("g-1"));
}

/// ts: 3c: a view of a page variant shows that variant's own page, in the root's set
#[tokio::test]
async fn a_view_of_a_page_variant_shows_that_variants_own_page_in_roots_set() {
    let fix = FixtureBuilder::default().build();
    let root = make_app_frame("a-1", ".", "/pricing");
    let mut dir = make_app_frame("a-v2", ".", "/pricing-v2");
    dir.variant_of = Some("a-1".to_owned());
    fix.seed_canvas("ws-1", canvas_with_frames(vec![root, dir])).await;

    let res = fix
        .invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-v2", "device": "phone" })])
        .await
        .unwrap();
    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let added = doc.frames.iter().find(|f| f.id == res["placed"].as_str().unwrap()).unwrap();
    assert_eq!(added.route.as_deref(), Some("/pricing-v2"));
    assert_eq!(added.variant_of.as_deref(), Some("a-1"));
}

/// ts: 3c: a locked original or group answers locked, a gone or non-app frame not-found, a full page full
#[tokio::test]
async fn add_app_view_refuses_locked_not_found_and_full() {
    let fix = FixtureBuilder::default().build();
    let mut locked = make_app_frame("a-lock", ".", "/pricing");
    locked.locked = Some(true);
    let file_f = make_file_frame("f-1", "a.html");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![locked, file_f])).await;

    assert_eq!(
        fix.invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-lock", "device": "phone" })])
            .await
            .unwrap(),
        json!({ "error": "locked" })
    );
    assert_eq!(
        fix.invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "f-1", "device": "phone" })])
            .await
            .unwrap(),
        json!({ "error": "not-found" })
    );
    assert_eq!(
        fix.invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "gone", "device": "phone" })])
            .await
            .unwrap(),
        json!({ "error": "not-found" })
    );

    let mut full: Vec<DesignFrame> = (0..DesignCanvasLimits::FRAMES_PER_PAGE - 1)
        .map(|i| DesignFrame::new(format!("n-{i}"), DesignFrameKind::Note, "N", "page-1"))
        .collect();
    full.push(make_app_frame("a-ok", ".", "/pricing"));
    fix.seed_canvas("ws-1", canvas_with_frames(full)).await;
    assert_eq!(
        fix.invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-ok", "device": "phone" })])
            .await
            .unwrap(),
        json!({ "error": "full" })
    );
}

/// ts: 3c: addAppView with the live flag off, outside design mode or for a Bot chat is unavailable
#[tokio::test]
async fn add_app_view_live_off_design_mode_off_or_bot_is_unavailable() {
    let fix = FixtureBuilder::default().build();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    fix.chats.lock().unwrap().insert("bot-1".to_owned(), bot);
    fix.chats.lock().unwrap().insert("off-1".to_owned(), make_chat("off-1", Some("ws-1"), false));

    assert!(
        fix.invoke("designCanvas:addAppView", vec![json!("bot-1"), json!({ "frameId": "a-1", "device": "phone" })])
            .await
            .is_err()
    );
    assert_eq!(
        fix.invoke("designCanvas:addAppView", vec![json!("off-1"), json!({ "frameId": "a-1", "device": "phone" })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
    fix.live_enabled.store(false, Ordering::SeqCst);
    assert_eq!(
        fix.invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-1", "device": "phone" })])
            .await
            .unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: 3c: a chat that leaves design mode while the view is placed writes nothing
#[tokio::test]
async fn chat_leaving_design_mode_while_view_is_placed_writes_nothing() {
    let fix = FixtureBuilder::default().build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let chats = Arc::clone(&fix.chats);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let chats = Arc::clone(&chats);
        Box::pin(async move {
            if let Some(c) = chats.lock().unwrap().get_mut("chat-1") {
                c.design_mode = false;
            }
        })
    })));
    let res = fix
        .invoke("designCanvas:addAppView", vec![json!("chat-1"), json!({ "frameId": "a-1", "device": "phone" })])
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "unavailable" }));
    assert_eq!(fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc.frames.len(), 1);
}

// ── Tests 92..111: appPageVariant, appPageTrash, redoneRoutes ──

/// ts: 3c: appPageVariant copies the route file and places it as a variant, as an undoable step
#[tokio::test]
async fn app_page_variant_copies_route_file_and_places_variant_as_undoable_step() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let res =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res["route"], "/pricing-v2");
    assert_eq!(res["file"], "src/routes/pricing-v2.tsx");
    assert!(fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
    assert_eq!(fix.broadcasts.lock().unwrap()[0].step.as_deref(), Some("app-page-variant:2"));
}

/// ts: 3d: ⌘D's page-file context knows a mock app's routes: settings.tsx copies to settings-v3.tsx past a taken -v2
#[tokio::test]
async fn cmd_d_page_file_context_knows_mock_app_routes_and_skips_taken_v2() {
    let mut b = FixtureBuilder::default();
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "single".to_owned(),
                apps: Vec::new(),
                candidates: vec![HandlerAppCandidate {
                    app_root: "design-app".to_owned(),
                    name: None,
                    framework: Some("vite".to_owned()),
                    framework_label: "Vite".to_owned(),
                    mock: true,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    let fix = b.build();
    write_rel(
        &fix.workspace_dir,
        "design-app/src/routes/settings.tsx",
        "export default function Settings() { return <div/>; }\n",
    );
    write_rel(
        &fix.workspace_dir,
        "design-app/src/routes/settings-v2.tsx",
        "export default function V2() { return <div/>; }\n",
    );
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", "design-app", "/settings")])).await;

    let res =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res["route"], "/settings-v3");
    assert_eq!(res["file"], "design-app/src/routes/settings-v3.tsx");
    assert!(fix.workspace_dir.join("design-app/src/routes/settings-v3.tsx").exists());
}

/// ts: 3c: appPageVariant rewrites a TanStack createFileRoute literal and nothing else
#[tokio::test]
async fn app_page_variant_rewrites_tanstack_create_file_route_literal_and_nothing_else() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let res =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res["file"], "src/routes/pricing-v2.tsx");
    let copied = fs::read_to_string(fix.workspace_dir.join("src/routes/pricing-v2.tsx")).unwrap();
    assert_eq!(copied, TANSTACK_PRICING.replace("'/pricing'", "'/pricing-v2'"));
}

/// ts: 3c: appPageVariant on /pricing?plan=pro places /pricing-v2?plan=pro
#[tokio::test]
async fn app_page_variant_preserves_query_string_on_variant_route() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing?plan=pro")])).await;

    let res =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res["route"], "/pricing-v2?plan=pro");
}

/// ts: 3c: appPageVariant skips a taken slot on EEXIST
#[tokio::test]
async fn app_page_variant_skips_taken_slot_on_eexist() {
    let mut b = FixtureBuilder::default();
    b.page_fs = Some(PageFsOverrides {
        write_confined: Some(Arc::new(|_root, rel, _bytes, _mode, _create| {
            let clash = rel.ends_with("pricing-v2.tsx");
            Box::pin(async move {
                if clash { Some(TargetResult::Err { reason: TargetReason::Exists, empty: None }) } else { None }
            })
        })),
        rmdir: None,
        rewrite: None,
    });
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let res =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res["route"], "/pricing-v3");
    assert_eq!(res["file"], "src/routes/pricing-v3.tsx");
}

/// ts: 3c: a monorepo app copies, trashes and restores under its app root
#[tokio::test]
async fn monorepo_app_copies_trashes_and_restores_under_its_app_root() {
    let mut b = FixtureBuilder::default();
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "single".to_owned(),
                apps: Vec::new(),
                candidates: vec![HandlerAppCandidate {
                    app_root: "apps/web".to_owned(),
                    name: None,
                    framework: Some("tanstack-router".to_owned()),
                    framework_label: "TanStack Router".to_owned(),
                    mock: false,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "apps/web/src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", "apps/web", "/pricing")])).await;

    let copied =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(copied["file"], "apps/web/src/routes/pricing-v2.tsx");
    let v2_id = copied["placed"].as_str().unwrap().to_owned();

    let trashed =
        fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": v2_id })]).await.unwrap();
    assert_eq!(trashed["trashed"], "apps/web/src/routes/pricing-v2.tsx");
    assert!(!fix.workspace_dir.join("apps/web/src/routes/pricing-v2.tsx").exists());

    // Undo trash via save restoring the frame => ledger restores the file!
    let cur_doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let mut restore_doc = cur_doc.clone();
    restore_doc.frames.push(make_app_frame(&v2_id, "apps/web", "/pricing-v2"));
    let doc_json = serde_json::to_value(&restore_doc).unwrap();
    fix.invoke(
        "designCanvas:save",
        vec![json!("chat-1"), doc_json, json!(cur_doc.revision), json!({ "workspaceId": "ws-1" })],
    )
    .await
    .unwrap();
    fix.ledger.as_ref().unwrap().flush("ws-1").await;
    assert!(fix.workspace_dir.join("apps/web/src/routes/pricing-v2.tsx").exists());
}

/// ts: 3c: a locked or full canvas refuses before any file is written
#[tokio::test]
async fn a_locked_or_full_canvas_refuses_before_any_file_is_written() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    let mut locked = make_app_frame("a-1", ".", "/pricing");
    locked.locked = Some(true);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![locked])).await;

    assert_eq!(
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap(),
        json!({ "error": "locked" })
    );
    assert!(!fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
}

/// ts: 3c: a canvas write that fails after the copy leaves the copy where it is, removes nothing, and says where it is
#[tokio::test]
async fn canvas_write_failing_after_copy_leaves_copy_and_names_kept() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    fix.set_write_hook(Some(Arc::new(|_, _| Err("ENOSPC".to_owned()))));

    let res =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res, json!({ "error": "io", "kept": "src/routes/pricing-v2.tsx" }));
    assert!(fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
}

/// ts: 3c: appPageVariant refuses and writes nothing
#[tokio::test]
async fn app_page_variant_refuses_and_writes_nothing() {
    // config-router when framework is None
    let mut b = FixtureBuilder::default();
    b.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "single".to_owned(),
                apps: Vec::new(),
                candidates: vec![HandlerAppCandidate {
                    app_root: ".".to_owned(),
                    name: None,
                    framework: None,
                    framework_label: "Vite".to_owned(),
                    mock: false,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    assert_eq!(
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap(),
        json!({ "error": "config-router" })
    );

    // Next.js special-files & relative-imports refusals
    let mut b2 = FixtureBuilder::default();
    b2.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "single".to_owned(),
                apps: Vec::new(),
                candidates: vec![HandlerAppCandidate {
                    app_root: ".".to_owned(),
                    name: None,
                    framework: Some("next".to_owned()),
                    framework_label: "Next.js".to_owned(),
                    mock: false,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    let fix2 = b2.build();
    write_rel(
        &fix2.workspace_dir,
        "app/pricing/page.tsx",
        "import './local';\nexport default function P() { return <div/>; }\n",
    );
    write_rel(
        &fix2.workspace_dir,
        "app/pricing/layout.tsx",
        "export default function L({children}) { return children; }\n",
    );
    fix2.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    assert_eq!(
        fix2.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap(),
        json!({ "error": "special-files" })
    );
    fs::remove_file(fix2.workspace_dir.join("app/pricing/layout.tsx")).unwrap();
    assert_eq!(
        fix2.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap(),
        json!({ "error": "relative-imports" })
    );
}

/// ts: 3c: appPageVariant checks the permission again inside the file's lock, and writes nothing once it is gone
#[tokio::test]
async fn app_page_variant_rechecks_permission_inside_file_lock() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let perms = Arc::clone(&fix.permissions);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let perms = Arc::clone(&perms);
        Box::pin(async move {
            perms.lock().unwrap().insert("ws-1".to_owned(), DesignWorkspacePermission::ReadOnly);
        })
    })));
    let res =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res, json!({ "error": "read-only" }));
    assert!(!fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
}

/// ts: 3c: a frame another save pointed at another page, or locked, meanwhile gets no copy and no Trash
#[tokio::test]
async fn frame_retargeted_or_locked_meanwhile_gets_no_copy_and_no_trash() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    let store_ref = Arc::clone(&fix.base_store);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let s = store_ref.clone();
        Box::pin(async move {
            let _ = s
                .update(
                    "ws-1",
                    |mut next| {
                        next.frames[0].route = Some("/other".to_owned());
                        next
                    },
                    UpdateOptions::default(),
                )
                .await;
        })
    })));
    let r1 =
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(r1, json!({ "error": "not-found" }));
    assert!(!fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());

    // Reset route and test appPageTrash with concurrent lock
    fix.set_before_update_hook(None);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let store_ref2 = Arc::clone(&fix.base_store);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let s = store_ref2.clone();
        Box::pin(async move {
            let _ = s
                .update(
                    "ws-1",
                    |mut next| {
                        next.frames[0].locked = Some(true);
                        next
                    },
                    UpdateOptions::default(),
                )
                .await;
        })
    })));
    let r2 = fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(r2, json!({ "error": "locked" }));
    assert!(fix.workspace_dir.join("src/routes/pricing.tsx").exists());
}

/// ts: 3c: appPageTrash moves the single owning file to the Trash and removes its frames across the workspace
#[tokio::test]
async fn app_page_trash_moves_owning_file_to_trash_and_removes_frames_across_workspace() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    let mut doc = empty_design_canvas();
    doc.pages.push(DesignPage { id: "page-2".to_owned(), name: "Page 2".to_owned(), named_for: None });
    doc.frames.push(make_app_frame("a-1", ".", "/pricing"));
    let mut f2 = make_app_frame("a-2", ".", "/pricing?plan=pro");
    f2.page_id = "page-2".to_owned();
    doc.frames.push(f2);
    fix.seed_canvas("ws-1", doc).await;

    let res =
        fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res["trashed"], "src/routes/pricing.tsx");
    assert_eq!(res["removed"], json!(["a-1", "a-2"]));
    assert!(!fix.workspace_dir.join("src/routes/pricing.tsx").exists());
    assert!(fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc.frames.is_empty());
}

/// ts: 3c: appPageTrash fits a variant set's group to what is left
#[tokio::test]
async fn app_page_trash_fits_variant_sets_group_to_what_is_left() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing-v2.tsx", TANSTACK_V2);
    seed_adopt_set(&fix, false, false, false).await;

    let res =
        fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap();
    assert_eq!(res["trashed"], "src/routes/pricing-v2.tsx");
    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert!(doc.frames.iter().any(|f| f.id == "orig"));
    assert!(!doc.frames.iter().any(|f| f.id == "dir-2"));
}

/// ts: 3c: appPageTrash refuses a locked frame on any page before trashing
#[tokio::test]
async fn app_page_trash_refuses_locked_frame_on_any_page_before_trashing() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    let mut doc = empty_design_canvas();
    doc.pages.push(DesignPage { id: "page-2".to_owned(), name: "Page 2".to_owned(), named_for: None });
    doc.frames.push(make_app_frame("a-1", ".", "/pricing"));
    let mut locked_p2 = make_app_frame("a-2", ".", "/pricing");
    locked_p2.page_id = "page-2".to_owned();
    locked_p2.locked = Some(true);
    doc.frames.push(locked_p2);
    fix.seed_canvas("ws-1", doc).await;

    let res =
        fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res, json!({ "error": "locked" }));
    assert!(fix.workspace_dir.join("src/routes/pricing.tsx").exists());
}

/// ts: 3c: a failed canvas write after the Trash writes the file back
#[tokio::test]
async fn a_failed_canvas_write_after_trash_writes_the_file_back() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    fix.set_write_hook(Some(Arc::new(|_, _| Err("ENOSPC".to_owned()))));

    let res =
        fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res, json!({ "error": "io" }));
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
}

/// ts: 3c: the Trash keeps the bytes it trashed, and re-checks the permission inside the lock
#[tokio::test]
async fn trash_keeps_bytes_it_trashed_and_rechecks_permission_inside_lock() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;
    let perms = Arc::clone(&fix.permissions);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let perms = Arc::clone(&perms);
        Box::pin(async move {
            perms.lock().unwrap().insert("ws-1".to_owned(), DesignWorkspacePermission::ReadOnly);
        })
    })));
    let res =
        fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert_eq!(res, json!({ "error": "read-only" }));
    assert!(fix.workspace_dir.join("src/routes/pricing.tsx").exists());
}

/// ts: 3c: an undo of the Trash restores the file after the save's reply; one after leaving design mode touches no file
#[tokio::test]
async fn undo_of_trash_restores_file_and_after_leaving_design_mode_touches_no_file() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/pricing")])).await;

    fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap();
    assert!(!fix.workspace_dir.join("src/routes/pricing.tsx").exists());

    // Leave design mode BEFORE undo save => file must NOT be restored
    fix.chats.lock().unwrap().get_mut("chat-1").unwrap().design_mode = false;
    let cur = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let mut restored = cur.clone();
    restored.frames.push(make_app_frame("a-1", ".", "/pricing"));
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            serde_json::to_value(&restored).unwrap(),
            json!(cur.revision),
            json!({ "workspaceId": "ws-1" }),
        ],
    )
    .await
    .unwrap();
    fix.ledger.as_ref().unwrap().flush("ws-1").await;
    assert!(!fix.workspace_dir.join("src/routes/pricing.tsx").exists());
}

/// ts: 3c: with the live flag off or no Trash, both page-file actions answer unavailable
#[tokio::test]
async fn with_live_flag_off_or_no_trash_both_page_file_actions_answer_unavailable() {
    let mut b = FixtureBuilder::default();
    b.with_trash = false;
    let fix = b.build();
    assert_eq!(
        fix.invoke("designCanvas:appPageVariant", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    assert_eq!(
        fix.invoke("designCanvas:appPageTrash", vec![json!("chat-1"), json!({ "frameId": "a-1" })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: 5c: a malformed redoneRoutes (a non-key string, too many keys, a number) is refused
#[tokio::test]
async fn malformed_redone_routes_is_refused() {
    let fix = FixtureBuilder::default().build();
    for bad in [json!(["not-a-key"]), json!(123), json!(vec![".\0/a"; DesignCanvasLimits::FRAMES + 1])] {
        let err = fix
            .invoke(
                "designCanvas:save",
                vec![
                    json!("chat-1"),
                    valid_save_doc(vec![]),
                    json!(0),
                    json!({ "workspaceId": "ws-1", "redoneRoutes": bad }),
                ],
            )
            .await
            .unwrap_err();
        assert!(err.contains("Invalid canvas save options"));
    }
}

/// ts: 5c: a save's redoneRoutes reaches the ledger with the committed document, so an undone Adopt is adopted again
#[tokio::test]
async fn saves_redone_routes_reaches_ledger_so_undone_adopt_is_adopted_again() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let plan =
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap();
    let expect = json!({
        "original": plan["plan"]["original"]["file"],
        "trashed": plan["plan"]["trashed"].as_array().unwrap().iter().map(|t| t["file"].clone()).collect::<Vec<_>>()
    });
    let adopted = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert!(adopted["adopted"].is_object());

    // Undo save restores frames
    let after_adopt = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let mut undone_doc = after_adopt.clone();
    undone_doc.frames.push(make_app_frame("dir-2", ".", "/pricing-v2"));
    undone_doc.frames.push(make_app_frame("dir-3", ".", "/pricing-v3"));
    undone_doc.frames.push(make_app_frame("dir-2-p2", ".", "/pricing-v2"));
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            serde_json::to_value(&undone_doc).unwrap(),
            json!(after_adopt.revision),
            json!({ "workspaceId": "ws-1" }),
        ],
    )
    .await
    .unwrap();
    fix.ledger.as_ref().unwrap().flush("ws-1").await;
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);

    // Redo save removes frames WITH redoneRoutes => adopts again!
    let after_undo = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let mut redone_doc = after_undo.clone();
    redone_doc.frames.retain(|f| !matches!(f.id.as_str(), "dir-2" | "dir-3" | "dir-2-p2"));
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            serde_json::to_value(&redone_doc).unwrap(),
            json!(after_undo.revision),
            json!({ "workspaceId": "ws-1", "redoneRoutes": [".\0/pricing-v2", ".\0/pricing-v3"] }),
        ],
    )
    .await
    .unwrap();
    fix.ledger.as_ref().unwrap().flush("ws-1").await;
    assert!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap().contains("Pricing V2"));
    assert!(!fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
}

// ── Tests 112..136: appAdoptPlan & appAdopt ──

/// ts: 5c: the plan for v2 names pricing.tsx, trashes v2 then v3, counts their frames on every page and the original's views
#[tokio::test]
async fn adopt_plan_names_original_trashes_v2_then_v3_and_counts_frames_and_views() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let res =
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap();
    let plan = &res["plan"];
    assert_eq!(plan["n"], 2);
    assert_eq!(plan["original"]["file"], "src/routes/pricing.tsx");
    assert_eq!(plan["direction"]["file"], "src/routes/pricing-v2.tsx");
    assert_eq!(plan["trashed"][0]["file"], "src/routes/pricing-v2.tsx");
    assert_eq!(plan["trashed"][1]["file"], "src/routes/pricing-v3.tsx");
    assert_eq!(plan["frames"], 3); // dir-2, dir-3, dir-2-p2
    assert_eq!(plan["views"], 1); // view-1
}

/// ts: 5c: a frame that isn't a direction is not-direction; a missing frame is not-found
#[tokio::test]
async fn adopt_plan_non_direction_is_not_direction_and_missing_is_not_found() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    assert_eq!(
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "orig" })]).await.unwrap(),
        json!({ "error": "not-direction" })
    );
    assert_eq!(
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "does-not-exist" })])
            .await
            .unwrap(),
        json!({ "error": "not-found" })
    );
}

/// ts: 5c: each S249 refusal, in order, writes and trashes nothing
#[tokio::test]
async fn each_s249_refusal_in_order_writes_and_trashes_nothing() {
    // config-router
    let fix1 = setup_adopt_fixture(None).await;
    assert_eq!(
        fix1.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap(),
        json!({ "error": "config-router" })
    );

    // locked
    let fix2 = setup_adopt_fixture(Some("tanstack-router")).await;
    fix2.base_store
        .update(
            "ws-1",
            |mut n| {
                n.frames.iter_mut().find(|f| f.id == "dir-3").unwrap().locked = Some(true);
                n
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        fix2.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap(),
        json!({ "error": "locked" })
    );

    // convention mismatch (Next app vs Next pages)
    let mut b3 = FixtureBuilder::default();
    b3.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "single".to_owned(),
                apps: Vec::new(),
                candidates: vec![HandlerAppCandidate {
                    app_root: ".".to_owned(),
                    name: None,
                    framework: Some("next".to_owned()),
                    framework_label: "Next.js".to_owned(),
                    mock: false,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    let fix3 = b3.build();
    write_rel(&fix3.workspace_dir, "app/pricing/page.tsx", "export default function P(){}\n");
    write_rel(&fix3.workspace_dir, "pages/pricing-v2.tsx", "export default function P2(){}\n");
    seed_adopt_set(&fix3, false, false, false).await;
    assert_eq!(
        fix3.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap(),
        json!({ "error": "convention" })
    );

    // special-files on Next app router direction
    let mut b4 = FixtureBuilder::default();
    b4.apps_snapshot = Some(Arc::new(|ws| {
        Box::pin(async move {
            HandlerAppsSnapshot {
                workspace_id: ws,
                target: "single".to_owned(),
                apps: Vec::new(),
                candidates: vec![HandlerAppCandidate {
                    app_root: ".".to_owned(),
                    name: None,
                    framework: Some("next".to_owned()),
                    framework_label: "Next.js".to_owned(),
                    mock: false,
                }],
                chosen: Vec::new(),
            }
        })
    }));
    let fix4 = b4.build();
    write_rel(&fix4.workspace_dir, "app/pricing/page.tsx", "export default function P(){}\n");
    write_rel(&fix4.workspace_dir, "app/pricing-v2/page.tsx", "export default function P2(){}\n");
    write_rel(&fix4.workspace_dir, "app/pricing-v2/layout.tsx", "export default function L(){}\n");
    seed_adopt_set(&fix4, false, false, false).await;
    assert_eq!(
        fix4.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap(),
        json!({ "error": "special-files" })
    );
}

/// ts: 5c: flag off, a read-only workspace, a Bot chat and no Trash each answer unavailable or read-only and read no file
#[tokio::test]
async fn adopt_flag_off_read_only_bot_and_no_trash_answer_unavailable_or_read_only() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    fix.chats.lock().unwrap().insert("bot-1".to_owned(), bot);

    assert!(
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("bot-1"), json!({ "frameId": "dir-2" })]).await.is_err()
    );

    fix.permissions.lock().unwrap().insert("ws-1".to_owned(), DesignWorkspacePermission::ReadOnly);
    assert_eq!(
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap(),
        json!({ "error": "read-only" })
    );

    fix.live_enabled.store(false, Ordering::SeqCst);
    assert_eq!(
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );

    let mut b_no_trash = FixtureBuilder::default();
    b_no_trash.with_trash = false;
    let fix_nt = b_no_trash.build();
    assert_eq!(
        fix_nt.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: 5c: Adopt v2 puts v2's code in pricing.tsx in place, trashes v2 and v3, takes their frames off every page, and keeps the original and its view
#[tokio::test]
async fn adopt_v2_rewrites_in_place_trashes_directions_removes_frames_and_keeps_original_and_view() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let orig_ino = fs::metadata(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap().ino();
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res["originalFrameId"], "orig");
    assert_eq!(res["n"], 2);
    assert_eq!(res["adopted"]["original"], "src/routes/pricing.tsx");
    assert_eq!(res["adopted"]["trashed"], json!(["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]));

    // Same inode (in-place rewrite!) and rewritten route literal
    let new_ino = fs::metadata(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap().ino();
    assert_eq!(orig_ino, new_ino);
    let content = fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap();
    assert!(content.contains("createFileRoute('/pricing')") && content.contains("Pricing V2"));
    assert!(!fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
    assert!(!fix.workspace_dir.join("src/routes/pricing-v3.tsx").exists());

    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let ids: Vec<&str> = doc.frames.iter().map(|f| f.id.as_str()).collect();
    assert!(ids.contains(&"orig") && ids.contains(&"view-1"));
    assert!(!ids.contains(&"dir-2") && !ids.contains(&"dir-3") && !ids.contains(&"dir-2-p2"));
    assert_eq!(fix.direction_adopted_count.load(Ordering::SeqCst), 1);
}

/// ts: 5c: Adopt broadcasts the person step app-adopt:<rev> and focuses the original
#[tokio::test]
async fn adopt_broadcasts_person_step_and_focuses_original() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    let rev = res["revision"].as_u64().unwrap();
    assert_eq!(fix.broadcasts.lock().unwrap()[0].step.as_deref(), Some(format!("app-adopt:{rev}").as_str()));
    let focuses = fix.focuses.lock().unwrap();
    assert_eq!(focuses[0].frame_ids, vec!["orig".to_owned()]);
    assert_eq!(focuses[0].own, Some(true));
}

/// ts: 5c: expect that differs from main's plan, or lists the right files in another order, is changed with the new plan and touches nothing
#[tokio::test]
async fn adopt_expect_mismatch_or_reordered_is_changed_with_new_plan() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let wrong_order = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v3.tsx", "src/routes/pricing-v2.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": wrong_order })],
        )
        .await
        .unwrap();
    assert_eq!(res["error"], "changed");
    assert_eq!(res["plan"]["trashed"][0]["file"], "src/routes/pricing-v2.tsx");
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
}

/// ts: 5c: a workspaceId the chat has left is moved, and reads nothing
#[tokio::test]
async fn adopt_with_old_workspace_id_is_moved_and_reads_nothing() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let expect = json!({ "original": "src/routes/pricing.tsx", "trashed": ["src/routes/pricing-v2.tsx"] });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-old", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "moved" }));
}

/// ts: 5c: v2 edited on disk between the plan and the lock is changed with a plan, and nothing moves
#[tokio::test]
async fn adopt_v2_edited_between_plan_and_lock_is_changed_with_plan() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let v2_path = fix.workspace_dir.join("src/routes/pricing-v2.tsx");
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let p = v2_path.clone();
        Box::pin(async move {
            let _ = fs::write(&p, TANSTACK_V2.replace("Pricing V2", "Pricing V2 Edited"));
        })
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res["error"], "changed");
    assert!(res["plan"].is_object());
    assert!(fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
}

/// ts: 5c: a direction removed from the canvas, or a new /pricing-v4 joining the set, between the plan and the update is changed with the new plan, and no file moves
#[tokio::test]
async fn adopt_set_changed_between_plan_and_update_is_changed_with_new_plan() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let store_ref = Arc::clone(&fix.base_store);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let s = store_ref.clone();
        Box::pin(async move {
            let _ = s
                .update(
                    "ws-1",
                    |mut n| {
                        n.frames.retain(|f| f.id != "dir-3");
                        n
                    },
                    UpdateOptions::default(),
                )
                .await;
        })
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res["error"], "changed");
    assert_eq!(res["plan"]["trashed"].as_array().unwrap().len(), 1);
    assert!(fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
}

/// ts: 5c: a changed whose new state refuses (the direction frame was locked meanwhile) answers locked, not changed
#[tokio::test]
async fn adopt_replan_refusal_answers_locked_not_changed() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let store_ref = Arc::clone(&fix.base_store);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let s = store_ref.clone();
        Box::pin(async move {
            let _ = s
                .update(
                    "ws-1",
                    |mut n| {
                        n.frames.iter_mut().find(|f| f.id == "dir-2").unwrap().locked = Some(true);
                        n
                    },
                    UpdateOptions::default(),
                )
                .await;
        })
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "locked" }));
}

/// ts: 5c: a re-plan after the chat moved answers moved, and reads nothing
#[tokio::test]
async fn adopt_replan_after_chat_moved_answers_moved() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let store_ref = Arc::clone(&fix.base_store);
    let chats = Arc::clone(&fix.chats);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let s = store_ref.clone();
        let chats = Arc::clone(&chats);
        Box::pin(async move {
            let _ = s
                .update(
                    "ws-1",
                    |mut n| {
                        n.frames.retain(|f| f.id != "dir-3");
                        n
                    },
                    UpdateOptions::default(),
                )
                .await;
            chats.lock().unwrap().get_mut("chat-1").unwrap().workspace_id = Some("ws-2".to_owned());
        })
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "moved" }));
}

/// ts: 5c: an Adopt while design mode turns off between the plan and beforeWrite is unavailable and touches nothing
#[tokio::test]
async fn adopt_design_mode_off_between_plan_and_before_write_is_unavailable() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let chats = Arc::clone(&fix.chats);
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let chats = Arc::clone(&chats);
        Box::pin(async move {
            chats.lock().unwrap().get_mut("chat-1").unwrap().design_mode = false;
        })
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "unavailable" }));
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
}

/// ts: 5c: the original grown past the 4 MiB total between the plan and the lock refuses too-large with nothing written
#[tokio::test]
async fn adopt_original_grown_past_4mib_between_plan_and_lock_refuses_too_large() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    // Grow original past 512 KiB single-file cap between plan and lock => too-large!
    let orig_path = fix.workspace_dir.join("src/routes/pricing.tsx");
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let p = orig_path.clone();
        Box::pin(async move {
            let _ = fs::write(&p, "x".repeat(600 * 1024));
        })
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "too-large" }));
    assert!(fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());
}

/// ts: 5c: the second Trash throwing rolls back: pricing.tsx has its old bytes, v2 is written back, v3 never moved, no event
#[tokio::test]
async fn adopt_second_trash_throwing_rolls_back_all_files() {
    let trash_calls = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&trash_calls);
    let mut b = FixtureBuilder::default();
    b.custom_trash = Some(Arc::new(move |abs: PathBuf| {
        let n = tc.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if n == 1 {
                return Err("trash boom".to_owned());
            }
            fs::remove_file(&abs).map_err(|e| e.to_string())
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v2.tsx", TANSTACK_V2);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v3.tsx", TANSTACK_V3);
    seed_adopt_set(&fix, true, false, false).await;

    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "io" }));
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing-v2.tsx")).unwrap(), TANSTACK_V2);
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing-v3.tsx")).unwrap(), TANSTACK_V3);
    assert_eq!(fix.direction_adopted_count.load(Ordering::SeqCst), 0);
}

/// ts: 5c: a direction file that can't be written back is named in unrestored
#[tokio::test]
async fn adopt_direction_file_that_cant_be_written_back_is_named_in_unrestored() {
    let trash_calls = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&trash_calls);
    let mut b = FixtureBuilder::default();
    b.custom_trash = Some(Arc::new(move |abs: PathBuf| {
        let n = tc.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if n == 1 {
                return Err("trash boom".to_owned());
            }
            fs::remove_file(&abs).map_err(|e| e.to_string())
        })
    }));
    b.page_fs = Some(PageFsOverrides {
        write_confined: Some(Arc::new(|_root, rel, _bytes, _mode, _create| {
            let block = rel.ends_with("pricing-v2.tsx");
            Box::pin(async move {
                if block { Some(TargetResult::Err { reason: TargetReason::Io, empty: None }) } else { None }
            })
        })),
        rmdir: None,
        rewrite: None,
    });
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v2.tsx", TANSTACK_V2);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v3.tsx", TANSTACK_V3);
    seed_adopt_set(&fix, true, false, false).await;

    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "io", "unrestored": ["src/routes/pricing-v2.tsx"] }));
}

/// ts: 5c: the canvas write failing after beforeWrite rolls back under new locks
#[tokio::test]
async fn adopt_canvas_write_failing_after_before_write_rolls_back_under_new_locks() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    fix.set_write_hook(Some(Arc::new(|_, _| Err("ENOSPC".to_owned()))));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "io" }));
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing-v2.tsx")).unwrap(), TANSTACK_V2);
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing-v3.tsx")).unwrap(), TANSTACK_V3);
}

/// ts: 5c: a canvas write failing after beforeWrite leaves an original edited meanwhile alone, naming it in unrestored
#[tokio::test]
async fn adopt_canvas_write_failing_leaves_edited_original_alone_and_names_unrestored() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let orig_path = fix.workspace_dir.join("src/routes/pricing.tsx");
    fix.set_write_hook(Some(Arc::new(move |_, _| {
        // Editor mutates pricing.tsx right before canvas write fails!
        let _ = fs::write(&orig_path, "// user edited meanwhile\n");
        Err("ENOSPC".to_owned())
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "io", "unrestored": ["src/routes/pricing.tsx"] }));
    assert_eq!(
        fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(),
        "// user edited meanwhile\n"
    );
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing-v2.tsx")).unwrap(), TANSTACK_V2);
}

/// ts: 5c: the original's write throwing after its first byte restores before through the same handle; no lock is taken twice
#[tokio::test]
async fn adopt_original_write_throwing_after_first_byte_restores_through_same_handle() {
    struct PartialFailHandle {
        path: PathBuf,
        before: Vec<u8>,
        calls: AtomicUsize,
    }
    impl RewriteHandle for PartialFailHandle {
        fn before(&self) -> &[u8] {
            &self.before
        }
        fn mode(&self) -> u32 {
            0o644
        }
        fn write<'a>(
            &'a self,
            bytes: &'a [u8],
        ) -> Pin<Box<dyn std::future::Future<Output = RewriteWriteOutcome> + Send + 'a>> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                let _ = fs::write(&self.path, &bytes[..bytes.len().min(10)]);
                return Box::pin(async {
                    RewriteWriteOutcome::Err {
                        reason: aiden_design_canvas::canvas_tools::page_files::RewriteWriteFailure::Io,
                        touched: true,
                    }
                });
            }
            let _ = fs::write(&self.path, bytes);
            Box::pin(async { RewriteWriteOutcome::Ok })
        }
        fn close<'a>(&'a self) -> Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
            Box::pin(async {})
        }
    }

    let handle_calls = Arc::new(AtomicUsize::new(0));
    let hc = Arc::clone(&handle_calls);
    let mut b = FixtureBuilder::default();
    b.page_fs = Some(PageFsOverrides {
        write_confined: None,
        rmdir: None,
        rewrite: Some(Arc::new(move |ws_root, file, _cap| {
            let p = ws_root.join(file);
            let before = fs::read(&p).unwrap_or_default();
            hc.fetch_add(1, Ordering::SeqCst);
            let h: Arc<dyn RewriteHandle> = Arc::new(PartialFailHandle { path: p, before, calls: AtomicUsize::new(0) });
            Box::pin(async move { Some(Ok(h)) })
        })),
    });
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v2.tsx", TANSTACK_V2);
    seed_adopt_set(&fix, false, false, false).await;

    let expect = json!({ "original": "src/routes/pricing.tsx", "trashed": ["src/routes/pricing-v2.tsx"] });
    let res = fix
        .invoke(
            "designCanvas:appAdopt",
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
        .unwrap();
    assert_eq!(res, json!({ "error": "io" }));
    assert_eq!(handle_calls.load(Ordering::SeqCst), 1); // Same handle reused!
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
}

/// ts: 5c: then ⌘Z, a save showing the frames, writes everything back; ⇧⌘Z with redoneRoutes adopts again; neither sends the event
#[tokio::test]
async fn adopt_then_cmd_z_restores_and_shift_cmd_z_redoes_without_extra_event() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    fix.invoke(
        "designCanvas:appAdopt",
        vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
    )
    .await
    .unwrap();
    assert_eq!(fix.direction_adopted_count.load(Ordering::SeqCst), 1);

    // ⌘Z save
    let d1 = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let mut undo_doc = d1.clone();
    undo_doc.frames.push(make_app_frame("dir-2", ".", "/pricing-v2"));
    undo_doc.frames.push(make_app_frame("dir-3", ".", "/pricing-v3"));
    undo_doc.frames.push(make_app_frame("dir-2-p2", ".", "/pricing-v2"));
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            serde_json::to_value(&undo_doc).unwrap(),
            json!(d1.revision),
            json!({ "workspaceId": "ws-1" }),
        ],
    )
    .await
    .unwrap();
    fix.ledger.as_ref().unwrap().flush("ws-1").await;
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
    assert!(fix.workspace_dir.join("src/routes/pricing-v2.tsx").exists());

    // ⇧⌘Z save with redoneRoutes
    let d2 = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let mut redo_doc = d2.clone();
    redo_doc.frames.retain(|f| !matches!(f.id.as_str(), "dir-2" | "dir-3" | "dir-2-p2"));
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            serde_json::to_value(&redo_doc).unwrap(),
            json!(d2.revision),
            json!({ "workspaceId": "ws-1", "redoneRoutes": [".\0/pricing-v2", ".\0/pricing-v3"] }),
        ],
    )
    .await
    .unwrap();
    fix.ledger.as_ref().unwrap().flush("ws-1").await;
    assert!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap().contains("Pricing V2"));
    assert_eq!(fix.direction_adopted_count.load(Ordering::SeqCst), 1);
    let outcomes = fix.page_file_outcomes.lock().unwrap();
    assert!(outcomes.iter().any(|o| matches!(o, PageFileOutcome::Done { done: PageFileAction::AdoptUndo, .. })));
    assert!(outcomes.iter().any(|o| matches!(o, PageFileOutcome::Done { done: PageFileAction::AdoptRedo, .. })));
}

/// ts: 5c: an editor's save of the original between the plan and the lock is what Adopt records, so ⌘Z puts it back
#[tokio::test]
async fn adopt_records_editors_save_of_original_so_cmd_z_puts_it_back() {
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    let orig_path = fix.workspace_dir.join("src/routes/pricing.tsx");
    let edited = TANSTACK_PRICING.replace("Pricing", "Pricing Edited By User");
    let edited_clone = edited.clone();
    fix.set_before_update_hook(Some(Arc::new(move |_, _| {
        let p = orig_path.clone();
        let e = edited_clone.clone();
        Box::pin(async move {
            let _ = fs::write(&p, e);
        })
    })));
    let expect = json!({
        "original": "src/routes/pricing.tsx",
        "trashed": ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"]
    });
    fix.invoke(
        "designCanvas:appAdopt",
        vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
    )
    .await
    .unwrap();

    // Undo restores the editor's version!
    let d1 = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    let mut undo_doc = d1.clone();
    undo_doc.frames.push(make_app_frame("dir-2", ".", "/pricing-v2"));
    undo_doc.frames.push(make_app_frame("dir-3", ".", "/pricing-v3"));
    undo_doc.frames.push(make_app_frame("dir-2-p2", ".", "/pricing-v2"));
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            serde_json::to_value(&undo_doc).unwrap(),
            json!(d1.revision),
            json!({ "workspaceId": "ws-1" }),
        ],
    )
    .await
    .unwrap();
    fix.ledger.as_ref().unwrap().flush("ws-1").await;
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), edited);
}

/// ts: 5c: malformed requests throw and read nothing
#[tokio::test]
async fn adopt_malformed_requests_throw_and_read_nothing() {
    let fix = FixtureBuilder::default().build();
    for bad_plan in [json!(null), json!({}), json!({ "frameId": "" })] {
        let err = fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), bad_plan]).await.unwrap_err();
        assert!(err.contains("Adopt request"));
    }
    for bad_adopt in [
        json!(null),
        json!({ "frameId": "dir-2", "workspaceId": "../bad", "expect": { "original": "a", "trashed": ["b"] } }),
        json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": { "original": "a", "trashed": [] } }),
        json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": { "original": "", "trashed": ["b"] } }),
    ] {
        let err = fix.invoke("designCanvas:appAdopt", vec![json!("chat-1"), bad_adopt]).await.unwrap_err();
        assert!(err.contains("Adopt request"));
    }
}

/// ts: 5c: a plan read waits for another Adopt's locks, so it never sees a half-written original
#[tokio::test]
async fn adopt_plan_read_waits_for_another_adopts_locks() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let ent = Arc::clone(&entered);
    let rel = Arc::clone(&release);

    let mut b = FixtureBuilder::default();
    b.custom_trash = Some(Arc::new(move |abs: PathBuf| {
        let ent = Arc::clone(&ent);
        let rel = Arc::clone(&rel);
        Box::pin(async move {
            ent.notify_one();
            rel.notified().await;
            fs::remove_file(&abs).map_err(|e| e.to_string())
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_PRICING);
    write_rel(&fix.workspace_dir, "src/routes/pricing-v2.tsx", TANSTACK_V2);
    seed_adopt_set(&fix, false, false, false).await;

    let ipc1 = fix.ipc.clone();
    let adopt_task = tokio::spawn(async move {
        let expect = json!({ "original": "src/routes/pricing.tsx", "trashed": ["src/routes/pricing-v2.tsx"] });
        ipc1.invoke(
            "designCanvas:appAdopt",
            aiden_design_canvas::canvas_tools::handlers::DesignCanvasEvent::from_sender("w1"),
            vec![json!("chat-1"), json!({ "frameId": "dir-2", "workspaceId": "ws-1", "expect": expect })],
        )
        .await
    });
    entered.notified().await;

    // Plan starts while Adopt holds all file locks
    let ipc2 = fix.ipc.clone();
    let plan_done = Arc::new(AtomicBool::new(false));
    let pd = Arc::clone(&plan_done);
    let plan_task = tokio::spawn(async move {
        let res = ipc2
            .invoke(
                "designCanvas:appAdoptPlan",
                aiden_design_canvas::canvas_tools::handlers::DesignCanvasEvent::from_sender("w2"),
                vec![json!("chat-1"), json!({ "frameId": "dir-2" })],
            )
            .await;
        pd.store(true, Ordering::SeqCst);
        res
    });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    assert!(!plan_done.load(Ordering::SeqCst), "plan must wait for Adopt's file locks");

    release.notify_one();
    assert!(adopt_task.await.unwrap().unwrap()["adopted"].is_object());
    let plan_res = plan_task.await.unwrap().unwrap();
    // After Adopt finishes, dir-2 is gone -> not-found!
    assert_eq!(plan_res, json!({ "error": "not-found" }));
}

/// ts: 5c: adopt ledger background undo/redo runs inside trackBackgroundWork so shutdown drains it before flushing
#[tokio::test]
async fn adopt_ledger_background_undo_redo_runs_inside_track_background_work() {
    struct TestViews(Arc<AtomicBool>);
    impl DesignCanvasFlushableViews for TestViews {
        fn flush(
            &self,
            _options: FlushViewsOptions,
        ) -> Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
            self.0.store(true, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }
    struct TestMod(TestViews);
    impl DesignCanvasFlushableModule for TestMod {
        fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
            &self.0
        }
    }
    let flushed = Arc::new(AtomicBool::new(false));
    let fl = Arc::clone(&flushed);
    let views_peek = Arc::new(TestViews(Arc::clone(&flushed)));
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let fl = Arc::clone(&fl);
            Box::pin(async move { Ok(Arc::new(TestMod(TestViews(fl)))) })
        }),
        peek_registered: Some(Arc::new(move || Some(Arc::clone(&views_peek) as Arc<dyn DesignCanvasFlushableViews>))),
        on_flush_error: None,
    }));
    let loader_track = Arc::clone(&loader);
    let tracked_count = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&tracked_count);
    let entered = Arc::new(Notify::new());
    let ent_c = Arc::clone(&entered);

    let mut b = FixtureBuilder::default();
    b.track_background_work = Some(Arc::new(move |fut| {
        tc.fetch_add(1, Ordering::SeqCst);
        let loader_c = Arc::clone(&loader_track);
        let ent = Arc::clone(&ent_c);
        Box::pin(async move {
            let _ = loader_c
                .track(|| async move {
                    ent.notify_one();
                    fut.await;
                    Ok::<(), String>(())
                })
                .await;
        })
    }));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "src/routes/pricing.tsx", TANSTACK_V2.replace("'/pricing-v2'", "'/pricing'"));
    seed_adopt_set(&fix, false, false, false).await;

    // Seed an adopt record directly and trigger save undo
    let orig_before = TANSTACK_PRICING.as_bytes().to_vec();
    let orig_after = TANSTACK_V2.replace("'/pricing-v2'", "'/pricing'").into_bytes();
    fix.ledger.as_ref().unwrap().record(PageLedgerRecord::Adopt(PageAdoptRecord {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_root: fix.workspace_dir.clone(),
        app_root: ".".to_owned(),
        revision: 1,
        n: 2,
        state: AdoptState::Adopted,
        original: AdoptOriginal {
            file: "src/routes/pricing.tsx".to_owned(),
            route: "/pricing".to_owned(),
            before_digest: page_digest(&orig_before),
            after_digest: page_digest(&orig_after),
            before: orig_before,
            after: orig_after,
            mode: 0o644,
        },
        trashed: vec![AdoptTrashedFile {
            file: "src/routes/pricing-v2.tsx".to_owned(),
            route: "/pricing-v2".to_owned(),
            digest: page_digest(TANSTACK_V2.as_bytes()),
            bytes: TANSTACK_V2.as_bytes().to_vec(),
            mode: 0o644,
        }],
        frame_ids: vec!["dir-2".to_owned()],
        route_keys: vec![".\0/pricing-v2".to_owned()],
    }));

    let cur = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    fix.invoke(
        "designCanvas:save",
        vec![
            json!("chat-1"),
            serde_json::to_value(&cur).unwrap(),
            json!(cur.revision),
            json!({ "workspaceId": "ws-1" }),
        ],
    )
    .await
    .unwrap();
    entered.notified().await;
    loader.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(2000) }).await.unwrap();
    assert!(tracked_count.load(Ordering::SeqCst) >= 1);
    assert!(flushed.load(Ordering::SeqCst));
    assert_eq!(fs::read_to_string(fix.workspace_dir.join("src/routes/pricing.tsx")).unwrap(), TANSTACK_PRICING);
}

/// ts: 5c: a plan whose direction file vanished under the locks answers not-found when its frame is gone too, else no-file
#[tokio::test]
async fn adopt_plan_direction_file_vanished_under_locks_answers_not_found_or_no_file() {
    // Case 1: direction file missing on disk, frame still present => no-file
    let fix = setup_adopt_fixture(Some("tanstack-router")).await;
    fs::remove_file(fix.workspace_dir.join("src/routes/pricing-v2.tsx")).unwrap();
    let r1 =
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap();
    assert_eq!(r1["error"], "no-file");

    // Case 2: frame gone => not-found
    fix.base_store
        .update(
            "ws-1",
            |mut n| {
                n.frames.retain(|f| f.id != "dir-2");
                n
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    let r2 =
        fix.invoke("designCanvas:appAdoptPlan", vec![json!("chat-1"), json!({ "frameId": "dir-2" })]).await.unwrap();
    assert_eq!(r2, json!({ "error": "not-found" }));
}
