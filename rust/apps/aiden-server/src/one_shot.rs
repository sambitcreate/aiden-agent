//! Port of `packages/cli/src/one-shot.ts` and `startCliRunHooks` (`packages/cli/src/hooks.ts`):
//! one task, one turn, then nothing left behind. This is what `aiden run` does between reading its
//! input and printing the result.
//!
//! It is the turn `aiden serve` runs ([`DaemonChats`]), with everything the turn writes kept in a
//! state folder of its own. That folder also holds the Full access grant and the memory switch, so
//! neither ever reaches the profile, and a run works beside a server that owns the same profile.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_chats::store::AppendMeta;
use aiden_core::EnvSnapshot;
use aiden_extensions::agents_instructions_notice::{
    AgentsInstructionNoticeLog, agents_instruction_notice_message, parse_agents_instruction_notices,
};
use aiden_hooks::{HOOK_EVENTS, HookDispatcher as _, HookScope, HookService, HookServiceDeps};
use aiden_json::{Value, json};
use aiden_pi_ai::models::{clamp_thinking_level, supported_thinking_levels};
use aiden_pi_ai::types::{AssistantMessage, StopReason};
use aiden_subagent_tools::watchdog::trust::WATCHDOG_GUIDANCE_TRUST_FILENAME;
use aiden_subagent_tools::workflow::resources::register_protected_workflow_trust_root;
use aiden_subagents::agent_memory::subagent_memory_root_dir;
use aiden_subagents::agent_trust_store::SUBAGENT_AGENTS_TRUST_FILENAME;
use aiden_subagents::refinements::subagent_refinements_root_dir;
use tokio_util::sync::CancellationToken;

use crate::daemon_turns::{
    CliModelRuntime, CliWorkspace, DaemonChats, DaemonChatsOptions, DaemonTurnOwnerClient, DaemonTurnStartParams,
    OneShotTurn, TurnEvent, TurnEventListener, WorkspaceAccess, assistant_text, create_daemon_chat, model_settings_key,
    raw_env_pairs, read_json_optional, save_cli_workspaces,
};
use crate::serve_startup::{cli_hooks_root, protect_cli_hook_store, stop_cli_hooks};

const CHAT_ID: &str = "run";
const OWNER_ID: &str = "aiden-run";
/// Pi's `DEFAULT_THINKING_LEVEL`.
const DEFAULT_THINKING_LEVEL: &str = "medium";

/// One run's input.
pub struct OneShotRequest {
    /// The profile: providers, credentials, connectors and settings.
    pub agent_dir: PathBuf,
    /// The folder the task works in.
    pub cwd: PathBuf,
    /// The person's task.
    pub task: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Unset, the profile's default for the model.
    pub thinking: Option<String>,
    /// How long one shell command may run.
    pub command_timeout: Duration,
    /// A new or empty folder to keep the run's state in. Unset, a temporary one is removed at the end.
    pub state_dir: Option<PathBuf>,
    /// The process environment.
    pub env: EnvSnapshot,
    /// Stops the run.
    pub cancel: CancellationToken,
    /// The temporary state, for a forced exit to remove.
    pub temporary_state: TemporaryState,
    /// Hears every session event.
    pub on_event: Option<TurnEventListener>,
    /// A line for the person, such as a hook's message.
    pub on_notice: Arc<dyn Fn(&str) + Send + Sync>,
}

/// Totals over the session's own model replies.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OneShotUsage {
    /// Uncached prompt tokens.
    pub input: f64,
    /// Reply tokens.
    pub output: f64,
    /// Prompt tokens read from the cache.
    pub cache_read: f64,
    /// Prompt tokens written to the cache.
    pub cache_write: f64,
    /// Cost in US dollars.
    pub cost: f64,
}

impl OneShotUsage {
    fn add(&mut self, reply: &AssistantMessage) {
        self.input += reply.usage.input;
        self.output += reply.usage.output;
        self.cache_read += reply.usage.cache_read;
        self.cache_write += reply.usage.cache_write;
        self.cost += reply.usage.cost.total;
    }

    /// The `usage` of the `aiden_result` record.
    pub fn to_value(self) -> Value {
        json!({
            "input": self.input,
            "output": self.output,
            "cacheRead": self.cache_read,
            "cacheWrite": self.cache_write,
            "cost": self.cost,
        })
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OneShotOutcome {
    /// The model answered.
    Completed,
    /// It did not, and why.
    Failed(String),
    /// The caller stopped it.
    Cancelled,
}

/// What a run leaves its caller.
#[derive(Debug, Clone)]
pub struct OneShotResult {
    /// How it ended.
    pub outcome: OneShotOutcome,
    /// The last reply's text. Only a completed one is the answer.
    pub text: String,
    /// What the run's replies used.
    pub usage: OneShotUsage,
}

/// The temporary state folder, removed when the run is over, or by a forced exit, which skips
/// everything the run would still do.
#[derive(Debug, Clone, Default)]
pub struct TemporaryState(Arc<Mutex<Option<PathBuf>>>);

impl TemporaryState {
    fn create(&self, env: &EnvSnapshot) -> io::Result<PathBuf> {
        let base = env.get("TMPDIR").filter(|dir| !dir.is_empty()).map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        let dir = base.join(format!("aiden-run-{}", uuid::Uuid::new_v4().simple()));
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        DirBuilder::new().mode(0o700).create(&dir)?;
        *slot = Some(dir.clone());
        Ok(dir)
    }

    /// Removes the folder, if there is one. A run being cut off may still write into it, so a removal
    /// that raced a write is tried again.
    pub fn remove(&self) -> io::Result<()> {
        let Some(dir) = self.0.lock().unwrap_or_else(PoisonError::into_inner).take() else { return Ok(()) };
        let mut result = Ok(());
        for _ in 0..10 {
            result = match fs::remove_dir_all(&dir) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
            if result.is_ok() && !dir.exists() {
                break;
            }
        }
        result
    }
}

/// The run's state folder: the temporary one, or `requested`, which must be new or empty.
fn open_state(request: &OneShotRequest, workspace_root: &Path) -> Result<PathBuf, String> {
    let Some(requested) = &request.state_dir else {
        return request
            .temporary_state
            .create(&request.env)
            .map_err(|e| format!("Could not create a folder for the run: {e}"));
    };
    let dir = workspace_root.join(requested);
    let refused = |e: io::Error| format!("Could not use --state-dir {}: {e}", dir.display());
    DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(refused)?;
    let empty = fs::read_dir(&dir).map_err(refused)?.next().is_none();
    if !empty || fs::canonicalize(&dir).map_err(refused)? == workspace_root {
        return Err(format!("--state-dir needs a new or empty folder other than the task's own: {}", dir.display()));
    }
    Ok(dir)
}

/// Resolves the thinking level the run asks for, refusing a model or level the profile does not have.
fn check_model(request: &OneShotRequest) -> Result<Option<String>, String> {
    let (provider, id) = (&request.provider_id, &request.model);
    let runtime = CliModelRuntime::open_with_env(&request.agent_dir, request.env.clone())?;
    let Some((model, _)) = runtime.get_model(provider, id) else {
        return Err(format!("The model {provider}/{id} is not set up. See `aiden provider list`."));
    };
    let level = match &request.thinking {
        Some(level) => {
            // Moving an unsupported level to a near one would not be the run that was asked for.
            let supported = supported_thinking_levels(&model);
            *supported.iter().find(|known| *known == level).ok_or_else(|| {
                format!("{provider}/{id} does not support --thinking {level}. Supported: {}.", supported.join(", "))
            })?
        }
        None => {
            let settings = read_json_optional(&request.agent_dir.join("settings.json")).ok().flatten();
            let saved = settings.as_ref().and_then(|settings| {
                let own = settings.get("modelThinkingLevels").and_then(|all| all.get(&model_settings_key(&model)));
                own.and_then(Value::as_str)
                    .filter(|level| !level.is_empty())
                    .or_else(|| settings.get("defaultThinkingLevel").and_then(Value::as_str))
            });
            clamp_thinking_level(&model, saved.unwrap_or(DEFAULT_THINKING_LEVEL))
        }
    };
    Ok((level != "off").then(|| level.to_owned()))
}

/// Keeps the agent's file tools off the profile's agent trust and memory files
/// (`protectProfileAgentFiles`): a run's folder may hold the profile.
fn protect_profile_agent_files(agent_dir: &Path) {
    register_protected_workflow_trust_root(agent_dir);
    aiden_tools::coding::add_protected_agent_config_roots(&[
        aiden_subagents::forked_context::subagent_forks_root_dir(agent_dir),
        agent_dir.join(SUBAGENT_AGENTS_TRUST_FILENAME),
        agent_dir.join(WATCHDOG_GUIDANCE_TRUST_FILENAME),
        subagent_memory_root_dir(agent_dir),
        subagent_refinements_root_dir(agent_dir),
    ]);
}

/// Hooks for one run (`startCliRunHooks`): the person's hooks and approvals, read from a copy under
/// the run's own state, so nothing this process records reaches the store a running server owns.
/// The person's store stays protected from the agent's file tools too.
///
/// Fails when approved hooks can't be used. A server blocks tools until they load again; a run would
/// skip the prompt's hooks, do nothing, and still look finished.
async fn start_run_hooks(
    request: &OneShotRequest,
    state_dir: &Path,
    workspace_root: &Path,
) -> Result<Arc<HookService>, String> {
    let source = cli_hooks_root(&request.agent_dir);
    let copy = cli_hooks_root(state_dir);
    protect_cli_hook_store(&request.agent_dir);
    protect_cli_hook_store(state_dir);
    let unreadable = |error: String| format!("The hook store could not be read: {error}");
    for name in ["hooks.json", "hooks-trust.json"] {
        let text = match fs::read(source.join(name)) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(unreadable(error.to_string())),
        };
        DirBuilder::new().recursive(true).mode(0o700).create(&copy).map_err(|e| e.to_string())?;
        fs::write(copy.join(name), text).map_err(|e| e.to_string())?;
    }
    let home = aiden_profile::home_dir(&request.env).unwrap_or_else(|| state_dir.to_path_buf());
    let mut deps = HookServiceDeps::new(copy, home);
    deps.env = raw_env_pairs(&request.env).into_iter().collect();
    let service = Arc::new(HookService::new(deps));
    service.load().await.map_err(unreadable)?;
    let scope = HookScope::Workspace { workspace_root: workspace_root.to_string_lossy().into_owned() };
    let listed = service.list_hooks(Some(std::slice::from_ref(&scope))).await.map_err(unreadable)?;
    let problems: Vec<String> = listed.workspace_files.into_iter().flat_map(|file| file.problems).collect();
    let approved =
        || HOOK_EVENTS.iter().any(|event| service.dispatcher().has_hooks(*event, std::slice::from_ref(&scope), None));
    if !problems.is_empty() && approved() {
        return Err(format!(
            "This folder has approved hooks, but its .aiden/hooks.json can't be used: {}",
            problems.join(" ")
        ));
    }
    Ok(service)
}

/// What the session's events and the turn's own messages add up to.
#[derive(Default)]
struct Heard {
    last: Option<AssistantMessage>,
    usage: OneShotUsage,
    settled: bool,
    failure: Option<(String, bool)>,
    instructions: AgentsInstructionNoticeLog,
}

impl Heard {
    /// Takes one owner message and returns the lines the person should read.
    fn owner_message(&mut self, channel: &str, payload: &Value) -> Vec<String> {
        match channel {
            "chat:done" => self.settled = true,
            "chat:error" => {
                self.settled = true;
                let message = payload.get("message").and_then(Value::as_str).unwrap_or("Generation failed.");
                let cancelled = payload.get("cancelled").and_then(Value::as_bool) == Some(true);
                self.failure = Some((message.to_owned(), cancelled));
            }
            "chat:status" => match payload.get("phase").and_then(Value::as_str) {
                Some("hook_messages") => {
                    let lines = payload.get("messages").and_then(Value::as_array);
                    return lines.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                }
                Some("agents_instructions_limited") => {
                    let notices = payload.get("notices").and_then(parse_agents_instruction_notices).unwrap_or_default();
                    let fresh = self.instructions.update(CHAT_ID, &notices);
                    return fresh.iter().map(agents_instruction_notice_message).collect();
                }
                _ => {}
            },
            _ => {}
        }
        Vec::new()
    }

    /// What a settled turn's last reply means for the caller.
    fn outcome(&self) -> OneShotOutcome {
        let failed = |message: &str| OneShotOutcome::Failed(message.to_owned());
        match (&self.failure, &self.last) {
            // Nobody asked for this stop, so it was one of the turn's own limits.
            (Some((_, true)), _) => {
                failed("The run was stopped: it went quiet for too long or reached its time limit.")
            }
            (Some((message, false)), _) => failed(message),
            (None, _) if !self.settled => failed("The turn ended without a result."),
            (None, Some(last)) if last.stop_reason == StopReason::Length => {
                failed("The answer was cut off at the model's output limit.")
            }
            (None, Some(last)) if last.stop_reason == StopReason::Stop && !assistant_text(last).trim().is_empty() => {
                OneShotOutcome::Completed
            }
            _ => failed("The model gave no final answer."),
        }
    }
}

/// Runs the turn in `state_dir` and waits for it to settle. A stop ends it in order.
async fn run_turn(
    request: &OneShotRequest,
    chats: &Arc<DaemonChats>,
    workspace_id: String,
    thinking_level: Option<String>,
    heard: &Arc<Mutex<Heard>>,
) -> Result<(), String> {
    const NOT_STARTED: &str = "The turn could not start.";
    let owner = DaemonTurnOwnerClient::with_kind(OWNER_ID, "run");
    let (heard_owner, on_notice) = (Arc::clone(heard), Arc::clone(&request.on_notice));
    owner.on_event(Arc::new(move |channel, payload| {
        let lines = heard_owner.lock().unwrap_or_else(PoisonError::into_inner).owner_message(channel, payload);
        lines.iter().for_each(|line| on_notice(line));
    }));
    create_daemon_chat(chats, CHAT_ID, "aiden run", &workspace_id, None)?;
    let lease = chats.begin_chat_turn(CHAT_ID, CHAT_ID, OWNER_ID).ok_or(NOT_STARTED)?;
    let saved = chats.chat_store.append_message(
        CHAT_ID,
        &json!({ "role": "user", "content": request.task }),
        AppendMeta { auto_title: false, ..AppendMeta::default() },
    );
    lease.settle_async_work();
    saved.map_err(|e| e.to_string())?;
    let (heard_event, on_event) = (Arc::clone(heard), request.on_event.clone());
    let params = DaemonTurnStartParams {
        chat_id: CHAT_ID.to_owned(),
        workspace_id,
        provider_id: request.provider_id.clone(),
        model: request.model.clone(),
        text: request.task.clone(),
        usage_source: "chat".to_owned(),
        approvals_unavailable: true,
        one_shot: Some(OneShotTurn {
            command_timeout: request.command_timeout,
            thinking_level,
            on_event: Arc::new(move |event| {
                if let TurnEvent::MessageEnd(message) = event
                    && let AgentMessage::Assistant(reply) = message.as_ref()
                {
                    let mut heard = heard_event.lock().unwrap_or_else(PoisonError::into_inner);
                    heard.usage.add(reply);
                    heard.last = Some(reply.clone());
                }
                if let Some(on_event) = &on_event {
                    on_event(event);
                }
            }),
        }),
        ..DaemonTurnStartParams::default()
    };
    if !chats.start(CHAT_ID, params, owner).await? {
        return Err(NOT_STARTED.to_owned());
    }
    tokio::select! {
        _ = chats.wait_for_chat_idle(CHAT_ID) => {}
        () = request.cancel.cancelled() => chats.stop().await,
    }
    Ok(())
}

async fn run_in_state(request: &OneShotRequest, heard: &Arc<Mutex<Heard>>) -> Result<OneShotOutcome, String> {
    let stopped = || if request.cancel.is_cancelled() { Err("The run was stopped.".to_owned()) } else { Ok(()) };
    stopped()?;
    let folder = fs::canonicalize(&request.cwd).map_err(|e| e.to_string())?;
    let thinking_level = check_model(request)?;
    stopped()?;

    let state_dir = open_state(request, &folder)?;
    let folder_path = folder.to_string_lossy().into_owned();
    let workspace = CliWorkspace {
        id: CHAT_ID.to_owned(),
        folder_path: folder_path.clone(),
        canonical_path: folder_path,
        access: WorkspaceAccess::Full,
        memory_enabled: Some(false),
    };
    save_cli_workspaces(&state_dir, std::slice::from_ref(&workspace))?;
    // The turn protects these under its own state. The profile's need it as much.
    protect_profile_agent_files(&request.agent_dir);
    let hooks = start_run_hooks(request, &state_dir, &folder).await?;
    let turn = async {
        stopped()?;
        let on_notice = Arc::clone(&request.on_notice);
        let chats = DaemonChats::with_options(
            &request.agent_dir,
            DaemonChatsOptions {
                env: request.env.clone(),
                state_dir: Some(state_dir.clone()),
                on_diagnostic: Some(Arc::new(move |line| on_notice(line))),
                ..DaemonChatsOptions::default()
            },
        );
        chats.set_hook_service(Arc::clone(&hooks));
        let ran = run_turn(request, &chats, workspace.id, thinking_level, heard).await;
        chats.stop().await;
        ran
    }
    .await;
    stop_cli_hooks(Some(&hooks)).await;
    turn.map(|()| heard.lock().unwrap_or_else(PoisonError::into_inner).outcome())
}

/// Runs the task (`runOneShot`). Every failure is a result.
pub async fn run_one_shot(request: OneShotRequest) -> OneShotResult {
    let heard = Arc::new(Mutex::new(Heard::default()));
    let mut outcome = run_in_state(&request, &heard).await.unwrap_or_else(OneShotOutcome::Failed);
    if let Err(error) = request.temporary_state.remove() {
        (request.on_notice)(&format!("Could not clean up after the run: {error}"));
    }
    if request.cancel.is_cancelled() {
        outcome = OneShotOutcome::Cancelled;
    }
    let heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
    OneShotResult { outcome, text: heard.last.as_ref().map(assistant_text).unwrap_or_default(), usage: heard.usage }
}
