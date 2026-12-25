//! Retry and Resume of a background helper keep what it was launched with
//! (`background-subagent-main.ts:158-161`): the shape of its answer, its gate and its shell.

use aiden_e2e::AppHarness;
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentRunStateV2};

use super::{call, ended_run, launch, lead_turn, script};

const WORKER: &str = "E2E worker with a contract";

fn verified(app: &AppHarness) -> usize {
    std::fs::read_to_string(app.workspace_dir().join("verified.txt")).unwrap_or_default().lines().count()
}

fn assert_kept_its_contract(run: &BackgroundSubagentRunV2) {
    assert_eq!(run.snapshot.state, SubagentRunStateV2::Completed, "{:?} {:?}", run.snapshot, run.terminal_report);
    assert_eq!(run.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Accepted), "{:?}", run.snapshot);
    assert!(run.manifest.output_schema_digest.is_some() && run.manifest.acceptance_policy_digest.is_some());
    assert!(run.manifest.authority.capabilities.shell && run.manifest.authority.capabilities.workspace_write);
}

#[test]
fn retry_and_resume_keep_the_answer_shape_the_gate_and_the_shell() {
    let mut app = launch("full", &[]);
    let child = script(
        &app,
        WORKER,
        vec![
            call("run_command", aiden_json::json!({ "command": "echo worked >> worked.txt" })),
            call("submit_result", aiden_json::json!({ "result": { "verdict": "done" } })),
        ],
        "The work is done.",
    );
    lead_turn(
        &mut app,
        "Contract: launch the worker.",
        aiden_json::json!({
            "execution": "background",
            "tasks": [{
                "role": "implementer", "label": "Contract worker", "task": WORKER,
                "outputSchema": {
                    "type": "object", "additionalProperties": false, "required": ["verdict"],
                    "properties": { "verdict": { "type": "string" } }
                },
                "acceptance": {
                    "mode": "verified", "verify": { "command": "echo ok >> verified.txt", "timeoutMs": 5000 },
                    "reviewRequired": false
                }
            }]
        }),
    );
    let first = ended_run(&mut app, "Contract worker", &[]);
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    assert_kept_its_contract(&first);
    assert_eq!(verified(&app), 1);

    let mut known = vec![first.snapshot.run_id.clone()];
    let told = lead_turn(
        &mut app,
        "Contract: retry the worker.",
        aiden_json::json!({ "action": "retry", "runId": first.snapshot.run_id }),
    );
    assert!(told.contains("Retried helper"), "{told}");
    let retried = ended_run(&mut app, "Contract worker", &known);
    assert_kept_its_contract(&retried);
    assert_eq!(retried.manifest.output_schema_digest, first.manifest.output_schema_digest);
    assert_eq!(retried.manifest.acceptance_policy_digest, first.manifest.acceptance_policy_digest);
    assert_eq!(verified(&app), 2, "the gate ran again");

    // A re-run remembers its contract too.
    known.push(retried.snapshot.run_id.clone());
    let told = lead_turn(
        &mut app,
        "Contract: resume the worker.",
        aiden_json::json!({ "action": "resume", "runId": retried.snapshot.run_id, "instruction": WORKER }),
    );
    let resumed = ended_run(&mut app, "Contract worker", &known);
    assert_kept_its_contract(&resumed);
    assert_eq!(verified(&app), 3, "{told}");
    let worked = std::fs::read_to_string(app.workspace_dir().join("worked.txt")).expect("worked.txt");
    assert_eq!(worked.lines().count(), 3, "each run had its shell");
}
