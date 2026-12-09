//! port-of: main/services/hooks/hook-runner.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use aiden_hooks::{
    HookCommandHandler, HookEvent, HookHandlerResult, HookPayload, HookPermissionDecision, HookRawRun, HookRunInput,
    HookRunResultKind, interpret_hook_run, run_hook_command,
};
use serde_json::json;
use tempfile::TempDir;

fn temp_dir() -> (TempDir, String) {
    let d = tempfile::tempdir().expect("tempdir");
    let real = fs::canonicalize(d.path()).expect("realpath").to_string_lossy().into_owned();
    (d, real)
}

fn script(dir: &str, name: &str, body: &str) -> String {
    let file = Path::new(dir).join(name);
    fs::write(&file, format!("#!/bin/sh\n{body}\n")).expect("write script");
    let mut perms = fs::metadata(&file).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&file, perms).expect("chmod");
    file.to_string_lossy().into_owned()
}

async fn run(
    event: HookEvent,
    handler: HookCommandHandler,
    cwd: &str,
    payload: HookPayload,
    base_env: BTreeMap<String, String>,
) -> (HookRawRun, HookHandlerResult) {
    let fail_closed = handler.fail_closed == Some(true);
    let raw = run_hook_command(HookRunInput {
        event,
        handler,
        payload,
        cwd: cwd.to_owned(),
        session_id: "session-1".to_owned(),
        signal: None,
        base_env,
        shell: None,
        now: HookRunInput::default_now(),
        clock: HookRunInput::default_clock(),
    })
    .await;
    let res = interpret_hook_run(event, &raw, fail_closed);
    (raw, res)
}

/// ts: the payload arrives as JSON on stdin
#[tokio::test]
async fn payload_arrives_as_json_on_stdin() {
    let (_d, dir) = temp_dir();
    let out_file = Path::new(&dir).join("stdin.json");
    let hook = script(&dir, "capture.sh", &format!("cat > \"{}\"", out_file.display()));
    let mut p = HookPayload::new(HookEvent::PreToolUse, "session-1", &dir);
    p.tool_name = Some("Bash".to_owned());
    p.tool_input = json!({ "command": "ls -la" }).as_object().cloned();
    let (_, result) = run(HookEvent::PreToolUse, HookCommandHandler::command(hook), &dir, p, BTreeMap::new()).await;
    assert_eq!(result.result, HookRunResultKind::Ok);
    let received: HookPayload = serde_json::from_str(&fs::read_to_string(&out_file).expect("read")).expect("json");
    assert_eq!(received.hook_event_name, HookEvent::PreToolUse);
    assert_eq!(received.tool_name.as_deref(), Some("Bash"));
    assert_eq!(received.tool_input.map(serde_json::Value::Object), Some(json!({ "command": "ls -la" })));
}

/// ts: exit 0 with JSON can allow, deny or ask
#[tokio::test]
async fn exit_0_with_json_can_allow_deny_or_ask() {
    let (_d, dir) = temp_dir();
    for (name, expected) in [
        ("allow", HookPermissionDecision::Allow),
        ("deny", HookPermissionDecision::Deny),
        ("ask", HookPermissionDecision::Ask),
    ] {
        let hook = script(
            &dir,
            &format!("{name}.sh"),
            &format!(
                "cat >/dev/null\necho '{{\"hookSpecificOutput\":{{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"{name}\",\"permissionDecisionReason\":\"because {name}\"}}}}'"
            ),
        );
        let p = HookPayload::new(HookEvent::PreToolUse, "session-1", &dir);
        let (_, result) = run(HookEvent::PreToolUse, HookCommandHandler::command(hook), &dir, p, BTreeMap::new()).await;
        assert_eq!(result.decision, Some(expected));
        assert_eq!(result.reason.as_deref(), Some(format!("because {name}").as_str()));
    }
}

/// ts: exit 2 blocks with stderr as the reason
#[tokio::test]
async fn exit_2_blocks_with_stderr_as_reason() {
    let (_d, dir) = temp_dir();
    let hook = script(&dir, "block.sh", "cat >/dev/null\necho \"rm -rf is not allowed here\" >&2\nexit 2");
    let (_, pre) = run(
        HookEvent::PreToolUse,
        HookCommandHandler::command(&hook),
        &dir,
        HookPayload::new(HookEvent::PreToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_eq!(pre.decision, Some(HookPermissionDecision::Deny));
    assert_eq!(pre.reason.as_deref(), Some("rm -rf is not allowed here"));

    let (_, stop) = run(
        HookEvent::Stop,
        HookCommandHandler::command(&hook),
        &dir,
        HookPayload::new(HookEvent::Stop, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert!(stop.block);
    assert_eq!(stop.reason.as_deref(), Some("rm -rf is not allowed here"));
}

/// ts: any other exit code fails open unless the hook is set to fail closed
#[tokio::test]
async fn other_exit_code_fails_open_unless_fail_closed() {
    let (_d, dir) = temp_dir();
    let hook = script(&dir, "crash.sh", "cat >/dev/null\necho oops >&2\nexit 1");
    let (_, open) = run(
        HookEvent::PreToolUse,
        HookCommandHandler::command(&hook),
        &dir,
        HookPayload::new(HookEvent::PreToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_eq!(open.result, HookRunResultKind::Error);
    assert_eq!(open.decision, None);

    let mut fc = HookCommandHandler::command(&hook);
    fc.fail_closed = Some(true);
    let (_, closed) = run(
        HookEvent::PreToolUse,
        fc,
        &dir,
        HookPayload::new(HookEvent::PreToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_eq!(closed.decision, Some(HookPermissionDecision::Deny));
}

/// ts: a fail-closed hook whose output is cut off or says nothing readable blocks the tool
#[tokio::test]
async fn fail_closed_hook_with_garbled_output_blocks() {
    let (_d, dir) = temp_dir();
    let hook = script(&dir, "garbled.sh", "printf '%s' '{\"hookSpecificOutput\": {\"permissionDecision\": \"de'");
    let mut fc = HookCommandHandler::command(&hook);
    fc.fail_closed = Some(true);
    let (_, fail_closed) = run(
        HookEvent::PreToolUse,
        fc,
        &dir,
        HookPayload::new(HookEvent::PreToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_eq!(fail_closed.decision, Some(HookPermissionDecision::Deny));
    assert!(fail_closed.reason.as_deref().is_some_and(|r| r.contains("set to block when it fails")));

    let (_, open) = run(
        HookEvent::PreToolUse,
        HookCommandHandler::command(&hook),
        &dir,
        HookPayload::new(HookEvent::PreToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_ne!(open.decision, Some(HookPermissionDecision::Deny));

    let plain = script(&dir, "plain.sh", "echo all good");
    let mut plain_fc = HookCommandHandler::command(plain);
    plain_fc.fail_closed = Some(true);
    let (_, plain_res) = run(
        HookEvent::PreToolUse,
        plain_fc,
        &dir,
        HookPayload::new(HookEvent::PreToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_ne!(plain_res.decision, Some(HookPermissionDecision::Deny));
}

/// ts: a timeout on a fail-closed hook blocks the tool
#[tokio::test]
async fn timeout_on_fail_closed_hook_blocks() {
    let (_d, dir) = temp_dir();
    let hook = script(&dir, "slow.sh", "sleep 5");
    let mut h = HookCommandHandler::command(hook);
    h.timeout = Some(0.3);
    h.fail_closed = Some(true);
    let (raw, result) = run(
        HookEvent::PreToolUse,
        h,
        &dir,
        HookPayload::new(HookEvent::PreToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert!(raw.timed_out);
    assert!(raw.duration_ms < 4_000);
    assert_eq!(result.result, HookRunResultKind::Error);
    assert_eq!(result.decision, Some(HookPermissionDecision::Deny));
}

/// ts: the hook gets a minimal environment plus Aiden's variables and its allowlist
#[tokio::test]
async fn hook_gets_minimal_env_plus_aiden_vars_and_allowlist() {
    let (_d, dir) = temp_dir();
    let hook = script(&dir, "env.sh", "cat >/dev/null\nenv");
    let mut base_env = BTreeMap::new();
    base_env.insert("AIDEN_TEST_PLANTED_SECRET".to_owned(), "planted-secret-value".to_owned());
    base_env.insert("AIDEN_TEST_ALLOWED".to_owned(), "allowed-value".to_owned());
    let mut h = HookCommandHandler::command(hook);
    h.env_allow = Some(vec!["AIDEN_TEST_ALLOWED".to_owned()]);
    let mut p = HookPayload::new(HookEvent::PreToolUse, "session-1", &dir);
    p.tool_input = json!({ "path": "src/a.ts" }).as_object().cloned();
    let (raw, _) = run(HookEvent::PreToolUse, h, &dir, p, base_env).await;
    assert!(!raw.stdout.contains("planted-secret-value"));
    assert!(raw.stdout.lines().any(|l| l == "AIDEN_TEST_ALLOWED=allowed-value"));
    assert!(raw.stdout.lines().any(|l| l == "AIDEN_HOOK_EVENT=PreToolUse"));
    assert!(raw.stdout.lines().any(|l| l == "AIDEN_SESSION_ID=session-1"));
    assert!(raw.stdout.contains(&format!("AIDEN_PROJECT_DIR={dir}\n")));
    assert!(raw.stdout.contains(&format!("CLAUDE_PROJECT_DIR={dir}\n")));
    assert!(raw.stdout.contains(&format!("AIDEN_HOOK_FILE={}\n", Path::new(&dir).join("src/a.ts").display())));
}

/// ts: plain stdout becomes context only for events that take it
#[tokio::test]
async fn plain_stdout_becomes_context_only_for_allowed_events() {
    let (_d, dir) = temp_dir();
    let hook = script(&dir, "say.sh", "cat >/dev/null\necho \"Branch: main, 3 files changed\"");
    let (_, ss) = run(
        HookEvent::SessionStart,
        HookCommandHandler::command(&hook),
        &dir,
        HookPayload::new(HookEvent::SessionStart, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_eq!(ss.additional_context.as_deref(), Some("Branch: main, 3 files changed"));
    let (_, post) = run(
        HookEvent::PostToolUse,
        HookCommandHandler::command(&hook),
        &dir,
        HookPayload::new(HookEvent::PostToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert_eq!(post.additional_context, None);
}

/// ts: continue false asks Aiden to stop the turn
#[tokio::test]
async fn continue_false_asks_aiden_to_stop_turn() {
    let (_d, dir) = temp_dir();
    let hook = script(
        &dir,
        "halt.sh",
        "cat >/dev/null\necho '{\"continue\":false,\"stopReason\":\"Spending limit reached\",\"systemMessage\":\"Stopped by budget hook\"}'",
    );
    let (_, result) = run(
        HookEvent::PostToolUse,
        HookCommandHandler::command(hook),
        &dir,
        HookPayload::new(HookEvent::PostToolUse, "session-1", &dir),
        BTreeMap::new(),
    )
    .await;
    assert!(result.stop_turn);
    assert_eq!(result.stop_reason.as_deref(), Some("Spending limit reached"));
    assert_eq!(result.system_message.as_deref(), Some("Stopped by budget hook"));
}

/// ts: a hook that ignores its stdin still finishes cleanly
#[tokio::test]
async fn hook_ignoring_stdin_finishes_cleanly() {
    let (_d, dir) = temp_dir();
    let mut p = HookPayload::new(HookEvent::PreToolUse, "session-1", &dir);
    p.tool_input = json!({ "content": "x".repeat(512 * 1024) }).as_object().cloned();
    let (_, result) = run(HookEvent::PreToolUse, HookCommandHandler::command("true"), &dir, p, BTreeMap::new()).await;
    assert_eq!(result.result, HookRunResultKind::Ok);
}
