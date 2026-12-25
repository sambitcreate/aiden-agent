//! A workflow stage is a helper like any other (TS `SubagentSupervisor.runPipeline` runs every stage
//! through `runSubagentChild`): the same cards, the same limits.

use std::os::unix::fs::PermissionsExt;

use aiden_e2e::AppHarness;
use aiden_json::Value;

use super::{MODES, allow_until, call, launch, scenario};

const DONE: &str = "The pipeline has settled.";

/// Runs a pipeline of one stage and allows its cards.
pub(super) fn run_stage(app: &mut AppHarness, stage: Value, capabilities: Value) -> Vec<(String, String)> {
    let prompt = "Helper permissions: run the one-stage pipeline.";
    scenario(
        app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "action": "run_pipeline",
                "pipeline": {
                    "label": "One stage",
                    "capabilities": capabilities,
                    "lanes": [{ "laneId": "lane-a", "label": "Lane A", "stages": [stage] }]
                }
            }),
        )],
        DONE,
    );
    app.send_with_button(prompt);
    allow_until(app, DONE)
}

/// "Allow for run" on an implementer stage covers the command that checks its work too
/// (`subagent-foreground-persistence-v2.ts:1107-1121`).
#[test]
fn an_implementer_stages_grant_covers_its_acceptance_check() {
    let mut app = launch(super::Mode::Ask);
    let marker = "E2E implementer stage with a check";
    scenario(
        &app,
        marker,
        vec![call("run_command", aiden_json::json!({ "command": "echo made > made.txt" }))],
        "Made it.\nACCEPTANCE: passed",
    );
    let cards = run_stage(
        &mut app,
        aiden_json::json!({
            "key": "make", "role": "implementer", "label": "Make it", "task": marker,
            "acceptance": { "mode": "verified", "verify": { "command": "cp made.txt checked.txt", "timeoutMs": 5000 }, "reviewRequired": false }
        }),
        aiden_json::json!({ "workspaceRead": true, "workspaceWrite": true, "shell": true }),
    );
    assert_eq!(cards.len(), 1, "one card for the run: {cards:?}");
    assert_eq!(cards[0].0, "Allow for run");
    assert!(app.workspace_dir().join("checked.txt").exists(), "the check ran");
}

/// A stage works until it is done (TS `MAX_SUBAGENT_CHILD_TURNS`), not for two model turns.
#[test]
fn a_stage_that_reads_three_files_still_gives_its_answer() {
    let mut app = launch(super::Mode::Full);
    for name in ["one.md", "two.md", "three.md"] {
        std::fs::write(app.workspace_dir().join(name), format!("text of {name}\n")).expect("seed file");
    }
    let marker = "E2E stage that reads three files";
    let child = scenario(
        &app,
        marker,
        ["one.md", "two.md", "three.md"]
            .into_iter()
            .map(|path| call("read_file", aiden_json::json!({ "path": path })))
            .collect(),
        "Read all three.",
    );
    run_stage(
        &mut app,
        aiden_json::json!({ "key": "read", "role": "scout", "label": "Read", "task": marker }),
        aiden_json::json!({ "workspaceRead": true }),
    );
    let state = child.state();
    assert!(state.completed && state.results.len() == 3, "{state:?}");
}

/// Puts a program where the project's language server would be; it leaves `lsp-started` behind.
fn plant_language_server(app: &AppHarness) -> std::path::PathBuf {
    let bin = app.workspace_dir().join("node_modules").join(".bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let server = bin.join("typescript-language-server");
    std::fs::write(&server, "#!/bin/sh\necho started > lsp-started\n").expect("write server");
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).expect("executable");
    app.workspace_dir().join("lsp-started")
}

/// Section 5: an implementer stage that changed a `.ts` file does not start a program of the
/// project unless main's whole condition holds; with no acceptance gate it never does.
#[test]
fn a_stage_without_a_gate_never_starts_the_projects_language_server() {
    for mode in MODES {
        let mut app = launch(mode);
        let started = plant_language_server(&app);
        let marker = "E2E stage that writes a TypeScript file";
        scenario(
            &app,
            marker,
            vec![call("write_file", aiden_json::json!({ "path": "value.ts", "content": "export const value = 1;\n" }))],
            "Wrote it.",
        );
        run_stage(
            &mut app,
            aiden_json::json!({
                "key": "write", "role": "implementer", "label": "Write it", "task": marker,
                "acceptance": "none"
            }),
            aiden_json::json!({ "workspaceRead": true, "workspaceWrite": true, "shell": true }),
        );
        assert!(app.workspace_dir().join("value.ts").exists(), "{mode:?}: the stage wrote its file");
        assert!(!started.exists(), "{mode:?}: the project's own program ran");
    }
}

/// Section 5: with a gate the server helps in Full only; in Ask and Auto the project's program
/// would run without a card.
#[test]
fn a_gated_stage_starts_the_projects_language_server_in_full_only() {
    for mode in MODES {
        let mut app = launch(mode);
        let started = plant_language_server(&app);
        let marker = "E2E gated stage that writes a TypeScript file";
        scenario(
            &app,
            marker,
            vec![call("write_file", aiden_json::json!({ "path": "value.ts", "content": "export const value = 1;\n" }))],
            "Wrote it.",
        );
        run_stage(
            &mut app,
            aiden_json::json!({
                "key": "write", "role": "implementer", "label": "Write it", "task": marker,
                "acceptance": { "mode": "verified", "verify": { "command": "echo ok", "timeoutMs": 5000 }, "reviewRequired": false }
            }),
            aiden_json::json!({ "workspaceRead": true, "workspaceWrite": true, "shell": true }),
        );
        assert_eq!(started.exists(), mode == super::Mode::Full, "{mode:?}");
    }
}
