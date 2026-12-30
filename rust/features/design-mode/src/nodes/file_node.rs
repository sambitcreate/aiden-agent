//! Workspace HTML page frame node (`renderer/design/nodes/file-node.tsx`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use aiden_design_core::app_frame::DESIGN_FRAME_HEADER_PX;
use aiden_design_core::bridge_messages::{DesignBridgeCommand, DesignBridgeMessage, parse_design_bridge_message};
use aiden_design_core::inspect_values::InspectCommand;
use aiden_design_core::schema::DesignFrame;
use aiden_design_core::tweaks::{DesignTweakState, design_tweak_state, with_design_tweak_query};
use aiden_design_core::url::design_url;
use aiden_json::Value;
use aiden_ui::space;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, row, text};

use crate::nodes::live_pages::LivePages;
use crate::nodes::shared::NodeTitleRow;
use crate::nodes::shared::{
    CanvasBounds, DESIGN_DEFAULT_WIDTH, FrameCaptureOutcome, FrameCommand, FrameEvent, FrameProbe, FrameProbeKind,
    FrameReply, FrameRequestId, FrameSnapshotKey, PageGeometry, PendingFrameCapture, ProbeRegistrationId,
    RetiringFrameState, ScreenRect, SharedNodeStores, SharedProbes, SharedSnapshots, begin_frame_snapshot_capture,
    canvas_node_chrome, finish_frame_snapshot_capture, frame_skeleton, layout_guide_view, measure_box_to_screen_rect,
    missing_frame, ready_for_dev_badge, screen_rect_to_measure_box, screen_rect_to_snapshot_rect, snapshot_image_el,
    with_version,
};

/// After the iframe loads, how long its page has to report in before being treated as missing.
pub const DESIGN_FRAME_READY_TIMEOUT_MS: i64 = 2000;

/// Sandbox attribute for workspace HTML file frames (never `allow-same-origin`).
pub const FILE_FRAME_SANDBOX: &str = "allow-scripts";

/// Snapshot of the mounted file iframe's attributes and style for inspection & rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct FileIframeSpec {
    pub frame_id: String,
    pub title: String,
    pub sandbox: String,
    pub src: String,
    pub referrer_policy: String,
    pub tab_index: i32,
    pub width_px: u32,
    pub height_px: f64,
    pub scale: f64,
    pub color_scheme: &'static str,
    pub pointer_events_none: bool,
    pub nodrag: bool,
    pub nowheel: bool,
}

/// Host port injected into [`FileFrameState`] for IPC, bridge posting, and async screen captures.
pub trait FileNodePort {
    fn on_enter(&self, _frame_id: &str) {}
    fn on_missing(&self, _frame_id: &str) {}
    fn on_remove(&self, _frame_id: &str) {}
    fn on_edit_message(&self, _message: &DesignBridgeMessage) {}
    fn post_command(&self, _payload: Value) {}
    fn begin_capture(&self, _pending: PendingFrameCapture) {}
}

/// Default no-op host port for headless/standalone construction.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopFileNodePort;

impl FileNodePort for NoopFileNodePort {}

/// State backing `FileFrame` (`renderer/design/nodes/file-node.tsx`).
pub struct FileFrameState {
    pub frame: DesignFrame,
    pub grant: Option<String>,
    pub selected: bool,
    pub live: bool,
    pub canvas_visible: bool,
    pub entered: bool,
    pub version: u64,
    pub last_saved_at_ms: Option<f64>,
    pub open_comments: usize,
    pub edit_enabled_callback: bool,
    pub content_rect: Option<ScreenRect>,
    /// `content_rect` and the page's CSS width as the registered probe reads them.
    probe_place: Rc<Cell<(Option<ScreenRect>, f64)>>,
    pub canvas_bounds: CanvasBounds,
    pub hidden_or_inert: bool,
    pub now_ms: i64,
    /// When `true`, the host shell owns ticking the shared `probes` clock (`CS-7`).
    pub shared_clock_owned_by_host: bool,

    // Internal lifecycle state
    boot_address: Option<String>,
    boot_tweaks: DesignTweakState,
    doc_height: Option<i64>,
    missing_version: Option<u64>,
    reported_for: Option<String>,
    missing_timer: Option<(i64, u64)>,
    page_loads: u64,
    retiring: RetiringFrameState,
    pending_retiring_capture: Option<PendingFrameCapture>,
    active_window_id: Option<u64>,
    next_window_id: u64,
    last_posted_tweaks: Option<DesignTweakState>,
    last_posted_editable: Option<bool>,
    probe_reg: Option<ProbeRegistrationId>,

    // Shared per-canvas stores & injected host port
    pub snapshots: SharedSnapshots,
    pub probes: SharedProbes,
    live_pages: LivePages,
    port: Rc<dyn FileNodePort>,
}

impl FileFrameState {
    /// Creates a mounted `FileFrameState` with fresh stores and a no-op host port.
    pub fn new(frame: DesignFrame, grant: Option<String>, live: bool) -> Self {
        Self::with_stores_and_port(frame, grant, live, &SharedNodeStores::new(), Rc::new(NoopFileNodePort))
    }

    /// Creates a mounted `FileFrameState` sharing per-canvas stores and an injected [`FileNodePort`].
    pub fn with_stores_and_port(
        frame: DesignFrame,
        grant: Option<String>,
        live: bool,
        stores: &SharedNodeStores,
        port: Rc<dyn FileNodePort>,
    ) -> Self {
        let address = Self::compute_address(&frame, grant.as_deref(), 0);
        let tweaks = design_tweak_state(frame.dark == Some(true), frame.tweaks.as_ref());
        let mut state = Self {
            frame,
            grant,
            selected: false,
            live,
            canvas_visible: true,
            entered: false,
            version: 0,
            last_saved_at_ms: None,
            open_comments: 0,
            edit_enabled_callback: false,
            content_rect: Some(ScreenRect { x: 0.0, y: 0.0, width: 640.0, height: 400.0 }),
            probe_place: Rc::default(),
            canvas_bounds: CanvasBounds { left: 0.0, top: 0.0, right: 1920.0, bottom: 1080.0 },
            hidden_or_inert: false,
            now_ms: 0,
            shared_clock_owned_by_host: false,
            boot_address: address,
            boot_tweaks: tweaks,
            doc_height: None,
            missing_version: None,
            reported_for: None,
            missing_timer: None,
            page_loads: 0,
            retiring: RetiringFrameState::new(live),
            pending_retiring_capture: None,
            active_window_id: None,
            next_window_id: 1,
            last_posted_tweaks: None,
            last_posted_editable: None,
            probe_reg: None,
            snapshots: Rc::clone(&stores.snapshots),
            probes: Rc::clone(&stores.probes),
            live_pages: stores.live_pages.clone(),
            port,
        };
        state.reconcile();
        state
    }

    /// Replaces the injected host port.
    pub fn set_port(&mut self, port: Rc<dyn FileNodePort>) {
        self.port = port;
    }

    fn compute_address(frame: &DesignFrame, grant: Option<&str>, version: u64) -> Option<String> {
        let g = grant?;
        let path = frame.path.as_deref()?;
        if g.is_empty() || path.is_empty() {
            return None;
        }
        Some(with_version(&design_url(g, path), version))
    }

    /// The frame's configured design width (defaulting to [`DESIGN_DEFAULT_WIDTH`]).
    pub fn design_width(&self) -> u32 {
        self.frame.design_width.unwrap_or(DESIGN_DEFAULT_WIDTH as u32)
    }

    /// Scale factor from design width to box width.
    pub fn scale(&self) -> f64 {
        self.frame.w / f64::from(self.design_width())
    }

    /// Content area height below the header bar.
    pub fn content_height(&self) -> f64 {
        (self.frame.h - DESIGN_FRAME_HEADER_PX as f64).max(0.0)
    }

    /// Current computed `src` URL (with boot tweaks query), or `None` without grant/path.
    pub fn current_src(&self) -> Option<String> {
        let address = self.boot_address.as_deref()?;
        Some(with_design_tweak_query(address, &self.boot_tweaks))
    }

    /// True when the current file version timed out without reporting in.
    pub fn is_missing(&self) -> bool {
        self.missing_version == Some(self.version)
    }

    /// True while the iframe should be mounted on screen (live or retiring).
    pub fn show_iframe(&self) -> bool {
        let can_show = self.current_src().is_some() && !self.is_missing();
        can_show && (self.live || self.retiring.is_retiring(self.live, self.canvas_visible))
    }

    /// The active iframe specification when mounted, or `None` when no iframe exists.
    pub fn iframe(&self) -> Option<FileIframeSpec> {
        if !self.show_iframe() {
            return None;
        }
        let src = self.current_src()?;
        let design_width = self.design_width();
        let scale = self.scale();
        let height_px = if scale > 0.0 { self.content_height() / scale } else { 0.0 };
        Some(FileIframeSpec {
            frame_id: self.frame.id.clone(),
            title: self.frame.title.clone(),
            sandbox: FILE_FRAME_SANDBOX.to_owned(),
            src,
            referrer_policy: "no-referrer".to_owned(),
            tab_index: if self.entered { 0 } else { -1 },
            width_px: design_width,
            height_px,
            scale,
            color_scheme: if self.frame.dark == Some(true) { "dark" } else { "light" },
            pointer_events_none: !self.entered,
            nodrag: self.entered,
            nowheel: self.entered,
        })
    }

    /// The current iframe's guest window id (simulating `iframe.contentWindow`), if mounted.
    pub fn iframe_window_id(&self) -> Option<u64> {
        if self.show_iframe() { self.active_window_id } else { None }
    }

    /// Snapshot data URL currently displayed when not showing an iframe.
    pub fn displayed_snapshot(&self) -> Option<String> {
        if self.is_missing() || self.show_iframe() {
            return None;
        }
        self.snapshots.borrow().peek(&self.frame.id, &FrameSnapshotKey::Number(self.version as i64)).map(|p| p.data_url)
    }

    /// Header status text (`"1280"` or `"1280 × 2400"`).
    pub fn status_text(&self) -> String {
        let dw = self.design_width();
        match self.doc_height {
            None => dw.to_string(),
            Some(h) => format!("{dw} × {h}"),
        }
    }

    /// Current probe page key (`"<src>#<page_loads>"`).
    pub fn page_key(&self) -> String {
        format!("{}#{}", self.current_src().unwrap_or_default(), self.page_loads)
    }

    /// Earliest pending timer delay in ms (ready timeout or retiring capture fallback).
    #[must_use]
    pub fn next_timer_delay_ms(&self) -> Option<u64> {
        let mut earliest: Option<i64> = None;
        for due in [self.missing_timer.map(|(d, _)| d), self.retiring.fallback_due_ms()].into_iter().flatten() {
            earliest = Some(earliest.map_or(due, |e| e.min(due)));
        }
        earliest.map(|due| u64::try_from((due - self.now_ms).max(1)).unwrap_or(1))
    }

    /// Schedules Rune's timer wake via [`Tx::wake_after`] whenever a timer is armed.
    pub fn schedule_timers(&self, tx: &mut Tx) {
        if let Some(delay_ms) = self.next_timer_delay_ms() {
            tx.wake_after(Duration::from_millis(delay_ms));
        }
    }

    /// Reconciles boot address, retiring captures, probe registration, and live tweak/edit posts.
    pub fn reconcile(&mut self) {
        let next_address = Self::compute_address(&self.frame, self.grant.as_deref(), self.version);
        let tweaks = design_tweak_state(self.frame.dark == Some(true), self.frame.tweaks.as_ref());
        if self.boot_address != next_address {
            self.boot_address = next_address;
            self.boot_tweaks = tweaks.clone();
            self.reported_for = None;
            self.missing_timer = None;
        }

        let can_show = self.current_src().is_some() && !self.is_missing();
        if let Some((fid, ver_key, rect)) = self.retiring.sync(
            &self.frame.id,
            &FrameSnapshotKey::Number(self.version as i64),
            self.live,
            self.canvas_visible,
            can_show,
            self.content_rect,
            self.canvas_bounds,
            self.hidden_or_inert,
            self.now_ms,
        ) {
            let pending = begin_frame_snapshot_capture(
                &mut self.snapshots.borrow_mut(),
                fid,
                ver_key,
                screen_rect_to_snapshot_rect(rect),
            );
            self.pending_retiring_capture = Some(pending.clone());
            self.port.begin_capture(pending);
        }

        let show = self.show_iframe();
        if !show {
            self.missing_timer = None;
            self.active_window_id = None;
            self.last_posted_tweaks = None;
            self.last_posted_editable = None;
            if let Some(reg_id) = self.probe_reg.take() {
                self.probes.borrow_mut().unregister_frame_probe(&self.frame.id, reg_id);
            }
            return;
        }

        if self.active_window_id.is_none() {
            let wid = self.next_window_id;
            self.next_window_id += 1;
            self.active_window_id = Some(wid);
        }

        let page_key = self.page_key();
        self.probe_place.set((self.content_rect, f64::from(self.design_width())));
        if self.probe_reg.is_none() {
            let port_post = Rc::clone(&self.port);
            let (point_place, rect_place) = (Rc::clone(&self.probe_place), Rc::clone(&self.probe_place));
            // The registry owns this probe, so the probe only borrows the registry.
            let probes_for_scroll = Rc::downgrade(&self.probes);
            let fid_for_scroll = self.frame.id.clone();
            let probe = FrameProbe::new(self.frame.id.clone(), FrameProbeKind::File, page_key, move |cmd| {
                let design_cmd = match cmd {
                    FrameCommand::Design(c) => Some(c),
                    FrameCommand::Inspect(i) => Some(DesignBridgeCommand::Inspect(i)),
                    FrameCommand::App(_) => None,
                };
                if let Some(c) = design_cmd
                    && let Some(payload) = aiden_design_core::bridge_messages::format_design_bridge_command(&c)
                {
                    port_post.post_command(payload);
                }
            })
            .with_page_point(move |cx, cy| {
                let (box_rect, page_width) = point_place.get();
                PageGeometry::new(screen_rect_to_measure_box(box_rect?), page_width)?.page_point(cx, cy)
            })
            .with_screen_rect(move |page_rect| {
                let (box_rect, page_width) = rect_place.get();
                let scroll = probes_for_scroll.upgrade()?.borrow().frame_scroll(&fid_for_scroll);
                let mapped = PageGeometry::new(screen_rect_to_measure_box(box_rect?), page_width)?
                    .screen_rect(&page_rect, scroll)?;
                Some(measure_box_to_screen_rect(mapped))
            });
            let reg_id = self.probes.borrow_mut().register_frame_probe(probe);
            self.probe_reg = Some(reg_id);
        } else {
            self.probes.borrow_mut().set_probe_page_key(&self.frame.id, page_key);
        }

        if self.last_posted_tweaks.as_ref() != Some(&tweaks) {
            self.last_posted_tweaks = Some(tweaks.clone());
            self.post_design_command(&DesignBridgeCommand::SetTweaks { state: tweaks });
        }
        let editable = self.entered && self.edit_enabled_callback;
        if self.last_posted_editable != Some(editable) {
            self.last_posted_editable = Some(editable);
            self.post_design_command(&DesignBridgeCommand::EditEnable { on: editable });
        }
    }

    /// Updates `live` and reconciles retiring / mounting.
    pub fn set_live(&mut self, live: bool) {
        self.live = live;
        self.reconcile();
    }

    /// Updates `live`, reconciles, and schedules any retiring fallback timer via `tx.wake_after`.
    pub fn set_live_tx(&mut self, live: bool, tx: &mut Tx) {
        self.set_live(live);
        self.schedule_timers(tx);
    }

    /// Updates `entered` and reconciles pointer/edit state.
    pub fn set_entered(&mut self, entered: bool) {
        self.entered = entered;
        self.reconcile();
    }

    /// Updates `version` (file changed on disk), clearing missing state and reloading in place.
    pub fn set_version(&mut self, version: u64) {
        self.version = version;
        self.reconcile();
    }

    /// Updates `grant` and reconciles iframe mount.
    pub fn set_grant(&mut self, grant: Option<String>) {
        self.grant = grant;
        self.reconcile();
    }

    /// Fires the iframe's `load` event, arming the 2000 ms ready timeout if not already reported.
    pub fn on_iframe_load(&mut self) {
        let Some(src) = self.current_src() else { return };
        if self.reported_for.as_deref() == Some(src.as_str()) {
            return;
        }
        self.missing_timer = Some((self.now_ms + DESIGN_FRAME_READY_TIMEOUT_MS, self.version));
    }

    /// Fires the iframe's `load` event and schedules the 2000 ms timer via `tx.wake_after`.
    pub fn on_iframe_load_tx(&mut self, tx: &mut Tx) {
        self.on_iframe_load();
        self.schedule_timers(tx);
    }

    /// Advances timers by `delta_ms` (missing timeout, retiring fallback, probe timeouts).
    pub fn advance_ms(&mut self, delta_ms: i64) {
        self.now_ms += delta_ms;
        if let Some((due, loaded_version)) = self.missing_timer
            && self.now_ms >= due
        {
            self.missing_timer = None;
            self.missing_version = Some(loaded_version);
            self.port.on_missing(&self.frame.id);
            self.reconcile();
        }
        self.retiring.tick(self.now_ms);
        if delta_ms > 0 && !self.shared_clock_owned_by_host {
            self.probes.borrow_mut().tick(delta_ms as u64);
        }
        self.reconcile();
    }

    /// Polls due timers at `now_ms` and re-arms `tx.wake_after` for any remaining timer.
    pub fn poll(&mut self, now_ms: i64, tx: &mut Tx) {
        let delta = (now_ms - self.now_ms).max(0);
        if delta > 0 {
            self.advance_ms(delta);
        }
        self.schedule_timers(tx);
    }

    /// Resolves the pending retiring frame capture using `finish_frame_snapshot_capture`
    /// (dropping stale results if the capture epoch changed or a newer stamp arrived).
    pub fn finish_retiring_capture(&mut self, outcome: FrameCaptureOutcome) {
        if let Some(pending) = self.pending_retiring_capture.take() {
            // Stale retiring captures (when the epoch moved on) are intentionally dropped by finish_frame_snapshot_capture.
            if finish_frame_snapshot_capture(&mut self.snapshots.borrow_mut(), pending, outcome).is_none() {
                self.retiring.finish();
                self.reconcile();
                return;
            }
        }
        self.retiring.finish();
        self.reconcile();
    }

    /// Double-click gesture on the frame (enters unless missing).
    pub fn double_click(&mut self) {
        if !self.is_missing() {
            self.port.on_enter(&self.frame.id);
        }
    }

    /// Click on "Remove frame" in the missing state.
    pub fn trigger_remove(&mut self) {
        self.port.on_remove(&self.frame.id);
    }

    /// Delivers a `window` `message` event from `source_window_id`.
    pub fn receive_message(&mut self, source_window_id: Option<u64>, data: &Value) {
        if !self.show_iframe() {
            return;
        }
        let Some(guest) = self.active_window_id else { return };
        if source_window_id != Some(guest) {
            return;
        }
        let Some(message) = parse_design_bridge_message(Some(data)) else { return };
        match &message {
            DesignBridgeMessage::EditStart { .. } | DesignBridgeMessage::EditEnd { .. } => {
                self.port.on_edit_message(&message);
            }
            DesignBridgeMessage::Scroll { x, y } => {
                self.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Scroll { x: *x, y: *y });
            }
            DesignBridgeMessage::Picked { .. }
            | DesignBridgeMessage::Anchors { .. }
            | DesignBridgeMessage::Inspect(_) => {
                let page_key = self.page_key();
                self.probes.borrow_mut().deliver_frame_reply(&self.frame.id, &page_key, FrameReply::Design(message));
            }
            DesignBridgeMessage::Ready { doc_height } | DesignBridgeMessage::Resize { doc_height } => {
                let is_ready = matches!(message, DesignBridgeMessage::Ready { .. });
                if is_ready {
                    self.page_loads += 1;
                    let page_key = self.page_key();
                    self.probes.borrow_mut().set_probe_page_key(&self.frame.id, page_key.clone());
                    self.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Ready { page_key });
                }
                self.reported_for = self.current_src();
                self.missing_timer = None;
                if is_ready {
                    let tweaks = design_tweak_state(self.frame.dark == Some(true), self.frame.tweaks.as_ref());
                    self.post_design_command(&DesignBridgeCommand::SetTweaks { state: tweaks });
                    self.post_design_command(&DesignBridgeCommand::EditEnable {
                        on: self.entered && self.edit_enabled_callback,
                    });
                }
                self.doc_height = Some(doc_height.round() as i64);
            }
        }
    }

    /// Sends an inspect request through this frame's probe (`requestFromFrame`), returning its token.
    pub fn request_inspect(&mut self, command: InspectCommand, timeout_ms: u64) -> FrameRequestId {
        self.probes.borrow_mut().request_from_frame(&self.frame.id, FrameCommand::Inspect(command), timeout_ms)
    }

    fn post_design_command(&self, command: &DesignBridgeCommand) {
        if let Some(payload) = aiden_design_core::bridge_messages::format_design_bridge_command(command) {
            self.port.post_command(payload);
        }
    }
}

/// Host state accessors for [`file_frame_view_for`].
pub struct FileFrameHooks<S> {
    pub state: for<'a> fn(&'a S, &str) -> Option<&'a FileFrameState>,
    pub state_mut: for<'a> fn(&'a mut S, &str) -> Option<&'a mut FileFrameState>,
}

impl<S> Clone for FileFrameHooks<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for FileFrameHooks<S> {}

/// Rune `El` view for `FileFrame` with explicit palette and typography (self-hosted [`FileFrameState`]).
pub fn file_frame_view_with(state: &FileFrameState, p: &Pal, t: &Type) -> El {
    let hooks = FileFrameHooks { state: |s, _| Some(s), state_mut: |s, _| Some(s) };
    file_frame_view_for(state, &state.frame.id, hooks, p, t)
}

/// Host-generic Rune `El` view for `FileFrame`, registering every event handler on `S`.
pub fn file_frame_view_for<S: 'static>(host: &S, frame_id: &str, hooks: FileFrameHooks<S>, p: &Pal, t: &Type) -> El {
    file_frame_view_titled(host, frame_id, hooks, NodeTitleRow::default(), p, t)
}

/// [`file_frame_view_for`] with the canvas's own title field and actions in its title row.
pub fn file_frame_view_titled<S: 'static>(
    host: &S,
    frame_id: &str,
    hooks: FileFrameHooks<S>,
    title_row: NodeTitleRow,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(state) = (hooks.state)(host, frame_id) else {
        return el().key(format!("file-frame-{frame_id}"));
    };
    let lookup_id = frame_id.to_owned();
    let state_frame_id = state.frame.id.clone();
    let title = state.frame.title.clone();
    let key_prefix = format!("file-frame-{state_frame_id}");

    let body = if state.is_missing() {
        let lid = lookup_id.clone();
        missing_frame(
            &key_prefix,
            state.frame.path.as_deref(),
            "File not found",
            move |host: &mut S, _| {
                if let Some(s) = (hooks.state_mut)(host, &lid) {
                    s.trigger_remove();
                }
            },
            p,
            t,
        )
    } else if let Some(iframe) = state.iframe() {
        let mut iframe_el = el()
            .key(format!("{key_prefix}-iframe"))
            .role("document")
            .label(iframe.title.clone())
            .w_full()
            .h_full()
            .fill(p.background)
            .focusable(iframe.tab_index >= 0);
        if iframe.pointer_events_none {
            iframe_el = iframe_el.inert();
        }
        el().key(format!("{key_prefix}-iframe-wrapper")).w_full().h_full().child(state.live_pages.draw::<S>(
            iframe_el,
            &state_frame_id,
            !iframe.pointer_events_none,
            p,
            t,
        ))
    } else if let Some(snap) = state.displayed_snapshot() {
        snapshot_image_el(format!("{key_prefix}-snapshot"), &title, &snap, false, p)
    } else {
        frame_skeleton(format!("{key_prefix}-skeleton"), &title, p)
    };

    let mut content = col().key(format!("{key_prefix}-content")).w_full().h_full().child(body);
    if let Some(guide) = state.frame.guide {
        content = content.child(layout_guide_view(&state_frame_id, guide, state.scale(), p));
    }

    let mut status_row = row().items_center().gap(space::S1_5);
    if let Some(badge) = ready_for_dev_badge(&state.frame, state.last_saved_at_ms, state.open_comments, false, p, t) {
        status_row = status_row.child(badge);
    }
    status_row = status_row.child(text(state.status_text()).font(t.small).color(p.text2));

    let chrome = canvas_node_chrome(
        format!("{key_prefix}-chrome"),
        &title,
        Some(NodeTitleRow::title(
            title_row.title,
            title_row.pressable,
            el().min_w(0.0).child(text(title.clone()).font(t.strong_plain).color(p.text).truncate()),
        )),
        Some(status_row),
        title_row.actions,
        content,
        state.selected,
        false,
        p,
        t,
    );

    el().key(key_prefix).w_full().h_full().fill(p.window_base).child(chrome)
}
