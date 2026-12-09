//! Run one command hook and interpret its exit code and output
//! (`main/services/hooks/hook-runner.ts`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::{Clock, SystemClock};
use aiden_tools::bounded_shell::{BoundedShellOptions, BoundedShellResult, run_bounded_shell_command};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::aliases::tool_input_file;
use crate::config::{clamp_hook_timeout, normalize_lexical_path};
use crate::types::{HookCommandHandler, HookEvent, HookPayload, HookPermissionDecision, HookRunResultKind};

pub const HOOK_OUTPUT_LIMIT_BYTES: usize = 64 * 1024;
const EXCERPT_CHARS: usize = 2_000;

const BASE_ENV_NAMES: &[&str] = &["PATH", "HOME", "LANG", "LC_ALL", "TMPDIR", "USER", "SHELL"];
const FALLBACK_PATH: &str = "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Input to [`build_hook_env`].
#[derive(Debug, Clone)]
pub struct HookEnvInput<'a> {
    pub event: HookEvent,
    pub project_dir: &'a str,
    pub session_id: &'a str,
    pub file: Option<&'a str>,
    pub env_allow: Option<&'a [String]>,
}

/// Build the hardened environment for a hook run.
pub fn build_hook_env(base: &BTreeMap<String, String>, input: &HookEnvInput<'_>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for &name in BASE_ENV_NAMES {
        if let Some(value) = base.get(name) {
            env.insert(name.to_owned(), value.clone());
        }
    }
    env.entry("PATH".to_owned()).or_insert_with(|| FALLBACK_PATH.to_owned());
    env.entry("LANG".to_owned()).or_insert_with(|| "en_US.UTF-8".to_owned());
    if let Some(allow) = input.env_allow {
        for name in allow {
            if !env.contains_key(name)
                && let Some(value) = base.get(name)
            {
                env.insert(name.clone(), value.clone());
            }
        }
    }
    env.insert("AIDEN_PROJECT_DIR".to_owned(), input.project_dir.to_owned());
    env.insert("CLAUDE_PROJECT_DIR".to_owned(), input.project_dir.to_owned());
    env.insert("AIDEN_HOOK_EVENT".to_owned(), input.event.as_str().to_owned());
    env.insert("AIDEN_SESSION_ID".to_owned(), input.session_id.to_owned());
    if let Some(file) = input.file {
        env.insert("AIDEN_HOOK_FILE".to_owned(), file.to_owned());
    }
    env
}

/// Injectable shell runner for tests.
pub type ShellRunner = Arc<dyn Fn(BoundedShellOptions) -> Result<BoundedShellResult, String> + Send + Sync>;

/// Raw outcome of running one hook command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRawRun {
    pub started_at: i64,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output_limit_exceeded: bool,
    pub aborted: bool,
    pub stdout: String,
    pub stderr: String,
    pub spawn_error: Option<String>,
}

/// Input to [`run_hook_command`].
pub struct HookRunInput {
    pub event: HookEvent,
    pub handler: HookCommandHandler,
    pub payload: HookPayload,
    pub cwd: String,
    pub session_id: String,
    pub signal: Option<CancellationToken>,
    pub base_env: BTreeMap<String, String>,
    pub shell: Option<ShellRunner>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub clock: Arc<dyn Clock>,
}

impl HookRunInput {
    pub fn default_now() -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let clock = SystemClock::new();
        Arc::new(move || clock.now_ms())
    }

    pub fn default_clock() -> Arc<dyn Clock> {
        Arc::new(SystemClock::new())
    }
}

/// Execute one hook command with JSON payload on stdin, hardened env, deadline and output cap.
pub async fn run_hook_command(input: HookRunInput) -> HookRawRun {
    let started_at = (input.now)();
    let file_abs = tool_input_file(input.payload.tool_input.as_ref()).map(|f| {
        let p = Path::new(f);
        if p.is_absolute() {
            normalize_lexical_path(f)
        } else {
            normalize_lexical_path(&Path::new(&input.cwd).join(p).to_string_lossy())
        }
    });
    let env_map = build_hook_env(
        &input.base_env,
        &HookEnvInput {
            event: input.event,
            project_dir: &input.cwd,
            session_id: &input.session_id,
            file: file_abs.as_deref(),
            env_allow: input.handler.env_allow.as_deref(),
        },
    );
    let env_vec: Vec<(String, String)> = env_map.into_iter().collect();
    let timeout_ms = (clamp_hook_timeout(input.handler.timeout, input.handler.runs_async) * 1000.0).round() as u64;
    let stdin_json = serde_json::to_string(&input.payload).unwrap_or_default();

    let abort_signal = input.signal.as_ref().map(|token| {
        let sig = AbortSignal::new();
        if token.is_cancelled() {
            sig.abort();
        } else {
            let token_clone = token.clone();
            let sig_clone = sig.clone();
            tokio::spawn(async move {
                token_clone.cancelled().await;
                sig_clone.abort();
            });
        }
        sig
    });

    let opts = BoundedShellOptions {
        command: input.handler.command,
        cwd: PathBuf::from(input.cwd),
        env: env_vec,
        timeout: Duration::from_millis(timeout_ms),
        max_output_bytes: HOOK_OUTPUT_LIMIT_BYTES,
        signal: abort_signal,
        input: Some(stdin_json),
        clock: input.clock,
    };

    let shell = input.shell;
    let res = tokio::task::spawn_blocking(move || match shell {
        Some(f) => f(opts),
        None => run_bounded_shell_command(&opts).map_err(|e| e.to_string()),
    })
    .await;

    let duration_ms = ((input.now)() - started_at).max(0) as u64;
    match res {
        Ok(Ok(r)) => HookRawRun {
            started_at,
            duration_ms,
            exit_code: r.exit_code,
            timed_out: r.timed_out,
            output_limit_exceeded: r.output_limit_exceeded,
            aborted: r.aborted,
            stdout: r.stdout,
            stderr: r.stderr,
            spawn_error: None,
        },
        Ok(Err(err)) => HookRawRun {
            started_at,
            duration_ms,
            exit_code: None,
            timed_out: false,
            output_limit_exceeded: false,
            aborted: false,
            stdout: String::new(),
            stderr: String::new(),
            spawn_error: Some(err),
        },
        Err(join_err) => HookRawRun {
            started_at,
            duration_ms,
            exit_code: None,
            timed_out: false,
            output_limit_exceeded: false,
            aborted: false,
            stdout: String::new(),
            stderr: String::new(),
            spawn_error: Some(join_err.to_string()),
        },
    }
}

/// One hook's answer, after applying the protocol for its event.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HookHandlerResult {
    pub result: HookRunResultKind,
    pub decision: Option<HookPermissionDecision>,
    pub block: bool,
    pub reason: Option<String>,
    pub updated_input: Option<Map<String, Value>>,
    pub additional_context: Option<String>,
    pub stop_turn: bool,
    pub stop_reason: Option<String>,
    pub system_message: Option<String>,
    pub error: Option<String>,
    pub excerpt: String,
}

fn is_plain_context_event(event: HookEvent) -> bool {
    matches!(event, HookEvent::SessionStart | HookEvent::UserPromptSubmit)
}

fn is_blocking_event(event: HookEvent) -> bool {
    matches!(event, HookEvent::PostToolUse | HookEvent::UserPromptSubmit | HookEvent::Stop | HookEvent::SubagentStop)
}

fn excerpt_of(run: &HookRawRun) -> String {
    let parts: Vec<&str> = [run.stdout.trim(), run.stderr.trim()].into_iter().filter(|s| !s.is_empty()).collect();
    let text = parts.join("\n");
    if text.chars().count() > EXCERPT_CHARS {
        let prefix: String = text.chars().take(EXCERPT_CHARS).collect();
        format!("{prefix}…")
    } else {
        text
    }
}

fn string_field(record: &Map<String, Value>, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
}

fn parse_permission_decision(value: Option<&Value>) -> Option<HookPermissionDecision> {
    match value.and_then(Value::as_str) {
        Some("allow") => Some(HookPermissionDecision::Allow),
        Some("deny") => Some(HookPermissionDecision::Deny),
        Some("ask") => Some(HookPermissionDecision::Ask),
        _ => None,
    }
}

fn parse_json_object(text: &str) -> Option<Map<String, Value>> {
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn unreadable_tool_decision(stdout: &str, output: Option<&Map<String, Value>>) -> Option<&'static str> {
    let Some(output) = output else {
        return if stdout.trim().starts_with('{') { Some("printed JSON Aiden couldn't read") } else { None };
    };
    let specific = output.get("hookSpecificOutput").and_then(Value::as_object);
    let given = specific.and_then(|s| s.get("permissionDecision"));
    if given.is_some() && parse_permission_decision(given).is_none() {
        return Some("gave a decision Aiden doesn't know");
    }
    if given.is_none()
        && let Some(dec) = output.get("decision")
        && dec.as_str() != Some("approve")
        && dec.as_str() != Some("block")
    {
        return Some("gave a decision Aiden doesn't know");
    }
    None
}

/// Apply Claude Code's exit-code and output protocol to one finished run.
pub fn interpret_hook_run(event: HookEvent, run: &HookRawRun, fail_closed: bool) -> HookHandlerResult {
    let excerpt = excerpt_of(run);
    let empty = |result: HookRunResultKind| HookHandlerResult {
        result,
        decision: None,
        block: false,
        reason: None,
        updated_input: None,
        additional_context: None,
        stop_turn: false,
        stop_reason: None,
        system_message: None,
        error: None,
        excerpt: excerpt.clone(),
    };

    let failure = if let Some(ref spawn_error) = run.spawn_error {
        Some(format!("could not start: {spawn_error}"))
    } else if run.aborted {
        Some("was cancelled".to_owned())
    } else if run.timed_out {
        Some("timed out".to_owned())
    } else if run.output_limit_exceeded {
        Some("printed more output than Aiden allows".to_owned())
    } else if run.exit_code != Some(0) && run.exit_code != Some(2) {
        let code = run.exit_code.map_or_else(|| "unknown".to_owned(), |c| c.to_string());
        Some(format!("exited with code {code}"))
    } else {
        None
    };

    if let Some(failure) = failure {
        let mut res = empty(HookRunResultKind::Error);
        if event == HookEvent::PreToolUse && fail_closed && !run.aborted {
            res.decision = Some(HookPermissionDecision::Deny);
            res.reason = Some(format!("The hook {failure}, and it is set to block when it fails."));
        }
        res.error = Some(failure);
        return res;
    }

    if run.exit_code == Some(2) {
        let reason =
            if run.stderr.trim().is_empty() { "Blocked by hook.".to_owned() } else { run.stderr.trim().to_owned() };
        if event == HookEvent::PreToolUse {
            let mut res = empty(HookRunResultKind::Blocked);
            res.decision = Some(HookPermissionDecision::Deny);
            res.reason = Some(reason);
            return res;
        }
        if is_blocking_event(event) {
            let mut res = empty(HookRunResultKind::Blocked);
            res.block = true;
            res.reason = Some(reason);
            return res;
        }
        let mut res = empty(HookRunResultKind::Ok);
        res.system_message = Some(reason);
        return res;
    }

    let output = parse_json_object(&run.stdout);
    if event == HookEvent::PreToolUse
        && fail_closed
        && let Some(unreadable) = unreadable_tool_decision(&run.stdout, output.as_ref())
    {
        let mut res = empty(HookRunResultKind::Error);
        res.decision = Some(HookPermissionDecision::Deny);
        res.reason = Some(format!("The hook {unreadable}, and it is set to block when it fails."));
        res.error = Some(unreadable.to_owned());
        return res;
    }

    let Some(output) = output else {
        let mut res = empty(HookRunResultKind::Ok);
        let text = run.stdout.trim();
        if is_plain_context_event(event) && !text.is_empty() {
            res.additional_context = Some(text.to_owned());
        }
        return res;
    };

    let mut parsed = empty(HookRunResultKind::Ok);
    let empty_map = Map::new();
    let specific = output.get("hookSpecificOutput").and_then(Value::as_object).unwrap_or(&empty_map);
    let reason = string_field(specific, "permissionDecisionReason").or_else(|| string_field(&output, "reason"));
    parsed.additional_context = string_field(specific, "additionalContext");
    parsed.system_message = string_field(&output, "systemMessage");
    if output.get("continue").and_then(Value::as_bool) == Some(false) {
        parsed.stop_turn = true;
        parsed.stop_reason = string_field(&output, "stopReason");
    }

    if event == HookEvent::PreToolUse {
        let legacy = match output.get("decision").and_then(Value::as_str) {
            Some("approve") => Some(HookPermissionDecision::Allow),
            Some("block") => Some(HookPermissionDecision::Deny),
            _ => None,
        };
        let decision = parse_permission_decision(specific.get("permissionDecision")).or(legacy);
        if let Some(decision) = decision {
            parsed.decision = Some(decision);
            parsed.result = match decision {
                HookPermissionDecision::Deny => HookRunResultKind::Blocked,
                HookPermissionDecision::Ask => HookRunResultKind::Asked,
                HookPermissionDecision::Allow => HookRunResultKind::Ok,
            };
            parsed.reason = reason;
        }
        if let Some(updated) = specific.get("updatedInput").and_then(Value::as_object) {
            parsed.updated_input = Some(updated.clone());
        }
    } else if is_blocking_event(event) && output.get("decision").and_then(Value::as_str) == Some("block") {
        parsed.block = true;
        parsed.result = HookRunResultKind::Blocked;
        parsed.reason = Some(reason.unwrap_or_else(|| "Blocked by hook.".to_owned()));
    }

    parsed
}
