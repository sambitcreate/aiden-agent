//! The agent's `hooks` tool for desktop workspace chats (`main/services/hooks-tool.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_json::schema::{described, literals};
use aiden_json::{Object, Value as AidenValue};
use async_trait::async_trait;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::config::{MAX_AGENT_HOOK_TIMEOUT_SECONDS, MAX_HOOK_COMMAND_LENGTH, clamp_hook_timeout, hook_scope_key};
use crate::proposal_approval::{
    HOOK_PROPOSAL_APPROVAL_KIND, HOOK_PROPOSAL_LABEL_LIMIT, HOOK_PROPOSAL_MAX_SCRIPT_FILES, HOOK_PROPOSAL_MAX_WARNINGS,
    HOOK_PROPOSAL_SCRIPT_FILE_LIMIT, HOOK_PROPOSAL_WARNING_LIMIT, HookProposalAction, HookProposalApprovalDetails,
    HookProposalApprovalHook, is_hook_proposal_approval_details,
};
use crate::service::{HookOrigin, HookProposal, HookProposalInput, HookService};
use crate::types::{
    HOOK_EVENTS, HookCommandHandler, HookListing, HookRunRecord, HookScope, HookScriptCoverage, HookSource, HookStatus,
    ListingEvent, fence_as_data,
};
use crate::workspace_chat::{WorkspaceChatHookTarget, workspace_chat_hook_scopes};

pub const HOOKS_TOOL_NAME: &str = "hooks";
pub const HOOKS_TOOL_MAX_LOG_RECORDS: usize = 10;
pub const HOOKS_TOOL_LOG_EXCERPT_CHARS: usize = 1_000;

pub(crate) fn local_computer_noun() -> &'static str {
    if cfg!(target_os = "macos") { "Mac" } else { "computer" }
}

#[derive(Debug, Clone, Default)]
pub struct HooksToolSurface {
    pub usage_source: Option<String>,
    pub interaction_surface: Option<String>,
    pub bot: bool,
    pub assistant: bool,
    pub harness_provider: bool,
    pub unattended: bool,
    pub remote_audience: bool,
    pub excluded_tool_names: HashSet<String>,
}

pub fn runs_workspace_chat_hooks(surface: &HooksToolSurface) -> bool {
    surface.usage_source.as_deref().unwrap_or("chat") == "chat"
        && surface.interaction_surface.as_deref() != Some("telegram")
        && !surface.bot
        && !surface.assistant
        && !surface.harness_provider
}

pub fn offers_hooks_tool(surface: &HooksToolSurface) -> bool {
    runs_workspace_chat_hooks(surface)
        && !surface.unattended
        && !surface.remote_audience
        && !surface.excluded_tool_names.contains(HOOKS_TOOL_NAME)
}

pub fn hooks_tool_unavailable_reason(name: &str, surface: &HooksToolSurface) -> Option<String> {
    if name != HOOKS_TOOL_NAME {
        return None;
    }
    if surface.unattended {
        return Some(format!(
            "{HOOKS_TOOL_NAME} is not available in this turn: nobody is watching this follow-up to approve a hook. Mention the hook in your reply instead."
        ));
    }
    if surface.remote_audience {
        return Some(format!(
            "{HOOKS_TOOL_NAME} is not available in this turn: the request came from a paired device, and hooks are approved only on this computer. Ask the person to open the chat here."
        ));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HooksToolApprovalOutcome {
    Allowed,
    Denied,
    TimedOut,
    Cancelled,
    Unavailable,
}

fn approval_block_reason(outcome: HooksToolApprovalOutcome) -> &'static str {
    match outcome {
        HooksToolApprovalOutcome::Denied => "The owner declined this request.",
        HooksToolApprovalOutcome::TimedOut => "The approval request timed out.",
        HooksToolApprovalOutcome::Cancelled => "The approval request was cancelled.",
        HooksToolApprovalOutcome::Unavailable => "No approval prompt was available.",
        HooksToolApprovalOutcome::Allowed => "",
    }
}

#[derive(Debug, Clone)]
pub struct HooksToolApprovalCard {
    pub summary: String,
    pub details: HookProposalApprovalDetails,
}

pub type HooksToolApprovalFn = Arc<
    dyn Fn(
            String,
            HooksToolApprovalCard,
            CancelSignal,
        ) -> Pin<Box<dyn Future<Output = Result<HooksToolApprovalOutcome, String>> + Send>>
        + Send
        + Sync,
>;

pub struct HooksToolDeps {
    pub chat_id: String,
    pub workspace_root: Option<String>,
    pub service: Arc<dyn Fn() -> Option<HookService> + Send + Sync>,
    pub request_approval: HooksToolApprovalFn,
}

fn is_unsafe_line_char(c: char) -> bool {
    let cp = c as u32;
    cp <= 0x1f
        || (0x7f..=0x9f).contains(&cp)
        || cp == 0x061c
        || cp == 0x200e
        || cp == 0x200f
        || (0x202a..=0x202e).contains(&cp)
        || cp == 0x2028
        || cp == 0x2029
        || (0x2066..=0x2069).contains(&cp)
}

fn card_line(value: &str, limit: usize) -> String {
    let replaced: String = value.chars().map(|c| if is_unsafe_line_char(c) { ' ' } else { c }).collect();
    let folded = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.chars().count() <= limit {
        folded
    } else {
        let prefix: String = folded.chars().take(limit.saturating_sub(1)).collect();
        format!("{}…", prefix.trim_end())
    }
}

fn approval_hook(event: &str, matcher: &str, handler: &HookCommandHandler) -> HookProposalApprovalHook {
    HookProposalApprovalHook {
        event: event.to_owned(),
        matcher: matcher.to_owned(),
        command: handler.command.clone(),
        timeout_seconds: clamp_hook_timeout(handler.timeout, handler.runs_async),
        runs_async: handler.runs_async == Some(true),
        fail_closed: handler.fail_closed == Some(true),
        env_allow: handler.env_allow.clone().unwrap_or_default(),
    }
}

fn scope_label(scope: &HookScope) -> String {
    match scope {
        HookScope::Workspace { workspace_root } => {
            let folder = Path::new(workspace_root)
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| card_line(s, 120))
                .unwrap_or_default();
            if folder.is_empty() { "This workspace".to_owned() } else { format!("This workspace ({folder})") }
        }
        HookScope::Chat { .. } => "This chat".to_owned(),
        HookScope::Bot { .. } => "This Bot".to_owned(),
        HookScope::Global => "Every chat".to_owned(),
    }
}

fn describe_scope(scope: &HookScope) -> &'static str {
    match scope {
        HookScope::Workspace { .. } => "workspace",
        HookScope::Chat { .. } => "chat",
        HookScope::Bot { .. } => "bot",
        HookScope::Global => "global",
    }
}

fn format_iso_millis(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let nanos = (ms.rem_euclid(1000) as u32) * 1_000_000;
    OffsetDateTime::from_unix_timestamp(secs)
        .ok()
        .and_then(|dt| dt.replace_nanosecond(nanos).ok())
        .and_then(|dt| dt.format(&Rfc3339).ok())
        .unwrap_or_else(|| format!("{ms}"))
}

fn describe_run(run: &HookRunRecord) -> String {
    let exit = if run.timed_out {
        "timed out".to_owned()
    } else {
        match run.exit_code {
            Some(c) => format!("exit {c}"),
            None => "exit none".to_owned(),
        }
    };
    let res = match run.result {
        crate::types::HookRunResultKind::Ok => "ok",
        crate::types::HookRunResultKind::Blocked => "blocked",
        crate::types::HookRunResultKind::Asked => "asked",
        crate::types::HookRunResultKind::Error => "error",
    };
    format!("{} {}: {res}, {exit}, {} ms", format_iso_millis(run.started_at), run.event, run.duration_ms)
}

fn status_str(status: HookStatus) -> &'static str {
    match status {
        HookStatus::Active => "active",
        HookStatus::WaitingForApproval => "waiting-for-approval",
        HookStatus::Changed => "changed",
        HookStatus::Disabled => "disabled",
        HookStatus::DisabledAfterFailures => "disabled-after-failures",
        HookStatus::Unsupported => "unsupported",
        HookStatus::Missing => "missing",
    }
}

fn describe_listing(hook: &HookListing) -> String {
    let repo_note = if hook.source == HookSource::WorkspaceFile { ", repo .aiden/hooks.json" } else { "" };
    let matcher_note = if hook.matcher.is_empty() { String::new() } else { format!(", matcher: {}", hook.matcher) };
    let timeout = clamp_hook_timeout(hook.handler.timeout, hook.handler.runs_async);
    let timeout_str = if timeout.fract() == 0.0 { format!("{}", timeout as i64) } else { format!("{timeout}") };
    let async_note = if hook.handler.runs_async == Some(true) { ", runs in the background" } else { "" };
    let fc_note = if hook.handler.fail_closed == Some(true) { ", fail closed" } else { "" };
    let env_note = match hook.handler.env_allow.as_deref() {
        Some(list) if !list.is_empty() => format!(", env: {}", list.join(", ")),
        _ => String::new(),
    };
    let mut lines = vec![
        format!("- {} ({}{repo_note}): {}", hook.id, describe_scope(&hook.scope), status_str(hook.status)),
        format!("  name: {}", hook.name),
        format!("  event: {}{matcher_note}", hook.configured_event),
        format!("  command: {}", hook.handler.command),
        format!("  timeout: {timeout_str} s{async_note}{fc_note}{env_note}"),
    ];
    if let Some(ref files) = hook.script_files
        && !files.is_empty()
    {
        let partial = if hook.script_coverage == Some(HookScriptCoverage::Partial) {
            " (not everything the command runs)"
        } else {
            ""
        };
        lines.push(format!("  approval covers: {}{partial}", files.join(", ")));
    } else if hook.script_coverage == Some(HookScriptCoverage::Partial) {
        lines.push("  approval covers: the command only, not everything it runs".to_owned());
    }
    if let Some(ref reason) = hook.unsupported_reason {
        lines.push(format!("  not supported: {reason}"));
    }
    if let Some(ref last_run) = hook.last_run {
        lines.push(format!("  last run: {}", describe_run(last_run)));
    }
    lines.join("\n")
}

fn describe_proposal(proposal: &HookProposal) -> String {
    let action = match proposal.action {
        HookProposalAction::Create => "create",
        HookProposalAction::Update => "update",
        HookProposalAction::Delete => "delete",
    };
    format!(
        "- {}: {action} {} ({}), waiting for the owner. {}",
        proposal.id,
        proposal.hook_id,
        describe_scope(&proposal.definition.scope),
        proposal.summary
    )
}

fn capped_excerpt(excerpt: &str) -> String {
    if excerpt.chars().count() <= HOOKS_TOOL_LOG_EXCERPT_CHARS {
        excerpt.to_owned()
    } else {
        let prefix: String = excerpt.chars().take(HOOKS_TOOL_LOG_EXCERPT_CHARS).collect();
        format!("{prefix}… (truncated)")
    }
}

fn approval_details(proposal: &HookProposal, existing: Option<&HookListing>) -> HookProposalApprovalDetails {
    let def = &proposal.definition;
    let script_files: Vec<String> = proposal
        .script_files
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|f| card_line(f, HOOK_PROPOSAL_SCRIPT_FILE_LIMIT))
        .filter(|s| !s.is_empty())
        .take(HOOK_PROPOSAL_MAX_SCRIPT_FILES)
        .collect();
    let previous = if proposal.action == HookProposalAction::Update
        && let Some(ex) = existing
        && let ListingEvent::Known(ev) = ex.event
    {
        Some(approval_hook(ev.as_str(), &ex.matcher, &ex.handler))
    } else {
        None
    };
    let hook = approval_hook(def.event.as_str(), &def.matcher, &def.handler);
    let name = card_line(&def.name, HOOK_PROPOSAL_LABEL_LIMIT);
    HookProposalApprovalDetails {
        kind: HOOK_PROPOSAL_APPROVAL_KIND.to_owned(),
        action: proposal.action,
        name: if name.is_empty() { "Hook".to_owned() } else { name },
        scope_label: scope_label(&def.scope),
        warnings: proposal
            .warnings
            .iter()
            .map(|w| card_line(w, HOOK_PROPOSAL_WARNING_LIMIT))
            .filter(|s| !s.is_empty())
            .take(HOOK_PROPOSAL_MAX_WARNINGS)
            .collect(),
        previous,
        digest_prefix: def.digest[..def.digest.len().min(12)].to_owned(),
        event: hook.event,
        matcher: hook.matcher,
        command: hook.command,
        timeout_seconds: hook.timeout_seconds,
        runs_async: hook.runs_async,
        fail_closed: hook.fail_closed,
        env_allow: hook.env_allow,
        script_files: if script_files.is_empty() { None } else { Some(script_files) },
        script_coverage: proposal.script_coverage.map(|HookScriptCoverage::Partial| "partial".to_owned()),
    }
}

/// The `hooks` [`AgentTool`] implementation.
pub struct HooksTool {
    deps: HooksToolDeps,
    scopes: Vec<HookScope>,
    own_scope_keys: HashSet<String>,
    all_scope_keys: HashSet<String>,
    description: String,
    parameters: AidenValue,
}

impl HooksTool {
    pub fn new(deps: HooksToolDeps) -> Self {
        let scopes = workspace_chat_hook_scopes(&WorkspaceChatHookTarget {
            chat_id: deps.chat_id.clone(),
            workspace_root: deps.workspace_root.clone(),
        });
        let own_scope_keys = scopes.iter().filter(|s| !matches!(s, HookScope::Global)).map(hook_scope_key).collect();
        let all_scope_keys = scopes.iter().map(hook_scope_key).collect();
        let noun = local_computer_noun();
        let description = [
            "Read and propose Aiden hooks: shell commands Aiden runs at lifecycle events of this chat (before or after a tool, when a prompt is sent, at session start, when a turn stops).".to_owned(),
            format!("Actions: \"list\" shows this chat's hooks and pending proposals; \"propose\" asks the owner to add, change (hookId) or delete (change \"delete\", hookId) a workspace or chat hook, and waits for their answer on their {noun};"),
            "\"disable\" turns off a workspace or chat hook an agent proposed (hooks the owner added are turned off only in Settings → Skills & Connectors → Hooks, and only the owner can turn one back on); \"test\" shows the last run, since only the owner can run a test from Settings → Skills & Connectors → Hooks; \"logs\" shows recent runs.".to_owned(),
            format!("Agent hooks stop after at most {} seconds. Global hooks and a repo's .aiden/hooks.json are managed in Settings → Skills & Connectors → Hooks only. Load the aiden-hooks skill for the hook protocol.", MAX_AGENT_HOOK_TIMEOUT_SECONDS as u32),
        ]
        .join(" ");
        let events_str = HOOK_EVENTS.iter().map(|e| e.as_str()).collect::<Vec<_>>().join(", ");
        let parameters = aiden_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["action"],
            "properties": {
                "action": described(literals(&["list", "propose", "disable", "test", "logs"]), "What to do."),
                "change": described(
                    literals(&["create", "update", "delete"]),
                    "propose only. Defaults to \"update\" with hookId, else \"create\".",
                ),
                "hookId": {
                    "type": "string",
                    "maxLength": 300,
                    "description": "The hook's id from \"list\". Required for disable, test, logs, and to update or delete."
                },
                "scope": described(
                    literals(&["workspace", "chat"]),
                    "propose create: \"workspace\" runs in every chat of this folder, \"chat\" only in this chat.",
                ),
                "event": {
                    "type": "string",
                    "maxLength": 40,
                    "description": format!(
                        "propose: one of {events_str}. WorktreeSetup takes scope \"workspace\" only; RoutineRun and RoutineFailed run only for global and Bot hooks, which the owner adds in Settings → Skills & Connectors → Hooks."
                    )
                },
                "matcher": {
                    "type": "string",
                    "maxLength": 500,
                    "description": "propose: tool names for PreToolUse/PostToolUse (for example \"run_command|Bash\" or \"write_file|edit_file\"); startup, resume or compact for SessionStart; manual or auto for PreCompact; permission_prompt or elicitation_dialog for Notification. Other events ignore it. Empty matches all."
                },
                "command": {
                    "type": "string",
                    "maxLength": MAX_HOOK_COMMAND_LENGTH,
                    "description": "propose: the shell command. It receives the event as JSON on stdin and runs in the workspace folder."
                },
                "timeout": {
                    "type": "number",
                    "minimum": 1,
                    "maximum": MAX_AGENT_HOOK_TIMEOUT_SECONDS,
                    "description": format!("propose: seconds, at most {MAX_AGENT_HOOK_TIMEOUT_SECONDS}.")
                },
                "failClosed": {
                    "type": "boolean",
                    "description": "propose, PreToolUse only: block the tool when the hook crashes or times out."
                },
                "async": {
                    "type": "boolean",
                    "description": "propose: run it in the background. Aiden doesn't wait for it, so it can't block or add context; its systemMessage reaches the person when it finishes. Not with failClosed."
                },
                "envAllow": {
                    "type": "array",
                    "items": { "type": "string", "maxLength": 128 },
                    "maxItems": 32,
                    "description": "propose: extra environment variable names the command may read. Names only, never values."
                },
                "name": { "type": "string", "maxLength": 80, "description": "propose: a short name shown in Settings → Skills & Connectors → Hooks." }
            }
        });
        Self { deps, scopes, own_scope_keys, all_scope_keys, description, parameters }
    }

    fn text_result(value: String) -> AgentToolResult {
        AgentToolResult::text(value)
    }

    fn fail(msg: impl Into<String>) -> ToolFailure {
        ToolFailure(msg.into())
    }

    fn require_service(&self) -> Result<HookService, ToolFailure> {
        (self.deps.service)().ok_or_else(|| Self::fail("Hooks are not available right now."))
    }

    fn require_hook_id(args: &serde_json::Map<String, Value>, action: &str) -> Result<String, ToolFailure> {
        let id = args
            .get("hookId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Self::fail(format!("\"{action}\" needs the hookId from \"list\".")))?;
        Ok(id.to_owned())
    }

    async fn find_visible(&self, service: &HookService, hook_id: &str) -> Result<HookListing, ToolFailure> {
        let listed = service.list_hooks(Some(&self.scopes)).await.map_err(Self::fail)?;
        let listing = listed
            .hooks
            .into_iter()
            .find(|h| h.id == hook_id)
            .filter(|h| self.all_scope_keys.contains(&hook_scope_key(&h.scope)))
            .ok_or_else(|| Self::fail(format!("There is no hook {hook_id} in this chat. Use \"list\" for the ids.")))?;
        Ok(listing)
    }

    async fn find_own(&self, service: &HookService, hook_id: &str, verb: &str) -> Result<HookListing, ToolFailure> {
        let listing = self.find_visible(service, hook_id).await?;
        if matches!(listing.scope, HookScope::Global) {
            return Err(Self::fail(format!(
                "Global hooks can only be {verb} by the owner in Settings → Skills & Connectors → Hooks."
            )));
        }
        if listing.source == HookSource::WorkspaceFile {
            return Err(Self::fail(format!(
                "Hooks in the repo's .aiden/hooks.json can't be {verb} from a chat. The owner manages them in Settings → Skills & Connectors → Hooks, or the file can be edited."
            )));
        }
        if !self.own_scope_keys.contains(&hook_scope_key(&listing.scope)) {
            return Err(Self::fail(format!("Hook {hook_id} does not belong to this chat or its workspace.")));
        }
        Ok(listing)
    }

    fn proposal_scope(&self, requested: Option<&str>) -> Result<HookScope, ToolFailure> {
        match requested {
            Some("workspace") => {
                let Some(ref root) = self.deps.workspace_root else {
                    return Err(Self::fail(
                        "This chat has no folder, so it can't have workspace hooks. Propose a chat hook instead.",
                    ));
                };
                Ok(HookScope::Workspace { workspace_root: root.clone() })
            }
            Some("chat") => Ok(HookScope::Chat { chat_id: self.deps.chat_id.clone() }),
            _ => Err(Self::fail(
                "Say which scope: \"workspace\" (every chat in this folder) or \"chat\" (this chat only). Global hooks are added in Settings → Skills & Connectors → Hooks.",
            )),
        }
    }

    fn recent_runs(service: &HookService, hook_id: &str) -> Vec<HookRunRecord> {
        let mut runs = service.get_run_log(hook_id);
        runs.sort_by_key(|a| std::cmp::Reverse(a.started_at));
        runs.truncate(HOOKS_TOOL_MAX_LOG_RECORDS);
        runs
    }

    fn fenced_runs(runs: &[HookRunRecord]) -> String {
        let body = runs
            .iter()
            .map(|r| {
                let out = if r.output_excerpt.is_empty() {
                    "(no output)".to_owned()
                } else {
                    capped_excerpt(&r.output_excerpt)
                };
                format!("{}\n{out}", describe_run(r))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        fence_as_data("Hook runs", &body)
    }

    fn handler_from(args: &serde_json::Map<String, Value>, existing: Option<&HookCommandHandler>) -> Value {
        let command = args
            .get("command")
            .and_then(Value::as_str)
            .or_else(|| existing.map(|e| e.command.as_str()))
            .unwrap_or("")
            .trim()
            .to_owned();
        let timeout = args.get("timeout").and_then(Value::as_f64).or_else(|| existing.and_then(|e| e.timeout));
        let fail_closed =
            args.get("failClosed").and_then(Value::as_bool).or_else(|| existing.and_then(|e| e.fail_closed));
        let runs_async = args.get("async").and_then(Value::as_bool).or_else(|| existing.and_then(|e| e.runs_async));
        let env_allow: Option<Vec<String>> = args
            .get("envAllow")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).map(ToOwned::to_owned).collect())
            .or_else(|| existing.and_then(|e| e.env_allow.clone()));

        let mut obj = serde_json::Map::new();
        obj.insert("type".to_owned(), Value::String("command".to_owned()));
        obj.insert("command".to_owned(), Value::String(command));
        if let Some(t) = timeout {
            obj.insert("timeout".to_owned(), json!(t));
        }
        if let Some(fc) = fail_closed {
            obj.insert("failClosed".to_owned(), Value::Bool(fc));
        }
        if let Some(a) = runs_async {
            obj.insert("async".to_owned(), Value::Bool(a));
        }
        if let Some(env) = env_allow
            && !env.is_empty()
        {
            obj.insert("envAllow".to_owned(), json!(env));
        }
        Value::Object(obj)
    }
}

#[async_trait]
impl AgentTool for HooksTool {
    fn name(&self) -> &str {
        HOOKS_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Hooks"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &AidenValue {
        &self.parameters
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        raw_arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if signal.is_cancelled() {
            return Err(Self::fail("The hooks action was cancelled."));
        }
        let arguments: serde_json::Map<String, Value> =
            serde_json::to_value(&raw_arguments).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let action = arguments.get("action").and_then(Value::as_str).unwrap_or("");
        match action {
            "list" => {
                let service = self.require_service()?;
                let listed = service.list_hooks(Some(&self.scopes)).await.map_err(Self::fail)?;
                let proposals: Vec<HookProposal> = service
                    .list_proposals()
                    .into_iter()
                    .filter(|p| self.own_scope_keys.contains(&hook_scope_key(&p.definition.scope)))
                    .collect();
                let mut notes = Vec::new();
                if listed.disabled_by_environment {
                    notes.push(format!(
                        "Hooks are turned off on this {} (AIDEN_HOOKS=0), so none run.",
                        local_computer_noun()
                    ));
                } else if listed.paused {
                    notes.push(
                        "The owner paused all hooks in Settings → Skills & Connectors → Hooks, so none run until they resume them."
                            .to_owned(),
                    );
                }
                if self.deps.workspace_root.is_none() {
                    notes.push("This chat has no folder, so only chat hooks can be proposed.".to_owned());
                }
                for file in &listed.workspace_files {
                    if !file.problems.is_empty() {
                        notes.push(format!(
                            "The repo's .aiden/hooks.json has {} problem(s); the owner sees them in Settings → Skills & Connectors → Hooks.",
                            file.problems.len()
                        ));
                    }
                }
                let mut body_parts = vec![if listed.hooks.is_empty() {
                    "No hooks apply to this chat.".to_owned()
                } else {
                    listed.hooks.iter().map(describe_listing).collect::<Vec<_>>().join("\n")
                }];
                if !proposals.is_empty() {
                    body_parts.push(String::new());
                    body_parts.push("Pending proposals:".to_owned());
                    for p in &proposals {
                        body_parts.push(describe_proposal(p));
                    }
                }
                let fenced = fence_as_data("Hooks for this chat", &body_parts.join("\n"));
                notes.push(fenced);
                Ok(Self::text_result(notes.join("\n\n")))
            }
            "disable" => {
                let service = self.require_service()?;
                let hook_id = Self::require_hook_id(&arguments, "disable")?;
                let listing = self.find_own(&service, &hook_id, "turned off").await?;
                if listing.source != HookSource::Agent {
                    return Err(Self::fail(format!(
                        "Hook {hook_id} was added by the owner, so only they can turn it off. Ask them to switch it off in Settings → Skills & Connectors → Hooks."
                    )));
                }
                if matches!(listing.status, HookStatus::Disabled | HookStatus::DisabledAfterFailures) {
                    return Ok(Self::text_result(format!("Hook {hook_id} is already off.")));
                }
                service.set_enabled(&hook_id, false).await.map_err(Self::fail)?;
                Ok(Self::text_result(format!(
                    "Turned off hook {hook_id}. Only the owner can turn it back on, from Settings → Skills & Connectors → Hooks or by approving a new proposal."
                )))
            }
            "test" => {
                let service = self.require_service()?;
                let hook_id = Self::require_hook_id(&arguments, "test")?;
                let _ = self.find_visible(&service, &hook_id).await?;
                let runs = Self::recent_runs(&service, &hook_id);
                let lead = format!(
                    "You can't run a hook. Ask the owner to press Test on hook {hook_id} in Settings → Skills & Connectors → Hooks; it runs against a sample event and shows the result there."
                );
                if let Some(last) = runs.first() {
                    Ok(Self::text_result(format!(
                        "{lead}\n\nIts last run:\n\n{}",
                        Self::fenced_runs(std::slice::from_ref(last))
                    )))
                } else {
                    Ok(Self::text_result(format!("{lead}\n\nIt has not run yet.")))
                }
            }
            "logs" => {
                let service = self.require_service()?;
                let hook_id = Self::require_hook_id(&arguments, "logs")?;
                let _ = self.find_visible(&service, &hook_id).await?;
                let runs = Self::recent_runs(&service, &hook_id);
                if runs.is_empty() {
                    Ok(Self::text_result(format!("Hook {hook_id} has not run yet.")))
                } else {
                    Ok(Self::text_result(format!(
                        "The last {} run(s) of hook {hook_id}, newest first:\n\n{}",
                        runs.len(),
                        Self::fenced_runs(&runs)
                    )))
                }
            }
            "propose" => {
                let service = self.require_service()?;
                let change = arguments.get("change").and_then(Value::as_str).unwrap_or_else(|| {
                    if arguments.get("hookId").and_then(Value::as_str).is_some() { "update" } else { "create" }
                });
                let mut existing: Option<HookListing> = None;
                let proposal = if change == "create" {
                    if arguments.get("hookId").and_then(Value::as_str).is_some() {
                        return Err(Self::fail("To change an existing hook use change \"update\"."));
                    }
                    let event = arguments.get("event").and_then(Value::as_str).filter(|s| !s.is_empty());
                    let cmd = arguments.get("command").and_then(Value::as_str).filter(|s| !s.is_empty());
                    let (Some(event), Some(_)) = (event, cmd) else {
                        return Err(Self::fail("A new hook needs an event and a command."));
                    };
                    let scope = self.proposal_scope(arguments.get("scope").and_then(Value::as_str))?;
                    service
                        .propose_hook(HookProposalInput {
                            origin: HookOrigin::Agent,
                            scope,
                            event: event.to_owned(),
                            matcher: arguments.get("matcher").and_then(Value::as_str).map(|s| s.trim().to_owned()),
                            handler: Some(Self::handler_from(&arguments, None)),
                            name: arguments
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned),
                            existing_id: None,
                            delete: false,
                        })
                        .await
                        .map_err(Self::fail)?
                } else {
                    let hook_id = Self::require_hook_id(&arguments, "propose")?;
                    let verb = if change == "delete" { "deleted" } else { "changed" };
                    let ex = self.find_own(&service, &hook_id, verb).await?;
                    if let Some(req_scope) = arguments.get("scope").and_then(Value::as_str) {
                        let requested = self.proposal_scope(Some(req_scope))?;
                        if hook_scope_key(&requested) != hook_scope_key(&ex.scope) {
                            return Err(Self::fail(
                                "A hook can't move to another scope. Propose a new one there instead.",
                            ));
                        }
                    }
                    let ListingEvent::Known(ex_event) = ex.event else {
                        return Err(Self::fail(format!(
                            "Hook {hook_id} uses an event Aiden does not support; the owner manages it in Settings → Skills & Connectors → Hooks."
                        )));
                    };
                    let input = if change == "delete" {
                        HookProposalInput {
                            origin: HookOrigin::Agent,
                            scope: ex.scope.clone(),
                            existing_id: Some(hook_id),
                            delete: true,
                            event: ex_event.as_str().to_owned(),
                            matcher: None,
                            handler: None,
                            name: None,
                        }
                    } else {
                        HookProposalInput {
                            origin: HookOrigin::Agent,
                            scope: ex.scope.clone(),
                            existing_id: Some(hook_id),
                            delete: false,
                            event: arguments
                                .get("event")
                                .and_then(Value::as_str)
                                .unwrap_or(ex_event.as_str())
                                .to_owned(),
                            matcher: Some(
                                arguments
                                    .get("matcher")
                                    .and_then(Value::as_str)
                                    .unwrap_or(&ex.matcher)
                                    .trim()
                                    .to_owned(),
                            ),
                            handler: Some(Self::handler_from(&arguments, Some(&ex.handler))),
                            name: arguments
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned),
                        }
                    };
                    existing = Some(ex);
                    service.propose_hook(input).await.map_err(Self::fail)?
                };

                let details = approval_details(&proposal, existing.as_ref());
                let details_val = serde_json::to_value(&details).unwrap_or(Value::Null);
                if !is_hook_proposal_approval_details(&details_val) {
                    service.reject_proposal(&proposal.id);
                    return Err(Self::fail(
                        "The owner couldn't review this hook safely: its command or matcher has control or invisible characters, or a field is too long. Rewrite it in plain text.",
                    ));
                }
                let verb = match proposal.action {
                    HookProposalAction::Delete => "delete",
                    HookProposalAction::Update => "change",
                    HookProposalAction::Create => "add",
                };
                let card = HooksToolApprovalCard {
                    summary: format!(
                        "Aiden wants to {verb} a hook. Review and approve it on the computer running this chat. {}",
                        card_line(&proposal.summary, 600)
                    ),
                    details,
                };
                let outcome = match (self.deps.request_approval)(tool_call_id.to_owned(), card, signal).await {
                    Ok(o) => o,
                    Err(err) => {
                        service.reject_proposal(&proposal.id);
                        return Err(Self::fail(err));
                    }
                };
                if outcome != HooksToolApprovalOutcome::Allowed {
                    service.reject_proposal(&proposal.id);
                    return Ok(Self::text_result(if outcome == HooksToolApprovalOutcome::Denied {
                        "The owner declined this hook. Don't propose it again unless they ask for it.".to_owned()
                    } else {
                        format!("{} The hook proposal was withdrawn.", approval_block_reason(outcome))
                    }));
                }
                match service.approve_proposal(&proposal.id).await {
                    Err(reason) => Ok(Self::text_result(format!(
                        "The owner approved the hook, but it could not be saved: {reason}"
                    ))),
                    Ok(_) => {
                        if proposal.action == HookProposalAction::Delete {
                            return Ok(Self::text_result(format!(
                                "The owner approved. Hook {} is deleted and won't run again.",
                                proposal.hook_id
                            )));
                        }
                        let state = service.list_hooks(Some(&self.scopes)).await.map_err(Self::fail)?;
                        let paused_note = if state.disabled_by_environment {
                            format!(
                                " Hooks are turned off on this {} (AIDEN_HOOKS=0), so it won't run until they're turned back on.",
                                local_computer_noun()
                            )
                        } else if state.paused {
                            " All hooks are paused in Settings → Skills & Connectors → Hooks, so it won't run until the owner resumes them."
                                .to_owned()
                        } else {
                            String::new()
                        };
                        let past = if proposal.action == HookProposalAction::Update { "updated" } else { "saved" };
                        Ok(Self::text_result(format!(
                            "The owner approved. Hook {} is {past} and runs from the next matching {} event; it doesn't run for this tool call.{paused_note}",
                            proposal.hook_id, proposal.definition.event
                        )))
                    }
                }
            }
            _ => Err(Self::fail("Use action \"list\", \"propose\", \"disable\", \"test\" or \"logs\".")),
        }
    }
}
