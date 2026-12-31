//! port-of: main/services/agent-command-environment.test.ts
//!
//! What a shell command of an agent reads that nobody can answer, against what a terminal gets.

use std::sync::Arc;
use std::time::Duration;

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::env::{Environment, agent_command_environment, agent_shell_command_environment};
use aiden_git::executable::ExecPlatform;
use aiden_json::json;
use aiden_shared::agent_command_environment::NON_INTERACTIVE_SHELL_ENV;
use aiden_tools::bounded_shell::{
    BoundedShellOptions, agent_program_env, agent_run_command_env, run_bounded_shell_command,
};
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
use aiden_tools::seam::ToolCall;

const PATH: &str = "/usr/bin:/bin";

fn environment(pairs: &[(&str, &str)]) -> Environment {
    pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
}

/// ts: NON_INTERACTIVE_SHELL_ENV is frozen and defines all non-interactive defaults
#[test]
fn the_non_interactive_defaults() {
    let expected = [
        ("CARGO_TERM_PROGRESS_WHEN", "never"),
        ("COLORTERM", ""),
        ("DEBIAN_FRONTEND", "noninteractive"),
        ("GH_PAGER", "cat"),
        ("GIT_EDITOR", "false"),
        ("GIT_PAGER", "cat"),
        ("GIT_SEQUENCE_EDITOR", "false"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("NO_COLOR", "1"),
        ("PAGER", "cat"),
        ("PIP_NO_INPUT", "1"),
        ("PIP_PROGRESS_BAR", "off"),
        ("TERM", "dumb"),
    ];
    let mut defaults = NON_INTERACTIVE_SHELL_ENV;
    defaults.sort_unstable();
    assert_eq!(defaults, expected);
}

/// ts: agentShellCommandEnvironment overrides inherited host terminal, pager, editor, and package manager settings
#[test]
fn a_command_does_not_inherit_the_settings_of_a_terminal() {
    let parent = [
        ("PATH", PATH),
        ("HOME", "/Users/example"),
        ("TERM", "xterm-256color"),
        ("NO_COLOR", "0"),
        ("COLORTERM", "truecolor"),
        ("PAGER", "less"),
        ("GIT_PAGER", "delta"),
        ("GH_PAGER", "less -R"),
        ("GIT_TERMINAL_PROMPT", "1"),
        ("GIT_EDITOR", "vim"),
        ("GIT_SEQUENCE_EDITOR", "code --wait"),
        ("DEBIAN_FRONTEND", "dialog"),
        ("CARGO_TERM_PROGRESS_WHEN", "always"),
        ("PIP_NO_INPUT", "0"),
        ("PIP_PROGRESS_BAR", "on"),
        ("GH_TOKEN", "ghp_tooling"),
        ("NPM_TOKEN", "npm_tooling"),
    ];
    let mut expected = environment(&NON_INTERACTIVE_SHELL_ENV);
    expected.extend(environment(&[
        ("PATH", PATH),
        ("HOME", "/Users/example"),
        ("GH_TOKEN", "ghp_tooling"),
        ("NPM_TOKEN", "npm_tooling"),
    ]));
    assert_eq!(agent_shell_command_environment(&EnvSnapshot::from_pairs(parent), ExecPlatform::Linux), expected);
}

/// ts: agentShellCommandEnvironment strips AIDEN_* secrets while keeping non-secret AIDEN_* vars and macOS PATH
#[test]
fn a_command_gets_no_credential_of_aidens() {
    let parent = EnvSnapshot::from_pairs([
        ("HOME", "/Users/example"),
        ("PATH", PATH),
        ("AIDEN_IMAGE_FAL_KEY", "secret-key"),
        ("AIDEN_API_SECRET", "secret-value"),
        ("aiden_custom_token", "lower-token"),
        ("AIDEN_PASSWORD", "pw"),
        ("AIDEN_CREDENTIAL", "cred"),
        ("AIDEN_CONFIG_DIR", "/tmp/aiden-config"),
        ("GH_TOKEN", "gh-token"),
        ("NPM_TOKEN", "npm-token"),
    ]);
    let mut expected = environment(&NON_INTERACTIVE_SHELL_ENV);
    expected.extend(environment(&[
        ("HOME", "/Users/example"),
        ("PATH", "/usr/bin:/bin:/Users/example/.local/bin:/opt/homebrew/bin:/usr/local/bin:/opt/local/bin"),
        ("AIDEN_CONFIG_DIR", "/tmp/aiden-config"),
        ("GH_TOKEN", "gh-token"),
        ("NPM_TOKEN", "npm-token"),
    ]));
    assert_eq!(agent_shell_command_environment(&parent, ExecPlatform::Darwin), expected);
}

/// ts: agentCommandEnvironment leaves host terminal variables untouched for interactive PTYs
#[test]
fn a_terminal_keeps_the_persons_settings() {
    let pairs = [
        ("PATH", PATH),
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("PAGER", "less"),
        ("GIT_EDITOR", "vim"),
        ("AIDEN_SAMPLE_TOKEN", "kept-in-base-env"),
    ];
    let parent = EnvSnapshot::from_pairs(pairs);
    assert_eq!(agent_command_environment(&parent, ExecPlatform::Linux), environment(&pairs));
    // What the app gives a terminal: the same without its own credentials.
    let mut program: Environment = agent_program_env(&parent).into_iter().collect();
    program.remove("PATH");
    assert_eq!(program, environment(&pairs[1..5]));
}

/// ts: caller overrides merged after agentShellCommandEnvironment take precedence
#[test]
fn what_a_caller_adds_afterwards_wins() {
    let parent = EnvSnapshot::from_pairs([("PATH", PATH), ("TERM", "xterm-256color")]);
    let base = agent_shell_command_environment(&parent, ExecPlatform::Linux);
    let mut merged = base.clone();
    merged.extend(environment(&[("TERM", "xterm-256color"), ("PAGER", "less"), ("NO_COLOR", "")]));
    let value = |env: &Environment, name: &str| env.get(name).cloned();
    assert_eq!(value(&merged, "TERM").as_deref(), Some("xterm-256color"));
    assert_eq!(value(&merged, "PAGER").as_deref(), Some("less"));
    assert_eq!(value(&merged, "NO_COLOR").as_deref(), Some(""));
    assert_eq!(value(&merged, "GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
    assert_eq!(value(&base, "TERM").as_deref(), Some("dumb"));
}

const SHOW: &str = r#"printf "%s|%s|%s" "$TERM" "$PAGER" "$GIT_TERMINAL_PROMPT""#;

/// ts: inline shell variable assignments override inherited non-interactive defaults
#[test]
fn what_a_command_sets_for_itself_wins() {
    let parent = EnvSnapshot::from_pairs([("PATH", PATH), ("TERM", "xterm-256color"), ("PAGER", "less")]);
    let run = |command: String| {
        let options = BoundedShellOptions {
            command,
            cwd: std::env::temp_dir(),
            env: agent_run_command_env(&parent),
            timeout: Duration::from_secs(10),
            max_output_bytes: 64 * 1024,
            signal: None,
            input: None,
            clock: Arc::new(SystemClock::new()),
        };
        let result = run_bounded_shell_command(&options).expect("spawned");
        (result.exit_code, result.stdout)
    };
    assert_eq!(run(SHOW.to_owned()), (Some(0), "dumb|cat|0".to_owned()));
    let inline = format!("TERM=xterm-256color PAGER=less /bin/sh -c '{SHOW}'");
    assert_eq!(run(inline), (Some(0), "xterm-256color|less|0".to_owned()));
}

/// rust: `run_command` adds them itself, so no host can hand an agent's command a terminal's settings.
#[test]
fn run_command_adds_the_defaults_to_any_hosts_environment() {
    let folder = tempfile::tempdir().unwrap();
    let env = [("PATH", PATH), ("TERM", "xterm-256color"), ("PAGER", "less")];
    let env = env.map(|(name, value)| (name.to_owned(), value.to_owned())).to_vec();
    let tools = build_coding_tools(folder.path(), CodingToolsOptions::new(env, Arc::new(SystemClock::new())));
    let run = tools.iter().find(|tool| tool.name == "run_command").unwrap();
    let call = ToolCall::new("call", json!({ "command": SHOW, "description": "Shows the settings" }));
    let shown = run.call(&call, None).unwrap_or_else(|error| panic!("{}", error.message));
    assert_eq!(shown.first_text().unwrap().trim(), "dumb|cat|0");
}
