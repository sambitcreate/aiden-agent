//! The snapshot authority half of `renderer/lib/subagent-view-state.ts` (the status words,
//! elapsed time and roster views live in [`crate::subagent_view`]).
//!
//! The React module keeps a `WeakSet` of snapshots it already validated and freezes them. Here a
//! [`ValidatedSubagentSnapshot`] is that membership: it can only be made by validating (the same
//! `parseSubagentRunSnapshot` the renderer runs), it is immutable and shared, and a plain
//! [`SubagentRunSnapshot`] passed as a [`SubagentSnapshotArg::Unchecked`] — a spread clone in
//! React — is validated again.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ops::Deref;
use std::sync::Arc;

use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::wire::{
    SubagentMessageReferenceV1, SubagentRunSnapshot, SubagentRunState, SubagentRunStateV2,
    adapt_subagent_run_snapshot_v2_to_v1, parse_subagent_message_reference_v1, parse_subagent_run_snapshot,
    parsed_subagent_run_snapshot_update_is_monotonic,
};

use crate::subagent_view::{
    SnapshotFields, SubagentRunView, SubagentViewState, format_subagent_elapsed, snapshot_fields,
};

thread_local! {
    static VALIDATIONS: Cell<u64> = const { Cell::new(0) };
}

/// How many snapshots this thread has validated (the React test counts `taskPreview` reads).
pub fn subagent_view_snapshot_validations() -> u64 {
    VALIDATIONS.with(Cell::get)
}

/// A snapshot the view layer validated: shared and immutable (`freezeValidatedSnapshot`).
#[derive(Debug, Clone)]
pub struct ValidatedSubagentSnapshot(Arc<SubagentRunSnapshot>);

impl PartialEq for ValidatedSubagentSnapshot {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

impl Deref for ValidatedSubagentSnapshot {
    type Target = SubagentRunSnapshot;
    fn deref(&self) -> &SubagentRunSnapshot {
        &self.0
    }
}

impl ValidatedSubagentSnapshot {
    /// Validates a raw wire value (`parseSubagentRunSnapshot`).
    pub fn parse(value: &serde_json::Value) -> Option<Self> {
        VALIDATIONS.with(|c| c.set(c.get() + 1));
        parse_subagent_run_snapshot(value).map(|s| Self(Arc::new(s)))
    }

    /// Validates a typed snapshot by its wire form.
    pub fn validate(snapshot: &SubagentRunSnapshot) -> Option<Self> {
        let value = serde_json::to_value(snapshot).ok()?;
        Self::parse(&value)
    }

    /// Whether two handles are the same validated object (`===`).
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn snapshot(&self) -> &SubagentRunSnapshot {
        &self.0
    }

    pub fn into_snapshot(self) -> SubagentRunSnapshot {
        Arc::unwrap_or_clone(self.0)
    }

    fn fields(&self) -> SnapshotFields<'_> {
        snapshot_fields(&self.0)
    }
}

/// A snapshot handed to the view layer: already validated, typed but unchecked, or raw wire JSON.
#[derive(Debug, Clone)]
pub enum SubagentSnapshotArg<'a> {
    Validated(&'a ValidatedSubagentSnapshot),
    Unchecked(&'a SubagentRunSnapshot),
    Raw(&'a serde_json::Value),
}

impl<'a> From<&'a ValidatedSubagentSnapshot> for SubagentSnapshotArg<'a> {
    fn from(value: &'a ValidatedSubagentSnapshot) -> Self {
        Self::Validated(value)
    }
}

impl<'a> From<&'a SubagentRunSnapshot> for SubagentSnapshotArg<'a> {
    fn from(value: &'a SubagentRunSnapshot) -> Self {
        Self::Unchecked(value)
    }
}

impl<'a> From<&'a serde_json::Value> for SubagentSnapshotArg<'a> {
    fn from(value: &'a serde_json::Value) -> Self {
        Self::Raw(value)
    }
}

/// `ensureValidatedSnapshot`.
pub fn ensure_validated_snapshot(arg: SubagentSnapshotArg<'_>) -> Option<ValidatedSubagentSnapshot> {
    match arg {
        SubagentSnapshotArg::Validated(v) => Some(v.clone()),
        SubagentSnapshotArg::Unchecked(s) => ValidatedSubagentSnapshot::validate(s),
        SubagentSnapshotArg::Raw(v) => ValidatedSubagentSnapshot::parse(v),
    }
}

/// `SubagentSnapshotOwner`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentSnapshotOwner {
    pub chat_id: String,
    pub workspace_id: Option<String>,
}

impl SubagentSnapshotOwner {
    pub fn new(chat_id: &str, workspace_id: Option<&str>) -> Self {
        Self { chat_id: chat_id.to_owned(), workspace_id: workspace_id.map(str::to_owned) }
    }
}

fn snapshot_belongs_to_owner(snapshot: &SubagentRunSnapshot, owner: Option<&SubagentSnapshotOwner>) -> bool {
    let Some(owner) = owner else { return true };
    let f = snapshot_fields(snapshot);
    f.chat_id == owner.chat_id && owner.workspace_id.as_deref().is_none_or(|w| f.workspace_id == w)
}

fn same_run_authority(left: &SubagentRunSnapshot, right: &SubagentRunSnapshot) -> bool {
    let (l, r) = (snapshot_fields(left), snapshot_fields(right));
    let base = l.version == r.version
        && l.run_id == r.run_id
        && l.group_id == r.group_id
        && l.generation_id == r.generation_id
        && child_id(left) == child_id(right)
        && l.chat_id == r.chat_id
        && l.workspace_id == r.workspace_id
        && l.started_at == r.started_at;
    base && match (left, right) {
        (SubagentRunSnapshot::V2(a), SubagentRunSnapshot::V2(b)) => {
            a.authority_revision == b.authority_revision
                && a.depth == b.depth
                && a.execution == b.execution
                && a.context == b.context
                && a.parent_run_id == b.parent_run_id
                && a.retry_of_run_id == b.retry_of_run_id
        }
        (SubagentRunSnapshot::V2(_), _) => false,
        _ => true,
    }
}

fn child_id(snapshot: &SubagentRunSnapshot) -> &str {
    match snapshot {
        SubagentRunSnapshot::V1(s) => &s.child_id,
        SubagentRunSnapshot::V2(s) => &s.child_id,
    }
}

/// `isSubagentRunSnapshotTerminal`.
pub fn is_subagent_run_snapshot_terminal(snapshot: &SubagentRunSnapshot) -> bool {
    match snapshot {
        SubagentRunSnapshot::V1(s) => s.state.is_terminal(),
        SubagentRunSnapshot::V2(s) => s.state.is_terminal(),
    }
}

/// `subagentSteerableSnapshot`: active V2 runs can receive live steering guidance.
pub fn subagent_steerable_snapshot(snapshot: Option<&SubagentRunSnapshot>) -> bool {
    matches!(snapshot, Some(SubagentRunSnapshot::V2(s)) if s.state.is_active())
}

/// `subagentDetachableSnapshot`: active depth-1 fresh foreground V2 runs.
pub fn subagent_detachable_snapshot(snapshot: Option<&SubagentRunSnapshot>) -> bool {
    use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
    matches!(snapshot, Some(SubagentRunSnapshot::V2(s))
        if s.execution == SubagentExecutionModeV2::Foreground
            && s.depth == 1
            && s.parent_run_id.is_none()
            && s.context == SubagentContextModeV2::Fresh
            && s.state.is_active())
}

/// `subagentRetryableSnapshot`: terminal V2 runs.
pub fn subagent_retryable_snapshot(snapshot: Option<&SubagentRunSnapshot>) -> bool {
    matches!(snapshot, Some(s @ SubagentRunSnapshot::V2(_)) if is_subagent_run_snapshot_terminal(s))
}

/// `subagentDiscardableWorktreeSnapshot`: terminal V2 runs with a retained dirty or committed worktree.
pub fn subagent_discardable_worktree_snapshot(snapshot: Option<&SubagentRunSnapshot>) -> bool {
    use aiden_subagents::wire::SubagentWorktreeDisposition;
    let Some(s @ SubagentRunSnapshot::V2(v2)) = snapshot else { return false };
    is_subagent_run_snapshot_terminal(s)
        && matches!(
            v2.worktree_summary.as_ref().map(|w| w.disposition),
            Some(SubagentWorktreeDisposition::RetainedDirty | SubagentWorktreeDisposition::RetainedCommits)
        )
}

/// `isSubagentRunViewHandoffPending`.
pub fn is_subagent_run_view_handoff_pending(
    snapshot: Option<&SubagentRunSnapshot>,
    handoff_snapshots: &[ValidatedSubagentSnapshot],
) -> bool {
    let Some(snapshot) = snapshot.filter(|s| is_subagent_run_snapshot_terminal(s)) else { return false };
    handoff_snapshots.iter().any(|c| is_subagent_run_snapshot_terminal(c) && same_run_authority(snapshot, c))
}

/// `isSubagentRunViewStale`: renderer-only, clock-injected; terminal runs are never stale.
pub fn is_subagent_run_view_stale(
    state: SubagentViewState,
    snapshot: Option<&SubagentRunSnapshot>,
    now: f64,
    stale_after_ms: f64,
) -> bool {
    let Some(snapshot) = snapshot else { return false };
    let f = snapshot_fields(snapshot);
    if !state.is_active()
        || !f.state.is_active()
        || !now.is_finite()
        || !stale_after_ms.is_finite()
        || stale_after_ms < 0.0
    {
        return false;
    }
    let age = now - f.updated_at as f64;
    age.is_finite() && age >= stale_after_ms
}

/// `isSubagentRunViewSaveDelayed`.
pub fn is_subagent_run_view_save_delayed(
    snapshot: Option<&SubagentRunSnapshot>,
    now: f64,
    save_delay_after_ms: f64,
) -> bool {
    let Some(snapshot) = snapshot.filter(|s| is_subagent_run_snapshot_terminal(s)) else { return false };
    if !now.is_finite() || !save_delay_after_ms.is_finite() || save_delay_after_ms < 0.0 {
        return false;
    }
    let age = now - snapshot_fields(snapshot).updated_at as f64;
    age.is_finite() && age >= save_delay_after_ms
}

/// `mergeSubagentSnapshot`: only a strictly newer revision for the same immutable run identity.
pub fn merge_subagent_snapshot<'a>(
    current: Option<SubagentSnapshotArg<'a>>,
    incoming: SubagentSnapshotArg<'a>,
    owner: Option<&SubagentSnapshotOwner>,
) -> Option<ValidatedSubagentSnapshot> {
    let safe_current = current.and_then(ensure_validated_snapshot).filter(|c| snapshot_belongs_to_owner(c, owner));
    let Some(incoming) = ensure_validated_snapshot(incoming).filter(|i| snapshot_belongs_to_owner(i, owner)) else {
        return safe_current;
    };
    match safe_current {
        None => Some(incoming),
        Some(current) => {
            if parsed_subagent_run_snapshot_update_is_monotonic(&current, &incoming, false) {
                Some(incoming)
            } else {
                Some(current)
            }
        }
    }
}

fn snapshot_sort_key(snapshot: &SubagentRunSnapshot) -> String {
    let f = snapshot_fields(snapshot);
    format!("{:0>16}:{}", f.started_at, f.run_id)
}

/// `mergeSubagentSnapshots`: no revision rollback; sorted on immutable start time and run id.
pub fn merge_subagent_snapshots<'a>(
    current: impl IntoIterator<Item = SubagentSnapshotArg<'a>>,
    incoming: impl IntoIterator<Item = SubagentSnapshotArg<'a>>,
    owner: &SubagentSnapshotOwner,
) -> Vec<ValidatedSubagentSnapshot> {
    let mut merged: indexmap::IndexMap<String, ValidatedSubagentSnapshot> = indexmap::IndexMap::new();
    for candidate in current.into_iter().chain(incoming) {
        let Some(parsed) = ensure_validated_snapshot(candidate).filter(|c| snapshot_belongs_to_owner(c, Some(owner)))
        else {
            continue;
        };
        let run_id = parsed.fields().run_id.to_owned();
        let replace = merged
            .get(&run_id)
            .is_none_or(|existing| parsed_subagent_run_snapshot_update_is_monotonic(existing, &parsed, false));
        if replace {
            merged.insert(run_id, parsed);
        }
    }
    let mut out: Vec<ValidatedSubagentSnapshot> = merged.into_values().collect();
    out.sort_by_key(|s| snapshot_sort_key(s));
    out
}

fn validated_args(list: &[ValidatedSubagentSnapshot]) -> impl Iterator<Item = SubagentSnapshotArg<'_>> {
    list.iter().map(SubagentSnapshotArg::Validated)
}

/// `SubagentHistorySnapshotMerge`.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentHistorySnapshotMerge {
    pub accepted: bool,
    pub loaded_snapshots: Vec<ValidatedSubagentSnapshot>,
}

/// `mergeSubagentHistorySnapshot`: a stale or drifting history read leaves the loaded cache as is.
pub fn merge_subagent_history_snapshot(
    loaded: &[ValidatedSubagentSnapshot],
    handoff: &[ValidatedSubagentSnapshot],
    live: &[ValidatedSubagentSnapshot],
    incoming: SubagentSnapshotArg<'_>,
    owner: &SubagentSnapshotOwner,
) -> SubagentHistorySnapshotMerge {
    let raw_run_id = match &incoming {
        SubagentSnapshotArg::Validated(v) => Some(v.fields().run_id.to_owned()),
        SubagentSnapshotArg::Unchecked(s) => Some(snapshot_fields(s).run_id.to_owned()),
        SubagentSnapshotArg::Raw(v) => v.get("runId").and_then(|r| r.as_str()).map(str::to_owned),
    };
    let parsed = ensure_validated_snapshot(incoming);
    let target = parsed.as_ref().map(|p| p.fields().run_id.to_owned()).or(raw_run_id);
    let all = merge_subagent_snapshots(
        std::iter::empty(),
        validated_args(loaded).chain(validated_args(handoff)).chain(validated_args(live)),
        owner,
    );
    let current = all.into_iter().find(|s| Some(s.fields().run_id) == target.as_deref());
    if let Some(current) = current
        && parsed.as_ref().is_none_or(|p| !parsed_subagent_run_snapshot_update_is_monotonic(&current, p, true))
    {
        return SubagentHistorySnapshotMerge { accepted: false, loaded_snapshots: loaded.to_vec() };
    }
    SubagentHistorySnapshotMerge {
        accepted: true,
        loaded_snapshots: merge_subagent_snapshots(
            validated_args(loaded),
            parsed.as_ref().map(SubagentSnapshotArg::Validated),
            owner,
        ),
    }
}

/// `SubagentReferenceMessage`.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentReferenceMessage {
    pub id: String,
    pub created_at: f64,
    pub subagents: Option<serde_json::Value>,
}

impl SubagentReferenceMessage {
    pub fn from_chat_message(message: &aiden_protocol::ChatMessage) -> Self {
        Self {
            id: message.id.clone(),
            created_at: message.created_at,
            subagents: message.extra.get("subagents").and_then(|raw| serde_json::to_value(raw).ok()),
        }
    }

    fn reference(&self) -> Option<SubagentMessageReferenceV1> {
        self.subagents.as_ref().and_then(parse_subagent_message_reference_v1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PersistedSnapshotReference {
    Absent,
    Matching,
    Conflicting,
}

fn v1_reference_state(state: SubagentRunStateV2) -> SubagentRunState {
    match state {
        SubagentRunStateV2::NeedsAttention => SubagentRunState::Running,
        SubagentRunStateV2::Stopped => SubagentRunState::Interrupted,
        SubagentRunStateV2::Unknown => SubagentRunState::Failed,
        other => other.as_v1(),
    }
}

fn persisted_snapshot_reference(
    snapshot: &ValidatedSubagentSnapshot,
    messages: &[SubagentReferenceMessage],
) -> PersistedSnapshotReference {
    let f = snapshot.fields();
    for message in messages {
        let Some(reference) = message.reference() else { continue };
        let Some(run_index) = reference.run_ids.iter().position(|r| r == f.run_id) else { continue };
        if reference.generation_id != f.generation_id {
            return PersistedSnapshotReference::Conflicting;
        }
        let item = reference.items.as_ref().and_then(|items| items.get(run_index));
        let state = match snapshot.snapshot() {
            SubagentRunSnapshot::V1(s) => s.state,
            SubagentRunSnapshot::V2(s) => v1_reference_state(s.state),
        };
        if let Some(item) = item
            && (item.run_id != f.run_id || item.label != f.label || item.role != f.role || item.state != state)
        {
            return PersistedSnapshotReference::Conflicting;
        }
        return PersistedSnapshotReference::Matching;
    }
    PersistedSnapshotReference::Absent
}

/// `SubagentPersistenceHandoff`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubagentPersistenceHandoff {
    pub live_snapshots: Vec<ValidatedSubagentSnapshot>,
    pub handoff_snapshots: Vec<ValidatedSubagentSnapshot>,
    pub loaded_snapshots: Vec<ValidatedSubagentSnapshot>,
}

/// `reconcileSubagentPersistenceHandoff`: a terminal snapshot stays while its live subtree hands off
/// to the persisted assistant-message reference; an exact match promotes it into the loaded cache.
pub fn reconcile_subagent_persistence_handoff<'a>(
    loaded: &[ValidatedSubagentSnapshot],
    handoff: &[ValidatedSubagentSnapshot],
    previous_live: &[ValidatedSubagentSnapshot],
    incoming_live: impl IntoIterator<Item = SubagentSnapshotArg<'a>>,
    references: &[SubagentReferenceMessage],
    owner: &SubagentSnapshotOwner,
) -> SubagentPersistenceHandoff {
    let live_snapshots = merge_subagent_snapshots(std::iter::empty(), incoming_live, owner);
    let live_run_ids: BTreeSet<&str> = live_snapshots.iter().map(|s| s.fields().run_id).collect();
    let next_generation_ids: BTreeSet<&str> = live_snapshots.iter().map(|s| s.fields().generation_id).collect();
    let candidates = merge_subagent_snapshots(
        std::iter::empty(),
        validated_args(handoff).chain(
            previous_live
                .iter()
                .filter(|s| is_subagent_run_snapshot_terminal(s) && !live_run_ids.contains(s.fields().run_id))
                .map(SubagentSnapshotArg::Validated),
        ),
        owner,
    );
    let mut promoted = Vec::new();
    let mut pending = Vec::new();
    for snapshot in candidates {
        match persisted_snapshot_reference(&snapshot, references) {
            PersistedSnapshotReference::Matching => promoted.push(snapshot),
            PersistedSnapshotReference::Conflicting => {}
            PersistedSnapshotReference::Absent => {
                if next_generation_ids.is_empty() || next_generation_ids.contains(snapshot.fields().generation_id) {
                    pending.push(snapshot);
                }
            }
        }
    }
    let loaded_snapshots =
        merge_subagent_snapshots(std::iter::empty(), validated_args(loaded).chain(validated_args(&promoted)), owner);
    SubagentPersistenceHandoff { live_snapshots, handoff_snapshots: pending, loaded_snapshots }
}

fn reference_sort_key(message: &SubagentReferenceMessage, message_index: usize, run_index: usize) -> String {
    let created_at = if message.created_at.is_finite() && message.created_at >= 0.0 { message.created_at } else { 0.0 };
    format!("0:{:0>16}:{message_index:08}:{run_index:02}", aiden_json::js_number_to_string(created_at))
}

/// `buildSubagentRunViews`: durable message order is authoritative, live revisions enrich matching
/// entries, and runs are deduplicated by their renderer-safe run id.
pub fn build_subagent_run_views_from_references<'a>(
    chat_id: &str,
    messages: &[SubagentReferenceMessage],
    snapshots: impl IntoIterator<Item = SubagentSnapshotArg<'a>>,
    workspace_id: Option<&str>,
) -> Vec<SubagentRunView> {
    if !is_safe_subagent_identifier(chat_id) || workspace_id.is_some_and(|w| !is_safe_subagent_identifier(w)) {
        return Vec::new();
    }
    let owner = SubagentSnapshotOwner::new(chat_id, workspace_id);
    let safe = merge_subagent_snapshots(std::iter::empty(), snapshots, &owner);
    let by_run_id: std::collections::HashMap<&str, &ValidatedSubagentSnapshot> =
        safe.iter().map(|s| (s.fields().run_id, s)).collect();
    let mut views = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut legacy_index = 0usize;
    for (message_index, message) in messages.iter().enumerate() {
        let Some(reference) = message.reference() else { continue };
        for (run_index, run_id) in reference.run_ids.iter().enumerate() {
            if !seen.insert(run_id.clone()) {
                continue;
            }
            let item = reference.items.as_ref().and_then(|items| items.get(run_index));
            let snapshot =
                by_run_id.get(run_id.as_str()).filter(|s| s.fields().generation_id == reference.generation_id).copied();
            legacy_index += 1;
            let (label, role, state) = match snapshot {
                Some(s) => {
                    let f = s.fields();
                    (f.label.to_owned(), Some(f.role), f.state)
                }
                None => (
                    item.map_or_else(|| format!("Subagent {legacy_index}"), |i| i.label.clone()),
                    item.map(|i| i.role),
                    item.map_or(SubagentViewState::Unknown, |i| SubagentViewState::from(i.state)),
                ),
            };
            views.push(SubagentRunView {
                run_id: run_id.clone(),
                generation_id: reference.generation_id.clone(),
                label,
                role,
                state,
                terminal: snapshot.is_none_or(|s| is_subagent_run_snapshot_terminal(s)),
                sort_key: reference_sort_key(message, message_index, run_index),
                reference_message_id: is_safe_subagent_identifier(&message.id).then(|| message.id.clone()),
                snapshot: snapshot.map(|s| s.snapshot().clone()),
            });
        }
    }
    for snapshot in &safe {
        let f = snapshot.fields();
        if !seen.insert(f.run_id.to_owned()) {
            continue;
        }
        views.push(SubagentRunView {
            run_id: f.run_id.to_owned(),
            generation_id: f.generation_id.to_owned(),
            label: f.label.to_owned(),
            role: Some(f.role),
            state: f.state,
            terminal: is_subagent_run_snapshot_terminal(snapshot),
            sort_key: format!("1:{}", snapshot_sort_key(snapshot)),
            reference_message_id: None,
            snapshot: Some(snapshot.snapshot().clone()),
        });
    }
    views.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
    views
}

/// `SubagentRunViewSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentRunViewSource {
    Message,
    Live,
}

impl SubagentRunView {
    /// `source`: a row with a live snapshot is `live`, a persisted reference alone is `message`.
    pub fn source(&self) -> SubagentRunViewSource {
        if self.snapshot.is_some() { SubagentRunViewSource::Live } else { SubagentRunViewSource::Message }
    }
}

fn unique_run_views(views: &[SubagentRunView]) -> Vec<SubagentRunView> {
    let mut unique: indexmap::IndexMap<&str, &SubagentRunView> = indexmap::IndexMap::new();
    for view in views {
        let next = match unique.get(view.run_id.as_str()) {
            None => view,
            Some(current) => match (&current.snapshot, &view.snapshot) {
                (None, Some(_)) => view,
                (None, None) | (Some(_), None) => current,
                (Some(c), Some(v)) => {
                    if snapshot_fields(v).revision > snapshot_fields(c).revision {
                        view
                    } else {
                        current
                    }
                }
            },
        };
        unique.insert(view.run_id.as_str(), next);
    }
    let mut out: Vec<SubagentRunView> = unique.into_values().cloned().collect();
    out.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
    out
}

/// `SubagentRunViewSplit`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubagentRunViewSplit {
    pub active: Vec<SubagentRunView>,
    pub done: Vec<SubagentRunView>,
}

/// `splitSubagentRunViews`.
pub fn split_subagent_run_views(views: &[SubagentRunView]) -> SubagentRunViewSplit {
    let (active, done) = unique_run_views(views).into_iter().partition(|v| v.state.is_active());
    SubagentRunViewSplit { active, done }
}

/// `SubagentRunViewCounts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubagentRunViewCounts {
    pub total: usize,
    pub active: usize,
    pub done: usize,
    pub completed: usize,
    pub failed: usize,
    pub timed_out: usize,
    pub interrupted: usize,
    pub stopped: usize,
    pub unknown: usize,
}

/// `summarizeSubagentRunViews`.
pub fn summarize_subagent_run_views(views: &[SubagentRunView]) -> SubagentRunViewCounts {
    let split = split_subagent_run_views(views);
    let all: Vec<&SubagentRunView> = split.active.iter().chain(&split.done).collect();
    let count = |state: SubagentViewState| all.iter().filter(|v| v.state == state).count();
    SubagentRunViewCounts {
        total: all.len(),
        active: split.active.len(),
        done: split.done.len(),
        completed: count(SubagentViewState::Completed),
        failed: count(SubagentViewState::Failed),
        timed_out: count(SubagentViewState::TimedOut),
        interrupted: count(SubagentViewState::Interrupted),
        stopped: count(SubagentViewState::Stopped),
        unknown: count(SubagentViewState::Unknown),
    }
}

/// `isSubagentSelectionValid`.
pub fn is_subagent_selection_valid(selected_run_id: Option<&str>, views: &[SubagentRunView]) -> bool {
    selected_run_id.is_some_and(|id| unique_run_views(views).iter().any(|v| v.run_id == id))
}

/// `resolveSubagentSelection`: keep a valid selection, else the first row.
pub fn resolve_subagent_selection(selected_run_id: Option<&str>, views: &[SubagentRunView]) -> Option<String> {
    let unique = unique_run_views(views);
    match selected_run_id {
        Some(id) if !id.is_empty() && unique.iter().any(|v| v.run_id == id) => Some(id.to_owned()),
        _ => unique.first().map(|v| v.run_id.clone()),
    }
}

/// `subagentStatusLabel`.
pub fn subagent_status_label(state: SubagentViewState) -> &'static str {
    state.label()
}

/// `SubagentRunPresentationState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentRunPresentationState {
    Active,
    StaleActive,
    Stopping,
    Saving,
    SaveDelayed,
    Terminal,
}

/// `SubagentRunPresentation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRunPresentation {
    pub state: SubagentRunPresentationState,
    pub label: String,
}

const MAX_PRESENTATION_AGE_MS: f64 = 1_000_000.0 * 86_400_000.0;

fn stale_active_lead(state: SubagentViewState) -> &'static str {
    match state {
        SubagentViewState::Running => "Still running",
        SubagentViewState::Queued | SubagentViewState::Starting => "Still queued",
        _ => "Waiting on you",
    }
}

/// `formatSubagentElapsed` over a JS number (NaN and negatives read as zero).
pub fn format_subagent_elapsed_f64(milliseconds: f64) -> String {
    let ms = if milliseconds.is_finite() { milliseconds.max(0.0) } else { 0.0 };
    format_subagent_elapsed(ms as u64)
}

/// `deriveSubagentRunPresentation`: pending persistence wins over stale-active copy.
pub fn derive_subagent_run_presentation(
    state: SubagentViewState,
    snapshot: Option<&SubagentRunSnapshot>,
    handoff_snapshots: &[ValidatedSubagentSnapshot],
    now: f64,
    stale_after_ms: f64,
) -> SubagentRunPresentation {
    if let Some(snapshot) = snapshot.filter(|s| is_subagent_run_view_handoff_pending(Some(s), handoff_snapshots)) {
        let delayed = is_subagent_run_view_save_delayed(Some(snapshot), now, stale_after_ms);
        let outcome = subagent_status_label(snapshot_fields(snapshot).state);
        return if delayed {
            SubagentRunPresentation {
                state: SubagentRunPresentationState::SaveDelayed,
                label: format!("Save delayed · child outcome: {outcome}"),
            }
        } else {
            SubagentRunPresentation {
                state: SubagentRunPresentationState::Saving,
                label: format!("Saving subagent result · child outcome: {outcome}"),
            }
        };
    }
    if !state.is_active() {
        return SubagentRunPresentation {
            state: SubagentRunPresentationState::Terminal,
            label: subagent_status_label(state).to_owned(),
        };
    }
    if !is_subagent_run_view_stale(state, snapshot, now, stale_after_ms) {
        return SubagentRunPresentation {
            state: SubagentRunPresentationState::Active,
            label: subagent_status_label(state).to_owned(),
        };
    }
    let updated_at = snapshot.map_or(now, |s| snapshot_fields(s).updated_at as f64);
    let age = (now - updated_at).clamp(0.0, MAX_PRESENTATION_AGE_MS);
    SubagentRunPresentation {
        state: SubagentRunPresentationState::StaleActive,
        label: format!("{}; last update {} ago", stale_active_lead(state), format_subagent_elapsed_f64(age)),
    }
}

/// `subagentSnapshotElapsedMilliseconds` over a JS clock.
pub fn subagent_snapshot_elapsed_ms_f64(snapshot: &SubagentRunSnapshot, now: f64) -> Option<f64> {
    if !now.is_finite() {
        return None;
    }
    let f = snapshot_fields(snapshot);
    let started = f.started_at as f64;
    let end = if f.state.is_active() { now.max(started) } else { f.finished_at.unwrap_or(f.updated_at) as f64 };
    Some((end - started).max(0.0))
}

/// `subagentElapsedLabel`: nothing for a row without a snapshot.
pub fn subagent_elapsed_label(view: &SubagentRunView, now: f64) -> Option<String> {
    view.snapshot.as_ref().and_then(|s| subagent_snapshot_elapsed_ms_f64(s, now)).map(format_subagent_elapsed_f64)
}

/// `SubagentDetailRequest`. Each capture is a distinct request; a copy with the same fields is a
/// different object (`request !== currentRequest`).
#[derive(Debug, Clone)]
pub struct SubagentDetailRequest {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    pub run_id: String,
    pub generation_id: String,
    pub minimum_revision: Option<u64>,
    identity: Arc<()>,
}

impl SubagentDetailRequest {
    /// The same request object (`===`).
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }

    /// A field-for-field copy that is a different request (`{ ...request }`).
    pub fn copied(&self) -> Self {
        Self { identity: Arc::new(()), ..self.clone() }
    }
}

/// `captureSubagentDetailRequest`.
pub fn capture_subagent_detail_request(
    chat_id: &str,
    run_id: &str,
    generation_id: &str,
    snapshot_revision: Option<u64>,
    workspace_id: Option<&str>,
) -> SubagentDetailRequest {
    SubagentDetailRequest {
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.map(str::to_owned),
        run_id: run_id.to_owned(),
        generation_id: generation_id.to_owned(),
        minimum_revision: snapshot_revision,
        identity: Arc::new(()),
    }
}

/// `resolveSubagentDetailResult`: a parsed detail snapshot only while request and UI ownership match.
pub fn resolve_subagent_detail_result(
    request: &SubagentDetailRequest,
    current_request: Option<&SubagentDetailRequest>,
    current_chat_id: &str,
    selected_run_id: Option<&str>,
    value: Option<SubagentSnapshotArg<'_>>,
    current_snapshot: Option<SubagentSnapshotArg<'_>>,
) -> Option<ValidatedSubagentSnapshot> {
    if !current_request.is_some_and(|c| c.same(request))
        || current_chat_id != request.chat_id
        || selected_run_id != Some(request.run_id.as_str())
    {
        return None;
    }
    let snapshot = value.and_then(ensure_validated_snapshot)?;
    let f = snapshot.fields();
    if f.chat_id != request.chat_id
        || f.run_id != request.run_id
        || f.generation_id != request.generation_id
        || request.minimum_revision.is_some_and(|m| f.revision < m)
        || request.workspace_id.as_deref().is_some_and(|w| f.workspace_id != w)
    {
        return None;
    }
    if let Some(current) = current_snapshot {
        let validated = ensure_validated_snapshot(current)?;
        if !parsed_subagent_run_snapshot_update_is_monotonic(&validated, &snapshot, true) {
            return None;
        }
    }
    Some(snapshot)
}

/// `adaptSubagentRunSnapshotV2ToV1` for a reference built from a V2 run (test and history helper).
pub fn v1_projection(snapshot: &SubagentRunSnapshot) -> Option<aiden_subagents::wire::SubagentRunSnapshotV1> {
    match snapshot {
        SubagentRunSnapshot::V1(s) => Some((**s).clone()),
        SubagentRunSnapshot::V2(s) => adapt_subagent_run_snapshot_v2_to_v1(s),
    }
}
