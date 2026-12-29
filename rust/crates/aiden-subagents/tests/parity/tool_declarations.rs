//! rust-only: the tools a chat's helpers and their parent get are declared as main declares them
//! (`parity/fixtures/tool-schemas/declarations.json`).

use std::sync::{Arc, Mutex};

use aiden_json::{Value, parse};
use aiden_subagents::agent_memory::{AgentMemoryStore, CreateSubagentMemoryToolOptions, create_subagent_memory_tool};
use aiden_subagents::child_runtime::{AssembledChildTool, create_subagent_submit_result_tool};
use aiden_subagents::escalation_v2::{CONTACT_SUPERVISOR_TOOL_DESCRIPTION, contact_supervisor_parameters};
use aiden_subagents::structured_output::SubagentStructuredOutputCollector;
use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
use aiden_testkit::{assert_published, published_tools};

fn json(value: &serde_json::Value) -> Value {
    parse(&value.to_string()).unwrap()
}

/// The parent's tool with these grants (workspace write, shell, delegation) and switches.
#[track_caller]
fn assert_subagent(
    variant: &str,
    (write, shell, delegation): (bool, bool, bool),
    options: SubagentToolDeclarationOptions,
) {
    let execute = Arc::new(|_| Box::pin(async { Ok(String::new()) }) as _);
    let tool = create_subagent_tool(execute, Vec::new(), write, Vec::new(), shell, delegation, None, options);
    assert_published(tool.name, variant, &tool.description, &json(&tool.parameters));
}

#[test]
fn the_subagent_tool_is_main_s_with_every_set_of_switches() {
    let none = SubagentToolDeclarationOptions::default;
    assert_subagent("read-only", (false, false, false), none());
    let background = SubagentToolDeclarationOptions {
        list_helpers: true,
        background_declared: true,
        model_choice_declared: Some(true),
        mcp_mutations_declared: Some(true),
        ..none()
    };
    assert_subagent("background", (true, true, true), background.clone());
    let pipelines = SubagentToolDeclarationOptions { pipelines_declared: true, ..none() };
    assert_subagent("pipelines", (true, false, false), pipelines.clone());
    let both = SubagentToolDeclarationOptions { background_declared: true, ..pipelines.clone() };
    assert_subagent("background-pipelines", (true, true, false), both);
    let scripts = SubagentToolDeclarationOptions { list_helpers: true, workflow_scripts_declared: true, ..pipelines };
    assert_subagent("pipelines-scripts", (true, true, false), scripts);
    let everything = SubagentToolDeclarationOptions {
        worktree_declared: true,
        structured_output_declared: true,
        acceptance_gates_declared: true,
        custom_agents_declared: true,
        fork_mode_declared: true,
        pipelines_declared: true,
        workflow_scripts_declared: true,
        workflow_resume_declared: true,
        ..background
    };
    assert_subagent("everything", (true, true, true), everything.clone());
    let no_fork_mode = SubagentToolDeclarationOptions { fork_mode_declared: false, ..everything };
    assert_subagent("no-fork-mode", (true, true, true), no_fork_mode.clone());
    let neither = SubagentToolDeclarationOptions { worktree_declared: false, ..no_fork_mode };
    assert_subagent("no-fork-mode-or-worktree", (true, true, true), neither);
}

#[track_caller]
fn assert_child_tool(variant: &str, tool: &AssembledChildTool) {
    assert_published(&tool.name, variant, &tool.description, &json(&tool.parameters));
    let main = published_tools();
    let label = main.get(&tool.name).and_then(|t| t.get(variant)).and_then(|t| t.get("label")).and_then(Value::as_str);
    assert_eq!(label, Some(tool.label.as_str()));
}

#[test]
fn a_helper_s_own_tools_are_main_s() {
    assert_published(
        "contact_supervisor",
        "default",
        CONTACT_SUPERVISOR_TOOL_DESCRIPTION,
        &json(&contact_supervisor_parameters()),
    );
    let dir = tempfile::tempdir().unwrap();
    let memory = create_subagent_memory_tool(CreateSubagentMemoryToolOptions {
        scope_key: "user".to_owned(),
        agent_name: "coder".to_owned(),
        store: AgentMemoryStore::for_profile(dir.path()),
        is_reporting_turn: None,
        assert_current: None,
        aborted: None,
    });
    assert_child_tool("default", &memory);

    // The description ends with the task's own schema; main's fixture was made without one.
    let schema = serde_json::json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } });
    let collector = Arc::new(Mutex::new(SubagentStructuredOutputCollector::new(&schema).unwrap()));
    let mut submit = create_subagent_submit_result_tool(collector, Arc::new(|| false), None);
    let (words, told) = submit.description.rsplit_once('\n').map(|(a, b)| (a.to_owned(), b.to_owned())).unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&told).unwrap(), schema);
    submit.description = format!("{words}\nundefined");
    assert_child_tool("helper", &submit);
}
