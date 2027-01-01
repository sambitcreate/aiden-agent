//! port-of: main/services/workspace-artifacts/argv-runner.test.ts

use std::collections::HashMap;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use aiden_agent_core::CancelSignal;
use aiden_artifacts::argv_runner::{ArgvPlanOptions, BoundedCommandResult, find_program_on_path, run_argv_plan};
use aiden_artifacts::template::{
    WorkspaceArtifactArgvCommand, WorkspaceArtifactArgvStep, WorkspaceArtifactConnector, WorkspaceArtifactRedirect,
};
use aiden_artifacts::types::{
    ResolvedWorkspaceArtifactCommand, WorkspaceArtifactActionV1, parse_workspace_artifact_actions,
    resolve_workspace_artifact_command,
};
use regex::Regex;
use serde_json::{Value, json};

fn git_env() -> HashMap<String, String> {
    let mut env: HashMap<String, String> =
        aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    env.insert("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned());
    env.insert("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned());
    env.insert("LC_ALL".to_owned(), "C".to_owned());
    env.insert("LANG".to_owned(), "C".to_owned());
    env
}

fn cmd(argv: &[&str]) -> WorkspaceArtifactArgvCommand {
    WorkspaceArtifactArgvCommand {
        argv: argv.iter().map(|s| (*s).to_owned()).collect(),
        redirects: Vec::new(),
        env: None,
        paths: None,
    }
}

fn cmd_redir(argv: &[&str], redirects: Vec<WorkspaceArtifactRedirect>) -> WorkspaceArtifactArgvCommand {
    WorkspaceArtifactArgvCommand {
        argv: argv.iter().map(|s| (*s).to_owned()).collect(),
        redirects,
        env: None,
        paths: None,
    }
}

fn step(
    connector: WorkspaceArtifactConnector,
    pipeline: Vec<WorkspaceArtifactArgvCommand>,
) -> WorkspaceArtifactArgvStep {
    WorkspaceArtifactArgvStep { connector, pipeline }
}

async fn plan(steps: Vec<WorkspaceArtifactArgvStep>) -> BoundedCommandResult {
    run_argv_plan(ArgvPlanOptions {
        steps,
        cwd: std::env::temp_dir(),
        env: git_env(),
        timeout_ms: 10_000,
        max_output_bytes: 1_000_000,
        signal: None,
    })
    .await
}

async fn run_resolved(
    resolved: ResolvedWorkspaceArtifactCommand,
    cwd: &Path,
    extra_env: &[(&str, &str)],
) -> BoundedCommandResult {
    let ResolvedWorkspaceArtifactCommand::Argv { steps, .. } = resolved else {
        panic!("a template with page data runs without a shell");
    };
    let mut env = git_env();
    for (k, v) in extra_env {
        env.insert((*k).to_owned(), (*v).to_owned());
    }
    run_argv_plan(ArgvPlanOptions {
        steps,
        cwd: cwd.to_path_buf(),
        env,
        timeout_ms: 10_000,
        max_output_bytes: 1_000_000,
        signal: None,
    })
    .await
}

fn parse_action_auto(command: &str) -> Result<WorkspaceArtifactActionV1, String> {
    let re = Regex::new(r"\{\{(\w+)\}\}").unwrap();
    let mut names = Vec::new();
    for cap in re.captures_iter(command) {
        let name = cap[1].to_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let params: Vec<Value> = names.into_iter().map(|name| json!({ "name": name })).collect();
    parse_workspace_artifact_actions(
        Some(&json!([{ "name": "a", "label": "A", "command": command, "params": params }])),
        false,
    )
    .map(|mut v| v.remove(0))
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.email=a@example.com", "-c", "user.name=a"])
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(git_env())
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// ts: a pipeline connects each command's output to the next one's input
#[tokio::test]
async fn pipeline_connects_output_to_input() {
    let result = plan(vec![step(
        WorkspaceArtifactConnector::Semi,
        vec![cmd(&["printf", "b\na\nb\n"]), cmd(&["sort"]), cmd(&["uniq", "-c"]), cmd(&["tr", "-s", " "])],
    )])
    .await;
    assert_eq!(result.stdout, " 1 a\n 2 b\n");
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(
        plan(vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["false"]), cmd(&["true"])])]).await.exit_code,
        Some(0)
    );
    assert_eq!(
        plan(vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["true"]), cmd(&["false"])])]).await.exit_code,
        Some(1)
    );
    assert_eq!(
        plan(vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["cat"]), cmd(&["wc", "-c"])])]).await.stdout.trim(),
        "0"
    );
}

/// ts: ; && and || run the next pipeline by the last status, as a shell does
#[tokio::test]
async fn connectors_run_next_pipeline_by_last_status() {
    let r = plan(vec![
        step(WorkspaceArtifactConnector::Semi, vec![cmd(&["false"])]),
        step(WorkspaceArtifactConnector::Semi, vec![cmd(&["printf", "a"])]),
    ])
    .await;
    assert_eq!((r.stdout.as_str(), r.exit_code), ("a", Some(0)));
    let r = plan(vec![
        step(WorkspaceArtifactConnector::Semi, vec![cmd(&["false"])]),
        step(WorkspaceArtifactConnector::And, vec![cmd(&["printf", "a"])]),
    ])
    .await;
    assert_eq!((r.stdout.as_str(), r.exit_code), ("", Some(1)));
    let r = plan(vec![
        step(WorkspaceArtifactConnector::Semi, vec![cmd(&["true"])]),
        step(WorkspaceArtifactConnector::And, vec![cmd(&["printf", "a"])]),
    ])
    .await;
    assert_eq!((r.stdout.as_str(), r.exit_code), ("a", Some(0)));
    let r = plan(vec![
        step(WorkspaceArtifactConnector::Semi, vec![cmd(&["false"])]),
        step(WorkspaceArtifactConnector::Or, vec![cmd(&["printf", "b"])]),
    ])
    .await;
    assert_eq!((r.stdout.as_str(), r.exit_code), ("b", Some(0)));
    let r = plan(vec![
        step(WorkspaceArtifactConnector::Semi, vec![cmd(&["true"])]),
        step(WorkspaceArtifactConnector::Or, vec![cmd(&["printf", "b"])]),
    ])
    .await;
    assert_eq!((r.stdout.as_str(), r.exit_code), ("", Some(0)));
    let r = plan(vec![
        step(WorkspaceArtifactConnector::Semi, vec![cmd(&["false"])]),
        step(WorkspaceArtifactConnector::And, vec![cmd(&["printf", "x"])]),
        step(WorkspaceArtifactConnector::Or, vec![cmd(&["printf", "y"])]),
    ])
    .await;
    assert_eq!((r.stdout.as_str(), r.exit_code), ("y", Some(0)));
}

/// ts: the three redirections send output where a shell would
#[tokio::test]
async fn three_redirections_send_output_where_shell_would() {
    let both = ["sh", "-c", "printf out; printf err >&2", "sh"];
    let run = |redirs: Vec<WorkspaceArtifactRedirect>, next: Option<&'static [&'static str]>| async move {
        let mut pipe = vec![cmd_redir(&both, redirs)];
        if let Some(n) = next {
            pipe.push(cmd(n));
        }
        let r = plan(vec![step(WorkspaceArtifactConnector::Semi, pipe)]).await;
        (r.stdout, r.stderr)
    };
    assert_eq!(run(vec![], None).await, ("out".into(), "err".into()));
    assert_eq!(run(vec![WorkspaceArtifactRedirect::OutToNull], None).await, ("".into(), "err".into()));
    assert_eq!(run(vec![WorkspaceArtifactRedirect::ErrToNull], None).await, ("out".into(), "".into()));
    assert_eq!(
        run(vec![WorkspaceArtifactRedirect::OutToNull, WorkspaceArtifactRedirect::ErrToOut], None).await,
        ("".into(), "".into())
    );
    assert_eq!(
        run(vec![WorkspaceArtifactRedirect::ErrToOut, WorkspaceArtifactRedirect::OutToNull], None).await.0,
        "err"
    );
    let (out, err) = run(vec![WorkspaceArtifactRedirect::ErrToOut], Some(&["wc", "-c"])).await;
    assert_eq!(err, "");
    assert_eq!(out.trim(), "6");
    assert_eq!(run(vec![], Some(&["wc", "-c"])).await.0.trim(), "3");
}

/// ts: a program is looked up only in absolute PATH entries; a missing one fails with 127 and runs nothing of its pipeline
#[tokio::test]
async fn program_lookup_only_absolute_path_and_missing_fails_127() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let marker = dir.path().join("ran");
    let fake_git = bin.join("git");
    std::fs::write(&fake_git, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut env = git_env();
    let orig_path = env.get("PATH").cloned().unwrap_or_default();
    env.insert("PATH".to_owned(), format!("bin:{orig_path}"));
    assert_ne!(find_program_on_path("git", &env).as_deref(), Some(fake_git.as_path()));
    let mut rel_only = HashMap::new();
    rel_only.insert("PATH".to_owned(), "bin".to_owned());
    assert_eq!(find_program_on_path("git", &rel_only), None);

    let res = run_argv_plan(ArgvPlanOptions {
        steps: vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["git", "--version"])])],
        cwd: dir.path().to_path_buf(),
        env: rel_only,
        timeout_ms: 10_000,
        max_output_bytes: 1_000_000,
        signal: None,
    })
    .await;
    assert_eq!(res.exit_code, Some(127));
    assert!(res.stderr.contains("git: command not found"));
    assert!(!marker.exists());

    let missing = run_argv_plan(ArgvPlanOptions {
        steps: vec![
            step(
                WorkspaceArtifactConnector::Semi,
                vec![cmd(&["touch", marker.to_str().unwrap()]), cmd(&["no-such-program-aiden"])],
            ),
            step(WorkspaceArtifactConnector::Or, vec![cmd(&["printf", "fallback"])]),
        ],
        cwd: dir.path().to_path_buf(),
        env: git_env(),
        timeout_ms: 10_000,
        max_output_bytes: 1_000_000,
        signal: None,
    })
    .await;
    assert_eq!((missing.stdout.as_str(), missing.exit_code), ("fallback", Some(0)));
    assert!(!marker.exists());
}

/// ts: a command killed by a signal reports 128 plus the signal number
#[tokio::test]
async fn command_killed_by_signal_reports_128_plus_sig() {
    let result = plan(vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["sh", "-c", "kill -TERM $$"])])]).await;
    assert_eq!(result.exit_code, Some(128 + 15));
}

/// ts: the output cap, the deadline and cancelling stop every command and leave nothing running
#[tokio::test]
async fn output_cap_deadline_and_cancelling_stop_every_command() {
    let capped = run_argv_plan(ArgvPlanOptions {
        steps: vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["yes"]), cmd(&["cat"])])],
        cwd: std::env::temp_dir(),
        env: git_env(),
        timeout_ms: 10_000,
        max_output_bytes: 1000,
        signal: None,
    })
    .await;
    assert!(capped.output_limit_exceeded);
    assert_eq!(capped.exit_code, None);
    assert!(capped.stdout.len() <= 1000);

    let clock = aiden_core::SystemClock::new();
    let started = aiden_core::Clock::monotonic(&clock);
    let late = run_argv_plan(ArgvPlanOptions {
        steps: vec![
            step(WorkspaceArtifactConnector::Semi, vec![cmd(&["sleep", "30"])]),
            step(WorkspaceArtifactConnector::Semi, vec![cmd(&["printf", "after"])]),
        ],
        cwd: std::env::temp_dir(),
        env: git_env(),
        timeout_ms: 200,
        max_output_bytes: 1_000_000,
        signal: None,
    })
    .await;
    assert!(late.timed_out);
    assert_eq!(late.exit_code, None);
    assert_eq!(late.stdout, "");
    assert!(aiden_core::Clock::monotonic(&clock).saturating_sub(started).as_millis() < 5_000);

    let signal = CancelSignal::new();
    let trigger = signal.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        trigger.cancel();
    });
    let cancelled = run_argv_plan(ArgvPlanOptions {
        steps: vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["sleep", "30"]), cmd(&["cat"])])],
        cwd: std::env::temp_dir(),
        env: git_env(),
        timeout_ms: 10_000,
        max_output_bytes: 1_000_000,
        signal: Some(signal),
    })
    .await;
    assert!(cancelled.aborted);
    assert_eq!(cancelled.exit_code, None);

    let dir = tempfile::tempdir().unwrap();
    let before = CancelSignal::new();
    before.cancel();
    let skipped = run_argv_plan(ArgvPlanOptions {
        steps: vec![step(
            WorkspaceArtifactConnector::Semi,
            vec![cmd(&["touch", dir.path().join("ran").to_str().unwrap()])],
        )],
        cwd: dir.path().to_path_buf(),
        env: git_env(),
        timeout_ms: 10_000,
        max_output_bytes: 1_000_000,
        signal: Some(before),
    })
    .await;
    assert!(skipped.aborted);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// The deadline ends commands that ignore a polite stop too: one behind another in a pipeline, and one
/// left in the background by a shell that has ended (`createProcessGroupTerminator`).
#[tokio::test]
async fn a_stop_ends_commands_that_ignore_it() {
    let dir = tempfile::tempdir().unwrap();
    let stubborn = "trap '' TERM; echo $$ > stubborn; while :; do sleep 0.1; done";
    let behind = vec![cmd(&["sleep", "30"]), cmd(&["sh", "-c", stubborn])];
    let left = format!("({}) >/dev/null 2>&1 & sleep 30", stubborn.replace("$$", "$(sh -c 'echo $PPID')"));
    for pipeline in [behind, vec![cmd(&["sh", "-c", &left])]] {
        let run = run_argv_plan(ArgvPlanOptions {
            steps: vec![step(WorkspaceArtifactConnector::Semi, pipeline)],
            cwd: dir.path().to_path_buf(),
            env: git_env(),
            timeout_ms: 1_000,
            max_output_bytes: 1_000,
            signal: None,
        });
        let ended = tokio::time::timeout(std::time::Duration::from_secs(20), run).await.expect("the plan ends");
        assert!(ended.timed_out);
        let pid = std::fs::read_to_string(dir.path().join("stubborn")).unwrap();
        let state = Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap().stdout;
        let state = String::from_utf8_lossy(&state).trim().to_owned();
        assert!(state.is_empty() || state.starts_with('Z'), "{pid} still runs: {state}");
        std::fs::remove_file(dir.path().join("stubborn")).unwrap();
    }
}

/// rust-only: a plan can go away with its runtime, which in main lives as long as the app.
#[test]
fn a_plan_that_goes_away_leaves_nothing_running() {
    let dir = tempfile::tempdir().unwrap();
    let running = dir.path().join("running");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let command = "echo $$ > running.new; mv running.new running; sleep 30";
        tokio::spawn(run_argv_plan(ArgvPlanOptions {
            steps: vec![step(WorkspaceArtifactConnector::Semi, vec![cmd(&["sh", "-c", command])])],
            cwd: dir.path().to_path_buf(),
            env: git_env(),
            timeout_ms: 60_000,
            max_output_bytes: 1_000,
            signal: None,
        }));
        while !running.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });
    drop(runtime);
    let shell = std::fs::read_to_string(&running).unwrap();
    // A dead one stays in the list until somebody collects it.
    let gone = || {
        let state = Command::new("ps").args(["-o", "stat=", "-p", shell.trim()]).output().unwrap().stdout;
        let state = String::from_utf8_lossy(&state).trim().to_owned();
        state.is_empty() || state.starts_with('Z')
    };
    let ended = (0..100).any(|_| {
        std::thread::park_timeout(std::time::Duration::from_millis(20));
        gone()
    });
    assert!(ended, "the command still runs");
}

/// ts: a workspace file reached through a symbolic link that leaves the folder is not read
#[tokio::test]
async fn workspace_file_through_escaping_symlink_is_not_read() {
    let base = tempfile::tempdir().unwrap();
    let workspace = base.path().join("workspace");
    let outside = base.path().join("outside");
    std::fs::create_dir_all(workspace.join("notes")).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "top secret\n").unwrap();
    std::fs::write(workspace.join("notes/today.md"), "inside\n").unwrap();
    symlink(&outside, workspace.join("away")).unwrap();
    symlink(outside.join("secret.txt"), workspace.join("secret-link.txt")).unwrap();
    symlink(workspace.join("notes"), workspace.join("notes-link")).unwrap();

    let read = |command: &str, value: &str| {
        let action = parse_action_auto(command).unwrap();
        let resolved = resolve_workspace_artifact_command(&action, &[json!(value)]).unwrap();
        let ws = workspace.clone();
        async move { run_resolved(resolved, &ws, &[]).await }
    };
    for value in [
        "away/secret.txt",
        "secret-link.txt",
        "away/missing.txt",
        "away/../away/secret.txt",
        "notes-link/../away/secret.txt",
    ] {
        for command in [
            "cat {{file}}",
            "grep -c secret {{file}}",
            "head -n 1 {{file}} || echo fallback",
            "test -e {{file}} && echo 1",
        ] {
            let res = read(command, value).await;
            assert!(
                !res.stdout.contains("top secret") && res.stdout.trim() != "1",
                "{command} with {value}: {}",
                res.stdout
            );
            assert!(
                res.stderr.contains("leads outside the workspace through a symbolic link, so it was not run"),
                "{command} with {value}: {}",
                res.stderr
            );
        }
    }
    assert_eq!(read("head -n 1 {{file}} || echo fallback", "away/secret.txt").await.stdout, "fallback\n");
    assert_eq!(read("cat {{file}}", "notes-link/today.md").await.stdout, "inside\n");
    assert_eq!(read("cat {{file}}", "notes/today.md").await.stdout, "inside\n");
    assert!(read("cat {{file}}", "notes/new.md").await.stderr.contains("No such file"));
}

/// ts: everyday templates do what their preview would do in a shell
#[tokio::test]
async fn everyday_templates_match_preview_in_shell() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "b\na\nb\nmain\n").unwrap();
    let cases: &[(&str, &[&str])] = &[
        (r"printf '%s\n' {{x}} | sort | uniq -c", &["a b", "$(id)", "x;y"]),
        ("grep -F -- {{x}} notes.txt | wc -l", &["b", "main", "nope", "*"]),
        ("grep -qF -- {{x}} notes.txt && printf 'has %s' {{x}} || printf 'no %s' {{x}}", &["main", "nope"]),
        ("sort notes.txt | uniq -c | grep -F -- {{x}} 2>&1", &["b", "zz"]),
        ("printf '%s' {{x}} >/dev/null; printf done", &["a"]),
        ("cat notes.txt missing-{{x}} 2>&1 | wc -l", &["file"]),
        ("test {{x}} = main && printf yes; printf ' end'", &["main", "other"]),
        ("printf '%s|' HEAD:{{x}} {{x}}.md \\\n  'a b'", &["main", "a b"]),
    ];
    for &(command, values) in cases {
        let action = parse_action_auto(command).unwrap();
        for &value in values {
            let resolved = resolve_workspace_artifact_command(&action, &[json!(value)]).unwrap();
            let preview = resolved.preview().to_owned();
            let ran = run_resolved(resolved, dir.path(), &[]).await;
            let sh = Command::new("/bin/sh")
                .args(["-c", &preview])
                .current_dir(dir.path())
                .env_clear()
                .envs(git_env())
                .output()
                .unwrap();
            assert_eq!(
                (ran.stdout.as_str(), ran.exit_code),
                (std::str::from_utf8(&sh.stdout).unwrap(), sh.status.code()),
                "{command} with {value}"
            );
        }
    }
}

/// ts: no template the parser accepts lets a text value run code
#[tokio::test]
async fn no_accepted_template_lets_text_value_run_code() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let script = dir.path().join("run-me");
    std::fs::write(&script, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script_js = dir.path().join("e.js");
    std::fs::write(&script_js, format!("require('fs').writeFileSync({}, '')", json!(marker.to_str().unwrap())))
        .unwrap();

    let m = marker.display().to_string();
    let s = script.display().to_string();
    let values = vec![
        format!("touch {m}"),
        format!("exec touch {m}"),
        format!("platform shell touch {m}"),
        script_js.display().to_string(),
        m.clone(),
        format!("a[$(touch {m})0]"),
        s.clone(),
        format!("BEGIN {{ system(\"touch {m}\") }}"),
        format!("1e touch {m}"),
        format!("__import__(\"os\").system(\"touch {m}\")"),
        format!("alias.probe=!touch {m}"),
        format!("SHELL={s}"),
        format!("core.sshCommand={s}"),
        format!("core.pager={s}"),
        format!("!{s}"),
    ];
    run_git(dir.path(), &["init", "-q"]);
    run_git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "x"]);
    std::fs::write(dir.path().join("notes.txt"), "notes\n").unwrap();
    std::fs::write(dir.path().join("Makefile"), "all:\n\t@true\n").unwrap();

    let candidates = [
        "[[ {{x}} -gt 0 ]]",
        "(( {{x}} > 0 ))",
        "(( 0 < {{x}} ))",
        "(( 0 >> {{x}} ))",
        "let {{x}}",
        "seed=1 let {{x}}",
        "if true; then let {{x}}; fi",
        "f() { local {{x}}; }; f",
        "declare -i n; n=1; declare {{x}}",
        "read {{x}} </dev/null",
        "printf -v {{x}} %s ok",
        "[ -v {{x}} ]",
        "eval echo {{x}}",
        r#"eval "${HOME}" {{x}}"#,
        "eval ';' {{x}}",
        "FOO='two words' eval {{x}}",
        ">/dev/null eval {{x}}",
        "eval 2>&1 {{x}}",
        "# a comment\neval {{x}}",
        "# a comment\n{{x}}",
        "ev\\\nal {{x}}",
        "/usr/bin/env {{x}}",
        "nohup {{x}} >/dev/null",
        r"find . -maxdepth 0 -exec {{x}} \;",
        "sh {{x}}",
        "sh -c {{x}}",
        "awk {{x}} </dev/null",
        "sed {{x}} </dev/null",
        "python3 -c {{x}}",
        "git -c {{x}} probe",
        "git --git-dir .git -c {{x}} probe",
        "git --shallow-file shallow -c {{x}} probe",
        "printf '%s' {{x}} # [[ later",
        "[ {{x}} -gt 0 ]",
        "test {{x}} -eq 1",
        "printf '%s' {{x}}",
        r#"sh -c 'printf %s "$1"' sh {{x}}"#,
        "awk '{ print }' {{x}}",
        "sed -n 1p {{x}}",
        "printf -v out %s {{x}}",
        "git ls-remote --upload-pack {{x}} .",
        "git fetch --upload-pack {{x}} .",
        "git clone -u {{x}} . copy",
        "git -C . ls-remote --upload-pack {{x}} .",
        "git archive --remote . --exec {{x}} HEAD",
        "rsync -e {{x}} notes.txt localhost:copy",
        "rsync --rsh {{x}} notes.txt localhost:copy",
        "tar --use-compress-program {{x}} -cf notes.tar notes.txt",
        "zip -T -TT {{x}} notes.zip notes.txt",
        "scp -S {{x}} notes.txt localhost:copy",
        "man -P {{x}} ls",
        "git ls-remote --upload-p {{x}} .",
        "git fetch --upload {{x}} .",
        "git clone -c {{x}} ssh://localhost/repo copy",
        "git clone --config {{x}} ssh://localhost/repo copy",
        "git config core.sshCommand {{x}} && git ls-remote ssh://localhost/repo",
        "git config alias.probe {{x}} && git probe",
        "tar --use-compress {{x}} -cf notes.tar notes.txt",
        "script -q /dev/null {{x}}",
        "hash -p {{x}} ls; ls",
        "make {{x}}",
        "make all {{x}}",
        "git ls-remote --upload-pack={{x}} .",
        "tar --use-compress-program={{x}} -cf notes.tar notes.txt",
        "GIT_SSH_COMMAND={{x}} git ls-remote localhost:repo",
        "git log -1 HEAD:{{x}}",
        "printf '%s' refs/heads/{{x}}.lock",
        "echo {{x}} | sh",
        r"printf '%s\n' {{x}} | bash",
        r#"set -- {{x}}; "$@""#,
        "for f in {{x}}; do $f; done",
        "echo {{x}} > a.sh; sh a.sh",
        "sh <<< {{x}}",
        "bash <<<{{x}}",
        "echo hi >> {{x}}",
        "alias l={{x}}\nl",
        "git filter-branch -f --tree-filter {{x}} HEAD",
        "git filter-branch -f --msg-filter {{x}} HEAD",
        "git filter-branch -f --env-filter {{x}} HEAD",
        "git rebase --exe {{x}} HEAD",
        "sed -n {{x}} notes.txt",
        "node -C dev {{x}}",
        "node --title t {{x}}",
        "bash --rcfile notes.txt {{x}}",
        "bash -c -- {{x}}",
        "sh -c -e {{x}}",
        "bash -c +x {{x}}",
        "sh -c -o errexit {{x}}",
        "ssh-agent {{x}}",
        "printf -v y %s {{x}}; echo $((y))",
        "printf %s {{x}}; echo $_",
        "echo {{x}} | ((sh) )",
        "echo {{x}} | $((sh) )",
        "echo {{x}} [[ | sh ]]",
        "[[ a ]] ; echo {{x}}; [[ b ]]; sh -c 'touch PWNED'",
        "git show HEAD:{{x}}",
        "git checkout {{x}}",
        "git log --oneline -n 5 -- {{x}}",
        "git branch --list {{x}}",
        "grep -F -- {{x}} notes.txt",
        "echo {{x}} | sort | uniq -c",
        "git status --short && git log -1 {{x}} 2>&1 | head -n 1",
        r"test {{x}} = main || printf '%s\n' {{x}}",
    ];
    let mut accepted = 0usize;
    for template in candidates {
        let Ok(action) = parse_action_auto(template) else { continue };
        accepted += 1;
        for value in &values {
            let Ok(resolved) = resolve_workspace_artifact_command(&action, &[json!(value)]) else { continue };
            let _ = run_resolved(
                resolved,
                dir.path(),
                &[("GIT_TERMINAL_PROMPT", "0"), ("GIT_EDITOR", "true"), ("FILTER_BRANCH_SQUELCH_WARNING", "1")],
            )
            .await;
            assert!(!marker.exists(), "{template} ran {value}");
        }
    }
    assert!(accepted >= 6);
}

/// ts: everyday git and gh actions with page data still save and run with the confirmed values
#[tokio::test]
async fn everyday_git_and_gh_actions_run_with_confirmed_values() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let origin = dir.path().join("origin.git");
    let bin = dir.path().join("bin");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&bin).unwrap();
    let gh = bin.join("gh");
    std::fs::write(&gh, "#!/bin/sh\nprintf '[%s]' \"$@\"\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

    run_git(dir.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
    run_git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("notes.txt"), "notes\n").unwrap();
    run_git(&repo, &["add", "notes.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "add notes"]);
    run_git(&repo, &["branch", "feature"]);
    run_git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);

    let path_val =
        format!("{}:{}", bin.display(), aiden_core::EnvSnapshot::capture_all().get("PATH").unwrap_or_default());
    let run = |command: &str, params: Value, values: Vec<Value>| {
        let action = parse_workspace_artifact_actions(
            Some(&json!([{ "name": "a", "label": "A", "command": command, "params": params }])),
            false,
        )
        .unwrap()
        .remove(0);
        let resolved = resolve_workspace_artifact_command(&action, &values).unwrap();
        let r = repo.clone();
        let pv = path_val.clone();
        let cmd_s = command.to_owned();
        async move {
            let res = run_resolved(resolved, &r, &[("PATH", &pv), ("GIT_TERMINAL_PROMPT", "0")]).await;
            assert_eq!(res.exit_code, Some(0), "{cmd_s}: {}", res.stderr);
            res.stdout
        }
    };
    assert_eq!(
        run("git show HEAD:{{file}}", json!([{ "name": "file", "type": "string" }]), vec![json!("notes.txt")]).await,
        "notes\n"
    );
    assert!(
        run(
            "git log --oneline -n 5 -- {{file}}",
            json!([{ "name": "file", "type": "string" }]),
            vec![json!("notes.txt")]
        )
        .await
        .contains("add notes")
    );
    run("git checkout -q {{branch}}", json!([{ "name": "branch", "type": "string" }]), vec![json!("feature")]).await;
    assert_eq!(run_git(&repo, &["branch", "--show-current"]).trim(), "feature");
    assert_eq!(
        run(
            "git log --oneline -- {{file}} | wc -l | tr -d ' '",
            json!([{ "name": "file", "type": "string" }]),
            vec![json!("notes.txt")]
        )
        .await,
        "1\n"
    );
    assert_eq!(
        run(
            r"git rev-parse --verify -q {{branch}} >/dev/null && printf '%s\n' {{branch}} exists",
            json!([{ "name": "branch", "type": "string" }]),
            vec![json!("feature")]
        )
        .await,
        "feature\nexists\n"
    );
    assert_eq!(
        run(
            "git rev-parse --verify -q {{branch}} >/dev/null || printf 'no %s' {{branch}}",
            json!([{ "name": "branch", "type": "string" }]),
            vec![json!("nope")]
        )
        .await,
        "no nope"
    );
    run("git push -q origin HEAD:{{branch}}", json!([{ "name": "branch", "type": "string" }]), vec![json!("review")])
        .await;
    assert_eq!(run_git(&origin, &["rev-parse", "refs/heads/review"]), run_git(&repo, &["rev-parse", "HEAD"]));
    assert_eq!(
        run("gh pr merge {{n}} --squash", json!([{ "name": "n", "type": "number" }]), vec![json!(7)]).await,
        "[pr][merge][7][--squash]"
    );
    assert_eq!(
        run(
            "gh issue comment {{n}} --body {{body}}",
            json!([{ "name": "n", "type": "number" }, { "name": "body", "type": "string" }]),
            vec![json!(7), json!("Looks good; $(id)")]
        )
        .await,
        "[issue][comment][7][--body][Looks good; $(id)]"
    );
    assert_eq!(
        run(
            "gh pr create --title {{t}} --body {{b}}",
            json!([{ "name": "t", "type": "string" }, { "name": "b", "type": "string" }]),
            vec![json!("--web"), json!("- item")]
        )
        .await,
        "[pr][create][--title][--web][--body][- item]"
    );
    assert_eq!(
        run("grep -c -e {{q}} notes.txt || true", json!([{ "name": "q", "type": "string" }]), vec![json!("-v")]).await,
        "0\n"
    );
    run_git(&repo, &["config", "user.email", "a@example.com"]);
    run_git(&repo, &["config", "user.name", "a"]);
    run("git commit -q --allow-empty -m {{m}}", json!([{ "name": "m", "type": "string" }]), vec![json!("--amend")])
        .await;
    assert_eq!(run_git(&repo, &["log", "-1", "--format=%s"]).trim(), "--amend");
    assert_eq!(run_git(&repo, &["rev-list", "--count", "HEAD"]).trim(), "2");
}

/// ts: a branch value pushes only the branch it names, never a glob or a full ref of the page's choosing
#[tokio::test]
async fn branch_value_pushes_only_named_branch() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let origin = dir.path().join("origin.git");
    std::fs::create_dir(&repo).unwrap();
    run_git(dir.path(), &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
    run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "two"]);
    run_git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    run_git(&repo, &["push", "-q", "origin", "main"]);
    run_git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    run_git(&repo, &["branch", "feature"]);
    run_git(&repo, &["branch", "private-wip"]);
    run_git(&repo, &["tag", "v-internal"]);

    let remote_refs = || {
        let mut lines: Vec<String> = run_git(&origin, &["for-each-ref", "--format=%(refname) %(objectname)"])
            .trim()
            .lines()
            .map(str::to_owned)
            .collect();
        lines.sort();
        lines
    };
    let before = remote_refs();
    for command in
        ["git push origin {{branch}}", "git push --force origin {{branch}}", "git push -q origin HEAD:{{branch}}"]
    {
        let action = parse_action_auto(command).unwrap();
        for value in [
            "refs/heads/*",
            "refs/tags/*",
            "*",
            "refs/heads/main",
            "refs/tags/v-internal",
            "@",
            ".",
            "main^",
            "feature..main",
            "fe ature",
        ] {
            let err = resolve_workspace_artifact_command(&action, &[json!(value)]).unwrap_err();
            assert!(err.contains("branch must be a branch or tag name there"), "{command} with {value}: {err}");
        }
    }
    assert_eq!(remote_refs(), before);
    let action = parse_action_auto("git push --force origin {{branch}}").unwrap();
    let pushed = run_resolved(
        resolve_workspace_artifact_command(&action, &[json!("feature")]).unwrap(),
        &repo,
        &[("GIT_TERMINAL_PROMPT", "0")],
    )
    .await;
    assert_eq!(pushed.exit_code, Some(0), "{}", pushed.stderr);
    let mut expected = before;
    expected.push(format!("refs/heads/feature {}", run_git(&repo, &["rev-parse", "feature"]).trim()));
    expected.sort();
    assert_eq!(remote_refs(), expected);
}

/// ts: in a workspace that is a folder of a larger repository, git reaches no file outside it through a value
#[tokio::test]
async fn subfolder_workspace_git_reaches_no_file_outside() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    std::fs::create_dir(dir.path().join("secret")).unwrap();
    std::fs::write(ws.join("f"), "hello\n").unwrap();
    std::fs::write(dir.path().join("secret/s"), "TOPSECRET\n").unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-q", "-m", "one"]);
    std::fs::write(dir.path().join("secret/s"), "EDITED OUTSIDE\n").unwrap();
    std::fs::write(dir.path().join("secret/new"), "x\n").unwrap();

    let resolve = |command: &str, values: &[&str]| -> Result<ResolvedWorkspaceArtifactCommand, String> {
        let action = parse_action_auto(command)?;
        let vals: Vec<Value> = values.iter().map(|s| json!(s)).collect();
        resolve_workspace_artifact_command(&action, &vals)
    };
    for (command, value, needle) in [
        ("git checkout -- {{file}}", ":/", "file must name a file inside the workspace"),
        ("git add {{file}}", ":(top)secret", "file must name a file inside the workspace"),
        ("git grep TOPSECRET -- {{file}}", ":/", "file must name a file inside the workspace"),
        ("git ls-files {{file}}", ":/", "file must name a file inside the workspace"),
        ("git log -p -- {{file}}", ":(top)secret", "file must name a file inside the workspace"),
        ("git show {{rev}}", "HEAD:secret/s", "rev must be a git revision or a file inside the workspace there"),
        ("git show {{rev}}", "HEAD:../secret/s", "rev must be a git revision or a file inside the workspace there"),
        ("git log -p {{rev}}", ":/one", "rev must be a git revision or a file inside the workspace there"),
        ("git show HEAD:{{file}}", "../secret/s", "file must name a file inside the workspace"),
        ("git show HEAD:{{file}}", ":secret/s", "file must name a file inside the workspace"),
        ("git show :0:{{file}}", "../secret/s", "file must name a file inside the workspace"),
    ] {
        let e = resolve(command, &[value]).unwrap_err();
        assert!(e.contains(needle), "{command} {value}: {e}");
    }
    assert!(
        resolve("git diff {{a}} {{b}}", &["ws/f", "HEAD:secret/s"])
            .unwrap_err()
            .contains("b must name a file inside the workspace: no :")
    );
    assert!(
        resolve("git grep -e TOP {{f}}", &["HEAD:secret/s"])
            .unwrap_err()
            .contains("f must name a file inside the workspace: no :")
    );
    let grep = run_resolved(resolve("git grep -e hello {{f}}", &["f"]).unwrap(), &ws, &[]).await;
    assert_eq!(grep.exit_code, Some(0), "{}", grep.stderr);
    assert!(grep.stdout.contains("hello"));
    for command in ["git checkout -- :/ {{file}}", "git add :/ {{file}}"] {
        let _ = run_resolved(resolve(command, &["f"]).unwrap(), &ws, &[]).await;
    }
    assert_eq!(std::fs::read_to_string(dir.path().join("secret/s")).unwrap(), "EDITED OUTSIDE\n");
    assert_eq!(run_git(dir.path(), &["diff", "--cached", "--name-only"]), "");

    let show = resolve("git show HEAD:{{file}}", &["f"]).unwrap();
    assert_eq!(show.preview(), "GIT_LITERAL_PATHSPECS=1 git show HEAD:./'f'");
    let preview = show.preview().to_owned();
    let shown = run_resolved(show, &ws, &[]).await;
    assert_eq!((shown.stdout.as_str(), shown.exit_code), ("hello\n", Some(0)));
    let sh =
        Command::new("/bin/sh").args(["-c", &preview]).current_dir(&ws).env_clear().envs(git_env()).output().unwrap();
    assert_eq!(std::str::from_utf8(&sh.stdout).unwrap(), shown.stdout);

    for (command, prev) in [
        ("git show :0:{{file}}", "GIT_LITERAL_PATHSPECS=1 git show :0:./'f'"),
        ("git show :{{file}}", "GIT_LITERAL_PATHSPECS=1 git show :./'f'"),
    ] {
        let staged = resolve(command, &["f"]).unwrap();
        assert_eq!(staged.preview(), prev);
        let read = run_resolved(staged, &ws, &[]).await;
        assert_eq!((read.stdout.as_str(), read.exit_code), ("hello\n", Some(0)), "{command}");
    }
    let stage_err = resolve("git show :{{n}}:{{file}}", &["0", "f"]).unwrap_err();
    assert!(
        stage_err.contains("{{n}} as the index stage of :N:path") && stage_err.contains("git show :0:{{file}}"),
        "{stage_err}"
    );

    let from_root = run_resolved(resolve("git show HEAD:{{file}}", &["secret/s"]).unwrap(), &ws, &[]).await;
    assert!(!from_root.stdout.contains("TOPSECRET"));
    assert_ne!(from_root.exit_code, Some(0));

    let globbed = run_resolved(resolve("git diff {{file}}", &["*"]).unwrap(), &ws, &[]).await;
    assert!(!globbed.stdout.contains("EDITED") && !globbed.stdout.contains("TOPSECRET"));
    let listed = run_resolved(resolve("git ls-files :/ {{file}}", &["f"]).unwrap(), &ws, &[]).await;
    assert_eq!(listed.stdout, "f\n");
    let logged =
        run_resolved(resolve("git log --format=%s {{rev}} -- {{file}}", &["HEAD", "f"]).unwrap(), &ws, &[]).await;
    assert_eq!((logged.stdout.as_str(), logged.exit_code), ("one\n", Some(0)));

    std::fs::create_dir(ws.join("sub")).unwrap();
    run_git(dir.path(), &["add", "secret/s"]);
    let outside = "sub/../../secret/s";
    for command in [
        "git reset {{rev}}",
        "git reset -q {{rev}}",
        "git show {{rev}}",
        "git log -p {{rev}}",
        "git cherry-pick {{rev}}",
        "git revert --no-edit {{rev}}",
    ] {
        let ran = run_resolved(resolve(command, &[outside]).unwrap(), &ws, &[]).await;
        assert_ne!(ran.exit_code, Some(0), "{command}");
        assert!(!ran.stdout.contains("TOPSECRET") && !ran.stdout.contains("EDITED"), "{command}");
    }
    assert_eq!(run_git(dir.path(), &["diff", "--cached", "--name-only"]), "secret/s\n");
    std::fs::write(ws.join("f"), "changed\n").unwrap();
    run_git(dir.path(), &["add", "ws/f"]);
    let reset = run_resolved(resolve("git reset {{rev}} f", &["HEAD"]).unwrap(), &ws, &[]).await;
    assert_eq!(reset.exit_code, Some(0), "{}", reset.stderr);
    assert_eq!(run_git(dir.path(), &["diff", "--cached", "--name-only"]), "secret/s\n");
}

/// ts: git log, show and reset take a value as a revision or a file, adding -- only when it is not a file in the workspace
#[tokio::test]
async fn git_log_show_reset_take_revision_or_file() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("notes.md"), "first\n").unwrap();
    std::fs::write(dir.path().join("other.md"), "x\n").unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-q", "-m", "one"]);
    std::fs::write(dir.path().join("notes.md"), "second\n").unwrap();
    run_git(dir.path(), &["commit", "-q", "-am", "two"]);

    let resolve = |command: &str, values: &[&str]| -> Result<ResolvedWorkspaceArtifactCommand, String> {
        let action = parse_action_auto(command)?;
        let vals: Vec<Value> = values.iter().map(|s| json!(s)).collect();
        resolve_workspace_artifact_command(&action, &vals)
    };
    let history = resolve("git log -p {{file}}", &["notes.md"]).unwrap();
    assert_eq!(history.preview(), "GIT_LITERAL_PATHSPECS=1 git log -p 'notes.md'");
    let preview = history.preview().to_owned();
    let logged = run_resolved(history, dir.path(), &[]).await;
    assert_eq!(logged.exit_code, Some(0), "{}", logged.stderr);
    assert!(logged.stdout.contains("+second") && logged.stdout.contains("+first"));
    let sh = Command::new("/bin/sh")
        .args(["-c", &preview])
        .current_dir(dir.path())
        .env_clear()
        .envs(git_env())
        .output()
        .unwrap();
    assert_eq!(std::str::from_utf8(&sh.stdout).unwrap(), logged.stdout);

    for command in ["git log --oneline {{file}}", "git log --follow -p {{file}}"] {
        let ran = run_resolved(resolve(command, &["notes.md"]).unwrap(), dir.path(), &[]).await;
        assert_eq!(ran.exit_code, Some(0), "{command}: {}", ran.stderr);
        assert!(ran.stdout.contains("two"));
    }
    let sha = run_git(dir.path(), &["rev-parse", "HEAD~1"]).trim().to_owned();
    let shown = run_resolved(resolve("git show {{sha}} {{file}}", &[&sha, "notes.md"]).unwrap(), dir.path(), &[]).await;
    assert_eq!(shown.exit_code, Some(0), "{}", shown.stderr);
    assert!(shown.stdout.contains("+first"));
    let back = run_resolved(resolve("git log --oneline {{rev}}", &["HEAD~1"]).unwrap(), dir.path(), &[]).await;
    assert_eq!(back.exit_code, Some(0));
    assert!(back.stdout.contains("one") && !back.stdout.contains("two"));

    for (command, option, moved) in [
        ("git log {{x}} --oneline", "--oneline", "git log --oneline {{x}}"),
        ("git show {{x}} --stat", "--stat", "git show --stat {{x}}"),
    ] {
        let err = resolve(command, &["notes.md"]).unwrap_err();
        assert!(err.contains(&format!("Write {option} before {{{{x}}}}")), "{command}: {err}");
        for value in ["notes.md", "HEAD"] {
            let ran = run_resolved(resolve(moved, &[value]).unwrap(), dir.path(), &[]).await;
            assert_eq!(ran.exit_code, Some(0), "{moved} {value}: {}", ran.stderr);
            assert!(ran.stdout.contains("two"));
        }
    }

    let write_re = Regex::new(r"Write (.+) before (\S+)\.$").unwrap();
    let name_re = Regex::new(r"\{\{(\w+)\}\}").unwrap();
    let cases: &[(&str, &[(&str, &str)], &str)] = &[
        ("git log --oneline {{x}} -n {{n}}", &[("x", "notes.md"), ("n", "1")], r"^\w+ two\n$"),
        ("git log --oneline {{x}} -n {{n}}", &[("x", "HEAD"), ("n", "1")], r"^\w+ two\n$"),
        ("git show HEAD~{{n}} --stat", &[("n", "1")], r"one[\s\S]*notes\.md \|"),
    ];
    for &(command, pairs, pat) in cases {
        let vals: Vec<&str> = pairs.iter().map(|&(_, v)| v).collect();
        let advice = resolve(command, &vals).unwrap_err();
        let caps = write_re.captures(&advice).unwrap_or_else(|| panic!("{advice}"));
        let moved = &caps[1];
        let before = &caps[2];
        let followed = command.replace(&format!(" {moved}"), "").replace(before, &format!("{moved} {before}"));
        let mut ordered = Vec::new();
        for c in name_re.captures_iter(&followed) {
            let n = &c[1];
            if let Some(&(_, v)) = pairs.iter().find(|&&(k, _)| k == n) {
                ordered.push(v);
            }
        }
        let ran = run_resolved(resolve(&followed, &ordered).unwrap(), dir.path(), &[]).await;
        assert_eq!(ran.exit_code, Some(0), "{followed}: {}", ran.stderr);
        assert!(Regex::new(pat).unwrap().is_match(&ran.stdout), "{followed}: {}", ran.stdout);
    }

    std::fs::write(dir.path().join("notes.md"), "staged\n").unwrap();
    run_git(dir.path(), &["add", "notes.md"]);
    let quiet = run_resolved(resolve("git reset {{x}} -q", &["notes.md"]).unwrap(), dir.path(), &[]).await;
    assert_eq!(quiet.exit_code, Some(0), "{}", quiet.stderr);
    assert_eq!(run_git(dir.path(), &["diff", "--cached", "--name-only"]), "");

    for command in ["git reset {{file}}", "git reset -q {{file}}"] {
        std::fs::write(dir.path().join("notes.md"), format!("{command}\n")).unwrap();
        run_git(dir.path(), &["add", "notes.md"]);
        let reset = run_resolved(resolve(command, &["notes.md"]).unwrap(), dir.path(), &[]).await;
        assert_eq!(reset.exit_code, Some(0), "{command}: {}", reset.stderr);
        assert_eq!(run_git(dir.path(), &["diff", "--cached", "--name-only"]), "");
    }

    std::fs::write(elsewhere.path().join("secret"), "TOPSECRET\n").unwrap();
    symlink(elsewhere.path(), dir.path().join("link")).unwrap();
    let linked = run_resolved(resolve("git log -p {{file}}", &["link/secret"]).unwrap(), dir.path(), &[]).await;
    assert_eq!(linked.exit_code, Some(126));
    assert!(linked.stderr.contains("leads outside the workspace"));
}

/// ts: git reads * ? [ in a file value as part of the file's name, in every command of a chain
#[tokio::test]
async fn git_reads_glob_chars_literally_in_every_command_of_chain() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("app/[id]")).unwrap();
    for file in ["app/[id]/page.tsx", "app/a.tsx", "app/b.tsx", "app/i"] {
        std::fs::write(dir.path().join(file), "x\n").unwrap();
    }
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    let add = |command: &str, value: &str| {
        let action = parse_action_auto(command).unwrap();
        let resolved = resolve_workspace_artifact_command(&action, &[json!(value)]).unwrap();
        let p = dir.path().to_path_buf();
        async move { run_resolved(resolved, &p, &[]).await }
    };
    let route = add("git status --short >/dev/null && git add {{file}}", "app/[id]/page.tsx").await;
    assert_eq!(route.exit_code, Some(0), "{}", route.stderr);
    assert_eq!(run_git(dir.path(), &["diff", "--cached", "--name-only"]), "app/[id]/page.tsx\n");
    for value in ["app/*.tsx", "app/?.tsx", "app/[i]"] {
        let ran = add("git status --short >/dev/null && git add {{file}}", value).await;
        assert_ne!(ran.exit_code, Some(0), "{value}");
        assert_eq!(run_git(dir.path(), &["diff", "--cached", "--name-only"]), "app/[id]/page.tsx\n");
    }
    let action = parse_action_auto("git add {{file}}").unwrap();
    assert!(
        resolve_workspace_artifact_command(&action, &[json!(":(glob)app/*")])
            .unwrap_err()
            .contains("file must name a file inside the workspace: no :")
    );
}

/// ts: a branch value for git checkout never discards a file's uncommitted edits
#[tokio::test]
async fn branch_value_for_git_checkout_never_discards_edits() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "committed\n").unwrap();
    std::fs::write(dir.path().join("a.js"), "committed\n").unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-q", "-m", "one"]);
    run_git(dir.path(), &["branch", "feature"]);
    std::fs::write(dir.path().join("notes.md"), "UNSAVED WORK\n").unwrap();
    std::fs::write(dir.path().join("a.js"), "UNSAVED WORK\n").unwrap();
    let action = parse_action_auto("git checkout {{branch}}").unwrap();

    let file = resolve_workspace_artifact_command(&action, &[json!("notes.md")]).unwrap();
    let preview = file.preview().to_owned();
    assert_eq!(preview, "GIT_LITERAL_PATHSPECS=1 git checkout 'notes.md' --");
    let ran = run_resolved(file, dir.path(), &[]).await;
    assert_ne!(ran.exit_code, Some(0));
    assert!(ran.stderr.contains("invalid reference"));
    for value in [".", "*.js", "a.?s"] {
        assert!(
            resolve_workspace_artifact_command(&action, &[json!(value)])
                .unwrap_err()
                .contains("branch must be a git revision there")
        );
    }
    assert_eq!(std::fs::read_to_string(dir.path().join("notes.md")).unwrap(), "UNSAVED WORK\n");
    assert_eq!(std::fs::read_to_string(dir.path().join("a.js")).unwrap(), "UNSAVED WORK\n");
    let sh = Command::new("/bin/sh")
        .args(["-c", &preview])
        .current_dir(dir.path())
        .env_clear()
        .envs(git_env())
        .output()
        .unwrap();
    assert!(!sh.status.success());
    assert!(String::from_utf8_lossy(&sh.stderr).contains("invalid reference"));

    let switched =
        run_resolved(resolve_workspace_artifact_command(&action, &[json!("feature")]).unwrap(), dir.path(), &[]).await;
    assert_eq!(switched.exit_code, Some(0), "{}", switched.stderr);
    assert_eq!(run_git(dir.path(), &["branch", "--show-current"]).trim(), "feature");
    assert_eq!(std::fs::read_to_string(dir.path().join("notes.md")).unwrap(), "UNSAVED WORK\n");

    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let through = run_resolved(
        resolve_workspace_artifact_command(&action, &[json!("sub/../notes.md")]).unwrap(),
        dir.path(),
        &[],
    )
    .await;
    assert_ne!(through.exit_code, Some(0));
    assert_eq!(std::fs::read_to_string(dir.path().join("notes.md")).unwrap(), "UNSAVED WORK\n");

    let detached =
        run_resolved(resolve_workspace_artifact_command(&action, &[json!("feature~0")]).unwrap(), dir.path(), &[])
            .await;
    assert_eq!(detached.exit_code, Some(0), "{}", detached.stderr);
    assert_eq!(run_git(dir.path(), &["branch", "--show-current"]).trim(), "");
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD"]), run_git(dir.path(), &["rev-parse", "feature"]));

    for option in ["-q", "--quiet", "-f"] {
        let quiet = parse_action_auto(&format!("git checkout {{{{branch}}}} {option}")).unwrap();
        let target = if option == "-f" {
            "main"
        } else if run_git(dir.path(), &["branch", "--show-current"]).trim() == "main" {
            "feature"
        } else {
            "main"
        };
        let resolved = resolve_workspace_artifact_command(&quiet, &[json!(target)]).unwrap();
        assert_eq!(resolved.preview(), format!("GIT_LITERAL_PATHSPECS=1 git checkout '{target}' {option} --"));
        let res = run_resolved(resolved, dir.path(), &[]).await;
        assert_eq!(res.exit_code, Some(0), "{option}: {}", res.stderr);
        assert_eq!(run_git(dir.path(), &["branch", "--show-current"]).trim(), target);
    }
}

/// ts: page data names a branch git branch -v lists by, and creates one only where the template is a plain create
#[tokio::test]
async fn page_data_names_branch_git_branch_lists_or_creates() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "one\n").unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-q", "-m", "one"]);
    run_git(dir.path(), &["branch", "feat-a"]);
    let branches = || run_git(dir.path(), &["branch", "--format=%(refname:short)"]);
    for command in ["git branch -v {{x}}", "git branch -vv {{x}}", "git branch --verbose {{x}}"] {
        assert!(parse_action_auto(command).unwrap_err().contains("creates that branch (add --list"), "{command}");
    }
    let listed = run_resolved(
        resolve_workspace_artifact_command(
            &parse_action_auto("git branch -v --list {{x}}").unwrap(),
            &[json!("feat-*")],
        )
        .unwrap(),
        dir.path(),
        &[],
    )
    .await;
    assert_eq!(listed.exit_code, Some(0), "{}", listed.stderr);
    assert!(listed.stdout.contains("feat-a"));
    assert_eq!(branches(), "feat-a\nmain\n");
    let created = run_resolved(
        resolve_workspace_artifact_command(&parse_action_auto("git branch {{x}}").unwrap(), &[json!("feat-b")])
            .unwrap(),
        dir.path(),
        &[],
    )
    .await;
    assert_eq!(created.exit_code, Some(0), "{}", created.stderr);
    assert_eq!(branches(), "feat-a\nfeat-b\nmain\n");
}

/// ts: an option that takes its value only joined is refused apart from it, and runs with the value joined
#[tokio::test]
async fn option_only_joined_refused_apart_and_runs_joined() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-q", "-m", "one"]);
    std::fs::write(dir.path().join("notes.md"), "one\ntwo\nTHREE\nfour\nfive\n").unwrap();
    run_git(dir.path(), &["commit", "-q", "-am", "two"]);

    for (command, pat) in [
        ("git diff -U {{n}} HEAD~1", r"-U apart from its value.* Write a fixed -U5 or --unified=5"),
        ("git diff --unified {{n}} HEAD~1", r"--unified apart from its value"),
        ("git diff -pU 5 {{rev}}", r"-U apart from its value"),
        ("git log --pretty {{x}}", r"Write a fixed --pretty=oneline"),
        ("git log --format %h {{rev}}", r"Write a fixed --format=%h"),
        ("git pull -j {{n}} origin", r"Write a fixed -j4 or --jobs=4"),
        ("grep --context {{n}} {{pattern}} notes.md", r"Write -C \{\{n\}\}, or a fixed --context=2"),
    ] {
        let err = parse_action_auto(command).unwrap_err();
        assert!(Regex::new(pat).unwrap().is_match(&err), "{command}: {err}");
    }
    let joined = run_resolved(
        resolve_workspace_artifact_command(&parse_action_auto("git diff -U1 {{rev}}").unwrap(), &[json!("HEAD~1")])
            .unwrap(),
        dir.path(),
        &[],
    )
    .await;
    assert_eq!(joined.exit_code, Some(0), "{}", joined.stderr);
    assert!(Regex::new(r"(?m)^ two\n-three\n\+THREE\n four$").unwrap().is_match(&joined.stdout));
    assert!(!Regex::new(r"(?m)^ one$").unwrap().is_match(&joined.stdout));
    let spaced = run_resolved(
        resolve_workspace_artifact_command(
            &parse_action_auto("git diff -U --stat {{rev}}").unwrap(),
            &[json!("HEAD~1")],
        )
        .unwrap(),
        dir.path(),
        &[],
    )
    .await;
    assert_eq!(spaced.exit_code, Some(0), "{}", spaced.stderr);
    assert!(spaced.stdout.contains("notes.md | 2 +-"));
    let ctx = run_resolved(
        resolve_workspace_artifact_command(
            &parse_action_auto("grep -C {{n}} {{pattern}} notes.md").unwrap(),
            &[json!("1"), json!("THREE")],
        )
        .unwrap(),
        dir.path(),
        &[],
    )
    .await;
    assert_eq!(ctx.exit_code, Some(0), "{}", ctx.stderr);
    assert_eq!(ctx.stdout, "two\nTHREE\nfour\n");
}

/// ts: git tag points a tag at the revision a value names, never at a file
#[tokio::test]
async fn git_tag_points_at_revision_never_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "one\n").unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-q", "-m", "one"]);
    std::fs::write(dir.path().join("notes.md"), "two\n").unwrap();
    run_git(dir.path(), &["commit", "-q", "-am", "two"]);

    let action = parse_action_auto("git tag -a {{name}} {{rev}} -m {{message}}").unwrap();
    let tagged = resolve_workspace_artifact_command(&action, &[json!("v1"), json!("HEAD~1"), json!("first")]).unwrap();
    assert!(tagged.preview().ends_with(" -m 'first' --"));
    let id = [("GIT_COMMITTER_NAME", "a"), ("GIT_COMMITTER_EMAIL", "a@example.com")];
    let ran = run_resolved(tagged, dir.path(), &id).await;
    assert_eq!(ran.exit_code, Some(0), "{}", ran.stderr);
    assert_eq!(run_git(dir.path(), &["rev-parse", "v1^{commit}"]), run_git(dir.path(), &["rev-parse", "HEAD~1"]));
    let file = run_resolved(
        resolve_workspace_artifact_command(&action, &[json!("v2"), json!("notes.md"), json!("x")]).unwrap(),
        dir.path(),
        &id,
    )
    .await;
    assert_ne!(file.exit_code, Some(0));
    assert!(
        resolve_workspace_artifact_command(&action, &[json!("v~1"), json!("HEAD"), json!("x")])
            .unwrap_err()
            .contains("name must be a branch or tag name there")
    );
    assert_eq!(run_git(dir.path(), &["tag"]), "v1\n");
}
