//! port-of: renderer/shared/workspace-artifacts.test.ts

use std::collections::HashMap;
use std::process::Command;

use aiden_artifacts::argv_runner::{ArgvPlanOptions, run_argv_plan};
use aiden_artifacts::template::{
    WorkspaceArtifactArgvCommand, WorkspaceArtifactArgvStep, WorkspaceArtifactConnector, WorkspaceArtifactRedirect,
};
use aiden_artifacts::types::{
    ResolvedWorkspaceArtifactCommand, WorkspaceArtifactActionV1, WorkspaceArtifactParamType, WorkspaceArtifactParamV1,
    WorkspaceArtifactParse, WorkspaceArtifactPermission, WorkspaceArtifactRefreshV1, WorkspaceArtifactSourceAccess,
    WorkspaceArtifactSourceV1, first_json_error_offset, is_workspace_artifact_title, parse_workspace_artifact_actions,
    parse_workspace_artifact_output, parse_workspace_artifact_refresh, parse_workspace_artifact_snapshot_v1,
    parse_workspace_artifact_sources, resolve_workspace_artifact_command, workspace_artifact_data_json,
    workspace_artifact_source_access,
};
use aiden_genui_core::aiden_ui::{AIDEN_UI_CATALOG_VERSION, ChatUiVisualV1, CompileAumOptions, compile_aum};
use regex::Regex;
use serde_json::{Value, json};

fn parse_sources(v: &Value) -> Result<Vec<WorkspaceArtifactSourceV1>, String> {
    parse_workspace_artifact_sources(Some(v))
}

fn parse_actions(v: &Value) -> Result<Vec<WorkspaceArtifactActionV1>, String> {
    parse_workspace_artifact_actions(Some(v), false)
}

fn placement_refused(msg: &str) -> bool {
    let re =
        Regex::new(r"\{\{\w+\}\} cannot (?:sit|be|follow)|runs without a shell, so it may not use|may not be passed")
            .unwrap();
    re.is_match(msg)
}

fn argv_of(resolved: &ResolvedWorkspaceArtifactCommand) -> Vec<Vec<String>> {
    match resolved {
        ResolvedWorkspaceArtifactCommand::Argv { steps, .. } => {
            steps.iter().flat_map(|s| s.pipeline.iter().map(|c| c.argv.clone())).collect()
        }
        ResolvedWorkspaceArtifactCommand::Shell { .. } => panic!("expected argv plan"),
    }
}

fn run_argv(argv: &[String]) -> String {
    let out = Command::new(&argv[0]).args(&argv[1..]).output().expect("spawn argv");
    assert!(out.status.success(), "argv failed: {argv:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn run_sh(preview: &str) -> String {
    let out = Command::new("/bin/sh").args(["-c", preview]).output().expect("spawn /bin/sh");
    assert!(out.status.success(), "sh failed for {preview}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn merge_action() -> WorkspaceArtifactActionV1 {
    WorkspaceArtifactActionV1 {
        name: "comment".to_owned(),
        label: "Comment".to_owned(),
        command: "printf '%s|%s' {{who}} {{count}}".to_owned(),
        params: vec![
            WorkspaceArtifactParamV1 { name: "who".to_owned(), param_type: WorkspaceArtifactParamType::String },
            WorkspaceArtifactParamV1 { name: "count".to_owned(), param_type: WorkspaceArtifactParamType::Number },
        ],
    }
}

fn save_command(command: &str) -> Result<Vec<WorkspaceArtifactActionV1>, String> {
    let re = Regex::new(r"\{\{(\w+)\}\}").unwrap();
    let mut names = Vec::new();
    for cap in re.captures_iter(command) {
        let name = cap[1].to_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let params: Vec<Value> = names.into_iter().map(|name| json!({ "name": name })).collect();
    parse_actions(&json!([{ "name": "a", "label": "A", "command": command, "params": params }]))
}

/// ts: sources accept shell commands and workspace files and reject paths outside the folder
#[test]
fn sources_accept_shell_and_workspace_files_and_reject_outside() {
    parse_sources(&json!([
        { "name": "pulls", "kind": "shell", "command": "  gh pr list --json number,title  " },
        { "name": "todo", "kind": "file", "file": "docs/TODO.md", "parse": "lines" },
    ]))
    .unwrap();
    let parsed = parse_sources(&json!([
        { "name": "pulls", "kind": "shell", "command": "  gh pr list --json number,title  " },
        { "name": "todo", "kind": "file", "file": "docs/TODO.md", "parse": "lines" },
    ]))
    .unwrap();
    assert_eq!(
        parsed,
        vec![
            WorkspaceArtifactSourceV1::Shell {
                name: "pulls".to_owned(),
                command: "gh pr list --json number,title".to_owned(),
                parse: WorkspaceArtifactParse::Json,
            },
            WorkspaceArtifactSourceV1::File {
                name: "todo".to_owned(),
                file: "docs/TODO.md".to_owned(),
                parse: WorkspaceArtifactParse::Lines,
            },
        ]
    );
    for file in ["/etc/passwd", "../secrets", "docs/../../x", "~/notes", r"C:\Windows\x"] {
        let err = parse_sources(&json!([{ "name": "x", "kind": "file", "file": file }])).unwrap_err();
        assert!(err.contains("workspace"), "{file}: {err}");
    }
    assert!(
        parse_sources(&json!([
            { "name": "a", "kind": "shell", "command": "x" },
            { "name": "a", "kind": "shell", "command": "y" },
        ]))
        .unwrap_err()
        .contains("twice")
    );
    assert!(
        parse_sources(&json!([{ "name": "pull-list", "kind": "shell", "command": "x" }]))
            .unwrap_err()
            .contains("must be an identifier")
    );
    let e = parse_sources(&json!([{ "name": "constructor", "kind": "shell", "command": "x" }])).unwrap_err();
    assert!(e.contains("\"constructor\" is reserved") && e.contains("try \"myConstructor\""), "{e}");
    let e = parse_sources(&json!([{ "name": "path", "kind": "shell", "command": "x" }])).unwrap_err();
    assert!(e.contains("\"path\" is reserved (Aiden's phone apps") && e.contains("try \"myPath\""), "{e}");
    let e = parse_sources(&json!([{ "name": "childCount", "kind": "shell", "command": "x" }])).unwrap_err();
    assert!(e.contains("reserved") && e.contains("try \"myChildCount\""), "{e}");
    let ok = parse_sources(&json!([{ "name": "myPath", "kind": "shell", "command": "x" }])).unwrap();
    assert_eq!(ok[0].name(), "myPath");

    let e = parse_actions(
        &json!([{ "name": "go", "label": "Go", "command": "git show {{path}}", "params": [{ "name": "path" }] }]),
    )
    .unwrap_err();
    assert!(e.contains("params[0]: the name \"path\" is reserved") && e.contains("try \"myPath\""), "{e}");
    let ok = parse_actions(
        &json!([{ "name": "go", "label": "Go", "command": "git show {{myPath}}", "params": [{ "name": "myPath" }] }]),
    )
    .unwrap();
    assert_eq!(ok[0].params[0].name, "myPath");
    let e = parse_actions(&json!([{ "name": "token", "label": "Token", "command": "x" }])).unwrap_err();
    assert!(e.contains("actions[0]: the name \"token\" is reserved") && e.contains("try \"myToken\""), "{e}");
    assert!(parse_sources(&json!([{ "name": "x", "kind": "http", "command": "x" }])).unwrap_err().contains("kind"));
}

/// ts: action templates may only name their own params
#[test]
fn action_templates_may_only_name_their_own_params() {
    let parsed = parse_actions(&json!([
        { "name": "merge", "label": "Merge pull request", "command": "gh pr merge {{number}} --squash", "params": [{ "name": "number", "type": "number" }] }
    ]))
    .unwrap();
    assert_eq!(
        parsed,
        vec![WorkspaceArtifactActionV1 {
            name: "merge".to_owned(),
            label: "Merge pull request".to_owned(),
            command: "gh pr merge {{number}} --squash".to_owned(),
            params: vec![WorkspaceArtifactParamV1 {
                name: "number".to_owned(),
                param_type: WorkspaceArtifactParamType::Number,
            }],
        }]
    );
    let err = parse_actions(&json!([
        { "name": "merge", "label": "Merge", "command": "gh pr merge {{id}}", "params": [{ "name": "number" }] }
    ]))
    .unwrap_err();
    assert!(err.contains("{{id}} is not one of its params"), "{err}");
    assert!(parse_actions(&json!([{ "name": "merge", "label": "", "command": "x" }])).unwrap_err().contains("label"));
}

/// ts: refresh intervals are opt-in and never faster than a minute
#[test]
fn refresh_intervals_are_opt_in_and_never_faster_than_a_minute() {
    assert_eq!(
        parse_workspace_artifact_refresh(None).unwrap(),
        WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None }
    );
    assert_eq!(
        parse_workspace_artifact_refresh(Some(&json!({ "onOpen": false, "intervalSeconds": 300 }))).unwrap(),
        WorkspaceArtifactRefreshV1 { on_open: false, interval_seconds: Some(300) }
    );
    assert!(parse_workspace_artifact_refresh(Some(&json!({ "intervalSeconds": 5 }))).unwrap_err().contains("60"));
}

/// ts: filled-in values reach the program as single literal arguments, and the preview reads the same to a shell
#[test]
fn filled_in_values_reach_program_as_single_literal_arguments() {
    let merge = merge_action();
    let hostile = [
        "$(touch /tmp/aiden-pwned)",
        "'; echo hi; '",
        "a  b c",
        "\"$HOME\"",
        "`id`",
        "plain",
        "x\"y",
        "subject\n\nbody; echo hi",
        "a\tb",
    ];
    for value in hostile {
        let resolved = resolve_workspace_artifact_command(&merge, &[json!(value), json!(3)]).unwrap();
        let argvs = argv_of(&resolved);
        assert_eq!(argvs, vec![vec!["printf", "%s|%s", value, "3"]], "{value}");
        assert_eq!(run_argv(&argvs[0]), format!("{value}|3"), "{value}");
        assert_eq!(run_sh(resolved.preview()), format!("{value}|3"), "{value}");
    }
    let plain = resolve_workspace_artifact_command(
        &WorkspaceArtifactActionV1 {
            name: "a".to_owned(),
            label: "A".to_owned(),
            command: "git status | head -n 1 && echo $HOME".to_owned(),
            params: Vec::new(),
        },
        &[],
    )
    .unwrap();
    assert_eq!(
        plain,
        ResolvedWorkspaceArtifactCommand::Shell {
            command: "git status | head -n 1 && echo $HOME".to_owned(),
            preview: "git status | head -n 1 && echo $HOME".to_owned(),
        }
    );
}

/// ts: a value never runs as code, even where a template quotes its placeholder
#[test]
fn value_never_runs_as_code_even_where_template_quotes_placeholder() {
    let marker = std::env::temp_dir().join(format!("aiden-artifact-injection-{}", std::process::id()));
    let _ = std::fs::remove_file(&marker);
    let m = marker.to_string_lossy().into_owned();
    let values = [format!("$(touch {m})"), format!("'; touch {m}; '"), format!("`touch {m}`")];
    let mk = |command: &str| WorkspaceArtifactActionV1 {
        name: "a".to_owned(),
        label: "A".to_owned(),
        command: command.to_owned(),
        params: vec![WorkspaceArtifactParamV1 {
            name: "body".to_owned(),
            param_type: WorkspaceArtifactParamType::String,
        }],
    };
    for value in &values {
        let resolved = resolve_workspace_artifact_command(&mk("printf '%s' {{body}}"), &[json!(value)]).unwrap();
        let _ = run_argv(&argv_of(&resolved)[0]);
    }
    for template in [
        r#"printf '%s' "{{body}}""#,
        "printf '%s' '{{body}}'",
        "printf '%s' `echo {{body}}`",
        "printf '%s' $(echo {{body}})",
    ] {
        for value in &values {
            let err = resolve_workspace_artifact_command(&mk(template), &[json!(value)]).unwrap_err();
            assert!(err.contains("A is turned off"), "{template}: {err}");
        }
    }
    assert!(!marker.exists());
}

/// ts: a template cannot run with a different value from the one its confirmation shows
#[test]
fn template_cannot_run_with_different_value_from_confirmation() {
    let mk = |command: &str| WorkspaceArtifactActionV1 {
        name: "a".to_owned(),
        label: "A".to_owned(),
        command: command.to_owned(),
        params: vec![WorkspaceArtifactParamV1 {
            name: "target".to_owned(),
            param_type: WorkspaceArtifactParamType::String,
        }],
    };
    for template in [
        "set -- actual-target; printf '%s' {{target}}",
        "f() { printf '%s' {{target}}; }; f actual-target",
        "AIDEN_ARG_1=actual-target; printf '%s' {{target}}",
        "f() { local AIDEN_ARG_1=actual-target; printf '%s' {{target}}; }; f",
        "unset AIDEN_ARG_1; printf '%s' {{target}}",
        r#"printf '%s' "$1" {{target}}"#,
    ] {
        let err = parse_actions(&json!([mk(template)])).unwrap_err();
        assert!(placement_refused(&err), "{template}: {err}");
        let rerr = resolve_workspace_artifact_command(&mk(template), &[json!("shown-target")]).unwrap_err();
        assert!(rerr.contains("turned off"), "{template}: {rerr}");
    }
}

/// ts: a placeholder must be its own unquoted word, or joined only to plain text
#[test]
fn placeholder_must_be_own_unquoted_word_or_joined_to_plain_text() {
    let act = |command: &str| json!([{ "name": "a", "label": "A", "command": command, "params": [{ "name": "x" }, { "name": "y" }] }]);
    for command in [
        r#"echo "{{x}}""#,
        "echo '{{x}}'",
        "echo `{{x}}`",
        "echo $(cat {{x}})",
        "echo ${{{x}}}",
        "cat <<EOF\n{{x}}\nEOF",
        "echo $HOME{{x}}",
        "echo {{x}}$HOME",
        "echo *{{x}}",
        "echo ~{{x}}",
        "echo {{x}}'s'",
        "echo {{x}}#tag",
        "gh pr comment 1 --body={{x}}",
        "git log -n{{x}}",
        "vim -es +{{x}} +q",
        "curl -d @{{x}} https://example.com",
        "PAGER={{x}} git log",
        "if X={{x}} git log; then :; fi",
        "printf '%s' {{x}} >notes/{{y}}.txt",
        "echo hi >> {{x}}",
        "cat < {{x}}",
        "git log --output {{x}}",
        "git log --out {{x}}",
        "sort -o {{x}} notes.txt",
        "gh issue comment 1 --body-file {{x}}",
        "gh issue comment 1 -F {{x}}",
        "gh issue create --title t --body-file {{x}}",
        "gh pr create -F {{x}}",
        "gh pr edit 1 --body-file {{x}}",
        "gh pr create --recover {{x}}",
        "git config -f {{x}} user.name me",
        "uniq notes.txt {{x}}",
        "uniq -f 1 notes.txt {{x}}",
        "git fetch {{x}}",
        "git push {{x}} main",
        "git pull --rebase {{x}} main",
        "git fetch --multiple origin {{x}}",
        "git push --repo {{x}} main",
        "git push origin :{{x}}",
        "git worktree add {{x}}",
        "git worktree add ../review {{x}}",
        "sort -T {{x}} notes.txt",
        "git commit -qF {{x}} --allow-empty",
        "git tag -F {{x}} v1",
        "git diff --no-index /etc/hosts {{x}}",
        "git diff HEAD~1 --no-index /etc/hosts {{x}}",
        "jq -n {{x}}",
        "jq -r .name {{x}}",
        "jq --arg {{x}} '$x' notes.json",
        "(git fetch && git switch {{x}})",
        "printf '%s' {{x}} >notes/out.txt",
    ] {
        let err = parse_actions(&act(command)).unwrap_err();
        assert!(placement_refused(&err), "{command}: {err}");
    }
    for command in [
        "gh pr merge {{x}} --squash",
        "echo {{x}}; echo done",
        "git fetch && git switch {{x}}",
        r#"echo "fixed" {{x}}"#,
        "git show HEAD:{{x}}",
        "git push origin {{x}}:refs/heads/{{y}}",
        "cat notes/{{x}}.md",
        "printf '%s' {{x}} >/dev/null",
        "uniq -f 1 {{x}}",
    ] {
        assert_eq!(parse_actions(&act(command)).unwrap().len(), 1, "{command}");
    }
}

/// ts: an option that takes its value only joined is refused with advice that saves when followed
#[tokio::test]
async fn option_that_takes_value_only_joined_refused_with_advice() {
    let advice_re = Regex::new(r"Write (?:a fixed )?(.+?)(?:,? or |\.(?: |$))").unwrap();
    for (command, written) in [
        ("git diff -U{{n}} -- {{file}}", "-U{{n}}"),
        ("git diff --unified={{n}} -- {{file}}", "--unified={{n}}"),
        ("git diff -U {{n}} -- {{file}}", "-U {{n}}"),
        ("git log --format={{fmt}} -- {{file}}", "--format={{fmt}}"),
        ("git log --pretty={{fmt}} -- {{file}}", "--pretty={{fmt}}"),
        ("git log --format {{fmt}} -- {{file}}", "--format {{fmt}}"),
        ("git show --pretty={{fmt}} {{rev}}", "--pretty={{fmt}}"),
        ("git log -U{{n}} -p -- {{file}}", "-U{{n}}"),
        ("git show -U{{n}} {{rev}}", "-U{{n}}"),
        ("git log --unified={{n}} -p -- {{file}}", "--unified={{n}}"),
        ("git pull -j{{n}} origin {{branch}}", "-j{{n}}"),
        ("git pull --jobs={{n}} origin {{branch}}", "--jobs={{n}}"),
        ("grep --context={{n}} -e {{p}} notes.md", "--context={{n}}"),
        ("grep --context {{n}} -e {{p}} notes.md", "--context {{n}}"),
    ] {
        let msg = save_command(command).unwrap_err();
        assert!(!msg.contains("separate word"), "{command}: {msg}");
        let advice = advice_re
            .captures(&msg)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
            .unwrap_or_else(|| panic!("{command}: no form to write in {msg}"));
        let followed = command.replace(written, advice);
        assert_eq!(save_command(&followed).unwrap().len(), 1, "{command} -> {followed}");
    }

    let repo = tempfile::tempdir().unwrap();
    let mut env: HashMap<String, String> =
        aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    env.insert("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned());
    env.insert("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned());
    env.insert("LC_ALL".to_owned(), "C".to_owned());
    env.insert("LANG".to_owned(), "C".to_owned());
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .env_clear()
            .envs(&env)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.path().join("notes.md"), "one\n").unwrap();
    git(&["add", "notes.md"]);
    git(&["commit", "-qm", "one"]);
    std::fs::write(repo.path().join("notes.md"), "one\ntwo\nthree\n").unwrap();
    git(&["commit", "-qam", "two"]);

    let run = |command: &str, values: &[&str]| {
        let action = save_command(command).unwrap().into_iter().next().unwrap();
        let vals: Vec<Value> = values.iter().map(|s| json!(s)).collect();
        let resolved = resolve_workspace_artifact_command(&action, &vals).unwrap();
        let ResolvedWorkspaceArtifactCommand::Argv { steps, .. } = resolved else {
            panic!("expected argv for {command}");
        };
        let cwd = repo.path().to_path_buf();
        let env_c = env.clone();
        async move {
            run_argv_plan(ArgvPlanOptions {
                steps,
                cwd,
                env: env_c,
                timeout_ms: 10_000,
                max_output_bytes: 1_000_000,
                signal: None,
            })
            .await
        }
    };

    let has_rg = Command::new("rg").arg("--version").output().is_ok_and(|o| o.status.success());
    let sep_re = Regex::new(r"Pass it as a separate word: (\S+ \{\{\w+\}\})\.").unwrap();
    let join_re = Regex::new(r"(-[\w-]+)=?(\{\{\w+\}\})").unwrap();
    let refuse_re = Regex::new(r"and page data may not be passed|page data cannot fill its value|starting from line N with page data is not supported").unwrap();

    let cases: &[(&str, &[&str], Option<&str>)] = &[
        ("git log -n{{n}} -- {{file}}", &["1", "notes.md"], Some("one-commit")),
        ("head -n{{n}} notes.md", &["1"], Some("one-line")),
        ("rg -C{{n}} {{p}} notes.md", &["0", "two"], Some("two-line")),
        ("git log -L{{n}},+3:notes.md", &[], None),
        ("git log -W{{n}} -- {{file}}", &[], None),
        ("git log --decorate={{d}} -- {{file}}", &["short", "notes.md"], None),
        ("git diff --color={{c}} -- {{file}}", &["never", "notes.md"], None),
        ("git log --stat={{n}} -- {{file}}", &["1", "notes.md"], None),
        ("git diff -M{{n}} -- {{file}}", &["50%", "notes.md"], None),
        ("git diff -B{{n}} -- {{file}}", &["50%", "notes.md"], None),
        ("tail -n+{{n}} notes.md", &["2"], None),
    ];

    for &(command, values, check) in cases {
        let msg = save_command(command).unwrap_err();
        let separate = sep_re.captures(&msg).and_then(|c| c.get(1)).map(|m| m.as_str());
        let written = join_re.replace(command, "$1 $2").into_owned();
        if let Some(sep) = separate {
            assert!(check.is_some(), "{command} was advised to pass value apart");
            let followed = command.replace(&sep.replace(' ', ""), sep);
            assert_eq!(followed, written, "{command}");
            assert_eq!(save_command(&followed).unwrap().len(), 1, "{command} -> {followed}");
            if !(command.starts_with("rg ") && !has_rg) {
                let res = run(&followed, values).await;
                assert_eq!(res.exit_code, Some(0), "{followed}: {}", res.stderr);
                match check.unwrap() {
                    "one-commit" => {
                        let count = res.stdout.lines().filter(|l| l.starts_with("commit ")).count();
                        assert_eq!(count, 1, "stdout: {}", res.stdout);
                    }
                    "one-line" => assert_eq!(res.stdout, "one\n"),
                    "two-line" => assert_eq!(res.stdout, "two\n"),
                    _ => unreachable!(),
                }
            }
        } else {
            assert!(refuse_re.is_match(&msg), "{command}: {msg}");
            if save_command(&written).is_ok() && !values.is_empty() {
                let res = run(&written, values).await;
                assert_ne!(res.exit_code, Some(0), "{written} took the value as option's");
                let pat = format!(r"fatal: (?:bad revision|ambiguous argument) '{}'", regex::escape(values[0]));
                assert!(Regex::new(&pat).unwrap().is_match(&res.stderr), "{written}: {}", res.stderr);
            }
        }
    }

    git(&["mv", "notes.md", "moved.md"]);
    std::fs::write(repo.path().join("moved.md"), "one\ntwo\nfour\n").unwrap();
    git(&["commit", "-qam", "move"]);
    let renamed = Regex::new(r"(?m)^R\d+\tnotes\.md\tmoved\.md$").unwrap();
    for option in
        ["-M50%", "-M5", "-M.5", "-C50%", "-B50%/60% -M50%", "--find-renames=50%", "--find-copies=50%", "-pM50%"]
    {
        let res = run(&format!("git diff --name-status {option} {{{{rev}}}}"), &["HEAD~1"]).await;
        assert_eq!(res.exit_code, Some(0), "{option}: {}", res.stderr);
        assert!(renamed.is_match(&res.stdout), "{option}: {}", res.stdout);
    }
    let strict = run("git diff --name-status -M90% {{rev}}", &["HEAD~1"]).await;
    assert_eq!(strict.exit_code, Some(0), "{}", strict.stderr);
    assert!(Regex::new(r"(?m)^D\tnotes\.md$").unwrap().is_match(&strict.stdout));
    assert!(!renamed.is_match(&strict.stdout));
    assert!(
        save_command("git diff -Mx {{rev}}").unwrap_err().contains("git diff with -Mx, an option Aiden does not check")
    );

    let score_forms = [
        "-M50%",
        "-M5.5",
        "-M.",
        "-M%",
        "-C5.",
        "-B50%/60%",
        "-B/60%",
        "-B50%/",
        "-B%/%",
        "--find-renames=",
        "--find-renames=5.5",
        "--find-copies=.",
        "--break-rewrites=50%/60%",
        "--break-rewrites=/60%",
        "-M50%%",
        "-M5.5.5",
        "-M5%5",
        "-M50%/60%",
        "-C5/5",
        "-B50%%",
        "-B50%/60%/",
        "-B50%x",
        "-M+5",
        "-M1e3",
        "--find-renames=--output=/tmp/aiden-score-probe",
        "--find-renames=50%/60%",
        "--find-copies=5/5",
        "--break-rewrites=50%x",
        "--find-copies-harder=",
        "--find-copies-harder=5",
    ];
    let mut refused_scores = 0usize;
    for option in score_forms {
        let taken = Command::new("git")
            .args(["-C", repo.path().to_str().unwrap(), "diff", "--name-status", option, "HEAD~1"])
            .env_clear()
            .envs(&env)
            .output()
            .unwrap()
            .status
            .success();
        let saved = match save_command(&format!("git diff --name-status {option} {{{{rev}}}}")) {
            Ok(_) => true,
            Err(e) => {
                assert!(e.contains(&format!("with {option}, an option Aiden does not check")), "{option}: {e}");
                false
            }
        };
        assert_eq!(saved, taken, "{option}: git {} it", if taken { "takes" } else { "refuses" });
        if !saved {
            refused_scores += 1;
        }
    }
    assert_eq!(refused_scores, 16);

    for command in ["git log -1 --format= --name-status", "git show --format= --name-status"] {
        for option in ["-M50%", "-C50%", "-B50%/60% -M50%", "--find-renames=50%", "--find-copies-harder"] {
            let res = run(&format!("{command} {option} {{{{rev}}}}"), &["HEAD"]).await;
            assert_eq!(res.exit_code, Some(0), "{command} {option}: {}", res.stderr);
            assert!(renamed.is_match(&res.stdout), "{command} {option}: {}", res.stdout);
        }
        let strict_log = run(&format!("{command} -M90% {{{{rev}}}}"), &["HEAD"]).await;
        assert_eq!(strict_log.exit_code, Some(0), "{}", strict_log.stderr);
        assert!(!renamed.is_match(&strict_log.stdout));
        assert!(
            save_command(&format!("{command} -MC {{{{rev}}}}"))
                .unwrap_err()
                .contains("with -MC, an option Aiden does not check")
        );
    }

    std::fs::copy(repo.path().join("moved.md"), repo.path().join("copied.md")).unwrap();
    git(&["add", "copied.md"]);
    git(&["commit", "-qm", "copy"]);
    let copied = Regex::new(r"(?m)^C\d+\tmoved\.md\tcopied\.md$").unwrap();
    for (command, rev) in [
        ("git diff --name-status", "HEAD~1"),
        ("git log -1 --format= --name-status", "HEAD"),
        ("git show --format= --name-status", "HEAD"),
    ] {
        let plain = run(&format!("{command} -C {{{{rev}}}}"), &[rev]).await;
        assert_eq!(plain.exit_code, Some(0), "{}", plain.stderr);
        assert!(Regex::new(r"(?m)^A\tcopied\.md$").unwrap().is_match(&plain.stdout));
        let harder = run(&format!("{command} -C --find-copies-harder {{{{rev}}}}"), &[rev]).await;
        assert_eq!(harder.exit_code, Some(0), "{}", harder.stderr);
        assert!(copied.is_match(&harder.stdout));
    }
}

/// ts: a misplaced placeholder is refused with the fix for where it sits
#[test]
fn misplaced_placeholder_refused_with_fix() {
    let refusal = |command: &str, param: &str| {
        parse_actions(&json!([{ "name": "a", "label": "A", "command": command, "params": [{ "name": param }] }]))
            .expect_err(&format!("{command} was accepted"))
    };
    assert!(
        refusal("head -n{{count}} notes.txt", "count")
            .contains("{{count}} cannot be joined to the option -n. Pass it as a separate word: -n {{count}}.")
    );
    assert!(
        refusal("cut -f{{col}} notes.txt", "col")
            .contains("joined to the option -f. Pass it as a separate word: -f {{col}}.")
    );
    assert!(
        refusal("gh pr comment 1 --body={{body}}", "body")
            .contains("joined to the option --body. Pass it as a separate word: --body {{body}}.")
    );
    assert!(
        refusal(r#"echo "{{x}}""#, "x")
            .starts_with("actions[0]: {{x}} cannot sit inside double quotes. Leave the quotes off")
    );
    assert!(refusal("echo '{{x}}'", "x").contains("cannot sit inside single quotes"));
    assert!(refusal("{{x}} status", "x").contains("{{x}} cannot be the command itself. Write the program literally"));
    assert!(refusal("git {{x}}", "x").contains("cannot be the git subcommand. Write the subcommand literally"));
    assert!(
        refusal("git worktree {{x}}", "x")
            .contains("cannot be the git worktree verb. Write list, add or remove literally")
    );
    assert!(
        refusal("gh {{x}} view 1", "x").contains("cannot be the gh command. Write the command and its verb literally")
    );
    assert!(
        refusal("gh pr {{x}} 1", "x")
            .contains("cannot be the gh pr verb. Write the verb literally, as in gh pr view {{x}}")
    );
    assert!(refusal("echo +{{x}}", "x").contains("cannot follow +, which programs read as a command"));
    let head_err = refusal("head -{{count}} notes.txt", "count");
    assert!(
        head_err.contains("{{count}} cannot follow a bare -")
            && head_err.contains("The number needs its option as a separate word, for example -n {{count}}."),
        "{head_err}"
    );
    assert!(!refusal("git log -{{count}}", "count").contains("- {{count}}"));
    assert!(refusal("tail -n +{{count}} notes.txt", "count").contains("{{count}} cannot follow + there: use -n {{count}} (last N lines); starting from line N with page data is not supported."));
    let bytes_err = refusal("tail --bytes +{{count}} notes.txt", "count");
    assert!(bytes_err.contains("use --bytes {{count}} (last N bytes); starting from byte N"), "{bytes_err}");
    assert!(refusal("cat a{{x}}'b'", "x").contains("cannot be joined to quoted text"));
    let co_err = refusal("git checkout {{x}} notes.md -q", "x");
    assert!(
        co_err.contains("-q is written after the files of git checkout.") && co_err.contains("Write -q before {{x}}."),
        "{co_err}"
    );
    for command in ["head -n{{count}} notes.txt", r#"echo "{{count}}""#, "{{count}} status"] {
        assert!(!refusal(command, "count").contains("own unquoted word"), "{command}");
    }
}

/// ts: a template with page data runs without a shell, so shell syntax the checker cannot model is refused
#[test]
fn template_with_page_data_refuses_unmodeled_shell_syntax() {
    let act = |command: &str| json!([{ "name": "a", "label": "A", "command": command, "params": [{ "name": "x" }] }]);
    for command in [
        "echo {{x}} | ((sh) )",
        "echo {{x}} | ((sh -s) ) 2>&1",
        "echo {{x}} | { ((sh) ); }",
        "echo {{x}} | $((sh) )",
        "( (sh -c 'touch PWNED') ); echo {{x}}",
        "echo [[ {{x}}; sh -c 'touch PWNED'; ]]",
        "echo {{x}} [[ | sh ]]",
        "[[ a ]] ; echo {{x}}; [[ b ]]; sh -c 'touch PWNED'",
        "echo {{x}} $((sh -c 'touch PWNED') )",
        "echo {{x}} $[ $(touch PWNED) ]",
        "echo {{x}} $(echo ')'); sh -c 'touch PWNED'",
        "echo {{x}} ${a:-'}'}; sh -c 'touch PWNED'",
        r"echo {{x}} $'a\'b'; sh -c 'touch PWNED'",
        "echo {{x}} & sh -c 'touch PWNED'",
        "echo {{x}} |& sh",
        "echo {{x}} &>/dev/null; sh",
        "echo {{x}} # ; sh",
        r"echo {{x}} \; sh",
        "echo {{x}} <(sh -c 'touch PWNED')",
        "echo {{x}} > >(sh)",
        "echo {{x}} <<-EOF\nEOF",
        "case a in a) sh;; esac; echo {{x}}",
        "echo {{x}} ;; sh",
        "! echo {{x}}",
        r"e\val {{x}}",
        "ev\\\nal {{x}}",
        "echo {{x}} | while read l; do $l; done",
        "echo {{x}} | tee PWNED",
        "echo {{x}} > a.sh; sh a.sh",
    ] {
        let err = parse_actions(&act(command)).unwrap_err();
        assert!(placement_refused(&err), "{command}: {err}");
    }

    let parsed = parse_actions(&json!([{
        "name": "a",
        "label": "A",
        "command": "git fetch -q 2>/dev/null || git status && git log -1 {{x}} 2>&1 | head -n 1; \\\n  git status >/dev/null",
        "params": [{ "name": "x" }],
    }]))
    .unwrap();
    let resolved = resolve_workspace_artifact_command(&parsed[0], &[json!("main")]).unwrap();
    let ResolvedWorkspaceArtifactCommand::Argv { steps, .. } = resolved else { panic!("expected argv") };
    let mut git_env = HashMap::new();
    git_env.insert("GIT_LITERAL_PATHSPECS".to_owned(), "1".to_owned());
    assert_eq!(
        steps,
        vec![
            WorkspaceArtifactArgvStep {
                connector: WorkspaceArtifactConnector::Semi,
                pipeline: vec![WorkspaceArtifactArgvCommand {
                    argv: vec!["git".into(), "fetch".into(), "-q".into()],
                    redirects: vec![WorkspaceArtifactRedirect::ErrToNull],
                    env: Some(git_env.clone()),
                    paths: None,
                }],
            },
            WorkspaceArtifactArgvStep {
                connector: WorkspaceArtifactConnector::Or,
                pipeline: vec![WorkspaceArtifactArgvCommand {
                    argv: vec!["git".into(), "status".into()],
                    redirects: Vec::new(),
                    env: Some(git_env.clone()),
                    paths: None,
                }],
            },
            WorkspaceArtifactArgvStep {
                connector: WorkspaceArtifactConnector::And,
                pipeline: vec![
                    WorkspaceArtifactArgvCommand {
                        argv: vec!["git".into(), "log".into(), "-1".into(), "main".into()],
                        redirects: vec![WorkspaceArtifactRedirect::ErrToOut],
                        env: Some(git_env.clone()),
                        paths: Some(vec![3]),
                    },
                    WorkspaceArtifactArgvCommand {
                        argv: vec!["head".into(), "-n".into(), "1".into()],
                        redirects: Vec::new(),
                        env: None,
                        paths: None,
                    },
                ],
            },
            WorkspaceArtifactArgvStep {
                connector: WorkspaceArtifactConnector::Semi,
                pipeline: vec![WorkspaceArtifactArgvCommand {
                    argv: vec!["git".into(), "status".into()],
                    redirects: vec![WorkspaceArtifactRedirect::OutToNull],
                    env: Some(git_env),
                    paths: None,
                }],
            },
        ]
    );
    assert_eq!(
        parse_actions(&json!([{ "name": "a", "label": "A", "command": "echo hi | ((sh) )" }])).unwrap().len(),
        1
    );
}

/// ts: a joined value reaches the program as part of one literal argument
#[test]
fn joined_value_reaches_program_as_part_of_one_literal_argument() {
    let action = parse_actions(&json!([{
        "name": "a",
        "label": "A",
        "command": "printf '%s|' HEAD:{{x}} {{x}}.md",
        "params": [{ "name": "x", "type": "string" }],
    }]))
    .unwrap()
    .into_iter()
    .next()
    .unwrap();
    for value in ["main", "a b", "$(id)", "*", "x;y"] {
        let resolved = resolve_workspace_artifact_command(&action, &[json!(value)]).unwrap();
        let argvs = argv_of(&resolved);
        assert_eq!(argvs, vec![vec!["printf", "%s|", &format!("HEAD:{value}"), &format!("{value}.md")]], "{value}");
        assert_eq!(run_argv(&argvs[0]), format!("HEAD:{value}|{value}.md|"), "{value}");
        assert_eq!(run_sh(resolved.preview()), format!("HEAD:{value}|{value}.md|"), "{value}");
    }
}

/// ts: a placeholder cannot be run as a command or hidden from the check
#[test]
fn placeholder_cannot_be_run_as_command_or_hidden() {
    let actions = |command: &str, ty: &str| json!([{ "name": "a", "label": "A", "command": command, "params": [{ "name": "x", "type": ty }] }]);
    let refused = [
        "{{x}} --version",
        "echo ok; {{x}}",
        "echo ok | {{x}}",
        "eval {{x}}",
        "sh -c {{x}}",
        "xargs {{x}}",
        "if {{x}}; then echo ok; fi",
        "FOO=1 {{x}}",
        r#"eval "${HOME}" {{x}}"#,
        "eval ';' {{x}}",
        "'eval' echo {{x}}",
        "$RUNNER {{x}}",
        "if true; then {{x}}; fi",
        "eval echo {{x}}",
        "bash -lc {{x}}",
        "sudo -u me {{x}}",
        "find . -exec {{x}} ;",
        r#"echo $(printf ")" {{x}})"#,
        "{ {{x}}; }",
        r"printf '%s' \{{x}}",
        "# say \"hi\necho \"{{x}}\"",
        "echo {{x}} '",
        "echo $AIDEN_ARG_1 {{x}}",
        "FOO='two words' eval {{x}}",
        ">/dev/null eval {{x}}",
        "eval 2>&1 {{x}}",
        "# a comment\neval {{x}}",
        "# a comment\n{{x}}",
        "ev\\\nal {{x}}",
        "coproc eval {{x}}",
        "/usr/bin/env {{x}}",
        "/usr/bin/en? {{x}}",
        "{e,e}val {{x}}",
        "echo <({{x}})",
        "trap {{x}} EXIT",
        "python3 -c {{x}}",
        "python3.12 -Ic {{x}}",
        "python3 -m {{x}}",
        "python3 {{x}}",
        "node -e {{x}}",
        "perl -ne {{x}}",
        "ruby -e {{x}}",
        "bash {{x}}",
        "awk {{x}} notes.txt",
        "awk -F , {{x}} notes.txt",
        "awk -f {{x}} notes.txt",
        "sed -n {{x}} notes.txt",
        "sqlite3 app.db {{x}}",
        "psql -c {{x}}",
        "git -c {{x}} status",
        "git --git-dir .git -c {{x}} probe",
        "git --namespace review -c {{x}} probe",
        "git --shallow-file shallow -c {{x}} probe",
        "git --some-future-option value -c {{x}} probe",
        "git fetch --upload-pack {{x}} origin",
        "git -C repo push --receive-pack {{x}} origin",
        "git clone -u {{x}} repo copy",
        "git rebase -x {{x}} main",
        "git merge -s {{x}} main",
        "git pull --strategy {{x}} origin main",
        "git cherry-pick --strat {{x}} HEAD",
        "git submodule foreach {{x}}",
        "git bisect run {{x}}",
        "rsync -avze {{x}} src host:dst",
        "tar -I {{x}} -xf notes.tar",
        "zip -T --unzip-command {{x}} notes.zip notes.txt",
        "scp -o {{x}} notes.txt host:",
        "man -P {{x}} ls",
        "make {{x}}",
        "make -C {{x}} test",
        "git ls-remote --upload-p {{x}} .",
        "git fetch --upload {{x}} origin",
        "git clone -c {{x}} repo copy",
        "git clone --conf {{x}} repo copy",
        "git send-email --sendmail-cmd {{x}} patch",
        "tar --use-compress {{x}} -cf notes.tar notes.txt",
        "sort --compress-program {{x}} notes.txt",
        "zip --unzip {{x}} notes.zip",
        "gh pr view 1 --shell {{x}}",
        "git config core.sshCommand {{x}}",
        "git config --global core.fsmonitor {{x}}",
        "git config alias.st {{x}}",
        "git config include.path {{x}}",
        "git config --get {{x}}",
        "script -q /dev/null {{x}}",
        "hash -p {{x}} ls",
        "npm exec {{x}}",
        "npx {{x}}",
        "bun x {{x}}",
        "pnpm dlx {{x}}",
        "yarn dlx {{x}}",
        "go run {{x}}",
        "vim -es {{x}}",
        "less {{x}}",
        "ssh -o ProxyCommand={{x}} host true",
        "git rebase -qx {{x}} HEAD~2",
        "git rebase -fx {{x}} HEAD~2",
        "git merge -qs {{x}} HEAD",
        "git pull -qs {{x}}",
        "gh pr merge 1 -sF {{x}}",
        "gh pr review 1 -cF {{x}}",
        "gh pr comment 1 -eF {{x}}",
        "git config user.name foo -zf {{x}}",
        "git config set user.name foo --fil {{x}}",
        "rg --pr cat {{x}}",
        "git fetch --refmap {{x}} origin",
        "git pull --refmap {{x}} origin main",
        "git fetch origin main --unknown-option {{x}}",
        "git blame --contents {{x}} notes.txt",
        "git blame -S {{x}} notes.txt",
        "git blame --ignore-revs-file {{x}} notes.txt",
        "git ls-files --exclude-from {{x}}",
        "git ls-files -X {{x}}",
        "git log -O {{x}}",
        "git diff -O {{x}}",
        "jq -R -L --arg . {{x}}",
        "jq -n --arg --arg . {{x}}",
        "jq -n --rawfile v {{x}} .",
        "jq -n --slurpfile v {{x}} .",
        "jq -f {{x}}",
        "jq --args -n '$ARGS' {{x}}",
        "jq -n --jsonargs '$ARGS' {{x}}",
        "jq . {{x}}",
        "git stash {{x}}",
        "git stash {{x}} -m note",
        "gh pr view 1 --jq {{x}}",
        "gh pr list -q {{x}}",
        "gh pr view 1 --template {{x}}",
        "gh pr list -R {{x}}",
        "gh pr view --repo {{x}}",
        "gh pr create --template {{x}}",
        "gh pr list --search -- {{x}}",
        "gh pr list -- {{x}}",
        "gh pr view 1 {{x}}",
    ];
    for command in refused {
        let err = parse_actions(&actions(command, "string")).unwrap_err();
        assert!(placement_refused(&err), "{command}: {err}");
    }

    let allowed = [
        "test {{x}} -gt 0 && echo big",
        r"printf '%s\n' {{x}} | sort",
        "git fetch -q || git checkout {{x}}",
        "printf '%s\\n' {{x}}\ngit status",
        "echo '((' {{x}} '[[' '$(id)'",
        r"printf '%s\n' command | grep -F command -- {{x}}",
        r"printf '%s\n' command is {{x}}",
        "grep -c {{x}} notes.txt",
        "git log --format=%h 2>&1 {{x}}",
        "gh pr merge \\\n  {{x}} --squash",
        "git grep -c {{x}}",
        "git log -c {{x}}",
        "git cherry-pick -x {{x}}",
        "git cherry-pick -s {{x}}",
        "git commit -qm {{x}}",
        "git commit -mq {{x}}",
        "git rebase -q --onto main {{x}}",
        "git merge --no-ff {{x}}",
        "git push -u origin {{x}}",
        "git config user.name {{x}}",
        "git config --global user.email {{x}}",
        "sort -k 2 {{x}}",
        "git --no-pager log -c {{x}}",
        "git worktree add -b {{x}} ../review",
        "git remote -v | grep -F -- {{x}}",
        "gh browse {{x}}",
        "gh run view {{x}} --log | tail -n 20",
        "gh issue create --title {{x}} --body 'From the page'",
        "gh issue edit 3 --title {{x}}",
        "gh pr create --draft --title {{x}} --body {{x}}",
        "gh pr edit {{x}} --add-label bug",
        "gh pr ready {{x}}",
        "gh pr checks {{x}} --watch",
        "gh run rerun {{x}} --failed",
        "gh run watch {{x}}",
        "gh run cancel {{x}}",
        "gh release view {{x}}",
        "gh release list --limit {{x}}",
        "gh label list --search {{x}}",
        "gh workflow view {{x}}",
        "gh workflow list --limit {{x}}",
        "jq -r --arg name {{x}} '.[] | select(.name == $name)' notes.json | sort | uniq -c",
        "git push origin {{x}}",
        "git diff HEAD -- {{x}}",
        "git stash push -m {{x}}",
        "git stash -m {{x}}",
        "git blame -L {{x}} notes.txt",
        "git grep -e {{x}}",
        "gh pr view {{x}} --json title",
        "gh pr list --search {{x}} --limit 5",
        "gh pr list --base {{x}}",
        "jq -n --argjson n {{x}} '$n + 1'",
    ];
    for command in allowed {
        assert_eq!(parse_actions(&actions(command, "string")).unwrap().len(), 1, "{command}");
    }

    let off_list = [
        "echo {{x}} | sh",
        r"printf '%s\n' {{x}} | bash",
        "echo {{x}} > a.sh; sh a.sh",
        "sh <<< {{x}}",
        "bash --rcfile notes.txt {{x}}",
        r#"sh -c 'printf %s "$1"' sh {{x}}"#,
        "python3 -X dev -W ignore {{x}}",
        "python3 scripts/report.py {{x}}",
        "node -C dev {{x}}",
        "node --title t {{x}}",
        "awk -f notes.txt {{x}}",
        "awk '{ print $1 }' {{x}}",
        "sed -n '1,5p' {{x}}",
        "sqlite3 {{x}} 'select 1'",
        "expect -c {{x}}",
        "osascript -l JavaScript {{x}}",
        "lldb --batch -o {{x}}",
        "tmux new-session -d {{x}}",
        "screen -dm {{x}}",
        "ssh-agent {{x}}",
        "sftp -D {{x}} x",
        "open {{x}}",
        "docker run --rm {{x}}",
        "code --install-extension {{x}}",
        "curl -o {{x}} file:///etc/hosts",
        "rsync -av {{x}} backup/",
        "tar -xf {{x}}",
        "make -j {{x}} test",
        "npm install --offline --no-save {{x}}",
        "npm run {{x}}",
        "npm view {{x}} version",
        "pip install {{x}}",
        "brew install {{x}}",
        "cargo install {{x}}",
        "yarn add {{x}}",
        "uv pip install {{x}}",
        "go test -run {{x}} ./...",
        r#"set -- {{x}}; "$@""#,
        "for f in {{x}}; do $f; done",
        "alias l={{x}}\nl",
        "let {{x}}",
        "read -r first < notes.txt; echo {{x}}",
        "unset {{x}}",
        "f() { printf %s {{x}}; }; f",
        "f () { local {{x}}; }; f",
        "cd sub && git switch {{x}}",
        "exec git log {{x}}",
        "command git log {{x}}",
        "git filter-branch -f --tree-filter {{x}} HEAD",
        "git instaweb --httpd {{x}}",
        "git submodule add {{x}}",
        "git difftool -t {{x}} HEAD",
        "git send-email --to {{x}} patch",
        "git -C repo log {{x}}",
        "git --exec-path=bin log {{x}}",
        "git $SUB {{x}}",
        "git config core.editor {{x}}",
        "GIT_PAGER=cat git log {{x}}",
        "gh api repos/acme/app/issues -f title={{x}}",
        "gh extension install {{x}}",
        "gh workflow run deploy.yml -f ref={{x}}",
        "gh workflow run {{x}}",
        "gh secret set TOKEN --body {{x}}",
        "gh auth login --hostname {{x}}",
        "gh run download {{x}}",
        "gh repo clone {{x}}",
        "gh repo view {{x}}",
        "gh repo view {{x}} --json description",
        "gh repo list {{x}}",
        "gh release create {{x}}",
        "gh label create {{x}}",
        "gh issue checkout {{x}}",
        "gh run merge {{x}}",
        "gh alias set x {{x}}",
        "gh config set editor {{x}}",
        "/usr/bin/git log {{x}}",
        "'git' log {{x}}",
        r"\git log {{x}}",
        "$GIT log {{x}}",
        "echo {{x}} | xargs git log",
        "git log {{x}} | tee out.txt",
        "echo {{x}} $(npm run build)",
        "diff <(sh notes.txt) <(echo {{x}})",
        "echo `id` {{x}}",
        "echo $(( $(cat n) )) {{x}}",
        "echo ${!ref} {{x}}",
        "echo ${PS1@P} {{x}}",
        "echo {{x}}; echo $_",
        "sort --compress-program=gzip {{x}}",
        "rg --pre ./run-me {{x}}",
    ];
    for command in off_list {
        for ty in ["string", "number"] {
            let err = parse_actions(&actions(command, ty)).unwrap_err();
            assert!(placement_refused(&err), "{command} ({ty}): {err}");
        }
    }

    let npm_err = parse_actions(&actions("npm view {{x}} version", "string")).unwrap_err();
    assert!(npm_err.contains("a command that uses npm"));
    assert!(npm_err.contains("git status") && npm_err.contains("gh pr") && npm_err.contains("jq"));
    assert!(npm_err.contains("without {{params}} is not limited"));
    assert_eq!(
        parse_actions(&json!([{ "name": "a", "label": "A", "command": "npm view aiden version", "params": [] }]))
            .unwrap()
            .len(),
        1
    );
}

/// ts: filled-in values are checked against their declared types
#[test]
fn filled_in_values_checked_against_declared_types() {
    let merge = merge_action();
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("x"), json!("not a number")])
            .unwrap_err()
            .contains("number")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!({ "nested": true }), json!(1)])
            .unwrap_err()
            .contains("text")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("a\0b"), json!(1)])
            .unwrap_err()
            .contains("Comment: who contains a control character")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("a\rb"), json!(1)])
            .unwrap_err()
            .contains("contains a control character")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("a\u{001b}b"), json!(1)])
            .unwrap_err()
            .contains("contains a control character")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("a\u{202e}b"), json!(1)]).unwrap_err().contains("control")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("--upload-pack=x"), json!(1)])
            .unwrap_err()
            .contains("cannot start with \"-\"")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("a"), json!(1), json!("extra")])
            .unwrap_err()
            .contains("takes 2")
    );
    assert_eq!(
        resolve_workspace_artifact_command(&merge, &[json!("x"), json!("42")]).unwrap().preview(),
        "printf '%s|%s' 'x' '42'"
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("x"), json!(-1)])
            .unwrap_err()
            .contains("cannot be negative")
    );
    assert!(
        resolve_workspace_artifact_command(&merge, &[json!("x"), json!("-1")])
            .unwrap_err()
            .contains("cannot be negative")
    );
}

/// ts: where a value lands decides what it may be: no option, no refspec, no file outside the workspace
#[test]
fn where_value_lands_decides_what_it_may_be() {
    let run = |command: &str, value: Value, ty: WorkspaceArtifactParamType| {
        let action = WorkspaceArtifactActionV1 {
            name: "a".to_owned(),
            label: "A".to_owned(),
            command: command.to_owned(),
            params: vec![WorkspaceArtifactParamV1 { name: "x".to_owned(), param_type: ty }],
        };
        resolve_workspace_artifact_command(&action, &[value])
    };
    let err = run("git log -1 {{x}}", json!("--output=/tmp/x"), WorkspaceArtifactParamType::String).unwrap_err();
    assert!(err.contains("x cannot start with \"-\" there: the program would read it as an option. Pass such a value as an option's value"), "{err}");
    for (command, value) in [
        ("grep -F -- {{x}} notes.txt", "-v"),
        ("git grep -e -- {{x}}", "-Otouch /tmp/x"),
        ("rg -e -- {{x}}", "--pre=rm"),
        ("git commit -m -- {{x}}", "--amend"),
    ] {
        let e = run(command, json!(value), WorkspaceArtifactParamType::String).unwrap_err();
        assert!(e.contains("cannot start with \"-\"") || e.contains("may not be passed"), "{command}: {e}");
    }
    assert_eq!(
        argv_of(&run("grep -F -e {{x}} notes.txt", json!("-v"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["grep", "-F", "-e", "-v", "notes.txt"]
    );
    assert_eq!(
        argv_of(&run("git commit -m {{x}}", json!("--amend"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["git", "commit", "-m", "--amend"]
    );
    assert_eq!(
        argv_of(&run("gh pr list --search {{x}}", json!("-label:bug"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["gh", "pr", "list", "--search", "-label:bug"]
    );
    for value in ["+main", ":main", "main:other", "-main"] {
        let e = run("git push origin {{x}}", json!(value), WorkspaceArtifactParamType::String).unwrap_err();
        assert!(
            e.contains("x cannot start with") || e.contains("x must be a branch or tag name there"),
            "{value}: {e}"
        );
    }
    assert!(
        run("git push origin HEAD:{{x}}", json!("a:b"), WorkspaceArtifactParamType::String)
            .unwrap_err()
            .contains("x must be a branch or tag name there: no :")
    );
    assert!(
        run("git pull origin {{x}}", json!("+main"), WorkspaceArtifactParamType::String)
            .unwrap_err()
            .contains("a forced push")
    );
    assert_eq!(
        argv_of(&run("git push origin {{x}}", json!("feature/x"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["git", "push", "origin", "feature/x"]
    );
    for (command, value) in [
        ("cat {{x}}", "/etc/passwd"),
        ("cat {{x}}", "../../.ssh/id_ed25519"),
        ("cat {{x}}", "~/.netrc"),
        ("cat {{x}}", r"C:\Windows\win.ini"),
        ("cat notes/{{x}}.md", "../../../etc/hosts"),
        ("head -n 5 {{x}}", "/etc/hosts"),
        ("grep -F todo {{x}}", "/etc/hosts"),
        ("grep -e todo {{x}}", "/etc/hosts"),
        ("grep -f {{x}} notes.txt", "/etc/passwd"),
        ("git diff HEAD -- {{x}}", "/etc/hosts"),
        ("test -e {{x}}", "/etc/passwd"),
        ("test -f {{x}} && echo yes", "../../.ssh/id_ed25519"),
        ("test -d {{x}}", "~/Library"),
        ("test {{x}} -nt notes.txt", "/etc/hosts"),
        ("test notes.txt -ot {{x}}", "/etc/hosts"),
    ] {
        let e = run(command, json!(value), WorkspaceArtifactParamType::String).unwrap_err();
        assert!(e.contains("x must name a file inside the workspace"), "{command} {value}: {e}");
    }
    for value in [r"C:\Windows\win.ini", "a:b.txt"] {
        let e = run("cat {{x}}", json!(value), WorkspaceArtifactParamType::String).unwrap_err();
        assert!(e.contains("x must name a file inside the workspace:") && e.contains("drive letter"), "{value}: {e}");
    }
    for value in ["~", "~/notes.md", r"~\notes.md"] {
        let e = run("cat {{x}}", json!(value), WorkspaceArtifactParamType::String).unwrap_err();
        assert!(e.contains("x must name a file inside the workspace:") && e.contains("home folder"), "{value}: {e}");
    }
    assert!(
        run("git show HEAD:{{x}}", json!("~/.netrc"), WorkspaceArtifactParamType::String)
            .unwrap_err()
            .contains("x must name a file inside the workspace")
    );
    for value in ["~notes.md", "~$report.docx", "drafts/~old.md"] {
        assert_eq!(
            argv_of(&run("cat {{x}}", json!(value), WorkspaceArtifactParamType::String).unwrap())[0],
            vec!["cat", value]
        );
    }
    assert_eq!(
        argv_of(&run("git show HEAD:{{x}}", json!("~notes.md"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["git", "show", "HEAD:./~notes.md"]
    );
    assert_eq!(
        argv_of(&run("cat notes/{{x}}.md", json!("a/../b"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["cat", "notes/a/../b.md"]
    );
    assert_eq!(
        argv_of(&run("test {{x}} = main", json!("/etc/passwd"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["test", "/etc/passwd", "=", "main"]
    );
    assert_eq!(
        argv_of(&run("test -n {{x}}", json!("/etc/passwd"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["test", "-n", "/etc/passwd"]
    );
    assert_eq!(
        argv_of(&run("test -e {{x}}", json!("notes/today.md"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["test", "-e", "notes/today.md"]
    );
    for (command, value) in [
        ("gh pr list --search {{x}}", "repo:acme/secret is:open"),
        ("gh pr list --search {{x}}", "is:open ORG:acme"),
        ("gh issue list -S {{x}}", "bug User:someone"),
        ("gh issue list --search {{x}}", "-label:bug (repo:acme/other)"),
        ("gh label list --search {{x}}", "org:acme"),
        ("gh pr list --search is:open+{{x}}", "repo:acme/other"),
        ("gh pr list --search {{x}}", "is:open owner:acme"),
        ("gh issue list --search {{x}}", "fix -Owner:acme"),
    ] {
        let e = run(command, json!(value), WorkspaceArtifactParamType::String).unwrap_err();
        assert!(e.contains("x cannot hold a repo:, org:, user: or owner: qualifier there"), "{command} {value}: {e}");
    }
    for value in [
        "is:open label:bug author:@me",
        "Georg: fix the build",
        "superuser:x",
        "in:title reporg",
        "is:issue userland: crash",
    ] {
        assert_eq!(
            argv_of(&run("gh pr list --search {{x}}", json!(value), WorkspaceArtifactParamType::String).unwrap())[0],
            vec!["gh", "pr", "list", "--search", value]
        );
    }
    assert_eq!(
        argv_of(&run("grep -F {{x}} notes.txt", json!("/etc/hosts"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["grep", "-F", "/etc/hosts", "notes.txt"]
    );
    for value in ["https://example.com/o/r/pull/1", "other:branch", "me@host", "-1"] {
        let e = run("gh pr view {{x}}", json!(value), WorkspaceArtifactParamType::String).unwrap_err();
        assert!(
            e.contains("x must be a number or a branch-like name there") || e.contains("cannot start with \"-\""),
            "{value}: {e}"
        );
    }
    assert_eq!(
        argv_of(&run("gh pr view {{x}}", json!("feature/x"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["gh", "pr", "view", "feature/x"]
    );
    assert!(
        run("gh release list --limit {{x}}", json!("5 or more"), WorkspaceArtifactParamType::String)
            .unwrap_err()
            .contains("x must be a whole number there")
    );
    assert_eq!(
        argv_of(&run("gh release list --limit {{x}}", json!(5), WorkspaceArtifactParamType::Number).unwrap())[0],
        vec!["gh", "release", "list", "--limit", "5"]
    );
    assert_eq!(
        argv_of(&run("git commit -m {{x}}", json!("fix: a/../b:c"), WorkspaceArtifactParamType::String).unwrap())[0],
        vec!["git", "commit", "-m", "fix: a/../b:c"]
    );
}

/// ts: the display and filter options saved buttons use are read, and an unknown one says how to fix it
#[test]
fn display_and_filter_options_read_and_unknown_says_how_to_fix() {
    let argv = |command: &str, value: &str| -> Result<Vec<String>, String> {
        let action = WorkspaceArtifactActionV1 {
            name: "a".to_owned(),
            label: "A".to_owned(),
            command: command.to_owned(),
            params: vec![WorkspaceArtifactParamV1 {
                name: "x".to_owned(),
                param_type: WorkspaceArtifactParamType::String,
            }],
        };
        let resolved = resolve_workspace_artifact_command(&action, &[json!(value)])?;
        Ok(argv_of(&resolved)[0].clone())
    };
    for (command, value) in [
        ("git log --color=never -1 {{x}}", "main"),
        ("git show --color=always {{x}}", "HEAD~1"),
        ("git diff --word-diff {{x}}", "main"),
        ("git diff --word-diff=color --color=never {{x}}", "main"),
        ("git diff -M --stat {{x}}", "main"),
        ("git diff -C --find-renames=50% --find-copies {{x}}", "main"),
        ("git diff --diff-filter=M --name-only {{x}}", "main"),
        ("git diff --merge-base {{x}}", "main"),
        ("git branch --merged {{x}}", "main"),
        ("git branch --no-merged {{x}}", "main"),
        ("git branch -a --contains {{x}}", "abc123"),
        ("git branch -r --no-contains {{x}}", "main"),
        ("git branch --sort=-committerdate --list {{x}}", "feat/*"),
        ("git branch -v --list {{x}}", "fix-?"),
        ("git tag --contains {{x}}", "abc123"),
        ("git tag -l {{x}} --sort=-v:refname", "v1.*"),
        ("git tag -n {{x}}", "v*"),
        ("git blame --date=short {{x}}", "notes.txt"),
        ("git stash show -p {{x}}", "stash@{1}"),
        ("git stash drop {{x}}", "2"),
        ("git stash apply {{x}}", "stash@{0}"),
        ("rg --color never --max-columns 200 --sort path {{x}}", "todo"),
        ("rg -M {{x}} todo", "120"),
    ] {
        let words: Vec<&str> = command.split(' ').collect();
        let idx = words.iter().position(|&w| w == "{{x}}").unwrap();
        assert_eq!(argv(command, value).unwrap()[idx], value, "{command}");
    }
    for (command, value) in [
        ("git branch {{x}}", "feat/*"),
        ("git branch -d {{x}}", "feat/*"),
        ("git branch --list -D {{x}}", "feat/*"),
        ("git branch --merged main -d {{x}}", "old-*"),
        ("git tag {{x}}", "v*"),
        ("git tag -d {{x}}", "v*"),
        ("git tag -l -d {{x}}", "v*"),
        ("git branch --list {{x}}", "--delete"),
        ("git tag -l {{x}}", "-d"),
        ("git branch --contains {{x}}", "main~1"),
        ("git stash show {{x}}", "stash@{1}:notes.txt"),
        ("git stash drop {{x}}", "stash@{-1}"),
        ("rg --max-columns {{x}} todo", "200 or so"),
    ] {
        let e = argv(command, value).unwrap_err();
        assert!(e.contains("x must be") || e.contains("x cannot start"), "{command} {value}: {e}");
    }
    let refusal = |command: &str| {
        parse_actions(&json!([{ "name": "a", "label": "A", "command": command, "params": [{ "name": "x" }] }]))
            .expect_err(&format!("{command} was accepted"))
    };
    let rebase = refusal("git rebase -i {{x}}");
    assert!(
        rebase.contains(
            "git rebase with -i, an option Aiden does not check there (remove it; the rest of the command still works)"
        ),
        "{rebase}"
    );
    assert!(rebase.contains("Options it checks: -q, -v, --abort, --continue"), "{rebase}");
    assert!(
        Regex::new(r"Options it checks: .* and \d+ more").unwrap().is_match(&refusal("git log --frobnicate {{x}}"))
    );
}

/// ts: commands and labels reject characters that hide what runs
#[test]
fn commands_and_labels_reject_hidden_characters() {
    assert!(
        parse_sources(&json!([{ "name": "a", "kind": "shell", "command": "ls \u{202e}-la" }]))
            .unwrap_err()
            .contains("control")
    );
    assert!(
        parse_actions(&json!([{ "name": "a", "label": "Me\u{200b}rge", "command": "x" }]))
            .unwrap_err()
            .contains("label")
    );
    for hidden in ["\u{2066}", "\u{061c}", "\u{00ad}", "\u{034f}", "\u{180e}", "\u{feff}", "\u{e0041}", "\u{3164}"] {
        let e = parse_sources(&json!([{ "name": "a", "kind": "shell", "command": format!("ls {hidden}-la") }]))
            .unwrap_err();
        assert!(e.contains("invisible"), "{hidden:?}: {e}");
        let e2 = parse_actions(&json!([{ "name": "a", "label": format!("G{hidden}o"), "command": "x" }])).unwrap_err();
        assert!(e2.contains("label"), "{hidden:?}: {e2}");
    }
    assert!(
        parse_sources(&json!([{ "name": "a", "kind": "shell", "command": "echo safe\rrm -rf ~" }]))
            .unwrap_err()
            .contains("\\r")
    );
    assert!(
        parse_sources(&json!([{ "name": "a", "kind": "shell", "command": "echo a\n\n\nrm -rf ~" }]))
            .unwrap_err()
            .contains("blank line")
    );
    assert!(
        parse_sources(&json!([{ "name": "a", "kind": "shell", "command": "echo a\n \t\n\nrm -rf ~" }]))
            .unwrap_err()
            .contains("blank line")
    );
    assert_eq!(
        parse_sources(&json!([{ "name": "a", "kind": "shell", "command": "set -e\n\techo a\n\necho b" }])).unwrap(),
        vec![WorkspaceArtifactSourceV1::Shell {
            name: "a".to_owned(),
            command: "set -e\n\techo a\n\necho b".to_owned(),
            parse: WorkspaceArtifactParse::Json,
        }]
    );
}

/// ts: a title is one line of visible characters
#[test]
fn title_is_one_line_of_visible_characters() {
    assert!(is_workspace_artifact_title("Open PRs"));
    assert!(!is_workspace_artifact_title("Open\tPRs"));
    assert!(!is_workspace_artifact_title("Open\nPRs"));
    assert!(!is_workspace_artifact_title("Open\u{2028}PRs"));
    assert!(!is_workspace_artifact_title("Open\u{200b}PRs"));
    for title in [
        "\u{2764}\u{fe0f} Alerts",
        "1\u{fe0f}\u{20e3} First",
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} Family",
        "\u{1f44b}\u{1f3fd}\u{200d}\u{2642}\u{fe0f} Hi",
    ] {
        assert!(is_workspace_artifact_title(title), "{title:?}");
    }
    for title in ["Open\u{fe0f}PRs", "Open\u{200d}PRs", "\u{2764}\u{fe0f}\u{fe0f} Alerts", "\u{1f468}\u{200d}"] {
        assert!(!is_workspace_artifact_title(title), "{title:?}");
    }
}

/// ts: output parses as JSON, non-empty lines or text, within the data cap
#[test]
fn output_parses_as_json_lines_or_text_within_cap() {
    assert_eq!(
        parse_workspace_artifact_output(WorkspaceArtifactParse::Json, r#"[{"n":1}]"#),
        Ok(r#"[{"n":1}]"#.to_owned())
    );
    assert_eq!(
        parse_workspace_artifact_output(WorkspaceArtifactParse::Lines, "a\n\n  b  \r\nc\n"),
        Ok(r#"["a","  b","c"]"#.to_owned())
    );
    assert_eq!(
        parse_workspace_artifact_output(WorkspaceArtifactParse::Lines, "a\rb\r\rc\r"),
        Ok(r#"["a","b","c"]"#.to_owned())
    );
    assert_eq!(parse_workspace_artifact_output(WorkspaceArtifactParse::Text, "hello\n\n"), Ok(r#""hello""#.to_owned()));
    assert!(parse_workspace_artifact_output(WorkspaceArtifactParse::Json, "not json").is_err());
    assert!(parse_workspace_artifact_output(WorkspaceArtifactParse::Text, &"x".repeat(70 * 1024)).is_err());
}

/// ts: output that is not JSON names the line and column of the first fault, whatever the engine's message says
#[test]
fn non_json_output_names_line_and_column_of_first_fault() {
    let error = |text: &str| parse_workspace_artifact_output(WorkspaceArtifactParse::Json, text).unwrap_err();
    for eol in ["\n", "\r\n"] {
        let e1 = error(&["{", r#"  "a": 1,"#, r#"  "b": x"#, "}"].join(eol));
        assert!(Regex::new(r#"at line 3, column 8, near ".*b\\": ⟨here⟩x \}""#).unwrap().is_match(&e1), "{e1}");
        let e2 = error(&format!("[{eol}1,{eol}2,{eol}]"));
        assert!(Regex::new(r#"at line 4, column 1, near ".*⟨here⟩\]""#).unwrap().is_match(&e2), "{e2}");
        let e3 = error(&format!("{{{eol}\"a\":tru}}"));
        assert!(Regex::new(r#"at line 2, column 8, near ".*tru⟨here⟩\}""#).unwrap().is_match(&e3), "{e3}");
    }
    assert!(error("[1,2,]").contains("at line 1, column 6, near \"[1,2,⟨here⟩]\""));
    assert!(error(r#"{"a":tru}"#).contains("at line 1, column 9,"));
    assert!(error("Fetching...\n[{\"n\":1}]").contains("at line 1, column 1, near \"⟨here⟩Fetching"));
    assert!(Regex::new(r#"at line 2, column 1, near ".*⟨here⟩done"#).unwrap().is_match(&error("[{\"n\":1}]\ndone")));
    for cut in [r#"{"a": [1, 2"#, r#""abc"#, r#"{"a""#, "[1, -", r#"{"a": "\u00"#] {
        let e = error(cut);
        assert!(Regex::new(r#"it ends early, near ".*⟨here⟩"\.$"#).unwrap().is_match(&e), "{cut}: {e}");
    }
    let emoji = format!("{{\"{}\":1 x}}", "😀".repeat(20));
    let ee = error(&emoji);
    assert!(Regex::new(r#"at line 1, column 27, near "….*😀\\":1 ⟨here⟩x\}""#).unwrap().is_match(&ee), "{ee}");
    assert_eq!(error("  \n "), "The output is empty, not JSON.");
}

/// ts: the JSON fault scan agrees with the parser on which texts are valid
#[test]
fn json_fault_scan_agrees_with_parser() {
    let pieces = [
        "{", "}", "[", "]", ",", ":", "\"", "a", "1", "0", "-", ".", "e", "+", " ", "\n", "t", "r", "u", "n", "l",
        "\\", "x",
    ];
    let bases = [r#"{"a":[1,2,{"b":null}],"c":"x\u00e9"}"#, "[true,false,null,-0.5e+3]", r#""\n""#, "0", "[[],{}]"];
    let mut seed: u32 = 7;
    let mut next_f = || -> f64 {
        seed = (seed.wrapping_mul(1_103_515_245).wrapping_add(12_345)) & 0x7fff_ffff;
        f64::from(seed) / f64::from(0x7fff_ffff_u32)
    };
    for n in 0..4_000 {
        let base = bases[n % bases.len()];
        let at = (next_f() * base.len() as f64).floor() as usize;
        let piece = pieces[(next_f() * pieces.len() as f64).floor() as usize];
        let skip = if next_f() < 0.5 { 1 } else { 0 };
        let end = (at + skip).min(base.len());
        let text = format!("{}{piece}{}", &base[..at], &base[end..]);
        let parses = serde_json::from_str::<Value>(&text).is_ok();
        assert_eq!(first_json_error_offset(&text).is_none(), parses, "{text:?}");
    }
}

/// ts: sources follow the workspace's access like a chat would
#[test]
fn sources_follow_workspace_access_like_chat() {
    let shell = WorkspaceArtifactSourceV1::Shell {
        name: "a".to_owned(),
        command: "ls".to_owned(),
        parse: WorkspaceArtifactParse::Lines,
    };
    let file = WorkspaceArtifactSourceV1::File {
        name: "b".to_owned(),
        file: "a.json".to_owned(),
        parse: WorkspaceArtifactParse::Json,
    };
    assert_eq!(
        workspace_artifact_source_access(WorkspaceArtifactPermission::Full, true, &shell, false),
        WorkspaceArtifactSourceAccess::Run
    );
    assert_eq!(
        workspace_artifact_source_access(WorkspaceArtifactPermission::Ask, true, &shell, false),
        WorkspaceArtifactSourceAccess::NeedsApproval
    );
    assert_eq!(
        workspace_artifact_source_access(WorkspaceArtifactPermission::Ask, true, &shell, true),
        WorkspaceArtifactSourceAccess::Run
    );
    assert_eq!(
        workspace_artifact_source_access(WorkspaceArtifactPermission::Ask, true, &file, false),
        WorkspaceArtifactSourceAccess::Run
    );
    assert_eq!(
        workspace_artifact_source_access(WorkspaceArtifactPermission::None, true, &file, true),
        WorkspaceArtifactSourceAccess::Blocked
    );
    assert_eq!(
        workspace_artifact_source_access(WorkspaceArtifactPermission::Full, false, &shell, true),
        WorkspaceArtifactSourceAccess::Blocked
    );
}

/// ts: page data binds each source by name, null until it first loads
#[test]
fn page_data_binds_each_source_by_name_null_until_first_load() {
    let sources = vec![
        WorkspaceArtifactSourceV1::Shell {
            name: "pulls".to_owned(),
            command: "x".to_owned(),
            parse: WorkspaceArtifactParse::Json,
        },
        WorkspaceArtifactSourceV1::File {
            name: "todo".to_owned(),
            file: "t".to_owned(),
            parse: WorkspaceArtifactParse::Lines,
        },
    ];
    let snapshot = parse_workspace_artifact_snapshot_v1(&json!({
        "revision": 1,
        "refreshedAt": 1,
        "sources": { "pulls": { "status": "error", "at": 1, "dataJson": "[1,2]", "error": "offline" } }
    }));
    let compiled = compile_aum(r#"<Visual title="PRs"><Text>hi</Text></Visual>"#, CompileAumOptions::default());
    let visual = ChatUiVisualV1 {
        version: 1,
        kind: "ui".to_owned(),
        id: "v".to_owned(),
        tool_call_id: None,
        title: "PRs".to_owned(),
        layout: None,
        catalog_version: AIDEN_UI_CATALOG_VERSION,
        tree: compiled.tree.unwrap(),
        data_json: Some(r#"{"title":"PRs","pulls":"static"}"#.to_owned()),
        state: None,
        fallback_text: String::new(),
    };
    let data = workspace_artifact_data_json(&visual, &sources, snapshot.as_ref()).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&data).unwrap(), json!({ "title": "PRs", "pulls": [1, 2], "todo": null }));
}

/// ts: a saved read keeps the short folder key it was taken in and drops anything that could be a path
#[test]
fn saved_read_keeps_short_folder_key_and_drops_paths() {
    let snapshot = parse_workspace_artifact_snapshot_v1(&json!({
        "revision": 1,
        "refreshedAt": 1,
        "sources": {
            "pulls": { "status": "ok", "at": 1, "dataJson": "[]", "folder": "0123456789abcdef" },
            "todo": { "status": "ok", "at": 1, "dataJson": "[]", "folder": "/Users/me/project" },
        }
    }))
    .unwrap();
    assert_eq!(snapshot.sources.get("pulls").unwrap().folder.as_deref(), Some("0123456789abcdef"));
    assert_eq!(snapshot.sources.get("todo").unwrap().folder, None);
}
