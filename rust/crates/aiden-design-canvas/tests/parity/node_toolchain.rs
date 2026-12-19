//! port-of: main/services/node-toolchain.test.ts
//!
//! The app-binary rejection case lives with its production caller, `aiden-devices`
//! (`tests/parity/node_toolchain.rs`).

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_design_canvas::app_server_a::server_core::node_command_environment;
use aiden_design_canvas::app_server_b::toolchain::{
    ExecutableCache, ExecutableResolutionDeps, is_standalone_node_executable, login_shell_command_lookup,
    login_shell_command_lookup_within, resolve_executable,
};
use tempfile::TempDir;

const MIB: usize = 1024 * 1024;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A shell script that records its argv, one argument per line, then runs `body`.
fn recording_shell(dir: &Path, name: &str, body: &str) -> (PathBuf, PathBuf) {
    let shell = dir.join(name);
    let out = dir.join(format!("{name}.argv"));
    script(&shell, &format!("printf '%s\\n' \"$@\" > '{}'\n{body}", out.display()));
    (shell, out)
}

fn env_for(shell: &Path) -> HashMap<String, String> {
    HashMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("SHELL".to_owned(), shell.to_string_lossy().into_owned()),
    ])
}

type Valid = Arc<Mutex<Vec<String>>>;
type Answer = Arc<Mutex<String>>;

/// Resolution deps that record every command the login shell is asked for.
fn counting(path: &str, answer: &str, valid: &[&str]) -> (ExecutableResolutionDeps, Answer, Valid, Valid) {
    let calls = Valid::default();
    let answer = Arc::new(Mutex::new(answer.to_owned()));
    let valid: Valid = Arc::new(Mutex::new(valid.iter().map(|p| (*p).to_owned()).collect()));
    let (seen, said, accepted) = (Arc::clone(&calls), Arc::clone(&answer), Arc::clone(&valid));
    let deps = ExecutableResolutionDeps {
        env: HashMap::from([("PATH".to_owned(), path.to_owned()), ("SHELL".to_owned(), "/bin/zsh".to_owned())]),
        is_executable: Arc::new(move |file| accepted.lock().unwrap().iter().any(|p| p == file)),
        login_shell_lookup: Some(Arc::new(move |command| {
            seen.lock().unwrap().push(command.to_owned());
            Some(said.lock().unwrap().clone())
        })),
        cache: None,
    };
    (deps, answer, valid, calls)
}

fn accept(valid: &Valid, paths: &[&str]) {
    *valid.lock().unwrap() = paths.iter().map(|p| (*p).to_owned()).collect();
}

fn asked(calls: &Valid) -> Vec<String> {
    calls.lock().unwrap().clone()
}

/// ts: resolveExecutable finds pnpm on PATH, then through the login shell, then in Homebrew, and passes the command to the lookup
#[test]
fn resolve_executable_finds_pnpm_on_path_then_through_the_login_shell_then_in_homebrew() {
    let (deps, _, valid, calls) = counting(
        "relative:/usr/bin:/opt/tools/bin",
        "Welcome back!\n/Users/me/Library/pnpm/pnpm\n",
        // A relative entry never counts, even when a file there would pass the check.
        &["relative/pnpm", "/opt/tools/bin/pnpm"],
    );
    let find = || resolve_executable("pnpm", &deps);
    assert_eq!(find().as_deref(), Some("/opt/tools/bin/pnpm"));
    assert!(asked(&calls).is_empty());

    accept(&valid, &["/Users/me/Library/pnpm/pnpm", "/opt/homebrew/bin/pnpm"]);
    assert_eq!(find().as_deref(), Some("/Users/me/Library/pnpm/pnpm"));
    assert_eq!(asked(&calls), ["pnpm"]);

    accept(&valid, &["/opt/homebrew/bin/pnpm"]);
    assert_eq!(find().as_deref(), Some("/opt/homebrew/bin/pnpm"));
    accept(&valid, &["/usr/local/bin/pnpm"]);
    assert_eq!(find().as_deref(), Some("/usr/local/bin/pnpm"));
    accept(&valid, &[]);
    assert_eq!(find(), None);
}

/// ts: the login-shell lookup runs the shell with -ilc and command -v for the asked command
#[test]
fn the_login_shell_lookup_runs_the_shell_with_ilc_and_command_v_for_the_asked_command() {
    let dir = TempDir::new().unwrap();
    let (shell, argv) = recording_shell(dir.path(), "shell", "printf '/x/bun\\n'");
    assert_eq!(login_shell_command_lookup(env_for(&shell), MIB)("bun").as_deref(), Some("/x/bun\n"));
    assert_eq!(std::fs::read_to_string(argv).unwrap(), "-ilc\ncommand -v bun\n");
}

/// ts: the login-shell lookup refuses a command outside the fixed set without starting the shell
#[test]
fn the_login_shell_lookup_refuses_a_command_outside_the_fixed_set_without_starting_the_shell() {
    let dir = TempDir::new().unwrap();
    let (shell, argv) = recording_shell(dir.path(), "shell", "printf '/x/npm\\n'");
    assert_eq!(login_shell_command_lookup(env_for(&shell), MIB)("npm; touch x"), None);
    assert!(!argv.exists(), "the shell never started");
}

/// ts: the login-shell lookup gives null when the shell fails, times out, or prints more than 1 MiB with no maxBuffer
#[test]
fn the_login_shell_lookup_gives_none_when_the_shell_fails_times_out_or_prints_more_than_1_mib() {
    let dir = TempDir::new().unwrap();
    let (failing, _) = recording_shell(dir.path(), "failing", "printf '/x/node\\n'\nexit 1");
    assert_eq!(login_shell_command_lookup(env_for(&failing), MIB)("node"), None);

    let (slow, _) = recording_shell(dir.path(), "slow", "exec sleep 20");
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let within = login_shell_command_lookup_within(env_for(&slow), MIB, Duration::from_millis(200));
    assert_eq!(within("node"), None);
    assert!(clock.monotonic() - started < Duration::from_secs(10), "the timeout ends the lookup early");

    let (loud, _) = recording_shell(dir.path(), "loud", "head -c 1572864 /dev/zero | tr '\\0' 'a'");
    assert_eq!(login_shell_command_lookup(env_for(&loud), MIB)("node"), None);
}

/// ts: the lookup's timeout defaults to five seconds, and maxBuffer reaches execFile only when given
#[test]
fn the_lookups_timeout_defaults_to_five_seconds_and_the_callers_cap_is_the_one_applied() {
    let dir = TempDir::new().unwrap();
    let (slow, _) = recording_shell(dir.path(), "slow", "exec sleep 60");
    let clock = SystemClock::new();
    let started = clock.monotonic();
    assert_eq!(login_shell_command_lookup(env_for(&slow), MIB)("yarn"), None);
    let waited = clock.monotonic() - started;
    assert!(waited >= Duration::from_millis(4_900) && waited < Duration::from_secs(30), "waited {waited:?}");

    let (long, _) = recording_shell(dir.path(), "long", "head -c 20000 /dev/zero | tr '\\0' 'a'");
    assert_eq!(login_shell_command_lookup(env_for(&long), 16_384)("yarn"), None);
    assert_eq!(login_shell_command_lookup(env_for(&long), MIB)("yarn").map(|text| text.len()), Some(20_000));
}

/// ts: with a cache, a validated login-shell path is kept and the shell isn't asked again
#[test]
fn with_a_cache_a_validated_login_shell_path_is_kept_and_the_shell_isnt_asked_again() {
    let tool = "/Users/me/.bun/bin/tool";
    let (mut deps, _, _, calls) = counting("/usr/bin", &format!("{tool}\n"), &[tool]);
    let cache = ExecutableCache::new();
    deps.cache = Some(cache.clone());
    assert_eq!(resolve_executable("pnpm", &deps).as_deref(), Some(tool));
    assert_eq!(resolve_executable("pnpm", &deps).as_deref(), Some(tool));
    assert_eq!(asked(&calls), ["pnpm"]);
    // Another command has its own entry.
    resolve_executable("bun", &deps);
    assert_eq!(asked(&calls), ["pnpm", "bun"]);
    // Clearing forgets everything, which Retry relies on.
    cache.clear();
    resolve_executable("pnpm", &deps);
    assert_eq!(asked(&calls), ["pnpm", "bun", "pnpm"]);
}

/// ts: junk login-shell output is never cached
#[test]
fn junk_login_shell_output_is_never_cached() {
    let (mut deps, _, _, calls) = counting("/usr/bin", "pnpm: aliased to pnpx\n/broken/pnpm\n", &[]);
    deps.cache = Some(ExecutableCache::new());
    assert_eq!(resolve_executable("pnpm", &deps), None);
    assert_eq!(resolve_executable("pnpm", &deps), None);
    assert_eq!(asked(&calls), ["pnpm", "pnpm"]);
}

/// ts: a cached path that stops passing the check is dropped and looked up again
#[test]
fn a_cached_path_that_stops_passing_the_check_is_dropped_and_looked_up_again() {
    let (mut deps, answer, valid, calls) = counting("/usr/bin", "/old/pnpm\n", &["/old/pnpm"]);
    deps.cache = Some(ExecutableCache::new());
    assert_eq!(resolve_executable("pnpm", &deps).as_deref(), Some("/old/pnpm"));
    *answer.lock().unwrap() = "/new/pnpm\n".to_owned();
    accept(&valid, &["/new/pnpm"]);
    assert_eq!(resolve_executable("pnpm", &deps).as_deref(), Some("/new/pnpm"));
    assert_eq!(resolve_executable("pnpm", &deps).as_deref(), Some("/new/pnpm"));
    assert_eq!(asked(&calls), ["pnpm", "pnpm"]);
}

/// ts: without a cache, resolveExecutable asks the login shell every time
#[test]
fn without_a_cache_resolve_executable_asks_the_login_shell_every_time() {
    let node = "/Users/me/.nvm/bin/node";
    let (deps, _, _, calls) = counting("/usr/bin", &format!("{node}\n"), &[node]);
    resolve_executable("node", &deps);
    resolve_executable("node", &deps);
    assert_eq!(asked(&calls), ["node", "node"]);
}

/// ts: isStandaloneNodeExecutable takes the minimum major version
#[test]
fn is_standalone_node_executable_takes_the_minimum_major_version() {
    let dir = TempDir::new().unwrap();
    let candidate = dir.path().join("node");
    // The probe must run with Electron's Node mode cleared, so this candidate fails when it is set.
    script(
        &candidate,
        "if [ -n \"${ELECTRON_RUN_AS_NODE+x}\" ]; then exit 1; fi\nprintf '%s\\n' '{\"node\":\"20.19.0\",\"electron\":false}'",
    );
    let mut env = env_for(Path::new("/bin/sh"));
    env.insert("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned());
    let candidate = candidate.to_string_lossy();
    assert!(is_standalone_node_executable(&candidate, &env, 20));
    assert!(!is_standalone_node_executable(&candidate, &env, 22));
}

/// ts: nodeCommandEnvironment puts every bin folder first, in order, with no empty PATH entry, and clears Electron mode
#[test]
fn node_command_environment_puts_every_bin_folder_first_with_no_empty_path_entry_and_clears_electron_mode() {
    let bins = ["/repo/node_modules/.bin".to_owned(), "/opt/node/bin".to_owned()];
    for (inherited, expected) in [
        (None, "/repo/node_modules/.bin:/opt/node/bin"),
        (Some(""), "/repo/node_modules/.bin:/opt/node/bin"),
        (Some("/usr/bin::/bin"), "/repo/node_modules/.bin:/opt/node/bin:/usr/bin:/bin"),
    ] {
        let mut source = BTreeMap::from([
            ("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned()),
            ("HOME".to_owned(), "/Users/me".to_owned()),
        ]);
        if let Some(path) = inherited {
            source.insert("PATH".to_owned(), path.to_owned());
        }
        let env = node_command_environment(&source, &bins, "darwin");
        assert_eq!(env.get("PATH").map(String::as_str), Some(expected));
        assert!(!env.contains_key("ELECTRON_RUN_AS_NODE"));
        assert_eq!(env.get("HOME").map(String::as_str), Some("/Users/me"));
    }
}
