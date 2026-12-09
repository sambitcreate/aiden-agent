//! Pure helpers for Settings → Hooks (`renderer/shared/hooks-settings.ts`).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::hook_scope_key;
use crate::service::{HookProposal, HookWorkspaceFileStatus};
use crate::types::{
    HOOK_EVENTS, HookEvent, HookListing, HookMatchTarget, HookScope, HookScopeKind, HookStatus, ListingEvent,
};

pub const HOOKS_CHANGED_CHANNEL: &str = "hooks:changed";
pub const HOOK_DEFAULT_TIMEOUT_SECONDS: u32 = 30;
pub const HOOK_MAX_TIMEOUT_SECONDS: u32 = 120;
pub const HOOK_MAX_COMMAND_LENGTH: usize = 4096;
pub const HOOK_MAX_MATCHER_LENGTH: usize = 500;
pub const HOOK_MAX_NAME_LENGTH: usize = 120;
pub const HOOK_MESSAGES_NOTICE_LINES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HooksWorkspaceLabel {
    #[serde(rename = "workspaceRoot")]
    pub workspace_root: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HooksOverview {
    pub available: bool,
    pub hooks: Vec<HookListing>,
    pub paused: bool,
    #[serde(rename = "disabledByEnvironment")]
    pub disabled_by_environment: bool,
    #[serde(rename = "workspaceFiles")]
    pub workspace_files: Vec<HookWorkspaceFileStatus>,
    pub proposals: Vec<HookProposal>,
    pub workspaces: Vec<HooksWorkspaceLabel>,
}

/// Description shown for each hook event in Settings.
pub const fn hook_event_description(event: HookEvent) -> &'static str {
    match event {
        HookEvent::PreToolUse => "Before a tool runs. Can block it or ask you first.",
        HookEvent::PostToolUse => "After a tool finishes. Can flag the result or add context.",
        HookEvent::UserPromptSubmit => "When you send a message. Can refuse it or add context.",
        HookEvent::SessionStart => "When a chat starts or resumes.",
        HookEvent::SessionEnd => "When a chat ends.",
        HookEvent::Stop => "When a reply finishes. Can ask the agent to keep going.",
        HookEvent::SubagentStop => "When a subagent finishes.",
        HookEvent::Notification => "When Aiden shows you a notice.",
        HookEvent::PreCompact => "Before a long chat is compacted.",
        HookEvent::WorktreeSetup => "After Aiden creates a managed worktree, to set it up.",
        HookEvent::RoutineRun => "After a Bot routine run succeeds.",
        HookEvent::RoutineFailed => "When a Bot routine fails.",
    }
}

/// The events a hook saved for this kind of scope can ever run on, in Settings order.
pub fn hook_events_for_scope(kind: HookScopeKind) -> Vec<HookEvent> {
    HOOK_EVENTS.iter().copied().filter(|event| event.scope_kinds().contains(&kind)).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookMessagesNotice {
    pub title: String,
    pub lines: Vec<String>,
    pub more: usize,
}

/// One notice for a batch of hook messages, or `None` when empty.
pub fn hook_messages_notice(messages: &[String]) -> Option<HookMessagesNotice> {
    let said: Vec<String> =
        messages.iter().map(|m| m.trim()).filter(|m| !m.is_empty()).map(ToOwned::to_owned).collect();
    let (title, rest) = said.split_first()?;
    let lines = rest.iter().take(HOOK_MESSAGES_NOTICE_LINES).cloned().collect();
    let more = rest.len().saturating_sub(HOOK_MESSAGES_NOTICE_LINES);
    Some(HookMessagesNotice { title: title.clone(), lines, more })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookStatusColor {
    Green,
    Warning,
    Red,
    Gray,
    Blue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookStatusPresentation {
    pub label: &'static str,
    pub color: HookStatusColor,
}

pub const fn hook_status_presentation(status: HookStatus) -> HookStatusPresentation {
    match status {
        HookStatus::Active => HookStatusPresentation { label: "Active", color: HookStatusColor::Green },
        HookStatus::WaitingForApproval => {
            HookStatusPresentation { label: "Waiting for approval", color: HookStatusColor::Blue }
        }
        HookStatus::Changed => {
            HookStatusPresentation { label: "Changed — re-approve", color: HookStatusColor::Warning }
        }
        HookStatus::DisabledAfterFailures => {
            HookStatusPresentation { label: "Disabled after failures", color: HookStatusColor::Red }
        }
        HookStatus::Unsupported => {
            HookStatusPresentation { label: "Not supported in Aiden", color: HookStatusColor::Gray }
        }
        HookStatus::Disabled => HookStatusPresentation { label: "Off", color: HookStatusColor::Gray },
        HookStatus::Missing => {
            HookStatusPresentation { label: "Missing — tools blocked", color: HookStatusColor::Red }
        }
    }
}

pub const fn hook_needs_approval(status: HookStatus) -> bool {
    matches!(status, HookStatus::WaitingForApproval | HookStatus::Changed)
}

pub const fn hook_switch_on(status: HookStatus) -> bool {
    matches!(status, HookStatus::Active)
}

pub const fn hook_switch_available(status: HookStatus) -> bool {
    !matches!(
        status,
        HookStatus::Unsupported | HookStatus::Missing | HookStatus::WaitingForApproval | HookStatus::Changed
    )
}

fn folder_name(root: &str) -> &str {
    root.split(['/', '\\']).rfind(|part| !part.is_empty()).unwrap_or(root)
}

pub fn hook_scope_label(scope: &HookScope, workspaces: &[HooksWorkspaceLabel]) -> String {
    match scope {
        HookScope::Global => "Global".to_owned(),
        HookScope::Workspace { workspace_root } => workspaces
            .iter()
            .find(|w| w.workspace_root == *workspace_root)
            .map(|w| w.name.clone())
            .unwrap_or_else(|| folder_name(workspace_root).to_owned()),
        HookScope::Chat { .. } => "Chat hooks".to_owned(),
        HookScope::Bot { .. } => "Bot hooks".to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookScopeGroup {
    pub key: String,
    pub title: String,
    pub detail: Option<String>,
    pub scope: HookScope,
    pub hooks: Vec<HookListing>,
    pub file_problems: Vec<String>,
    pub file_warnings: Vec<String>,
}

const fn scope_order(kind: HookScopeKind) -> u8 {
    match kind {
        HookScopeKind::Global => 0,
        HookScopeKind::Workspace => 1,
        HookScopeKind::Bot => 2,
        HookScopeKind::Chat => 3,
    }
}

/// Group hooks by scope in canonical order (global -> workspaces -> Bots -> chats).
pub fn group_hooks_by_scope(
    hooks: &[HookListing],
    workspace_files: &[HookWorkspaceFileStatus],
    workspaces: &[HooksWorkspaceLabel],
) -> Vec<HookScopeGroup> {
    let mut groups: IndexMap<String, HookScopeGroup> = IndexMap::new();
    let ensure_group = |groups: &mut IndexMap<String, HookScopeGroup>, scope: &HookScope| -> String {
        let key = hook_scope_key(scope);
        groups.entry(key.clone()).or_insert_with(|| HookScopeGroup {
            key: key.clone(),
            title: hook_scope_label(scope, workspaces),
            detail: match scope {
                HookScope::Workspace { workspace_root } => Some(workspace_root.clone()),
                HookScope::Chat { chat_id } => Some(chat_id.clone()),
                HookScope::Bot { bot_id } => Some(bot_id.clone()),
                HookScope::Global => None,
            },
            scope: scope.clone(),
            hooks: Vec::new(),
            file_problems: Vec::new(),
            file_warnings: Vec::new(),
        });
        key
    };

    for hook in hooks {
        let key = ensure_group(&mut groups, &hook.scope);
        if let Some(group) = groups.get_mut(&key) {
            group.hooks.push(hook.clone());
        }
    }
    for file in workspace_files {
        if file.problems.is_empty() && file.warnings.is_empty() {
            continue;
        }
        let scope = HookScope::Workspace { workspace_root: file.workspace_root.clone() };
        let key = ensure_group(&mut groups, &scope);
        if let Some(group) = groups.get_mut(&key) {
            group.file_problems.extend(file.problems.iter().cloned());
            group.file_warnings.extend(file.warnings.iter().cloned());
        }
    }

    let mut out: Vec<HookScopeGroup> = groups.into_values().collect();
    out.sort_by(|a, b| {
        scope_order(a.scope.kind())
            .cmp(&scope_order(b.scope.kind()))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.title.cmp(&b.title))
    });
    out
}

pub fn hook_short_digest(digest: &str) -> &str {
    &digest[..digest.len().min(12)]
}

pub fn hook_event_uses_matcher(event: &str) -> bool {
    HookEvent::parse(event).and_then(HookEvent::match_target).is_some()
}

pub fn hook_matcher_label(event: ListingEvent, matcher: &str) -> Option<String> {
    let ListingEvent::Known(ev) = event else {
        return None;
    };
    let target = ev.match_target()?;
    let trimmed = matcher.trim();
    if !trimmed.is_empty() && trimmed != "*" {
        return Some(trimmed.to_owned());
    }
    if target == HookMatchTarget::Tool { Some("Every tool".to_owned()) } else { None }
}

/// Parse result for Settings timeout field: `Ok(None)` = blank (default), `Ok(Some(n))` = valid, `Err(())` = invalid.
#[allow(clippy::result_unit_err, reason = "tri-state: Ok(Some(n)), Ok(None), Err(())")]
pub fn parse_hook_timeout_field(value: &str) -> Result<Option<u32>, ()> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    let seconds: u32 = trimmed.parse().map_err(|_| ())?;
    if (1..=HOOK_MAX_TIMEOUT_SECONDS).contains(&seconds) { Ok(Some(seconds)) } else { Err(()) }
}

pub fn is_hooks_overview(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.get("available").is_some_and(Value::is_boolean)
        && obj.get("hooks").is_some_and(Value::is_array)
        && obj.get("paused").is_some_and(Value::is_boolean)
        && obj.get("disabledByEnvironment").is_some_and(Value::is_boolean)
        && obj.get("workspaceFiles").is_some_and(Value::is_array)
        && obj.get("proposals").is_some_and(Value::is_array)
        && obj.get("workspaces").is_some_and(Value::is_array)
}
