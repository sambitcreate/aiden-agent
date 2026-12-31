//! Live app & component board logs drawer (`renderer/design/design-app-logs.tsx`).

use aiden_design_core::design_app::{DesignAppStatus, LogCarry, design_app_root_text, log_display_chunk};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant, opaque_over};
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::{EscapeKey, LayerKind, LayerSlot, LayerStack};
use aiden_ui::pal::to_shadow;
use aiden_ui::presence::{ExitAnimation, Presence};
use aiden_ui::{FocusExt, Pal, ShapeExt as _, Type};
use rune::{El, LiveRegion, ScrollSpec, Tx, col, row, text};

use crate::app_chrome::app_chip::{design_app_status_line, design_board_status_line};
use crate::app_chrome::types::{ActionHandler, DesignAppLogs, DesignAppLogsQuery, DesignBoardStatus, DesignPaneState};

/// How much of a run the drawer starts with and keeps (D4), in UTF-8 bytes.
pub const DESIGN_APP_LOGS_KEEP: usize = 256 * 1024;

/// Default poll interval in ms when caught up.
pub const DEFAULT_LOGS_POLL_MS: u64 = 1000;

/// Note shown when older log bytes were dropped.
pub const LOG_NOTE_DROPPED: &str = "Earlier output was dropped";

/// Note shown when the server started a new run.
pub const LOG_NOTE_NEW_RUN: &str = "New run";

/// Note shown when catching up jumped past more than 256 KiB.
pub const LOG_NOTE_SKIPPED: &str = "Output was skipped to show the latest";

/// Key of the log output element (`role="log"`).
pub const LOGS_OUTPUT_KEY: &str = "design-app-logs-output";

/// Key of the Close logs button.
pub const LOGS_CLOSE_KEY: &str = "design-app-logs-close";

/// Key of the Jump to latest button.
pub const LOGS_JUMP_KEY: &str = "design-app-logs-jump";

/// Whether the drawer shows an app's log or a component board's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogDrawerKind {
    #[default]
    App,
    Board,
}

/// One displayed chunk in the logs drawer: cleaned output text (with UTF-8 byte count) or a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogChunk {
    Text { id: i64, text: String, bytes: usize },
    Note { id: i64, text: String },
}

impl LogChunk {
    /// Text content of this chunk.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Text { text, .. } | Self::Note { text, .. } => text,
        }
    }

    fn text_bytes(&self) -> usize {
        match self {
            Self::Text { bytes, .. } => *bytes,
            Self::Note { .. } => 0,
        }
    }

    fn is_note(&self) -> bool {
        matches!(self, Self::Note { .. })
    }
}

/// Appends `added` to `chunks`, keeping at most [`DESIGN_APP_LOGS_KEEP`] UTF-8 bytes of output,
/// trimming the first kept chunk to a line boundary, and keeping a single `Earlier output was dropped`
/// note at the top.
pub fn keep_log_chunks(chunks: &[LogChunk], added: Vec<LogChunk>) -> Vec<LogChunk> {
    let mut next: Vec<LogChunk> = Vec::with_capacity(chunks.len() + added.len());
    next.extend_from_slice(chunks);
    next.extend(added);

    let mut size: usize = next.iter().map(LogChunk::text_bytes).sum();
    if size <= DESIGN_APP_LOGS_KEEP {
        return next;
    }

    let mut drop_count = 0usize;
    while size > DESIGN_APP_LOGS_KEEP && drop_count < next.len() {
        size = size.saturating_sub(next[drop_count].text_bytes());
        drop_count += 1;
    }

    let mut kept = next.into_iter().skip(drop_count);
    let mut trimmed_first_text = false;
    let mut out = Vec::new();
    out.push(LogChunk::Note { id: -1, text: LOG_NOTE_DROPPED.to_owned() });

    let mut seen_non_note = false;
    for chunk in kept.by_ref() {
        if !seen_non_note && chunk.is_note() {
            continue;
        }
        seen_non_note = true;
        if drop_count > 0
            && !trimmed_first_text
            && let LogChunk::Text { id, text, .. } = chunk
        {
            trimmed_first_text = true;
            let trimmed = match text.find('\n') {
                Some(nl) => text[nl + 1..].to_owned(),
                None => String::new(),
            };
            let bytes = trimmed.len();
            out.push(LogChunk::Text { id, text: trimmed, bytes });
            continue;
        }
        out.push(chunk);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LogCursor {
    run: String,
    next: usize,
}

/// Target currently shown by the drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogDrawerTarget {
    pub app_root: String,
    pub kind: LogDrawerKind,
}

/// Full state machine for `DesignAppLogsDrawer` (`renderer/design/design-app-logs.tsx`).
#[derive(Debug, Clone)]
pub struct DesignAppLogsState {
    pub open: bool,
    pub shown: Option<LogDrawerTarget>,
    pub presence: Presence,
    layer_slot: LayerSlot,
    pub chunks: Vec<LogChunk>,
    cursor: Option<LogCursor>,
    carry: LogCarry,
    next_chunk_id: i64,
    pub poll_ms: u64,
    next_poll_at_ms: Option<f64>,
    pub following: bool,
    pub scroll_top: f32,
    pub scroll_height: f32,
    pub client_height: f32,
    pub opener_key: Option<String>,
    /// Document visibility state is tracked only to verify B-m1: a hidden document with the canvas
    /// pane shown keeps polling.
    pub document_hidden: bool,
}

impl Default for DesignAppLogsState {
    fn default() -> Self {
        Self::new(DEFAULT_LOGS_POLL_MS)
    }
}

impl DesignAppLogsState {
    /// Creates a closed logs drawer state with `poll_ms` idle polling interval.
    pub fn new(poll_ms: u64) -> Self {
        Self {
            open: false,
            shown: None,
            presence: Presence::new(false),
            layer_slot: LayerSlot::default(),
            chunks: Vec::new(),
            cursor: None,
            carry: LogCarry::default(),
            next_chunk_id: 0,
            poll_ms,
            next_poll_at_ms: None,
            following: true,
            scroll_top: 0.0,
            scroll_height: 0.0,
            client_height: 0.0,
            opener_key: None,
            document_hidden: false,
        }
    }

    /// Opens the drawer for `(app_root, kind)`, resetting chunks/cursor/carry when the target changes.
    pub fn open_for(
        &mut self,
        app_root: impl Into<String>,
        kind: LogDrawerKind,
        opener_key: Option<&str>,
        layers: &mut LayerStack,
        reduced: bool,
        now_ms: f64,
    ) {
        let target = LogDrawerTarget { app_root: app_root.into(), kind };
        if self.shown.as_ref() != Some(&target) {
            self.chunks.clear();
            self.cursor = None;
            self.carry = LogCarry::default();
            self.following = true;
        }
        self.shown = Some(target);
        self.open = true;
        self.opener_key = opener_key.map(str::to_owned);
        self.presence.set_present(true, &[], reduced, now_ms);
        self.layer_slot.sync(layers, true, LayerKind::Panel, Some("design-app-logs"), true);
        self.next_poll_at_ms = Some(now_ms);
    }

    /// Closes the drawer (immediately unmounting under Reduce Motion, else waiting for exit animations).
    pub fn close(&mut self, layers: &mut LayerStack, exit_animations: &[ExitAnimation], reduced: bool, now_ms: f64) {
        self.open = false;
        self.next_poll_at_ms = None;
        self.presence.set_present(false, exit_animations, reduced, now_ms);
        self.layer_slot.sync(layers, false, LayerKind::Panel, Some("design-app-logs"), true);
    }

    /// Handles Escape through the shared [`LayerStack`], closing and returning focus to the opener.
    pub fn handle_escape(
        &mut self,
        layers: &mut LayerStack,
        key: EscapeKey,
        exit_animations: &[ExitAnimation],
        reduced: bool,
        now_ms: f64,
        tx: &mut Tx,
    ) -> bool {
        let Some(id) = self.layer_slot.id() else {
            return false;
        };
        if !layers.dispatch_escape(key, |target| target == id) {
            return false;
        }
        self.close(layers, exit_animations, reduced, now_ms);
        return_closing_focus(self.opener_key.as_deref(), &ClosingFocus::default(), true, tx);
        true
    }

    /// Whether the drawer is actively polling: open, canvas pane visible (ignoring `document_hidden`),
    /// and the target app/board is still present in the snapshot.
    pub fn is_polling(&self, pane: DesignPaneState, gone: bool) -> bool {
        self.open && pane.canvas_visible() && !gone
    }

    /// Whether a poll read is due at `now_ms`.
    pub fn poll_due(&self, pane: DesignPaneState, gone: bool, now_ms: f64) -> bool {
        if !self.is_polling(pane, gone) {
            return false;
        }
        self.next_poll_at_ms.is_none_or(|due| now_ms >= due)
    }

    /// Query options for the next `designApp:logs` / `designApp:boardLogs` call.
    pub fn next_query(&self) -> DesignAppLogsQuery {
        match &self.cursor {
            None => DesignAppLogsQuery { run: None, after: 0 },
            Some(at) => DesignAppLogsQuery { run: Some(at.run.clone()), after: at.next },
        }
    }

    fn note(&mut self, msg: &str) -> LogChunk {
        self.next_chunk_id += 1;
        LogChunk::Note { id: self.next_chunk_id, text: msg.to_owned() }
    }

    fn clean(&mut self, raw: &str) -> Vec<LogChunk> {
        let (cleaned, next_carry) = log_display_chunk(raw, &self.carry);
        self.carry = next_carry;
        if cleaned.is_empty() {
            Vec::new()
        } else {
            self.next_chunk_id += 1;
            let bytes = cleaned.len();
            vec![LogChunk::Text { id: self.next_chunk_id, text: cleaned, bytes }]
        }
    }

    fn add_chunks(&mut self, added: Vec<LogChunk>) {
        if !added.is_empty() {
            self.chunks = keep_log_chunks(&self.chunks, added);
            if self.following {
                self.scroll_top = self.scroll_height;
            }
        }
    }

    /// Applies one `designApp:logs` response and schedules the next read (`0ms` catch-up or `poll_ms`).
    /// Returns `true` if another read should happen immediately (catch-up).
    pub fn apply_read(&mut self, answer: DesignAppLogs, now_ms: f64) -> bool {
        let again = self.apply_read_inner(answer);
        let delay = if again { 0.0 } else { self.poll_ms as f64 };
        self.next_poll_at_ms = Some(now_ms + delay);
        again
    }

    /// Records a failed log read: keeps current chunks and waits for `poll_ms`.
    pub fn apply_read_error(&mut self, now_ms: f64) {
        self.next_poll_at_ms = Some(now_ms + self.poll_ms as f64);
    }

    fn apply_read_inner(&mut self, answer: DesignAppLogs) -> bool {
        let Some(run) = answer.run else {
            return false;
        };
        let Some(at) = self.cursor.clone() else {
            if answer.end > DESIGN_APP_LOGS_KEEP {
                self.carry = LogCarry::default();
                let n = self.note(LOG_NOTE_DROPPED);
                self.add_chunks(vec![n]);
                self.cursor = Some(LogCursor { run, next: answer.end - DESIGN_APP_LOGS_KEEP });
                return true;
            }
            let mut added = Vec::new();
            if answer.truncated {
                added.push(self.note(LOG_NOTE_DROPPED));
            }
            added.extend(self.clean(&answer.text));
            self.add_chunks(added);
            self.cursor = Some(LogCursor { run, next: answer.next });
            return answer.next < answer.end && answer.next > 0;
        };

        if answer.end.saturating_sub(answer.next) > DESIGN_APP_LOGS_KEEP {
            self.carry = LogCarry::default();
            let n = self.note(LOG_NOTE_SKIPPED);
            self.chunks = vec![n];
            if self.following {
                self.scroll_top = self.scroll_height;
            }
            self.cursor = Some(LogCursor { run, next: answer.end - DESIGN_APP_LOGS_KEEP });
            return true;
        }

        let new_run = run != at.run;
        if new_run || answer.truncated {
            self.carry = LogCarry::default();
        }
        let mut added = Vec::new();
        if new_run {
            added.push(self.note(LOG_NOTE_NEW_RUN));
        } else if answer.truncated {
            added.push(self.note(LOG_NOTE_DROPPED));
        }
        added.extend(self.clean(&answer.text));
        self.add_chunks(added);
        self.cursor = Some(LogCursor { run, next: answer.next });
        let advanced = new_run || answer.next > at.next;
        advanced && answer.next < answer.end
    }

    /// Updates viewport metrics and scroll position (when `following`, pins `scroll_top` to `scroll_height`).
    pub fn set_scroll_metrics(&mut self, client_height: f32, scroll_height: f32) {
        self.client_height = client_height;
        self.scroll_height = scroll_height;
        if self.following {
            self.scroll_top = scroll_height;
        }
    }

    /// Handles a user scroll event on the `<pre role="log">` region.
    pub fn on_scroll(&mut self, scroll_top: f32) {
        self.scroll_top = scroll_top;
        let at_end = self.scroll_height - self.scroll_top - self.client_height <= 4.0;
        self.following = at_end;
    }

    /// Handles pressing `Jump to latest`: scrolls to the bottom and resumes following.
    pub fn jump_to_latest(&mut self) {
        self.scroll_top = self.scroll_height;
        self.following = true;
    }

    /// Full plain-text output currently rendered in the log region.
    pub fn output_text(&self) -> String {
        let mut out = String::new();
        for chunk in &self.chunks {
            out.push_str(chunk.as_str());
        }
        out
    }
}

/// Handlers for [`design_app_logs_drawer_view`].
pub struct LogsDrawerHandlers<S> {
    pub on_close: ActionHandler<S>,
    pub on_jump: ActionHandler<S>,
}

/// Builds the Rune `DesignAppLogsDrawer` view. Returns `None` when unmounted (`!presence.rendered()`).
#[allow(clippy::too_many_arguments, reason = "explicit view inputs for app or board logs")]
pub fn design_app_logs_drawer_view<S: 'static>(
    state: &DesignAppLogsState,
    app: Option<&DesignAppStatus>,
    board: Option<&DesignBoardStatus>,
    handlers: LogsDrawerHandlers<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !state.presence.rendered() {
        return None;
    }
    let target = state.shown.as_ref()?;

    let label = match target.kind {
        LogDrawerKind::Board => format!("Component board · {}", design_app_root_text(&target.app_root)),
        LogDrawerKind::App => {
            let fw = app.map_or("App", |a| a.framework_label.as_str());
            format!("{fw} · {}", design_app_root_text(&target.app_root))
        }
    };
    let status_line = match target.kind {
        LogDrawerKind::Board => board.map(|b| design_board_status_line(b, None)),
        LogDrawerKind::App => app.map(|a| design_app_status_line(a, None)),
    };

    let heading_text = format!("Logs: {label}");
    let mut header_copy = col().min_w(0.0).grow(1.0).child(
        text(heading_text.clone())
            .key("design-app-logs-heading")
            .role("heading")
            .level(2)
            .label(heading_text)
            .font(t.small_strong)
            .color(p.text)
            .truncate(),
    );
    if let Some(status) = status_line {
        header_copy =
            header_copy.child(text(status).key("design-app-logs-status").font(t.small).color(p.text2).truncate());
    }

    let mut header = row().items_center().gap(8.0).px(12.0).pt(8.0).pb(4.0).child(header_copy);
    if !state.following {
        let on_jump = handlers.on_jump.clone();
        header = header.child(
            Button::<S>::new(LOGS_JUMP_KEY, "Jump to latest")
                .variant(Variant::Bar)
                .size(Size::Small)
                .on_press(move |s, tx| on_jump(s, tx))
                .build(p, t),
        );
    }
    let on_close = handlers.on_close;
    header = header.child(
        Button::<S>::new(LOGS_CLOSE_KEY, "Close logs")
            .icon_only()
            .icon(&lucide::X)
            .variant(Variant::Bar)
            .size(Size::Small)
            .on_press(move |s, tx| on_close(s, tx))
            .build(p, t)
            .help("Close logs"),
    );

    let mut output_el = col()
        .key(LOGS_OUTPUT_KEY)
        .role("log")
        .label(format!("Output of {label}"))
        .live_region(LiveRegion::Off)
        .focusable(true)
        .focus_default(p)
        .min_h(0.0)
        .grow(1.0)
        .px(12.0)
        .pb(12.0)
        .scroll(ScrollSpec::default());

    for chunk in &state.chunks {
        match chunk {
            LogChunk::Note { id, text: msg } => {
                output_el = output_el
                    .child(text(msg.clone()).key(format!("log-note-{id}")).font(t.code).color(p.text3).my(4.0).wrap());
            }
            LogChunk::Text { id, text: body, .. } => {
                output_el =
                    output_el.child(text(body.clone()).key(format!("log-text-{id}")).font(t.code).color(p.text).wrap());
            }
        }
    }

    let mut drawer = col()
        .key("design-app-logs-drawer")
        .button_shape()
        .fill(opaque_over(p.glass, p.window_base))
        .child(header)
        .child(output_el);
    for shadow in p.elevation.control {
        drawer = drawer.box_shadow(to_shadow(shadow));
    }
    Some(drawer)
}
