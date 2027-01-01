//! Harness-agnostic ACP session runtime behind a Pi provider (`main/services/acp/runtime.ts`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SWEEP_CADENCE_MS, SweepPhase, SystemClock, Warmth, WarmthConfig, WarmthTracker};
use aiden_json::{Value, json};
use aiden_pi_ai::{
    Content, EventStream, Message, Model, SimpleStreamOptions, StopReason, ToolResultMessage, TranscriptContext,
    transcript,
};
use aiden_tools::coding::line_change_counts;
use async_trait::async_trait;
use indexmap::IndexMap;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

use crate::activity::{
    AcpActivityStatus, AcpToolActivity, AcpToolCallTracker, LineChanges, canonical_display_path, relative_display_path,
    should_report_tool_update, timeline_step_for,
};
use crate::client_files::{
    AcpClientFilePolicy, ReadTextFileParams, WriteTextFileParams, read_client_text_file, write_client_text_file,
};
use crate::connection::{AcpClientCapabilityOptions, AcpClientHandlers, AcpConnection};
use crate::errors::{AcpHarnessError, AcpHarnessErrorCode, abort_error, is_abort_error};
use crate::generation_host::ProducedFileRecord;
use crate::harness::{
    AcpHarnessDefinition, AcpHostPermission, AcpLaunchPurpose, AcpModelProjection, AcpPermissionClassification,
};
use crate::host::{AcpActivityTerminalStatus, AcpHostRegistry, AcpTurnHost};
use crate::launcher::{AcpLaunchObservers, AcpLaunchedProcess, AcpProcessLauncher};
use crate::mcp_bridge::{AcpMcpBridge, BRIDGE_TOOL_NAMING_NOTE, BridgeInvocation, McpBridgeHandler, McpCallToolResult};
use crate::permissions::answer_permission;
use crate::pi_events::PiEventWriter;
use crate::prompt::{
    BuildPromptInput, build_follow_up_prompt, build_prompt, conversation_messages, host_instructions_fingerprint,
    host_instructions_for, message_fingerprint, messages_fingerprint,
};
use crate::protocol::{
    ContentBlock, InitializeResponse, McpServer, PermissionOptionKind, PromptRequest, PromptResponse, PromptUsage,
    ReadTextFileRequest, ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SessionConfigOption, SessionConfigSelectEntry, SessionModeState, SessionNotification,
    SessionUpdate, ToolCallStatus, ToolKind, WriteTextFileRequest,
};
use crate::session_store::{AcpSessionRecordInput, AcpSessionStore};
use crate::usage::usage_from_prompt;

mod bridged_call;
use bridged_call::{BridgedCall, cancel_tools_locked};

const TOOL_BATCH_MS: u64 = 100;
const MAX_WRITTEN_FILES_PER_PATH: usize = 32;
const MAX_WRITTEN_FILE_PATHS: usize = 512;
const MAX_OPEN_WRITE_ACTIVITIES: usize = 512;

#[derive(Debug, Clone)]
pub struct AcpRuntimeOptions {
    pub max_live_sessions: usize,
    pub idle_timeout_ms: u64,
    pub cancel_grace_ms: u64,
    pub tool_timeout_ms: u64,
}

impl Default for AcpRuntimeOptions {
    fn default() -> Self {
        Self {
            max_live_sessions: 2,
            idle_timeout_ms: 10 * 60_000,
            cancel_grace_ms: 15_000,
            tool_timeout_ms: 10 * 60_000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AcpRuntimeSessionSnapshot {
    pub chat_id: String,
    pub pid: Option<u32>,
    pub alive: bool,
    pub busy: bool,
    pub restored: bool,
    pub agent_version: Option<String>,
    pub pending_tools: usize,
}

#[derive(Debug, Clone)]
pub struct AcpRuntimeSnapshot {
    pub sessions: Vec<AcpRuntimeSessionSnapshot>,
}

struct PendingTool {
    invocation: BridgeInvocation,
    announced: bool,
    resolve: Option<oneshot::Sender<McpCallToolResult>>,
    timeout_handle: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Debug, Clone)]
struct WrittenFileEntry {
    created: bool,
    bytes: usize,
    line_changes: LineChanges,
    activity_id: Option<String>,
}

struct FollowUpState {
    context: TranscriptContext,
    boundary: usize,
    count: usize,
    fingerprint: String,
}

struct TurnState {
    cancel: CancellationToken,
    abort_requested: bool,
    failed: bool,
    done: Arc<Notify>,
    completed: AtomicBool,
    follow_up: Option<FollowUpState>,
    write_grants: HashSet<String>,
    unscoped_write_grants: usize,
    written_files: IndexMap<String, Vec<WrittenFileEntry>>,
    open_write_activities: IndexMap<String, String>,
}

impl TurnState {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            cancel: CancellationToken::new(),
            abort_requested: false,
            failed: false,
            done: Arc::new(Notify::new()),
            completed: AtomicBool::new(false),
            follow_up: None,
            write_grants: HashSet::new(),
            unscoped_write_grants: 0,
            written_files: IndexMap::new(),
            open_write_activities: IndexMap::new(),
        }))
    }
}

#[derive(Clone, Copy)]
enum BufferedKind {
    Text,
    Thinking,
}

struct Binding {
    id: u64,
    chat_id: String,
    cwd: String,
    launched: Arc<dyn AcpLaunchedProcess>,
    connection: Arc<AcpConnection>,
    initialize: InitializeResponse,
    session_id: String,
    bridge: Option<Arc<AcpMcpBridge>>,
    restored: bool,
    turn_lock: tokio::sync::Mutex<()>,
    state: Mutex<BindingMutable>,
}

struct BindingMutable {
    config_options: Vec<SessionConfigOption>,
    modes: Option<SessionModeState>,
    current_mode: Option<String>,
    current_model: Option<String>,
    message_count: usize,
    history_fingerprint: String,
    host_instructions_fingerprint: Option<String>,
    expected_assistant_fingerprint: Option<String>,
    pending_context_count: usize,
    pending_context_fingerprint: String,
    writer: Option<Arc<Mutex<PiEventWriter>>>,
    last_writer: Option<Arc<Mutex<PiEventWriter>>>,
    writer_done: Option<Arc<Notify>>,
    host: Option<Arc<dyn AcpTurnHost>>,
    buffered: Vec<(BufferedKind, String)>,
    pending_tools: IndexMap<String, PendingTool>,
    tool_batch_handle: Option<tokio::task::JoinHandle<()>>,
    tracker: AcpToolCallTracker,
    tool_updates_skipped: HashMap<String, usize>,
    started_activities: HashMap<String, String>,
    last_plan: Option<String>,
    turn: Option<Arc<Mutex<TurnState>>>,
    last_used: i64,
    closed: bool,
    session_write_grant: bool,
}

struct InflightRecord {
    launched: Mutex<Option<Arc<dyn AcpLaunchedProcess>>>,
    done: Arc<Notify>,
    finished: AtomicBool,
}

pub struct AcpHarnessRuntime {
    definition: Arc<dyn AcpHarnessDefinition>,
    launcher: Arc<dyn AcpProcessLauncher>,
    hosts: AcpHostRegistry,
    sessions: Arc<AcpSessionStore>,
    options: AcpRuntimeOptions,
    clock: Arc<dyn Clock>,
    bindings: Mutex<HashMap<String, Arc<Binding>>>,
    live: Mutex<HashMap<u64, Arc<Binding>>>,
    next_binding_id: AtomicU64,
    starting_sessions: AtomicUsize,
    disposed: AtomicBool,
    admission_closed: AtomicBool,
    inflight: Mutex<HashMap<u64, Arc<InflightRecord>>>,
    next_inflight_id: AtomicU64,
    on_sign_in_lost: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    self_weak: Mutex<Option<std::sync::Weak<AcpHarnessRuntime>>>,
    warmth: Mutex<WarmthTracker>,
    sweep_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl AcpHarnessRuntime {
    pub fn new(
        definition: Arc<dyn AcpHarnessDefinition>,
        launcher: Arc<dyn AcpProcessLauncher>,
        hosts: AcpHostRegistry,
        sessions: Arc<AcpSessionStore>,
        options: AcpRuntimeOptions,
    ) -> Arc<Self> {
        let idle_ms = options.idle_timeout_ms.min(i64::MAX as u64) as i64;
        let warmth = WarmthTracker::new(WarmthConfig {
            idle_timeout_ms: idle_ms,
            sweep_cadence_ms: SWEEP_CADENCE_MS.min(idle_ms.max(1)),
            ..WarmthConfig::default()
        });
        let rt = Arc::new(Self {
            definition,
            launcher,
            hosts,
            sessions,
            options,
            clock: Arc::new(SystemClock::new()),
            bindings: Mutex::new(HashMap::new()),
            live: Mutex::new(HashMap::new()),
            next_binding_id: AtomicU64::new(1),
            starting_sessions: AtomicUsize::new(0),
            disposed: AtomicBool::new(false),
            admission_closed: AtomicBool::new(false),
            inflight: Mutex::new(HashMap::new()),
            next_inflight_id: AtomicU64::new(1),
            on_sign_in_lost: Mutex::new(None),
            self_weak: Mutex::new(None),
            warmth: Mutex::new(warmth),
            sweep_handle: Mutex::new(None),
        });
        *rt.self_weak.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&rt));
        rt
    }

    pub fn set_on_sign_in_lost(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.on_sign_in_lost.lock().unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    pub fn stream(
        self: &Arc<Self>,
        model: &Model,
        context: TranscriptContext,
        options: SimpleStreamOptions,
        cancel: Option<CancellationToken>,
    ) -> EventStream {
        let (writer, stream) = PiEventWriter::new(model, Some(self.clock.as_ref()));
        let writer = Arc::new(Mutex::new(writer));
        let rt = Arc::clone(self);
        let model_owned = model.clone();
        let writer_clone = Arc::clone(&writer);
        let cancel_tok = cancel.unwrap_or_default();
        let abort_handle = stream.abort_handle();

        // Bridge `AbortHandle` polling into `CancellationToken` if caller uses AbortHandle.
        let cancel_poll = cancel_tok.clone();
        let abort_poll = abort_handle.clone();
        tokio::spawn(async move {
            while !cancel_poll.is_cancelled() {
                if abort_poll.is_aborted() {
                    cancel_poll.cancel();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        });

        tokio::spawn(async move {
            let res = rt.run(&model_owned, context, &options, Arc::clone(&writer_clone), cancel_tok.clone()).await;
            if let Err(err) = res {
                let aborted = cancel_tok.is_cancelled() || is_abort_error(&err);
                writer_clone.lock().unwrap_or_else(|e| e.into_inner()).fail(&err.message, aborted);
            }
        });
        stream
    }

    pub async fn discover_models(
        self: &Arc<Self>,
        cwd: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<AcpModelProjection, AcpHarnessError> {
        self.assert_active()?;
        if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(abort_error(None));
        }
        let cwd_owned = cwd.to_owned();
        let def = Arc::clone(&self.definition);
        self.with_process(AcpLaunchPurpose::Catalog, cwd, cancel.as_ref(), move |conn, tok| {
            let cwd_inner = cwd_owned.clone();
            let def_inner = Arc::clone(&def);
            async move {
                conn.initialize(tok.as_ref()).await?;
                let session = conn.new_session(&cwd_inner, &[], tok.as_ref()).await?;
                Ok(def_inner.project_models(&session.config_options))
            }
        })
        .await
    }

    pub async fn with_process<T, F, Fut>(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        cancel: Option<&CancellationToken>,
        operation: F,
    ) -> Result<T, AcpHarnessError>
    where
        F: FnOnce(Arc<AcpConnection>, Option<CancellationToken>) -> Fut,
        Fut: std::future::Future<Output = Result<T, AcpHarnessError>>,
    {
        self.assert_active()?;
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(abort_error(None));
        }
        let id = self.next_inflight_id.fetch_add(1, Ordering::SeqCst);
        let record = Arc::new(InflightRecord {
            launched: Mutex::new(None),
            done: Arc::new(Notify::new()),
            finished: AtomicBool::new(false),
        });
        self.inflight.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::clone(&record));

        let launch_res = self.launcher.launch(purpose, cwd, AcpLaunchObservers::default()).await;
        let launched = match launch_res {
            Ok(launched) => {
                *record.launched.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&launched));
                if self.admission_closed.load(Ordering::SeqCst) || self.disposed.load(Ordering::SeqCst) {
                    launched.dispose().await;
                    self.finish_inflight(id, &record);
                    self.assert_active()?;
                }
                launched
            }
            Err(err) => {
                self.finish_inflight(id, &record);
                return Err(err);
            }
        };

        let conn =
            AcpConnection::new(Arc::clone(launched.process()), None, AcpClientCapabilityOptions { file_system: false });
        let result = operation(conn, cancel.cloned()).await;
        launched.dispose().await;
        self.finish_inflight(id, &record);
        result
    }

    async fn tracked_launch(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        observers: AcpLaunchObservers,
    ) -> Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError> {
        let id = self.next_inflight_id.fetch_add(1, Ordering::SeqCst);
        let record = Arc::new(InflightRecord {
            launched: Mutex::new(None),
            done: Arc::new(Notify::new()),
            finished: AtomicBool::new(false),
        });
        self.inflight.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::clone(&record));

        let launch_res = self.launcher.launch(purpose, cwd, observers).await;
        match launch_res {
            Ok(launched) => {
                *record.launched.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&launched));
                if self.admission_closed.load(Ordering::SeqCst) || self.disposed.load(Ordering::SeqCst) {
                    launched.dispose().await;
                    self.finish_inflight(id, &record);
                    self.assert_active()?;
                }
                self.finish_inflight(id, &record);
                Ok(launched)
            }
            Err(err) => {
                self.finish_inflight(id, &record);
                Err(err)
            }
        }
    }

    fn finish_inflight(&self, id: u64, record: &Arc<InflightRecord>) {
        self.inflight.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        record.finished.store(true, Ordering::SeqCst);
        record.done.notify_waiters();
    }

    pub async fn reset(&self) {
        self.close_all().await;
        self.sessions.clear();
    }

    async fn dispose_inflight(&self, wait: Option<Duration>) {
        let pending: Vec<Arc<InflightRecord>> =
            self.inflight.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for rec in &pending {
            let launched = rec.launched.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(l) = launched {
                l.dispose().await;
            }
        }
        for rec in &pending {
            if !rec.finished.load(Ordering::SeqCst) {
                match wait {
                    Some(d) => drop(tokio::time::timeout(d, rec.done.notified()).await),
                    None => rec.done.notified().await,
                }
            }
        }
    }

    pub async fn close_admission(&self) -> AdmissionGuard<'_> {
        self.admission_closed.store(true, Ordering::SeqCst);
        self.close_all().await;
        self.dispose_inflight(None).await;
        self.close_all().await;
        self.sessions.clear();
        AdmissionGuard { runtime: self, reopened: false }
    }

    pub async fn close_sessions(&self) {
        self.close_all().await;
    }

    pub async fn close(&self) {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.dispose_inflight(Some(Duration::from_secs(2))).await;
        self.close_all().await;
    }

    pub fn busy(&self) -> bool {
        let live: Vec<Arc<Binding>> = self.live.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        live.iter().any(|b| b.state.lock().unwrap_or_else(|e| e.into_inner()).turn.is_some())
    }

    pub fn live_count(&self) -> usize {
        self.live.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn snapshot(&self) -> AcpRuntimeSnapshot {
        let live: Vec<Arc<Binding>> = self.live.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        let sessions = live
            .into_iter()
            .map(|b| {
                let st = b.state.lock().unwrap_or_else(|e| e.into_inner());
                AcpRuntimeSessionSnapshot {
                    chat_id: b.chat_id.clone(),
                    pid: b.launched.process().pid(),
                    alive: b.launched.process().alive(),
                    busy: st.turn.is_some(),
                    restored: b.restored,
                    agent_version: b.initialize.agent_info.as_ref().and_then(|i| i.version.clone()),
                    pending_tools: st.pending_tools.len(),
                }
            })
            .collect();
        AcpRuntimeSnapshot { sessions }
    }

    fn run<'a>(
        self: &'a Arc<Self>,
        model: &'a Model,
        context: TranscriptContext,
        options: &'a SimpleStreamOptions,
        writer: Arc<Mutex<PiEventWriter>>,
        cancel: CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), AcpHarnessError>> + Send + 'a>> {
        Box::pin(async move {
            self.assert_active()?;
            let host = self.hosts.get(options.session_id.as_deref()).ok_or_else(|| {
                AcpHarnessError::new(
                    AcpHarnessErrorCode::Unavailable,
                    format!(
                        "{} works only in ordinary chats in Aiden Agent, not here. Choose another model for this conversation.",
                        self.definition.label()
                    ),
                )
            })?;
            if cancel.is_cancelled() {
                return Err(abort_error(None));
            }
            let mut binding = self.binding_for(&host, Some(&cancel), false).await?;

            let has_pending = !binding.state.lock().unwrap_or_else(|e| e.into_inner()).pending_tools.is_empty();
            if has_pending {
                if self.continue_turn(&binding, &host, &context, Arc::clone(&writer), &cancel).await? {
                    return Ok(());
                }
                binding = self.binding_for(&host, Some(&cancel), false).await?;
            }

            let turn_guard = binding.turn_lock.lock().await;
            if binding.state.lock().unwrap_or_else(|e| e.into_inner()).closed {
                drop(turn_guard);
                return self.run(model, context, options, writer, cancel).await;
            }

            let conversation = conversation_messages(&context);
            let needs_rewind_rebuild = {
                let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                conversation.len() < st.message_count
                    || messages_fingerprint(&conversation[..st.message_count]) != st.history_fingerprint
            };
            if needs_rewind_rebuild {
                self.sessions.remove(&binding.chat_id);
                drop(turn_guard);
                self.drop_binding(&binding).await;
                return self.run(model, context, options, writer, cancel).await;
            }

            let instructions = self.instructions_for(&context, binding.bridge.is_some());
            let instruction_fp = host_instructions_fingerprint(Some(&instructions));
            let needs_instruction_rebuild = {
                let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                st.message_count > 0 && st.host_instructions_fingerprint.as_deref() != Some(instruction_fp.as_str())
            };
            if needs_instruction_rebuild {
                self.sessions.remove(&binding.chat_id);
                drop(turn_guard);
                self.drop_binding(&binding).await;
                return self.run(model, context, options, writer, cancel).await;
            }

            // Mark binding hot & busy; disarm stale idle sweep if no idle bindings remain.
            let busy_now = self.clock.now_ms();
            if self.warmth.lock().unwrap_or_else(|e| e.into_inner()).set_busy(&binding.chat_id, true, busy_now)
                == SweepPhase::Idle
            {
                self.abort_sweep_if_other_task();
            }
            if let Some(bridge) = &binding.bridge {
                bridge.set_tools(&host.bridgeable_tools(&transcript::current_tools(&context.messages)));
            }
            self.sync_mode(&binding, &host, Some(&cancel)).await?;
            self.sync_model(&binding, model, options, Some(&cancel)).await?;

            let (fresh, unseen_start) = {
                let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                let fresh = st.message_count == 0;
                let mut unseen = st.message_count;
                if !fresh
                    && let Some(expected) = conversation.get(unseen)
                    && matches!(expected, Message::Assistant(_))
                    && st.expected_assistant_fingerprint.as_deref() == Some(message_fingerprint(expected).as_str())
                {
                    unseen += 1;
                }
                (fresh, unseen)
            };

            let prompt_caps = binding
                .initialize
                .agent_capabilities
                .as_ref()
                .and_then(|c| c.prompt_capabilities.clone())
                .unwrap_or_default();
            let built = build_prompt(&BuildPromptInput {
                context: &context,
                fresh,
                unseen_start,
                host_instructions: Some(&instructions),
                capabilities: prompt_caps.clone(),
                reconstruction_chars: None,
            })?;
            if built.reconstructed && conversation.len() > 1 {
                host.notice(&format!(
                    "{} started a fresh session with a summary of earlier messages.",
                    self.definition.label()
                ));
            }

            let turn = TurnState::new();
            let writer_done = Arc::new(Notify::new());
            {
                let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                st.turn = Some(Arc::clone(&turn));
                st.host_instructions_fingerprint = Some(instruction_fp);
                st.tracker.clear();
                st.tool_updates_skipped.clear();
                st.started_activities.clear();
                st.last_plan = None;
                st.writer_done = Some(Arc::clone(&writer_done));
            }
            self.attach_writer(&binding, Arc::clone(&writer), Arc::clone(&host), &conversation);
            self.link_abort(&binding, &turn, &cancel);

            let prompt_result = async {
                let mut response = binding
                    .connection
                    .prompt(&PromptRequest { session_id: binding.session_id.clone(), prompt: built.prompt })
                    .await?;
                loop {
                    let next_follow = {
                        let mut t = turn.lock().unwrap_or_else(|e| e.into_inner());
                        if t.abort_requested || response.stop_reason != "end_turn" { None } else { t.follow_up.take() }
                    };
                    let Some(follow) = next_follow else {
                        break;
                    };
                    let next_blocks = build_follow_up_prompt(&follow.context, follow.boundary, &prompt_caps);
                    {
                        let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.pending_context_count = follow.count;
                        st.pending_context_fingerprint = follow.fingerprint;
                    }
                    if next_blocks.is_empty() {
                        continue;
                    }
                    let followed = binding
                        .connection
                        .prompt(&PromptRequest { session_id: binding.session_id.clone(), prompt: next_blocks })
                        .await?;
                    let merged_usage = add_usage(response.usage.as_ref(), followed.usage.as_ref());
                    response = PromptResponse { usage: merged_usage, ..followed };
                }

                let active = {
                    let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.writer.clone().or_else(|| st.last_writer.clone()).unwrap_or_else(|| Arc::clone(&writer))
                };
                self.flush_buffered(&binding);
                let expected_fp = {
                    let mut w = active.lock().unwrap_or_else(|e| e.into_inner());
                    if !w.finished() {
                        w.message.usage = usage_from_prompt(&response);
                        w.message.raw_stop_reason = Some(response.stop_reason.clone());
                    }
                    message_fingerprint(&Message::Assistant(w.message.clone()))
                };
                {
                    let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.message_count =
                        if st.pending_context_count > 0 { st.pending_context_count } else { built.message_count };
                    st.history_fingerprint = st.pending_context_fingerprint.clone();
                    st.expected_assistant_fingerprint = Some(expected_fp);
                }
                self.persist(&binding);

                let abort_req = turn.lock().unwrap_or_else(|e| e.into_inner()).abort_requested;
                if abort_req || response.stop_reason == "cancelled" {
                    active.lock().unwrap_or_else(|e| e.into_inner()).fail("The request was cancelled.", true);
                } else if response.stop_reason == "max_tokens" || response.stop_reason == "max_turn_requests" {
                    active.lock().unwrap_or_else(|e| e.into_inner()).done(StopReason::Length);
                } else if response.stop_reason == "refusal" {
                    turn.lock().unwrap_or_else(|e| e.into_inner()).failed = true;
                    active
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .fail(&format!("{} declined this request.", self.definition.label()), false);
                } else {
                    active.lock().unwrap_or_else(|e| e.into_inner()).done(StopReason::Stop);
                }
                Ok::<(), AcpHarnessError>(())
            }
            .await;

            if let Err(ref err) = prompt_result {
                let current_writer = binding.state.lock().unwrap_or_else(|e| e.into_inner()).writer.clone();
                if let Some(w) = current_writer {
                    w.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .fail(&err.message, is_abort_error(err) || cancel.is_cancelled());
                }
                turn.lock().unwrap_or_else(|e| e.into_inner()).failed = true;
                if !binding.launched.process().alive() {
                    self.drop_binding(&binding).await;
                }
            }

            // Cleanup (finally block).
            let (abort_req, failed, turn_done) = {
                let t = turn.lock().unwrap_or_else(|e| e.into_inner());
                t.completed.store(true, Ordering::SeqCst);
                (t.abort_requested, t.failed, Arc::clone(&t.done))
            };
            {
                let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                if abort_req || failed {
                    st.buffered.clear();
                }
                cancel_tools_locked(&mut st, "The agent's turn ended before the tool finished.");
                st.tool_updates_skipped.clear();
                st.tracker.clear();
                if st.turn.as_ref().is_some_and(|t| Arc::ptr_eq(t, &turn)) {
                    st.turn = None;
                }
                st.writer = None;
                st.last_writer = None;
                st.host = None;
                if let Some(wd) = st.writer_done.take() {
                    wd.notify_waiters();
                }
            }
            turn_done.notify_waiters();
            drop(turn_guard);
            self.schedule_idle(&binding);
            prompt_result
        })
    }

    async fn continue_turn(
        self: &Arc<Self>,
        binding: &Arc<Binding>,
        host: &Arc<dyn AcpTurnHost>,
        context: &TranscriptContext,
        writer: Arc<Mutex<PiEventWriter>>,
        cancel: &CancellationToken,
    ) -> Result<bool, AcpHarnessError> {
        let conversation = conversation_messages(context);
        let current_turn = binding.state.lock().unwrap_or_else(|e| e.into_inner()).turn.clone();
        let inst_fp = host_instructions_fingerprint(Some(&self.instructions_for(context, binding.bridge.is_some())));
        let inst_changed = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            current_turn.is_some() && st.host_instructions_fingerprint.as_deref() != Some(inst_fp.as_str())
        };
        if inst_changed {
            {
                let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                cancel_tools_locked(&mut st, "Host instructions changed.");
            }
            if let Some(turn) = current_turn {
                self.request_cancel(binding, &turn);
                let _ = wait_turn_done(&turn, self.options.cancel_grace_ms).await;
            }
            self.sessions.remove(&binding.chat_id);
            self.drop_binding(binding).await;
            return Ok(false);
        }

        let matched: Vec<(String, usize)> = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_tools
                .values()
                .filter(|p| p.announced)
                .map(|p| {
                    let idx = find_tool_result_index(&conversation, &p.invocation.id, &p.invocation.name);
                    (p.invocation.id.clone(), idx)
                })
                .collect()
        };
        let Some(turn) = current_turn else {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            cancel_tools_locked(&mut st, "The tool result never came back.");
            return Ok(false);
        };
        if matched.is_empty() || matched.iter().any(|(_, idx)| *idx == usize::MAX) {
            {
                let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                cancel_tools_locked(&mut st, "The tool result never came back.");
            }
            self.request_cancel(binding, &turn);
            if !wait_turn_done(&turn, self.options.cancel_grace_ms).await {
                self.drop_binding(binding).await;
            }
            return Ok(false);
        }

        let boundary = matched.iter().map(|(_, idx)| *idx).max().unwrap_or(0) + 1;
        let seen_end = {
            let mut t = turn.lock().unwrap_or_else(|e| e.into_inner());
            let owed_from =
                t.follow_up.as_ref().map(|f| f.boundary).or_else(|| {
                    conversation[boundary..].iter().any(|m| matches!(m, Message::User(_))).then_some(boundary)
                });
            if let Some(from) = owed_from {
                t.follow_up = Some(FollowUpState {
                    context: context.clone(),
                    boundary: from,
                    count: conversation.len(),
                    fingerprint: messages_fingerprint(&conversation),
                });
            }
            t.follow_up.as_ref().map_or(boundary, |f| f.boundary)
        };

        let writer_done = Arc::new(Notify::new());
        {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            st.writer_done = Some(Arc::clone(&writer_done));
        }
        self.attach_writer(binding, Arc::clone(&writer), Arc::clone(host), &conversation[..seen_end]);
        self.link_abort(binding, &turn, cancel);
        if let Some(bridge) = &binding.bridge {
            bridge.set_tools(&host.bridgeable_tools(&transcript::current_tools(&context.messages)));
        }
        if let Err(err) = self.sync_mode(binding, host, Some(cancel)).await {
            writer.lock().unwrap_or_else(|e| e.into_inner()).fail(&err.message, false);
            {
                let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                cancel_tools_locked(&mut st, "The folder's permission changed.");
            }
            self.request_cancel(binding, &turn);
            return Ok(true);
        }

        // Resolve matched bridged tool calls.
        {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            for (id, idx) in matched {
                if let Some(mut pending) = st.pending_tools.shift_remove(&id) {
                    if let Some(h) = pending.timeout_handle.take() {
                        h.abort();
                    }
                    if let (Some(tx), Some(Message::ToolResult(tr))) = (pending.resolve.take(), conversation.get(idx)) {
                        drop(tx.send(to_mcp_result(tr)));
                    }
                }
            }
        }
        self.announce_pending(binding);

        let turn_done = Arc::clone(&turn.lock().unwrap_or_else(|e| e.into_inner()).done);
        if !(turn.lock().unwrap_or_else(|e| e.into_inner()).completed.load(Ordering::SeqCst)
            || writer.lock().unwrap_or_else(|e| e.into_inner()).finished())
        {
            tokio::select! {
                _ = turn_done.notified() => {}
                _ = writer_done.notified() => {}
            }
        }
        Ok(true)
    }

    fn attach_writer(
        &self,
        binding: &Arc<Binding>,
        writer: Arc<Mutex<PiEventWriter>>,
        host: Arc<dyn AcpTurnHost>,
        seen: &[Message],
    ) {
        {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            st.writer = Some(Arc::clone(&writer));
            st.last_writer = Some(writer);
            st.host = Some(host);
            st.last_used = self.clock.now_ms();
            st.pending_context_count = seen.len();
            st.pending_context_fingerprint = messages_fingerprint(seen);
        }
        self.flush_buffered(binding);
    }

    /// `instructionsFor`: the definition's preamble, how bridged tools are named (the same text every
    /// turn, so the delivered instructions stay the same), then Aiden's system prompt.
    fn instructions_for(&self, context: &TranscriptContext, bridged: bool) -> String {
        let mut parts = Vec::new();
        if let Some(pre) = self.definition.host_instructions_preamble()
            && !pre.trim().is_empty()
        {
            parts.push(pre.to_owned());
        }
        if bridged {
            parts.push(BRIDGE_TOOL_NAMING_NOTE.to_owned());
        }
        let current = host_instructions_for(context);
        if !current.trim().is_empty() {
            parts.push(current);
        }
        parts.join("\n\n")
    }

    fn request_cancel(self: &Arc<Self>, binding: &Arc<Binding>, turn: &Arc<Mutex<TurnState>>) {
        let (should_cancel, cancel_tok, turn_done) = {
            let mut t = turn.lock().unwrap_or_else(|e| e.into_inner());
            if t.abort_requested {
                return;
            }
            t.abort_requested = true;
            (true, t.cancel.clone(), Arc::clone(&t.done))
        };
        if !should_cancel {
            return;
        }
        cancel_tok.cancel();
        let conn = Arc::clone(&binding.connection);
        let sid = binding.session_id.clone();
        tokio::spawn(async move {
            conn.cancel(&sid).await;
        });

        let (rt, b, t_ref, grace) =
            (Arc::clone(self), Arc::clone(binding), Arc::clone(turn), self.options.cancel_grace_ms);
        tokio::spawn(async move {
            tokio::select! {
                _ = turn_done.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(grace)) => {
                    let same = b.state.lock().unwrap_or_else(|e| e.into_inner()).turn.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &t_ref));
                    if same {
                        rt.drop_binding(&b).await;
                    }
                }
            }
        });
    }

    fn link_abort(self: &Arc<Self>, binding: &Arc<Binding>, turn: &Arc<Mutex<TurnState>>, cancel: &CancellationToken) {
        if cancel.is_cancelled() {
            self.request_cancel(binding, turn);
            return;
        }
        let (rt, b, t, tok) = (Arc::clone(self), Arc::clone(binding), Arc::clone(turn), cancel.clone());
        let done = Arc::clone(&turn.lock().unwrap_or_else(|e| e.into_inner()).done);
        tokio::spawn(async move {
            tokio::select! {
                _ = tok.cancelled() => rt.request_cancel(&b, &t),
                _ = done.notified() => {}
            }
        });
    }

    async fn binding_for(
        self: &Arc<Self>,
        host: &Arc<dyn AcpTurnHost>,
        cancel: Option<&CancellationToken>,
        fresh: bool,
    ) -> Result<Arc<Binding>, AcpHarnessError> {
        self.assert_active()?;
        let existing = self.bindings.lock().unwrap_or_else(|e| e.into_inner()).get(host.chat_id()).cloned();
        if let Some(binding) = existing {
            let alive = !binding.state.lock().unwrap_or_else(|e| e.into_inner()).closed
                && binding.launched.process().alive()
                && binding.cwd == host.cwd();
            if alive {
                return Ok(binding);
            }
            self.drop_binding(&binding).await;
        }
        self.make_room().await;
        let res = self.create_binding(host, cancel, fresh).await;
        self.starting_sessions.fetch_sub(1, Ordering::SeqCst);
        let created = res?;
        self.bindings.lock().unwrap_or_else(|e| e.into_inner()).insert(host.chat_id().to_owned(), Arc::clone(&created));
        Ok(created)
    }

    async fn make_room(&self) {
        loop {
            let live_len = self.live.lock().unwrap_or_else(|e| e.into_inner()).len();
            let starting = self.starting_sessions.load(Ordering::SeqCst);
            if live_len + starting < self.options.max_live_sessions {
                break;
            }
            let oldest = {
                let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
                live.values()
                    .filter(|b| {
                        let st = b.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.turn.is_none() && st.pending_tools.is_empty()
                    })
                    .min_by_key(|b| b.state.lock().unwrap_or_else(|e| e.into_inner()).last_used)
                    .cloned()
            };
            let Some(victim) = oldest else { break };
            self.drop_binding(&victim).await;
        }
        self.starting_sessions.fetch_add(1, Ordering::SeqCst);
    }

    async fn create_binding(
        self: &Arc<Self>,
        host: &Arc<dyn AcpTurnHost>,
        cancel: Option<&CancellationToken>,
        fresh: bool,
    ) -> Result<Arc<Binding>, AcpHarnessError> {
        let sign_in_lost = Arc::new(AtomicBool::new(false));
        let binding_slot: Arc<Mutex<Option<Arc<Binding>>>> = Arc::new(Mutex::new(None));
        let pending_launch_slot: Arc<Mutex<Option<Arc<dyn AcpLaunchedProcess>>>> = Arc::new(Mutex::new(None));

        let def_obs = Arc::clone(&self.definition);
        let lost_obs = Arc::clone(&sign_in_lost);
        let rt_obs = Arc::clone(self);
        let b_obs = Arc::clone(&binding_slot);
        let pl_obs = Arc::clone(&pending_launch_slot);
        let observers = AcpLaunchObservers {
            on_stderr_line: Some(Arc::new(move |line: &str| {
                if lost_obs.load(Ordering::SeqCst) || !def_obs.detect_sign_in_prompt(line) {
                    return;
                }
                lost_obs.store(true, Ordering::SeqCst);
                if let Some(cb) = rt_obs.on_sign_in_lost.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    cb();
                }
                let maybe_binding = b_obs.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let rt_drop = Arc::clone(&rt_obs);
                if let Some(b) = maybe_binding {
                    let err_msg = rt_drop.sign_in_error().message;
                    if let Some(w) = b.state.lock().unwrap_or_else(|e| e.into_inner()).writer.clone() {
                        w.lock().unwrap_or_else(|e| e.into_inner()).fail(&err_msg, false);
                    }
                    tokio::spawn(async move {
                        rt_drop.drop_binding(&b).await;
                    });
                } else if let Some(pl) = pl_obs.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    tokio::spawn(async move { pl.dispose().await });
                }
            })),
            ..AcpLaunchObservers::default()
        };

        let launched = self.tracked_launch(AcpLaunchPurpose::Chat, host.cwd(), observers).await?;
        *pending_launch_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&launched));

        let handlers =
            Arc::new(RuntimeClientHandlers { runtime: Arc::downgrade(self), binding_slot: Arc::clone(&binding_slot) });
        let connection = AcpConnection::new(
            Arc::clone(launched.process()),
            Some(handlers),
            AcpClientCapabilityOptions { file_system: self.definition.file_system() },
        );

        let mut bridge: Option<Arc<AcpMcpBridge>> = None;
        let setup_res: Result<Arc<Binding>, AcpHarnessError> = async {
            let initialize = connection.initialize(cancel).await?;
            if let Some(reason) = self.definition.validate_initialize(&initialize, &self.definition.release().version) {
                return Err(AcpHarnessError::new(AcpHarnessErrorCode::Unavailable, reason));
            }
            let mut mcp_servers: Vec<McpServer> = Vec::new();
            if initialize.agent_capabilities.as_ref().and_then(|c| c.mcp_capabilities.as_ref()).is_some_and(|m| m.http)
            {
                let b_handler = Arc::new(RuntimeBridgeHandler {
                    runtime: Arc::downgrade(self),
                    binding_slot: Arc::clone(&binding_slot),
                });
                let br = Arc::new(AcpMcpBridge::new(&host.bridgeable_tools(&[]), b_handler));
                mcp_servers.push(br.start().await?);
                bridge = Some(br);
            }

            let saved = if fresh { None } else { self.sessions.get(host.chat_id()) };
            let can_resume = initialize
                .agent_capabilities
                .as_ref()
                .and_then(|c| c.session_capabilities.as_ref())
                .and_then(|s| s.resume.as_ref())
                .is_some();

            let mut session_id: Option<String> = None;
            let mut config_options: Vec<SessionConfigOption> = Vec::new();
            let mut modes: Option<SessionModeState> = None;
            let mut restored = false;

            if let Some(ref s) = saved
                && s.cwd == host.cwd()
                && can_resume
            {
                match connection.resume_session(&s.session_id, host.cwd(), &mcp_servers, cancel).await {
                    Ok(resumed) => {
                        session_id = Some(s.session_id.clone());
                        config_options = resumed.config_options;
                        modes = resumed.modes;
                        restored = true;
                    }
                    Err(err) if is_abort_error(&err) => return Err(err),
                    Err(_) => {
                        self.sessions.remove(host.chat_id());
                    }
                }
            }
            if session_id.is_none() {
                let created = connection.new_session(host.cwd(), &mcp_servers, cancel).await?;
                session_id = Some(created.session_id);
                config_options = created.config_options;
                modes = created.modes;
            }

            let sid = session_id.unwrap_or_default();
            let current_mode = modes
                .as_ref()
                .map(|m| m.current_mode_id.clone())
                .or_else(|| current_config_value(&config_options, "mode"));
            let current_model = current_config_value(&config_options, "model");
            let id = self.next_binding_id.fetch_add(1, Ordering::SeqCst);

            let binding = Arc::new(Binding {
                id,
                chat_id: host.chat_id().to_owned(),
                cwd: host.cwd().to_owned(),
                launched: Arc::clone(&launched),
                connection: Arc::clone(&connection),
                initialize,
                session_id: sid,
                bridge: bridge.clone(),
                restored,
                turn_lock: tokio::sync::Mutex::new(()),
                state: Mutex::new(BindingMutable {
                    config_options,
                    modes,
                    current_mode,
                    current_model,
                    message_count: if restored { saved.as_ref().map_or(0, |s| s.message_count) } else { 0 },
                    history_fingerprint: if restored {
                        saved.as_ref().map_or_else(|| messages_fingerprint(&[]), |s| s.history_fingerprint.clone())
                    } else {
                        messages_fingerprint(&[])
                    },
                    host_instructions_fingerprint: if restored {
                        saved.as_ref().and_then(|s| s.host_instructions_fingerprint.clone())
                    } else {
                        None
                    },
                    expected_assistant_fingerprint: if restored {
                        saved.as_ref().and_then(|s| s.expected_assistant_fingerprint.clone())
                    } else {
                        None
                    },
                    pending_context_count: 0,
                    pending_context_fingerprint: messages_fingerprint(&[]),
                    writer: None,
                    last_writer: None,
                    writer_done: None,
                    host: None,
                    buffered: Vec::new(),
                    pending_tools: IndexMap::new(),
                    tool_batch_handle: None,
                    tracker: AcpToolCallTracker::new(),
                    tool_updates_skipped: HashMap::new(),
                    started_activities: HashMap::new(),
                    last_plan: None,
                    turn: None,
                    last_used: self.clock.now_ms(),
                    closed: false,
                    session_write_grant: false,
                }),
            });
            self.warmth.lock().unwrap_or_else(|e| e.into_inner()).record_use(host.chat_id(), self.clock.now_ms());

            *binding_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&binding));
            self.live.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::clone(&binding));

            let rt_exit = Arc::clone(self);
            let b_exit = Arc::clone(&binding);
            let proc_exit = Arc::clone(launched.process());
            tokio::spawn(async move {
                proc_exit.exited().await;
                let closed = b_exit.state.lock().unwrap_or_else(|e| e.into_inner()).closed;
                if !closed {
                    rt_exit.drop_binding(&b_exit).await;
                }
            });

            Ok(binding)
        }
        .await;

        match setup_res {
            Ok(b) => Ok(b),
            Err(err) => {
                if let Some(br) = bridge {
                    br.close().await;
                }
                launched.dispose().await;
                if sign_in_lost.load(Ordering::SeqCst) { Err(self.sign_in_error()) } else { Err(err) }
            }
        }
    }

    async fn sync_mode(
        &self,
        binding: &Arc<Binding>,
        host: &Arc<dyn AcpTurnHost>,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), AcpHarnessError> {
        let Some(desired) = self.definition.native_mode_for(host.permission()) else { return Ok(()) };
        let (current_mode, mode_opt_id, has_available_mode) = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.current_mode.as_deref() == Some(desired.as_str()) {
                return Ok(());
            }
            let opt_id = st
                .config_options
                .iter()
                .find(|c| c.category.as_deref() == Some("mode") && c.option_type == "select")
                .filter(|c| select_values(c).iter().any(|v| v == &desired))
                .map(|c| c.id.clone());
            let avail = st.modes.as_ref().is_some_and(|m| m.available_modes.iter().any(|mode| mode.id == desired));
            (st.current_mode.clone(), opt_id, avail)
        };
        if let Some(opt_id) = mode_opt_id {
            binding.connection.set_config_option(&binding.session_id, &opt_id, &desired, cancel).await?;
        } else if has_available_mode {
            binding.connection.set_mode(&binding.session_id, &desired, cancel).await?;
        } else {
            if host.permission() != AcpHostPermission::Full
                && current_mode == self.definition.native_mode_for(AcpHostPermission::Full)
            {
                return Err(AcpHarnessError::new(
                    AcpHarnessErrorCode::Unavailable,
                    format!("{} could not switch to an approval mode.", self.definition.label()),
                ));
            }
            return Ok(());
        }
        binding.state.lock().unwrap_or_else(|e| e.into_inner()).current_mode = Some(desired);
        Ok(())
    }

    async fn sync_model(
        &self,
        binding: &Arc<Binding>,
        model: &Model,
        options: &SimpleStreamOptions,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), AcpHarnessError> {
        let desired = self.definition.native_model_id(model, options.reasoning.as_deref());
        if desired.is_empty() {
            return Ok(());
        }
        let opt_info = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.current_model.as_deref() == Some(desired.as_str()) {
                return Ok(());
            }
            st.config_options
                .iter()
                .find(|c| (c.category.as_deref() == Some("model") || c.id == "model") && c.option_type == "select")
                .map(|c| (c.id.clone(), select_values(c)))
        };
        let Some((opt_id, values)) = opt_info else {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Unavailable,
                format!("{} did not offer a model choice.", self.definition.label()),
            ));
        };
        if !values.iter().any(|v| v == &desired) {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Unavailable,
                format!(
                    "{} is not available for this {} account. Choose another model.",
                    model.name,
                    self.definition.label()
                ),
            ));
        }
        binding.connection.set_config_option(&binding.session_id, &opt_id, &desired, cancel).await?;
        binding.state.lock().unwrap_or_else(|e| e.into_inner()).current_model = Some(desired);
        Ok(())
    }

    fn on_update(&self, binding: &Arc<Binding>, notification: SessionNotification) {
        if notification.session_id != binding.session_id {
            return;
        }
        match notification.update {
            SessionUpdate::AgentMessageChunk { content: ContentBlock::Text { text } } => {
                self.emit(binding, BufferedKind::Text, &text);
            }
            SessionUpdate::AgentThoughtChunk { content: ContentBlock::Text { text } } => {
                self.emit(binding, BufferedKind::Thinking, &text);
            }
            SessionUpdate::ToolCall(update) | SessionUpdate::ToolCallUpdate(update) => {
                let projected = {
                    let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.turn.is_none() || st.host.is_none() {
                        return;
                    }
                    let id = update.tool_call_id.clone();
                    let previous = st.tracker.get_state(&id).cloned();
                    st.tracker.merge(&update);
                    if self.definition.is_subagent_call(&update) {
                        st.tracker.mark(&id, Some(true), None);
                    }
                    let Some(next) = st.tracker.get_state(&id).cloned() else { return };
                    let skipped = st.tool_updates_skipped.get(&id).copied().unwrap_or(0);
                    let report = should_report_tool_update(previous.as_ref(), &next, update.status, skipped);
                    if matches!(update.status, Some(ToolCallStatus::Completed | ToolCallStatus::Failed)) {
                        st.tool_updates_skipped.remove(&id);
                    } else {
                        st.tool_updates_skipped.insert(id.clone(), if report { 0 } else { skipped + 1 });
                    }
                    if report { st.tracker.project(&id) } else { None }
                };
                if let Some(activity) = projected {
                    self.report_activity(binding, &activity);
                }
            }
            SessionUpdate::Plan { entries } => {
                let text = entries
                    .iter()
                    .map(|e| {
                        let check = if e.status == "completed" { "x" } else { " " };
                        let clean: String =
                            e.content.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
                        format!("- [{check}] {clean}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    let emit_plan = {
                        let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.last_plan.as_deref() != Some(text.as_str()) {
                            st.last_plan = Some(text.clone());
                            true
                        } else {
                            false
                        }
                    };
                    if emit_plan {
                        self.emit(binding, BufferedKind::Thinking, &format!("\n\nPlan:\n{text}\n"));
                    }
                }
            }
            SessionUpdate::ConfigOptionUpdate { config_options } => {
                let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(m) = current_config_value(&config_options, "mode") {
                    st.current_mode = Some(m);
                }
                if let Some(m) = current_config_value(&config_options, "model") {
                    st.current_model = Some(m);
                }
                st.config_options = config_options;
            }
            SessionUpdate::CurrentModeUpdate { current_mode_id } => {
                binding.state.lock().unwrap_or_else(|e| e.into_inner()).current_mode = Some(current_mode_id);
            }
            _ => {}
        }
    }

    fn emit(&self, binding: &Arc<Binding>, kind: BufferedKind, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let writer = {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            let active =
                st.writer.as_ref().filter(|w| !w.lock().unwrap_or_else(|e| e.into_inner()).finished()).cloned();
            if active.is_none() && st.turn.is_some() {
                st.buffered.push((kind, delta.to_owned()));
            }
            active
        };
        if let Some(w) = writer {
            let mut guard = w.lock().unwrap_or_else(|e| e.into_inner());
            match kind {
                BufferedKind::Text => guard.text(delta),
                BufferedKind::Thinking => guard.thinking(delta),
            }
        }
    }

    fn flush_buffered(&self, binding: &Arc<Binding>) {
        let (writer, items) = {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(w) = st.writer.clone() else { return };
            if w.lock().unwrap_or_else(|e| e.into_inner()).finished() || st.buffered.is_empty() {
                return;
            }
            (w, std::mem::take(&mut st.buffered))
        };
        let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
        for (kind, delta) in items {
            match kind {
                BufferedKind::Text => guard.text(&delta),
                BufferedKind::Thinking => guard.thinking(&delta),
            }
        }
    }

    fn report_activity(&self, binding: &Arc<Binding>, activity: &AcpToolActivity) {
        if activity.mcp {
            return;
        }
        let (host, turn) = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(host) = st.host.clone() else { return };
            (host, st.turn.clone())
        };
        let id = format!("acp:{}:{}", binding.session_id, activity.id);
        let Some(mut step) = timeline_step_for(activity, &host.roots()) else { return };
        let target_path = step.args.get("path").and_then(Value::as_str).map(str::to_owned);
        let writes = matches!(step.tool_name.as_str(), "write_file" | "edit_file") && target_path.is_some();
        let finished = matches!(activity.status, AcpActivityStatus::Completed | AcpActivityStatus::Failed);

        let mut written: Option<WrittenFileEntry> = None;
        if let Some(ref turn_arc) = turn {
            let mut t = turn_arc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tp) = target_path.as_deref() {
                if writes && !finished {
                    note_open_write_activity(&mut t, &id, tp);
                }
                if writes && activity.status == AcpActivityStatus::Completed {
                    written = take_written_file(&mut t, tp, &id);
                }
            }
            if finished {
                t.open_write_activities.shift_remove(&id);
            }
        }

        let (needs_start, started_tool_name) = {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.started_activities.contains_key(&id) {
                if written.as_ref().is_some_and(|w| w.created) && step.tool_name == "edit_file" {
                    step.tool_name = "write_file".to_owned();
                }
                st.started_activities.insert(id.clone(), step.tool_name.clone());
                (true, step.tool_name.clone())
            } else {
                let existing = st.started_activities.get(&id).cloned().unwrap_or_else(|| step.tool_name.clone());
                (false, existing)
            }
        };
        if needs_start {
            host.activity_started(&id, &step.tool_name, step.args.clone());
        }

        match activity.status {
            AcpActivityStatus::Running => host.activity_running(&id),
            AcpActivityStatus::Completed => {
                let line_changes = activity.line_changes.or_else(|| written.as_ref().map(|w| w.line_changes));
                let details = line_changes.map(|lc| {
                    let mut obj = aiden_json::Object::new();
                    obj.insert("kind".to_owned(), json!("file_line_changes"));
                    obj.insert("version".to_owned(), json!(1));
                    obj.insert("additions".to_owned(), json!(lc.additions));
                    obj.insert("deletions".to_owned(), json!(lc.deletions));
                    if let (Some(w), Some(tp)) = (&written, &target_path)
                        && matches!(started_tool_name.as_str(), "write_file" | "edit_file")
                    {
                        let record = ProducedFileRecord {
                            relative_path: tp.clone(),
                            operation: if started_tool_name == "write_file" { "written" } else { "edited" }.to_owned(),
                            bytes: w.bytes,
                        };
                        obj.insert("producedFile".to_owned(), record.to_produced_file_value());
                    }
                    Value::Object(obj)
                });
                host.activity_finished(&id, AcpActivityTerminalStatus::Completed, details);
            }
            AcpActivityStatus::Failed => {
                if writes && let (Some(turn_arc), Some(tp)) = (&turn, &target_path) {
                    let mut t = turn_arc.lock().unwrap_or_else(|e| e.into_inner());
                    drop_written_files(&mut t, tp, &id);
                }
                host.activity_finished(&id, AcpActivityTerminalStatus::Failed, None);
            }
            AcpActivityStatus::Pending => {}
        }
    }

    async fn on_permission(
        &self,
        binding: &Arc<Binding>,
        request: RequestPermissionRequest,
    ) -> RequestPermissionResponse {
        if request.session_id != binding.session_id {
            return RequestPermissionResponse { outcome: RequestPermissionOutcome::Cancelled };
        }
        let (host, turn) = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            let (Some(h), Some(t)) = (st.host.clone(), st.turn.clone()) else {
                return RequestPermissionResponse { outcome: RequestPermissionOutcome::Cancelled };
            };
            (h, t)
        };

        let classification = self.definition.classify_permission(&request);
        let activity = {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            st.tracker.apply(&request.tool_call)
        };
        let id = format!("acp:{}:{}", binding.session_id, activity.id);
        let step = if matches!(classification, AcpPermissionClassification::Approval { .. }) {
            timeline_step_for(&activity, &host.roots())
        } else {
            None
        };
        if let Some(ref s) = step {
            let needs_start = {
                let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.started_activities.contains_key(&id) {
                    st.started_activities.insert(id.clone(), s.tool_name.clone());
                    true
                } else {
                    false
                }
            };
            if needs_start {
                host.activity_started(&id, &s.tool_name, s.args.clone());
            }
            if matches!(s.tool_name.as_str(), "write_file" | "edit_file")
                && let Some(tp) = s.args.get("path").and_then(Value::as_str)
            {
                let mut t = turn.lock().unwrap_or_else(|e| e.into_inner());
                note_open_write_activity(&mut t, &id, tp);
            }
        }

        let cancel = turn.lock().unwrap_or_else(|e| e.into_inner()).cancel.clone();
        let response =
            answer_permission(&request, &classification, host.as_ref(), cancel, step.as_ref().map(|_| id.as_str()))
                .await;

        let chosen = match &response.outcome {
            RequestPermissionOutcome::Selected { option_id } => {
                request.options.iter().find(|c| &c.option_id == option_id)
            }
            RequestPermissionOutcome::Cancelled => None,
        };

        if let Some(opt) = chosen
            && matches!(opt.kind, PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways)
            && matches!(classification, AcpPermissionClassification::Approval { .. })
            && is_mutation(request.tool_call.kind)
        {
            if opt.kind == PermissionOptionKind::AllowAlways {
                binding.state.lock().unwrap_or_else(|e| e.into_inner()).session_write_grant = true;
            }
            let paths: Vec<String> = request
                .tool_call
                .locations
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|loc| {
                    canonical_display_path(&loc.path)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| loc.path.clone())
                })
                .collect();
            let mut t = turn.lock().unwrap_or_else(|e| e.into_inner());
            if paths.is_empty() && request.tool_call.kind == Some(ToolKind::Edit) {
                t.unscoped_write_grants += 1;
            }
            for target in paths {
                t.write_grants.insert(target);
            }
        }

        let rejected_or_cancelled = match chosen {
            None => true,
            Some(opt) => matches!(opt.kind, PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways),
        };
        if rejected_or_cancelled {
            turn.lock().unwrap_or_else(|e| e.into_inner()).open_write_activities.shift_remove(&id);
            if step.is_some() {
                let terminal = if chosen.is_some() {
                    AcpActivityTerminalStatus::Blocked
                } else {
                    AcpActivityTerminalStatus::Cancelled
                };
                host.activity_finished(&id, terminal, None);
            }
        }
        response
    }

    async fn on_bridge_call(
        self: &Arc<Self>,
        binding: &Arc<Binding>,
        invocation: BridgeInvocation,
    ) -> McpCallToolResult {
        let turn_active = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            st.turn.as_ref().is_some_and(|t| !t.lock().unwrap_or_else(|e| e.into_inner()).abort_requested)
        };
        if !turn_active {
            return McpCallToolResult::error("Aiden cannot run this tool right now.");
        }
        let (tx, rx) = oneshot::channel();
        let id = invocation.id.clone();
        let (inv_id, b_timeout, rt_timeout, timeout_ms) =
            (invocation.id.clone(), Arc::clone(binding), Arc::clone(self), self.options.tool_timeout_ms);
        let timeout_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
            let (removed, turn_opt) = {
                let mut st = b_timeout.state.lock().unwrap_or_else(|e| e.into_inner());
                (st.pending_tools.shift_remove(&inv_id), st.turn.clone())
            };
            if let Some(mut pending) = removed {
                if let Some(sender) = pending.resolve.take() {
                    drop(sender.send(McpCallToolResult::error("The tool did not finish in time.")));
                }
                if let Some(turn) = turn_opt {
                    rt_timeout.request_cancel(&b_timeout, &turn);
                }
            }
        });
        {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_tools.insert(
                invocation.id.clone(),
                PendingTool { invocation, announced: false, resolve: Some(tx), timeout_handle: Some(timeout_handle) },
            );
        }
        // The bridge drops this call when the agent's connection to it ends (`onAbort`).
        let _dropped = BridgedCall { runtime: self, binding, id };
        self.announce_pending(binding);
        rx.await.unwrap_or_else(|_| McpCallToolResult::error("The agent session closed."))
    }

    fn announce_pending(&self, binding: &Arc<Binding>) {
        let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = st.writer.clone() else { return };
        if w.lock().unwrap_or_else(|e| e.into_inner()).finished() {
            return;
        }
        let mut announced = false;
        for pending in st.pending_tools.values_mut().filter(|p| !p.announced) {
            (pending.announced, announced) = (true, true);
            let inv = &pending.invocation;
            w.lock().unwrap_or_else(|e| e.into_inner()).tool_call(
                inv.id.clone(),
                inv.name.clone(),
                inv.arguments.clone(),
            );
        }
        if !announced {
            return;
        }
        if let Some(old) = st.tool_batch_handle.take() {
            old.abort();
        }
        let (b_clone, w_clone) = (Arc::clone(binding), Arc::clone(&w));
        st.tool_batch_handle = Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(TOOL_BATCH_MS)).await;
            let notify = {
                let mut guard = b_clone.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.tool_batch_handle = None;
                if guard.writer.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &w_clone)) {
                    w_clone.lock().unwrap_or_else(|e| e.into_inner()).done(StopReason::ToolUse);
                    guard.writer = None;
                    guard.writer_done.clone()
                } else {
                    None
                }
            };
            if let Some(n) = notify {
                n.notify_waiters();
            }
        }));
    }

    fn persist(&self, binding: &Arc<Binding>) {
        let input = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            AcpSessionRecordInput {
                chat_id: binding.chat_id.clone(),
                session_id: binding.session_id.clone(),
                cwd: binding.cwd.clone(),
                message_count: st.message_count,
                history_fingerprint: st.history_fingerprint.clone(),
                host_instructions_fingerprint: st.host_instructions_fingerprint.clone(),
                expected_assistant_fingerprint: st.expected_assistant_fingerprint.clone(),
            }
        };
        self.sessions.save(input);
    }

    /// Current warmth sweep phase (`SweepPhase::Idle` when zero idle bindings are live).
    pub fn sweep_phase(&self) -> SweepPhase {
        self.warmth.lock().unwrap_or_else(|e| e.into_inner()).phase(self.clock.now_ms())
    }

    /// Current warmth tier for `chat_id`, or `None` if no live session exists.
    pub fn binding_warmth(&self, chat_id: &str) -> Option<Warmth> {
        self.warmth.lock().unwrap_or_else(|e| e.into_inner()).warmth(chat_id, self.clock.now_ms())
    }

    /// Runs one warmth-governed idle sweep (at most `MAX_EVICT_PER_SWEEP = 1` per sweep).
    pub async fn sweep_idle_now(&self) -> Vec<String> {
        self.sweep_idle_inner(false).await
    }

    async fn sweep_idle_inner(&self, from_sweep: bool) -> Vec<String> {
        let now = self.clock.now_ms();
        let victims = self.warmth.lock().unwrap_or_else(|e| e.into_inner()).sweep(now).evict;
        let mut evicted = Vec::with_capacity(victims.len());
        for chat_id in victims {
            let Some(b) = self.bindings.lock().unwrap_or_else(|e| e.into_inner()).get(&chat_id).cloned() else {
                continue;
            };
            let (closed, busy) = {
                let g = b.state.lock().unwrap_or_else(|e| e.into_inner());
                (g.closed, g.turn.is_some() || !g.pending_tools.is_empty())
            };
            if !closed && !busy {
                self.drop_binding_inner(&b, from_sweep).await;
                evicted.push(chat_id);
            } else if !closed {
                self.warmth.lock().unwrap_or_else(|e| e.into_inner()).cancel_eviction_and_mark_busy(&chat_id, now);
            }
        }
        evicted
    }

    fn abort_sweep_if_other_task(&self) {
        let cur = tokio::task::try_id();
        let mut slot = self.sweep_handle.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|h| cur != Some(h.id()))
            && let Some(old) = slot.take()
        {
            old.abort();
        }
    }

    fn schedule_idle(self: &Arc<Self>, binding: &Arc<Binding>) {
        if binding.state.lock().unwrap_or_else(|e| e.into_inner()).closed {
            return;
        }
        let now = self.clock.now_ms();
        let phase = self.warmth.lock().unwrap_or_else(|e| e.into_inner()).set_busy(&binding.chat_id, false, now);
        self.arm_sweep(phase, now);
    }

    fn arm_sweep(self: &Arc<Self>, initial: SweepPhase, now_ms: i64) {
        self.abort_sweep_if_other_task();
        if initial == SweepPhase::Idle {
            return;
        }
        let weak = Arc::downgrade(self);
        *self.sweep_handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(tokio::spawn(async move {
            let (mut phase, mut now) = (initial, now_ms);
            loop {
                let target = match phase {
                    SweepPhase::Idle => break,
                    SweepPhase::Scheduled { next_sweep_at_ms } => next_sweep_at_ms,
                    SweepPhase::Cooldown { until_ms } => until_ms,
                };
                tokio::time::sleep(Duration::from_millis(target.saturating_sub(now).max(1) as u64)).await;
                let Some(rt) = weak.upgrade() else { break };
                let _ = rt.sweep_idle_inner(true).await;
                now = rt.clock.now_ms();
                phase = rt.warmth.lock().unwrap_or_else(|e| e.into_inner()).phase(now);
                if phase == SweepPhase::Idle {
                    let mut guard = rt.sweep_handle.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.as_ref().is_some_and(|h| tokio::task::try_id() == Some(h.id())) {
                        *guard = None;
                    }
                    break;
                }
            }
        }));
    }

    async fn drop_binding(&self, binding: &Arc<Binding>) {
        self.drop_binding_inner(binding, false).await;
    }

    async fn drop_binding_inner(&self, binding: &Arc<Binding>, from_sweep: bool) {
        let turn_opt = {
            let mut st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return;
            }
            st.closed = true;
            cancel_tools_locked(&mut st, "The agent session closed.");
            st.buffered.clear();
            st.turn.clone()
        };
        if !from_sweep
            && self.warmth.lock().unwrap_or_else(|e| e.into_inner()).remove(&binding.chat_id, self.clock.now_ms())
                == SweepPhase::Idle
        {
            self.abort_sweep_if_other_task();
        }
        self.live.lock().unwrap_or_else(|e| e.into_inner()).remove(&binding.id);
        {
            let mut map = self.bindings.lock().unwrap_or_else(|e| e.into_inner());
            if map.get(&binding.chat_id).is_some_and(|cur| Arc::ptr_eq(cur, binding)) {
                map.remove(&binding.chat_id);
            }
        }
        if let Some(turn) = turn_opt {
            self.sessions.remove(&binding.chat_id);
            turn.lock().unwrap_or_else(|e| e.into_inner()).cancel.cancel();
        }
        if let Some(bridge) = &binding.bridge {
            bridge.close().await;
        }
        binding.launched.dispose().await;
    }

    async fn close_all(&self) {
        self.abort_sweep_if_other_task();
        self.warmth.lock().unwrap_or_else(|e| e.into_inner()).clear_live();
        let all: Vec<Arc<Binding>> = {
            let mut bindings = self.bindings.lock().unwrap_or_else(|e| e.into_inner());
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let mut out: Vec<Arc<Binding>> = bindings.drain().map(|(_, v)| v).collect();
            for (_, v) in live.drain() {
                if !out.iter().any(|existing| Arc::ptr_eq(existing, &v)) {
                    out.push(v);
                }
            }
            out
        };
        for b in all {
            self.drop_binding(&b).await;
        }
    }

    fn sign_in_error(&self) -> AcpHarnessError {
        AcpHarnessError::new(
            AcpHarnessErrorCode::Auth,
            format!(
                "Your {} sign-in expired. Sign in again in Settings → Models & Providers → Providers.",
                self.definition.label()
            ),
        )
    }

    fn assert_active(&self) -> Result<(), AcpHarnessError> {
        let reason = if self.disposed.load(Ordering::SeqCst) {
            "is shutting down."
        } else if self.admission_closed.load(Ordering::SeqCst) {
            "is signing out."
        } else {
            return Ok(());
        };
        Err(AcpHarnessError::new(AcpHarnessErrorCode::Unavailable, format!("{} {reason}", self.definition.label())))
    }
}

pub struct AdmissionGuard<'a> {
    runtime: &'a AcpHarnessRuntime,
    reopened: bool,
}

impl AdmissionGuard<'_> {
    pub fn reopen(mut self) {
        self.reopened = true;
        self.runtime.admission_closed.store(false, Ordering::SeqCst);
    }
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        if !self.reopened {
            self.runtime.admission_closed.store(false, Ordering::SeqCst);
        }
    }
}

struct RuntimeClientHandlers {
    runtime: std::sync::Weak<AcpHarnessRuntime>,
    binding_slot: Arc<Mutex<Option<Arc<Binding>>>>,
}

#[async_trait]
impl AcpClientHandlers for RuntimeClientHandlers {
    fn on_update(&self, notification: SessionNotification) {
        let Some(rt) = self.runtime.upgrade() else { return };
        let Some(binding) = self.binding_slot.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
        rt.on_update(&binding, notification);
    }

    async fn on_permission(&self, request: RequestPermissionRequest) -> RequestPermissionResponse {
        let cancelled = RequestPermissionResponse { outcome: RequestPermissionOutcome::Cancelled };
        let Some(rt) = self.runtime.upgrade() else { return cancelled };
        let Some(binding) = self.binding_slot.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return cancelled;
        };
        rt.on_permission(&binding, request).await
    }

    async fn read_text_file(&self, request: ReadTextFileRequest) -> Result<ReadTextFileResponse, AcpHarnessError> {
        let err = || AcpHarnessError::new(AcpHarnessErrorCode::Unavailable, "No response is running.");
        let binding = self.binding_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(err)?;
        let host = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            st.turn.as_ref().and(st.host.clone())
        }
        .ok_or_else(err)?;
        let roots = host.roots();
        let mut can_write = || false;
        let policy =
            AcpClientFilePolicy { roots: &roots, can_write: &mut can_write, on_write: None, before_create: None };
        let params = ReadTextFileParams { path: request.path, line: request.line, limit: request.limit };
        Ok(ReadTextFileResponse { content: read_client_text_file(&params, &policy)? })
    }

    async fn write_text_file(&self, request: WriteTextFileRequest) -> Result<(), AcpHarnessError> {
        let err = || AcpHarnessError::new(AcpHarnessErrorCode::Unavailable, "No response is running.");
        let binding = self.binding_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(err)?;
        let (host, turn, session_grant) = {
            let st = binding.state.lock().unwrap_or_else(|e| e.into_inner());
            let (Some(h), Some(t)) = (st.host.clone(), st.turn.clone()) else { return Err(err()) };
            (h, t, st.session_write_grant)
        };
        let allowed = write_allowed(session_grant, &turn, host.as_ref(), &request.path);
        let roots = host.roots();
        let mut can_write = || allowed && matches!(host.permission(), AcpHostPermission::Full | AcpHostPermission::Ask);
        let mut on_write = |file: &str, before: Option<&str>, after: &str| {
            if let Some(rel) = relative_display_path(file, &roots) {
                let (additions, deletions) = line_change_counts(before.unwrap_or(""), after);
                let mut t = turn.lock().unwrap_or_else(|e| e.into_inner());
                let activity_id = open_write_activity_for(&t, &rel);
                record_written_file(
                    &mut t,
                    &rel,
                    WrittenFileEntry {
                        created: before.is_none(),
                        bytes: after.len(),
                        line_changes: LineChanges { additions, deletions },
                        activity_id,
                    },
                );
            }
            host.on_file_write(file, before, after);
        };
        let mut policy = AcpClientFilePolicy {
            roots: &roots,
            can_write: &mut can_write,
            on_write: Some(&mut on_write),
            before_create: None,
        };
        write_client_text_file(&WriteTextFileParams { path: request.path, content: request.content }, &mut policy)
    }
}

struct RuntimeBridgeHandler {
    runtime: std::sync::Weak<AcpHarnessRuntime>,
    binding_slot: Arc<Mutex<Option<Arc<Binding>>>>,
}

#[async_trait]
impl McpBridgeHandler for RuntimeBridgeHandler {
    async fn on_call(&self, invocation: BridgeInvocation) -> McpCallToolResult {
        let Some(rt) = self.runtime.upgrade() else {
            return McpCallToolResult::error("Aiden cannot run this tool right now.");
        };
        let Some(binding) = self.binding_slot.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return McpCallToolResult::error("Aiden cannot run this tool right now.");
        };
        rt.on_bridge_call(&binding, invocation).await
    }
}

fn add_usage(left: Option<&PromptUsage>, right: Option<&PromptUsage>) -> Option<PromptUsage> {
    match (left, right) {
        (None, r) => r.cloned(),
        (l, None) => l.cloned(),
        (Some(l), Some(r)) => Some(PromptUsage {
            total_tokens: l.total_tokens + r.total_tokens,
            input_tokens: l.input_tokens + r.input_tokens,
            output_tokens: l.output_tokens + r.output_tokens,
            thought_tokens: Some(l.thought_tokens.unwrap_or(0) + r.thought_tokens.unwrap_or(0)),
            cached_read_tokens: Some(l.cached_read_tokens.unwrap_or(0) + r.cached_read_tokens.unwrap_or(0)),
            cached_write_tokens: Some(l.cached_write_tokens.unwrap_or(0) + r.cached_write_tokens.unwrap_or(0)),
        }),
    }
}

fn is_mutation(kind: Option<ToolKind>) -> bool {
    matches!(kind, Some(ToolKind::Edit | ToolKind::Delete | ToolKind::Move))
}

fn record_written_file(turn: &mut TurnState, relative_path: &str, entry: WrittenFileEntry) {
    if let Some(existing) = turn.written_files.get_mut(relative_path) {
        if existing.len() >= MAX_WRITTEN_FILES_PER_PATH {
            existing.remove(0);
        }
        existing.push(entry);
        return;
    }
    if turn.written_files.len() >= MAX_WRITTEN_FILE_PATHS {
        turn.written_files.shift_remove_index(0);
    }
    turn.written_files.insert(relative_path.to_owned(), vec![entry]);
}

fn note_open_write_activity(turn: &mut TurnState, activity_id: &str, relative_path: &str) {
    if turn.open_write_activities.contains_key(activity_id) {
        return;
    }
    if turn.open_write_activities.len() >= MAX_OPEN_WRITE_ACTIVITIES {
        turn.open_write_activities.shift_remove_index(0);
    }
    turn.open_write_activities.insert(activity_id.to_owned(), relative_path.to_owned());
}

fn open_write_activity_for(turn: &TurnState, relative_path: &str) -> Option<String> {
    let queue = turn.written_files.get(relative_path);
    turn.open_write_activities.iter().find_map(|(activity_id, target)| {
        let unclaimed = target == relative_path
            && !queue.is_some_and(|q| q.iter().any(|e| e.activity_id.as_deref() == Some(activity_id.as_str())));
        unclaimed.then(|| activity_id.clone())
    })
}

fn take_written_file(turn: &mut TurnState, relative_path: &str, activity_id: &str) -> Option<WrittenFileEntry> {
    let open_keys: HashSet<String> = turn.open_write_activities.keys().cloned().collect();
    let queue = turn.written_files.get_mut(relative_path)?;
    let idx = queue
        .iter()
        .position(|e| e.activity_id.as_deref() == Some(activity_id))
        .or_else(|| queue.iter().position(|e| e.activity_id.as_ref().is_none_or(|o| !open_keys.contains(o))))?;
    let entry = queue.remove(idx);
    if queue.is_empty() {
        turn.written_files.shift_remove(relative_path);
    }
    Some(entry)
}

fn drop_written_files(turn: &mut TurnState, relative_path: &str, activity_id: &str) {
    if let Some(queue) = turn.written_files.get_mut(relative_path) {
        queue.retain(|e| e.activity_id.as_deref() != Some(activity_id));
        if queue.is_empty() {
            turn.written_files.shift_remove(relative_path);
        }
    }
}

fn write_allowed(session_grant: bool, turn: &Arc<Mutex<TurnState>>, host: &dyn AcpTurnHost, requested: &str) -> bool {
    match host.permission() {
        AcpHostPermission::Full => return true,
        AcpHostPermission::Ask if session_grant => return true,
        AcpHostPermission::Ask => {}
        _ => return false,
    }
    let key = canonical_display_path(requested)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| Path::new(requested).to_string_lossy().into_owned());
    let mut t = turn.lock().unwrap_or_else(|e| e.into_inner());
    if t.write_grants.remove(&key) {
        return true;
    }
    if t.unscoped_write_grants > 0 {
        t.unscoped_write_grants -= 1;
        return true;
    }
    false
}

fn select_values(option: &SessionConfigOption) -> Vec<String> {
    if option.option_type != "select" {
        return Vec::new();
    }
    let mut out = Vec::new();
    for entry in &option.options {
        match entry {
            SessionConfigSelectEntry::Option(opt) => out.push(opt.value.clone()),
            SessionConfigSelectEntry::Group { options, .. } => out.extend(options.iter().map(|n| n.value.clone())),
        }
    }
    out
}

fn current_config_value(options: &[SessionConfigOption], category: &str) -> Option<String> {
    options
        .iter()
        .find(|c| (c.category.as_deref() == Some(category) || c.id == category) && c.option_type == "select")
        .and_then(|c| c.current_value.clone())
}

fn find_tool_result_index(messages: &[Message], id: &str, name: &str) -> usize {
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, m)| {
            matches!(m, Message::ToolResult(tr) if tr.tool_call_id == id && tr.tool_name == name).then_some(i)
        })
        .unwrap_or(usize::MAX)
}

async fn wait_turn_done(turn: &Arc<Mutex<TurnState>>, timeout_ms: u64) -> bool {
    let (completed, notify) = {
        let t = turn.lock().unwrap_or_else(|e| e.into_inner());
        (t.completed.load(Ordering::SeqCst), Arc::clone(&t.done))
    };
    completed || tokio::time::timeout(Duration::from_millis(timeout_ms), notify.notified()).await.is_ok()
}

fn to_mcp_result(message: &ToolResultMessage) -> McpCallToolResult {
    let content = message
        .content
        .iter()
        .filter_map(|block| match block {
            Content::Text(t) => Some(json!({ "type": "text", "text": t.text })),
            Content::Image(img) => Some(json!({ "type": "image", "data": img.data, "mimeType": img.mime_type })),
            _ => None,
        })
        .collect();
    McpCallToolResult { content, is_error: Some(message.is_error) }
}
