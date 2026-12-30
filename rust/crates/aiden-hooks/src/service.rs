//! The hooks management API (`main/services/hooks/hook-service.ts`).

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Semaphore;

use crate::aliases::claude_tool_name;
use crate::config::{
    HandlerValidation, MAX_AGENT_HOOK_TIMEOUT_SECONDS, ValidateHandlerOptions, clamp_hook_timeout, hook_definition_for,
    hook_digest, hook_event_scope_problem, hook_scope_key, hook_scopes_equal, normalize_hook_scope,
    validate_hook_handler,
};
use crate::dispatcher::{
    ActiveHook, AidenHookDispatcher, HookDispatcherOptions, HookDispatcherSource, HookHealth, HookRunFn,
    normalize_hook_payload,
};
use crate::matcher::{CompiledHookMatcher, compile_hook_matcher, matcher_matches_tool, matcher_matches_value};
use crate::merge::{HookMergeEntry, merge_hook_results};
use crate::proposal_approval::HookProposalAction;
use crate::runner::{HookHandlerResult, HookRawRun, HookRunInput, ShellRunner, interpret_hook_run, run_hook_command};
use crate::script_files::{HookScriptScan, digest_with_script_files, hook_script_files};
use crate::store::{
    HookEntryStore, StoredHookEntry, WorkspaceHooksFile, listing_definition, read_workspace_hooks_file,
    stored_entry_listing, workspace_file_id_prefix,
};
use crate::trust_store::{HookApprovalRecord, HookTrustStore, HookTrustVerdict};
use crate::types::{
    HookCommandHandler, HookDefinition, HookDispatchContext, HookEvent, HookListing, HookOutcome, HookPayload,
    HookRunRecord, HookScope, HookScriptCoverage, HookSource, HookStatus, ListingEvent,
};

pub const MAX_PENDING_HOOK_PROPOSALS: usize = 50;
pub const HOOK_PROPOSAL_TTL_MS: i64 = 60 * 60 * 1000;
const REPO_SCAN_CONCURRENCY: usize = 4;

/// The refusal recorded when a workspace hook's scripts changed between the check and the start.
pub const HOOK_SCRIPTS_CHANGED_ERROR: &str = "a script it runs changed after Aiden checked it, so it didn't run";

const CHAT_HOOK_SCRIPTS_WARNING: &str = "Approving this chat hook covers its command text only. A script it runs isn't checked, so an edit to that script won't stop the hook; point it at a file outside any repo the agent can edit.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookOrigin {
    Agent,
    Owner,
}

pub type ReadWorkspaceFileFn =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = WorkspaceHooksFile> + Send>> + Send + Sync>;

pub struct HookServiceDeps {
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub env: BTreeMap<String, String>,
    pub home_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    pub run: Option<HookRunFn>,
    pub shell: Option<ShellRunner>,
    pub read_workspace_file: Option<ReadWorkspaceFileFn>,
    pub random_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
}

impl HookServiceDeps {
    pub fn new(root: PathBuf, home_dir: PathBuf) -> Self {
        Self {
            root: Arc::new(move || root.clone()),
            now: HookRunInput::default_now(),
            env: BTreeMap::new(),
            home_dir: Arc::new(move || home_dir.clone()),
            run: None,
            shell: None,
            read_workspace_file: None,
            random_id: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HookProposalInput {
    pub scope: HookScope,
    pub event: String,
    pub matcher: Option<String>,
    pub handler: Option<Value>,
    pub name: Option<String>,
    pub existing_id: Option<String>,
    pub delete: bool,
    pub origin: HookOrigin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookProposal {
    pub id: String,
    pub origin: HookOrigin,
    pub action: HookProposalAction,
    #[serde(rename = "hookId")]
    pub hook_id: String,
    pub definition: HookDefinition,
    pub digest: String,
    pub summary: String,
    pub warnings: Vec<String>,
    #[serde(rename = "scriptFiles", skip_serializing_if = "Option::is_none")]
    pub script_files: Option<Vec<String>>,
    #[serde(rename = "scriptCoverage", skip_serializing_if = "Option::is_none")]
    pub script_coverage: Option<HookScriptCoverage>,
    #[serde(rename = "targetDigest", skip_serializing_if = "Option::is_none")]
    pub target_digest: Option<String>,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    #[serde(rename = "expiresAt")]
    pub expires_at: i64,
}

pub type HookResult<T> = Result<T, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookWorkspaceFileStatus {
    #[serde(rename = "workspaceRoot")]
    pub workspace_root: String,
    pub present: bool,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookList {
    pub hooks: Vec<HookListing>,
    pub paused: bool,
    #[serde(rename = "disabledByEnvironment")]
    pub disabled_by_environment: bool,
    #[serde(rename = "workspaceFiles")]
    pub workspace_files: Vec<HookWorkspaceFileStatus>,
}

#[derive(Debug, Clone)]
pub struct HookDraft {
    pub scope: HookScope,
    pub event: HookEvent,
    pub matcher: Option<String>,
    pub handler: HookCommandHandler,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
pub enum HookTestTarget {
    Saved { hook_id: String, digest: String },
    Draft(HookDraft),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookTestResult {
    pub hook_id: Option<String>,
    pub matched: bool,
    pub payload: HookPayload,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub result: HookHandlerResult,
    pub outcome: HookOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HookChangeReason {
    Hooks,
    Proposals,
    Run,
    AutoDisabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookChange {
    pub reason: HookChangeReason,
    #[serde(rename = "hookId", skip_serializing_if = "Option::is_none")]
    pub hook_id: Option<String>,
}

fn guard_row_id(scope: &HookScope, digest: &str) -> String {
    format!("guard:{}:{digest}", hook_scope_key(scope))
}

fn describe_scope(scope: &HookScope) -> String {
    match scope {
        HookScope::Global => "in every chat".to_owned(),
        HookScope::Workspace { workspace_root } => format!("in the workspace {workspace_root}"),
        HookScope::Chat { .. } => "in this chat".to_owned(),
        HookScope::Bot { .. } => "for this Bot".to_owned(),
    }
}

fn describe_trigger(event: HookEvent, matcher: &str) -> String {
    let compiled = compile_hook_matcher(Some(matcher)).ok();
    let all = compiled.as_ref().is_none_or(|m| matches!(m, CompiledHookMatcher::All));
    let tools = match compiled {
        Some(CompiledHookMatcher::List(ref names)) => {
            let joined = names.iter().map(|n| claude_tool_name(n)).collect::<Vec<_>>().join(", ");
            format!("{joined} calls")
        }
        Some(CompiledHookMatcher::Regex(_)) => format!("tool calls matching /{matcher}/"),
        _ => "every tool call".to_owned(),
    };
    match event {
        HookEvent::PreToolUse => format!("before {tools}"),
        HookEvent::PostToolUse => format!("after {tools}"),
        HookEvent::UserPromptSubmit => "when a message is sent".to_owned(),
        HookEvent::SessionStart => {
            if all {
                "when a chat starts".to_owned()
            } else {
                format!("when a chat starts ({matcher})")
            }
        }
        HookEvent::SessionEnd => "when a chat ends".to_owned(),
        HookEvent::Stop => "when Aiden finishes a reply".to_owned(),
        HookEvent::SubagentStop => "when a subagent finishes".to_owned(),
        HookEvent::Notification => "when Aiden sends a notification".to_owned(),
        HookEvent::PreCompact => "before the conversation is compacted".to_owned(),
        HookEvent::WorktreeSetup => "after Aiden sets up a worktree".to_owned(),
        HookEvent::RoutineRun => "when a routine runs".to_owned(),
        HookEvent::RoutineFailed => "when a routine fails".to_owned(),
    }
}

/// Plain summary for an approval card.
pub fn summarize_hook(event: HookEvent, matcher: &str, handler: &HookCommandHandler, scope: &HookScope) -> String {
    let command = if handler.command.chars().count() > 200 {
        let prefix: String = handler.command.chars().take(200).collect();
        format!("{prefix}…")
    } else {
        handler.command.clone()
    };
    let timeout = clamp_hook_timeout(handler.timeout, handler.runs_async);
    let timeout_str = if timeout.fract() == 0.0 { format!("{}", timeout as i64) } else { format!("{timeout}") };
    let mut details = vec![format!("Stops after {timeout_str} s")];
    if handler.runs_async == Some(true) {
        details.push("runs in the background; Aiden doesn't wait for it".to_owned());
    }
    if event == HookEvent::PreToolUse {
        details.push(if handler.fail_closed == Some(true) {
            "blocks the tool if it fails".to_owned()
        } else {
            "lets the tool run if it fails".to_owned()
        });
    }
    if let Some(ref env_allow) = handler.env_allow
        && !env_allow.is_empty()
    {
        details.push(format!("can read {}", env_allow.join(", ")));
    }
    format!(
        "Runs \"{command}\" {} {}. {}.",
        describe_trigger(event, matcher),
        describe_scope(scope),
        details.join("; ")
    )
}

/// A realistic sample payload for each event, used by test runs.
pub fn hook_fixture_payload(event: HookEvent, cwd: &str) -> HookPayload {
    let mut payload = HookPayload::new(event, "hook-test", cwd);
    match event {
        HookEvent::PreToolUse => {
            payload.tool_name = Some("Bash".to_owned());
            payload.aiden_tool_name = Some("run_command".to_owned());
            let mut input = Map::new();
            input.insert("command".to_owned(), Value::String("echo hello".to_owned()));
            input.insert("description".to_owned(), Value::String("Print hello".to_owned()));
            payload.tool_input = Some(input);
        }
        HookEvent::PostToolUse => {
            payload.tool_name = Some("Bash".to_owned());
            payload.aiden_tool_name = Some("run_command".to_owned());
            let mut input = Map::new();
            input.insert("command".to_owned(), Value::String("echo hello".to_owned()));
            input.insert("description".to_owned(), Value::String("Print hello".to_owned()));
            payload.tool_input = Some(input);
            payload.tool_response = Some(serde_json::json!({
                "stdout": "hello\n",
                "stderr": "",
                "exitCode": 0,
            }));
        }
        HookEvent::UserPromptSubmit => {
            payload.prompt = Some("Summarize the open pull requests.".to_owned());
        }
        HookEvent::SessionStart => {
            payload.source = Some("startup".to_owned());
        }
        HookEvent::SessionEnd => {
            payload.extra.insert("reason".to_owned(), Value::String("other".to_owned()));
        }
        HookEvent::Stop | HookEvent::SubagentStop => {
            payload.stop_hook_active = Some(false);
        }
        HookEvent::Notification => {
            payload.message = Some("Aiden needs your approval to run a command.".to_owned());
            payload.extra.insert("notification_type".to_owned(), Value::String("permission_prompt".to_owned()));
        }
        HookEvent::PreCompact => {
            payload.trigger = Some("manual".to_owned());
            payload.extra.insert("custom_instructions".to_owned(), Value::String(String::new()));
        }
        HookEvent::WorktreeSetup => {
            let wt = Path::new(cwd).join(".aiden").join("worktrees").join("example").to_string_lossy().into_owned();
            payload.extra.insert("worktree_path".to_owned(), Value::String(wt));
            payload.extra.insert("branch".to_owned(), Value::String("aiden/example".to_owned()));
        }
        HookEvent::RoutineRun => {
            payload.extra.insert("routine_id".to_owned(), Value::String("routine-example".to_owned()));
            payload.extra.insert("routine_name".to_owned(), Value::String("Morning summary".to_owned()));
        }
        HookEvent::RoutineFailed => {
            payload.extra.insert("routine_id".to_owned(), Value::String("routine-example".to_owned()));
            payload.extra.insert("routine_name".to_owned(), Value::String("Morning summary".to_owned()));
            payload.extra.insert("error".to_owned(), Value::String("The model provider was unavailable.".to_owned()));
        }
    }
    payload
}

fn fixture_matches(definition: &HookDefinition, payload: &HookPayload) -> bool {
    let Some(compiled) = compile_hook_matcher(Some(&definition.matcher)).ok() else {
        return false;
    };
    match definition.event {
        HookEvent::PreToolUse | HookEvent::PostToolUse => {
            let tool = payload.aiden_tool_name.as_deref().or(payload.tool_name.as_deref());
            matches!(compiled, CompiledHookMatcher::All) || tool.is_some_and(|t| matcher_matches_tool(&compiled, t))
        }
        HookEvent::SessionStart => matcher_matches_value(&compiled, payload.source.as_deref()),
        HookEvent::PreCompact => matcher_matches_value(&compiled, payload.trigger.as_deref()),
        HookEvent::Notification => {
            matcher_matches_value(&compiled, payload.extra.get("notification_type").and_then(Value::as_str))
        }
        _ => true,
    }
}

fn uncheckable_scripts_reason(over_limit: &str) -> String {
    format!(
        "Aiden can't check everything this command runs ({over_limit}), so it won't run it; move the commands into one script."
    )
}

fn partial_coverage_warning(unfollowed: &[String]) -> String {
    let list = unfollowed.iter().map(|item| format!("`{item}`")).collect::<Vec<_>>().join(", ");
    format!(
        "Approving this doesn't cover what {list} runs: Aiden can't follow it to a file, so an edit there won't stop the hook. Point the hook at a script file to cover it."
    )
}

/// Wraps a runner so a workspace hook's script files are read again just before the command starts.
pub fn recheck_scripts_before_run(run: HookRunFn, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> HookRunFn {
    Arc::new(move |hook, payload, context| {
        let run = run.clone();
        let now = now.clone();
        Box::pin(async move {
            let Some(root) = hook.scope.workspace_root() else {
                return run(hook, payload, context).await;
            };
            let scan = hook_script_files(&hook.handler.command, root, &context.cwd).await;
            let base = hook_digest(hook.event.as_str(), &hook.matcher, &hook.handler, &hook.scope, None);
            let unchanged = scan.over_limit.is_none() && digest_with_script_files(&base, &scan.files) == hook.digest;
            if unchanged {
                return run(hook, payload, context).await;
            }
            HookRawRun {
                started_at: now(),
                duration_ms: 0,
                exit_code: None,
                timed_out: false,
                output_limit_exceeded: false,
                aborted: false,
                stdout: String::new(),
                stderr: String::new(),
                spawn_error: Some(HOOK_SCRIPTS_CHANGED_ERROR.to_owned()),
            }
        })
    })
}

fn random_hex_12() -> String {
    let mut bytes = [0u8; 6];
    let _filled = getrandom::fill(&mut bytes).is_ok();
    let mut hex = String::with_capacity(12);
    for b in bytes {
        use std::fmt::Write as _;
        if write!(&mut hex, "{b:02x}").is_err() {}
    }
    hex
}

type ChangeListener = Arc<dyn Fn(&HookChange) + Send + Sync>;

struct ServiceState {
    entries: Arc<HookEntryStore>,
    trust: Arc<HookTrustStore>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    env: BTreeMap<String, String>,
    home_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    run_one: HookRunFn,
    read_workspace_file: ReadWorkspaceFileFn,
    random_id: Arc<dyn Fn() -> String + Send + Sync>,
    proposals: Mutex<IndexMap<String, HookProposal>>,
    listeners: Mutex<Vec<(u64, ChangeListener)>>,
    next_listener_id: Mutex<u64>,
    repo_hook_roots: RwLock<BTreeMap<String, String>>,
    load_error: Mutex<Option<String>>,
    load_mutex: tokio::sync::Mutex<()>,
    mutation_mutex: tokio::sync::Mutex<()>,
}

impl ServiceState {
    fn disabled_by_environment(&self) -> bool {
        self.env.get("AIDEN_HOOKS").map(String::as_str) == Some("0")
    }

    fn hooks_off(&self) -> bool {
        self.disabled_by_environment() || self.trust.paused()
    }

    fn emit(&self, change: HookChange) {
        let listeners: Vec<ChangeListener> =
            self.listeners.lock().map(|g| g.iter().map(|(_, cb)| cb.clone()).collect()).unwrap_or_default();
        for cb in listeners {
            cb(&change);
        }
    }

    async fn load_stores(&self) -> Result<(), String> {
        let _guard = self.load_mutex.lock().await;
        let (r1, r2) = tokio::join!(self.entries.load(), self.trust.load());
        match (r1, r2) {
            (Ok(()), Ok(())) => {
                if let Ok(mut err) = self.load_error.lock() {
                    *err = None;
                }
                Ok(())
            }
            (Err(e), _) | (_, Err(e)) => {
                if let Ok(mut err) = self.load_error.lock() {
                    *err = Some(e.clone());
                }
                Err(e)
            }
        }
    }

    async fn ensure_loaded(&self) -> Result<(), String> {
        let needs = self.load_error.lock().ok().and_then(|g| g.clone()).is_some();
        if needs {
            self.load_stores().await?;
        }
        Ok(())
    }

    fn status_of(&self, mut listing: HookListing) -> HookListing {
        if listing.status == HookStatus::Unsupported || listing.event == ListingEvent::Unknown {
            return listing;
        }
        let verdict = self.trust.verdict(&listing.id, &listing.digest, &listing.scope);
        listing.status = match verdict {
            HookTrustVerdict::WaitingForApproval => HookStatus::WaitingForApproval,
            HookTrustVerdict::Changed => HookStatus::Changed,
            HookTrustVerdict::Approved => {
                if self.trust.is_disabled_after_failures(&listing.scope, &listing.digest) {
                    HookStatus::DisabledAfterFailures
                } else if self.trust.is_disabled(&listing.scope, &listing.digest) {
                    HookStatus::Disabled
                } else {
                    HookStatus::Active
                }
            }
        };
        listing
    }

    async fn scripts_of(
        &self,
        scope: &HookScope,
        command: &str,
        base_digest: &str,
        cwd: Option<&str>,
    ) -> (String, Option<HookScriptScan>) {
        let Some(root) = scope.workspace_root() else {
            return (base_digest.to_owned(), None);
        };
        let scan = hook_script_files(command, root, cwd.unwrap_or(root)).await;
        let digest = digest_with_script_files(base_digest, &scan.files);
        (digest, Some(scan))
    }

    async fn with_scripts(&self, mut listing: HookListing, cwd: Option<&str>) -> HookListing {
        let (digest, scan) = self.scripts_of(&listing.scope, &listing.handler.command, &listing.digest, cwd).await;
        let Some(scan) = scan else {
            return listing;
        };
        listing.digest = digest;
        if !scan.paths.is_empty() {
            listing.script_files = Some(scan.paths);
        }
        if !scan.unfollowed.is_empty() {
            listing.script_coverage = Some(HookScriptCoverage::Partial);
        }
        if let Some(over_limit) = scan.over_limit {
            listing.status = HookStatus::Unsupported;
            listing.unsupported_reason = Some(uncheckable_scripts_reason(&over_limit));
        }
        listing
    }

    async fn stored_listing(&self, entry: &StoredHookEntry, cwd: Option<&str>) -> HookListing {
        let listing = stored_entry_listing(entry);
        if listing.status == HookStatus::Unsupported { listing } else { self.with_scripts(listing, cwd).await }
    }

    async fn read_repo(
        &self,
        workspace_root: &str,
        cwd: Option<&str>,
        scan_filter: impl Fn(&HookListing) -> bool + Send + Sync,
    ) -> WorkspaceHooksFile {
        let mut file = (self.read_workspace_file)(workspace_root.to_owned()).await;
        if let Ok(mut roots) = self.repo_hook_roots.write() {
            for hook in &file.hooks {
                roots.insert(hook.id.clone(), workspace_root.to_owned());
            }
        }
        let sem = Arc::new(Semaphore::new(REPO_SCAN_CONCURRENCY));
        let mut next_hooks = Vec::with_capacity(file.hooks.len());
        for hook in file.hooks {
            if hook.status == HookStatus::Unsupported || hook.event == ListingEvent::Unknown || !scan_filter(&hook) {
                next_hooks.push(hook);
            } else {
                let _permit = sem.acquire().await;
                next_hooks.push(self.with_scripts(hook, cwd).await);
            }
        }
        file.hooks = next_hooks;
        file
    }

    fn repo_has_approvals(&self, scope: &HookScope) -> bool {
        let Some(root) = scope.workspace_root() else {
            return false;
        };
        let prefix = format!("{}:", workspace_file_id_prefix(root));
        self.trust.approvals_for(scope).iter().any(|rec| rec.hook_id.starts_with(&prefix))
    }

    async fn stored_listings_in(&self, scope: &HookScope, cwd: Option<&str>) -> Vec<HookListing> {
        let entries: Vec<StoredHookEntry> =
            self.entries.entries().into_iter().filter(|e| hook_scopes_equal(&e.scope, scope)).collect();
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let listing = self.stored_listing(&entry, cwd).await;
            out.push(self.status_of(listing));
        }
        out
    }

    fn unmet_guards(&self, scope: &HookScope, listings: &[HookListing]) -> Vec<HookApprovalRecord> {
        self.trust
            .approvals_for(scope)
            .into_iter()
            .filter(|rec| {
                rec.blocks_when_failing == Some(true)
                    && !self.trust.is_disabled(scope, &rec.digest)
                    && !listings.iter().any(|l| l.status == HookStatus::Active && l.digest == rec.digest)
            })
            .collect()
    }

    fn missing_guard_listing(scope: &HookScope, record: &HookApprovalRecord) -> HookListing {
        HookListing {
            id: guard_row_id(scope, &record.digest),
            name: record.name.clone().unwrap_or_else(|| "Blocking hook".to_owned()),
            event: ListingEvent::Known(record.event),
            configured_event: record.event.as_str().to_owned(),
            configured_type: "command".to_owned(),
            matcher: record.matcher.clone(),
            handler: HookCommandHandler::command(""),
            scope: scope.clone(),
            source: if record.hook_id.starts_with("repo:") { HookSource::WorkspaceFile } else { HookSource::Settings },
            digest: record.digest.clone(),
            status: HookStatus::Missing,
            unsupported_reason: None,
            last_run: None,
            script_files: None,
            script_coverage: None,
        }
    }

    fn known_scopes(&self) -> Vec<HookScope> {
        let mut by_key = IndexMap::new();
        by_key.insert("global".to_owned(), HookScope::Global);
        for entry in self.entries.entries() {
            by_key.insert(hook_scope_key(&entry.scope), entry.scope);
        }
        for key in self.trust.approved_scope_keys() {
            if let Some(root) = key.strip_prefix("workspace:") {
                by_key.insert(key.clone(), HookScope::Workspace { workspace_root: root.to_owned() });
            } else if let Some(chat_id) = key.strip_prefix("chat:") {
                by_key.insert(key.clone(), HookScope::Chat { chat_id: chat_id.to_owned() });
            } else if let Some(bot_id) = key.strip_prefix("bot:") {
                by_key.insert(key.clone(), HookScope::Bot { bot_id: bot_id.to_owned() });
            }
        }
        if let Ok(roots) = self.repo_hook_roots.read() {
            for root in roots.values() {
                by_key.insert(format!("workspace:{root}"), HookScope::Workspace { workspace_root: root.clone() });
            }
        }
        by_key.into_values().collect()
    }

    fn repo_root_for(&self, hook_id: &str) -> Option<String> {
        if let Ok(roots) = self.repo_hook_roots.read()
            && let Some(known) = roots.get(hook_id)
        {
            return Some(known.clone());
        }
        if !hook_id.starts_with("repo:") {
            return None;
        }
        for scope in self.known_scopes() {
            if let Some(root) = scope.workspace_root()
                && hook_id.starts_with(&format!("{}:", workspace_file_id_prefix(root)))
            {
                return Some(root.to_owned());
            }
        }
        None
    }

    async fn find_listing(&self, hook_id: &str) -> Option<(HookListing, Option<StoredHookEntry>)> {
        if let Some(entry) = self.entries.get(hook_id) {
            let listing = self.status_of(self.stored_listing(&entry, None).await);
            return Some((listing, Some(entry)));
        }
        let root = self.repo_root_for(hook_id)?;
        let file = self.read_repo(&root, None, |h| h.id == hook_id).await;
        let listing = file.hooks.into_iter().find(|h| h.id == hook_id)?;
        Some((self.status_of(listing), None))
    }

    fn prune_proposals(&self) {
        let time = (self.now)();
        if let Ok(mut guard) = self.proposals.lock() {
            guard.retain(|_, p| p.expires_at > time);
        }
    }

    fn stored_entry_listing_definition(entry: &StoredHookEntry) -> HookDefinition {
        let listing = stored_entry_listing(entry);
        HookDefinition {
            id: listing.id,
            name: listing.name,
            event: entry.event,
            matcher: listing.matcher,
            handler: listing.handler,
            scope: listing.scope,
            source: listing.source,
            digest: listing.digest,
        }
    }

    fn build_proposal(&self, input: &HookProposalInput) -> HookResult<HookProposal> {
        let origin = input.origin;
        match &input.scope {
            HookScope::Workspace { workspace_root } => {
                if !Path::new(workspace_root).is_absolute() {
                    return Err("A workspace hook needs an absolute workspace path.".to_owned());
                }
            }
            HookScope::Chat { chat_id } if chat_id.is_empty() => {
                return Err("A chat or Bot hook needs its id.".to_owned());
            }
            HookScope::Bot { bot_id } if bot_id.is_empty() => {
                return Err("A chat or Bot hook needs its id.".to_owned());
            }
            _ => {}
        }
        let scope = normalize_hook_scope(&input.scope);
        if origin == HookOrigin::Agent && matches!(scope, HookScope::Global) {
            return Err("Global hooks can only be added from Settings.".to_owned());
        }
        let existing = input.existing_id.as_deref().and_then(|id| self.entries.get(id));
        if let Some(ref existing_id) = input.existing_id
            && existing.is_none()
        {
            let is_repo = self.repo_hook_roots.read().is_ok_and(|g| g.contains_key(existing_id));
            return Err(if is_repo {
                "Hooks in a repo's .aiden/hooks.json can't be edited from Aiden; change the file instead.".to_owned()
            } else {
                format!("There is no hook with the id {existing_id}.")
            });
        }
        if let Some(ref ex) = existing {
            if !hook_scopes_equal(&ex.scope, &scope) {
                return Err("A hook can't be moved to another scope; add a new one instead.".to_owned());
            }
            if origin == HookOrigin::Agent && matches!(ex.scope, HookScope::Global) {
                return Err("Global hooks can only be changed from Settings.".to_owned());
            }
        }
        let created_at = (self.now)();
        let proposal_id = format!("hp_{}", (self.random_id)());
        let expires_at = created_at + HOOK_PROPOSAL_TTL_MS;

        if input.delete {
            let Some(ex) = existing else {
                return Err("Say which hook to delete.".to_owned());
            };
            let definition = Self::stored_entry_listing_definition(&ex);
            let summary = format!(
                "Stops and deletes \"{}\". {}",
                definition.name,
                summarize_hook(definition.event, &definition.matcher, &definition.handler, &definition.scope)
            );
            return Ok(HookProposal {
                id: proposal_id,
                origin,
                action: HookProposalAction::Delete,
                hook_id: ex.id,
                digest: definition.digest.clone(),
                target_digest: Some(definition.digest.clone()),
                definition,
                summary,
                warnings: Vec::new(),
                script_files: None,
                script_coverage: None,
                created_at,
                expires_at,
            });
        }

        let Some(event) = HookEvent::parse(&input.event) else {
            return Err(format!("\"{}\" is not an event Aiden supports.", input.event));
        };
        if let Some(problem) = hook_event_scope_problem(event, scope.kind()) {
            return Err(problem);
        }
        let matcher = input.matcher.clone().unwrap_or_default();
        if let Some(reason) = compile_hook_matcher(Some(&matcher)).reason() {
            return Err(reason.to_owned());
        }
        let raw_handler = input.handler.clone().unwrap_or(Value::Null);
        let validation = validate_hook_handler(
            &raw_handler,
            ValidateHandlerOptions {
                max_timeout_seconds: if origin == HookOrigin::Agent {
                    Some(MAX_AGENT_HOOK_TIMEOUT_SECONDS)
                } else {
                    None
                },
            },
        );
        let (handler, mut warnings) = match validation {
            HandlerValidation::Ok { handler, warnings } => (handler, warnings),
            HandlerValidation::Err { reason, .. } => return Err(reason),
        };
        if handler.fail_closed == Some(true) && event != HookEvent::PreToolUse {
            return Err("failClosed applies only to PreToolUse hooks.".to_owned());
        }

        let hook_id = existing.as_ref().map_or_else(|| format!("hk_{}", (self.random_id)()), |e| e.id.clone());
        let source = existing.as_ref().map_or_else(
            || match origin {
                HookOrigin::Agent => HookSource::Agent,
                HookOrigin::Owner => {
                    if matches!(scope, HookScope::Bot { .. }) {
                        HookSource::Bot
                    } else {
                        HookSource::Settings
                    }
                }
            },
            |e| e.source,
        );
        let name = input.name.as_deref().or_else(|| existing.as_ref().and_then(|e| e.name.as_deref()));
        let definition = hook_definition_for(&hook_id, name, event, Some(&matcher), handler, &scope, source);
        let summary_base =
            summarize_hook(definition.event, &definition.matcher, &definition.handler, &definition.scope);
        let summary =
            if existing.is_some() { format!("Changes \"{}\". {summary_base}", definition.name) } else { summary_base };
        if definition.handler.runs_async == Some(true) {
            warnings.push(
                "It runs in the background: Aiden doesn't wait for it, so it can't block or change anything."
                    .to_owned(),
            );
        }
        let target_digest = existing.as_ref().map(|e| Self::stored_entry_listing_definition(e).digest);
        let action = if existing.is_some() { HookProposalAction::Update } else { HookProposalAction::Create };
        Ok(HookProposal {
            id: proposal_id,
            origin,
            action,
            hook_id,
            digest: definition.digest.clone(),
            definition,
            summary,
            warnings,
            script_files: None,
            script_coverage: None,
            target_digest,
            created_at,
            expires_at,
        })
    }

    async fn with_proposal_scripts(&self, mut proposal: HookProposal) -> HookResult<HookProposal> {
        if proposal.action == HookProposalAction::Delete {
            return Ok(proposal);
        }
        let (digest, scan) = self
            .scripts_of(
                &proposal.definition.scope,
                &proposal.definition.handler.command,
                &proposal.definition.digest,
                None,
            )
            .await;
        let Some(scan) = scan else {
            if matches!(proposal.definition.scope, HookScope::Chat { .. }) {
                proposal.warnings.push(CHAT_HOOK_SCRIPTS_WARNING.to_owned());
            }
            return Ok(proposal);
        };
        if let Some(over_limit) = scan.over_limit {
            return Err(uncheckable_scripts_reason(&over_limit));
        }
        if !scan.unfollowed.is_empty() {
            proposal.warnings.push(partial_coverage_warning(&scan.unfollowed));
            proposal.script_coverage = Some(HookScriptCoverage::Partial);
        }
        if !scan.paths.is_empty() {
            proposal.script_files = Some(scan.paths);
        }
        proposal.definition.digest = digest.clone();
        proposal.digest = digest;
        Ok(proposal)
    }

    fn proposal_target_problem(proposal: &HookProposal, existing: Option<&StoredHookEntry>) -> Option<String> {
        if proposal.action == HookProposalAction::Delete && existing.is_none() {
            return Some("That hook was already deleted.".to_owned());
        }
        if proposal.action == HookProposalAction::Update && existing.is_none() {
            return Some("The hook this proposal changes was deleted.".to_owned());
        }
        if proposal.action == HookProposalAction::Create && existing.is_some() {
            return Some("This proposal was already applied.".to_owned());
        }
        if let (Some(ex), Some(target_digest)) = (existing, proposal.target_digest.as_deref())
            && Self::stored_entry_listing_definition(ex).digest != target_digest
        {
            return Some("The hook changed since this proposal was shown; propose it again so the owner sees the current version.".to_owned());
        }
        None
    }
}

struct ServiceSource {
    state: Arc<ServiceState>,
}

#[async_trait]
impl HookDispatcherSource for ServiceSource {
    async fn active_hooks(&self, event: HookEvent, scopes: &[HookScope], cwd: &str) -> Result<Vec<ActiveHook>, String> {
        if self.state.disabled_by_environment() {
            return Ok(Vec::new());
        }
        self.state.ensure_loaded().await?;
        if self.state.hooks_off() {
            return Ok(Vec::new());
        }
        let mut active = Vec::new();
        for raw_scope in scopes {
            let scope = normalize_hook_scope(raw_scope);
            let mut listings = self.state.stored_listings_in(&scope, Some(cwd)).await;
            if self.state.repo_has_approvals(&scope)
                && let Some(root) = scope.workspace_root()
            {
                let event_approved = self.state.trust.approvals_for(&scope).iter().any(|rec| rec.event == event);
                let file = self
                    .state
                    .read_repo(root, Some(cwd), |h| event_approved && h.event == ListingEvent::Known(event))
                    .await;
                if file.unreadable {
                    return Err(format!(".aiden/hooks.json could not be loaded: {}", file.problems.join(" ")));
                }
                for h in file.hooks {
                    listings.push(self.state.status_of(h));
                }
            }
            for listing in &listings {
                if listing.status != HookStatus::Active || listing.event != ListingEvent::Known(event) {
                    continue;
                }
                if let Some(def) = listing_definition(listing) {
                    active.push(ActiveHook::runnable(def));
                }
            }
            if event == HookEvent::PreToolUse {
                for record in self.state.unmet_guards(&scope, &listings) {
                    let name = record.name.clone().unwrap_or_else(|| "A blocking hook".to_owned());
                    let listing = ServiceState::missing_guard_listing(&scope, &record);
                    let def = HookDefinition {
                        id: listing.id,
                        name: listing.name,
                        event,
                        matcher: listing.matcher,
                        handler: listing.handler,
                        scope: listing.scope,
                        source: listing.source,
                        digest: listing.digest,
                    };
                    active.push(ActiveHook::guard_refusal(
                        def,
                        format!(
                            "{name} changed or is missing, so its tools are blocked until you approve it again or remove it in Settings → Skills & Connectors → Hooks"
                        ),
                    ));
                }
            }
        }
        Ok(active)
    }

    fn may_have_active_hooks(&self, event: HookEvent, scopes: &[HookScope], tool_name: Option<&str>) -> bool {
        if self.state.disabled_by_environment() {
            return false;
        }
        if self.state.load_error.lock().ok().and_then(|g| g.clone()).is_some() {
            return true;
        }
        if self.state.hooks_off() {
            return false;
        }
        let is_tool_event = matches!(event, HookEvent::PreToolUse | HookEvent::PostToolUse);
        let matches = |matcher: &str| {
            let Some(tool_name) = tool_name else {
                return true;
            };
            if !is_tool_event {
                return true;
            }
            compile_hook_matcher(Some(matcher))
                .ok()
                .is_some_and(|m| matches!(m, CompiledHookMatcher::All) || matcher_matches_tool(&m, tool_name))
        };
        scopes.iter().any(|raw_scope| {
            let scope = normalize_hook_scope(raw_scope);
            self.state.trust.approvals_for(&scope).iter().any(|rec| {
                rec.event == event
                    && !self.state.trust.is_disabled(&scope, &rec.digest)
                    && !self.state.trust.is_disabled_after_failures(&scope, &rec.digest)
                    && matches(&rec.matcher)
            })
        })
    }
}

struct ServiceHealth {
    trust: Arc<HookTrustStore>,
}

#[async_trait]
impl HookHealth for ServiceHealth {
    async fn record_success(&self, hook: &HookDefinition) -> Result<(), String> {
        self.trust.record_success(&hook.scope, &hook.digest).await
    }

    async fn record_failure(&self, hook: &HookDefinition, can_disable: bool) -> Result<(bool, u32), String> {
        self.trust.record_failure(&hook.scope, &hook.digest, can_disable).await
    }
}

/// The Aiden hooks management service.
#[derive(Clone)]
pub struct HookService {
    state: Arc<ServiceState>,
    dispatcher: AidenHookDispatcher,
}

impl HookService {
    pub fn new(deps: HookServiceDeps) -> Self {
        let root_entries = deps.root.clone();
        let root_trust = deps.root.clone();
        let entries = Arc::new(HookEntryStore::new(move || (root_entries)()));
        let trust = Arc::new(HookTrustStore::new(move || (root_trust)(), deps.now.clone()));
        let env_for_run = deps.env.clone();
        let shell_for_run = deps.shell.clone();
        let now_for_run = deps.now.clone();
        let run_one: HookRunFn = deps.run.unwrap_or_else(|| {
            Arc::new(move |hook, payload, context| {
                let env = env_for_run.clone();
                let shell = shell_for_run.clone();
                let now = now_for_run.clone();
                Box::pin(async move {
                    run_hook_command(HookRunInput {
                        event: hook.event,
                        handler: hook.handler,
                        payload,
                        cwd: context.cwd,
                        session_id: context.session_id,
                        signal: context.signal,
                        base_env: env,
                        shell,
                        now,
                        clock: HookRunInput::default_clock(),
                    })
                    .await
                })
            })
        });
        let read_workspace_file: ReadWorkspaceFileFn = deps
            .read_workspace_file
            .unwrap_or_else(|| Arc::new(|root| Box::pin(async move { read_workspace_hooks_file(&root).await })));
        let random_id = deps.random_id.unwrap_or_else(|| Arc::new(random_hex_12));

        let state = Arc::new(ServiceState {
            entries,
            trust: trust.clone(),
            now: deps.now.clone(),
            env: deps.env,
            home_dir: deps.home_dir,
            run_one: run_one.clone(),
            read_workspace_file,
            random_id,
            proposals: Mutex::new(IndexMap::new()),
            listeners: Mutex::new(Vec::new()),
            next_listener_id: Mutex::new(1),
            repo_hook_roots: RwLock::new(BTreeMap::new()),
            load_error: Mutex::new(None),
            load_mutex: tokio::sync::Mutex::new(()),
            mutation_mutex: tokio::sync::Mutex::new(()),
        });

        let state_on_run = state.clone();
        let state_on_auto = state.clone();
        let mut opts = HookDispatcherOptions::new(Arc::new(ServiceSource { state: state.clone() }));
        opts.health = Some(Arc::new(ServiceHealth { trust }));
        opts.run = Some(recheck_scripts_before_run(run_one, deps.now.clone()));
        opts.now = deps.now;
        opts.on_run = Some(Arc::new(move |hook, _| {
            state_on_run.emit(HookChange { reason: HookChangeReason::Run, hook_id: Some(hook.id.clone()) });
        }));
        opts.on_auto_disabled = Some(Arc::new(move |hook| {
            state_on_auto.emit(HookChange { reason: HookChangeReason::AutoDisabled, hook_id: Some(hook.id.clone()) });
        }));
        let dispatcher = AidenHookDispatcher::new(opts);

        Self { state, dispatcher }
    }

    pub fn dispatcher(&self) -> &AidenHookDispatcher {
        &self.dispatcher
    }

    pub async fn load(&self) -> Result<(), String> {
        self.state.load_stores().await
    }

    pub async fn flush(&self) {
        tokio::join!(self.state.entries.flush(), self.state.trust.flush());
    }

    fn with_last_run(&self, mut listing: HookListing) -> HookListing {
        if let Some(last) = self.dispatcher.last_run(&listing.id) {
            listing.last_run = Some(last);
        }
        listing
    }

    fn changed(&self, change: HookChange) {
        self.dispatcher.clear_idempotency_cache();
        self.state.emit(change);
    }

    pub async fn list_hooks(&self, scopes: Option<&[HookScope]>) -> Result<HookList, String> {
        self.state.ensure_loaded().await?;
        let targets: Vec<HookScope> =
            scopes.map(|s| s.iter().map(normalize_hook_scope).collect()).unwrap_or_else(|| self.state.known_scopes());
        let mut seen = IndexSet::new();
        let mut hooks = Vec::new();
        let mut workspace_files = Vec::new();
        for scope in targets {
            let key = hook_scope_key(&scope);
            if !seen.insert(key) {
                continue;
            }
            let mut listings = self.state.stored_listings_in(&scope, None).await;
            if let Some(root) = scope.workspace_root() {
                let file = self.state.read_repo(root, None, |_| true).await;
                for h in file.hooks {
                    listings.push(self.state.status_of(h));
                }
                workspace_files.push(HookWorkspaceFileStatus {
                    workspace_root: root.to_owned(),
                    present: file.present,
                    problems: file.problems,
                    warnings: file.warnings,
                });
            }
            for l in &listings {
                hooks.push(self.with_last_run(l.clone()));
            }
            for rec in self.state.unmet_guards(&scope, &listings) {
                let has_row = listings.iter().any(|l| {
                    l.status != HookStatus::Active && l.id == rec.hook_id && l.source != HookSource::WorkspaceFile
                });
                if !has_row {
                    hooks.push(ServiceState::missing_guard_listing(&scope, &rec));
                }
            }
        }
        Ok(HookList {
            hooks,
            paused: self.state.trust.paused(),
            disabled_by_environment: self.state.disabled_by_environment(),
            workspace_files,
        })
    }

    pub async fn propose_hook(&self, input: HookProposalInput) -> HookResult<HookProposal> {
        self.state.ensure_loaded().await?;
        self.state.prune_proposals();
        let built = self.state.build_proposal(&input)?;
        let proposal = self.state.with_proposal_scripts(built).await?;
        {
            let mut guard = self.state.proposals.lock().map_err(|_| "proposals lock poisoned")?;
            if guard.len() >= MAX_PENDING_HOOK_PROPOSALS
                && let Some(oldest_id) = guard.values().min_by_key(|p| p.created_at).map(|p| p.id.clone())
            {
                guard.shift_remove(&oldest_id);
            }
            guard.insert(proposal.id.clone(), proposal.clone());
        }
        self.state.emit(HookChange { reason: HookChangeReason::Proposals, hook_id: None });
        Ok(proposal)
    }

    pub fn list_proposals(&self) -> Vec<HookProposal> {
        self.state.prune_proposals();
        self.state.proposals.lock().map(|g| g.values().cloned().collect()).unwrap_or_default()
    }

    async fn apply_proposal(&self, proposal: HookProposal) -> HookResult<Option<HookListing>> {
        let shown = self.state.entries.get(&proposal.hook_id);
        if let Some(problem) = ServiceState::proposal_target_problem(&proposal, shown.as_ref()) {
            return Err(problem);
        }
        if proposal.action == HookProposalAction::Delete
            && let Some(shown) = shown
        {
            let listing = self.state.stored_listing(&shown, None).await;
            self.state.entries.remove(&proposal.hook_id).await?;
            self.state.trust.revoke(&listing.id, &listing.digest, &listing.scope, &[]).await?;
            self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: Some(proposal.hook_id) });
            return Ok(None);
        }
        let def = &proposal.definition;
        let base_def = hook_definition_for(
            &def.id,
            Some(&def.name),
            def.event,
            Some(&def.matcher),
            def.handler.clone(),
            &def.scope,
            def.source,
        );
        let (current_digest, scan) =
            self.state.scripts_of(&def.scope, &def.handler.command, &base_def.digest, None).await;
        if let Some(over_limit) = scan.and_then(|s| s.over_limit) {
            return Err(uncheckable_scripts_reason(&over_limit));
        }
        if current_digest != proposal.digest {
            return Err("A script this hook runs changed after it was proposed; propose it again so the owner sees the current version.".to_owned());
        }
        let time = (self.state.now)();
        let entry = StoredHookEntry {
            id: def.id.clone(),
            name: Some(def.name.clone()),
            scope: def.scope.clone(),
            event: def.event,
            matcher: def.matcher.clone(),
            handler: serde_json::to_value(&def.handler).unwrap_or(Value::Null),
            source: match def.source {
                HookSource::Agent => HookSource::Agent,
                HookSource::Bot => HookSource::Bot,
                _ => HookSource::Settings,
            },
            created_at: shown.as_ref().map_or(time, |s| s.created_at),
            updated_at: time,
        };
        self.state.entries.upsert(entry.clone()).await?;
        self.state.trust.approve(def, &[]).await?;
        self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: Some(def.id.clone()) });
        let listing = self.state.status_of(self.state.stored_listing(&entry, None).await);
        Ok(Some(self.with_last_run(listing)))
    }

    pub async fn approve_proposal(&self, proposal_id: &str) -> HookResult<Option<HookListing>> {
        let _guard = self.state.mutation_mutex.lock().await;
        self.state.ensure_loaded().await?;
        self.state.prune_proposals();
        let proposal = self.state.proposals.lock().ok().and_then(|mut g| g.shift_remove(proposal_id));
        let Some(proposal) = proposal else {
            return Err("That proposal expired or was already answered.".to_owned());
        };
        self.state.emit(HookChange { reason: HookChangeReason::Proposals, hook_id: None });
        self.apply_proposal(proposal).await
    }

    pub fn reject_proposal(&self, proposal_id: &str) -> bool {
        let removed = self.state.proposals.lock().ok().and_then(|mut g| g.shift_remove(proposal_id)).is_some();
        if removed {
            self.state.emit(HookChange { reason: HookChangeReason::Proposals, hook_id: None });
        }
        removed
    }

    pub async fn save_hook(&self, mut input: HookProposalInput) -> HookResult<Option<HookListing>> {
        let _guard = self.state.mutation_mutex.lock().await;
        self.state.ensure_loaded().await?;
        input.origin = HookOrigin::Owner;
        let built = self.state.build_proposal(&input)?;
        let scripted = self.state.with_proposal_scripts(built).await?;
        self.apply_proposal(scripted).await
    }

    pub async fn approve_digest(&self, hook_id: &str, expected_digest: &str) -> HookResult<HookListing> {
        let _guard = self.state.mutation_mutex.lock().await;
        self.state.ensure_loaded().await?;
        let Some((listing, entry)) = self.state.find_listing(hook_id).await else {
            return Err(format!("There is no hook with the id {hook_id}."));
        };
        if listing.status == HookStatus::Unsupported {
            return Err(listing.unsupported_reason.unwrap_or_else(|| "This hook is not supported.".to_owned()));
        }
        if expected_digest.is_empty() {
            return Err("Approving a hook needs the digest that was shown for it.".to_owned());
        }
        if expected_digest != listing.digest {
            return Err("The hook changed since it was shown; review it again.".to_owned());
        }
        let Some(def) = listing_definition(&listing) else {
            return Err("This hook is not supported.".to_owned());
        };
        let current: Vec<(String, String)> = if entry.is_none()
            && let Some(root) = self.state.repo_root_for(hook_id)
        {
            self.state.read_repo(&root, None, |_| true).await.hooks.into_iter().map(|h| (h.id, h.digest)).collect()
        } else {
            Vec::new()
        };
        self.state.trust.approve(&def, &current).await?;
        self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: Some(hook_id.to_owned()) });
        Ok(self.with_last_run(self.state.status_of(listing)))
    }

    pub async fn set_enabled(&self, hook_id: &str, enabled: bool) -> Result<bool, String> {
        let _guard = self.state.mutation_mutex.lock().await;
        self.state.ensure_loaded().await?;
        let Some((listing, _)) = self.state.find_listing(hook_id).await else {
            return Ok(false);
        };
        self.state.trust.set_enabled(&listing.scope, &listing.digest, enabled).await?;
        self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: Some(hook_id.to_owned()) });
        Ok(true)
    }

    pub async fn delete_hook(&self, hook_id: &str) -> HookResult<()> {
        let _guard = self.state.mutation_mutex.lock().await;
        self.state.ensure_loaded().await?;
        if let Some(entry) = self.state.entries.get(hook_id) {
            let listing = self.state.stored_listing(&entry, None).await;
            self.state.entries.remove(hook_id).await?;
            self.state.trust.revoke(&listing.id, &listing.digest, &listing.scope, &[]).await?;
            self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: Some(hook_id.to_owned()) });
            return Ok(());
        }
        for scope in self.state.known_scopes() {
            for record in self.state.trust.approvals_for(&scope) {
                if guard_row_id(&scope, &record.digest) == hook_id {
                    self.state.trust.revoke(hook_id, &record.digest, &scope, &[]).await?;
                    self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: Some(hook_id.to_owned()) });
                    return Ok(());
                }
            }
        }
        let Some((listing, _)) = self.state.find_listing(hook_id).await else {
            return Err(format!("There is no hook with the id {hook_id}."));
        };
        let current: Vec<(String, String)> = if let Some(root) = self.state.repo_root_for(hook_id) {
            self.state.read_repo(&root, None, |_| true).await.hooks.into_iter().map(|h| (h.id, h.digest)).collect()
        } else {
            Vec::new()
        };
        self.state.trust.revoke(&listing.id, &listing.digest, &listing.scope, &current).await?;
        self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: Some(hook_id.to_owned()) });
        Ok(())
    }

    pub async fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.state.ensure_loaded().await?;
        self.state.trust.set_paused(paused).await?;
        if paused {
            self.dispatcher.stop_background_hooks();
        }
        self.changed(HookChange { reason: HookChangeReason::Hooks, hook_id: None });
        Ok(())
    }

    pub async fn test_hook(
        &self,
        target: HookTestTarget,
        fixture_override: Option<HookPayload>,
    ) -> HookResult<HookTestResult> {
        self.state.ensure_loaded().await?;
        if self.state.disabled_by_environment() {
            return Err("AIDEN_HOOKS=0 turns hooks off, so Test didn't run anything.".to_owned());
        }
        if self.state.trust.paused() {
            return Err("Hooks are paused, so Test didn't run anything. Resume them to test a hook.".to_owned());
        }
        let (definition, saved_id) = match target {
            HookTestTarget::Saved { hook_id, digest } => {
                let Some((listing, _)) = self.state.find_listing(&hook_id).await else {
                    return Err(format!("There is no hook with the id {hook_id}."));
                };
                if listing.status == HookStatus::Unsupported {
                    return Err(listing.unsupported_reason.unwrap_or_else(|| "This hook is not supported.".to_owned()));
                }
                if digest != listing.digest {
                    return Err("The hook changed since it was shown; review it again before testing it.".to_owned());
                }
                let Some(def) = listing_definition(&listing) else {
                    return Err("This hook is not supported.".to_owned());
                };
                (def, Some(hook_id))
            }
            HookTestTarget::Draft(draft) => {
                let built = self.state.build_proposal(&HookProposalInput {
                    scope: draft.scope,
                    event: draft.event.as_str().to_owned(),
                    matcher: draft.matcher,
                    handler: Some(serde_json::to_value(&draft.handler).unwrap_or(Value::Null)),
                    name: draft.name,
                    existing_id: None,
                    delete: false,
                    origin: HookOrigin::Owner,
                })?;
                let mut def = built.definition;
                def.id = "hook-test".to_owned();
                (def, None)
            }
        };

        let cwd = definition
            .scope
            .workspace_root()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| (self.state.home_dir)().to_string_lossy().into_owned());
        let context = HookDispatchContext {
            scopes: vec![definition.scope.clone()],
            cwd: cwd.clone(),
            session_id: "hook-test".to_owned(),
            idempotency_key: None,
            signal: None,
            report_async: None,
        };
        let base_payload = fixture_override.unwrap_or_else(|| hook_fixture_payload(definition.event, &cwd));
        let payload = normalize_hook_payload(definition.event, &base_payload, &context);
        let raw = (self.state.run_one)(definition.clone(), payload.clone(), context).await;
        let result = interpret_hook_run(definition.event, &raw, definition.handler.fail_closed == Some(true));
        let outcome = merge_hook_results(
            definition.event,
            &[HookMergeEntry {
                hook_id: definition.id.clone(),
                hook_name: definition.name.clone(),
                result: result.clone(),
            }],
            Some(&payload),
        );
        Ok(HookTestResult {
            hook_id: saved_id,
            matched: fixture_matches(&definition, &payload),
            payload,
            exit_code: raw.exit_code,
            timed_out: raw.timed_out,
            duration_ms: raw.duration_ms,
            stdout: raw.stdout,
            stderr: raw.stderr,
            result,
            outcome,
        })
    }

    pub fn get_run_log(&self, hook_id: &str) -> Vec<HookRunRecord> {
        self.dispatcher.get_run_log(hook_id)
    }

    pub fn on_change(&self, listener: ChangeListener) -> impl FnOnce() + Send + 'static {
        let id = {
            let mut next = self.state.next_listener_id.lock().unwrap_or_else(|e| e.into_inner());
            let id = *next;
            *next += 1;
            id
        };
        if let Ok(mut guard) = self.state.listeners.lock() {
            guard.push((id, listener));
        }
        let state = self.state.clone();
        move || {
            if let Ok(mut guard) = state.listeners.lock() {
                guard.retain(|(existing, _)| *existing != id);
            }
        }
    }
}
