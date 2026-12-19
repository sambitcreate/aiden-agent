//! Shared test harness for `main/handlers/design-canvas.test.ts` ports.

#![allow(dead_code, clippy::too_many_arguments)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::store::{
    ChatCanvasesStoreBackend, DesignCanvasSaveResult, DesignCanvasStoreError, DesignCanvasStoreOptions, SaveOptions,
    StoreWriteJsonFn, UpdateOptions,
};
use aiden_design_canvas::canvas_store::views::DesignCanvasViewsOptions;
use aiden_design_canvas::canvas_tools::app_page_ledger::{PageFileLedger, PageFileOutcome};
use aiden_design_canvas::canvas_tools::handlers::support::{
    AppFrameRegistry, AppFrameRegistryOptions, BoxFuture, ComponentSnapshotQueue, DesignAppFrameErrors,
    DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus, DesignRefusedWorkspaces, HandlerAppCandidate,
    HandlerAppStatus, HandlerAppsSnapshot,
};
use aiden_design_canvas::canvas_tools::handlers::{
    AppFramesDeps, AppRenderRequest, CaptureImage, CaptureRect, CaptureWindow, DesignCanvasChat, DesignCanvasEvent,
    DesignCanvasHandlerDeps, DesignCanvasIpcRegistry, DesignMdDeps, DesignWorkspacePermission, ExportRenderRequest,
    FileWatcherDeps, FocusRequest, HandlerComponentDiscovery, PageFsOverrides, PickFileOptions, SaveFileOptions,
    StylesWatchDeps, WorkspaceAccess, register_design_canvas_handlers,
};
use aiden_design_canvas::canvas_tools::runtime_support::{
    DesignCanvasStore, DesignCanvasUpdated, DesignCanvasViews, DesignChatCanvases, DesignChatCanvasesOptions,
    DesignGrantRegistry, persisted_chat_workspace_id,
};
use aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT;
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use serde_json::{Value, json};
use uuid::Uuid;

pub const VALID_DESIGN_MD: &str = r##"---
colors:
  primary: "#2563EB"
  surface: "#FFFFFF"
  ink: "#0F172A"
rounded:
  md: "8px"
spacing:
  md: "16px"
typography:
  heading:
    fontFamily: "Inter, sans-serif"
    fontSize: "24px"
    fontWeight: "600"
  body:
    fontFamily: "Inter, sans-serif"
    fontSize: "14px"
    fontWeight: "400"
components:
  Button:
    backgroundColor: "{colors.primary}"
    color: "{colors.surface}"
    rounded: "{rounded.md}"
---

## Overview

Clean, readable interface with generous whitespace and clear hierarchy.

## Do's and Don'ts

Do keep primary actions high contrast. Don't mix competing accent hues.
"##;

pub struct TempDirGuard {
    pub path: PathBuf,
}

impl TempDirGuard {
    pub fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aiden-dc-h-{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create tempdir");
        let canon = fs::canonicalize(&dir).unwrap_or(dir);
        Self { path: canon }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn write_rel(root: &Path, rel: &str, contents: impl AsRef<[u8]>) -> PathBuf {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("mkdir parent");
    }
    fs::write(&full, contents).expect("write file");
    full
}

pub fn make_chat(id: &str, ws: Option<&str>, design_mode: bool) -> DesignCanvasChat {
    DesignCanvasChat { id: id.to_owned(), workspace_id: ws.map(str::to_owned), design_mode, bot_id: None, owner: None }
}

pub fn make_app_frame(id: &str, app_root: &str, route: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, route, "page-1");
    f.app_root = Some(app_root.to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(APP_DEFAULT_VIEWPORT);
    f.scale = Some(0.5);
    f.w = 640.0;
    f.h = 400.0;
    f.created_by = DesignAuthor::Person;
    f
}

pub fn make_file_frame(id: &str, path: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, "Page", "page-1");
    f.path = Some(path.to_owned());
    f.w = 800.0;
    f.h = 600.0;
    f.created_by = DesignAuthor::Person;
    f
}

pub fn make_artifact_frame(id: &str, media_id: &str, chat_id: Option<&str>) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Artifact, "Visual", "page-1");
    f.media_id = Some(media_id.to_owned());
    f.chat_id = chat_id.map(str::to_owned);
    f.w = 640.0;
    f.h = 480.0;
    f.created_by = DesignAuthor::Person;
    f
}

pub fn canvas_with_frames(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

/// Recording file watcher for tests.
#[derive(Clone, Default)]
pub struct RecordingFileWatcher {
    pub sets: Arc<Mutex<Vec<(String, PathBuf, Vec<String>)>>>,
    pub clears: Arc<Mutex<Vec<String>>>,
    pub own_writes: Arc<Mutex<Vec<(String, String, bool)>>>,
}

impl FileWatcherDeps for RecordingFileWatcher {
    fn set(&self, chat_id: &str, root: &Path, paths: Vec<String>) -> BoxFuture<'static, ()> {
        self.sets.lock().unwrap().push((chat_id.to_owned(), root.to_path_buf(), paths));
        Box::pin(async {})
    }

    fn clear(&self, chat_id: &str) {
        self.clears.lock().unwrap().push(chat_id.to_owned());
    }

    fn own_write(&self, chat_id: &str, rel_path: &str, _next: &str) -> Box<dyn FnOnce(bool) + Send> {
        let log = Arc::clone(&self.own_writes);
        let cid = chat_id.to_owned();
        let rel = rel_path.to_owned();
        Box::new(move |ok| {
            log.lock().unwrap().push((cid, rel, ok));
        })
    }
}

/// Recording styles watcher for tests.
#[derive(Clone, Default)]
pub struct RecordingStylesWatch {
    pub calls: Arc<Mutex<Vec<(String, String, u64, Vec<String>)>>>,
    pub clears: Arc<Mutex<Vec<String>>>,
    pub active: Arc<Mutex<HashMap<String, Vec<String>>>>,
    pub failed_roots: Arc<Mutex<Vec<String>>>,
    pub on_set: Arc<Mutex<Option<Arc<dyn Fn(&str, &str, u64, &[String]) -> BoxFuture<'static, ()> + Send + Sync>>>>,
}

impl StylesWatchDeps for RecordingStylesWatch {
    fn set(
        &self,
        chat_id: &str,
        workspace_id: &str,
        seq: u64,
        app_roots: Vec<String>,
    ) -> BoxFuture<'static, Vec<String>> {
        self.calls.lock().unwrap().push((chat_id.to_owned(), workspace_id.to_owned(), seq, app_roots.clone()));
        self.active.lock().unwrap().insert(chat_id.to_owned(), app_roots.clone());
        let hook = self.on_set.lock().unwrap().clone();
        let cid = chat_id.to_owned();
        let ws = workspace_id.to_owned();
        let failed = self.failed_roots.lock().unwrap().clone();
        Box::pin(async move {
            if let Some(h) = hook {
                h(&cid, &ws, seq, &app_roots).await;
            }
            failed
        })
    }

    fn clear_chat(&self, chat_id: &str) {
        self.clears.lock().unwrap().push(chat_id.to_owned());
        self.active.lock().unwrap().remove(chat_id);
    }
}

/// Sender reset registry mirroring `createSenderResets` (keyed per sender, idempotent replacement).
#[derive(Clone, Default)]
pub struct SenderResetHub {
    callbacks: Arc<Mutex<HashMap<String, HashMap<String, Arc<dyn Fn() + Send + Sync>>>>>,
}

impl SenderResetHub {
    pub fn register(&self, sender_id: &str, key: &str, cb: Box<dyn Fn() + Send + Sync>) {
        let arc: Arc<dyn Fn() + Send + Sync> = Arc::from(cb);
        self.callbacks.lock().unwrap().entry(sender_id.to_owned()).or_default().insert(key.to_owned(), arc);
    }

    pub fn reset(&self, sender_id: &str) {
        let cbs: Vec<Arc<dyn Fn() + Send + Sync>> = {
            let mut guard = self.callbacks.lock().unwrap();
            guard.remove(sender_id).map(|m| m.into_values().collect()).unwrap_or_default()
        };
        for cb in cbs {
            cb();
        }
    }

    pub fn callback_count(&self, sender_id: &str) -> usize {
        self.callbacks.lock().unwrap().get(sender_id).map_or(0, HashMap::len)
    }
}

/// Fake BrowserWindow for capture & copyImage tests.
pub struct FakeWindow {
    pub content_w: u32,
    pub content_h: u32,
    pub zoom: f64,
    pub image_override: Option<CaptureImage>,
    pub fail_capture: bool,
    pub captured_rects: Arc<Mutex<Vec<CaptureRect>>>,
}

impl FakeWindow {
    pub fn new(w: u32, h: u32) -> Arc<Self> {
        Arc::new(Self {
            content_w: w,
            content_h: h,
            zoom: 1.0,
            image_override: None,
            fail_capture: false,
            captured_rects: Arc::new(Mutex::new(Vec::new())),
        })
    }
}

impl CaptureWindow for FakeWindow {
    fn content_size(&self) -> (u32, u32) {
        (self.content_w, self.content_h)
    }

    fn zoom_factor(&self) -> f64 {
        self.zoom
    }

    fn capture_page(&self, rect: CaptureRect) -> BoxFuture<'static, Result<CaptureImage, String>> {
        self.captured_rects.lock().unwrap().push(rect);
        if self.fail_capture {
            return Box::pin(async { Err("window closed".to_owned()) });
        }
        let img = self.image_override.clone().unwrap_or_else(|| CaptureImage {
            width: rect.width.max(0) as u32,
            height: rect.height.max(0) as u32,
            empty: false,
            data_url: format!("data:image/png;base64,cap-{}x{}", rect.width, rect.height),
        });
        Box::pin(async move { Ok(img) })
    }
}

pub type BeforeUpdateTestHook = Arc<dyn Fn(&str, Option<&str>) -> BoxFuture<'static, ()> + Send + Sync>;
pub type WriteTestHook = Arc<dyn Fn(&Path, &str) -> Result<(), String> + Send + Sync>;

struct HookedCanvasStoreBackend {
    inner: Arc<DesignCanvasStore>,
    before_update: Arc<Mutex<Option<BeforeUpdateTestHook>>>,
}

impl ChatCanvasesStoreBackend for HookedCanvasStoreBackend {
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
        let hook = self.before_update.lock().unwrap().clone();
        Box::pin(async move {
            if let Some(h) = hook {
                h(workspace_id, Some(workspace_id)).await;
            }
            ChatCanvasesStoreBackend::update(self.inner.as_ref(), workspace_id, mutate, options).await
        })
    }

    fn update_if_v3<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, DesignCanvasStoreError>> {
        ChatCanvasesStoreBackend::update_if_v3(self.inner.as_ref(), workspace_id, mutate, options)
    }

    fn named_chats(&self, workspace_id: &str) -> Option<std::collections::HashSet<String>> {
        self.inner.named_chats(workspace_id)
    }

    fn consume_v2_backup_notice<'a>(
        &'a self,
        can_deliver: Option<Box<dyn Fn() -> BoxFuture<'a, bool> + Send + Sync + 'a>>,
    ) -> BoxFuture<'a, Result<Option<String>, DesignCanvasStoreError>> {
        Box::pin(self.inner.consume_v2_backup_notice(can_deliver))
    }
}

/// Flexible configurable fixture for all `designCanvas:*` handler tests.
pub struct HandlerFixture {
    pub _tmp: TempDirGuard,
    pub store_dir: PathBuf,
    pub workspace_dir: PathBuf,
    pub ipc: DesignCanvasIpcRegistry,
    pub enabled: Arc<AtomicBool>,
    pub live_enabled: Arc<AtomicBool>,
    pub chats: Arc<Mutex<HashMap<String, DesignCanvasChat>>>,
    pub roots: Arc<Mutex<HashMap<String, Option<PathBuf>>>>,
    pub permissions: Arc<Mutex<HashMap<String, DesignWorkspacePermission>>>,
    pub base_store: Arc<DesignCanvasStore>,
    pub store: Arc<DesignChatCanvases>,
    pub grants: Arc<DesignGrantRegistry>,
    pub views: DesignCanvasViews,
    pub refused: DesignRefusedWorkspaces,
    pub before_update_hook: Arc<Mutex<Option<BeforeUpdateTestHook>>>,
    pub write_hook: Arc<Mutex<Option<WriteTestHook>>>,
    pub broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>>,
    pub focuses: Arc<Mutex<Vec<FocusRequest>>>,
    pub watcher: RecordingFileWatcher,
    pub styles_watch: RecordingStylesWatch,
    pub resets: SenderResetHub,
    pub page_file_outcomes: Arc<Mutex<Vec<PageFileOutcome>>>,
    pub ledger: Option<Arc<PageFileLedger>>,
    pub app_frames_added: Arc<Mutex<Vec<i64>>>,
    pub point_used_log: Arc<Mutex<Vec<String>>>,
    pub drift_checked_log: Arc<Mutex<Vec<String>>>,
    pub direction_adopted_count: Arc<AtomicUsize>,
    pub clipboard_images: Arc<Mutex<Vec<CaptureImage>>>,
    pub pick_calls: Arc<Mutex<Vec<PickFileOptions>>>,
    pub save_calls: Arc<Mutex<Vec<SaveFileOptions>>>,
    pub render_calls: Arc<Mutex<Vec<ExportRenderRequest>>>,
    pub app_render_calls: Arc<Mutex<Vec<AppRenderRequest>>>,
    pub trashed_paths: Arc<Mutex<Vec<PathBuf>>>,
}

pub struct FixtureBuilder {
    pub enabled: bool,
    pub live_enabled: bool,
    pub chats: Vec<DesignCanvasChat>,
    pub marker_hook: Option<StoreWriteJsonFn>,
    pub on_broadcast: Option<Arc<dyn Fn(&DesignCanvasUpdated) + Send + Sync>>,
    pub window: Option<Arc<dyn CaptureWindow>>,
    pub with_clipboard: bool,
    pub pick_result: Arc<Mutex<Option<PathBuf>>>,
    pub save_result: Arc<Mutex<Option<PathBuf>>>,
    pub render_bytes: Arc<Mutex<Result<Vec<u8>, String>>>,
    pub app_render_bytes: Arc<Mutex<Result<Vec<u8>, String>>>,
    pub artifact_previews: Arc<Mutex<HashMap<(String, String), String>>>,
    pub artifact_preview_themes: Arc<Mutex<Vec<Option<Value>>>>,
    pub artifact_htmls: Arc<Mutex<HashMap<(String, String), String>>>,
    pub artifact_titles: Arc<Mutex<HashMap<(String, String), String>>>,
    pub export_artifact_result: Arc<Mutex<Result<bool, String>>>,
    pub export_artifact_calls: Arc<Mutex<Vec<(String, String)>>>,
    pub design_md_enabled: Option<Arc<AtomicBool>>,
    pub design_md_app_roots: Option<Arc<dyn Fn(&Path) -> BoxFuture<'static, Vec<String>> + Send + Sync>>,
    pub with_app_frames: bool,
    pub registry: Option<AppFrameRegistry>,
    pub clear_settled: Option<Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>>,
    pub apps_snapshot: Option<Arc<dyn Fn(String) -> BoxFuture<'static, HandlerAppsSnapshot> + Send + Sync>>,
    pub app_for_origin: Option<Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>>,
    pub app_routes: Option<Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>>,
    pub boards_snapshot: Option<Arc<dyn Fn(String) -> BoxFuture<'static, DesignBoardSnapshot> + Send + Sync>>,
    pub board_for_origin: Option<Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>>,
    pub component_snapshots: Option<ComponentSnapshotQueue>,
    pub effective_app_scheme: Option<Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>>,
    pub discover_components:
        Option<Arc<dyn Fn(PathBuf, String) -> BoxFuture<'static, HandlerComponentDiscovery> + Send + Sync>>,
    pub errors: Option<Arc<Mutex<DesignAppFrameErrors>>>,
    pub with_trash: bool,
    pub custom_trash: Option<Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<(), String>> + Send + Sync>>,
    pub with_render_app: bool,
    pub with_styles_watch: bool,
    pub with_drift_cb: bool,
    pub sender_window_shown: Option<
        Arc<
            dyn Fn(&DesignCanvasEvent, Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() -> bool + Send + Sync>
                + Send
                + Sync,
        >,
    >,
    pub track_background_work: Option<Arc<dyn Fn(BoxFuture<'static, ()>) -> BoxFuture<'static, ()> + Send + Sync>>,
    pub page_fs: Option<PageFsOverrides>,
    pub default_permission: DesignWorkspacePermission,
    pub pre_populate_store: Option<Box<dyn FnOnce(&Path)>>,
    pub on_get_chat: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub on_workspace_root:
        Option<Arc<dyn Fn(&DesignCanvasChat) -> BoxFuture<'static, Option<Option<PathBuf>>> + Send + Sync>>,
    pub id_prefix: Option<String>,
}

impl Default for FixtureBuilder {
    fn default() -> Self {
        Self {
            enabled: true,
            live_enabled: true,
            chats: vec![make_chat("chat-1", Some("ws-1"), true)],
            marker_hook: None,
            on_broadcast: None,
            window: Some(FakeWindow::new(1200, 800)),
            with_clipboard: true,
            pick_result: Arc::new(Mutex::new(None)),
            save_result: Arc::new(Mutex::new(None)),
            render_bytes: Arc::new(Mutex::new(Ok(b"PNG-DATA".to_vec()))),
            app_render_bytes: Arc::new(Mutex::new(Ok(b"APP-PNG".to_vec()))),
            artifact_previews: Arc::new(Mutex::new(HashMap::new())),
            artifact_preview_themes: Arc::new(Mutex::new(Vec::new())),
            artifact_htmls: Arc::new(Mutex::new(HashMap::new())),
            artifact_titles: Arc::new(Mutex::new(HashMap::new())),
            export_artifact_result: Arc::new(Mutex::new(Ok(true))),
            export_artifact_calls: Arc::new(Mutex::new(Vec::new())),
            design_md_enabled: Some(Arc::new(AtomicBool::new(true))),
            design_md_app_roots: None,
            with_app_frames: true,
            registry: Some(AppFrameRegistry::new(AppFrameRegistryOptions::default())),
            clear_settled: None,
            apps_snapshot: None,
            app_for_origin: None,
            app_routes: None,
            boards_snapshot: None,
            board_for_origin: None,
            component_snapshots: None,
            effective_app_scheme: None,
            discover_components: None,
            errors: None,
            with_trash: true,
            custom_trash: None,
            with_render_app: true,
            with_styles_watch: true,
            with_drift_cb: true,
            sender_window_shown: None,
            track_background_work: None,
            page_fs: None,
            default_permission: DesignWorkspacePermission::ReadWrite,
            pre_populate_store: None,
            on_get_chat: None,
            on_workspace_root: None,
            id_prefix: Some("f".to_owned()),
        }
    }
}

impl FixtureBuilder {
    pub fn build(self) -> HandlerFixture {
        let tmp = TempDirGuard::new("fix");
        let store_dir = tmp.path.join("design-canvases");
        let workspace_dir = tmp.path.join("workspace");
        fs::create_dir_all(&store_dir).expect("mkdir store");
        fs::create_dir_all(&workspace_dir).expect("mkdir workspace");
        if let Some(pre) = self.pre_populate_store {
            pre(&store_dir);
        }

        let enabled = Arc::new(AtomicBool::new(self.enabled));
        let live_enabled = Arc::new(AtomicBool::new(self.live_enabled));
        let chats_map: HashMap<String, DesignCanvasChat> = self.chats.into_iter().map(|c| (c.id.clone(), c)).collect();
        let chats = Arc::new(Mutex::new(chats_map));
        let roots: Arc<Mutex<HashMap<String, Option<PathBuf>>>> = Arc::new(Mutex::new(HashMap::new()));
        let permissions: Arc<Mutex<HashMap<String, DesignWorkspacePermission>>> = Arc::new(Mutex::new(HashMap::new()));
        {
            let cguard = chats.lock().unwrap();
            let mut rguard = roots.lock().unwrap();
            let mut pguard = permissions.lock().unwrap();
            for chat in cguard.values() {
                let ws = persisted_chat_workspace_id(chat.workspace_id.as_deref());
                rguard.entry(ws.clone()).or_insert_with(|| Some(workspace_dir.clone()));
                pguard.entry(ws).or_insert(self.default_permission);
            }
        }

        let before_update_hook: Arc<Mutex<Option<BeforeUpdateTestHook>>> = Arc::new(Mutex::new(None));
        let write_hook: Arc<Mutex<Option<WriteTestHook>>> = Arc::new(Mutex::new(None));
        let write_hook_c = Arc::clone(&write_hook);
        let store_root_for_opts = store_dir.clone();
        let base_store = Arc::new(DesignCanvasStore::new(DesignCanvasStoreOptions {
            root: Arc::new(move || store_root_for_opts.clone()),
            write_json: Some(Arc::new(move |path: PathBuf, val: aiden_json::Value| {
                let hook = write_hook_c.lock().unwrap().clone();
                Box::pin(async move {
                    let text = aiden_json::to_string_pretty(&val);
                    if let Some(h) = hook {
                        h(&path, &text)?;
                    }
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::write(&path, text).map_err(|e| e.to_string())
                })
            })),
            write_marker_json: self.marker_hook,
            max_document_bytes: None,
        }));
        let backend = Arc::new(HookedCanvasStoreBackend {
            inner: Arc::clone(&base_store),
            before_update: Arc::clone(&before_update_hook),
        });
        let chats_for_ws = Arc::clone(&chats);
        let store = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: backend,
            workspace_id_of: Arc::new(move |cid: String| {
                let ws = chats_for_ws
                    .lock()
                    .unwrap()
                    .get(&cid)
                    .map(|c| persisted_chat_workspace_id(c.workspace_id.as_deref()));
                Box::pin(async move { ws })
            }),
            workspace_exists: None,
            chat_is_live: None,
        }));

        let grants = Arc::new(DesignGrantRegistry::new());
        let views = DesignCanvasViews::new(DesignCanvasViewsOptions::default());
        let refused = DesignRefusedWorkspaces::new();
        let broadcasts = Arc::new(Mutex::new(Vec::new()));
        let focuses = Arc::new(Mutex::new(Vec::new()));
        let watcher = RecordingFileWatcher::default();
        let styles_watch = RecordingStylesWatch::default();
        let resets = SenderResetHub::default();
        let page_file_outcomes = Arc::new(Mutex::new(Vec::new()));
        let app_frames_added = Arc::new(Mutex::new(Vec::new()));
        let point_used_log = Arc::new(Mutex::new(Vec::new()));
        let drift_checked_log = Arc::new(Mutex::new(Vec::new()));
        let direction_adopted_count = Arc::new(AtomicUsize::new(0));
        let clipboard_images = Arc::new(Mutex::new(Vec::new()));
        let pick_calls = Arc::new(Mutex::new(Vec::new()));
        let save_calls = Arc::new(Mutex::new(Vec::new()));
        let render_calls = Arc::new(Mutex::new(Vec::new()));
        let app_render_calls = Arc::new(Mutex::new(Vec::new()));
        let trashed_paths = Arc::new(Mutex::new(Vec::new()));

        let ipc = DesignCanvasIpcRegistry::new();

        let en_c = Arc::clone(&enabled);
        let bc_c = Arc::clone(&broadcasts);
        let chats_c = Arc::clone(&chats);
        let on_get_chat = self.on_get_chat;
        let roots_c = Arc::clone(&roots);
        let on_ws_root = self.on_workspace_root;
        let roots_acc = Arc::clone(&roots);
        let perms_acc = Arc::clone(&permissions);
        let default_perm = self.default_permission;
        let focuses_c = Arc::clone(&focuses);
        let resets_c = resets.clone();
        let pick_calls_c = Arc::clone(&pick_calls);
        let pick_res_c = Arc::clone(&self.pick_result);
        let save_calls_c = Arc::clone(&save_calls);
        let save_res_c = Arc::clone(&self.save_result);
        let render_calls_c = Arc::clone(&render_calls);
        let render_bytes_c = Arc::clone(&self.render_bytes);
        let previews_c = Arc::clone(&self.artifact_previews);
        let preview_themes_c = Arc::clone(&self.artifact_preview_themes);
        let htmls_c = Arc::clone(&self.artifact_htmls);
        let titles_c = Arc::clone(&self.artifact_titles);
        let exp_art_res_c = Arc::clone(&self.export_artifact_result);
        let exp_art_calls_c = Arc::clone(&self.export_artifact_calls);
        let win_opt = self.window;
        let clip_c = Arc::clone(&clipboard_images);

        let id_seq = Arc::new(AtomicUsize::new(0));
        let id_prefix = self.id_prefix;
        let new_id: Option<Arc<dyn Fn() -> String + Send + Sync>> = id_prefix.map(|prefix| {
            let seq = Arc::clone(&id_seq);
            Arc::new(move || {
                let n = seq.fetch_add(1, Ordering::SeqCst) + 1;
                format!("{prefix}-{n}")
            }) as Arc<dyn Fn() -> String + Send + Sync>
        });

        let design_md = self.design_md_enabled.map(|flag| DesignMdDeps {
            enabled: Arc::new(move || flag.load(Ordering::SeqCst)),
            reader: None,
            app_roots: self.design_md_app_roots,
        });

        let app_frames = if self.with_app_frames {
            let le = Arc::clone(&live_enabled);
            let reg = self.registry;
            let app_render_calls_c = Arc::clone(&app_render_calls);
            let app_render_bytes_c = Arc::clone(&self.app_render_bytes);
            let render_app = if self.with_render_app {
                Some(Arc::new(move |req: AppRenderRequest| {
                    app_render_calls_c.lock().unwrap().push(req);
                    let res = app_render_bytes_c.lock().unwrap().clone();
                    Box::pin(async move { res }) as BoxFuture<'static, Result<Vec<u8>, String>>
                })
                    as Arc<dyn Fn(AppRenderRequest) -> BoxFuture<'static, Result<Vec<u8>, String>> + Send + Sync>)
            } else {
                None
            };
            let apps_snapshot = self.apps_snapshot.unwrap_or_else(|| {
                Arc::new(|ws_id: String| {
                    Box::pin(async move {
                        HandlerAppsSnapshot {
                            workspace_id: ws_id,
                            target: "single".to_owned(),
                            apps: Vec::new(),
                            candidates: vec![HandlerAppCandidate {
                                app_root: ".".to_owned(),
                                name: None,
                                framework: Some("tanstack-router".to_owned()),
                                framework_label: "TanStack Router".to_owned(),
                                mock: false,
                            }],
                            chosen: Vec::new(),
                        }
                    })
                })
            });
            let app_for_origin = self.app_for_origin.unwrap_or_else(|| Arc::new(|_| None));
            let trash = if self.with_trash {
                if let Some(custom) = self.custom_trash {
                    Some(custom)
                } else {
                    let tp = Arc::clone(&trashed_paths);
                    Some(Arc::new(move |abs: PathBuf| {
                        let tp = Arc::clone(&tp);
                        Box::pin(async move {
                            tp.lock().unwrap().push(abs.clone());
                            fs::remove_file(&abs).map_err(|e| e.to_string())
                        }) as BoxFuture<'static, Result<(), String>>
                    })
                        as Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<(), String>> + Send + Sync>)
                }
            } else {
                None
            };
            let pfo = Arc::clone(&page_file_outcomes);
            let afa = Arc::clone(&app_frames_added);
            let pul = Arc::clone(&point_used_log);
            let dcl = Arc::clone(&drift_checked_log);
            let dac = Arc::clone(&direction_adopted_count);

            Some(AppFramesDeps {
                enabled: Arc::new(move || le.load(Ordering::SeqCst)),
                registry: Arc::new(move || reg.clone()),
                clear_settled: self.clear_settled,
                render_app,
                apps_snapshot,
                app_for_origin,
                app_routes: self.app_routes,
                boards_snapshot: self.boards_snapshot,
                board_for_origin: self.board_for_origin,
                component_snapshots: self.component_snapshots,
                effective_app_scheme: self.effective_app_scheme,
                discover_components: self.discover_components,
                on_app_frame_added: Some(Arc::new(move |w| afa.lock().unwrap().push(w))),
                on_point_used: Some(Arc::new(move |a| pul.lock().unwrap().push(a.to_owned()))),
                on_drift_checked: if self.with_drift_cb {
                    Some(Arc::new(move |b| dcl.lock().unwrap().push(b.to_owned())))
                } else {
                    None
                },
                errors: self.errors,
                trash,
                broadcast_page_file: Some(Arc::new(move |o| pfo.lock().unwrap().push(o))),
                on_direction_adopted: Some(Arc::new(move || {
                    dac.fetch_add(1, Ordering::SeqCst);
                })),
            })
        } else {
            None
        };

        let on_broadcast = self.on_broadcast;
        let deps = DesignCanvasHandlerDeps {
            enabled: Arc::new(move || en_c.load(Ordering::SeqCst)),
            store: Arc::clone(&store),
            broadcast: Arc::new(move |u| {
                if let Some(ref hook) = on_broadcast {
                    hook(&u);
                }
                bc_c.lock().unwrap().push(u);
            }),
            get_chat: Arc::new(move |cid| {
                if let Some(ref hook) = on_get_chat {
                    hook(&cid);
                }
                let chat = chats_c.lock().unwrap().get(&cid).cloned();
                Box::pin(async move { chat })
            }),
            grants: Arc::clone(&grants),
            views: views.clone(),
            when_sender_resets: Some(Arc::new(move |ev, key, cb| {
                if let Some(ref sid) = ev.sender_id {
                    resets_c.register(sid, key, cb);
                }
            })),
            refused_workspaces: Some(refused.clone()),
            styles_watch: if self.with_styles_watch { Some(Arc::new(styles_watch.clone())) } else { None },
            sender_window_shown: self.sender_window_shown,
            send_focus: Some(Arc::new(move |_ev, req| focuses_c.lock().unwrap().push(req))),
            workspace_root: Arc::new(move |chat| {
                let roots_c = Arc::clone(&roots_c);
                let hook = on_ws_root.clone();
                Box::pin(async move {
                    if let Some(h) = hook
                        && let Some(override_root) = h(&chat).await
                    {
                        return override_root;
                    }
                    let ws = persisted_chat_workspace_id(chat.workspace_id.as_deref());
                    roots_c.lock().unwrap().get(&ws).cloned().flatten()
                })
            }),
            window_for: Arc::new(move |_ev| win_opt.clone()),
            write_clipboard_image: if self.with_clipboard {
                Some(Arc::new(move |img| clip_c.lock().unwrap().push(img)))
            } else {
                None
            },
            watcher: Arc::new(watcher.clone()),
            pick_file: Arc::new(move |_ev, opts| {
                pick_calls_c.lock().unwrap().push(opts);
                let res = pick_res_c.lock().unwrap().clone();
                Box::pin(async move { res })
            }),
            save_file: Arc::new(move |_ev, opts| {
                save_calls_c.lock().unwrap().push(opts);
                let res = save_res_c.lock().unwrap().clone();
                Box::pin(async move { res })
            }),
            render_frame: Arc::new(move |req| {
                render_calls_c.lock().unwrap().push(req);
                let res = render_bytes_c.lock().unwrap().clone();
                Box::pin(async move { res })
            }),
            artifact_preview: Arc::new(move |cid, mid, theme| {
                preview_themes_c.lock().unwrap().push(theme);
                let src = previews_c.lock().unwrap().get(&(cid, mid)).cloned();
                Box::pin(async move { src })
            }),
            export_artifact_source: Arc::new(move |_ev, cid, mid| {
                exp_art_calls_c.lock().unwrap().push((cid, mid));
                let res = exp_art_res_c.lock().unwrap().clone();
                Box::pin(async move { res })
            }),
            artifact_html: Arc::new(move |cid, mid| {
                let html = htmls_c.lock().unwrap().get(&(cid, mid)).cloned();
                Box::pin(async move { html })
            }),
            artifact_title: Arc::new(move |cid, mid| {
                let title = titles_c.lock().unwrap().get(&(cid, mid)).cloned();
                Box::pin(async move { title })
            }),
            new_id,
            design_md,
            app_frames,
            workspace_access: Some(Arc::new(move |chat| {
                let ws = persisted_chat_workspace_id(chat.workspace_id.as_deref());
                let root = roots_acc.lock().unwrap().get(&ws).cloned().flatten();
                let perm = perms_acc.lock().unwrap().get(&ws).copied().unwrap_or(default_perm);
                Box::pin(async move { root.map(|r| WorkspaceAccess { root: r, permission: perm }) })
            })),
            track_background_work: self.track_background_work,
            page_fs: self.page_fs,
        };

        let ledger = register_design_canvas_handlers(&ipc, deps);

        HandlerFixture {
            _tmp: tmp,
            store_dir,
            workspace_dir,
            ipc,
            enabled,
            live_enabled,
            chats,
            roots,
            permissions,
            base_store,
            store,
            grants,
            views,
            refused,
            before_update_hook,
            write_hook,
            broadcasts,
            focuses,
            watcher,
            styles_watch,
            resets,
            page_file_outcomes,
            ledger,
            app_frames_added,
            point_used_log,
            drift_checked_log,
            direction_adopted_count,
            clipboard_images,
            pick_calls,
            save_calls,
            render_calls,
            app_render_calls,
            trashed_paths,
        }
    }
}

impl HandlerFixture {
    pub async fn invoke(&self, channel: &str, args: Vec<Value>) -> Result<Value, String> {
        self.ipc.invoke(channel, DesignCanvasEvent::from_sender("win-1"), args).await
    }

    pub async fn invoke_from(&self, sender: &str, channel: &str, args: Vec<Value>) -> Result<Value, String> {
        self.ipc.invoke(channel, DesignCanvasEvent::from_sender(sender), args).await
    }

    pub async fn seed_canvas(&self, workspace_id: &str, doc: DesignCanvas) -> DesignCanvas {
        self.base_store.update(workspace_id, move |_| doc, UpdateOptions::default()).await.expect("seed canvas")
    }

    pub fn set_before_update_hook(&self, hook: Option<BeforeUpdateTestHook>) {
        *self.before_update_hook.lock().unwrap() = hook;
    }

    pub fn set_write_hook(&self, hook: Option<WriteTestHook>) {
        *self.write_hook.lock().unwrap() = hook;
    }
}

pub fn running_app_snapshot(ws: &str, app_root: &str, origin: &str, framework: Option<&str>) -> HandlerAppsSnapshot {
    HandlerAppsSnapshot {
        workspace_id: ws.to_owned(),
        target: "single".to_owned(),
        apps: vec![HandlerAppStatus {
            workspace_id: ws.to_owned(),
            app_root: app_root.to_owned(),
            source: "started".to_owned(),
            framework_label: "Next.js".to_owned(),
            phase: DesignAppPhase::Running,
            origin: Some(origin.to_owned()),
            port: Some(5173),
        }],
        candidates: vec![HandlerAppCandidate {
            app_root: app_root.to_owned(),
            name: None,
            framework: framework.map(str::to_owned),
            framework_label: "Next.js".to_owned(),
            mock: false,
        }],
        chosen: Vec::new(),
    }
}

pub fn running_board_snapshot(ws: &str, app_root: &str, origin: &str) -> DesignBoardSnapshot {
    DesignBoardSnapshot {
        workspace_id: ws.to_owned(),
        boards: vec![DesignBoardStatus {
            workspace_id: ws.to_owned(),
            app_root: app_root.to_owned(),
            framework: None,
            framework_label: None,
            phase: DesignAppPhase::Running,
            since: 0,
            origin: Some(origin.to_owned()),
            port: None,
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            runtime: DesignBoardRuntime::AppVite,
            revision: 0,
        }],
    }
}

pub fn valid_save_doc(frames: Vec<Value>) -> Value {
    json!({
        "version": 3,
        "revision": 0,
        "pages": [{ "id": "page-1", "name": "Page 1" }],
        "frames": frames,
        "comments": [],
        "chatPages": {},
    })
}
