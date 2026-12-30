//! Test-only fake IPC transport, scripted replies, call recorders, theme fixtures,
//! and adjacent-composer wrapper host for `canvas_shell` integration tests.
//!
//! All scripted fakes, call recording vectors, and adjacent-composer test scaffolding
//! live strictly here (never in `src/canvas_shell/**`).

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use aiden_design_canvas::app_server_a::app_records::DesignBoardRuntime;
use aiden_design_canvas::components::common::{DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::app_frame_errors::AppFrameErrorReport;
use aiden_design_core::design_app::{
    DesignAppCandidate, DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
    FrameworkId,
};
use aiden_design_core::frame_export::DesignExportFormat;
use aiden_design_core::schema::{DesignCanvas, DesignFrameKind, empty_design_canvas};
use aiden_design_core::tweaks::DesignTweakValues;
use aiden_feature_design_mode::canvas_shell::design_canvas_state::{
    AdoptPlan, AppAdoptReply, AppFrameMountReply, AppPageTrashReply, AppPageVariantReply, ArtifactSrcReply,
    BakeTweaksReply, CopyImageReply, DesignCanvasIpc, DesignCanvasSaveOptions, DesignCanvasShell, DesignSystemPayload,
    FrameSourceReply, GrantReply, IpcDispatch, PickFileReply, PlaceComponentsReply, PlaceStylesReply,
    UndoBakeTweaksReply,
};
use aiden_feature_design_mode::canvas_shell::design_canvas_sync::DesignCanvasSaveReply;
use aiden_feature_design_mode::canvas_shell::design_canvas_view::{HasDesignCanvasShell, design_canvas_view_with};
use aiden_feature_design_mode::canvas_shell::design_view::{DesignViewReport, KeptDesignView};
use aiden_feature_design_mode::frame_helpers::styles_frame_data::StylesWatchAnswer;
use aiden_feature_design_mode::inspect::ResolvedSource;
use aiden_theme::generated::RADII;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El, TextEdit, row, text_input};

/// One recorded `designCanvas:save` IPC call.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedSaveCall {
    pub req_id: u64,
    pub chat_id: String,
    pub doc: DesignCanvas,
    pub base_revision: u64,
    pub options: DesignCanvasSaveOptions,
}

/// Scripted reply for `designCanvas:get` in tests.
#[derive(Debug, Clone)]
pub enum ScriptedGetReply {
    Immediate(Result<DesignCanvas, String>),
    Pending,
    Held(u64),
}

/// Dynamic save-reply callback used by tests that inspect the outgoing document.
pub type DynamicSaveReplyFn = Box<dyn FnOnce(&DesignCanvas, u64) -> DesignCanvasSaveReply>;

/// Scripted reply for `designCanvas:save` in tests.
pub enum ScriptedSaveReply {
    Immediate(DesignCanvasSaveReply),
    Pending,
    Held(u64),
    Dynamic(DynamicSaveReplyFn),
}

impl std::fmt::Debug for ScriptedSaveReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Immediate(r) => f.debug_tuple("Immediate").field(r).finish(),
            Self::Pending => f.write_str("Pending"),
            Self::Held(tag) => f.debug_tuple("Held").field(tag).finish(),
            Self::Dynamic(_) => f.write_str("Dynamic(..)"),
        }
    }
}

/// Full-featured test double implementing [`DesignCanvasIpc`].
pub struct FakeDesignCanvasIpc {
    pub bridge_id: u64,
    pub stored: DesignCanvas,
    pub scripted_gets: VecDeque<ScriptedGetReply>,
    pub scripted_saves: VecDeque<ScriptedSaveReply>,
    pub held_get_req_ids: Vec<u64>,
    pub held_save_req_ids: Vec<u64>,
    pub held_gets: BTreeMap<u64, u64>,
    pub held_saves: BTreeMap<u64, u64>,

    pub kept_views: BTreeMap<String, KeptDesignView>,
    pub grant_reply: GrantReply,
    pub hold_grants: bool,
    pub grant_generations: Vec<u64>,
    pub pick_file_replies: VecDeque<PickFileReply>,
    pub artifacts: BTreeMap<String, Option<ArtifactSrcReply>>,
    pub capture_reply: Option<String>,
    pub hold_captures: bool,
    pub capture_req_ids: Vec<u64>,
    pub copy_image_reply: CopyImageReply,
    pub apps_snapshot: DesignAppsSnapshot,
    pub board_running_roots: BTreeSet<String>,
    pub board_snapshots: BTreeMap<String, DesignBoardSnapshot>,
    pub app_frame_mounts: BTreeMap<String, AppFrameMountReply>,
    pub app_page_variant_replies: VecDeque<AppPageVariantReply>,
    pub app_page_trash_replies: VecDeque<AppPageTrashReply>,
    pub hold_trash: bool,
    pub trash_req_ids: Vec<u64>,
    pub app_adopt_plans: BTreeMap<String, AdoptPlan>,
    pub app_adopt_replies: VecDeque<AppAdoptReply>,
    pub hold_adopt: bool,
    pub adopt_req_ids: Vec<u64>,
    pub design_systems: BTreeMap<String, DesignSystemPayload>,
    pub styles_watch_failed: Vec<String>,
    pub place_styles_replies: VecDeque<PlaceStylesReply>,
    pub hold_place_styles: bool,
    pub place_styles_req_ids: Vec<u64>,
    pub place_components_reply: PlaceComponentsReply,
    pub source_replies: BTreeMap<String, FrameSourceReply>,
    pub tweak_action_handled: bool,
    pub bake_tweaks_replies: VecDeque<BakeTweaksReply>,
    pub undo_bake_tweaks_replies: VecDeque<UndoBakeTweaksReply>,

    // Call recorders
    pub get_calls: Vec<(u64, String)>,
    pub save_calls: Vec<RecordedSaveCall>,
    pub clear_refused_calls: Vec<String>,
    pub view_reports: Vec<DesignViewReport>,
    pub watch_calls: Vec<(String, Vec<String>)>,
    pub pick_file_calls: Vec<(String, String)>,
    pub edit_text_calls: Vec<(String, String)>,
    pub artifact_calls: Vec<(String, String)>,
    pub capture_calls: Vec<(f64, f64, f64, f64)>,
    pub snapshot_answers: Vec<(String, Option<String>)>,
    pub copy_image_calls: Vec<(f64, f64, f64, f64, bool)>,
    pub app_frame_mount_calls: Vec<(String, String)>,
    pub app_page_variant_calls: Vec<(String, String)>,
    pub app_page_trash_calls: Vec<(String, String)>,
    pub app_adopt_plan_calls: Vec<(String, String)>,
    pub app_adopt_calls: Vec<(String, String)>,
    pub drift_checked_calls: Vec<(String, usize)>,
    pub point_used_calls: Vec<String>,
    pub place_styles_calls: Vec<(String, String, String)>,
    pub styles_watch_calls: Vec<(String, u64, Vec<String>)>,
    pub design_system_calls: Vec<(String, String)>,
    pub source_calls: Vec<(String, String)>,
    pub set_design_mode_calls: Vec<bool>,
    pub chat_send_calls: Vec<String>,
    pub board_start_calls: Vec<(String, String)>,
    pub app_start_calls: Vec<(String, String)>,
    pub app_retry_calls: Vec<(String, String)>,
    pub download_calls: Vec<(String, String, DesignExportFormat)>,
    pub clipboard_writes: Vec<String>,
    pub open_in_browser_calls: Vec<String>,
    pub frame_commands: Vec<(String, aiden_json::Value, Option<String>)>,
    pub frame_error_reports: Vec<AppFrameErrorReport>,
    /// What `designCanvas:elementSource` finds for a reported path.
    pub element_sources: BTreeMap<String, (String, Option<i64>)>,
    pub tweak_action_calls: Vec<(String, String, String)>,
    pub bake_tweaks_calls: Vec<(String, String)>,
    pub undo_bake_tweaks_calls: Vec<(String, String, String)>,
    pub chat_find_runs: Vec<String>,
    pub downloaded_backups: Vec<String>,
}

impl Default for FakeDesignCanvasIpc {
    fn default() -> Self {
        Self::new(empty_design_canvas())
    }
}

impl FakeDesignCanvasIpc {
    pub fn new(initial: DesignCanvas) -> Self {
        Self {
            bridge_id: 1,
            stored: initial,
            scripted_gets: VecDeque::new(),
            scripted_saves: VecDeque::new(),
            held_get_req_ids: Vec::new(),
            held_save_req_ids: Vec::new(),
            held_gets: BTreeMap::new(),
            held_saves: BTreeMap::new(),
            kept_views: BTreeMap::new(),
            grant_reply: GrantReply { grant: Some("grant-1".into()), v2_backup_dir: None },
            hold_grants: false,
            grant_generations: Vec::new(),
            pick_file_replies: VecDeque::new(),
            artifacts: BTreeMap::new(),
            capture_reply: Some("data:image/png;base64,QQ==".into()),
            hold_captures: false,
            capture_req_ids: Vec::new(),
            copy_image_reply: CopyImageReply::Ok { width: 800, height: 600 },
            apps_snapshot: DesignAppsSnapshot {
                workspace_id: "ws-1".into(),
                target: DesignAppsTarget::None,
                apps: Vec::new(),
                candidates: Vec::new(),
                chosen: Vec::new(),
            },
            board_running_roots: BTreeSet::new(),
            board_snapshots: BTreeMap::new(),
            app_frame_mounts: BTreeMap::new(),
            app_page_variant_replies: VecDeque::new(),
            app_page_trash_replies: VecDeque::new(),
            hold_trash: false,
            trash_req_ids: Vec::new(),
            app_adopt_plans: BTreeMap::new(),
            app_adopt_replies: VecDeque::new(),
            hold_adopt: false,
            adopt_req_ids: Vec::new(),
            design_systems: BTreeMap::new(),
            styles_watch_failed: Vec::new(),
            place_styles_replies: VecDeque::new(),
            hold_place_styles: false,
            place_styles_req_ids: Vec::new(),
            place_components_reply: PlaceComponentsReply::Ok {
                page_id: "page-1".into(),
                placed: vec!["comp-1".into()],
                already: Vec::new(),
            },
            source_replies: BTreeMap::new(),
            tweak_action_handled: false,
            bake_tweaks_replies: VecDeque::new(),
            undo_bake_tweaks_replies: VecDeque::new(),
            get_calls: Vec::new(),
            save_calls: Vec::new(),
            clear_refused_calls: Vec::new(),
            view_reports: Vec::new(),
            watch_calls: Vec::new(),
            pick_file_calls: Vec::new(),
            edit_text_calls: Vec::new(),
            artifact_calls: Vec::new(),
            capture_calls: Vec::new(),
            snapshot_answers: Vec::new(),
            copy_image_calls: Vec::new(),
            app_frame_mount_calls: Vec::new(),
            app_page_variant_calls: Vec::new(),
            app_page_trash_calls: Vec::new(),
            app_adopt_plan_calls: Vec::new(),
            app_adopt_calls: Vec::new(),
            drift_checked_calls: Vec::new(),
            point_used_calls: Vec::new(),
            place_styles_calls: Vec::new(),
            styles_watch_calls: Vec::new(),
            design_system_calls: Vec::new(),
            source_calls: Vec::new(),
            set_design_mode_calls: Vec::new(),
            chat_send_calls: Vec::new(),
            board_start_calls: Vec::new(),
            app_start_calls: Vec::new(),
            app_retry_calls: Vec::new(),
            download_calls: Vec::new(),
            clipboard_writes: Vec::new(),
            open_in_browser_calls: Vec::new(),
            frame_commands: Vec::new(),
            frame_error_reports: Vec::new(),
            element_sources: BTreeMap::new(),
            tweak_action_calls: Vec::new(),
            bake_tweaks_calls: Vec::new(),
            undo_bake_tweaks_calls: Vec::new(),
            chat_find_runs: Vec::new(),
            downloaded_backups: Vec::new(),
        }
    }

    pub fn shared(self) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(self))
    }

    pub fn running_apps(workspace_id: &str, initial: DesignCanvas, roots: &[(&str, &str)]) -> Self {
        let mut ipc = Self::new(initial);
        let target = if roots.len() <= 1 { DesignAppsTarget::Single } else { DesignAppsTarget::Choose };
        ipc.apps_snapshot = DesignAppsSnapshot {
            workspace_id: workspace_id.into(),
            target,
            apps: roots
                .iter()
                .map(|(root, name)| DesignAppStatus {
                    workspace_id: workspace_id.into(),
                    app_root: (*root).into(),
                    source: DesignAppSource::Started,
                    url: None,
                    framework: Some(FrameworkId::Next),
                    framework_label: (*name).into(),
                    manager: None,
                    script: Some("dev".into()),
                    phase: DesignAppPhase::Running,
                    since: 0,
                    origin: Some("http://localhost:3000".into()),
                    port: Some(3000),
                    started_by: None,
                    exit_code: None,
                    signal: None,
                    tail: None,
                    problem: None,
                    mock: None,
                    revision: 1,
                })
                .collect(),
            candidates: roots
                .iter()
                .map(|(root, name)| DesignAppCandidate {
                    app_root: (*root).into(),
                    framework: Some(FrameworkId::Next),
                    framework_label: (*name).into(),
                    script: Some("dev".into()),
                    name: Some((*name).into()),
                    mock: None,
                })
                .collect(),
            chosen: roots.iter().map(|(r, _)| (*r).into()).collect(),
        };
        for (idx, (root, _)) in roots.iter().enumerate() {
            let port = 3000 + (idx as u16);
            ipc.board_running_roots.insert((*root).into());
            ipc.board_snapshots.insert(
                (*root).into(),
                DesignBoardSnapshot {
                    workspace_id: workspace_id.into(),
                    boards: vec![DesignBoardStatus {
                        workspace_id: workspace_id.into(),
                        app_root: (*root).into(),
                        framework: Some(FrameworkId::Next),
                        framework_label: Some("Next.js".into()),
                        phase: DesignAppPhase::Running,
                        since: 0,
                        origin: Some(format!("http://localhost:{port}")),
                        port: Some(port),
                        started_by: None,
                        exit_code: None,
                        signal: None,
                        tail: None,
                        problem: None,
                        runtime: DesignBoardRuntime::BundledVite,
                        revision: 1,
                    }],
                },
            );
        }
        ipc
    }

    pub fn push_get_reply(&mut self, reply: ScriptedGetReply) {
        self.scripted_gets.push_back(reply);
    }

    pub fn push_save_reply(&mut self, reply: ScriptedSaveReply) {
        self.scripted_saves.push_back(reply);
    }
}

impl DesignCanvasIpc for FakeDesignCanvasIpc {
    fn bridge_id(&self) -> u64 {
        self.bridge_id
    }

    fn get(&mut self, req_id: u64, chat_id: &str) -> IpcDispatch<Result<DesignCanvas, String>> {
        self.get_calls.push((req_id, chat_id.to_owned()));
        match self.scripted_gets.pop_front() {
            Some(ScriptedGetReply::Pending) => {
                self.held_get_req_ids.push(req_id);
                IpcDispatch::Pending
            }
            Some(ScriptedGetReply::Held(tag)) => {
                self.held_get_req_ids.push(req_id);
                self.held_gets.insert(tag, req_id);
                IpcDispatch::Pending
            }
            Some(ScriptedGetReply::Immediate(res)) => IpcDispatch::Ready(res),
            None => IpcDispatch::Ready(Ok(self.stored.clone())),
        }
    }

    fn save(
        &mut self,
        req_id: u64,
        chat_id: &str,
        doc: &DesignCanvas,
        base_revision: u64,
        options: &DesignCanvasSaveOptions,
    ) -> IpcDispatch<DesignCanvasSaveReply> {
        self.save_calls.push(RecordedSaveCall {
            req_id,
            chat_id: chat_id.to_owned(),
            doc: doc.clone(),
            base_revision,
            options: options.clone(),
        });
        match self.scripted_saves.pop_front() {
            Some(ScriptedSaveReply::Pending) => {
                self.held_save_req_ids.push(req_id);
                IpcDispatch::Pending
            }
            Some(ScriptedSaveReply::Held(tag)) => {
                self.held_save_req_ids.push(req_id);
                self.held_saves.insert(tag, req_id);
                IpcDispatch::Pending
            }
            Some(ScriptedSaveReply::Immediate(reply)) => {
                if let DesignCanvasSaveReply::Ok { revision, .. } = &reply {
                    let mut saved = doc.clone();
                    saved.revision = *revision;
                    self.stored = saved;
                }
                IpcDispatch::Ready(reply)
            }
            Some(ScriptedSaveReply::Dynamic(f)) => {
                let reply = f(doc, base_revision);
                if let DesignCanvasSaveReply::Ok { revision, .. } = &reply {
                    let mut saved = doc.clone();
                    saved.revision = *revision;
                    self.stored = saved;
                }
                IpcDispatch::Ready(reply)
            }
            None => {
                let rev = base_revision + 1;
                let mut saved = doc.clone();
                saved.revision = rev;
                self.stored = saved;
                IpcDispatch::Ready(DesignCanvasSaveReply::Ok { revision: rev, chat_pages: None, named_for: None })
            }
        }
    }

    fn clear_refused(&mut self, workspace_id: &str) {
        self.clear_refused_calls.push(workspace_id.to_owned());
    }

    fn get_kept_view(&mut self, chat_id: &str) -> Option<KeptDesignView> {
        self.kept_views.get(chat_id).cloned()
    }

    fn report_view(&mut self, report: &DesignViewReport) {
        self.view_reports.push(report.clone());
        if let aiden_feature_design_mode::canvas_shell::design_view::DesignViewReportPayload::View {
            view,
            focus_id,
            ..
        } = &report.payload
        {
            let entry = self.kept_views.entry(report.chat_id.clone()).or_insert_with(|| KeptDesignView {
                page_id: view.page_id.clone(),
                viewport: view.viewport,
                focus_id: *focus_id,
                viewports: BTreeMap::new(),
            });
            entry.page_id = view.page_id.clone();
            entry.viewport = view.viewport;
            entry.focus_id = *focus_id;
            entry.viewports.insert(view.page_id.clone(), view.viewport);
        }
    }

    fn request_grant(&mut self, generation: u64, _chat_id: &str) -> IpcDispatch<GrantReply> {
        self.grant_generations.push(generation);
        if self.hold_grants { IpcDispatch::Pending } else { IpcDispatch::Ready(self.grant_reply.clone()) }
    }

    fn watch_files(&mut self, chat_id: &str, paths: &[String]) {
        self.watch_calls.push((chat_id.to_owned(), paths.to_vec()));
    }

    fn pick_file(&mut self, chat_id: &str, kind: &str) -> PickFileReply {
        self.pick_file_calls.push((chat_id.to_owned(), kind.to_owned()));
        self.pick_file_replies.pop_front().unwrap_or(PickFileReply::Cancelled)
    }

    fn edit_page_text(&mut self, chat_id: &str, frame_id: &str) {
        self.edit_text_calls.push((chat_id.to_owned(), frame_id.to_owned()));
    }

    fn load_artifact(&mut self, chat_id: &str, media_id: &str) -> Option<ArtifactSrcReply> {
        self.artifact_calls.push((chat_id.to_owned(), media_id.to_owned()));
        self.artifacts.get(media_id).cloned().flatten()
    }

    fn capture_rect(&mut self, req_id: u64, x: f64, y: f64, w: f64, h: f64) -> IpcDispatch<Option<String>> {
        self.capture_calls.push((x, y, w, h));
        if self.hold_captures {
            self.capture_req_ids.push(req_id);
            IpcDispatch::Pending
        } else {
            IpcDispatch::Ready(self.capture_reply.clone())
        }
    }

    fn answer_snapshot(&mut self, request_id: &str, data_url: Option<String>) {
        self.snapshot_answers.push((request_id.to_owned(), data_url));
    }

    fn copy_image(&mut self, x: f64, y: f64, w: f64, h: f64, capturing_chrome: bool) -> CopyImageReply {
        self.copy_image_calls.push((x, y, w, h, capturing_chrome));
        self.copy_image_reply.clone()
    }

    fn apps_snapshot(&self) -> DesignAppsSnapshot {
        self.apps_snapshot.clone()
    }

    fn board_running(&self, app_root: &str) -> bool {
        self.board_running_roots.contains(app_root)
    }

    fn board_snapshot(&self, app_root: &str) -> Option<DesignBoardSnapshot> {
        self.board_snapshots.get(app_root).cloned()
    }

    fn start_board(&mut self, chat_id: &str, app_root: &str) {
        self.board_start_calls.push((chat_id.to_owned(), app_root.to_owned()));
    }

    fn start_app(&mut self, chat_id: &str, app_root: &str) {
        self.app_start_calls.push((chat_id.to_owned(), app_root.to_owned()));
    }

    fn retry_app(&mut self, chat_id: &str, app_root: &str) {
        self.app_retry_calls.push((chat_id.to_owned(), app_root.to_owned()));
    }

    fn app_frame_mount(&mut self, chat_id: &str, frame_id: &str) -> Option<AppFrameMountReply> {
        self.app_frame_mount_calls.push((chat_id.to_owned(), frame_id.to_owned()));
        if let Some(explicit) = self.app_frame_mounts.get(frame_id) {
            return Some(explicit.clone());
        }
        let frame = self.stored.frames.iter().find(|f| f.id == frame_id && f.kind == DesignFrameKind::App)?;
        let root = frame.app_root.as_deref().unwrap_or(".");
        let app = self.apps_snapshot.apps.iter().find(|a| a.app_root == root && a.phase == DesignAppPhase::Running)?;
        let origin = app.origin.clone()?;
        Some(AppFrameMountReply { origin, card_path: String::new() })
    }

    fn app_page_variant(&mut self, chat_id: &str, frame_id: &str) -> AppPageVariantReply {
        self.app_page_variant_calls.push((chat_id.to_owned(), frame_id.to_owned()));
        self.app_page_variant_replies.pop_front().unwrap_or_else(|| AppPageVariantReply::Error("not configured".into()))
    }

    fn app_page_trash(&mut self, req_id: u64, chat_id: &str, frame_id: &str) -> IpcDispatch<AppPageTrashReply> {
        self.app_page_trash_calls.push((chat_id.to_owned(), frame_id.to_owned()));
        if self.hold_trash {
            self.trash_req_ids.push(req_id);
            IpcDispatch::Pending
        } else {
            let reply = self
                .app_page_trash_replies
                .pop_front()
                .unwrap_or_else(|| AppPageTrashReply::Error("not configured".into()));
            IpcDispatch::Ready(reply)
        }
    }

    fn app_adopt_plan(&mut self, chat_id: &str, frame_id: &str) -> Option<AdoptPlan> {
        self.app_adopt_plan_calls.push((chat_id.to_owned(), frame_id.to_owned()));
        self.app_adopt_plans.get(frame_id).cloned()
    }

    fn app_adopt(&mut self, req_id: u64, chat_id: &str, frame_id: &str) -> IpcDispatch<AppAdoptReply> {
        self.app_adopt_calls.push((chat_id.to_owned(), frame_id.to_owned()));
        if self.hold_adopt {
            self.adopt_req_ids.push(req_id);
            IpcDispatch::Pending
        } else {
            let reply =
                self.app_adopt_replies.pop_front().unwrap_or_else(|| AppAdoptReply::Error("not configured".into()));
            IpcDispatch::Ready(reply)
        }
    }

    fn design_system(&mut self, chat_id: &str, app_root: &str) -> Option<DesignSystemPayload> {
        self.design_system_calls.push((chat_id.to_owned(), app_root.to_owned()));
        self.design_systems.get(app_root).cloned()
    }

    fn styles_watch(&mut self, chat_id: &str, seq: u64, app_roots: &[String]) -> StylesWatchAnswer {
        self.styles_watch_calls.push((chat_id.to_owned(), seq, app_roots.to_vec()));
        StylesWatchAnswer::Ok { failed: self.styles_watch_failed.clone() }
    }

    fn place_styles(
        &mut self,
        req_id: u64,
        chat_id: &str,
        app_root: &str,
        page_id: &str,
    ) -> IpcDispatch<PlaceStylesReply> {
        self.place_styles_calls.push((chat_id.to_owned(), app_root.to_owned(), page_id.to_owned()));
        if self.hold_place_styles {
            self.place_styles_req_ids.push(req_id);
            IpcDispatch::Pending
        } else {
            let reply = self
                .place_styles_replies
                .pop_front()
                .unwrap_or(PlaceStylesReply::Placed { id: "styles-placed".into(), page_id: page_id.to_owned() });
            IpcDispatch::Ready(reply)
        }
    }

    fn place_components(
        &mut self,
        _chat_id: &str,
        _app_root: &str,
        _component_file: &str,
        _export_name: Option<&str>,
    ) -> PlaceComponentsReply {
        self.place_components_reply.clone()
    }

    fn read_source(&mut self, chat_id: &str, frame_id: &str) -> FrameSourceReply {
        self.source_calls.push((chat_id.to_owned(), frame_id.to_owned()));
        self.source_replies.get(frame_id).cloned().unwrap_or(FrameSourceReply::Error("not found".into()))
    }

    fn download(&mut self, chat_id: &str, frame_id: &str, format: DesignExportFormat) {
        self.download_calls.push((chat_id.to_owned(), frame_id.to_owned(), format));
    }

    fn write_clipboard(&mut self, text: &str) {
        self.clipboard_writes.push(text.to_owned());
    }

    fn open_in_browser(&mut self, url: &str) {
        self.open_in_browser_calls.push(url.to_owned());
    }

    fn post_frame_command(&mut self, frame_id: &str, payload: aiden_json::Value, origin: Option<&str>) {
        self.frame_commands.push((frame_id.to_owned(), payload, origin.map(ToOwned::to_owned)));
    }

    fn element_source_dispatch(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _frame_id: &str,
        path: &str,
        _line: Option<i64>,
        _base: Option<&str>,
    ) -> IpcDispatch<Option<ResolvedSource>> {
        let found = self.element_sources.get(path).cloned();
        IpcDispatch::Ready(found.map(|(path, line)| ResolvedSource { path, line }))
    }

    fn report_frame_error(&mut self, report: &AppFrameErrorReport) {
        self.frame_error_reports.push(report.clone());
    }

    fn tweak_action(&mut self, chat_id: &str, frame_id: &str, action_id: &str) -> bool {
        self.tweak_action_calls.push((chat_id.to_owned(), frame_id.to_owned(), action_id.to_owned()));
        self.tweak_action_handled
    }

    fn bake_design_tweaks(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        frame_id: &str,
        _values: &DesignTweakValues,
    ) -> IpcDispatch<BakeTweaksReply> {
        self.bake_tweaks_calls.push((chat_id.to_owned(), frame_id.to_owned()));
        match self.bake_tweaks_replies.pop_front() {
            Some(reply) => IpcDispatch::Ready(reply),
            None => IpcDispatch::Pending,
        }
    }

    fn undo_bake_design_tweaks(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        frame_id: &str,
        undo_id: &str,
    ) -> IpcDispatch<UndoBakeTweaksReply> {
        self.undo_bake_tweaks_calls.push((chat_id.to_owned(), frame_id.to_owned(), undo_id.to_owned()));
        match self.undo_bake_tweaks_replies.pop_front() {
            Some(reply) => IpcDispatch::Ready(reply),
            None => IpcDispatch::Pending,
        }
    }

    fn report_drift_checked(&mut self, chat_id: &str, count: usize) {
        self.drift_checked_calls.push((chat_id.to_owned(), count));
    }

    fn report_point_used(&mut self, kind: &str) {
        self.point_used_calls.push(kind.to_owned());
    }

    fn set_design_mode(&mut self, enabled: bool) {
        self.set_design_mode_calls.push(enabled);
    }

    fn send_chat_message(&mut self, chat_id: &str) {
        self.chat_send_calls.push(chat_id.to_owned());
    }

    fn on_chat_find(&mut self, command: &str) {
        self.chat_find_runs.push(command.to_owned());
    }

    fn download_backup(&mut self, json: &str) {
        self.downloaded_backups.push(json.to_owned());
    }
}

/// Host-provided `(Pal, Type, Motion)` fixture for tests (production views never build defaults).
pub fn test_theme(reduced_motion: bool) -> (Pal, Type, Motion) {
    let cfg = AppearanceConfig {
        reduce_motion: if reduced_motion {
            aiden_theme::ReduceMotionPref::On
        } else {
            aiden_theme::ReduceMotionPref::Off
        },
        ..AppearanceConfig::default()
    };
    let applied = aiden_theme::apply(&cfg, SystemAppearance::default());
    (Pal::new(&applied), Type::of(&applied), Motion::new(reduced_motion))
}

/// Test-only wrapper host mounting an adjacent chat composer next to `DesignCanvasShell`.
///
/// Used to test real Rune focus isolation and printable key routing between canvas and composer
/// without polluting production `DesignCanvasShell` or `design_canvas_view` (C-6 / C-7).
pub struct ComposerAndCanvasHost {
    pub shell: DesignCanvasShell,
    pub composer_text: TextEdit,
}

impl ComposerAndCanvasHost {
    pub fn new(shell: DesignCanvasShell) -> Self {
        Self { shell, composer_text: TextEdit::default() }
    }
}

impl HasDesignCanvasShell for ComposerAndCanvasHost {
    fn shell(&self) -> &DesignCanvasShell {
        &self.shell
    }

    fn shell_mut(&mut self) -> &mut DesignCanvasShell {
        &mut self.shell
    }
}

/// Renders an adjacent `chat-composer` `text_input` alongside the real `design_canvas_view_with`.
pub fn composer_and_canvas_view(host: &ComposerAndCanvasHost, _cx: &mut Cx<ComposerAndCanvasHost>) -> El {
    let (pal, ty, motion) = test_theme(false);
    row()
        .key("composer-and-canvas-host")
        .w_full()
        .h_full()
        .child(
            text_input(&host.composer_text, ty.regular)
                .key("composer-input")
                .label("Message Aiden")
                .w(240.0)
                .caret(pal.text, pal.list_selection)
                .color(pal.text)
                .fill(pal.input)
                .radius(RADII.control)
                .padding(8.0)
                .no_focus_ring()
                .on_edit(|h: &mut ComposerAndCanvasHost| &mut h.composer_text),
        )
        .child(design_canvas_view_with(host, &pal, &ty, &motion))
}

/// Moves the page down: its first rows start under the tools floating over the canvas, as in main.
pub fn clear_of_the_tools<S: HasDesignCanvasShell>(mut h: aiden_rune_test::Harness<S>) -> aiden_rune_test::Harness<S> {
    h.update(|s, _| s.shell_mut().viewport.y += 80.0);
    h
}
