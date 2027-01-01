//! Design canvas sync reducer, session runtime, refused-canvas registry, and Rune probe
//! (`renderer/design/use-design-canvas.ts` + `renderer/design/design-refused-store.ts`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use aiden_design_core::app_frame_events::DesignAppFrameMountResult;
use aiden_design_core::chat_pages::apply_stored_claims;
use aiden_design_core::schema::{DesignCanvas, is_app_route_key, shown_app_routes, shown_component_cards};
use aiden_ui::{Pal, Type};
use rune::{El, el, text};

use crate::app_actions::app_adopt::{AdoptExecuteRequest, DesignAdoptPlanReply, DesignAdoptResult};
use crate::app_actions::app_route_picker::{AppRoutePlaceAnswer, AppRoutePlaceRequest, AppRoutesAnswer};
use crate::canvas_core::canvas_history::{
    CANVAS_HISTORY_LIMIT, CanvasHistory, CanvasMutation, HistoryEntryId, TakeInChange, carry_unrecorded,
    changes_between, keep_unchanged, record, redo, take_in, undo,
};
use crate::canvas_shell::ipc::{
    AdoptPlan, AppAdoptReply, AppFrameMountReply, AppPageTrashReply, AppPageVariantReply, ArtifactSrcReply,
    BakeTweaksReply, CopyImageReply, DesignCanvasIpc, DesignSystemPayload, FrameSourceReply, GrantReply, IpcDispatch,
    PickFileReply, PlaceComponentsReply, PlaceStylesReply, UndoBakeTweaksReply,
};
pub use crate::canvas_shell::ipc::{DesignCanvasSaveOptions, DesignCanvasSaveReply};

mod discard;

/// Debounce delay before saving edits to main (`DESIGN_CANVAS_SAVE_DELAY_MS`).
pub const DESIGN_CANVAS_SAVE_DELAY_MS: u64 = 800;
/// The longest an edit waits for its save while others keep following it: a frame whose page moves
/// all the time must not put the save off until the app quits.
pub const DESIGN_CANVAS_SAVE_LONGEST_WAIT_MS: u64 = 10_000;

/// Retry delays for a closed canvas still holding unsaved edits (`DESIGN_CANVAS_CLOSED_RETRY_MS`).
pub const DESIGN_CANVAS_CLOSED_RETRY_MS: [u64; 4] = [2_000, 5_000, 15_000, 30_000];

const MAX_UNSETTLED_CHANGES: usize = 50;
const MAX_REVISION_LOOKBACK: u64 = 1_000;
const PERSON_STEP: &str = "person:";

/// Sync status shown to the UI (`DesignCanvasStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignCanvasStatus {
    Loading,
    Ready,
    Saving,
    Error,
}

/// Specific save failure kind (`DesignCanvasSaveError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignCanvasSaveError {
    Refused,
    Error,
}

/// UI projection of [`DesignCanvasSyncState`] (`DesignCanvasSyncView`).
#[derive(Debug, Clone, PartialEq)]
pub struct DesignCanvasSyncView {
    /// Current local canvas document, if loaded.
    pub doc: Option<DesignCanvas>,
    /// Sync status.
    pub status: DesignCanvasStatus,
    /// Specific save error kind when `status == Error` and `doc.is_some()`.
    pub save_error: Option<DesignCanvasSaveError>,
    /// Whether `undo` is available.
    pub can_undo: bool,
    /// Whether `redo` is available.
    pub can_redo: bool,
    /// Identity of the newest entry on the undo stack (S353).
    pub history_top: Option<HistoryEntryId>,
}

/// App close-guard state for one canvas session (`DesignCanvasGuardState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DesignCanvasGuardState {
    pub dirty: bool,
    pub saving: bool,
}

/// Lifecycle phase of a canvas sync session (`DesignCanvasLifecycle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignCanvasLifecycle {
    Open,
    Closing,
    Disposed,
    Moved,
}

/// Timer kind armed by [`reduce_design_canvas_sync`] (`DesignCanvasTimer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignCanvasTimer {
    Debounce { delay_ms: u64 },
    ClosedRetry { delay_ms: u64, attempt_index: usize },
}

impl DesignCanvasTimer {
    /// Delay in milliseconds.
    pub const fn delay_ms(self) -> u64 {
        match self {
            Self::Debounce { delay_ms } | Self::ClosedRetry { delay_ms, .. } => delay_ms,
        }
    }
}

/// Origin of an in-flight save (`DesignCanvasInFlightSave::source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignCanvasSaveSource {
    Open,
    Close,
    Flush,
}

/// Metadata for a save currently in flight (`DesignCanvasInFlightSave`).
#[derive(Clone)]
pub struct DesignCanvasInFlightSave {
    pub batch: Vec<CanvasMutation>,
    pub doc: DesignCanvas,
    pub base_revision: u64,
    pub undone: Vec<String>,
    pub redone: Vec<String>,
    pub undone_cards: Vec<String>,
    pub replayed: bool,
    pub source: DesignCanvasSaveSource,
}

impl std::fmt::Debug for DesignCanvasInFlightSave {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesignCanvasInFlightSave")
            .field("batch_len", &self.batch.len())
            .field("base_revision", &self.base_revision)
            .field("undone", &self.undone)
            .field("redone", &self.redone)
            .field("undone_cards", &self.undone_cards)
            .field("replayed", &self.replayed)
            .field("source", &self.source)
            .finish()
    }
}

/// Current save phase (`DesignCanvasSavePhase`).
#[derive(Debug, Clone)]
pub enum DesignCanvasSavePhase {
    Idle,
    Saving(Box<DesignCanvasInFlightSave>),
}

impl DesignCanvasSavePhase {
    /// True when a save is currently in flight.
    pub const fn is_saving(&self) -> bool {
        matches!(self, Self::Saving(_))
    }
}

/// A stored canvas transition taken into history (`DesignCanvasTakenIn`).
#[derive(Debug, Clone, PartialEq)]
pub struct DesignCanvasTakenIn {
    pub before: DesignCanvas,
    pub from: DesignCanvas,
    pub to: DesignCanvas,
}

/// One change recorded inside an unsettled late-announcement window (`DesignCanvasHistoryChange`).
#[derive(Clone)]
pub enum DesignCanvasHistoryChange {
    TakenIn(DesignCanvasTakenIn),
    Carried(DesignCanvasTakenIn),
    Unrecorded(CanvasMutation),
}

impl std::fmt::Debug for DesignCanvasHistoryChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TakenIn(t) => f.debug_tuple("TakenIn").field(&t.from.revision).field(&t.to.revision).finish(),
            Self::Carried(t) => f.debug_tuple("Carried").field(&t.from.revision).field(&t.to.revision).finish(),
            Self::Unrecorded(_) => f.write_str("Unrecorded(..)"),
        }
    }
}

/// Unsettled history waiting for late revision announcements (`DesignCanvasUnsettledHistory`).
#[derive(Debug, Clone)]
pub struct DesignCanvasUnsettledHistory {
    pub base: CanvasHistory,
    pub changes: Vec<DesignCanvasHistoryChange>,
}

/// Claims and `namedFor` marks kept by the store over a save (`DesignCanvasStoredClaims`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignCanvasStoredClaims {
    pub chat_pages: BTreeMap<String, String>,
    pub named_for: BTreeMap<String, String>,
}

/// Complete pure state for [`reduce_design_canvas_sync`] (`DesignCanvasSyncState`).
#[derive(Clone)]
pub struct DesignCanvasSyncState {
    pub lifecycle: DesignCanvasLifecycle,
    pub server: Option<DesignCanvas>,
    pub local: Option<DesignCanvas>,
    pub unsent: Vec<CanvasMutation>,
    pub save_phase: DesignCanvasSavePhase,
    pub timer: Option<DesignCanvasTimer>,
    pub history: CanvasHistory,
    pub undone_routes: BTreeSet<String>,
    pub redone_pages: BTreeSet<String>,
    pub undone_cards: BTreeSet<String>,
    pub person_steps: BTreeMap<String, HistoryEntryId>,
    pub failed: bool,
    pub failed_reason: Option<DesignCanvasSaveError>,
    pub announced: u64,
    pub aiden_revisions: BTreeMap<u64, Option<String>>,
    pub unsettled: Option<DesignCanvasUnsettledHistory>,
    pub closed_retry_next_index: usize,
    pub flush_queued_while_saving: bool,
    pub debounce_elapsed_while_saving: bool,
}

impl std::fmt::Debug for DesignCanvasSyncState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesignCanvasSyncState")
            .field("lifecycle", &self.lifecycle)
            .field("server_rev", &self.server.as_ref().map(|d| d.revision))
            .field("local_rev", &self.local.as_ref().map(|d| d.revision))
            .field("unsent_len", &self.unsent.len())
            .field("save_phase", &self.save_phase)
            .field("timer", &self.timer)
            .field("failed", &self.failed)
            .field("failed_reason", &self.failed_reason)
            .field("announced", &self.announced)
            .finish()
    }
}

/// Events handled by [`reduce_design_canvas_sync`] (`DesignCanvasSyncEvent`).
#[expect(clippy::large_enum_variant, reason = "transient event dispatched by value to the sync reducer")]
#[derive(Clone)]
pub enum DesignCanvasSyncEvent {
    LoadSucceeded { doc: DesignCanvas },
    LoadFailed,
    RestoreRefused { server: DesignCanvas, local: DesignCanvas, history: CanvasHistory, announced: u64 },
    Change { mutate: CanvasMutation, record_history: bool },
    Undo,
    Redo,
    DiscardLocal,
    DebounceFired,
    ClosedRetryFired,
    FlushRequested,
    SaveSucceeded { revision: u64, stored_claims: Option<DesignCanvasStoredClaims> },
    SaveConflicted { doc: DesignCanvas },
    SaveRefused,
    SaveMoved { workspace_id: String },
    SaveFailed,
    Announcement { revision: u64, aiden_turn: Option<String>, step: Option<String> },
    RefetchSucceeded { doc: DesignCanvas },
    Dispose,
}

/// Side effects requested by [`reduce_design_canvas_sync`] (`DesignCanvasSyncEffect`).
#[expect(clippy::large_enum_variant, reason = "transient effect consumed immediately by the runtime")]
#[derive(Debug, Clone, PartialEq)]
pub enum DesignCanvasSyncEffect {
    ScheduleTimer {
        timer: DesignCanvasTimer,
    },
    CancelTimer,
    StartSave {
        doc: DesignCanvas,
        base_revision: u64,
        undone: Vec<String>,
        redone: Vec<String>,
        undone_cards: Vec<String>,
    },
    Refetch,
    Unsubscribe,
    Moved {
        workspace_id: String,
    },
    Finish,
}

impl DesignCanvasSyncEffect {
    /// Wire-style discriminator string matching TS effect `type`.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::ScheduleTimer { .. } => "schedule_timer",
            Self::CancelTimer => "cancel_timer",
            Self::StartSave { .. } => "start_save",
            Self::Refetch => "refetch",
            Self::Unsubscribe => "unsubscribe",
            Self::Moved { .. } => "moved",
            Self::Finish => "finish",
        }
    }
}

/// Output of [`reduce_design_canvas_sync`] (`DesignCanvasTransition`).
#[derive(Debug, Clone)]
pub struct DesignCanvasTransition {
    pub state: DesignCanvasSyncState,
    pub effects: Vec<DesignCanvasSyncEffect>,
}

/// Initial state before the first `designCanvas:get` settles.
pub fn create_initial_design_canvas_sync_state() -> DesignCanvasSyncState {
    DesignCanvasSyncState {
        lifecycle: DesignCanvasLifecycle::Open,
        server: None,
        local: None,
        unsent: Vec::new(),
        save_phase: DesignCanvasSavePhase::Idle,
        timer: None,
        history: CanvasHistory::default(),
        undone_routes: BTreeSet::new(),
        redone_pages: BTreeSet::new(),
        undone_cards: BTreeSet::new(),
        person_steps: BTreeMap::new(),
        failed: false,
        failed_reason: None,
        announced: 0,
        aiden_revisions: BTreeMap::new(),
        unsettled: None,
        closed_retry_next_index: 0,
        flush_queued_while_saving: false,
        debounce_elapsed_while_saving: false,
    }
}

fn history_top_of(history: &CanvasHistory) -> Option<HistoryEntryId> {
    history.past.last().map(|e| e.id)
}

/// Derives the UI view model from `state` (`selectDesignCanvasView`).
pub fn select_design_canvas_view(state: &DesignCanvasSyncState) -> DesignCanvasSyncView {
    let status = if state.local.is_none() {
        if state.failed { DesignCanvasStatus::Error } else { DesignCanvasStatus::Loading }
    } else if state.failed {
        DesignCanvasStatus::Error
    } else if !state.unsent.is_empty() || state.save_phase.is_saving() {
        DesignCanvasStatus::Saving
    } else {
        DesignCanvasStatus::Ready
    };
    DesignCanvasSyncView {
        doc: state.local.clone(),
        status,
        save_error: if state.local.is_some() && state.failed { state.failed_reason } else { None },
        can_undo: !state.history.past.is_empty(),
        can_redo: !state.history.future.is_empty(),
        history_top: history_top_of(&state.history),
    }
}

/// Derives the close-guard state from `state` (`selectDesignCanvasGuard`).
pub fn select_design_canvas_guard(state: &DesignCanvasSyncState) -> DesignCanvasGuardState {
    if matches!(state.lifecycle, DesignCanvasLifecycle::Disposed | DesignCanvasLifecycle::Moved) {
        return DesignCanvasGuardState { dirty: false, saving: false };
    }
    DesignCanvasGuardState {
        dirty: !state.unsent.is_empty() || (state.local.is_some() && state.failed),
        saving: state.save_phase.is_saving(),
    }
}

/// True when the stored canvas has caught up with every local edit (`isDesignCanvasFlushComplete`).
pub fn is_design_canvas_flush_complete(state: &DesignCanvasSyncState) -> bool {
    state.lifecycle != DesignCanvasLifecycle::Moved && state.local.is_some() && state.unsent.is_empty() && !state.failed
}

fn aiden_turn_between(aiden_revisions: &BTreeMap<u64, Option<String>>, from: u64, to: u64) -> Option<String> {
    if to <= from || to.saturating_sub(from) > MAX_REVISION_LOOKBACK {
        return None;
    }
    let turn = aiden_revisions.get(&to)?.as_ref()?;
    for rev in (from + 1)..to {
        if aiden_revisions.get(&rev).and_then(Option::as_deref) != Some(turn.as_str()) {
            return None;
        }
    }
    Some(turn.clone())
}

fn may_be_one_reply(aiden_revisions: &BTreeMap<u64, Option<String>>, from: u64, to: u64) -> bool {
    if to <= from || to.saturating_sub(from) > MAX_REVISION_LOOKBACK {
        return false;
    }
    let mut turn: Option<&str> = None;
    let mut unknown = false;
    for rev in (from + 1)..=to {
        match aiden_revisions.get(&rev) {
            None => unknown = true,
            Some(None) => return false,
            Some(Some(seen)) => {
                if let Some(prev) = turn
                    && prev != seen.as_str()
                {
                    return false;
                }
                turn = Some(seen.as_str());
            }
        }
    }
    unknown
}

fn keep_held_steps(
    steps: &BTreeMap<String, HistoryEntryId>,
    history: &CanvasHistory,
) -> BTreeMap<String, HistoryEntryId> {
    if steps.is_empty() {
        return BTreeMap::new();
    }
    let held: HashSet<HistoryEntryId> = history.past.iter().map(|e| e.id).collect();
    steps.iter().filter(|(_, id)| held.contains(id)).map(|(k, v)| (k.clone(), *v)).collect()
}

fn take_in_noting_steps(
    history: &CanvasHistory,
    person_steps: &BTreeMap<String, HistoryEntryId>,
    change: TakeInChange<'_>,
) -> (CanvasHistory, BTreeMap<String, HistoryEntryId>) {
    let turn_opt = change.aiden_turn;
    let next_history = take_in(history, change, CANVAS_HISTORY_LIMIT);
    let mut next_steps = person_steps.clone();
    if let Some(turn) = turn_opt
        && turn.starts_with(PERSON_STEP)
        && next_history.aiden_turn.as_deref() == Some(turn)
        && let Some(top) = history_top_of(&next_history)
    {
        next_steps.insert(turn.to_owned(), top);
    }
    let pruned = keep_held_steps(&next_steps, &next_history);
    (next_history, pruned)
}

fn carry_unrecorded_noting_steps(
    history: &CanvasHistory,
    person_steps: &BTreeMap<String, HistoryEntryId>,
    edit: &dyn Fn(&DesignCanvas) -> DesignCanvas,
) -> (CanvasHistory, BTreeMap<String, HistoryEntryId>) {
    if history.aiden_turn.is_none() {
        return (history.clone(), person_steps.clone());
    }
    let next_history = carry_unrecorded(history, |doc| edit(doc));
    if person_steps.is_empty() {
        return (next_history, BTreeMap::new());
    }
    let mut next_steps = BTreeMap::new();
    for (turn, old_id) in person_steps {
        if let Some(at) = history.past.iter().position(|e| e.id == *old_id)
            && let Some(new_entry) = next_history.past.get(at)
        {
            next_steps.insert(turn.clone(), new_entry.id);
        }
    }
    (next_history, next_steps)
}

fn history_after(
    base: &CanvasHistory,
    changes: &[DesignCanvasHistoryChange],
    aiden_revisions: &BTreeMap<u64, Option<String>>,
    person_steps: &BTreeMap<String, HistoryEntryId>,
) -> (CanvasHistory, BTreeMap<String, HistoryEntryId>) {
    let mut hist = base.clone();
    let mut steps = keep_held_steps(person_steps, base);
    for change in changes {
        match change {
            DesignCanvasHistoryChange::Unrecorded(edit) => {
                (hist, steps) = carry_unrecorded_noting_steps(&hist, &steps, edit.as_ref());
            }
            DesignCanvasHistoryChange::Carried(taken) => {
                let tc = TakeInChange { before: &taken.before, from: &taken.from, to: &taken.to, aiden_turn: None };
                (hist, steps) = take_in_noting_steps(&hist, &steps, tc);
            }
            DesignCanvasHistoryChange::TakenIn(taken) => {
                let turn = aiden_turn_between(aiden_revisions, taken.from.revision, taken.to.revision);
                let tc = TakeInChange {
                    before: &taken.before,
                    from: &taken.from,
                    to: &taken.to,
                    aiden_turn: turn.as_deref(),
                };
                (hist, steps) = take_in_noting_steps(&hist, &steps, tc);
            }
        }
    }
    (hist, steps)
}

fn append_unsettled_change(
    unsettled: Option<DesignCanvasUnsettledHistory>,
    change: DesignCanvasHistoryChange,
) -> Option<DesignCanvasUnsettledHistory> {
    let mut u = unsettled?;
    if u.changes.len() >= MAX_UNSETTLED_CHANGES {
        return None;
    }
    u.changes.push(change);
    Some(u)
}

fn settle_unsettled_if_known(
    unsettled: Option<DesignCanvasUnsettledHistory>,
    aiden_revisions: &BTreeMap<u64, Option<String>>,
) -> Option<DesignCanvasUnsettledHistory> {
    let u = unsettled?;
    let open = u.changes.iter().any(|change| match change {
        DesignCanvasHistoryChange::TakenIn(t) => may_be_one_reply(aiden_revisions, t.from.revision, t.to.revision),
        DesignCanvasHistoryChange::Carried(_) | DesignCanvasHistoryChange::Unrecorded(_) => false,
    });
    open.then_some(u)
}

fn forget_old_revisions(
    aiden_revisions: &BTreeMap<u64, Option<String>>,
    unsettled: Option<&DesignCanvasUnsettledHistory>,
    server: Option<&DesignCanvas>,
) -> BTreeMap<u64, Option<String>> {
    let first_floor = unsettled.and_then(|u| {
        u.changes.iter().find_map(|c| match c {
            DesignCanvasHistoryChange::TakenIn(t) => Some(t.from.revision),
            DesignCanvasHistoryChange::Carried(_) | DesignCanvasHistoryChange::Unrecorded(_) => None,
        })
    });
    let floor = first_floor.or_else(|| server.map(|s| s.revision));
    let Some(floor) = floor else {
        return aiden_revisions.clone();
    };
    aiden_revisions.iter().filter(|(rev, _)| **rev > floor).map(|(k, v)| (*k, v.clone())).collect()
}

fn shown_app_routes_set(doc: &DesignCanvas) -> BTreeSet<String> {
    shown_app_routes(doc).into_iter().collect()
}

fn shown_component_cards_set(doc: &DesignCanvas) -> BTreeSet<String> {
    shown_component_cards(doc).into_iter().collect()
}

fn prune_shown_step_keys(
    keys: &BTreeSet<String>,
    local: Option<&DesignCanvas>,
    shown_of: fn(&DesignCanvas) -> BTreeSet<String>,
) -> BTreeSet<String> {
    let Some(doc) = local else {
        return keys.clone();
    };
    if keys.is_empty() {
        return BTreeSet::new();
    }
    let shown = shown_of(doc);
    keys.iter().filter(|k| !shown.contains(*k)).cloned().collect()
}

fn update_step_keys_for_edit(
    keys: &BTreeSet<String>,
    before: &DesignCanvas,
    after: &DesignCanvas,
    adds: bool,
    shown_of: fn(&DesignCanvas) -> BTreeSet<String>,
) -> BTreeSet<String> {
    let shown_after = shown_of(after);
    let mut next = keys.clone();
    for key in shown_of(before) {
        if shown_after.contains(&key) {
            continue;
        }
        if adds {
            next.insert(key);
        } else {
            next.remove(&key);
        }
    }
    prune_shown_step_keys(&next, Some(after), shown_of)
}

fn prune_all_step_keys(state: &mut DesignCanvasSyncState, local: Option<&DesignCanvas>) {
    state.undone_routes = prune_shown_step_keys(&state.undone_routes, local, shown_app_routes_set);
    state.redone_pages = prune_shown_step_keys(&state.redone_pages, local, shown_app_routes_set);
    state.undone_cards = prune_shown_step_keys(&state.undone_cards, local, shown_component_cards_set);
}

fn replay_mutations(base: &DesignCanvas, edits: &[CanvasMutation]) -> DesignCanvas {
    edits.iter().fold(base.clone(), |doc, edit| edit(&doc))
}

fn apply_stored_claims_btree(doc: &DesignCanvas, claims: &DesignCanvasStoredClaims) -> DesignCanvas {
    let mut cp = doc.chat_pages.clone();
    cp.clear();
    for (k, v) in &claims.chat_pages {
        cp.insert(k.clone(), v.clone());
    }
    let mut nf = doc.chat_pages.clone();
    nf.clear();
    for (k, v) in &claims.named_for {
        nf.insert(k.clone(), v.clone());
    }
    apply_stored_claims(doc, &cp, &nf)
}

struct TakenInResult {
    server: DesignCanvas,
    history: CanvasHistory,
    person_steps: BTreeMap<String, HistoryEntryId>,
    unsettled: Option<DesignCanvasUnsettledHistory>,
    aiden_revisions: BTreeMap<u64, Option<String>>,
}

fn take_in_stored(
    state: &DesignCanvasSyncState,
    stored: &DesignCanvas,
    before: &DesignCanvas,
) -> Option<TakenInResult> {
    let from = state.server.as_ref()?;
    let to = keep_unchanged(from, stored);
    let change = DesignCanvasTakenIn { before: before.clone(), from: from.clone(), to: to.clone() };
    let mut unsettled = state.unsettled.clone();
    if unsettled.is_none() && may_be_one_reply(&state.aiden_revisions, from.revision, to.revision) {
        unsettled = Some(DesignCanvasUnsettledHistory { base: state.history.clone(), changes: Vec::new() });
    }
    if unsettled.is_some() {
        unsettled = append_unsettled_change(unsettled, DesignCanvasHistoryChange::TakenIn(change.clone()));
    }
    let turn = aiden_turn_between(&state.aiden_revisions, from.revision, to.revision);
    let tc = TakeInChange { before: &change.before, from: &change.from, to: &change.to, aiden_turn: turn.as_deref() };
    let (history, person_steps) = take_in_noting_steps(&state.history, &state.person_steps, tc);
    unsettled = settle_unsettled_if_known(unsettled, &state.aiden_revisions);
    let aiden_revisions = forget_old_revisions(&state.aiden_revisions, unsettled.as_ref(), Some(&to));
    Some(TakenInResult { server: to, history, person_steps, unsettled, aiden_revisions })
}

fn start_save_transition(
    mut state: DesignCanvasSyncState,
    replayed: bool,
    source: DesignCanvasSaveSource,
    clear_flush_queue: bool,
    effects: &mut Vec<DesignCanvasSyncEffect>,
) -> DesignCanvasSyncState {
    let (Some(server), Some(local)) = (state.server.as_ref(), state.local.as_ref()) else {
        return state;
    };
    if state.unsent.is_empty() || state.save_phase.is_saving() {
        return state;
    }
    let batch = std::mem::take(&mut state.unsent);
    let doc = local.clone();
    let base_revision = server.revision;
    let shown = shown_app_routes_set(&doc);
    let shown_cards = shown_component_cards_set(&doc);
    let undone: Vec<String> = state.undone_routes.iter().filter(|k| !shown.contains(*k)).cloned().collect();
    let redone: Vec<String> =
        state.redone_pages.iter().filter(|k| is_app_route_key(k) && !shown.contains(*k)).cloned().collect();
    let undone_cards: Vec<String> = state.undone_cards.iter().filter(|k| !shown_cards.contains(*k)).cloned().collect();

    if state.timer.take().is_some() {
        effects.push(DesignCanvasSyncEffect::CancelTimer);
    }
    effects.push(DesignCanvasSyncEffect::StartSave {
        doc: doc.clone(),
        base_revision,
        undone: undone.clone(),
        redone: redone.clone(),
        undone_cards: undone_cards.clone(),
    });
    if clear_flush_queue {
        state.flush_queued_while_saving = false;
    }
    state.debounce_elapsed_while_saving = false;
    state.save_phase = DesignCanvasSavePhase::Saving(Box::new(DesignCanvasInFlightSave {
        batch,
        doc,
        base_revision,
        undone,
        redone,
        undone_cards,
        replayed,
        source,
    }));
    state
}

fn schedule_closed_retry_if_remaining(
    mut state: DesignCanvasSyncState,
    effects: &mut Vec<DesignCanvasSyncEffect>,
) -> DesignCanvasSyncState {
    if state.lifecycle != DesignCanvasLifecycle::Closing || state.unsent.is_empty() {
        return state;
    }
    let attempt_index = state.closed_retry_next_index;
    let Some(&delay_ms) = DESIGN_CANVAS_CLOSED_RETRY_MS.get(attempt_index) else {
        return state;
    };
    let timer = DesignCanvasTimer::ClosedRetry { delay_ms, attempt_index };
    effects.push(DesignCanvasSyncEffect::ScheduleTimer { timer });
    state.timer = Some(timer);
    state.closed_retry_next_index = attempt_index + 1;
    state
}

fn finish_closed_session(
    mut state: DesignCanvasSyncState,
    effects: &mut Vec<DesignCanvasSyncEffect>,
) -> DesignCanvasSyncState {
    if state.lifecycle == DesignCanvasLifecycle::Disposed {
        return state;
    }
    if state.timer.take().is_some() {
        effects.push(DesignCanvasSyncEffect::CancelTimer);
    }
    effects.push(DesignCanvasSyncEffect::Finish);
    state.lifecycle = DesignCanvasLifecycle::Disposed;
    state.flush_queued_while_saving = false;
    state.debounce_elapsed_while_saving = false;
    state
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditOrigin {
    Normal,
    Undo,
    Redo,
}

fn apply_local_edit(
    mut state: DesignCanvasSyncState,
    mutate: CanvasMutation,
    next_history_step: Option<CanvasHistory>,
    origin: EditOrigin,
) -> DesignCanvasTransition {
    if state.lifecycle != DesignCanvasLifecycle::Open {
        return DesignCanvasTransition { state, effects: Vec::new() };
    }
    let Some(before) = state.local.clone() else {
        return DesignCanvasTransition { state, effects: Vec::new() };
    };
    let next = mutate(&before);
    if next == before {
        return DesignCanvasTransition { state, effects: Vec::new() };
    }

    if let Some(step_history) = next_history_step {
        state.person_steps = keep_held_steps(&state.person_steps, &step_history);
        state.history = step_history;
        state.unsettled = None;
    } else {
        let (h, ps) = carry_unrecorded_noting_steps(&state.history, &state.person_steps, mutate.as_ref());
        state.history = h;
        state.person_steps = ps;
        if state.unsettled.is_some() {
            state.unsettled =
                append_unsettled_change(state.unsettled.take(), DesignCanvasHistoryChange::Unrecorded(mutate.clone()));
        }
    }

    state.undone_routes = update_step_keys_for_edit(
        &state.undone_routes,
        &before,
        &next,
        origin == EditOrigin::Undo,
        shown_app_routes_set,
    );
    state.redone_pages = update_step_keys_for_edit(
        &state.redone_pages,
        &before,
        &next,
        origin == EditOrigin::Redo,
        shown_app_routes_set,
    );
    state.undone_cards = update_step_keys_for_edit(
        &state.undone_cards,
        &before,
        &next,
        origin == EditOrigin::Undo,
        shown_component_cards_set,
    );

    let timer = DesignCanvasTimer::Debounce { delay_ms: DESIGN_CANVAS_SAVE_DELAY_MS };
    state.local = Some(next);
    state.unsent.push(mutate);
    state.timer = Some(timer);
    state.debounce_elapsed_while_saving = false;
    DesignCanvasTransition { state, effects: vec![DesignCanvasSyncEffect::ScheduleTimer { timer }] }
}

/// Pure transition reducer for the design canvas sync and mutation queue lifecycle
/// (`reduceDesignCanvasSync`).
pub fn reduce_design_canvas_sync(
    mut state: DesignCanvasSyncState,
    event: DesignCanvasSyncEvent,
) -> DesignCanvasTransition {
    match event {
        DesignCanvasSyncEvent::LoadSucceeded { doc } => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let mut effects = Vec::new();
            if state.announced > doc.revision {
                effects.push(DesignCanvasSyncEffect::Refetch);
            }
            state.server = Some(doc.clone());
            state.local = Some(doc.clone());
            prune_all_step_keys(&mut state, Some(&doc));
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::LoadFailed => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            state.failed = true;
            DesignCanvasTransition { state, effects: Vec::new() }
        }

        DesignCanvasSyncEvent::RestoreRefused { server, local, history, announced } => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            state.server = Some(server);
            state.local = Some(local);
            state.history = history;
            state.announced = state.announced.max(announced);
            state.failed = true;
            state.failed_reason = Some(DesignCanvasSaveError::Refused);
            DesignCanvasTransition { state, effects: Vec::new() }
        }

        DesignCanvasSyncEvent::Change { mutate, record_history } => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let Some(before) = state.local.clone() else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let next_hist = record_history.then(|| record(&state.history, before, CANVAS_HISTORY_LIMIT));
            apply_local_edit(state, mutate, next_hist, EditOrigin::Normal)
        }

        DesignCanvasSyncEvent::Undo => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let Some(local) = state.local.clone() else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let Some(step) = undo(&state.history, local.clone()) else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let mutate = changes_between(&local, &step.doc);
            apply_local_edit(state, mutate, Some(step.history), EditOrigin::Undo)
        }

        DesignCanvasSyncEvent::Redo => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let Some(local) = state.local.clone() else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let Some(step) = redo(&state.history, local.clone()) else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let mutate = changes_between(&local, &step.doc);
            apply_local_edit(state, mutate, Some(step.history), EditOrigin::Redo)
        }

        DesignCanvasSyncEvent::DiscardLocal => {
            if state.lifecycle != DesignCanvasLifecycle::Open || state.save_phase.is_saving() {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let Some(server) = state.server.clone() else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let mut effects = Vec::new();
            if state.timer.take().is_some() {
                effects.push(DesignCanvasSyncEffect::CancelTimer);
            }
            if state.announced > server.revision {
                effects.push(DesignCanvasSyncEffect::Refetch);
            }
            state.local = Some(server);
            state.unsent.clear();
            state.history = CanvasHistory::default();
            state.person_steps.clear();
            state.undone_routes.clear();
            state.redone_pages.clear();
            state.undone_cards.clear();
            state.unsettled = None;
            state.failed = false;
            state.failed_reason = None;
            state.flush_queued_while_saving = false;
            state.debounce_elapsed_while_saving = false;
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::DebounceFired => {
            if state.lifecycle != DesignCanvasLifecycle::Open
                || !matches!(state.timer, Some(DesignCanvasTimer::Debounce { .. }))
            {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            state.timer = None;
            if state.save_phase.is_saving() {
                if !state.unsent.is_empty() && state.server.is_some() && state.local.is_some() {
                    state.debounce_elapsed_while_saving = true;
                }
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            if state.unsent.is_empty() || state.server.is_none() || state.local.is_none() {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let mut effects = Vec::new();
            let next = start_save_transition(state, false, DesignCanvasSaveSource::Open, false, &mut effects);
            DesignCanvasTransition { state: next, effects }
        }

        DesignCanvasSyncEvent::ClosedRetryFired => {
            if state.lifecycle != DesignCanvasLifecycle::Closing
                || !matches!(state.timer, Some(DesignCanvasTimer::ClosedRetry { .. }))
            {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            state.timer = None;
            if state.save_phase.is_saving()
                || state.unsent.is_empty()
                || state.server.is_none()
                || state.local.is_none()
            {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let mut effects = Vec::new();
            let next = start_save_transition(state, false, DesignCanvasSaveSource::Close, false, &mut effects);
            DesignCanvasTransition { state: next, effects }
        }

        DesignCanvasSyncEvent::FlushRequested => {
            if matches!(state.lifecycle, DesignCanvasLifecycle::Disposed | DesignCanvasLifecycle::Moved) {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let mut effects = Vec::new();
            if state.timer.take().is_some() {
                effects.push(DesignCanvasSyncEffect::CancelTimer);
            }
            if state.save_phase.is_saving() {
                state.flush_queued_while_saving = true;
                state.debounce_elapsed_while_saving = false;
                return DesignCanvasTransition { state, effects };
            }
            if !state.unsent.is_empty() && state.server.is_some() && state.local.is_some() {
                state = start_save_transition(state, false, DesignCanvasSaveSource::Flush, true, &mut effects);
            }
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::SaveSucceeded { revision, stored_claims } => {
            let DesignCanvasSavePhase::Saving(save) =
                std::mem::replace(&mut state.save_phase, DesignCanvasSavePhase::Idle)
            else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            for route in &save.undone {
                state.undone_routes.remove(route);
            }
            for key in &save.redone {
                state.redone_pages.remove(key);
            }
            for key in &save.undone_cards {
                state.undone_cards.remove(key);
            }
            let mut next_server = DesignCanvas { revision, ..save.doc.clone() };
            let mut next_local =
                if state.local.as_ref() == Some(&save.doc) { Some(next_server.clone()) } else { state.local.clone() };
            if let Some(claims) = stored_claims {
                let before = next_local.clone().unwrap_or_else(|| save.doc.clone());
                next_server = apply_stored_claims_btree(&next_server, &claims);
                let diff = changes_between(&save.doc, &next_server);
                next_local = Some(diff(&before));
                let taken =
                    DesignCanvasTakenIn { before: before.clone(), from: save.doc.clone(), to: next_server.clone() };
                if state.unsettled.is_some() {
                    state.unsettled = append_unsettled_change(
                        state.unsettled.take(),
                        DesignCanvasHistoryChange::Carried(taken.clone()),
                    );
                }
                let tc = TakeInChange { before: &taken.before, from: &taken.from, to: &taken.to, aiden_turn: None };
                let (h, ps) = take_in_noting_steps(&state.history, &state.person_steps, tc);
                state.history = h;
                state.person_steps = ps;
            }
            state.server = Some(next_server.clone());
            state.local = next_local.clone();
            prune_all_step_keys(&mut state, next_local.as_ref());
            state.failed = false;
            state.failed_reason = None;

            let mut effects = Vec::new();
            if state.lifecycle == DesignCanvasLifecycle::Closing && state.unsent.is_empty() {
                let done = finish_closed_session(state, &mut effects);
                return DesignCanvasTransition { state: done, effects };
            }
            if !state.unsent.is_empty() {
                if state.flush_queued_while_saving || state.lifecycle == DesignCanvasLifecycle::Closing {
                    let source = if state.lifecycle == DesignCanvasLifecycle::Closing {
                        DesignCanvasSaveSource::Close
                    } else {
                        DesignCanvasSaveSource::Flush
                    };
                    let next = start_save_transition(state, false, source, true, &mut effects);
                    return DesignCanvasTransition { state: next, effects };
                }
                if state.lifecycle == DesignCanvasLifecycle::Open && state.debounce_elapsed_while_saving {
                    let next = start_save_transition(state, false, DesignCanvasSaveSource::Open, false, &mut effects);
                    return DesignCanvasTransition { state: next, effects };
                }
                return DesignCanvasTransition { state, effects };
            }
            state.flush_queued_while_saving = false;
            state.debounce_elapsed_while_saving = false;
            if state.lifecycle == DesignCanvasLifecycle::Open
                && state.timer.is_none()
                && state.announced > next_server.revision
            {
                effects.push(DesignCanvasSyncEffect::Refetch);
            }
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::SaveConflicted { doc } => {
            if state.server.is_none() {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let DesignCanvasSavePhase::Saving(save) =
                std::mem::replace(&mut state.save_phase, DesignCanvasSavePhase::Idle)
            else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let before = state.local.clone().unwrap_or_else(|| save.doc.clone());
            let Some(taken) = take_in_stored(&state, &doc, &before) else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let mut next_unsent = save.batch;
            next_unsent.extend(std::mem::take(&mut state.unsent));
            let next_local = replay_mutations(&taken.server, &next_unsent);
            state.server = Some(taken.server);
            state.local = Some(next_local.clone());
            state.history = taken.history;
            state.person_steps = taken.person_steps;
            state.unsettled = taken.unsettled;
            state.aiden_revisions = taken.aiden_revisions;
            prune_all_step_keys(&mut state, Some(&next_local));
            state.unsent = next_unsent;

            let mut effects = Vec::new();
            if !save.replayed {
                let next = start_save_transition(state, true, save.source, false, &mut effects);
                return DesignCanvasTransition { state: next, effects };
            }
            state.failed = true;
            if state.flush_queued_while_saving {
                let source = if state.lifecycle == DesignCanvasLifecycle::Closing {
                    DesignCanvasSaveSource::Close
                } else {
                    DesignCanvasSaveSource::Flush
                };
                let next = start_save_transition(state, false, source, true, &mut effects);
                return DesignCanvasTransition { state: next, effects };
            }
            if state.lifecycle == DesignCanvasLifecycle::Open && state.debounce_elapsed_while_saving {
                let next = start_save_transition(state, false, DesignCanvasSaveSource::Open, false, &mut effects);
                return DesignCanvasTransition { state: next, effects };
            }
            state.flush_queued_while_saving = false;
            state.debounce_elapsed_while_saving = false;
            if state.lifecycle == DesignCanvasLifecycle::Closing {
                state = schedule_closed_retry_if_remaining(state, &mut effects);
            }
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::SaveRefused => {
            if !state.save_phase.is_saving() {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            state.save_phase = DesignCanvasSavePhase::Idle;
            state.failed = true;
            state.failed_reason = Some(DesignCanvasSaveError::Refused);
            let mut effects = Vec::new();
            if !state.unsent.is_empty() {
                if state.flush_queued_while_saving || state.lifecycle == DesignCanvasLifecycle::Closing {
                    let source = if state.lifecycle == DesignCanvasLifecycle::Closing {
                        DesignCanvasSaveSource::Close
                    } else {
                        DesignCanvasSaveSource::Flush
                    };
                    let next = start_save_transition(state, false, source, true, &mut effects);
                    return DesignCanvasTransition { state: next, effects };
                }
                if state.lifecycle == DesignCanvasLifecycle::Open && state.debounce_elapsed_while_saving {
                    let next = start_save_transition(state, false, DesignCanvasSaveSource::Open, false, &mut effects);
                    return DesignCanvasTransition { state: next, effects };
                }
                state.flush_queued_while_saving = false;
                state.debounce_elapsed_while_saving = false;
                return DesignCanvasTransition { state, effects };
            }
            state.flush_queued_while_saving = false;
            state.debounce_elapsed_while_saving = false;
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::SaveMoved { workspace_id } => {
            if !state.save_phase.is_saving() {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let was_closing = state.lifecycle == DesignCanvasLifecycle::Closing;
            let mut effects = Vec::new();
            if state.timer.take().is_some() {
                effects.push(DesignCanvasSyncEffect::CancelTimer);
            }
            if was_closing {
                effects.push(DesignCanvasSyncEffect::Finish);
            } else {
                effects.push(DesignCanvasSyncEffect::Unsubscribe);
                effects.push(DesignCanvasSyncEffect::Finish);
                effects.push(DesignCanvasSyncEffect::Moved { workspace_id });
            }
            state.unsent.clear();
            state.save_phase = DesignCanvasSavePhase::Idle;
            state.failed = false;
            state.failed_reason = None;
            state.flush_queued_while_saving = false;
            state.debounce_elapsed_while_saving = false;
            state.lifecycle = DesignCanvasLifecycle::Moved;
            state.history = CanvasHistory::default();
            state.person_steps.clear();
            state.undone_routes.clear();
            state.redone_pages.clear();
            state.undone_cards.clear();
            state.unsettled = None;
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::SaveFailed => {
            let DesignCanvasSavePhase::Saving(save) =
                std::mem::replace(&mut state.save_phase, DesignCanvasSavePhase::Idle)
            else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let mut next_unsent = save.batch;
            next_unsent.extend(std::mem::take(&mut state.unsent));
            state.unsent = next_unsent;
            state.failed = true;
            state.failed_reason = Some(DesignCanvasSaveError::Error);
            let mut effects = Vec::new();
            if state.flush_queued_while_saving {
                let source = if state.lifecycle == DesignCanvasLifecycle::Closing {
                    DesignCanvasSaveSource::Close
                } else {
                    DesignCanvasSaveSource::Flush
                };
                let next = start_save_transition(state, false, source, true, &mut effects);
                return DesignCanvasTransition { state: next, effects };
            }
            if state.lifecycle == DesignCanvasLifecycle::Open && state.debounce_elapsed_while_saving {
                let next = start_save_transition(state, false, DesignCanvasSaveSource::Open, false, &mut effects);
                return DesignCanvasTransition { state: next, effects };
            }
            if state.lifecycle == DesignCanvasLifecycle::Closing {
                state.flush_queued_while_saving = false;
                state.debounce_elapsed_while_saving = false;
                let next = schedule_closed_retry_if_remaining(state, &mut effects);
                return DesignCanvasTransition { state: next, effects };
            }
            state.flush_queued_while_saving = false;
            state.debounce_elapsed_while_saving = false;
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::Announcement { revision, aiden_turn, step } => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            state.announced = state.announced.max(revision);
            let resolved_step = aiden_turn.or_else(|| step.map(|s| format!("{PERSON_STEP}{s}")));
            state.aiden_revisions.insert(revision, resolved_step);

            if let Some(server) = state.server.as_ref()
                && revision <= server.revision
            {
                if let Some(unsettled) = state.unsettled.take() {
                    let (h, ps) =
                        history_after(&unsettled.base, &unsettled.changes, &state.aiden_revisions, &state.person_steps);
                    state.history = h;
                    state.person_steps = ps;
                    state.unsettled = settle_unsettled_if_known(Some(unsettled), &state.aiden_revisions);
                }
                state.aiden_revisions =
                    forget_old_revisions(&state.aiden_revisions, state.unsettled.as_ref(), state.server.as_ref());
                return DesignCanvasTransition { state, effects: Vec::new() };
            }

            if state.server.is_none()
                || !state.unsent.is_empty()
                || state.save_phase.is_saving()
                || state.timer.is_some()
                || state.failed
            {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            DesignCanvasTransition { state, effects: vec![DesignCanvasSyncEffect::Refetch] }
        }

        DesignCanvasSyncEvent::RefetchSucceeded { doc } => {
            if state.lifecycle != DesignCanvasLifecycle::Open
                || !state.unsent.is_empty()
                || state.save_phase.is_saving()
                || state.failed
            {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let Some(server) = state.server.as_ref() else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            if doc.revision <= server.revision {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let before = state.local.clone().unwrap_or_else(|| server.clone());
            let Some(taken) = take_in_stored(&state, &doc, &before) else {
                return DesignCanvasTransition { state, effects: Vec::new() };
            };
            let mut effects = Vec::new();
            if state.announced > doc.revision {
                effects.push(DesignCanvasSyncEffect::Refetch);
            }
            state.server = Some(taken.server.clone());
            state.local = Some(taken.server.clone());
            state.history = taken.history;
            state.person_steps = taken.person_steps;
            state.unsettled = taken.unsettled;
            state.aiden_revisions = taken.aiden_revisions;
            prune_all_step_keys(&mut state, Some(&taken.server));
            DesignCanvasTransition { state, effects }
        }

        DesignCanvasSyncEvent::Dispose => {
            if state.lifecycle != DesignCanvasLifecycle::Open {
                return DesignCanvasTransition { state, effects: Vec::new() };
            }
            let mut effects = vec![DesignCanvasSyncEffect::Unsubscribe];
            state.lifecycle = DesignCanvasLifecycle::Closing;
            if state.timer.take().is_some() {
                effects.push(DesignCanvasSyncEffect::CancelTimer);
            }
            if state.save_phase.is_saving() {
                state.flush_queued_while_saving = true;
                state.debounce_elapsed_while_saving = false;
                return DesignCanvasTransition { state, effects };
            }
            if state.unsent.is_empty() || state.server.is_none() || state.local.is_none() {
                if state.local.is_some() && state.failed {
                    return DesignCanvasTransition { state, effects };
                }
                let done = finish_closed_session(state, &mut effects);
                return DesignCanvasTransition { state: done, effects };
            }
            let next = start_save_transition(state, false, DesignCanvasSaveSource::Close, true, &mut effects);
            DesignCanvasTransition { state: next, effects }
        }
    }
}

// Re-exported at top of module.

/// Incoming `designCanvas:updated` notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignCanvasUpdatedEvent {
    pub workspace_id: String,
    pub chat_id: String,
    pub revision: u64,
    pub aiden_turn: Option<String>,
    pub step: Option<String>,
}

/// Callback invoked when a mounted session learns its chat moved to another workspace (`onMoved`).
pub type OnMovedCallback = Box<dyn FnMut(&str)>;

struct ClosedRefusedEntry {
    bridge_id: u64,
    session_id: u64,
    server: DesignCanvas,
    local: DesignCanvas,
    history: CanvasHistory,
    announced: u64,
}

struct SyncSession {
    id: u64,
    bridge_id: u64,
    workspace_id: String,
    chat_id: String,
    mounted: bool,
    subscribed: bool,
    state: DesignCanvasSyncState,
    timer_due_ms: Option<(u64, DesignCanvasTimer)>,
    /// When the oldest edit that waits for the debounce is saved at the latest.
    save_deadline_ms: Option<u64>,
    in_flight_save: Option<(u64, u64)>,
    pending_flushes: Vec<u64>,
    on_moved: Option<OnMovedCallback>,
}

struct PendingSaveRequest {
    session_id: u64,
    doc: DesignCanvas,
}

struct PendingGetRequest {
    session_id: u64,
    is_refetch: bool,
    is_background_refused_check: bool,
    refused_server_revision: u64,
}

/// Full multi-session runtime for `useDesignCanvas` + `design-refused-store` + lifecycle guard.
///
/// Delegates every `get`, `save`, and `clearRefused` call to an injected [`DesignCanvasIpc`] port;
/// asynchronous replies are delivered back via [`Self::deliver_get_reply`] and
/// [`Self::deliver_save_reply`]. Never fabricates save successes or stores an implicit in-memory
/// canonical document.
pub struct DesignCanvasRuntime {
    ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
    pub now_ms: u64,
    next_session_id: u64,
    next_flush_id: u64,
    active_session: Option<u64>,
    sessions: BTreeMap<u64, SyncSession>,
    closed_refused: BTreeMap<String, ClosedRefusedEntry>,
    refused_workspaces: BTreeMap<String, BTreeSet<u64>>,
    guard_states: BTreeMap<u64, DesignCanvasGuardState>,
    pending_gets: BTreeMap<u64, PendingGetRequest>,
    pending_saves: BTreeMap<u64, PendingSaveRequest>,
    next_req_id: u64,
    flush_results: BTreeMap<u64, bool>,
}

impl DesignCanvasRuntime {
    /// Creates a new runtime backed by a shared [`DesignCanvasIpc`] transport.
    pub fn new(ipc: Rc<RefCell<dyn DesignCanvasIpc>>) -> Self {
        let next_req_id = ipc.borrow().first_request_id();
        Self {
            ipc,
            now_ms: 0,
            // A bridge that outlives its shells hands out fresh ranges, so sessions taken over from
            // a replaced shell keep their numbers.
            next_session_id: next_req_id,
            next_flush_id: 1,
            active_session: None,
            sessions: BTreeMap::new(),
            closed_refused: BTreeMap::new(),
            refused_workspaces: BTreeMap::new(),
            guard_states: BTreeMap::new(),
            pending_gets: BTreeMap::new(),
            pending_saves: BTreeMap::new(),
            next_req_id,
            flush_results: BTreeMap::new(),
        }
    }

    /// Creates a new runtime owning a boxed [`DesignCanvasIpc`] transport.
    pub fn from_boxed(ipc: Box<dyn DesignCanvasIpc>) -> Self {
        struct BoxedIpc(Box<dyn DesignCanvasIpc>);
        impl DesignCanvasIpc for BoxedIpc {
            fn bridge_id(&self) -> u64 {
                self.0.bridge_id()
            }
            fn get(&mut self, req_id: u64, chat_id: &str) -> IpcDispatch<Result<DesignCanvas, String>> {
                self.0.get(req_id, chat_id)
            }
            fn save(
                &mut self,
                req_id: u64,
                chat_id: &str,
                doc: &DesignCanvas,
                base_revision: u64,
                options: &DesignCanvasSaveOptions,
            ) -> IpcDispatch<DesignCanvasSaveReply> {
                self.0.save(req_id, chat_id, doc, base_revision, options)
            }
            fn clear_refused(&mut self, workspace_id: &str) {
                self.0.clear_refused(workspace_id);
            }
            fn get_kept_view(&mut self, chat_id: &str) -> Option<crate::canvas_shell::design_view::KeptDesignView> {
                self.0.get_kept_view(chat_id)
            }
            fn get_kept_view_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
            ) -> IpcDispatch<Option<crate::canvas_shell::design_view::KeptDesignView>> {
                self.0.get_kept_view_dispatch(req_id, chat_id)
            }
            fn report_view(&mut self, report: &crate::canvas_shell::design_view::DesignViewReport) {
                self.0.report_view(report);
            }
            fn request_grant(&mut self, generation: u64, chat_id: &str) -> IpcDispatch<GrantReply> {
                self.0.request_grant(generation, chat_id)
            }
            fn watch_files(&mut self, chat_id: &str, paths: &[String]) {
                self.0.watch_files(chat_id, paths);
            }
            fn pick_file(&mut self, chat_id: &str, kind: &str) -> PickFileReply {
                self.0.pick_file(chat_id, kind)
            }
            fn pick_file_dispatch(&mut self, req_id: u64, chat_id: &str, kind: &str) -> IpcDispatch<PickFileReply> {
                self.0.pick_file_dispatch(req_id, chat_id, kind)
            }
            fn edit_page_text(&mut self, chat_id: &str, frame_id: &str) {
                self.0.edit_page_text(chat_id, frame_id);
            }
            fn edit_page_text_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
                changes: &[aiden_design_core::text_edit::DesignTextChange],
                stamp: Option<&str>,
            ) -> IpcDispatch<Result<(), String>> {
                self.0.edit_page_text_dispatch(req_id, chat_id, frame_id, changes, stamp)
            }
            fn load_artifact(&mut self, chat_id: &str, media_id: &str) -> Option<ArtifactSrcReply> {
                self.0.load_artifact(chat_id, media_id)
            }
            fn load_artifact_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                media_id: &str,
            ) -> IpcDispatch<Option<ArtifactSrcReply>> {
                self.0.load_artifact_dispatch(req_id, chat_id, media_id)
            }
            fn capture_rect(&mut self, req_id: u64, x: f64, y: f64, w: f64, h: f64) -> IpcDispatch<Option<String>> {
                self.0.capture_rect(req_id, x, y, w, h)
            }
            fn answer_snapshot(&mut self, request_id: &str, data_url: Option<String>) {
                self.0.answer_snapshot(request_id, data_url);
            }
            fn copy_image(&mut self, x: f64, y: f64, w: f64, h: f64, capturing_chrome: bool) -> CopyImageReply {
                self.0.copy_image(x, y, w, h, capturing_chrome)
            }
            fn copy_image_dispatch(
                &mut self,
                req_id: u64,
                x: f64,
                y: f64,
                w: f64,
                h: f64,
                capturing_chrome: bool,
            ) -> IpcDispatch<CopyImageReply> {
                self.0.copy_image_dispatch(req_id, x, y, w, h, capturing_chrome)
            }
            fn apps_snapshot(&self) -> aiden_design_core::design_app::DesignAppsSnapshot {
                self.0.apps_snapshot()
            }
            fn board_running(&self, app_root: &str) -> bool {
                self.0.board_running(app_root)
            }
            fn board_snapshot(
                &self,
                app_root: &str,
            ) -> Option<aiden_design_canvas::components::common::DesignBoardSnapshot> {
                self.0.board_snapshot(app_root)
            }
            fn start_board(&mut self, chat_id: &str, app_root: &str) {
                self.0.start_board(chat_id, app_root);
            }
            fn start_app(&mut self, chat_id: &str, app_root: &str) {
                self.0.start_app(chat_id, app_root);
            }
            fn retry_app(&mut self, chat_id: &str, app_root: &str) {
                self.0.retry_app(chat_id, app_root);
            }
            fn app_frame_mount(&mut self, chat_id: &str, frame_id: &str) -> Option<AppFrameMountReply> {
                self.0.app_frame_mount(chat_id, frame_id)
            }
            fn app_frame_mount_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
            ) -> IpcDispatch<Option<AppFrameMountReply>> {
                self.0.app_frame_mount_dispatch(req_id, chat_id, frame_id)
            }
            fn app_frame_mount_tokened(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
                mount_token: &str,
            ) -> IpcDispatch<DesignAppFrameMountResult> {
                self.0.app_frame_mount_tokened(req_id, chat_id, frame_id, mount_token)
            }
            fn app_routes(
                &mut self,
                req_id: u64,
                chat_id: &str,
                app_root: Option<&str>,
            ) -> IpcDispatch<AppRoutesAnswer> {
                self.0.app_routes(req_id, chat_id, app_root)
            }
            fn place_app_route(
                &mut self,
                req_id: u64,
                chat_id: &str,
                request: &AppRoutePlaceRequest,
            ) -> IpcDispatch<AppRoutePlaceAnswer> {
                self.0.place_app_route(req_id, chat_id, request)
            }
            fn app_page_variant(&mut self, chat_id: &str, frame_id: &str) -> AppPageVariantReply {
                self.0.app_page_variant(chat_id, frame_id)
            }
            fn app_page_variant_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
            ) -> IpcDispatch<AppPageVariantReply> {
                self.0.app_page_variant_dispatch(req_id, chat_id, frame_id)
            }
            fn add_app_view(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
                size: crate::app_actions::app_page_actions::AppViewSize,
            ) -> IpcDispatch<crate::app_actions::app_page_actions::AddAppViewReply> {
                self.0.add_app_view(req_id, chat_id, frame_id, size)
            }
            fn app_page_trash(&mut self, req_id: u64, chat_id: &str, frame_id: &str) -> IpcDispatch<AppPageTrashReply> {
                self.0.app_page_trash(req_id, chat_id, frame_id)
            }
            fn app_adopt_plan(&mut self, chat_id: &str, frame_id: &str) -> Option<AdoptPlan> {
                self.0.app_adopt_plan(chat_id, frame_id)
            }
            fn app_adopt_plan_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
            ) -> IpcDispatch<Option<AdoptPlan>> {
                self.0.app_adopt_plan_dispatch(req_id, chat_id, frame_id)
            }
            fn app_adopt(&mut self, req_id: u64, chat_id: &str, frame_id: &str) -> IpcDispatch<AppAdoptReply> {
                self.0.app_adopt(req_id, chat_id, frame_id)
            }
            fn app_adopt_plan_answer(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
            ) -> IpcDispatch<Option<DesignAdoptPlanReply>> {
                self.0.app_adopt_plan_answer(req_id, chat_id, frame_id)
            }
            fn app_adopt_exec(&mut self, req_id: u64, request: &AdoptExecuteRequest) -> IpcDispatch<DesignAdoptResult> {
                self.0.app_adopt_exec(req_id, request)
            }
            fn design_system(&mut self, chat_id: &str, app_root: &str) -> Option<DesignSystemPayload> {
                self.0.design_system(chat_id, app_root)
            }
            fn design_system_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                app_root: &str,
            ) -> IpcDispatch<Option<DesignSystemPayload>> {
                self.0.design_system_dispatch(req_id, chat_id, app_root)
            }
            fn styles_watch(
                &mut self,
                chat_id: &str,
                seq: u64,
                app_roots: &[String],
            ) -> crate::frame_helpers::styles_frame_data::StylesWatchAnswer {
                self.0.styles_watch(chat_id, seq, app_roots)
            }
            fn styles_watch_dispatch(
                &mut self,
                chat_id: &str,
                seq: u64,
                app_roots: &[String],
            ) -> IpcDispatch<crate::frame_helpers::styles_frame_data::StylesWatchAnswer> {
                self.0.styles_watch_dispatch(chat_id, seq, app_roots)
            }
            fn place_styles(
                &mut self,
                req_id: u64,
                chat_id: &str,
                app_root: &str,
                page_id: &str,
            ) -> IpcDispatch<PlaceStylesReply> {
                self.0.place_styles(req_id, chat_id, app_root, page_id)
            }
            fn place_components(
                &mut self,
                chat_id: &str,
                app_root: &str,
                component_file: &str,
                export_name: Option<&str>,
            ) -> PlaceComponentsReply {
                self.0.place_components(chat_id, app_root, component_file, export_name)
            }
            fn place_components_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                app_root: &str,
                component_file: &str,
                export_name: Option<&str>,
            ) -> IpcDispatch<PlaceComponentsReply> {
                self.0.place_components_dispatch(req_id, chat_id, app_root, component_file, export_name)
            }
            fn read_source(&mut self, chat_id: &str, frame_id: &str) -> FrameSourceReply {
                self.0.read_source(chat_id, frame_id)
            }
            fn read_image_dispatch(&mut self, req_id: u64, src: &str) -> IpcDispatch<Option<String>> {
                self.0.read_image_dispatch(req_id, src)
            }
            fn read_source_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
            ) -> IpcDispatch<FrameSourceReply> {
                self.0.read_source_dispatch(req_id, chat_id, frame_id)
            }
            fn element_source_dispatch(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
                path: &str,
                line: Option<i64>,
                base: Option<&str>,
            ) -> IpcDispatch<Option<crate::inspect::chips::ResolvedSource>> {
                self.0.element_source_dispatch(req_id, chat_id, frame_id, path, line, base)
            }
            fn download(
                &mut self,
                chat_id: &str,
                frame_id: &str,
                format: aiden_design_core::frame_export::DesignExportFormat,
            ) {
                self.0.download(chat_id, frame_id, format);
            }
            fn write_clipboard(&mut self, text: &str) {
                self.0.write_clipboard(text);
            }
            fn open_in_browser(&mut self, url: &str) {
                self.0.open_in_browser(url);
            }
            fn post_frame_command(&mut self, frame_id: &str, payload: aiden_json::Value, origin: Option<&str>) {
                self.0.post_frame_command(frame_id, payload, origin);
            }
            fn report_frame_error(&mut self, report: &aiden_design_core::app_frame_errors::AppFrameErrorReport) {
                self.0.report_frame_error(report);
            }
            fn tweak_action(&mut self, chat_id: &str, frame_id: &str, action_id: &str) -> bool {
                self.0.tweak_action(chat_id, frame_id, action_id)
            }
            fn bake_design_tweaks(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
                values: &aiden_design_core::tweaks::DesignTweakValues,
            ) -> IpcDispatch<BakeTweaksReply> {
                self.0.bake_design_tweaks(req_id, chat_id, frame_id, values)
            }
            fn undo_bake_design_tweaks(
                &mut self,
                req_id: u64,
                chat_id: &str,
                frame_id: &str,
                undo_id: &str,
            ) -> IpcDispatch<UndoBakeTweaksReply> {
                self.0.undo_bake_design_tweaks(req_id, chat_id, frame_id, undo_id)
            }
            fn measure_font(&mut self, font: &str, text: &str) -> Result<f64, String> {
                self.0.measure_font(font, text)
            }
            fn report_drift_checked(&mut self, chat_id: &str, count: usize) {
                self.0.report_drift_checked(chat_id, count);
            }
            fn report_point_used(&mut self, kind: &str) {
                self.0.report_point_used(kind);
            }
            fn set_design_mode(&mut self, enabled: bool) {
                self.0.set_design_mode(enabled);
            }
            fn send_chat_message(&mut self, chat_id: &str) {
                self.0.send_chat_message(chat_id);
            }
            fn on_chat_find(&mut self, command: &str) {
                self.0.on_chat_find(command);
            }
            fn download_backup(&mut self, json: &str) {
                self.0.download_backup(json);
            }
        }
        Self::new(Rc::new(RefCell::new(BoxedIpc(ipc))))
    }

    /// Shared handle to the runtime's [`DesignCanvasIpc`] transport.
    pub fn ipc(&self) -> &Rc<RefCell<dyn DesignCanvasIpc>> {
        &self.ipc
    }

    /// The open canvas session: a canvas that loads again is a new one.
    #[must_use]
    pub fn active_session_id(&self) -> Option<u64> {
        self.active_session
    }

    /// Current IPC bridge generation reported by the transport.
    pub fn bridge_id(&self) -> u64 {
        self.ipc.borrow().bridge_id()
    }

    /// Mounts a `useDesignCanvas(workspace_id, chat_id)` hook instance.
    pub fn mount(&mut self, workspace_id: &str, chat_id: &str) -> u64 {
        self.mount_with_on_moved(workspace_id, chat_id, None)
    }

    /// Mounts a session with an optional `onMoved(workspace_id)` callback.
    pub fn mount_with_on_moved(&mut self, workspace_id: &str, chat_id: &str, on_moved: Option<OnMovedCallback>) -> u64 {
        if let Some(prev_id) = self.active_session.take() {
            self.unmount_session(prev_id);
        }
        let bridge_id = self.bridge_id();
        let id = self.next_session_id;
        self.next_session_id += 1;
        let session = SyncSession {
            id,
            bridge_id,
            workspace_id: workspace_id.to_owned(),
            chat_id: chat_id.to_owned(),
            mounted: true,
            subscribed: true,
            state: create_initial_design_canvas_sync_state(),
            timer_due_ms: None,
            save_deadline_ms: None,
            in_flight_save: None,
            pending_flushes: Vec::new(),
            on_moved,
        };
        self.sessions.insert(id, session);
        self.active_session = Some(id);

        // Check stashed closed refusal for this workspace.
        let stashed = self.closed_refused.remove(workspace_id);
        if let Some(entry) = stashed {
            if entry.bridge_id != bridge_id {
                self.release_closed_refusal_session(entry.session_id);
                self.start_get(id, false, false, 0);
            } else {
                let server_rev = entry.server.revision;
                self.dispatch_session(
                    id,
                    DesignCanvasSyncEvent::RestoreRefused {
                        server: entry.server,
                        local: entry.local,
                        history: entry.history,
                        announced: entry.announced,
                    },
                );
                self.release_closed_refusal_session(entry.session_id);
                self.start_get(id, false, true, server_rev);
            }
        } else {
            self.start_get(id, false, false, 0);
        }
        id
    }

    /// Takes over the closed canvases of the shell this one replaces: their saves on the wire,
    /// their retries and their refused edits belong to the window, not to one open canvas. The
    /// canvas open here gets its workspace's refused edits back.
    ///
    /// Both runtimes must count from their own [`DesignCanvasIpc::first_request_id`] range.
    pub fn take_over_closed(&mut self, previous: &mut Self) {
        previous.unmount();
        for (id, mut session) in std::mem::take(&mut previous.sessions) {
            let held = previous.guard_states.contains_key(&id)
                || session.timer_due_ms.is_some()
                || previous.pending_saves.values().any(|save| save.session_id == id);
            if !held || self.sessions.contains_key(&id) {
                continue;
            }
            if let Some((due, _)) = session.timer_due_ms.as_mut() {
                *due = self.now_ms.saturating_add(due.saturating_sub(previous.now_ms));
            }
            session.save_deadline_ms = None;
            self.sessions.insert(id, session);
        }
        self.guard_states.append(&mut previous.guard_states);
        self.pending_saves.append(&mut previous.pending_saves);
        self.pending_gets.append(&mut previous.pending_gets);
        for (workspace, mut sessions) in std::mem::take(&mut previous.refused_workspaces) {
            self.refused_workspaces.entry(workspace).or_default().append(&mut sessions);
        }
        self.closed_refused.append(&mut previous.closed_refused);

        let Some(active) = self.active_session else { return };
        let Some(workspace) = self.sessions.get(&active).map(|session| session.workspace_id.clone()) else { return };
        let Some(entry) = self.closed_refused.remove(&workspace) else { return };
        if entry.bridge_id != self.bridge_id() {
            self.release_closed_refusal_session(entry.session_id);
            return;
        }
        let server_revision = entry.server.revision;
        for get in self.pending_gets.values_mut().filter(|get| get.session_id == active) {
            get.is_background_refused_check = true;
            get.refused_server_revision = server_revision;
        }
        self.dispatch_session(
            active,
            DesignCanvasSyncEvent::RestoreRefused {
                server: entry.server,
                local: entry.local,
                history: entry.history,
                announced: entry.announced,
            },
        );
        self.release_closed_refusal_session(entry.session_id);
    }

    /// Updates `onMoved` callback without restarting the active session.
    pub fn set_on_moved(&mut self, on_moved: Option<OnMovedCallback>) {
        if let Some(id) = self.active_session
            && let Some(session) = self.sessions.get_mut(&id)
        {
            session.on_moved = on_moved;
        }
    }

    /// Unmounts the currently mounted session.
    pub fn unmount(&mut self) {
        if let Some(id) = self.active_session.take() {
            self.unmount_session(id);
        }
    }

    fn unmount_session(&mut self, id: u64) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.mounted = false;
        }
        self.dispatch_session(id, DesignCanvasSyncEvent::Dispose);
    }

    /// Current UI view of the active mounted session (or default loading view if unmounted).
    pub fn view(&self) -> DesignCanvasSyncView {
        self.active_session.and_then(|id| self.sessions.get(&id)).map_or_else(
            || select_design_canvas_view(&create_initial_design_canvas_sync_state()),
            |s| select_design_canvas_view(&s.state),
        )
    }

    /// Whether the app close guard marks `"design"` dirty.
    pub fn design_dirty(&self) -> bool {
        self.guard_states.values().any(|g| g.dirty)
    }

    /// Whether any session is currently saving.
    pub fn design_saving(&self) -> bool {
        self.guard_states.values().any(|g| g.saving)
    }

    /// When the oldest save on its way was sent (`in_flight_save`: the request and its time).
    pub(super) fn save_began_ms(&self) -> Option<u64> {
        self.sessions.values().filter_map(|s| s.in_flight_save.map(|(_, at)| at)).min()
    }

    /// Whether `workspace_id` has an active or stashed refused canvas (`hasRefusedDesignCanvas`).
    pub fn has_refused_design_canvas(&self, workspace_id: &str) -> bool {
        self.refused_workspaces.get(workspace_id).is_some_and(|set| !set.is_empty())
    }

    /// Applies an edit on the active mounted session (`controller.change`).
    pub fn change(&mut self, mutate: CanvasMutation, record_history: bool) {
        if let Some(id) = self.active_session {
            self.dispatch_session(id, DesignCanvasSyncEvent::Change { mutate, record_history });
        }
    }

    /// Runs `controller.undo()`.
    pub fn undo(&mut self) {
        if let Some(id) = self.active_session {
            self.dispatch_session(id, DesignCanvasSyncEvent::Undo);
        }
    }

    /// Runs `controller.redo()`.
    pub fn redo(&mut self) {
        if let Some(id) = self.active_session {
            self.dispatch_session(id, DesignCanvasSyncEvent::Redo);
        }
    }

    /// Runs `controller.discard()`.
    pub fn discard(&mut self) {
        if let Some(id) = self.active_session {
            self.dispatch_session(id, DesignCanvasSyncEvent::DiscardLocal);
        }
    }

    /// Returns the history entry identity pushed by `person:<step>` (`controller.stepEntry`).
    pub fn step_entry(&self, step: &str) -> Option<HistoryEntryId> {
        let session = self.sessions.get(&self.active_session?)?;
        let key = format!("{PERSON_STEP}{step}");
        session.state.history.step_entry(&session.state.person_steps, &key)
    }

    /// Active session's canonical [`CanvasHistory`] and person-step map.
    pub fn active_history(&self) -> Option<(&CanvasHistory, &BTreeMap<String, HistoryEntryId>)> {
        let session = self.sessions.get(&self.active_session?)?;
        Some((&session.state.history, &session.state.person_steps))
    }

    /// The active history with its person steps under their plain names, as [`Self::step_entry`]
    /// takes them.
    pub fn named_history(&self) -> Option<(CanvasHistory, BTreeMap<String, HistoryEntryId>)> {
        let (history, steps) = self.active_history()?;
        let named = steps.iter().map(|(key, id)| (key.strip_prefix(PERSON_STEP).unwrap_or(key).to_owned(), *id));
        Some((history.clone(), named.collect()))
    }

    /// Undoes only if `entry` is currently on top of the active session's history (`controller.undoIfTop`).
    pub fn undo_if_top(&mut self, entry: HistoryEntryId) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        let Some(session) = self.sessions.get(&id) else {
            return false;
        };
        if session.state.lifecycle != DesignCanvasLifecycle::Open || session.state.history.top_id() != Some(entry) {
            return false;
        }
        let before_len = session.state.history.past.len();
        self.dispatch_session(id, DesignCanvasSyncEvent::Undo);
        self.sessions.get(&id).is_some_and(|s| s.state.history.past.len() != before_len)
    }

    /// Starts `controller.flush()` and returns a flush handle id (already settled if no save is pending).
    #[must_use]
    pub fn flush(&mut self) -> u64 {
        let fid = self.next_flush_id;
        self.next_flush_id += 1;
        let Some(id) = self.active_session else {
            self.flush_results.insert(fid, false);
            return fid;
        };
        if let Some(session) = self.sessions.get_mut(&id) {
            session.pending_flushes.push(fid);
        }
        self.dispatch_session(id, DesignCanvasSyncEvent::FlushRequested);
        self.settle_session_flushes(id);
        fid
    }

    /// Synchronous flush result once the flush has settled (`None` while a save is still in flight).
    #[must_use]
    pub fn flush_result(&self, fid: u64) -> Option<bool> {
        self.flush_results.get(&fid).copied()
    }

    /// Runs `window.__aidenFlushPendingSaves()` across every live and closing session.
    pub fn flush_all_pending_saves(&mut self) {
        let ids: Vec<u64> = self
            .sessions
            .iter()
            .filter(|(_, s)| {
                !matches!(s.state.lifecycle, DesignCanvasLifecycle::Disposed | DesignCanvasLifecycle::Moved)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.dispatch_session(id, DesignCanvasSyncEvent::FlushRequested);
        }
    }

    /// Delivers a `designCanvas:updated` notification to all subscribed sessions.
    pub fn emit_updated(&mut self, update: DesignCanvasUpdatedEvent) {
        let targets: Vec<(u64, bool)> = self
            .sessions
            .values()
            .filter(|s| s.subscribed && s.workspace_id == update.workspace_id)
            .map(|s| (s.id, s.chat_id == update.chat_id))
            .collect();
        for (sid, own) in targets {
            self.dispatch_session(
                sid,
                DesignCanvasSyncEvent::Announcement {
                    revision: update.revision,
                    aiden_turn: if own { update.aiden_turn.clone() } else { None },
                    step: if own { update.step.clone() } else { None },
                },
            );
        }
    }

    /// Delivers an asynchronous `designCanvas:get` reply for `req_id`.
    pub fn deliver_get_reply(&mut self, req_id: u64, result: Result<DesignCanvas, String>) {
        if let Some(req) = self.pending_gets.remove(&req_id) {
            self.complete_get(req, result);
        }
    }

    /// Delivers an asynchronous `designCanvas:save` reply for `req_id`.
    pub fn deliver_save_reply(&mut self, req_id: u64, reply: DesignCanvasSaveReply) {
        if let Some(req) = self.pending_saves.remove(&req_id) {
            self.complete_save(req, reply);
        }
    }

    /// When the next debounce/closed-retry timer is due, for a host that arms a wake.
    pub fn next_timer_due_ms(&self) -> Option<u64> {
        self.sessions.values().filter_map(|s| s.timer_due_ms.map(|(due, _)| due)).min()
    }

    /// Advances the clock by `ms` and fires any due debounce/closed-retry timers in order.
    pub fn tick(&mut self, ms: u64) {
        let target = self.now_ms.saturating_add(ms);
        loop {
            let next_due = self
                .sessions
                .values()
                .filter_map(|s| s.timer_due_ms.map(|(due, timer)| (due, s.id, timer)))
                .filter(|(due, _, _)| *due <= target)
                .min_by_key(|(due, sid, _)| (*due, *sid));
            let Some((due, sid, timer)) = next_due else {
                break;
            };
            self.now_ms = due;
            if let Some(session) = self.sessions.get_mut(&sid) {
                session.timer_due_ms = None;
                session.save_deadline_ms = None;
            }
            let event = match timer {
                DesignCanvasTimer::Debounce { .. } => DesignCanvasSyncEvent::DebounceFired,
                DesignCanvasTimer::ClosedRetry { .. } => DesignCanvasSyncEvent::ClosedRetryFired,
            };
            self.dispatch_session(sid, event);
        }
        self.now_ms = target;
    }

    fn dispatch_session(&mut self, sid: u64, event: DesignCanvasSyncEvent) {
        let Some(session) = self.sessions.get_mut(&sid) else {
            return;
        };
        let state = std::mem::replace(&mut session.state, create_initial_design_canvas_sync_state());
        let transition = reduce_design_canvas_sync(state, event);
        session.state = transition.state;

        // Report close guard.
        let next_guard = select_design_canvas_guard(&session.state);
        if next_guard.dirty || next_guard.saving {
            self.guard_states.insert(sid, next_guard);
        } else {
            self.guard_states.remove(&sid);
        }

        // Sync refused workspace registry.
        let workspace_id = session.workspace_id.clone();
        let is_refused =
            !matches!(session.state.lifecycle, DesignCanvasLifecycle::Disposed | DesignCanvasLifecycle::Moved)
                && session.state.local.is_some()
                && session.state.failed
                && session.state.failed_reason == Some(DesignCanvasSaveError::Refused);

        if is_refused {
            self.refused_workspaces.entry(workspace_id.clone()).or_default().insert(sid);
        } else {
            self.clear_refusal_entry(&workspace_id, sid);
        }

        // Stash closed refused session for handoff across chats/mounts.
        let stash_entry = self.sessions.get(&sid).and_then(|session| {
            if session.state.lifecycle == DesignCanvasLifecycle::Closing
                && let (Some(server), Some(local)) = (session.state.server.as_ref(), session.state.local.as_ref())
                && session.state.failed
                && session.state.failed_reason == Some(DesignCanvasSaveError::Refused)
                && session.state.unsent.is_empty()
                && !session.state.save_phase.is_saving()
            {
                Some(ClosedRefusedEntry {
                    bridge_id: session.bridge_id,
                    session_id: sid,
                    server: server.clone(),
                    local: local.clone(),
                    history: session.state.history.clone(),
                    announced: session.state.announced,
                })
            } else {
                None
            }
        });
        if let Some(entry) = stash_entry {
            let prev_sid = self.closed_refused.get(&workspace_id).map(|e| e.session_id);
            if let Some(old_sid) = prev_sid
                && old_sid != sid
            {
                self.release_closed_refusal_session(old_sid);
            }
            self.closed_refused.insert(workspace_id.clone(), entry);
        }

        for effect in transition.effects {
            self.run_effect(sid, effect);
        }
        self.settle_session_flushes(sid);
    }

    fn run_effect(&mut self, sid: u64, effect: DesignCanvasSyncEffect) {
        match effect {
            DesignCanvasSyncEffect::ScheduleTimer { timer } => {
                if let Some(session) = self.sessions.get_mut(&sid) {
                    let mut due = self.now_ms.saturating_add(timer.delay_ms());
                    if matches!(timer, DesignCanvasTimer::Debounce { .. }) {
                        let latest = self.now_ms.saturating_add(DESIGN_CANVAS_SAVE_LONGEST_WAIT_MS);
                        due = due.min(*session.save_deadline_ms.get_or_insert(latest));
                    }
                    session.timer_due_ms = Some((due, timer));
                }
            }
            DesignCanvasSyncEffect::CancelTimer => {
                if let Some(session) = self.sessions.get_mut(&sid) {
                    session.timer_due_ms = None;
                    session.save_deadline_ms = None;
                }
            }
            DesignCanvasSyncEffect::StartSave { doc, base_revision, undone, redone, undone_cards } => {
                self.start_save(sid, doc, base_revision, undone, redone, undone_cards);
            }
            DesignCanvasSyncEffect::Refetch => {
                self.start_get(sid, true, false, 0);
            }
            DesignCanvasSyncEffect::Unsubscribe => {
                if let Some(session) = self.sessions.get_mut(&sid) {
                    session.subscribed = false;
                }
            }
            DesignCanvasSyncEffect::Moved { workspace_id } => {
                if let Some(session) = self.sessions.get_mut(&sid)
                    && session.mounted
                    && let Some(cb) = session.on_moved.as_mut()
                {
                    cb(&workspace_id);
                }
            }
            DesignCanvasSyncEffect::Finish => {
                let workspace_id = self.sessions.get(&sid).map(|s| s.workspace_id.clone());
                if let Some(session) = self.sessions.get_mut(&sid) {
                    session.timer_due_ms = None;
                }
                if let Some(ws) = workspace_id {
                    self.clear_refusal_entry(&ws, sid);
                }
                self.guard_states.remove(&sid);
            }
        }
    }

    fn clear_refusal_entry(&mut self, workspace_id: &str, sid: u64) {
        let mut removed = false;
        let mut became_empty = false;
        if let Some(set) = self.refused_workspaces.get_mut(workspace_id) {
            removed = set.remove(&sid);
            became_empty = set.is_empty();
        }
        if became_empty {
            self.refused_workspaces.remove(workspace_id);
            if removed {
                self.ipc.borrow_mut().clear_refused(workspace_id);
            }
        }
    }

    fn release_closed_refusal_session(&mut self, sid: u64) {
        let ws = self.sessions.get(&sid).map(|s| s.workspace_id.clone());
        if let Some(ws_id) = ws.as_deref() {
            if self.closed_refused.get(ws_id).is_some_and(|e| e.session_id == sid) {
                self.closed_refused.remove(ws_id);
            }
            self.clear_refusal_entry(ws_id, sid);
        }
        if let Some(session) = self.sessions.get_mut(&sid) {
            session.subscribed = false;
            session.timer_due_ms = None;
            session.state.lifecycle = DesignCanvasLifecycle::Disposed;
        }
        self.guard_states.remove(&sid);
    }

    fn start_get(&mut self, sid: u64, is_refetch: bool, is_bg_check: bool, refused_server_rev: u64) {
        let Some(chat_id) = self.sessions.get(&sid).map(|s| s.chat_id.clone()) else {
            return;
        };
        let req_id = self.next_req_id;
        self.next_req_id += 1;
        let req = PendingGetRequest {
            session_id: sid,
            is_refetch,
            is_background_refused_check: is_bg_check,
            refused_server_revision: refused_server_rev,
        };
        let dispatch = self.ipc.borrow_mut().get(req_id, &chat_id);
        match dispatch {
            IpcDispatch::Ready(result) => self.complete_get(req, result),
            IpcDispatch::Pending => {
                self.pending_gets.insert(req_id, req);
            }
        }
    }

    fn complete_get(&mut self, req: PendingGetRequest, result: Result<DesignCanvas, String>) {
        if req.is_background_refused_check {
            if let Ok(latest) = result
                && latest.revision > req.refused_server_revision
            {
                self.dispatch_session(
                    req.session_id,
                    DesignCanvasSyncEvent::Announcement { revision: latest.revision, aiden_turn: None, step: None },
                );
            }
            return;
        }
        if req.is_refetch {
            if let Ok(doc) = result {
                self.dispatch_session(req.session_id, DesignCanvasSyncEvent::RefetchSucceeded { doc });
            }
            return;
        }
        match result {
            Ok(doc) => self.dispatch_session(req.session_id, DesignCanvasSyncEvent::LoadSucceeded { doc }),
            Err(_) => self.dispatch_session(req.session_id, DesignCanvasSyncEvent::LoadFailed),
        }
    }

    fn start_save(
        &mut self,
        sid: u64,
        doc: DesignCanvas,
        base_revision: u64,
        undone: Vec<String>,
        redone: Vec<String>,
        undone_cards: Vec<String>,
    ) {
        let Some((workspace_id, chat_id)) =
            self.sessions.get(&sid).map(|s| (s.workspace_id.clone(), s.chat_id.clone()))
        else {
            return;
        };
        let options = DesignCanvasSaveOptions {
            workspace_id,
            undone_routes: (!undone.is_empty()).then_some(undone),
            redone_routes: (!redone.is_empty()).then_some(redone),
            undone_cards: (!undone_cards.is_empty()).then_some(undone_cards),
        };
        let req_id = self.next_req_id;
        self.next_req_id += 1;
        if let Some(session) = self.sessions.get_mut(&sid) {
            session.in_flight_save = Some((req_id, self.now_ms));
        }
        let req = PendingSaveRequest { session_id: sid, doc: doc.clone() };
        let dispatch = self.ipc.borrow_mut().save(req_id, &chat_id, &doc, base_revision, &options);
        match dispatch {
            IpcDispatch::Ready(reply) => self.complete_save(req, reply),
            IpcDispatch::Pending => {
                self.pending_saves.insert(req_id, req);
            }
        }
    }

    fn complete_save(&mut self, req: PendingSaveRequest, reply: DesignCanvasSaveReply) {
        if let Some(session) = self.sessions.get_mut(&req.session_id) {
            session.in_flight_save = None;
        }
        let event = match reply {
            DesignCanvasSaveReply::Ok { revision, chat_pages, named_for } => {
                let stored_claims = if chat_pages.is_some() || named_for.is_some() {
                    let cp = chat_pages
                        .unwrap_or_else(|| req.doc.chat_pages.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
                    let nf = named_for.unwrap_or_else(|| {
                        req.doc
                            .pages
                            .iter()
                            .filter_map(|p| p.named_for.as_ref().map(|nf| (p.id.clone(), nf.clone())))
                            .collect()
                    });
                    Some(DesignCanvasStoredClaims { chat_pages: cp, named_for: nf })
                } else {
                    None
                };
                DesignCanvasSyncEvent::SaveSucceeded { revision, stored_claims }
            }
            DesignCanvasSaveReply::Conflict { doc } => DesignCanvasSyncEvent::SaveConflicted { doc },
            DesignCanvasSaveReply::Moved { workspace_id } => DesignCanvasSyncEvent::SaveMoved { workspace_id },
            DesignCanvasSaveReply::Invalid { .. } => DesignCanvasSyncEvent::SaveRefused,
            DesignCanvasSaveReply::TransportError { .. } => DesignCanvasSyncEvent::SaveFailed,
        };
        self.dispatch_session(req.session_id, event);
    }

    fn settle_session_flushes(&mut self, sid: u64) {
        let Some(session) = self.sessions.get_mut(&sid) else { return };
        if session.in_flight_save.is_some() || session.state.save_phase.is_saving() {
            return;
        }
        let complete = is_design_canvas_flush_complete(&session.state);
        for fid in session.pending_flushes.drain(..) {
            self.flush_results.insert(fid, complete);
        }
    }
}

/// Minimal themed Rune view for mounting [`DesignCanvasRuntime`] in `aiden_rune_test::Harness`.
///
/// Accepts host-provided [`Pal`] and [`Type`] tokens rather than defaulting appearance.
pub fn design_canvas_sync_probe(state: &DesignCanvasRuntime, pal: &Pal, ty: &Type) -> El {
    let view = state.view();
    let count = view.doc.as_ref().map_or(0, |d| d.frames.len());
    el().key("design-canvas-sync-probe")
        .role("region")
        .label("Design canvas sync probe")
        .fill(pal.window_base)
        .w_full()
        .h_full()
        .child(text(format!("status:{:?} frames:{count}", view.status)).font(ty.small).color(pal.text))
}
