//! Adopt a direction (`renderer/design/app-adopt.ts`): dialog state machine, ticketed plan &
//! confirm flows, dimming, quiet save windows, late replies by kind, and history-bound Undo toasts.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::app_directions::{direction_of, set_directions};
use aiden_design_core::app_frame::{app_route_from_str, is_app_root};
use aiden_design_core::element_chips::{
    AdoptChipDirection, AdoptChipOriginal, DesignAdoptChip, DesignChip, design_chip_label, design_chip_labels,
};
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind};
use aiden_keymap::KeyboardPlatform;
use aiden_ui::toast::{ToastId, ToastKind};

use crate::app_actions::app_page_actions::{
    PageActionError, PageActionKind, RefusalAt, TRASH_UNDO_WAIT_MS, UNSAVED, adopt_unrestored_message,
    finish_quiet_page_action_writes, page_action_message, quiet_page_action_writes,
};
use crate::app_actions::support::{
    AddChipOutcome, AdoptChipOutcome, AppToastAction, AppToastStackExt, CHIP_STORE_FULL_MESSAGE, CanvasHistory,
    DirectionChipRefusal, ElementChipStore, FrameFeedbackStore, HistoryEntryId, NamedToastStack, PageActionWriteId,
    add_adopt_chip, adopt_locked_toast_id, app_saved_toast_id,
};

static NEXT_ADOPT_CHIP_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_adopt_chip_id() -> String {
    let n = NEXT_ADOPT_CHIP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("adopt-refusal-{n}")
}

fn app_place(frame: &DesignFrame) -> Option<(String, String)> {
    if frame.kind != DesignFrameKind::App {
        return None;
    }
    let app_root = frame.app_root.as_deref().unwrap_or(".");
    if !is_app_root(app_root) {
        return None;
    }
    let route = frame.route.as_deref().and_then(app_route_from_str)?;
    Some((app_root.to_owned(), route))
}

fn label_in_row(store: &ElementChipStore, chat_id: &str, chip: &DesignChip) -> String {
    let chips = store.peek(chat_id).map(|p| p.chips).unwrap_or_default();
    if let Some(index) = chips.iter().position(|entry| entry.id() == chip.id()) {
        let labels = design_chip_labels(&chips);
        if let Some(label) = labels.get(index) {
            return label.clone();
        }
    }
    design_chip_label(chip)
}

/// Said when Adopt is opened on a set whose Adopt is still running with its dialog closed (m1).
pub const ADOPT_STILL_FINISHING: &str = "Adopt is still finishing for this page.";

/// Where an Adopt dialog was opened from (`AdoptOpener`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdoptOpener {
    Menu,
    Header,
}

/// One file/route entry in an Adopt plan (`original` or `direction`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptPlanFrame {
    pub frame_id: String,
    pub route: String,
    pub file: String,
}

/// One trashed direction entry in an Adopt plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptPlanTrashed {
    pub route: String,
    pub file: String,
}

/// Main's plan for adopting a direction (`DesignAdoptPlan`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignAdoptPlan {
    pub n: u8,
    pub original: AdoptPlanFrame,
    pub direction: AdoptPlanFrame,
    pub trashed: Vec<AdoptPlanTrashed>,
    pub frames: usize,
    pub views: usize,
}

/// Expected file list sent back to main on confirm (`expect`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptExpect {
    pub original: String,
    pub trashed: Vec<String>,
}

/// Refusal codes Adopt can return (`DesignAdoptRefusal` + `"moved"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DesignAdoptRefusal {
    Unavailable,
    NotFound,
    NotDirection,
    Locked,
    Convention,
    Changed,
    Io,
    Moved,
    ConfigRouter,
    Dynamic,
    Layout,
    NoFile,
    SeveralFiles,
    SpecialFiles,
    RelativeImports,
    RouteLiteral,
    TooMany,
    TooLarge,
    NotRegular,
    Truncated,
    ReadOnly,
}

impl DesignAdoptRefusal {
    /// Wire kebab-case code (stored on `DesignAdoptChip.reason`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::NotFound => "not-found",
            Self::NotDirection => "not-direction",
            Self::Locked => "locked",
            Self::Convention => "convention",
            Self::Changed => "changed",
            Self::Io => "io",
            Self::Moved => "moved",
            Self::ConfigRouter => "config-router",
            Self::Dynamic => "dynamic",
            Self::Layout => "layout",
            Self::NoFile => "no-file",
            Self::SeveralFiles => "several-files",
            Self::SpecialFiles => "special-files",
            Self::RelativeImports => "relative-imports",
            Self::RouteLiteral => "route-literal",
            Self::TooMany => "too-many",
            Self::TooLarge => "too-large",
            Self::NotRegular => "not-regular",
            Self::Truncated => "truncated",
            Self::ReadOnly => "read-only",
        }
    }

    /// All 21 refusal codes, in canonical test order.
    pub const ALL: [Self; 21] = [
        Self::Unavailable,
        Self::NotFound,
        Self::NotDirection,
        Self::Locked,
        Self::Convention,
        Self::Changed,
        Self::Io,
        Self::Moved,
        Self::ConfigRouter,
        Self::Dynamic,
        Self::Layout,
        Self::NoFile,
        Self::SeveralFiles,
        Self::SpecialFiles,
        Self::RelativeImports,
        Self::RouteLiteral,
        Self::TooMany,
        Self::TooLarge,
        Self::NotRegular,
        Self::Truncated,
        Self::ReadOnly,
    ];
}

/// Where main found the refusal (`DesignAdoptRefusalAt`).
pub type DesignAdoptRefusalAt = RefusalAt;

/// Reply from `designCanvas:appAdoptPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesignAdoptPlanReply {
    Plan(DesignAdoptPlan),
    Refused { error: DesignAdoptRefusal, at: Option<DesignAdoptRefusalAt> },
}

/// Successful payload of `designCanvas:appAdopt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignAdoptSuccess {
    pub original: String,
    pub trashed: Vec<String>,
    pub original_frame_id: String,
    pub removed: Vec<String>,
    pub revision: u64,
    pub n: u8,
}

/// Reply from `designCanvas:appAdopt` (`DesignAdoptResult`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesignAdoptResult {
    Adopted(DesignAdoptSuccess),
    Error {
        error: DesignAdoptRefusal,
        plan: Option<DesignAdoptPlan>,
        at: Option<DesignAdoptRefusalAt>,
        unrestored: Vec<String>,
    },
}

/// One Adopt gesture's ticket (`AdoptTicket`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptTicket {
    pub scope_seq: u64,
    pub open_seq: u64,
    pub chat_id: String,
    pub workspace_id: String,
    pub set_id: String,
    pub frame_id: String,
    pub app_root: String,
    pub route: String,
}

/// Status-specific payload of [`AdoptState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdoptStatus {
    Checking,
    Ready { plan: DesignAdoptPlan, changed: bool },
    Adopting { plan: DesignAdoptPlan },
    Refused { error: DesignAdoptRefusal, at: Option<DesignAdoptRefusalAt> },
}

/// State of the Adopt confirmation dialog (`NonNullable<AdoptState>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptState {
    pub frame_id: String,
    pub opener: AdoptOpener,
    /// Bumped to ask an already-open dialog to take focus (n6 / S336).
    pub focus: Option<u64>,
    pub status: AdoptStatus,
}

/// Why Adopt can't run or stopped, in one plain line (`adoptMessage`).
pub fn adopt_message(error: DesignAdoptRefusal, at: &DesignAdoptRefusalAt) -> String {
    match error {
        DesignAdoptRefusal::NotDirection => "This frame isn't a direction of a page on this canvas.".to_owned(),
        DesignAdoptRefusal::Convention => {
            "This direction and its page are made by different kinds of route files.".to_owned()
        }
        DesignAdoptRefusal::Changed => "The page's files changed since you opened this. Check again.".to_owned(),
        DesignAdoptRefusal::Moved => "This chat moved to another workspace, so nothing was changed.".to_owned(),
        other => {
            let page_err = match other {
                DesignAdoptRefusal::Unavailable => PageActionError::Unavailable,
                DesignAdoptRefusal::NotFound => PageActionError::NotFound,
                DesignAdoptRefusal::Locked => PageActionError::Locked,
                DesignAdoptRefusal::Io => PageActionError::Io,
                DesignAdoptRefusal::ConfigRouter => PageActionError::ConfigRouter,
                DesignAdoptRefusal::Dynamic => PageActionError::Dynamic,
                DesignAdoptRefusal::Layout => PageActionError::Layout,
                DesignAdoptRefusal::NoFile => PageActionError::NoFile,
                DesignAdoptRefusal::SeveralFiles => PageActionError::SeveralFiles,
                DesignAdoptRefusal::SpecialFiles => PageActionError::SpecialFiles,
                DesignAdoptRefusal::RelativeImports => PageActionError::RelativeImports,
                DesignAdoptRefusal::RouteLiteral => PageActionError::RouteLiteral,
                DesignAdoptRefusal::TooMany => PageActionError::TooMany,
                DesignAdoptRefusal::TooLarge => PageActionError::TooLarge,
                DesignAdoptRefusal::NotRegular => PageActionError::NotRegular,
                DesignAdoptRefusal::Truncated => PageActionError::Truncated,
                DesignAdoptRefusal::ReadOnly => PageActionError::ReadOnly,
                DesignAdoptRefusal::NotDirection
                | DesignAdoptRefusal::Convention
                | DesignAdoptRefusal::Changed
                | DesignAdoptRefusal::Moved => PageActionError::Io,
            };
            page_action_message(page_err, PageActionKind::Adopt, at)
        }
    }
}

/// Whether the Adopt dialog offers **Ask Aiden to adopt** for this refusal (`adoptAsksAiden`).
pub fn adopt_asks_aiden(error: DesignAdoptRefusal) -> bool {
    matches!(
        error,
        DesignAdoptRefusal::NoFile
            | DesignAdoptRefusal::ConfigRouter
            | DesignAdoptRefusal::Truncated
            | DesignAdoptRefusal::Dynamic
            | DesignAdoptRefusal::Layout
            | DesignAdoptRefusal::SeveralFiles
            | DesignAdoptRefusal::Convention
            | DesignAdoptRefusal::SpecialFiles
            | DesignAdoptRefusal::NotRegular
            | DesignAdoptRefusal::TooLarge
            | DesignAdoptRefusal::RelativeImports
            | DesignAdoptRefusal::RouteLiteral
    )
}

/// Shows or replaces the locked-direction refusal toast for `frame_id` (`toastAdoptLocked`).
pub fn toast_adopt_locked(toasts: &mut NamedToastStack, frame_id: &str, now_ms: f64) {
    let id = adopt_locked_toast_id(frame_id);
    toasts.push_named(
        Some(&id),
        ToastKind::Normal,
        adopt_message(DesignAdoptRefusal::Locked, &RefusalAt::default()),
        None,
        now_ms,
    );
}

/// Keeps only `route` and `file` from a refusal reply, matching `refusalAt` in TS.
pub fn normalize_refusal_at(at: Option<DesignAdoptRefusalAt>) -> Option<DesignAdoptRefusalAt> {
    let at = at?;
    if at.route.is_none() && at.file.is_none() { None } else { Some(at) }
}

fn files_count(count: usize) -> String {
    if count == 1 { "1 file".to_owned() } else { format!("{count} files") }
}

#[derive(Clone, Debug)]
struct DialogRecord {
    set_id: String,
    frame_id: String,
    app_root: String,
    route: String,
}

#[derive(Clone, Debug)]
struct AdoptToastText {
    undo: String,
    hint: String,
    dead: String,
}

#[derive(Clone, Debug)]
struct PendingAdoptToast {
    text: AdoptToastText,
    workspace_id: String,
    deadline_ms: f64,
}

/// Handle for an in-flight `openAdopt` flush/plan gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AdoptOpenOpId(pub u64);

/// Handle for an in-flight `confirmAdopt` flush/adopt gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AdoptConfirmOpId(pub u64);

/// IPC request emitted once `openAdopt`'s flush succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptPlanRequest {
    pub op: AdoptOpenOpId,
    pub chat_id: String,
    pub frame_id: String,
}

/// IPC request emitted once `confirmAdopt`'s flush succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptExecuteRequest {
    pub op: AdoptConfirmOpId,
    pub chat_id: String,
    pub frame_id: String,
    pub workspace_id: String,
    pub expect: AdoptExpect,
}

/// Result of `open_adopt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenAdoptOutcome {
    /// Dialog opened and started flushing for a plan.
    Opened(AdoptOpenOpId),
    /// Existing open dialog for this frame or busy set was asked to take focus (no new flush/plan).
    FocusedExisting,
    /// Nothing opened (frame is not a direction, or set's Adopt is still finishing with dialog closed).
    NotOpened,
}

impl OpenAdoptOutcome {
    /// Boolean return value matching TS `openAdopt(...)`.
    pub fn took_focus_or_opened(self) -> bool {
        !matches!(self, Self::NotOpened)
    }
}

/// Side effects produced when an Adopt reply settles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdoptSideEffects {
    /// Whether `onConfirmed` should run (dialog-current success only).
    pub confirmed: bool,
    /// Frame ids to select on canvas.
    pub select: Option<Vec<String>>,
    /// Focus canvas request (`unless_moved`).
    pub focus_canvas_unless_moved: Option<bool>,
}

#[derive(Clone, Debug)]
struct InFlightOpen {
    ticket: AdoptTicket,
    opener: AdoptOpener,
}

#[derive(Clone, Debug)]
struct InFlightConfirm {
    ticket: AdoptTicket,
    opener: AdoptOpener,
    plan: DesignAdoptPlan,
    busy_key: String,
    dimmed: Vec<String>,
    quiet: PageActionWriteId,
    sent: bool,
}

/// Full state machine porting `useAppAdopt` (`renderer/design/app-adopt.ts`).
#[derive(Clone, Debug)]
pub struct AppAdoptController {
    platform: KeyboardPlatform,
    scope_seq: u64,
    chat_id: String,
    workspace_id: String,
    open_seq: u64,
    dialog: Option<DialogRecord>,
    state: Option<AdoptState>,
    dimming: BTreeSet<String>,
    busy: BTreeSet<String>,
    pending: BTreeMap<u64, PendingAdoptToast>,
    next_op: u64,
    in_flight_open: HashMap<AdoptOpenOpId, InFlightOpen>,
    in_flight_confirm: HashMap<AdoptConfirmOpId, InFlightConfirm>,
}

impl AppAdoptController {
    /// Creates a controller mounted on `(chat_id, workspace_id)`.
    pub fn new(chat_id: impl Into<String>, workspace_id: impl Into<String>, platform: KeyboardPlatform) -> Self {
        Self {
            platform,
            scope_seq: 1,
            chat_id: chat_id.into(),
            workspace_id: workspace_id.into(),
            open_seq: 1,
            dialog: None,
            state: None,
            dimming: BTreeSet::new(),
            busy: BTreeSet::new(),
            pending: BTreeMap::new(),
            next_op: 0,
            in_flight_open: HashMap::new(),
            in_flight_confirm: HashMap::new(),
        }
    }

    /// Current dialog state (`adoptState`).
    pub fn state(&self) -> Option<&AdoptState> {
        self.state.as_ref()
    }

    /// Frame ids currently dimmed by an Adopt in flight (`dimming`).
    pub fn dimming(&self) -> &BTreeSet<String> {
        &self.dimming
    }

    /// Current chat id.
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    /// Current workspace id.
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    fn undo_key(&self) -> &'static str {
        match self.platform {
            KeyboardPlatform::Darwin => "⌘Z",
            KeyboardPlatform::Linux | KeyboardPlatform::Other => "Ctrl+Z",
        }
    }

    fn scope_current(&self, ticket: &AdoptTicket) -> bool {
        ticket.scope_seq == self.scope_seq && ticket.chat_id == self.chat_id && ticket.workspace_id == self.workspace_id
    }

    fn dialog_current(&self, ticket: &AdoptTicket) -> bool {
        self.scope_current(ticket)
            && ticket.open_seq == self.open_seq
            && self.dialog.as_ref().is_some_and(|d| d.set_id == ticket.set_id)
    }

    fn still_direction(doc: &DesignCanvas, frame_id: &str, app_root: &str, route: &str) -> bool {
        let Some(found) = direction_of(doc, frame_id) else {
            return false;
        };
        found.direction.app_root.as_deref().unwrap_or(".") == app_root
            && found.direction.route.as_deref() == Some(route)
    }

    fn take_ticket(&self, frame_id: &str, set_id: &str, app_root: &str, route: &str) -> AdoptTicket {
        AdoptTicket {
            scope_seq: self.scope_seq,
            open_seq: self.open_seq,
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            set_id: set_id.to_owned(),
            frame_id: frame_id.to_owned(),
            app_root: app_root.to_owned(),
            route: route.to_owned(),
        }
    }

    fn show_toast(
        &self,
        text: String,
        entry_id: Option<HistoryEntryId>,
        originating_workspace_id: &str,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) {
        toasts.dismiss_named(&app_saved_toast_id(originating_workspace_id), now_ms);
        match entry_id {
            None => {
                toasts.push(text, now_ms);
            }
            Some(id) => {
                toasts.push_named(
                    None,
                    ToastKind::Normal,
                    text,
                    Some(("Undo".to_owned(), AppToastAction::AdoptUndo { entry_id: id })),
                    now_ms,
                );
            }
        }
    }

    fn drain_pending(&mut self, toasts: &mut NamedToastStack, now_ms: f64) {
        let drained: Vec<PendingAdoptToast> = std::mem::take(&mut self.pending).into_values().collect();
        for entry in drained {
            self.show_toast(entry.text.dead, None, &entry.workspace_id, toasts, now_ms);
        }
    }

    /// Switches chat/workspace scope (running the scope-reset layout effect BEFORE any pending
    /// watch, draining pending waits with `dead` text, and clearing dialog/busy/dimming).
    pub fn set_scope(
        &mut self,
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) {
        let next_chat = chat_id.into();
        let next_ws = workspace_id.into();
        if next_chat == self.chat_id && next_ws == self.workspace_id {
            return;
        }
        // Cleanup of previous scope effect:
        self.scope_seq += 1;
        self.open_seq += 1;
        self.dialog = None;
        self.busy.clear();
        self.drain_pending(toasts, now_ms);
        // Setup of new scope effect:
        self.scope_seq += 1;
        self.chat_id = next_chat;
        self.workspace_id = next_ws;
        self.open_seq += 1;
        self.dialog = None;
        self.state = None;
        self.dimming.clear();
        self.busy.clear();
    }

    /// Unmounts the controller, draining any pending waits as dead toasts.
    pub fn unmount(&mut self, toasts: &mut NamedToastStack, now_ms: f64) {
        self.scope_seq += 1;
        self.open_seq += 1;
        self.dialog = None;
        self.state = None;
        self.dimming.clear();
        self.busy.clear();
        self.drain_pending(toasts, now_ms);
    }

    /// Closes the dialog (Cancel / Esc). An Adopt already sent continues in main.
    pub fn close_adopt(&mut self) {
        self.open_seq += 1;
        self.dialog = None;
        self.state = None;
    }

    /// Opens Adopt for `frame_id` (`openAdopt`).
    pub fn open_adopt(
        &mut self,
        frame_id: &str,
        opener: AdoptOpener,
        doc: &DesignCanvas,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> OpenAdoptOutcome {
        let Some(found) = direction_of(doc, frame_id) else {
            return OpenAdoptOutcome::NotOpened;
        };
        let Some(route) = found.direction.route.as_deref() else {
            return OpenAdoptOutcome::NotOpened;
        };
        let set_id = found.original.id.clone();
        let app_root = found.direction.app_root.as_deref().unwrap_or(".").to_owned();
        let route = route.to_owned();

        // n6: opening the frame whose dialog is already open only asks it to take focus.
        if self.state.is_some() && self.dialog.as_ref().is_some_and(|d| d.frame_id == frame_id) {
            if let Some(shown) = self.state.as_mut() {
                shown.focus = Some(shown.focus.unwrap_or(0) + 1);
            }
            return OpenAdoptOutcome::FocusedExisting;
        }

        let busy_key = format!("{}:{set_id}", self.scope_seq);
        if self.busy.contains(&busy_key) {
            if self.state.is_some() && self.dialog.as_ref().is_some_and(|d| d.set_id == set_id) {
                if let Some(shown) = self.state.as_mut() {
                    shown.focus = Some(shown.focus.unwrap_or(0) + 1);
                }
                return OpenAdoptOutcome::FocusedExisting;
            }
            toasts.push(ADOPT_STILL_FINISHING, now_ms);
            return OpenAdoptOutcome::NotOpened;
        }

        self.open_seq += 1;
        let ticket = self.take_ticket(frame_id, &set_id, &app_root, &route);
        self.dialog = Some(DialogRecord { set_id, frame_id: frame_id.to_owned(), app_root, route });
        self.state =
            Some(AdoptState { frame_id: frame_id.to_owned(), opener, focus: None, status: AdoptStatus::Checking });
        self.next_op += 1;
        let op = AdoptOpenOpId(self.next_op);
        self.in_flight_open.insert(op, InFlightOpen { ticket, opener });
        OpenAdoptOutcome::Opened(op)
    }

    /// Settles the flush step of `open_adopt`. Returns `Some(AdoptPlanRequest)` if main should be
    /// asked for the plan.
    pub fn resolve_open_flush(
        &mut self,
        op: AdoptOpenOpId,
        flushed: bool,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> Option<AdoptPlanRequest> {
        let entry = self.in_flight_open.get(&op).cloned()?;
        if !flushed {
            self.in_flight_open.remove(&op);
            if self.dialog_current(&entry.ticket) {
                self.close_adopt();
                toasts.error(UNSAVED, now_ms);
            }
            return None;
        }
        if !self.dialog_current(&entry.ticket) {
            self.in_flight_open.remove(&op);
            return None;
        }
        Some(AdoptPlanRequest { op, chat_id: entry.ticket.chat_id, frame_id: entry.ticket.frame_id })
    }

    /// Settles main's `designCanvas:appAdoptPlan` reply for `op`.
    pub fn resolve_plan_reply(&mut self, op: AdoptOpenOpId, reply: DesignAdoptPlanReply, doc: &DesignCanvas) {
        let Some(entry) = self.in_flight_open.remove(&op) else {
            return;
        };
        if !self.dialog_current(&entry.ticket)
            || !Self::still_direction(doc, &entry.ticket.frame_id, &entry.ticket.app_root, &entry.ticket.route)
        {
            return;
        }
        match reply {
            DesignAdoptPlanReply::Plan(plan) => {
                self.state = Some(AdoptState {
                    frame_id: entry.ticket.frame_id,
                    opener: entry.opener,
                    focus: None,
                    status: AdoptStatus::Ready { plan, changed: false },
                });
            }
            DesignAdoptPlanReply::Refused { error, at } => {
                self.state = Some(AdoptState {
                    frame_id: entry.ticket.frame_id,
                    opener: entry.opener,
                    focus: None,
                    status: AdoptStatus::Refused { error, at: normalize_refusal_at(at) },
                });
            }
        }
    }

    /// Starts `confirmAdopt`: takes a ticket, dims every direction frame of the set, opens the
    /// quiet write window, and transitions to `Adopting`.
    pub fn confirm_adopt(
        &mut self,
        doc: &DesignCanvas,
        writes: &mut FrameFeedbackStore,
        now_ms: f64,
    ) -> Option<AdoptConfirmOpId> {
        let current = self.state.as_ref()?;
        let AdoptStatus::Ready { plan, .. } = &current.status else {
            return None;
        };
        let shown = self.dialog.as_ref()?;
        let ticket = self.take_ticket(&shown.frame_id, &shown.set_id, &shown.app_root, &shown.route);
        let busy_key = format!("{}:{}", ticket.scope_seq, ticket.set_id);
        if self.busy.contains(&busy_key) {
            return None;
        }
        self.busy.insert(busy_key.clone());
        let plan = plan.clone();
        let opener = current.opener;
        let frame_id = current.frame_id.clone();

        let dimmed = doc
            .frames
            .iter()
            .find(|f| f.id == ticket.set_id)
            .map_or_else(|| vec![ticket.frame_id.clone()], |orig| set_directions(doc, orig).frame_ids);
        for id in &dimmed {
            self.dimming.insert(id.clone());
        }
        self.state =
            Some(AdoptState { frame_id, opener, focus: None, status: AdoptStatus::Adopting { plan: plan.clone() } });
        let quiet = quiet_page_action_writes(writes, &ticket.workspace_id, &ticket.app_root, now_ms);
        self.next_op += 1;
        let op = AdoptConfirmOpId(self.next_op);
        self.in_flight_confirm
            .insert(op, InFlightConfirm { ticket, opener, plan, busy_key, dimmed, quiet, sent: false });
        Some(op)
    }

    fn finish_confirm_finally(&mut self, entry: &InFlightConfirm, writes: &mut FrameFeedbackStore, now_ms: f64) {
        if entry.sent {
            finish_quiet_page_action_writes(writes, entry.quiet, now_ms);
        } else {
            writes.clear_page_action_write(entry.quiet);
        }
        if self.scope_current(&entry.ticket) {
            self.busy.remove(&entry.busy_key);
            for id in &entry.dimmed {
                self.dimming.remove(id);
            }
        }
    }

    /// Settles the flush step of `confirm_adopt`. Returns `Some(AdoptExecuteRequest)` if main
    /// should execute Adopt; otherwise cleans up dimming/busy/quiet window.
    pub fn resolve_confirm_flush(
        &mut self,
        op: AdoptConfirmOpId,
        flushed: bool,
        writes: &mut FrameFeedbackStore,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> Option<AdoptExecuteRequest> {
        let entry = self.in_flight_confirm.get(&op).cloned()?;
        if !flushed {
            if let Some(removed) = self.in_flight_confirm.remove(&op) {
                if self.dialog_current(&removed.ticket) {
                    self.close_adopt();
                    toasts.error(UNSAVED, now_ms);
                }
                self.finish_confirm_finally(&removed, writes, now_ms);
            }
            return None;
        }
        if !self.dialog_current(&entry.ticket) {
            if let Some(removed) = self.in_flight_confirm.remove(&op) {
                self.finish_confirm_finally(&removed, writes, now_ms);
            }
            return None;
        }
        if let Some(live) = self.in_flight_confirm.get_mut(&op) {
            live.sent = true;
        }
        Some(AdoptExecuteRequest {
            op,
            chat_id: entry.ticket.chat_id,
            frame_id: entry.ticket.frame_id,
            workspace_id: entry.ticket.workspace_id,
            expect: AdoptExpect {
                original: entry.plan.original.file,
                trashed: entry.plan.trashed.into_iter().map(|t| t.file).collect(),
            },
        })
    }

    /// Settles main's `designCanvas:appAdopt` reply for `op`.
    #[allow(clippy::too_many_arguments, reason = "explicit state inputs without global mutable singletons")]
    pub fn resolve_adopt_reply(
        &mut self,
        op: AdoptConfirmOpId,
        reply: DesignAdoptResult,
        doc: &DesignCanvas,
        history: &CanvasHistory,
        person_steps: &BTreeMap<String, HistoryEntryId>,
        writes: &mut FrameFeedbackStore,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> AdoptSideEffects {
        let Some(entry) = self.in_flight_confirm.remove(&op) else {
            return AdoptSideEffects::default();
        };
        let mut effects = AdoptSideEffects::default();

        match reply {
            DesignAdoptResult::Adopted(result) => {
                let moved = format!(
                    "Adopted v{} into {}. Moved {} to the Trash.",
                    result.n,
                    result.original,
                    files_count(result.trashed.len()),
                );
                let text = AdoptToastText {
                    undo: moved.clone(),
                    hint: format!("{moved} Press {} to undo.", self.undo_key()),
                    dead: moved,
                };
                if !self.dialog_current(&entry.ticket) {
                    let msg = if self.scope_current(&entry.ticket) { text.hint } else { text.dead };
                    self.show_toast(msg, None, &entry.ticket.workspace_id, toasts, now_ms);
                } else {
                    effects.confirmed = true;
                    self.close_adopt();
                    effects.select = Some(vec![result.original_frame_id]);
                    effects.focus_canvas_unless_moved = Some(true);
                    self.pending.insert(
                        result.revision,
                        PendingAdoptToast {
                            text,
                            workspace_id: entry.ticket.workspace_id.clone(),
                            deadline_ms: now_ms + TRASH_UNDO_WAIT_MS,
                        },
                    );
                    // Pending watch runs immediately on commit against the committed history.
                    self.run_pending_watch(history, person_steps, toasts, now_ms);
                }
            }
            DesignAdoptResult::Error { error, plan, at, unrestored } => {
                if error == DesignAdoptRefusal::Changed
                    && let Some(fresh) = plan
                    && self.dialog_current(&entry.ticket)
                    && Self::still_direction(doc, &entry.ticket.frame_id, &entry.ticket.app_root, &entry.ticket.route)
                {
                    self.state = Some(AdoptState {
                        frame_id: entry.ticket.frame_id.clone(),
                        opener: entry.opener,
                        focus: None,
                        status: AdoptStatus::Ready { plan: fresh, changed: true },
                    });
                } else {
                    if self.dialog_current(&entry.ticket) {
                        self.close_adopt();
                    }
                    let effective_error = if error == DesignAdoptRefusal::Changed
                        && !Self::still_direction(
                            doc,
                            &entry.ticket.frame_id,
                            &entry.ticket.app_root,
                            &entry.ticket.route,
                        ) {
                        if doc.frames.iter().any(|f| f.id == entry.ticket.frame_id) {
                            DesignAdoptRefusal::NotDirection
                        } else {
                            DesignAdoptRefusal::NotFound
                        }
                    } else {
                        error
                    };
                    let msg = adopt_message(effective_error, &normalize_refusal_at(at).unwrap_or_default());
                    let unrestored_msg = adopt_unrestored_message(&unrestored, Some(&entry.plan.original.file));
                    let full = if unrestored_msg.is_empty() { msg } else { format!("{msg} {unrestored_msg}") };
                    toasts.error(full, now_ms);
                }
            }
        }

        self.finish_confirm_finally(&entry, writes, now_ms);
        effects
    }

    fn run_pending_watch(
        &mut self,
        history: &CanvasHistory,
        person_steps: &BTreeMap<String, HistoryEntryId>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) {
        let steps: Vec<u64> = self.pending.keys().copied().collect();
        let top = history.top_id();
        for step in steps {
            let Some(held) = history.step_entry(person_steps, &format!("app-adopt:{step}")) else {
                continue;
            };
            if let Some(entry) = self.pending.remove(&step) {
                if Some(held) == top {
                    self.show_toast(entry.text.undo, Some(held), &entry.workspace_id, toasts, now_ms);
                } else {
                    self.show_toast(entry.text.hint, None, &entry.workspace_id, toasts, now_ms);
                }
            }
        }
    }

    /// Runs the layout watches (pending Adopt toast watch + stale non-adopting dialog check)
    /// whenever the canvas revision or history top changes.
    pub fn sync_canvas(
        &mut self,
        doc: &DesignCanvas,
        history: &CanvasHistory,
        person_steps: &BTreeMap<String, HistoryEntryId>,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) {
        self.run_pending_watch(history, person_steps, toasts, now_ms);
        let should_close = match (&self.dialog, &self.state) {
            (Some(shown), Some(state)) if !matches!(state.status, AdoptStatus::Adopting { .. }) => {
                !Self::still_direction(doc, &shown.frame_id, &shown.app_root, &shown.route)
            }
            _ => false,
        };
        if should_close {
            self.close_adopt();
        }
    }

    /// Advances timers so any Adopt whose step never reached the canvas toasts without Undo after
    /// [`TRASH_UNDO_WAIT_MS`].
    pub fn tick(&mut self, toasts: &mut NamedToastStack, now_ms: f64) {
        let expired: Vec<u64> =
            self.pending.iter().filter_map(|(&step, entry)| (now_ms >= entry.deadline_ms).then_some(step)).collect();
        for step in expired {
            if let Some(entry) = self.pending.remove(&step) {
                self.show_toast(entry.text.hint, None, &entry.workspace_id, toasts, now_ms);
            }
        }
    }

    /// Handles clicking the Undo button on an Adopt toast using canonical [`CanvasHistory::undo_if_top`].
    pub fn on_toast_undo(
        &self,
        toast_id: ToastId,
        doc: &mut DesignCanvas,
        history: &mut CanvasHistory,
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> bool {
        let Some(AppToastAction::AdoptUndo { entry_id }) = toasts.action_of(toast_id).cloned() else {
            return false;
        };
        if let Some(step) = history.undo_if_top(entry_id, doc.clone()) {
            *history = step.history;
            *doc = step.doc;
            true
        } else {
            toasts
                .push(format!("Undo isn't available here. Press {} to undo the Adopt step.", self.undo_key()), now_ms);
            false
        }
    }

    /// Adds an adopt chip for the refused direction (`askAidenToAdopt`), closes the dialog, and
    /// returns `true` when focus should move to the composer (`Added` or `Replaced`).
    pub fn ask_aiden_to_adopt(
        &mut self,
        doc: &DesignCanvas,
        chips: &ElementChipStore,
        announce: &mut dyn FnMut(String),
        toasts: &mut NamedToastStack,
        now_ms: f64,
    ) -> bool {
        let Some(current) = self.state.as_ref() else {
            return false;
        };
        let AdoptStatus::Refused { error, .. } = current.status else {
            return false;
        };
        let frame_id = current.frame_id.clone();
        let canonical_refusal = match error {
            DesignAdoptRefusal::RelativeImports => Some(DirectionChipRefusal::RelativeImports),
            DesignAdoptRefusal::Dynamic => Some(DirectionChipRefusal::Dynamic),
            DesignAdoptRefusal::Layout => Some(DirectionChipRefusal::Layout),
            DesignAdoptRefusal::SpecialFiles => Some(DirectionChipRefusal::SpecialFiles),
            _ => None,
        };
        let moved = if let Some(reason) = canonical_refusal {
            let mut announce_str = |s: &str| announce(s.to_owned());
            let mut toast_info = |s: &str| {
                let _ = toasts.info(s, now_ms);
            };
            let outcome = add_adopt_chip(
                chips,
                &self.chat_id,
                &self.workspace_id,
                doc,
                &frame_id,
                reason,
                &mut announce_str,
                &mut toast_info,
            );
            matches!(outcome, AdoptChipOutcome::Added | AdoptChipOutcome::Replaced)
        } else {
            let ticket = chips.ticket(&self.chat_id);
            let built = direction_of(doc, &frame_id).and_then(|found| {
                let orig = app_place(found.original)?;
                let dir = app_place(found.direction)?;
                (orig.0 == dir.0).then(|| {
                    DesignChip::Adopt(DesignAdoptChip {
                        id: next_adopt_chip_id(),
                        app_root: orig.0,
                        original: AdoptChipOriginal { frame_id: found.original.id.clone(), route: orig.1 },
                        direction: AdoptChipDirection {
                            frame_id: found.direction.id.clone(),
                            route: dir.1,
                            n: i64::from(found.n),
                        },
                        reason: error.as_str().to_owned(),
                    })
                })
            });
            if let Some(chip) = built {
                match chips.add(&self.chat_id, &self.workspace_id, chip.clone(), None, Some(ticket)) {
                    AddChipOutcome::Stale => false,
                    AddChipOutcome::Full => {
                        announce(CHIP_STORE_FULL_MESSAGE.to_owned());
                        let _ = toasts.info(CHIP_STORE_FULL_MESSAGE, now_ms);
                        false
                    }
                    AddChipOutcome::Added => {
                        let label = label_in_row(chips, &self.chat_id, &chip);
                        announce(format!("Added {label} to your message"));
                        true
                    }
                    AddChipOutcome::Replaced | AddChipOutcome::Already => {
                        let label = label_in_row(chips, &self.chat_id, &chip);
                        announce(format!("Replaced the earlier Adopt chip with {label}"));
                        true
                    }
                }
            } else {
                false
            }
        };
        self.close_adopt();
        moved
    }
}
