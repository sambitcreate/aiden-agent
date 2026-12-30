//! port-of: main/services/computer-use/computer-use-tool.test.ts
//!
//! The one case of that file that reads the chat's system prompt; the others are in
//! aiden-computer-use.

use std::sync::Arc;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_chat_orchestration::prompt::{
    AdmittedTool, COMPUTER_USE_AGENT_GUIDANCE, ChatSystemPromptPermission, WorkspaceChatBasePromptInput,
    WorkspaceHeadTurn, assemble_workspace_prompt_with_memory, build_system_prompt, plan_workspace_prompt_head,
};
use aiden_json::{Object, Value, json};
use async_trait::async_trait;

struct Named(&'static str, Value);

#[async_trait]
impl AgentTool for Named {
    fn name(&self) -> &str {
        self.0
    }
    fn label(&self) -> &str {
        self.0
    }
    fn description(&self) -> &str {
        "A tool."
    }
    fn parameters(&self) -> &Value {
        &self.1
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

fn admitted(names: &[&'static str]) -> Vec<AdmittedTool> {
    names
        .iter()
        .map(|name| AdmittedTool::new(Arc::new(Named(name, json!({ "type": "object", "properties": {} })))))
        .collect()
}

/// A normal turn's prompt, with its head frozen in the journal.
fn planned(folder: Option<&str>, tools: &[&'static str]) -> String {
    plan_workspace_prompt_head(WorkspaceHeadTurn {
        folder_path: folder.map(str::to_owned),
        branch: None,
        permission: ChatSystemPromptPermission::Ask,
        skill_snapshot: None,
        no_workspace: false,
        tools: admitted(tools),
        memory: None,
        saves_memory: false,
        extra_extensions: Vec::new(),
        model_options: None,
        allow_on_demand_tools: true,
        journal: &[],
        journaled: true,
        prompt: true,
    })
    .expect("the head assembles")
    .system_prompt
}

/// The prompt of a turn whose head cannot be planned, which is also the one the context meter reads.
fn assembled(folder: Option<&str>, tools: &[&'static str]) -> String {
    let base = WorkspaceChatBasePromptInput { folder_path: folder.map(str::to_owned), ..Default::default() };
    assemble_workspace_prompt_with_memory(&base, admitted(tools), None, Vec::new(), None, true)
        .expect("the prompt assembles")
        .system_prompt
}

/// `build_system_prompt` with the offered tools, as main's test calls it.
fn built(folder: Option<&str>, tools: &[&'static str]) -> String {
    let names = tools.iter().map(|name| (*name).to_owned()).collect();
    build_system_prompt(folder, None, ChatSystemPromptPermission::Ask, false, true, None, Some(&names), false)
}

/// ts: the system prompt carries Computer Use guidance only when the tool is offered
#[test]
fn the_system_prompt_carries_computer_use_guidance_only_when_the_tool_is_offered() {
    for prompt_of in [built, planned, assembled] {
        for folder in [None, Some("/workspace/project")] {
            let without = prompt_of(folder, &["shell"]);
            assert!(!without.contains("computer_use") && !without.contains("cua-driver"), "{without}");
            for tools in [&["computer_use", "shell"][..], &["computer_use"][..]] {
                let prompt = prompt_of(folder, tools);
                assert_eq!(prompt.matches(COMPUTER_USE_AGENT_GUIDANCE).count(), 1);
                assert_eq!(prompt.matches("For native macOS apps use computer_use").count(), 1, "one version only");
                states_the_driver_rules(&prompt);
            }
        }
    }
}

#[track_caller]
fn states_the_driver_rules(prompt: &str) {
    let guidance = prompt[prompt.find("computer_use").expect("guidance")..].to_lowercase();
    // The rules the controller depends on (recapture, verify, untrusted content), then the driver
    // behavior the model must plan around.
    for phrase in [
        "latest capture",
        "verify",
        "untrusted",
        "changes_only read never carries or keeps element numbers",
        "take a full capture before acting by number",
        "closed menus do not appear in captures",
        "never contain line breaks or tabs",
        "for any action, use delivery_mode foreground only after a foreground_required error",
    ] {
        assert!(guidance.contains(phrase), "missing: {phrase}");
    }
    // A code and its advice in one clause (`/code[^.;]*advice/`).
    for (code, advice) in [
        ("write_not_applied", "another route"),
        ("select_menu_would_raise_window", "use set_value"),
        ("screen_locked", "wait for the user to unlock"),
        ("drag_released", "capture and check"),
        ("parent axrow", "parent_index"),
        ("security_prompt_protected", "do not click or work around it"),
    ] {
        let stated =
            guidance.split(['.', ';']).any(|clause| clause.find(code).is_some_and(|at| clause[at..].contains(advice)));
        assert!(stated, "missing: {code} ... {advice}");
    }
}
