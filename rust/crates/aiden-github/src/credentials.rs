//! GitHub token resolution for the main process. Tokens never leave this module
//! except as the Authorization header the transport builds; callers see a
//! fingerprint (`host:sha256-prefix`) for cache keys and rate-limit scopes.
//!
//! Port of `main/services/github/github-credentials.ts`.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use sha2::{Digest, Sha256};

use crate::chat_pull_requests::normalize_github_host;

pub const GH_BINARY_CANDIDATES: &[&str] =
    &["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/opt/local/bin/gh", "/usr/bin/gh"];

const GIT_ROUTING_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
];

const TOKEN_TTL_MS: i64 = 5 * 60_000;
const MISSING_TTL_MS: i64 = 10_000;

fn local_computer_noun() -> &'static str {
    if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(target_os = "windows") {
        "PC"
    } else {
        "computer"
    }
}

/// Remove Git routing variables while preserving non-interactive auth lookup.
pub fn github_cli_environment(source: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = source.clone();
    for key in GIT_ROUTING_ENV {
        env.remove(*key);
    }
    env.remove("GIT_CONFIG_COUNT");
    env.remove("GIT_CONFIG_PARAMETERS");
    env.remove("GH_HOST");
    env.remove("GH_REPO");
    env.retain(|k, _| {
        !(k.starts_with("GIT_CONFIG_KEY_") && k["GIT_CONFIG_KEY_".len()..].bytes().all(|b| b.is_ascii_digit()))
            && !(k.starts_with("GIT_CONFIG_VALUE_")
                && k["GIT_CONFIG_VALUE_".len()..].bytes().all(|b| b.is_ascii_digit()))
    });
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    env.insert("LANG".into(), "C".into());
    env.insert("LC_ALL".into(), "C".into());
    env
}

pub fn resolve_github_cli_binary() -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for candidate in GH_BINARY_CANDIDATES {
            if let Ok(meta) = fs::metadata(candidate)
                && meta.is_file()
                && (meta.permissions().mode() & 0o111) != 0
            {
                return (*candidate).to_owned();
            }
        }
    }
    "gh".to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubCredentialSourceKind {
    Environment,
    Gh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubCredential {
    pub host: String,
    pub token: String,
    /// `host:sha256-prefix`; safe for cache keys and logs, never reversible.
    pub fingerprint: String,
    pub source: GitHubCredentialSourceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubCredentialMissingReason {
    MissingTool,
    Unauthenticated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubCredentialMissing {
    pub host: String,
    pub reason: GitHubCredentialMissingReason,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubCredentialResult {
    Ok(GitHubCredential),
    Missing(GitHubCredentialMissing),
}

impl GitHubCredentialResult {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }
}

pub trait GitHubCredentialProvider: Send + Sync {
    fn resolve(&self, host: &str) -> GitHubCredentialResult;
    fn invalidate(&self, host: &str, fingerprint: Option<&str>);
}

pub fn github_token_fingerprint(host: &str, token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write;
        if write!(hex, "{byte:02x}").is_err() {
            break;
        }
    }
    format!("{host}:{hex}")
}

fn is_dot_com_host(host: &str) -> bool {
    host == "github.com" || host.ends_with(".ghe.com")
}

pub fn configured_github_enterprise_host(env: &HashMap<String, String>) -> Option<String> {
    env.get("GH_HOST").and_then(|v| normalize_github_host(v))
}

/// Hosts that may receive a token: `github.com`, `*.ghe.com`, an explicit `GH_HOST`,
/// and hosts recorded in GitHub CLI's config.
pub fn is_authorized_github_host(host: &str, env: &HashMap<String, String>, known_hosts: &[String]) -> bool {
    if is_dot_com_host(host) {
        return true;
    }
    if configured_github_enterprise_host(env).as_deref() == Some(host) {
        return true;
    }
    known_hosts.iter().any(|k| k == host)
}

/// Top-level host keys from `gh`'s `hosts.yml`. Values (tokens) are discarded.
pub fn parse_gh_hosts_file(contents: &str) -> Vec<String> {
    let mut hosts = Vec::new();
    for line in contents.lines() {
        if line.is_empty() || line.starts_with(' ') || line.starts_with('\t') || line.starts_with('#') {
            continue;
        }
        let Some((raw_key, _)) = line.split_once(':') else {
            continue;
        };
        if raw_key.is_empty() || raw_key.starts_with('#') || raw_key.starts_with(char::is_whitespace) {
            continue;
        }
        if let Some(host) = normalize_github_host(raw_key.trim())
            && !hosts.contains(&host)
        {
            hosts.push(host);
        }
    }
    hosts
}

/// `hosts.yml` location from GitHub CLI's ConfigDir(): `GH_CONFIG_DIR`, then
/// `$XDG_CONFIG_HOME/gh`, then `~/.config/gh`.
pub fn default_gh_hosts_path(env: &HashMap<String, String>, home: &Path) -> PathBuf {
    if let Some(override_dir) = env.get("GH_CONFIG_DIR").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return PathBuf::from(override_dir).join("hosts.yml");
    }
    if let Some(xdg) = env.get("XDG_CONFIG_HOME").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg).join("gh").join("hosts.yml");
    }
    home.join(".config").join("gh").join("hosts.yml")
}

fn default_known_hosts(env: &HashMap<String, String>, home: &Path) -> Vec<String> {
    let path = default_gh_hosts_path(env, home);
    match fs::read_to_string(path) {
        Ok(contents) => parse_gh_hosts_file(&contents),
        Err(_) => Vec::new(),
    }
}

/// Token from the environment, following `gh`'s precedence for the host kind.
pub fn environment_github_token(host: &str, env: &HashMap<String, String>) -> Option<String> {
    let pick = |keys: &[&str]| -> Option<String> {
        keys.iter().filter_map(|k| env.get(*k).map(|v| v.trim()).filter(|v| !v.is_empty()).map(str::to_owned)).next()
    };
    if is_dot_com_host(host) {
        return pick(&["GH_TOKEN", "GITHUB_TOKEN"]);
    }
    if configured_github_enterprise_host(env).as_deref() != Some(host) {
        return None;
    }
    pick(&["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"])
}

#[derive(Debug, Clone)]
pub enum GhTokenError {
    NotFound(String),
    Failed(String),
}

pub type EnvProvider = Arc<dyn Fn() -> HashMap<String, String> + Send + Sync>;
pub type GhAuthTokenRunner = Arc<dyn Fn(&str) -> Result<String, GhTokenError> + Send + Sync>;
pub type KnownHostsProvider = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

fn process_env_map() -> HashMap<String, String> {
    let keys = [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
        "GH_HOST",
        "GH_REPO",
        "GH_CONFIG_DIR",
        "XDG_CONFIG_HOME",
        "HOME",
        "PATH",
    ];
    let snap = EnvSnapshot::capture(keys);
    let mut map = HashMap::new();
    for key in keys {
        if let Some(val) = snap.get(key) {
            map.insert(key.to_owned(), val.to_owned());
        }
    }
    map
}

/// `GH_AUTH_TOKEN_TIMEOUT_MS`.
const GH_AUTH_TOKEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn default_gh_auth_token(host: &str) -> Result<String, GhTokenError> {
    let base_env = process_env_map();
    let mut env = github_cli_environment(&base_env);
    env.insert("GH_PROMPT_DISABLED".into(), "1".into());
    env.insert("GH_DEBUG".into(), String::new());
    if configured_github_enterprise_host(&base_env).as_deref() != Some(host) {
        env.remove("GH_ENTERPRISE_TOKEN");
        env.remove("GITHUB_ENTERPRISE_TOKEN");
    }
    let binary = resolve_github_cli_binary();
    let mut gh = Command::new(&binary);
    gh.args(["auth", "token", "--hostname", host]).env_clear().envs(&env);
    let output = aiden_core::bounded_output(&mut gh, GH_AUTH_TOKEN_TIMEOUT, 64 * 1024).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            GhTokenError::NotFound(format!("spawn {binary} ENOENT"))
        } else {
            GhTokenError::Failed(e.to_string())
        }
    })?;
    if !output.success() {
        return Err(GhTokenError::Failed(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[derive(Clone)]
struct CacheEntry {
    result: GitHubCredentialResult,
    expires_at: i64,
}

struct InflightState {
    done: bool,
    result: Option<GitHubCredentialResult>,
}

struct CredentialCache {
    cache: HashMap<String, CacheEntry>,
    inflight: HashMap<String, Arc<(Mutex<InflightState>, Condvar)>>,
}

fn lock_cache(m: &Mutex<CredentialCache>) -> MutexGuard<'_, CredentialCache> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Default)]
pub struct GitHubCredentialSourceOptions {
    pub env: Option<EnvProvider>,
    pub gh_auth_token: Option<GhAuthTokenRunner>,
    pub clock: Option<Arc<dyn Clock>>,
    pub known_hosts: Option<KnownHostsProvider>,
    pub home: Option<PathBuf>,
}

/// Resolves a token per host: `GH_TOKEN`/`GITHUB_TOKEN` (or the enterprise pair for GHES),
/// then `gh auth token --hostname`. Results are cached for 5 minutes, missing tokens for
/// 10 seconds, and a 401 drops the cached token.
pub struct GitHubCredentialSource {
    env: EnvProvider,
    gh_auth_token: GhAuthTokenRunner,
    clock: Arc<dyn Clock>,
    known_hosts: KnownHostsProvider,
    state: Mutex<CredentialCache>,
}

impl GitHubCredentialSource {
    pub fn new(options: GitHubCredentialSourceOptions) -> Self {
        let env: EnvProvider = options.env.unwrap_or_else(|| Arc::new(process_env_map));
        let home = options.home.unwrap_or_else(|| {
            EnvSnapshot::capture(["HOME"]).get("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
        });
        let env_for_hosts = Arc::clone(&env);
        let known_hosts: KnownHostsProvider =
            options.known_hosts.unwrap_or_else(|| Arc::new(move || default_known_hosts(&env_for_hosts(), &home)));
        let gh_auth_token: GhAuthTokenRunner = options.gh_auth_token.unwrap_or_else(|| Arc::new(default_gh_auth_token));
        let clock = options.clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
        Self {
            env,
            gh_auth_token,
            clock,
            known_hosts,
            state: Mutex::new(CredentialCache { cache: HashMap::new(), inflight: HashMap::new() }),
        }
    }

    pub fn authorizes_host(&self, host: &str) -> bool {
        is_authorized_github_host(host, &(self.env)(), &(self.known_hosts)())
    }

    fn read(&self, host: &str) -> GitHubCredentialResult {
        let env = (self.env)();
        let known = (self.known_hosts)();
        if !is_authorized_github_host(host, &env, &known) {
            return GitHubCredentialResult::Missing(GitHubCredentialMissing {
                host: host.to_owned(),
                reason: GitHubCredentialMissingReason::Unauthenticated,
                message: format!(
                    "Run `gh auth login --hostname {host}` on this {}, or set GH_HOST and GH_ENTERPRISE_TOKEN, then refresh.",
                    local_computer_noun()
                ),
            });
        }
        if let Some(token) = environment_github_token(host, &env) {
            return GitHubCredentialResult::Ok(GitHubCredential {
                host: host.to_owned(),
                fingerprint: github_token_fingerprint(host, &token),
                token,
                source: GitHubCredentialSourceKind::Environment,
            });
        }
        match (self.gh_auth_token)(host) {
            Ok(raw) => {
                let token = raw.trim().to_owned();
                if !token.is_empty() && !token.chars().any(char::is_whitespace) {
                    return GitHubCredentialResult::Ok(GitHubCredential {
                        host: host.to_owned(),
                        fingerprint: github_token_fingerprint(host, &token),
                        token,
                        source: GitHubCredentialSourceKind::Gh,
                    });
                }
                GitHubCredentialResult::Missing(GitHubCredentialMissing {
                    host: host.to_owned(),
                    reason: GitHubCredentialMissingReason::Unauthenticated,
                    message: format!(
                        "Run `gh auth login --hostname {host}` on this {}, or set GH_TOKEN, then refresh.",
                        local_computer_noun()
                    ),
                })
            }
            Err(GhTokenError::NotFound(_)) => GitHubCredentialResult::Missing(GitHubCredentialMissing {
                host: host.to_owned(),
                reason: GitHubCredentialMissingReason::MissingTool,
                message:
                    "Install GitHub CLI and run `gh auth login`, or set GH_TOKEN, so Aiden can read pull requests."
                        .to_owned(),
            }),
            Err(GhTokenError::Failed(_)) => GitHubCredentialResult::Missing(GitHubCredentialMissing {
                host: host.to_owned(),
                reason: GitHubCredentialMissingReason::Unauthenticated,
                message: format!(
                    "Run `gh auth login --hostname {host}` on this {}, or set GH_TOKEN, then refresh.",
                    local_computer_noun()
                ),
            }),
        }
    }
}

impl GitHubCredentialProvider for GitHubCredentialSource {
    fn resolve(&self, host: &str) -> GitHubCredentialResult {
        let now = self.clock.now_ms();
        let wait_pair = {
            let mut guard = lock_cache(&self.state);
            if let Some(entry) = guard.cache.get(host)
                && entry.expires_at > now
            {
                return entry.result.clone();
            }
            if let Some(pair) = guard.inflight.get(host) {
                Some(Arc::clone(pair))
            } else {
                let pair = Arc::new((Mutex::new(InflightState { done: false, result: None }), Condvar::new()));
                guard.inflight.insert(host.to_owned(), Arc::clone(&pair));
                None
            }
        };

        if let Some(pair) = wait_pair {
            let (lock, cvar) = &*pair;
            let mut st = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            while !st.done {
                st = cvar.wait(st).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if let Some(res) = st.result.clone() {
                return res;
            }
        }

        let result = self.read(host);
        let ttl = if result.is_ok() { TOKEN_TTL_MS } else { MISSING_TTL_MS };
        let expires_at = self.clock.now_ms() + ttl;
        let finished_pair = {
            let mut guard = lock_cache(&self.state);
            guard.cache.insert(host.to_owned(), CacheEntry { result: result.clone(), expires_at });
            guard.inflight.remove(host)
        };
        if let Some(pair) = finished_pair {
            let (lock, cvar) = &*pair;
            let mut st = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.done = true;
            st.result = Some(result.clone());
            cvar.notify_all();
        }
        result
    }

    fn invalidate(&self, host: &str, fingerprint: Option<&str>) {
        let mut guard = lock_cache(&self.state);
        let should_drop = match fingerprint {
            None => true,
            Some(fp) => matches!(
                guard.cache.get(host),
                Some(CacheEntry { result: GitHubCredentialResult::Ok(cred), .. }) if cred.fingerprint == fp
            ),
        };
        if should_drop {
            guard.cache.remove(host);
        }
    }
}

/// Simple fixed-token provider for tests and loopback fakes.
pub struct FixedCredentials {
    tokens: HashMap<String, String>,
}

impl FixedCredentials {
    pub fn new(tokens: HashMap<String, String>) -> Self {
        Self { tokens }
    }
}

impl GitHubCredentialProvider for FixedCredentials {
    fn resolve(&self, host: &str) -> GitHubCredentialResult {
        if let Some(token) = self.tokens.get(host) {
            GitHubCredentialResult::Ok(GitHubCredential {
                host: host.to_owned(),
                fingerprint: format!("{host}:{token}"),
                token: token.clone(),
                source: GitHubCredentialSourceKind::Environment,
            })
        } else {
            GitHubCredentialResult::Missing(GitHubCredentialMissing {
                host: host.to_owned(),
                reason: GitHubCredentialMissingReason::Unauthenticated,
                message: "Sign in.".to_owned(),
            })
        }
    }

    fn invalidate(&self, _host: &str, _fingerprint: Option<&str>) {}
}
