//! Live app frame canvas interaction, presentation stepping, element-anchored comments,
//! HMR settle/retry re-anchoring, and v1/v2 bridge message isolation
//! (`renderer/design/app-frame-messages.test.tsx`, Phase 3a/4a/6a, D16, S75).

use std::collections::HashMap;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT;
use aiden_design_core::bridge_messages::{BridgeLocateItem, DesignBridgeCommand, DesignBridgeMessage};
use aiden_design_core::comments::{DesignLocated, DesignPageElement, locate_anchor};
use aiden_design_core::design_app::DesignAppsSnapshot;
use aiden_design_core::inspect_values::DesignInspectSource;
use aiden_design_core::schema::{
    DesignAnchorState, DesignCanvas, DesignComment, DesignCommentAnchor, DesignCommentState, DesignFrame,
    DesignFrameKind, DesignRect,
};
use rune::{TextEdit, Tx};

pub use crate::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;

/// Delay after an app `hmr` message before locating comments (waits for page settle).
pub const APP_HMR_LOCATE_SETTLE_MS: u64 = 250;
/// Delay before retrying comments not found on the first HMR locate pass (Fast Refresh commits).
pub const APP_HMR_LOCATE_RETRY_MS: u64 = 500;

/// Element key for the canvas backdrop pane (`.react-flow__pane`).
pub const CANVAS_PANE_KEY: &str = "design-canvas-pane";
/// Element key for the New comment dialog textbox.
pub const NEW_COMMENT_INPUT_KEY: &str = "new-comment-input";

/// Resolved source file location returned by `designCanvas:elementSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedElementSource {
    /// Workspace-relative POSIX path.
    pub path: String,
    /// Optional 1-based line number.
    pub line: Option<i64>,
}

impl ResolvedElementSource {
    /// Formats as `"path:line"` or `"path"`.
    #[must_use]
    pub fn format_source_path(&self) -> String {
        match self.line {
            Some(line) => format!("{}:{line}", self.path),
            None => self.path.clone(),
        }
    }
}

/// Request sent to `designCanvas:elementSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementSourceRequest {
    /// Chat id.
    pub chat_id: String,
    /// Frame id.
    pub frame_id: String,
    /// Page-reported relative path.
    pub path: String,
    /// Optional 1-based line number.
    pub line: Option<i64>,
}

/// Screen-space bounds of a mounted frame surface (mirrors `iframe.getBoundingClientRect()`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSurfaceRect {
    /// Left X in client px.
    pub left: f64,
    /// Top Y in client px.
    pub top: f64,
    /// Drawn width in client px.
    pub width: f64,
    /// Drawn height in client px.
    pub height: f64,
}

impl Default for FrameSurfaceRect {
    fn default() -> Self {
        Self { left: 0.0, top: 0.0, width: 1000.0, height: 800.0 }
    }
}

/// Computes the page CSS coordinate for a pointer click using one uniform width factor
/// (`viewport.width / surface_rect.width`) for both X and Y axes.
#[must_use]
pub fn client_to_app_page_point(
    client_x: f64,
    client_y: f64,
    surface: FrameSurfaceRect,
    viewport_width: i64,
) -> [f64; 2] {
    let factor = if surface.width > 0.0 { (viewport_width as f64) / surface.width } else { 1.0 };
    [(client_x - surface.left) * factor, (client_y - surface.top) * factor]
}

/// Active guest window identity for one mounted frame (isolates v1 `file` vs v2 `app`/`component` windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestWindow {
    /// Frame id owning this guest window.
    pub frame_id: String,
    /// Monotonic mount instance id (bumps when an app restarts on a new origin/revision).
    pub instance_id: u64,
    /// Allowed origin for app/component frames (`None` for workspace file frames).
    pub origin: Option<String>,
    /// True for `app` / `component` frames, false for v1 `file` frames.
    pub is_app_bridge: bool,
}

/// Pending comment draft shown in the "New comment" dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingCommentDialog {
    /// Target frame id.
    pub frame_id: String,
    /// Target page id.
    pub page_id: String,
    /// Canvas X coordinate.
    pub x: f64,
    /// Canvas Y coordinate.
    pub y: f64,
    /// Optional picked element anchor.
    pub anchor: Option<DesignCommentAnchor>,
    /// Comment body text.
    pub note: TextEdit,
    /// Whether "Send to Aiden" checkbox is checked.
    pub send_to_aiden: bool,
    /// Whether the comment textbox currently holds focus.
    pub input_focused: bool,
}

/// Pending asynchronous `elementSource` resolution awaiting main's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingSourceLookup {
    /// Lookup ticket id.
    pub ticket: u64,
    /// Frame id.
    pub frame_id: String,
    /// Page id.
    pub page_id: String,
    /// Picked element.
    pub element: DesignPageElement,
    /// Pick point in page CSS px.
    pub point: [f64; 2],
    /// Outbound request recorded for inspection.
    pub request: ElementSourceRequest,
}

/// Pending `pick-at` request awaiting the guest page's `picked` reply.
#[derive(Debug, Clone, PartialEq)]
struct PendingPick {
    request_id: String,
    frame_id: String,
    page_id: String,
}

/// Pending `locate` request awaiting the guest page's `anchors` reply.
#[derive(Debug, Clone, PartialEq)]
struct PendingLocate {
    request_id: String,
    frame_id: String,
    is_retry: bool,
}

/// Scheduled HMR locate timer for one frame.
#[derive(Debug, Clone, PartialEq)]
struct ScheduledLocate {
    frame_id: String,
    fire_at_ms: u64,
    is_retry: bool,
}

/// Synchronous source-map / component-source resolver callback for comment anchoring.
pub type ElementSourceResolver<'a> = &'a mut dyn FnMut(&ElementSourceRequest) -> Option<ResolvedElementSource>;

/// Incoming postMessage from a guest iframe window.
#[derive(Debug, Clone, PartialEq)]
pub enum GuestPostMessage {
    /// v2 `aiden-app:*` message.
    App {
        /// Sending window instance id.
        source_instance: u64,
        /// Message origin.
        origin: String,
        /// Parsed bridge message.
        message: AppBridgeMessage,
    },
    /// v1 `aiden-design:*` message.
    Design {
        /// Sending window instance id.
        source_instance: u64,
        /// Optional origin.
        origin: Option<String>,
        /// Parsed bridge message.
        message: DesignBridgeMessage,
    },
}

/// Complete interactive state for the live app frame canvas region tested by `app-frame-messages.test.tsx`.
pub struct AppFrameCanvasState {
    /// Active chat id.
    pub chat_id: String,
    /// Canvas document.
    pub doc: DesignCanvas,
    /// Whether `designLive` capability is enabled.
    pub design_live: bool,
    /// Running app snapshot (for detecting origin/port/revision restarts).
    pub apps_snapshot: Option<DesignAppsSnapshot>,
    /// Running board origins keyed by `app_root`.
    pub board_origins: HashMap<String, String>,
    /// Currently selected frame id.
    pub selected_frame_id: Option<String>,
    /// Currently entered (non-inert) live app/component frame id.
    pub entered_frame_id: Option<String>,
    /// Active presentation slide index (`Some(idx)` while presenting).
    pub presenting_index: Option<usize>,
    /// Whether the Comment tool is active.
    pub comment_mode: bool,
    /// Active "New comment" dialog, if open.
    pub comment_dialog: Option<PendingCommentDialog>,
    /// Surface rects per frame id (for coordinate scaling).
    pub surface_rects: HashMap<String, FrameSurfaceRect>,
    /// Mounted guest windows keyed by `frame_id`.
    pub guest_windows: HashMap<String, GuestWindow>,
    /// Outbound v2 commands posted per `frame_id`.
    pub posted_app_commands: HashMap<String, Vec<AppBridgeCommand>>,
    /// Outbound v1 commands posted per `frame_id`.
    pub posted_design_commands: HashMap<String, Vec<DesignBridgeCommand>>,
    /// Recorded `designCanvas:elementSource` calls.
    pub element_source_calls: Vec<ElementSourceRequest>,
    /// Pending `elementSource` lookups (when resolved asynchronously).
    pub pending_source_lookups: Vec<PendingSourceLookup>,
    /// Saved canvas snapshots (recorded whenever `save` occurs).
    pub saved_docs: Vec<DesignCanvas>,
    now_ms: u64,
    next_id: u64,
    pending_picks: Vec<PendingPick>,
    pending_locates: Vec<PendingLocate>,
    scheduled_locates: Vec<ScheduledLocate>,
}

impl AppFrameCanvasState {
    /// Mounts a canvas state over `doc` with optional `apps_snapshot` and `board_origins`.
    #[must_use]
    pub fn new(
        chat_id: impl Into<String>,
        doc: DesignCanvas,
        design_live: bool,
        apps_snapshot: Option<DesignAppsSnapshot>,
        board_origins: HashMap<String, String>,
    ) -> Self {
        let mut state = Self {
            chat_id: chat_id.into(),
            doc,
            design_live,
            apps_snapshot,
            board_origins,
            selected_frame_id: None,
            entered_frame_id: None,
            presenting_index: None,
            comment_mode: false,
            comment_dialog: None,
            surface_rects: HashMap::new(),
            guest_windows: HashMap::new(),
            posted_app_commands: HashMap::new(),
            posted_design_commands: HashMap::new(),
            element_source_calls: Vec::new(),
            pending_source_lookups: Vec::new(),
            saved_docs: Vec::new(),
            now_ms: 0,
            next_id: 0,
            pending_picks: Vec::new(),
            pending_locates: Vec::new(),
            scheduled_locates: Vec::new(),
        };
        state.sync_guest_windows();
        state
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    fn origin_for_frame(&self, frame: &DesignFrame) -> Option<String> {
        let app_root = frame.app_root.as_deref().unwrap_or(".");
        match frame.kind {
            DesignFrameKind::App => self
                .apps_snapshot
                .as_ref()
                .and_then(|snap| snap.apps.iter().find(|a| a.app_root == app_root))
                .and_then(|app| app.origin.clone()),
            DesignFrameKind::Component => self.board_origins.get(app_root).cloned(),
            _ => None,
        }
    }

    /// Synchronizes mounted guest windows with `doc.frames`, `design_live`, and running origins.
    pub fn sync_guest_windows(&mut self) {
        let frames = self.doc.frames.clone();
        for frame in &frames {
            match frame.kind {
                DesignFrameKind::App | DesignFrameKind::Component => {
                    if !self.design_live {
                        self.guest_windows.remove(&frame.id);
                        continue;
                    }
                    let origin = self.origin_for_frame(frame);
                    let Some(origin) = origin else {
                        self.guest_windows.remove(&frame.id);
                        continue;
                    };
                    let needs_new =
                        self.guest_windows.get(&frame.id).is_none_or(|w| w.origin.as_deref() != Some(origin.as_str()));
                    if needs_new {
                        let instance_id = self.alloc_id();
                        self.guest_windows.insert(
                            frame.id.clone(),
                            GuestWindow {
                                frame_id: frame.id.clone(),
                                instance_id,
                                origin: Some(origin),
                                is_app_bridge: true,
                            },
                        );
                        if self.entered_frame_id.as_deref() == Some(frame.id.as_str()) {
                            // App restarted under an entered frame: leave inert without stealing focus.
                            self.entered_frame_id = None;
                        }
                    }
                }
                DesignFrameKind::File if !self.guest_windows.contains_key(&frame.id) => {
                    let instance_id = self.alloc_id();
                    self.guest_windows.insert(
                        frame.id.clone(),
                        GuestWindow { frame_id: frame.id.clone(), instance_id, origin: None, is_app_bridge: false },
                    );
                }
                _ => {}
            }
        }
    }

    /// Applies an updated `DesignAppsSnapshot` (e.g. dev server restart on a new port/origin),
    /// remounting affected app frames inert without moving focus.
    pub fn on_apps_snapshot(&mut self, snapshot: DesignAppsSnapshot) {
        self.apps_snapshot = Some(snapshot);
        self.sync_guest_windows();
    }

    /// Returns whether `frame_id`'s live iframe is currently inert.
    #[must_use]
    pub fn is_frame_inert(&self, frame_id: &str) -> bool {
        self.entered_frame_id.as_deref() != Some(frame_id)
    }

    /// Returns the mounted [`GuestWindow`] for `frame_id`, if live.
    #[must_use]
    pub fn guest_window(&self, frame_id: &str) -> Option<&GuestWindow> {
        self.guest_windows.get(frame_id)
    }

    /// Enters a live app/component frame (double-click or Enter on canvas while selected).
    pub fn enter_frame(&mut self, frame_id: &str) {
        if self.guest_windows.get(frame_id).is_some_and(|w| w.is_app_bridge) {
            self.entered_frame_id = Some(frame_id.to_owned());
        }
    }

    /// Leaves the currently entered frame; if `focus_canvas` is true, returns focus to the canvas region.
    pub fn leave_entered_frame(&mut self, tx: Option<&mut Tx>, focus_canvas: bool) {
        if self.entered_frame_id.take().is_some()
            && focus_canvas
            && let Some(tx) = tx
        {
            tx.focus(CANVAS_REGION_KEY.to_owned(), true);
        }
    }

    /// Starts presentation mode on the first frame (never enters an app frame).
    pub fn start_presentation(&mut self) {
        if !self.doc.frames.is_empty() {
            self.entered_frame_id = None;
            self.presenting_index = Some(0);
        }
    }

    /// Steps presentation forward or backward, leaving any entered app frame inert.
    pub fn step_presentation(&mut self, delta: isize) {
        let Some(current) = self.presenting_index else {
            return;
        };
        let count = self.doc.frames.len();
        if count == 0 {
            return;
        }
        let next = (current as isize + delta).clamp(0, (count - 1) as isize) as usize;
        if next != current {
            self.presenting_index = Some(next);
            self.entered_frame_id = None;
        }
    }

    /// Toggles Comment tool mode; leaving Comment cancels any in-flight pick/source lookup.
    pub fn toggle_comment_mode(&mut self) {
        self.comment_mode = !self.comment_mode;
        if !self.comment_mode {
            self.pending_picks.clear();
            self.pending_source_lookups.clear();
        }
    }

    /// Starts a comment click on `frame_id` at client coordinates `(client_x, client_y)`.
    /// When `design_live` is active and the frame has a live app bridge, posts `pick-at`;
    /// otherwise opens a frame-level comment dialog with `anchor: None`.
    pub fn comment_click_frame(&mut self, frame_id: &str, client_x: f64, client_y: f64, alt_key: bool) {
        if !self.comment_mode {
            return;
        }
        let Some(frame) = self.doc.frames.iter().find(|f| f.id == frame_id).cloned() else {
            return;
        };
        let is_live_app = self.design_live
            && matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component)
            && self.guest_windows.get(frame_id).is_some_and(|w| w.is_app_bridge);

        if !is_live_app {
            self.comment_dialog = Some(PendingCommentDialog {
                frame_id: frame.id,
                page_id: frame.page_id,
                x: client_x,
                y: client_y,
                anchor: None,
                note: TextEdit::new(""),
                send_to_aiden: false,
                input_focused: false,
            });
            return;
        }

        let surface = self.surface_rects.get(frame_id).copied().unwrap_or_default();
        let viewport_width = frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT).width;
        let [px, py] = client_to_app_page_point(client_x, client_y, surface, viewport_width);
        let request_id = format!("pick-{}", self.alloc_id());
        self.pending_picks.push(PendingPick {
            request_id: request_id.clone(),
            frame_id: frame.id.clone(),
            page_id: frame.page_id,
        });
        self.posted_app_commands.entry(frame.id).or_default().push(AppBridgeCommand::PickAt {
            request_id,
            x: px,
            y: py,
            wide: Some(alt_key),
        });
    }

    /// Resolves a pending `elementSource` lookup ticket, opening the New comment dialog and
    /// highlighting the picked element (only if Comment mode is still active!).
    pub fn resolve_element_source(&mut self, ticket: u64, resolved: Option<ResolvedElementSource>) {
        let Some(pos) = self.pending_source_lookups.iter().position(|p| p.ticket == ticket) else {
            return;
        };
        let lookup = self.pending_source_lookups.remove(pos);
        if !self.comment_mode {
            return;
        }
        let source_path = resolved.map(|r| r.format_source_path());
        self.open_anchored_comment_dialog(lookup.frame_id, lookup.page_id, lookup.element, lookup.point, source_path);
    }

    fn open_anchored_comment_dialog(
        &mut self,
        frame_id: String,
        page_id: String,
        element: DesignPageElement,
        point: [f64; 2],
        source_path: Option<String>,
    ) {
        let comment_id = format!("c-{}", self.alloc_id());
        let anchor = DesignCommentAnchor {
            comment_id: comment_id.clone(),
            selector: element.selector.clone(),
            text: element.text,
            tag: element.tag,
            source_path,
            rect: Some(element.rect),
            point: Some(point),
            html: element.html,
        };
        self.posted_app_commands
            .entry(frame_id.clone())
            .or_default()
            .push(AppBridgeCommand::Highlight { comment_id, selector: Some(element.selector) });
        self.comment_dialog = Some(PendingCommentDialog {
            frame_id,
            page_id,
            x: point[0],
            y: point[1],
            anchor: Some(anchor),
            note: TextEdit::new(""),
            send_to_aiden: false,
            input_focused: false,
        });
    }

    /// Saves the currently open New comment dialog into `doc.comments` and records the saved doc.
    pub fn save_comment_dialog(&mut self) {
        let Some(dialog) = self.comment_dialog.take() else {
            return;
        };
        let id =
            dialog.anchor.as_ref().map_or_else(|| format!("comment-{}", self.alloc_id()), |a| a.comment_id.clone());
        let state = if dialog.send_to_aiden { DesignCommentState::Sent } else { DesignCommentState::Open };
        let comment = DesignComment {
            id,
            page_id: dialog.page_id,
            frame_id: Some(dialog.frame_id.clone()),
            x: dialog.x,
            y: dialog.y,
            anchor: dialog.anchor,
            marks: None,
            note: dialog.note.text.clone(),
            state,
            anchor_state: DesignAnchorState::Anchored,
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
            queued: None,
            sent_at: None,
            resolved_at: None,
            reply: None,
            chat_id: Some(self.chat_id.clone()),
        };
        self.doc.comments.push(comment);
        self.doc.revision = self.doc.revision.saturating_add(1);
        self.saved_docs.push(self.doc.clone());
        self.posted_app_commands
            .entry(dialog.frame_id)
            .or_default()
            .push(AppBridgeCommand::HighlightClear { clear: true });
    }

    /// Returns the most recently saved [`DesignCanvas`], if any.
    #[must_use]
    pub fn last_saved_doc(&self) -> Option<&DesignCanvas> {
        self.saved_docs.last()
    }

    /// Posts a `locate` request for all anchored comments belonging to `frame_id`.
    fn dispatch_app_locate(&mut self, frame_id: &str, is_retry: bool) {
        let items: Vec<BridgeLocateItem> = self
            .doc
            .comments
            .iter()
            .filter(|c| c.frame_id.as_deref() == Some(frame_id))
            .filter_map(|c| {
                let anchor = c.anchor.as_ref()?;
                Some(BridgeLocateItem {
                    comment_id: c.id.clone(),
                    selector: anchor.selector.clone(),
                    tag: anchor.tag.clone(),
                    text: anchor.text.clone(),
                })
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let request_id = format!("locate-{}", self.alloc_id());
        self.pending_locates.push(PendingLocate {
            request_id: request_id.clone(),
            frame_id: frame_id.to_owned(),
            is_retry,
        });
        self.posted_app_commands
            .entry(frame_id.to_owned())
            .or_default()
            .push(AppBridgeCommand::Locate { request_id, items });
    }

    /// Delivers a guest `postMessage`, enforcing strict window/origin isolation between
    /// v1 `aiden-design:*` and v2 `aiden-app:*` frames.
    pub fn handle_guest_message(
        &mut self,
        msg: GuestPostMessage,
        tx: Option<&mut Tx>,
        resolve_source_sync: Option<ElementSourceResolver<'_>>,
    ) {
        match msg {
            GuestPostMessage::App { source_instance, origin, message } => {
                let Some(window) = self
                    .guest_windows
                    .values()
                    .find(|w| {
                        w.is_app_bridge
                            && w.instance_id == source_instance
                            && w.origin.as_deref() == Some(origin.as_str())
                    })
                    .cloned()
                else {
                    return;
                };
                self.handle_app_bridge_message(&window.frame_id, message, tx, resolve_source_sync);
            }
            GuestPostMessage::Design { source_instance, message, .. } => {
                // v1 listener ONLY accepts workspace `file` frames — NEVER an app/component frame's window!
                let Some(window) =
                    self.guest_windows.values().find(|w| !w.is_app_bridge && w.instance_id == source_instance).cloned()
                else {
                    return;
                };
                if matches!(message, DesignBridgeMessage::Ready { .. }) {
                    let items: Vec<BridgeLocateItem> = self
                        .doc
                        .comments
                        .iter()
                        .filter(|c| c.frame_id.as_deref() == Some(window.frame_id.as_str()))
                        .filter_map(|c| {
                            let anchor = c.anchor.as_ref()?;
                            Some(BridgeLocateItem {
                                comment_id: c.id.clone(),
                                selector: anchor.selector.clone(),
                                tag: anchor.tag.clone(),
                                text: anchor.text.clone(),
                            })
                        })
                        .collect();
                    if !items.is_empty() {
                        let request_id = format!("design-locate-{}", self.alloc_id());
                        self.posted_design_commands
                            .entry(window.frame_id)
                            .or_default()
                            .push(DesignBridgeCommand::Locate { request_id, items });
                    }
                }
            }
        }
    }

    fn handle_app_bridge_message(
        &mut self,
        frame_id: &str,
        message: AppBridgeMessage,
        tx: Option<&mut Tx>,
        resolve_source_sync: Option<ElementSourceResolver<'_>>,
    ) {
        match message {
            AppBridgeMessage::Escape => {
                if self.entered_frame_id.as_deref() == Some(frame_id) {
                    self.leave_entered_frame(tx, true);
                }
            }
            AppBridgeMessage::Ready => {
                self.dispatch_app_locate(frame_id, false);
            }
            AppBridgeMessage::Hmr => {
                self.scheduled_locates.retain(|s| s.frame_id != frame_id);
                self.scheduled_locates.push(ScheduledLocate {
                    frame_id: frame_id.to_owned(),
                    fire_at_ms: self.now_ms.saturating_add(APP_HMR_LOCATE_SETTLE_MS),
                    is_retry: false,
                });
            }
            AppBridgeMessage::Picked { request_id, element, point, source } => {
                let Some(pos) =
                    self.pending_picks.iter().position(|p| p.request_id == request_id && p.frame_id == frame_id)
                else {
                    return;
                };
                let pick = self.pending_picks.remove(pos);
                if !self.comment_mode {
                    return;
                }
                let Some(element) = element else {
                    return;
                };
                if let Some(DesignInspectSource { path: Some(path), line, .. }) = source {
                    let req = ElementSourceRequest {
                        chat_id: self.chat_id.clone(),
                        frame_id: pick.frame_id.clone(),
                        path,
                        line,
                    };
                    self.element_source_calls.push(req.clone());
                    if let Some(resolver) = resolve_source_sync {
                        let resolved = resolver(&req);
                        self.open_anchored_comment_dialog(
                            pick.frame_id,
                            pick.page_id,
                            element,
                            point,
                            resolved.map(|r| r.format_source_path()),
                        );
                    } else {
                        let ticket = self.alloc_id();
                        self.pending_source_lookups.push(PendingSourceLookup {
                            ticket,
                            frame_id: pick.frame_id,
                            page_id: pick.page_id,
                            element,
                            point,
                            request: req,
                        });
                    }
                } else {
                    self.open_anchored_comment_dialog(pick.frame_id, pick.page_id, element, point, None);
                }
            }
            AppBridgeMessage::Anchors { request_id, results } => {
                let Some(pos) =
                    self.pending_locates.iter().position(|l| l.request_id == request_id && l.frame_id == frame_id)
                else {
                    return;
                };
                let locate = self.pending_locates.remove(pos);
                let mut any_missing = false;
                let mut changed = false;

                for comment in &mut self.doc.comments {
                    if comment.frame_id.as_deref() != Some(frame_id) {
                        continue;
                    }
                    let Some(anchor) = comment.anchor.as_mut() else {
                        continue;
                    };
                    let Some(result) = results.get(&comment.id) else {
                        continue;
                    };
                    match locate_anchor(anchor, result) {
                        DesignLocated::Anchored(el) => {
                            let next_rect = Some(DesignRect { x: el.rect.x, y: el.rect.y, w: el.rect.w, h: el.rect.h });
                            if anchor.rect != next_rect || comment.anchor_state != DesignAnchorState::Anchored {
                                anchor.rect = next_rect;
                                comment.anchor_state = DesignAnchorState::Anchored;
                                changed = true;
                            }
                            // A sent app-frame comment NEVER auto-resolves by itself.
                        }
                        DesignLocated::Stale(el) => {
                            anchor.rect = Some(el.rect);
                            comment.anchor_state = DesignAnchorState::Stale;
                            changed = true;
                        }
                        DesignLocated::Lost => {
                            any_missing = true;
                            if locate.is_retry && comment.anchor_state != DesignAnchorState::Lost {
                                comment.anchor_state = DesignAnchorState::Lost;
                                changed = true;
                            }
                        }
                    }
                }

                if any_missing && !locate.is_retry {
                    self.scheduled_locates.push(ScheduledLocate {
                        frame_id: frame_id.to_owned(),
                        fire_at_ms: self.now_ms.saturating_add(APP_HMR_LOCATE_RETRY_MS),
                        is_retry: true,
                    });
                }
                if changed {
                    self.doc.revision = self.doc.revision.saturating_add(1);
                    self.saved_docs.push(self.doc.clone());
                }
            }
            AppBridgeMessage::Route { .. }
            | AppBridgeMessage::Error { .. }
            | AppBridgeMessage::Breakpoints { .. }
            | AppBridgeMessage::Source { .. }
            | AppBridgeMessage::Scroll { .. }
            | AppBridgeMessage::Settled { .. }
            | AppBridgeMessage::EditStart { .. }
            | AppBridgeMessage::EditEnd { .. }
            | AppBridgeMessage::Tokens(_)
            | AppBridgeMessage::Scanned(_)
            | AppBridgeMessage::Inspect(_) => {}
        }
    }

    /// Advances the HMR settle/retry timer by `delta_ms`.
    pub fn tick(&mut self, delta_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        let mut due = Vec::new();
        let mut remaining = Vec::new();
        for item in self.scheduled_locates.drain(..) {
            if item.fire_at_ms <= self.now_ms {
                due.push(item);
            } else {
                remaining.push(item);
            }
        }
        self.scheduled_locates = remaining;
        for item in due {
            self.dispatch_app_locate(&item.frame_id, item.is_retry);
        }
    }
}
