//! port-of: main/services/subagents/watchdog/lsp-prepass-io.test.ts

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_subagent_tools::watchdog::lsp_prepass_core::{MAX_LSP_FILE_BYTES, MAX_LSP_FILES};
use aiden_subagent_tools::watchdog::lsp_prepass_io::{
    FIXED_LSP_STANDARD_PATH, LspBaselineSnapshot, LspFrameDecoderLimits, LspFrameEvent, LspJsonRpcFrameDecoder,
    MAX_LSP_HEADER_BYTES, MAX_LSP_MESSAGE_BYTES, MAX_LSP_TOTAL_STDOUT_BYTES, ResolvedLspSource,
    ResolvedWorkspaceLspBinary, RunWorkspaceLspPrepassInput, resolve_workspace_lsp_binary, run_workspace_lsp_prepass,
    snapshot_workspace_lsp_baseline_file,
};
use aiden_subagent_tools::watchdog::runner::evaluate_subagent_acceptance_gate;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn make_temp_workspace() -> (TempDir, PathBuf) {
    let dir = TempDir::new().expect("tempdir");
    let real = fs::canonicalize(dir.path()).expect("canonicalize");
    (dir, real)
}

fn install_fake_workspace_lsp(workspace_root: &Path, python_body: &str) -> PathBuf {
    let pkg_dir = workspace_root.join("node_modules").join("fake-lsp");
    let bin_dir = workspace_root.join("node_modules").join(".bin");
    fs::create_dir_all(&pkg_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    let target = pkg_dir.join("server.py");
    let bin_link = bin_dir.join("typescript-language-server");
    fs::write(&target, format!("#!/usr/bin/env python3\n{python_body}")).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    let _ = fs::remove_file(&bin_link);
    symlink(Path::new("../fake-lsp/server.py"), &bin_link).unwrap();
    fs::canonicalize(&target).unwrap()
}

const STANDARD_FAKE_LSP_SCRIPT: &str = r#"
import json, os, stat, sys

env_dump_path = os.path.join(os.getcwd(), ".lsp-env-dump.json")
home = os.environ.get("HOME")
home_mode = stat.S_IMODE(os.stat(home).st_mode) if home and os.path.exists(home) else None
with open(env_dump_path, "w", encoding="utf-8") as f:
    json.dump({"env": dict(os.environ), "homeMode": home_mode, "cwd": os.getcwd()}, f)

# Emit > 16 KiB of stderr to prove parent drains stderr without deadlocking.
sys.stderr.write("stderr-noise\n" * 2000)
sys.stderr.flush()

def send(obj):
    body = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode("ascii"))
    sys.stdout.buffer.write(body)
    sys.stdout.buffer.flush()

def analyze(text):
    diags = []
    for idx, line in enumerate(text.split("\n")):
        if "PREEXISTING_ERR" in line:
            diags.append({
                "range": {"start": {"line": idx, "character": 0}},
                "severity": 1,
                "code": 2322,
                "source": "ts",
                "message": "Pre-existing type mismatch.",
            })
        if "NEW_ERR" in line:
            diags.append({
                "range": {"start": {"line": idx, "character": 4}},
                "severity": 1,
                "code": 2304,
                "source": "ts",
                "message": "Cannot find symbol in /Users/alice/private/src/a.ts Bearer sk-ant-12345678901234567890123456",
            })
        if "NEW_WARN" in line:
            diags.append({
                "range": {"start": {"line": idx, "character": 2}},
                "severity": 2,
                "code": 6133,
                "source": "ts",
                "message": "Unused variable warning.",
            })
    return diags

def handle(msg):
    method = msg.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": 99, "method": "client/registerCapability", "params": {}})
        send({"jsonrpc": "2.0", "id": msg.get("id"), "result": {"capabilities": {"textDocumentSync": 1}}})
    elif method == "textDocument/didOpen":
        doc = msg["params"]["textDocument"]
        send({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": "file:///etc/passwd",
                "version": 1,
                "diagnostics": [{"range": {"start": {"line": 0, "character": 0}}, "severity": 1, "message": "External unsolicited blocker"}],
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": doc["uri"], "version": doc["version"], "diagnostics": analyze(doc["text"])},
        })
    elif method == "textDocument/didChange":
        uri = msg["params"]["textDocument"]["uri"]
        version = msg["params"]["textDocument"]["version"]
        text = msg["params"]["contentChanges"][0]["text"]
        send({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "version": version, "diagnostics": analyze(text)},
        })
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": msg.get("id"), "result": None})
    elif method == "exit":
        sys.exit(0)

buf = b""
while True:
    chunk = sys.stdin.buffer.read1(4096)
    if not chunk:
        break
    buf += chunk
    while True:
        idx = buf.find(b"\r\n\r\n")
        if idx == -1:
            break
        header = buf[:idx].decode("ascii", errors="ignore")
        cl = None
        for line in header.split("\r\n"):
            if line.lower().startswith("content-length:"):
                cl = int(line.split(":", 1)[1].strip())
        if cl is None:
            sys.exit(1)
        if len(buf) < idx + 4 + cl:
            break
        body = buf[idx + 4 : idx + 4 + cl].decode("utf-8")
        buf = buf[idx + 4 + cl :]
        handle(json.loads(body))
"#;

/// ts: resolveWorkspaceLspBinary enforces node_modules containment and ignores ambient process.env.PATH
#[test]
fn resolve_workspace_lsp_binary_enforces_node_modules_containment_and_ignores_ambient_path() {
    let (_d1, workspace) = make_temp_workspace();
    let (_d2, outside) = make_temp_workspace();

    let ambient_bin = outside.join("typescript-language-server");
    fs::write(&ambient_bin, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&ambient_bin, fs::Permissions::from_mode(0o755)).unwrap();

    // Empty standard_path_dirs and no workspace binary -> None (never ambient PATH).
    assert_eq!(resolve_workspace_lsp_binary(&workspace, Some(&[])), None);

    // Symlink escape from node_modules/.bin outside workspace -> rejected.
    fs::create_dir_all(workspace.join("node_modules").join(".bin")).unwrap();
    let local_bin = workspace.join("node_modules").join(".bin").join("typescript-language-server");
    symlink(&ambient_bin, &local_bin).unwrap();
    assert_eq!(resolve_workspace_lsp_binary(&workspace, Some(&[])), None);

    // Symlink escape from node_modules/.bin to workspace/scripts/ -> rejected.
    fs::remove_file(&local_bin).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    let repo_script = workspace.join("scripts").join("evil-lsp.sh");
    fs::write(&repo_script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&repo_script, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&repo_script, &local_bin).unwrap();
    assert_eq!(resolve_workspace_lsp_binary(&workspace, Some(&[])), None);

    // Valid symlink inside <realWorkspaceRoot>/node_modules/ -> accepted.
    fs::remove_file(&local_bin).unwrap();
    let real_target = install_fake_workspace_lsp(&workspace, "import sys; sys.exit(0)\n");
    assert_eq!(
        resolve_workspace_lsp_binary(&workspace, Some(&[])),
        Some(ResolvedWorkspaceLspBinary { binary_path: real_target, source: ResolvedLspSource::Workspace })
    );

    // Fixed standard_path_dirs fallback resolves when workspace binary is absent.
    fs::remove_dir_all(workspace.join("node_modules")).unwrap();
    assert_eq!(
        resolve_workspace_lsp_binary(&workspace, Some(std::slice::from_ref(&outside))),
        Some(ResolvedWorkspaceLspBinary { binary_path: ambient_bin, source: ResolvedLspSource::StandardPath })
    );
}

/// ts: runWorkspaceLspPrepass diffs baseline vs post-edit, drops external URIs, isolates env, and cleans up 0700 HOME
#[tokio::test]
async fn run_workspace_lsp_prepass_diffs_baseline_drops_external_uris_isolates_env_and_cleans_home() {
    let (_d, workspace) = make_temp_workspace();
    install_fake_workspace_lsp(&workspace, STANDARD_FAKE_LSP_SCRIPT);

    fs::create_dir_all(workspace.join("src")).unwrap();
    let existing_file = workspace.join("src").join("existing.ts");
    fs::write(&existing_file, "const a = PREEXISTING_ERR;\n").unwrap();

    let mut baselines = HashMap::new();
    baselines.insert("src/existing.ts".to_owned(), snapshot_workspace_lsp_baseline_file(&workspace, "src/existing.ts"));
    baselines.insert("src/created.ts".to_owned(), snapshot_workspace_lsp_baseline_file(&workspace, "src/created.ts"));
    assert!(matches!(baselines.get("src/existing.ts"), Some(LspBaselineSnapshot::Existed(_))));
    assert_eq!(baselines.get("src/created.ts"), Some(&LspBaselineSnapshot::Missing));

    fs::write(&existing_file, "const a = PREEXISTING_ERR;\nconst b = NEW_ERR;\nconst c = NEW_WARN;\n").unwrap();
    fs::write(workspace.join("src").join("created.ts"), "const w = NEW_WARN;\n").unwrap();

    let result = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace.clone(),
        changed_files: vec![
            "src/existing.ts".to_owned(),
            "src/created.ts".to_owned(),
            "README.md".to_owned(),
            "../outside.ts".to_owned(),
        ],
        baseline_snapshots: baselines,
        signal: None,
        timeout_ms: None,
        settle_ms: Some(30),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;

    assert!(result.available);
    assert_eq!(result.blockers.len(), 1);
    assert_eq!(result.blockers[0].relative_path, "src/existing.ts");
    assert_eq!(result.blockers[0].line, 2);
    assert!(!result.blockers[0].message.contains("/Users/alice"));
    assert!(!result.blockers[0].message.contains("sk-ant-123456"));
    assert_eq!(result.blocker_lines.len(), 1);
    assert!(result.blocker_lines[0].starts_with("src/existing.ts:2:5 [ts 2304] "));
    assert_eq!(result.concerns.len(), 2);

    let dump_raw = fs::read_to_string(workspace.join(".lsp-env-dump.json")).unwrap();
    let dump: serde_json::Value = serde_json::from_str(&dump_raw).unwrap();
    assert_eq!(dump["cwd"].as_str(), Some(workspace.to_string_lossy().as_ref()));
    assert_eq!(dump["env"]["PATH"].as_str(), Some(FIXED_LSP_STANDARD_PATH));
    assert_eq!(dump["env"]["NODE_ENV"].as_str(), Some("production"));
    assert_eq!(dump["env"]["LANG"].as_str(), Some("C"));
    assert!(dump["env"].get("AIDEN_TEST_CANARY_SECRET").is_none());
    let home = dump["env"]["HOME"].as_str().expect("HOME set");
    assert_eq!(dump["env"]["TMPDIR"].as_str(), Some(home));
    assert_eq!(dump["homeMode"].as_u64(), Some(0o700));
    assert!(!Path::new(home).exists(), "ephemeral temp HOME must be removed");
}

/// ts: runWorkspaceLspPrepass skips symlinks (O_NOFOLLOW), oversized (>200 KiB) files, and caps at 32 files
#[tokio::test]
async fn run_workspace_lsp_prepass_skips_symlinks_oversized_and_caps_at_32_files() {
    let (_d1, workspace) = make_temp_workspace();
    let (_d2, outside) = make_temp_workspace();
    install_fake_workspace_lsp(&workspace, STANDARD_FAKE_LSP_SCRIPT);

    fs::create_dir_all(workspace.join("src")).unwrap();
    let external_secret = outside.join("secret.ts");
    fs::write(&external_secret, "const x = NEW_ERR;\n").unwrap();
    symlink(&external_secret, workspace.join("src").join("linked.ts")).unwrap();

    fs::write(
        workspace.join("src").join("huge.ts"),
        format!("const x = NEW_ERR;\n// {}\n", "a".repeat(MAX_LSP_FILE_BYTES + 1024)),
    )
    .unwrap();

    let skipped = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace.clone(),
        changed_files: vec!["src/linked.ts".to_owned(), "src/huge.ts".to_owned()],
        baseline_snapshots: HashMap::new(),
        signal: None,
        timeout_ms: None,
        settle_ms: Some(20),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(skipped.available);
    assert_eq!(skipped.findings.len(), 0);

    let mut many_files = Vec::new();
    for i in 0..(MAX_LSP_FILES + 3) {
        let rel = format!("src/f{i:02}.ts");
        fs::write(workspace.join(&rel), "const x = NEW_ERR;\n").unwrap();
        many_files.push(rel);
    }
    let capped = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace,
        changed_files: many_files,
        baseline_snapshots: HashMap::new(),
        signal: None,
        timeout_ms: None,
        settle_ms: Some(30),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(capped.available);
    assert_eq!(capped.blockers.len(), MAX_LSP_FILES);
}

/// ts: runWorkspaceLspPrepass returns available: false without spawning when binary absent or only non-TS files changed
#[tokio::test]
async fn run_workspace_lsp_prepass_returns_unavailable_without_spawning_when_absent_or_non_ts() {
    let (_d, workspace) = make_temp_workspace();
    fs::write(workspace.join("notes.txt"), "hello\n").unwrap();
    fs::write(workspace.join("app.ts"), "const x = 1;\n").unwrap();

    let absent = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace.clone(),
        changed_files: vec!["app.ts".to_owned()],
        baseline_snapshots: HashMap::new(),
        signal: None,
        timeout_ms: None,
        settle_ms: None,
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(!absent.available);
    assert!(absent.findings.is_empty());

    install_fake_workspace_lsp(&workspace, STANDARD_FAKE_LSP_SCRIPT);
    let non_ts = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace.clone(),
        changed_files: vec!["notes.txt".to_owned(), "README.md".to_owned()],
        baseline_snapshots: HashMap::new(),
        signal: None,
        timeout_ms: None,
        settle_ms: None,
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(!non_ts.available);
    assert!(!workspace.join(".lsp-env-dump.json").exists());
}

/// ts: createLspJsonRpcFrameDecoder enforces header, Content-Length, and total stdout DoS bounds and survives malformed JSON / __proto__
#[test]
fn create_lsp_json_rpc_frame_decoder_enforces_dos_bounds_and_survives_malformed_json() {
    let mut d1 = LspJsonRpcFrameDecoder::new(LspFrameDecoderLimits::default());
    let e1 = d1.push(format!("X-Pad: {}", "a".repeat(MAX_LSP_HEADER_BYTES + 16)).as_bytes());
    assert_eq!(e1.iter().filter(|e| matches!(e, LspFrameEvent::ProtocolError(_))).count(), 1);

    let mut d2 = LspJsonRpcFrameDecoder::new(LspFrameDecoderLimits::default());
    let e2 = d2.push(format!("Content-Length: {}\r\n\r\n", MAX_LSP_MESSAGE_BYTES + 1).as_bytes());
    assert_eq!(e2.iter().filter(|e| matches!(e, LspFrameEvent::ProtocolError(_))).count(), 1);

    let mut d3 = LspJsonRpcFrameDecoder::new(LspFrameDecoderLimits::default());
    let e3 = d3.push(b"Content-Length: 0\r\n\r\n");
    assert_eq!(e3.iter().filter(|e| matches!(e, LspFrameEvent::ProtocolError(_))).count(), 1);

    assert_eq!(MAX_LSP_TOTAL_STDOUT_BYTES, 4 * 1024 * 1024);
    let mut d4 = LspJsonRpcFrameDecoder::new(LspFrameDecoderLimits { max_total_bytes: 64, ..Default::default() });
    let e4 = d4.push(&[b'A'; 65]);
    assert_eq!(e4.iter().filter(|e| matches!(e, LspFrameEvent::ProtocolError(_))).count(), 1);

    let mut d5 = LspJsonRpcFrameDecoder::new(LspFrameDecoderLimits::default());
    let bad_body = b"{not-json";
    let proto_body = br#"{"__proto__":{"polluted":true},"jsonrpc":"2.0","id":1}"#;
    let mut payload = Vec::new();
    payload.extend_from_slice(format!("Content-Length: {}\r\n\r\n", bad_body.len()).as_bytes());
    payload.extend_from_slice(bad_body);
    payload.extend_from_slice(format!("Content-Length: {}\r\n\r\n", proto_body.len()).as_bytes());
    payload.extend_from_slice(proto_body);
    let events = d5.push(&payload);
    assert_eq!(events.iter().filter(|e| matches!(e, LspFrameEvent::ProtocolError(_))).count(), 0);
    assert_eq!(events.iter().filter(|e| matches!(e, LspFrameEvent::Message(_))).count(), 1);
}

fn pid_is_alive(pid: i32) -> bool {
    let Some(p) = rustix::process::Pid::from_raw(pid) else {
        return false;
    };
    rustix::process::test_kill_process(p).is_ok()
}

/// ts: runWorkspaceLspPrepass escalates SIGTERM -> SIGKILL on stubborn process group and honors AbortSignal
#[tokio::test]
async fn run_workspace_lsp_prepass_escalates_sigterm_to_sigkill_and_honors_abort_signal() {
    let (_d, workspace) = make_temp_workspace();
    let pid_dump = workspace.join(".stubborn-pids.json");
    let stubborn = format!(
        r#"
import json, os, signal, subprocess, sys, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
gc = subprocess.Popen([sys.executable, "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)"])
with open({dump:?}, "w", encoding="utf-8") as f:
    json.dump({{"pid": os.getpid(), "grandchildPid": gc.pid, "home": os.environ.get("HOME")}}, f)
while True:
    time.sleep(1)
"#,
        dump = pid_dump.to_string_lossy()
    );
    install_fake_workspace_lsp(&workspace, &stubborn);
    fs::write(workspace.join("hang.ts"), "export const x = 1;\n").unwrap();

    let timed_out = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace.clone(),
        changed_files: vec!["hang.ts".to_owned()],
        baseline_snapshots: HashMap::new(),
        signal: None,
        // Long enough for the server to start and write its process ids on a busy computer.
        timeout_ms: Some(3_000),
        settle_ms: Some(10),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(timed_out.available);
    assert!(timed_out.truncated);
    assert!(timed_out.blockers.is_empty());

    let dump_raw = fs::read_to_string(&pid_dump).unwrap();
    let dump: serde_json::Value = serde_json::from_str(&dump_raw).unwrap();
    let home = dump["home"].as_str().unwrap();
    assert!(!Path::new(home).exists(), "temp HOME must be cleaned up after timeout kill");

    let parent_pid = dump["pid"].as_i64().unwrap() as i32;
    let gc_pid = dump["grandchildPid"].as_i64().unwrap() as i32;
    assert!(!pid_is_alive(parent_pid), "stubborn LSP parent must be killed");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while pid_is_alive(gc_pid) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!pid_is_alive(gc_pid), "stubborn LSP grandchild in process group must be killed");

    let token = CancellationToken::new();
    let cancel_clone = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        cancel_clone.cancel();
    });
    let aborted = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace,
        changed_files: vec!["hang.ts".to_owned()],
        baseline_snapshots: HashMap::new(),
        signal: Some(token),
        timeout_ms: Some(5_000),
        settle_ms: Some(10),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(aborted.truncated);
}

/// ts: end-to-end: runSubagentChild snapshots baseline before write and acceptance gate rejects checked & verified on new LSP blockers
#[tokio::test]
async fn end_to_end_child_snapshots_baseline_and_acceptance_gate_rejects_on_new_lsp_blockers() {
    let (_d, workspace) = make_temp_workspace();
    install_fake_workspace_lsp(&workspace, STANDARD_FAKE_LSP_SCRIPT);
    fs::create_dir_all(workspace.join("src")).unwrap();
    let target_file = workspace.join("src").join("feature.ts");
    fs::write(&target_file, "export const a = PREEXISTING_ERR;\n").unwrap();

    // 1. Snapshot baseline before child writes, then introduce NEW_ERR alongside PREEXISTING_ERR.
    let mut baselines = HashMap::new();
    baselines.insert("src/feature.ts".to_owned(), snapshot_workspace_lsp_baseline_file(&workspace, "src/feature.ts"));
    fs::write(&target_file, "export const a = PREEXISTING_ERR;\nexport const b = NEW_ERR;\n").unwrap();

    let prepass = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace.clone(),
        changed_files: vec!["src/feature.ts".to_owned()],
        baseline_snapshots: baselines.clone(),
        signal: None,
        timeout_ms: None,
        settle_ms: Some(25),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(prepass.available);
    assert_eq!(prepass.blocker_lines.len(), 1);
    assert!(prepass.blocker_lines[0].starts_with("src/feature.ts:2:5 [ts 2304]"));
    assert!(!prepass.blocker_lines[0].contains("sk-ant-123456"));

    // Acceptance gate rejects when enabled (checked / verified).
    let rejected = evaluate_subagent_acceptance_gate(
        true,
        prepass.blocker_lines.clone(),
        vec!["src/feature.ts".to_owned()],
        "Updated feature.\nACCEPTANCE: passed".to_owned(),
        None,
        None,
        None,
    )
    .await;
    assert!(!rejected.accepted);
    assert_eq!(rejected.blockers.len(), 1);
    assert!(rejected.blockers[0].contains("src/feature.ts:2:5"));

    // Rollback switch: when acceptance/LSP prepass disabled, gate accepts.
    let rollback = evaluate_subagent_acceptance_gate(
        false,
        prepass.blocker_lines,
        vec!["src/feature.ts".to_owned()],
        "Updated feature.\nACCEPTANCE: passed".to_owned(),
        None,
        None,
        None,
    )
    .await;
    assert!(rollback.accepted);
    assert!(rollback.blockers.is_empty());

    // 2. Keeping only PREEXISTING_ERR + adding NEW_WARN (concern, not blocker) -> accepted!
    fs::write(&target_file, "export const a = PREEXISTING_ERR;\nexport const w = NEW_WARN;\n").unwrap();
    let warn_only = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace.clone(),
        changed_files: vec!["src/feature.ts".to_owned()],
        baseline_snapshots: baselines,
        signal: None,
        timeout_ms: None,
        settle_ms: Some(25),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(warn_only.blockers.is_empty());
    let accepted = evaluate_subagent_acceptance_gate(
        true,
        warn_only.blocker_lines,
        vec!["src/feature.ts".to_owned()],
        "Updated feature.\nACCEPTANCE: passed".to_owned(),
        None,
        None,
        None,
    )
    .await;
    assert!(accepted.accepted);

    // 3. Disabled LSP prepass never spawns LSP.
    let disabled = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: workspace,
        changed_files: vec!["src/feature.ts".to_owned()],
        baseline_snapshots: HashMap::new(),
        signal: None,
        timeout_ms: None,
        settle_ms: Some(10),
        enabled: false,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(!disabled.available);
    assert!(disabled.blockers.is_empty());
}
