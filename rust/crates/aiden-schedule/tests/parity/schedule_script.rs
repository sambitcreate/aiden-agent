//! port-of: main/services/schedule-script.test.ts
//!
//! Covers all 14 test cases of `main/services/schedule-script.test.ts`.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use aiden_schedule::script::{
    BoundScriptRunOptions, ProcessGroupProbe, ScriptLookupInput, assert_scheduled_script_binding,
    bind_scheduled_script, list_scheduled_scripts, resolve_scheduled_script, run_bound_scheduled_script,
    run_scheduled_script, script_environment,
};
use tempfile::TempDir;
use tokio::sync::watch;

struct Fixture {
    root: TempDir,
    workspace: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let workspace = root.path().join("workspace");
        let home = root.path().join("home");
        std::fs::create_dir_all(workspace.join(".aiden").join("scripts")).unwrap();
        std::fs::create_dir_all(home.join(".aiden").join("scripts")).unwrap();
        Self { root, workspace, home }
    }
}

/// ts: approved global selection survives a later workspace basename shadow
#[tokio::test]
async fn approved_global_selection_survives_a_later_workspace_basename_shadow() {
    let files = Fixture::new();
    let selected = files.home.join(".aiden/scripts/report.sh");
    std::fs::write(&selected, "printf global").unwrap();
    let binding = bind_scheduled_script(&ScriptLookupInput {
        script: "report.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap();
    assert_eq!(binding.location, "global");
    std::fs::write(files.workspace.join(".aiden/scripts/report.sh"), "printf shadow").unwrap();
    let result = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap();
    assert_eq!(result.stdout, "global");
    assert_eq!(result.exit_code, Some(0));
}

/// ts: same-file edits take effect but atomic replacement and retargeted symlinks require review
#[tokio::test]
async fn same_file_edits_take_effect_but_atomic_replacement_and_retargeted_symlinks_require_review() {
    let files = Fixture::new();
    let selected = files.workspace.join(".aiden/scripts/report.sh");
    std::fs::write(&selected, "printf original").unwrap();
    let binding = bind_scheduled_script(&ScriptLookupInput {
        script: "report.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap();

    std::fs::write(&selected, "printf edited").unwrap();
    let res = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap();
    assert_eq!(res.stdout, "edited");

    let old = files.workspace.join(".aiden/scripts/report.sh.old");
    std::fs::rename(&selected, &old).unwrap();
    std::fs::write(&selected, "printf replaced").unwrap();
    let err = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("review"), "{err}");

    std::fs::remove_file(&selected).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&old, &selected).unwrap();
    let err = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("review"), "{err}");
}

/// ts: the opened entry snapshot closes the validation-to-interpreter reopen race
#[tokio::test]
async fn opened_entry_snapshot_closes_validation_to_interpreter_reopen_race() {
    let files = Fixture::new();
    let selected = files.workspace.join(".aiden/scripts/report.sh");
    let outside = files.root.path().join("outside.sh");
    let marker = files.root.path().join("unapproved-effect");
    std::fs::write(&selected, "printf approved").unwrap();
    std::fs::write(&outside, format!("touch '{}'; printf unapproved", marker.display())).unwrap();
    let binding = bind_scheduled_script(&ScriptLookupInput {
        script: "report.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap();

    let sel_clone = selected.clone();
    let out_clone = outside.clone();
    let result = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        Some(move || async move {
            let old = sel_clone.with_extension("sh.old");
            std::fs::rename(&sel_clone, &old).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&out_clone, &sel_clone).unwrap();
        }),
    )
    .await
    .unwrap();
    assert_eq!(result.stdout, "approved");
    assert_eq!(result.exit_code, Some(0));
    assert!(!marker.exists());
}

/// ts: script root, workspace reincarnation, and script/workspace mismatches fail closed
#[tokio::test]
async fn script_root_workspace_reincarnation_and_mismatches_fail_closed() {
    let files = Fixture::new();
    let root = files.workspace.join(".aiden/scripts");
    let selected = root.join("report.sh");
    std::fs::write(&selected, "printf original").unwrap();
    let binding = bind_scheduled_script(&ScriptLookupInput {
        script: "report.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap();

    let err = assert_scheduled_script_binding(Some(&binding), Some(None), Some("report.sh")).unwrap_err();
    assert!(err.to_ascii_lowercase().contains("review"));
    let err =
        assert_scheduled_script_binding(Some(&binding), Some(Some(&files.workspace)), Some("other.sh")).unwrap_err();
    assert!(err.to_ascii_lowercase().contains("review"));

    let old_root = files.workspace.join(".aiden/scripts.old");
    std::fs::rename(&root, &old_root).unwrap();
    std::fs::create_dir(&root).unwrap();
    std::fs::hard_link(old_root.join("report.sh"), &selected).unwrap();
    let err = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("review"));

    let err = run_bound_scheduled_script(
        None,
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("review"));
}

/// ts: private entry handoff preserves ordinary ${extension} relative imports
#[tokio::test]
async fn private_entry_handoff_preserves_ordinary_relative_imports() {
    let cases = [
        (
            "sh",
            "source \"$(dirname \"$0\")/helper.sh\"; printf \"$value\"",
            "helper.sh",
            "value=relative-bash",
            "relative-bash",
        ),
        (
            "py",
            "import helper\nprint(helper.value, end=\"\")",
            "helper.py",
            "value=\"relative-python\"",
            "relative-python",
        ),
        (
            "cjs",
            "process.stdout.write(require(\"./helper.cjs\"))",
            "helper.cjs",
            "module.exports=\"relative-cjs\"",
            "relative-cjs",
        ),
        (
            "mjs",
            "import value from \"../helper.mjs\"; process.stdout.write(value)",
            "../helper.mjs",
            "export default \"relative-esm\"",
            "relative-esm",
        ),
    ];

    for (ext, source, dep_name, dep_body, expected) in cases {
        let files = Fixture::new();
        let root = files.workspace.join(".aiden/scripts");
        std::fs::write(root.join(format!("report.{ext}")), source).unwrap();
        std::fs::write(root.join(dep_name), dep_body).unwrap();
        let binding = bind_scheduled_script(&ScriptLookupInput {
            script: format!("report.{ext}"),
            workspace_root: Some(files.workspace.clone()),
            home_directory: Some(files.home.clone()),
        })
        .unwrap();
        let result = run_bound_scheduled_script(
            Some(&binding),
            BoundScriptRunOptions::new(&files.workspace),
            None::<fn() -> std::future::Ready<()>>,
        )
        .await
        .unwrap();
        assert_eq!(result.exit_code, Some(0), "ext={ext} stderr={}", result.stderr);
        assert_eq!(result.stdout, expected);
    }
}

/// ts: private entry copies are removed after success and rejected interpreter execution
#[tokio::test]
async fn private_entry_copies_are_removed_after_success_and_nonzero_exit() {
    let files = Fixture::new();
    let selected = files.workspace.join(".aiden/scripts/name.cjs");
    std::fs::write(&selected, "process.stdout.write(__filename)").unwrap();
    let binding = bind_scheduled_script(&ScriptLookupInput {
        script: "name.cjs".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap();
    let result = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap();
    assert_eq!(result.exit_code, Some(0), "{}", result.stderr);
    assert_ne!(result.stdout, binding.file.path);
    assert!(!PathBuf::from(&result.stdout).exists());

    std::fs::write(&selected, "process.exit(7)").unwrap();
    let second = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap();
    assert_eq!(second.exit_code, Some(7));
}

/// ts: entry size limits fail before starting a child and listing filters invalid names
#[tokio::test]
async fn entry_size_limits_fail_before_starting_child_and_listing_filters_invalid_names() {
    let files = Fixture::new();
    let root = files.workspace.join(".aiden/scripts");
    std::fs::write(root.join("large.sh"), "#".repeat(2 * 1024 * 1024 + 1)).unwrap();
    std::fs::write(root.join(".hidden.sh"), "printf hidden").unwrap();
    std::fs::write(root.join("secret.pem"), "pem").unwrap();
    std::fs::write(root.join(" padded.sh"), "printf padded").unwrap();
    let listed = list_scheduled_scripts(Some(&files.workspace), Some(&files.home)).unwrap();
    assert_eq!(listed, vec!["large.sh".to_string()]);
    let binding = bind_scheduled_script(&ScriptLookupInput {
        script: "large.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap();
    let err = run_bound_scheduled_script(
        Some(&binding),
        BoundScriptRunOptions::new(&files.workspace),
        None::<fn() -> std::future::Ready<()>>,
    )
    .await
    .unwrap_err();
    assert!(err.contains("at most 2 MB"), "{err}");
}

/// ts: workspace scripts win over global scripts and traversal is rejected
#[test]
fn workspace_scripts_win_over_global_scripts_and_traversal_is_rejected() {
    let files = Fixture::new();
    let ws_script = files.workspace.join(".aiden/scripts/report.sh");
    let gl_script = files.home.join(".aiden/scripts/report.sh");
    std::fs::write(&ws_script, "#!/bin/bash\nprintf workspace").unwrap();
    std::fs::write(&gl_script, "#!/bin/bash\nprintf global").unwrap();
    let resolved = resolve_scheduled_script(&ScriptLookupInput {
        script: "report.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&ws_script).unwrap());

    let err = resolve_scheduled_script(&ScriptLookupInput {
        script: "../report.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("single file name"), "{err}");
}

/// ts: script resolution rejects a symlink that escapes an allowed root
#[test]
fn script_resolution_rejects_symlink_that_escapes_allowed_root() {
    let files = Fixture::new();
    let outside = files.root.path().join("outside.sh");
    let link = files.workspace.join(".aiden/scripts/linked.sh");
    std::fs::write(&outside, "#!/bin/bash\nprintf outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let err = resolve_scheduled_script(&ScriptLookupInput {
        script: "linked.sh".into(),
        workspace_root: Some(files.workspace.clone()),
        home_directory: Some(files.home.clone()),
    })
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("resolves outside"), "{err}");
}

/// ts: script runner maps stdout, nonzero exit, timeout, output bounds, and cancellation
#[tokio::test]
async fn script_runner_maps_stdout_nonzero_exit_timeout_output_bounds_and_cancellation() {
    let files = Fixture::new();
    let ok = files.root.path().join("ok.sh");
    let fail = files.root.path().join("fail.sh");
    let slow = files.root.path().join("slow.sh");
    let noisy = files.root.path().join("noisy.sh");
    std::fs::write(&ok, "#!/bin/bash\nprintf 'hello'").unwrap();
    std::fs::write(&fail, "#!/bin/bash\nprintf 'bad' >&2\nexit 7").unwrap();
    std::fs::write(&slow, "#!/bin/bash\nsleep 2").unwrap();
    std::fs::write(&noisy, "#!/bin/bash\nprintf '1234567890'").unwrap();

    let success = run_scheduled_script(&ok, BoundScriptRunOptions::new(files.root.path())).await.unwrap();
    assert_eq!(success.stdout, "hello");
    assert_eq!(success.exit_code, Some(0));
    assert!(!success.background_stopped);

    let failure = run_scheduled_script(&fail, BoundScriptRunOptions::new(files.root.path())).await.unwrap();
    assert_eq!(failure.exit_code, Some(7));
    assert_eq!(failure.stderr, "bad");

    let mut timeout_opts = BoundScriptRunOptions::new(files.root.path());
    timeout_opts.timeout_ms = Some(25);
    let timeout = run_scheduled_script(&slow, timeout_opts).await.unwrap();
    assert!(timeout.timed_out);

    let mut bounded_opts = BoundScriptRunOptions::new(files.root.path());
    bounded_opts.output_limit = Some(5);
    let bounded = run_scheduled_script(&noisy, bounded_opts).await.unwrap();
    assert!(bounded.output_limit_exceeded);
    assert_eq!(bounded.stdout, "12345");

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let mut cancel_opts = BoundScriptRunOptions::new(files.root.path());
    cancel_opts.timeout_ms = Some(5_000);
    cancel_opts.cancel = Some(cancel_rx);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        cancel_tx.send_replace(true);
    });
    let cancelled = run_scheduled_script(&slow, cancel_opts).await.unwrap();
    assert!(cancelled.aborted);
}

/// ts: cancellation kills descendants even after the script leader exits
#[tokio::test]
async fn cancellation_kills_descendants_even_after_leader_exits() {
    let files = Fixture::new();
    let detached = files.root.path().join("detached.sh");
    std::fs::write(&detached, "#!/bin/bash\nsleep 30 &\nexit 0").unwrap();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let mut opts = BoundScriptRunOptions::new(files.root.path());
    opts.timeout_ms = Some(35_000);
    opts.cancel = Some(cancel_rx);
    let started = tokio::time::Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel_tx.send_replace(true);
    });
    let res = run_scheduled_script(&detached, opts).await.unwrap();
    assert!(res.aborted);
    assert!(started.elapsed() < Duration::from_secs(3));
}

struct StuckProbe;
impl ProcessGroupProbe for StuckProbe {
    fn exists(&self, _pgid: u32) -> bool {
        true
    }
    fn still_runs(&self, _pgid: u32) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async { true })
    }
}

/// ts: a background job that cannot be confirmed gone is not reported stopped
#[tokio::test]
async fn background_job_that_cannot_be_confirmed_gone_is_not_reported_stopped() {
    let files = Fixture::new();
    let script = files.root.path().join("stuck.sh");
    std::fs::write(&script, "#!/bin/bash\nsleep 30 &\necho started").unwrap();
    let mut opts = BoundScriptRunOptions::new(files.root.path());
    opts.timeout_ms = Some(1_500);
    opts.group_probe = Some(Arc::new(StuckProbe));
    let res = run_scheduled_script(&script, opts).await.unwrap();
    assert_eq!(res.exit_code, Some(0));
    assert!(!res.timed_out);
    assert!(!res.background_stopped);
}

/// ts: a script that leaves a background job on its output still finishes
#[tokio::test]
async fn script_that_leaves_background_job_on_output_still_finishes() {
    let files = Fixture::new();
    let script = files.root.path().join("daemon.sh");
    std::fs::write(&script, "#!/bin/bash\nsleep 30 &\necho started").unwrap();
    let mut opts = BoundScriptRunOptions::new(files.root.path());
    opts.timeout_ms = Some(35_000);
    let started = tokio::time::Instant::now();
    let res = run_scheduled_script(&script, opts).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(res.exit_code, Some(0));
    assert!(!res.timed_out);
    assert_eq!(res.stdout.trim(), "started");
    assert!(res.background_stopped);
}

/// ts: scripts run without Aiden's own credentials and with the agent PATH
#[tokio::test]
async fn scripts_run_without_aidens_own_credentials_and_with_agent_path() {
    let files = Fixture::new();
    let script = files.root.path().join("env.sh");
    std::fs::write(
        &script,
        "#!/bin/bash\nprintf \"%s|%s|%s|%s\" \"${AIDEN_TELEGRAM_BOT_TOKEN-unset}\" \"${NPM_TOKEN-unset}\" \"$PATH\" \"$TERM $PAGER\"",
    )
    .unwrap();
    let mut opts = BoundScriptRunOptions::new(files.root.path());
    opts.env = BTreeMap::from([("NPM_TOKEN".to_string(), "tooling-token".to_string())]);
    let res = run_scheduled_script(&script, opts).await.unwrap();
    let parts: Vec<&str> = res.stdout.split('|').collect();
    assert_eq!(parts[0], "unset");
    assert_eq!(parts[1], "tooling-token");
    assert_eq!(parts[3], "dumb cat");
    #[cfg(target_os = "macos")]
    {
        assert!(parts[2].split(':').any(|p| p == "/opt/homebrew/bin"));
    }
}

/// rust: a script starts without a terminal's settings and Aiden's credentials in any spelling, and
/// what the schedule sets for it wins (`{ ...agentShellCommandEnvironment(), ...options.env }`).
#[test]
fn a_script_gets_the_non_interactive_defaults_under_what_the_schedule_sets() {
    let of = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
    };
    let process = of(&[
        ("TERM", "xterm-256color"),
        ("PAGER", "less"),
        ("aiden_custom_token", "secret"),
        ("AIDEN_CONFIG_DIR", "/tmp/aiden"),
        ("GH_TOKEN", "theirs"),
    ]);
    let env = script_environment(process, &of(&[("PAGER", "more"), ("AIDEN_CHECK_RUNS", "2")]));
    let value = |name: &str| env.get(name).map(String::as_str);
    assert_eq!([value("TERM"), value("PAGER"), value("GIT_TERMINAL_PROMPT")], [Some("dumb"), Some("more"), Some("0")]);
    assert_eq!([value("aiden_custom_token"), value("GH_TOKEN")], [None, Some("theirs")]);
    assert_eq!([value("AIDEN_CONFIG_DIR"), value("AIDEN_CHECK_RUNS")], [Some("/tmp/aiden"), Some("2")]);
}
