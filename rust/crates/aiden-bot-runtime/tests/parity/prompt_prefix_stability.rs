//! port-of: main/services/prompt-prefix-stability.test.ts

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_extension::{
    BOT_SECTION_KEYS, BotExtensionConfig, BotExtensionHandle, BotToolPolicyChecker, LiveApprovalResolver,
    install_bot_extension_with_handle,
};
use aiden_bot_runtime::durable_harness::{
    DurableAgentConfig, DurableConversation, DurableExtension, DurableHarness, DurableHarnessOptions,
    DurableModelProvider, DurableModelRef, DurableModelRequest, DurableRegistry, DurableTool, SqliteDurableStorage,
    SubmitInput, ToolExecutionResult, ToolReplay, merged_system_prompt_from_messages,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::managed_workspace::{BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution};
use aiden_bots::memory::prompt::{render_bot_memory_section, with_bot_memory_edits};
use aiden_bots::memory::service::{BotMemoryRuntime, create_bot_memory_service};
use aiden_bots::memory::store::{BotMemoryApplyOptions, BotMemoryOperation, FileBotMemoryStore};
use aiden_bots::memory::types::{BotMemoryEdit, BotMemoryEditInput, BotMemoryTarget};
use aiden_bots::open_work::prompt::bot_open_work_prompt_tail;
use aiden_bots::open_work::types::{
    BotOpenWorkExecution, BotOpenWorkItem, BotOpenWorkSnapshot, BotOpenWorkSource, BotOpenWorkState,
};
use aiden_bots::system_prompt::{BotSystemSectionsInput, BotWorkspacePromptAuthority, compose_bot_system_sections};
use aiden_bots::types::BotDefinition;
use aiden_chat_orchestration::prompt::{
    ChatSystemPromptPermission, WorkspaceChatBasePromptInput, build_workspace_chat_base_prompt,
};
use aiden_pi_ai::types::AssistantMessage;
use serde_json::{Map, Value, json};

use crate::support::{admit_every_call, faux_call, faux_text, faux_tool_use};

const BOT_ID: &str = "bot-1";
const ROUTINE_NOTES_TOOL: &str = "routine_notes";

fn test_bot() -> BotDefinition {
    serde_json::from_value(json!({
        "id": BOT_ID,
        "revision": "rev-1",
        "name": "Milo",
        "instructions": "Keep answers brief and factual.",
        "avatar": aiden_bots::types::DEFAULT_BOT_AVATAR,
        "createdAt": 1,
        "updatedAt": 1
    }))
    .unwrap()
}

fn test_workspace() -> BotManagedWorkspaceResolution {
    BotManagedWorkspaceResolution {
        bot_id: BOT_ID.to_owned(),
        workspace_id: "8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        home_path: "/bots/bot-1".to_owned(),
        created_at: 4,
        incarnation: BotManagedWorkspaceIncarnation { device: "1".to_owned(), inode: "2".to_owned() },
    }
}

fn open_work_item(id: &str, title: &str) -> BotOpenWorkItem {
    BotOpenWorkItem {
        id: id.to_owned(),
        revision: "r1".to_owned(),
        title: title.to_owned(),
        note: String::new(),
        state: BotOpenWorkState::Open,
        waiting_reason: None,
        created_at: 1,
        updated_at: 1,
        source: BotOpenWorkSource::Person { submission_id: None, entry_id: None },
        links: Vec::new(),
        execution: BotOpenWorkExecution { state: "idle".to_owned(), can_stop: false, blocked_reason: None },
        completion: None,
        last_stop: None,
    }
}

fn open_work_snapshot(items: Vec<BotOpenWorkItem>) -> BotOpenWorkSnapshot {
    BotOpenWorkSnapshot { bot_id: BOT_ID.to_owned(), revision: items.len().to_string(), items, undo: Vec::new() }
}

fn tool_text(text: impl Into<String>) -> ToolExecutionResult {
    ToolExecutionResult {
        output: vec![json!({ "type": "text", "text": text.into() })],
        details: None,
        is_error: false,
        usage: None,
        control: None,
    }
}

struct RecordingModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
    captured: Mutex<Vec<DurableModelRequest>>,
}

impl RecordingModels {
    fn new() -> Arc<Self> {
        Arc::new(Self { responses: Mutex::new(VecDeque::new()), captured: Mutex::new(Vec::new()) })
    }

    fn set_responses(&self, responses: Vec<AssistantMessage>) {
        *self.responses.lock().unwrap() = responses.into();
        self.captured.lock().unwrap().clear();
    }

    fn take_captured(&self) -> Vec<DurableModelRequest> {
        std::mem::take(&mut *self.captured.lock().unwrap())
    }
}

impl DurableModelProvider for RecordingModels {
    fn generate(
        &self,
        request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.captured.lock().unwrap().push(request);
        let next = self.responses.lock().unwrap().pop_front().ok_or_else(|| "no scripted response".to_owned());
        Box::pin(async move { next })
    }
}

#[derive(Debug, Clone)]
struct RecordedPromptRequest {
    system: String,
    tools: Vec<(String, String)>,
    messages: Vec<Value>,
    wire: String,
}

impl RecordedPromptRequest {
    fn carries(&self, needle: &str) -> bool {
        self.wire.contains(needle)
    }
}

/// Render a captured `DurableModelRequest` into a canonical wire representation matching TS
/// `createPromptRequestRecorder({ midConversationSystem })`:
/// - `mid_conversation_system = false`: fold all `role == "system"` section entries into one top-level
///   `system` string, and keep only non-system messages in `messages`.
/// - `mid_conversation_system = true`: keep every `role == "system"` section message in place in
///   `messages` (rendered in `BOT_SECTION_KEYS` order) and leave `system` empty.
fn record_request(
    request: &DurableModelRequest,
    tool_descriptions: &HashMap<String, String>,
    mid_conversation_system: bool,
) -> RecordedPromptRequest {
    let section_order: Vec<String> = BOT_SECTION_KEYS.iter().map(|s| (*s).to_owned()).collect();
    let tools: Vec<(String, String)> = request
        .tool_names
        .iter()
        .map(|name| (name.clone(), tool_descriptions.get(name).cloned().unwrap_or_default()))
        .collect();
    let (system, messages) = if mid_conversation_system {
        let mut projected = Vec::new();
        for msg in &request.messages {
            if msg.get("role").and_then(Value::as_str) == Some("system") {
                if let Some(sections) = msg.get("sections").and_then(Value::as_object) {
                    let mut ordered = Map::new();
                    for key in &section_order {
                        if let Some(val) = sections.get(key) {
                            ordered.insert(key.clone(), val.clone());
                        }
                    }
                    for (key, val) in sections {
                        if !ordered.contains_key(key) {
                            ordered.insert(key.clone(), val.clone());
                        }
                    }
                    if !ordered.is_empty() {
                        projected.push(json!({ "role": "system", "sections": Value::Object(ordered) }));
                    }
                }
            } else {
                projected.push(strip_volatile_fields(msg));
            }
        }
        (String::new(), projected)
    } else {
        let merged = merged_system_prompt_from_messages(&request.messages, Some(&section_order))
            .or_else(|| request.system_prompt.clone())
            .unwrap_or_default();
        let non_system: Vec<Value> = request
            .messages
            .iter()
            .filter(|msg| msg.get("role").and_then(Value::as_str) != Some("system"))
            .map(strip_volatile_fields)
            .collect();
        (merged, non_system)
    };
    let wire = serde_json::to_string(&json!({
        "system": system,
        "tools": tools,
        "messages": messages,
    }))
    .unwrap();
    RecordedPromptRequest { system, tools, messages, wire }
}

fn strip_volatile_fields(msg: &Value) -> Value {
    let Some(obj) = msg.as_object() else { return msg.clone() };
    let mut cleaned = Map::new();
    for (k, v) in obj {
        if k == "timestamp" {
            continue;
        }
        cleaned.insert(k.clone(), v.clone());
    }
    Value::Object(cleaned)
}

#[derive(Debug, PartialEq, Eq)]
enum PrefixDiffKind {
    System,
    Tools,
    Message,
}

/// Compare two consecutive recorded requests for prompt-prefix stability (1:1 with TS
/// `comparePromptRequests(previous, current)`): `None` means `current` strictly extends `previous`.
fn compare_prompt_requests(
    previous: &RecordedPromptRequest,
    current: &RecordedPromptRequest,
) -> Option<PrefixDiffKind> {
    if previous.system != current.system {
        return Some(PrefixDiffKind::System);
    }
    if previous.tools != current.tools {
        return Some(PrefixDiffKind::Tools);
    }
    if current.messages.len() < previous.messages.len() {
        return Some(PrefixDiffKind::Message);
    }
    for (prev_msg, curr_msg) in previous.messages.iter().zip(current.messages.iter()) {
        if prev_msg != curr_msg {
            let prev_is_sys = prev_msg.get("role").and_then(Value::as_str) == Some("system");
            let curr_is_sys = curr_msg.get("role").and_then(Value::as_str) == Some("system");
            if prev_is_sys || curr_is_sys {
                return Some(PrefixDiffKind::System);
            }
            return Some(PrefixDiffKind::Message);
        }
    }
    None
}

struct BotChat {
    _temp: tempfile::TempDir,
    harness: DurableHarness,
    root: DurableConversation,
    handle: BotExtensionHandle,
    models: Arc<RecordingModels>,
    memory: Arc<dyn BotMemoryRuntime>,
    open_work: Arc<Mutex<Vec<BotOpenWorkItem>>>,
    tool_descriptions: HashMap<String, String>,
    mid_conversation_system: bool,
}

impl BotChat {
    async fn open(
        user_memory: &str,
        initial_open_work: Vec<BotOpenWorkItem>,
        extra_tools: Vec<(String, String)>,
        mid_conversation_system: bool,
    ) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let memory_dir = temp.path().join("bots").join(BOT_ID).join("memory");
        fs::create_dir_all(&memory_dir).unwrap();
        fs::write(memory_dir.join("USER.md"), user_memory).unwrap();

        let store = Arc::new(FileBotMemoryStore::new(temp.path()));
        let memory = create_bot_memory_service(store);
        let open_work = Arc::new(Mutex::new(initial_open_work));

        let mut tool_descriptions = HashMap::new();
        tool_descriptions.insert("bot_memory".to_owned(), "Update this Bot's memory.".to_owned());
        tool_descriptions.insert("read_file".to_owned(), "Read a workspace file.".to_owned());
        tool_descriptions.insert("open_work".to_owned(), "Read and update the Bot's open work.".to_owned());

        let mem_for_tool = Arc::clone(&memory);
        let mut tools = vec![
            DurableTool {
                name: "bot_memory".to_owned(),
                description: tool_descriptions["bot_memory"].clone(),
                parameters: json!({ "type": "object" }),
                replay: ToolReplay::Unsafe,
                execution_mode: None,
                prepare_arguments: None,
                execute: Arc::new(move |args, _api, _signal| {
                    let mem = Arc::clone(&mem_for_tool);
                    Box::pin(async move {
                        let target = match args.get("target").and_then(Value::as_str) {
                            Some("user") => BotMemoryTarget::User,
                            _ => BotMemoryTarget::Memory,
                        };
                        let ops: Vec<BotMemoryOperation> = args
                            .get("operations")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|op| match op.get("action").and_then(Value::as_str) {
                                        Some("add") => Some(BotMemoryOperation::Add {
                                            content: op.get("content").and_then(Value::as_str).unwrap_or("").to_owned(),
                                        }),
                                        _ => None,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let applied = mem.apply(BOT_ID, target, &ops, &BotMemoryApplyOptions::new());
                        Ok(tool_text(format!("Applied: {}", applied.is_ok())))
                    })
                }),
            },
            DurableTool {
                name: "read_file".to_owned(),
                description: tool_descriptions["read_file"].clone(),
                parameters: json!({ "type": "object" }),
                replay: ToolReplay::Safe,
                execution_mode: None,
                prepare_arguments: None,
                execute: Arc::new(|_args, _api, _signal| Box::pin(async { Ok(tool_text("ok")) })),
            },
            DurableTool {
                name: "open_work".to_owned(),
                description: tool_descriptions["open_work"].clone(),
                parameters: json!({ "type": "object" }),
                replay: ToolReplay::Safe,
                execution_mode: None,
                prepare_arguments: None,
                execute: Arc::new(|_args, _api, _signal| Box::pin(async { Ok(tool_text("ok")) })),
            },
        ];
        for (name, desc) in extra_tools {
            tool_descriptions.insert(name.clone(), desc.clone());
            tools.push(DurableTool {
                name,
                description: desc,
                parameters: json!({ "type": "object" }),
                replay: ToolReplay::Safe,
                execution_mode: None,
                prepare_arguments: None,
                execute: Arc::new(|_args, _api, _signal| Box::pin(async { Ok(tool_text("ok")) })),
            });
        }

        let registry = DurableRegistry::new();
        registry.install(DurableExtension { name: "aiden-bot".to_owned(), tools });

        let check_policy: BotToolPolicyChecker = admit_every_call();
        let live_approval: LiveApprovalResolver = Arc::new(|_name, _args| Box::pin(async { Ok(None) }));
        let mut config = BotExtensionConfig::new(BOT_ID, check_policy, live_approval);

        config.system_sections = Some(Arc::new(|offered: &[String]| {
            let offered_vec = offered.to_vec();
            let offered_set: HashSet<String> = offered.iter().cloned().collect();
            Box::pin(async move {
                let bot = test_bot();
                let workspace = test_workspace();
                let base = build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput {
                    folder_path: Some(workspace.home_path.clone()),
                    branch: None,
                    permission: Some(ChatSystemPromptPermission::Full),
                    skill_snapshot: None,
                    tool_names: offered_vec,
                    no_workspace: false,
                });
                let authority = BotWorkspacePromptAuthority::FullMac { bot_home: true };
                compose_bot_system_sections(&BotSystemSectionsInput {
                    base: &base.system_prompt,
                    bot: &bot,
                    workspace: &workspace,
                    file_authority: &authority,
                    rules: "",
                    offered_tool_names: &offered_set,
                    tool_guidance: "",
                    lessons: "",
                })
            })
        }));

        let mem_for_sec = Arc::clone(&memory);
        config.memory_section = Some(Arc::new(move |memory_offered: bool| {
            let mem = Arc::clone(&mem_for_sec);
            Box::pin(async move {
                let snap = mem.snapshot(BOT_ID).map_err(|e| e.to_string())?;
                Ok(render_bot_memory_section(&snap, memory_offered, false))
            })
        }));

        let mem_for_tail = Arc::clone(&memory);
        let ow_for_tail = Arc::clone(&open_work);
        config.prompt_tail = Some(Arc::new(move |offered: &[String]| {
            let mem = Arc::clone(&mem_for_tail);
            let ow = Arc::clone(&ow_for_tail);
            let offered = offered.to_vec();
            Box::pin(async move {
                let items = ow.lock().unwrap().clone();
                let tail = bot_open_work_prompt_tail(&offered, || Ok(open_work_snapshot(items.clone())));
                let edits = mem.take_edits(BOT_ID);
                Ok(with_bot_memory_edits(&tail, &edits))
            })
        }));

        let handle = install_bot_extension_with_handle(&registry, config);
        let models = RecordingModels::new();
        let harness = DurableHarness::open(
            SqliteDurableStorage::open_memory().unwrap(),
            DurableHarnessOptions {
                models: Arc::clone(&models) as Arc<dyn DurableModelProvider>,
                registry,
                max_retries: Some(0),
            },
        );
        let root = harness
            .root(DurableAgentConfig {
                model: Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() }),
                system_prompt: None,
            })
            .unwrap();
        Self {
            _temp: temp,
            harness,
            root,
            handle,
            models,
            memory,
            open_work,
            tool_descriptions,
            mid_conversation_system,
        }
    }

    async fn turn(
        &self,
        prompt: &str,
        responses: Vec<AssistantMessage>,
        request_id: Option<&str>,
    ) -> Vec<RecordedPromptRequest> {
        let expected = responses.len();
        self.models.set_responses(responses);
        self.handle.refresh().await.unwrap();
        let mut input = SubmitInput::input(prompt);
        if let Some(req_id) = request_id {
            input = input.with_request_id(req_id);
        }
        let handle = self.root.submit(input).await.unwrap();
        handle.wait().await.unwrap();
        let captured = self.models.take_captured();
        assert_eq!(captured.len(), expected, "every scripted response was requested");
        captured.iter().map(|req| record_request(req, &self.tool_descriptions, self.mid_conversation_system)).collect()
    }

    async fn close(self) {
        self.harness.close().await.unwrap();
    }
}

/// ts: a Bot's second turn extends the first, memory section included
#[tokio::test]
async fn a_bots_second_turn_extends_the_first_memory_section_included() {
    let chat =
        BotChat::open("Prefers short answers.", vec![open_work_item("w1", "Draft the weekly note")], Vec::new(), false)
            .await;
    let one = chat.turn("What is open?", vec![faux_text("Noted.")], None).await;
    let two = chat.turn("And now?", vec![faux_text("Here it is.")], None).await;
    let previous = one.last().unwrap();
    let current = &two[0];
    assert!(current.carries("Prefers short answers."), "the memory section reaches turn 2");
    assert!(current.carries("Draft the weekly note"), "open work reaches turn 2");
    assert_eq!(compare_prompt_requests(previous, current), None);
    chat.close().await;
}

/// ts: a Bot's own memory save keeps the next turn's prefix
#[tokio::test]
async fn a_bots_own_memory_save_keeps_the_next_turns_prefix() {
    let chat = BotChat::open("Prefers short answers.", Vec::new(), Vec::new(), false).await;
    let one = chat
        .turn(
            "What is open?",
            vec![
                faux_tool_use(vec![faux_call(
                    "call-mem-1",
                    "bot_memory",
                    json!({ "target": "user", "operations": [{ "action": "add", "content": "Has a dog." }] }),
                )]),
                faux_text("Saved."),
            ],
            None,
        )
        .await;
    let two = chat.turn("And now?", vec![faux_text("Here it is.")], None).await;
    let view = chat.memory.view(BOT_ID).unwrap();
    assert!(view.user.entries.iter().any(|entry| entry.text == "Has a dog."), "the save landed");
    assert_eq!(compare_prompt_requests(one.last().unwrap(), &two[0]), None);
    chat.close().await;
}

/// ts: a Bot chat: a routine turn, a person's turn and a paired device's turn
#[tokio::test]
async fn a_bot_chat_a_routine_turn_a_persons_turn_and_a_telegram_turn() {
    let chat = BotChat::open(
        "Prefers short answers.",
        Vec::new(),
        vec![(ROUTINE_NOTES_TOOL.to_owned(), "Read and update this routine's notes.".to_owned())],
        false,
    )
    .await;
    let routine = chat.turn("Run the brief.", vec![faux_text("Brief done.")], Some("routine:task-1:1000")).await;
    let person = chat.turn("What is open?", vec![faux_text("Nothing.")], None).await;
    let telegram = chat.turn("Anything new?", vec![faux_text("No.")], Some("tg:chat-1:1")).await;
    assert!(person[0].carries("Read and update this routine's notes."), "the notepad stays declared");
    assert_eq!(compare_prompt_requests(routine.last().unwrap(), &person[0]), None);
    assert_eq!(telegram[0].tools, person[0].tools);
    chat.close().await;
}

/// ts: Bot open work changing between turns does not change system
#[tokio::test]
async fn bot_open_work_changing_between_turns_does_not_change_system() {
    let chat =
        BotChat::open("Prefers short answers.", vec![open_work_item("w1", "Draft the weekly note")], Vec::new(), false)
            .await;
    let one = chat.turn("What is open?", vec![faux_text("Noted.")], None).await;
    *chat.open_work.lock().unwrap() =
        vec![open_work_item("w1", "Draft the weekly note"), open_work_item("w2", "File the receipt")];
    let two = chat.turn("And now?", vec![faux_text("Here it is.")], None).await;
    assert!(two[0].carries("File the receipt"), "the new item still reaches turn 2");
    assert_eq!(compare_prompt_requests(one.last().unwrap(), &two[0]), None);
    chat.close().await;
}

/// ts: a person's Bot memory edit rewrites system once and never re-sends the text it replaced (${label})
#[tokio::test]
async fn a_persons_bot_memory_edit_rewrites_system_once_and_never_re_sends_the_text_it_replaced() {
    for mid_conversation_system in [false, true] {
        let chat = BotChat::open("Prefers terse replies.", Vec::new(), Vec::new(), mid_conversation_system).await;
        let one = chat.turn("What is open?", vec![faux_text("Noted.")], None).await;
        let entry = chat
            .memory
            .view(BOT_ID)
            .unwrap()
            .user
            .entries
            .into_iter()
            .find(|e| e.text == "Prefers terse replies.")
            .unwrap();
        let edited = chat
            .memory
            .edit(&BotMemoryEditInput::new(
                BOT_ID,
                BotMemoryEdit::Replace {
                    target: BotMemoryTarget::User,
                    entry_id: entry.id,
                    text: "Prefers detailed answers.".to_owned(),
                },
            ))
            .unwrap();
        assert!(edited.ok, "replace edit succeeds");
        let two = chat.turn("And now?", vec![faux_text("Here it is.")], None).await;
        let previous = one.last().unwrap();
        let current = &two[0];
        assert!(previous.carries("Prefers terse replies."));
        assert!(current.carries("Prefers detailed answers."), "the edit reaches turn 2");
        assert!(current.carries("Removed 1 entry."), "and is named after the person's input");
        assert!(!current.carries("Prefers terse replies."), "the replaced text is gone from every part of the request");
        assert_eq!(compare_prompt_requests(previous, current), Some(PrefixDiffKind::System));
        chat.close().await;
    }
}

/// ts: a Bot memory re-read that only adds keeps every earlier system message (${label})
#[tokio::test]
async fn a_bot_memory_re_read_that_only_adds_keeps_every_earlier_system_message() {
    for mid_conversation_system in [false, true] {
        let chat = BotChat::open("Prefers terse replies.", Vec::new(), Vec::new(), mid_conversation_system).await;
        let one = chat.turn("What is open?", vec![faux_text("Noted.")], None).await;
        chat.memory
            .apply(
                BOT_ID,
                BotMemoryTarget::User,
                &[BotMemoryOperation::Add { content: "Has a dog named Miso.".to_owned() }],
                &BotMemoryApplyOptions::new(),
            )
            .unwrap();
        chat.memory.mark_stale(BOT_ID);
        let two = chat.turn("And now?", vec![faux_text("Here it is.")], None).await;
        let previous = one.last().unwrap();
        let current = &two[0];
        assert!(current.carries("Has a dog named Miso."), "the re-read reaches turn 2");
        assert!(current.carries("Prefers terse replies."));
        if mid_conversation_system {
            assert_eq!(compare_prompt_requests(previous, current), None, "the re-read is appended as a patch");
        }
        chat.close().await;
    }
}
