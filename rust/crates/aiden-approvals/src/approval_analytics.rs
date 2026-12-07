//! Ports main/services/approval-gate/approval-analytics.ts
//!
//! What an approval card's analytics may say: its kind, the mode it was asked under, which chat
//! asked, and how it was answered. Enums only; never the tool's arguments, the summary, a path or a
//! command (docs/analytics.md, "approval_shown" and "approval_answered").

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_analytics::event::{
    ApprovalCard, ApprovalChat, ApprovalKind, ApprovalMode, ApprovalModeChoice, ApprovalModeScope, ApprovalScope, Event,
};
use aiden_json::Value;
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use crate::approval_mode::ApprovalMode as GateApprovalMode;
use crate::coordinator::{ApprovalAnalytics, ToolApprovalPrompt};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `ApprovalAnalyticsKind`.
pub type ApprovalAnalyticsKind = ApprovalKind;
/// `ApprovalAnalyticsMode`.
pub type ApprovalAnalyticsMode = ApprovalMode;
/// `ApprovalAnalyticsChat`.
pub type ApprovalAnalyticsChat = ApprovalChat;
/// `ApprovalAnalyticsAnswer`.
pub type ApprovalAnalyticsAnswer = ApprovalScope;

/// `reportAnalyticsEvent` for one card.
pub type ReportEvent = Arc<dyn Fn(&Event) + Send + Sync>;

/// A reporter that drops every event.
pub fn no_report() -> ReportEvent {
    Arc::new(|_| {})
}

fn details_kind(details: Option<&Value>) -> Option<&str> {
    let details = details?.as_object()?;
    if details.get("kind")?.as_str().is_some_and(|kind| !kind.is_empty()) {
        details.get("kind")?.as_str()
    } else {
        None
    }
}

fn kind_from_details(kind: &str) -> Option<ApprovalKind> {
    match kind {
        "scheduled-task" | "assistant-automation" => Some(ApprovalKind::Schedule),
        "subagent-workspace-write" | "subagent-mcp-mutation" | "subagent-shell" | "subagent-run-grant" => {
            Some(ApprovalKind::Subagent)
        }
        "form-fill-batch" => Some(ApprovalKind::FormFill),
        "hook-proposal" => Some(ApprovalKind::Hook),
        "computer-use-access" => Some(ApprovalKind::ComputerUse),
        "model-classification" => Some(ApprovalKind::Classifier),
        _ => None,
    }
}

/// `approvalAnalyticsKind`: the card's kind, from its tool and the specialized review it carries.
pub fn approval_analytics_kind(tool_name: &str, details: Option<&Value>, preview_kind: Option<&str>) -> ApprovalKind {
    if let Some(kind) = details_kind(details).and_then(kind_from_details) {
        return kind;
    }
    if tool_name == "classify" {
        return ApprovalKind::Classifier;
    }
    if tool_name == "computer_use" {
        return ApprovalKind::ComputerUse;
    }
    if tool_name == "form_fill" {
        return ApprovalKind::FormFill;
    }
    if preview_kind == Some("command") || matches!(tool_name, "run_command" | "background_job") {
        return ApprovalKind::Command;
    }
    if preview_kind == Some("file") || matches!(tool_name, "edit_file" | "write_file" | "delete_file" | "move_file") {
        return ApprovalKind::File;
    }
    ApprovalKind::Tool
}

/// `approvalAnalyticsChat`: which chat asked.
pub fn approval_analytics_chat(surface: &str, details: Option<&Value>) -> ApprovalChat {
    if surface == "bot" {
        return ApprovalChat::Bot;
    }
    if details_kind(details).is_some_and(|kind| kind.starts_with("subagent-")) {
        return ApprovalChat::Subagent;
    }
    ApprovalChat::Workspace
}

/// `approvalAnalyticsMode`.
pub fn approval_analytics_mode(permission: Option<&str>) -> ApprovalMode {
    match permission {
        Some("full") => ApprovalMode::Full,
        Some("read-only") => ApprovalMode::ReadOnly,
        Some("none") => ApprovalMode::None,
        _ => ApprovalMode::Ask,
    }
}

/// `approvalAnalyticsMode` for a gate mode (the chosen mode, not a folder access).
pub fn approval_analytics_gate_mode(mode: GateApprovalMode) -> ApprovalMode {
    match mode {
        GateApprovalMode::Ask => ApprovalMode::Ask,
        GateApprovalMode::Auto => ApprovalMode::Auto,
        GateApprovalMode::Never => ApprovalMode::Never,
    }
}

/// `approvalAnalyticsAnswer`: how far an answer reached.
pub fn approval_analytics_answer(allowed: bool, scope: Option<ToolApprovalScope>, surface: &str) -> ApprovalScope {
    if !allowed {
        return ApprovalScope::Deny;
    }
    match scope {
        Some(ToolApprovalScope::Chat) => ApprovalScope::Chat,
        Some(ToolApprovalScope::Always) if surface == "bot" => ApprovalScope::Bot,
        Some(ToolApprovalScope::Always) | Some(ToolApprovalScope::Workspace) => ApprovalScope::Workspace,
        _ => ApprovalScope::Once,
    }
}

/// `ApprovalAnalyticsSource`.
#[derive(Clone)]
pub struct ApprovalAnalyticsSource {
    /// `workspace` or `bot`.
    pub surface: &'static str,
    /// The mode the stream's cards are asked under.
    pub mode: Arc<dyn Fn(&str) -> ApprovalMode + Send + Sync>,
}

/// One shown card, before its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShownApproval {
    kind: ApprovalKind,
    mode: ApprovalMode,
    chat: ApprovalChat,
}

/// `ApprovalAnalytics`: one `approval_shown` per published card and at most one
/// `approval_answered`, by the person.
pub struct ApprovalCardAnalytics {
    source: ApprovalAnalyticsSource,
    report: ReportEvent,
    shown_cards: Mutex<HashMap<String, ShownApproval>>,
}

impl ApprovalCardAnalytics {
    /// A card counter for one surface.
    pub fn new(source: ApprovalAnalyticsSource, report: ReportEvent) -> Self {
        Self { source, report, shown_cards: Mutex::new(HashMap::new()) }
    }

    /// `shown(prompt)`.
    pub fn shown(&self, prompt: &ToolApprovalPrompt) {
        // Analytics never breaks the card.
        let card = ShownApproval {
            kind: approval_analytics_kind(
                &prompt.tool_name,
                prompt.details.as_ref(),
                prompt.preview.as_ref().and_then(|preview| preview.as_object()?.get("kind")?.as_str()),
            ),
            mode: (self.source.mode)(&prompt.stream_id),
            chat: approval_analytics_chat(surface_of(self.source.surface), prompt.details.as_ref()),
        };
        lock(&self.shown_cards).insert(prompt.approval_id.clone(), card);
        (self.report)(&Event::ApprovalShown(ApprovalCard { kind: card.kind, mode: card.mode, chat: card.chat }));
    }

    /// `answered(approvalId, allowed, scope)`.
    pub fn answered(&self, approval_id: &str, allowed: bool, scope: Option<ToolApprovalScope>) {
        let card = lock(&self.shown_cards).remove(approval_id);
        let Some(card) = card else { return };
        (self.report)(&Event::ApprovalAnswered {
            card: ApprovalCard { kind: card.kind, mode: card.mode, chat: card.chat },
            scope: approval_analytics_answer(allowed, scope, surface_of(self.source.surface)),
        });
    }

    /// The card left without the person's answer.
    pub fn forget(&self, approval_id: &str) {
        lock(&self.shown_cards).remove(approval_id);
    }
}

fn surface_of(surface: &str) -> &'static str {
    if surface == "bot" { "bot" } else { "workspace" }
}

impl ApprovalAnalytics for ApprovalCardAnalytics {
    fn shown(&self, prompt: &ToolApprovalPrompt) {
        ApprovalCardAnalytics::shown(self, prompt);
    }

    fn answered(&self, approval_id: &str, allowed: bool, scope: Option<ToolApprovalScope>) {
        ApprovalCardAnalytics::answered(self, approval_id, allowed, scope);
    }

    fn forget(&self, approval_id: &str) {
        ApprovalCardAnalytics::forget(self, approval_id);
    }
}

/// `reportApprovalModeChanged`: count the person choosing an approval mode.
pub fn report_approval_mode_changed(
    report: &ReportEvent,
    scope: ApprovalModeScope,
    before: Option<GateApprovalMode>,
    after: Option<GateApprovalMode>,
) {
    if before == after {
        return;
    }
    if scope == ApprovalModeScope::Global && after.is_none() {
        return;
    }
    let mode = after.map_or(ApprovalModeChoice::Global, |mode| match mode {
        GateApprovalMode::Ask => ApprovalModeChoice::Ask,
        GateApprovalMode::Auto => ApprovalModeChoice::Auto,
        GateApprovalMode::Never => ApprovalModeChoice::Never,
    });
    report(&Event::ApprovalModeChanged { mode, scope });
}
