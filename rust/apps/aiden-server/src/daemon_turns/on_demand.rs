//! Tools a workspace chat declares only once they are needed (`createCliOnDemandToolsExtension`,
//! `packages/cli/src/daemon-chats.ts`). A turn starts with its coding and connector tools and
//! `load_tools`; the rest is declared from the step after the model loads it and stays declared for
//! the chat. Nothing here grants a tool: a call made without loading first runs like any other.

use std::sync::{Arc, Mutex};

use aiden_agent_core::tool::ToolUpdates;
use aiden_agent_core::validate::validate_tool_arguments;
use aiden_agent_core::{AgentMessage, AgentTool, AgentToolResult, CancelSignal, ToolFailure, tool_declaration};
use aiden_agent_runtime::session::{EntryKind, SessionEntry, SessionPort};
use aiden_chat_orchestration::prompt::{
    AdmittedTool, LOAD_TOOLS_TOOL_NAME, ON_DEMAND_DECLARED_ENTRY, OnDemandLoadNote, OnDemandTools,
    create_on_demand_tools, declare_on_demand_load_notes, declare_on_demand_summary, default_on_demand_tool_names,
    shared_catalog_line,
};
use aiden_compaction::visible_projection::on_demand_declared_of_branch;
use aiden_extensions::advisor::{ADVISOR_TOOL_NAME, ADVISOR_TRANSFER_NOTICE};
use aiden_extensions::rpiv_todo::TODO_TOOL_NAME;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::types::{Message, Tool, ToolCall};
use async_trait::async_trait;

use super::{ToolCallExecution, lock};

/// The `load_tools` lines of the tools that only this server describes this way.
fn catalog_line(name: &str) -> Option<&'static str> {
    match name {
        // main: packages/cli/src/extensions/advisor.ts and artifacts.ts.
        ADVISOR_TOOL_NAME => Some("Second opinion from named model."),
        "render_artifact" => Some("Render HTML/Chart/KaTeX visual."),
        "render_ui" => Some("Render Aiden UI visual."),
        _ => shared_catalog_line(name),
    }
}

/// What the model is told about `advisor` when it loads (`cli-advisor-guidance`).
fn advisor_guidance() -> String {
    format!(
        "An advisor tool is available for one optional second opinion during this response. Never silently choose a reviewer.\n\n\
         Advisor transfer notice: {ADVISOR_TRANSFER_NOTICE}\n\n\
         This surface cannot show the Advisor model chooser. Call advisor only when the latest user request explicitly names both exact reviewer IDs (`providerId` and `modelId`); first state the Advisor transfer notice visibly, then pass both IDs. Otherwise do not call advisor."
    )
}

/// A tool as the turn declares it. The turn itself runs it.
struct Declared(Tool);

#[async_trait]
impl AgentTool for Declared {
    fn name(&self) -> &str {
        &self.0.name
    }
    fn description(&self) -> &str {
        &self.0.description
    }
    fn parameters(&self) -> &Value {
        &self.0.parameters
    }
    fn constrained_sampling(&self) -> Option<Value> {
        self.0.constrained_sampling.clone()
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(ToolFailure(format!("{} is run by its turn.", self.0.name)))
    }
}

fn agent_messages(messages: &[Message]) -> Vec<AgentMessage> {
    messages.iter().map(|message| AgentMessage::from(message.clone())).collect()
}

/// The held-back tools of one turn.
pub(super) struct TurnOnDemand {
    tools: OnDemandTools,
    declared: Mutex<Vec<AdmittedTool>>,
}

impl TurnOnDemand {
    /// Holds back the optional tools in `offered`. `todo_guidance` comes with `todo`; `branch` is the
    /// chat so far, whose loaded and called tools stay declared. `None` when nothing is held back.
    pub(super) fn of_turn(offered: &[Tool], todo_guidance: Option<String>, branch: &[SessionEntry]) -> Option<Self> {
        let admitted: Vec<AdmittedTool> = offered
            .iter()
            .map(|tool| {
                let entry = AdmittedTool::new(Arc::new(Declared(tool.clone())));
                let entry = match catalog_line(&tool.name) {
                    Some(line) => declare_on_demand_summary(entry.clone(), line).unwrap_or(entry),
                    None => entry,
                };
                let (key, text) = match tool.name.as_str() {
                    TODO_TOOL_NAME => ("aiden.rpiv.todo.guidance", todo_guidance.clone()),
                    ADVISOR_TOOL_NAME => ("cli-advisor-guidance", Some(advisor_guidance())),
                    _ => return entry,
                };
                let note = text.map(|text| OnDemandLoadNote {
                    key: key.to_owned(),
                    heading: None,
                    text: Arc::new(move || text.clone()),
                });
                declare_on_demand_load_notes(entry, note.into_iter().collect())
            })
            .collect();
        let tools = create_on_demand_tools(&admitted, &default_on_demand_tool_names())?;
        let said: Vec<AgentMessage> = branch
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::Message { message } => Some(message.clone()),
                _ => None,
            })
            .collect();
        let declared = Mutex::new(tools.initial_tools(&said, &[], &on_demand_declared_of_branch(branch)));
        Some(Self { tools, declared })
    }

    /// The tools the next request declares. Newly loaded ones come last, so that what a provider has
    /// cached of the request stays valid up to them.
    pub(super) fn declared(&self) -> Vec<Tool> {
        lock(&self.declared).iter().map(|entry| tool_declaration(entry.tool.as_ref())).collect()
    }

    /// Answers `load_tools`. `messages` is the chat as the model has it.
    pub(super) async fn answer(&self, call: &ToolCall, messages: &[Message]) -> ToolCallExecution {
        self.tools.see(&agent_messages(messages));
        let loader = &self.tools.loader;
        let arguments = match validate_tool_arguments(LOAD_TOOLS_TOOL_NAME, loader.parameters(), &call.arguments, None)
        {
            Ok(arguments) => arguments,
            Err(error) => return ToolCallExecution::err(error),
        };
        match loader.execute(&call.id, arguments, CancelSignal::new(), ToolUpdates::new()).await {
            Ok(answer) => ToolCallExecution { content: answer.content, ..ToolCallExecution::ok(String::new()) },
            Err(failure) => ToolCallExecution::err(failure.0),
        }
    }

    /// After a load: declares what `messages` loaded or called, and records the list for the chat's
    /// next turns. `None` when nothing was added.
    pub(super) async fn grow(&self, messages: &[Message], session: &dyn SessionPort) -> Option<Vec<Tool>> {
        {
            let mut declared = lock(&self.declared);
            let next = self.tools.prepare(&agent_messages(messages), &declared)?;
            *declared = next;
        }
        let names = self.tools.declared_names();
        // Without the record the next turn still finds the loads in the chat's messages.
        drop(session.append_custom_entry(ON_DEMAND_DECLARED_ENTRY, json!({ "names": names })).await);
        Some(self.declared())
    }
}
