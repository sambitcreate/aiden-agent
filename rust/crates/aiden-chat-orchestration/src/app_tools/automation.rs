//! `aiden_propose_automation` (`automation-propose-tool.ts`): workspace hooks, helper agents,
//! `WATCHDOG.md` and workflows, each reviewed in full before it is written and trusted.

use std::sync::Arc;

use aiden_app_proposals::{DetailRow, ProposalKind};
use aiden_core::utf16_len;
use aiden_hooks::config::{
    HandlerValidation, MAX_AGENT_HOOK_TIMEOUT_SECONDS, ValidateHandlerOptions, hook_event_scope_problem,
    validate_hook_handler,
};
use aiden_hooks::matcher::compile_hook_matcher;
use aiden_hooks::types::{HookEvent, HookScopeKind};
use aiden_json::json;
use aiden_subagents::agent_memory::scan_memory_text;
use aiden_subagents::custom_agents::parse_custom_subagent_definition;
use aiden_tools::seam::ToolSpec;

use super::skill::{FileScope, is_file_slug};
use super::{Call, Declaration, Outcome, ProposalTurn, Record, answer, schema, strings, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_propose_automation";
/// Its `load_tools` line.
pub const SUMMARY: &str = "Propose workspace/global Hooks, custom Markdown subagents, workspace WATCHDOG.md, or workspace workflows (.mjs) via host-only 1-click cards.";

const MAX_WATCHDOG_BYTES: usize = 16 * 1024;
const DEFAULT_TIMEOUT_SECONDS: i64 = 15;
const NO_HOOKS: &str = "Hooks cannot be proposed from this chat surface.";

/// A saved hook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct SavedHook {
    pub id: String,
    pub name: Option<String>,
    pub event: String,
    pub scope: String,
    pub matcher: Option<String>,
    pub env_allow: Vec<String>,
    pub command: String,
    pub digest: String,
    pub workspace_id: Option<String>,
}

/// A workspace hook to store as a pending hook proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct HookDraft {
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
    pub timeout_seconds: i64,
    pub fail_closed: Option<bool>,
    pub name: Option<String>,
}

/// The hook service's own proposal, whose digest covers the scripts the command runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct PreparedHook {
    pub proposal_id: String,
    pub digest: String,
    pub warnings: Vec<String>,
    pub script_files: Vec<String>,
}

/// What the tool needs from the app.
pub trait AutomationProposePort: Send + Sync {
    /// One saved hook that this chat may see.
    fn hook(&self, id: &str) -> Result<Option<SavedHook>, String>;
    /// Stores the hook proposal the card approves.
    fn prepare_hook(&self, draft: &HookDraft) -> Result<PreparedHook, String>;
    /// Checks a workflow's name and script (`validateWorkflowScriptAst`).
    fn check_workflow(&self, name: &str, source: &str) -> Result<(), String>;
    /// Whether the card would replace a file, given its path under the scope's folder.
    fn exists(&self, scope: FileScope, relative_path: &str) -> Result<bool, String>;
}

/// What an `agent.propose` card writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Artifact {
    /// `.aiden/agents/<slug>.md`.
    Agent,
    /// `.aiden/WATCHDOG.md`.
    Watchdog,
    /// `.aiden/workflows/<slug>.mjs`.
    Workflow,
}

impl Artifact {
    /// The stored `artifactKind`.
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Agent, Self::Watchdog, Self::Workflow].into_iter().find(|kind| kind.as_str() == text)
    }

    /// Its spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Watchdog => "watchdog",
            Self::Workflow => "workflow",
        }
    }

    /// The file, under the workspace or the home folder.
    pub fn path(self, slug: &str) -> Vec<String> {
        match self {
            Self::Agent => vec![".aiden".into(), "agents".into(), format!("{slug}.md")],
            Self::Watchdog => vec![".aiden".into(), "WATCHDOG.md".into()],
            Self::Workflow => vec![".aiden".into(), "workflows".into(), format!("{slug}.mjs")],
        }
    }
}

/// `DISALLOWED_WATCHDOG_CHARS`: control and text-direction characters.
fn is_hidden_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{61c}'
        | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `WATCHDOG_ENVELOPE_PATTERN`: tags Aiden wraps guidance and tasks in.
fn has_envelope_tag(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.match_indices('<').any(|(at, _)| {
        let tag = &lower[at + 1..];
        let tag = tag.strip_prefix('/').unwrap_or(tag);
        let whole = |name: &str| {
            tag.strip_prefix(name)
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        };
        tag.starts_with("aiden_")
            || ["trusted_watchdog_guidance", "child_task", "changed_files", "lsp_diagnostics", "recent_work"]
                .into_iter()
                .any(whole)
    })
}

/// `validateWatchdogGuidanceDraft`. Checked when the card is made and again when it is applied.
pub fn check_watchdog(content: &str) -> Result<String, String> {
    if content.trim().is_empty() {
        return Err("WATCHDOG.md content cannot be empty.".to_owned());
    }
    let text = format!("{}\n", content.trim());
    if text.len() > MAX_WATCHDOG_BYTES {
        return Err(format!("WATCHDOG.md exceeds the 16 KiB limit ({} KiB).", text.len().div_ceil(1024)));
    }
    if text.chars().any(is_hidden_control) {
        return Err("WATCHDOG.md contains disallowed control or bidi characters.".to_owned());
    }
    if has_envelope_tag(&text) {
        return Err("WATCHDOG.md cannot contain reserved envelope tags.".to_owned());
    }
    match scan_memory_text(&text) {
        Some(threat) => Err(format!("WATCHDOG.md was blocked by safety scan: {}.", threat.as_str())),
        None => Ok(text),
    }
}

/// A helper agent's file, as it is written.
pub fn check_agent(content: &str) -> Result<String, String> {
    let text = format!("{}\n", content.trim());
    parse_custom_subagent_definition(&text).map_err(|error| format!("Invalid custom agent Markdown: {error}"))?;
    match scan_memory_text(&text) {
        Some(threat) => Err(format!("Content was blocked by safety scan: {}.", threat.as_str())),
        None => Ok(text),
    }
}

struct Tool {
    turn: Arc<ProposalTurn>,
    folder: bool,
    hooks: bool,
    port: Arc<dyn AutomationProposePort>,
}

/// Long or multi-line text goes in a scrolling block.
fn command_row(command: &str) -> DetailRow {
    let long = command.contains('\n') || utf16_len(command) > 60;
    DetailRow { multiline: Some(long), ..DetailRow::mono("Command", command) }
}

fn digest_row(digest: &str) -> DetailRow {
    DetailRow::mono("Digest", digest.chars().take(16).collect::<String>())
}

impl Tool {
    fn folder_workspace(&self) -> Option<&str> {
        self.turn.workspace_id().filter(|_| self.folder)
    }

    fn run(&self, call: &Call<'_>) -> Outcome {
        self.turn.can_present()?;
        match call.text("action") {
            Some("propose_hook") => self.hook(call),
            Some("propose_enable_hook") => self.enable_hook(call),
            Some("propose_custom_agent") => self.file(call),
            _ => Err("Unsupported aiden_propose_automation action.".to_owned()),
        }
    }

    fn hook(&self, call: &Call<'_>) -> Outcome {
        if !self.hooks {
            return Err(NO_HOOKS.to_owned());
        }
        let filled = |name: &str| call.text(name).map(str::trim).filter(|text| !text.is_empty());
        let event = filled("event").unwrap_or_default();
        let known = HookEvent::parse(event).ok_or_else(|| format!("Unknown hook event \"{event}\"."))?;
        if call.text("scope") == Some("global") {
            return Err("Global hooks can only be added from Settings.".to_owned());
        }
        let workspace = self.folder_workspace().ok_or("Workspace-scoped hooks require an active folder workspace.")?;
        if let Some(problem) = hook_event_scope_problem(known, HookScopeKind::Workspace) {
            return Err(problem);
        }
        let fail_closed = call.flag("failClosed");
        if fail_closed == Some(true) && event != "PreToolUse" {
            return Err("failClosed is only supported on PreToolUse hooks.".to_owned());
        }
        let matcher = filled("matcher");
        if let Some(reason) =
            matcher.and_then(|matcher| compile_hook_matcher(Some(matcher)).reason().map(str::to_owned))
        {
            return Err(reason);
        }
        let command = filled("command").unwrap_or_default();
        let timeout =
            call.args.get("timeoutSeconds").and_then(aiden_json::Value::as_i64).unwrap_or(DEFAULT_TIMEOUT_SECONDS);
        let mut handler = serde_json::json!({ "type": "command", "command": command, "timeout": timeout });
        if let (Some(handler), Some(fail_closed)) = (handler.as_object_mut(), fail_closed) {
            handler.insert("failClosed".to_owned(), fail_closed.into());
        }
        let options = ValidateHandlerOptions { max_timeout_seconds: Some(MAX_AGENT_HOOK_TIMEOUT_SECONDS) };
        let handler_warnings = match validate_hook_handler(&handler, options) {
            HandlerValidation::Ok { warnings, .. } => warnings,
            HandlerValidation::Err { reason, .. } => return Err(reason),
        };
        let name = filled("name");
        let prepared = self.port.prepare_hook(&HookDraft {
            event: event.to_owned(),
            matcher: matcher.map(str::to_owned),
            command: command.to_owned(),
            timeout_seconds: timeout,
            fail_closed,
            name: name.map(str::to_owned),
        })?;
        call.check()?;

        let mut warnings = vec!["Workspace hook: approving seals its SHA-256 digest in hooks-trust.json and runs this shell command automatically.".to_owned()];
        for warning in handler_warnings.into_iter().chain(prepared.warnings) {
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
        let place = self.turn.workspace_name();
        let mut details = vec![
            DetailRow::new("Scope", place.map_or("Current workspace".to_owned(), |name| format!("Workspace: {name}"))),
            DetailRow::mono("Event", event),
        ];
        details.extend(matcher.map(|matcher| DetailRow::mono("Matcher", matcher)));
        details.push(command_row(command));
        details.push(DetailRow::new("Timeout", format!("{timeout}s")));
        if fail_closed == Some(true) {
            details.push(DetailRow::new("If it fails", "Blocks the tool call"));
        }
        if !prepared.script_files.is_empty() {
            details.push(DetailRow {
                multiline: Some(prepared.script_files.len() > 2),
                ..DetailRow::mono("Scripts covered", prepared.script_files.join(", "))
            });
        }
        details.push(digest_row(&prepared.digest));

        let payload = Record::default()
            .with("operation", "save")
            .with("origin", "agent")
            .with("scope", "workspace")
            .with("workspaceId", workspace)
            .with("event", event)
            .maybe("matcher", matcher)
            .with("command", command)
            .with("timeoutSeconds", timeout)
            .maybe("failClosed", fail_closed)
            .maybe("name", name)
            .with("hookProposalId", prepared.proposal_id)
            .with("expectedDigest", prepared.digest)
            .build();
        let title = name.map_or_else(|| format!("Add Hook ({event})"), |name| format!("Add Hook: {name}"));
        let mut card = self.turn.draft(
            ProposalKind::HookPropose,
            title,
            "Review exact command before saving and trusting this hook.",
            payload,
        );
        card.details = details;
        card.warnings = warnings;
        card.approve_label = Some("Save & Trust Hook".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id })))
    }

    fn enable_hook(&self, call: &Call<'_>) -> Outcome {
        if !self.hooks {
            return Err(NO_HOOKS.to_owned());
        }
        let id = call.need("hookId", "Provide hookId to enable.")?;
        let hook = self.port.hook(id)?.ok_or_else(|| format!("Hook \"{id}\" was not found."))?;
        call.check()?;
        let mut env_allow = hook.env_allow;
        env_allow.sort();
        env_allow.dedup();
        let matcher = hook.matcher.unwrap_or_default();
        let mut details = vec![
            DetailRow::mono("Hook ID", hook.id.as_str()),
            DetailRow::new("Scope", hook.scope.as_str()),
            DetailRow::mono("Event", hook.event.as_str()),
        ];
        if !matcher.is_empty() {
            details.push(DetailRow::mono("Matcher", matcher.as_str()));
        }
        if !env_allow.is_empty() {
            details.push(DetailRow::mono("Env allowlist", env_allow.join(", ")));
        }
        details.push(command_row(&hook.command));
        details.push(digest_row(&hook.digest));
        let payload = Record::default()
            .with("operation", "enable")
            .with("hookId", hook.id)
            .with("expectedDigest", hook.digest)
            .with("expectedScope", hook.scope)
            .with("expectedMatcher", matcher)
            .with("expectedEnvAllow", strings(env_allow))
            .maybe("workspaceId", hook.workspace_id)
            .build();
        let mut card = self.turn.draft(
            ProposalKind::HookPropose,
            format!("Enable Hook: {}", hook.name.unwrap_or(hook.event)),
            "Enable and trust this hook for its exact command digest.",
            payload,
        );
        card.details = details;
        card.approve_label = Some("Enable Hook".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id })))
    }

    fn file(&self, call: &Call<'_>) -> Outcome {
        let artifact = call.text("artifactKind").and_then(Artifact::parse).unwrap_or(Artifact::Agent);
        let raw = call.text("content").unwrap_or_default().trim();
        if raw.is_empty() {
            return Err("Provide non-empty file content.".to_owned());
        }
        let global = call.text("scope") == Some("global");
        let slug = call.text("slug").unwrap_or_default().trim().to_lowercase();
        let needs_folder = |words: &str| if self.folder_workspace().is_some() { Ok(()) } else { Err(words.to_owned()) };
        let (scope, content) = match artifact {
            Artifact::Watchdog => {
                if global {
                    return Err("WATCHDOG.md is workspace-scoped only and cannot be saved globally.".to_owned());
                }
                needs_folder("WATCHDOG.md requires an active folder workspace.")?;
                (FileScope::Workspace, check_watchdog(raw)?)
            }
            Artifact::Workflow => {
                if global {
                    return Err("Workflow scripts (.aiden/workflows/*.mjs) are workspace-scoped only.".to_owned());
                }
                needs_folder("Workflow scripts require an active folder workspace.")?;
                self.port.check_workflow(&slug, raw)?;
                (FileScope::Workspace, format!("{raw}\n"))
            }
            Artifact::Agent => {
                if !is_file_slug(&slug) {
                    return Err("Provide a valid lowercase slug (1–48 chars: a-z, 0-9, -) for agent.".to_owned());
                }
                let workspace = call.text("scope") == Some("workspace") || (!global && self.folder);
                if workspace {
                    needs_folder("Workspace-scoped agent files require an active folder workspace.")?;
                }
                (if workspace { FileScope::Workspace } else { FileScope::Global }, check_agent(raw)?)
            }
        };
        let target = artifact.path(&slug).join("/");
        let replaces = self.port.exists(scope, &target)?;
        call.check()?;
        let path = if scope == FileScope::Global { format!("~/{target}") } else { target };
        let payload = Record::default()
            .with("artifactKind", artifact.as_str())
            .with("scope", scope.as_str())
            .maybe("workspaceId", self.folder_workspace().filter(|_| scope == FileScope::Workspace))
            .maybe("slug", (artifact != Artifact::Watchdog).then_some(slug.as_str()))
            .with("content", content.as_str())
            .build();
        let title = match artifact {
            Artifact::Watchdog => "Update WATCHDOG.md".to_owned(),
            Artifact::Workflow => format!("Save Workflow: {slug}"),
            Artifact::Agent => format!("Save Custom Agent: {slug}"),
        };
        let summary = format!("Write trusted configuration file \"{path}\" after your review.");
        let mut card = self.turn.draft(ProposalKind::AgentPropose, title, summary, payload);
        card.details = vec![
            DetailRow::new("Type", artifact.as_str()),
            DetailRow::mono("Path", path.as_str()),
            DetailRow::block("Content", content.trim_end()),
        ];
        card.warnings.extend(replaces.then(|| format!("Replaces the existing file \"{path}\".")));
        card.warnings.push("This writes into Aiden's protected agent configuration directory and seals its trust digest on approval. Review the full file carefully.".to_owned());
        card.approve_label = Some("Save & Trust File".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id, "path": path })))
    }
}

/// `createAidenProposeAutomationTool`; `folder` says whether the workspace has one.
pub fn aiden_propose_automation_tool(
    turn: Arc<ProposalTurn>,
    folder: bool,
    hooks: bool,
    port: Arc<dyn AutomationProposePort>,
) -> ToolSpec {
    let state = Tool { turn, folder, hooks, port };
    let parameters = schema::exact(
        &[("action", schema::one_of(&["propose_hook", "propose_enable_hook", "propose_custom_agent"]))],
        &[
            ("scope", schema::one_of(&["workspace", "global"])),
            ("event", schema::text(1, 64)),
            ("matcher", schema::short(200)),
            ("command", schema::text(1, 2000)),
            ("timeoutSeconds", schema::integer(1, MAX_AGENT_HOOK_TIMEOUT_SECONDS as i64)),
            ("failClosed", schema::flag()),
            ("name", schema::text(1, 80)),
            ("hookId", schema::text(1, 160)),
            ("artifactKind", schema::one_of(&["agent", "watchdog", "workflow"])),
            ("slug", schema::text(1, 64)),
            ("content", schema::text(1, 36_000)),
        ],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "Propose hook or custom agent",
            description: "Propose creating a workspace or global Hook (sealing hooks-trust.json on approval), enabling a paused Hook, or writing a custom Markdown subagent (.aiden/agents/*.md), workspace WATCHDOG.md (.aiden/WATCHDOG.md), or workspace workflow (.aiden/workflows/*.mjs) via a host-only 1-click card.".to_owned(),
            parameters,
            cancelled: "Automation proposal was cancelled.",
        },
        move |call| state.run(call),
    )
}
