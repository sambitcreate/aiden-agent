//! Page-file IPC handlers and ledger bridge:
//! `appPageVariant`, `appPageTrash`, `appAdoptPlan`, `appAdopt`.

#![expect(clippy::type_complexity, reason = "explicit async file-operation callback types")]

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};

use aiden_core::utf16_prefix;
use aiden_design_core::app_directions::{
    AdoptCanvasInput, adopt_canvas_change, adopt_locked_frames, direction_of, set_directions, variant_base,
};
use aiden_design_core::app_frame::{APP_DEFAULT_SCALE, APP_DEFAULT_VIEWPORT};
use aiden_design_core::app_variants::{
    AppVariantInput, AppVariantRefusal, AppVariantStyle, place_app_variant, variant_root_of,
};
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::comments::comments_without_frames;
use aiden_design_core::connectors::sync_connectors;
use aiden_design_core::design_app::FrameworkId;
use aiden_design_core::placement::refit_groups;
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, app_route_key,
};
use serde_json::{Map, Value, json};

use crate::canvas_tools::app_page_ledger::{
    AdoptOriginal, AdoptProgress, AdoptState, AdoptTrashedFile, BoxedLockTask, CopyState, LockFn, PageAdoptRecord,
    PageCopyRecord, PageFileLedger, PageFileOutcome, PageLedgerDeps, PageLedgerRecord, PageTrashRecord, TrashState,
    lock_all_with, page_digest, rollback_while_locked,
};
use crate::canvas_tools::handlers::support::{
    ADOPT_LIMITS, AdoptOwnersInput, AdoptRefusal, AdoptedBytesInput, AdoptedBytesRefusal, AppPageRefusal,
    DirectionPathInput, ImportSourceKind, OwnerFile, OwnerLookup, RealRouteFs, RewriteLiteralResult, RouteApp,
    RouteConvention, RouteFileWalk, adopt_owners, adopt_special_files_lost, adopted_bytes, owner_of, posix_dirname,
    relative_imports_moved, rewrite_tanstack_literal, route_files, route_from_file, route_page_path, route_page_query,
    special_files_lost, tanstack_route_id, variant_path_candidates, workspace_rel_path,
};
use crate::canvas_tools::handlers::{
    DESIGN_SOURCE_MAX_BYTES, DesignCanvasChat, DesignCanvasHandlerDeps, DesignCanvasIpcRegistry, FocusRequest,
    HandlerRuntime, PageFsOverrides, UNAVAILABLE_ERR, WritableWorkspaceResult, can_frame, design_canvas_workspace_of,
};
use crate::canvas_tools::page_files::{
    AbsentStatus, AsyncFileLocks, ReadFileReason, ReadFileResult, RewriteHandle, RewriteRefusalReason,
    RewriteWriteFailure, RewriteWriteOutcome, TargetReason, TargetResult, check_absent_async, confined_target_async,
    read_regular_file_bytes_async, resolve_lexical, rewrite_confined_file_async, write_confined_file_async,
};
use crate::canvas_tools::runtime_support::{
    BeforeWriteHook, BoxFuture, ChatUpdateOptions, DesignCanvasStoreError, DesignCanvasUpdated, DesignTurnPagesOptions,
    design_turn_pages, is_unchanged_update_err, is_workspace_artifact_workspace_id, unchanged_update_err,
};

const ADOPT_EXPECT_FILE_CHARS: usize = 4096;

// ── PageFileLedger adapter ──

struct HandlerPageLedgerDeps {
    runtime: Weak<HandlerRuntime>,
    file_locks: AsyncFileLocks,
    trash: Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>,
    notify: Option<Arc<dyn Fn(PageFileOutcome) + Send + Sync>>,
    page_fs: Option<PageFsOverrides>,
}

impl HandlerPageLedgerDeps {
    fn lock_fn(&self) -> LockFn {
        let locks = self.file_locks.clone();
        Arc::new(move |key: String, task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>| {
            let locks = locks.clone();
            Box::pin(async move {
                let _guard = locks.acquire(&key).await;
                task().await;
            })
        })
    }
}

impl PageLedgerDeps for HandlerPageLedgerDeps {
    fn lock(&self, absolute: String, task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> {
        let locks = self.file_locks.clone();
        Box::pin(async move {
            let _guard = locks.acquire(&absolute).await;
            task().await;
        })
    }

    fn lock_all(
        &self,
        absolutes: Vec<String>,
        task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>,
    ) -> BoxedLockTask<()> {
        lock_all_with(self.lock_fn(), &absolutes, task)
    }

    fn rewrite<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn RewriteHandle>, RewriteRefusalReason>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(ref pfs) = self.page_fs
                && let Some(ref rw) = pfs.rewrite
                && let Some(res) = rw(workspace_root, file, DESIGN_SOURCE_MAX_BYTES).await
            {
                return res;
            }
            rewrite_confined_file_async(workspace_root.to_path_buf(), file.to_owned(), DESIGN_SOURCE_MAX_BYTES).await
        })
    }

    fn check_absent<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = AbsentStatus> + Send + 'a>> {
        Box::pin(async move { check_absent_async(workspace_root.to_path_buf(), file.to_owned()).await })
    }

    fn read_single<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>> {
        Box::pin(
            async move { read_regular_file_bytes_async(absolute.to_path_buf(), DESIGN_SOURCE_MAX_BYTES, true).await },
        )
    }

    fn can_act<'a>(
        &'a self,
        chat_id: &'a str,
        workspace_id: &'a str,
        workspace_root: &'a Path,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            let Some(rt) = self.runtime.upgrade() else {
                return false;
            };
            if !rt.deps.app_frames.as_ref().is_some_and(|af| (af.enabled)()) {
                return false;
            }
            let Some(chat) = (rt.deps.get_chat)(chat_id.to_owned()).await else {
                return false;
            };
            if !can_frame(Some(&chat)) || design_canvas_workspace_of(&chat) != workspace_id {
                return false;
            }
            match rt.writable_workspace(&chat).await {
                WritableWorkspaceResult::Writable(real) => real == workspace_root,
                _ => false,
            }
        })
    }

    fn target<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>> {
        Box::pin(async move { confined_target_async(workspace_root.to_path_buf(), file.to_owned(), false).await })
    }

    fn read<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>> {
        Box::pin(
            async move { read_regular_file_bytes_async(absolute.to_path_buf(), DESIGN_SOURCE_MAX_BYTES, false).await },
        )
    }

    fn trash<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        (self.trash)(absolute.to_path_buf())
    }

    fn write<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
        bytes: &'a [u8],
        mode: u32,
        create: bool,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>> {
        Box::pin(async move {
            if let Some(ref pfs) = self.page_fs
                && let Some(ref w) = pfs.write_confined
                && let Some(res) = w(workspace_root, file, bytes, mode, create).await
            {
                return res;
            }
            write_confined_file_async(workspace_root.to_path_buf(), file.to_owned(), bytes.to_vec(), mode, create).await
        })
    }

    fn remove_empty_folder<'a>(
        &'a self,
        dir: &'a Path,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(ref pfs) = self.page_fs
                && let Some(ref rm) = pfs.rmdir
                && let Some(res) = rm(dir).await
            {
                return res;
            }
            tokio::fs::remove_dir(dir).await.map_err(|e| e.to_string())
        })
    }

    fn notify(&self, outcome: PageFileOutcome) {
        if let Some(ref cb) = self.notify {
            cb(outcome);
        }
    }
}

pub(crate) fn build_page_ledger(
    deps: &DesignCanvasHandlerDeps,
    file_locks: &AsyncFileLocks,
    runtime: Weak<HandlerRuntime>,
) -> Option<Arc<PageFileLedger>> {
    let live = deps.app_frames.as_ref()?;
    let trash = live.trash.clone()?;
    let ledger_deps = Arc::new(HandlerPageLedgerDeps {
        runtime,
        file_locks: file_locks.clone(),
        trash,
        notify: live.broadcast_page_file.clone(),
        page_fs: deps.page_fs.clone(),
    });
    Some(Arc::new(PageFileLedger::new(ledger_deps)))
}

// ── Helpers shared by page-file channels ──

fn parse_framework_id(raw: Option<&str>) -> Option<FrameworkId> {
    match raw? {
        "next" => Some(FrameworkId::Next),
        "react-router" => Some(FrameworkId::ReactRouter),
        "remix" => Some(FrameworkId::Remix),
        "remix-3" => Some(FrameworkId::Remix3),
        "tanstack-start" => Some(FrameworkId::TanstackStart),
        "nuxt" => Some(FrameworkId::Nuxt),
        "angular" => Some(FrameworkId::Angular),
        "astro" => Some(FrameworkId::Astro),
        "gatsby" => Some(FrameworkId::Gatsby),
        "create-react-app" => Some(FrameworkId::CreateReactApp),
        "tanstack-router" => Some(FrameworkId::TanstackRouter),
        "vite" => Some(FrameworkId::Vite),
        _ => None,
    }
}

fn app_page_refusal_str(r: AppPageRefusal) -> &'static str {
    match r {
        AppPageRefusal::ConfigRouter => "config-router",
        AppPageRefusal::Dynamic => "dynamic",
        AppPageRefusal::Layout => "layout",
        AppPageRefusal::NoFile => "no-file",
        AppPageRefusal::SeveralFiles => "several-files",
        AppPageRefusal::SpecialFiles => "special-files",
        AppPageRefusal::RelativeImports => "relative-imports",
        AppPageRefusal::RouteLiteral => "route-literal",
        AppPageRefusal::TooMany => "too-many",
        AppPageRefusal::TooLarge => "too-large",
        AppPageRefusal::NotRegular => "not-regular",
        AppPageRefusal::Truncated => "truncated",
        AppPageRefusal::ReadOnly => "read-only",
    }
}

fn adopt_refusal_str(r: AdoptRefusal) -> &'static str {
    match r {
        AdoptRefusal::ConfigRouter => "config-router",
        AdoptRefusal::Dynamic => "dynamic",
        AdoptRefusal::Layout => "layout",
        AdoptRefusal::NoFile => "no-file",
        AdoptRefusal::SeveralFiles => "several-files",
        AdoptRefusal::SpecialFiles => "special-files",
        AdoptRefusal::RelativeImports => "relative-imports",
        AdoptRefusal::RouteLiteral => "route-literal",
        AdoptRefusal::TooMany => "too-many",
        AdoptRefusal::TooLarge => "too-large",
        AdoptRefusal::NotRegular => "not-regular",
        AdoptRefusal::Truncated => "truncated",
        AdoptRefusal::ReadOnly => "read-only",
        AdoptRefusal::Unavailable => "unavailable",
        AdoptRefusal::NotFound => "not-found",
        AdoptRefusal::NotDirection => "not-direction",
        AdoptRefusal::Locked => "locked",
        AdoptRefusal::Convention => "convention",
        AdoptRefusal::Changed => "changed",
        AdoptRefusal::Io => "io",
    }
}

fn is_request_frame_id(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    (!s.is_empty() && s.len() <= 128).then(|| s.to_owned())
}

fn frame_id_of(request: Option<&Value>) -> Option<String> {
    let obj = request?.as_object()?;
    is_request_frame_id(obj.get("frameId"))
}

fn is_expect_file(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    (!s.is_empty() && s.len() <= ADOPT_EXPECT_FILE_CHARS).then(|| s.to_owned())
}

fn parse_adopt_plan_request(val: Option<&Value>) -> Result<String, String> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Err("Invalid Adopt request.".to_owned());
    };
    is_request_frame_id(obj.get("frameId")).ok_or_else(|| "Invalid Adopt request.".to_owned())
}

struct ParsedAdoptRequest {
    frame_id: String,
    workspace_id: String,
    expect_original: String,
    expect_trashed: Vec<String>,
}

fn parse_adopt_request(val: Option<&Value>) -> Result<ParsedAdoptRequest, String> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Err("Invalid Adopt request.".to_owned());
    };
    let Some(frame_id) = is_request_frame_id(obj.get("frameId")) else {
        return Err("Invalid Adopt request.".to_owned());
    };
    let Some(workspace_id) =
        obj.get("workspaceId").and_then(Value::as_str).filter(|s| is_workspace_artifact_workspace_id(s))
    else {
        return Err("Invalid Adopt request.".to_owned());
    };
    let Some(expect) = obj.get("expect").and_then(Value::as_object) else {
        return Err("Invalid Adopt request.".to_owned());
    };
    let Some(expect_original) = is_expect_file(expect.get("original")) else {
        return Err("Invalid Adopt request.".to_owned());
    };
    let Some(trashed_arr) = expect.get("trashed").and_then(Value::as_array) else {
        return Err("Invalid Adopt request.".to_owned());
    };
    if trashed_arr.is_empty() || trashed_arr.len() > ADOPT_LIMITS.directions {
        return Err("Invalid Adopt request.".to_owned());
    }
    let mut expect_trashed = Vec::with_capacity(trashed_arr.len());
    for entry in trashed_arr {
        let Some(f) = is_expect_file(Some(entry)) else {
            return Err("Invalid Adopt request.".to_owned());
        };
        expect_trashed.push(f);
    }
    Ok(ParsedAdoptRequest { frame_id, workspace_id: workspace_id.to_owned(), expect_original, expect_trashed })
}

fn shows_same_page(frame: Option<&DesignFrame>, app_root: &str, page_path: &str) -> bool {
    let Some(f) = frame else {
        return false;
    };
    f.kind == DesignFrameKind::App
        && f.app_root.as_deref().unwrap_or(".") == app_root
        && f.route.as_deref().is_some_and(|r| route_page_path(r) == page_path)
}

fn place_variant_refusal_str(err: AppVariantRefusal) -> &'static str {
    match err {
        AppVariantRefusal::Locked | AppVariantRefusal::LockedGroup => "locked",
        AppVariantRefusal::PageFull | AppVariantRefusal::CanvasFull => "full",
    }
}

fn adopt_rewrite_refusal_str(reason: RewriteRefusalReason) -> &'static str {
    match reason {
        RewriteRefusalReason::Link | RewriteRefusalReason::Outside | RewriteRefusalReason::NotRegular => "not-regular",
        RewriteRefusalReason::Missing => "no-file",
        RewriteRefusalReason::TooLarge => "too-large",
        RewriteRefusalReason::Io => "io",
        RewriteRefusalReason::Unavailable => "unavailable",
    }
}

async fn owner_bytes(real: &Path, file: &str, single_link: bool) -> Result<(Vec<u8>, u32, PathBuf), &'static str> {
    let target = confined_target_async(real.to_path_buf(), file.to_owned(), false).await;
    let absolute = match target {
        TargetResult::Ok { absolute, .. } => absolute,
        TargetResult::Err { reason: TargetReason::Io, .. } => return Err("io"),
        TargetResult::Err { .. } => return Err("not-regular"),
    };
    match read_regular_file_bytes_async(absolute.clone(), DESIGN_SOURCE_MAX_BYTES, single_link).await {
        ReadFileResult::Ok { bytes, mode } => Ok((bytes, mode, absolute)),
        ReadFileResult::Err(ReadFileReason::Missing) => Err("no-file"),
        ReadFileResult::Err(ReadFileReason::TooLarge) => Err("too-large"),
        ReadFileResult::Err(ReadFileReason::NotRegular) => Err("not-regular"),
        ReadFileResult::Err(ReadFileReason::Io) => Err("io"),
    }
}

async fn walk_routes_async(
    workspace_real: PathBuf,
    app_root: String,
    framework: Option<FrameworkId>,
    mock: bool,
) -> Option<RouteFileWalk> {
    tokio::task::spawn_blocking(move || {
        route_files(&RealRouteFs, &workspace_real, &app_root, RouteApp { framework, mock })
    })
    .await
    .ok()
    .flatten()
}

async fn write_confined_with_overrides(
    rt: &Arc<HandlerRuntime>,
    workspace_real: &Path,
    file: &str,
    bytes: &[u8],
    mode: u32,
    create: bool,
) -> TargetResult {
    if let Some(ref pfs) = rt.deps.page_fs
        && let Some(ref w) = pfs.write_confined
        && let Some(res) = w(workspace_real, file, bytes, mode, create).await
    {
        return res;
    }
    write_confined_file_async(workspace_real.to_path_buf(), file.to_owned(), bytes.to_vec(), mode, create).await
}

async fn rewrite_confined_with_overrides(
    rt: &Arc<HandlerRuntime>,
    workspace_real: &Path,
    file: &str,
) -> Result<Arc<dyn RewriteHandle>, RewriteRefusalReason> {
    if let Some(ref pfs) = rt.deps.page_fs
        && let Some(ref rw) = pfs.rewrite
        && let Some(res) = rw(workspace_real, file, DESIGN_SOURCE_MAX_BYTES).await
    {
        return res;
    }
    rewrite_confined_file_async(workspace_real.to_path_buf(), file.to_owned(), DESIGN_SOURCE_MAX_BYTES).await
}

async fn with_all_file_locks<T, F, Fut>(file_locks: &AsyncFileLocks, absolutes: &[String], task: F) -> T
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = T>,
{
    let mut sorted: Vec<String> = absolutes.to_vec();
    sorted.sort();
    sorted.dedup();
    let mut guards = Vec::with_capacity(sorted.len());
    for key in &sorted {
        guards.push(file_locks.acquire(key).await);
    }
    let out = task().await;
    drop(guards);
    out
}

struct PageFileContext {
    chat: DesignCanvasChat,
    workspace_id: String,
    real: PathBuf,
    doc: DesignCanvas,
    frame: DesignFrame,
    app_root: String,
    page_path_str: String,
    page_query_str: String,
    walk: RouteFileWalk,
    owner: OwnerFile,
}

async fn page_file_context(
    rt: &Arc<HandlerRuntime>,
    chat_id: Option<&Value>,
    request: Option<&Value>,
) -> Result<Result<PageFileContext, &'static str>, String> {
    let Some((chat, workspace_id)) = rt.live_chat(chat_id).await? else {
        return Ok(Err("unavailable"));
    };
    let Some(ref live) = rt.deps.app_frames else {
        return Ok(Err("unavailable"));
    };
    if live.trash.is_none() || rt.page_ledger.is_none() {
        return Ok(Err("unavailable"));
    }
    let Some(frame_id) = frame_id_of(request) else {
        return Ok(Err("not-found"));
    };
    let real = match rt.writable_workspace(&chat).await {
        WritableWorkspaceResult::Writable(r) => r,
        WritableWorkspaceResult::ReadOnly => return Ok(Err("read-only")),
        WritableWorkspaceResult::Missing => return Ok(Err("unavailable")),
    };
    let doc = rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
    let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id).cloned() else {
        return Ok(Err("not-found"));
    };
    if frame.kind != DesignFrameKind::App || frame.route.is_none() {
        return Ok(Err("not-found"));
    }
    let app_root = frame.app_root.clone().unwrap_or_else(|| ".".to_owned());
    let snap = (live.apps_snapshot)(workspace_id.clone()).await;
    if snap.target == "unavailable" {
        return Ok(Err("unavailable"));
    }
    let framework = parse_framework_id(
        snap.candidates
            .iter()
            .find(|c| c.app_root == app_root && c.framework.is_some())
            .and_then(|c| c.framework.as_deref()),
    );
    let mock = snap.candidates.iter().any(|c| c.app_root == app_root && c.mock);
    let Some(walk) = walk_routes_async(real.clone(), app_root.clone(), framework, mock).await else {
        return Ok(Err("no-file"));
    };
    if walk.config_router {
        return Ok(Err("config-router"));
    }
    if walk.truncated {
        return Ok(Err("truncated"));
    }
    if !rt.still_framing(&chat.id, &workspace_id).await {
        return Ok(Err("unavailable"));
    }
    let route_str = frame.route.as_deref().unwrap_or("/");
    let page_path_str = route_page_path(route_str);
    let page_query_str = route_page_query(route_str);
    let owner = match owner_of(&page_path_str, &walk.view()) {
        OwnerLookup::Owner(o) => o,
        OwnerLookup::Refused(code) => return Ok(Err(app_page_refusal_str(code))),
    };
    Ok(Ok(PageFileContext {
        chat,
        workspace_id,
        real,
        doc,
        frame,
        app_root,
        page_path_str,
        page_query_str,
        walk,
        owner,
    }))
}

struct AdoptPlanData {
    n: u8,
    original_frame_id: String,
    original_route: String,
    original_file: String,
    direction_frame_id: String,
    direction_route: String,
    direction_file: String,
    trashed: Vec<(String, String)>,
    frames_count: usize,
    views_count: usize,
}

impl AdoptPlanData {
    fn to_json(&self) -> Value {
        let trashed_json: Vec<Value> =
            self.trashed.iter().map(|(route, file)| json!({ "route": route, "file": file })).collect();
        json!({
            "n": self.n,
            "original": {
                "frameId": self.original_frame_id,
                "route": self.original_route,
                "file": self.original_file,
            },
            "direction": {
                "frameId": self.direction_frame_id,
                "route": self.direction_route,
                "file": self.direction_file,
            },
            "trashed": trashed_json,
            "frames": self.frames_count,
            "views": self.views_count,
        })
    }
}

struct AdoptContext {
    chat: DesignCanvasChat,
    workspace_id: String,
    real: PathBuf,
    plan: AdoptPlanData,
    app_root: String,
    original_page_path: String,
    direction_page_path: String,
    direction_paths: Vec<String>,
    absolutes: Vec<String>,
    original_bytes: Vec<u8>,
    directions: Vec<(String, String, String)>,
    after: Vec<u8>,
}

struct AdoptRefusalReply {
    error: &'static str,
    route: Option<String>,
    file: Option<String>,
}

impl AdoptRefusalReply {
    fn plain(error: &'static str) -> Self {
        Self { error, route: None, file: None }
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("error".to_owned(), Value::String(self.error.to_owned()));
        if let Some(ref r) = self.route {
            obj.insert("route".to_owned(), Value::String(r.clone()));
        }
        if let Some(ref f) = self.file {
            obj.insert("file".to_owned(), Value::String(f.clone()));
        }
        Value::Object(obj)
    }
}

async fn plan_adopt(
    rt: &Arc<HandlerRuntime>,
    chat_id: Option<&Value>,
    frame_id: &str,
    expected_workspace_id: Option<&str>,
) -> Result<Result<AdoptContext, AdoptRefusalReply>, String> {
    let Some((chat, workspace_id)) = rt.live_chat(chat_id).await? else {
        return Ok(Err(AdoptRefusalReply::plain("unavailable")));
    };
    let Some(ref live) = rt.deps.app_frames else {
        return Ok(Err(AdoptRefusalReply::plain("unavailable")));
    };
    if live.trash.is_none() || rt.page_ledger.is_none() || !(cfg!(target_os = "macos") || cfg!(target_os = "linux")) {
        return Ok(Err(AdoptRefusalReply::plain("unavailable")));
    }
    if let Some(exp) = expected_workspace_id
        && exp != workspace_id
    {
        return Ok(Err(AdoptRefusalReply::plain("moved")));
    }
    let real = match rt.writable_workspace(&chat).await {
        WritableWorkspaceResult::Writable(r) => r,
        WritableWorkspaceResult::ReadOnly => return Ok(Err(AdoptRefusalReply::plain("read-only"))),
        WritableWorkspaceResult::Missing => return Ok(Err(AdoptRefusalReply::plain("unavailable"))),
    };
    let doc = rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
    let Some(asks) = doc.frames.iter().find(|f| f.id == frame_id) else {
        return Ok(Err(AdoptRefusalReply::plain("not-found")));
    };
    if asks.kind != DesignFrameKind::App || asks.route.is_none() {
        return Ok(Err(AdoptRefusalReply::plain("not-found")));
    }
    let Some(found) = direction_of(&doc, frame_id) else {
        return Ok(Err(AdoptRefusalReply::plain("not-direction")));
    };
    let (Some(orig_route), Some(dir_route)) = (found.original.route.as_deref(), found.direction.route.as_deref())
    else {
        return Ok(Err(AdoptRefusalReply::plain("not-direction")));
    };
    let original_id = found.original.id.clone();
    let original_page_id = found.original.page_id.clone();
    let original_route = orig_route.to_owned();
    let direction_id = found.direction.id.clone();
    let direction_route = dir_route.to_owned();
    let n = found.n;
    let app_root = found.original.app_root.clone().unwrap_or_else(|| ".".to_owned());
    let set = set_directions(&doc, found.original);
    let dir_path_refs: Vec<&str> = set.paths.iter().map(String::as_str).collect();
    if !adopt_locked_frames(
        &doc,
        AdoptCanvasInput { original_id: &original_id, app_root: &app_root, direction_paths: &dir_path_refs },
    )
    .is_empty()
    {
        return Ok(Err(AdoptRefusalReply::plain("locked")));
    }

    let snap = (live.apps_snapshot)(workspace_id.clone()).await;
    if snap.target == "unavailable" {
        return Ok(Err(AdoptRefusalReply::plain("unavailable")));
    }
    let framework = parse_framework_id(
        snap.candidates
            .iter()
            .find(|c| c.app_root == app_root && c.framework.is_some())
            .and_then(|c| c.framework.as_deref()),
    );
    let mock = snap.candidates.iter().any(|c| c.app_root == app_root && c.mock);
    let walk_opt = walk_routes_async(real.clone(), app_root.clone(), framework, mock).await;
    if !rt.still_framing(&chat.id, &workspace_id).await {
        return Ok(Err(AdoptRefusalReply::plain("unavailable")));
    }
    let orig_page_path = route_page_path(&original_route);
    let dir_page_path = route_page_path(&direction_route);
    let dir_pairs: Vec<DirectionPathInput> = set
        .paths
        .iter()
        .map(|p| {
            let num = p.rsplit_once("-v").and_then(|(_, tail)| tail.parse::<u8>().ok()).unwrap_or(2);
            DirectionPathInput { path: p.clone(), n: num }
        })
        .collect();
    let owners = match adopt_owners(
        walk_opt.as_ref(),
        &AdoptOwnersInput {
            original_path: &orig_page_path,
            adopted_path: &dir_page_path,
            direction_paths: &dir_pairs,
            case_insensitive: None,
        },
    ) {
        Ok(o) => o,
        Err(refusal) => {
            return Ok(Err(AdoptRefusalReply {
                error: adopt_refusal_str(refusal.refused),
                route: refusal.at,
                file: None,
            }));
        }
    };
    if let Some(ref walk) = walk_opt {
        let siblings = walk.siblings(&owners.adopted.owner.app_rel_path);
        if adopt_special_files_lost(&owners.original, &owners.adopted.owner, &siblings) {
            return Ok(Err(AdoptRefusalReply::plain("special-files")));
        }
    }

    let route_of = |page: &str| -> String {
        if page == dir_page_path {
            return direction_route.clone();
        }
        doc.frames
            .iter()
            .find(|entry| {
                entry.page_id == original_page_id
                    && entry.variant_of.as_deref() == Some(original_id.as_str())
                    && entry.kind == DesignFrameKind::App
                    && entry.app_root.as_deref().unwrap_or(".") == app_root
                    && entry.route.as_deref().is_some_and(|r| route_page_path(r) == page)
            })
            .and_then(|e| e.route.clone())
            .unwrap_or_else(|| page.to_owned())
    };
    let original_file = workspace_rel_path(&app_root, &owners.original.app_rel_path);
    let direction_files: Vec<(String, String)> = owners
        .directions
        .iter()
        .map(|d| (route_of(&d.path), workspace_rel_path(&app_root, &d.owner.app_rel_path)))
        .collect();
    let mut absolutes = Vec::with_capacity(1 + direction_files.len());
    absolutes.push(resolve_lexical(&real, &original_file).to_string_lossy().into_owned());
    for (_, f) in &direction_files {
        absolutes.push(resolve_lexical(&real, f).to_string_lossy().into_owned());
    }

    let reads: Result<(Vec<u8>, Vec<Vec<u8>>), (&'static str, String)> =
        with_all_file_locks(&rt.file_locks, &absolutes, || async {
            let (orig_bytes, _, _) = match owner_bytes(&real, &original_file, true).await {
                Ok(v) => v,
                Err(code) => return Err((code, original_file.clone())),
            };
            let mut each = Vec::with_capacity(direction_files.len());
            for (_, f) in &direction_files {
                match owner_bytes(&real, f, true).await {
                    Ok((b, _, _)) => each.push(b),
                    Err(code) => return Err((code, f.clone())),
                }
            }
            Ok((orig_bytes, each))
        })
        .await;

    let (original_bytes, dir_bytes_list) = match reads {
        Ok(v) => v,
        Err((code, file)) => {
            if code == "no-file" {
                let now_doc = rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
                if !now_doc.frames.iter().any(|f| f.id == frame_id) {
                    return Ok(Err(AdoptRefusalReply::plain("not-found")));
                }
            }
            return Ok(Err(AdoptRefusalReply { error: code, route: None, file: Some(file) }));
        }
    };

    let adopted_read = dir_bytes_list.first().map(Vec::as_slice).unwrap_or(&[]);
    let adopted_text = String::from_utf8_lossy(adopted_read);
    let after = match adopted_bytes(&AdoptedBytesInput {
        original: &owners.original,
        direction: &owners.adopted.owner,
        bytes: adopted_read,
        text: &adopted_text,
    }) {
        Ok(b) => b,
        Err(AdoptedBytesRefusal::RelativeImports) => return Ok(Err(AdoptRefusalReply::plain("relative-imports"))),
        Err(AdoptedBytesRefusal::RouteLiteral) => return Ok(Err(AdoptRefusalReply::plain("route-literal"))),
    };
    let dir_total: usize = dir_bytes_list.iter().map(Vec::len).sum();
    if after.len() > DESIGN_SOURCE_MAX_BYTES {
        let first_file = direction_files.first().map(|(_, f)| f.clone());
        return Ok(Err(AdoptRefusalReply { error: "too-large", route: None, file: first_file }));
    }
    if original_bytes.len() + after.len() + dir_total > ADOPT_LIMITS.kept_bytes {
        return Ok(Err(AdoptRefusalReply::plain("too-large")));
    }

    let directions: Vec<(String, String, String)> = direction_files
        .iter()
        .zip(dir_bytes_list.iter())
        .map(|((r, f), b)| (r.clone(), f.clone(), page_digest(b)))
        .collect();
    let direction_file = direction_files.first().map(|(_, f)| f.clone()).unwrap_or_default();

    Ok(Ok(AdoptContext {
        chat,
        workspace_id,
        real,
        plan: AdoptPlanData {
            n,
            original_frame_id: original_id,
            original_route,
            original_file,
            direction_frame_id: direction_id,
            direction_route,
            direction_file,
            trashed: direction_files,
            frames_count: set.frame_ids.len(),
            views_count: set.views.len(),
        },
        app_root,
        original_page_path: orig_page_path,
        direction_page_path: dir_page_path,
        direction_paths: set.paths,
        absolutes,
        original_bytes,
        directions,
        after,
    }))
}

fn build_rollback_deps(rt: &Arc<HandlerRuntime>) -> Option<HandlerPageLedgerDeps> {
    let live = rt.deps.app_frames.as_ref()?;
    let trash = live.trash.clone()?;
    Some(HandlerPageLedgerDeps {
        runtime: Arc::downgrade(rt),
        file_locks: rt.file_locks.clone(),
        trash,
        notify: live.broadcast_page_file.clone(),
        page_fs: rt.deps.page_fs.clone(),
    })
}

pub(crate) fn register(ipc: &DesignCanvasIpcRegistry, rt: &Arc<HandlerRuntime>) {
    // designCanvas:appPageVariant
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:appPageVariant",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let ctx = match page_file_context(&rt, args.first(), args.get(1)).await? {
                        Ok(c) => c,
                        Err(code) => return Ok(json!({ "error": code })),
                    };
                    let viewport = ctx.frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
                    let scale = ctx.frame.scale.unwrap_or(APP_DEFAULT_SCALE);

                    // Dry-run canvas check before disk reads/writes
                    let dry = place_app_variant(
                        &ctx.doc,
                        variant_root_of(&ctx.doc, &ctx.frame),
                        AppVariantInput {
                            id: "dry-run".to_owned(),
                            group_id: "dry-run-group".to_owned(),
                            title: ctx.frame.route.clone().unwrap_or_else(|| "/".to_owned()),
                            route: ctx.frame.route.clone().unwrap_or_else(|| "/".to_owned()),
                            viewport,
                            scale,
                            label: Some("v2".to_owned()),
                            created_by: DesignAuthor::Person,
                            style: AppVariantStyle::default(),
                        },
                    );
                    if let Err(err) = dry {
                        return Ok(json!({ "error": place_variant_refusal_str(err) }));
                    }

                    let source_rel = workspace_rel_path(&ctx.app_root, &ctx.owner.app_rel_path);
                    let (source_bytes, source_mode, _) = match owner_bytes(&ctx.real, &source_rel, false).await {
                        Ok(v) => v,
                        Err(code) => return Ok(json!({ "error": code })),
                    };
                    let tanstack = ctx.owner.convention == RouteConvention::Tanstack;
                    let text = String::from_utf8_lossy(&source_bytes).into_owned();
                    let siblings = ctx.walk.siblings(&ctx.owner.app_rel_path);
                    let base = variant_base(&ctx.page_path_str);

                    #[derive(Clone)]
                    struct CopyStateInfo {
                        route: String,
                        file: String,
                        bytes: Vec<u8>,
                        created_folder: Option<PathBuf>,
                    }

                    let copy_state: Arc<Mutex<Option<CopyStateInfo>>> = Arc::new(Mutex::new(None));
                    let outcome: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({ "error": "too-many" })));
                    let mut saved_doc: Option<DesignCanvas> = None;

                    for n in 2u8..=9u8 {
                        let wanted = format!("{base}-v{n}");
                        if ctx.walk.files.contains_key(&wanted) || ctx.walk.layouts.contains(&wanted) {
                            continue;
                        }
                        let candidates = variant_path_candidates(&ctx.owner, n);
                        let Some(candidate) = candidates.into_iter().find(|c| {
                            route_from_file(ctx.owner.convention, &c.app_rel_path).as_deref() == Some(wanted.as_str())
                        }) else {
                            return Ok(json!({ "error": "no-file" }));
                        };
                        if special_files_lost(&ctx.owner, candidate.new_folder.as_deref(), &siblings) {
                            return Ok(json!({ "error": "special-files" }));
                        }
                        let import_kind = if ctx.owner.app_rel_path.ends_with(".astro") {
                            ImportSourceKind::Astro
                        } else {
                            ImportSourceKind::Ts
                        };
                        if relative_imports_moved(
                            &text,
                            posix_dirname(&ctx.owner.app_rel_path),
                            posix_dirname(&candidate.app_rel_path),
                            import_kind,
                        ) {
                            return Ok(json!({ "error": "relative-imports" }));
                        }
                        let bytes = if tanstack {
                            let (Some(from_id), Some(to_id)) = (
                                tanstack_route_id(&ctx.owner.app_rel_path),
                                tanstack_route_id(&candidate.app_rel_path),
                            ) else {
                                return Ok(json!({ "error": "route-literal" }));
                            };
                            let rewritten = match rewrite_tanstack_literal(&source_bytes, &from_id, &to_id) {
                                RewriteLiteralResult::Bytes(b) => b,
                                RewriteLiteralResult::Refused => return Ok(json!({ "error": "route-literal" })),
                            };
                            if rewritten.len() > DESIGN_SOURCE_MAX_BYTES {
                                return Ok(json!({ "error": "too-large" }));
                            }
                            rewritten
                        } else {
                            source_bytes.clone()
                        };

                        let file = workspace_rel_path(&ctx.app_root, &candidate.app_rel_path);
                        let absolute = resolve_lexical(&ctx.real, &file).to_string_lossy().into_owned();
                        let route = format!("{wanted}{}", ctx.page_query_str);
                        let taken = Arc::new(Mutex::new(false));

                        let outcome_m = Arc::clone(&outcome);
                        let rt_m = Arc::clone(&rt);
                        let frame_id = ctx.frame.id.clone();
                        let app_root_m = ctx.app_root.clone();
                        let page_path_m = ctx.page_path_str.clone();
                        let route_m = route.clone();
                        let file_m = file.clone();

                        let rt_bw = Arc::clone(&rt);
                        let chat_bw = ctx.chat.clone();
                        let ws_bw = ctx.workspace_id.clone();
                        let real_bw = ctx.real.clone();
                        let file_bw = file.clone();
                        let route_bw = route.clone();
                        let bytes_bw = bytes.clone();
                        let create_folder = candidate.new_folder.is_some();
                        let outcome_bw = Arc::clone(&outcome);
                        let copy_state_bw = Arc::clone(&copy_state);
                        let taken_bw = Arc::clone(&taken);

                        let before_write: BeforeWriteHook<'static> = Box::new(move || {
                            Box::pin(async move {
                                let locks = rt_bw.file_locks.clone();
                                locks
                                    .with_lock(&absolute, move || async move {
                                        if !rt_bw.still_framing(&chat_bw.id, &ws_bw).await {
                                            *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                json!({ "error": "unavailable" });
                                            return Err(unchanged_update_err());
                                        }
                                        match rt_bw.writable_workspace(&chat_bw).await {
                                            WritableWorkspaceResult::Writable(r) if r == real_bw => {}
                                            WritableWorkspaceResult::ReadOnly => {
                                                *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                    json!({ "error": "read-only" });
                                                return Err(unchanged_update_err());
                                            }
                                            _ => {
                                                *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                    json!({ "error": "unavailable" });
                                                return Err(unchanged_update_err());
                                            }
                                        }
                                        match write_confined_with_overrides(
                                            &rt_bw,
                                            &real_bw,
                                            &file_bw,
                                            &bytes_bw,
                                            source_mode,
                                            create_folder,
                                        )
                                        .await
                                        {
                                            TargetResult::Ok { created_folder, .. } => {
                                                *copy_state_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                    Some(CopyStateInfo {
                                                        route: route_bw,
                                                        file: file_bw,
                                                        bytes: bytes_bw,
                                                        created_folder,
                                                    });
                                                Ok(())
                                            }
                                            TargetResult::Err { reason, .. } => {
                                                if reason == TargetReason::Exists {
                                                    *taken_bw.lock().unwrap_or_else(|e| e.into_inner()) = true;
                                                }
                                                let code =
                                                    if reason == TargetReason::Io { "io" } else { "not-regular" };
                                                *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                    json!({ "error": code });
                                                Err(unchanged_update_err())
                                            }
                                        }
                                    })
                                    .await
                            }) as BoxFuture<'static, Result<(), DesignCanvasStoreError>>
                        });

                        let res = rt
                            .deps
                            .store
                            .update_try(
                                &ctx.chat.id,
                                move |latest| {
                                    let current = latest.frames.iter().find(|f| f.id == frame_id);
                                    if !shows_same_page(current, &app_root_m, &page_path_m) {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "not-found" });
                                        return Err(unchanged_update_err());
                                    }
                                    let Some(current) = current else {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "not-found" });
                                        return Err(unchanged_update_err());
                                    };
                                    let title = utf16_prefix(&route_m, DesignCanvasLimits::TITLE_CHARS).to_owned();
                                    let placed = place_app_variant(
                                        &latest,
                                        variant_root_of(&latest, current),
                                        AppVariantInput {
                                            id: rt_m.new_id(),
                                            group_id: rt_m.new_id(),
                                            title,
                                            route: route_m.clone(),
                                            viewport,
                                            scale,
                                            label: Some(format!("v{n}")),
                                            created_by: DesignAuthor::Person,
                                            style: AppVariantStyle::default(),
                                        },
                                    );
                                    match placed {
                                        Ok(p) => {
                                            *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) = json!({
                                                "placed": p.frame_id,
                                                "pageId": current.page_id,
                                                "route": route_m,
                                                "file": file_m,
                                            });
                                            Ok(p.doc)
                                        }
                                        Err(err) => {
                                            *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                                json!({ "error": place_variant_refusal_str(err) });
                                            Err(unchanged_update_err())
                                        }
                                    }
                                },
                                ChatUpdateOptions {
                                    workspace_id: Some(ctx.workspace_id.clone()),
                                    before_write: Some(before_write),
                                    by_person: false,
                                },
                            )
                            .await;

                        match res {
                            Ok(read) => saved_doc = Some(read.doc),
                            Err(err) if is_unchanged_update_err(&err) => {}
                            Err(_) => {
                                *outcome.lock().unwrap_or_else(|e| e.into_inner()) = json!({ "error": "io" });
                            }
                        }

                        let was_taken = *taken.lock().unwrap_or_else(|e| e.into_inner());
                        if !was_taken {
                            break;
                        }
                        *outcome.lock().unwrap_or_else(|e| e.into_inner()) = json!({ "error": "too-many" });
                    }

                    let result = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let copy = copy_state.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let Some(copy) = copy else {
                        return Ok(result);
                    };
                    let (Some(saved), Some(placed_id), Some(page_id)) = (
                        saved_doc,
                        result.get("placed").and_then(Value::as_str).map(str::to_owned),
                        result.get("pageId").and_then(Value::as_str).map(str::to_owned),
                    ) else {
                        let code = result.get("error").and_then(Value::as_str).unwrap_or("io");
                        return Ok(json!({ "error": code, "kept": copy.file }));
                    };

                    (rt.deps.broadcast)(DesignCanvasUpdated {
                        workspace_id: ctx.workspace_id.clone(),
                        chat_id: ctx.chat.id.clone(),
                        revision: saved.revision,
                        aiden_turn: None,
                        step: Some(format!("app-page-variant:{}", saved.revision)),
                    });
                    if let Some(ref ledger) = rt.page_ledger {
                        ledger.record(PageLedgerRecord::Copy(PageCopyRecord {
                            chat_id: ctx.chat.id.clone(),
                            workspace_id: ctx.workspace_id.clone(),
                            workspace_root: ctx.real.clone(),
                            app_root: ctx.app_root.clone(),
                            route: copy.route,
                            file: copy.file,
                            digest: page_digest(&copy.bytes),
                            bytes: copy.bytes,
                            mode: source_mode,
                            frame_id: placed_id.clone(),
                            state: CopyState::Present,
                            revision: saved.revision,
                            new_folder: copy.created_folder.is_some(),
                        }));
                    }
                    if rt.still_framing(&ctx.chat.id, &ctx.workspace_id).await {
                        let pages = design_turn_pages(DesignTurnPagesOptions {
                            views: Some(rt.deps.views.clone()),
                            chat_id: ctx.chat.id.clone(),
                            message: Some(DesignViewState {
                                page_id: Some(page_id.clone()),
                                selection: Vec::new(),
                                view_size: None,
                            }),
                            prefer_kept_view: false,
                        });
                        let rt_f = Arc::clone(&rt);
                        let cid_f = ctx.chat.id.clone();
                        let ws_f = ctx.workspace_id.clone();
                        if let Ok(Some(focus_id)) = pages
                            .show(
                                &ctx.workspace_id,
                                &page_id,
                                Some(Box::new(move || {
                                    Box::pin(async move { rt_f.still_framing(&cid_f, &ws_f).await })
                                        as BoxFuture<'static, bool>
                                })),
                            )
                            .await
                            && rt.still_framing(&ctx.chat.id, &ctx.workspace_id).await
                            && let Some(ref send_focus) = rt.deps.send_focus
                        {
                            send_focus(
                                &event,
                                FocusRequest {
                                    chat_id: ctx.chat.id.clone(),
                                    page_id,
                                    frame_ids: vec![placed_id],
                                    focus_id: Some(focus_id),
                                    own: Some(true),
                                },
                            );
                        }
                    }
                    if let Some(cb) = rt.deps.app_frames.as_ref().and_then(|af| af.on_app_frame_added.as_ref()) {
                        cb(viewport.width);
                    }
                    Ok(result)
                })
            }),
        );
    }

    // designCanvas:appPageTrash
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:appPageTrash",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let ctx = match page_file_context(&rt, args.first(), args.get(1)).await? {
                        Ok(c) => c,
                        Err(code) => return Ok(json!({ "error": code })),
                    };
                    let file = workspace_rel_path(&ctx.app_root, &ctx.owner.app_rel_path);
                    if let Err(code) = owner_bytes(&ctx.real, &file, false).await {
                        return Ok(json!({ "error": code }));
                    }
                    let absolute = resolve_lexical(&ctx.real, &file).to_string_lossy().into_owned();
                    let outcome: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({ "error": "io" })));
                    let removed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
                    let taken: Arc<Mutex<Option<(Vec<u8>, u32)>>> = Arc::new(Mutex::new(None));

                    let frame_id = ctx.frame.id.clone();
                    let app_root_m = ctx.app_root.clone();
                    let page_path_m = ctx.page_path_str.clone();
                    let outcome_m = Arc::clone(&outcome);
                    let removed_m = Arc::clone(&removed);

                    let rt_bw = Arc::clone(&rt);
                    let chat_bw = ctx.chat.clone();
                    let ws_bw = ctx.workspace_id.clone();
                    let real_bw = ctx.real.clone();
                    let file_bw = file.clone();
                    let abs_bw = absolute.clone();
                    let outcome_bw = Arc::clone(&outcome);
                    let taken_bw = Arc::clone(&taken);

                    let before_write: BeforeWriteHook<'static> = Box::new(move || {
                        Box::pin(async move {
                            let locks = rt_bw.file_locks.clone();
                            locks
                                .with_lock(&abs_bw, move || async move {
                                    if !rt_bw.still_framing(&chat_bw.id, &ws_bw).await {
                                        *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "unavailable" });
                                        return Err(unchanged_update_err());
                                    }
                                    match rt_bw.writable_workspace(&chat_bw).await {
                                        WritableWorkspaceResult::Writable(r) if r == real_bw => {}
                                        WritableWorkspaceResult::ReadOnly => {
                                            *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                json!({ "error": "read-only" });
                                            return Err(unchanged_update_err());
                                        }
                                        _ => {
                                            *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                json!({ "error": "unavailable" });
                                            return Err(unchanged_update_err());
                                        }
                                    }
                                    let (bytes, mode, target_abs) = match owner_bytes(&real_bw, &file_bw, false).await {
                                        Ok(v) => v,
                                        Err(code) => {
                                            *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                json!({ "error": code });
                                            return Err(unchanged_update_err());
                                        }
                                    };
                                    let Some(trash_fn) =
                                        rt_bw.deps.app_frames.as_ref().and_then(|af| af.trash.as_ref())
                                    else {
                                        *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "unavailable" });
                                        return Err(unchanged_update_err());
                                    };
                                    if trash_fn(target_abs).await.is_err() {
                                        *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "io" });
                                        return Err(unchanged_update_err());
                                    }
                                    *taken_bw.lock().unwrap_or_else(|e| e.into_inner()) = Some((bytes, mode));
                                    Ok(())
                                })
                                .await
                        }) as BoxFuture<'static, Result<(), DesignCanvasStoreError>>
                    });

                    let res = rt
                        .deps
                        .store
                        .update_try(
                            &ctx.chat.id,
                            move |latest| {
                                let target = latest.frames.iter().find(|f| f.id == frame_id);
                                if !shows_same_page(target, &app_root_m, &page_path_m) {
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                        json!({ "error": "not-found" });
                                    return Err(unchanged_update_err());
                                }
                                let matching: Vec<&DesignFrame> = latest
                                    .frames
                                    .iter()
                                    .filter(|f| {
                                        f.kind == DesignFrameKind::App
                                            && f.app_root.as_deref().unwrap_or(".") == app_root_m
                                            && f.route.as_deref().is_some_and(|r| route_page_path(r) == page_path_m)
                                    })
                                    .collect();
                                if matching.is_empty() {
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                        json!({ "error": "not-found" });
                                    return Err(unchanged_update_err());
                                }
                                if matching.iter().any(|f| f.locked == Some(true)) {
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) = json!({ "error": "locked" });
                                    return Err(unchanged_update_err());
                                }
                                let rem_ids: Vec<String> = matching.iter().map(|f| f.id.clone()).collect();
                                let group_ids: Vec<Option<String>> =
                                    matching.iter().map(|f| f.group_id.clone()).collect();
                                let gone: HashSet<String> = rem_ids.iter().cloned().collect();
                                *removed_m.lock().unwrap_or_else(|e| e.into_inner()) = rem_ids;
                                let mut next = latest.clone();
                                next.frames.retain(|f| !gone.contains(&f.id));
                                next.comments = comments_without_frames(&latest.comments, &gone);
                                next = sync_connectors(&next);
                                next = refit_groups(&next, group_ids.iter().map(Option::as_deref));
                                Ok(next)
                            },
                            ChatUpdateOptions {
                                workspace_id: Some(ctx.workspace_id.clone()),
                                before_write: Some(before_write),
                                by_person: true,
                            },
                        )
                        .await;

                    let saved = match res {
                        Ok(read) => Some(read.doc),
                        Err(err) if is_unchanged_update_err(&err) => None,
                        Err(_) => {
                            *outcome.lock().unwrap_or_else(|e| e.into_inner()) = json!({ "error": "io" });
                            None
                        }
                    };

                    let kept_taken = taken.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let Some(saved) = saved else {
                        let Some((bytes, mode)) = kept_taken else {
                            let err_val = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            return Ok(err_val);
                        };
                        let back = rt
                            .file_locks
                            .with_lock(&absolute, || async {
                                write_confined_with_overrides(&rt, &ctx.real, &file, &bytes, mode, false).await
                            })
                            .await;
                        return match back {
                            TargetResult::Ok { .. } => Ok(json!({ "error": "io" })),
                            TargetResult::Err { .. } => Ok(json!({ "error": "io", "restore": "failed" })),
                        };
                    };

                    let (bytes, mode) = kept_taken.unwrap_or_default();
                    let rem_ids = removed.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let route = ctx.frame.route.clone().unwrap_or_else(|| "/".to_owned());
                    (rt.deps.broadcast)(DesignCanvasUpdated {
                        workspace_id: ctx.workspace_id.clone(),
                        chat_id: ctx.chat.id.clone(),
                        revision: saved.revision,
                        aiden_turn: None,
                        step: Some(format!("app-page-trash:{}", saved.revision)),
                    });
                    if let Some(ref ledger) = rt.page_ledger {
                        ledger.record(PageLedgerRecord::Trash(PageTrashRecord {
                            chat_id: ctx.chat.id.clone(),
                            workspace_id: ctx.workspace_id.clone(),
                            workspace_root: ctx.real.clone(),
                            app_root: ctx.app_root.clone(),
                            route: route.clone(),
                            file: file.clone(),
                            digest: page_digest(&bytes),
                            bytes,
                            mode,
                            frame_ids: rem_ids.clone(),
                            state: TrashState::Trashed,
                            revision: saved.revision,
                        }));
                    }
                    Ok(json!({
                        "trashed": file,
                        "route": route,
                        "removed": rem_ids,
                        "revision": saved.revision,
                    }))
                })
            }),
        );
    }

    // designCanvas:appAdoptPlan
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:appAdoptPlan",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let frame_id = parse_adopt_plan_request(args.get(1))?;
                    match plan_adopt(&rt, args.first(), &frame_id, None).await? {
                        Ok(ctx) => Ok(json!({ "plan": ctx.plan.to_json() })),
                        Err(mut refusal) => {
                            if refusal.error == "moved" {
                                refusal.error = "unavailable";
                            }
                            Ok(refusal.to_json())
                        }
                    }
                })
            }),
        );
    }

    // designCanvas:appAdopt
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:appAdopt",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let req = parse_adopt_request(args.get(1))?;
                    let ctx = match plan_adopt(&rt, args.first(), &req.frame_id, Some(&req.workspace_id)).await? {
                        Ok(c) => c,
                        Err(refusal) => return Ok(refusal.to_json()),
                    };
                    let plan_trashed_files: Vec<String> = ctx.plan.trashed.iter().map(|(_, f)| f.clone()).collect();
                    if req.expect_original != ctx.plan.original_file || req.expect_trashed != plan_trashed_files {
                        return Ok(json!({ "error": "changed", "plan": ctx.plan.to_json() }));
                    }

                    let after_digest = page_digest(&ctx.after);
                    let progress = Arc::new(Mutex::new(AdoptProgress {
                        original_file: ctx.plan.original_file.clone(),
                        workspace_root: ctx.real.clone(),
                        before: ctx.original_bytes.clone(),
                        after_digest: after_digest.clone(),
                        touched: false,
                        handle: None,
                        trashed: Vec::new(),
                    }));
                    let rolled_back_json = |unrestored: Vec<String>| -> Value {
                        if unrestored.is_empty() {
                            json!({ "error": "io" })
                        } else {
                            json!({ "error": "io", "unrestored": unrestored })
                        }
                    };

                    let outcome: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
                    let replan = Arc::new(Mutex::new(false));
                    let removed_frames: Arc<Mutex<Vec<DesignFrame>>> = Arc::new(Mutex::new(Vec::new()));
                    let found_orig: Arc<Mutex<Option<(Vec<u8>, u32)>>> = Arc::new(Mutex::new(None));
                    let moved_dirs: Arc<Mutex<Vec<AdoptTrashedFile>>> = Arc::new(Mutex::new(Vec::new()));

                    let orig_fid_m = ctx.plan.original_frame_id.clone();
                    let req_fid_m = req.frame_id.clone();
                    let app_root_m = ctx.app_root.clone();
                    let orig_pp_m = ctx.original_page_path.clone();
                    let dir_pp_m = ctx.direction_page_path.clone();
                    let dir_paths_m = ctx.direction_paths.clone();
                    let plan_n_m = ctx.plan.n;
                    let outcome_m = Arc::clone(&outcome);
                    let replan_m = Arc::clone(&replan);
                    let removed_m = Arc::clone(&removed_frames);

                    let rt_bw = Arc::clone(&rt);
                    let chat_bw = ctx.chat.clone();
                    let ws_bw = ctx.workspace_id.clone();
                    let real_bw = ctx.real.clone();
                    let absolutes_bw = ctx.absolutes.clone();
                    let directions_bw = ctx.directions.clone();
                    let orig_file_bw = ctx.plan.original_file.clone();
                    let after_bw = ctx.after.clone();
                    let progress_bw = Arc::clone(&progress);
                    let outcome_bw = Arc::clone(&outcome);
                    let replan_bw = Arc::clone(&replan);
                    let found_bw = Arc::clone(&found_orig);
                    let moved_bw = Arc::clone(&moved_dirs);

                    let before_write: BeforeWriteHook<'static> = Box::new(move || {
                        Box::pin(async move {
                            let locks = rt_bw.file_locks.clone();
                            with_all_file_locks(&locks, &absolutes_bw, move || async move {
                                if !(rt_bw.deps.enabled)()
                                    || !rt_bw.deps.app_frames.as_ref().is_some_and(|af| (af.enabled)())
                                    || !rt_bw.still_framing(&chat_bw.id, &ws_bw).await
                                {
                                    *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(json!({ "error": "unavailable" }));
                                    return Err(unchanged_update_err());
                                }
                                match rt_bw.writable_workspace(&chat_bw).await {
                                    WritableWorkspaceResult::Writable(r) if r == real_bw => {}
                                    WritableWorkspaceResult::ReadOnly => {
                                        *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some(json!({ "error": "read-only" }));
                                        return Err(unchanged_update_err());
                                    }
                                    _ => {
                                        *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some(json!({ "error": "unavailable" }));
                                        return Err(unchanged_update_err());
                                    }
                                }
                                // 1. Re-read every direction file under locks and confirm unchanged digest
                                let mut now_dirs: Vec<AdoptTrashedFile> = Vec::with_capacity(directions_bw.len());
                                for (d_route, d_file, d_digest) in &directions_bw {
                                    let Ok((bytes, mode, _)) = owner_bytes(&real_bw, d_file, true).await else {
                                        *replan_bw.lock().unwrap_or_else(|e| e.into_inner()) = true;
                                        return Err(unchanged_update_err());
                                    };
                                    if page_digest(&bytes) != *d_digest {
                                        *replan_bw.lock().unwrap_or_else(|e| e.into_inner()) = true;
                                        return Err(unchanged_update_err());
                                    }
                                    now_dirs.push(AdoptTrashedFile {
                                        file: d_file.clone(),
                                        route: d_route.clone(),
                                        bytes,
                                        mode,
                                        digest: d_digest.clone(),
                                    });
                                }
                                // 2. Open original through one confined handle
                                let handle =
                                    match rewrite_confined_with_overrides(&rt_bw, &real_bw, &orig_file_bw).await {
                                        Ok(h) => h,
                                        Err(reason) => {
                                            *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                Some(json!({ "error": adopt_rewrite_refusal_str(reason) }));
                                            return Err(unchanged_update_err());
                                        }
                                    };
                                let dir_sum: usize = now_dirs.iter().map(|d| d.bytes.len()).sum();
                                if handle.before().len() + after_bw.len() + dir_sum > ADOPT_LIMITS.kept_bytes {
                                    handle.close().await;
                                    *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(json!({ "error": "too-large" }));
                                    return Err(unchanged_update_err());
                                }
                                let before_bytes = handle.before().to_vec();
                                let orig_mode = handle.mode();
                                {
                                    let mut p = progress_bw.lock().unwrap_or_else(|e| e.into_inner());
                                    p.before = before_bytes.clone();
                                    p.handle = Some(Arc::clone(&handle));
                                }
                                // 3. Write `after` in place
                                let write_res = handle.write(&after_bw).await;
                                match write_res {
                                    RewriteWriteOutcome::Ok => {
                                        {
                                            let mut p = progress_bw.lock().unwrap_or_else(|e| e.into_inner());
                                            p.touched = true;
                                            p.handle = None;
                                        }
                                        *found_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some((before_bytes, orig_mode));
                                        handle.close().await;
                                    }
                                    RewriteWriteOutcome::Err { reason, touched } => {
                                        if !touched {
                                            {
                                                let mut p = progress_bw.lock().unwrap_or_else(|e| e.into_inner());
                                                p.handle = None;
                                            }
                                            handle.close().await;
                                            let code =
                                                if reason == RewriteWriteFailure::Io { "io" } else { "not-regular" };
                                            *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                                Some(json!({ "error": code }));
                                            return Err(unchanged_update_err());
                                        }
                                        let snap_prog = {
                                            let mut p = progress_bw.lock().unwrap_or_else(|e| e.into_inner());
                                            p.touched = true;
                                            AdoptProgress {
                                                original_file: p.original_file.clone(),
                                                workspace_root: p.workspace_root.clone(),
                                                before: p.before.clone(),
                                                after_digest: p.after_digest.clone(),
                                                touched: true,
                                                handle: p.handle.clone(),
                                                trashed: p.trashed.clone(),
                                            }
                                        };
                                        let unrestored = if let Some(rb_deps) = build_rollback_deps(&rt_bw) {
                                            rollback_while_locked(&snap_prog, &rb_deps).await
                                        } else {
                                            vec![orig_file_bw.clone()]
                                        };
                                        {
                                            let mut p = progress_bw.lock().unwrap_or_else(|e| e.into_inner());
                                            p.handle = None;
                                        }
                                        handle.close().await;
                                        *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some(rolled_back_json(unrestored));
                                        return Err(unchanged_update_err());
                                    }
                                }
                                // 4. Move every direction file to Trash in plan order
                                let Some(trash_fn) = rt_bw.deps.app_frames.as_ref().and_then(|af| af.trash.as_ref())
                                else {
                                    return Err(DesignCanvasStoreError::Unavailable("unavailable".to_owned()));
                                };
                                for entry in &now_dirs {
                                    let target = resolve_lexical(&real_bw, &entry.file);
                                    if trash_fn(target).await.is_err() {
                                        let snap_prog = {
                                            let p = progress_bw.lock().unwrap_or_else(|e| e.into_inner());
                                            AdoptProgress {
                                                original_file: p.original_file.clone(),
                                                workspace_root: p.workspace_root.clone(),
                                                before: p.before.clone(),
                                                after_digest: p.after_digest.clone(),
                                                touched: p.touched,
                                                handle: None,
                                                trashed: p.trashed.clone(),
                                            }
                                        };
                                        let unrestored = if let Some(rb_deps) = build_rollback_deps(&rt_bw) {
                                            rollback_while_locked(&snap_prog, &rb_deps).await
                                        } else {
                                            vec![orig_file_bw.clone()]
                                        };
                                        *outcome_bw.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some(rolled_back_json(unrestored));
                                        return Err(unchanged_update_err());
                                    }
                                    progress_bw.lock().unwrap_or_else(|e| e.into_inner()).trashed.push((
                                        entry.file.clone(),
                                        entry.bytes.clone(),
                                        entry.mode,
                                    ));
                                }
                                *moved_bw.lock().unwrap_or_else(|e| e.into_inner()) = now_dirs;
                                Ok(())
                            })
                            .await
                        }) as BoxFuture<'static, Result<(), DesignCanvasStoreError>>
                    });

                    let res = rt
                        .deps
                        .store
                        .update_try(
                            &ctx.chat.id,
                            move |latest| {
                                let original = latest.frames.iter().find(|f| f.id == orig_fid_m);
                                let direction = latest.frames.iter().find(|f| f.id == req_fid_m);
                                let now = direction_of(&latest, &req_fid_m);
                                let same_set = now.as_ref().is_some_and(|d| {
                                    d.original.id == orig_fid_m
                                        && d.n == plan_n_m
                                        && set_directions(&latest, d.original).paths == dir_paths_m
                                });
                                if !shows_same_page(original, &app_root_m, &orig_pp_m)
                                    || !shows_same_page(direction, &app_root_m, &dir_pp_m)
                                    || !same_set
                                {
                                    *replan_m.lock().unwrap_or_else(|e| e.into_inner()) = true;
                                    return Err(unchanged_update_err());
                                }
                                let dir_refs: Vec<&str> = dir_paths_m.iter().map(String::as_str).collect();
                                let ci = AdoptCanvasInput {
                                    original_id: &orig_fid_m,
                                    app_root: &app_root_m,
                                    direction_paths: &dir_refs,
                                };
                                if !adopt_locked_frames(&latest, ci).is_empty() {
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(json!({ "error": "locked" }));
                                    return Err(unchanged_update_err());
                                }
                                let change = adopt_canvas_change(&latest, ci);
                                let gone: HashSet<String> = change.removed.iter().cloned().collect();
                                *removed_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                    latest.frames.iter().filter(|f| gone.contains(&f.id)).cloned().collect();
                                Ok(change.doc)
                            },
                            ChatUpdateOptions {
                                workspace_id: Some(ctx.workspace_id.clone()),
                                before_write: Some(before_write),
                                by_person: true,
                            },
                        )
                        .await;

                    let saved = match res {
                        Ok(read) => Some(read.doc),
                        Err(err) if is_unchanged_update_err(&err) => None,
                        Err(_) => {
                            // Canvas write failed after before_write: roll back under fresh locks
                            let snap_prog = {
                                let p = progress.lock().unwrap_or_else(|e| e.into_inner());
                                AdoptProgress {
                                    original_file: p.original_file.clone(),
                                    workspace_root: p.workspace_root.clone(),
                                    before: p.before.clone(),
                                    after_digest: p.after_digest.clone(),
                                    touched: p.touched,
                                    handle: None,
                                    trashed: p.trashed.clone(),
                                }
                            };
                            let val = if snap_prog.touched || !snap_prog.trashed.is_empty() {
                                let unrestored = with_all_file_locks(&rt.file_locks, &ctx.absolutes, || async {
                                    if let Some(rb_deps) = build_rollback_deps(&rt) {
                                        rollback_while_locked(&snap_prog, &rb_deps).await
                                    } else {
                                        let mut u = vec![snap_prog.original_file.clone()];
                                        for (f, _, _) in &snap_prog.trashed {
                                            u.push(f.clone());
                                        }
                                        u
                                    }
                                })
                                .await;
                                rolled_back_json(unrestored)
                            } else {
                                json!({ "error": "io" })
                            };
                            *outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(val);
                            None
                        }
                    };

                    if *replan.lock().unwrap_or_else(|e| e.into_inner()) {
                        return match plan_adopt(&rt, args.first(), &req.frame_id, Some(&req.workspace_id)).await? {
                            Ok(again) => Ok(json!({ "error": "changed", "plan": again.plan.to_json() })),
                            Err(refusal) => Ok(refusal.to_json()),
                        };
                    }

                    let found = found_orig.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let (Some(saved), Some((orig_before, orig_mode))) = (saved, found) else {
                        let out = outcome
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone()
                            .unwrap_or_else(|| json!({ "error": "io" }));
                        return Ok(out);
                    };

                    let moved = moved_dirs.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let rem_frames = removed_frames.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let rem_ids: Vec<String> = rem_frames.iter().map(|f| f.id.clone()).collect();
                    let mut route_keys_set = HashSet::new();
                    let mut route_keys = Vec::new();
                    for f in &rem_frames {
                        if let (Some(ar), Some(r)) = (f.app_root.as_deref(), f.route.as_deref()) {
                            let k = app_route_key(ar, r);
                            if route_keys_set.insert(k.clone()) {
                                route_keys.push(k);
                            }
                        }
                    }

                    (rt.deps.broadcast)(DesignCanvasUpdated {
                        workspace_id: ctx.workspace_id.clone(),
                        chat_id: ctx.chat.id.clone(),
                        revision: saved.revision,
                        aiden_turn: None,
                        step: Some(format!("app-adopt:{}", saved.revision)),
                    });
                    if let Some(ref ledger) = rt.page_ledger {
                        ledger.record(PageLedgerRecord::Adopt(PageAdoptRecord {
                            chat_id: ctx.chat.id.clone(),
                            workspace_id: ctx.workspace_id.clone(),
                            workspace_root: ctx.real.clone(),
                            app_root: ctx.app_root.clone(),
                            revision: saved.revision,
                            n: usize::from(ctx.plan.n),
                            state: AdoptState::Adopted,
                            original: AdoptOriginal {
                                file: ctx.plan.original_file.clone(),
                                route: ctx.plan.original_route.clone(),
                                before_digest: page_digest(&orig_before),
                                after_digest: after_digest.clone(),
                                before: orig_before,
                                after: ctx.after.clone(),
                                mode: orig_mode,
                            },
                            trashed: moved.clone(),
                            frame_ids: rem_ids.clone(),
                            route_keys,
                        }));
                    }
                    if let Some(cb) = rt.deps.app_frames.as_ref().and_then(|af| af.on_direction_adopted.as_ref()) {
                        cb();
                    }
                    if let Some(page_id) =
                        saved.frames.iter().find(|f| f.id == ctx.plan.original_frame_id).map(|f| f.page_id.clone())
                        && rt.still_framing(&ctx.chat.id, &ctx.workspace_id).await
                    {
                        let pages = design_turn_pages(DesignTurnPagesOptions {
                            views: Some(rt.deps.views.clone()),
                            chat_id: ctx.chat.id.clone(),
                            message: Some(DesignViewState {
                                page_id: Some(page_id.clone()),
                                selection: Vec::new(),
                                view_size: None,
                            }),
                            prefer_kept_view: false,
                        });
                        let rt_f = Arc::clone(&rt);
                        let cid_f = ctx.chat.id.clone();
                        let ws_f = ctx.workspace_id.clone();
                        if let Ok(Some(focus_id)) = pages
                            .show(
                                &ctx.workspace_id,
                                &page_id,
                                Some(Box::new(move || {
                                    Box::pin(async move { rt_f.still_framing(&cid_f, &ws_f).await })
                                        as BoxFuture<'static, bool>
                                })),
                            )
                            .await
                            && rt.still_framing(&ctx.chat.id, &ctx.workspace_id).await
                            && let Some(ref send_focus) = rt.deps.send_focus
                        {
                            send_focus(
                                &event,
                                FocusRequest {
                                    chat_id: ctx.chat.id.clone(),
                                    page_id,
                                    frame_ids: vec![ctx.plan.original_frame_id.clone()],
                                    focus_id: Some(focus_id),
                                    own: Some(true),
                                },
                            );
                        }
                    }

                    let trashed_files: Vec<String> = moved.iter().map(|m| m.file.clone()).collect();
                    Ok(json!({
                        "adopted": {
                            "original": ctx.plan.original_file,
                            "trashed": trashed_files,
                        },
                        "originalFrameId": ctx.plan.original_frame_id,
                        "removed": rem_ids,
                        "revision": saved.revision,
                        "n": ctx.plan.n,
                    }))
                })
            }),
        );
    }
}
