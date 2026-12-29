//! Retry and Resume of a background helper keep what it was launched with
//! (`background-subagent-main.ts:158-161`): the shape of its answer, its gate and its shell.

use aiden_e2e::AppHarness;
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentRunStateV2};

use super::{call, ended_run, launch, lead_turn, script, write_file};
use crate::managed_worktree::setup_hooks::{git, launch_with_repository};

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

/// Launches a background implementer with an answer shape, a gate and a shell, and waits for its end.
fn contract_worker(app: &mut AppHarness) -> BackgroundSubagentRunV2 {
    let child = script(
        app,
        WORKER,
        vec![
            write_file("note.md", "written by the helper\n"),
            call("run_command", aiden_json::json!({ "command": "echo worked >> worked.txt" })),
            call("submit_result", aiden_json::json!({ "result": { "verdict": "done" } })),
        ],
        "The work is done.",
    );
    lead_turn(
        app,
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
    let first = ended_run(app, "Contract worker", &[]);
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    assert_kept_its_contract(&first);
    first
}

/// "Run again" in the helper's own chat: the person's Retry, which finds the contract through
/// `resolveOutputSchema` and `resolveAcceptanceSpec`.
#[test]
fn run_again_in_the_helpers_chat_keeps_the_answer_shape_and_the_gate() {
    let mut app = launch("full", &[]);
    app.resize((1440.0, 900.0));
    let first = contract_worker(&mut app);
    assert_eq!(verified(&app), 1);
    app.click_starting("button", "Open Contract worker.");
    app.wait_until("Run again", |a| a.button("Run Contract worker again").is_some());
    app.click_button("Run Contract worker again");
    let again = ended_run(&mut app, "Contract worker", std::slice::from_ref(&first.snapshot.run_id));
    assert_eq!(again.snapshot.retry_of_run_id.as_ref(), Some(&first.snapshot.run_id));
    assert_kept_its_contract(&again);
    assert_eq!(again.manifest.output_schema_digest, first.manifest.output_schema_digest);
    assert_eq!(again.manifest.acceptance_policy_digest, first.manifest.acceptance_policy_digest);
    assert_eq!(verified(&app), 2, "the gate ran again");
}

/// The lead's `retry` and `resume`.
#[test]
fn retry_and_resume_keep_the_answer_shape_the_gate_and_the_shell() {
    let mut app = launch("full", &[]);
    let first = contract_worker(&mut app);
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

/// How many helper worktrees hold the whole work of one run: its file, its command and its gate.
fn finished_worktrees(app: &AppHarness) -> usize {
    let listed = git(app.workspace_dir(), &["worktree", "list", "--porcelain"]);
    let once = |file: std::path::PathBuf| std::fs::read_to_string(file).is_ok_and(|text| text.lines().count() == 1);
    listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree ").map(std::path::Path::new))
        .filter(|folder| ["note.md", "worked.txt", "verified.txt"].iter().all(|file| once(folder.join(file))))
        .count()
}

/// In a Git project every run of a background implementer has a worktree of its own
/// (`background-retry-resume-v2.ts:340-358`), and a re-run may change it like the first one.
#[test]
fn a_rerun_in_a_git_project_writes_runs_commands_and_is_verified_in_its_own_worktree() {
    let mut app = launch_with_repository("full");
    app.resize((1440.0, 900.0));
    let first = contract_worker(&mut app);
    assert_eq!(finished_worktrees(&app), 1, "{:?}", first.snapshot);
    let mut known = vec![first.snapshot.run_id.clone()];

    lead_turn(
        &mut app,
        "Contract: retry the worker.",
        aiden_json::json!({ "action": "retry", "runId": first.snapshot.run_id }),
    );
    let retried = ended_run(&mut app, "Contract worker", &known);
    assert_kept_its_contract(&retried);
    assert_eq!(finished_worktrees(&app), 2, "{:?}", retried.snapshot);
    known.push(retried.snapshot.run_id.clone());

    lead_turn(
        &mut app,
        "Contract: resume the worker.",
        aiden_json::json!({ "action": "resume", "runId": retried.snapshot.run_id, "instruction": WORKER }),
    );
    let resumed = ended_run(&mut app, "Contract worker", &known);
    assert_kept_its_contract(&resumed);
    assert_eq!(finished_worktrees(&app), 3, "{:?}", resumed.snapshot);
    known.push(resumed.snapshot.run_id.clone());

    app.click_starting("button", "Open Contract worker.");
    app.wait_until("Run again", |a| a.button("Run Contract worker again").is_some());
    app.click_button("Run Contract worker again");
    let again = ended_run(&mut app, "Contract worker", &known);
    assert_kept_its_contract(&again);
    assert_eq!(finished_worktrees(&app), 4, "{:?}", again.snapshot);
    assert!(!app.workspace_dir().join("worked.txt").exists(), "the project itself is untouched");
}
