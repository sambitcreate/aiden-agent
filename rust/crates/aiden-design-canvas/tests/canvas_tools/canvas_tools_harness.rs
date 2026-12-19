//! Shared test harness for `main/services/design-canvas/canvas-tools.test.ts` ports.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::store::ChatCanvasesStoreBackend;
use aiden_design_canvas::canvas_store::views::{DesignCanvasViewsOptions, DesignTurnPagesOptions};
use aiden_design_canvas::canvas_tools::runtime_support::{
    ChatUpdateOptions, DesignCanvasStore, DesignCanvasStoreError, DesignCanvasUpdated, DesignCanvasViews,
    DesignChatCanvases, DesignChatCanvasesOptions, DesignLiveChats, WorkspaceIdOfFn, design_turn_pages,
};
use aiden_design_canvas::canvas_tools::tools::inspect_format::{AppInspectResult, DesignInspectErrorKind};
use aiden_design_canvas::canvas_tools::tools::{
    AbortToken, BoxFuture, CanvasAppsDep, CanvasBoardsDep, CanvasFocusRequest, CanvasFrameErrorsDep, CanvasTool,
    CanvasToolContent, CanvasToolExecError, CanvasToolOutput, DesignCanvasStorePort, DesignCanvasToolDeps,
    DesignMdLineFn, DiscoverComponentsFn, InspectAppFn, OfflineInspectFn, PendingEntryFn, SnapshotFn, StoredFrameError,
    ToolAppStatus, ToolAppsSnapshot, ToolBoardStatus, ToolBoardsSnapshot, create_design_canvas_tools,
};
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::schema::{DesignCanvas, DesignViewport};
use aiden_design_core::view::DesignChatView;
use serde_json::{Value, json};
use tempfile::TempDir;

/// Simple `CanvasAppsDep` returning a fixed list of roots (with running/stopped phases).
pub struct StaticApps {
    pub roots: Vec<String>,
    pub running: HashSet<String>,
}

impl StaticApps {
    #[expect(clippy::new_ret_no_self, reason = "test helper constructor returns trait object")]
    pub fn new(roots: &[&str], running: &[&str]) -> Arc<dyn CanvasAppsDep> {
        Arc::new(Self {
            roots: roots.iter().map(|s| (*s).to_owned()).collect(),
            running: running.iter().map(|s| (*s).to_owned()).collect(),
        })
    }
}

impl CanvasAppsDep for StaticApps {
    fn snapshot<'a>(&'a self, _workspace_id: &'a str) -> BoxFuture<'a, ToolAppsSnapshot> {
        let apps = self
            .roots
            .iter()
            .map(|r| ToolAppStatus {
                app_root: r.clone(),
                phase: if self.running.contains(r) { DesignAppPhase::Running } else { DesignAppPhase::Stopped },
                exit_code: None,
                signal: None,
            })
            .collect();
        Box::pin(async move { ToolAppsSnapshot { apps, candidates: Vec::new(), chosen: Vec::new() } })
    }
}

pub fn live_apps_default() -> Arc<dyn CanvasAppsDep> {
    StaticApps::new(&["."], &["."])
}

pub fn two_apps() -> Arc<dyn CanvasAppsDep> {
    StaticApps::new(&["apps/web", "apps/admin"], &["apps/web", "apps/admin"])
}

pub struct StaticBoards {
    pub boards: Vec<ToolBoardStatus>,
}

impl CanvasBoardsDep for StaticBoards {
    fn snapshot<'a>(&'a self, _workspace_id: &'a str) -> BoxFuture<'a, ToolBoardsSnapshot> {
        let boards = self.boards.clone();
        Box::pin(async move { ToolBoardsSnapshot { boards } })
    }
}

/// Optional overrides mirroring `Partial<ToolDeps>` in TS `setup(t, extra)`.
#[derive(Clone, Default)]
pub struct ExtraDeps {
    pub store: Option<Arc<dyn DesignCanvasStorePort>>,
    pub omit_pages: bool,
    pub omit_focus: bool,
    pub is_live: Option<DesignLiveChats>,
    pub pending_entry: Option<PendingEntryFn>,
    pub snapshot: Option<SnapshotFn>,
    pub sees_images: Option<bool>,
    pub inspect: Option<OfflineInspectFn>,
    pub now_iso: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    pub view_state: Option<DesignViewState>,
    pub design_md_line: Option<Option<DesignMdLineFn>>,
    pub design_live: Option<bool>,
    pub apps: Option<Arc<dyn CanvasAppsDep>>,
    pub boards: Option<Arc<dyn CanvasBoardsDep>>,
    pub discover_components: Option<DiscoverComponentsFn>,
    pub blocked_for: Option<Arc<dyn Fn(&str) -> i64 + Send + Sync>>,
    pub frame_errors: Option<Arc<dyn CanvasFrameErrorsDep>>,
    pub on_app_frame_added: Option<Arc<dyn Fn(i64) + Send + Sync>>,
    pub inspect_app: Option<InspectAppFn>,
}

/// Reusable test harness mirroring `setup(t, extra)` in `canvas-tools.test.ts`.
pub struct Harness {
    pub _dir: TempDir,
    pub base: PathBuf,
    pub workspace: PathBuf,
    pub _workspace_store: Arc<DesignCanvasStore>,
    pub canvases: Arc<DesignChatCanvases>,
    pub views: DesignCanvasViews,
    pub workspaces: Arc<Mutex<HashMap<String, String>>>,
    pub broadcasts: Arc<Mutex<Vec<DesignCanvasUpdated>>>,
    pub focused: Arc<Mutex<Vec<Vec<String>>>>,
    pub focus_requests: Arc<Mutex<Vec<CanvasFocusRequest>>>,
    pub available: Arc<AtomicBool>,
    pub next_id: Arc<AtomicUsize>,
    pub extra: ExtraDeps,
    pub tools: Vec<CanvasTool>,
}

impl Harness {
    pub async fn new(extra: ExtraDeps) -> Self {
        let dir = TempDir::new().unwrap();
        let base = dir.path().to_path_buf();
        let workspace = base.join("workspace");
        std::fs::create_dir_all(workspace.join("design")).unwrap();
        std::fs::write(workspace.join("design/home.html"), "<!doctype html><title>Home</title>").unwrap();
        std::fs::write(workspace.join("design/hero.png"), [0x89u8, 0x50, 0x4e, 0x47]).unwrap();
        std::fs::write(base.join("outside.html"), "<p>secret</p>").unwrap();

        let workspace_store = Arc::new(DesignCanvasStore::for_root(base.join("canvases")));
        let workspaces = Arc::new(Mutex::new(HashMap::from([
            ("chat-1".to_owned(), "ws-1".to_owned()),
            ("chat-2".to_owned(), "ws-1".to_owned()),
        ])));
        let ws_map = Arc::clone(&workspaces);
        let resolver: WorkspaceIdOfFn = Arc::new(move |chat_id: String| {
            let ws = ws_map.lock().unwrap().get(&chat_id).cloned();
            Box::pin(async move { ws })
        });
        let canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: Arc::clone(&workspace_store) as Arc<dyn ChatCanvasesStoreBackend>,
            workspace_id_of: resolver,
            workspace_exists: None,
            chat_is_live: None,
        }));
        let views = DesignCanvasViews::new(DesignCanvasViewsOptions::default());
        let broadcasts = Arc::new(Mutex::new(Vec::new()));
        let focused = Arc::new(Mutex::new(Vec::new()));
        let focus_requests = Arc::new(Mutex::new(Vec::new()));
        let available = Arc::new(AtomicBool::new(true));
        let next_id = Arc::new(AtomicUsize::new(0));

        let mut h = Self {
            _dir: dir,
            base,
            workspace,
            _workspace_store: workspace_store,
            canvases,
            views,
            workspaces,
            broadcasts,
            focused,
            focus_requests,
            available,
            next_id,
            extra: extra.clone(),
            tools: Vec::new(),
        };
        h.tools = h.build_turn("chat-1", ExtraDeps::default());
        h
    }

    pub fn build_turn(&self, chat_id: &str, more: ExtraDeps) -> Vec<CanvasTool> {
        let store: Arc<dyn DesignCanvasStorePort> = more
            .store
            .or_else(|| self.extra.store.clone())
            .unwrap_or_else(|| Arc::clone(&self.canvases) as Arc<dyn DesignCanvasStorePort>);
        let view_state = more.view_state.or_else(|| self.extra.view_state.clone());
        let omit_pages = more.omit_pages || self.extra.omit_pages;
        let pages = if omit_pages {
            None
        } else {
            Some(design_turn_pages(DesignTurnPagesOptions {
                chat_id: chat_id.to_owned(),
                views: Some(self.views.clone()),
                message: view_state.clone(),
                prefer_kept_view: false,
            }))
        };
        let bcast = Arc::clone(&self.broadcasts);
        let avail = Arc::clone(&self.available);
        let nid = Arc::clone(&self.next_id);
        let foc = Arc::clone(&self.focused);
        let foc_req = Arc::clone(&self.focus_requests);
        let omit_focus = more.omit_focus || self.extra.omit_focus;
        let design_md_line = match more.design_md_line {
            Some(inner) => inner,
            None => self.extra.design_md_line.clone().flatten(),
        };

        let deps = DesignCanvasToolDeps {
            chat_id: chat_id.to_owned(),
            workspace_root: self.workspace.clone(),
            store,
            broadcast: Arc::new(move |u| bcast.lock().unwrap().push(u)),
            pages,
            still_available: Some(Arc::new(move || {
                let v = avail.load(Ordering::SeqCst);
                Box::pin(async move { v })
            })),
            is_live: more.is_live.or_else(|| self.extra.is_live.clone()),
            pending_entry: more.pending_entry.or_else(|| self.extra.pending_entry.clone()),
            new_id: Some(Arc::new(move || {
                let n = nid.fetch_add(1, Ordering::SeqCst) + 1;
                format!("frame-{n}")
            })),
            focus: if omit_focus {
                None
            } else {
                Some(Arc::new(move |req: CanvasFocusRequest| {
                    foc.lock().unwrap().push(req.frame_ids.clone());
                    foc_req.lock().unwrap().push(req);
                }))
            },
            snapshot: more.snapshot.or_else(|| self.extra.snapshot.clone()),
            sees_images: more.sees_images.or(self.extra.sees_images).unwrap_or(true),
            inspect: more.inspect.or_else(|| self.extra.inspect.clone()),
            now_iso: more.now_iso.or_else(|| self.extra.now_iso.clone()),
            view_state,
            design_md_line,
            design_live: more.design_live.or(self.extra.design_live).unwrap_or(false),
            apps: more.apps.or_else(|| self.extra.apps.clone()),
            boards: more.boards.or_else(|| self.extra.boards.clone()),
            discover_components: more.discover_components.or_else(|| self.extra.discover_components.clone()),
            blocked_for: more.blocked_for.or_else(|| self.extra.blocked_for.clone()),
            frame_errors: more.frame_errors.or_else(|| self.extra.frame_errors.clone()),
            on_app_frame_added: more.on_app_frame_added.or_else(|| self.extra.on_app_frame_added.clone()),
            inspect_app: more.inspect_app.or_else(|| self.extra.inspect_app.clone()),
        };
        create_design_canvas_tools(deps)
    }

    pub async fn get(&self, chat_id: &str) -> DesignCanvas {
        self.canvases.get(chat_id, None).await.unwrap().doc
    }

    pub async fn update<F>(&self, chat_id: &str, mutate: F) -> DesignCanvas
    where
        F: Fn(&DesignCanvas) -> DesignCanvas + Send + Sync,
    {
        self.canvases.update(chat_id, move |doc| mutate(&doc), ChatUpdateOptions::default()).await.unwrap().doc
    }

    pub async fn person_shows(&self, page_id: &str, chat_id: &str, x: f64) {
        let ws = self.workspaces.lock().unwrap().get(chat_id).cloned().unwrap();
        let focus_id = self.views.kept(chat_id, &ws).await.unwrap().map(|k| k.focus_id).unwrap_or(0);
        self.views
            .report(
                chat_id,
                &ws,
                DesignChatView {
                    page_id: page_id.to_owned(),
                    viewport: DesignViewport { x, y: 0.0, zoom: 1.0 },
                    size: None,
                },
                focus_id,
                true,
                None,
            )
            .await
            .unwrap();
    }

    pub async fn call(&self, name: &str, args: Value) -> Value {
        call_tools(&self.tools, name, args).await
    }

    pub async fn call_raw(
        &self,
        name: &str,
        args: Value,
        signal: Option<Arc<AbortToken>>,
    ) -> Result<CanvasToolOutput, CanvasToolExecError> {
        let tool = self.tools.iter().find(|t| t.name == name).unwrap();
        tool.execute(args, signal).await
    }

    pub fn set_available(&self, v: bool) {
        self.available.store(v, Ordering::SeqCst);
    }

    pub fn broadcasts(&self) -> Vec<DesignCanvasUpdated> {
        self.broadcasts.lock().unwrap().clone()
    }

    pub fn focused(&self) -> Vec<Vec<String>> {
        self.focused.lock().unwrap().clone()
    }

    pub fn focus_requests(&self) -> Vec<CanvasFocusRequest> {
        self.focus_requests.lock().unwrap().clone()
    }
}

pub async fn call_tools(tools: &[CanvasTool], name: &str, args: Value) -> Value {
    let tool = tools.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("tool {name} must exist"));
    let output = tool.execute(args, None).await.unwrap();
    let Some(CanvasToolContent::Text(text)) = output.content.first() else {
        panic!("expected text content from {name}");
    };
    serde_json::from_str(text).unwrap_or_else(|e| panic!("expected JSON from {name}: {e}\n{text}"))
}

pub async fn call_tools_text(
    tools: &[CanvasTool],
    name: &str,
    args: Value,
    signal: Option<Arc<AbortToken>>,
) -> Result<String, CanvasToolExecError> {
    let tool = tools.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("tool {name} must exist"));
    let output = tool.execute(args, signal).await?;
    let Some(CanvasToolContent::Text(text)) = output.content.first() else {
        panic!("expected text content from {name}");
    };
    Ok(text.clone())
}

pub fn definition_json(tools: &[CanvasTool], name: &str) -> Value {
    let tool = tools.iter().find(|t| t.name == name).unwrap();
    json!({
        "name": tool.name,
        "description": tool.description,
        "parameters": tool.parameters,
    })
}

/// Build an unused dummy `DesignCanvasToolDeps` for schema/definition comparison tests.
pub fn dummy_deps(workspace: &Path) -> DesignCanvasToolDeps {
    struct UnusedStore;
    impl DesignCanvasStorePort for UnusedStore {
        fn workspace_id_of<'a>(&'a self, _chat_id: &'a str) -> BoxFuture<'a, Option<String>> {
            Box::pin(async { Some("ws-1".to_owned()) })
        }
        fn get<'a>(
            &'a self,
            _chat_id: &'a str,
            _workspace_id: Option<&'a str>,
        ) -> BoxFuture<'a, Result<(String, DesignCanvas), String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }
        fn update<'a>(
            &'a self,
            _chat_id: &'a str,
            _workspace_id: Option<&'a str>,
            _mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
            _before_write: Option<aiden_design_canvas::canvas_tools::runtime_support::BeforeWriteHook<'static>>,
        ) -> BoxFuture<'a, Result<(String, DesignCanvas), DesignCanvasStoreError>> {
            Box::pin(async { Err(DesignCanvasStoreError::Io("unused".to_owned())) })
        }
    }

    DesignCanvasToolDeps {
        chat_id: "chat-1".to_owned(),
        workspace_root: workspace.to_path_buf(),
        store: Arc::new(UnusedStore),
        broadcast: Arc::new(|_| {}),
        pages: None,
        still_available: None,
        is_live: None,
        pending_entry: None,
        new_id: None,
        focus: None,
        snapshot: None,
        sees_images: true,
        inspect: None,
        now_iso: None,
        view_state: None,
        design_md_line: None,
        design_live: false,
        apps: None,
        boards: None,
        discover_components: None,
        blocked_for: None,
        frame_errors: None,
        on_app_frame_added: None,
        inspect_app: None,
    }
}

/// Shared `frameErrors` dep mirroring `frameErrorsDep` in TS.
pub struct MapFrameErrors {
    pub errors: Arc<Mutex<HashMap<String, (String, StoredFrameError)>>>,
    pub retained: Arc<Mutex<Vec<Vec<String>>>>,
}

impl MapFrameErrors {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { errors: Arc::new(Mutex::new(HashMap::new())), retained: Arc::new(Mutex::new(Vec::new())) })
    }
}

impl CanvasFrameErrorsDep for MapFrameErrors {
    fn error_for(&self, _workspace_id: &str, frame_id: &str, route: Option<&str>) -> Option<StoredFrameError> {
        let guard = self.errors.lock().unwrap();
        let (r, err) = guard.get(frame_id)?;
        if Some(r.as_str()) == route { Some(err.clone()) } else { None }
    }

    fn retain(&self, _workspace_id: &str, frame_ids: &HashSet<String>) {
        let mut ids: Vec<String> = frame_ids.iter().cloned().collect();
        ids.sort();
        self.retained.lock().unwrap().push(ids);
    }
}

pub fn live_except_gone() -> DesignLiveChats {
    Arc::new(|ids: Vec<String>, _ws: String| {
        Box::pin(async move { Ok(ids.into_iter().filter(|id| id != "chat-gone").collect()) })
    })
}

pub fn make_inspect_fn<F>(f: F) -> InspectAppFn
where
    F: Fn(
            aiden_design_canvas::canvas_tools::tools::InspectAppInput,
        ) -> Result<Result<AppInspectResult, DesignInspectErrorKind>, CanvasToolExecError>
        + Send
        + Sync
        + 'static,
{
    Arc::new(move |input| {
        let res = f(input);
        Box::pin(async move { res })
    })
}
