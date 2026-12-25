//! The `subagent` tool of a durable Bot on `aiden serve`: read-only helpers that inherit exactly the
//! file tools the Bot was admitted to, and share one hour for each reply
//! (`createBotSubagentTool` in `packages/cli/src/bot-subagents.ts`).

use aiden_hooks::{HookDispatcher, HookEvent, HookPayload, SurfaceHooks, bot_surface_hooks};
use aiden_subagents::contracts::{ParseSubagentToolRequestOptions, parse_subagent_tool_request};
use aiden_subagents::event_projector::{SubagentEventProjector, SubagentEventProjectorOptions};
use aiden_subagents::run_store_core::{SubagentRunStoreV1, SubagentRunStoreV1Options};
use aiden_subagents::run_store_io::NativeSubagentRunStoreStorage;
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::subagent_tool::{
    SubagentToolDeclaration, SubagentToolDeclarationOptions, SubagentToolExecuteFn, create_subagent_tool,
};
use aiden_subagents::supervisor::{
    SubagentReplyClock, SubagentSupervisor, SubagentSupervisorConfig, SubagentTimeLimit, SupervisorChildInput,
    SupervisorHooks, SupervisorPolicy, SupervisorStopHookEvent, SupervisorStopHooks, TranscriptFactoryFn,
};
use aiden_subagents::transcript_store::{
    DEFAULT_TRANSCRIPT_FLUSH_INTERVAL_MS, StoreBackedTranscriptSink, SubagentTranscriptRecorder,
    SubagentTranscriptRecorderOptions, SubagentTranscriptStore, SubagentTranscriptStoreOptions,
};
use aiden_subagents::wire::SubagentExecutionModeV2;
use futures_util::future::BoxFuture;

use super::super::*;
use super::authority::AdmittedBot;
use crate::daemon_turns::acquire_lease;

/// The largest part of a hook's line that goes to the log.
const HOOK_LINE_CHARS: usize = 500;

/// What a helper works with.
pub struct BotHelperDeps {
    /// The profile.
    pub agent_dir: PathBuf,
    /// The Bot it helps.
    pub bot_id: String,
    /// The Bot's conversation. Its helpers are saved under it.
    pub chat_id: String,
    /// The Bot's own workspace.
    pub workspace_id: String,
    /// The folder it works in.
    pub working_directory: PathBuf,
    /// Its provider.
    pub provider_id: String,
    /// Its model.
    pub model_id: String,
    /// Opens the model with the credentials it has now.
    pub resolve_model: Arc<dyn Fn() -> Result<ResolvedCliRuntime, String> + Send + Sync>,
    /// The Bot's admitted tools. A helper gets the ones that only read.
    pub tools: Vec<AssembledChildTool>,
    /// Whether the Bot may still act.
    pub revalidate: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    /// The hour every helper of one reply shares.
    pub reply_clock: Arc<SubagentReplyClock>,
    /// Tells the time.
    pub clock: Arc<dyn aiden_core::Clock>,
    /// The person's hooks.
    pub hooks: Option<Arc<HookService>>,
    /// The server's environment.
    pub env: HashMap<String, String>,
}

impl BotHelperDeps {
    fn readers(&self) -> Vec<AssembledChildTool> {
        let tools = self.tools.iter().filter(|tool| SUBAGENT_READ_TOOL_NAMES.contains(&tool.name.as_str()));
        tools
            .map(|tool| AssembledChildTool {
                name: tool.name.clone(),
                label: tool.label.clone(),
                description: tool.description.clone(),
                parameters: tool.parameters.clone(),
                execute: Arc::clone(&tool.execute),
            })
            .collect()
    }
}

/// How the tool is offered: read-only roles, no model choice and no background work.
pub(in crate::serve_startup) fn bot_subagent_declaration() -> SubagentToolDeclaration {
    declaration(Arc::new(|_| Box::pin(async { Err("This Bot tool is no longer available.".to_owned()) })))
}

fn declaration(execute: SubagentToolExecuteFn) -> SubagentToolDeclaration {
    let options = SubagentToolDeclarationOptions::default();
    create_subagent_tool(execute, Vec::new(), false, Vec::new(), false, false, None, options)
}

/// Runs one call of a Bot's `subagent` tool, and gives its ordered results.
///
/// # Errors
/// Returns an error if the Bot may not act, its helpers are busy, or the call asks for what a Bot's
/// helper can't do.
pub async fn run_bot_subagent(
    deps: Arc<BotHelperDeps>,
    params: Value,
    cancel: CancellationToken,
) -> Result<String, String> {
    let execute: SubagentToolExecuteFn = Arc::new(move |params| {
        let (deps, cancel) = (Arc::clone(&deps), cancel.clone());
        Box::pin(async move { run_helpers(deps, params, cancel).await })
    });
    declaration(execute).execute("subagent", params).await
}

async fn run_helpers(deps: Arc<BotHelperDeps>, params: Value, cancel: CancellationToken) -> Result<String, String> {
    (deps.revalidate)()?;
    if cancel.is_cancelled() {
        return Err("Bot helper cancelled.".to_owned());
    }
    let request = parse_subagent_tool_request(
        &params,
        &ParseSubagentToolRequestOptions {
            allow_execution: false,
            default_execution: Some(SubagentExecutionModeV2::Foreground),
            allow_structured_output: false,
            allow_acceptance_gates: false,
            allow_custom_agents: false,
            allow_fork_mode: false,
            env: None,
        },
    )?;
    let saved_as: String = Sha256::digest(&deps.chat_id).iter().map(|byte| format!("{byte:02x}")).collect();
    let history = deps.agent_dir.join("bot-subagent-history");
    ensure_private_dir_0700(&history)?;
    let root = history.join(saved_as);
    let lease = acquire_lease(&root)?;
    let done = run_supervised(&deps, &root, request, cancel).await;
    lease.release()?;
    done
}

async fn run_supervised(
    deps: &Arc<BotHelperDeps>,
    root: &Path,
    request: aiden_subagents::contracts::SubagentToolRequest,
    cancel: CancellationToken,
) -> Result<String, String> {
    ensure_private_dir_0700(root)?;
    let clock = Arc::clone(&deps.clock);
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.now_ms());
    let runs = SubagentRunStoreV1::new(
        root.to_path_buf(),
        SubagentRunStoreV1Options {
            storage_factory: Some(Arc::new(|folder| Arc::new(NativeSubagentRunStoreStorage::new(folder)))),
            now: Some(Arc::clone(&now)),
            ..SubagentRunStoreV1Options::default()
        },
    );
    let runs = Arc::new(runs);
    let generation_id = safe_identity(&uuid::Uuid::new_v4().to_string())?;
    let (chat_id, workspace_id) = (safe_identity(&deps.chat_id)?, safe_identity(&deps.workspace_id)?);
    let saved = Arc::clone(&runs);
    let projector = SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: generation_id.clone(),
        chat_id: chat_id.clone(),
        workspace_id: workspace_id.clone(),
        persist: Some(Arc::new(move |snapshot| {
            let runs = Arc::clone(&saved);
            Box::pin(async move { runs.upsert(snapshot).await.map(drop).map_err(|error| error.0) })
        })),
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::clone(&now)),
    });
    let readers = deps.readers();
    let ceiling = SUBAGENT_READ_TOOL_NAMES.iter().filter(|name| readers.iter().any(|tool| tool.name == **name));
    let ceiling = ceiling.map(|name| (*name).to_owned()).collect();
    let supervisor = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id,
            chat_id: chat_id.clone(),
            workspace_id,
            provider_id: deps.provider_id.clone(),
            model_id: deps.model_id.clone(),
            thinking_level: "off".to_owned(),
            default_execution: SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy { reply_clock: Arc::clone(&deps.reply_clock), ..SupervisorPolicy::default() },
            clock: Some(Arc::clone(&deps.clock)),
            now_f64: None,
            uuid_fn: None,
            projector: Some(Arc::new(tokio::sync::Mutex::new(projector))),
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        Arc::new(BotHelperRuns { deps: Arc::clone(deps) }),
    );
    let mut supervisor = supervisor
        .with_time_limit(SubagentTimeLimit::Bot)
        .with_workspace_root(deps.working_directory.to_string_lossy().into_owned(), true)
        .with_permission("full")
        .with_inherited_ceiling(ceiling)
        .with_transcript_factory(transcripts(root, &deps.bot_id, chat_id, now));
    if let Some(service) = deps.hooks.clone() {
        supervisor = supervisor.with_stop_hooks(Arc::new(stop_hooks(deps, service)));
    }
    let supervisor = Arc::new(supervisor);
    let done = supervisor.execute_with_options(request, Some(cancel), false, None).await;
    supervisor.flush(None).await;
    runs.close().await.map_err(|error| error.0)?;
    done
}

/// `value` as the shared helper records name it (`cliSubagentIdentity`): a random id can look like
/// private text by accident.
fn safe_identity(value: &str) -> Result<String, String> {
    if is_safe_subagent_identifier(value) {
        return Ok(value.to_owned());
    }
    let hashed = (0..128).map(|attempt| {
        let digest = Sha256::digest(format!("{value}{attempt}"));
        format!("cli-{}", digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
    });
    hashed
        .into_iter()
        .find(|id| is_safe_subagent_identifier(id))
        .ok_or_else(|| "Could not allocate a safe subagent identity.".to_owned())
}

/// Saves each helper's conversation beside its record.
fn transcripts(
    root: &Path,
    bot_id: &str,
    chat_id: String,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> TranscriptFactoryFn {
    let options = SubagentTranscriptStoreOptions { now: Some(now), ..SubagentTranscriptStoreOptions::default() };
    let store = Arc::new(SubagentTranscriptStore::new(root, options));
    let bot_id = bot_id.to_owned();
    Arc::new(move |run_id, task| {
        let sink = StoreBackedTranscriptSink { store: Arc::clone(&store), chat_id: chat_id.clone(), publish_cb: None };
        let mut options = SubagentTranscriptRecorderOptions::new(run_id, task.task.clone(), Arc::new(sink));
        options.previous_run_id.clone_from(&task.previous_run_id);
        let bot_id = bot_id.clone();
        options.on_error = Some(Arc::new(move |_| {
            eprintln!("aiden: Bot {bot_id} could not save a helper conversation.");
        }));
        let recorder = Arc::new(SubagentTranscriptRecorder::new(options));
        let saving = Arc::downgrade(&recorder);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(DEFAULT_TRANSCRIPT_FLUSH_INTERVAL_MS)).await;
                let Some(recorder) = saving.upgrade().filter(|recorder| !recorder.is_finished()) else { return };
                recorder.tick().await;
            }
        });
        recorder
    })
}

/// Tells the person's `SubagentStop` hooks when a helper ends.
struct BotStopHooks(SurfaceHooks);

fn stop_hooks(deps: &BotHelperDeps, service: Arc<HookService>) -> BotStopHooks {
    let bot_id = deps.bot_id.clone();
    let report = Arc::new(move |lines: Vec<String>| {
        for line in lines {
            let line: String = line.replace(['\r', '\n'], " ").chars().take(HOOK_LINE_CHARS).collect();
            eprintln!("aiden: Bot {bot_id} hook: {line}");
        }
    });
    let dispatcher = Arc::new(move || Arc::new(service.dispatcher().clone()) as Arc<dyn HookDispatcher>);
    BotStopHooks(bot_surface_hooks(&deps.bot_id, &deps.working_directory.to_string_lossy(), dispatcher, Some(report)))
}

impl SupervisorStopHooks for BotStopHooks {
    fn on_subagent_stop(&self, event: SupervisorStopHookEvent) {
        let mut payload = HookPayload::new(HookEvent::SubagentStop, event.session_id, event.cwd);
        payload.stop_hook_active = Some(false);
        payload.extra.insert("agent_id".to_owned(), json!(event.agent_id));
        payload.extra.insert("agent_type".to_owned(), json!(event.role));
        payload.extra.insert("aiden_label".to_owned(), json!(event.label));
        payload.extra.insert("aiden_status".to_owned(), json!(event.status));
        payload.extra.insert("last_assistant_message".to_owned(), json!(event.last_assistant_message));
        self.0.observe(HookEvent::SubagentStop, payload, Some(event.idempotency_key), None);
    }
}

/// Runs each helper in this server, with the Bot's own reading tools and nothing else.
struct BotHelperRuns {
    deps: Arc<BotHelperDeps>,
}

impl SupervisorHooks for BotHelperRuns {
    fn load_persisted_chat_messages_for_fork<'a>(&'a self) -> BoxFuture<'a, Result<Option<Vec<Value>>, String>> {
        // A Bot's helper always starts fresh (`allow_fork_mode`).
        Box::pin(async { Ok(None) })
    }

    fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
        Box::pin(async move {
            let deps = &self.deps;
            let resolved = (deps.resolve_model)()?;
            let readers = deps.readers();
            let (revalidate, stopped) = (Arc::clone(&deps.revalidate), input.signal.clone());
            let before_tool: crate::serve_hosts::CliSubagentBeforeToolFn = Arc::new(move |_, _, _| {
                let (revalidate, stopped) = (Arc::clone(&revalidate), stopped.clone());
                Box::pin(async move {
                    if stopped.is_cancelled() {
                        return Err("Bot helper cancelled.".to_owned());
                    }
                    revalidate()
                })
            });
            let output = run_cli_subagent(CliSubagentRunInput {
                agent_dir: deps.agent_dir.clone(),
                config_dir: None,
                home_dir: None,
                workspace_root: deps.working_directory.clone(),
                role: input.request.role,
                label: input.request.label.clone(),
                task: input.request.task.clone(),
                runtime_provider_id: Some(input.provider_id.clone()),
                model_provider: input.provider_id,
                model_id: input.model_id,
                context_mode: input.context.mode,
                initial_messages: Vec::new(),
                workspace_read: !readers.is_empty(),
                workspace_write: false,
                shell: false,
                permission: input.permission,
                acceptance_attestation_required: false,
                custom_agent: None,
                output_schema: None,
                v2_authority: input.authority,
                current_v2_authority: None,
                memory_store: None,
                memory_scope_key: None,
                memory_agent_name: None,
                response_model_verification: None,
                budgets: CliSubagentBudgets {
                    deadline_ms: input.deadline_ms,
                    max_turns: input.max_turns as usize,
                    ..CliSubagentBudgets::default()
                },
                tools: readers,
                before_tool: Some(before_tool),
                cancel: input.signal,
                steer_rx: None,
                safe_boundary: None,
                transcript: input.transcript,
                stream_fn: Some(Arc::new(CliModelStreamFn::new(resolved.clone()))),
                model_override: Some(resolved.model),
                env: deps.env.clone(),
            })
            .await;
            Ok(output.result)
        })
    }
}

impl CliBots {
    /// Hands read-only work to helpers. Every helper of one reply shares one clock.
    pub(in crate::serve_startup) async fn ask_helpers(
        self: &Arc<Self>,
        admitted: &Arc<AdmittedBot>,
        tools: Vec<AssembledChildTool>,
        reply_clock: Arc<SubagentReplyClock>,
        params: Value,
        cancel: CancellationToken,
    ) -> Result<String, String> {
        let authority = admitted.authority();
        let (bots, model, held) = (Arc::clone(self), authority.provider.clone(), Arc::clone(admitted));
        let deps = BotHelperDeps {
            agent_dir: self.agent_dir.clone(),
            bot_id: authority.bot_id.clone(),
            chat_id: authority.chat_id.clone(),
            workspace_id: authority.managed_home.workspace_id.clone(),
            working_directory: PathBuf::from(&authority.working_directory),
            provider_id: authority.provider.source_provider_id.clone(),
            model_id: authority.provider.source_model_id.clone(),
            resolve_model: Arc::new(move || bots.admitted_model(&held, &model)),
            tools,
            revalidate: admitted.port().revalidate_before_effect,
            reply_clock,
            clock: Arc::clone(&self.clock),
            hooks: self.daemon_chats.hook_service(),
            env: self.env.iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect(),
        };
        run_bot_subagent(Arc::new(deps), params, cancel).await
    }
}
