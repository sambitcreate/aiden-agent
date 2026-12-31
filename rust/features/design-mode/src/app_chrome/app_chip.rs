//! Live app status chip, cache-first snapshot store, board fallback, optimistic actions,
//! scaffold flow, Fix with Aiden error chips, and menu view (`renderer/design/design-app-chip.tsx`,
//! `design-board-client.ts`, and `app-error-chips.ts`).

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::app_frame_errors::server_stopped_sentence;
use aiden_design_core::design_app::{
    DesignAppChip, DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppTone,
    design_app_announcement, design_app_chip, design_app_problem_message, design_app_retryable, design_app_root_text,
    mock_refusal_message, toolchain_problem_message,
};
use aiden_design_core::element_chips::{ChipErrorOrigin, DesignChip, DesignErrorChip};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant, opaque_over};
use aiden_ui::components::overlay::MenuState;
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::{LayerKind, LayerStack};
use aiden_ui::motion::Motion;
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::toast::{ToastKind, ToastSpec, ToastStack};
use aiden_ui::{Pal, ShapeExt as _, Type};
use rune::{Align, El, HasPopup, Key, KeyEvent, LiveRegion, Side, Tx, col, el, row, text};

use crate::app_chrome::app_logs::LogDrawerKind;
use crate::app_chrome::app_sheets::{
    ChooseSheetHandlers, ConnectSheetHandlers, DesignAppChooseOutcome, DesignAppChooseSheetState,
    DesignAppConnectSheetState, design_app_choose_sheet_view, design_app_connect_sheet_view,
};
use crate::app_chrome::types::{
    ActionHandler, BoolActionHandler, DesignAppLogs, DesignAppLogsQuery, DesignAppScaffoldResult, DesignAppsUiSnapshot,
    DesignBoardSnapshot, DesignBoardStatus, DesignMockOffer, status_exit_code_i64,
};
use crate::canvas_core::design_board_client::DesignBoardClientCache;
use crate::canvas_core::element_chip_store::{AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ChipRoom, ElementChipStore};
use crate::frame_helpers::app_frame_error_card::read_last_log_lines;

static NEXT_ERROR_CHIP_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_error_chip_id() -> String {
    let n = NEXT_ERROR_CHIP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("error-{n}")
}

/// Key of the live app chip trigger button.
pub const CHIP_TRIGGER_KEY: &str = "design-app-chip-trigger";
/// Key of the live app chip dropdown menu.
pub const CHIP_MENU_KEY: &str = "design-app-chip-menu";
/// Key of the polite status live region.
pub const CHIP_STATUS_KEY: &str = "design-app-chip-status";

const ACTION_FAILED: &str = "Aiden couldn't do that.";
const CANVAS_UNSAVED: &str = "The canvas couldn't be saved, so the design app can't be added yet.";
const CRASHED: &str = "The app's dev server stopped.";

/// Announcement when Fix with Aiden adds an error chip.
pub const ERROR_CHIP_ADDED: &str = "Added the error to your message";
/// Announcement when the error chip is already queued.
pub const ERROR_CHIP_ALREADY: &str = "Already in your message";

fn is_quiet_scaffold(problem: &DesignAppProblem) -> bool {
    matches!(
        problem,
        DesignAppProblem::ConsentDeclined
            | DesignAppProblem::ConsentUnanswered
            | DesignAppProblem::ConsentUnavailable
            | DesignAppProblem::Interrupted
    )
}

fn is_toolchain_problem(problem: &DesignAppProblem) -> bool {
    matches!(problem, DesignAppProblem::NodeMissing | DesignAppProblem::ManagerMissing { .. })
}

/// Fixed message and Retry eligibility for the mock offer / refusal row in the chip menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockMenuLine {
    pub message: String,
    pub retry: bool,
}

/// Computes the mock menu row message when no design app can be added yet (`mockMenuLine`).
pub fn mock_menu_line(snapshot: &DesignAppsUiSnapshot, local: Option<&DesignAppProblem>) -> Option<MockMenuLine> {
    if let Some(local) = local {
        return match local {
            DesignAppProblem::ScaffoldRefused { why, folder } => {
                Some(MockMenuLine { message: mock_refusal_message(*why, folder.as_deref()), retry: false })
            }
            other if is_toolchain_problem(other) => {
                Some(MockMenuLine { message: design_app_problem_message(other, false), retry: true })
            }
            other => Some(MockMenuLine { message: design_app_problem_message(other, false), retry: false }),
        };
    }
    let mock = snapshot.mock.as_ref()?;
    if let Some(problem) = &mock.problem {
        return Some(MockMenuLine { message: toolchain_problem_message(problem), retry: true });
    }
    if let DesignMockOffer::Refused { why, folder } = &mock.offer {
        return Some(MockMenuLine { message: mock_refusal_message(*why, folder.as_deref()), retry: false });
    }
    None
}

// ── Cache-first workspace snapshots ──

/// Window-wide cache for workspace design-app snapshots (`useDesignAppsSnapshot`).
#[derive(Debug, Clone, Default)]
pub struct DesignAppsSnapshotCache {
    snapshots: BTreeMap<String, DesignAppsUiSnapshot>,
    chat_workspaces: BTreeMap<String, String>,
    broadcasts: u64,
    broadcast_at: BTreeMap<String, u64>,
}

impl DesignAppsSnapshotCache {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets every cached snapshot (test isolation).
    pub fn reset(&mut self) {
        self.snapshots.clear();
        self.chat_workspaces.clear();
        self.broadcast_at.clear();
        self.broadcasts = 0;
    }

    /// Last cached snapshot for `chat_id`, if its workspace is already known.
    pub fn cached_for(&self, chat_id: &str) -> Option<&DesignAppsUiSnapshot> {
        let ws = self.chat_workspaces.get(chat_id)?;
        self.snapshots.get(ws)
    }

    /// Captures the broadcast sequence number before sending `designApp:status:get`.
    pub fn begin_read(&self) -> u64 {
        self.broadcasts
    }

    /// Applies an incoming `designApp:status` broadcast. Returns `true` if `chat_id` belongs to
    /// this workspace and should refresh its view.
    pub fn on_broadcast(&mut self, next: DesignAppsUiSnapshot, chat_id: &str) -> bool {
        let ws = next.workspace_id().to_owned();
        self.broadcasts += 1;
        self.broadcast_at.insert(ws.clone(), self.broadcasts);
        self.snapshots.insert(ws.clone(), next);
        self.chat_workspaces.get(chat_id).is_some_and(|known| known == &ws)
    }

    /// Settles a `designApp:status:get` answer started at `asked`, merging by higher per-app
    /// `revision` when a broadcast for that workspace arrived in the meantime (`settledRead`).
    pub fn settle_read(&mut self, chat_id: &str, answer: DesignAppsUiSnapshot, asked: u64) -> DesignAppsUiSnapshot {
        let ws = answer.workspace_id().to_owned();
        let merged = match self.snapshots.get(&ws) {
            Some(known) if self.broadcast_at.get(&ws).copied().unwrap_or(0) > asked => {
                let read_by_root: BTreeMap<&str, &DesignAppStatus> =
                    answer.snapshot.apps.iter().map(|a| (a.app_root.as_str(), a)).collect();
                let mut next = known.clone();
                next.snapshot.apps = known
                    .snapshot
                    .apps
                    .iter()
                    .map(|app| match read_by_root.get(app.app_root.as_str()) {
                        Some(other) if other.revision > app.revision => (*other).clone(),
                        _ => app.clone(),
                    })
                    .collect();
                next
            }
            _ => answer,
        };
        self.chat_workspaces.insert(chat_id.to_owned(), ws.clone());
        self.snapshots.insert(ws, merged.clone());
        merged
    }
}

// ── Labels, status lines & board fallback ──

fn state_words(app: &DesignAppStatus) -> String {
    match app.phase {
        DesignAppPhase::Running => {
            let port = app.port.map_or_else(String::new, |p| format!(" at port {p}"));
            if app.source == DesignAppSource::Attached {
                format!("connected to your server{port}")
            } else {
                format!("running{port}")
            }
        }
        DesignAppPhase::Starting => "starting".to_owned(),
        DesignAppPhase::Installing => "installing".to_owned(),
        DesignAppPhase::Consent => "waiting for approval".to_owned(),
        DesignAppPhase::Crashed => "crashed".to_owned(),
        DesignAppPhase::Stopped => {
            if app.problem.is_some() {
                "not running".to_owned()
            } else {
                "stopped".to_owned()
            }
        }
    }
}

/// Rendered chip model after applying scaffold / mock / component-board fallback rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedChipModel {
    pub chip: DesignAppChip,
    pub board: bool,
    pub aria_label: Option<String>,
}

/// Accessible name for the chip trigger button (`triggerLabel`).
pub fn chip_trigger_label(rendered: &RenderedChipModel, mock_problem: Option<&str>) -> String {
    if rendered.board {
        return rendered.aria_label.clone().unwrap_or_else(|| format!("Live app: {}", rendered.chip.label));
    }
    if rendered.chip.connect_only {
        if let Some(problem) = mock_problem {
            return format!("Live app: can't add a design app. {problem}");
        }
        return if rendered.chip.label == "Connect" {
            "Live app: connect a running server".to_owned()
        } else {
            format!("Live app: {}", rendered.chip.label)
        };
    }
    if rendered.chip.apps.len() == 1 {
        let app = &rendered.chip.apps[0];
        return format!("Live app: {}, {}", app.framework_label, state_words(app));
    }
    format!("Live app: {}", rendered.chip.label)
}

/// One app's status line in the menu and logs drawer header (`designAppStatusLine`).
pub fn design_app_status_line(app: &DesignAppStatus, problem: Option<&DesignAppProblem>) -> String {
    if let Some(shown) = problem.or(app.problem.as_ref()) {
        return design_app_problem_message(shown, app.mock == Some(true));
    }
    let address = app
        .origin
        .as_deref()
        .map(|o| o.strip_prefix("http://").unwrap_or(o).to_owned())
        .or_else(|| app.port.map(|p| format!(":{p}")))
        .unwrap_or_default();
    match app.phase {
        DesignAppPhase::Running => {
            if app.source == DesignAppSource::Attached {
                format!("Connected to your server at {address}")
            } else {
                format!("Running at {address}")
            }
        }
        DesignAppPhase::Starting => {
            if app.source == DesignAppSource::Attached {
                "Connecting…".to_owned()
            } else {
                "Starting…".to_owned()
            }
        }
        DesignAppPhase::Installing => "Installing dependencies…".to_owned(),
        DesignAppPhase::Consent => "Waiting for your approval".to_owned(),
        DesignAppPhase::Crashed => CRASHED.to_owned(),
        DesignAppPhase::Stopped => {
            if app.source == DesignAppSource::Attached {
                "Not connected".to_owned()
            } else {
                "Not running".to_owned()
            }
        }
    }
}

/// One component board's status line in the menu and logs drawer header (`designBoardStatusLine`).
pub fn design_board_status_line(board: &DesignBoardStatus, problem: Option<&DesignAppProblem>) -> String {
    if let Some(shown) = problem.or(board.problem.as_ref()) {
        return design_app_problem_message(shown, false);
    }
    let address = board
        .origin
        .as_deref()
        .map(|o| o.strip_prefix("http://").unwrap_or(o).to_owned())
        .or_else(|| board.port.map(|p| format!(":{p}")))
        .unwrap_or_default();
    match board.phase {
        DesignAppPhase::Running => format!("Running at {address}"),
        DesignAppPhase::Starting => "Starting…".to_owned(),
        DesignAppPhase::Installing => "Installing component board runtime…".to_owned(),
        DesignAppPhase::Consent => "Waiting for your approval".to_owned(),
        DesignAppPhase::Crashed => "The component board stopped.".to_owned(),
        DesignAppPhase::Stopped => "Not running".to_owned(),
    }
}

/// Falls back the closed chip label to the component board when no app is active (`boardFallbackChip`).
pub fn board_fallback_chip(
    model: DesignAppChip,
    apps: &[DesignAppStatus],
    boards: &[DesignBoardStatus],
) -> RenderedChipModel {
    let plain = |chip: DesignAppChip| RenderedChipModel { chip, board: false, aria_label: None };
    if boards.is_empty() {
        return plain(model);
    }
    let app_active = !model.connect_only
        && apps.iter().any(|app| {
            matches!(
                app.phase,
                DesignAppPhase::Running
                    | DesignAppPhase::Starting
                    | DesignAppPhase::Installing
                    | DesignAppPhase::Consent
                    | DesignAppPhase::Crashed
            )
        });
    if app_active {
        return plain(model);
    }
    if boards.iter().any(|b| b.phase == DesignAppPhase::Crashed) {
        return RenderedChipModel {
            chip: DesignAppChip { label: "Board · Crashed".to_owned(), tone: DesignAppTone::Problem, ..model },
            board: true,
            aria_label: Some("Live app: Components, crashed".to_owned()),
        };
    }
    if boards.iter().any(|b| b.phase == DesignAppPhase::Stopped && b.problem.is_some()) {
        return RenderedChipModel {
            chip: DesignAppChip { label: "Board · Not running".to_owned(), tone: DesignAppTone::Problem, ..model },
            board: true,
            aria_label: Some("Live app: Components, not running".to_owned()),
        };
    }
    if let Some(running) = boards.iter().find(|b| b.phase == DesignAppPhase::Running) {
        let (label, aria) = match running.port {
            Some(port) => (format!("Board · :{port}"), format!("Live app: Components, running at port {port}")),
            None => ("Board".to_owned(), "Live app: Components, running".to_owned()),
        };
        return RenderedChipModel {
            chip: DesignAppChip { label, tone: DesignAppTone::Running, ..model },
            board: true,
            aria_label: Some(aria),
        };
    }
    if boards.iter().any(|b| b.phase == DesignAppPhase::Consent) {
        return RenderedChipModel {
            chip: DesignAppChip { label: "Board · Approval".to_owned(), tone: DesignAppTone::Busy, ..model },
            board: true,
            aria_label: Some("Live app: Components, waiting for approval".to_owned()),
        };
    }
    if boards.iter().any(|b| b.phase == DesignAppPhase::Installing) {
        return RenderedChipModel {
            chip: DesignAppChip { label: "Board · Installing…".to_owned(), tone: DesignAppTone::Busy, ..model },
            board: true,
            aria_label: Some("Live app: Components, installing runtime".to_owned()),
        };
    }
    if boards.iter().any(|b| b.phase == DesignAppPhase::Starting) {
        return RenderedChipModel {
            chip: DesignAppChip { label: "Board · Starting…".to_owned(), tone: DesignAppTone::Busy, ..model },
            board: true,
            aria_label: Some("Live app: Components, starting".to_owned()),
        };
    }
    plain(model)
}

// ── Actions & Fix with Aiden ──

/// Optimistic action triggered from an app's menu section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignAppAction {
    Start,
    Stop,
    Restart,
    Retry,
    Connect,
    Disconnect,
}

impl DesignAppAction {
    const fn optimistic_phase(self) -> DesignAppPhase {
        match self {
            Self::Start | Self::Restart | Self::Retry | Self::Connect => DesignAppPhase::Starting,
            Self::Stop | Self::Disconnect => DesignAppPhase::Stopped,
        }
    }
}

/// Action triggered from a component board's menu section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignBoardAction {
    Start,
    Stop,
    Restart,
    Retry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingAppAction {
    status: DesignAppStatus,
    revision: u64,
    phase: DesignAppPhase,
}

/// Loading state of the chip's workspace snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChipSnapshotState {
    #[default]
    Disabled,
    Loading,
    Ready(Box<DesignAppsUiSnapshot>),
}

/// Commands emitted by menu item clicks inside [`design_app_chip_view`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChipMenuCommand {
    AppAction { app_root: String, action: DesignAppAction },
    AppFixWithAiden { app_root: String },
    AppShowLogs { app_root: String },
    AppConnectAgain { app_root: String },
    BoardAction { app_root: String, action: DesignBoardAction },
    BoardFixWithAiden { app_root: String },
    BoardShowLogs { app_root: String },
    Scaffold,
    OpenChoose,
    OpenConnect { filter_root: Option<String> },
}

/// Full interactive state of `DesignAppStatusChip`.
#[derive(Clone)]
pub struct DesignAppChipState {
    pub chat_id: String,
    pub design_live: bool,
    pub page_id: Option<String>,
    pub has_show_logs: bool,
    pub has_show_board_logs: bool,
    pub snapshot: ChipSnapshotState,
    pub board_snapshot: Option<DesignBoardSnapshot>,
    pending: BTreeMap<String, PendingAppAction>,
    pub problems: BTreeMap<String, DesignAppProblem>,
    pub board_problems: BTreeMap<String, DesignAppProblem>,
    pub announcement: String,
    pub announcement_mutations: u64,
    pub mock_problem: Option<DesignAppProblem>,
    pub scaffolding: bool,
    pub menu: MenuState,
    pub choose_sheet: DesignAppChooseSheetState,
    pub connect_sheet: DesignAppConnectSheetState,
    previous: BTreeMap<String, DesignAppStatus>,
    pub logs_for: Option<(LogDrawerKind, String)>,
    pub point_used_actions: Vec<String>,
    pub chip_store: ElementChipStore,
    pub toasts: ToastStack,
    now_ms: f64,
}

impl DesignAppChipState {
    /// Creates a new chip state for `chat_id` with a fresh [`ElementChipStore`].
    pub fn new(chat_id: impl Into<String>, design_live: bool) -> Self {
        Self::with_chip_store(chat_id, design_live, ElementChipStore::new())
    }

    /// Creates a new chip state for `chat_id` sharing the canonical [`ElementChipStore`].
    pub fn with_chip_store(chat_id: impl Into<String>, design_live: bool, chip_store: ElementChipStore) -> Self {
        Self {
            chat_id: chat_id.into(),
            design_live,
            page_id: None,
            has_show_logs: false,
            has_show_board_logs: false,
            snapshot: if design_live { ChipSnapshotState::Loading } else { ChipSnapshotState::Disabled },
            board_snapshot: None,
            pending: BTreeMap::new(),
            problems: BTreeMap::new(),
            board_problems: BTreeMap::new(),
            announcement: String::new(),
            announcement_mutations: 0,
            mock_problem: None,
            scaffolding: false,
            menu: MenuState::new(),
            choose_sheet: DesignAppChooseSheetState::new(),
            connect_sheet: DesignAppConnectSheetState::new(),
            previous: BTreeMap::new(),
            logs_for: None,
            point_used_actions: Vec::new(),
            chip_store,
            toasts: ToastStack::new(),
            now_ms: 0.0,
        }
    }

    /// Initializes the snapshot from `cache` (cache-first: shows cached snapshot immediately with no
    /// skeleton, or `Loading` if nothing is cached yet).
    pub fn hydrate_from_cache(
        &mut self,
        cache: &DesignAppsSnapshotCache,
        board_cache: Option<&DesignBoardClientCache>,
    ) {
        if !self.design_live {
            self.snapshot = ChipSnapshotState::Disabled;
            self.board_snapshot = None;
            return;
        }
        if let Some(cached) = cache.cached_for(&self.chat_id).cloned() {
            self.apply_snapshot(cached);
        } else {
            self.snapshot = ChipSnapshotState::Loading;
        }
        if let Some(bc) = board_cache {
            self.board_snapshot = bc.cached_for(&self.chat_id).cloned();
        }
    }

    /// Marks the initial status read as failed (e.g. Bot chat or no folder): hides the chip.
    pub fn fail_initial_read(&mut self) {
        self.snapshot = ChipSnapshotState::Disabled;
    }

    /// Applies a settled read or broadcast snapshot, updating pending states, inline problems,
    /// mock-refusal state, and crash/disconnect announcements.
    pub fn apply_snapshot(&mut self, next: DesignAppsUiSnapshot) {
        // Reconcile mockProblem with main's newest mock offer.
        let next_mock_problem = match (&self.mock_problem, next.mock.as_ref().map(|m| &m.offer)) {
            (
                Some(DesignAppProblem::ScaffoldRefused { why: cur_why, folder: cur_folder }),
                Some(DesignMockOffer::Refused { why, folder }),
            ) => {
                if cur_why == why && cur_folder == folder {
                    self.mock_problem.clone()
                } else {
                    Some(DesignAppProblem::ScaffoldRefused { why: *why, folder: folder.clone() })
                }
            }
            _ => None,
        };
        self.mock_problem = next_mock_problem;

        // Drop pending entries overtaken by a newer revision or removed from the snapshot.
        self.pending.retain(|root, entry| {
            next.snapshot.apps.iter().find(|a| a.app_root == *root).is_some_and(|a| a.revision <= entry.revision)
        });

        // Announce crashes / disconnects from main's authoritative transitions.
        let mut said = Vec::new();
        for app in &next.snapshot.apps {
            let before = self.previous.get(&app.app_root);
            if let Some(prev) = before
                && app.revision > prev.revision
            {
                if let Some(line) = design_app_announcement(Some(prev), app) {
                    said.push(line);
                }
                self.problems.remove(&app.app_root);
            }
            if before.is_none_or(|prev| app.revision >= prev.revision) {
                self.previous.insert(app.app_root.clone(), app.clone());
            }
        }
        if !said.is_empty() {
            self.set_announcement(said.join(" "));
        }
        self.snapshot = ChipSnapshotState::Ready(Box::new(next));
    }

    /// Applies a component board snapshot update.
    pub fn apply_board_snapshot(&mut self, next: DesignBoardSnapshot) {
        self.board_snapshot = Some(next);
    }

    /// Sets the polite live-region announcement, incrementing `announcement_mutations`.
    pub fn set_announcement(&mut self, next: String) {
        self.announcement = next;
        self.announcement_mutations += 1;
    }

    /// Announces `text`, appending a non-breaking space when identical to the previous text so
    /// repeated presses (`Fix with Aiden`) always mutate the live region.
    pub fn announce_repeating(&mut self, text: &str) {
        let next = if self.announcement == text { format!("{text}\u{00A0}") } else { text.to_owned() };
        self.set_announcement(next);
    }

    /// Begins an optimistic app action (`act` in `design-app-chip.tsx`). Returns `false` if no
    /// matching app is in the current snapshot.
    pub fn begin_action(&mut self, app_root: &str, action: DesignAppAction) -> bool {
        let ChipSnapshotState::Ready(snap) = &self.snapshot else {
            return false;
        };
        let Some(base) = snap.snapshot.apps.iter().find(|a| a.app_root == app_root).cloned() else {
            return false;
        };
        self.problems.remove(app_root);
        let mut optimistic = base.clone();
        optimistic.phase = action.optimistic_phase();
        optimistic.problem = None;
        self.pending.insert(
            app_root.to_owned(),
            PendingAppAction { status: optimistic, revision: base.revision, phase: base.phase },
        );
        true
    }

    /// Settles an in-flight app action. A refusal rolls back and sets the inline menu problem
    /// (with no toast); a rejected call rolls back and pushes one error toast.
    pub fn settle_action(&mut self, app_root: &str, result: Result<DesignAppStatus, String>) {
        let base_phase = self.pending.get(app_root).map(|p| p.phase);
        match result {
            Ok(status) => {
                if let Some(problem) = status.problem.clone()
                    && Some(status.phase) == base_phase
                {
                    self.pending.remove(app_root);
                    self.problems.insert(app_root.to_owned(), problem);
                    return;
                }
                if let Some(entry) = self.pending.get_mut(app_root) {
                    entry.revision = entry.revision.max(status.revision.saturating_sub(1));
                    entry.status = status;
                }
            }
            Err(message) => {
                self.pending.remove(app_root);
                self.push_error_toast(if message.is_empty() { ACTION_FAILED } else { &message });
            }
        }
    }

    /// Clears any inline board problem before invoking a board action.
    pub fn begin_board_action(&mut self, app_root: &str) {
        self.board_problems.remove(app_root);
    }

    /// Settles a component board action.
    pub fn settle_board_action(
        &mut self,
        app_root: &str,
        previous_phase: DesignAppPhase,
        result: Result<DesignBoardStatus, String>,
    ) {
        match result {
            Ok(status) => {
                if let Some(problem) = status.problem
                    && status.phase == previous_phase
                {
                    self.board_problems.insert(app_root.to_owned(), problem);
                }
            }
            Err(message) => {
                self.push_error_toast(if message.is_empty() { ACTION_FAILED } else { &message });
            }
        }
    }

    /// Starts `Add design app…` / `Retry`. Clears `mock_problem` and `announcement` and sets
    /// `scaffolding = true`. Returns `false` if `page_id` is absent or already scaffolding.
    pub fn begin_scaffold(&mut self) -> bool {
        if self.page_id.is_none() || self.scaffolding {
            return false;
        }
        self.mock_problem = None;
        self.set_announcement(String::new());
        self.scaffolding = true;
        true
    }

    /// Handles a failed canvas flush before calling `designApp:scaffold`.
    pub fn fail_scaffold_flush(&mut self) {
        self.scaffolding = false;
        self.push_error_toast(CANVAS_UNSAVED);
    }

    /// Settles a `designApp:scaffold` call.
    pub fn finish_scaffold(&mut self, result: Result<DesignAppScaffoldResult, String>) {
        self.scaffolding = false;
        match result {
            Ok(DesignAppScaffoldResult::Scaffolded { .. } | DesignAppScaffoldResult::Existing { .. }) => {}
            Ok(DesignAppScaffoldResult::Problem { problem }) => {
                if is_quiet_scaffold(&problem) {
                    return;
                }
                if matches!(problem, DesignAppProblem::ScaffoldRefused { .. }) || is_toolchain_problem(&problem) {
                    let msg = match &self.snapshot {
                        ChipSnapshotState::Ready(snap) => {
                            mock_menu_line(snap, Some(&problem)).map(|l| l.message).unwrap_or_default()
                        }
                        _ => String::new(),
                    };
                    self.mock_problem = Some(problem);
                    let spoken = format!("Can't add a design app. {msg}");
                    self.set_announcement(spoken.trim().to_owned());
                } else {
                    let msg = design_app_problem_message(&problem, false);
                    self.push_error_toast(&msg);
                }
            }
            Err(message) => {
                self.push_error_toast(if message.is_empty() { ACTION_FAILED } else { &message });
            }
        }
    }

    /// Handles `Choose apps…` outcomes: inline problem when the app is listed in `snapshot.apps`,
    /// else an error toast.
    pub fn handle_choose_outcome(&mut self, outcome: DesignAppChooseOutcome) {
        match outcome {
            DesignAppChooseOutcome::Problem { app_root, problem } => {
                let listed = matches!(&self.snapshot, ChipSnapshotState::Ready(snap) if snap.snapshot.apps.iter().any(|a| a.app_root == app_root));
                if listed {
                    self.problems.insert(app_root, problem);
                } else {
                    let msg = design_app_problem_message(&problem, false);
                    self.push_error_toast(&msg);
                }
            }
            DesignAppChooseOutcome::Message { message, .. } => {
                self.push_error_toast(&message);
            }
        }
    }

    /// Runs `Fix with Aiden` for a crashed app (`addErrorChip` in `app-error-chips.ts`),
    /// queueing a canonical [`DesignErrorChip`] into the shared [`ElementChipStore`].
    pub fn fix_with_aiden<F>(&mut self, app_root: &str, mut fetch_logs: F)
    where
        F: FnMut(DesignAppLogsQuery) -> Option<DesignAppLogs>,
    {
        let ChipSnapshotState::Ready(snap) = &self.snapshot else {
            return;
        };
        let workspace_id = snap.workspace_id().to_owned();
        let Some(app) = self.effective_apps().into_iter().find(|a| a.app_root == app_root) else {
            return;
        };
        let ticket = self.chip_store.ticket(&self.chat_id);
        let id = next_error_chip_id();
        let message = server_stopped_sentence(status_exit_code_i64(&app), app.signal.as_deref());
        let mut chip = DesignErrorChip {
            id,
            origin: ChipErrorOrigin::Server,
            app_root: app.app_root.clone(),
            frame_id: None,
            frame_title: None,
            route: None,
            component_file: None,
            export_name: None,
            viewport: None,
            look: None,
            message,
            source: None,
            more: None,
            logs: None,
        };
        match self.chip_store.room(&self.chat_id, &workspace_id, &DesignChip::Error(chip.clone())) {
            ChipRoom::Room | ChipRoom::Replace => {}
            ChipRoom::Already => {
                self.announce_repeating(ERROR_CHIP_ALREADY);
                return;
            }
            ChipRoom::Full => {
                self.announce_repeating(CHIP_STORE_FULL_MESSAGE);
                self.push_info_toast(CHIP_STORE_FULL_MESSAGE);
                return;
            }
        }
        let logs =
            if app.source == DesignAppSource::Attached { Vec::new() } else { read_last_log_lines(&mut fetch_logs) };
        if self.chip_store.ticket(&self.chat_id).generation != ticket.generation {
            return;
        }
        if !logs.is_empty() {
            chip.logs = Some(logs);
        }
        match self.chip_store.add(&self.chat_id, &workspace_id, DesignChip::Error(chip), None, Some(ticket)) {
            AddChipOutcome::Stale => {}
            AddChipOutcome::Already | AddChipOutcome::Replaced => self.announce_repeating(ERROR_CHIP_ALREADY),
            AddChipOutcome::Full => {
                self.announce_repeating(CHIP_STORE_FULL_MESSAGE);
                self.push_info_toast(CHIP_STORE_FULL_MESSAGE);
            }
            AddChipOutcome::Added => {
                self.point_used_actions.push("ask".to_owned());
                self.announce_repeating(ERROR_CHIP_ADDED);
            }
        }
    }

    /// Runs `Fix with Aiden` for a crashed component board, queueing a canonical
    /// [`DesignErrorChip`] into the shared [`ElementChipStore`].
    pub fn fix_board_with_aiden(&mut self, app_root: &str) {
        let ChipSnapshotState::Ready(snap) = &self.snapshot else {
            return;
        };
        let workspace_id = snap.workspace_id().to_owned();
        let Some(board) =
            self.board_snapshot.as_ref().and_then(|s| s.boards.iter().find(|b| b.app_root == app_root)).cloned()
        else {
            return;
        };
        let ticket = self.chip_store.ticket(&self.chat_id);
        let id = next_error_chip_id();
        let message = match board.exit_code.flatten() {
            Some(code) => format!("The component board stopped (exit code {code})."),
            None => "The component board stopped.".to_owned(),
        };
        let chip = DesignErrorChip {
            id,
            origin: ChipErrorOrigin::Server,
            app_root: board.app_root,
            frame_id: None,
            frame_title: None,
            route: None,
            component_file: None,
            export_name: None,
            viewport: None,
            look: None,
            message,
            source: None,
            more: None,
            logs: None,
        };
        match self.chip_store.add(&self.chat_id, &workspace_id, DesignChip::Error(chip), None, Some(ticket)) {
            AddChipOutcome::Stale => {}
            AddChipOutcome::Already | AddChipOutcome::Replaced => self.announce_repeating(ERROR_CHIP_ALREADY),
            AddChipOutcome::Full => {
                self.announce_repeating(CHIP_STORE_FULL_MESSAGE);
                self.push_info_toast(CHIP_STORE_FULL_MESSAGE);
            }
            AddChipOutcome::Added => {
                self.point_used_actions.push("ask".to_owned());
                self.announce_repeating(ERROR_CHIP_ADDED);
            }
        }
    }

    /// Effective apps with optimistic pending actions overlaid.
    pub fn effective_apps(&self) -> Vec<DesignAppStatus> {
        let ChipSnapshotState::Ready(snap) = &self.snapshot else {
            return Vec::new();
        };
        snap.snapshot
            .apps
            .iter()
            .map(|app| self.pending.get(&app.app_root).map_or_else(|| app.clone(), |p| p.status.clone()))
            .collect()
    }

    /// Computes the current rendered chip model, mock line, and whether `Add design app…` is offered.
    pub fn computed(&self) -> Option<(RenderedChipModel, Option<MockMenuLine>, Option<String>, bool)> {
        if !self.design_live {
            return None;
        }
        let ChipSnapshotState::Ready(snap) = &self.snapshot else {
            return None;
        };
        let apps = self.effective_apps();
        let mut core_snap = snap.snapshot.clone();
        core_snap.apps = apps.clone();
        let model = design_app_chip(&core_snap)?;
        let mock_line = if model.connect_only && !self.scaffolding {
            mock_menu_line(snap, self.mock_problem.as_ref())
        } else {
            None
        };
        let mock_trouble =
            mock_line.as_ref().filter(|l| l.retry || self.mock_problem.is_some()).map(|l| l.message.clone());
        let base_chip = if self.scaffolding && model.connect_only {
            DesignAppChip { label: "Adding design app…".to_owned(), tone: DesignAppTone::Busy, ..model }
        } else if mock_trouble.is_some() {
            DesignAppChip { tone: DesignAppTone::Problem, ..model }
        } else {
            model
        };
        let boards = self.board_snapshot.as_ref().map_or(&[][..], |b| b.boards.as_slice());
        let rendered = if self.scaffolding || mock_trouble.is_some() {
            RenderedChipModel { chip: base_chip, board: false, aria_label: None }
        } else {
            board_fallback_chip(base_chip, &apps, boards)
        };
        let can_add = rendered.chip.connect_only
            && !self.scaffolding
            && mock_line.is_none()
            && self.page_id.is_some()
            && matches!(
                snap.mock.as_ref().map(|m| &m.offer),
                Some(DesignMockOffer::ReactNonweb { .. } | DesignMockOffer::Starter { .. })
            );
        Some((rendered, mock_line, mock_trouble, can_add))
    }

    /// Opens the chip menu via keyboard or click.
    pub fn open_menu(&mut self, layers: &mut LayerStack, highlight_first: bool) {
        self.menu.set_open(layers, true, highlight_first);
    }

    /// Closes the chip menu, returning any deferred `Show logs` target; if no logs opened and
    /// `external_focus_taken` is false, returns focus to the chip trigger.
    pub fn close_menu(
        &mut self,
        layers: &mut LayerStack,
        external_focus_taken: bool,
        tx: &mut Tx,
    ) -> Option<(LogDrawerKind, String)> {
        self.menu.set_open(layers, false, false);
        if let Some(target) = self.logs_for.take() {
            return Some(target);
        }
        if !external_focus_taken {
            return_closing_focus(Some(CHIP_TRIGGER_KEY), &ClosingFocus::default(), true, tx);
        }
        None
    }

    /// Returns visible toast titles currently on the chip's toaster.
    pub fn toast_titles(&self) -> Vec<String> {
        self.toasts.placements().into_iter().filter_map(|p| self.toasts.spec(p.id).map(|s| s.title.clone())).collect()
    }

    fn push_error_toast(&mut self, title: &str) {
        self.now_ms += 1.0;
        self.toasts.push(
            ToastSpec { kind: ToastKind::Error, title: title.to_owned(), ..ToastSpec::default() },
            48.0,
            self.now_ms,
        );
    }

    fn push_info_toast(&mut self, title: &str) {
        self.now_ms += 1.0;
        self.toasts.push(
            ToastSpec { kind: ToastKind::Info, title: title.to_owned(), ..ToastSpec::default() },
            48.0,
            self.now_ms,
        );
    }
}

/// Callback invoked when a chip dropdown menu item is activated.
pub type ChipCommandHandler<S> = Rc<dyn Fn(&mut S, ChipMenuCommand, &mut Tx)>;

/// Handlers for [`design_app_chip_view`].
pub struct ChipViewHandlers<S> {
    pub on_toggle_menu: BoolActionHandler<S>,
    pub on_dismiss_menu: ActionHandler<S>,
    pub on_command: ChipCommandHandler<S>,
    pub choose_handlers: ChooseSheetHandlers<S>,
    pub connect_handlers: ConnectSheetHandlers<S>,
}

fn tone_dot_color(tone: DesignAppTone, p: &Pal) -> rune::Color {
    match tone {
        DesignAppTone::Running => p.status(Tone::Green).ink,
        DesignAppTone::Busy | DesignAppTone::Neutral => p.text3,
        DesignAppTone::Problem => p.status(Tone::Red).ink,
    }
}

fn app_menu_items(
    app: &DesignAppStatus,
    design_live: bool,
    has_show_logs: bool,
) -> Vec<(&'static str, ChipMenuCommand)> {
    let mut list = Vec::new();
    if design_live && app.phase == DesignAppPhase::Crashed {
        list.push(("Fix with Aiden", ChipMenuCommand::AppFixWithAiden { app_root: app.app_root.clone() }));
    }
    if app.source == DesignAppSource::Attached {
        if matches!(app.phase, DesignAppPhase::Running | DesignAppPhase::Starting | DesignAppPhase::Consent) {
            list.push((
                "Disconnect",
                ChipMenuCommand::AppAction { app_root: app.app_root.clone(), action: DesignAppAction::Disconnect },
            ));
        } else if app.url.is_some() && !matches!(app.problem, Some(DesignAppProblem::AttachUrlInvalid)) {
            list.push((
                "Connect",
                ChipMenuCommand::AppAction { app_root: app.app_root.clone(), action: DesignAppAction::Connect },
            ));
        } else if app.url.is_none() {
            list.push(("Connect again", ChipMenuCommand::AppConnectAgain { app_root: app.app_root.clone() }));
        }
        return list;
    }
    if app.phase == DesignAppPhase::Stopped {
        list.push((
            "Start",
            ChipMenuCommand::AppAction { app_root: app.app_root.clone(), action: DesignAppAction::Start },
        ));
    }
    if matches!(
        app.phase,
        DesignAppPhase::Running | DesignAppPhase::Starting | DesignAppPhase::Installing | DesignAppPhase::Consent
    ) {
        list.push((
            "Stop",
            ChipMenuCommand::AppAction { app_root: app.app_root.clone(), action: DesignAppAction::Stop },
        ));
    }
    if matches!(app.phase, DesignAppPhase::Running | DesignAppPhase::Crashed) {
        list.push((
            "Restart",
            ChipMenuCommand::AppAction { app_root: app.app_root.clone(), action: DesignAppAction::Restart },
        ));
    }
    if design_app_retryable(app) {
        list.push((
            "Retry",
            ChipMenuCommand::AppAction { app_root: app.app_root.clone(), action: DesignAppAction::Retry },
        ));
    }
    if has_show_logs && app.revision > 0 && app.phase != DesignAppPhase::Consent {
        list.push(("Show logs", ChipMenuCommand::AppShowLogs { app_root: app.app_root.clone() }));
    }
    list
}

fn board_menu_items(
    board: &DesignBoardStatus,
    design_live: bool,
    has_show_board_logs: bool,
) -> Vec<(&'static str, ChipMenuCommand)> {
    let mut list = Vec::new();
    if design_live && board.phase == DesignAppPhase::Crashed {
        list.push(("Fix with Aiden", ChipMenuCommand::BoardFixWithAiden { app_root: board.app_root.clone() }));
    }
    if board.phase == DesignAppPhase::Stopped {
        list.push((
            "Start",
            ChipMenuCommand::BoardAction { app_root: board.app_root.clone(), action: DesignBoardAction::Start },
        ));
    }
    if matches!(
        board.phase,
        DesignAppPhase::Running | DesignAppPhase::Starting | DesignAppPhase::Installing | DesignAppPhase::Consent
    ) {
        list.push((
            "Stop",
            ChipMenuCommand::BoardAction { app_root: board.app_root.clone(), action: DesignBoardAction::Stop },
        ));
    }
    if board.phase == DesignAppPhase::Running {
        list.push((
            "Restart",
            ChipMenuCommand::BoardAction { app_root: board.app_root.clone(), action: DesignBoardAction::Restart },
        ));
    }
    if board.phase == DesignAppPhase::Crashed || (board.phase == DesignAppPhase::Stopped && board.problem.is_some()) {
        list.push((
            "Retry",
            ChipMenuCommand::BoardAction { app_root: board.app_root.clone(), action: DesignBoardAction::Retry },
        ));
    }
    if has_show_board_logs && board.revision > 0 && board.phase != DesignAppPhase::Consent {
        list.push(("Show logs", ChipMenuCommand::BoardShowLogs { app_root: board.app_root.clone() }));
    }
    list
}

fn menu_item_el<S: 'static>(
    key: String,
    label: &str,
    cmd: ChipMenuCommand,
    on_command: ChipCommandHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    row()
        .key(key)
        .role("menuitem")
        .label(label.to_owned())
        .focusable(true)
        .items_center()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .radius(RADII.menu)
        .fill(aiden_ui::pal::CLEAR)
        .hover_fill(p.fill_accent.rest)
        .on_press(move |s: &mut S, tx: &mut Tx| on_command(s, cmd.clone(), tx))
        .child(text(label.to_owned()).font(t.regular).color(p.text))
}

fn menu_separator(p: &Pal) -> El {
    el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator)
}

/// Builds the Rune `DesignAppStatusChip` view (including its dropdown menu, polite status region,
/// and Choose / Connect sheets). Returns `None` when hidden (`!designLive`, read failed, or
/// `target == Unavailable`).
#[allow(clippy::too_many_arguments, reason = "explicit chip view props")]
pub fn design_app_chip_view<S: 'static>(
    state: &DesignAppChipState,
    handlers: ChipViewHandlers<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !state.design_live || matches!(state.snapshot, ChipSnapshotState::Disabled) {
        return None;
    }

    if matches!(state.snapshot, ChipSnapshotState::Loading) {
        let mut skeleton = row()
            .key("design-app-chip-group")
            .role("group")
            .label("Live app")
            .items_center()
            .button_shape()
            .fill(opaque_over(p.glass, p.window_base))
            .padding(4.0)
            .child(
                row()
                    .key("design-app-chip-skeleton")
                    .role("status")
                    .label("Reading the live app")
                    .h(28.0)
                    .w(96.0)
                    .px(12.0)
                    .items_center()
                    .child(el().h(10.0).w_full().radius(RADII.pill).fill(p.control)),
            );
        for s in p.elevation.control {
            skeleton = skeleton.box_shadow(to_shadow(s));
        }
        return Some(skeleton);
    }

    let (rendered, mock_line, mock_trouble, can_add) = state.computed()?;
    let trigger_aria = chip_trigger_label(&rendered, mock_trouble.as_deref());
    let dot_color = tone_dot_color(rendered.chip.tone, p);

    let on_toggle_click = handlers.on_toggle_menu.clone();
    let on_toggle_key = handlers.on_toggle_menu;
    let trigger_open = state.menu.open;
    let trigger = Button::<S>::new(CHIP_TRIGGER_KEY, rendered.chip.label.clone())
        .aria_label(trigger_aria)
        .variant(Variant::Bar)
        .size(Size::Small)
        .expanded(trigger_open)
        .on_press(move |s, tx| on_toggle_click(s, false, tx))
        .content(
            row()
                .items_center()
                .gap(6.0)
                .child(el().size(6.0, 6.0).radius(RADII.pill).fill(dot_color).a11y_hidden())
                .child(
                    text(rendered.chip.label.clone())
                        .key("design-app-chip-label")
                        .font(t.button)
                        .color(p.text2)
                        .max_w(144.0)
                        .truncate(),
                ),
        )
        .build(p, t)
        .has_popup(HasPopup::Menu)
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Enter {
                on_toggle_key(s, true, tx);
                return true;
            }
            false
        });

    let status_region = text(state.announcement.clone())
        .key(CHIP_STATUS_KEY)
        .role("status")
        .live_region(LiveRegion::Polite)
        .size(0.0, 0.0)
        .opacity(0.0);

    let mut group = row()
        .hit()
        .key("design-app-chip-group")
        .role("group")
        .label("Live app")
        .items_center()
        .button_shape()
        .fill(opaque_over(p.glass, p.window_base))
        .padding(4.0)
        .child(trigger)
        .child(status_region);
    for s in p.elevation.control {
        group = group.box_shadow(to_shadow(s));
    }

    let mut root = col().key("design-app-chip-root").child(group);

    if state.menu.open {
        let dismiss = handlers.on_dismiss_menu.clone();
        let dismiss_key = handlers.on_dismiss_menu;
        let mut menu_el = col()
            .key(CHIP_MENU_KEY)
            .role("menu")
            .w(288.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(4.0)
            .anchored(CHIP_TRIGGER_KEY.to_owned(), Side::Bottom, Align::End, 6.0)
            .raise()
            .modal_tx(true, move |s: &mut S, tx: &mut Tx| dismiss(s, tx))
            .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key == Key::Escape {
                    dismiss_key(s, tx);
                    return true;
                }
                false
            });
        for s in p.elevation.popover {
            menu_el = menu_el.box_shadow(to_shadow(s));
        }

        if !rendered.chip.connect_only {
            for (index, app) in rendered.chip.apps.iter().enumerate() {
                if index > 0 {
                    menu_el = menu_el.child(menu_separator(p));
                }
                let heading = format!("{} · {}", app.framework_label, design_app_root_text(&app.app_root));
                let status_line = design_app_status_line(app, state.problems.get(&app.app_root));
                menu_el = menu_el.child(
                    col()
                        .key(format!("chip-app-header-{}", app.app_root))
                        .px(8.0)
                        .py(6.0)
                        .gap(2.0)
                        .child(text(heading).font(t.small_strong).color(p.text))
                        .child(text(status_line).font(t.small).color(p.text2).wrap()),
                );
                for (item_idx, (label, cmd)) in
                    app_menu_items(app, state.design_live, state.has_show_logs).into_iter().enumerate()
                {
                    menu_el = menu_el.child(menu_item_el(
                        format!("chip-app-item-{}-{item_idx}", app.app_root),
                        label,
                        cmd,
                        handlers.on_command.clone(),
                        p,
                        t,
                    ));
                }
            }
        }

        let boards = state.board_snapshot.as_ref().map_or(&[][..], |b| b.boards.as_slice());
        if !boards.is_empty() {
            let mut section = col().key("chip-boards-section").role("group").label("Component cards");
            if !rendered.chip.connect_only {
                section = section.child(menu_separator(p));
            }
            section = section.child(text("Component cards").font(t.small_strong).color(p.text2).px(8.0).py(4.0));
            for (index, board) in boards.iter().enumerate() {
                if index > 0 {
                    section = section.child(menu_separator(p));
                }
                let fw = board.framework_label.as_deref().unwrap_or("Vite");
                let heading = format!("{fw} · {}", design_app_root_text(&board.app_root));
                let status_line = design_board_status_line(board, state.board_problems.get(&board.app_root));
                section = section.child(
                    col()
                        .key(format!("chip-board-header-{}", board.app_root))
                        .px(8.0)
                        .py(4.0)
                        .gap(2.0)
                        .child(text(heading).font(t.small_strong).color(p.text))
                        .child(text(status_line).font(t.small).color(p.text2).wrap()),
                );
                for (item_idx, (label, cmd)) in
                    board_menu_items(board, state.design_live, state.has_show_board_logs).into_iter().enumerate()
                {
                    section = section.child(menu_item_el(
                        format!("chip-board-item-{}-{item_idx}", board.app_root),
                        label,
                        cmd,
                        handlers.on_command.clone(),
                        p,
                        t,
                    ));
                }
            }
            menu_el = menu_el.child(section);
        }

        if let Some(line) = &mock_line {
            menu_el = menu_el.child(
                col()
                    .key("chip-mock-line")
                    .px(8.0)
                    .py(6.0)
                    .child(text(line.message.clone()).font(t.small).color(p.text2).wrap()),
            );
            if line.retry && state.page_id.is_some() {
                menu_el = menu_el.child(menu_item_el(
                    "chip-mock-retry".to_owned(),
                    "Retry",
                    ChipMenuCommand::Scaffold,
                    handlers.on_command.clone(),
                    p,
                    t,
                ));
            }
        }
        if can_add {
            menu_el = menu_el.child(menu_item_el(
                "chip-mock-add".to_owned(),
                "Add design app…",
                ChipMenuCommand::Scaffold,
                handlers.on_command.clone(),
                p,
                t,
            ));
        }

        if !(rendered.chip.connect_only && mock_line.is_none() && !can_add && boards.is_empty()) {
            menu_el = menu_el.child(menu_separator(p));
        }
        if rendered.chip.choose {
            menu_el = menu_el.child(menu_item_el(
                "chip-choose-apps".to_owned(),
                "Choose apps…",
                ChipMenuCommand::OpenChoose,
                handlers.on_command.clone(),
                p,
                t,
            ));
        }
        menu_el = menu_el.child(menu_item_el(
            "chip-connect-server".to_owned(),
            "Connect running server…",
            ChipMenuCommand::OpenConnect { filter_root: None },
            handlers.on_command,
            p,
            t,
        ));

        root = root.child(menu_el);
    }

    Some(root)
}

/// The Choose apps and Connect running server sheets the chip opens. They stand over the window, not
/// in the bar the chip sits in.
pub fn design_app_sheets_view<S: 'static>(
    state: &DesignAppChipState,
    viewport: (f32, f32),
    handlers: ChipViewHandlers<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    if !state.design_live || matches!(state.snapshot, ChipSnapshotState::Disabled) {
        return Vec::new();
    }
    let mut sheets = Vec::new();
    if let ChipSnapshotState::Ready(snap) = &state.snapshot
        && let Some(choose_el) = design_app_choose_sheet_view(
            &state.choose_sheet,
            &snap.snapshot,
            viewport,
            handlers.choose_handlers,
            m,
            p,
            t,
        )
    {
        sheets.push(choose_el);
    }

    sheets.extend(design_app_connect_sheet_view(&state.connect_sheet, viewport, handlers.connect_handlers, m, p, t));
    sheets
}

/// Ensures [`LayerKind::Menu`] is referenced for chip menu integration callers.
pub const CHIP_MENU_LAYER_KIND: LayerKind = LayerKind::Menu;
