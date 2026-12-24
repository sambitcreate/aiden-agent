//! port-of: packages/cli/tests/runtime.test.mjs

use std::collections::BTreeSet;
use std::io::{self, Read as _, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_server::daemon_turns::{
    CLI_COMMANDS, CLI_PACKAGE_VERSION, DELETED_WORKING_DIRECTORY_MESSAGE, OpenAiChatGptOAuthConfig,
    REMOVED_INTERACTIVE_CLI_MESSAGE, filter_runtime_warnings, guarded_http_get, openai_chatgpt_oauth_login,
    openai_chatgpt_oauth_login_with_config, static_cli_answer,
};

const AIDEN_SERVER_BIN: &str = env!("CARGO_BIN_EXE_aiden-server");

struct CliSubprocessOutput {
    status: i32,
    stdout: String,
    stderr: String,
}

fn strip_libtest_prefix(raw: &str) -> String {
    let trimmed =
        raw.strip_prefix("\nrunning 1 test\n").or_else(|| raw.strip_prefix("running 1 test\n")).unwrap_or(raw);
    trimmed.to_owned()
}

struct CliSandbox {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    agent_dir: PathBuf,
    wrapper: PathBuf,
}

impl CliSandbox {
    fn new() -> Self {
        let tmp = tempfile::Builder::new().prefix("aiden-rt-").tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("home");
        let agent_dir = root.join("agent");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::set_permissions(&agent_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let wrapper = PathBuf::from(AIDEN_SERVER_BIN);
        Self { _tmp: tmp, home, agent_dir, wrapper }
    }

    fn run(&self, args: &[&str]) -> CliSubprocessOutput {
        self.run_in(args, None)
    }

    fn run_in(&self, args: &[&str], cwd: Option<&Path>) -> CliSubprocessOutput {
        let mut cmd = Command::new(&self.wrapper);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("HOME", &self.home)
            .env("AIDEN_CODING_AGENT_DIR", &self.agent_dir)
            .env("AIDEN_DAEMON_TURNS_WRAPPER", &self.wrapper)
            .env("PI_OFFLINE", "1");
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let out = cmd.output().expect("spawn CLI subprocess");
        CliSubprocessOutput {
            status: out.status.code().unwrap_or(-1),
            stdout: strip_libtest_prefix(&String::from_utf8_lossy(&out.stdout)),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }
}

/// ts: --version reports the Aiden CLI version
#[test]
fn version_reports_the_aiden_cli_version() {
    let sb = CliSandbox::new();
    let out = sb.run(&["--version"]);
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert_eq!(out.stdout.trim(), CLI_PACKAGE_VERSION);
}

/// ts: --version answers before the runtime loads
#[test]
fn version_answers_before_the_runtime_loads() {
    let sb = CliSandbox::new();
    let out = sb.run(&["--version"]);
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert_eq!(static_cli_answer(&["--version"], None).as_deref(), Some("0.1.0\n"));
}

/// ts: an Aiden command whose reader has already closed exits quietly
#[test]
fn an_aiden_command_whose_reader_has_already_closed_exits_quietly() {
    let sb = CliSandbox::new();
    // Spawn a real OS child with a piped stdout, immediately close the read end (just like
    // `aiden help | true` in TS), and verify the child exits 0 with no EPIPE error on stderr.
    let mut child = Command::new(&sb.wrapper)
        .args(["help"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("HOME", &sb.home)
        .env("AIDEN_CODING_AGENT_DIR", &sb.agent_dir)
        .env("PI_OFFLINE", "1")
        .spawn()
        .expect("spawn help child");
    // Drop the parent's stdout reader immediately so writing triggers real kernel EPIPE.
    drop(child.stdout.take());
    let mut stderr = String::new();
    if let Some(mut err_pipe) = child.stderr.take() {
        err_pipe.read_to_string(&mut stderr).ok();
    }
    let status = child.wait().expect("wait for child");
    assert_eq!(status.code(), Some(0), "stderr={stderr}");
    assert!(!stderr.contains("EPIPE") && !stderr.contains("Broken pipe"), "stderr={stderr}");
}

/// ts: a deleted current folder gets one plain line instead of a crash
#[test]
fn a_deleted_current_folder_gets_one_plain_line_instead_of_a_crash() {
    let sb = CliSandbox::new();
    let doomed = sb.home.join("gone");
    std::fs::create_dir(&doomed).unwrap();
    // Real shell enters the directory, removes it, then execs the CLI process there so the kernel's
    // getcwd() genuinely returns ENOENT.
    let out = Command::new("/bin/sh")
        .args([
            "-c",
            "cd \"$1\" && rmdir \"$1\" && exec \"$2\" mcp list",
            "sh",
            &doomed.to_string_lossy(),
            &sb.wrapper.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("HOME", &sb.home)
        .env("AIDEN_CODING_AGENT_DIR", &sb.agent_dir)
        .env("PI_OFFLINE", "1")
        .output()
        .expect("spawn deleted-cwd shell");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr={stderr}");
    // On macOS `/bin/sh` itself may emit a `shell-init: ... getcwd` warning before execing the
    // binary; check that the binary's own stderr line is the exact plain message.
    let binary_lines: Vec<&str> = stderr.lines().filter(|line| !line.starts_with("shell-init:")).collect();
    assert_eq!(binary_lines, vec![DELETED_WORKING_DIRECTORY_MESSAGE], "stderr={stderr}");
    assert!(!stderr.contains("uv_cwd"));
}

/// ts: aiden help lists the Aiden commands
#[test]
fn aiden_help_lists_the_aiden_commands() {
    let sb = CliSandbox::new();
    let out = sb.run(&["help"]);
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(out.stdout.starts_with("Aiden commands:"), "{}", out.stdout);
    assert!(out.stdout.lines().any(|l| l.starts_with("  workspace ")));
}

/// ts: every command aiden help lists is accepted, and every accepted command is listed
#[test]
fn every_command_aiden_help_lists_is_accepted_and_every_accepted_command_is_listed() {
    let sb = CliSandbox::new();
    let out = sb.run(&["help"]);
    assert_eq!(out.status, 0, "{}", out.stderr);
    let listed: BTreeSet<String> = out
        .stdout
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("  ")?;
            let first = rest.split_whitespace().next()?;
            if first.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && first.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            {
                Some(first.to_owned())
            } else {
                None
            }
        })
        .collect();
    let accepted: BTreeSet<String> = CLI_COMMANDS.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(listed, accepted);
}

/// ts: the SQLite experimental warning is filtered and other warnings are not
#[test]
fn the_sqlite_experimental_warning_is_filtered_and_other_warnings_are_not() {
    let emitted = filter_runtime_warnings(&[
        ("SQLite is an experimental feature and might change at any time", Some("ExperimentalWarning")),
        ("Probe feature is experimental", Some("ExperimentalWarning")),
        ("SQLite probe without a type", None),
    ]);
    assert_eq!(emitted.len(), 2);
    assert!(!emitted.iter().any(|w| w.contains("SQLite is an experimental feature")));
    assert!(emitted.iter().any(|w| w == "ExperimentalWarning: Probe feature is experimental"));
    assert!(emitted.iter().any(|w| w == "Warning: SQLite probe without a type"));
}

/// ts: bare aiden and --help print the command list, serve first
#[test]
fn bare_aiden_and_help_print_the_command_list_serve_first() {
    let sb = CliSandbox::new();
    for args in [&[][..], &["--help"][..], &["-h"][..]] {
        let out = sb.run(args);
        assert_eq!(out.status, 0, "{args:?}: {}", out.stderr);
        assert_eq!(out.stderr, "", "{args:?}");
        let cmds: Vec<&str> = out
            .stdout
            .lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("  ")?;
                let first = rest.split_whitespace().next()?;
                (!first.is_empty() && !line.starts_with("   ")).then_some(first)
            })
            .collect();
        assert_eq!(cmds.first().copied(), Some("serve"), "{args:?}");
        assert!(cmds.contains(&"remote") && cmds.contains(&"auth"), "{}", out.stdout);
        assert!(!cmds.contains(&"theme") && !cmds.contains(&"reset"), "{}", out.stdout);
    }
}

/// ts: modes and flags of the removed interactive CLI exit non-zero with one line
#[test]
fn modes_and_flags_of_the_removed_interactive_cli_exit_nonzero_with_one_line() {
    let sb = CliSandbox::new();
    let cases: &[&[&str]] = &[
        &["-p", "hi"],
        &["--mode", "rpc"],
        &["--mode", "json", "hi"],
        &["--list-models"],
        &["--tui-mode", "fullscreen"],
        &["--theme", "dark"],
        &["fix the failing test"],
        &["theme", "import"],
        &["reset"],
    ];
    for args in cases {
        let out = sb.run(args);
        assert_ne!(out.status, 0, "{args:?}");
        assert_eq!(out.stdout, "", "{args:?}");
        assert_eq!(out.stderr, format!("{REMOVED_INTERACTIVE_CLI_MESSAGE}\n"), "{args:?}");
    }
}

/// ts: an unknown word gets an unknown-command line, with a suggestion for a near miss
#[test]
fn an_unknown_word_gets_an_unknown_command_line_with_suggestion_for_near_miss() {
    let sb = CliSandbox::new();

    let typo = sb.run(&["bot", "list"]);
    assert_eq!(typo.status, 1);
    assert_eq!(typo.stdout, "");
    assert_eq!(typo.stderr, "aiden: unknown command \"bot\". Did you mean `aiden bots`? Run `aiden help`.\n");

    let unrelated = sb.run(&["frobnicate"]);
    assert_eq!(unrelated.status, 1);
    assert_eq!(unrelated.stderr, "aiden: unknown command \"frobnicate\". Run `aiden help`.\n");

    let hostile = sb.run(&["bad\u{001b}[2J\u{001b}]52;c;aGk=\u{0007}\u{202e}evil\u{200b}zw\u{2060}j"]);
    assert_eq!(hostile.status, 1);
    assert_eq!(
        hostile.stderr,
        "aiden: unknown command \"bad\\u{1b}[2J\\u{1b}]52;c;aGk=\\u{7}\\u{202e}evil\\u{200b}zw\\u{2060}j\". Run `aiden help`.\n"
    );

    let huge_arg = "x".repeat(100_000);
    let huge = sb.run(&[&huge_arg]);
    assert_eq!(huge.status, 1);
    assert_eq!(huge.stderr, format!("aiden: unknown command \"{}…\". Run `aiden help`.\n", "x".repeat(64)));

    for args in [&["--frobnicate"][..], &["selfcheck"][..], &["chat"][..]] {
        let removed = sb.run(args);
        assert_eq!(removed.status, 1, "{args:?}");
        assert_eq!(removed.stderr, format!("{REMOVED_INTERACTIVE_CLI_MESSAGE}\n"), "{args:?}");
    }
}

/// ts: an unknown command leaves a pending MCP migration alone; a real command runs it
#[test]
fn an_unknown_command_leaves_a_pending_mcp_migration_alone_a_real_command_runs_it() {
    let sb = CliSandbox::new();
    let legacy = aiden_json::to_string(&json!([
        { "id": "old", "name": "Existing server", "enabled": false, "transport": "stdio", "command": "example" }
    ]));
    std::fs::write(sb.agent_dir.join("mcp.json"), &legacy).unwrap();

    assert_eq!(sb.run(&["bot"]).status, 1);
    assert_eq!(std::fs::read_to_string(sb.agent_dir.join("mcp.json")).unwrap(), legacy);
    assert!(!sb.agent_dir.join("aiden-mcp.json").exists());

    let list = sb.run(&["mcp", "list"]);
    assert_eq!(list.status, 0, "{}", list.stderr);
    assert!(!sb.agent_dir.join("mcp.json").exists());
    assert!(sb.agent_dir.join("aiden-mcp.json").exists());
}

/// ts: serve --help prints the serve usage and exits 0
#[test]
fn serve_help_prints_the_serve_usage_and_exits_0() {
    let sb = CliSandbox::new();
    for flag in ["--help", "-h"] {
        let out = sb.run(&["serve", flag]);
        assert_eq!(out.status, 0, "{}", out.stderr);
        assert!(out.stdout.starts_with("Usage: aiden serve "), "{}", out.stdout);
    }
}

/// ts: aiden app shows and accepts no appearance topic
#[test]
fn aiden_app_shows_and_accepts_no_appearance_topic() {
    let sb = CliSandbox::new();
    let status = sb.run(&["app", "status"]);
    assert_eq!(status.status, 0, "{}", status.stderr);
    let parsed: Value = aiden_json::parse(&status.stdout).unwrap();
    let ids: Vec<String> = parsed
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|topic| topic.get("rows").and_then(Value::as_array).cloned().unwrap_or_default())
        .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert!(ids.iter().any(|id| id == "memory.enabled"), "{ids:?}");
    assert!(!ids.iter().any(|id| id.starts_with("appearance.")), "{ids:?}");

    let appearance = sb.run(&["app", "get", "appearance"]);
    assert_eq!(appearance.status, 1);
    assert!(appearance.stderr.starts_with("Usage: aiden app "), "{}", appearance.stderr);
}

/// ts: AIDEN_CODING_AGENT_DIR isolates state (rebranded env override)
#[test]
fn aiden_coding_agent_dir_isolates_state() {
    let sb = CliSandbox::new();
    let out = sb.run(&["provider", "list"]);
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(!out.stderr.contains("SQLite is an experimental feature"));
    // Listing providers must NOT create an empty auth.json side effect.
    assert!(!sb.agent_dir.join("auth.json").exists(), "provider list must not create an empty auth.json");
    // Mutating state lands inside AIDEN_CODING_AGENT_DIR and never touches HOME.
    let ws_dir = sb._tmp.path().join("iso-ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws_out = sb.run(&["workspace", "add", ws_dir.to_str().unwrap()]);
    assert_eq!(ws_out.status, 0, "{}", ws_out.stderr);
    assert!(sb.agent_dir.join("workspaces.json").exists(), "workspaces.json must land in the agent dir");
    assert!(!sb.home.join(".aiden").exists(), "HOME/.aiden must remain untouched");
    assert!(!sb.home.join(".pi").exists(), "HOME/.pi must remain untouched");
}

/// ts: aiden help names Aiden's MCP commands and no native pi-mcp routing
#[test]
fn aiden_help_names_aidens_mcp_commands_and_no_native_pi_mcp_routing() {
    let sb = CliSandbox::new();
    let out = sb.run(&["help"]);
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(out.stdout.lines().any(|l| l.starts_with("  mcp list|presets|add|preset|login|logout|remove ")));
    assert!(!out.stdout.contains("pi-mcp"));
}

/// ts: foreground serve drains and removes its socket when its terminal hangs up
#[test]
fn foreground_serve_drains_and_removes_its_socket_when_its_terminal_hangs_up() {
    let sb = CliSandbox::new();
    let mut child = Command::new(&sb.wrapper)
        .args(["serve", "--no-remote"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env("HOME", &sb.home)
        .env("AIDEN_CODING_AGENT_DIR", &sb.agent_dir)
        .env("AIDEN_DAEMON_TURNS_WRAPPER", &sb.wrapper)
        .env("PI_OFFLINE", "1")
        .spawn()
        .expect("spawn foreground serve");

    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let stderr_bg = Arc::clone(&stderr_buf);
    let mut err_pipe = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 1024];
        loop {
            match err_pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    stderr_bg.lock().unwrap().push_str(&String::from_utf8_lossy(&chunk[..n]));
                }
            }
        }
    });

    // Wait for real "listening at <socket>\n" line on stderr.
    let clock = aiden_core::SystemClock::new();
    let deadline = aiden_core::Clock::monotonic(&clock) + Duration::from_secs(15);
    let socket = loop {
        let text = stderr_buf.lock().unwrap().clone();
        if let Some(idx) = text.find("listening at ")
            && let Some(nl) = text[idx..].find('\n')
        {
            break PathBuf::from(text[idx + "listening at ".len()..idx + nl].trim());
        }
        assert!(aiden_core::Clock::monotonic(&clock) < deadline, "timed out waiting for serve ready; stderr={text}");
        std::thread::park_timeout(Duration::from_millis(25));
    };
    assert!(socket.exists(), "control socket must exist at {}", socket.display());

    let owner: Value =
        aiden_json::parse(&std::fs::read_to_string(sb.agent_dir.join("serve.lock").join("owner.json")).unwrap())
            .unwrap();
    assert!(owner.get("detached").is_none(), "foreground serve must not claim detached: {owner:?}");

    // Send real SIGHUP and expect graceful exit code 0 + socket removed!
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::HUP).expect("send SIGHUP");
    let status = child.wait().expect("wait for foreground serve exit");
    reader.join().ok();
    let stderr_final = stderr_buf.lock().unwrap().clone();
    assert_eq!(status.code(), Some(0), "foreground serve must exit 0 on SIGHUP; stderr={stderr_final}");
    assert!(!socket.exists(), "hung-up daemon must remove its control socket");
}

/// ts: a background daemon records that it leads its own process group and stops on request
#[test]
fn a_background_daemon_records_that_it_leads_its_own_process_group_and_stops_on_request() {
    let sb = CliSandbox::new();
    let started = sb.run(&["serve", "--daemon", "--no-remote"]);
    assert_eq!(started.status, 0, "stderr={} stdout={}", started.stderr, started.stdout);

    let owner: Value =
        aiden_json::parse(&std::fs::read_to_string(sb.agent_dir.join("serve.lock").join("owner.json")).unwrap())
            .unwrap();
    assert_eq!(owner.get("detached").and_then(Value::as_bool), Some(true), "{owner:?}");
    let daemon_pid = owner.get("pid").and_then(Value::as_f64).unwrap() as i32;
    let pid = rustix::process::Pid::from_raw(daemon_pid).unwrap();
    let pgid = rustix::process::getpgid(Some(pid)).expect("inspect daemon pgid");
    assert_eq!(pgid, pid, "background daemon must lead its own process group");

    let stopped = sb.run(&["serve", "stop"]);
    assert_eq!(stopped.status, 0, "stderr={} stdout={}", stopped.stderr, stopped.stdout);
    assert!(!sb.agent_dir.join("serve.lock").exists(), "serve.lock must be removed on stop");
}

/// ts: a malformed or unreadable native mcp.json never blocks the CLI
#[test]
fn a_malformed_or_unreadable_native_mcp_json_never_blocks_the_cli() {
    let sb = CliSandbox::new();
    let legacy = sb.agent_dir.join("mcp.json");
    std::fs::write(&legacy, "{ not json").unwrap();

    let malformed = sb.run(&["mcp", "list"]);
    assert_eq!(malformed.status, 0, "{}", malformed.stderr);
    assert_eq!(aiden_json::parse(&malformed.stdout).unwrap(), json!([]));
    assert!(malformed.stderr.contains("skipped MCP migration;") && malformed.stderr.contains("is not valid JSON"));
    assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "{ not json");

    if rustix::process::getuid().as_raw() != 0 {
        std::fs::write(
            &legacy,
            aiden_json::to_string(&json!([
                { "id": "old", "name": "Old", "enabled": false, "transport": "stdio", "command": "example" }
            ])),
        )
        .unwrap();
        std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = sb.run(&["mcp", "list"]);
        std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(unreadable.status, 0, "{}", unreadable.stderr);
        assert!(
            unreadable.stderr.contains("skipped MCP migration;")
                && unreadable.stderr.contains("is unreadable (EACCES)"),
            "{}",
            unreadable.stderr
        );
    }
}

/// ts: bundled ChatGPT OAuth module loads and rejects missing installation identity before networking
#[test]
fn bundled_chatgpt_oauth_module_loads_and_rejects_missing_installation_identity_before_networking() {
    let err = openai_chatgpt_oauth_login(
        None,
        || panic!("Unexpected prompt before identity validation"),
        |_| panic!("Unexpected network login before identity validation"),
    )
    .unwrap_err();
    assert!(err.contains("requires a device ID"), "{err}");

    // Verify the real PKCE + state verification + HTTP token exchange path works end-to-end.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen_body = Arc::new(Mutex::new(String::new()));
    let body_bg = Arc::clone(&seen_body);
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut expected_total: Option<usize> = None;
        loop {
            let n = match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            raw.extend_from_slice(&buf[..n]);
            if expected_total.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let headers = String::from_utf8_lossy(&raw[..pos]);
                let cl = headers
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                    })
                    .unwrap_or(0);
                expected_total = Some(pos + 4 + cl);
            }
            if let Some(total) = expected_total
                && raw.len() >= total
            {
                break;
            }
        }
        let req = String::from_utf8_lossy(&raw);
        if let Some((_, body)) = req.split_once("\r\n\r\n") {
            *body_bg.lock().unwrap() = body.to_owned();
        }
        let payload = aiden_json::to_string(&json!({
            "access_token": "acc_live_123",
            "refresh_token": "ref_live_456",
            "scope": "openid profile chatgpt.tokens.use.direct",
            "expires_in": 3600
        }));
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        stream.write_all(resp.as_bytes()).ok();
        stream.flush().ok();
    });

    let cfg = OpenAiChatGptOAuthConfig {
        authorize_url: "https://auth.openai.com/api/accounts/authorize".to_owned(),
        token_url: format!("http://127.0.0.1:{port}/oauth/token"),
        resource: "https://api.openai.com/v1".to_owned(),
        redirect_uri: "http://127.0.0.1:1455/auth/callback".to_owned(),
    };
    let captured_state = Arc::new(Mutex::new(String::new()));
    let state_notify = Arc::clone(&captured_state);
    let state_prompt = Arc::clone(&captured_state);
    let cred = openai_chatgpt_oauth_login_with_config(
        Some("11111111-2222-4333-8444-555555555555"),
        &cfg,
        move || {
            let st = state_prompt.lock().unwrap().clone();
            Ok(format!("http://127.0.0.1:1455/auth/callback?code=auth_code_9&state={st}&client_id=issued_cid"))
        },
        move |auth_url| {
            let parsed = url::Url::parse(auth_url).map_err(|e| e.to_string())?;
            let params: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
            assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
            assert_eq!(params.get("device_id").map(String::as_str), Some("11111111-2222-4333-8444-555555555555"));
            *state_notify.lock().unwrap() = params.get("state").cloned().unwrap_or_default();
            Ok(())
        },
    )
    .unwrap();
    server.join().unwrap();

    assert_eq!(cred.get("type").and_then(Value::as_str), Some("oauth"));
    assert_eq!(cred.get("access").and_then(Value::as_str), Some("acc_live_123"));
    assert_eq!(cred.get("refresh").and_then(Value::as_str), Some("ref_live_456"));
    let exchanged = seen_body.lock().unwrap().clone();
    assert!(exchanged.contains("grant_type=authorization_code"), "{exchanged}");
    assert!(exchanged.contains("code=auth_code_9"), "{exchanged}");
    assert!(exchanged.contains("client_id=issued_cid"), "{exchanged}");
    assert!(exchanged.contains("code_verifier="), "{exchanged}");
}

/// A token endpoint that answers one request with a refusal that repeats a token.
fn refusing_token_endpoint() -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/oauth/token", listener.local_addr().unwrap().port());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        // The body's last parameter.
        while !String::from_utf8_lossy(&raw).contains("&resource=") {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
            }
        }
        let payload = r#"{"error":"invalid_grant","error_description":"used","refresh_token":"zq7Wm-invented-41xK"}"#;
        let head = "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close";
        let answer = format!("{head}\r\nContent-Length: {}\r\n\r\n{payload}", payload.len());
        stream.write_all(answer.as_bytes()).unwrap();
    });
    (url, server)
}

/// rust-only: a refused token answer can hold tokens, so sign-in and refresh say only the status and the
/// OAuth error code.
#[tokio::test]
async fn a_refused_chatgpt_sign_in_or_refresh_says_the_code_and_not_the_answer() {
    use aiden_core::EnvSnapshot;
    use aiden_server::daemon_turns::{CliProviderAuth, ProviderAuthPort as _};
    use aiden_server::serve_parity::credentials::CliProviderCredentials;

    let (token_url, server) = refusing_token_endpoint();
    let cfg = OpenAiChatGptOAuthConfig {
        authorize_url: "https://auth.openai.com/api/accounts/authorize".to_owned(),
        token_url,
        resource: "https://api.openai.com/v1".to_owned(),
        redirect_uri: "http://127.0.0.1:1455/auth/callback".to_owned(),
    };
    let state = Arc::new(Mutex::new(String::new()));
    let state_prompt = Arc::clone(&state);
    let refused = openai_chatgpt_oauth_login_with_config(
        Some("11111111-2222-4333-8444-555555555555"),
        &cfg,
        move || {
            let state = state_prompt.lock().unwrap().clone();
            Ok(format!("http://127.0.0.1:1455/auth/callback?code=auth_code_9&state={state}&client_id=issued_cid"))
        },
        move |auth_url| {
            let parsed = url::Url::parse(auth_url).map_err(|e| e.to_string())?;
            let sent = parsed.query_pairs().find(|(name, _)| name == "state");
            *state.lock().unwrap() = sent.map(|(_, value)| value.into_owned()).unwrap_or_default();
            Ok(())
        },
    )
    .unwrap_err();
    server.join().unwrap();
    assert_eq!(refused, "OpenAI OAuth token request failed (400); error=invalid_grant");

    let (token_url, server) = refusing_token_endpoint();
    let tmp = tempfile::tempdir().unwrap();
    CliProviderCredentials::new(tmp.path().join("auth.json"))
        .modify("openai-codex", move |_| {
            Ok(Some(serde_json::json!({
                "type": "oauth", "access": "acc_old", "refresh": "ref_old", "expires": 1_000.0,
                "clientId": "issued_cid", "tokenUrl": token_url
            })))
        })
        .await
        .unwrap();
    let auth = CliProviderAuth::new(tmp.path(), EnvSnapshot::from_pairs(Vec::<(String, String)>::new()));
    let resolved = tokio::task::spawn_blocking(move || auth.resolve_api_key("openai-codex", None)).await.unwrap();
    server.join().unwrap();
    let refused = resolved.unwrap_err().to_string();
    assert_eq!(refused, "OAuth token refresh failed for openai-codex (HTTP 400); error=invalid_grant");
}

/// ts: built CLI transport rejects excessive encodings and remains usable
#[test]
fn built_cli_transport_rejects_excessive_encodings_and_remains_usable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let reqs_bg = Arc::clone(&requests);

    let server_thread = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else { break };
            let mut buf = [0u8; 4096];
            let n = io::Read::read(&mut stream, &mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_owned();
            reqs_bg.lock().unwrap().push(path.clone());
            if path == "/excessive" {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip, gzip, gzip, gzip, gzip, gzip\r\nContent-Length: 1\r\nConnection: close\r\n\r\nX",
                    )
                    .ok();
            } else {
                let body = "transport remains usable";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).ok();
            }
            stream.flush().ok();
        }
    });

    let endpoint = format!("http://127.0.0.1:{}", addr.port());
    let refused = guarded_http_get(&format!("{endpoint}/excessive")).is_err();
    let text = guarded_http_get(&format!("{endpoint}/healthy")).unwrap();
    server_thread.join().unwrap();

    assert!(refused, "excessive Content-Encoding layers must be refused");
    assert_eq!(text, "transport remains usable");
    assert_eq!(*requests.lock().unwrap(), vec!["/excessive", "/healthy"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_oauth_credential_refreshes_under_lock_writes_back_atomically_and_completes_turn() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aiden_core::EnvSnapshot;
    use aiden_server::daemon_turns::{
        CliModelRuntime, CliProviderAuth, DaemonChats, ProviderAuthPort, workspace_command,
    };
    use aiden_server::serve_parity::credentials::CliProviderCredentials;

    use super::support::{BeginTurnOpts, begin_turn};

    // 1. Local fake OAuth token endpoint counting refresh requests and asserting form params.
    let oauth_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let oauth_port = oauth_listener.local_addr().unwrap().port();
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls_bg = Arc::clone(&refresh_calls);
    let seen_refresh_body = Arc::new(Mutex::new(String::new()));
    let seen_refresh_body_bg = Arc::clone(&seen_refresh_body);
    let cancel = tokio_util::sync::CancellationToken::new();
    let cancel_oauth = cancel.clone();

    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        loop {
            tokio::select! {
                () = cancel_oauth.cancelled() => break,
                accepted = oauth_listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let calls = Arc::clone(&refresh_calls_bg);
                    let seen = Arc::clone(&seen_refresh_body_bg);
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let mut expected_total = None;
                        while let Ok(n) = stream.read(&mut tmp).await {
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if expected_total.is_none()
                                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                            {
                                let head = String::from_utf8_lossy(&buf[..pos]);
                                let cl = head
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        k.eq_ignore_ascii_case("content-length")
                                            .then(|| v.trim().parse::<usize>().ok())
                                            .flatten()
                                    })
                                    .unwrap_or(0);
                                expected_total = Some(pos + 4 + cl);
                            }
                            if let Some(total) = expected_total && buf.len() >= total {
                                break;
                            }
                        }
                        // Brief delay to verify concurrent callers wait on the file lock and skip duplicate refresh.
                        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                        let raw = String::from_utf8_lossy(&buf);
                        let body = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b).to_owned();
                        *seen.lock().unwrap() = body;
                        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                        let payload = serde_json::json!({
                            "access_token": format!("acc_refreshed_{n}"),
                            "refresh_token": format!("ref_rotated_{n}"),
                            "expires_in": 3600
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    // 2. Local fake OpenAI-compatible provider asserting `Authorization: Bearer acc_refreshed_1`.
    let provider_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let provider_port = provider_listener.local_addr().unwrap().port();
    let seen_auth_headers = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_auth_bg = Arc::clone(&seen_auth_headers);
    let cancel_prov = cancel.clone();

    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        loop {
            tokio::select! {
                () = cancel_prov.cancelled() => break,
                accepted = provider_listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let auths = Arc::clone(&seen_auth_bg);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 8192];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        for line in req.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("authorization")
                            {
                                auths.lock().unwrap().push(v.trim().to_owned());
                            }
                        }
                        let c1 = serde_json::json!({
                            "id": "chatcmpl-oauth-1",
                            "object": "chat.completion.chunk",
                            "created": 1_700_000_000,
                            "model": "codex-mini",
                            "choices": [{
                                "index": 0,
                                "delta": { "role": "assistant", "content": "Refreshed OAuth turn succeeded" },
                                "finish_reason": null
                            }]
                        });
                        let c2 = serde_json::json!({
                            "id": "chatcmpl-oauth-1",
                            "object": "chat.completion.chunk",
                            "created": 1_700_000_000,
                            "model": "codex-mini",
                            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
                        });
                        let body = format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n");
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        drop(stream.write_all(resp.as_bytes()).await);
                    });
                }
            }
        }
    });

    // 3. Seed encrypted v1 `auth.json` with an EXPIRED `openai-codex` OAuth credential + `models.json`.
    let tmp = tempfile::tempdir().unwrap();
    let agent_dir = tmp.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let store = CliProviderCredentials::new(agent_dir.join("auth.json"));
    store
        .modify("openai-codex", move |_| {
            Ok(Some(serde_json::json!({
                "type": "oauth",
                "access": "acc_expired_old",
                "refresh": "ref_initial_789",
                "expires": 1_000.0,
                "clientId": "issued_test_cid",
                "tokenUrl": format!("http://127.0.0.1:{oauth_port}/oauth/token")
            })))
        })
        .await
        .unwrap();

    std::fs::write(
        agent_dir.join("models.json"),
        serde_json::json!({
            "providers": {
                "openai-codex": {
                    "api": "openai-completions",
                    "baseUrl": format!("http://127.0.0.1:{provider_port}/v1"),
                    "models": [{
                        "id": "codex-mini",
                        "name": "Codex Mini",
                        "api": "openai-completions",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    // 4. Two concurrent `CliProviderAuth::resolve_api_key` calls must serialize under lock and
    //    refresh ONCE, writing back encrypted v1 `auth.json` atomically.
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let auth1 = CliProviderAuth::new(&agent_dir, env.clone());
    let auth2 = CliProviderAuth::new(&agent_dir, env.clone());
    let h1 = tokio::task::spawn_blocking(move || auth1.resolve_api_key("openai-codex", None));
    let h2 = tokio::task::spawn_blocking(move || auth2.resolve_api_key("openai-codex", None));
    let (r1, r2) = tokio::join!(h1, h2);
    assert_eq!(r1.unwrap().unwrap().as_deref(), Some("acc_refreshed_1"));
    assert_eq!(r2.unwrap().unwrap().as_deref(), Some("acc_refreshed_1"));
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1, "locked refresh must run only once");
    let form = seen_refresh_body.lock().unwrap().clone();
    assert!(form.contains("grant_type=refresh_token"), "form={form}");
    assert!(form.contains("refresh_token=ref_initial_789"), "form={form}");
    assert!(form.contains("client_id=issued_test_cid"), "form={form}");

    // Verify encrypted v1 `auth.json` on disk was atomically updated with rotated refresh + future expiry.
    let saved = store.read("openai-codex").await.unwrap().expect("updated credential in auth.json");
    assert_eq!(saved["access"], serde_json::json!("acc_refreshed_1"));
    assert_eq!(saved["refresh"], serde_json::json!("ref_rotated_1"));
    assert!(saved["expires"].as_f64().unwrap_or(0.0) > 1_000_000_000_000.0);

    // 5. Run a real `DaemonChats` turn through `CliModelRuntime::open_with_env` and confirm the
    //    provider receives `Authorization: Bearer acc_refreshed_1` and completes cleanly!
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cli_ws = workspace_command(&agent_dir, &["add", ws.to_str().unwrap()]).unwrap();
    let daemon = DaemonChats::new(&agent_dir);
    let rt = CliModelRuntime::open_with_env(&agent_dir, env).unwrap();
    assert_eq!(rt.resolve_api_key("openai-codex").unwrap().as_deref(), Some("acc_refreshed_1"));

    let chat_id = "chat-oauth-refresh-1";
    let started = begin_turn(
        &daemon,
        &cli_ws,
        "openai-codex",
        chat_id,
        BeginTurnOpts {
            text: "Hello with refreshed OAuth".to_owned(),
            model: Some("codex-mini".to_owned()),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    assert!(started.started);
    daemon.wait_for_chat_idle(chat_id).await;
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1, "subsequent turn uses cached fresh token");
    let auths = seen_auth_headers.lock().unwrap().clone();
    assert!(
        auths.iter().any(|h| h == "Bearer acc_refreshed_1"),
        "expected provider to receive refreshed Bearer token, got: {auths:?}"
    );
    let updated_chat = daemon.chat_store.get(chat_id).unwrap().unwrap();
    let chat_str = aiden_json::to_string(&aiden_json::Value::Object(updated_chat));
    assert!(chat_str.contains("Refreshed OAuth turn succeeded"), "chat missing assistant reply: {chat_str}");

    cancel.cancel();
}
