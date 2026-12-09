//! Shared fixtures for the Git parity tests (`git-test-support.ts`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_git::runner::pause;
use aiden_git::{ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_testkit::TempRoot;
use aiden_testkit::git::{Repo, hardened_env};

/// Options a test overrides.
#[derive(Default)]
pub struct Overrides {
    pub max_buffer_bytes: Option<usize>,
    pub read_timeout_ms: Option<u64>,
    pub clock: Option<Arc<dyn Clock>>,
    pub extra_env: Vec<(String, String)>,
    pub summary_reader: bool,
    /// `cacheTtlMs`; the TS fixtures disable the display cache unless they test it.
    pub cache_ttl_ms: Option<i64>,
}

/// A service with the fixture's hardened environment (isolated `HOME`, no global config).
pub fn fixture_service(root: &TempRoot, git_binary: Option<&str>, overrides: Option<Overrides>) -> GitService {
    let overrides = overrides.unwrap_or_default();
    let clock = overrides.clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
    let mut pairs = hardened_env(&root.home());
    pairs.extend(overrides.extra_env);
    let options = GitServiceOptions {
        git_binary: git_binary.map(str::to_owned),
        max_buffer_bytes: overrides.max_buffer_bytes,
        read_timeout_ms: overrides.read_timeout_ms,
        env: EnvSnapshot::from_pairs(pairs),
        platform: ExecPlatform::current(),
        resolver: Arc::new(GitExecutableResolver::system(Arc::clone(&clock))),
        clock,
    };
    let service =
        if overrides.summary_reader { GitService::workspace_summary_reader(options) } else { GitService::new(options) };
    service.with_tuning(aiden_git::GitServiceTuning {
        cache_ttl_ms: Some(overrides.cache_ttl_ms.unwrap_or(0)),
        ..aiden_git::GitServiceTuning::default()
    })
}

/// Write an executable script and return its path.
pub fn write_script(path: &Path, contents: &str) -> String {
    std::fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    path.to_string_lossy().into_owned()
}

/// `createGitRepository`: `main` with one commit.
pub fn create_repository() -> Repo {
    let repo = Repo::init();
    repo.write("README.md", "hello\n");
    repo.commit_all("init");
    repo
}

/// Run fixture Git in `dir` with the hardened environment.
pub fn fixture_git(dir: &Path, home: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(dir).env_clear().envs(hardened_env(home)).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Wait (in real time) until `path` exists.
pub fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let polls = timeout.as_millis() / 10;
    for _ in 0..polls {
        if path.exists() {
            return true;
        }
        pause(Duration::from_millis(10));
    }
    path.exists()
}

/// The canonical form of `path`.
pub fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap()
}
