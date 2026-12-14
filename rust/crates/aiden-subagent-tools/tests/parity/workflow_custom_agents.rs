//! Rust-only: custom agents for workflow pipeline stages (TS `SubagentSupervisor.runPipeline`
//! stage `agent` → `resolveCustomAgent` + `applyCustomAgentNarrowing`, `subagent-supervisor-core.ts`
//! "Custom subagents are unavailable for this pipeline stage."). No TS test covers the stage path.

use std::fs;
use std::sync::{Arc, Mutex};

use aiden_subagent_tools::workflow::lanes_core::{ParseSubagentPipelineOptions, parse_subagent_pipeline_request};
use aiden_subagent_tools::workflow::supervisor::{
    WorkflowChildRunInput, WorkflowCustomAgentBinding, WorkflowPrepareRunInput, WorkflowResumeOptions,
    WorkflowSupervisor, WorkflowSupervisorInput,
};
use aiden_subagents::contracts::SubagentTaskStatus;
use aiden_subagents::custom_agents::parse_custom_subagent_definition;
use aiden_subagents::wire::SubagentRole;
use serde_json::json;
use tempfile::TempDir;

use crate::workflow_supervisor_support::{TestWorkflowHooks, make_persistence, persistence_prepare, task_result};

fn aj(value: serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&value.to_string()).unwrap()
}

const REVIEWER_MD: &str = "---\nname: docs-reviewer\ndescription: Reviews docs\nbaseRole: reviewer\ntools: [read_file, grep]\nmaxTurns: 6\n---\n\nOnly review Markdown files for broken links.\n";

struct Seen {
    prepared: Mutex<Vec<(SubagentRole, Option<WorkflowCustomAgentBinding>)>>,
    children: Mutex<Vec<(SubagentRole, Option<u32>, Option<WorkflowCustomAgentBinding>)>>,
}

fn supervisor(resolver: bool, seen: &Arc<Seen>) -> (TempDir, Arc<WorkflowSupervisor>) {
    let root = TempDir::new().unwrap();
    let ws = fs::canonicalize(root.path()).unwrap();
    let persistence = make_persistence("gen-ca-1", "chat-ca-1", &ws, true, true, true);
    let (p, ws_root) = (Arc::clone(&persistence), ws.clone());
    let (sp, sc) = (Arc::clone(seen), Arc::clone(seen));
    let mut hooks = TestWorkflowHooks::new(
        Arc::new(move |req: WorkflowPrepareRunInput| {
            sp.prepared.lock().unwrap().push((req.task.role, req.custom_agent.clone()));
            Box::pin(persistence_prepare(Arc::clone(&p), req, ws_root.clone()))
        }),
        Arc::new(move |input: WorkflowChildRunInput| {
            sc.children.lock().unwrap().push((input.request.role, input.request.max_turns, input.custom_agent.clone()));
            let r = task_result(input.request.role, &input.request.label, SubagentTaskStatus::Completed, "ok");
            Box::pin(async move { Ok(r) })
        }),
    );
    if resolver {
        hooks.custom_agent = Some(Arc::new(|name: &str| {
            if name == "docs-reviewer" {
                parse_custom_subagent_definition(REVIEWER_MD)
            } else {
                Err(format!("Custom agent \"{name}\" is not approved."))
            }
        }));
    }
    let mut input = WorkflowSupervisorInput::new("gen-ca-1", "chat-ca-1", "ws-wf-1", ws, "full");
    input.allow_pipelines = Some(true);
    input.allow_custom_agents = Some(true);
    (root, Arc::new(WorkflowSupervisor::new(input, Arc::new(hooks)).unwrap()))
}

fn pipeline(agent: &str) -> aiden_subagent_tools::workflow::lanes_core::SubagentPipelineRequest {
    parse_subagent_pipeline_request(
        &aj(json!({
            "label": "Docs",
            "lanes": [{ "laneId": "docs", "stages": [
                { "key": "review", "role": "reviewer", "label": "Review docs", "task": "Review README", "agent": agent, "maxTurns": 20 }
            ]}]
        })),
        &ParseSubagentPipelineOptions { allow_pipelines: true, ..ParseSubagentPipelineOptions::default() },
    )
    .unwrap()
}

#[tokio::test]
async fn a_pipeline_stage_runs_its_resolved_custom_agent_with_narrowed_turns_and_its_prompt() {
    let seen = Arc::new(Seen { prepared: Mutex::new(Vec::new()), children: Mutex::new(Vec::new()) });
    let (_root, sup) = supervisor(true, &seen);
    sup.run_pipeline(pipeline("docs-reviewer"), None, WorkflowResumeOptions::default()).await.unwrap();

    let prepared = seen.prepared.lock().unwrap().clone();
    assert_eq!(prepared.len(), 1);
    let binding = prepared[0].1.clone().expect("the stage records its custom agent");
    assert_eq!(binding.name, "docs-reviewer");
    assert_eq!(binding.digest, parse_custom_subagent_definition(REVIEWER_MD).unwrap().digest);
    let children = seen.children.lock().unwrap().clone();
    assert_eq!(children.len(), 1);
    let (role, max_turns, child_agent) = children[0].clone();
    assert_eq!(role, SubagentRole::Reviewer);
    // The definition's maxTurns (6) narrows the stage's request (20).
    assert_eq!(max_turns, Some(6));
    let child_agent = child_agent.expect("the child receives the custom agent prompt");
    assert!(child_agent.prompt_body.contains("broken links"));
}

#[tokio::test]
async fn a_pipeline_stage_custom_agent_fails_closed_without_a_resolver_or_when_unapproved() {
    let seen = Arc::new(Seen { prepared: Mutex::new(Vec::new()), children: Mutex::new(Vec::new()) });
    let (_root, sup) = supervisor(false, &seen);
    let out = sup.run_pipeline(pipeline("docs-reviewer"), None, WorkflowResumeOptions::default()).await;
    let text = format!("{out:?}");
    assert!(text.contains("Custom subagents are unavailable for this pipeline stage."), "{text}");
    assert!(seen.children.lock().unwrap().is_empty(), "no child may run");

    let (_root2, sup2) = supervisor(true, &seen);
    let out = sup2.run_pipeline(pipeline("unknown-agent"), None, WorkflowResumeOptions::default()).await;
    let text = format!("{out:?}");
    assert!(text.contains("is not approved"), "{text}");
    assert!(seen.children.lock().unwrap().is_empty(), "no child may run");
}
