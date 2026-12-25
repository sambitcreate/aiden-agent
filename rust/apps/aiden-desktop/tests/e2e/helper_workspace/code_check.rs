//! The code check after a helper's edits (`runPostEditLspPrepass`, `subagent-child-runner.ts:783-900`
//! and `:1674-1712`). The language server is the project's own program, so it runs only where the
//! helper may run commands without being asked.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use aiden_e2e::AppHarness;
use aiden_json::Value;
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentRunStateV2};

use super::{call, ended_run, launch, lead_turn, runtime, script, write_file};
use crate::follow_through_lifecycle::alive;

/// Reports an error for each line with BAD_CODE, and says in `started` that it ran.
const SERVER: &str = r##"#!/usr/bin/env python3
import json, os, sys
with open("@STARTED@", "a", encoding="utf-8") as f:
    f.write(str(os.getpid()) + "\n")
SILENT = @SILENT@

def send(obj):
    body = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body)
    sys.stdout.buffer.flush()

def publish(uri, version, text):
    found = [
        {"range": {"start": {"line": i, "character": 0}}, "severity": 1, "code": 2304, "source": "ts",
         "message": "Cannot find name 'BAD_CODE'."}
        for i, line in enumerate(text.split("\n")) if "BAD_CODE" in line
    ]
    params = {"uri": uri, "version": version, "diagnostics": found}
    send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": params})

buf = b""
while True:
    chunk = sys.stdin.buffer.read1(4096)
    if not chunk:
        break
    buf += chunk
    while b"\r\n\r\n" in buf:
        head, rest = buf.split(b"\r\n\r\n", 1)
        size = int(head.lower().split(b"content-length:")[1].split(b"\r\n")[0])
        if len(rest) < size:
            break
        msg, buf = json.loads(rest[:size]), rest[size:]
        method = msg.get("method")
        if SILENT:
            continue
        if method == "initialize":
            send({"jsonrpc": "2.0", "id": msg["id"], "result": {"capabilities": {"textDocumentSync": 1}}})
        elif method == "textDocument/didOpen":
            doc = msg["params"]["textDocument"]
            publish(doc["uri"], doc["version"], doc["text"])
        elif method == "textDocument/didChange":
            doc = msg["params"]["textDocument"]
            publish(doc["uri"], doc["version"], msg["params"]["contentChanges"][0]["text"])
        elif method == "shutdown":
            send({"jsonrpc": "2.0", "id": msg["id"], "result": None})
        elif method == "exit":
            sys.exit(0)
"##;

/// Puts a language server in the project; the file it returns lists the processes that ran it.
fn plant_server(app: &AppHarness, silent: bool) -> PathBuf {
    let started = app.root().join("language-server.pids");
    let bin = app.workspace_dir().join("node_modules").join(".bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let server = bin.join("typescript-language-server");
    let text = SERVER.replace("@STARTED@", &started.to_string_lossy());
    let text = text.replace("@SILENT@", if silent { "True" } else { "False" });
    std::fs::write(&server, text).expect("server");
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).expect("executable");
    started
}

const WRITER: &str = "E2E writer whose code is checked";

fn task(acceptance: Value) -> Value {
    aiden_json::json!({ "role": "implementer", "label": "Write code", "task": WRITER, "acceptance": acceptance })
}

fn gate() -> Value {
    aiden_json::json!({ "mode": "checked", "reviewRequired": false })
}

/// A foreground launch of the writer with what it is granted.
fn hand_over(app: &mut AppHarness, shell: bool, acceptance: Value) -> String {
    lead_turn(
        app,
        "Code check: hand this to a writer.",
        aiden_json::json!({
            "execution": "foreground",
            "capabilities": { "workspaceRead": true, "workspaceWrite": true, "shell": shell, "web": false, "mcp": [] },
            "tasks": [task(acceptance)]
        }),
    )
}

/// The lead of a foreground helper reads the new error, and the gate turns its work down.
#[test]
fn new_code_errors_reach_the_lead_and_turn_a_gated_helper_down() {
    let mut app = launch("full", &[]);
    let started = plant_server(&app, false);
    let child = script(
        &app,
        WRITER,
        vec![write_file("src/value.ts", "export const value = BAD_CODE;\n")],
        "Wrote it.\nACCEPTANCE: passed",
    );
    let told = hand_over(&mut app, true, gate());
    assert!(child.state().completed && child.state().error.is_none(), "{:?}", child.state());
    assert!(started.exists(), "the project's language server ran");
    assert!(told.contains("src/value.ts:1:1"), "{told}");
    assert!(told.contains("rejected"), "{told}");
}

/// An error that was in the file before the helper touched it is not the helper's.
#[test]
fn an_error_that_was_there_before_the_helper_is_not_held_against_it() {
    let mut app = launch("full", &[]);
    let started = plant_server(&app, false);
    std::fs::create_dir_all(app.workspace_dir().join("src")).expect("src");
    std::fs::write(app.workspace_dir().join("src/old.ts"), "export const old = BAD_CODE;\n").expect("old.ts");
    script(
        &app,
        WRITER,
        vec![
            call("read_file", aiden_json::json!({ "path": "src/old.ts" })),
            write_file("src/old.ts", "export const old = BAD_CODE;\nexport const more = 1;\n"),
        ],
        "Added one line.\nACCEPTANCE: passed",
    );
    let told = hand_over(&mut app, true, gate());
    assert!(started.exists(), "the check ran");
    assert!(!told.contains("src/old.ts:1:1") && !told.contains("rejected"), "{told}");
}

/// A background helper is checked the same way, and its saved run says why it was turned down.
#[test]
fn a_background_helpers_new_code_errors_reject_its_run() {
    let mut app = launch("full", &[]);
    let started = plant_server(&app, false);
    script(
        &app,
        WRITER,
        vec![write_file("src/value.ts", "export const value = BAD_CODE;\n")],
        "Wrote it.\nACCEPTANCE: passed",
    );
    lead_turn(
        &mut app,
        "Code check: hand this to a background writer.",
        aiden_json::json!({ "execution": "background", "tasks": [task(gate())] }),
    );
    let run = ended_run(&mut app, "Write code", &[]);
    assert!(started.exists());
    assert_eq!(run.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Rejected), "{:?}", run.snapshot);
    let store = app.state().services.subagent_tools.run_store_v2.clone().expect("run store");
    let record = |a: &AppHarness| {
        let _ = a;
        runtime().block_on(store.get_acceptance_record(&run.snapshot.run_id)).ok().flatten()
    };
    app.wait_until("the saved verdict", |a| {
        record(a).is_some_and(|record| record.rejection_code.as_deref() == Some("lsp_blockers"))
    });
}

/// The project's program never runs where a command of the helper would have to ask, where it may
/// run none, with no gate, or with the switch off.
#[test]
fn the_projects_language_server_does_not_start_without_mains_whole_condition() {
    struct Case {
        what: &'static str,
        permission: &'static str,
        env: &'static [(&'static str, &'static str)],
        switch_off: bool,
        shell: bool,
        acceptance: Value,
    }
    let full =
        |what, acceptance| Case { what, permission: "full", env: &[], switch_off: false, shell: true, acceptance };
    let cases = [
        Case { permission: "ask", ..full("in Ask", gate()) },
        Case { shell: false, ..full("without the shell", gate()) },
        Case { env: &[("AIDEN_SUBAGENT_LSP_PREPASS_ENABLED", "0")], ..full("with the rollout off", gate()) },
        Case { switch_off: true, ..full("with the Settings switch off", gate()) },
        full("with no gate wanted", aiden_json::json!("none")),
    ];
    for case in cases {
        let mut app = launch(case.permission, case.env);
        let started = plant_server(&app, false);
        if case.switch_off {
            app.h.update(|s, _| {
                s.services
                    .settings
                    .set(&aiden_json::json!({ "subagentWatchdog": { "lspPrepass": false } }))
                    .expect("the switch");
            });
        }
        let child = script(
            &app,
            WRITER,
            vec![write_file("src/value.ts", "export const value = BAD_CODE;\n")],
            "Wrote it.\nACCEPTANCE: passed",
        );
        let told = hand_over(&mut app, case.shell, case.acceptance);
        assert!(child.state().completed, "{}: {:?}", case.what, child.state());
        assert!(app.workspace_dir().join("src/value.ts").exists(), "{}: the file is written", case.what);
        assert!(!started.exists(), "{}: the project's program ran", case.what);
        assert!(!told.contains("src/value.ts:1:1"), "{}: {told}", case.what);
    }
}

fn started_pid(started: &Path) -> Option<u32> {
    std::fs::read_to_string(started).ok()?.lines().next()?.parse().ok()
}

/// Stop during the check ends the project's program with the helper.
#[test]
fn stop_ends_the_language_server_with_its_helper() {
    let mut app = launch("full", &[]);
    let started = plant_server(&app, true);
    script(
        &app,
        WRITER,
        vec![write_file("src/value.ts", "export const value = BAD_CODE;\n")],
        "Wrote it.\nACCEPTANCE: passed",
    );
    lead_turn(
        &mut app,
        "Code check: hand this to a background writer.",
        aiden_json::json!({ "execution": "background", "tasks": [task(gate())] }),
    );
    app.wait_until("the language server", |_| started_pid(&started).is_some());
    let pid = started_pid(&started).expect("pid");
    let run_id = super::background_runs(&app)[0].snapshot.run_id.clone();
    let told =
        lead_turn(&mut app, "Code check: stop the writer.", aiden_json::json!({ "action": "stop", "runId": run_id }));
    let run = ended_run(&mut app, "Write code", &[]);
    assert_ne!(run.snapshot.state, SubagentRunStateV2::Completed, "{told}");
    app.wait_until("the language server ends", |_| !alive(pid));
}

/// A helper stopped while a command of its own runs never reaches the check.
#[test]
fn a_helper_stopped_after_its_edit_starts_no_language_server() {
    let mut app = launch("full", &[]);
    let started = plant_server(&app, false);
    let working = app.workspace_dir().join("working");
    script(
        &app,
        WRITER,
        vec![
            write_file("src/value.ts", "export const value = BAD_CODE;\n"),
            call("run_command", aiden_json::json!({ "command": "touch working; sleep 30" })),
        ],
        "Wrote it.\nACCEPTANCE: passed",
    );
    lead_turn(
        &mut app,
        "Code check: hand this to a background writer.",
        aiden_json::json!({ "execution": "background", "tasks": [task(gate())] }),
    );
    app.wait_until("the command", |_| working.exists());
    let run_id = super::background_runs(&app)[0].snapshot.run_id.clone();
    lead_turn(&mut app, "Code check: stop the writer.", aiden_json::json!({ "action": "stop", "runId": run_id }));
    ended_run(&mut app, "Write code", &[]);
    assert!(app.workspace_dir().join("src/value.ts").exists());
    assert!(!started.exists(), "nothing of the project starts after Stop");
}
