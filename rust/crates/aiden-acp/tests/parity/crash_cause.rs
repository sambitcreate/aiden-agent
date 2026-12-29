//! port-of: main/services/acp/infrastructure.test.ts
//!
//! v0.75's cases of `main/services/acp/infrastructure.test.ts` and `runtime.test.ts` for the cause
//! of an agent's crash: the line picked from its last error output, and where it is shown.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aiden_acp::connection::{AcpClientCapabilityOptions, AcpConnection};
use aiden_acp::errors::{AcpHarnessErrorCode, MAX_STDERR_CAUSE_CODE_POINTS, extract_stderr_crash_cause};
use aiden_acp::harness::AcpLaunchPurpose;
use aiden_acp::process::{AcpProcess, AcpProcessOptions};
use aiden_acp::protocol::{ContentBlock, PromptRequest};
use aiden_acp::runtime::AcpRuntimeOptions;
use aiden_pi_ai::StopReason;
use aiden_shared::redaction::replace_secret_group;

use crate::runtime::{make_harness, run_turn};
use crate::support::{RecordingHost, assistant_text, user_message};

/// Forgets its registered secrets when the test ends.
struct SecretGroup(&'static str);

impl SecretGroup {
    fn new(group: &'static str, secret: &str) -> Self {
        replace_secret_group(group, [secret]);
        Self(group)
    }
}

impl Drop for SecretGroup {
    fn drop(&mut self) {
        replace_secret_group(self.0, [""; 0]);
    }
}

fn cause(lines: &[&str]) -> Option<String> {
    extract_stderr_crash_cause(&lines.join("\n"))
}

// rust-only: main's "extractStderrCrashCause prioritizes panic, OOM, fatal headers, and error lines over stack frames"
#[test]
fn the_crash_cause_prefers_panics_out_of_memory_fatal_headers_and_error_lines_over_stack_frames() {
    let picked = |lines: &[&str], expected: &str| assert_eq!(cause(lines).as_deref(), Some(expected));
    picked(
        &[
            "I1006 agent starting",
            "panic: runtime error: invalid memory address or nil pointer dereference",
            "[signal SIGSEGV: segmentation violation code=0x1 addr=0x0 pc=0x104a]",
            "",
            "goroutine 1 [running]:",
            "main.handlePrompt(0x1400012345)",
            "\t/app/cmd/agent/main.go:88 +0x1c",
        ],
        "panic: runtime error: invalid memory address or nil pointer dereference",
    );
    picked(
        &[
            "runtime: out of memory: cannot allocate 67108864-byte block (268435456 in use)",
            "fatal error: runtime: out of memory",
            "",
            "runtime stack:",
            "runtime.throw({0x104a1b2c0?, 0x16?})",
            "\t/usr/local/go/src/runtime/panic.go:1023 +0x5c",
        ],
        "fatal error: runtime: out of memory",
    );
    picked(
        &[
            "<--- Last few GCs --->",
            "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory",
            " 1: 0x104a1b2c0 node::Abort()",
        ],
        "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory",
    );
    picked(
        &[
            "Fatal Python error: Segmentation fault",
            "Current thread 0x00000001 (most recent call first):",
            "  File \"/app/agent.py\", line 42 in run",
        ],
        "Fatal Python error: Segmentation fault",
    );
    picked(
        &["SIGSEGV: segmentation violation", "PC=0x104a m=0 sigcode=1", "goroutine 0 [idle]:"],
        "SIGSEGV: segmentation violation",
    );
    picked(
        &[
            "Error: connect ECONNREFUSED 127.0.0.1:8080",
            "    at TCPConnectWrap.afterConnect [as oncomplete] (node:net:1605:16)",
        ],
        "Error: connect ECONNREFUSED 127.0.0.1:8080",
    );
    picked(&["first line", "   second   line\twith   spaces  "], "second line with spaces");
    assert_eq!(cause(&[""]), None);
    assert_eq!(extract_stderr_crash_cause("   \n\t\r\n  "), None);
    assert_eq!(extract_stderr_crash_cause("\u{1b}[31m   \u{1b}[0m\n"), None);
}

/// Each pattern of the four levels, against a later line of the level below it.
#[test]
fn every_level_of_the_crash_cause_outranks_the_next() {
    let levels: [&[&str]; 4] = [
        &["runtime: fatal error: runtime: out of memory", "v8: JavaScript heap out of memory"],
        &["[agent] panic: boom", "Fatal Python error: boom", "thread 'main' panicked at src/main.rs:4:5:"],
        &[
            "[signal SIGBUS: bus error",
            "SIGKILL",
            "fatal signal: 9",
            "Segmentation fault: 11",
            "Illegal instruction",
            "Abort trap: 6",
            "terminate called after throwing",
            "Assertion `x' failed.",
            "worker: out of memory",
        ],
        &[
            "TypeError: x is undefined",
            "[mcp] ERROR - lost",
            "npm ERR! code 1",
            "CRITICAL [db] down",
            "error: no such file",
            "E1006 12:00:01 failed to start",
            "spawn failed: No such file",
            "request timed out",
            "proxyconnect tcp",
            "invalid_grant",
        ],
    ];
    for (index, level) in levels.iter().enumerate() {
        let below = levels.get(index + 1).map_or("    at frame (x.js:1:1)", |next| next[0]);
        for line in *level {
            if *line == "npm ERR! code 1" {
                continue; // only a line that begins with `ERR!` counts
            }
            assert_eq!(cause(&["noise", line, below]).as_deref(), Some(*line), "level {index}");
        }
    }
    // The last line of the best level wins.
    assert_eq!(cause(&["Error: first", "Error: second", "done"]).as_deref(), Some("Error: second"));
}

// rust-only: main's "extractStderrCrashCause redacts secrets, URLs, and ANSI before bounding to 300 code points"
#[test]
fn the_crash_cause_hides_secrets_addresses_and_colours_before_it_is_cut_to_300_characters() {
    let opaque = "opaque-crash-secret-token-8821";
    let _group = SecretGroup::new("test:acp-stderr-crash-cause-opaque", opaque);
    let raw = format!(
        "\u{1b}[31mError: proxy failed at https://user:pw@proxy.internal/v1?token=qs123 Bearer super_secret_token_9999 {opaque}\u{1b}[0m\n    at main (/app/index.js:12:3)"
    );
    let cause = extract_stderr_crash_cause(&raw).unwrap();
    assert!(!cause.contains("\u{1b}["), "{cause}");
    for hidden in ["proxy.internal", "user:pw", "qs123", "super_secret_token_9999", opaque] {
        assert!(!cause.contains(hidden), "{hidden} in {cause}");
    }
    assert!(cause.contains("[redacted]"), "{cause}");

    // A secret across the 300th character is hidden before the cut.
    let long = format!("Error: {} Bearer boundary_secret_value_1234567890 trailing", "a".repeat(285));
    let bounded = extract_stderr_crash_cause(&long).unwrap();
    assert!(bounded.chars().count() <= MAX_STDERR_CAUSE_CODE_POINTS);
    assert!(bounded.ends_with('…'), "{bounded}");
    assert!(!bounded.contains("boundary_secret"), "{bounded}");

    let emoji = extract_stderr_crash_cause(&format!("Error: {}", "🚀".repeat(310))).unwrap();
    assert_eq!(emoji.chars().count(), MAX_STDERR_CAUSE_CODE_POINTS);
    assert!(emoji.ends_with("🚀…"));
}

#[cfg(unix)]
fn shell_agent(script: &str) -> Arc<AcpConnection> {
    let process = AcpProcess::spawn(AcpProcessOptions {
        command: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: std::env::temp_dir(),
        env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        on_stderr_line: None,
        on_raw_stderr_line: None,
        on_stdout_noise: None,
        on_spawn: None,
        on_exit: None,
    })
    .unwrap();
    AcpConnection::new(process, None, AcpClientCapabilityOptions::default())
}

// rust-only: main's "AcpConnection appends prioritized redacted stderr cause on process_exit and omits it when stderr is empty"
#[cfg(unix)]
#[tokio::test]
async fn a_failed_request_names_the_cause_of_the_agents_exit_and_only_the_code_without_error_output() {
    let opaque = "conn-exit-opaque-secret-3317";
    let _group = SecretGroup::new("test:acp-connection-exit-cause", opaque);
    let crash = |script: String| async move {
        let error = shell_agent(&script).initialize(None).await.unwrap_err();
        assert_eq!(error.code, AcpHarnessErrorCode::ProcessExit);
        error.message
    };
    assert_eq!(crash("exit 1".into()).await, "The agent stopped unexpectedly (code 1).");
    let panic = crash(format!(
        "printf '\\033[31mpanic: boom at https://u:p@secret.example/x Bearer tok_12345678 {opaque}\\033[0m\\ngoroutine 1 [running]:\\n' >&2; exit 2"
    ))
    .await;
    assert!(panic.starts_with("The agent stopped unexpectedly (code 2). panic: boom"), "{panic}");
    for hidden in ["\u{1b}[", "goroutine 1", "secret.example", "tok_12345678", opaque] {
        assert!(!panic.contains(hidden), "{hidden:?} in {panic}");
    }
    assert_eq!(
        crash("printf 'fatal error: runtime: out of memory\\nruntime stack:\\n' >&2; exit 2".into()).await,
        "The agent stopped unexpectedly (code 2). fatal error: runtime: out of memory"
    );
}

/// The two ways a request can fail before the exit is known: the agent's pipes close first.
#[cfg(unix)]
#[tokio::test]
async fn a_closed_pipe_reports_the_exit_and_an_agent_that_lingers_without_output_is_stopped() {
    let request = PromptRequest { session_id: "s-1".into(), prompt: vec![ContentBlock::Text { text: "hi".into() }] };
    // Its output ends a moment before it exits.
    let agent = shell_agent("exec 1>&-; sleep 0.2; echo 'panic: late' >&2; exit 4");
    let error = agent.prompt(&request).await.unwrap_err();
    assert_eq!(error.message, "The agent stopped unexpectedly (code 4). panic: late");

    // Its input ends: a request that can no longer be written waits for the exit too.
    let agent = shell_agent("exec 0<&-; sleep 0.4; echo 'panic: deaf' >&2; exit 5");
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(tokio::time::timeout(Duration::from_millis(100), agent.prompt(&request)).await);
    let error = agent.prompt(&request).await.unwrap_err();
    assert_eq!(error.message, "The agent stopped unexpectedly (code 5). panic: deaf");

    // It would never answer: a prompt has no time limit of its own.
    let agent = shell_agent("exec 1>&-; exec sleep 60");
    let error = tokio::time::timeout(Duration::from_secs(10), agent.prompt(&request)).await.unwrap().unwrap_err();
    assert_eq!(error.message, "The agent stopped unexpectedly (signal SIGTERM).");
}

// rust-only: main's "a crashed agent surfaces prioritized redacted stderr cause and recovers on the next turn"
#[tokio::test]
async fn a_crashed_agent_shows_the_cause_and_recovers_on_the_next_turn() {
    let opaque = "runtime-crash-opaque-secret-6612";
    let _group = SecretGroup::new("test:acp-runtime-crash-stderr", opaque);
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let turn = |text: String| run_turn(&h, vec![user_message(&text)], "chat-1", None, None, Vec::new(), None, None);

    let crashed = turn(format!(
        "crash:\u{1b}[31mpanic: upstream failed at https://u:p@internal.example/v1 Bearer secret_tok_4422 {opaque}\u{1b}[0m\ngoroutine 1 [running]:\nmain.runTurn()\n\t/app/turn.go:42 +0x1a"
    ))
    .await;
    assert_eq!(crashed.stop_reason, StopReason::Error);
    let message = crashed.error_message.unwrap_or_default();
    assert!(message.starts_with("The agent stopped unexpectedly (code 3). panic: upstream failed"), "{message}");
    for hidden in ["\u{1b}[", "goroutine 1", "internal.example", "secret_tok_4422", opaque] {
        assert!(!message.contains(hidden), "{hidden:?} in {message}");
    }

    let crashed = turn("crash:fatal error: runtime: out of memory\nruntime stack:\nruntime.throw()".into()).await;
    assert_eq!(
        crashed.error_message.as_deref(),
        Some("The agent stopped unexpectedly (code 3). fatal error: runtime: out of memory")
    );

    assert_eq!(assistant_text(&turn("echo:back-online".into()).await), "back-online");
    let launches = h.launcher.launches.lock().unwrap().iter().filter(|(p, _)| *p == AcpLaunchPurpose::Chat).count();
    assert_eq!(launches, 3);
    h.runtime.close().await;
}

// rust-only: main's "a crashed agent with empty stderr keeps the concise exit-code message"
#[tokio::test]
async fn a_crashed_agent_without_error_output_shows_only_its_exit_code() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    h.launcher.quiet_stderr.store(true, std::sync::atomic::Ordering::SeqCst);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let crashed = run_turn(&h, vec![user_message("crash:")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(crashed.error_message.as_deref(), Some("The agent stopped unexpectedly (code 3)."));
    h.runtime.close().await;
}
