//! Shared fixtures for ACP parity tests (mirrors `main/services/acp/test-support.ts` + `fake-acp-agent.mjs`).
//! Drives the real in-tree `fake_acp_agent` child binary over stdio NDJSON via `AcpProcess::spawn`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_acp::client_files::AcpRoot;
use aiden_acp::errors::AcpHarnessError;
use aiden_acp::harness::{
    AcpHarnessDefinition, AcpHostPermission, AcpLaunchContext, AcpLaunchPurpose, AcpLaunchSpec, AcpModelProjection,
    AcpPermissionClassification, AcpQuestion, AcpQuestionOption, AcpRelease,
};
use aiden_acp::host::{AcpActivityTerminalStatus, AcpApprovalOutcome, AcpApprovalRequest, AcpTurnHost};
use aiden_acp::launcher::{AcpLaunchObservers, AcpLaunchedProcess, AcpProcessLauncher};
use aiden_acp::process::{AcpProcess, AcpProcessOptions};
use aiden_acp::protocol::{
    InitializeResponse, PermissionOptionKind, RequestPermissionRequest, SessionConfigOption, ToolCallUpdate,
};
use aiden_json::{Object as AidenMap, Value as AidenValue};
use aiden_pi_ai::{
    Content, Context, Message, MessageContent, Model, ModelCost, Tool, TranscriptContext, UserMessage, transcript,
};
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Set by a parent test process that already built the fake agent (see `heap_meter`).
pub const FAKE_AGENT_BIN_ENV: &str = "AIDEN_FAKE_ACP_AGENT_BIN";

/// Path of the test-fixture `fake_acp_agent` binary (crate `aiden-acp-fake-agent`, never shipped).
/// Built once per test process into this test's own target dir, so the agent always matches the
/// sources under test.
pub fn fake_acp_agent_bin() -> &'static str {
    static BIN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        if let Some(built) = aiden_core::EnvSnapshot::capture_all().get(FAKE_AGENT_BIN_ENV) {
            return built.to_owned();
        }
        let exe = std::env::current_exe().expect("current_exe");
        let profile_dir = exe
            .ancestors()
            .find(|dir| dir.file_name().is_some_and(|name| name == "debug" || name == "release"))
            .expect("cargo profile dir");
        let target_dir = profile_dir.parent().expect("target dir");
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let mut cmd = std::process::Command::new(env!("CARGO"));
        cmd.arg("build").arg("--locked").arg("--manifest-path").arg(&manifest);
        cmd.args(["-p", "aiden-acp-fake-agent", "--bin", "fake_acp_agent"]);
        if profile_dir.file_name().is_some_and(|name| name == "release") {
            cmd.arg("--release");
        }
        let status = cmd.env("CARGO_TARGET_DIR", target_dir).status().expect("build fake_acp_agent");
        assert!(status.success(), "cargo build fake_acp_agent failed");
        let bin = profile_dir.join("fake_acp_agent");
        assert!(bin.is_file(), "expected fake agent at {}", bin.display());
        bin.to_string_lossy().into_owned()
    })
}

pub fn fake_model(id: &str, name: &str, reasoning: bool) -> Model {
    Model {
        id: id.to_owned(),
        name: name.to_owned(),
        api: "fake-acp".to_owned(),
        provider: "fake".to_owned(),
        base_url: String::new(),
        reasoning,
        input: vec!["text".to_owned(), "image".to_owned()],
        cost: ModelCost::default(),
        context_window: 100_000.0,
        max_tokens: 8_000.0,
        headers: None,
        compat: None,
        thinking_level_map: None,
        sampling_params: None,
        sampling_params_by_thinking_level: None,
        prompt_cache: None,
        input_limits: None,
    }
}

pub fn fake_flash() -> Model {
    fake_model("fake-flash", "Fake Flash", true)
}

pub fn fake_pro() -> Model {
    fake_model("fake-pro", "Fake Pro", false)
}

/// A message the person sent (`userMessage`, `949c8031c2:main/services/acp/test-support.ts:216-222`).
/// Each gets its own time, as real messages do: only notes Aiden adds to a prompt share its timestamp.
pub fn user_message(text: &str) -> Message {
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let timestamp = f64::from(LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
    Message::User(UserMessage { content: MessageContent::Text(text.to_owned()), timestamp })
}

pub fn make_transcript(messages: Vec<Message>, system_prompt: Option<&str>, tools: Vec<Tool>) -> TranscriptContext {
    let ctx = Context {
        system_prompt: system_prompt.map(str::to_owned),
        messages,
        tools: if tools.is_empty() { None } else { Some(tools) },
    };
    TranscriptContext { messages: transcript::normalize_context(&ctx) }
}

pub struct FakeDefinition {
    pub release: AcpRelease,
    pub native_mode_override: Option<Arc<dyn Fn(AcpHostPermission) -> Option<String> + Send + Sync>>,
    pub is_subagent_override: Option<Arc<dyn Fn(&ToolCallUpdate) -> bool + Send + Sync>>,
}

impl Default for FakeDefinition {
    fn default() -> Self {
        Self {
            release: AcpRelease { version: "9.9.9".to_owned(), platforms: BTreeMap::new() },
            native_mode_override: None,
            is_subagent_override: None,
        }
    }
}

#[async_trait]
impl AcpHarnessDefinition for FakeDefinition {
    fn id(&self) -> &str {
        "fake"
    }
    fn label(&self) -> &str {
        "Fake Agent"
    }
    fn publisher(&self) -> &str {
        "Fake Labs"
    }
    fn api(&self) -> &str {
        "fake-acp"
    }
    fn agent_name(&self) -> &str {
        "fake-acp"
    }
    fn release(&self) -> &AcpRelease {
        &self.release
    }
    fn file_system(&self) -> bool {
        true
    }
    fn validate_initialize(&self, initialize: &InitializeResponse, expected_version: &str) -> Option<String> {
        let info = initialize.agent_info.as_ref()?;
        if info.name != "fake-acp" {
            return Some("Wrong agent.".to_owned());
        }
        if info.version.as_deref() != Some(expected_version) {
            return Some("Wrong version.".to_owned());
        }
        None
    }
    async fn prepare_launch(&self, _context: &AcpLaunchContext) -> Result<AcpLaunchSpec, AcpHarnessError> {
        Err(AcpHarnessError::new(aiden_acp::errors::AcpHarnessErrorCode::Spawn, "not used"))
    }
    fn native_mode_for(&self, permission: AcpHostPermission) -> Option<String> {
        if let Some(f) = &self.native_mode_override {
            return f(permission);
        }
        Some(if permission == AcpHostPermission::Full { "yolo" } else { "default" }.to_owned())
    }
    fn fallback_models(&self) -> Vec<Model> {
        vec![fake_flash(), fake_pro()]
    }
    fn project_models(&self, options: &[SessionConfigOption]) -> AcpModelProjection {
        let opt = options.iter().find(|c| c.category.as_deref() == Some("model"));
        AcpModelProjection {
            models: if opt.is_some() { vec![fake_flash(), fake_pro()] } else { Vec::new() },
            model_config_id: opt.map(|o| o.id.clone()),
        }
    }
    fn native_model_id(&self, model: &Model, reasoning: Option<&str>) -> String {
        if !model.reasoning {
            return model.id.clone();
        }
        let suffix = match reasoning {
            Some("high" | "xhigh") => "high",
            _ => "low",
        };
        format!("{}-{suffix}", model.id)
    }
    fn classify_permission(&self, request: &RequestPermissionRequest) -> AcpPermissionClassification {
        if request.tool_call.tool_call_id.starts_with("interaction_") {
            return AcpPermissionClassification::Question(AcpQuestion {
                title: request.tool_call.title.clone().unwrap_or_else(|| "Question".to_owned()),
                options: request
                    .options
                    .iter()
                    .map(|o| AcpQuestionOption { id: o.option_id.clone(), label: o.name.clone() })
                    .collect(),
            });
        }
        let warning = request
            .options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowAlways)
            .and_then(|o| o.meta.as_ref())
            .and_then(|m| m.get("agy.security.warning"))
            .and_then(|w| w.get("message"))
            .and_then(AidenValue::as_str)
            .map(str::to_owned);
        AcpPermissionClassification::Approval { warning }
    }
    fn is_subagent_call(&self, update: &ToolCallUpdate) -> bool {
        if let Some(f) = &self.is_subagent_override {
            return f(update);
        }
        false
    }
}

#[derive(Debug, Clone)]
pub struct RecordedActivity {
    pub event: String,
    pub id: String,
    pub tool_name: Option<String>,
    pub args: Option<AidenMap>,
    pub status: Option<AcpActivityTerminalStatus>,
    pub details: Option<AidenValue>,
}

pub struct RecordingHost {
    pub chat_id: String,
    pub cwd: String,
    pub roots: Vec<AcpRoot>,
    pub current_permission: Mutex<AcpHostPermission>,
    pub approval_answer: Mutex<AcpApprovalOutcome>,
    pub fail_approval: Mutex<bool>,
    pub question_answer: Mutex<Option<String>>,
    pub activities: Mutex<Vec<RecordedActivity>>,
    pub approvals: Mutex<Vec<AcpApprovalRequest>>,
    pub questions: Mutex<Vec<AcpQuestion>>,
    pub notices: Mutex<Vec<String>>,
    pub writes: Mutex<Vec<String>>,
    pub dropped_calls: Mutex<Vec<String>>,
    pub custom_activity_started: Mutex<Option<Arc<dyn Fn(&str, &str, AidenMap) + Send + Sync>>>,
    pub custom_activity_running: Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>,
    pub custom_activity_finished:
        Mutex<Option<Arc<dyn Fn(&str, AcpActivityTerminalStatus, Option<AidenValue>) + Send + Sync>>>,
}

impl RecordingHost {
    pub fn new(chat_id: &str, cwd: &str) -> Arc<Self> {
        Arc::new(Self {
            chat_id: chat_id.to_owned(),
            cwd: cwd.to_owned(),
            roots: vec![AcpRoot::Path(cwd.to_owned())],
            current_permission: Mutex::new(AcpHostPermission::Ask),
            approval_answer: Mutex::new(AcpApprovalOutcome::AllowOnce),
            fail_approval: Mutex::new(false),
            question_answer: Mutex::new(Some("blue".to_owned())),
            activities: Mutex::new(Vec::new()),
            approvals: Mutex::new(Vec::new()),
            questions: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
            writes: Mutex::new(Vec::new()),
            dropped_calls: Mutex::new(Vec::new()),
            custom_activity_started: Mutex::new(None),
            custom_activity_running: Mutex::new(None),
            custom_activity_finished: Mutex::new(None),
        })
    }
}

#[async_trait]
impl AcpTurnHost for RecordingHost {
    fn chat_id(&self) -> &str {
        &self.chat_id
    }
    fn cwd(&self) -> &str {
        &self.cwd
    }
    fn roots(&self) -> Vec<AcpRoot> {
        self.roots.clone()
    }
    fn permission(&self) -> AcpHostPermission {
        *self.current_permission.lock().unwrap()
    }
    async fn request_approval(
        &self,
        request: AcpApprovalRequest,
        _cancel: CancellationToken,
    ) -> Result<AcpApprovalOutcome, AcpHarnessError> {
        self.approvals.lock().unwrap().push(request);
        if *self.fail_approval.lock().unwrap() {
            return Err(AcpHarnessError::new(aiden_acp::errors::AcpHarnessErrorCode::Protocol, "card failed"));
        }
        Ok(*self.approval_answer.lock().unwrap())
    }
    fn supports_questions(&self) -> bool {
        true
    }
    async fn ask_question(&self, question: AcpQuestion, _cancel: CancellationToken) -> Option<String> {
        self.questions.lock().unwrap().push(question);
        self.question_answer.lock().unwrap().clone()
    }
    fn activity_started(&self, id: &str, tool_name: &str, args: AidenMap) {
        if let Some(cb) = self.custom_activity_started.lock().unwrap().clone() {
            cb(id, tool_name, args.clone());
        }
        self.activities.lock().unwrap().push(RecordedActivity {
            event: "started".to_owned(),
            id: id.to_owned(),
            tool_name: Some(tool_name.to_owned()),
            args: Some(args),
            status: None,
            details: None,
        });
    }
    fn activity_running(&self, id: &str) {
        if let Some(cb) = self.custom_activity_running.lock().unwrap().clone() {
            cb(id);
        }
        self.activities.lock().unwrap().push(RecordedActivity {
            event: "running".to_owned(),
            id: id.to_owned(),
            tool_name: None,
            args: None,
            status: None,
            details: None,
        });
    }
    fn activity_finished(&self, id: &str, status: AcpActivityTerminalStatus, details: Option<AidenValue>) {
        if let Some(cb) = self.custom_activity_finished.lock().unwrap().clone() {
            cb(id, status, details.clone());
        }
        self.activities.lock().unwrap().push(RecordedActivity {
            event: "finished".to_owned(),
            id: id.to_owned(),
            tool_name: None,
            args: None,
            status: Some(status),
            details,
        });
    }
    fn bridgeable_tools(&self, tools: &[Tool]) -> Vec<Tool> {
        tools.to_vec()
    }
    fn bridged_call_dropped(&self, tool_call_id: &str) {
        self.dropped_calls.lock().unwrap().push(tool_call_id.to_owned());
    }
    fn notice(&self, text: &str) {
        self.notices.lock().unwrap().push(text.to_owned());
    }
    fn on_file_write(&self, absolute_path: &str, _before: Option<&str>, _after: &str) {
        self.writes.lock().unwrap().push(absolute_path.to_owned());
    }
}

/// Shared NDJSON log and persisted session state files for spawned `fake_acp_agent` child processes.
#[derive(Clone)]
pub struct FakeAgentShared {
    _dir: Arc<tempfile::TempDir>,
    pub log_path: PathBuf,
    pub state_path: PathBuf,
}

impl Default for FakeAgentShared {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeAgentShared {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir for fake_acp_agent state");
        let log_path = dir.path().join("agent.log.jsonl");
        let state_path = dir.path().join("agent.state.json");
        Self { _dir: Arc::new(dir), log_path, state_path }
    }

    pub fn entries(&self) -> Vec<Value> {
        let Ok(raw) = std::fs::read_to_string(&self.log_path) else {
            return Vec::new();
        };
        raw.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect()
    }

    pub async fn wait_for(&self, pred: impl Fn(&Value) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if self.entries().iter().any(&pred) {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("Fake agent never logged the expected entry. Log: {:?}", self.entries());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

struct FakeLaunched {
    process: Arc<AcpProcess>,
}

#[async_trait]
impl AcpLaunchedProcess for FakeLaunched {
    fn process(&self) -> &Arc<AcpProcess> {
        &self.process
    }
    async fn dispose(&self) {
        self.process.close().await;
    }
}

/// Real child-process launcher spawning the in-tree `fake_acp_agent` binary via `AcpProcess::spawn`.
pub struct FakeLauncher {
    pub shared: FakeAgentShared,
    pub launches: Arc<Mutex<Vec<(AcpLaunchPurpose, String)>>>,
    pub processes: Arc<Mutex<Vec<Arc<AcpProcess>>>>,
    pub launch_gate: Option<Arc<Notify>>,
    pub silent: bool,
    /// The agents write nothing of their own to their error output.
    pub quiet_stderr: std::sync::atomic::AtomicBool,
}

impl FakeLauncher {
    pub fn new(shared: FakeAgentShared) -> Self {
        Self {
            shared,
            launches: Arc::new(Mutex::new(Vec::new())),
            processes: Arc::new(Mutex::new(Vec::new())),
            launch_gate: None,
            silent: false,
            quiet_stderr: Default::default(),
        }
    }
}

#[async_trait]
impl AcpProcessLauncher for FakeLauncher {
    async fn launch(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        observers: AcpLaunchObservers,
    ) -> Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError> {
        if let Some(gate) = &self.launch_gate {
            gate.notified().await;
        }
        self.launches.lock().unwrap().push((purpose, cwd.to_owned()));

        let mut env = BTreeMap::new();
        env.insert(
            "PATH".to_owned(),
            aiden_core::EnvSnapshot::capture_all().get("PATH").unwrap_or("/usr/bin:/bin").to_owned(),
        );
        env.insert("FAKE_AGENT_LOG".to_owned(), self.shared.log_path.to_string_lossy().into_owned());
        env.insert("FAKE_AGENT_STATE".to_owned(), self.shared.state_path.to_string_lossy().into_owned());
        if self.quiet_stderr.load(std::sync::atomic::Ordering::SeqCst) {
            env.insert("FAKE_AGENT_QUIET_STDERR".to_owned(), "1".to_owned());
        }
        if self.silent {
            env.insert("FAKE_AGENT_SILENT".to_owned(), "1".to_owned());
        }

        let proc = AcpProcess::spawn(AcpProcessOptions {
            command: fake_acp_agent_bin().to_owned(),
            args: Vec::new(),
            cwd: PathBuf::from(cwd),
            env,
            on_stderr_line: observers.on_stderr_line,
            on_raw_stderr_line: observers.on_raw_stderr_line,
            on_stdout_noise: None,
            on_spawn: None,
            on_exit: None,
        })?;
        self.processes.lock().unwrap().push(Arc::clone(&proc));
        Ok(Arc::new(FakeLaunched { process: proc }))
    }
}

pub fn assistant_text(msg: &aiden_pi_ai::AssistantMessage) -> String {
    msg.content
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}
