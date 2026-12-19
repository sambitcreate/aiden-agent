//! Canonical runtime re-exports and thin IPC glue for `designCanvas:*` handlers.
//!
//! All domain logic lives in the canonical modules:
//! - [`aiden_chats::application::design::DesignRefusedWorkspaces`]
//! - [`crate::app_frames`] (`app_frame_errors`, `app_frame_registry`, `element_source`, `running_app_origin`)
//! - [`crate::components`] (`component_snapshot_queue`, `place_component_cards`)
//! - [`crate::design_md`] (`reader`, `locate`, `tool`, `support::read_canvas_config`)
//! - [`crate::canvas_store::lazy_main`] (`DesignCanvasLoader`)
//! - [`crate::app_server_a`] (`app_page_files`, `app_page_files_core`, `app_routes_core`, `app_adopt_core`)
//! - [`aiden_genui_core`] (`generative_ui::is_html_artifact_media_id`, `html::validate_generative_ui_html`)

#![expect(clippy::type_complexity, reason = "handler glue callback types")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_design_core::app_frame::is_app_root;
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
};
use serde_json::{Map, Value, json};

pub use aiden_chats::application::design::DesignRefusedWorkspaces;
pub use aiden_genui_core::generative_ui::is_html_artifact_media_id;
pub use aiden_genui_core::html::validate_generative_ui_html;

pub use crate::app_frames::app_frame_errors::{
    DesignAppFrameErrors, FrameErrorReportInput, FrameErrorServerKind, StoredFrameError,
};
pub use crate::app_frames::app_frame_registry::{
    AdmitFrameInfo, AdmitInitiator, AdmitNavigation, AdmitOutcome, AppFrameRegistry, AppFrameRegistryOptions,
    ExpectPlacementOutcome,
};
pub use crate::app_frames::element_source::{ElementSourceRequest, ResolvedElementSource, resolve_element_source};
pub use crate::app_frames::running_app_origin::{
    AppOriginOwner, BoardOriginOwner, BoardServerTag, RunningAppProvider, RunningAppServers, RunningBoardProvider,
    running_app_origin, running_board_origin,
};
pub use crate::app_server_a::app_adopt_core::{
    ADOPT_LIMITS, AdoptDirection, AdoptOwners, AdoptOwnersInput, AdoptOwnersRefusal, AdoptRefusal, AdoptedBytesInput,
    AdoptedBytesRefusal, DirectionPathInput, adopt_owners, adopt_special_files_lost, adopted_bytes,
};
pub use crate::app_server_a::app_page_files::{RouteFileWalk, route_files};
pub use crate::app_server_a::app_page_files_core::{
    AppPageRefusal, ImportSourceKind, OwnerFile, OwnerLookup, RewriteLiteralResult, VariantPathCandidate, owner_of,
    relative_imports_moved, rewrite_tanstack_literal, special_files_lost, tanstack_route_id, variant_path_candidates,
    workspace_rel_path,
};
pub use crate::app_server_a::app_routes_core::{RouteApp, RouteConvention, route_file_entries, route_from_file};
pub use crate::app_server_a::route_fs::RealRouteFs;
pub use crate::app_server_a::server_core::posix_dirname;
pub use crate::canvas_store::lazy_main::{
    DesignCanvasFlushableModule, DesignCanvasFlushableViews, DesignCanvasLoader, DesignCanvasLoaderDeps,
    FlushViewsOptions,
};
pub use crate::canvas_store::store::BoxFuture;
pub use crate::components::common::{DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus, DesignStartedBy};
pub use crate::components::component_snapshot_queue::{
    BeforeRenderFn, ComponentSnapshotJobInput, ComponentSnapshotQueue, ComponentSnapshotQueueStats,
    ComponentSnapshotRenderFailure, ComponentSnapshotRenderRequest, ComponentSnapshotRenderResult,
    ComponentSnapshotVerifyStatus, SnapshotRenderFn, VerifyRunningFn, create_component_snapshot_queue,
};
pub use crate::components::place_component_cards::{
    ComponentGridCardSpec, PlaceComponentCardGridInput, PlaceComponentCardGridResult, place_component_card_grid,
};
pub use crate::design_md::locate::{LocatedDesignMd, locate_design_md};
pub use crate::design_md::reader::{DesignMdReadOptions, DesignMdReader, DesignMdState};
pub use crate::design_md::support::read_canvas_config;
pub use crate::design_md::tool::draft_target;

use crate::canvas_tools::page_files::is_path_inside;

/// Maximum findings emitted by `designCanvas:designSystem` (`DESIGN_SYSTEM_MAX_FINDINGS`).
pub const DESIGN_SYSTEM_MAX_FINDINGS: usize = 50;

/// App status entry returned by the handler app-server seam.
#[derive(Debug, Clone)]
pub struct HandlerAppStatus {
    /// Owning workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// `"started"` or `"attached"`.
    pub source: String,
    /// Display framework label.
    pub framework_label: String,
    /// Lifecycle phase.
    pub phase: DesignAppPhase,
    /// Running origin, e.g. `http://127.0.0.1:5173`.
    pub origin: Option<String>,
    /// Running port.
    pub port: Option<u16>,
}

/// App candidate entry in a workspace snapshot.
#[derive(Debug, Clone)]
pub struct HandlerAppCandidate {
    /// App root.
    pub app_root: String,
    /// The app's package name, when it has one.
    pub name: Option<String>,
    /// Optional framework id (`"next"`, `"tanstack-router"`, `"vite"`, ...).
    pub framework: Option<String>,
    /// Display framework label.
    pub framework_label: String,
    /// True when this is a scaffolded mock design app (`mock: true`).
    pub mock: bool,
}

/// Workspace apps snapshot returned by `deps.app_frames.apps_snapshot`.
#[derive(Debug, Clone)]
pub struct HandlerAppsSnapshot {
    /// Workspace id.
    pub workspace_id: String,
    /// `"single" | "choose" | "react-nonweb" | "none" | "unavailable"`.
    pub target: String,
    /// Known app statuses.
    pub apps: Vec<HandlerAppStatus>,
    /// Detected app candidates.
    pub candidates: Vec<HandlerAppCandidate>,
    /// Chosen app roots.
    pub chosen: Vec<String>,
}

struct SnapshotAppProvider {
    snapshot: DesignAppsSnapshot,
    app_for_origin: Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>,
}

impl RunningAppProvider for SnapshotAppProvider {
    fn snapshot<'a>(&'a self, _workspace_id: &'a str) -> crate::app_frames::support::BoxFuture<'a, DesignAppsSnapshot> {
        let snap = self.snapshot.clone();
        Box::pin(async move { snap })
    }

    fn app_for_origin(&self, origin: &str) -> Option<AppOriginOwner> {
        (self.app_for_origin)(origin).map(|(workspace_id, app_root)| AppOriginOwner { workspace_id, app_root })
    }
}

struct SnapshotBoardProvider {
    snapshot: DesignBoardSnapshot,
    board_for_origin: Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>,
}

impl RunningBoardProvider for SnapshotBoardProvider {
    fn snapshot<'a>(
        &'a self,
        _workspace_id: &'a str,
    ) -> crate::app_frames::support::BoxFuture<'a, DesignBoardSnapshot> {
        let snap = self.snapshot.clone();
        Box::pin(async move { snap })
    }

    fn board_for_origin(&self, origin: &str) -> Option<BoardOriginOwner> {
        (self.board_for_origin)(origin).map(|(workspace_id, app_root)| BoardOriginOwner {
            workspace_id,
            app_root,
            server: BoardServerTag::Board,
        })
    }
}

/// Convert [`HandlerAppStatus`] into canonical [`DesignAppStatus`].
pub fn handler_app_to_design_status(a: &HandlerAppStatus) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: a.workspace_id.clone(),
        app_root: a.app_root.clone(),
        source: if a.source == "attached" { DesignAppSource::Attached } else { DesignAppSource::Started },
        url: a.origin.clone(),
        framework: None,
        framework_label: a.framework_label.clone(),
        manager: None,
        script: None,
        phase: a.phase,
        since: 0,
        origin: a.origin.clone(),
        port: a.port,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 0,
    }
}

/// Verify and return the running origin for an app frame using canonical [`running_app_origin`].
pub async fn running_app_origin_from_snapshot(
    snapshot: &HandlerAppsSnapshot,
    workspace_id: &str,
    app_root: &str,
    app_for_origin: &Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>,
) -> Option<String> {
    let design_snap = DesignAppsSnapshot {
        workspace_id: snapshot.workspace_id.clone(),
        target: DesignAppsTarget::None,
        apps: snapshot.apps.iter().map(handler_app_to_design_status).collect(),
        candidates: Vec::new(),
        chosen: snapshot.chosen.clone(),
    };
    let live = RunningAppServers {
        apps: Arc::new(SnapshotAppProvider { snapshot: design_snap, app_for_origin: Arc::clone(app_for_origin) }),
        boards: None,
    };
    running_app_origin(&live, workspace_id, app_root).await
}

/// Verify and return the running origin for a component board using canonical [`running_board_origin`].
pub async fn running_board_origin_from_snapshot(
    snapshot: &DesignBoardSnapshot,
    workspace_id: &str,
    app_root: &str,
    board_for_origin: &Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>,
) -> Option<String> {
    let provider: Arc<dyn RunningBoardProvider> =
        Arc::new(SnapshotBoardProvider { snapshot: snapshot.clone(), board_for_origin: Arc::clone(board_for_origin) });
    running_board_origin(Some(&provider), workspace_id, app_root).await
}

/// Validate `app_root` against `workspace_root` on a blocking worker: must be a valid app root
/// naming an existing directory inside `workspace_root`.
pub async fn checked_app_root(workspace_root: PathBuf, raw: Option<Value>) -> Option<String> {
    let root = match raw {
        None => ".".to_owned(),
        Some(Value::String(s)) => {
            if !is_app_root(&s) {
                return None;
            }
            s
        }
        Some(_) => return None,
    };
    tokio::task::spawn_blocking(move || {
        let canon_ws = fs::canonicalize(&workspace_root).ok()?;
        let target = if root == "." { canon_ws.clone() } else { canon_ws.join(&root) };
        let canon_target = fs::canonicalize(&target).ok()?;
        if !is_path_inside(&canon_ws, &canon_target, true) {
            return None;
        }
        let meta = fs::metadata(&canon_target).ok()?;
        if !meta.is_dir() {
            return None;
        }
        Some(root)
    })
    .await
    .ok()
    .flatten()
}

/// Read, lint, and format `DESIGN.md` using the canonical [`DesignMdReader`], [`locate_design_md`],
/// [`read_canvas_config`], and [`draft_target`] (matching `main/handlers/design-canvas.ts:2350-2392`).
pub async fn read_design_system_json(reader: &DesignMdReader, workspace_root: &Path, app_root: &str) -> Value {
    let root_for_cfg = workspace_root.to_path_buf();
    let config = tokio::task::spawn_blocking(move || read_canvas_config(&root_for_cfg)).await.ok().flatten();
    let located = match locate_design_md(workspace_root, app_root, config.as_ref(), None).await {
        Ok(loc) => loc,
        Err(_) => LocatedDesignMd::Missing { searched: Vec::new(), override_wait: None },
    };
    let state = match reader
        .read(
            workspace_root,
            &located,
            DesignMdReadOptions { report: false, signal: None, component_refs_app_root: Some(app_root.to_owned()) },
        )
        .await
    {
        Ok(s) => s,
        Err(_) => DesignMdState::Missing { searched: Vec::new() },
    };

    match state {
        DesignMdState::Ok(ok) => {
            let mut out = Map::new();
            out.insert("status".to_owned(), Value::from("ok"));
            out.insert("appRoot".to_owned(), Value::from(app_root));
            out.insert("path".to_owned(), Value::from(ok.path));
            out.insert("hash".to_owned(), Value::from(ok.hash));
            out.insert("tokens".to_owned(), serde_json::to_value(&ok.tokens).unwrap_or(Value::Array(Vec::new())));
            out.insert(
                "components".to_owned(),
                serde_json::to_value(&ok.components).unwrap_or(Value::Array(Vec::new())),
            );
            out.insert("prose".to_owned(), serde_json::to_value(&ok.prose).unwrap_or(json!({})));
            if let Some(ref refs) = ok.component_refs {
                out.insert("componentRefs".to_owned(), serde_json::to_value(refs).unwrap_or(Value::Array(Vec::new())));
            }
            out.insert("summary".to_owned(), serde_json::to_value(ok.summary).unwrap_or(json!({})));
            out.insert("sections".to_owned(), serde_json::to_value(&ok.sections).unwrap_or(Value::Array(Vec::new())));
            let findings: Vec<Value> = ok
                .findings
                .iter()
                .take(DESIGN_SYSTEM_MAX_FINDINGS)
                .map(|f| {
                    let mut m = Map::new();
                    m.insert("severity".to_owned(), serde_json::to_value(f.severity).unwrap_or(Value::from("error")));
                    if let Some(ref rule) = f.rule {
                        m.insert("rule".to_owned(), Value::from(rule.as_str()));
                    }
                    if let Some(ref path) = f.path {
                        m.insert("path".to_owned(), Value::from(path.as_str()));
                    }
                    m.insert("message".to_owned(), Value::from(f.message.as_str()));
                    Value::Object(m)
                })
                .collect();
            out.insert("findings".to_owned(), Value::Array(findings));
            Value::Object(out)
        }
        other => {
            let mut out = Map::new();
            out.insert("status".to_owned(), Value::from(other.status_str()));
            out.insert("appRoot".to_owned(), Value::from(app_root));
            match other {
                DesignMdState::Missing { .. } => {
                    out.insert("target".to_owned(), Value::from(draft_target(config.as_ref(), app_root)));
                }
                DesignMdState::TooLarge { path, .. } | DesignMdState::Unreadable { path, .. } => {
                    out.insert("path".to_owned(), Value::from(path));
                }
                DesignMdState::Failed { path, component_refs, .. } => {
                    out.insert("path".to_owned(), Value::from(path));
                    if let Some(refs) = component_refs {
                        out.insert(
                            "componentRefs".to_owned(),
                            serde_json::to_value(&refs).unwrap_or(Value::Array(Vec::new())),
                        );
                    }
                }
                DesignMdState::Invalid { .. } | DesignMdState::Ok(_) => {}
            }
            Value::Object(out)
        }
    }
}

/// Extract the path portion of a route (strip `?query` / `#hash`).
pub fn route_page_path(route: &str) -> String {
    aiden_design_core::app_directions::page_path(route).0
}

/// Extract the query portion of a route (e.g. `"?a=1"` or `""`).
pub fn route_page_query(route: &str) -> String {
    match route.find('?') {
        Some(idx) => route[idx..].to_owned(),
        None => String::new(),
    }
}
