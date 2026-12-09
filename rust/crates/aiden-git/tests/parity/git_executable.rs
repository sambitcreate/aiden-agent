//! port-of: main/services/git-executable.test.ts
//!
//! The three `VerifiedRepoIdentityProof` cases exercise managed-worktree admission, which ports at
//! v0.3 (see the ledger's excludedCases).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_core::{EnvSnapshot, FakeClock};
use aiden_git::executable::{GitExecutableDeps, ResolveError};
use aiden_git::{CancelToken, ExecPlatform, GitExecutableResolver, resolve_git_executable};

const CLT_GIT: &str = "/Library/Developer/CommandLineTools/usr/bin/git";

type DevHook = Box<dyn Fn(Option<&CancelToken>) -> Result<String, String> + Send + Sync>;
type ExecHook = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

struct Fixture {
    platform: ExecPlatform,
    paths: Mutex<HashMap<String, String>>,
    developer_dir: Option<String>,
    probes: AtomicUsize,
    inspected: Mutex<Vec<String>>,
    dev_hook: Option<DevHook>,
    exec_hook: Option<ExecHook>,
}

impl Fixture {
    fn new(paths: &[(&str, &str)], developer_dir: Option<&str>) -> Self {
        Self {
            platform: ExecPlatform::Darwin,
            paths: Mutex::new(paths.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()),
            developer_dir: developer_dir.map(str::to_owned),
            probes: AtomicUsize::new(0),
            inspected: Mutex::default(),
            dev_hook: None,
            exec_hook: None,
        }
    }
    fn on(mut self, platform: ExecPlatform) -> Self {
        self.platform = platform;
        self
    }
    fn probes(&self) -> usize {
        self.probes.load(Ordering::SeqCst)
    }
    fn inspected(&self) -> Vec<String> {
        self.inspected.lock().unwrap().clone()
    }
    fn set(&self, path: &str, target: Option<&str>) {
        let mut paths = self.paths.lock().unwrap();
        match target {
            Some(target) => paths.insert(path.to_owned(), target.to_owned()),
            None => paths.remove(path),
        };
    }
}

impl GitExecutableDeps for Fixture {
    fn platform(&self) -> ExecPlatform {
        self.platform
    }
    fn executable_path(&self, candidate: &str) -> Option<String> {
        self.inspected.lock().unwrap().push(candidate.to_owned());
        if let Some(hook) = &self.exec_hook {
            return hook(candidate);
        }
        self.paths.lock().unwrap().get(candidate).cloned()
    }
    fn developer_directory(&self, _env: &EnvSnapshot, cancel: Option<&CancelToken>) -> Result<String, String> {
        self.probes.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = &self.dev_hook {
            return hook(cancel);
        }
        self.developer_dir.clone().ok_or_else(|| "No active developer directory".to_owned())
    }
}

fn env(path: Option<&str>) -> EnvSnapshot {
    EnvSnapshot::from_pairs(path.map(|p| ("PATH", p)))
}

fn resolve(binary: &str, path: Option<&str>, f: &Fixture) -> Result<String, ResolveError> {
    resolve_git_executable(binary, "/workspace", &env(path), None, f)
}

fn memo(f: Arc<Fixture>, clock: Option<Arc<FakeClock>>, ttl_ms: Option<i64>) -> GitExecutableResolver {
    let clock = clock.unwrap_or_else(|| Arc::new(FakeClock::new(0)));
    GitExecutableResolver::new(f, ttl_ms, clock)
}

/// ts: missing developer tools never returns Apple's install-on-demand shim
#[test]
fn missing_developer_tools_never_returns_apples_install_on_demand_shim() {
    let f = Fixture::new(&[("/usr/bin/git", "/usr/bin/git")], None);
    assert_eq!(resolve("git", Some("/usr/bin"), &f), Err(ResolveError::Unavailable));
    assert_eq!(f.probes(), 1);
}

/// ts: uses installed Git directly from ${dir}
#[test]
fn uses_installed_git_directly_from_dir() {
    for dir in ["/Library/Developer/CommandLineTools", "/Applications/Xcode.app/Contents/Developer"] {
        let binary = format!("{dir}/usr/bin/git");
        let f = Fixture::new(&[("/usr/bin/git", "/usr/bin/git"), (&binary, &binary)], Some(dir));
        assert_eq!(resolve("git", Some("/usr/bin"), &f), Ok(binary.clone()));
    }
}

/// ts: stale developer directory cannot enable the shim
#[test]
fn stale_developer_directory_cannot_enable_the_shim() {
    let f = Fixture::new(&[("/usr/bin/git", "/usr/bin/git")], Some("/removed/Xcode.app/Contents/Developer"));
    assert_eq!(resolve("/usr/bin/git", None, &f), Err(ResolveError::Unavailable));
}

/// ts: Homebrew after the Apple shim works without developer tools
#[test]
fn homebrew_after_the_apple_shim_works_without_developer_tools() {
    let f = Fixture::new(
        &[("/usr/bin/git", "/usr/bin/git"), ("/opt/homebrew/bin/git", "/opt/homebrew/Cellar/git/bin/git")],
        None,
    );
    assert_eq!(resolve("git", Some("/usr/bin:/opt/homebrew/bin"), &f), Ok("/opt/homebrew/Cellar/git/bin/git".into()));
}

/// ts: custom Git and non-macOS do not probe developer tools
#[test]
fn custom_git_and_non_macos_do_not_probe_developer_tools() {
    let f = Fixture::new(&[("/custom/git", "/custom/git")], None);
    assert_eq!(resolve("/custom/git", None, &f), Ok("/custom/git".into()));
    let linux = Fixture::new(&[("/custom/git", "/custom/git")], None).on(ExecPlatform::Linux);
    assert_eq!(resolve("git", Some("/custom"), &linux), Ok("/custom/git".into()));
    assert_eq!(f.probes() + linux.probes(), 0);
}

/// ts: Linux resolves Git from absolute PATH entries and never from the workspace
#[test]
fn linux_resolves_git_from_absolute_path_entries_and_never_from_the_workspace() {
    let f = Fixture::new(&[("/workspace/git", "/workspace/git"), ("/usr/bin/git", "/usr/bin/git")], None)
        .on(ExecPlatform::Linux);
    // On Linux /usr/bin/git is a real Git, not an installer shim.
    assert_eq!(resolve("git", Some(".::/usr/bin"), &f), Ok("/usr/bin/git".into()));
    assert_eq!(resolve("git", Some(":.:tools"), &f), Err(ResolveError::Unavailable));
    assert_eq!(f.probes(), 0);
}

/// ts: symlink to Apple shim is detected
#[test]
fn symlink_to_apple_shim_is_detected() {
    let f = Fixture::new(&[("/custom/git", "/usr/bin/git")], None);
    assert_eq!(resolve("/custom/git", None, &f), Err(ResolveError::Unavailable));
}

/// ts: cancellation during the non-installing probe remains cancellation
#[test]
fn cancellation_during_the_non_installing_probe_remains_cancellation() {
    let token = CancelToken::new();
    let trip = token.clone();
    let mut f = Fixture::new(&[("/usr/bin/git", "/usr/bin/git")], None);
    f.dev_hook = Some(Box::new(move |_| {
        trip.cancel();
        Err("aborted".into())
    }));
    assert_eq!(
        resolve_git_executable("git", "/workspace", &env(Some("/usr/bin")), Some(&token), &f),
        Err(ResolveError::Aborted)
    );
}

/// ts: ignores workspace-relative PATH entry ${JSON.stringify(unsafePath)}
#[test]
fn ignores_workspace_relative_path_entry() {
    for unsafe_path in ["", ".", "tools", "../tools"] {
        let mut f = Fixture::new(&[("/opt/homebrew/bin/git", "/opt/homebrew/bin/git")], None);
        // Every candidate is executable, including a malicious workspace Git.
        f.exec_hook = Some(Box::new(|candidate| Some(candidate.to_owned())));
        let path = format!("{unsafe_path}:/opt/homebrew/bin");
        assert_eq!(resolve("git", Some(&path), &f), Ok("/opt/homebrew/bin/git".into()), "{unsafe_path:?}");
        assert_eq!(f.inspected(), ["/opt/homebrew/bin/git"]);
    }
}

/// ts: PATH with only relative components cannot execute workspace Git
#[test]
fn path_with_only_relative_components_cannot_execute_workspace_git() {
    let mut f = Fixture::new(&[("/workspace/git", "/workspace/git")], None);
    f.exec_hook = Some(Box::new(|candidate| panic!("must not inspect workspace-relative candidates: {candidate}")));
    assert_eq!(resolve("git", Some(":.:tools"), &f), Err(ResolveError::Unavailable));
}

/// ts: finds default CLT Git when selected directory is ${selected ?? "unavailable"}
#[test]
fn finds_default_clt_git_when_selected_directory_is_unavailable_or_stale() {
    for selected in [None, Some("/removed/Xcode.app/Contents/Developer")] {
        let f = Fixture::new(&[("/usr/bin/git", "/usr/bin/git"), (CLT_GIT, CLT_GIT)], selected);
        assert_eq!(resolve("git", Some("/usr/bin"), &f), Ok(CLT_GIT.into()), "{selected:?}");
    }
}

/// ts: default CLT fallback cannot return a symlink to Apple's shim
#[test]
fn default_clt_fallback_cannot_return_a_symlink_to_apples_shim() {
    let f = Fixture::new(&[("/usr/bin/git", "/usr/bin/git"), (CLT_GIT, "/usr/bin/git")], None);
    assert_eq!(resolve("git", Some("/usr/bin"), &f), Err(ResolveError::Unavailable));
}

/// ts: cancellation during default CLT fallback remains cancellation
#[test]
fn cancellation_during_default_clt_fallback_remains_cancellation() {
    let token = CancelToken::new();
    let trip = token.clone();
    let mut f = Fixture::new(&[("/usr/bin/git", "/usr/bin/git")], None);
    f.exec_hook = Some(Box::new(move |candidate| {
        if candidate.contains("CommandLineTools") {
            trip.cancel();
        }
        Some(candidate.to_owned())
    }));
    assert_eq!(
        resolve_git_executable("git", "/workspace", &env(Some("/usr/bin")), Some(&token), &f),
        Err(ResolveError::Aborted)
    );
}

/// ts: memoized resolution probes developer tools once and revalidates hits with one file check
#[test]
fn memoized_resolution_probes_developer_tools_once_and_revalidates_hits_with_one_file_check() {
    let f = Arc::new(Fixture::new(
        &[("/usr/bin/git", "/usr/bin/git"), (CLT_GIT, CLT_GIT)],
        Some("/Library/Developer/CommandLineTools"),
    ));
    let resolver = memo(Arc::clone(&f), None, None);
    let env = env(Some("/usr/bin:/bin"));
    for _ in 0..5 {
        assert_eq!(resolver.resolve("git", "/workspace", &env, None), Ok(CLT_GIT.into()));
    }
    assert_eq!(f.probes(), 1);
    // The first resolution inspects the shim and CLT Git; each hit re-checks only the result.
    assert_eq!(f.inspected()[2..], [CLT_GIT; 4]);
}

/// ts: a changed PATH or DEVELOPER_DIR resolves again
#[test]
fn a_changed_path_or_developer_dir_resolves_again() {
    let f = Arc::new(Fixture::new(
        &[
            ("/usr/bin/git", "/usr/bin/git"),
            (CLT_GIT, CLT_GIT),
            ("/opt/homebrew/bin/git", "/opt/homebrew/Cellar/git/bin/git"),
        ],
        Some("/Library/Developer/CommandLineTools"),
    ));
    let resolver = memo(Arc::clone(&f), None, None);
    assert_eq!(resolver.resolve("git", "/w", &env(Some("/usr/bin")), None), Ok(CLT_GIT.into()));
    assert_eq!(
        resolver.resolve("git", "/w", &env(Some("/opt/homebrew/bin:/usr/bin")), None),
        Ok("/opt/homebrew/Cellar/git/bin/git".into())
    );
    let with_dir =
        EnvSnapshot::from_pairs([("PATH", "/usr/bin"), ("DEVELOPER_DIR", "/Library/Developer/CommandLineTools")]);
    assert_eq!(resolver.resolve("git", "/w", &with_dir, None), Ok(CLT_GIT.into()));
    assert_eq!(f.probes(), 2);
}

/// ts: a removed Git is noticed on the next command instead of being reused
#[test]
fn a_removed_git_is_noticed_on_the_next_command_instead_of_being_reused() {
    let f = Arc::new(Fixture::new(
        &[("/usr/bin/git", "/usr/bin/git"), ("/opt/homebrew/bin/git", "/opt/homebrew/bin/git"), (CLT_GIT, CLT_GIT)],
        Some("/Library/Developer/CommandLineTools"),
    ));
    let resolver = memo(Arc::clone(&f), None, None);
    let env = env(Some("/opt/homebrew/bin:/usr/bin"));
    assert_eq!(resolver.resolve("git", "/w", &env, None), Ok("/opt/homebrew/bin/git".into()));
    f.set("/opt/homebrew/bin/git", None);
    assert_eq!(resolver.resolve("git", "/w", &env, None), Ok(CLT_GIT.into()));
}

/// ts: resolution is repeated after the trust window
#[test]
fn resolution_is_repeated_after_the_trust_window() {
    let clock = Arc::new(FakeClock::new(0));
    let f = Arc::new(Fixture::new(
        &[("/usr/bin/git", "/usr/bin/git"), (CLT_GIT, CLT_GIT)],
        Some("/Library/Developer/CommandLineTools"),
    ));
    let resolver = memo(Arc::clone(&f), Some(Arc::clone(&clock)), Some(1_000));
    let env = env(Some("/usr/bin"));
    resolver.resolve("git", "/w", &env, None).unwrap();
    clock.set_now_ms(999);
    resolver.resolve("git", "/w", &env, None).unwrap();
    assert_eq!(f.probes(), 1);
    clock.set_now_ms(1_000);
    resolver.resolve("git", "/w", &env, None).unwrap();
    assert_eq!(f.probes(), 2);
}

/// ts: failures are not cached, so installing Git later works without restarting
#[test]
fn failures_are_not_cached_so_installing_git_later_works_without_restarting() {
    let f = Arc::new(Fixture::new(&[("/usr/bin/git", "/usr/bin/git")], None));
    let resolver = memo(Arc::clone(&f), None, None);
    assert_eq!(resolver.resolve("git", "/w", &env(Some("/usr/bin")), None), Err(ResolveError::Unavailable));
    f.set(CLT_GIT, Some(CLT_GIT));
    assert_eq!(resolver.resolve("git", "/w", &env(Some("/usr/bin")), None), Ok(CLT_GIT.into()));
}

/// ts: concurrent commands share one resolution and one caller's cancellation does not fail the rest
#[test]
fn concurrent_commands_share_one_resolution_and_one_callers_cancellation_does_not_fail_the_rest() {
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<String>();
    let release_rx = Mutex::new(release_rx);
    let entered_tx = Mutex::new(entered_tx);
    let mut fixture = Fixture::new(&[("/usr/bin/git", "/usr/bin/git"), (CLT_GIT, CLT_GIT)], None);
    fixture.dev_hook = Some(Box::new(move |_| {
        let _ignored = entered_tx.lock().unwrap().send(());
        release_rx.lock().unwrap().recv().map_err(|e| e.to_string())
    }));
    let f = Arc::new(fixture);
    let resolver = Arc::new(memo(Arc::clone(&f), None, None));
    let token = CancelToken::new();
    let spawn = |cancel: Option<CancelToken>| {
        let resolver = Arc::clone(&resolver);
        std::thread::spawn(move || resolver.resolve("git", "/w", &env(Some("/usr/bin")), cancel.as_ref()))
    };
    let cancelled = spawn(Some(token.clone()));
    entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let others = [spawn(None), spawn(None)];
    token.cancel();
    assert_eq!(cancelled.join().unwrap(), Err(ResolveError::Aborted));
    release_tx.send("/Library/Developer/CommandLineTools".into()).unwrap();
    let results: Vec<_> = others.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results, [Ok(CLT_GIT.to_owned()), Ok(CLT_GIT.to_owned())]);
    assert_eq!(f.inspected().iter().filter(|p| *p == "/usr/bin/git").count(), 1);
}

/// ts: memoized resolver leaves Windows binaries to the OS lookup
#[test]
fn memoized_resolver_leaves_windows_binaries_to_the_os_lookup() {
    let f = Arc::new(Fixture::new(&[], None).on(ExecPlatform::Windows));
    let resolver = memo(Arc::clone(&f), None, None);
    assert_eq!(resolver.resolve("git", "/w", &env(None), None), Ok("git".into()));
    assert!(f.inspected().is_empty());
}

/// ts: memoized resolver notices when a direct symlink binary is repointed
#[test]
fn memoized_resolver_notices_when_a_direct_symlink_binary_is_repointed() {
    let f = Arc::new(Fixture::new(
        &[
            ("/custom/git-link", "/opt/git-a/bin/git"),
            ("/opt/git-a/bin/git", "/opt/git-a/bin/git"),
            ("/opt/git-b/bin/git", "/opt/git-b/bin/git"),
        ],
        None,
    ));
    let resolver = memo(Arc::clone(&f), None, None);
    assert_eq!(resolver.resolve("/custom/git-link", "/w", &env(None), None), Ok("/opt/git-a/bin/git".into()));
    f.set("/custom/git-link", Some("/opt/git-b/bin/git"));
    assert_eq!(resolver.resolve("/custom/git-link", "/w", &env(None), None), Ok("/opt/git-b/bin/git".into()));
}

/// ts: memoized resolver on Linux skips a workspace-relative PATH entry
#[test]
fn memoized_resolver_on_linux_skips_a_workspace_relative_path_entry() {
    let f =
        Arc::new(Fixture::new(&[("/w/git", "/w/git"), ("/usr/bin/git", "/usr/bin/git")], None).on(ExecPlatform::Linux));
    let resolver = memo(Arc::clone(&f), None, None);
    assert_eq!(resolver.resolve("git", "/w", &env(Some(".:/usr/bin")), None), Ok("/usr/bin/git".into()));
    assert!(!f.inspected().contains(&"/w/git".to_owned()));
}

fn proof_repository() -> aiden_testkit::git::Repo {
    let repo = aiden_testkit::git::Repo::init();
    repo.write("README.md", "hello\n");
    repo.commit_all("init");
    repo
}

fn proof_worktree(repo: &aiden_testkit::git::Repo, service: &aiden_git::GitService) -> aiden_git::GitCreatedWorktree {
    let root = repo.root().dir("worktrees");
    std::fs::create_dir_all(&root).unwrap();
    service.create_managed_worktree(repo.path(), &root, "proof/test-branch", None).unwrap()
}

fn usable(
    service: &aiden_git::GitService,
    repo: &aiden_testkit::git::Repo,
    created: &aiden_git::GitCreatedWorktree,
) -> bool {
    service
        .managed_worktree_usable(
            repo.path(),
            &created.path,
            &created.branch,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            None,
        )
        .unwrap()
}

/// ts: VerifiedRepoIdentityProof refuses to cache pure-FS admission when repo config uses [include]
#[test]
fn verified_repo_identity_proof_refuses_repo_config_include() {
    let repo = proof_repository();
    let service = crate::support::fixture_service(repo.root(), None, None);
    let created = proof_worktree(&repo, &service);
    assert!(usable(&service, &repo, &created));
    assert!(usable(&service, &repo, &created));

    let extra = repo.root().path().join("extra.gitconfig");
    std::fs::write(&extra, "# included\n").unwrap();
    let config = repo.path().join(".git/config");
    let before = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{before}\n[include]\n\tpath = {}\n", extra.display())).unwrap();
    assert!(usable(&service, &repo, &created));

    std::fs::write(&extra, "[core\n").unwrap();
    let error = service
        .managed_worktree_usable(
            repo.path(),
            &created.path,
            &created.branch,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            None,
        )
        .unwrap_err();
    let lowered = error.message.to_lowercase();
    assert!(
        lowered.contains("git repository") || lowered.contains("bad config") || lowered.contains("config"),
        "{}",
        error.message
    );
}

/// ts: VerifiedRepoIdentityProof refuses to cache pure-FS admission for a shebang wrapper git binary
#[test]
fn verified_repo_identity_proof_refuses_shebang_wrapper_binary() {
    let repo = proof_repository();
    let wrapper_dir = repo.root().dir("wrapper");
    std::fs::create_dir_all(&wrapper_dir).unwrap();
    let count_file = wrapper_dir.join("calls.log");
    let real_git = aiden_git::resolve_git_executable(
        "git",
        "/",
        &aiden_core::EnvSnapshot::from_pairs([("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")]),
        None,
        &aiden_git::executable::SystemDeps::new(std::sync::Arc::new(aiden_core::SystemClock::new())),
    )
    .unwrap();
    let wrapper = crate::support::write_script(
        &wrapper_dir.join("git-wrapper"),
        &format!("#!/bin/sh\necho call >> \"{}\"\nexec \"{}\" \"$@\"\n", count_file.display(), real_git),
    );
    let service = crate::support::fixture_service(repo.root(), Some(&wrapper), None);
    let created = proof_worktree(&repo, &service);
    assert!(usable(&service, &repo, &created));
    let calls_after_first = std::fs::read_to_string(&count_file).unwrap().lines().count();
    assert!(usable(&service, &repo, &created));
    let calls_after_second = std::fs::read_to_string(&count_file).unwrap().lines().count();
    assert!(
        calls_after_second > calls_after_first,
        "a wrapper binary must never satisfy the 0-spawn pure-FS admission proof"
    );
}

/// ts: VerifiedRepoIdentityProof fails closed out of pure-FS fast path when GIT_EXEC_PATH is set
#[test]
fn verified_repo_identity_proof_fails_closed_when_git_exec_path_is_set() {
    let repo = proof_repository();
    let root = repo.root();
    let fake_exec = root.dir("fake-exec");
    std::fs::create_dir_all(&fake_exec).unwrap();
    let trace_file = root.path().join("git-trace.log");
    let base_env = vec![
        ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
        ("GIT_TRACE".to_owned(), trace_file.display().to_string()),
    ];
    let service = crate::support::fixture_service(
        root,
        None,
        Some(crate::support::Overrides { extra_env: base_env.clone(), ..crate::support::Overrides::default() }),
    );
    let created = proof_worktree(&repo, &service);
    let read_trace = || std::fs::read_to_string(&trace_file).unwrap_or_default();
    let check = |service: &aiden_git::GitService| {
        service
            .managed_worktree_usable(
                repo.path(),
                &created.path,
                &created.branch,
                Some(&created.worktree_git_dir),
                Some(&created.ownership_token),
                Some(created.worktree_device),
                Some(created.worktree_inode),
                None,
            )
            .unwrap()
    };

    assert!(check(&service));
    let trace_after_first = read_trace();
    assert!(!trace_after_first.is_empty(), "the initial check must invoke Git to mint the proof");
    assert!(check(&service));
    let trace_after_fast_path = read_trace();
    assert_eq!(trace_after_fast_path, trace_after_first, "an unchanged check must use the 0-spawn pure-FS fast path");

    let mut with_exec_path = base_env.clone();
    with_exec_path.push(("GIT_EXEC_PATH".to_owned(), fake_exec.display().to_string()));
    let fenced = crate::support::fixture_service(
        root,
        None,
        Some(crate::support::Overrides { extra_env: with_exec_path, ..crate::support::Overrides::default() }),
    );
    assert!(check(&fenced));
    let trace_after_exec_path = read_trace();
    assert!(trace_after_exec_path.len() > trace_after_fast_path.len());
    assert!(
        trace_after_exec_path[trace_after_fast_path.len()..].contains("rev-parse"),
        "Git discovery must run when GIT_EXEC_PATH invalidates the cached proof"
    );
    assert!(check(&fenced));
    let trace_after_repeat = read_trace();
    assert!(
        trace_after_repeat.len() > trace_after_exec_path.len(),
        "the pure-FS proof must not be re-cached while GIT_EXEC_PATH is set"
    );
}
