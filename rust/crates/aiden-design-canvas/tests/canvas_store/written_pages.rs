//! port-of: main/services/design-canvas/written-pages.test.ts

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::application::design::DesignPagesOnEntry;
use aiden_design_canvas::canvas_store::canvas_config::{CanvasConfig, CanvasConfigApp};
use aiden_design_canvas::canvas_store::carry::NewIdFn;
use aiden_design_canvas::canvas_store::entry::{
    DesignEntryDeps, DesignEntryLiveDeps, DesignEntryService, DesignFocusRequest, EnteringChat, EntryTitleFollower,
    create_design_entry,
};
use aiden_design_canvas::canvas_store::liveness::DesignLiveChats;
use aiden_design_canvas::canvas_store::store::{
    BoxFuture, ChatCanvasesStoreBackend, ChatUpdateOptions, DesignCanvasSaveResult, DesignCanvasStore,
    DesignCanvasStoreError, DesignCanvasStoreOptions, DesignCanvasUpdated, DesignChatCanvases,
    DesignChatCanvasesOptions, SaveOptions, UpdateOptions,
};
use aiden_design_canvas::canvas_store::title_follow::{DesignTitleFollowDeps, create_design_title_follow};
use aiden_design_canvas::canvas_store::views::{
    DesignCanvasViews, DesignCanvasViewsOptions, DesignTurnPages, DesignTurnPagesOptions, design_turn_pages,
};
use aiden_design_canvas::canvas_store::written_pages::{
    EARLIER_PAGES_LIMIT, PendingEntries, PlaceWrittenEntryOptions, PlaceWrittenPagesInput, RECENT_WRITTEN_PAGES_LIMIT,
    RecentWrittenPages, RouteWrittenFileSinks, WrittenAppRoute, WrittenComponentCard, WrittenRouteData,
    WrittenRouteOwner, create_written_route_turn, is_design_html_path, pages_written_in_chat, place_written_app_routes,
    place_written_component_cards, place_written_pages_on_canvas, route_written_file, written_app_route,
    written_page_path, written_route_data,
};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::chat_pages::{landed_page_id, with_lazy_claim};
use aiden_design_core::component_frame::component_card_key;
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::design_app::{
    DesignAppCandidate, DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
    FrameworkId,
};
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPage, DesignViewport,
    app_route_key, empty_design_canvas, frame_showing_design_page,
};
use aiden_design_core::view::DesignChatView;
use aiden_json::{Object, Value, json};
use indexmap::IndexMap;
use tempfile::TempDir;
use tokio::sync::Notify;

fn ids() -> NewIdFn {
    let next = Arc::new(AtomicUsize::new(0));
    Arc::new(move || format!("frame-{}", next.fetch_add(1, Ordering::AcqRel) + 1))
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn on_page(page_id: &str) -> DesignChatView {
    DesignChatView { page_id: page_id.to_owned(), viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 }, size: None }
}

struct CanvasesAt {
    workspace_store: Arc<DesignCanvasStore>,
    store: Arc<DesignChatCanvases>,
    views: DesignCanvasViews,
}

impl CanvasesAt {
    fn pages(&self, chat_id: &str, message: Option<DesignViewState>) -> DesignTurnPages {
        design_turn_pages(DesignTurnPagesOptions {
            views: Some(self.views.clone()),
            chat_id: chat_id.to_owned(),
            message,
            prefer_kept_view: false,
        })
    }
}

fn default_workspace_of(chat_id: &str) -> Option<String> {
    if chat_id == "deleted-chat" {
        None
    } else if chat_id == "chat-1" || chat_id == "chat-2" {
        Some("ws-1".to_owned())
    } else {
        Some(chat_id.to_owned())
    }
}

fn canvases_at(root: PathBuf) -> CanvasesAt {
    let workspace_store = Arc::new(DesignCanvasStore::new(DesignCanvasStoreOptions::for_root(root)));
    let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|chat_id| Box::pin(async move { default_workspace_of(&chat_id) })),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions::default());
    CanvasesAt { workspace_store, store, views }
}

fn produced(relative_path: &str, operation: &str) -> Value {
    json!({
        "kind": "file_line_changes",
        "version": 1,
        "additions": 3,
        "deletions": 0,
        "producedFile": { "relativePath": relative_path, "operation": operation, "bytes": 120 }
    })
}

async fn workspace_with(names: &[&str]) -> (TempDir, PathBuf, CanvasesAt, PathBuf) {
    let dir = TempDir::new().unwrap();
    let workspace_root = dir.path().join("workspace");
    tokio::fs::create_dir_all(workspace_root.join("design")).await.unwrap();
    for name in names {
        tokio::fs::write(workspace_root.join("design").join(name), format!("<!doctype html><title>{name}</title>"))
            .await
            .unwrap();
    }
    let canvases_dir = dir.path().join("canvases");
    let canvases = canvases_at(canvases_dir.clone());
    (dir, workspace_root, canvases, canvases_dir)
}

fn file_frame(id: &str, relative_path: &str, page_id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, relative_path, page_id);
    f.path = Some(relative_path.to_owned());
    f.x = 0.0;
    f.y = 0.0;
    f.w = 640.0;
    f.h = 436.0;
    f.design_width = Some(1280);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn live_frame(id: &str, route: &str, app_root: &str, page_id: &str, locked: Option<bool>) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, route, page_id);
    f.app_root = Some(app_root.to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.x = 100.0;
    f.y = 200.0;
    f.w = 640.0;
    f.h = 436.0;
    f.created_by = DesignAuthor::Aiden;
    f.locked = locked;
    f
}

fn with_note_frame(mut doc: DesignCanvas) -> DesignCanvas {
    let mut f = DesignFrame::new("note", DesignFrameKind::Note, "Note", "page-1");
    f.text = Some("hi".to_owned());
    f.w = 200.0;
    f.h = 120.0;
    f.created_by = DesignAuthor::Person;
    doc.frames.push(f);
    doc
}

fn entry_for(canvases: &CanvasesAt, chat_id: &str, page_name: &str, gone: &[&str]) -> PlaceWrittenEntryOptions {
    let views = canvases.views.clone();
    let cid = chat_id.to_owned();
    let gone_set: HashSet<String> = gone.iter().map(|s| (*s).to_owned()).collect();
    PlaceWrittenEntryOptions {
        page_name: page_name.to_owned(),
        other_views: Arc::new(move |ws_id| {
            let v = views.clone();
            let c = cid.clone();
            Box::pin(async move { v.page_ids_of(&ws_id, &c).await })
        }),
        is_live: Arc::new(move |chat_ids, _ws_id| {
            let g = gone_set.clone();
            Box::pin(async move { Ok(chat_ids.into_iter().filter(|id| !g.contains(id)).collect()) })
        }),
    }
}

fn noop_broadcast() -> Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync> {
    Arc::new(|_| {})
}

struct NoopTitleFollower;

impl EntryTitleFollower for NoopTitleFollower {
    fn follow<'a>(&'a self, _chat_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

/// Wrapper backend that hooks before/after `update` or inside `mutate` (matching TS test store wrappers).
struct InterceptingBackend {
    inner: Arc<DesignCanvasStore>,
    on_before_mutate: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    on_before_update: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    on_after_update: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    calls: Arc<AtomicUsize>,
}

impl ChatCanvasesStoreBackend for InterceptingBackend {
    fn get<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        Box::pin(self.inner.get(workspace_id))
    }

    fn save<'a>(
        &'a self,
        workspace_id: &'a str,
        doc: &'a DesignCanvas,
        base_revision: u64,
        options: SaveOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvasSaveResult, DesignCanvasStoreError>> {
        Box::pin(self.inner.save(workspace_id, doc, base_revision, options))
    }

    fn update<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        let call = self.calls.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(ref f) = self.on_before_update {
            f(call);
        }
        let before_mut = self.on_before_mutate.clone();
        let wrapped_mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a> =
            Box::new(move |doc| {
                if let Some(ref f) = before_mut {
                    f(call);
                }
                mutate(doc)
            });
        let after_upd = self.on_after_update.clone();
        Box::pin(async move {
            let saved = self.inner.update_try(workspace_id, wrapped_mutate, options).await?;
            if let Some(ref f) = after_upd {
                f(call);
            }
            Ok(saved)
        })
    }

    fn update_if_v3<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, DesignCanvasStoreError>> {
        Box::pin(self.inner.update_if_v3_try(workspace_id, mutate, options))
    }
}

fn next_app(app_root: &str, framework: FrameworkId) -> DesignAppCandidate {
    let label = match framework {
        FrameworkId::Next => "next",
        FrameworkId::Vite => "vite",
        _ => "other",
    };
    DesignAppCandidate {
        app_root: app_root.to_owned(),
        framework: Some(framework),
        framework_label: label.to_owned(),
        script: None,
        name: None,
        mock: None,
    }
}

fn route_data(
    candidates: Vec<DesignAppCandidate>,
    params: HashMap<&str, IndexMap<String, Vec<String>>>,
) -> WrittenRouteData {
    let snap = DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: Vec::new(),
        candidates,
        chosen: Vec::new(),
    };
    let cfg = CanvasConfig {
        version: 1,
        apps: params
            .into_iter()
            .map(|(root, values)| CanvasConfigApp {
                root: root.to_owned(),
                script: None,
                design_md: None,
                url: None,
                url_refused: None,
                routes: None,
                params: Some(values),
            })
            .collect(),
    };
    written_route_data(Some(&snap), Some(&cfg))
}

fn app_frames_of(doc: &DesignCanvas) -> Vec<(Option<String>, Option<String>, String)> {
    doc.frames
        .iter()
        .filter(|f| f.kind == DesignFrameKind::App)
        .map(|f| (f.app_root.clone(), f.route.clone(), f.page_id.clone()))
        .collect()
}

async fn write_routes(
    canvases: &CanvasesAt,
    files: &[&str],
    data: Option<WrittenRouteData>,
    chat_id: Option<&str>,
    new_id: Option<NewIdFn>,
    loads: Option<Arc<AtomicUsize>>,
) -> Vec<Vec<i64>> {
    let data_arc = Arc::new(data.unwrap_or_else(|| route_data(vec![next_app(".", FrameworkId::Next)], HashMap::new())));
    let turn = create_written_route_turn(
        Arc::new(move || {
            if let Some(ref counter) = loads {
                counter.fetch_add(1, Ordering::AcqRel);
            }
            let d = (*data_arc).clone();
            Box::pin(async move { d })
        }),
        None,
    );
    let cid = chat_id.unwrap_or("chat-1");
    let id_gen = new_id.unwrap_or_else(ids);
    let mut added = Vec::new();
    for file in files {
        let Some(route) = turn.route_for(file).await else {
            continue;
        };
        if turn.room() == 0 {
            continue;
        }
        let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
            chat_id: cid.to_owned(),
            store: Arc::clone(&canvases.store),
            pages: canvases.pages(cid, None),
            broadcast: noop_broadcast(),
            new_id: Arc::clone(&id_gen),
            entry: None,
            should_save: None,
            pending_entry: None,
            is_live: None,
            routes: vec![route],
            fallback_route: None,
            workspace_id: None,
        })
        .await
        .unwrap();
        turn.placed(placed.added.len());
        added.push(placed.added);
    }
    added
}

fn tool_step(relative_path: &str) -> Value {
    json!({
        "kind": "tool",
        "toolName": "write_file",
        "status": "completed",
        "producedFile": { "relativePath": relative_path, "operation": "written", "bytes": 1 }
    })
}

fn wrote(files: &[&str]) -> Vec<Value> {
    let steps: Vec<Value> = files.iter().map(|f| tool_step(f)).collect();
    vec![json!({ "timeline": { "steps": steps } })]
}

struct LiveEntryOpts {
    target: DesignAppsTarget,
    candidates: Vec<DesignAppCandidate>,
    recent: Option<RecentWrittenPages>,
    live: bool,
    new_id: Option<NewIdFn>,
    on_snapshot: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for LiveEntryOpts {
    fn default() -> Self {
        Self {
            target: DesignAppsTarget::Single,
            candidates: vec![next_app(".", FrameworkId::Next)],
            recent: None,
            live: true,
            new_id: None,
            on_snapshot: None,
        }
    }
}

struct LiveEntryHarness {
    service: DesignEntryService,
    reported: Arc<Mutex<Vec<i64>>>,
    focused: Arc<Mutex<Vec<DesignFocusRequest>>>,
}

fn live_entry(canvases: &CanvasesAt, opts: LiveEntryOpts) -> LiveEntryHarness {
    let reported: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(Vec::new()));
    let focused: Arc<Mutex<Vec<DesignFocusRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let focused_cb = Arc::clone(&focused);
    let reported_cb = Arc::clone(&reported);
    let candidates = opts.candidates;
    let target = opts.target;
    let on_snapshot = opts.on_snapshot;
    let live = opts.live.then(|| DesignEntryLiveDeps {
        snapshot: Arc::new(move |ws_id| {
            let cands = candidates.clone();
            let cb = on_snapshot.clone();
            Box::pin(async move {
                if let Some(f) = cb {
                    f();
                }
                Ok(DesignAppsSnapshot {
                    workspace_id: ws_id,
                    target,
                    apps: Vec::new(),
                    candidates: cands,
                    chosen: Vec::new(),
                })
            })
        }),
        read_config: Arc::new(|_| Box::pin(async { None })),
        on_app_frame_added: Arc::new(move |w| reported_cb.lock().unwrap().push(w)),
    });
    let service = create_design_entry(DesignEntryDeps {
        store: Arc::clone(&canvases.store),
        views: canvases.views.clone(),
        recent: opts.recent.unwrap_or_default(),
        pending: PendingEntries::new(),
        title_follow: Arc::new(NoopTitleFollower),
        is_live: Arc::new(|chat_ids, _| Box::pin(async move { Ok(chat_ids.into_iter().collect()) })),
        design_mode_on: Arc::new(|_| Box::pin(async { true })),
        broadcast: noop_broadcast(),
        focus: Arc::new(move |req| focused_cb.lock().unwrap().push(req)),
        new_id: opts.new_id.unwrap_or_else(ids),
        live,
    });
    LiveEntryHarness { service, reported, focused }
}

fn placed_route<'a>(doc: &'a DesignCanvas, route: &str) -> &'a DesignFrame {
    doc.frames.iter().find(|f| f.kind == DesignFrameKind::App && f.route.as_deref() == Some(route)).unwrap()
}

fn wrote_file(relative_path: &str, operation: &str) -> Value {
    json!({ "producedFile": { "relativePath": relative_path, "operation": operation, "bytes": 1 } })
}

/// ts: only a first-party write or edit of a visible HTML page under design/ counts as a written page for inspection
#[test]
fn only_first_party_design_html_counts_as_written_page() {
    assert!(is_design_html_path("design/home.html"));
    assert!(!is_design_html_path("app/pricing/page.tsx"));
    assert_eq!(
        written_page_path("write_file", Some(&produced("design/home.html", "written"))).as_deref(),
        Some("design/home.html")
    );
    assert_eq!(
        written_page_path("edit_file", Some(&produced("design/Pricing.HTM", "edited"))).as_deref(),
        Some("design/Pricing.HTM")
    );
    assert_eq!(
        written_page_path("write_file", Some(&produced("design/parsely.css", "written"))),
        None,
        "a stylesheet is not a page"
    );
    assert_eq!(
        written_page_path("write_file", Some(&produced(".agent/preview.html", "written"))),
        None,
        "hidden folders stay off"
    );
    assert_eq!(written_page_path("write_file", Some(&produced("node_modules/pkg/index.html", "written"))), None);
    assert_eq!(written_page_path("write_file", Some(&produced("design/node_modules/pkg/index.html", "written"))), None);
    assert_eq!(
        written_page_path("write_file", Some(&produced("index.html", "written"))),
        None,
        "a page outside design/ is not a design page"
    );
    assert_eq!(
        written_page_path("write_file", Some(&produced("site/design/home.html", "written"))),
        None,
        "design/ means the workspace's own design folder"
    );
    assert_eq!(
        written_page_path("write_file", Some(&produced("design/flows/checkout.html", "written"))).as_deref(),
        Some("design/flows/checkout.html")
    );
    assert_eq!(
        written_page_path("run_command", Some(&produced("design/home.html", "written"))),
        None,
        "only file tools report what they wrote"
    );
    assert_eq!(
        written_page_path("edit_file", Some(&produced("design/home.html", "written"))),
        None,
        "the operation must match the tool"
    );
    assert_eq!(written_page_path("write_file", Some(&json!({ "kind": "file_line_changes" }))), None);
}

/// ts: routes a running reply wrote join the saved ones for design mode's entry, newest last and bounded
#[test]
fn recent_written_pages_merge_deduplicate_and_bound() {
    let recent = RecentWrittenPages::new();
    recent.note("chat-1", "app/a/page.tsx");
    recent.note("chat-1", "app/b/page.tsx");
    recent.note("chat-1", "app/a/page.tsx");
    recent.note("chat-2", "app/other/page.tsx");
    assert_eq!(
        recent.merged("chat-1", &["app/old/page.tsx".to_owned(), "app/b/page.tsx".to_owned()]),
        vec!["app/old/page.tsx", "app/b/page.tsx", "app/a/page.tsx"],
        "a file saved and written again counts once, at its newest place"
    );
    for idx in 0..(RECENT_WRITTEN_PAGES_LIMIT + 5) {
        recent.note("chat-1", &format!("app/p{idx}/page.tsx"));
    }
    let merged = recent.merged("chat-1", &["app/old/page.tsx".to_owned()]);
    assert_eq!(merged.len(), RECENT_WRITTEN_PAGES_LIMIT + 1, "merged keeps saved + bounded recent files");
    assert_eq!(merged[0], "app/old/page.tsx");
    assert_eq!(merged[merged.len() - 1], format!("app/p{}/page.tsx", RECENT_WRITTEN_PAGES_LIMIT + 4));
    recent.forget("chat-1");
    assert_eq!(recent.merged("chat-1", &["app/old/page.tsx".to_owned()]), vec!["app/old/page.tsx"]);
    assert_eq!(recent.merged("chat-2", &[]), vec!["app/other/page.tsx"]);
}

/// ts: shouldSave prevents recreating a deleted chat's canvas, and entry saves once with routes in order
#[tokio::test]
async fn should_save_prevents_recreating_deleted_canvas_and_entry_saves_once() {
    let (_dir, _root, canvases, canvases_dir) = workspace_with(&[]).await;
    let routes: Vec<WrittenAppRoute> =
        (0..EARLIER_PAGES_LIMIT).map(|i| WrittenAppRoute::new(".", format!("/page-{i:02}"))).collect();
    let broadcasts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let b1 = Arc::clone(&broadcasts);

    let gone = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "deleted-chat".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("deleted-chat", None),
        broadcast: Arc::new(move |u| b1.lock().unwrap().push(format!("{}:{}", u.chat_id, u.revision))),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-1", "Landing", &[])),
        should_save: Some(Arc::new(|| Box::pin(async { true }))),
        pending_entry: None,
        is_live: None,
        routes: routes.clone(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert!(gone.frame_ids.is_empty());

    let can_save = Arc::new(AtomicBool::new(false));
    let cs1 = Arc::clone(&can_save);
    let b2 = Arc::clone(&broadcasts);
    let aborted = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-1", None),
        broadcast: Arc::new(move |u| b2.lock().unwrap().push(format!("{}:{}", u.chat_id, u.revision))),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-1", "Landing", &[])),
        should_save: Some(Arc::new(move || {
            let flag = cs1.load(Ordering::Acquire);
            Box::pin(async move { flag })
        })),
        pending_entry: None,
        is_live: None,
        routes: routes.clone(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert!(aborted.frame_ids.is_empty());
    assert!(broadcasts.lock().unwrap().is_empty());
    assert!(tokio::fs::metadata(canvases_dir.join("ws-1.json")).await.is_err());

    can_save.store(true, Ordering::Release);
    let cs2 = Arc::clone(&can_save);
    let b3 = Arc::clone(&broadcasts);
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-1", None),
        broadcast: Arc::new(move |u| b3.lock().unwrap().push(format!("{}:{}", u.chat_id, u.revision))),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-1", "Landing", &[])),
        should_save: Some(Arc::new(move || {
            let flag = cs2.load(Ordering::Acquire);
            Box::pin(async move { flag })
        })),
        pending_entry: None,
        is_live: None,
        routes: routes.clone(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert_eq!(placed.frame_ids.len(), EARLIER_PAGES_LIMIT);
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let got_routes: Vec<String> = doc.frames.iter().filter_map(|f| f.route.clone()).collect();
    let expected: Vec<String> = routes.iter().map(|r| r.route.clone()).collect();
    assert_eq!(got_routes, expected);
    assert_eq!(*broadcasts.lock().unwrap(), vec!["chat-1:1"]);
}

/// ts: leaving design mode while the route's save waits keeps the frame off the stored canvas
#[tokio::test]
async fn leaving_design_mode_while_save_waits_keeps_frame_off() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    let design_mode = Arc::new(AtomicBool::new(true));
    let dm_mut = Arc::clone(&design_mode);
    let backend = Arc::new(InterceptingBackend {
        inner: Arc::clone(&canvases.workspace_store),
        on_before_mutate: Some(Arc::new(move |_| dm_mut.store(false, Ordering::Release))),
        on_before_update: None,
        on_after_update: None,
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let wrapped = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: backend,
        workspace_id_of: Arc::new(|cid| Box::pin(async move { default_workspace_of(&cid) })),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let broadcasts: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let b = Arc::clone(&broadcasts);
    let dm_check = Arc::clone(&design_mode);
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: wrapped,
        pages: canvases.pages("chat-1", None),
        broadcast: Arc::new(move |u| b.lock().unwrap().push(u.revision)),
        new_id: ids(),
        entry: None,
        should_save: Some(Arc::new(move || {
            let flag = dm_check.load(Ordering::Acquire);
            Box::pin(async move { flag })
        })),
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert!(placed.frame_ids.is_empty());
    assert!(broadcasts.lock().unwrap().is_empty());
    assert!(canvases.workspace_store.get("ws-1").await.unwrap().frames.is_empty());
}

/// ts: leaving design mode while the route's file is being written takes the frame back off, unless the mode is on again
#[tokio::test]
async fn leaving_design_mode_while_file_written_retracts_unless_reentered() {
    let dir = TempDir::new().unwrap();
    let run = |chat_id: &'static str, back_on: bool| {
        let base = dir.path().join("canvases");
        async move {
            let canvases = canvases_at(base);
            let design_mode = Arc::new(AtomicBool::new(true));
            let dm_before = Arc::clone(&design_mode);
            let dm_after = Arc::clone(&design_mode);
            let backend = Arc::new(InterceptingBackend {
                inner: Arc::clone(&canvases.workspace_store),
                on_before_mutate: None,
                on_before_update: Some(Arc::new(move |call| {
                    if call == 2 && back_on {
                        dm_before.store(true, Ordering::Release);
                    }
                })),
                on_after_update: Some(Arc::new(move |call| {
                    if call == 1 {
                        dm_after.store(false, Ordering::Release);
                    }
                })),
                calls: Arc::new(AtomicUsize::new(0)),
            });
            let wrapped = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
                store: backend,
                workspace_id_of: Arc::new(|cid| Box::pin(async move { default_workspace_of(&cid) })),
                workspace_exists: None,
                chat_is_live: None,
            }));
            let broadcasts: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
            let b = Arc::clone(&broadcasts);
            let dm_check = Arc::clone(&design_mode);
            let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
                chat_id: chat_id.to_owned(),
                store: wrapped,
                pages: canvases.pages(chat_id, None),
                broadcast: Arc::new(move |u| b.lock().unwrap().push(u.revision)),
                new_id: ids(),
                entry: None,
                should_save: Some(Arc::new(move || {
                    let flag = dm_check.load(Ordering::Acquire);
                    Box::pin(async move { flag })
                })),
                pending_entry: None,
                is_live: None,
                routes: vec![WrittenAppRoute::new(".", "/pricing")],
                fallback_route: None,
                workspace_id: None,
            })
            .await
            .unwrap();
            let frames: Vec<String> = canvases
                .workspace_store
                .get(chat_id)
                .await
                .unwrap()
                .frames
                .into_iter()
                .filter_map(|f| f.route)
                .collect();
            let b_out = broadcasts.lock().unwrap().clone();
            (placed.frame_ids, b_out, frames)
        }
    };

    let (placed_ids, broadcasts, frames) = run("chat-exit", false).await;
    assert!(placed_ids.is_empty());
    assert!(frames.is_empty());
    assert_eq!(broadcasts, vec![2], "open canvases hear about the take-back");

    let (_, _, frames_reenter) = run("chat-reenter", true).await;
    assert_eq!(frames_reenter, vec!["/pricing"], "a canvas the person opened again keeps the route");
}

/// ts: a written route auto-placed in a turn claims for a chat with none
#[tokio::test]
async fn written_route_auto_placed_in_turn_claims_for_chat_with_none() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages.push(DesignPage { id: "p2".to_owned(), name: "Pricing".to_owned(), named_for: None });
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    canvases.views.report("chat-1", "ws-1", on_page("p2"), 0, false, None).await.unwrap();
    place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-1", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: None,
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.revision, 2, "the claim rides on the placement's write");
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("p2"));
    assert_eq!(doc.chat_pages.len(), 1);
}

/// ts: a turn's message page beats the chat's kept page for a route written mid-turn
#[tokio::test]
async fn turn_message_page_beats_kept_page() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages.push(DesignPage { id: "p2".to_owned(), name: "Pricing".to_owned(), named_for: None });
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    canvases.views.report("chat-1", "ws-1", on_page("p2"), 0, false, None).await.unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages(
            "chat-1",
            Some(DesignViewState { selection: Vec::new(), page_id: Some("page-1".to_owned()), view_size: None }),
        ),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: None,
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert_eq!(placed.page_id.as_deref(), Some("page-1"));
    assert_eq!(canvases.workspace_store.get("ws-1").await.unwrap().frames[0].page_id, "page-1");
}

/// ts: the first chat on a fresh canvas claims Page 1 without renaming it, adds no page, and shows it
#[tokio::test]
async fn first_chat_claims_page_1_without_renaming_and_shows_it() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-1", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-1", "Northwind landing", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.pages, vec![DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None }]);
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert!(placed.frame_ids.is_empty());
    assert_eq!(placed.page_id.as_deref(), Some("page-1"));
    assert_eq!(placed.focus_id, Some(1), "the claimed page is shown");
    assert_eq!(canvases.views.get("chat-1", "ws-1").await.unwrap().unwrap().page_id, "page-1");
}

/// ts: chat B entering a workspace whose first page is chat A's gets a page named after B, claimed and shown
#[tokio::test]
async fn chat_b_entering_workspace_with_page_1_claimed_by_a_gets_named_page() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Pricing table", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let names: Vec<&str> = doc.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Page 1", "Pricing table"]);
    let page = &doc.pages[1];
    assert_eq!(page.named_for.as_deref(), Some("chat-2"));
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(doc.chat_pages.get("chat-2").map(String::as_str), Some(page.id.as_str()));
    assert_eq!(placed.page_id.as_deref(), Some(page.id.as_str()));
    assert_eq!(placed.focus_id, Some(1));
    assert_eq!(canvases.views.get("chat-2", "ws-1").await.unwrap().unwrap().page_id, page.id);
}

/// ts: chat B's earlier routes go on the page made for it when the first page is chat A's
#[tokio::test]
async fn chat_b_earlier_routes_go_on_new_page_made_for_it() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc.frames.push(file_frame("a-home", "design/a-home.html", "page-1"));
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Brand refresh", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing"), WrittenAppRoute::new(".", "/about")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let page = doc.pages.iter().find(|p| p.name == "Brand refresh").expect("a page named after chat B");
    assert_eq!(placed.page_id.as_deref(), Some(page.id.as_str()));
    let routes_on_b: Vec<String> =
        doc.frames.iter().filter(|f| f.page_id == page.id).filter_map(|f| f.route.clone()).collect();
    assert_eq!(routes_on_b, vec!["/pricing", "/about"]);
    assert_eq!(doc.frames.iter().find(|f| f.id == "a-home").unwrap().page_id, "page-1", "chat A's page is left alone");
}

/// ts: a page with frames that another chat's kept view is on is not taken; B gets its own page
#[tokio::test]
async fn page_with_frames_and_other_kept_view_is_not_taken() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.frames.push(file_frame("a-home", "design/a-home.html", "page-1"));
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    canvases.views.report("chat-1", "ws-1", on_page("page-1"), 0, false, None).await.unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Brand refresh", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let names: Vec<&str> = doc.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Page 1", "Brand refresh"]);
    assert_eq!(doc.chat_pages.get("chat-2").map(String::as_str), Some(doc.pages[1].id.as_str()));
    assert_eq!(doc.chat_pages.len(), 1);
    assert_eq!(placed.page_id.as_deref(), Some(doc.pages[1].id.as_str()));
}

/// ts: a page with frames that only this chat has looked at is claimed as it is
#[tokio::test]
async fn page_with_frames_only_this_chat_viewed_is_claimed_as_is() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.frames.push(file_frame("other", "design/other.html", "page-1"));
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    canvases.views.report("chat-1", "ws-1", on_page("page-1"), 0, false, None).await.unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-1", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-1", "Landing", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.pages, vec![DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None }]);
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(placed.page_id.as_deref(), Some("page-1"));
    assert_eq!(doc.frames.iter().find(|f| f.route.as_deref() == Some("/pricing")).unwrap().page_id, "page-1");
}

/// ts: a claim of a chat that no longer exists does not stop the page being claimed
#[tokio::test]
async fn gone_chat_claim_does_not_stop_page_being_claimed() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.chat_pages.insert("chat-gone".to_owned(), "page-1".to_owned());
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Pricing table", &["chat-gone"])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(placed.page_id.as_deref(), Some("page-1"));
    assert_eq!(doc.chat_pages.len(), 1);
    assert_eq!(doc.chat_pages.get("chat-2").map(String::as_str), Some("page-1"));
}

/// ts: a page named for another chat is never taken by takeAsItIs
#[tokio::test]
async fn page_named_for_another_chat_never_taken_by_take_as_it_is() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages = vec![DesignPage {
                    id: "page-1".to_owned(),
                    name: "Landing".to_owned(),
                    named_for: Some("chat-1".to_owned()),
                }];
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Pricing table", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let pairs: Vec<(&str, Option<&str>)> =
        doc.pages.iter().map(|p| (p.name.as_str(), p.named_for.as_deref())).collect();
    assert_eq!(pairs, vec![("Landing", Some("chat-1")), ("Pricing table", Some("chat-2"))]);
    assert_eq!(placed.page_id.as_deref(), Some(doc.pages[1].id.as_str()));
}

/// ts: a page named for a chat that no longer exists is taken, and the mark goes in the same write
#[tokio::test]
async fn page_named_for_gone_chat_is_taken_and_mark_cleared() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages = vec![DesignPage {
                    id: "page-1".to_owned(),
                    name: "Landing".to_owned(),
                    named_for: Some("chat-gone".to_owned()),
                }];
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Pricing table", &["chat-gone"])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.pages, vec![DesignPage { id: "page-1".to_owned(), name: "Landing".to_owned(), named_for: None }]);
    assert_eq!(placed.page_id.as_deref(), Some("page-1"));
    assert_eq!(doc.chat_pages.len(), 1);
    assert_eq!(doc.chat_pages.get("chat-2").map(String::as_str), Some("page-1"));
}

/// ts: a chat entering again keeps its claim, adds no page and still shows it
#[tokio::test]
async fn chat_entering_again_keeps_claim_adds_no_page_and_shows_it() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages.push(DesignPage { id: "p2".to_owned(), name: "Flows".to_owned(), named_for: None });
                doc.chat_pages.insert("chat-1".to_owned(), "p2".to_owned());
                doc.frames.push(live_frame("pricing", "/pricing", ".", "p2", None));
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    canvases.views.report("chat-1", "ws-1", on_page("page-1"), 0, false, None).await.unwrap();
    let before = canvases.workspace_store.get("ws-1").await.unwrap();
    let broadcasts: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let b = Arc::clone(&broadcasts);
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-1", None),
        broadcast: Arc::new(move |u| b.lock().unwrap().push(u.revision)),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-1", "Landing", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert!(placed.frame_ids.is_empty());
    assert_eq!(canvases.workspace_store.get("ws-1").await.unwrap(), before, "the canvas is untouched");
    assert!(broadcasts.lock().unwrap().is_empty());
    assert_eq!(placed.page_id.as_deref(), Some("p2"));
    assert_eq!(placed.focus_id, Some(1));
    assert_eq!(canvases.views.get("chat-1", "ws-1").await.unwrap().unwrap().page_id, "p2");
}

/// ts: two chats entering a fresh canvas at once end on Page 1 and a new page
#[tokio::test]
async fn two_chats_entering_fresh_canvas_simultaneously() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    let enter = |chat_id: &'static str, title: &'static str| {
        let store = Arc::clone(&canvases.store);
        let pages = canvases.pages(chat_id, None);
        let entry = entry_for(&canvases, chat_id, title, &[]);
        async move {
            place_written_pages_on_canvas(PlaceWrittenPagesInput {
                chat_id: chat_id.to_owned(),
                store,
                pages,
                broadcast: noop_broadcast(),
                new_id: Arc::new(move || format!("page-{chat_id}")),
                entry: Some(entry),
                should_save: None,
                pending_entry: None,
                is_live: None,
                routes: Vec::new(),
                fallback_route: None,
                workspace_id: None,
            })
            .await
            .unwrap()
        }
    };
    let (a, b) = tokio::join!(enter("chat-1", "Landing"), enter("chat-2", "Pricing"));
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.pages.len(), 2);
    assert_ne!(a.page_id, b.page_id);
    let claimed_pages: HashSet<&str> = doc.chat_pages.values().map(String::as_str).collect();
    let page_ids: HashSet<&str> = doc.pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(claimed_pages, page_ids);
    assert_eq!(doc.chat_pages.get("chat-1").cloned(), a.page_id);
    assert_eq!(doc.chat_pages.get("chat-2").cloned(), b.page_id);
    assert_eq!(doc.pages[0].name, "Page 1");
    let made = &doc.pages[1];
    assert_eq!(
        doc.chat_pages.get(made.named_for.as_deref().unwrap()).map(String::as_str),
        Some(made.id.as_str()),
        "the new page is named for the chat that claimed it"
    );
}

/// ts: B's new page is numbered when a page already has B's title
#[tokio::test]
async fn chat_b_new_page_numbered_when_title_exists() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages.push(DesignPage { id: "p2".to_owned(), name: "Pricing".to_owned(), named_for: None });
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: Arc::new(|| "page-b".to_owned()),
        entry: Some(entry_for(&canvases, "chat-2", "pricing", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let names: Vec<&str> = doc.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Page 1", "pricing 2", "Pricing"]);
    assert_eq!(doc.chat_pages.get("chat-2").map(String::as_str), Some("page-b"));
}

/// ts: at the page limit, a chat whose page is taken shares it
#[tokio::test]
async fn at_page_limit_chat_shares_taken_page() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages = (0..DesignCanvasLimits::PAGES)
                    .map(|i| DesignPage {
                        id: format!("page-{}", i + 1),
                        name: format!("Page {}", i + 1),
                        named_for: None,
                    })
                    .collect();
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: Arc::new(|| "page-b".to_owned()),
        entry: Some(entry_for(&canvases, "chat-2", "Pricing", &[])),
        should_save: None,
        pending_entry: None,
        is_live: None,
        routes: Vec::new(),
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.pages.len(), DesignCanvasLimits::PAGES);
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(doc.chat_pages.get("chat-2").map(String::as_str), Some("page-1"));
    assert_eq!(placed.page_id.as_deref(), Some("page-1"));
}

/// ts: leaving design mode while entry's file is being written takes back the added page and the claim on it
#[tokio::test]
async fn leaving_design_mode_while_entry_written_retracts_added_page_and_claim() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc.frames.push(file_frame("a-home", "design/a-home.html", "page-1"));
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let design_mode = Arc::new(AtomicBool::new(true));
    let dm_after = Arc::clone(&design_mode);
    let backend = Arc::new(InterceptingBackend {
        inner: Arc::clone(&canvases.workspace_store),
        on_before_mutate: None,
        on_before_update: None,
        on_after_update: Some(Arc::new(move |call| {
            if call == 1 {
                dm_after.store(false, Ordering::Release);
            }
        })),
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let wrapped = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: backend,
        workspace_id_of: Arc::new(|cid| Box::pin(async move { default_workspace_of(&cid) })),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let dm_check = Arc::clone(&design_mode);
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: wrapped,
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Brand refresh", &[])),
        should_save: Some(Arc::new(move || {
            let flag = dm_check.load(Ordering::Acquire);
            Box::pin(async move { flag })
        })),
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let page_names: Vec<&str> = doc.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(page_names, vec!["Page 1"], "no empty page is left on the shared canvas");
    let frame_ids: Vec<&str> = doc.frames.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(frame_ids, vec!["a-home"]);
    assert_eq!(doc.chat_pages.len(), 1);
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(placed.focus_id, None, "nothing is shown");
}

/// ts: with design mode turned off before the write, no claim is made and nothing is shown
#[tokio::test]
async fn design_mode_off_before_write_makes_no_claim_and_shows_nothing() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let before = canvases.workspace_store.get("ws-1").await.unwrap();
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: Some(entry_for(&canvases, "chat-2", "Brand refresh", &[])),
        should_save: Some(Arc::new(|| Box::pin(async { false }))),
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert_eq!(canvases.workspace_store.get("ws-1").await.unwrap(), before);
    assert!(placed.frame_ids.is_empty());
    assert_eq!(placed.focus_id, None);
    assert_eq!(canvases.views.get("chat-2", "ws-1").await.unwrap(), None);
}

/// ts: an entry still running when its chat moves to another workspace writes nothing back to the canvas it left
#[tokio::test]
async fn entry_running_when_chat_moves_writes_nothing_to_old_canvas() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let before = canvases.workspace_store.get("ws-1").await.unwrap();
    let workspaces: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::from([
        ("chat-1".to_owned(), "ws-1".to_owned()),
        ("chat-2".to_owned(), "ws-1".to_owned()),
    ])));
    let ws_lookup = Arc::clone(&workspaces);
    let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&canvases.workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(move |cid| {
            let map = Arc::clone(&ws_lookup);
            Box::pin(async move { map.lock().unwrap().get(&cid).cloned() })
        }),
        workspace_exists: None,
        chat_is_live: None,
    }));

    let reached = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let reached_cb = Arc::clone(&reached);
    let release_cb = Arc::clone(&release);
    let mut entry_opts = entry_for(&canvases, "chat-2", "Brand refresh", &[]);
    entry_opts.is_live = Arc::new(move |chat_ids, _| {
        let r1 = Arc::clone(&reached_cb);
        let r2 = Arc::clone(&release_cb);
        Box::pin(async move {
            r1.notify_one();
            r2.notified().await;
            Ok(chat_ids.into_iter().collect())
        })
    });

    let pages = canvases.pages("chat-2", None);
    let handle = tokio::spawn(async move {
        place_written_pages_on_canvas(PlaceWrittenPagesInput {
            chat_id: "chat-2".to_owned(),
            store,
            pages,
            broadcast: noop_broadcast(),
            new_id: ids(),
            entry: Some(entry_opts),
            should_save: Some(Arc::new(|| Box::pin(async { true }))),
            pending_entry: None,
            is_live: None,
            routes: vec![WrittenAppRoute::new(".", "/pricing")],
            fallback_route: None,
            workspace_id: None,
        })
        .await
        .unwrap()
    });
    reached.notified().await;
    workspaces.lock().unwrap().insert("chat-2".to_owned(), "ws-2".to_owned());
    release.notify_one();
    let placed = handle.await.unwrap();
    assert_eq!(
        canvases.workspace_store.get("ws-1").await.unwrap(),
        before,
        "no claim, named page or frames come back to ws-1"
    );
    assert!(placed.frame_ids.is_empty());
    assert_eq!(placed.focus_id, None);
}

/// ts: a chat that moves while its turn's claim asks which chats are live claims nothing there, and gets no focus
#[tokio::test]
async fn chat_moving_during_turn_claim_liveness_check_claims_nothing() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                for i in 0..DesignCanvasLimits::CHAT_PAGES {
                    doc.chat_pages.insert(format!("old-{i}"), "page-1".to_owned());
                }
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let workspaces: Arc<Mutex<HashMap<String, String>>> =
        Arc::new(Mutex::new(HashMap::from([("chat-2".to_owned(), "ws-1".to_owned())])));
    let ws_lookup = Arc::clone(&workspaces);
    let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&canvases.workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(move |cid| {
            let map = Arc::clone(&ws_lookup);
            Box::pin(async move { map.lock().unwrap().get(&cid).cloned() })
        }),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_cb = Arc::clone(&asked);
    let ws_move = Arc::clone(&workspaces);
    let is_live: DesignLiveChats = Arc::new(move |_, _| {
        asked_cb.fetch_add(1, Ordering::AcqRel);
        ws_move.lock().unwrap().insert("chat-2".to_owned(), "ws-2".to_owned());
        Box::pin(async { Ok(HashSet::new()) })
    });
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-2".to_owned(),
        store,
        pages: canvases.pages("chat-2", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: None,
        should_save: None,
        pending_entry: None,
        is_live: Some(is_live),
        routes: vec![WrittenAppRoute::new(".", "/pricing")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert_eq!(asked.load(Ordering::Acquire), 1, "the claim asked which chats are live");
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert!(!doc.chat_pages.contains_key("chat-2"), "no claim in the workspace it left");
    assert!(placed.frame_ids.is_empty(), "no focus for the old page");
    assert_eq!(placed.page_id, None);
    assert_eq!(placed.focus_id, None);
}

/// ts: a turn's write while design mode's entry runs waits for it, lands on the chat's new page, and the page takes the newest title
#[tokio::test]
async fn turn_write_while_entry_runs_waits_lands_on_new_page_with_newest_title() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.chat_pages.insert("chat-1".to_owned(), "page-1".to_owned());
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let pending = PendingEntries::new();
    let titles: Arc<HashMap<String, String>> =
        Arc::new(HashMap::from([("chat-2".to_owned(), "Pricing table".to_owned())]));
    let titles_cb = Arc::clone(&titles);
    let focused: Arc<Mutex<Vec<DesignFocusRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let focused_cb = Arc::clone(&focused);
    let title_follow = Arc::new(create_design_title_follow(DesignTitleFollowDeps {
        canvases: Arc::clone(&canvases.store),
        title_of: Arc::new(move |cid| {
            let map = Arc::clone(&titles_cb);
            Box::pin(async move { map.get(&cid).cloned() })
        }),
        broadcast: noop_broadcast(),
        on_error: None,
    }));
    let entry_svc = create_design_entry(DesignEntryDeps {
        store: Arc::clone(&canvases.store),
        views: canvases.views.clone(),
        recent: RecentWrittenPages::new(),
        pending: pending.clone(),
        title_follow,
        is_live: Arc::new(|chat_ids, _| Box::pin(async move { Ok(chat_ids.into_iter().collect()) })),
        design_mode_on: Arc::new(|_| Box::pin(async { true })),
        broadcast: noop_broadcast(),
        focus: Arc::new(move |req| focused_cb.lock().unwrap().push(req)),
        new_id: Arc::new(|| "page-chat-2".to_owned()),
        live: None,
    });

    let root_str = workspace_root.to_string_lossy().into_owned();
    let entered = entry_svc
        .enter(EnteringChat { id: "chat-2".to_owned(), title: "New chat".to_owned(), messages: Vec::new() }, &root_str);
    // The turn places a visual artifact frame right away, waiting on pending.wait("chat-2") just like placeArtifactsOnCanvas.
    let pending_for_turn = pending.clone();
    let store_for_turn = Arc::clone(&canvases.store);
    let pages_for_turn = canvases.pages("chat-2", None);
    let placed = async move {
        pending_for_turn.wait("chat-2").await;
        let ws = store_for_turn.workspace_id_of("chat-2").await.unwrap().unwrap();
        let view_of = pages_for_turn.resolver(&ws).await.unwrap();
        store_for_turn
            .update(
                "chat-2",
                move |doc| {
                    let view = view_of.resolve(&doc);
                    let mut frame = DesignFrame::new("", DesignFrameKind::Artifact, "Chart", &view.page_id);
                    frame.media_id = Some("m1".to_owned());
                    frame.w = 640.0;
                    frame.h = 480.0;
                    frame.created_by = DesignAuthor::Aiden;
                    let placed_doc = match place_frame(
                        &doc,
                        PlaceFrameInput { frame, x: None, y: None },
                        DesignBox { x: 0.0, y: 0.0, w: 1200.0, h: 800.0 },
                        || "frame-visual".to_owned(),
                    ) {
                        PlaceFrameResult::Placed { doc: d, .. } => d,
                        PlaceFrameResult::Limit => doc.clone(),
                    };
                    let landed = landed_page_id(&doc, &placed_doc, &view.page_id);
                    with_lazy_claim(&placed_doc, "chat-2", &landed, None)
                },
                ChatUpdateOptions { workspace_id: Some(ws), before_write: None, by_person: false },
            )
            .await
            .unwrap();
    };
    let (enter_res, ()) = tokio::join!(entered, placed);
    enter_res.unwrap();

    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(doc.chat_pages.get("chat-2").map(String::as_str), Some("page-chat-2"));
    assert_eq!(
        doc.pages.iter().find(|p| p.id == "page-chat-2"),
        Some(&DesignPage {
            id: "page-chat-2".to_owned(),
            name: "Pricing table".to_owned(),
            named_for: Some("chat-2".to_owned()),
        })
    );
    assert_eq!(doc.frames.iter().find(|f| f.id == "frame-visual").unwrap().page_id, "page-chat-2");
    let foc = focused.lock().unwrap();
    let pairs: Vec<(&str, &str)> = foc.iter().map(|r| (r.chat_id.as_str(), r.page_id.as_str())).collect();
    assert_eq!(pairs, vec![("chat-2", "page-chat-2")]);
    assert!(foc[0].focus_id.is_some());
}

/// ts: 3b: a written Next route file lands once as a live frame on the turn's page
#[tokio::test]
async fn written_next_route_file_lands_once_as_live_frame() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    assert_eq!(write_routes(&canvases, &["app/pricing/page.tsx"], None, None, None, None).await, vec![vec![1280]]);
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(app_frames_of(&doc), vec![(Some(".".to_owned()), Some("/pricing".to_owned()), "page-1".to_owned())]);
    let frame = doc.frames.iter().find(|f| f.kind == DesignFrameKind::App).unwrap();
    assert_eq!(frame.viewport, Some(AppViewport { width: 1280, height: 800 }));
    assert_eq!(frame.scale, Some(0.5));
    assert_eq!(frame.created_by, DesignAuthor::Aiden);

    assert_eq!(
        write_routes(&canvases, &["app/pricing/page.tsx", "app/pricing/page.tsx"], None, None, None, None).await,
        vec![Vec::<i64>::new(), Vec::<i64>::new()],
        "an edit, now or next turn, adds nothing"
    );
    assert_eq!(app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).len(), 1);
}

/// ts: 3b: a frame the person placed for the route counts, and non-route files place nothing
#[tokio::test]
async fn person_placed_route_counts_and_non_route_files_place_nothing() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                let mut f = DesignFrame::new("mine", DesignFrameKind::App, "/pricing", "page-1");
                f.app_root = Some(".".to_owned());
                f.route = Some("/pricing".to_owned());
                f.viewport = Some(AppViewport { width: 390, height: 844 });
                f.scale = Some(0.5);
                f.w = 195.0;
                f.h = 458.0;
                f.created_by = DesignAuthor::Person;
                doc.frames.push(f);
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        write_routes(
            &canvases,
            &["app/pricing/page.tsx", "app/pricing/PriceCard.tsx", "app/layout.tsx"],
            None,
            None,
            None,
            None
        )
        .await,
        vec![Vec::<i64>::new()]
    );
    let routes: Vec<Option<String>> =
        app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).into_iter().map(|(_, r, _)| r).collect();
    assert_eq!(routes, vec![Some("/pricing".to_owned())]);
}

/// ts: 3b: a dynamic route lands only with canvas.json's first value for it
#[tokio::test]
async fn dynamic_route_lands_only_with_canvas_json_first_value() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    assert_eq!(
        write_routes(&canvases, &["app/blog/[slug]/page.tsx"], None, None, None, None).await,
        Vec::<Vec<i64>>::new()
    );
    let mut root_params = IndexMap::new();
    root_params.insert("/blog/[slug]".to_owned(), vec!["hello-world".to_owned(), "second".to_owned()]);
    let data = route_data(vec![next_app(".", FrameworkId::Next)], HashMap::from([(".", root_params)]));
    assert_eq!(
        write_routes(&canvases, &["app/blog/[slug]/page.tsx"], Some(data), None, None, None).await,
        vec![vec![1280]]
    );
    let routes: Vec<Option<String>> =
        app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).into_iter().map(|(_, r, _)| r).collect();
    assert_eq!(routes, vec![Some("/blog/hello-world".to_owned())]);
}

/// ts: 3b: a route the person took off the canvas isn't put back
#[tokio::test]
async fn route_person_removed_is_not_put_back() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    write_routes(&canvases, &["app/pricing/page.tsx"], None, None, None, None).await;
    let placed = canvases.workspace_store.get("ws-1").await.unwrap();
    let mut cleared = placed.clone();
    cleared.frames.clear();
    canvases.workspace_store.save("ws-1", &cleared, placed.revision, SaveOptions::default()).await.unwrap();
    assert_eq!(
        canvases.workspace_store.get("ws-1").await.unwrap().removed_app_routes,
        Some(vec![app_route_key(".", "/pricing")])
    );
    assert_eq!(
        write_routes(&canvases, &["app/pricing/page.tsx"], None, None, None, None).await,
        vec![Vec::<i64>::new()]
    );
    assert!(app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).is_empty());
}

/// ts: 3b: chat A's route lands on A's page while chat B looks at its own
#[tokio::test]
async fn chat_a_route_lands_on_a_page_while_b_looks_at_its_own() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.pages.push(DesignPage { id: "p2".to_owned(), name: "B".to_owned(), named_for: None });
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    canvases.views.report("chat-2", "ws-1", on_page("p2"), 0, false, None).await.unwrap();
    canvases.views.report("chat-1", "ws-1", on_page("page-1"), 0, false, None).await.unwrap();
    write_routes(&canvases, &["app/about/page.tsx"], None, Some("chat-1"), None, None).await;
    let pages: Vec<String> =
        app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).into_iter().map(|(_, _, p)| p).collect();
    assert_eq!(pages, vec!["page-1"]);
}

/// ts: 3b: a route file belongs to the deepest app root holding it; no root or no convention is nothing
#[test]
fn route_file_belongs_to_deepest_app_root() {
    let data = route_data(
        vec![
            next_app(".", FrameworkId::Next),
            next_app("apps/web", FrameworkId::Next),
            next_app("apps/site", FrameworkId::Vite),
        ],
        HashMap::new(),
    );
    assert_eq!(
        written_app_route("apps/web/app/pricing/page.tsx", &data),
        Some(WrittenAppRoute::new("apps/web", "/pricing"))
    );
    assert_eq!(written_app_route("app/page.tsx", &data), Some(WrittenAppRoute::new(".", "/")));
    assert_eq!(written_app_route("apps/site/src/pages/about.tsx", &data), None, "a Vite app has no route convention");
    let rootless = route_data(vec![next_app("apps/web", FrameworkId::Next)], HashMap::new());
    assert_eq!(written_app_route("docs/app/page.tsx", &rootless), None, "a file under no root");
    assert_eq!(
        written_app_route("design/home.html", &route_data(vec![next_app(".", FrameworkId::Next)], HashMap::new())),
        None
    );
}

/// ts: 3d: a route written into a mock app is placed
#[tokio::test]
async fn route_written_into_mock_app_is_placed() {
    let mock = DesignAppCandidate {
        app_root: "design-app".to_owned(),
        framework: Some(FrameworkId::Vite),
        framework_label: "Vite".to_owned(),
        script: None,
        name: None,
        mock: Some(true),
    };
    let snap = DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: Vec::new(),
        candidates: vec![mock.clone()],
        chosen: Vec::new(),
    };
    let data = written_route_data(Some(&snap), None);
    assert_eq!(
        data.owners,
        vec![WrittenRouteOwner { app_root: "design-app".to_owned(), framework: Some(FrameworkId::Vite), mock: true }]
    );
    assert_eq!(
        written_app_route("design-app/src/routes/settings.tsx", &data),
        Some(WrittenAppRoute::new("design-app", "/settings"))
    );
    assert_eq!(
        written_app_route("design-app/src/routes/settings-v2.tsx", &data),
        Some(WrittenAppRoute::new("design-app", "/settings-v2"))
    );
    assert_eq!(
        written_app_route("design-app/src/routes/index.tsx", &data),
        Some(WrittenAppRoute::new("design-app", "/"))
    );
    assert_eq!(written_app_route("design-app/src/routes/$slug.tsx", &data), None, "no dynamic routes in a mock");
    assert_eq!(written_app_route("design-app/src/App.tsx", &data), None);

    let plain_snap = DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: Vec::new(),
        candidates: vec![DesignAppCandidate { mock: None, ..mock }],
        chosen: Vec::new(),
    };
    let plain = written_route_data(Some(&plain_snap), None);
    assert_eq!(written_app_route("design-app/src/routes/settings.tsx", &plain), None);

    let running_snap = DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        candidates: Vec::new(),
        chosen: Vec::new(),
        apps: vec![DesignAppStatus {
            workspace_id: "ws-1".to_owned(),
            app_root: "design-app".to_owned(),
            source: DesignAppSource::Started,
            url: None,
            framework: Some(FrameworkId::Vite),
            framework_label: "Vite".to_owned(),
            manager: None,
            script: None,
            phase: DesignAppPhase::Running,
            since: 0,
            origin: None,
            port: None,
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            mock: Some(true),
            revision: 1,
        }],
    };
    let running = written_route_data(Some(&running_snap), None);
    assert_eq!(
        written_app_route("design-app/src/routes/settings.tsx", &running),
        Some(WrittenAppRoute::new("design-app", "/settings"))
    );

    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    assert_eq!(
        write_routes(&canvases, &["design-app/src/routes/settings.tsx"], Some(data), None, None, None).await,
        vec![vec![1280]]
    );
    assert_eq!(
        app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()),
        vec![(Some("design-app".to_owned()), Some("/settings".to_owned()), "page-1".to_owned())]
    );
}

/// ts: 3b: a turn reads the app snapshot and canvas.json once, however many writes race
#[tokio::test]
async fn turn_reads_snapshot_and_config_once_when_writes_race() {
    let loads = Arc::new(AtomicUsize::new(0));
    let loads_cb = Arc::clone(&loads);
    let turn = create_written_route_turn(
        Arc::new(move || {
            loads_cb.fetch_add(1, Ordering::AcqRel);
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                route_data(vec![next_app(".", FrameworkId::Next)], HashMap::new())
            })
        }),
        None,
    );
    let (a, b, c) = tokio::join!(
        turn.route_for("app/a/page.tsx"),
        turn.route_for("app/b/page.tsx"),
        turn.route_for("app/c/page.tsx"),
    );
    let got: Vec<Option<String>> = [a, b, c].into_iter().map(|r| r.map(|x| x.route)).collect();
    assert_eq!(got, vec![Some("/a".to_owned()), Some("/b".to_owned()), Some("/c".to_owned())]);
    assert_eq!(loads.load(Ordering::Acquire), 1);
    assert_eq!(turn.route_for("design/home.html").await, None);
    assert_eq!(loads.load(Ordering::Acquire), 1);
}

/// ts: 3b: a turn places at most 12 route frames
#[tokio::test]
async fn turn_places_at_most_12_route_frames() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    let owned: Vec<String> = (0..13).map(|i| format!("app/p{i}/page.tsx")).collect();
    let files: Vec<&str> = owned.iter().map(String::as_str).collect();
    let added = write_routes(&canvases, &files, None, None, None, None).await;
    let total: usize = added.iter().map(Vec::len).sum();
    assert_eq!(total, EARLIER_PAGES_LIMIT);
    let frames = app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap());
    assert_eq!(frames.len(), 12);
    assert!(!frames.iter().any(|(_, r, _)| r.as_deref() == Some("/p12")), "the 13th places nothing");
}

/// ts: 3b: a route placement refused or taken back reports nothing
#[tokio::test]
async fn route_placement_refused_or_retracted_reports_nothing() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    let refused = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: Arc::clone(&canvases.store),
        pages: canvases.pages("chat-1", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: None,
        should_save: Some(Arc::new(|| Box::pin(async { false }))),
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert!(refused.added.is_empty());

    let design_mode = Arc::new(AtomicBool::new(true));
    let dm_after = Arc::clone(&design_mode);
    let backend = Arc::new(InterceptingBackend {
        inner: Arc::clone(&canvases.workspace_store),
        on_before_mutate: None,
        on_before_update: None,
        on_after_update: Some(Arc::new(move |call| {
            if call == 1 {
                dm_after.store(false, Ordering::Release);
            }
        })),
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let wrapped = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: backend,
        workspace_id_of: Arc::new(|cid| Box::pin(async move { default_workspace_of(&cid) })),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let dm_check = Arc::clone(&design_mode);
    let retracted = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: "chat-1".to_owned(),
        store: wrapped,
        pages: canvases.pages("chat-1", None),
        broadcast: noop_broadcast(),
        new_id: ids(),
        entry: None,
        should_save: Some(Arc::new(move || {
            let flag = dm_check.load(Ordering::Acquire);
            Box::pin(async move { flag })
        })),
        pending_entry: None,
        is_live: None,
        routes: vec![WrittenAppRoute::new(".", "/")],
        fallback_route: None,
        workspace_id: None,
    })
    .await
    .unwrap();
    assert!(retracted.added.is_empty());
    assert!(
        app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).is_empty(),
        "the app frame is taken back off"
    );
}

/// ts: pagesWrittenInChat returns only matching non-design/*.html route files, newest last and deduplicated
#[test]
fn pages_written_in_chat_returns_matching_non_design_html_routes() {
    let step = |tool_name: &str, relative_path: &str, status: &str| {
        json!({
            "kind": "tool",
            "toolName": tool_name,
            "status": status,
            "producedFile": {
                "relativePath": relative_path,
                "operation": if tool_name == "write_file" { "written" } else { "edited" },
                "bytes": 1
            }
        })
    };
    let messages = vec![
        json!({ "timeline": null }),
        json!({
            "timeline": {
                "steps": [
                    step("write_file", "app/pricing/page.tsx", "completed"),
                    step("write_file", "app/about/page.tsx", "completed"),
                    step("write_file", "design/home.html", "completed"),
                ]
            }
        }),
        json!({
            "timeline": {
                "steps": [
                    { "kind": "thinking" },
                    step("edit_file", "app/pricing/page.tsx", "completed"),
                    step("write_file", "app/failed/page.tsx", "failed"),
                    step("edit_file", "design/about.html", "completed"),
                ]
            }
        }),
    ];
    let data = route_data(vec![next_app(".", FrameworkId::Next)], HashMap::new());
    assert_eq!(
        pages_written_in_chat(&messages, |file| written_app_route(file, &data).is_some()),
        vec!["app/about/page.tsx", "app/pricing/page.tsx"]
    );
    assert_eq!(
        pages_written_in_chat(&messages, |_| true),
        vec!["app/about/page.tsx", "app/pricing/page.tsx"],
        "design/*.html is always excluded even when predicate accepts everything"
    );
}

/// ts: entry places the chat's route files and leaves its design/ pages off
#[tokio::test]
async fn entry_places_route_files_and_leaves_design_pages_off() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&["home.html"]).await;
    let h = live_entry(&canvases, LiveEntryOpts::default());
    h.service
        .enter(
            EnteringChat {
                id: "chat-1".to_owned(),
                title: "Chat".to_owned(),
                messages: wrote(&["app/pricing/page.tsx", "design/home.html"]),
            },
            &workspace_root.to_string_lossy(),
        )
        .await
        .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let kinds: Vec<DesignFrameKind> = doc.frames.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, vec![DesignFrameKind::App], "no file frame for the design/ page (S114, S382)");
    let routes: Vec<Option<String>> = app_frames_of(&doc).into_iter().map(|(_, r, _)| r).collect();
    assert_eq!(routes, vec![Some("/pricing".to_owned())]);
    assert_eq!(*h.reported.lock().unwrap(), vec![1280]);
}

/// ts: a chat that wrote only design/ pages gets the single app's / instead
#[tokio::test]
async fn chat_that_wrote_only_design_pages_gets_single_app_root() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&["home.html"]).await;
    let h = live_entry(&canvases, LiveEntryOpts::default());
    h.service
        .enter(
            EnteringChat { id: "chat-1".to_owned(), title: "Chat".to_owned(), messages: wrote(&["design/home.html"]) },
            &workspace_root.to_string_lossy(),
        )
        .await
        .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let kinds: Vec<DesignFrameKind> = doc.frames.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, vec![DesignFrameKind::App]);
    let routes: Vec<Option<String>> = app_frames_of(&doc).into_iter().map(|(_, r, _)| r).collect();
    assert_eq!(routes, vec![Some("/".to_owned())]);
}

/// ts: without live (AIDEN_DESIGN_LIVE=0), entry claims and focuses the chat's page and places no design/*.html pages
#[tokio::test]
async fn without_live_entry_claims_and_focuses_without_placing_pages() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&["home.html"]).await;
    let h = live_entry(&canvases, LiveEntryOpts { live: false, ..Default::default() });
    h.service
        .enter(
            EnteringChat {
                id: "chat-1".to_owned(),
                title: "Chat".to_owned(),
                messages: wrote(&["design/home.html", "app/pricing/page.tsx"]),
            },
            &workspace_root.to_string_lossy(),
        )
        .await
        .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert!(doc.frames.is_empty(), "neither design/*.html nor routes auto-place when live is off");
    let foc = h.focused.lock().unwrap();
    assert_eq!(foc.len(), 1);
    assert_eq!(foc[0].page_id, "page-1");
}

/// ts: 3b: a chat that moves while entry reads its apps places nothing from the workspace it left, in either canvas
#[tokio::test]
async fn chat_moving_while_entry_reads_apps_places_nothing_in_either_canvas() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&[]).await;
    let workspace = Arc::new(Mutex::new("ws-1".to_owned()));
    let ws_lookup = Arc::clone(&workspace);
    let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&canvases.workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(move |_| {
            let cur = ws_lookup.lock().unwrap().clone();
            Box::pin(async move { Some(cur) })
        }),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let moving =
        CanvasesAt { workspace_store: Arc::clone(&canvases.workspace_store), store, views: canvases.views.clone() };
    let ws_flip = Arc::clone(&workspace);
    let h = live_entry(
        &moving,
        LiveEntryOpts {
            on_snapshot: Some(Arc::new(move || {
                *ws_flip.lock().unwrap() = "ws-2".to_owned();
            })),
            ..Default::default()
        },
    );
    h.service
        .enter(
            EnteringChat {
                id: "chat-1".to_owned(),
                title: "Chat".to_owned(),
                messages: wrote(&["app/pricing/page.tsx"]),
            },
            &workspace_root.to_string_lossy(),
        )
        .await
        .unwrap();
    assert!(
        app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).is_empty(),
        "nothing in the canvas it left"
    );
    assert!(
        app_frames_of(&canvases.workspace_store.get("ws-2").await.unwrap()).is_empty(),
        "nor ws-1's routes in the canvas it moved to"
    );
    assert!(h.reported.lock().unwrap().is_empty());
}

/// ts: entry takes the newest 12 routes of the timeline, and no pages
#[tokio::test]
async fn entry_takes_newest_12_routes_and_no_pages() {
    let page_names: Vec<String> = (0..10).map(|i| format!("p{i}.html")).collect();
    let page_refs: Vec<&str> = page_names.iter().map(String::as_str).collect();
    let (_dir, workspace_root, canvases, _) = workspace_with(&page_refs).await;
    let mut timeline = Vec::new();
    for i in 0..13 {
        timeline.push(format!("app/r{i}/page.tsx"));
        if i % 2 == 0 && i / 2 < 10 {
            timeline.push(format!("design/p{}.html", i / 2));
        }
    }
    let tl_refs: Vec<&str> = timeline.iter().map(String::as_str).collect();
    let h = live_entry(&canvases, LiveEntryOpts::default());
    h.service
        .enter(
            EnteringChat { id: "chat-1".to_owned(), title: "Chat".to_owned(), messages: wrote(&tl_refs) },
            &workspace_root.to_string_lossy(),
        )
        .await
        .unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let mut shown: Vec<String> = doc
        .frames
        .iter()
        .filter_map(|f| if f.kind == DesignFrameKind::App { f.route.clone() } else { f.path.clone() })
        .collect();
    shown.sort();
    let mut expected: Vec<String> = (1..=12).map(|i| format!("/r{i}")).collect();
    expected.sort();
    assert_eq!(shown, expected, "r0 is the oldest and stays off");
}

/// ts: 3b: a chat that wrote nothing in a single-app workspace gets the app's / on its empty page
#[tokio::test]
async fn chat_writing_nothing_in_single_app_gets_root_on_empty_page() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&[]).await;
    let root_str = workspace_root.to_string_lossy().into_owned();
    let first = live_entry(&canvases, LiveEntryOpts::default());
    first
        .service
        .enter(EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: Vec::new() }, &root_str)
        .await
        .unwrap();
    let mut doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(app_frames_of(&doc), vec![(Some(".".to_owned()), Some("/".to_owned()), "page-1".to_owned())]);
    assert_eq!(*first.reported.lock().unwrap(), vec![1280]);

    let second =
        live_entry(&canvases, LiveEntryOpts { new_id: Some(Arc::new(|| "page-b".to_owned())), ..Default::default() });
    second
        .service
        .enter(EnteringChat { id: "chat-2".to_owned(), title: "B".to_owned(), messages: Vec::new() }, &root_str)
        .await
        .unwrap();
    doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let mut page_ids: Vec<String> = app_frames_of(&doc).into_iter().map(|(_, _, p)| p).collect();
    page_ids.sort();
    assert_eq!(page_ids, vec!["page-1", "page-b"]);

    live_entry(&canvases, LiveEntryOpts::default())
        .service
        .enter(EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: Vec::new() }, &root_str)
        .await
        .unwrap();
    assert_eq!(app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).len(), 2);
}

/// ts: 3b: no / when the page holds a note, the app has several roots or none, or the person removed it
#[tokio::test]
async fn no_root_fallback_when_page_has_note_multiple_roots_none_or_removed() {
    let (_d1, r1, c1, _) = workspace_with(&[]).await;
    c1.store.update("chat-1", with_note_frame, ChatUpdateOptions::default()).await.unwrap();
    live_entry(&c1, LiveEntryOpts::default())
        .service
        .enter(
            EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: Vec::new() },
            &r1.to_string_lossy(),
        )
        .await
        .unwrap();
    assert!(app_frames_of(&c1.workspace_store.get("ws-1").await.unwrap()).is_empty());

    for target in [DesignAppsTarget::Choose, DesignAppsTarget::None] {
        let (_d, r, c, _) = workspace_with(&[]).await;
        live_entry(
            &c,
            LiveEntryOpts {
                target,
                candidates: vec![next_app("apps/a", FrameworkId::Next), next_app("apps/b", FrameworkId::Next)],
                ..Default::default()
            },
        )
        .service
        .enter(
            EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: Vec::new() },
            &r.to_string_lossy(),
        )
        .await
        .unwrap();
        assert!(app_frames_of(&c.workspace_store.get("ws-1").await.unwrap()).is_empty(), "{target:?}");
    }

    let (_d3, r3, c3, _) = workspace_with(&[]).await;
    let r3_str = r3.to_string_lossy().into_owned();
    live_entry(&c3, LiveEntryOpts::default())
        .service
        .enter(EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: Vec::new() }, &r3_str)
        .await
        .unwrap();
    let placed = c3.workspace_store.get("ws-1").await.unwrap();
    let mut cleared = placed.clone();
    cleared.frames.clear();
    c3.workspace_store.save("ws-1", &cleared, placed.revision, SaveOptions::default()).await.unwrap();
    live_entry(&c3, LiveEntryOpts::default())
        .service
        .enter(EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: Vec::new() }, &r3_str)
        .await
        .unwrap();
    assert!(app_frames_of(&c3.workspace_store.get("ws-1").await.unwrap()).is_empty());
}

/// ts: 3b: a forgotten run's route files aren't placed; without live, route files never are
#[tokio::test]
async fn forgotten_run_routes_not_placed_and_without_live_never_placed() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&[]).await;
    let recent = RecentWrittenPages::new();
    recent.note("chat-1", "app/pricing/page.tsx");
    recent.forget("chat-1");
    canvases.store.update("chat-1", with_note_frame, ChatUpdateOptions::default()).await.unwrap();
    live_entry(&canvases, LiveEntryOpts { recent: Some(recent), ..Default::default() })
        .service
        .enter(
            EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: Vec::new() },
            &workspace_root.to_string_lossy(),
        )
        .await
        .unwrap();
    assert!(app_frames_of(&canvases.workspace_store.get("ws-1").await.unwrap()).is_empty());

    let (_d2, r2, c2, _) = workspace_with(&[]).await;
    live_entry(&c2, LiveEntryOpts { live: false, ..Default::default() })
        .service
        .enter(
            EnteringChat { id: "chat-1".to_owned(), title: "A".to_owned(), messages: wrote(&["app/pricing/page.tsx"]) },
            &r2.to_string_lossy(),
        )
        .await
        .unwrap();
    assert!(app_frames_of(&c2.workspace_store.get("ws-1").await.unwrap()).is_empty());
}

/// ts: 3d: a route written after a scaffold in the same turn is placed once the turn resets
#[tokio::test]
async fn route_written_after_scaffold_placed_once_turn_resets() {
    let mock_snap = DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: Vec::new(),
        candidates: vec![DesignAppCandidate {
            app_root: "design-app".to_owned(),
            framework: Some(FrameworkId::Vite),
            framework_label: "Vite".to_owned(),
            script: Some("dev".to_owned()),
            name: None,
            mock: Some(true),
        }],
        chosen: Vec::new(),
    };
    let mock_data = written_route_data(Some(&mock_snap), None);
    let scaffolded = Arc::new(AtomicBool::new(false));
    let loads = Arc::new(AtomicUsize::new(0));
    let sc_cb = Arc::clone(&scaffolded);
    let l_cb = Arc::clone(&loads);
    let turn = create_written_route_turn(
        Arc::new(move || {
            l_cb.fetch_add(1, Ordering::AcqRel);
            let ready = sc_cb.load(Ordering::Acquire);
            let d = if ready { mock_data.clone() } else { written_route_data(None, None) };
            Box::pin(async move { d })
        }),
        None,
    );
    assert_eq!(turn.route_for("notes/todo.tsx").await, None);
    scaffolded.store(true, Ordering::Release);
    assert_eq!(turn.route_for("design-app/src/routes/settings.tsx").await, None, "the turn's first read is kept");
    turn.reset().await;
    assert_eq!(
        turn.route_for("design-app/src/routes/settings.tsx").await,
        Some(WrittenAppRoute::new("design-app", "/settings"))
    );
    assert_eq!(loads.load(Ordering::Acquire), 2);
}

/// ts: routeWrittenFile sends design/*.html to inspectPage only and route files to placeRoute only
#[test]
fn route_written_file_dispatches_html_to_inspect_and_routes_to_place() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let c1 = Arc::clone(&calls);
    let c2 = Arc::clone(&calls);
    let mut inspect = move |file: String| c1.lock().unwrap().push(format!("inspect {file}"));
    let mut place = move |file: String| c2.lock().unwrap().push(format!("route {file}"));
    route_written_file(
        "write_file",
        Some(&wrote_file("design-app/src/routes/settings.tsx", "written")),
        RouteWrittenFileSinks {
            inspect_page: Some(&mut inspect),
            place_route: Some(&mut place),
            place_component: None,
        },
    );
    route_written_file(
        "write_file",
        Some(&wrote_file("design/home.html", "written")),
        RouteWrittenFileSinks {
            inspect_page: Some(&mut inspect),
            place_route: Some(&mut place),
            place_component: None,
        },
    );
    route_written_file(
        "edit_file",
        Some(&wrote_file("design/about.html", "edited")),
        RouteWrittenFileSinks {
            inspect_page: Some(&mut inspect),
            place_route: Some(&mut place),
            place_component: None,
        },
    );
    route_written_file(
        "write_file",
        Some(&wrote_file("notes/todo.md", "written")),
        RouteWrittenFileSinks { inspect_page: Some(&mut inspect), place_route: None, place_component: None },
    );
    route_written_file(
        "read_file",
        Some(&wrote_file("design/home.html", "written")),
        RouteWrittenFileSinks {
            inspect_page: Some(&mut inspect),
            place_route: Some(&mut place),
            place_component: None,
        },
    );
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["route design-app/src/routes/settings.tsx", "inspect design/home.html", "inspect design/about.html"]
    );
}

/// ts: editing a design/ page a manually placed file frame shows attaches a check report and places nothing; one no frame shows gets none
#[tokio::test]
async fn editing_manually_placed_design_page_attaches_report_only_when_frame_shown() {
    let mut home = DesignFrame::new("f-home", DesignFrameKind::File, "Home", "page-1");
    home.path = Some("design/home.html".to_owned());
    home.w = 1280.0;
    home.h = 800.0;
    home.created_by = DesignAuthor::Person;
    let doc = canvas(vec![home]);

    let mut inspected: Vec<String> = Vec::new();
    let mut reports: Vec<(String, String)> = Vec::new();
    let mut placed: Vec<String> = Vec::new();
    let mut inspect_sink = |file: String| {
        inspected.push(file.clone());
        if let Some(frame) = frame_showing_design_page(&doc, &file, Some("page-1")) {
            reports.push((file, frame.id.clone()));
        }
    };
    let mut place_sink = |file: String| placed.push(file);

    route_written_file(
        "edit_file",
        Some(&wrote_file("design/home.html", "edited")),
        RouteWrittenFileSinks {
            inspect_page: Some(&mut inspect_sink),
            place_route: Some(&mut place_sink),
            place_component: None,
        },
    );
    route_written_file(
        "write_file",
        Some(&wrote_file("design/other.html", "written")),
        RouteWrittenFileSinks {
            inspect_page: Some(&mut inspect_sink),
            place_route: Some(&mut place_sink),
            place_component: None,
        },
    );
    assert_eq!(inspected, vec!["design/home.html", "design/other.html"]);
    assert_eq!(reports, vec![("design/home.html".to_owned(), "f-home".to_owned())]);
    assert!(placed.is_empty(), "nothing lands");
    let frame_ids: Vec<&str> = doc.frames.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(frame_ids, vec!["f-home"]);
}

/// ts: 5c: a written src/routes/pricing-v2.tsx with /pricing on the turn's page lands right of it in its set, labelled v2
#[tokio::test]
async fn direction_v2_joins_original_set_labelled_v2() {
    let (_dir, _root, canvases, _) = workspace_with(&[]).await;
    canvases
        .store
        .update(
            "chat-1",
            |mut doc| {
                doc.frames.push(live_frame("original", "/pricing", "design-app", "page-1", None));
                doc
            },
            ChatUpdateOptions::default(),
        )
        .await
        .unwrap();
    let snap = DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: Vec::new(),
        candidates: vec![DesignAppCandidate {
            app_root: "design-app".to_owned(),
            framework: Some(FrameworkId::Vite),
            framework_label: "Vite".to_owned(),
            script: None,
            name: None,
            mock: Some(true),
        }],
        chosen: Vec::new(),
    };
    let data = written_route_data(Some(&snap), None);
    assert_eq!(
        write_routes(&canvases, &["design-app/src/routes/pricing-v2.tsx"], Some(data), None, None, None).await,
        vec![vec![1280]]
    );
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    let original = doc.frames.iter().find(|f| f.id == "original").unwrap();
    let v2 = placed_route(&doc, "/pricing-v2");
    assert_eq!(v2.variant_of.as_deref(), Some("original"));
    assert_eq!(v2.label.as_deref(), Some("v2"));
    assert_eq!(v2.created_by, DesignAuthor::Aiden);
    assert_eq!((v2.x, v2.y), (original.x + original.w + 64.0, original.y));
    assert!(original.group_id.is_some(), "the original is grouped now");
    assert_eq!(v2.group_id, original.group_id);
}

/// ts: 5c: with /pricing locked, or on another page only, a written /pricing-v2 lands as a plain frame
#[test]
fn direction_v2_with_locked_or_other_page_original_lands_plain() {
    for original in
        [live_frame("o", "/pricing", ".", "page-1", Some(true)), live_frame("o", "/pricing", ".", "page-2", None)]
    {
        let mut doc = canvas(vec![original]);
        doc.pages.push(DesignPage { id: "page-2".to_owned(), name: "Two".to_owned(), named_for: None });
        let id_gen = ids();
        let res = place_written_app_routes(
            &doc,
            &[WrittenAppRoute::new(".", "/pricing-v2")],
            || id_gen(),
            &on_page("page-1"),
        );
        assert_eq!(res.placed_ids.len(), 1, "the route is never lost");
        let v2 = placed_route(&res.doc, "/pricing-v2");
        assert_eq!(v2.page_id, "page-1");
        assert_eq!(v2.variant_of, None);
        assert_eq!(v2.group_id, None);
        assert_eq!(v2.label, None);
        assert_eq!(res.doc.frames.iter().filter(|f| f.kind == DesignFrameKind::Group).count(), 0);
    }
}

/// ts: 5c: a written /pricing-v2 for another app root isn't joined
#[test]
fn direction_v2_for_another_app_root_not_joined() {
    let doc = canvas(vec![live_frame("o", "/pricing", ".", "page-1", None)]);
    let id_gen = ids();
    let res = place_written_app_routes(
        &doc,
        &[WrittenAppRoute::new("apps/admin", "/pricing-v2")],
        || id_gen(),
        &on_page("page-1"),
    );
    let v2 = placed_route(&res.doc, "/pricing-v2");
    assert_eq!(v2.app_root.as_deref(), Some("apps/admin"));
    assert_eq!(v2.variant_of, None);
    assert_eq!(v2.group_id, None);
}

/// ts: 5c: three written directions in one turn land v2, v3, v4 in order in one group
#[test]
fn three_written_directions_land_in_order_in_one_group() {
    let doc = canvas(vec![live_frame("o", "/pricing", ".", "page-1", None)]);
    let id_gen = ids();
    let res = place_written_app_routes(
        &doc,
        &[
            WrittenAppRoute::new(".", "/pricing-v2"),
            WrittenAppRoute::new(".", "/pricing-v3"),
            WrittenAppRoute::new(".", "/pricing-v4"),
        ],
        || id_gen(),
        &on_page("page-1"),
    );
    assert_eq!(res.placed_ids.len(), 3);
    let dirs = [
        placed_route(&res.doc, "/pricing-v2"),
        placed_route(&res.doc, "/pricing-v3"),
        placed_route(&res.doc, "/pricing-v4"),
    ];
    let labels: Vec<Option<&str>> = dirs.iter().map(|f| f.label.as_deref()).collect();
    assert_eq!(labels, vec![Some("v2"), Some("v3"), Some("v4")]);
    assert!(dirs.iter().all(|f| f.variant_of.as_deref() == Some("o")));
    for i in 1..dirs.len() {
        assert_eq!(dirs[i].x, dirs[i - 1].x + dirs[i - 1].w + 64.0, "v{} is right of v{}", i + 2, i + 1);
    }
    let groups: Vec<&DesignFrame> = res.doc.frames.iter().filter(|f| f.kind == DesignFrameKind::Group).collect();
    assert_eq!(groups.len(), 1);
    let orig = res.doc.frames.iter().find(|f| f.id == "o").unwrap();
    assert_eq!(orig.group_id.as_deref(), Some(groups[0].id.as_str()));
    assert!(dirs.iter().all(|f| f.group_id.as_deref() == Some(groups[0].id.as_str())));
}

/// ts: 5c: a written /pricing-v3 with only /pricing-v2 on the page lands as a plain frame, not under the copy
#[test]
fn direction_v3_with_only_v2_on_page_lands_plain() {
    let doc = canvas(vec![live_frame("copy", "/pricing-v2", ".", "page-1", None)]);
    let id_gen = ids();
    let res =
        place_written_app_routes(&doc, &[WrittenAppRoute::new(".", "/pricing-v3")], || id_gen(), &on_page("page-1"));
    let v3 = placed_route(&res.doc, "/pricing-v3");
    assert_eq!(v3.variant_of, None);
    assert_eq!(v3.group_id, None);
    assert_eq!(v3.label, None);
}

/// ts: 6a (S399, S410, M7): placeWrittenComponentCards places newly exported cards once, groups multi-export files, and skips removedComponentCards
#[test]
fn place_written_component_cards_places_groups_and_skips_removed() {
    let base = canvas(Vec::new());
    let gen1 = ids();
    let first = place_written_component_cards(
        &base,
        &[
            WrittenComponentCard {
                app_root: ".".to_owned(),
                component_file: "src/Button.canvas.tsx".to_owned(),
                export_name: "Primary".to_owned(),
                title: None,
                group_title: Some("Buttons".to_owned()),
                width: None,
                height: None,
                even_if_removed: false,
            },
            WrittenComponentCard {
                app_root: ".".to_owned(),
                component_file: "src/Button.canvas.tsx".to_owned(),
                export_name: "Secondary".to_owned(),
                title: None,
                group_title: Some("Buttons".to_owned()),
                width: None,
                height: None,
                even_if_removed: false,
            },
        ],
        || gen1(),
        None,
    );
    assert_eq!(first.placed_ids.len(), 2);
    assert_eq!(first.doc.frames.iter().filter(|f| f.kind == DesignFrameKind::Group).count(), 1);

    let gen2 = ids();
    let second = place_written_component_cards(
        &first.doc,
        &[WrittenComponentCard {
            app_root: ".".to_owned(),
            component_file: "src/Button.canvas.tsx".to_owned(),
            export_name: "Primary".to_owned(),
            title: None,
            group_title: None,
            width: None,
            height: None,
            even_if_removed: false,
        }],
        || gen2(),
        None,
    );
    assert_eq!(second.placed_ids.len(), 0);

    let mut with_removed = base.clone();
    with_removed.removed_component_cards = Some(vec![component_card_key(".", "src/Button.canvas.tsx", "Secondary")]);
    let gen3 = ids();
    let third = place_written_component_cards(
        &with_removed,
        &[
            WrittenComponentCard {
                app_root: ".".to_owned(),
                component_file: "src/Button.canvas.tsx".to_owned(),
                export_name: "Primary".to_owned(),
                title: None,
                group_title: None,
                width: None,
                height: None,
                even_if_removed: false,
            },
            WrittenComponentCard {
                app_root: ".".to_owned(),
                component_file: "src/Button.canvas.tsx".to_owned(),
                export_name: "Secondary".to_owned(),
                title: None,
                group_title: None,
                width: None,
                height: None,
                even_if_removed: false,
            },
        ],
        || gen3(),
        None,
    );
    assert_eq!(third.placed_ids.len(), 1);
    assert_eq!(
        third.doc.frames.iter().find(|f| f.id == third.placed_ids[0]).unwrap().export_name.as_deref(),
        Some("Primary")
    );
}

#[tokio::test]
async fn design_pages_on_entry_trait_hook_runs_real_entry_service() {
    let (_dir, workspace_root, canvases, _) = workspace_with(&[]).await;
    let h = live_entry(&canvases, LiveEntryOpts::default());
    let mut chat_obj = Object::new();
    chat_obj.insert("id".to_owned(), Value::String("chat-1".into()));
    chat_obj.insert("title".to_owned(), Value::String("Trait Entry".into()));
    chat_obj.insert("messages".to_owned(), Value::Array(wrote(&["app/pricing/page.tsx"])));
    let hook: &dyn DesignPagesOnEntry = &h.service;
    hook.on_entry(&chat_obj, &workspace_root.to_string_lossy()).unwrap();
    let doc = canvases.workspace_store.get("ws-1").await.unwrap();
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(app_frames_of(&doc), vec![(Some(".".to_owned()), Some("/pricing".to_owned()), "page-1".to_owned())]);
}

#[tokio::test]
async fn pending_entries_wait_does_not_hang_when_tracked_future_is_dropped() {
    use std::time::Duration;

    let pending = PendingEntries::new();
    let timed =
        tokio::time::timeout(Duration::from_millis(10), pending.track("chat-drop", std::future::pending::<()>())).await;
    assert!(timed.is_err(), "tracked entry was dropped mid-flight");

    tokio::time::timeout(Duration::from_secs(1), pending.wait("chat-drop"))
        .await
        .expect("PendingEntries::wait hung after tracked future was dropped");
}
