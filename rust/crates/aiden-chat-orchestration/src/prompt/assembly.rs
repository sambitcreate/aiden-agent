//! Chat prompt assembly (`main/services/chat-prompt-assembly.ts`,
//! `main/services/pi-agent-runtime-harness.ts` contribution resolution,
//! `renderer/shared/custom-model-options.ts` tool policy).

use std::collections::HashSet;
use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_generation_core::contracts::{MemoryFactsPort, MemoryScope, PortError};
use aiden_generation_core::prompt_cache::stable_head_of;

use super::memory_ext::{MEMORY_EXTENSION_ID, create_memory_extension, saves_memory, with_memory_guidance};
use super::on_demand::{
    AdmittedTool, OnDemandTools, create_on_demand_tools, default_on_demand_tool_names, has_on_demand_load_notes,
    is_codemode_callable, partition_codemode_tools,
};
use super::system::{
    BotDefinition, BotManagedWorkspaceResolution, BotWorkspacePromptAuthority, ChatSystemPromptPermission,
    PromptSkillResource, SkillRegistrySnapshot, build_system_prompt_with_sections, format_skills_for_system_prompt,
    with_bot_runtime_instructions,
};

/// Approved-facts reader callback for memory extensions.
pub type ApprovedFactsReader = Arc<dyn Fn() -> Result<Vec<String>, PortError> + Send + Sync>;

/// One runtime extension's static/volatile prompt and tool contributions.
#[derive(Clone)]
pub struct PromptExtension {
    /// Stable extension id.
    pub id: String,
    /// Static prompt contribution (cache-stable).
    pub system_prompt: Option<String>,
    /// Bounded per-turn data appended after every cache-stable block (volatile tail).
    pub volatile_system_prompt: Option<String>,
    /// Contributed tools.
    pub tools: Vec<AdmittedTool>,
    /// Contributed skills.
    pub skills: Vec<PromptSkillResource>,
    /// Optional approved-facts reader (set by [`create_memory_extension`]).
    pub approved_facts_reader: Option<ApprovedFactsReader>,
}

impl PromptExtension {
    /// Convenience constructor for a plain extension with static/volatile prompt or tools.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            system_prompt: None,
            volatile_system_prompt: None,
            tools: Vec::new(),
            skills: Vec::new(),
            approved_facts_reader: None,
        }
    }
}

/// Custom model options affecting prompt/tool assembly (`CustomModelOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptModelOptions {
    /// `toolCall`: `Some(false)` strips all tools.
    pub tool_call: Option<bool>,
}

impl PromptModelOptions {
    /// The options the person saved for the turn's `model`, where one of them changes the prompt.
    pub fn saved(models: &dyn crate::model_catalog::ModelCatalog, model: &aiden_pi_ai::Model) -> Option<Self> {
        models.tool_calling_off(&model.provider, &model.id).then_some(Self { tool_call: Some(false) })
    }

    /// Tool calling is off for the model.
    pub fn tools_off(&self) -> bool {
        self.tool_call == Some(false)
    }
}

/// Input to [`build_workspace_chat_base_prompt`].
#[derive(Debug, Clone, Default)]
pub struct WorkspaceChatBasePromptInput {
    /// Workspace folder path.
    pub folder_path: Option<String>,
    /// Git branch, if inside a git repository.
    pub branch: Option<String>,
    /// Workspace permission mode.
    pub permission: Option<ChatSystemPromptPermission>,
    /// Skill snapshot, if any.
    pub skill_snapshot: Option<SkillRegistrySnapshot>,
    /// Admitted tool names (including runtime extension tools).
    pub tool_names: Vec<String>,
    /// Whether this is a "No workspace" private chat folder.
    pub no_workspace: bool,
}

/// Output of [`build_workspace_chat_base_prompt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChatBasePrompt {
    /// Base system prompt.
    pub system_prompt: String,
    /// Skills listing suffix inside `system_prompt`, when present.
    pub skills: Option<String>,
}

/// `buildWorkspaceChatBasePrompt(input)`.
pub fn build_workspace_chat_base_prompt(input: &WorkspaceChatBasePromptInput) -> WorkspaceChatBasePrompt {
    let tool_names: HashSet<String> = input.tool_names.iter().cloned().collect();
    let permission = input.permission.unwrap_or(ChatSystemPromptPermission::Ask);
    let result = build_system_prompt_with_sections(
        input.folder_path.as_deref(),
        input.branch.as_deref(),
        permission,
        tool_names.contains("subagent"),
        true,
        input.skill_snapshot.as_ref(),
        Some(&tool_names),
        input.no_workspace,
    );
    WorkspaceChatBasePrompt { system_prompt: result.system_prompt, skills: result.skills_section }
}

/// What a Bot chat's runtime contract is built from (`ChatPromptBot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPromptBot {
    /// Bot definition.
    pub definition: BotDefinition,
    /// Managed workspace binding.
    pub workspace: BotManagedWorkspaceResolution,
    /// File authority.
    pub file_authority: BotWorkspacePromptAuthority,
}

/// Input to [`assemble_chat_prompt`].
#[derive(Clone)]
pub struct ChatPromptAssemblyInput {
    /// The mode's base prompt.
    pub base_prompt: String,
    /// The skills listing inside `base_prompt`, for the context meter.
    pub base_skills: Option<String>,
    /// Set for a Bot chat: runtime contract follows `base_prompt`, and tools stay declared up front.
    pub bot: Option<ChatPromptBot>,
    /// Admitted tools before extension contributions.
    pub tools: Vec<AdmittedTool>,
    /// Base skills resources.
    pub base_skill_resources: Vec<PromptSkillResource>,
    /// Extensions.
    pub extensions: Vec<PromptExtension>,
    /// Revision number.
    pub extension_revision: u64,
    /// Optional model options.
    pub model_options: Option<PromptModelOptions>,
    /// Workspace chats with codemode declare rarely used tools only once loaded. Ignored for a Bot chat.
    pub allow_on_demand_tools: bool,
}

/// Resolved contribution snapshot (`PiRuntimeContributionSnapshot`).
#[derive(Clone)]
pub struct RuntimeContributionSnapshot {
    /// Revision.
    pub revision: u64,
    /// Extensions snapshot.
    pub extensions: Vec<PromptExtension>,
    /// Composed system prompt: `[base, ...ext.system_prompt, skills, ...ext.volatile_system_prompt]`.
    pub system_prompt: String,
    /// Composed tools (after model policy).
    pub tools: Vec<AdmittedTool>,
    /// Composed skills resources.
    pub skills: Vec<PromptSkillResource>,
}

/// What each prompt part adds (`promptSections`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptSectionsBreakdown {
    /// Skills text.
    pub skills: String,
    /// Memory volatile section text (trimmed).
    pub memory: String,
    /// Bot runtime instructions added past `base_prompt`.
    pub bot_instructions: String,
}

/// Assembled chat prompt and tool partitions (`ChatPromptAssembly`).
#[derive(Clone)]
pub struct ChatPromptAssembly {
    /// Original `base_prompt`.
    pub base_prompt: String,
    /// `base_prompt` plus Bot contract, before extension contributions.
    pub bot_prompt: String,
    /// Extension contributions with model tool policy applied.
    pub contributions: RuntimeContributionSnapshot,
    /// Final system prompt carried by the transcript head.
    pub system_prompt: String,
    /// `system_prompt` before its frozen-state tail (memory/canvas); `None` when there is no tail.
    pub stable_head: Option<String>,
    /// Breakdown for the context meter.
    pub prompt_sections: PromptSectionsBreakdown,
    /// Tools declared to the provider before on-demand deferral.
    pub declared: Vec<AdmittedTool>,
    /// MCP tools deferred behind `codemode`.
    pub deferred_tools: Vec<AdmittedTool>,
    /// On-demand tool controller, when enabled.
    pub on_demand_tools: Option<OnDemandTools>,
    /// Held-back tools still callable via `codemode`.
    pub on_demand_callable: Vec<AdmittedTool>,
    /// Tools declared at the transcript head (fixed for the chat).
    pub head_tools: Vec<AdmittedTool>,
}

impl ChatPromptAssembly {
    /// Tools a run over `history` can execute (`assembly.toolsFor(...)`).
    pub fn tools_for(
        &self,
        history: &[AgentMessage],
        preload: &[String],
        declared_before: &[String],
    ) -> Vec<AdmittedTool> {
        match &self.on_demand_tools {
            Some(od) => od.initial_tools(history, preload, declared_before),
            None => self.declared.clone(),
        }
    }
}

/// `extensionSkillsPrompt(extensions)`.
pub fn extension_skills_prompt(extensions: &[PromptExtension]) -> String {
    let skills: Vec<PromptSkillResource> = extensions.iter().flat_map(|e| e.skills.iter().cloned()).collect();
    format_skills_for_system_prompt(&skills)
}

/// `extensionVolatileSystemPrompt(extensions)`: frozen-state tail appended LAST after every cache-stable part.
pub fn extension_volatile_system_prompt(extensions: &[PromptExtension]) -> String {
    extensions
        .iter()
        .filter_map(|e| e.volatile_system_prompt.as_deref().map(str::trim))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn compose_system_prompt(base_prompt: &str, extensions: &[PromptExtension]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !base_prompt.is_empty() {
        parts.push(base_prompt.to_owned());
    }
    for ext in extensions {
        if let Some(sys) = ext.system_prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(sys.to_owned());
        }
    }
    let skills = extension_skills_prompt(extensions);
    if !skills.is_empty() {
        parts.push(skills);
    }
    let volatile = extension_volatile_system_prompt(extensions);
    if !volatile.is_empty() {
        parts.push(volatile);
    }
    parts.join("\n\n")
}

/// `resolvePiAgentRuntimeContributionSnapshot`.
pub fn resolve_contribution_snapshot(
    base_prompt: &str,
    base_tools: &[AdmittedTool],
    base_skills: &[PromptSkillResource],
    extensions: &[PromptExtension],
    revision: u64,
) -> Result<RuntimeContributionSnapshot, String> {
    let mut ext_ids = HashSet::new();
    let mut tools = base_tools.to_vec();
    let mut skills = base_skills.to_vec();
    for ext in extensions {
        let id = ext.id.trim();
        if id.is_empty() || !ext_ids.insert(id.to_owned()) {
            return Err(format!("Pi runtime extension id is missing or duplicated: {}.", ext.id));
        }
        tools.extend(ext.tools.iter().cloned());
        skills.extend(ext.skills.iter().cloned());
    }
    let mut tool_names = HashSet::new();
    for tool in &tools {
        let name = tool.name().trim();
        if name.is_empty() || !tool_names.insert(name.to_owned()) {
            return Err(format!("Pi runtime tool name is missing or duplicated: {}.", tool.name()));
        }
    }
    let mut skill_names = HashSet::new();
    for skill in &skills {
        if skill.name.trim().is_empty() || !skill_names.insert(skill.name.clone()) {
            return Err(format!("Pi runtime skill name is missing or duplicated: {}.", skill.name));
        }
    }
    Ok(RuntimeContributionSnapshot {
        revision,
        extensions: extensions.to_vec(),
        system_prompt: compose_system_prompt(base_prompt, extensions),
        tools,
        skills,
    })
}

/// Whether an extension's prompt comes with the `load_tools` answer instead: every tool it brings is held
/// back and carries its guidance as load notes.
fn guidance_waits_for_load(tools: &[AdmittedTool], held: &[AdmittedTool]) -> bool {
    !tools.is_empty()
        && tools
            .iter()
            .all(|tool| has_on_demand_load_notes(tool) && held.iter().any(|entry| entry.name() == tool.name()))
}

/// `assembleChatPrompt(input)`.
pub fn assemble_chat_prompt(input: &ChatPromptAssemblyInput) -> Result<ChatPromptAssembly, String> {
    let bot_prompt = match &input.bot {
        Some(bot) => {
            with_bot_runtime_instructions(&input.base_prompt, &bot.definition, &bot.workspace, &bot.file_authority)?
        }
        None => input.base_prompt.clone(),
    };
    let mut resolved = resolve_contribution_snapshot(
        &bot_prompt,
        &input.tools,
        &input.base_skill_resources,
        &input.extensions,
        input.extension_revision,
    )?;
    let tools_off = input.model_options.as_ref().is_some_and(PromptModelOptions::tools_off);
    let (declared, deferred_tools) = partition_codemode_tools(if tools_off { &[] } else { &resolved.tools });
    let on_demand_tools =
        if input.bot.is_none() && input.allow_on_demand_tools && declared.iter().any(|t| t.name() == "codemode") {
            create_on_demand_tools(&declared, &default_on_demand_tool_names())
        } else {
            None
        };
    // Guidance that `load_tools` answers with is left out of the prompt until then.
    if let Some(held) = &on_demand_tools {
        for extension in &mut resolved.extensions {
            if guidance_waits_for_load(&extension.tools, &held.on_demand) {
                extension.system_prompt = None;
            }
        }
        resolved.system_prompt = compose_system_prompt(&bot_prompt, &resolved.extensions);
    }
    let mut contributions = resolved.clone();
    if tools_off {
        contributions.tools.clear();
    }

    let memory_section = resolved
        .extensions
        .iter()
        .find(|e| e.id == MEMORY_EXTENSION_ID)
        .and_then(|e| e.volatile_system_prompt.as_deref())
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let prompt_sections = PromptSectionsBreakdown {
        skills: format!(
            "{}{}",
            input.base_skills.as_deref().unwrap_or(""),
            extension_skills_prompt(&resolved.extensions)
        ),
        memory: memory_section,
        bot_instructions: bot_prompt[input.base_prompt.len()..].to_owned(),
    };

    let on_demand_callable = on_demand_tools
        .as_ref()
        .map(|od| od.on_demand.iter().filter(|t| is_codemode_callable(t)).cloned().collect())
        .unwrap_or_default();
    let head_tools = match &on_demand_tools {
        Some(od) => od.head_tools.clone(),
        None => declared.clone(),
    };
    let volatile_tail = extension_volatile_system_prompt(&contributions.extensions);
    let stable_head = stable_head_of(&contributions.system_prompt, &volatile_tail);

    Ok(ChatPromptAssembly {
        base_prompt: input.base_prompt.clone(),
        bot_prompt,
        system_prompt: contributions.system_prompt.clone(),
        contributions,
        stable_head,
        prompt_sections,
        declared,
        deferred_tools,
        on_demand_tools,
        on_demand_callable,
        head_tools,
    })
}

/// Wave-2 convenience: builds a workspace chat's system prompt and tools together with durable
/// workspace memory from [`MemoryFactsPort`], keeping the volatile memory block LAST so
/// `stable_head` marks the Anthropic/Bedrock cache boundary right before it.
pub fn assemble_workspace_prompt_with_memory(
    base_input: &WorkspaceChatBasePromptInput,
    tools: Vec<AdmittedTool>,
    memory: Option<(Arc<dyn MemoryFactsPort>, &MemoryScope)>,
    extra_extensions: Vec<PromptExtension>,
    model_options: Option<PromptModelOptions>,
    allow_on_demand_tools: bool,
) -> Result<ChatPromptAssembly, String> {
    let mut extensions = extra_extensions;
    if let Some((port, scope)) = memory {
        let mem_ext = create_memory_extension(port, scope).map_err(|e| e.to_string())?;
        let tools_off = model_options.as_ref().is_some_and(PromptModelOptions::tools_off);
        extensions
            .push(with_memory_guidance(mem_ext, !tools_off && saves_memory(tools.iter().map(AdmittedTool::name))));
    }
    let mut base_tool_names: Vec<String> = tools.iter().map(|t| t.name().to_owned()).collect();
    for ext in &extensions {
        for t in &ext.tools {
            base_tool_names.push(t.name().to_owned());
        }
    }
    if model_options.as_ref().is_some_and(PromptModelOptions::tools_off) {
        base_tool_names.clear();
    }
    let mut base_input_with_tools = base_input.clone();
    base_input_with_tools.tool_names = base_tool_names;
    let base = build_workspace_chat_base_prompt(&base_input_with_tools);
    assemble_chat_prompt(&ChatPromptAssemblyInput {
        base_prompt: base.system_prompt,
        base_skills: base.skills,
        bot: None,
        tools,
        base_skill_resources: Vec::new(),
        extensions,
        extension_revision: 0,
        model_options,
        allow_on_demand_tools,
    })
}
