//! One turn's frozen chat head, planned before its prompt is assembled
//! (`main/services/chat-frozen-state.ts` as `llm-client.ts` and `chat-prompt-assembly.ts` use it).
//!
//! A workspace chat states its branch, approval mode, always-on memory and design canvas in the
//! system prompt at the head, and journals that state with the prompt (`aiden.chat-head-state.v1`).
//! A later change does not rewrite system; it goes to the model as a `<state_update>` right after
//! the next prompt. This module builds both in one place so the head's bytes and the journal's
//! record come from the same extension snapshot:
//!
//! 1. the turn's extensions (memory block from [`MemoryFactsPort`]) and base prompt,
//! 2. `current` = branch, permission and the extensions' memory/canvas volatile text
//!    (`extensionChatState`) with approved facts read for a fact the always-on cap pushed out
//!    (`withApprovedMemoryFacts`),
//! 3. `planChatTurnState(journaledChatState(branch), current, prompt)`,
//! 4. assembly with the head's branch, permission, memory and canvas (`withHeadChatState`).

use std::sync::Arc;

use aiden_agent_runtime::SessionEntry;
use aiden_generation_core::contracts::{MemoryFactsPort, MemoryScope};
use aiden_json::{Object, Value};

use super::assembly::{
    ChatPromptAssemblyInput, PromptExtension, PromptModelOptions, WorkspaceChatBasePromptInput, assemble_chat_prompt,
    build_workspace_chat_base_prompt,
};
use super::frozen_state::{
    ChatTurnState, chat_head_journaling, extension_chat_state, journaled_chat_state, plan_chat_turn_state,
    with_approved_memory_facts, with_head_chat_state,
};
use super::memory_ext::{create_memory_extension, with_memory_guidance};
use super::on_demand::AdmittedTool;
use super::system::{ChatSystemPromptPermission, SkillRegistrySnapshot};

/// The git branch of a workspace folder (`generationGitContext(folderPath).branch`): the branch,
/// or the short detached commit; `None` outside a repository or when the lookup fails. A host
/// calls it only for a turn with folder access (`permission !== "none"`), and the chat head
/// freezes the value, so a later checkout reaches the model as a `<state_update>`.
pub type GitBranchLookup = Arc<dyn Fn(&std::path::Path) -> Option<String> + Send + Sync>;

/// `git.branch ?? null` for one turn: looked up only when the turn may read the folder.
pub fn turn_git_branch(
    lookup: Option<&GitBranchLookup>,
    folder_path: Option<&str>,
    permission: ChatSystemPromptPermission,
) -> Option<String> {
    if permission == ChatSystemPromptPermission::None {
        return None;
    }
    let folder = folder_path.filter(|folder| !folder.is_empty())?;
    lookup.and_then(|lookup| lookup(std::path::Path::new(folder)))
}

/// A planned turn prompt: what system states, what the journal must record, and the state the
/// model is about to be told (`ChatTurnStatePlan` plus the assembled bytes).
#[derive(Debug, Clone)]
pub struct PromptHeadPlan {
    /// The assembled system prompt with the head's branch, permission, memory and canvas.
    pub system_prompt: String,
    /// Context-meter breakdown (`skills`, `memory`, `bot-instructions`), never `SystemMessage.sections`.
    pub meter_sections: Option<Object>,
    /// `assembly.stable_head`, for the Anthropic/Bedrock cache breakpoint.
    pub stable_head: Option<String>,
    /// The plan: the head this prompt states and whether it is new.
    pub plan: super::frozen_state::ChatTurnStatePlan,
    /// The live state this turn read (`currentChatState`): request-time messages scrub its facts.
    pub current: ChatTurnState,
    /// `skillsEnabledForTurn`: the turn's context is the journal, so a new head is journaled with
    /// the prompt and an unchanged one is reused. A skills-free projection records no head.
    pub journaled: bool,
}

impl PromptHeadPlan {
    /// The `(custom_type, data)` entry journaled ahead of a prompt when the head is new
    /// (`chatHeadJournaling(plan, { journaled, prompt: true }).withPrompt`).
    pub fn with_prompt_entries(&self) -> Vec<(String, Value)> {
        let (with_prompt, alone) = chat_head_journaling(&self.plan, self.journaled, true);
        debug_assert!(alone.is_empty(), "a prompt turn journals its head with the prompt");
        with_prompt
    }

    /// The `<state_update>` to journal right after this turn's prompt, at the prompt's timestamp.
    pub fn following_messages(&self, prompt_timestamp: f64) -> Vec<aiden_agent_core::AgentMessage> {
        self.plan.build_update(prompt_timestamp).into_iter().collect()
    }
}

/// Everything one workspace turn needs to plan its frozen head.
pub struct WorkspaceHeadTurn<'a> {
    /// The chat's workspace folder.
    pub folder_path: Option<String>,
    /// The git branch the prompt would state (the head's own value after the first turn).
    pub branch: Option<String>,
    /// The approval mode the turn's gate enforces.
    pub permission: ChatSystemPromptPermission,
    /// Agent Skills snapshot.
    pub skill_snapshot: Option<SkillRegistrySnapshot>,
    /// Whether this is a "No workspace" private chat.
    pub no_workspace: bool,
    /// The turn's admitted tools, before the memory extension's.
    pub tools: Vec<AdmittedTool>,
    /// Workspace memory: the facts port and the scope the always-on block states.
    pub memory: Option<(Arc<dyn MemoryFactsPort>, MemoryScope)>,
    /// Whether the turn has the tool that saves memory ([`super::memory_ext::saves_memory`]). `tools`
    /// does not say: they are the chat's, and only an attended turn gets that one.
    pub saves_memory: bool,
    /// The turn's other extensions.
    pub extra_extensions: Vec<PromptExtension>,
    /// Custom model options (`toolCall: false` strips tools).
    pub model_options: Option<PromptModelOptions>,
    /// Workspace chats with codemode declare rarely used tools only once loaded.
    pub allow_on_demand_tools: bool,
    /// The journal branch this turn reads (`piSession.getBranch()`).
    pub journal: &'a [SessionEntry],
    /// `skillsEnabledForTurn`.
    pub journaled: bool,
    /// Whether this turn carries a prompt the update can follow.
    pub prompt: bool,
}

/// Plans one turn's frozen chat head and assembles its prompt (`planChatTurnState` +
/// `withHeadChatState` + `assembleChatPrompt`).
pub fn plan_workspace_prompt_head(turn: WorkspaceHeadTurn<'_>) -> Result<PromptHeadPlan, String> {
    // The turn's extensions exactly as it states them now: the memory extension reads the
    // always-on block, and `extensionChatState` reads the memory and canvas volatile text.
    let mut extensions = turn.extra_extensions;
    if let Some((port, scope)) = &turn.memory {
        let memory = create_memory_extension(Arc::clone(port), scope).map_err(|error| error.to_string())?;
        // A model with Tool calling off gets no tool, so it is told nothing of saving memory.
        let tools_off = turn.model_options.as_ref().is_some_and(PromptModelOptions::tools_off);
        extensions.push(with_memory_guidance(memory, turn.saves_memory && !tools_off));
    }
    let (memory, canvas) = extension_chat_state(&extensions);
    let current = ChatTurnState { branch: turn.branch, permission: turn.permission, memory, approved: None, canvas };
    // A fact the always-on cap pushed out is still approved (not a removal): the store confirms
    // it only when the journal states a fact the block lacks.
    let current = with_approved_memory_facts(current, turn.journal, &extensions);
    // `planChatTurnState({ journaled: skillsEnabled ? journaledChatState(branch) : undefined })`.
    let journaled_state = if turn.journaled { Some(journaled_chat_state(turn.journal)) } else { None };
    let plan = plan_chat_turn_state(journaled_state.as_ref(), &current, turn.prompt);
    // The extensions with their memory and canvas sections as the head states them.
    let frozen = with_head_chat_state(&extensions, &plan.head.memory, &plan.head.canvas);
    let mut tool_names: Vec<String> = turn.tools.iter().map(|tool| tool.name().to_owned()).collect();
    for extension in &frozen {
        for tool in &extension.tools {
            tool_names.push(tool.name().to_owned());
        }
    }
    // A model with Tool calling off gets no tool, so its prompt speaks of none.
    if turn.model_options.as_ref().is_some_and(PromptModelOptions::tools_off) {
        tool_names.clear();
    }
    let base = build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput {
        folder_path: turn.folder_path,
        branch: plan.head.branch.clone(),
        permission: Some(plan.head.permission),
        skill_snapshot: turn.skill_snapshot,
        tool_names,
        no_workspace: turn.no_workspace,
    });
    let assembly = assemble_chat_prompt(&ChatPromptAssemblyInput {
        base_prompt: base.system_prompt,
        base_skills: base.skills,
        bot: None,
        tools: turn.tools,
        base_skill_resources: Vec::new(),
        extensions: frozen,
        extension_revision: 0,
        model_options: turn.model_options,
        allow_on_demand_tools: turn.allow_on_demand_tools,
    })?;
    let mut meter = Object::new();
    meter.insert("skills", assembly.prompt_sections.skills.clone().into());
    meter.insert("memory", assembly.prompt_sections.memory.clone().into());
    meter.insert("bot-instructions", assembly.prompt_sections.bot_instructions.clone().into());
    Ok(PromptHeadPlan {
        system_prompt: assembly.system_prompt,
        meter_sections: Some(meter),
        stable_head: assembly.stable_head,
        plan,
        current,
        journaled: turn.journaled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn<'a>(journal: &'a [SessionEntry]) -> WorkspaceHeadTurn<'a> {
        WorkspaceHeadTurn {
            folder_path: Some("/tmp/workspace".to_owned()),
            branch: None,
            permission: ChatSystemPromptPermission::Ask,
            skill_snapshot: None,
            no_workspace: false,
            tools: Vec::new(),
            memory: None,
            saves_memory: false,
            extra_extensions: Vec::new(),
            model_options: None,
            allow_on_demand_tools: false,
            journal,
            journaled: true,
            prompt: true,
        }
    }

    #[test]
    fn a_first_turn_records_a_head_with_its_prompt_and_sends_no_update() {
        let plan = plan_workspace_prompt_head(turn(&[])).expect("the first head assembles");
        assert!(plan.plan.reheaded, "the first turn records a head");
        assert!(plan.following_messages(1.0).is_empty(), "the first turn sends no update");
        assert_eq!(plan.with_prompt_entries().len(), 1, "the head rides on the prompt's append");
        assert!(plan.system_prompt.contains("/tmp/workspace"), "{}", plan.system_prompt);
    }

    /// The journal a turn leaves behind: its head entries, then its update (`withPrompt`).
    fn journaled(plan: &PromptHeadPlan, mut branch: Vec<SessionEntry>) -> Vec<SessionEntry> {
        let entry =
            |index: usize, kind| SessionEntry { id: format!("e{index}"), parent_id: None, timestamp: 1.0, kind };
        for (custom_type, data) in plan.with_prompt_entries() {
            let kind = aiden_agent_runtime::EntryKind::Custom { custom_type, data };
            branch.push(entry(branch.len(), kind));
        }
        for message in plan.following_messages(1.0) {
            branch.push(entry(branch.len(), aiden_agent_runtime::EntryKind::Message { message }));
        }
        branch
    }

    #[test]
    fn the_head_freezes_the_git_branch_and_a_checkout_arrives_as_an_update() {
        let first = plan_workspace_prompt_head(WorkspaceHeadTurn { branch: Some("main".to_owned()), ..turn(&[]) })
            .expect("the first head assembles");
        assert!(
            first.system_prompt.contains("It is a git repository on branch `main`."),
            "the head states the branch: {}",
            first.system_prompt
        );
        let branch = journaled(&first, Vec::new());

        // A checkout since the head: system keeps the head's bytes; the change rides the prompt.
        let second =
            plan_workspace_prompt_head(WorkspaceHeadTurn { branch: Some("feature/x".to_owned()), ..turn(&branch) })
                .expect("the second turn assembles");
        assert_eq!(second.system_prompt, first.system_prompt, "a checkout must not rewrite the head");
        assert!(!second.plan.reheaded);
        assert!(second.with_prompt_entries().is_empty(), "an unchanged head is not journaled again");
        let update = second.following_messages(2.0);
        assert_eq!(update.len(), 1, "the checkout is told once");
        let text = aiden_json::to_string(&update[0].to_json());
        assert!(text.contains("Git branch: `feature/x`."), "{text}");

        // Once told, the next turn sends nothing new and still states the head's branch.
        let branch = journaled(&second, branch);
        let third =
            plan_workspace_prompt_head(WorkspaceHeadTurn { branch: Some("feature/x".to_owned()), ..turn(&branch) })
                .expect("the third turn assembles");
        assert_eq!(third.system_prompt, first.system_prompt);
        assert!(third.following_messages(3.0).is_empty(), "the model already knows the branch");
    }

    #[test]
    fn a_turn_without_folder_access_looks_up_no_branch() {
        let lookup: GitBranchLookup = Arc::new(|_| Some("main".to_owned()));
        assert_eq!(
            turn_git_branch(Some(&lookup), Some("/w"), ChatSystemPromptPermission::Ask).as_deref(),
            Some("main")
        );
        assert_eq!(turn_git_branch(Some(&lookup), Some("/w"), ChatSystemPromptPermission::None), None);
        assert_eq!(turn_git_branch(Some(&lookup), None, ChatSystemPromptPermission::Full), None);
        assert_eq!(turn_git_branch(None, Some("/w"), ChatSystemPromptPermission::Full), None);
    }

    #[test]
    fn a_skills_free_turn_records_no_head() {
        let plan = plan_workspace_prompt_head(WorkspaceHeadTurn { journaled: false, ..turn(&[]) })
            .expect("a skills-free projection still assembles");
        assert!(plan.with_prompt_entries().is_empty(), "no journal means no head entry");
        assert!(plan.plan.reheaded, "a projection states the live values");
    }

    #[test]
    fn the_head_states_the_memory_block_once() {
        struct Facts;
        impl aiden_generation_core::contracts::MemoryFactsPort for Facts {
            fn facts(
                &self,
                _scope: &aiden_generation_core::contracts::MemoryScope,
            ) -> Result<Vec<aiden_generation_core::contracts::MemoryFact>, aiden_generation_core::contracts::PortError>
            {
                Ok(vec![aiden_generation_core::contracts::MemoryFact {
                    id: "m1".to_owned(),
                    text: "Prefers tabs.".into(),
                    updated_at: 1.0,
                }])
            }
        }
        let plan = plan_workspace_prompt_head(WorkspaceHeadTurn {
            memory: Some((
                Arc::new(Facts),
                aiden_generation_core::contracts::MemoryScope::Workspace("ws-1".to_owned()),
            )),
            ..turn(&[])
        })
        .expect("the head assembles with memory");
        assert_eq!(plan.system_prompt.matches("Prefers tabs.").count(), 1, "{}", plan.system_prompt);
        assert_eq!(plan.current.memory.matches("Prefers tabs.").count(), 1, "the live state states it too");
    }
}
