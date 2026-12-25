//! port-of: main/services/devices/device-toolchain.test.ts

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_devices::device_toolchain::{
    AGENT_DEVICE, DEVICE_HUB, ExecutableResolutionDeps, NpmResult, ToolSpec, default_login_shell_lookup,
    device_node_environment, device_tool_paths, ensure_tool, installed_tool_versions, is_device_node_executable,
    is_tool_installed, resolve_device_node, resolve_npm, run_npm_process,
};
use tempfile::tempdir;

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn staging_dirs(base_dir: &Path, spec: ToolSpec) -> Vec<String> {
    let Ok(entries) = fs::read_dir(base_dir.join("tools").join(spec.name)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with(".staging-").then_some(name)
        })
        .collect()
}

fn make_fake_npm(
    spec: ToolSpec,
    write_entry: bool,
    code: i32,
) -> (Arc<Mutex<Vec<Vec<String>>>>, impl Fn(&[String], u64) -> Result<NpmResult, String> + Send + Sync) {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let runner = move |args: &[String], _timeout: u64| -> Result<NpmResult, String> {
        calls_ref.lock().unwrap().push(args.to_vec());
        let idx = args.iter().position(|a| a == "--prefix").unwrap();
        let prefix = PathBuf::from(&args[idx + 1]);
        if write_entry {
            let mut entry = prefix.join("node_modules").join(spec.name);
            for seg in spec.entry {
                entry.push(seg);
            }
            fs::create_dir_all(entry.parent().unwrap()).unwrap();
            fs::write(&entry, "export {};\n").unwrap();
        }
        Ok(NpmResult { code, stderr: if code != 0 { "npm ERR! 404".to_string() } else { String::new() } })
    };
    (calls, runner)
}

/// ts: installs pass exact pinned npm arguments and publish a sentinel
#[test]
fn installs_pass_pinned_args_and_publish_sentinel() {
    let dir = tempdir().unwrap();
    let (calls, npm) = make_fake_npm(DEVICE_HUB, true, 0);
    let entry_path = ensure_tool(dir.path(), DEVICE_HUB, &npm).unwrap();
    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    let args = &recorded[0];
    let staging = &args[2];
    assert_eq!(Path::new(staging).parent().unwrap(), dir.path().join("tools/expo-device-hub"));
    assert!(Path::new(staging).file_name().unwrap().to_str().unwrap().starts_with(".staging-"));
    assert_eq!(
        args,
        &vec![
            "install",
            "--prefix",
            staging.as_str(),
            "--no-fund",
            "--no-audit",
            "--ignore-scripts=false",
            "expo-device-hub@0.12.0",
        ]
    );
    assert!(!args.iter().any(|a| a.contains('^') || a.contains('~') || a.contains('*') || a.contains("latest")));
    let paths = device_tool_paths(dir.path(), DEVICE_HUB);
    assert_eq!(entry_path, paths.entry_path);
    assert_eq!(
        entry_path,
        dir.path().join("tools/expo-device-hub/0.12.0/node_modules/expo-device-hub/dist/server/cli.mjs")
    );
    assert_eq!(fs::read_to_string(&paths.sentinel).unwrap(), "0.12.0\n");
    assert!(is_tool_installed(dir.path(), DEVICE_HUB));
    assert!(staging_dirs(dir.path(), DEVICE_HUB).is_empty());
}

/// ts: a missing entry after npm exits 0 is refused and nothing is published
#[test]
fn missing_entry_after_npm_exits_0_is_refused() {
    let dir = tempdir().unwrap();
    let (_calls, npm) = make_fake_npm(AGENT_DEVICE, false, 0);
    let err = ensure_tool(dir.path(), AGENT_DEVICE, &npm).unwrap_err();
    assert_eq!(err.to_string(), "Installing agent-device failed while verifying the installed entry point.");
    assert!(!is_tool_installed(dir.path(), AGENT_DEVICE));
    assert!(staging_dirs(dir.path(), AGENT_DEVICE).is_empty());
}

/// ts: a failing npm exit reports its code and cleans the staging directory
#[test]
fn failing_npm_exit_reports_code_and_cleans_staging() {
    let dir = tempdir().unwrap();
    let (_calls, npm) = make_fake_npm(DEVICE_HUB, true, 1);
    let err = ensure_tool(dir.path(), DEVICE_HUB, &npm).unwrap_err();
    assert_eq!(err.to_string(), "Installing expo-device-hub failed while running npm install (exit code 1).");
    assert!(staging_dirs(dir.path(), DEVICE_HUB).is_empty());
}

/// ts: a spawn failure cleans the staging directory
#[test]
fn spawn_failure_cleans_staging() {
    let dir = tempdir().unwrap();
    let npm = |_args: &[String], _timeout: u64| -> Result<NpmResult, String> { Err("spawn npm ENOENT".to_string()) };
    let err = ensure_tool(dir.path(), DEVICE_HUB, &npm).unwrap_err();
    assert!(err.to_string().contains("running npm install."));
    assert!(staging_dirs(dir.path(), DEVICE_HUB).is_empty());
}

/// ts: a published sentinel short-circuits later installs
#[test]
fn published_sentinel_short_circuits_later_installs() {
    let dir = tempdir().unwrap();
    let (_c1, npm1) = make_fake_npm(DEVICE_HUB, true, 0);
    ensure_tool(dir.path(), DEVICE_HUB, &npm1).unwrap();
    let (c2, npm2) = make_fake_npm(DEVICE_HUB, true, 0);
    ensure_tool(dir.path(), DEVICE_HUB, &npm2).unwrap();
    assert_eq!(c2.lock().unwrap().len(), 0);
}

/// ts: a stale install without a matching sentinel is replaced
#[test]
fn stale_install_without_sentinel_is_replaced() {
    let dir = tempdir().unwrap();
    let paths = device_tool_paths(dir.path(), DEVICE_HUB);
    fs::create_dir_all(paths.entry_path.parent().unwrap()).unwrap();
    fs::write(&paths.entry_path, "partial").unwrap();
    let (calls, npm) = make_fake_npm(DEVICE_HUB, true, 0);
    ensure_tool(dir.path(), DEVICE_HUB, &npm).unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(fs::read_to_string(&paths.entry_path).unwrap(), "export {};\n");
}

/// ts: concurrent callers share one install
#[test]
fn concurrent_callers_share_one_install() {
    let dir = tempdir().unwrap();
    let calls = Arc::new(Mutex::new(0usize));
    let calls_ref = Arc::clone(&calls);
    let npm = Arc::new(move |args: &[String], _timeout: u64| -> Result<NpmResult, String> {
        *calls_ref.lock().unwrap() += 1;
        let (mu, cv) = (std::sync::Mutex::new(()), std::sync::Condvar::new());
        let _wait = cv.wait_timeout(mu.lock().unwrap(), std::time::Duration::from_millis(50));
        let idx = args.iter().position(|a| a == "--prefix").unwrap();
        let prefix = PathBuf::from(&args[idx + 1]);
        let mut entry = prefix.join("node_modules").join(DEVICE_HUB.name);
        for seg in DEVICE_HUB.entry {
            entry.push(seg);
        }
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "export {};\n").unwrap();
        Ok(NpmResult { code: 0, stderr: String::new() })
    });
    let handles: Vec<_> = (0..3)
        .map(|_| {
            let p = dir.path().to_path_buf();
            let r = Arc::clone(&npm);
            std::thread::spawn(move || ensure_tool(&p, DEVICE_HUB, r.as_ref()).unwrap())
        })
        .collect();
    let results: HashSet<PathBuf> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(*calls.lock().unwrap(), 1);
    assert_eq!(results.len(), 1);
}

/// ts: a rename race where another process already published counts as success
#[test]
fn rename_race_with_published_install_succeeds() {
    let dir = tempdir().unwrap();
    let paths = device_tool_paths(dir.path(), DEVICE_HUB);
    let paths_clone = paths.clone();
    let npm = move |args: &[String], _timeout: u64| -> Result<NpmResult, String> {
        let idx = args.iter().position(|a| a == "--prefix").unwrap();
        let prefix = PathBuf::from(&args[idx + 1]);
        let mut entry = prefix.join("node_modules").join(DEVICE_HUB.name);
        for seg in DEVICE_HUB.entry {
            entry.push(seg);
        }
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "export {};\n").unwrap();
        // Publish elsewhere concurrently
        fs::create_dir_all(paths_clone.entry_path.parent().unwrap()).unwrap();
        fs::write(&paths_clone.entry_path, "published elsewhere").unwrap();
        fs::write(&paths_clone.sentinel, "0.12.0\n").unwrap();
        Ok(NpmResult { code: 0, stderr: String::new() })
    };
    let entry_path = ensure_tool(dir.path(), DEVICE_HUB, &npm).unwrap();
    assert_eq!(entry_path, paths.entry_path);
    assert_eq!(fs::read_to_string(&paths.entry_path).unwrap(), "published elsewhere");
    assert!(staging_dirs(dir.path(), DEVICE_HUB).is_empty());
}

/// ts: a rename failure without a published install is an error
#[test]
fn rename_failure_without_published_install_is_error() {
    let dir = tempdir().unwrap();
    let paths = device_tool_paths(dir.path(), DEVICE_HUB);
    let paths_clone = paths.clone();
    let npm = move |args: &[String], _timeout: u64| -> Result<NpmResult, String> {
        let idx = args.iter().position(|a| a == "--prefix").unwrap();
        let prefix = PathBuf::from(&args[idx + 1]);
        let mut entry = prefix.join("node_modules").join(DEVICE_HUB.name);
        for seg in DEVICE_HUB.entry {
            entry.push(seg);
        }
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "export {};\n").unwrap();
        fs::create_dir_all(paths_clone.install_dir.join("occupied")).unwrap();
        Ok(NpmResult { code: 0, stderr: String::new() })
    };
    let err = ensure_tool(dir.path(), DEVICE_HUB, &npm).unwrap_err();
    assert!(err.to_string().contains("publishing the install."));
    assert!(staging_dirs(dir.path(), DEVICE_HUB).is_empty());
}

/// ts: installed versions list only completed installs
#[test]
fn installed_versions_list_only_completed() {
    let dir = tempdir().unwrap();
    assert!(installed_tool_versions(dir.path(), DEVICE_HUB).is_empty());
    let (_c, npm) = make_fake_npm(DEVICE_HUB, true, 0);
    ensure_tool(dir.path(), DEVICE_HUB, &npm).unwrap();
    fs::create_dir_all(dir.path().join("tools").join(DEVICE_HUB.name).join("0.11.0")).unwrap();
    assert_eq!(installed_tool_versions(dir.path(), DEVICE_HUB), vec!["0.12.0"]);
}

struct FakeResolutionDeps {
    env: HashMap<String, String>,
    executables: HashSet<String>,
    shell_output: Result<Option<String>, String>,
    shell_calls: usize,
}

impl ExecutableResolutionDeps for FakeResolutionDeps {
    fn env(&self) -> &HashMap<String, String> {
        &self.env
    }
    fn is_executable(&mut self, path: &str) -> bool {
        self.executables.contains(path)
    }
    fn login_shell_lookup(&mut self, _shell: &str, _name: &str) -> Result<Option<String>, String> {
        self.shell_calls += 1;
        self.shell_output.clone()
    }
}

/// ts: npm resolves from PATH, then the login shell, then Homebrew locations
#[test]
fn npm_resolves_path_shell_then_homebrew() {
    let mut deps = FakeResolutionDeps {
        env: HashMap::from([
            ("PATH".to_string(), "relative:/usr/bin:/opt/node/bin".to_string()),
            ("SHELL".to_string(), "/bin/zsh".to_string()),
        ]),
        executables: HashSet::from(["/opt/node/bin/npm".to_string(), "/opt/homebrew/bin/npm".to_string()]),
        shell_output: Ok(Some("Welcome!\n/Users/me/.nvm/versions/node/v22.22.3/bin/npm\n".to_string())),
        shell_calls: 0,
    };
    assert_eq!(resolve_npm(&mut deps).as_deref(), Some("/opt/node/bin/npm"));
    assert_eq!(deps.shell_calls, 0);

    let mut deps2 = FakeResolutionDeps {
        env: HashMap::from([
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("SHELL".to_string(), "/bin/zsh".to_string()),
        ]),
        executables: HashSet::from([
            "/Users/me/.nvm/versions/node/v22.22.3/bin/npm".to_string(),
            "/opt/homebrew/bin/npm".to_string(),
        ]),
        shell_output: Ok(Some("Welcome!\n/Users/me/.nvm/versions/node/v22.22.3/bin/npm\n".to_string())),
        shell_calls: 0,
    };
    assert_eq!(resolve_npm(&mut deps2).as_deref(), Some("/Users/me/.nvm/versions/node/v22.22.3/bin/npm"));

    let mut deps3 = FakeResolutionDeps {
        env: HashMap::from([
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("SHELL".to_string(), "/bin/zsh".to_string()),
        ]),
        executables: HashSet::from(["/usr/local/bin/npm".to_string()]),
        shell_output: Err("shell timed out".to_string()),
        shell_calls: 0,
    };
    assert_eq!(resolve_npm(&mut deps3).as_deref(), Some("/usr/local/bin/npm"));

    let mut deps4 =
        FakeResolutionDeps { env: HashMap::new(), executables: HashSet::new(), shell_output: Ok(None), shell_calls: 0 };
    assert_eq!(resolve_npm(&mut deps4), None);
}

/// ts: Node discovery handles Finder PATH, version managers, fallback, and a missing runtime
#[test]
fn node_discovery_handles_finder_path_and_fallback() {
    let env = HashMap::from([
        ("PATH".to_string(), "relative:/usr/bin".to_string()),
        ("SHELL".to_string(), "/bin/zsh".to_string()),
    ]);
    let mut deps1 = FakeResolutionDeps {
        env: env.clone(),
        executables: HashSet::from(["/Users/me/.nvm/versions/node/v22/bin/node".to_string()]),
        shell_output: Ok(Some("Welcome\n/Users/me/.nvm/versions/node/v22/bin/node\n".to_string())),
        shell_calls: 0,
    };
    assert_eq!(resolve_device_node(&mut deps1).as_deref(), Some("/Users/me/.nvm/versions/node/v22/bin/node"));

    let mut deps2 = FakeResolutionDeps {
        env: env.clone(),
        executables: HashSet::from(["/opt/homebrew/bin/node".to_string()]),
        shell_output: Err("unavailable shell".to_string()),
        shell_calls: 0,
    };
    assert_eq!(resolve_device_node(&mut deps2).as_deref(), Some("/opt/homebrew/bin/node"));

    let mut deps3 = FakeResolutionDeps {
        env,
        executables: HashSet::new(),
        shell_output: Ok(Some("node is a shell function".to_string())),
        shell_calls: 0,
    };
    assert_eq!(resolve_device_node(&mut deps3), None);
}

/// ts: Node validation rejects the application and its aliases without launching it
#[test]
fn node_validation_rejects_app_and_aliases() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("Aiden Agent");
    let marker = dir.path().join("launched");
    write_executable(&app, &format!("#!/bin/sh\ntouch '{}'\n", marker.display()));
    let symbolic = dir.path().join("node");
    let hard = dir.path().join("hard-node");
    symlink(&app, &symbolic).unwrap();
    fs::hard_link(&app, &hard).unwrap();
    let env: HashMap<String, String> = HashMap::new();
    for cand in [&app, &symbolic, &hard] {
        assert!(!is_device_node_executable(cand, &env, Some(&app), true));
    }
    assert!(!marker.exists());

    // A valid standalone node >= 22 stub passes
    let good_node = dir.path().join("good-node");
    write_executable(&good_node, "#!/bin/sh\nprintf '%s\\n' '{\"node\":\"22.14.0\",\"electron\":false}'\n");
    assert!(is_device_node_executable(&good_node, &env, Some(&app), true));
}

/// ts: Node validation rejects old runtimes, Electron, malformed output, and failed probes
#[test]
fn node_validation_rejects_old_electron_malformed_and_failed() {
    let dir = tempdir().unwrap();
    let candidate = dir.path().join("node");
    let env: HashMap<String, String> = HashMap::new();
    for output in [
        r#"{"node":"20.19.0","electron":false}"#,
        r#"{"node":"24.18.0","electron":true}"#,
        r#"{"node":"not-a-version","electron":false}"#,
        "not json",
    ] {
        write_executable(&candidate, &format!("#!/bin/sh\nprintf '%s\\n' '{output}'\n"));
        assert!(!is_device_node_executable(&candidate, &env, None, false));
    }
    write_executable(&candidate, "#!/bin/sh\nexit 1\n");
    assert!(!is_device_node_executable(&candidate, &env, None, false));
    assert!(!is_device_node_executable(&dir.path().join("missing"), &env, None, false));
}

/// ts: the device environment selects the resolved Node for nested helpers and clears Electron mode
#[test]
fn device_environment_selects_node_and_clears_electron() {
    let source = HashMap::from([
        ("PATH".to_string(), "/usr/bin".to_string()),
        ("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string()),
        ("HOME".to_string(), "/Users/me".to_string()),
    ]);
    let env = device_node_environment(&source, Path::new("/opt/node/bin/node"));
    assert_eq!(env.get("PATH").map(String::as_str), Some("/opt/node/bin:/usr/bin"));
    assert!(!env.contains_key("ELECTRON_RUN_AS_NODE"));
    assert_eq!(env.get("HOME"), source.get("HOME"));
    assert_eq!(source.get("ELECTRON_RUN_AS_NODE").map(String::as_str), Some("1"));
}

/// ts: the device environment never puts an empty entry on PATH
#[test]
fn device_environment_never_adds_empty_path_entry() {
    assert_eq!(
        device_node_environment(&HashMap::new(), Path::new("/opt/node/bin/node")).get("PATH").map(String::as_str),
        Some("/opt/node/bin")
    );
    assert_eq!(
        device_node_environment(&HashMap::from([("PATH".to_string(), String::new())]), Path::new("/opt/node/bin/node"))
            .get("PATH")
            .map(String::as_str),
        Some("/opt/node/bin")
    );
    assert_eq!(
        device_node_environment(
            &HashMap::from([("PATH".to_string(), "/usr/bin::/bin".to_string())]),
            Path::new("/opt/node/bin/node")
        )
        .get("PATH")
        .map(String::as_str),
        Some("/opt/node/bin:/usr/bin:/bin")
    );
}

/// ts: the npm runner's PATH has no empty entry
#[test]
fn npm_runner_path_has_no_empty_entry() {
    let dir = tempdir().unwrap();
    let npm = dir.path().join("npm");
    let out = dir.path().join("path.txt");
    write_executable(&npm, &format!("#!/bin/sh\nprintf '%s' \"$PATH\" > '{}'\n", out.display()));
    let env = HashMap::from([("PATH".to_string(), "/usr/bin::/bin".to_string())]);
    let res = run_npm_process(&npm, &["--version".to_string()], &env, 5_000).unwrap();
    assert_eq!(res.code, 0);
    assert_eq!(fs::read_to_string(&out).unwrap(), format!("{}:/usr/bin:/bin", dir.path().display()));
}

fn recording_shell(root: &Path, body: &str) -> (PathBuf, PathBuf) {
    let shell = root.join("shell");
    let out = root.join("argv.txt");
    write_executable(&shell, &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n{body}\n", out.display()));
    (shell, out)
}

/// ts: the npm login-shell lookup runs the shell with -ilc and command -v npm
#[test]
fn npm_login_shell_lookup_uses_ilc_command_v() {
    let dir = tempdir().unwrap();
    let (shell, argv_file) = recording_shell(dir.path(), "printf '/x/npm\\n'");
    let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    assert_eq!(default_login_shell_lookup(shell.to_str().unwrap(), "npm", &env).as_deref(), Some("/x/npm\n"));
    let argv: Vec<String> =
        fs::read_to_string(&argv_file).unwrap().lines().filter(|l| !l.is_empty()).map(String::from).collect();
    assert_eq!(argv, vec!["-ilc", "command -v npm"]);
}

/// ts: the Node login-shell lookup runs command -v node and gives up on more than 16 KiB of output
#[test]
fn node_login_shell_lookup_caps_output_at_16kib() {
    let dir = tempdir().unwrap();
    let (shell, argv_file) = recording_shell(dir.path(), "printf '/x/node\\n'");
    let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    assert_eq!(default_login_shell_lookup(shell.to_str().unwrap(), "node", &env).as_deref(), Some("/x/node\n"));
    let argv: Vec<String> =
        fs::read_to_string(&argv_file).unwrap().lines().filter(|l| !l.is_empty()).map(String::from).collect();
    assert_eq!(argv, vec!["-ilc", "command -v node"]);

    let loud_dir = tempdir().unwrap();
    let (loud_shell, _) = recording_shell(loud_dir.path(), &format!("head -c {} /dev/zero | tr '\\0' 'a'", 20 * 1024));
    assert_eq!(default_login_shell_lookup(loud_shell.to_str().unwrap(), "node", &env), None);
}

/// rust-only: TS stops npm at `timeoutMs` and reports 124 for a run that a signal ended.
#[test]
fn an_npm_run_that_does_not_end_is_stopped_at_its_time_limit() {
    let dir = tempdir().unwrap();
    let npm = dir.path().join("npm");
    write_executable(&npm, "#!/bin/sh\necho 'npm warn slow registry' >&2\nexec sleep 60\n");
    let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(run_npm_process(&npm, &["install".to_string()], &env, 500)).ok());
    let res = answer.recv_timeout(std::time::Duration::from_secs(20)).expect("npm keeps running").unwrap();
    assert_eq!((res.code, res.stderr.trim()), (124, "npm warn slow registry"));
}

/// rust-only: device-toolchain.ts keeps the end of stderr in UTF-16 units, so no cut lands inside a character.
#[test]
fn a_long_npm_error_in_any_script_is_cut_between_characters() {
    let dir = tempdir().unwrap();
    let npm = dir.path().join("npm");
    let line = "\u{e9}\u{4e16}\u{1f600}".repeat(4_000);
    let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    // Each start of the kept part moves with the last bytes, so one of them falls inside a character.
    for last in ["", "x", "xx", "xxx"] {
        let script = format!("#!/bin/sh\ncat >&2 <<'EOF'\n{line}{last}\nEOF\nexit 1\n");
        write_executable(&npm, &script);
        let res = run_npm_process(&npm, &["install".to_string()], &env, 20_000).unwrap();
        assert_eq!(res.code, 1);
        assert!(res.stderr.len() > 8_000 && line.ends_with(res.stderr.trim_end().trim_end_matches('x')), "{last}");
    }
}
