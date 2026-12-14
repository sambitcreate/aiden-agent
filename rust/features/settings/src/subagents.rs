//! Settings → Subagents (`subagent-models-settings.tsx`, `subagent-agents-settings.tsx`,
//! `subagent-agent-detail-sheet.tsx`, `subagent-watchdog-settings.tsx`).
//!
//! Three tabs under `SettingsPageId::Subagents`:
//! - **Models & Scope** (`models_page`)
//! - **Agents** (`agents_page`, with `agent_detail_sheet` for Memory & Refinements)
//! - **Watchdog & Verification** (`watchdog_page`)
//!
//! Zero models.dev calls, zero brain icons (`memory_card_icon` only), borderless radio cards,
//! and digest-pinned approval dialogs using only `aiden-theme` / `aiden-ui` tokens and components.

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_json::{Object, Value};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, progress, radio_dot, switch};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::marks::memory_card_icon;
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem,
    alert_dialog, dialog, dialog_footer, menu,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, settings_disclosure};
use aiden_ui::components::text::{BadgeColor, badge, callout, empty_state};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, row, text, text_input};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{field, settings_group};

// ── Shared data models (mirroring renderer/shared/subagent-agents.ts & subagent-watchdog.ts) ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSource {
    Builtin,
    User,
    Project,
}

impl AgentSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentApprovalStatus {
    Approved,
    WaitingForApproval,
    Changed,
    Invalid,
}

/// One built-in, user, or project agent shown in Settings → Subagents → Agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentAgentItem {
    pub id: String,
    pub source: AgentSource,
    pub name: String,
    pub base_role: String,
    pub description: String,
    pub status: AgentApprovalStatus,
    pub shadows_builtin: bool,
    pub relative_path: Option<String>,
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub workspace_root: Option<String>,
    pub digest: Option<String>,
    pub max_turns: Option<u32>,
    pub default_context: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tools: Vec<String>,
    pub memory_enabled: bool,
    pub prompt_body: Option<String>,
    pub error: Option<String>,
}

/// Response for `subagents:agents:list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentAgentsListView {
    pub enabled: bool,
    pub trust_store_error: Option<String>,
    pub agents: Vec<SubagentAgentItem>,
}

impl Default for SubagentAgentsListView {
    fn default() -> Self {
        Self { enabled: true, trust_store_error: None, agents: default_builtin_agents() }
    }
}

/// Default built-in subagent roles when no custom agents are configured.
pub fn default_builtin_agents() -> Vec<SubagentAgentItem> {
    [
        // `BUILTIN_SUBAGENT_DESCRIPTIONS` (`agent-discovery.ts`).
        ("scout", "Read-only workspace investigator for gathering concrete code evidence."),
        ("planner", "Read-only architect for grounded, ordered implementation plans."),
        ("reviewer", "Read-only adversarial reviewer for correctness, security, and regression checks."),
        ("implementer", "Coding helper that edits files and runs checks within approved workspace permissions."),
    ]
    .into_iter()
    .map(|(role, desc)| SubagentAgentItem {
        id: format!("builtin:{role}"),
        source: AgentSource::Builtin,
        name: role.to_owned(),
        base_role: role.to_owned(),
        description: desc.to_owned(),
        status: AgentApprovalStatus::Approved,
        shadows_builtin: false,
        relative_path: None,
        workspace_id: None,
        workspace_name: None,
        workspace_root: None,
        digest: None,
        max_turns: None,
        default_context: None,
        model: None,
        effort: None,
        tools: Vec::new(),
        memory_enabled: false,
        prompt_body: None,
        error: None,
    })
    .collect()
}

/// Request passed to `subagents:agents:approve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproveCustomAgentRequest {
    pub source: AgentSource,
    pub relative_path: String,
    pub expected_digest: String,
    pub workspace_id: Option<String>,
}

/// Request passed to `subagents:agents:revoke`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevokeCustomAgentRequest {
    pub source: AgentSource,
    pub relative_path: String,
    pub digest: Option<String>,
    pub workspace_id: Option<String>,
}

/// One memory note in an agent's bounded `MEMORY.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentMemoryEntry {
    pub id: String,
    pub text: String,
}

/// View of one agent's bounded `MEMORY.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentMemoryView {
    pub enabled: bool,
    pub agent_name: String,
    pub scope_key: String,
    pub readable: bool,
    pub unreadable_reason: Option<String>,
    pub entries: Vec<SubagentMemoryEntry>,
    pub used_bytes: usize,
    pub max_bytes: usize,
    pub used_lines: usize,
    pub max_lines: usize,
    pub max_entries: usize,
}

impl Default for SubagentMemoryView {
    fn default() -> Self {
        Self {
            enabled: true,
            agent_name: String::new(),
            scope_key: "user".to_owned(),
            readable: true,
            unreadable_reason: None,
            entries: Vec::new(),
            used_bytes: 0,
            max_bytes: 16_384,
            used_lines: 0,
            max_lines: 200,
            max_entries: 80,
        }
    }
}

/// Edit action on an agent's bounded `MEMORY.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentMemoryEditAction {
    Add { content: String },
    Update { id: String, content: String },
    Delete { id: String },
    Clear,
    Restore { texts: Vec<String> },
}

/// Saved snapshot of a refinement overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRefinementRevision {
    pub revision_id: String,
    pub created_at: i64,
    pub summary: String,
    pub char_count: usize,
}

/// Evidence-backed refinement proposal awaiting review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRefinementProposal {
    pub agent_name: String,
    pub scope_key: String,
    pub current_text: Option<String>,
    pub proposed_text: String,
    pub rationale: String,
    pub run_count: usize,
    pub model_label: String,
}

/// View of one agent's refinement overlay and rollback history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRefinementView {
    pub enabled: bool,
    pub agent_name: String,
    pub scope_key: String,
    pub readable: bool,
    pub unreadable_reason: Option<String>,
    pub active_text: Option<String>,
    pub active_revision_id: Option<String>,
    pub revisions: Vec<SubagentRefinementRevision>,
    pub recent_run_count: usize,
    pub max_chars: usize,
}

impl Default for SubagentRefinementView {
    fn default() -> Self {
        Self {
            enabled: true,
            agent_name: String::new(),
            scope_key: "user".to_owned(),
            readable: true,
            unreadable_reason: None,
            active_text: None,
            active_revision_id: None,
            revisions: Vec::new(),
            recent_run_count: 0,
            max_chars: 2_000,
        }
    }
}

/// One workspace `WATCHDOG.md` item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogGuidanceItem {
    pub id: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub workspace_root: String,
    pub relative_path: String,
    pub status: AgentApprovalStatus,
    pub digest: Option<String>,
    pub preview: Option<String>,
    pub error: Option<String>,
}

/// Response for `subagents:watchdog:list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogGuidanceListView {
    pub enabled: bool,
    pub trust_store_error: Option<String>,
    pub items: Vec<WatchdogGuidanceItem>,
}

impl Default for WatchdogGuidanceListView {
    fn default() -> Self {
        Self { enabled: true, trust_store_error: None, items: Vec::new() }
    }
}

/// Request passed to `subagents:watchdog:approve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproveWatchdogRequest {
    pub workspace_id: String,
    pub relative_path: String,
    pub expected_digest: String,
}

/// Request passed to `subagents:watchdog:revoke`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevokeWatchdogRequest {
    pub workspace_id: String,
    pub relative_path: String,
    pub digest: Option<String>,
}

/// Transient UI state owned by `SettingsUi` for the three Subagents pages.
#[derive(Debug, Clone)]
pub struct SubagentsSettingsUi {
    // Models & Scope
    pub pattern_input: TextEdit,
    pub pattern_error: Option<String>,
    pub advanced_open: bool,
    pub alias_key_input: TextEdit,
    pub alias_value_input: TextEdit,
    pub alias_error: Option<String>,
    // Agents + Detail sheet
    pub reviewing_agent_id: Option<String>,
    pub inspecting_agent_id: Option<String>,
    pub new_memory_input: TextEdit,
    pub editing_memory_id: Option<String>,
    pub editing_memory_input: TextEdit,
    pub confirm_clear_memory: bool,
    pub refinement_proposal: Option<SubagentRefinementProposal>,
    // Watchdog
    pub mid_run_interval_input: TextEdit,
    /// `false` while the interval draft follows the saved value (React's `useEffect` re-sync);
    /// the first edit copies the saved value into `mid_run_interval_input`.
    pub mid_run_interval_dirty: bool,
    pub watchdog_error: Option<String>,
    pub reviewing_watchdog_id: Option<String>,
    // Selects (Default model/effort, role/custom-agent model/effort, Watchdog model/effort)
    /// The open select's trigger key.
    pub open_menu: Option<String>,
    pub menu_highlight: Option<usize>,
    /// What the latest success toast's Undo restores (`toast.success(..., { action: Undo })`).
    pub pending_undo: Option<SubagentUndo>,
}

/// What a Settings → Subagents toast's Undo button restores.
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentUndo {
    /// `commit(previousSubagentModels, "Reverted subagent model settings.", false)`.
    Models(Option<Value>),
    /// `settingsApi.setSubagentWatchdog(normalizeForSave(previousWatchdog))`.
    Watchdog(Option<Value>),
    /// `restoreMemory(previousTexts)`.
    Memory { agent_name: String, scope_key: String, texts: Vec<String> },
    /// `undoRefinementChange(previousText, previousRevisionId)`.
    Refinement {
        agent_name: String,
        scope_key: String,
        previous_text: Option<String>,
        previous_revision_id: Option<String>,
    },
}

/// The toast action id a host gives the Settings → Subagents Undo button.
pub const SUBAGENT_UNDO_TOAST_ACTION: &str = "settings-subagents-undo";

impl Default for SubagentsSettingsUi {
    fn default() -> Self {
        Self {
            pattern_input: TextEdit::new(""),
            pattern_error: None,
            advanced_open: false,
            alias_key_input: TextEdit::new(""),
            alias_value_input: TextEdit::new(""),
            alias_error: None,
            reviewing_agent_id: None,
            inspecting_agent_id: None,
            new_memory_input: TextEdit::new(""),
            editing_memory_id: None,
            editing_memory_input: TextEdit::new(""),
            confirm_clear_memory: false,
            refinement_proposal: None,
            mid_run_interval_input: TextEdit::new("8"),
            mid_run_interval_dirty: false,
            watchdog_error: None,
            reviewing_watchdog_id: None,
            open_menu: None,
            menu_highlight: None,
            pending_undo: None,
        }
    }
}

// ── Settings normalization helpers (1:1 with TS normalizeForSave) ──

const BUILTIN_ROLES: [(&str, &str, &str); 4] = [
    ("scout", "Scout", "Fast read-only exploration and search."),
    ("planner", "Planner", "Architecture analysis and step-by-step plans."),
    ("reviewer", "Reviewer", "Code review and independent verification."),
    ("implementer", "Implementer", "Scoped code edits and shell verification."),
];

const DEFAULT_MID_RUN_EVERY_TOOL_CALLS: i64 = 8;

fn current_subagent_models(host: &impl SettingsHost) -> Object {
    host.settings_raw().and_then(|v| v.get("subagentModels").and_then(Value::as_object).cloned()).unwrap_or_default()
}

fn current_subagent_watchdog(host: &impl SettingsHost) -> Object {
    host.settings_raw().and_then(|v| v.get("subagentWatchdog").and_then(Value::as_object).cloned()).unwrap_or_default()
}

fn normalize_models_for_save(draft: &Object) -> Option<Value> {
    let mut next = Object::new();
    for key in ["defaultModel", "defaultEffort", "maxEffort"] {
        if let Some(s) = draft.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            next.insert(key, Value::from(s));
        }
    }
    if draft.get("allowCostlierModels").and_then(Value::as_bool) == Some(true) {
        next.insert("allowCostlierModels", Value::Bool(true));
    }
    if let Some(arr) = draft.get("allowedModels").and_then(Value::as_array)
        && !arr.is_empty()
    {
        next.insert("allowedModels", Value::Array(arr.clone()));
    }
    for map_key in ["roles", "customAgents"] {
        if let Some(map) = draft.get(map_key).and_then(Value::as_object) {
            let mut cleaned = Object::new();
            for (k, v) in map.iter() {
                if let Some(entry) = v.as_object() {
                    let mut out = Object::new();
                    if let Some(m) = entry.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        out.insert("model", Value::from(m));
                    }
                    if let Some(e) = entry.get("effort").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        out.insert("effort", Value::from(e));
                    }
                    if entry.get("locked").and_then(Value::as_bool) == Some(true) {
                        out.insert("locked", Value::Bool(true));
                    }
                    if !out.is_empty() {
                        cleaned.insert(k, Value::Object(out));
                    }
                }
            }
            if !cleaned.is_empty() {
                next.insert(map_key, Value::Object(cleaned));
            }
        }
    }
    if let Some(scope) = draft.get("modelScope").and_then(Value::as_object) {
        let mode = scope.get("mode").and_then(Value::as_str).unwrap_or("all");
        let strict = scope.get("strict").and_then(Value::as_bool) == Some(true);
        let patterns: Vec<Value> = scope
            .get("patterns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(Value::from))
            .collect();
        if mode == "selected" || strict {
            let mut s = Object::new();
            s.insert("mode", Value::from(mode));
            if !patterns.is_empty() {
                s.insert("patterns", Value::Array(patterns));
            }
            if strict {
                s.insert("strict", Value::Bool(true));
            }
            next.insert("modelScope", Value::Object(s));
        }
    }
    if draft.get("verifyResponseModel").and_then(Value::as_bool) == Some(false) {
        next.insert("verifyResponseModel", Value::Bool(false));
    }
    if draft.get("autoResumeOnReopen").and_then(Value::as_bool) == Some(false) {
        next.insert("autoResumeOnReopen", Value::Bool(false));
    }
    if let Some(aliases) = draft.get("modelResponseAliases").and_then(Value::as_object)
        && !aliases.is_empty()
    {
        next.insert("modelResponseAliases", Value::Object(aliases.clone()));
    }
    (!next.is_empty()).then_some(Value::Object(next))
}

fn normalize_watchdog_for_save(draft: &Object) -> Option<Value> {
    let mut next = Object::new();
    if draft.get("enabled").and_then(Value::as_bool) == Some(true) {
        next.insert("enabled", Value::Bool(true));
    }
    if let Some(m) = draft.get("model").and_then(Value::as_str).filter(|s| s.contains('/')) {
        next.insert("model", Value::from(m));
    }
    if let Some(e) = draft.get("effort").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        next.insert("effort", Value::from(e));
    }
    if draft.get("cadence").and_then(Value::as_str) == Some("mid_run") {
        next.insert("cadence", Value::from("mid_run"));
    }
    if let Some(n) = draft.get("midRunEveryToolCalls").and_then(Value::as_i64)
        && (1..=64).contains(&n)
        && n != DEFAULT_MID_RUN_EVERY_TOOL_CALLS
    {
        next.insert("midRunEveryToolCalls", Value::from(n));
    }
    if draft.get("lspPrepass").and_then(Value::as_bool) == Some(false) {
        next.insert("lspPrepass", Value::Bool(false));
    }
    if draft.get("failClosedOnError").and_then(Value::as_bool) == Some(true) {
        next.insert("failClosedOnError", Value::Bool(true));
    }
    (!next.is_empty()).then_some(Value::Object(next))
}

fn effective_scope(current: &Object) -> (String, Vec<String>, bool) {
    if let Some(scope) = current.get("modelScope").and_then(Value::as_object) {
        let mode = scope.get("mode").and_then(Value::as_str).unwrap_or("all").to_owned();
        let patterns = scope
            .get("patterns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let strict = scope.get("strict").and_then(Value::as_bool) == Some(true);
        return (mode, patterns, strict);
    }
    if let Some(allowed) = current.get("allowedModels").and_then(Value::as_array)
        && !allowed.is_empty()
    {
        let patterns = allowed.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        return ("selected".to_owned(), patterns, false);
    }
    ("all".to_owned(), Vec::new(), false)
}

/// `commit(nextDraft, description, allowUndo)` (`subagent-models-settings.tsx`).
fn commit_models_with<H: SettingsHost>(host: &mut H, draft: Option<Object>, summary: &str, allow_undo: bool) {
    let previous = host.settings_raw().and_then(|v| v.get("subagentModels").cloned()).filter(|v| !v.is_null());
    let payload = draft.as_ref().and_then(normalize_models_for_save);
    match host.set_subagent_models(payload) {
        Ok(()) if allow_undo => {
            host.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Models(previous));
            host.subagent_undo_toast(summary);
        }
        Ok(()) => host.toast_success(summary, None),
        Err(err) => host.toast_error(&error_message(&err, "Could not save subagent model settings."), None),
    }
}

fn commit_models<H: SettingsHost>(host: &mut H, draft: Object, summary: &str) {
    commit_models_with(host, Some(draft), summary, true);
}

/// `commit(nextDraft, summary)` (`subagent-watchdog-settings.tsx`).
fn commit_watchdog<H: SettingsHost>(host: &mut H, draft: Object, summary: &str) {
    let previous = host.settings_raw().and_then(|v| v.get("subagentWatchdog").cloned()).filter(|v| !v.is_null());
    let payload = normalize_watchdog_for_save(&draft);
    host.settings_ui_mut().subagents.watchdog_error = None;
    match host.set_subagent_watchdog(payload) {
        Ok(()) => {
            // `useEffect(() => setToolCountDraft(...), [current.midRunEveryToolCalls])`.
            host.settings_ui_mut().subagents.mid_run_interval_dirty = false;
            host.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Watchdog(previous));
            host.subagent_undo_toast(summary);
        }
        Err(err) => {
            let message = error_message(&err, "Could not save watchdog settings.");
            host.settings_ui_mut().subagents.watchdog_error = Some(message.clone());
            host.toast_error(&message, None);
        }
    }
}

/// `errorMessage(error, fallback)`: an empty message takes the fallback.
fn error_message(err: &str, fallback: &str) -> String {
    if err.is_empty() { fallback.to_owned() } else { err.to_owned() }
}

/// The Undo button of the latest Settings → Subagents success toast (`action.onClick`).
pub fn undo_from_toast<H: SettingsHost>(host: &mut H) {
    let Some(undo) = host.settings_ui_mut().subagents.pending_undo.take() else {
        return;
    };
    match undo {
        SubagentUndo::Models(previous) => {
            let draft = previous.and_then(|v| v.as_object().cloned());
            commit_models_with(host, draft, "Reverted subagent model settings.", false);
        }
        SubagentUndo::Watchdog(previous) => {
            let payload = previous.and_then(|v| v.as_object().and_then(normalize_watchdog_for_save));
            match host.set_subagent_watchdog(payload) {
                Ok(()) => host.settings_ui_mut().subagents.mid_run_interval_dirty = false,
                Err(err) => {
                    host.toast_error(&error_message(&err, "Could not undo watchdog settings change."), None);
                }
            }
        }
        SubagentUndo::Memory { agent_name, scope_key, texts } => {
            match host.subagent_memory_edit(&agent_name, &scope_key, SubagentMemoryEditAction::Restore { texts }) {
                Ok(()) => host.toast_success(&format!("Restored memory for \"{agent_name}\"."), None),
                Err(err) => host.toast_error(&error_message(&err, "Could not restore agent memory."), None),
            }
        }
        SubagentUndo::Refinement { agent_name, scope_key, previous_text, previous_revision_id } => {
            let result = if let Some(revision_id) = previous_revision_id {
                host.subagent_refinement_rollback(&agent_name, &scope_key, &revision_id)
                    .map(|()| "Reverted refinement overlay.")
            } else if let Some(text) = previous_text {
                host.subagent_refinement_apply(&agent_name, &scope_key, &text, "Undo refinement change")
                    .map(|()| "Reverted refinement overlay.")
            } else {
                host.subagent_refinement_clear(&agent_name, &scope_key).map(|()| "Removed refinement overlay.")
            };
            match result {
                Ok(message) => host.toast_success(message, None),
                Err(err) => host.toast_error(&error_message(&err, "Could not undo refinement change."), None),
            }
        }
    }
}

/// A toast action the Subagents pages own; `true` when handled.
pub fn toast_action<H: SettingsHost>(host: &mut H, action_id: &str) -> bool {
    if action_id != SUBAGENT_UNDO_TOAST_ACTION {
        return false;
    }
    undo_from_toast(host);
    true
}

/// `EFFORT_OPTIONS` (both `subagent-models-settings.tsx` and `subagent-watchdog-settings.tsx`).
const EFFORT_OPTIONS: [(&str, &str); 7] = [
    (INHERIT, "Inherit"),
    ("off", "Off"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
];
/// `MODEL_INHERIT` / `EFFORT_INHERIT`.
const INHERIT: &str = "__inherit__";
/// `MODEL_USE_DEFAULT`.
const USE_DEFAULT: &str = "__default__";

type SelectCallback<H> = Rc<dyn Fn(&mut H, &str)>;

/// A Radix `Select` (`SelectTrigger` + `SelectContent` of `SelectItem`s): `options` are
/// `(value, label)`; the trigger shows the selected option's label.
#[allow(clippy::too_many_arguments)]
fn subagent_select<H: SettingsHost + 'static>(
    host: &H,
    key: &str,
    aria_label: &str,
    selected: &str,
    options: Vec<(String, String)>,
    width: f32,
    on_select: SelectCallback<H>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().subagents;
    let open = ui.open_menu.as_deref() == Some(key);
    let current_label =
        options.iter().find(|(v, _)| v == selected).map_or_else(|| selected.to_owned(), |(_, l)| l.clone());
    let toggle_key = key.to_owned();
    let trigger = select_trigger(
        key,
        aria_label,
        &current_label,
        open,
        (SelectSize::Small, false),
        move |s: &mut H| {
            let ui = &mut s.settings_ui_mut().subagents;
            ui.open_menu =
                if ui.open_menu.as_deref() == Some(toggle_key.as_str()) { None } else { Some(toggle_key.clone()) };
            ui.menu_highlight = None;
        },
        p,
        t,
    )
    .min_w(0.0);
    let mut control = row().w(width).min_w(0.0).justify_end().child(trigger.grow(1.0));
    if open {
        let entries: Vec<MenuEntry> = options
            .iter()
            .map(|(v, l)| MenuEntry::Radio { item: MenuItem::new(v, l), checked: v == selected })
            .collect();
        let selected_value = selected.to_owned();
        control = control.child(menu(
            &format!("{key}-menu"),
            key,
            &entries,
            ui.menu_highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut H, id: &str, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().subagents;
                    ui.open_menu = None;
                    ui.menu_highlight = None;
                    // Radix `onValueChange` fires only for a different value.
                    if id != selected_value {
                        on_select(s, id);
                    }
                }),
                highlight: Rc::new(|s: &mut H, row: Option<usize>| s.settings_ui_mut().subagents.menu_highlight = row),
                dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().subagents;
                    ui.open_menu = None;
                    ui.menu_highlight = None;
                }),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

/// `modelChoices` (Models: `providers.filter(isUsable)`, deduplicated `provider/model` refs) with
/// a saved value no provider lists kept selectable as its raw ref.
fn model_options(
    choices: &[(String, String, String)],
    first: (&str, &str),
    saved: Option<&str>,
) -> Vec<(String, String)> {
    let mut out = vec![(first.0.to_owned(), first.1.to_owned())];
    let mut refs: Vec<(String, String)> = Vec::new();
    for (pid, label, model) in choices {
        if model.is_empty() {
            continue;
        }
        let r = format!("{pid}/{model}");
        if refs.iter().any(|(x, _)| x == &r) {
            continue;
        }
        refs.push((r, format!("{label} · {model}")));
    }
    if let Some(saved) = saved
        && !refs.iter().any(|(r, _)| r == saved)
    {
        out.push((saved.to_owned(), saved.to_owned()));
    }
    out.extend(refs);
    out
}

fn effort_options() -> Vec<(String, String)> {
    EFFORT_OPTIONS.iter().map(|(v, l)| ((*v).to_owned(), (*l).to_owned())).collect()
}

/// `updateRoleOverride` / `updateCustomAgentOverride`: merges `patch` into `map_key[name]`.
fn update_override<H: SettingsHost>(
    host: &mut H,
    map_key: &str,
    name: &str,
    model: Option<Option<String>>,
    effort: Option<Option<String>>,
    locked: Option<bool>,
) {
    let mut next = current_subagent_models(host);
    let mut map = next.get(map_key).and_then(Value::as_object).cloned().unwrap_or_default();
    let mut entry = map.get(name).and_then(Value::as_object).cloned().unwrap_or_default();
    match model {
        Some(Some(m)) => {
            entry.insert("model", Value::from(m.as_str()));
        }
        Some(None) => {
            entry.remove("model");
        }
        None => {}
    }
    match effort {
        Some(Some(e)) => {
            entry.insert("effort", Value::from(e.as_str()));
        }
        Some(None) => {
            entry.remove("effort");
        }
        None => {}
    }
    match locked {
        Some(true) => {
            entry.insert("locked", Value::Bool(true));
        }
        Some(false) => {
            entry.remove("locked");
        }
        None => {}
    }
    map.insert(name, Value::Object(entry));
    next.insert(map_key, Value::Object(map));
    commit_models(host, next, &format!("Updated {name} model settings."));
}

fn pattern_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().subagents.pattern_input
}

fn alias_key_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().subagents.alias_key_input
}

fn alias_value_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().subagents.alias_value_input
}

fn new_memory_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().subagents.new_memory_input
}

fn editing_memory_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().subagents.editing_memory_input
}

fn mid_run_interval_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    if !host.settings_ui().subagents.mid_run_interval_dirty {
        let saved = saved_mid_run_interval(&current_subagent_watchdog(host));
        let ui = &mut host.settings_ui_mut().subagents;
        ui.mid_run_interval_input = TextEdit::new(saved.to_string());
        ui.mid_run_interval_dirty = true;
    }
    &mut host.settings_ui_mut().subagents.mid_run_interval_input
}

/// `current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS`.
fn saved_mid_run_interval(current: &Object) -> i64 {
    current.get("midRunEveryToolCalls").and_then(Value::as_i64).unwrap_or(DEFAULT_MID_RUN_EVERY_TOOL_CALLS)
}

/// `Number.parseInt(raw, 10)`: optional sign then leading decimal digits; `None` for `NaN`.
fn parse_leading_int(raw: &str) -> Option<i64> {
    let (sign, rest) = match raw.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<i64>().ok().map(|n| sign * n)
}

/// `new Date(ms).toLocaleString()` in the en-US form (`M/D/YYYY, h:mm:ss AM`), in UTC.
fn format_locale_date_time(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (hour, minute, second) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let (h12, meridiem) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!("{month}/{day}/{year}, {h12}:{minute:02}:{second:02} {meridiem}")
}

/// A `FieldSet` `hint` given as plain text: it sits beside the title in the header row.
fn group_hint(hint: &str, look: &Look) -> El {
    text(hint).font(look.t.small).color(look.p.text2).wrap().min_w(0.0).grow(1.0)
}

fn code_well(label: &str, body: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    col().w_full().gap(4.0).child(text(label).font(t.small_strong).color(p.text2)).child(
        col()
            .w_full()
            .radius(RADII.control)
            .fill(p.well)
            .padding(10.0)
            .child(text(body).font(t.code).color(p.text).wrap()),
    )
}

fn host_viewport(host: &impl SettingsHost) -> (f32, f32) {
    (host.viewport_width().max(640.0), host.settings_viewport_height().max(600.0))
}

// ── Tab 1: Settings → Subagents → Models & Scope ──

pub fn models_page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().subagents;
    let current = current_subagent_models(host);
    let (scope_mode, scope_patterns, strict_mode) = effective_scope(&current);
    let allow_costlier = current.get("allowCostlierModels").and_then(Value::as_bool) == Some(true);
    let verify_enabled = current.get("verifyResponseModel").and_then(Value::as_bool) != Some(false);
    let auto_resume = current.get("autoResumeOnReopen").and_then(Value::as_bool) != Some(false);
    let alias_count: usize =
        current.get("modelResponseAliases").and_then(Value::as_object).map_or(0, |a| a.iter().count());
    let agents = host.subagent_agents_list();
    let approved_custom: Vec<SubagentAgentItem> = agents
        .agents
        .into_iter()
        .filter(|a| a.source != AgentSource::Builtin && a.status == AgentApprovalStatus::Approved)
        .collect();
    let choices = host.approval_model_choices();
    let default_model = current.get("defaultModel").and_then(Value::as_str).map(str::to_owned);
    let default_effort = current.get("defaultEffort").and_then(Value::as_str).map(str::to_owned);

    // Defaults FieldSet
    let default_model_select = subagent_select(
        host,
        "subagent-default-model-select",
        "Default subagent model",
        default_model.as_deref().unwrap_or(INHERIT),
        model_options(&choices, (INHERIT, "Inherit from chat"), default_model.as_deref()),
        240.0,
        Rc::new(|h: &mut H, value: &str| {
            let mut next = current_subagent_models(h);
            if value == INHERIT {
                next.remove("defaultModel");
            } else {
                next.insert("defaultModel", Value::from(value));
            }
            commit_models(h, next, "Updated default subagent model.");
        }),
        look,
    );
    let default_effort_select = subagent_select(
        host,
        "subagent-default-effort-select",
        "Default subagent effort",
        default_effort.as_deref().unwrap_or(INHERIT),
        effort_options(),
        160.0,
        Rc::new(|h: &mut H, value: &str| {
            let mut next = current_subagent_models(h);
            if value == INHERIT {
                next.remove("defaultEffort");
            } else {
                next.insert("defaultEffort", Value::from(value));
            }
            commit_models(h, next, "Updated default subagent effort.");
        }),
        look,
    );
    let defaults_group = settings_group(
        "subagent-models-defaults",
        "Defaults",
        None,
        vec![
            field(
                "subagent-default-model",
                "Default model",
                Some("Model used when a subagent role or custom agent does not pick its own."),
                default_model_select,
                FieldLayout::Trailing,
                look,
            ),
            field(
                "subagent-default-effort",
                "Default effort",
                Some("Reasoning effort used when a subagent role does not override it."),
                default_effort_select,
                FieldLayout::Trailing,
                look,
            ),
            field(
                "subagent-allow-costlier",
                "Allow costlier models",
                Some("Let the parent chat ask a subagent to use a more expensive model than the chat’s own model."),
                switch(
                    "subagent-allow-costlier-switch",
                    "Allow costlier models",
                    allow_costlier,
                    move |h: &mut H| {
                        let checked = !allow_costlier;
                        let mut next = current_subagent_models(h);
                        if checked {
                            next.insert("allowCostlierModels", Value::Bool(true));
                        } else {
                            next.remove("allowCostlierModels");
                        }
                        commit_models(
                            h,
                            next,
                            if checked {
                                "Allowed costlier models for subagents."
                            } else {
                                "Restricted subagents from costlier models."
                            },
                        );
                    },
                    p,
                ),
                FieldLayout::Trailing,
                look,
            ),
        ],
        look,
    );

    // Roles FieldSet: the four built-in roles, then approved custom agents.
    let override_controls = |map_key: &'static str, name: &str, label: &str| -> El {
        let entry = current.get(map_key).and_then(|r| r.get(name)).and_then(Value::as_object).cloned();
        let saved_model = entry.as_ref().and_then(|e| e.get("model")).and_then(Value::as_str).map(str::to_owned);
        let saved_effort = entry.as_ref().and_then(|e| e.get("effort")).and_then(Value::as_str).map(str::to_owned);
        let locked = entry.as_ref().and_then(|e| e.get("locked")).and_then(Value::as_bool) == Some(true);
        let (model_name, effort_name, lock_name) = (name.to_owned(), name.to_owned(), name.to_owned());
        let model_select = subagent_select(
            host,
            &format!("subagent-{map_key}-{name}-model"),
            &format!("{label} model"),
            saved_model.as_deref().unwrap_or(USE_DEFAULT),
            model_options(&choices, (USE_DEFAULT, "Use default"), saved_model.as_deref()),
            208.0,
            Rc::new(move |h: &mut H, value: &str| {
                let model = if value == USE_DEFAULT { None } else { Some(value.to_owned()) };
                update_override(h, map_key, &model_name, Some(model), None, None);
            }),
            look,
        );
        let effort_select = subagent_select(
            host,
            &format!("subagent-{map_key}-{name}-effort"),
            &format!("{label} effort"),
            saved_effort.as_deref().unwrap_or(INHERIT),
            effort_options(),
            128.0,
            Rc::new(move |h: &mut H, value: &str| {
                let effort = if value == INHERIT { None } else { Some(value.to_owned()) };
                update_override(h, map_key, &effort_name, None, Some(effort), None);
            }),
            look,
        );
        let lock = row()
            .items_center()
            .gap(6.0)
            .child(switch(
                &format!("subagent-{map_key}-{name}-lock"),
                &format!("Lock {label} model"),
                locked,
                move |h: &mut H| update_override(h, map_key, &lock_name, None, None, Some(!locked)),
                p,
            ))
            .child(text("Lock").font(t.small).color(p.text2));
        row().flex_wrap().items_center().justify_end().gap(8.0).child(model_select).child(effort_select).child(lock)
    };
    let mut role_rows = Vec::new();
    for (role_id, role_label, role_desc) in BUILTIN_ROLES {
        role_rows.push(field(
            &format!("subagent-role-{role_id}"),
            role_label,
            Some(role_desc),
            override_controls("roles", role_id, role_label),
            FieldLayout::Vertical,
            look,
        ));
    }
    for agent in &approved_custom {
        let description = if agent.description.is_empty() {
            format!("Approved custom agent ({}).", agent.source.as_str())
        } else {
            agent.description.clone()
        };
        let label = row()
            .items_center()
            .gap(8.0)
            .child(text(&agent.name).font(t.strong_plain).color(p.text))
            .child(badge(format!("Custom · {}", agent.base_role), BadgeColor::Gray, false, p, t));
        role_rows.push(
            col()
                .key(format!("subagent-custom-model-{}", agent.name))
                .role("group")
                .label(agent.name.clone())
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(8.0)
                .child(
                    col()
                        .min_w(0.0)
                        .child(label)
                        .child(text(description).font(t.small).color(p.text2).mt(2.0).max_w(544.0).wrap()),
                )
                .child(override_controls("customAgents", &agent.name, &agent.name)),
        );
    }
    let roles_group = settings_group("subagent-models-roles", "Roles", None, role_rows, look);

    // Allowed models FieldSet
    let mut allowed_rows: Vec<El> = Vec::new();
    let radio_card = |value: &'static str, title: &'static str, desc: &'static str, selected: bool| {
        row()
            .key(format!("subagent-scope-{value}"))
            .role("radio")
            .label(title)
            .checked(selected)
            .focusable(true)
            .w_full()
            .items_start()
            .gap(12.0)
            .padding(12.0)
            .radius(RADII.control)
            .fill(if selected { p.control } else { rune::Color::TRANSPARENT })
            .hover_fill(p.control_hover)
            .on_press(move |h: &mut H| {
                let mut next = current_subagent_models(h);
                let (_, existing_patterns, strict) = effective_scope(&next);
                let mut scope = Object::new();
                scope.insert("mode", Value::from(value));
                if value == "selected" && !existing_patterns.is_empty() {
                    scope.insert("patterns", Value::Array(existing_patterns.into_iter().map(Value::from).collect()));
                }
                if strict {
                    scope.insert("strict", Value::Bool(true));
                }
                next.insert("modelScope", Value::Object(scope));
                if value == "all" {
                    next.remove("allowedModels");
                }
                commit_models(
                    h,
                    next,
                    if value == "all" {
                        "Allowed all connected models for subagents."
                    } else {
                        "Limited subagents to matching model patterns."
                    },
                );
            })
            .child(radio_dot(selected, p))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(text(title).font(t.regular).color(p.text))
                    .child(text(desc).font(t.small).color(p.text2).wrap()),
            )
    };
    allowed_rows.push(
        col()
            .role("radiogroup")
            .label("Allowed subagent models")
            .w_full()
            .padding(8.0)
            .gap(4.0)
            .child(radio_card(
                "all",
                "All connected models",
                "Subagents may use any configured chat model subject to cost and lock rules.",
                scope_mode != "selected",
            ))
            .child(radio_card(
                "selected",
                "Only matching patterns",
                "Limit subagents to explicit model globs (such as anthropic/claude-*), “inherit”, or “slider”.",
                scope_mode == "selected",
            )),
    );

    if scope_mode == "selected" {
        let mut pattern_block = col().w_full().px(16.0).pb(16.0).gap(12.0);
        let add_pattern_action = |h: &mut H, raw: String| {
            let trimmed = raw.trim().to_owned();
            if trimmed.is_empty() {
                h.settings_ui_mut().subagents.pattern_error =
                    Some("Enter a pattern such as anthropic/claude-*, inherit, or slider.".to_owned());
                return;
            }
            if trimmed.chars().count() > 160 {
                h.settings_ui_mut().subagents.pattern_error =
                    Some("Patterns must be 160 characters or fewer.".to_owned());
                return;
            }
            let mut next = current_subagent_models(h);
            let (_, mut patterns, strict) = effective_scope(&next);
            if patterns.contains(&trimmed) {
                h.settings_ui_mut().subagents.pattern_error = Some("That pattern is already in the list.".to_owned());
                return;
            }
            h.settings_ui_mut().subagents.pattern_error = None;
            h.settings_ui_mut().subagents.pattern_input = TextEdit::new("");
            patterns.push(trimmed.clone());
            let mut scope = Object::new();
            scope.insert("mode", Value::from("selected"));
            scope.insert("patterns", Value::Array(patterns.into_iter().map(Value::from).collect()));
            if strict {
                scope.insert("strict", Value::Bool(true));
            }
            next.insert("modelScope", Value::Object(scope));
            next.remove("allowedModels");
            commit_models(h, next, &format!("Added \"{trimmed}\" to allowed subagent models."));
        };

        // Pattern chips (or the empty note) come first, as in React.
        let mut chips = row().w_full().items_center().gap(8.0);
        if scope_patterns.is_empty() {
            chips = chips.child(
                text("No patterns added yet. Add a pattern, “inherit”, or “slider”.").font(t.small).color(p.text2),
            );
        } else {
            for pat in &scope_patterns {
                let remove_pat = pat.clone();
                chips = chips.child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .px(8.0)
                        .py(4.0)
                        .radius(RADII.control)
                        .fill(p.control)
                        .child(text(pat).font(t.small).color(p.text))
                        .child(
                            Button::new(format!("subagent-pattern-rm-{pat}"), "×")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .on_press(move |h: &mut H, _tx: &mut Tx| {
                                    let mut next = current_subagent_models(h);
                                    let (_, mut patterns, strict) = effective_scope(&next);
                                    patterns.retain(|x| x != &remove_pat);
                                    let mut scope = Object::new();
                                    scope.insert("mode", Value::from("selected"));
                                    if !patterns.is_empty() {
                                        scope.insert(
                                            "patterns",
                                            Value::Array(patterns.into_iter().map(Value::from).collect()),
                                        );
                                    }
                                    if strict {
                                        scope.insert("strict", Value::Bool(true));
                                    }
                                    next.insert("modelScope", Value::Object(scope));
                                    next.remove("allowedModels");
                                    commit_models(
                                        h,
                                        next,
                                        &format!("Removed \"{remove_pat}\" from allowed subagent models."),
                                    );
                                })
                                .build(p, t)
                                .label(format!("Remove pattern {pat}")),
                        ),
                );
            }
        }
        pattern_block = pattern_block.child(chips);

        let mut input_row = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                text_input(&ui.pattern_input, t.small)
                    .on_edit(pattern_access::<H>)
                    .key("subagent-pattern-input")
                    .label("Allowed model pattern")
                    .placeholder("anthropic/claude-*, inherit, or slider", p.text3)
                    .single_line()
                    .on_submit(move |h: &mut H, _tx: &mut Tx| {
                        let raw = h.settings_ui().subagents.pattern_input.text.clone();
                        add_pattern_action(h, raw);
                    })
                    .color(p.text)
                    .px(10.0)
                    .py(6.0)
                    .min_w(224.0)
                    .grow(1.0)
                    .radius(RADII.control)
                    .fill(p.control),
            )
            .child(
                Button::new("subagent-pattern-add", "Add pattern")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _tx: &mut Tx| {
                        let raw = h.settings_ui().subagents.pattern_input.text.clone();
                        add_pattern_action(h, raw);
                    })
                    .build(p, t),
            );
        if !scope_patterns.iter().any(|x| x == "inherit") {
            input_row = input_row.child(
                Button::new("subagent-pattern-inherit", "+ inherit")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _tx: &mut Tx| {
                        add_pattern_action(h, "inherit".to_owned());
                    })
                    .build(p, t),
            );
        }
        if !scope_patterns.iter().any(|x| x == "slider") {
            input_row = input_row.child(
                Button::new("subagent-pattern-slider", "+ slider")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _tx: &mut Tx| {
                        add_pattern_action(h, "slider".to_owned());
                    })
                    .build(p, t),
            );
        }
        pattern_block = pattern_block.child(input_row);
        if let Some(err) = &ui.pattern_error {
            pattern_block = pattern_block.child(text(err).font(t.small).color(p.status(Tone::Red).ink));
        }
        allowed_rows.push(pattern_block);
    }

    allowed_rows.push(field(
        "subagent-strict-mode",
        "Strict mode",
        Some("Fail closed whenever a subagent’s resolved model — including an inherited chat model — falls outside the allowed list, with no silent fallback."),
        switch(
            "subagent-strict-mode-switch",
            "Strict mode",
            strict_mode,
            move |h: &mut H| {
                let checked = !strict_mode;
                let mut next = current_subagent_models(h);
                let (mode, patterns, _) = effective_scope(&next);
                let mut scope = Object::new();
                scope.insert("mode", Value::from(mode.as_str()));
                if mode == "selected" && !patterns.is_empty() {
                    scope.insert("patterns", Value::Array(patterns.into_iter().map(Value::from).collect()));
                }
                if checked {
                    scope.insert("strict", Value::Bool(true));
                }
                next.insert("modelScope", Value::Object(scope));
                commit_models(
                    h,
                    next,
                    if checked {
                        "Enabled strict model scope enforcement."
                    } else {
                        "Disabled strict model scope enforcement."
                    },
                );
            },
            p,
        ),
        FieldLayout::Trailing,
        look,
    ));
    let allowed_group = settings_group("subagent-models-allowed", "Allowed models", None, allowed_rows, look);

    // Advanced (`SettingsDisclosure title="Advanced" summary={advancedSummary} defaultOpen={false}`)
    let mut summary_parts = vec![
        if verify_enabled { "Verification on" } else { "Verification off" }.to_owned(),
        if auto_resume { "Auto-resume on" } else { "Auto-resume off" }.to_owned(),
    ];
    if alias_count > 0 {
        summary_parts.push(format!("{alias_count} alias {}", if alias_count == 1 { "rule" } else { "rules" }));
    }
    let advanced_summary = summary_parts.join(" · ");
    let mut adv_body = col().w_full();
    if ui.advanced_open {
        adv_body = adv_body.child(field(
            "subagent-auto-resume",
            "Auto-resume interrupted workflows on reopen",
            Some("Automatically resume interrupted workflows within 24 hours when reopening Aiden. Steps requiring fresh Ask approval pause visibly for confirmation."),
            switch(
                "subagent-auto-resume-switch",
                "Auto-resume interrupted workflows on reopen",
                auto_resume,
                move |h: &mut H| {
                    let checked = !auto_resume;
                    let mut next = current_subagent_models(h);
                    if checked {
                        next.remove("autoResumeOnReopen");
                    } else {
                        next.insert("autoResumeOnReopen", Value::Bool(false));
                    }
                    commit_models(
                        h,
                        next,
                        if checked {
                            "Enabled automatic workflow resume on reopen."
                        } else {
                            "Disabled automatic workflow resume on reopen."
                        },
                    );
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        ));
        adv_body = adv_body.child(field(
            "subagent-verify-response",
            "Verify response model IDs",
            Some("Abort a subagent before any tool runs if the provider’s response reports a different model ID than requested."),
            switch(
                "subagent-verify-response-switch",
                "Verify response model IDs",
                verify_enabled,
                move |h: &mut H| {
                    let checked = !verify_enabled;
                    let mut next = current_subagent_models(h);
                    if checked {
                        next.remove("verifyResponseModel");
                    } else {
                        next.insert("verifyResponseModel", Value::Bool(false));
                    }
                    commit_models(
                        h,
                        next,
                        if checked {
                            "Enabled response model ID verification."
                        } else {
                            "Disabled response model ID verification."
                        },
                    );
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        ));

        let add_alias = |h: &mut H| {
            let key = h.settings_ui().subagents.alias_key_input.text.trim().to_owned();
            let expected = h.settings_ui().subagents.alias_value_input.text.trim().to_owned();
            let slash = key.find('/');
            if slash.is_none_or(|i| i == 0 || i == key.len() - 1) {
                h.settings_ui_mut().subagents.alias_error =
                    Some("Use provider/model for the requested model key (for example openai/gpt-5).".to_owned());
                return;
            }
            if expected.is_empty() {
                h.settings_ui_mut().subagents.alias_error =
                    Some("Enter the exact response model ID returned by the provider.".to_owned());
                return;
            }
            if expected.contains('*') {
                h.settings_ui_mut().subagents.alias_error =
                    Some("Aliases must be exact response model IDs without wildcards.".to_owned());
                return;
            }
            h.settings_ui_mut().subagents.alias_error = None;
            h.settings_ui_mut().subagents.alias_key_input = TextEdit::new("");
            h.settings_ui_mut().subagents.alias_value_input = TextEdit::new("");
            let mut next = current_subagent_models(h);
            let mut aliases = next.get("modelResponseAliases").and_then(Value::as_object).cloned().unwrap_or_default();
            let mut list: Vec<Value> = aliases.get(&key).and_then(Value::as_array).cloned().unwrap_or_default();
            if list.iter().any(|v| v.as_str() == Some(expected.as_str())) {
                return;
            }
            list.push(Value::from(expected.as_str()));
            aliases.insert(key.as_str(), Value::Array(list));
            next.insert("modelResponseAliases", Value::Object(aliases));
            commit_models(h, next, &format!("Added response alias for {key}."));
        };

        let mut alias_block = col().w_full().px(16.0).py(12.0).gap(12.0).child(
            col()
                .gap(4.0)
                .child(text("Model response aliases").font(t.strong).color(p.text))
                .child(
                    text("Exact, case-sensitive provider response IDs accepted for a requested provider/model (for dated snapshots or proxy mappings). Wildcards and regex are never used, and aliases stay local to this device.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                ),
        );
        let alias_pairs: Vec<(String, String)> = current
            .get("modelResponseAliases")
            .and_then(Value::as_object)
            .map(|aliases| {
                aliases
                    .iter()
                    .flat_map(|(k, v)| {
                        v.as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|x| x.as_str().map(|x| (k.to_string(), x.to_owned())))
                            .collect::<Vec<_>>()
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !alias_pairs.is_empty() {
            let mut list = col().w_full().gap(8.0);
            for (key, target) in alias_pairs {
                let (rm_key, rm_target) = (key.clone(), target.clone());
                list = list.child(
                    row()
                        .key(format!("subagent-alias-{key}=>{target}"))
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .px(12.0)
                        .py(8.0)
                        .radius(RADII.control)
                        .fill(p.control)
                        .child(text(format!("{key} → {target}")).font(t.code).color(p.text).truncate().min_w(0.0))
                        .child(
                            Button::new(format!("subagent-alias-rm-{key}=>{target}"), "Remove")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .on_press(move |h: &mut H, _tx: &mut Tx| {
                                    let mut next = current_subagent_models(h);
                                    let mut aliases = next
                                        .get("modelResponseAliases")
                                        .and_then(Value::as_object)
                                        .cloned()
                                        .unwrap_or_default();
                                    let remaining: Vec<Value> = aliases
                                        .get(&rm_key)
                                        .and_then(Value::as_array)
                                        .cloned()
                                        .unwrap_or_default()
                                        .into_iter()
                                        .filter(|v| v.as_str() != Some(rm_target.as_str()))
                                        .collect();
                                    if remaining.is_empty() {
                                        aliases.remove(&rm_key);
                                    } else {
                                        aliases.insert(rm_key.as_str(), Value::Array(remaining));
                                    }
                                    if aliases.is_empty() {
                                        next.remove("modelResponseAliases");
                                    } else {
                                        next.insert("modelResponseAliases", Value::Object(aliases));
                                    }
                                    commit_models(h, next, &format!("Removed response alias for {rm_key}."));
                                })
                                .build(p, t)
                                .label(format!("Remove alias {key} to {target}")),
                        ),
                );
            }
            alias_block = alias_block.child(list);
        }
        alias_block = alias_block.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text_input(&ui.alias_key_input, t.small)
                        .on_edit(alias_key_access::<H>)
                        .key("subagent-alias-key")
                        .label("Requested provider/model")
                        .placeholder("anthropic/claude-sonnet-4", p.text3)
                        .single_line()
                        .color(p.text)
                        .px(10.0)
                        .py(6.0)
                        .min_w(192.0)
                        .grow(1.0)
                        .radius(RADII.control)
                        .fill(p.control),
                )
                .child(
                    text_input(&ui.alias_value_input, t.small)
                        .on_edit(alias_value_access::<H>)
                        .key("subagent-alias-value")
                        .label("Expected response model ID")
                        .placeholder("claude-sonnet-4-20250514", p.text3)
                        .single_line()
                        .on_submit(move |h: &mut H, _tx: &mut Tx| add_alias(h))
                        .color(p.text)
                        .px(10.0)
                        .py(6.0)
                        .min_w(192.0)
                        .grow(1.0)
                        .radius(RADII.control)
                        .fill(p.control),
                )
                .child(
                    Button::new("subagent-alias-add", "Add alias")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, _tx: &mut Tx| add_alias(h))
                        .build(p, t),
                ),
        );
        if let Some(err) = &ui.alias_error {
            alias_block = alias_block.child(text(err).font(t.small).color(p.status(Tone::Red).ink));
        }
        adv_body = adv_body.child(alias_block);
    }
    let advanced = settings_disclosure(
        "subagent-models-advanced",
        "Advanced",
        Some(&advanced_summary),
        None,
        ui.advanced_open,
        adv_body,
        |h: &mut H| {
            let cur = h.settings_ui().subagents.advanced_open;
            h.settings_ui_mut().subagents.advanced_open = !cur;
        },
        Chrome::Settings,
        p,
        t,
    );

    col()
        .key("subagent-models-page")
        .w_full()
        .gap(24.0)
        .child(defaults_group)
        .child(roles_group)
        .child(allowed_group)
        .child(advanced)
}

// ── Tab 2: Settings → Subagents → Agents (+ Agent Detail Sheet) ──

fn agent_status_badge(item: &SubagentAgentItem) -> (BadgeColor, &'static str) {
    if item.source == AgentSource::Builtin {
        return (BadgeColor::Gray, "Built-in");
    }
    match item.status {
        AgentApprovalStatus::Approved => (BadgeColor::Green, "Approved"),
        AgentApprovalStatus::WaitingForApproval => (BadgeColor::Warning, "Waiting for approval"),
        AgentApprovalStatus::Changed => (BadgeColor::Warning, "Changed"),
        AgentApprovalStatus::Invalid => (BadgeColor::Red, "Invalid"),
    }
}

fn frontmatter_summary(item: &SubagentAgentItem) -> String {
    let mut lines = vec![
        format!("name: {}", item.name),
        format!("baseRole: {}", item.base_role),
        format!(
            "source: {}{}",
            item.source.as_str(),
            item.relative_path.as_deref().map_or_else(String::new, |p| format!(" ({p})"))
        ),
    ];
    if !item.description.is_empty() {
        lines.push(format!("description: {}", item.description));
    }
    if let Some(max_turns) = item.max_turns {
        lines.push(format!("maxTurns: {max_turns}"));
    }
    if let Some(ctx) = &item.default_context {
        lines.push(format!("defaultContext: {ctx}"));
    }
    if let Some(model) = &item.model {
        lines.push(format!("model: {model}"));
    }
    if let Some(effort) = &item.effort {
        lines.push(format!("effort: {effort}"));
    }
    if !item.tools.is_empty() {
        lines.push(format!("tools: [{}]", item.tools.join(", ")));
    }
    if let Some(digest) = &item.digest {
        lines.push(format!("sha256: {digest}"));
    }
    lines.join("\n")
}

fn agent_row<H: SettingsHost + 'static>(item: &SubagentAgentItem, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let (badge_color, badge_label) = agent_status_badge(item);
    let needs_approval = item.source != AgentSource::Builtin
        && matches!(item.status, AgentApprovalStatus::WaitingForApproval | AgentApprovalStatus::Changed)
        && item.digest.is_some();
    let can_revoke = item.source != AgentSource::Builtin
        && item.status == AgentApprovalStatus::Approved
        && (item.source == AgentSource::Project || item.shadows_builtin);
    let can_inspect = item.source == AgentSource::Builtin || item.status == AgentApprovalStatus::Approved;

    let mut meta = vec![format!("Base role: {}", item.base_role)];
    if let Some(rel) = &item.relative_path {
        meta.push(rel.clone());
    }
    if let Some(mt) = item.max_turns {
        meta.push(format!("Max turns: {mt}"));
    }
    if let Some(model) = &item.model {
        meta.push(format!("Model: {model}"));
    }
    if item.memory_enabled {
        meta.push("Memory tool enabled".to_owned());
    }
    let description = if let Some(err) = &item.error {
        format!("{} — {err}", meta.join(" · "))
    } else if item.description.is_empty() {
        meta.join(" · ")
    } else {
        format!("{} · {}", item.description, meta.join(" · "))
    };

    let mut title_row = row()
        .items_center()
        .flex_wrap()
        .gap(8.0)
        .child(text(&item.name).font(t.small_strong).color(p.text))
        .child(badge(badge_label, badge_color, false, p, t));
    if item.shadows_builtin {
        title_row = title_row.child(badge("Shadows built-in", BadgeColor::Blue, false, p, t));
    }

    let mut actions = row().items_center().gap(8.0);
    if can_inspect {
        let inspect_id = item.id.clone();
        actions = actions.child(
            Button::new(format!("agent-inspect-{}", item.id), "Memory & refinements")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx: &mut Tx| {
                    let ui = &mut h.settings_ui_mut().subagents;
                    ui.inspecting_agent_id = Some(inspect_id.clone());
                    ui.new_memory_input = TextEdit::new("");
                    ui.editing_memory_id = None;
                    ui.editing_memory_input = TextEdit::new("");
                    ui.confirm_clear_memory = false;
                    ui.refinement_proposal = None;
                })
                .build(p, t),
        );
    }
    if needs_approval {
        let review_id = item.id.clone();
        let btn_label = if item.status == AgentApprovalStatus::Changed { "Re-approve" } else { "Review & approve" };
        actions = actions.child(
            Button::new(format!("agent-review-{}", item.id), btn_label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx: &mut Tx| {
                    h.settings_ui_mut().subagents.reviewing_agent_id = Some(review_id.clone());
                })
                .build(p, t),
        );
    }
    if can_revoke {
        let revoke_req = RevokeCustomAgentRequest {
            source: item.source,
            relative_path: item.relative_path.clone().unwrap_or_default(),
            digest: item.digest.clone(),
            workspace_id: item.workspace_id.clone(),
        };
        let agent_name = item.name.clone();
        actions = actions.child(
            Button::new(format!("agent-revoke-{}", item.id), "Revoke")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx: &mut Tx| match h.subagent_agents_revoke(revoke_req.clone()) {
                    Ok(()) => h.toast_success(&format!("Revoked approval for \"{agent_name}\"."), None),
                    Err(err) => h.toast_error(&error_message(&err, "Could not revoke custom agent approval."), None),
                })
                .build(p, t),
        );
    }

    row()
        .key(format!("agent-row-{}", item.id))
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .px(16.0)
        .py(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(title_row)
                .child(text(description).font(t.mini).color(p.text2).wrap()),
        )
        .child(actions)
}

pub fn agents_page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let data = host.subagent_agents_list();
    let ui = &host.settings_ui().subagents;

    let mut page = col().key("subagent-agents-page").w_full().gap(24.0);
    if !data.enabled {
        page = page.child(callout(
            "Custom Markdown subagents are disabled for this launch (`AIDEN_SUBAGENT_CUSTOM_AGENTS_ENABLED=0`).",
            None,
            Some(Tone::Warning),
            p,
            t,
        ));
    }
    if let Some(err) = &data.trust_store_error {
        page = page.child(callout(
            format!("The custom agent trust store could not be loaded: {err}"),
            None,
            Some(Tone::Red),
            p,
            t,
        ));
    }

    let builtins: Vec<&SubagentAgentItem> = data.agents.iter().filter(|a| a.source == AgentSource::Builtin).collect();
    let user_agents: Vec<&SubagentAgentItem> = data.agents.iter().filter(|a| a.source == AgentSource::User).collect();
    let mut project_groups: BTreeMap<String, (String, Vec<&SubagentAgentItem>)> = BTreeMap::new();
    for agent in data.agents.iter().filter(|a| a.source == AgentSource::Project) {
        let key = agent
            .workspace_id
            .clone()
            .or_else(|| agent.workspace_root.clone())
            .unwrap_or_else(|| "workspace".to_owned());
        let label = agent
            .workspace_name
            .clone()
            .or_else(|| agent.workspace_root.clone())
            .unwrap_or_else(|| "Workspace".to_owned());
        project_groups.entry(key).or_insert_with(|| (label, Vec::new())).1.push(agent);
    }

    page = page.child(settings_group(
        "subagent-builtins",
        "Built-in roles",
        None,
        builtins.iter().map(|item| agent_row::<H>(item, look)).collect(),
        look,
    ));

    let user_children = if user_agents.is_empty() {
        vec![empty_state(
            "No user custom agents",
            Some("Add a Markdown agent file under ~/.aiden/agents/ to make it available across workspaces.".to_owned()),
            None,
            true,
            p,
            t,
        )]
    } else {
        user_agents.iter().map(|item| agent_row::<H>(item, look)).collect()
    };
    page = page.child(settings_group("subagent-user-agents", "User agents", None, user_children, look));

    if project_groups.is_empty() {
        page = page.child(settings_group(
            "subagent-project-agents",
            "Project agents",
            None,
            vec![empty_state(
                "No project custom agents",
                Some("When a workspace contains .aiden/agents/*.md files, they appear here for review and digest-pinned approval.".to_owned()),
                None,
                true,
                p,
                t,
            )],
            look,
        ));
    } else {
        for (key, (label, items)) in project_groups {
            page = page.child(settings_group(
                &format!("subagent-project-agents-{key}"),
                &format!("Project agents · {label}"),
                None,
                items.iter().map(|item| agent_row::<H>(item, look)).collect(),
                look,
            ));
        }
    }

    // Digest-pinned Review & Approve dialog
    if let Some(review_id) = &ui.reviewing_agent_id
        && let Some(item) = data.agents.iter().find(|a| &a.id == review_id)
    {
        let title = format!("Approve \"{}\"?", item.name);
        let desc = if item.shadows_builtin {
            format!(
                "This {} agent shadows the built-in \"{}\" role. Approving pins its exact SHA-256 digest; any edit on disk requires re-approval.",
                item.source.as_str(),
                item.name
            )
        } else {
            "Approving pins this agent's exact SHA-256 digest. If the file changes on disk, it will be blocked until you approve the updated definition.".to_owned()
        };
        let approve_req = ApproveCustomAgentRequest {
            source: item.source,
            relative_path: item.relative_path.clone().unwrap_or_default(),
            expected_digest: item.digest.clone().unwrap_or_default(),
            workspace_id: item.workspace_id.clone(),
        };
        let agent_name = item.name.clone();
        let body = col()
            .w_full()
            .gap(12.0)
            .child(
                text(format!(
                    "Custom agent instructions are wrapped inside Aiden's immutable security envelope and can only narrow base role {}.",
                    item.base_role
                ))
                .font(t.small)
                .color(p.text2)
                .wrap(),
            )
            .child(code_well("Parsed frontmatter & SHA-256 digest", &frontmatter_summary(item), look))
            .child(code_well("Custom agent prompt body", item.prompt_body.as_deref().unwrap_or(""), look));
        let dlg_state = DialogState::default();
        let footer = dialog_footer::<H>(
            DialogActions {
                key: "subagent-approve-dialog",
                cancel_label: Some("Cancel"),
                confirm_label: Some("Approve digest"),
                confirm_hidden: false,
                confirm_disabled: item.digest.is_none(),
                confirm_destructive: false,
                on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                    h.settings_ui_mut().subagents.reviewing_agent_id = None;
                }),
                on_confirm: Box::new(move |h: &mut H, _tx: &mut Tx| {
                    match h.subagent_agents_approve(approve_req.clone()) {
                        Ok(()) => {
                            h.settings_ui_mut().subagents.reviewing_agent_id = None;
                            h.toast_success(&format!("Approved custom agent \"{agent_name}\"."), None);
                        }
                        Err(err) => h.toast_error(&error_message(&err, "Could not approve custom agent."), None),
                    }
                }),
            },
            &dlg_state,
            p,
            t,
        );
        let dlg = dialog::<H>(
            DialogFrame {
                key: "subagent-approve-dialog",
                title: &title,
                description: Some(&desc),
                size: DialogSize::Large,
                layer: DialogLayer::Modal,
                viewport: host_viewport(host),
            },
            &dlg_state,
            body,
            Some(footer),
            |h: &mut H, _tx: &mut Tx| {
                h.settings_ui_mut().subagents.reviewing_agent_id = None;
            },
            m,
            p,
            t,
        );
        page = page.child(dlg);
    }

    // Memory & Refinements detail sheet
    if let Some(inspect_id) = &ui.inspecting_agent_id
        && let Some(agent) = data.agents.iter().find(|a| &a.id == inspect_id)
    {
        page = page.child(agent_detail_sheet(host, agent, look));
    }

    page
}

fn agent_detail_sheet<H: SettingsHost + 'static>(host: &H, agent: &SubagentAgentItem, look: &Look) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let ui = &host.settings_ui().subagents;
    let scope_key = if agent.source == AgentSource::Project
        && let Some(ws) = &agent.workspace_id
    {
        format!("workspace:{ws}")
    } else {
        "user".to_owned()
    };
    let memory = host.subagent_memory_view(&agent.name, &scope_key);
    let refinement = host.subagent_refinement_view(&agent.name, &scope_key);
    let budget_pct = ((memory.used_bytes * 100) / memory.max_bytes.max(1)).min(100) as f32;

    // Memory section
    let mut mem_rows: Vec<El> = Vec::new();
    if !memory.enabled {
        mem_rows.push(col().px(16.0).py(8.0).child(callout(
            "Per-agent memory is disabled for this launch (`AIDEN_SUBAGENT_AGENT_MEMORY_ENABLED=0`).",
            None,
            Some(Tone::Warning),
            p,
            t,
        )));
    }
    if !memory.readable {
        mem_rows.push(col().px(16.0).py(8.0).child(callout(
            format!(
                "This agent's MEMORY.md is unreadable ({}). Clear memory to reset it.",
                memory.unreadable_reason.as_deref().unwrap_or("corrupted")
            ),
            None,
            Some(Tone::Red),
            p,
            t,
        )));
    }
    let clear_disabled = memory.entries.is_empty() && memory.readable;
    mem_rows.push(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .px(16.0)
            .py(12.0)
            .child(
                col()
                    .gap(4.0)
                    .child(
                        row()
                            .items_center()
                            .gap(8.0)
                            .child(memory_card_icon(16.0, p))
                            .child(text("Memory budget").font(t.strong_plain).color(p.text))
                            .child(badge(
                                format!("{}/{} entries", memory.entries.len(), memory.max_entries),
                                if budget_pct >= 85.0 { BadgeColor::Warning } else { BadgeColor::Gray },
                                false,
                                p,
                                t,
                            )),
                    )
                    .child(
                        text(format!(
                            "{} / {} bytes · {}/{} lines",
                            aiden_shared::js::locale_integer(memory.used_bytes as f64),
                            aiden_shared::js::locale_integer(memory.max_bytes as f64),
                            memory.used_lines,
                            memory.max_lines
                        ))
                        .font(t.small)
                        .color(p.text2),
                    ),
            )
            .child(
                Button::new("agent-memory-clear-open", "Clear memory…")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(clear_disabled)
                    .on_press(|h: &mut H, _tx: &mut Tx| {
                        h.settings_ui_mut().subagents.confirm_clear_memory = true;
                    })
                    .build(p, t),
            ),
    );
    mem_rows.push(col().w_full().px(16.0).pb(8.0).child(progress(
        "agent-memory-progressbar",
        "Agent memory byte usage",
        Some(budget_pct as f64),
        p,
    )));

    let add_name = agent.name.clone();
    let add_scope = scope_key.clone();
    // `handleAddMemory`.
    let add_memory = move |h: &mut H| {
        let content = h.settings_ui().subagents.new_memory_input.text.trim().to_owned();
        if content.is_empty() {
            return;
        }
        let previous: Vec<String> =
            h.subagent_memory_view(&add_name, &add_scope).entries.into_iter().map(|e| e.text).collect();
        match h.subagent_memory_edit(&add_name, &add_scope, SubagentMemoryEditAction::Add { content }) {
            Ok(()) => {
                h.settings_ui_mut().subagents.new_memory_input = TextEdit::new("");
                h.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Memory {
                    agent_name: add_name.clone(),
                    scope_key: add_scope.clone(),
                    texts: previous,
                });
                h.subagent_undo_toast("Added memory note.");
            }
            Err(err) => h.toast_error(&error_message(&err, "Could not add memory note."), None),
        }
    };
    let add_on_submit = add_memory.clone();
    let new_note_empty = ui.new_memory_input.text.trim().is_empty();
    mem_rows.push(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .px(16.0)
            .py(8.0)
            .child(
                text_input(&ui.new_memory_input, t.small)
                    .on_edit(new_memory_access::<H>)
                    .key("agent-memory-new-input")
                    .label("New memory note")
                    .placeholder("Add a short declarative note for future runs…", p.text3)
                    .single_line()
                    .on_submit(move |h: &mut H, _tx: &mut Tx| add_on_submit(h))
                    .color(p.text)
                    .px(10.0)
                    .py(6.0)
                    .grow(1.0)
                    .radius(RADII.control)
                    .fill(p.control),
            )
            .child(
                Button::new("agent-memory-add-btn", "Add note")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .disabled(new_note_empty || !memory.readable)
                    .on_press(move |h: &mut H, _tx: &mut Tx| add_memory(h))
                    .build(p, t),
            ),
    );

    if memory.entries.is_empty() && memory.readable {
        mem_rows.push(
            col().px(16.0).py(8.0).child(empty_state(
                "No saved notes yet",
                Some("Notes added here or via the bounded agent_memory tool appear in future runs inside a fenced read-only block.".to_owned()),
                None,
                true,
                p,
                t,
            )),
        );
    } else {
        for entry in &memory.entries {
            let is_editing = ui.editing_memory_id.as_deref() == Some(entry.id.as_str());
            if is_editing {
                let save_name = agent.name.clone();
                let save_scope = scope_key.clone();
                let save_id = entry.id.clone();
                mem_rows.push(
                    col()
                        .key(format!("agent-memory-edit-{}", entry.id))
                        .w_full()
                        .px(16.0)
                        .py(8.0)
                        .gap(8.0)
                        .child(
                            text_input(&ui.editing_memory_input, t.small)
                                .on_edit(editing_memory_access::<H>)
                                .key("agent-memory-edit-input")
                                .label("Edit memory note")
                                .color(p.text)
                                .px(10.0)
                                .py(6.0)
                                .w_full()
                                .radius(RADII.control)
                                .fill(p.control),
                        )
                        .child(
                            row()
                                .justify_end()
                                .gap(8.0)
                                .child(
                                    Button::new("agent-memory-edit-cancel", "Cancel")
                                        .variant(Variant::Transparent)
                                        .size(Size::Small)
                                        .on_press(|h: &mut H, _tx: &mut Tx| {
                                            let ui = &mut h.settings_ui_mut().subagents;
                                            ui.editing_memory_id = None;
                                            ui.editing_memory_input = TextEdit::new("");
                                        })
                                        .build(p, t),
                                )
                                .child(
                                    Button::new("agent-memory-edit-save", "Save")
                                        .variant(Variant::Accent)
                                        .size(Size::Small)
                                        .disabled(ui.editing_memory_input.text.trim().is_empty())
                                        .on_press(move |h: &mut H, _tx: &mut Tx| {
                                            let content = h.settings_ui().subagents.editing_memory_input.text.clone();
                                            if content.trim().is_empty() {
                                                return;
                                            }
                                            let previous: Vec<String> = h
                                                .subagent_memory_view(&save_name, &save_scope)
                                                .entries
                                                .into_iter()
                                                .map(|e| e.text)
                                                .collect();
                                            match h.subagent_memory_edit(
                                                &save_name,
                                                &save_scope,
                                                SubagentMemoryEditAction::Update { id: save_id.clone(), content },
                                            ) {
                                                Ok(()) => {
                                                    let ui = &mut h.settings_ui_mut().subagents;
                                                    ui.editing_memory_id = None;
                                                    ui.editing_memory_input = TextEdit::new("");
                                                    ui.pending_undo = Some(SubagentUndo::Memory {
                                                        agent_name: save_name.clone(),
                                                        scope_key: save_scope.clone(),
                                                        texts: previous,
                                                    });
                                                    h.subagent_undo_toast("Updated memory note.");
                                                }
                                                Err(err) => h.toast_error(
                                                    &error_message(&err, "Could not update memory note."),
                                                    None,
                                                ),
                                            }
                                        })
                                        .build(p, t),
                                ),
                        ),
                );
            } else {
                let edit_id = entry.id.clone();
                let edit_text = entry.text.clone();
                let del_id = entry.id.clone();
                let del_name = agent.name.clone();
                let del_scope = scope_key.clone();
                mem_rows.push(
                    row()
                        .key(format!("agent-memory-entry-{}", entry.id))
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap(12.0)
                        .px(16.0)
                        .py(8.0)
                        .child(text(&entry.text).font(t.small).color(p.text).grow(1.0).wrap())
                        .child(
                            row()
                                .gap(4.0)
                                .child(
                                    Button::new(format!("agent-memory-edit-btn-{}", entry.id), "Edit")
                                        .variant(Variant::Transparent)
                                        .size(Size::Small)
                                        .on_press(move |h: &mut H, _tx: &mut Tx| {
                                            let s = &mut h.settings_ui_mut().subagents;
                                            s.editing_memory_id = Some(edit_id.clone());
                                            s.editing_memory_input = TextEdit::new(&edit_text);
                                        })
                                        .build(p, t),
                                )
                                .child(
                                    Button::new(format!("agent-memory-del-btn-{}", entry.id), "Delete")
                                        .variant(Variant::Transparent)
                                        .size(Size::Small)
                                        .on_press(move |h: &mut H, _tx: &mut Tx| {
                                            let previous: Vec<String> = h
                                                .subagent_memory_view(&del_name, &del_scope)
                                                .entries
                                                .into_iter()
                                                .map(|e| e.text)
                                                .collect();
                                            match h.subagent_memory_edit(
                                                &del_name,
                                                &del_scope,
                                                SubagentMemoryEditAction::Delete { id: del_id.clone() },
                                            ) {
                                                Ok(()) => {
                                                    h.settings_ui_mut().subagents.pending_undo =
                                                        Some(SubagentUndo::Memory {
                                                            agent_name: del_name.clone(),
                                                            scope_key: del_scope.clone(),
                                                            texts: previous,
                                                        });
                                                    h.subagent_undo_toast("Removed memory note.");
                                                }
                                                Err(err) => h.toast_error(
                                                    &error_message(&err, "Could not remove memory note."),
                                                    None,
                                                ),
                                            }
                                        })
                                        .build(p, t),
                                ),
                        ),
                );
            }
        }
    }
    let memory_group = settings_group(
        "agent-detail-memory",
        "Agent memory",
        Some(group_hint(
            "Bounded per-agent MEMORY.md (max 16 KiB, 200 lines, 80 entries). Scanned for secrets and prompt injection on every read and write.",
            look,
        )),
        mem_rows,
        look,
    );

    // Refinement section
    let mut ref_rows: Vec<El> = Vec::new();
    if !refinement.enabled {
        ref_rows.push(col().px(16.0).py(8.0).child(callout(
            "Refinement overlays are disabled for this launch (`AIDEN_SUBAGENT_REFINEMENTS_ENABLED=0`).",
            None,
            Some(Tone::Warning),
            p,
            t,
        )));
    }
    if !refinement.readable {
        ref_rows.push(col().px(16.0).py(8.0).child(callout(
            format!(
                "Stored refinement overlay failed validation ({}) and is not injected.",
                refinement.unreadable_reason.as_deref().unwrap_or("unreadable")
            ),
            None,
            Some(Tone::Red),
            p,
            t,
        )));
    }
    let suggest_name = agent.name.clone();
    let suggest_scope = scope_key.clone();
    let mut ref_actions = row().items_center().gap(8.0).child(
        Button::new("agent-refinement-suggest", "Suggest refinement from recent runs…")
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(!refinement.enabled || refinement.recent_run_count == 0)
            .on_press(move |h: &mut H, _tx: &mut Tx| {
                match h.subagent_refinement_suggest(&suggest_name, &suggest_scope) {
                    Ok(proposal) => h.settings_ui_mut().subagents.refinement_proposal = Some(proposal),
                    Err(err) => {
                        h.toast_error(&error_message(&err, "Could not generate a refinement suggestion."), None);
                    }
                }
            })
            .build(p, t),
    );
    if refinement.active_text.is_some() || !refinement.readable {
        let clear_name = agent.name.clone();
        let clear_scope = scope_key.clone();
        ref_actions = ref_actions.child(
            Button::new("agent-refinement-clear", "Clear overlay")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx: &mut Tx| {
                    let before = h.subagent_refinement_view(&clear_name, &clear_scope);
                    match h.subagent_refinement_clear(&clear_name, &clear_scope) {
                        Ok(()) => {
                            h.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Refinement {
                                agent_name: clear_name.clone(),
                                scope_key: clear_scope.clone(),
                                previous_text: before.active_text,
                                previous_revision_id: before.active_revision_id,
                            });
                            h.subagent_undo_toast("Cleared active refinement overlay.");
                        }
                        Err(err) => h.toast_error(&error_message(&err, "Could not clear refinement overlay."), None),
                    }
                })
                .build(p, t),
        );
    }
    ref_rows.push(field(
        "agent-refinement-suggest-field",
        "Evidence-backed suggestion",
        Some(&format!(
            "Analyzes sanitized metadata from the last {} terminal run(s) using one tool-free model call.",
            refinement.recent_run_count
        )),
        ref_actions,
        FieldLayout::Trailing,
        look,
    ));

    if let Some(proposal) = &ui.refinement_proposal {
        let apply_name = agent.name.clone();
        let apply_scope = scope_key.clone();
        let apply_text = proposal.proposed_text.clone();
        let apply_summary = proposal.rationale.clone();
        ref_rows.push(
            col()
                .key("agent-refinement-proposal")
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(format!(
                                "Proposed refinement ({} runs · {})",
                                proposal.run_count, proposal.model_label
                            ))
                            .font(t.small_strong)
                            .color(p.text),
                        )
                        .child(badge("Review diff before applying", BadgeColor::Blue, false, p, t)),
                )
                .child(text(&proposal.rationale).font(t.small).color(p.text2).wrap())
                .child(
                    row()
                        .w_full()
                        .equal_columns(2)
                        .items_start()
                        .gap(12.0)
                        .child(code_well(
                            "Before (active overlay)",
                            proposal.current_text.as_deref().unwrap_or("(none)"),
                            look,
                        ))
                        .child(code_well("After (proposed overlay)", &proposal.proposed_text, look)),
                )
                .child(
                    row()
                        .justify_end()
                        .gap(8.0)
                        .child(
                            Button::new("agent-refinement-discard", "Discard")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .on_press(|h: &mut H, _tx: &mut Tx| {
                                    h.settings_ui_mut().subagents.refinement_proposal = None;
                                })
                                .build(p, t),
                        )
                        .child(
                            Button::new("agent-refinement-apply", "Apply")
                                .variant(Variant::Accent)
                                .size(Size::Small)
                                .on_press(move |h: &mut H, _tx: &mut Tx| {
                                    let before = h.subagent_refinement_view(&apply_name, &apply_scope);
                                    match h.subagent_refinement_apply(
                                        &apply_name,
                                        &apply_scope,
                                        &apply_text,
                                        &apply_summary,
                                    ) {
                                        Ok(()) => {
                                            let ui = &mut h.settings_ui_mut().subagents;
                                            ui.refinement_proposal = None;
                                            ui.pending_undo = Some(SubagentUndo::Refinement {
                                                agent_name: apply_name.clone(),
                                                scope_key: apply_scope.clone(),
                                                previous_text: before.active_text,
                                                previous_revision_id: before.active_revision_id,
                                            });
                                            h.subagent_undo_toast(&format!(
                                                "Applied refinement overlay for \"{apply_name}\"."
                                            ));
                                        }
                                        Err(err) => h.toast_error(
                                            &error_message(&err, "Could not apply refinement overlay."),
                                            None,
                                        ),
                                    }
                                })
                                .build(p, t),
                        ),
                ),
        );
    }

    let mut active_block = col()
        .key("agent-refinement-active")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(text("Active overlay").font(t.small_strong).color(p.text));
    if let Some(active) = refinement.active_text.as_deref().filter(|s| !s.is_empty()) {
        active_block = active_block.child(
            col()
                .w_full()
                .radius(RADII.control)
                .fill(p.well)
                .padding(12.0)
                .child(text(active).font(t.code).color(p.text).wrap()),
        );
    } else {
        active_block =
            active_block.child(text("No active refinement overlay for this agent.").font(t.small).color(p.text2));
    }
    ref_rows.push(active_block);

    if !refinement.revisions.is_empty() {
        let mut snaps = col().w_full().px(16.0).py(12.0).gap(8.0).child(
            text(format!("Saved snapshots (last {})", refinement.revisions.len())).font(t.small_strong).color(p.text),
        );
        for rev in &refinement.revisions {
            let is_active = refinement.active_revision_id.as_deref() == Some(rev.revision_id.as_str());
            let mut rev_row = row()
                .key(format!("agent-rev-{}", rev.revision_id))
                .w_full()
                .items_center()
                .justify_between()
                .px(10.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(p.well)
                .gap(12.0)
                .child({
                    let mut title = row()
                        .items_center()
                        .gap(8.0)
                        .min_w(0.0)
                        .child(text(&rev.summary).font(t.mini).color(p.text).truncate().min_w(0.0));
                    if is_active {
                        title = title.child(badge("Active", BadgeColor::Green, false, p, t));
                    }
                    col().min_w(0.0).gap(2.0).child(title).child(
                        text(format!("{} · {} chars", format_locale_date_time(rev.created_at), rev.char_count))
                            .font(t.mini)
                            .color(p.text2),
                    )
                });
            if !is_active {
                let rb_name = agent.name.clone();
                let rb_scope = scope_key.clone();
                let rb_id = rev.revision_id.clone();
                rev_row = rev_row.child(
                    Button::new(format!("agent-rev-rollback-{}", rev.revision_id), "Rollback")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, _tx: &mut Tx| {
                            let before = h.subagent_refinement_view(&rb_name, &rb_scope);
                            match h.subagent_refinement_rollback(&rb_name, &rb_scope, &rb_id) {
                                Ok(()) => {
                                    h.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Refinement {
                                        agent_name: rb_name.clone(),
                                        scope_key: rb_scope.clone(),
                                        previous_text: before.active_text,
                                        previous_revision_id: before.active_revision_id,
                                    });
                                    h.subagent_undo_toast("Restored refinement snapshot.");
                                }
                                Err(err) => h.toast_error(
                                    &error_message(&err, "Could not roll back refinement snapshot."),
                                    None,
                                ),
                            }
                        })
                        .build(p, t),
                );
            }
            snaps = snaps.child(rev_row);
        }
        ref_rows.push(snaps);
    }

    let refinement_group = settings_group(
        "agent-detail-refinement",
        "Refinement overlay",
        Some(group_hint(
            "Optional prompt habits stored in your Aiden profile. Never modifies the base agent Markdown file and never widens capabilities.",
            look,
        )),
        ref_rows,
        look,
    );

    let detail_title = format!("{} — Memory & Refinements", agent.name);
    let scope_label = match (&agent.source, &agent.workspace_name) {
        (AgentSource::Project, Some(name)) => format!("Workspace: {name}"),
        _ => "User profile scope".to_owned(),
    };
    let detail_desc = format!(
        "Base role: {} · {scope_label}. Stored locally in Aiden's profile (never committed to git).",
        agent.base_role
    );
    let detail_state = DialogState::default();
    let detail_footer = dialog_footer::<H>(
        DialogActions {
            key: "agent-detail-sheet",
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                h.settings_ui_mut().subagents.inspecting_agent_id = None;
            }),
            on_confirm: Box::new(|_h: &mut H, _tx: &mut Tx| {}),
        },
        &detail_state,
        p,
        t,
    );
    let mut wrapper = col().key("agent-detail-sheet-wrap").child(dialog::<H>(
        DialogFrame {
            key: "agent-detail-sheet",
            title: &detail_title,
            description: Some(&detail_desc),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: host_viewport(host),
        },
        &detail_state,
        col().w_full().gap(20.0).child(memory_group).child(refinement_group),
        Some(detail_footer),
        |h: &mut H, _tx: &mut Tx| {
            h.settings_ui_mut().subagents.inspecting_agent_id = None;
        },
        m,
        p,
        t,
    ));

    if ui.confirm_clear_memory {
        let clear_name = agent.name.clone();
        let clear_scope = scope_key;
        let clear_title = format!("Clear memory for \"{}\"?", agent.name);
        let clear_state = DialogState::default();
        let clear_footer = dialog_footer::<H>(
            DialogActions {
                key: "agent-memory-clear-alert",
                cancel_label: Some("Cancel"),
                confirm_label: Some("Clear memory"),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: true,
                on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                    h.settings_ui_mut().subagents.confirm_clear_memory = false;
                }),
                on_confirm: Box::new(move |h: &mut H, _tx: &mut Tx| {
                    let previous: Vec<String> =
                        h.subagent_memory_view(&clear_name, &clear_scope).entries.into_iter().map(|e| e.text).collect();
                    match h.subagent_memory_edit(&clear_name, &clear_scope, SubagentMemoryEditAction::Clear) {
                        Ok(()) => {
                            h.settings_ui_mut().subagents.confirm_clear_memory = false;
                            let title = format!("Cleared memory for \"{clear_name}\".");
                            if previous.is_empty() {
                                h.toast_success(&title, None);
                            } else {
                                h.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Memory {
                                    agent_name: clear_name.clone(),
                                    scope_key: clear_scope.clone(),
                                    texts: previous,
                                });
                                h.subagent_undo_toast(&title);
                            }
                        }
                        Err(err) => h.toast_error(&error_message(&err, "Could not clear agent memory."), None),
                    }
                }),
            },
            &clear_state,
            p,
            t,
        );
        wrapper = wrapper.child(alert_dialog::<H>(
            AlertFrame {
                key: "agent-memory-clear-alert",
                title: &clear_title,
                description: Some(
                    "This removes all saved notes in this agent's MEMORY.md file. You can still undo immediately from the confirmation toast.",
                ),
                layer: DialogLayer::Modal,
                viewport: host_viewport(host),
            },
            &clear_state,
            None,
            clear_footer,
            |h: &mut H, _tx: &mut Tx| {
                h.settings_ui_mut().subagents.confirm_clear_memory = false;
            },
            m,
            p,
            t,
        ));
    }

    wrapper
}

// ── Tab 3: Settings → Subagents → Watchdog & Verification ──

pub fn watchdog_page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let ui = &host.settings_ui().subagents;
    let current = current_subagent_watchdog(host);
    let guidance = host.subagent_watchdog_guidance_list();

    let lsp_prepass = current.get("lspPrepass").and_then(Value::as_bool) != Some(false);
    let watchdog_enabled = current.get("enabled").and_then(Value::as_bool) == Some(true);
    let cadence =
        if current.get("cadence").and_then(Value::as_str) == Some("mid_run") { "mid_run" } else { "boundary" };
    let fail_closed = current.get("failClosedOnError").and_then(Value::as_bool) == Some(true);

    let mut page = col().key("subagent-watchdog-page").w_full().gap(24.0);
    if let Some(err) = &ui.watchdog_error {
        page = page.child(callout(err, None, Some(Tone::Red), p, t));
    }
    if !guidance.enabled {
        page = page.child(callout(
            "Subagent watchdog is disabled by environment configuration (AIDEN_SUBAGENT_WATCHDOG_ENABLED=0). Your preferences stay saved and apply once re-enabled.",
            None,
            Some(Tone::Warning),
            p,
            t,
        ));
    }
    if let Some(err) = &guidance.trust_store_error {
        page = page.child(callout(
            format!("Watchdog guidance trust store could not be read: {err}. Project WATCHDOG.md files are blocked until repaired."),
            None,
            Some(Tone::Red),
            p,
            t,
        ));
    }

    // 1. Deterministic verification
    page = page.child(settings_group(
        "watchdog-deterministic",
        "Deterministic verification",
        Some(group_hint("Runs locally with zero model calls before subagent acceptance.", look)),
        vec![field(
            "watchdog-lsp-prepass",
            "Workspace LSP pre-pass",
            Some("In Full-permission chats, check TypeScript and JavaScript edits by implementers with the local language server and block newly introduced errors (baseline errors are ignored)."),
            switch(
                "watchdog-lsp-switch",
                "Workspace LSP pre-pass",
                lsp_prepass,
                move |h: &mut H| {
                    let checked = !lsp_prepass;
                    let mut next = current_subagent_watchdog(h);
                    next.insert("lspPrepass", Value::Bool(checked));
                    commit_watchdog(
                        h,
                        next,
                        if checked { "Workspace LSP pre-pass enabled." } else { "Workspace LSP pre-pass disabled." },
                    );
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        )],
        look,
    ));

    // 2. Second-model subagent watchdog
    let mut wd_rows = vec![field(
        "watchdog-enable",
        "Enable second-model watchdog",
        Some(
            "Off by default. When enabled, runs a bounded tool-free JSON review in an isolated process (30 s cap, up to 4 reviews per run).",
        ),
        switch(
            "watchdog-enable-switch",
            "Enable second-model watchdog",
            watchdog_enabled,
            move |h: &mut H| {
                let checked = !watchdog_enabled;
                let mut next = current_subagent_watchdog(h);
                next.insert("enabled", Value::Bool(checked));
                commit_watchdog(
                    h,
                    next,
                    if checked { "Subagent watchdog enabled." } else { "Subagent watchdog disabled." },
                );
            },
            p,
        ),
        FieldLayout::Trailing,
        look,
    )];

    // `modelOptions`: local connected non-ACP models only (never models.dev).
    let watchdog_choices: Vec<(String, String, String)> = host
        .approval_model_choices()
        .into_iter()
        .filter(|(pid, _, _)| !aiden_subagents::eligibility::is_acp_harness_provider(pid))
        .collect();
    let saved_model = current.get("model").and_then(Value::as_str).map(str::to_owned);
    let saved_effort = current.get("effort").and_then(Value::as_str).map(str::to_owned);
    wd_rows.push(field(
        "watchdog-model",
        "Watchdog model",
        Some("Connected non-ACP model used for watchdog reviews. Uses only your locally configured providers."),
        subagent_select(
            host,
            "watchdog-model-select",
            "Watchdog model",
            saved_model.as_deref().unwrap_or(INHERIT),
            model_options(&watchdog_choices, (INHERIT, "Inherit subagent model"), saved_model.as_deref()),
            240.0,
            Rc::new(|h: &mut H, value: &str| {
                let mut next = current_subagent_watchdog(h);
                if value == INHERIT {
                    next.remove("model");
                } else {
                    next.insert("model", Value::from(value));
                }
                commit_watchdog(h, next, "Watchdog model updated.");
            }),
            look,
        ),
        FieldLayout::Trailing,
        look,
    ));
    wd_rows.push(field(
        "watchdog-effort",
        "Watchdog reasoning effort",
        Some("Optional reasoning effort override for watchdog checks."),
        subagent_select(
            host,
            "watchdog-effort-select",
            "Watchdog reasoning effort",
            saved_effort.as_deref().unwrap_or(INHERIT),
            effort_options(),
            176.0,
            Rc::new(|h: &mut H, value: &str| {
                let mut next = current_subagent_watchdog(h);
                if value == INHERIT {
                    next.remove("effort");
                } else {
                    next.insert("effort", Value::from(value));
                }
                commit_watchdog(h, next, "Watchdog effort updated.");
            }),
            look,
        ),
        FieldLayout::Trailing,
        look,
    ));

    let cadence_card = |value: &'static str, title: &'static str, desc: &'static str, selected: bool| {
        row()
            .key(format!("watchdog-cadence-{value}"))
            .role("radio")
            .label(title)
            .checked(selected)
            .focusable(true)
            .w_full()
            .items_start()
            .gap(12.0)
            .px(12.0)
            .py(10.0)
            .radius(RADII.control)
            .fill(if selected { p.control } else { p.well })
            .hover_fill(p.control)
            .on_press(move |h: &mut H| {
                let mut next = current_subagent_watchdog(h);
                next.insert("cadence", Value::from(value));
                commit_watchdog(
                    h,
                    next,
                    if value == "mid_run" {
                        "Watchdog cadence set to mid-run and completion."
                    } else {
                        "Watchdog cadence set to completion boundary only."
                    },
                );
            })
            .child(radio_dot(selected, p))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(title).font(t.small_strong).color(p.text))
                    .child(text(desc).font(t.mini).color(p.text2).wrap()),
            )
    };
    wd_rows.push(
        col()
            .role("radiogroup")
            .label("Review cadence")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(8.0)
            .child(text("Review cadence").font(t.small_strong).color(p.text))
            .child(
                text("Choose whether the watchdog reviews only when a subagent finishes or also checks periodically during long runs.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            )
            .child(cadence_card(
                "boundary",
                "Completion boundary only",
                "Reviews once after a subagent completes when repository changes occurred.",
                cadence != "mid_run",
            ))
            .child(cadence_card(
                "mid_run",
                "Mid-run and completion",
                "Checks periodically after committed file edits or shell commands and steers if blockers appear (halts after 2 consecutive blockers).",
                cadence == "mid_run",
            )),
    );

    if cadence == "mid_run" {
        let interval_draft = if ui.mid_run_interval_dirty {
            ui.mid_run_interval_input.clone()
        } else {
            TextEdit::new(saved_mid_run_interval(&current).to_string())
        };
        // `commitToolCount`.
        let commit_interval = |h: &mut H| {
            if !h.settings_ui().subagents.mid_run_interval_dirty {
                return;
            }
            let raw = h.settings_ui().subagents.mid_run_interval_input.text.trim().to_owned();
            let saved = saved_mid_run_interval(&current_subagent_watchdog(h));
            let parsed = parse_leading_int(&raw).filter(|n| (1..=64).contains(n));
            let Some(parsed) = parsed else {
                let ui = &mut h.settings_ui_mut().subagents;
                ui.mid_run_interval_dirty = false;
                ui.watchdog_error = Some("Mid-run tool-call interval must be a whole number from 1 to 64.".to_owned());
                return;
            };
            if parsed == saved {
                let ui = &mut h.settings_ui_mut().subagents;
                ui.mid_run_interval_dirty = false;
                ui.watchdog_error = None;
                return;
            }
            let mut next = current_subagent_watchdog(h);
            next.insert("midRunEveryToolCalls", Value::from(parsed));
            commit_watchdog(
                h,
                next,
                &format!("Watchdog mid-run cadence updated to every {parsed} committed tool calls."),
            );
        };
        wd_rows.push(field(
            "watchdog-mid-run-interval",
            "Mid-run interval (committed tool calls)",
            Some("Run a mid-run check after every N committed file writes or shell calls (1–64, default 8)."),
            text_input(&interval_draft, t.small)
                .on_edit(mid_run_interval_access::<H>)
                .key("watchdog-mid-run-interval-input")
                .label("Mid-run interval")
                .single_line()
                .color(p.text)
                .px(10.0)
                .py(6.0)
                .w(96.0)
                .radius(RADII.control)
                .fill(p.control)
                .on_submit(move |h: &mut H, _tx: &mut Tx| {
                    commit_interval(h);
                })
                .on_focus_change(move |h: &mut H, focused: bool, _tx: &mut Tx| {
                    if !focused {
                        commit_interval(h);
                    }
                }),
            FieldLayout::Trailing,
            look,
        ));
    }

    wd_rows.push(field(
        "watchdog-fail-closed",
        "Fail closed if watchdog is unavailable",
        Some("Off by default: a provider timeout or outage falls back to deterministic LSP and acceptance checks with an unavailable badge. Turn on to reject acceptance instead."),
        switch(
            "watchdog-fail-closed-switch",
            "Fail closed if watchdog is unavailable",
            fail_closed,
            move |h: &mut H| {
                let checked = !fail_closed;
                let mut next = current_subagent_watchdog(h);
                next.insert("failClosedOnError", Value::Bool(checked));
                commit_watchdog(
                    h,
                    next,
                    if checked {
                        "Watchdog will fail closed on provider outages."
                    } else {
                        "Watchdog will fall back to deterministic checks on provider outages."
                    },
                );
            },
            p,
        ),
        FieldLayout::Trailing,
        look,
    ));

    page = page.child(settings_group(
        "watchdog-second-model",
        "Second-model subagent watchdog",
        Some(group_hint("Optional, tool-free review of subagent edits against their task. Runs for workspace subagents only (never Bots or nested depth-2 children) and never approves or bypasses human tool approvals.", look)),
        wd_rows,
        look,
    ));

    // 3. Trusted workspace WATCHDOG.md guidance
    let guidance_rows = if guidance.items.is_empty() {
        vec![empty_state(
            "No workspace WATCHDOG.md files found",
            Some("Add .aiden/WATCHDOG.md in a workspace to define project-specific watchdog rules. Every file requires digest-pinned approval before injection.".to_owned()),
            None,
            true,
            p,
            t,
        )]
    } else {
        guidance
            .items
            .iter()
            .map(|item| {
                let (b_color, b_label) = match item.status {
                    AgentApprovalStatus::Approved => (BadgeColor::Green, "Approved"),
                    AgentApprovalStatus::WaitingForApproval => (BadgeColor::Warning, "Needs approval"),
                    AgentApprovalStatus::Changed => (BadgeColor::Warning, "Changed on disk"),
                    AgentApprovalStatus::Invalid => (BadgeColor::Red, "Invalid"),
                };
                let mut controls = row().items_center().gap(8.0).child(badge(b_label, b_color, false, p, t));
                if item.status == AgentApprovalStatus::Approved {
                    let req = RevokeWatchdogRequest {
                        workspace_id: item.workspace_id.clone(),
                        relative_path: item.relative_path.clone(),
                        digest: item.digest.clone(),
                    };
                    let ws_name = item.workspace_name.clone();
                    let rel = item.relative_path.clone();
                    controls = controls.child(
                        Button::new(format!("watchdog-revoke-{}", item.id), "Revoke")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |h: &mut H, _tx: &mut Tx| match h.subagent_watchdog_revoke(req.clone()) {
                                Ok(()) => h.toast_success(&format!("Revoked {rel} for {ws_name}."), None),
                                Err(err) => h.toast_error(&error_message(&err, "Could not revoke WATCHDOG.md."), None),
                            })
                            .build(p, t),
                    );
                } else if item.status != AgentApprovalStatus::Invalid && item.digest.is_some() {
                    let review_id = item.id.clone();
                    let btn_label =
                        if item.status == AgentApprovalStatus::Changed { "Review update" } else { "Inspect & approve" };
                    controls = controls.child(
                        Button::new(format!("watchdog-inspect-{}", item.id), btn_label)
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .on_press(move |h: &mut H, _tx: &mut Tx| {
                                h.settings_ui_mut().subagents.reviewing_watchdog_id = Some(review_id.clone());
                            })
                            .build(p, t),
                    );
                }
                field(
                    &format!("watchdog-guidance-{}", item.id),
                    &format!("{} · {}", item.workspace_name, item.relative_path),
                    Some(item.error.as_deref().unwrap_or(match item.status {
                        AgentApprovalStatus::Approved => {
                            "Digest verified. Injected into watchdog reviews for this workspace."
                        }
                        AgentApprovalStatus::Changed => {
                            "File changed since approval. Ignored until you approve the updated digest."
                        }
                        _ => "Ignored by watchdog runs until you inspect and approve its exact SHA-256 digest.",
                    })),
                    controls,
                    FieldLayout::Trailing,
                    look,
                )
            })
            .collect()
    };

    page = page.child(settings_group(
        "watchdog-guidance",
        "Trusted workspace WATCHDOG.md guidance",
        Some(group_hint("Optional repository checklist (.aiden/WATCHDOG.md or WATCHDOG.md, up to 16 KiB). Ignored until you inspect and approve its exact SHA-256 digest.", look)),
        guidance_rows,
        look,
    ));

    if let Some(review_id) = &ui.reviewing_watchdog_id
        && let Some(item) = guidance.items.iter().find(|i| &i.id == review_id)
    {
        let req = ApproveWatchdogRequest {
            workspace_id: item.workspace_id.clone(),
            relative_path: item.relative_path.clone(),
            expected_digest: item.digest.clone().unwrap_or_default(),
        };
        let ws_name = item.workspace_name.clone();
        let rel = item.relative_path.clone();
        let wd_title = format!("Approve {}?", item.relative_path);
        let wd_state = DialogState::default();
        let body = col()
            .w_full()
            .gap(12.0)
            .child(
                text(format!("Workspace: {} ({})", item.workspace_name, item.relative_path))
                    .font(t.small)
                    .color(p.text2),
            )
            .child(code_well("SHA-256 digest", item.digest.as_deref().unwrap_or(""), look))
            .child(code_well("WATCHDOG.md contents", item.preview.as_deref().unwrap_or(""), look));
        let wd_footer = dialog_footer::<H>(
            DialogActions {
                key: "watchdog-approve-dialog",
                cancel_label: Some("Cancel"),
                confirm_label: Some("Approve digest"),
                confirm_hidden: false,
                confirm_disabled: item.digest.is_none(),
                confirm_destructive: false,
                on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                    h.settings_ui_mut().subagents.reviewing_watchdog_id = None;
                }),
                on_confirm: Box::new(move |h: &mut H, _tx: &mut Tx| match h.subagent_watchdog_approve(req.clone()) {
                    Ok(()) => {
                        h.settings_ui_mut().subagents.reviewing_watchdog_id = None;
                        h.toast_success(&format!("Approved {rel} for {ws_name}."), None);
                    }
                    Err(err) => h.toast_error(&error_message(&err, "Could not approve WATCHDOG.md."), None),
                }),
            },
            &wd_state,
            p,
            t,
        );
        page = page.child(dialog::<H>(
            DialogFrame {
                key: "watchdog-approve-dialog",
                title: &wd_title,
                description: Some("Approving pins this file's exact SHA-256 digest in your profile trust store. Any edit on disk invalidates approval until you review it again."),
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport: host_viewport(host),
            },
            &wd_state,
            body,
            Some(wd_footer),
            |h: &mut H, _tx: &mut Tx| {
                h.settings_ui_mut().subagents.reviewing_watchdog_id = None;
            },
            m,
            p,
            t,
        ));
    }

    page
}

/// Silence unused import warning when Choice is not needed directly.
#[allow(dead_code)]
fn _keep_choice_import(_: Choice) {}
