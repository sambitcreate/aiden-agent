//! Shared fixtures for `aiden-bot-runtime` parity tests.

use aiden_bot_runtime::bot_access_requests::BotAccessRequestInput;
use aiden_bot_runtime::bot_extension::{
    BotExtensionRuntimeConfig, BotRuntimePolicyDecision, install_bot_extension_runtime,
};
use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
use aiden_bot_runtime::contracts::{
    BotAccessAuthorization, BotAccessChoice, BotAccessTarget, BotHandoffKind, BotHandoffSource, BotPendingHandoff,
};
use aiden_bots::plans::model::AccessIdentity;
use aiden_chat_orchestration::prompt::LOAD_TOOLS_TOOL_NAME;
use std::sync::Arc;

pub fn access_input(overrides: impl FnOnce(&mut BotAccessRequestInput)) -> BotAccessRequestInput {
    let mut input = BotAccessRequestInput {
        bot_id: "bot:a".to_owned(),
        tool_call_id: "access-call".to_owned(),
        logical_request_id: "logical-access".to_owned(),
        target: BotAccessTarget::Folder,
        label: "Taxes".to_owned(),
        place: Some("~/Documents/Taxes".to_owned()),
        why: "Prepare your return.".to_owned(),
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
        approval_count: None,
        authorization: BotAccessAuthorization {
            policy_revision: "rev-1".to_owned(),
            request_ids: vec!["run-1".to_owned()],
            target: BotAccessTarget::Folder,
            root: "/home/person/Documents/Taxes".to_owned(),
            identity: Some(AccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
            root_id: None,
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
            inventory_revision: None,
        },
        grant: Some(aiden_bot_runtime::bot_access_requests::BotAccessGrant {
            folder_path: "/home/person/Documents/Taxes".to_owned(),
            root_id: None,
        }),
        owner: None,
        signal: None,
    };
    overrides(&mut input);
    input
}

pub fn no_authorize() -> aiden_bot_runtime::bot_access_requests::BotAccessAuthorize {
    Arc::new(|_, _| Box::pin(async { Ok(None) }))
}

pub fn handoff_card() -> BotPendingHandoff {
    BotPendingHandoff {
        bot_id: "bot:ada".to_owned(),
        wait_id: "w-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code for your bank".to_owned(),
        why: None,
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        takes_note: None,
    }
}

pub fn handoff_request() -> BotHandoffRequest {
    BotHandoffRequest {
        bot_id: "bot:ada".to_owned(),
        wait_id: "w-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code for your bank".to_owned(),
        why: None,
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    }
}

// ---------------------------------------------------------------------------
// Real durable harness fixtures shared by the Bot runtime integration ports.
// ---------------------------------------------------------------------------

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use aiden_bot_runtime::bot_tool_assembly::effective_tool_replay;
use aiden_bot_runtime::durable_harness::{
    DurableAgentConfig, DurableConversation, DurableExtension, DurableHarness, DurableHarnessOptions,
    DurableModelProvider, DurableModelRef, DurableModelRequest, DurableRegistry, SqliteDurableStorage,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::{
    BotHarnessHost, BotHarnessHostCreateResult, BotHarnessHostOptions, SessionSlot, create_bot_harness_host,
};
use aiden_bot_runtime::tool_adapter::adapt_bot_tool_candidate;
use aiden_bot_runtime::tools::BotToolCandidate;
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, ToolCall, Usage};
use serde_json::{Value, json};
use std::path::Path;

pub fn faux_model() -> DurableModelRef {
    DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() }
}

pub fn faux_config() -> DurableAgentConfig {
    DurableAgentConfig { model: Some(faux_model()), system_prompt: None }
}

pub fn faux_assistant(content: Vec<Content>) -> AssistantMessage {
    let stop_reason =
        if content.iter().any(|c| matches!(c, Content::ToolCall(_))) { StopReason::ToolUse } else { StopReason::Stop };
    AssistantMessage {
        content,
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux-1".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

pub fn faux_text(text: &str) -> AssistantMessage {
    faux_assistant(vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })])
}

pub fn faux_call(id: &str, name: &str, args: Value) -> Content {
    let mut object = aiden_json::Object::new();
    if let Some(map) = args.as_object() {
        for (key, value) in map {
            if let Ok(converted) = aiden_json::to_value(value) {
                object.insert(key.clone(), converted);
            }
        }
    }
    Content::ToolCall(ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: object,
        arguments_error: None,
        namespace: None,
        thought_signature: None,
    })
}

pub fn faux_tool_use(calls: Vec<Content>) -> AssistantMessage {
    faux_assistant(calls)
}

/// Faux provider answering queued responses and recording offered tool names per request.
pub struct FauxModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
    calls_: AtomicUsize,
    pub offered: Mutex<Vec<Vec<String>>>,
    pub messages: Mutex<Vec<Vec<Value>>>,
    pub entered: Arc<AtomicBool>,
}

impl FauxModels {
    pub fn new(responses: Vec<AssistantMessage>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            calls_: AtomicUsize::new(0),
            offered: Mutex::new(Vec::new()),
            messages: Mutex::new(Vec::new()),
            entered: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn calls(&self) -> usize {
        self.calls_.load(Ordering::SeqCst)
    }
}

impl DurableModelProvider for FauxModels {
    fn generate(
        &self,
        request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls_.fetch_add(1, Ordering::SeqCst);
        self.entered.store(true, Ordering::SeqCst);
        self.offered.lock().unwrap().push(request.tool_names.clone());
        self.messages.lock().unwrap().push(request.messages.clone());
        let msg = self.responses.lock().unwrap().pop_front().unwrap_or_else(|| faux_text(""));
        Box::pin(async move {
            if signal.aborted() {
                return Err("aborted".to_owned());
            }
            Ok(msg)
        })
    }
}

pub fn registry_with(candidates: Vec<BotToolCandidate>) -> DurableRegistry {
    let registry = DurableRegistry::new();
    let tools = candidates
        .into_iter()
        .map(|candidate| {
            let replay = effective_tool_replay(&candidate);
            adapt_bot_tool_candidate(&candidate, replay)
        })
        .collect();
    registry.install(DurableExtension { name: "bot".to_owned(), tools });
    registry
}

pub fn open_memory_harness(
    models: Arc<dyn DurableModelProvider>,
    registry: DurableRegistry,
) -> (DurableHarness, DurableConversation) {
    let harness = DurableHarness::open(
        SqliteDurableStorage::open_memory().unwrap(),
        DurableHarnessOptions::new(models, registry),
    );
    let conversation = harness.root(faux_config()).unwrap();
    (harness, conversation)
}

/// A harness with the production Bot extension over `tools`, which the Bot may always call.
/// `image_input` is whether its model reads images (`None` leaves the check out).
pub async fn open_extension_harness(
    models: Arc<dyn DurableModelProvider>,
    tools: Vec<BotToolCandidate>,
    image_input: Option<bool>,
) -> (DurableHarness, DurableConversation) {
    let mut config = BotExtensionRuntimeConfig::new(
        "bot-1",
        Arc::new(|_| Box::pin(async { Ok(BotRuntimePolicyDecision::Allow { approval: None }) })),
        Arc::new(|_| Box::pin(async { Err("nobody can answer a card".to_owned()) })),
    );
    config.current_tools = Some(Arc::new(move || {
        let tools = tools.clone();
        Box::pin(async move { Ok(tools) })
    }));
    if let Some(reads_images) = image_input {
        config.image_input = Some(Arc::new(move |_| Box::pin(async move { Ok(reads_images) })));
    }
    let registry = registry_with(Vec::new());
    install_bot_extension_runtime(&registry, config).await.unwrap();
    open_memory_harness(models, registry)
}

pub fn host_for(
    profile: &Path,
    models: Arc<dyn DurableModelProvider>,
    build_registry: Arc<dyn Fn(&SessionSlot) -> DurableRegistry + Send + Sync>,
    max_retries: Option<u32>,
) -> BotHarnessHost {
    let opts = BotHarnessHostOptions {
        profile_dir: profile.to_path_buf(),
        build_registry,
        models: Arc::new(move |_| Arc::clone(&models)),
        idle_close_ms: None,
        max_retries,
        now: None,
        on_report: None,
    };
    match create_bot_harness_host(opts).unwrap() {
        BotHarnessHostCreateResult::Host(host) => host,
        BotHarnessHostCreateResult::Unavailable { pid, .. } => panic!("profile lock held by {pid}"),
    }
}

pub async fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !predicate() {
        if tokio::time::Instant::now() > deadline {
            panic!("Timed out waiting for condition");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Parse `--match <marker>` style child arguments used by the SIGKILL scenario tests.
pub fn child_arguments(marker: &str) -> Option<Vec<String>> {
    let arguments: Vec<String> = std::env::args().collect();
    let index = arguments.iter().position(|argument| argument == marker)?;
    Some(arguments[index + 1..].to_vec())
}

pub fn print_tag(tag: &str, value: &str) {
    use std::io::Write as _;
    println!("{tag} {value}");
    let _ = std::io::stdout().flush();
}

/// Spawn this test binary running one child scenario test function.
pub fn spawn_child(test_name: &str, marker: &str, args: &[String]) -> std::process::Child {
    use std::process::{Command, Stdio};
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg("--exact")
        .arg(test_name)
        .args(["--test-threads=1", "--nocapture", marker])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    command.spawn().unwrap()
}

/// Wait for a child line starting with `tag `, reading stdout asynchronously enough for the tag.
pub fn wait_for_child_tag(child: &mut std::process::Child, tag: &str) -> String {
    use std::io::{BufRead, BufReader};
    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = BufReader::new(stdout);
    let prefix = format!("{tag} ");
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => panic!("child exited before printing {tag}"),
            Ok(_) => {
                if let Some(index) = line.find(&prefix) {
                    let value = line[index + prefix.len()..].trim_end().to_owned();
                    // Keep draining stdout on a background thread so the child never blocks on a full pipe.
                    std::thread::spawn(move || for _ in reader.lines().map_while(Result::ok) {});
                    return value;
                }
            }
            Err(error) => panic!("reading child stdout: {error}"),
        }
    }
}

pub fn kill_child(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn json_answer(prompt_id: &str, label: &str) -> Value {
    json!({
        "version": 1,
        "promptId": prompt_id,
        "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": label }],
    })
}

pub fn handoff_args() -> Value {
    json!({
        "action": "Enter the 2FA code for your bank.",
        "why": "Only you get the code on your phone.",
        "open": { "url": "https://bank.example/verify" },
    })
}

/// A policy that admits every call and asks for nothing itself.
pub fn admit_every_call() -> aiden_bot_runtime::bot_extension::BotToolPolicyChecker {
    Arc::new(|_| Box::pin(async { Ok(None) }))
}

/// The person's own answer to a card.
pub fn person_answers(
    prompt: &aiden_bot_runtime::bot_extension::BotExtensionApprovalPrompt,
    answer: aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer,
) -> aiden_bot_runtime::bot_approval_tallies::BotApprovalDecision {
    aiden_bot_runtime::bot_approval_tallies::BotApprovalDecision {
        id: prompt.wait_id.clone(),
        authorization_fingerprint: prompt.authorization_fingerprint.clone(),
        answer,
        source: aiden_bot_runtime::bot_approval_tallies::BotApprovalSource::Person,
    }
}

/// Tools a request offers: the ones it declares plus those its `load_tools` catalog lists
/// (`offeredTools`).
pub fn offered_tools(declared: Vec<String>, registry: Option<&DurableRegistry>) -> Vec<String> {
    let catalog = declared
        .iter()
        .find(|name| *name == LOAD_TOOLS_TOOL_NAME)
        .and_then(|name| registry?.tool(name))
        .map(|tool| tool.description)
        .unwrap_or_default();
    let listed = catalog.lines().filter_map(|line| line.strip_prefix("- ")?.split_once(':'));
    let mut offered = declared;
    offered.extend(listed.map(|(name, _)| name.to_owned()));
    offered
}
