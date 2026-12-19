//! port-of: main/services/design-canvas/views.test.ts

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chats::application::design::{
    DesignCanvasCarry, DesignCanvasCarryInput, DesignCanvasCarryOutcome, DesignChatCleanupScope,
};
use aiden_design_canvas::canvas_store::{
    BoxFuture, DesignCanvasCarryDeps, DesignCanvasCarryService, DesignCanvasFlushableModule,
    DesignCanvasFlushableViews, DesignCanvasLoader, DesignCanvasLoaderDeps, DesignCanvasStore, DesignCanvasStoreError,
    DesignCanvasViews, DesignCanvasViewsOptions, DesignChatCleanupDeps, DesignChatCleanupService, DesignKeptView,
    DesignTurnPagesOptions, DesignWorkspaceCleanupDeps, DesignWorkspaceCleanupService, FlushViewsOptions,
    TrackedIpcHandler, UpdateOptions, ViewsReadError, create_design_canvas_carry, create_design_chat_cleanup,
    create_design_workspace_cleanup, design_turn_pages, track_design_canvas_view_handlers,
};
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPage, DesignViewport,
    empty_design_canvas,
};
use aiden_design_core::view::{DesignChatView, DesignViewSize};
use aiden_json::{Value, json};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;
use tokio::sync::{Notify, OnceCell};

/// Test-only loaded-subsystem registry mirroring `main/loaded-subsystems.ts` for shutdown tests.
#[derive(Default)]
struct LoadedSubsystemRegistry {
    design_canvas: Mutex<Option<Arc<dyn DesignCanvasFlushableViews>>>,
}

impl LoadedSubsystemRegistry {
    fn new() -> Self {
        Self::default()
    }

    fn register_design_canvas(&self, views: Arc<dyn DesignCanvasFlushableViews>) {
        let mut guard = self.design_canvas.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(views);
    }

    fn peek_design_canvas(&self) -> Option<Arc<dyn DesignCanvasFlushableViews>> {
        let guard = self.design_canvas.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(Arc::clone)
    }
}

/// Test-only lazy IPC group admission gate mirroring `main/handlers/lazy-ipc-core.ts` for shutdown tests.
struct LazyIpcGroup {
    closed: Arc<AtomicBool>,
}

impl LazyIpcGroup {
    fn new<F>(channels: &[&str], init: F) -> (Self, Arc<Mutex<HashMap<String, TrackedIpcHandler>>>)
    where
        F: Fn(Arc<Mutex<HashMap<String, TrackedIpcHandler>>>) -> BoxFuture<'static, Result<(), String>>
            + Send
            + Sync
            + 'static,
    {
        let closed = Arc::new(AtomicBool::new(false));
        let loaded = Arc::new(OnceCell::new());
        let real_handlers: Arc<Mutex<HashMap<String, TrackedIpcHandler>>> = Arc::new(Mutex::new(HashMap::new()));
        let exposed: Arc<Mutex<HashMap<String, TrackedIpcHandler>>> = Arc::new(Mutex::new(HashMap::new()));
        let init = Arc::new(init);

        for &ch in channels {
            let channel = ch.to_owned();
            let closed_c = Arc::clone(&closed);
            let loaded_c = Arc::clone(&loaded);
            let real_c = Arc::clone(&real_handlers);
            let init_c = Arc::clone(&init);
            let stub: TrackedIpcHandler = Arc::new(move |args| {
                let channel = channel.clone();
                let closed = Arc::clone(&closed_c);
                let loaded = Arc::clone(&loaded_c);
                let real = Arc::clone(&real_c);
                let init = Arc::clone(&init_c);
                Box::pin(async move {
                    if closed.load(Ordering::Acquire) {
                        return Err("IPC channel is closed for shutdown.".to_owned());
                    }
                    loaded.get_or_try_init(|| init(Arc::clone(&real))).await?;
                    if closed.load(Ordering::Acquire) {
                        return Err("IPC channel is closed for shutdown.".to_owned());
                    }
                    let handler = {
                        let guard = real.lock().unwrap_or_else(|e| e.into_inner());
                        guard.get(&channel).cloned()
                    };
                    match handler {
                        Some(h) => h(args).await,
                        None => Err(format!("No handler registered for {channel}.")),
                    }
                })
            });
            let mut guard = exposed.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(ch.to_owned(), stub);
        }

        (Self { closed }, exposed)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

fn view(page_id: &str, x: f64) -> DesignChatView {
    DesignChatView { page_id: page_id.to_owned(), viewport: DesignViewport { x, y: 0.0, zoom: 1.0 }, size: None }
}

fn doc_with(page_ids: &[&str]) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.pages = page_ids
        .iter()
        .map(|id| DesignPage { id: (*id).to_owned(), name: (*id).to_owned(), named_for: None })
        .collect();
    doc
}

type PresenceEvents = Arc<Mutex<Vec<(String, usize)>>>;

fn presence_log(views: &DesignCanvasViews) -> (PresenceEvents, Box<dyn FnOnce() + Send>) {
    let fired = Arc::new(Mutex::new(Vec::new()));
    let f_c = Arc::clone(&fired);
    let stop = views.on_presence(Arc::new(move |ws, count| {
        f_c.lock().unwrap().push((ws.to_owned(), count));
    }));
    (fired, stop)
}

/// ts: mounted counts only mounted canvases on that workspace
#[tokio::test]
async fn mounted_counts_only_mounted_canvases_on_that_workspace() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    views.report("chat-b", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    views.report("chat-c", "ws-2", view("page-1", 0.0), 0, false, None).await.unwrap();
    assert_eq!(views.mounted("ws-1"), 2);
    assert_eq!(views.mounted("ws-2"), 1);
    views.unmount("chat-b");
    assert_eq!(views.mounted("ws-1"), 1);
    assert_eq!(views.mounted("ws-3"), 0);
    views.show_page("chat-d", "ws-3", "page-2", None).await.unwrap();
    assert_eq!(views.mounted("ws-3"), 0);
}

/// ts: unmount keeps the last page and viewport, and forget drops the chat
#[tokio::test]
async fn unmount_keeps_last_page_and_viewport_and_forget_drops_chat() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("p2", 40.0), 0, false, None).await.unwrap();
    views.unmount("chat-a");
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap(), Some(view("p2", 40.0)));
    views.forget("chat-a", "ws-1").await.unwrap();
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap(), None);
    assert_eq!(views.kept("chat-a", "ws-1").await.unwrap(), None);
    views.unmount("never");
    assert_eq!(views.get("never", "ws-1").await.unwrap(), None);
}

/// ts: switching chats A to B to A in one window restores A's kept page
#[tokio::test]
async fn switching_chats_restores_kept_page() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("pricing", 120.0), 0, false, None).await.unwrap();
    views.unmount("chat-a");
    views.report("chat-b", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    views.unmount("chat-b");
    let mut vps = IndexMap::new();
    vps.insert("pricing".to_owned(), DesignViewport { x: 120.0, y: 0.0, zoom: 1.0 });
    assert_eq!(
        views.kept("chat-a", "ws-1").await.unwrap(),
        Some(DesignKeptView {
            page_id: "pricing".to_owned(),
            viewport: DesignViewport { x: 120.0, y: 0.0, zoom: 1.0 },
            focus_id: 0,
            viewports: vps,
        }),
    );
}

/// ts: Aiden showing a page counts at once and takes that page's own viewport
#[tokio::test]
async fn aiden_showing_page_counts_at_once_and_takes_its_viewport() {
    let views = DesignCanvasViews::default();
    assert_eq!(views.show_page("chat-a", "ws-1", "p2", None).await.unwrap(), Some(1));
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap(), Some(view("p2", 0.0)));
    let sz = Some(DesignViewSize { w: 900.0, h: 600.0 });
    views.report("chat-a", "ws-1", DesignChatView { size: sz, ..view("p2", 30.0) }, 1, false, None).await.unwrap();
    views.report("chat-a", "ws-1", DesignChatView { size: sz, ..view("p3", 70.0) }, 1, false, None).await.unwrap();
    assert_eq!(views.show_page("chat-a", "ws-1", "p2", None).await.unwrap(), Some(2));
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap(), Some(DesignChatView { size: sz, ..view("p2", 30.0) }));
    views.show_page("chat-a", "ws-1", "p9", None).await.unwrap();
    assert_eq!(
        views.get("chat-a", "ws-1").await.unwrap().unwrap().viewport,
        DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 }
    );
}

/// ts: a report echoing an older focusId is ignored, and one that applied the latest is taken
#[tokio::test]
async fn report_echoing_older_focus_id_ignored_and_latest_taken() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    let focus_id = views.show_page("chat-a", "ws-1", "p2", None).await.unwrap().unwrap();
    views.report("chat-a", "ws-1", view("page-1", 500.0), focus_id - 1, false, None).await.unwrap();
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap().unwrap().page_id, "p2");
    assert_eq!(views.mounted("ws-1"), 1);

    views.report("chat-a", "ws-1", view("p2", 80.0), focus_id, false, None).await.unwrap();
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap(), Some(view("p2", 80.0)));
    let mut vps = IndexMap::new();
    vps.insert("page-1".to_owned(), DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 });
    vps.insert("p2".to_owned(), DesignViewport { x: 80.0, y: 0.0, zoom: 1.0 });
    assert_eq!(
        views.kept("chat-a", "ws-1").await.unwrap(),
        Some(DesignKeptView {
            page_id: "p2".to_owned(),
            viewport: DesignViewport { x: 80.0, y: 0.0, zoom: 1.0 },
            focus_id,
            viewports: vps,
        }),
    );
}

/// ts: when the window goes, every view is unmounted and every page kept
#[tokio::test]
async fn unmount_all_unmounts_every_view_and_keeps_every_page() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("p2", 0.0), 0, false, None).await.unwrap();
    views.report("chat-b", "ws-2", view("p3", 0.0), 0, false, None).await.unwrap();
    views.unmount_all();
    assert_eq!(views.mounted("ws-1"), 0);
    assert_eq!(views.mounted("ws-2"), 0);
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap().unwrap().page_id, "p2");
    assert_eq!(views.get("chat-b", "ws-2").await.unwrap().unwrap().page_id, "p3");
}

/// ts: pageIdsOf lists other chats' kept pages, not the asking chat's, and reads them from the file after a restart
#[tokio::test]
async fn page_ids_of_lists_other_chats_pages_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let before = DesignCanvasViews::for_root(dir.path());
    before.report("chat-a", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    before.report("chat-b", "ws-1", view("page-2", 0.0), 0, false, None).await.unwrap();
    before.show_page("chat-c", "ws-1", "page-3", None).await.unwrap();
    before.report("chat-d", "ws-2", view("page-4", 0.0), 0, false, None).await.unwrap();
    let mut others: Vec<String> = before.page_ids_of("ws-1", "chat-a").await.unwrap().into_iter().collect();
    others.sort();
    assert_eq!(others, vec!["page-2", "page-3"]);
    before.flush(FlushViewsOptions::default()).await.unwrap();

    let after = DesignCanvasViews::for_root(dir.path());
    let mut others2: Vec<String> = after.page_ids_of("ws-1", "chat-b").await.unwrap().into_iter().collect();
    others2.sort();
    assert_eq!(others2, vec!["page-1", "page-3"]);
    assert!(after.page_ids_of("ws-3", "chat-a").await.unwrap().is_empty());
}

/// ts: views survive a restart: a new instance on the same root reads the page, viewports and focusId
#[tokio::test]
async fn views_survive_restart_with_0600_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let before = DesignCanvasViews::for_root(dir.path());
    let sized = DesignChatView { size: Some(DesignViewSize { w: 640.0, h: 480.0 }), ..view("p1", 15.0) };
    before.report("chat-a", "ws-1", sized, 0, false, None).await.unwrap();
    before.report("chat-a", "ws-1", view("p2", 25.0), 0, false, None).await.unwrap();
    before.show_page("chat-a", "ws-1", "p1", None).await.unwrap();
    before.flush(FlushViewsOptions::default()).await.unwrap();

    let file = dir.path().join("ws-1.json");
    let stored = aiden_json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(stored.as_object().unwrap().get("chat-a").unwrap().as_object().unwrap().get("mounted").is_none());
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

    let after = DesignCanvasViews::for_root(dir.path());
    assert_eq!(after.mounted("ws-1"), 0);
    let mut vps = IndexMap::new();
    vps.insert("p1".to_owned(), DesignViewport { x: 15.0, y: 0.0, zoom: 1.0 });
    vps.insert("p2".to_owned(), DesignViewport { x: 25.0, y: 0.0, zoom: 1.0 });
    assert_eq!(
        after.kept("chat-a", "ws-1").await.unwrap(),
        Some(DesignKeptView {
            page_id: "p1".to_owned(),
            viewport: DesignViewport { x: 15.0, y: 0.0, zoom: 1.0 },
            focus_id: 1,
            viewports: vps,
        }),
    );
    after.show_page("chat-a", "ws-1", "p2", None).await.unwrap();
    assert_eq!(
        after.get("chat-a", "ws-1").await.unwrap().unwrap().viewport,
        DesignViewport { x: 25.0, y: 0.0, zoom: 1.0 }
    );
}

/// ts: changes are written once after a quiet second, not on every report
#[tokio::test]
async fn changes_written_once_on_flush_not_on_every_report() {
    let dir = tempfile::tempdir().unwrap();
    let writes: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let w_c = Arc::clone(&writes);
    let root = dir.path().to_path_buf();
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || root.clone())),
        write_json: Some(Arc::new(move |_file, value| {
            w_c.lock().unwrap().push(value);
            Box::pin(async { Ok(()) })
        })),
        ..Default::default()
    });
    for x in 0..20 {
        views.report("chat-a", "ws-1", view("p1", x as f64), 0, false, None).await.unwrap();
    }
    assert_eq!(writes.lock().unwrap().len(), 0);
    views.flush(FlushViewsOptions::default()).await.unwrap();
    assert_eq!(writes.lock().unwrap().len(), 1);
    assert_eq!(
        writes.lock().unwrap()[0],
        json!({ "chat-a": { "pageId": "p1", "viewports": { "p1": { "x": 19, "y": 0, "zoom": 1 } }, "focusId": 0 } }),
    );
    views.flush(FlushViewsOptions::default()).await.unwrap();
    assert_eq!(writes.lock().unwrap().len(), 1);
}

/// ts: a missing or corrupt views file reads as empty, and junk entries are dropped
#[tokio::test]
async fn missing_or_corrupt_views_file_reads_empty_and_junk_dropped() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ws-1.json"), "{not json").unwrap();
    std::fs::write(
        dir.path().join("ws-2.json"),
        aiden_json::to_string(&json!({
            "chat-a": { "pageId": "p1", "viewports": { "p1": { "x": 5, "y": 6, "zoom": 99 } }, "focusId": 3 },
            "chat-b": { "pageId": "", "viewports": {}, "focusId": 0 },
            "chat-c": { "pageId": "p1", "viewports": { "p1": { "x": "far" } }, "focusId": -1 },
            "../x": { "pageId": "p1", "viewports": {}, "focusId": 0 }
        })),
    )
    .unwrap();
    let views = DesignCanvasViews::for_root(dir.path());
    assert_eq!(views.get("chat-a", "ws-1").await.unwrap(), None);
    assert_eq!(views.get("chat-a", "ws-0").await.unwrap(), None);

    let mut vps = IndexMap::new();
    vps.insert("p1".to_owned(), DesignViewport { x: 5.0, y: 6.0, zoom: DesignCanvasLimits::MAX_ZOOM });
    assert_eq!(
        views.kept("chat-a", "ws-2").await.unwrap(),
        Some(DesignKeptView {
            page_id: "p1".to_owned(),
            viewport: DesignViewport { x: 5.0, y: 6.0, zoom: DesignCanvasLimits::MAX_ZOOM },
            focus_id: 3,
            viewports: vps,
        }),
    );
    assert_eq!(views.get("chat-b", "ws-2").await.unwrap(), None);
    assert_eq!(
        views.kept("chat-c", "ws-2").await.unwrap(),
        Some(DesignKeptView {
            page_id: "p1".to_owned(),
            viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
            focus_id: 0,
            viewports: IndexMap::new(),
        }),
    );
}

/// ts: a chat keeps at most one viewport per page limit, dropping the longest unvisited
#[tokio::test]
async fn chat_keeps_at_most_page_limit_viewports_lru() {
    let writes: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let w_c = Arc::clone(&writes);
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(|| std::path::PathBuf::from("/unused"))),
        write_json: Some(Arc::new(move |_file, value| {
            w_c.lock().unwrap().push(value);
            Box::pin(async { Ok(()) })
        })),
        ..Default::default()
    });
    for page in 0..=DesignCanvasLimits::PAGES {
        views.report("chat-a", "ws-1", view(&format!("p{page}"), 0.0), 0, false, None).await.unwrap();
    }
    views.flush(FlushViewsOptions::default()).await.unwrap();
    let vps = writes.lock().unwrap()[0]
        .as_object()
        .unwrap()
        .get("chat-a")
        .unwrap()
        .as_object()
        .unwrap()
        .get("viewports")
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(vps.len(), DesignCanvasLimits::PAGES);
    assert!(!vps.iter().any(|k| k == "p0"));
    assert!(vps.iter().any(|k| k == &format!("p{}", DesignCanvasLimits::PAGES)));
}

/// ts: removing a workspace deletes its views file, and nothing writes it back
#[tokio::test]
async fn removing_workspace_deletes_views_file_and_never_writes_back() {
    let dir = tempfile::tempdir().unwrap();
    let views = DesignCanvasViews::for_root(dir.path());
    views.report("chat-a", "ws-1", view("p1", 0.0), 0, false, None).await.unwrap();
    views.flush(FlushViewsOptions::default()).await.unwrap();
    views.report("chat-a", "ws-1", view("p1", 9.0), 0, false, None).await.unwrap();
    views.remove_workspace("ws-1").await.unwrap();
    views.flush(FlushViewsOptions::default()).await.unwrap();
    assert!(!dir.path().join("ws-1.json").exists());
    assert_eq!(views.mounted("ws-1"), 0);
    views.report("chat-a", "ws-1", view("p1", 0.0), 0, false, None).await.unwrap();
    views.flush(FlushViewsOptions::default()).await.unwrap();
    assert!(!dir.path().join("ws-1.json").exists());
}

/// ts: forget drops the chat from its workspace's file
#[tokio::test]
async fn forget_drops_chat_from_workspace_file() {
    let dir = tempfile::tempdir().unwrap();
    let views = DesignCanvasViews::for_root(dir.path());
    views.report("chat-a", "ws-1", view("p1", 0.0), 0, false, None).await.unwrap();
    views.report("chat-b", "ws-1", view("p2", 0.0), 0, false, None).await.unwrap();
    views.forget("chat-a", "ws-1").await.unwrap();
    views.flush(FlushViewsOptions::default()).await.unwrap();
    let stored = aiden_json::parse(&std::fs::read_to_string(dir.path().join("ws-1.json")).unwrap()).unwrap();
    let keys: Vec<&str> = stored.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["chat-b"]);
}

/// ts: workspace ids that are not workspace ids are refused
#[tokio::test]
async fn invalid_workspace_ids_are_refused() {
    let views = DesignCanvasViews::for_root("/unused");
    assert_eq!(views.get("chat-a", "../ws").await.unwrap_err(), DesignCanvasStoreError::InvalidWorkspaceId);
    assert_eq!(
        views.report("chat-a", "ws/1", view("p1", 0.0), 0, false, None).await.unwrap_err(),
        DesignCanvasStoreError::InvalidWorkspaceId,
    );
}

/// ts: a turn's page: what Aiden showed this turn, then the message's page, then the kept page, then the first
#[tokio::test]
async fn turn_page_precedence_shown_message_kept_first() {
    let views = DesignCanvasViews::default();
    let doc = doc_with(&["p1", "p2", "p3"]);
    let fresh = design_turn_pages(DesignTurnPagesOptions {
        views: Some(views.clone()),
        chat_id: "chat-a".into(),
        message: Some(DesignViewState {
            selection: vec![],
            view_size: Some(DesignViewSize { w: 500.0, h: 400.0 }),
            page_id: None,
        }),
        prefer_kept_view: false,
    });
    assert_eq!(
        fresh.view(&doc, "ws-1").await.unwrap(),
        DesignChatView { size: Some(DesignViewSize { w: 500.0, h: 400.0 }), ..view("p1", 0.0) },
    );

    views
        .report(
            "chat-a",
            "ws-1",
            DesignChatView { size: Some(DesignViewSize { w: 900.0, h: 600.0 }), ..view("p2", 30.0) },
            0,
            false,
            None,
        )
        .await
        .unwrap();
    views.report("chat-a", "ws-1", view("p3", 60.0), 0, false, None).await.unwrap();
    assert_eq!(
        design_turn_pages(DesignTurnPagesOptions {
            views: Some(views.clone()),
            chat_id: "chat-a".into(),
            ..Default::default()
        })
        .view(&doc, "ws-1")
        .await
        .unwrap()
        .page_id,
        "p3",
    );

    let turn = design_turn_pages(DesignTurnPagesOptions {
        views: Some(views.clone()),
        chat_id: "chat-a".into(),
        message: Some(DesignViewState { selection: vec![], view_size: None, page_id: Some("p2".into()) }),
        prefer_kept_view: false,
    });
    assert_eq!(turn.view(&doc, "ws-1").await.unwrap(), view("p2", 30.0));
    assert_eq!(turn.show("ws-1", "p1", None).await.unwrap(), Some(1));
    assert_eq!(turn.view(&doc, "ws-1").await.unwrap().page_id, "p1");
    assert_eq!(turn.view(&doc_with(&["p2", "p3"]), "ws-1").await.unwrap().page_id, "p2");
    assert_eq!(turn.view(&doc_with(&["p9"]), "ws-1").await.unwrap().page_id, "p9");
}

/// ts: with no view, a turn works on the chat's claimed page
#[tokio::test]
async fn with_no_view_turn_works_on_claimed_page() {
    let views = DesignCanvasViews::default();
    let mut doc = doc_with(&["p1", "p2", "p3"]);
    doc.chat_pages.insert("chat-a".into(), "p3".into());
    doc.chat_pages.insert("chat-b".into(), "p2".into());
    assert_eq!(
        design_turn_pages(DesignTurnPagesOptions {
            views: Some(views.clone()),
            chat_id: "chat-a".into(),
            ..Default::default()
        })
        .view(&doc, "ws-1")
        .await
        .unwrap()
        .page_id,
        "p3",
    );
    assert_eq!(
        design_turn_pages(DesignTurnPagesOptions { chat_id: "chat-b".into(), ..Default::default() })
            .view(&doc, "ws-1")
            .await
            .unwrap()
            .page_id,
        "p2",
    );
    assert_eq!(
        design_turn_pages(DesignTurnPagesOptions {
            views: Some(views),
            chat_id: "chat-c".into(),
            ..Default::default()
        })
        .view(&doc, "ws-1")
        .await
        .unwrap()
        .page_id,
        "p1",
    );
}

/// ts: when the view's page is gone, a turn works on the claim before the first page
#[tokio::test]
async fn when_view_page_gone_turn_uses_claim_before_first_page() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("deleted", 0.0), 0, false, None).await.unwrap();
    let mut doc = doc_with(&["p1", "p2"]);
    doc.chat_pages.insert("chat-a".into(), "p2".into());
    assert_eq!(
        design_turn_pages(DesignTurnPagesOptions {
            views: Some(views.clone()),
            chat_id: "chat-a".into(),
            ..Default::default()
        })
        .view(&doc, "ws-1")
        .await
        .unwrap()
        .page_id,
        "p2",
    );
    doc.chat_pages.insert("chat-a".into(), "gone".into());
    assert_eq!(
        design_turn_pages(DesignTurnPagesOptions {
            views: Some(views),
            chat_id: "chat-a".into(),
            ..Default::default()
        })
        .view(&doc, "ws-1")
        .await
        .unwrap()
        .page_id,
        "p1",
    );
}

/// ts: the view still wins over the claim
#[tokio::test]
async fn view_still_wins_over_claim() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("p1", 0.0), 0, false, None).await.unwrap();
    let mut doc = doc_with(&["p1", "p2"]);
    doc.chat_pages.insert("chat-a".into(), "p2".into());
    assert_eq!(
        design_turn_pages(DesignTurnPagesOptions {
            views: Some(views),
            chat_id: "chat-a".into(),
            ..Default::default()
        })
        .view(&doc, "ws-1")
        .await
        .unwrap()
        .page_id,
        "p1",
    );
}

/// ts: a turn without the registry still follows its own shown page
#[tokio::test]
async fn turn_without_registry_follows_own_shown_page() {
    let doc = doc_with(&["p1", "p2"]);
    let turn = design_turn_pages(DesignTurnPagesOptions { chat_id: "chat-a".into(), ..Default::default() });
    assert_eq!(turn.view(&doc, "ws-1").await.unwrap().page_id, "p1");
    assert_eq!(turn.show("ws-1", "p2", None).await.unwrap(), None);
    assert_eq!(turn.view(&doc, "ws-1").await.unwrap().page_id, "p2");
}

/// ts: onPresence fires with the workspace's visible count on mount, visibility change, unmount and unmountAll
#[tokio::test]
async fn on_presence_fires_on_mount_visibility_unmount_and_unmount_all() {
    let views = DesignCanvasViews::default();
    let (fired, _stop) = presence_log(&views);
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, true, None).await.unwrap();
    views.report("chat-b", "ws-1", view("page-1", 0.0), 0, true, None).await.unwrap();
    assert_eq!(views.visible("ws-1"), 2);
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    views.unmount("chat-b");
    views.report("chat-b", "ws-1", view("page-1", 0.0), 0, true, None).await.unwrap();
    views.unmount_all();
    assert_eq!(
        *fired.lock().unwrap(),
        vec![
            ("ws-1".into(), 1),
            ("ws-1".into(), 2),
            ("ws-1".into(), 1),
            ("ws-1".into(), 0),
            ("ws-1".into(), 1),
            ("ws-1".into(), 0),
        ],
    );
    assert_eq!(views.visible("ws-1"), 0);
}

/// ts: a hidden mounted canvas doesn't count
#[tokio::test]
async fn hidden_mounted_canvas_does_not_count() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    assert_eq!(views.mounted("ws-1"), 1);
    assert_eq!(views.visible("ws-1"), 0);
    views.report("chat-b", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    assert_eq!(views.visible("ws-1"), 0);
}

/// ts: a report that doesn't change visibility doesn't fire
#[tokio::test]
async fn report_not_changing_visibility_does_not_fire() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, true, None).await.unwrap();
    let (fired, _stop) = presence_log(&views);
    views.report("chat-a", "ws-1", view("page-1", 40.0), 0, true, None).await.unwrap();
    views.show_page("chat-a", "ws-1", "page-2", None).await.unwrap();
    views.report("chat-a", "ws-1", view("page-1", 80.0), 0, true, None).await.unwrap();
    views.report("chat-c", "ws-2", view("page-1", 0.0), 0, false, None).await.unwrap();
    assert!(fired.lock().unwrap().is_empty());
}

/// ts: a stale report still updates visibility, and forgetting a chat or removing a workspace drops its count
#[tokio::test]
async fn stale_report_updates_visibility_and_forget_drops_count() {
    let views = DesignCanvasViews::default();
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, true, None).await.unwrap();
    views.show_page("chat-a", "ws-1", "page-2", None).await.unwrap();
    let (fired, _stop) = presence_log(&views);
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, false, None).await.unwrap();
    assert_eq!(views.visible("ws-1"), 0);
    views.report("chat-a", "ws-1", view("page-2", 0.0), 1, true, None).await.unwrap();
    views.forget("chat-a", "ws-1").await.unwrap();
    assert_eq!(*fired.lock().unwrap(), vec![("ws-1".into(), 0), ("ws-1".into(), 1), ("ws-1".into(), 0)]);
}

/// ts: a canvas counts only while its window is shown: minimizing or hiding the window drops it, restoring brings it back
#[tokio::test]
async fn canvas_counts_only_while_window_is_shown() {
    let views = DesignCanvasViews::default();
    let (fired, _stop) = presence_log(&views);
    let minimized = Arc::new(AtomicBool::new(false));
    let visible = Arc::new(AtomicBool::new(true));
    let m_c = Arc::clone(&minimized);
    let v_c = Arc::clone(&visible);
    let shown = Arc::new(move || v_c.load(Ordering::SeqCst) && !m_c.load(Ordering::SeqCst));

    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, true, Some(shown.clone())).await.unwrap();
    assert_eq!(views.visible("ws-1"), 1);
    minimized.store(true, Ordering::SeqCst);
    views.window_changed();
    assert_eq!(views.visible("ws-1"), 0);
    minimized.store(false, Ordering::SeqCst);
    views.window_changed();
    assert_eq!(views.visible("ws-1"), 1);
    visible.store(false, Ordering::SeqCst);
    views.window_changed();
    views.window_changed();
    assert_eq!(
        *fired.lock().unwrap(),
        vec![("ws-1".into(), 1), ("ws-1".into(), 0), ("ws-1".into(), 1), ("ws-1".into(), 0)],
    );
    visible.store(true, Ordering::SeqCst);
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, false, Some(shown)).await.unwrap();
    assert_eq!(views.visible("ws-1"), 0);
}

/// ts: the presence listener can unsubscribe, and a throwing one never breaks a report
#[tokio::test]
async fn presence_listener_can_unsubscribe_and_throwing_never_breaks_report() {
    let views =
        DesignCanvasViews::new(DesignCanvasViewsOptions { on_error: Some(Arc::new(|_| {})), ..Default::default() });
    let _throwing = views.on_presence(Arc::new(|_, _| panic!("listener failed")));
    let (fired, stop) = presence_log(&views);
    views.report("chat-a", "ws-1", view("page-1", 0.0), 0, true, None).await.unwrap();
    stop();
    views.unmount("chat-a");
    assert_eq!(*fired.lock().unwrap(), vec![("ws-1".into(), 1)]);
    assert_eq!(views.mounted("ws-1"), 0);
}

struct CarryTestModule {
    views: DesignCanvasViews,
    carry: DesignCanvasCarryService,
}
impl DesignCanvasFlushableModule for CarryTestModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &self.views
    }
}

/// ts: shutdown waits for a held carry load and flushes its view change to disk
#[tokio::test]
async fn shutdown_waits_for_held_carry_load_and_flushes_view_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    let canvases_root = dir.path().join("canvases");
    let views_root = dir.path().join("views");

    let seed_store = DesignCanvasStore::for_root(&canvases_root);
    seed_store
        .update(
            "from-ws",
            |mut doc| {
                let mut f = DesignFrame::new("f1", DesignFrameKind::Note, "Note", &doc.pages[0].id);
                f.text = Some("Draft".into());
                f.w = 240.0;
                f.h = 160.0;
                f.created_by = DesignAuthor::Person;
                doc.frames.push(f);
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();

    let load_gate = Arc::new(Notify::new());
    let load_calls = Arc::new(AtomicUsize::new(0));
    let registry = Arc::new(LoadedSubsystemRegistry::new());

    let lg = Arc::clone(&load_gate);
    let lc = Arc::clone(&load_calls);
    let reg = Arc::clone(&registry);
    let reg_peek = Arc::clone(&registry);
    let cr = canvases_root.clone();
    let vr = views_root.clone();
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let lg = Arc::clone(&lg);
            let lc = Arc::clone(&lc);
            let reg = Arc::clone(&reg);
            let cr = cr.clone();
            let vr = vr.clone();
            Box::pin(async move {
                lc.fetch_add(1, Ordering::SeqCst);
                lg.notified().await;
                let store = Arc::new(DesignCanvasStore::for_root(&cr));
                let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
                    root: Some(Arc::new(move || vr.clone())),
                    write_delay_ms: Some(60_000),
                    ..Default::default()
                });
                let seq = Arc::new(AtomicUsize::new(0));
                let carry = create_design_canvas_carry(DesignCanvasCarryDeps {
                    store,
                    views: views.clone(),
                    broadcast: None,
                    new_id: Arc::new(move || format!("carried-{}", seq.fetch_add(1, Ordering::SeqCst) + 1)),
                    is_live: None,
                });
                reg.register_design_canvas(Arc::new(views.clone()));
                Ok(Arc::new(CarryTestModule { views, carry }))
            })
        }),
        peek_registered: Some(Arc::new(move || reg_peek.peek_design_canvas())),
        on_flush_error: None,
    }));

    let loader_c = Arc::clone(&loader);
    let carry_task = tokio::spawn(async move {
        loader_c
            .run(|m| async move {
                m.carry
                    .carry_async(&DesignCanvasCarryInput {
                        chat_id: "chat-1",
                        label: "Scratch",
                        from_workspace_id: "from-ws",
                        to_workspace_id: "to-ws",
                        copied: &[],
                    })
                    .await
            })
            .await
    });
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert!(loader.begin_shutdown());
    let shutdown_done = Arc::new(AtomicBool::new(false));
    let sd_c = Arc::clone(&shutdown_done);
    let loader_s = Arc::clone(&loader);
    let shutdown_task = tokio::spawn(async move {
        let flushed = loader_s.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(1_000) }).await.unwrap();
        sd_c.store(true, Ordering::SeqCst);
        flushed
    });
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    assert!(!shutdown_done.load(Ordering::SeqCst));

    load_gate.notify_one();
    assert_eq!(carry_task.await.unwrap().unwrap(), DesignCanvasCarryOutcome::Carried);
    assert!(shutdown_task.await.unwrap());
    assert_eq!(load_calls.load(Ordering::SeqCst), 1);

    let persisted = DesignCanvasViews::for_root(&views_root);
    let kept = persisted.kept("chat-1", "to-ws").await.unwrap().unwrap();
    assert_eq!(kept.page_id, "carried-1");
    assert_eq!(kept.focus_id, 1);
}

struct ViewsOnlyModule {
    views: DesignCanvasViews,
}
impl DesignCanvasFlushableModule for ViewsOnlyModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &self.views
    }
}

/// ts: a never-settling operation does not block flushing another workspace's pending views within budget
#[tokio::test]
async fn never_settling_operation_does_not_block_flushing_other_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let views_root = dir.path().join("views");
    let vr = views_root.clone();
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || vr.clone())),
        write_delay_ms: Some(60_000),
        ..Default::default()
    });
    let registry = Arc::new(LoadedSubsystemRegistry::new());
    let v_c = views.clone();
    let reg = Arc::clone(&registry);
    let reg_p = Arc::clone(&registry);
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let v_c = v_c.clone();
            let reg = Arc::clone(&reg);
            Box::pin(async move {
                reg.register_design_canvas(Arc::new(v_c.clone()));
                Ok(Arc::new(ViewsOnlyModule { views: v_c }))
            })
        }),
        peek_registered: Some(Arc::new(move || reg_p.peek_design_canvas())),
        on_flush_error: None,
    }));

    loader
        .run(|m| async move {
            m.views.report("chat-1", "ws-clean", view("p-clean", 42.0), 0, false, None).await.map_err(|e| e.to_string())
        })
        .await
        .unwrap();

    let loader_hung = Arc::clone(&loader);
    let hung_handle = tokio::spawn(async move {
        let _ = loader_hung.run(|_| async { std::future::pending::<Result<(), String>>().await }).await;
    });
    tokio::task::yield_now().await;
    assert!(loader.begin_shutdown());

    let views_late = views.clone();
    let late_dirty =
        tokio::spawn(async move { views_late.report("chat-2", "ws-late", view("p-late", 7.0), 0, false, None).await });
    tokio::task::yield_now().await;
    let outcome = tokio::time::timeout(
        Duration::from_millis(500),
        loader.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(60) }),
    )
    .await
    .unwrap()
    .unwrap();
    late_dirty.await.unwrap().unwrap();
    hung_handle.abort();
    assert!(outcome);

    let reloaded = DesignCanvasViews::for_root(&views_root);
    assert_eq!(reloaded.kept("chat-1", "ws-clean").await.unwrap().unwrap().page_id, "p-clean");
    assert_eq!(reloaded.kept("chat-2", "ws-late").await.unwrap().unwrap().page_id, "p-late");
}

/// ts: DesignCanvasViews.flush writes ready workspaces even when another workspace load hangs
#[tokio::test]
async fn views_flush_writes_ready_workspaces_when_another_load_hangs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || root.clone())),
        write_delay_ms: Some(60_000),
        read_file: Some(Arc::new(|file| {
            Box::pin(async move {
                if file.file_name().and_then(|n| n.to_str()) == Some("ws-hung.json") {
                    std::future::pending::<Result<String, ViewsReadError>>().await
                } else {
                    match tokio::fs::read_to_string(&file).await {
                        Ok(s) => Ok(s),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(ViewsReadError::NotFound),
                        Err(e) => Err(ViewsReadError::Other(e.to_string())),
                    }
                }
            })
        })),
        ..Default::default()
    });
    views.report("chat-clean", "ws-clean", view("p-ready", 15.0), 0, false, None).await.unwrap();
    let v_h = views.clone();
    let hung = tokio::spawn(async move {
        let _ = v_h.show_page("chat-hung", "ws-hung", "p-hung", None).await;
    });
    tokio::task::yield_now().await;

    tokio::time::timeout(Duration::from_millis(500), views.flush(FlushViewsOptions { drain_budget_ms: Some(40) }))
        .await
        .unwrap()
        .unwrap();
    hung.abort();

    let reloaded = DesignCanvasViews::for_root(dir.path());
    let kept = reloaded.kept("chat-clean", "ws-clean").await.unwrap().unwrap();
    assert_eq!(kept.page_id, "p-ready");
    assert_eq!(kept.viewport.x, 15.0);
}

struct SpyFlushViews {
    views: DesignCanvasViews,
    timeline: Arc<Mutex<Vec<String>>>,
}
impl DesignCanvasFlushableViews for SpyFlushViews {
    fn flush(&self, options: FlushViewsOptions) -> BoxFuture<'_, Result<(), String>> {
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            if options.drain_budget_ms != Some(0) {
                timeline.lock().unwrap().push("final-flush".to_owned());
            }
            self.views.flush(options).await
        })
    }
}
struct SpyModule {
    spy: Arc<SpyFlushViews>,
}
impl DesignCanvasFlushableModule for SpyModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &*self.spy
    }
}

/// ts: closing lazy IPC refuses new view invokes while shutdown waits for an active tracked designCanvas:view handler
#[tokio::test]
async fn closing_lazy_ipc_refuses_new_invokes_while_shutdown_waits_for_active_handler() {
    let dir = tempfile::tempdir().unwrap();
    let views_root = dir.path().join("views");
    let vr = views_root.clone();
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || vr.clone())),
        write_delay_ms: Some(60_000),
        ..Default::default()
    });
    let timeline = Arc::new(Mutex::new(Vec::new()));
    let spy = Arc::new(SpyFlushViews { views: views.clone(), timeline: Arc::clone(&timeline) });
    let registry = Arc::new(LoadedSubsystemRegistry::new());
    let spy_c = Arc::clone(&spy);
    let reg_p = Arc::clone(&registry);
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let s = Arc::clone(&spy_c);
            Box::pin(async move { Ok(Arc::new(SpyModule { spy: s })) })
        }),
        peek_registered: Some(Arc::new(move || reg_p.peek_design_canvas())),
        on_flush_error: None,
    }));

    let reached = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());

    let reg_init = Arc::clone(&registry);
    let spy_init = Arc::clone(&spy);
    let loader_init = Arc::clone(&loader);
    let views_init = views.clone();
    let reached_init = Arc::clone(&reached);
    let gate_init = Arc::clone(&gate);

    let (ipc_group, exposed) = LazyIpcGroup::new(&["designCanvas:view", "designCanvas:get"], move |handlers| {
        let reg_init = Arc::clone(&reg_init);
        let spy_init = Arc::clone(&spy_init);
        let loader_init = Arc::clone(&loader_init);
        let views_init = views_init.clone();
        let reached_init = Arc::clone(&reached_init);
        let gate_init = Arc::clone(&gate_init);
        Box::pin(async move {
            reg_init.register_design_canvas(spy_init as Arc<dyn DesignCanvasFlushableViews>);
            let h_map = Arc::clone(&handlers);
            let tracked = track_design_canvas_view_handlers(
                move |ch, handler| {
                    h_map.lock().unwrap().insert(ch, handler);
                },
                loader_init,
            );
            let v_c = views_init.clone();
            let r_c = Arc::clone(&reached_init);
            let g_c = Arc::clone(&gate_init);
            tracked(
                "designCanvas:view".to_owned(),
                Arc::new(move |args| {
                    let v_c = v_c.clone();
                    let r_c = Arc::clone(&r_c);
                    let g_c = Arc::clone(&g_c);
                    Box::pin(async move {
                        let mode = args.first().and_then(Value::as_str).unwrap_or("").to_owned();
                        let page = args.get(1).and_then(Value::as_str).unwrap_or("").to_owned();
                        if mode == "hold" {
                            r_c.notify_one();
                            g_c.notified().await;
                        }
                        v_c.report("chat-ipc", "ws-ipc", view(&page, 77.0), 0, false, None)
                            .await
                            .map_err(|e| e.to_string())?;
                        Ok(Value::Null)
                    })
                }),
            );
            tracked("designCanvas:get".to_owned(), Arc::new(|_| Box::pin(async { Ok(json!("ok")) })));
            Ok(())
        })
    });

    let invoke_view = exposed.lock().unwrap().get("designCanvas:view").unwrap().clone();
    invoke_view(vec![json!("immediate"), json!("p-initial")]).await.unwrap();
    views.flush(FlushViewsOptions::default()).await.unwrap();

    let h2 = Arc::clone(&invoke_view);
    let active = tokio::spawn(async move { h2(vec![json!("hold"), json!("p-active")]).await });
    reached.notified().await;

    ipc_group.close();
    let rejected = invoke_view(vec![json!("immediate"), json!("p-rejected")]).await.unwrap_err();
    assert!(rejected.contains("closed for shutdown"));

    assert!(loader.begin_shutdown());
    let loader_s = Arc::clone(&loader);
    let shutdown = tokio::spawn(async move {
        loader_s.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(1_000) }).await.unwrap()
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert!(timeline.lock().unwrap().is_empty());

    timeline.lock().unwrap().push("released".to_owned());
    gate.notify_one();
    active.await.unwrap().unwrap();
    assert!(shutdown.await.unwrap());
    assert_eq!(*timeline.lock().unwrap(), vec!["released", "final-flush"]);

    let reloaded = DesignCanvasViews::for_root(&views_root);
    let kept = reloaded.kept("chat-ipc", "ws-ipc").await.unwrap().unwrap();
    assert_eq!(kept.page_id, "p-active");
    assert_eq!(kept.viewport.x, 77.0);
    assert!(kept.viewports.contains_key("p-initial"));
    assert!(kept.viewports.contains_key("p-active"));
}

struct CleanupTestModule {
    views: DesignCanvasViews,
    chat_cleanup: DesignChatCleanupService,
    ws_cleanup: DesignWorkspaceCleanupService,
}
impl DesignCanvasFlushableModule for CleanupTestModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &self.views
    }
}

/// ts: shutdown waits for held forgetChat and removeWorkspace loads before flushing views
#[tokio::test]
async fn shutdown_waits_for_held_forget_chat_and_remove_workspace_loads() {
    let dir = tempfile::tempdir().unwrap();
    let canvases_root = dir.path().join("canvases");
    let views_root = dir.path().join("views");

    let seed = DesignCanvasViews::for_root(&views_root);
    seed.report("chat-a", "ws-1", view("p1", 10.0), 0, false, None).await.unwrap();
    seed.report("chat-b", "ws-1", view("p2", 20.0), 0, false, None).await.unwrap();
    seed.report("chat-c", "ws-2", view("p1", 30.0), 0, false, None).await.unwrap();
    seed.flush(FlushViewsOptions::default()).await.unwrap();

    let load_gate = Arc::new(Notify::new());
    let lg = Arc::clone(&load_gate);
    let cr = canvases_root.clone();
    let vr = views_root.clone();
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let lg = Arc::clone(&lg);
            let cr = cr.clone();
            let vr = vr.clone();
            Box::pin(async move {
                lg.notified().await;
                let store = Arc::new(DesignCanvasStore::for_root(&cr));
                let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
                    root: Some(Arc::new(move || vr.clone())),
                    write_delay_ms: Some(60_000),
                    ..Default::default()
                });
                let chat_cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
                    store: Arc::clone(&store)
                        as Arc<dyn aiden_design_canvas::canvas_store::cleanup::CleanupStoreBackend>,
                    views: Arc::new(views.clone()),
                    broadcast: None,
                    styles_watch: None,
                });
                let ws_cleanup = create_design_workspace_cleanup(DesignWorkspaceCleanupDeps {
                    store,
                    views: Arc::new(views.clone()),
                    apps: None,
                });
                Ok(Arc::new(CleanupTestModule { views, chat_cleanup, ws_cleanup }))
            })
        }),
        peek_registered: None,
        on_flush_error: None,
    }));

    let l1 = Arc::clone(&loader);
    let forget = tokio::spawn(async move {
        l1.run(|m| async move { m.chat_cleanup.forget_chat_async("chat-a", "ws-1", DesignChatCleanupScope::All).await })
            .await
    });
    let l2 = Arc::clone(&loader);
    let remove =
        tokio::spawn(async move { l2.run(|m| async move { m.ws_cleanup.remove_workspace("ws-2", None).await }).await });
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert!(loader.begin_shutdown());
    let shutdown_done = Arc::new(AtomicBool::new(false));
    let sd = Arc::clone(&shutdown_done);
    let ls = Arc::clone(&loader);
    let shutdown = tokio::spawn(async move {
        let ok = ls.flush_for_shutdown(FlushViewsOptions::default()).await.unwrap();
        sd.store(true, Ordering::SeqCst);
        ok
    });
    tokio::task::yield_now().await;
    assert!(!shutdown_done.load(Ordering::SeqCst));

    load_gate.notify_waiters();
    forget.await.unwrap().unwrap();
    remove.await.unwrap().unwrap();
    assert!(shutdown.await.unwrap());

    let ws1 = aiden_json::parse(&std::fs::read_to_string(views_root.join("ws-1.json")).unwrap()).unwrap();
    let keys: Vec<&str> = ws1.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["chat-b"]);
    assert!(!views_root.join("ws-2.json").exists());
}

/// ts: shutdown skips untouched design-canvas loader without importing it
#[tokio::test]
async fn shutdown_skips_untouched_loader_without_importing() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let loader = DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Arc::new(ViewsOnlyModule { views: DesignCanvasViews::default() })) })
        }),
        peek_registered: None,
        on_flush_error: None,
    });
    assert!(!loader.has_pending_or_loaded());
    assert!(!loader.begin_shutdown());
    assert!(!loader.flush_for_shutdown(FlushViewsOptions::default()).await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// ts: an admitted tracked operation that never reaches Design does not import the module on shutdown
#[tokio::test]
async fn tracked_op_never_reaching_design_does_not_import_on_shutdown() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Arc::new(ViewsOnlyModule { views: DesignCanvasViews::default() })) })
        }),
        peek_registered: None,
        on_flush_error: None,
    }));
    let gate = Arc::new(Notify::new());
    let g_c = Arc::clone(&gate);
    let l_c = Arc::clone(&loader);
    let op = tokio::spawn(async move {
        l_c.track(|| async move {
            g_c.notified().await;
            Ok(())
        })
        .await
    });
    tokio::task::yield_now().await;

    assert!(loader.begin_shutdown());
    let done = Arc::new(AtomicBool::new(false));
    let d_c = Arc::clone(&done);
    let l_s = Arc::clone(&loader);
    let shutdown = tokio::spawn(async move {
        let ok = l_s.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(1_000) }).await.unwrap();
        d_c.store(true, Ordering::SeqCst);
        ok
    });
    tokio::task::yield_now().await;
    assert!(!done.load(Ordering::SeqCst));

    gate.notify_one();
    op.await.unwrap().unwrap();
    assert!(!shutdown.await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// ts: DesignCanvasViews.flush waits for an in-flight showPage awaiting initial workspace load
#[tokio::test]
async fn views_flush_waits_for_inflight_show_page_awaiting_load() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || root.clone())),
        write_delay_ms: Some(60_000),
        ..Default::default()
    });
    let (r1, r2) =
        tokio::join!(views.show_page("chat-1", "ws-1", "p-target", None), views.flush(FlushViewsOptions::default()));
    r1.unwrap();
    r2.unwrap();
    let reloaded = DesignCanvasViews::for_root(dir.path());
    let kept = reloaded.kept("chat-1", "ws-1").await.unwrap().unwrap();
    assert_eq!(kept.page_id, "p-target");
    assert_eq!(kept.focus_id, 1);
}

/// ts: operations that outlive the drain budget still persist view changes via shutdown self-flush, even when rejecting
#[tokio::test]
async fn ops_outliving_drain_budget_persist_via_self_flush_even_when_rejecting() {
    let dir = tempfile::tempdir().unwrap();
    let views_root = dir.path().join("views");
    let vr = views_root.clone();
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || vr.clone())),
        write_delay_ms: Some(60_000),
        ..Default::default()
    });
    let registry = Arc::new(LoadedSubsystemRegistry::new());
    let v_c = views.clone();
    let reg = Arc::clone(&registry);
    let reg_p = Arc::clone(&registry);
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let v_c = v_c.clone();
            let reg = Arc::clone(&reg);
            Box::pin(async move {
                reg.register_design_canvas(Arc::new(v_c.clone()));
                Ok(Arc::new(ViewsOnlyModule { views: v_c }))
            })
        }),
        peek_registered: Some(Arc::new(move || reg_p.peek_design_canvas())),
        on_flush_error: None,
    }));

    loader.run(|_| async { Ok(()) }).await.unwrap();

    let ok_gate = Arc::new(Notify::new());
    let err_gate = Arc::new(Notify::new());
    let og = Arc::clone(&ok_gate);
    let v_ok = views.clone();
    let l_ok = Arc::clone(&loader);
    let late_ok = tokio::spawn(async move {
        l_ok.track(|| async move {
            og.notified().await;
            v_ok.show_page("chat-ok", "ws-ok", "p-late-ok", None).await.map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
    });

    let eg = Arc::clone(&err_gate);
    let l_err = Arc::clone(&loader);
    let late_reject = tokio::spawn(async move {
        l_err
            .run(|m| async move {
                eg.notified().await;
                m.views.show_page("chat-err", "ws-err", "p-late-err", None).await.map_err(|e| e.to_string())?;
                Err::<(), String>("post-view step failed".to_owned())
            })
            .await
    });
    tokio::task::yield_now().await;

    assert!(loader.begin_shutdown());
    assert!(loader.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(30) }).await.unwrap());

    ok_gate.notify_one();
    late_ok.await.unwrap().unwrap();
    let ok_kept = DesignCanvasViews::for_root(&views_root).kept("chat-ok", "ws-ok").await.unwrap().unwrap();
    assert_eq!(ok_kept.page_id, "p-late-ok");
    assert_eq!(ok_kept.focus_id, 1);

    err_gate.notify_one();
    assert!(late_reject.await.unwrap().unwrap_err().contains("post-view step failed"));
    let err_kept = DesignCanvasViews::for_root(&views_root).kept("chat-err", "ws-err").await.unwrap().unwrap();
    assert_eq!(err_kept.page_id, "p-late-err");
    assert_eq!(err_kept.focus_id, 1);
}

struct FailingFlushViews;
impl DesignCanvasFlushableViews for FailingFlushViews {
    fn flush(&self, _options: FlushViewsOptions) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Err("disk write failed".to_owned()) })
    }
}
struct FailingFlushModule;
impl DesignCanvasFlushableModule for FailingFlushModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &FailingFlushViews
    }
}

/// ts: shutdown self-flush logs flush errors without masking the operation's own rejection
#[tokio::test]
async fn shutdown_self_flush_logs_errors_without_masking_operation_rejection() {
    let flush_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let fe = Arc::clone(&flush_errors);
    let loader = DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(|| Box::pin(async { Ok(Arc::new(FailingFlushModule)) })),
        peek_registered: None,
        on_flush_error: Some(Arc::new(move |err| fe.lock().unwrap().push(err))),
    });
    loader.run(|_| async { Ok(()) }).await.unwrap();
    loader.begin_shutdown();
    let err = loader.run(|_| async { Err::<(), String>("original operation error".to_owned()) }).await.unwrap_err();
    assert!(err.contains("original operation error"));
    assert_eq!(flush_errors.lock().unwrap().len(), 1);
    assert!(flush_errors.lock().unwrap()[0].contains("disk write failed"));
}

/// ts: flushForShutdown writes already-dirty views before waiting on the drain budget
#[tokio::test]
async fn flush_for_shutdown_writes_already_dirty_views_before_waiting_on_drain() {
    let dir = tempfile::tempdir().unwrap();
    let views_root = dir.path().join("views");
    let wrote_before_drain = Arc::new(Notify::new());
    let wbd = Arc::clone(&wrote_before_drain);
    let vr = views_root.clone();
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || vr.clone())),
        write_delay_ms: Some(60_000),
        write_json: Some(Arc::new(move |file, value| {
            let wbd = Arc::clone(&wbd);
            Box::pin(async move {
                if let Some(p) = file.parent() {
                    tokio::fs::create_dir_all(p).await.map_err(|e| e.to_string())?;
                }
                tokio::fs::write(&file, aiden_json::to_string(&value)).await.map_err(|e| e.to_string())?;
                if file.file_name().and_then(|n| n.to_str()) == Some("ws-before.json") {
                    wbd.notify_one();
                }
                Ok(())
            })
        })),
        ..Default::default()
    });
    let registry = Arc::new(LoadedSubsystemRegistry::new());
    let v_c = views.clone();
    let reg = Arc::clone(&registry);
    let reg_p = Arc::clone(&registry);
    let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let v_c = v_c.clone();
            let reg = Arc::clone(&reg);
            Box::pin(async move {
                reg.register_design_canvas(Arc::new(v_c.clone()));
                Ok(Arc::new(ViewsOnlyModule { views: v_c }))
            })
        }),
        peek_registered: Some(Arc::new(move || reg_p.peek_design_canvas())),
        on_flush_error: None,
    }));

    loader
        .run(|m| async move {
            m.views
                .report("chat-1", "ws-before", view("p-before", 12.0), 0, false, None)
                .await
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();

    let held_gate = Arc::new(Notify::new());
    let hg = Arc::clone(&held_gate);
    let l_h = Arc::clone(&loader);
    let held_op = tokio::spawn(async move {
        l_h.track(|| async move {
            hg.notified().await;
            Ok(())
        })
        .await
    });
    tokio::task::yield_now().await;

    loader.begin_shutdown();
    let l_s = Arc::clone(&loader);
    let shutdown =
        tokio::spawn(async move { l_s.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(60_000) }).await });

    tokio::time::timeout(Duration::from_secs(5), wrote_before_drain.notified()).await.unwrap();
    held_gate.notify_one();
    let _ = held_op.await;
    let _ = shutdown.await;

    let reloaded = DesignCanvasViews::for_root(&views_root);
    let kept = reloaded.kept("chat-1", "ws-before").await.unwrap().unwrap();
    assert_eq!(kept.page_id, "p-before");
    assert_eq!(kept.viewport.x, 12.0);
}

/// ts: trackDesignCanvasViewHandlers drains every v2 view/canvas-mutating channel before shutdown flush and skips read-only channels
#[tokio::test]
async fn track_design_canvas_view_handlers_drains_mutating_and_skips_readonly() {
    let dir = tempfile::tempdir().unwrap();
    let views_root = dir.path().join("views");
    let mutating_channels = [
        "designCanvas:view",
        "designCanvas:save",
        "designCanvas:placeArtifact",
        "designCanvas:placeAppRoute",
        "designCanvas:placeComponents",
        "designCanvas:placeStyles",
        "designCanvas:addAppView",
        "designCanvas:appPageVariant",
        "designCanvas:appPageTrash",
        "designCanvas:appAdopt",
        "designApp:scaffold",
    ];
    let read_only_channels =
        ["designCanvas:get", "designCanvas:appRoutes", "designCanvas:appAdoptPlan", "designApp:status:get"];

    for channel in mutating_channels {
        let timeline = Arc::new(Mutex::new(Vec::new()));
        let views = DesignCanvasViews::for_root(&views_root);
        let spy = Arc::new(SpyFlushViews { views: views.clone(), timeline: Arc::clone(&timeline) });
        let spy_l = Arc::clone(&spy);
        let spy_p = Arc::clone(&spy);
        let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
            load_module: Arc::new(move || {
                let s = Arc::clone(&spy_l);
                Box::pin(async move { Ok(Arc::new(SpyModule { spy: s })) })
            }),
            peek_registered: Some(Arc::new(move || Some(Arc::clone(&spy_p) as Arc<dyn DesignCanvasFlushableViews>))),
            on_flush_error: None,
        }));
        let registered: Arc<Mutex<std::collections::HashMap<String, TrackedIpcHandler>>> =
            Arc::new(Mutex::new(std::collections::HashMap::new()));
        let reg_c = Arc::clone(&registered);
        let tracked = track_design_canvas_view_handlers(
            move |name, listener| {
                reg_c.lock().unwrap().insert(name, listener);
            },
            Arc::clone(&loader),
        );

        let reached = Arc::new(Notify::new());
        let gate = Arc::new(Notify::new());
        let safe_id = channel.replace(':', "-");
        let r_c = Arc::clone(&reached);
        let g_c = Arc::clone(&gate);
        let v_c = views.clone();
        tracked(
            channel.to_owned(),
            Arc::new(move |_| {
                let r_c = Arc::clone(&r_c);
                let g_c = Arc::clone(&g_c);
                let v_c = v_c.clone();
                let safe_id = safe_id.clone();
                Box::pin(async move {
                    r_c.notify_one();
                    g_c.notified().await;
                    v_c.show_page(
                        &format!("chat-{safe_id}"),
                        &format!("ws-{safe_id}"),
                        &format!("page-{safe_id}"),
                        None,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    Ok(Value::Null)
                })
            }),
        );

        let h = registered.lock().unwrap().get(channel).unwrap().clone();
        let in_flight = tokio::spawn(async move { h(vec![]).await });
        reached.notified().await;

        assert!(loader.begin_shutdown(), "{channel} must be tracked");
        let l_s = Arc::clone(&loader);
        let shutdown = tokio::spawn(async move {
            l_s.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(1_000) }).await.unwrap()
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(timeline.lock().unwrap().is_empty(), "final flush must wait for {channel}");

        timeline.lock().unwrap().push("released".to_owned());
        gate.notify_one();
        in_flight.await.unwrap().unwrap();
        assert!(shutdown.await.unwrap());
        assert_eq!(*timeline.lock().unwrap(), vec!["released", "final-flush"], "{channel}");
    }

    // Read-only channels must not block shutdown drain.
    let read_timeline = Arc::new(Mutex::new(Vec::new()));
    let read_views = DesignCanvasViews::for_root(&views_root);
    let read_spy = Arc::new(SpyFlushViews { views: read_views, timeline: Arc::clone(&read_timeline) });
    let rs1 = Arc::clone(&read_spy);
    let rs2 = Arc::clone(&read_spy);
    let read_loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
        load_module: Arc::new(move || {
            let s = Arc::clone(&rs1);
            Box::pin(async move { Ok(Arc::new(SpyModule { spy: s })) })
        }),
        peek_registered: Some(Arc::new(move || Some(Arc::clone(&rs2) as Arc<dyn DesignCanvasFlushableViews>))),
        on_flush_error: None,
    }));
    let read_reg: Arc<Mutex<std::collections::HashMap<String, TrackedIpcHandler>>> =
        Arc::new(Mutex::new(std::collections::HashMap::new()));
    let rr_c = Arc::clone(&read_reg);
    let read_tracked = track_design_canvas_view_handlers(
        move |name, listener| {
            rr_c.lock().unwrap().insert(name, listener);
        },
        Arc::clone(&read_loader),
    );
    let mut pending_tasks = Vec::new();
    for ch in read_only_channels {
        read_tracked(
            ch.to_owned(),
            Arc::new(|_| Box::pin(async { std::future::pending::<Result<Value, String>>().await })),
        );
        let h = read_reg.lock().unwrap().get(ch).unwrap().clone();
        pending_tasks.push(tokio::spawn(async move {
            let _ = h(vec![]).await;
        }));
    }
    tokio::task::yield_now().await;
    assert!(read_loader.flush_for_shutdown(FlushViewsOptions { drain_budget_ms: Some(1_000) }).await.unwrap());
    assert_eq!(*read_timeline.lock().unwrap(), vec!["final-flush"]);
    for t in pending_tasks {
        t.abort();
    }
}

/// ts: designTurnPages with preferKeptView places scaffolded content on the chat's current page when view switches during consent
#[tokio::test]
async fn design_turn_pages_prefer_kept_view_follows_page_switch_during_consent() {
    let dir = tempfile::tempdir().unwrap();
    let views = DesignCanvasViews::for_root(dir.path().join("views"));
    let mut doc = doc_with(&["p1", "p2"]);
    doc.chat_pages.insert("chat-1".into(), "p1".into());

    views.report("chat-1", "ws-1", view("p1", 0.0), 0, false, None).await.unwrap();
    let pages = design_turn_pages(DesignTurnPagesOptions {
        views: Some(views.clone()),
        chat_id: "chat-1".into(),
        message: Some(DesignViewState { selection: vec![], view_size: None, page_id: Some("p1".into()) }),
        prefer_kept_view: true,
    });
    views.report("chat-1", "ws-1", view("p2", 40.0), 0, false, None).await.unwrap();
    let resolved = pages.view(&doc, "ws-1").await.unwrap();
    assert_eq!(resolved.page_id, "p2");
    assert_eq!(resolved.viewport.x, 40.0);
    // Keep unused import check satisfied cleanly.
    let _ = HashSet::<String>::new();
}

#[tokio::test]
async fn views_persists_chats_in_deterministic_insertion_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("views");
    let views = DesignCanvasViews::for_root(&root);
    for chat in ["chat-z", "chat-a", "chat-m", "chat-b"] {
        views.report(chat, "ws-order", view("page-1", 10.0), 0, false, None).await.unwrap();
    }
    views.flush(FlushViewsOptions::default()).await.unwrap();
    let raw = std::fs::read_to_string(root.join("ws-order.json")).unwrap();
    let parsed = aiden_json::parse(&raw).unwrap();
    let keys: Vec<&str> = parsed.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["chat-z", "chat-a", "chat-m", "chat-b"]);
}

#[test]
fn sync_trait_bridge_with_long_lived_runtime_preserves_debounced_views_timer() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let handle = rt.handle().clone();

    let dir = tempfile::tempdir().unwrap();
    let store_root = dir.path().join("canvases");
    let views_root = dir.path().join("views");

    let store = Arc::new(DesignCanvasStore::for_root(&store_root).with_runtime(handle.clone()));
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new({
            let r = views_root.clone();
            move || r.clone()
        })),
        write_delay_ms: Some(30),
        runtime: Some(handle.clone()),
        ..Default::default()
    });

    // Seed a source workspace canvas with one frame so carry() calls views.show_page(...).
    rt.block_on(async {
        store
            .update(
                "ws-from",
                |mut doc| {
                    let mut frame = DesignFrame::new("f1", DesignFrameKind::File, "Hero", "page-1");
                    frame.path = Some("design/hero.html".into());
                    frame.w = 400.0;
                    frame.h = 300.0;
                    frame.created_by = DesignAuthor::Person;
                    doc.frames.push(frame);
                    doc
                },
                UpdateOptions::default(),
            )
            .await
            .unwrap();
    });

    let seq = Arc::new(AtomicUsize::new(1));
    let carry_svc = create_design_canvas_carry(DesignCanvasCarryDeps {
        store: Arc::clone(&store),
        views: views.clone(),
        broadcast: None,
        new_id: Arc::new(move || format!("id-{}", seq.fetch_add(1, Ordering::AcqRel))),
        is_live: None,
    })
    .with_runtime(handle);

    // Call the synchronous trait from outside Tokio: debounced timer must survive on `rt` and flush to disk!
    let outcome = carry_svc
        .carry(&DesignCanvasCarryInput {
            from_workspace_id: "ws-from",
            to_workspace_id: "ws-to",
            chat_id: "chat-1",
            label: "Carried",
            copied: &[("design/hero.html".to_owned(), "design/hero.html".to_owned())],
        })
        .unwrap();
    assert_eq!(outcome, DesignCanvasCarryOutcome::Carried);

    let views_file = views_root.join("ws-to.json");
    rt.block_on(async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !views_file.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    });
    assert!(views_file.exists(), "debounced views timer died instead of persisting ws-to.json");
}
