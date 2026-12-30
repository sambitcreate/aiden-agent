//! port-of: main/services/chat-prompt-assembly.test.ts

use std::sync::Arc;

use aiden_agent_core::{AgentMessage, AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_chat_orchestration::prompt::{
    AdmittedTool, BotDefinition, BotManagedWorkspaceResolution, BotWorkspacePromptAuthority, ChatPromptAssembly,
    ChatPromptAssemblyInput, ChatPromptBot, ChatSystemPromptPermission, LOAD_TOOLS_TOOL_NAME, OnDemandLoadNote,
    PromptExtension, WorkspaceChatBasePromptInput, assemble_chat_prompt, build_workspace_chat_base_prompt,
    create_memory_extension, declare_on_demand_load_notes, saves_memory, with_memory_guidance,
};
use aiden_generation_core::contracts::{MemoryFact, MemoryFactsPort, MemoryScope, PortError};
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::{AssistantMessage, Content, StopReason, ToolCall};
use async_trait::async_trait;

struct DummyTool {
    name: String,
    description: String,
    parameters: Value,
}

impl DummyTool {
    fn admitted(name: &str) -> AdmittedTool {
        let tool = Arc::new(Self {
            name: name.to_owned(),
            description: format!("The {name} tool."),
            parameters: json!({ "type": "object", "properties": {} }),
        });
        AdmittedTool::new(tool)
    }
}

#[async_trait]
impl AgentTool for DummyTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult::text("ok"))
    }
}

const BASE_PROMPT: &str = "Base host policy.";

fn everyday() -> Vec<AdmittedTool> {
    vec![DummyTool::admitted("read_file"), DummyTool::admitted("list_files")]
}

fn with_codemode() -> Vec<AdmittedTool> {
    vec![
        DummyTool::admitted("read_file"),
        DummyTool::admitted("list_files"),
        DummyTool::admitted("codemode"),
        DummyTool::admitted("classify"),
    ]
}

fn assemble(
    tools: Option<Vec<AdmittedTool>>,
    bot: Option<ChatPromptBot>,
    extensions: Vec<PromptExtension>,
    allow_on_demand_tools: bool,
) -> ChatPromptAssembly {
    assemble_chat_prompt(&ChatPromptAssemblyInput {
        base_prompt: BASE_PROMPT.to_owned(),
        base_skills: None,
        bot,
        tools: tools.unwrap_or_else(everyday),
        base_skill_resources: Vec::new(),
        extensions,
        extension_revision: 0,
        model_options: None,
        allow_on_demand_tools,
    })
    .unwrap()
}

fn names(tools: &[AdmittedTool]) -> Vec<String> {
    tools.iter().map(|t| t.name().to_owned()).collect()
}

fn bot_chat() -> ChatPromptBot {
    let definition = BotDefinition {
        id: "bot-1".to_owned(),
        name: "Bookkeeper".to_owned(),
        description: "Keeps the receipts in order".to_owned(),
        instructions: "Answer in one line.".to_owned(),
    };
    let workspace = BotManagedWorkspaceResolution {
        bot_id: "bot-1".to_owned(),
        workspace_id: "8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        home_path: "/bots/bot-1".to_owned(),
    };
    ChatPromptBot { definition, workspace, file_authority: BotWorkspacePromptAuthority::FullMac { bot_home: true } }
}

struct StaticMemory(Vec<MemoryFact>);

impl MemoryFactsPort for StaticMemory {
    fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        Ok(self.0.clone())
    }
}

/// ts: an ordinary chat sends its base prompt unchanged and reports no Bot instructions
#[test]
fn an_ordinary_chat_sends_its_base_prompt_unchanged_and_reports_no_bot_instructions() {
    let assembly = assemble(None, None, Vec::new(), true);
    assert_eq!(assembly.system_prompt, BASE_PROMPT);
    assert_eq!(assembly.prompt_sections.bot_instructions, "");
}

/// ts: a Bot chat adds the runtime contract after the base prompt and reports it as Bot instructions
#[test]
fn a_bot_chat_adds_the_runtime_contract_after_the_base_prompt_and_reports_it_as_bot_instructions() {
    let bot = bot_chat();
    let home = bot.workspace.home_path.clone();
    let assembly = assemble(None, Some(bot), Vec::new(), true);
    assert!(assembly.system_prompt.starts_with(BASE_PROMPT), "the host policy stays first");
    assert!(assembly.system_prompt.contains("Answer in one line."), "the persona reaches the prompt");
    assert!(assembly.system_prompt.contains(&home), "the managed home reaches the prompt");
    assert!(assembly.prompt_sections.bot_instructions.contains("Answer in one line."));
    assert!(
        !assembly.prompt_sections.bot_instructions.contains(BASE_PROMPT),
        "the host policy is not counted as Bot instructions"
    );
}

/// ts: the memory extension's facts reach the prompt and are reported as the memory section
#[test]
fn the_memory_extensions_facts_reach_the_prompt_and_are_reported_as_the_memory_section() {
    let scope = MemoryScope::Workspace("workspace-1".to_owned());
    let fact = MemoryFact { id: "m1".to_owned(), text: JsString::from("Uses pnpm."), updated_at: 1.0 };
    let store: Arc<dyn MemoryFactsPort> = Arc::new(StaticMemory(vec![fact]));
    let ext = create_memory_extension(store, &scope).unwrap();
    let assembly = assemble(None, None, vec![ext], true);
    assert!(assembly.prompt_sections.memory.contains("Uses pnpm."));
    assert!(assembly.system_prompt.contains("Uses pnpm."));
    assert_eq!(assemble(None, None, Vec::new(), true).prompt_sections.memory, "");
}

/// ts: with codemode, rarely used tools are held back until the chat loads them, and then stay declared
#[test]
fn with_codemode_rarely_used_tools_are_held_back_until_the_chat_loads_them_and_then_stay_declared() {
    let assembly = assemble(Some(with_codemode()), None, Vec::new(), true);
    let fresh = names(&assembly.tools_for(&[], &[], &[]));
    assert!(fresh.contains(&LOAD_TOOLS_TOOL_NAME.to_owned()));
    assert!(!fresh.contains(&"classify".to_owned()));
    assert!(fresh.contains(&"read_file".to_owned()));

    let mut args = Object::new();
    args.insert("names", json!(["classify"]));
    let mut msg = AssistantMessage::pending(&aiden_agent_core::unknown_model(), 1.0);
    msg.content = vec![Content::ToolCall(ToolCall {
        id: "call-1".to_owned(),
        name: LOAD_TOOLS_TOOL_NAME.to_owned(),
        arguments: args,
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })];
    msg.stop_reason = StopReason::ToolUse;
    let loaded = vec![AgentMessage::Assistant(msg)];
    let later = names(&assembly.tools_for(&loaded, &[], &[]));
    assert!(later.contains(&"classify".to_owned()), "a loaded tool is declared from the start of the next run");
    assert_eq!(&later[..fresh.len()], &fresh[..], "loaded tools are appended, so the earlier list is a prefix");
}

/// ts: a chat that may not use on-demand tools declares every admitted tool and no loader
#[test]
fn a_chat_that_may_not_use_on_demand_tools_declares_every_admitted_tool_and_no_loader() {
    let assembly = assemble(Some(with_codemode()), None, Vec::new(), false);
    let declared = names(&assembly.tools_for(&[], &[], &[]));
    assert!(declared.contains(&"classify".to_owned()));
    assert!(!declared.contains(&LOAD_TOOLS_TOOL_NAME.to_owned()));
    assert!(assembly.on_demand_tools.is_none());
}

/// ts: a Bot chat declares every tool up front even when on-demand tools are allowed
#[test]
fn a_bot_chat_declares_every_tool_up_front_even_when_on_demand_tools_are_allowed() {
    let assembly = assemble(Some(with_codemode()), Some(bot_chat()), Vec::new(), true);
    let declared = names(&assembly.tools_for(&[], &[], &[]));
    assert!(declared.contains(&"classify".to_owned()));
    assert!(!declared.contains(&LOAD_TOOLS_TOOL_NAME.to_owned()));
}

/// ts: a Bot's scoped file authority names its approved folders in the prompt
#[test]
fn a_bots_scoped_file_authority_names_its_approved_folders_in_the_prompt() {
    let mut scoped_bot = bot_chat();
    scoped_bot.file_authority =
        BotWorkspacePromptAuthority::Scoped { bot_home: false, approved_roots: vec!["/Users/me/Receipts".to_owned()] };
    let scoped = assemble(None, Some(scoped_bot), Vec::new(), true);
    assert!(scoped.system_prompt.contains("/Users/me/Receipts"));
    assert!(!assemble(None, Some(bot_chat()), Vec::new(), true).system_prompt.contains("/Users/me/Receipts"));
}

/// ts: without codemode nothing is held back
#[test]
fn without_codemode_nothing_is_held_back() {
    let mut tools = everyday();
    tools.push(DummyTool::admitted("classify"));
    let declared = names(&assemble(Some(tools), None, Vec::new(), true).tools_for(&[], &[], &[]));
    assert!(declared.contains(&"classify".to_owned()));
    assert!(!declared.contains(&LOAD_TOOLS_TOOL_NAME.to_owned()));
}

/// ts: a chat that can follow pull requests is told to follow one when it sees work through
#[test]
fn a_chat_that_can_follow_pull_requests_is_told_to_follow_one_when_it_sees_work_through() {
    let base = |permission: ChatSystemPromptPermission, tools: &[&str]| {
        build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput {
            folder_path: Some("/workspace/project".to_owned()),
            branch: Some("main".to_owned()),
            permission: Some(permission),
            skill_snapshot: None,
            tool_names: tools.iter().map(|s| (*s).to_owned()).collect(),
            no_workspace: false,
        })
        .system_prompt
    };
    for permission in [ChatSystemPromptPermission::Full, ChatSystemPromptPermission::Ask] {
        let prompt = base(permission, &["read_file", "follow_pull_request"]);
        // `/see through or merge work .* call follow_pull_request/u`: both on one line, in that order.
        assert!(
            prompt.lines().any(|line| line
                .find("see through or merge work ")
                .is_some_and(|at| line[at..].contains(" call follow_pull_request"))),
            "{prompt}"
        );
    }
    assert!(!base(ChatSystemPromptPermission::Full, &["read_file"]).contains("follow_pull_request"));
    assert!(
        !base(ChatSystemPromptPermission::ReadOnly, &["read_file", "follow_pull_request"])
            .contains("follow_pull_request")
    );
}

/// v0.75: with codemode and on-demand tools enabled, deferred extensions with load notes omit eager systemPrompt
#[test]
fn a_held_back_extension_with_load_notes_is_left_out_of_the_prompt() {
    const GUIDANCE: &str = "Use todo for at least three distinct, verifiable checkpoints.";
    let extension = |tools: Vec<AdmittedTool>| {
        let mut extension = PromptExtension::new("aiden.rpiv.todo");
        extension.system_prompt = Some(GUIDANCE.to_owned());
        extension.tools = tools;
        extension
    };
    let note =
        || OnDemandLoadNote { key: "guidance".to_owned(), heading: None, text: Arc::new(|| GUIDANCE.to_owned()) };
    let todo = || declare_on_demand_load_notes(DummyTool::admitted("todo"), vec![note()]);
    let tools = |more: &[&str]| {
        let names = ["read_file", "list_files", "codemode"].iter().chain(more);
        names.map(|name| DummyTool::admitted(name)).collect::<Vec<_>>()
    };
    let declared = |assembly: &ChatPromptAssembly| names(&assembly.tools_for(&[], &[], &[]));

    let held = assemble(Some(tools(&[])), None, vec![extension(vec![todo()])], true);
    assert!(!declared(&held).contains(&"todo".to_owned()));
    assert!(declared(&held).contains(&LOAD_TOOLS_TOOL_NAME.to_owned()));
    assert_eq!(held.system_prompt, BASE_PROMPT, "the guidance comes with the load");

    // Everywhere else it is in the prompt: no on-demand tools, a loader of its own, a tool that is
    // declared from the start, or guidance that no load would bring.
    let plain = assemble(Some(tools(&[])), None, vec![extension(vec![todo()])], false);
    assert!(declared(&plain).contains(&"todo".to_owned()));
    let own_loader = assemble(Some(tools(&[LOAD_TOOLS_TOOL_NAME])), None, vec![extension(vec![todo()])], true);
    assert!(own_loader.on_demand_tools.is_none());
    assert!(declared(&own_loader).contains(&"todo".to_owned()));
    let mixed = assemble(Some(tools(&[])), None, vec![extension(vec![todo(), DummyTool::admitted("board")])], true);
    let no_note = assemble(Some(tools(&[])), None, vec![extension(vec![DummyTool::admitted("todo")])], true);
    for told in [plain, own_loader, mixed, no_note] {
        assert!(told.system_prompt.contains(GUIDANCE), "{}", told.system_prompt);
    }
}

/// Only a chat that can save memory is told when to, and it is told before the facts, which may change.
#[test]
fn a_chat_that_can_save_memory_is_told_to_ahead_of_the_facts() {
    let scope = MemoryScope::Workspace("workspace-1".to_owned());
    let fact = MemoryFact { id: "m1".to_owned(), text: JsString::from("Uses pnpm."), updated_at: 1.0 };
    let prompt = |tools: &[&str]| {
        let store: Arc<dyn MemoryFactsPort> = Arc::new(StaticMemory(vec![fact.clone()]));
        let tools: Vec<_> = tools.iter().map(|name| DummyTool::admitted(name)).collect();
        let memory = with_memory_guidance(
            create_memory_extension(store, &scope).unwrap(),
            saves_memory(tools.iter().map(AdmittedTool::name)),
        );
        assemble(Some(tools), None, vec![memory], true)
    };
    let saves = prompt(&["read_file", "codemode", "remember_fact", "forget_fact"]);
    assert!(!names(&saves.tools_for(&[], &[], &[])).contains(&"remember_fact".to_owned()), "held back");
    let told = format!("{BASE_PROMPT}\n\n{}\n\n<volatile_memory", aiden_memory::context::MEMORY_SYSTEM_PROMPT);
    assert!(saves.system_prompt.starts_with(&told), "{}", saves.system_prompt);
    let head = saves.stable_head.expect("the facts are the only tail");
    assert!(head.contains("remember_fact"), "the guidance belongs to the cached start");
    assert!(!prompt(&["read_file", "codemode"]).system_prompt.contains("remember_fact"), "it cannot save");
}

/// v0.75: desktop workspace base prompt places global static guidance before workspace folder and branch
#[test]
fn what_every_workspace_shares_comes_before_its_folder_and_branch() {
    let base = |folder: &str, branch: &str| {
        build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput {
            folder_path: Some(folder.to_owned()),
            branch: Some(branch.to_owned()),
            permission: Some(ChatSystemPromptPermission::Full),
            skill_snapshot: None,
            tool_names: vec!["read_file".to_owned()],
            no_workspace: false,
        })
        .system_prompt
    };
    let (alpha, beta) = (base("/workspace/alpha", "feat-a"), base("/workspace/beta", "feat-b"));
    let folder = alpha.find("You are working inside the folder:").expect("the folder");
    assert!(folder > 200);
    assert_eq!(alpha[..folder], beta[..folder]);
    assert_eq!(
        &alpha[folder..],
        "You are working inside the folder: /workspace/alpha. It is a git repository on branch `feat-a`."
    );
}
