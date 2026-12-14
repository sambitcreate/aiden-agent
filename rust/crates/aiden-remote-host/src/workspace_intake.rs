//! Workspace intake: typed path inspection/creation, staged `git clone`, Git clone progress &
//! process-group runner, document-scoped IPC handlers, and Remote project-clone adapter
//! (`renderer/shared/workspace-intake.ts`, `main/services/workspace-intake.ts`,
//! `main/services/git-clone-runner.ts`, `main/handlers/workspace-intake.ts`, and
//! `main/services/aiden-remote-workspaces.ts` `mode: "clone"`).

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;

use crate::error::{HostError, HostResult};
use crate::peer_project_file_io::{assert_peer_project_root, capture_peer_project_root, create_peer_project_file};
use crate::util::BoxFut;
use crate::workspaces::{CloneFile, ConsumedSelection, WorkspaceClonePort, WorkspaceSelectionPort};

/// Maximum length of a typed workspace path (`WORKSPACE_PATH_MAX_LENGTH`).
pub const WORKSPACE_PATH_MAX_LENGTH: usize = 4_096;
/// Maximum length of a clone URL (`CLONE_URL_MAX_LENGTH`).
pub const CLONE_URL_MAX_LENGTH: usize = 2_048;
/// Owner marker inside a private clone staging directory.
pub const CLONE_OWNER_MARKER: &str = ".aiden-clone-owner";
/// Subdirectory inside the staging folder where Git clones before publish.
pub const CLONE_STAGING_REPO: &str = "repo";

const STDERR_TAIL_BYTES: usize = 16 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);
const KILL_GRACE: Duration = Duration::from_millis(150);

const GIT_ROUTING_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
];

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// Shared URL & clone-id validation (`renderer/shared/workspace-intake.ts`)
// ---------------------------------------------------------------------------

/// `workspaceCloneId`: bounded token (`^[A-Za-z0-9_-]{8,64}$`).
pub fn workspace_clone_id(value: Option<&str>) -> Result<String, String> {
    let Some(raw) = value else {
        return Err("Invalid clone identifier.".to_owned());
    };
    let valid =
        (8..=64).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid {
        return Err("Invalid clone identifier.".to_owned());
    }
    Ok(raw.to_owned())
}

fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && !host.ends_with('-')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn is_valid_repo_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && !name.starts_with('-')
        && !name.eq_ignore_ascii_case(".git")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn extract_repo_name(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }
    for seg in &segments {
        if *seg == "." || *seg == ".." || seg.starts_with('-') {
            return None;
        }
        if !seg.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'~' | b'+')) {
            return None;
        }
    }
    let last = *segments.last()?;
    let stripped = last.strip_suffix(".git").unwrap_or(last);
    if !is_valid_repo_name(stripped) {
        return None;
    }
    Some(stripped.to_owned())
}

/// Validates and normalizes a network clone URL (`parseCloneUrl`).
///
/// Accepts `https://`, `ssh://`, SCP `user@host:path`, and GitHub `owner/repo` shorthand.
/// Refuses local transports, option injection, embedded credentials, query/fragment, and `.git`.
pub fn parse_clone_url(input: Option<&str>) -> Result<(String, String), String> {
    parse_clone_url_with_options(input, false)
}

/// Variant allowing `file://` URLs only when explicitly enabled for local test fixtures.
pub fn parse_clone_url_with_options(input: Option<&str>, allow_file: bool) -> Result<(String, String), String> {
    let Some(raw_input) = input else {
        return Err("Enter a repository URL.".to_owned());
    };
    let raw = raw_input.trim();
    if raw.is_empty() {
        return Err("Enter a repository URL.".to_owned());
    }
    if raw.len() > CLONE_URL_MAX_LENGTH {
        return Err("That repository URL is too long.".to_owned());
    }
    if raw.starts_with('-') || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("Enter a valid HTTPS, SSH, or owner/repo Git URL.".to_owned());
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("ext::") || lower.starts_with("fd::") {
        return Err("That Git transport isn't supported.".to_owned());
    }
    if lower.starts_with("file://") {
        if !allow_file {
            return Err("Enter an HTTPS, SSH, or owner/repo Git URL.".to_owned());
        }
        let path = &raw["file://".len()..];
        let repo_name = extract_repo_name(path).ok_or_else(|| "Enter a valid repository URL.".to_owned())?;
        return Ok((raw.to_owned(), repo_name));
    }
    if lower.starts_with("https://") {
        let rest = &raw["https://".len()..];
        if rest.contains('?') || rest.contains('#') {
            return Err("Remove query or fragment parts from the repository URL.".to_owned());
        }
        let Some((authority, path)) = rest.split_once('/') else {
            return Err("Enter a full repository URL.".to_owned());
        };
        if authority.contains('@') {
            return Err("Remove embedded credentials from the repository URL.".to_owned());
        }
        let (host, port_suffix) = match authority.split_once(':') {
            Some((h, port)) => {
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("Enter a valid HTTPS repository URL.".to_owned());
                }
                (h, format!(":{port}"))
            }
            None => (authority, String::new()),
        };
        if !is_valid_host(host) {
            return Err("Enter a valid HTTPS repository URL.".to_owned());
        }
        let repo_name = extract_repo_name(path).ok_or_else(|| "Enter a valid repository URL.".to_owned())?;
        let normalized_url = format!("https://{}{port_suffix}/{path}", host.to_ascii_lowercase());
        return Ok((normalized_url, repo_name));
    }
    if lower.starts_with("ssh://") {
        let rest = &raw["ssh://".len()..];
        if rest.contains('?') || rest.contains('#') {
            return Err("Enter a valid SSH repository URL.".to_owned());
        }
        let Some((authority, path)) = rest.split_once('/') else {
            return Err("Enter a valid SSH repository URL.".to_owned());
        };
        let (user_prefix, hostport) = match authority.split_once('@') {
            Some((user, hp)) => {
                if user.is_empty()
                    || user.starts_with('-')
                    || !user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                {
                    return Err("Enter a valid SSH repository URL.".to_owned());
                }
                (format!("{user}@"), hp)
            }
            None => (String::new(), authority),
        };
        let (host, port_suffix) = match hostport.split_once(':') {
            Some((h, port)) => {
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("Enter a valid SSH repository URL.".to_owned());
                }
                (h, format!(":{port}"))
            }
            None => (hostport, String::new()),
        };
        if !is_valid_host(host) {
            return Err("Enter a valid SSH repository URL.".to_owned());
        }
        let repo_name = extract_repo_name(path).ok_or_else(|| "Enter a valid SSH repository URL.".to_owned())?;
        let normalized_url = format!("ssh://{user_prefix}{}{port_suffix}/{path}", host.to_ascii_lowercase());
        return Ok((normalized_url, repo_name));
    }
    if lower.contains("://") {
        return Err("Enter an HTTPS, SSH, or owner/repo Git URL.".to_owned());
    }
    // SCP-style: user@host:path
    if let Some((user_host, path)) = raw.split_once(':') {
        let Some((user, host)) = user_host.split_once('@') else {
            return Err("Enter an HTTPS, SSH, or owner/repo Git URL.".to_owned());
        };
        if user.is_empty()
            || user.starts_with('-')
            || !user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            || !is_valid_host(host)
            || path.starts_with('-')
            || path.starts_with('/')
        {
            return Err("Enter a valid SSH repository URL.".to_owned());
        }
        let repo_name = extract_repo_name(path).ok_or_else(|| "Enter a valid SSH repository URL.".to_owned())?;
        return Ok((raw.to_owned(), repo_name));
    }
    // GitHub shorthand: owner/repo[.git]
    let parts: Vec<&str> = raw.split('/').collect();
    if parts.len() == 2 {
        let owner = parts[0];
        let repo_raw = parts[1];
        let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
        let owner_ok = !owner.is_empty()
            && !owner.starts_with('-')
            && !owner.starts_with('.')
            && owner.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if owner_ok && is_valid_repo_name(repo) {
            return Ok((format!("https://github.com/{owner}/{repo}.git"), repo.to_owned()));
        }
    }
    Err("Enter an HTTPS, SSH, or owner/repo Git URL.".to_owned())
}

// ---------------------------------------------------------------------------
// Typed path parsing & redaction (`main/services/workspace-intake.ts`)
// ---------------------------------------------------------------------------

/// Lexically normalizes an absolute path without touching the filesystem.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::RootDir) | None) {
                    out.pop();
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

/// Normalizes a typed path (`parseWorkspacePathInput`).
pub fn parse_workspace_path_input(
    value: Option<&str>,
    home: &Path,
    relative_base: Option<&Path>,
) -> Result<PathBuf, (&'static str, &'static str)> {
    let Some(raw) = value else {
        return Err(("empty", "Enter a folder path."));
    };
    let typed = raw.trim();
    if typed.is_empty() {
        return Err(("empty", "Enter a folder path."));
    }
    if typed.len() > WORKSPACE_PATH_MAX_LENGTH {
        return Err(("too-long", "That path is too long."));
    }
    if typed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(("invalid-characters", "That path contains characters Aiden can't use."));
    }
    if typed == "~" {
        return Ok(normalize_lexical(home));
    }
    if let Some(rest) = typed.strip_prefix("~/") {
        return Ok(normalize_lexical(&home.join(rest)));
    }
    if typed.starts_with('~') {
        return Err(("unsupported-prefix", "Use ~/ for your home folder."));
    }
    if Path::new(typed).is_absolute() {
        return Ok(normalize_lexical(Path::new(typed)));
    }
    if typed == "." || typed == ".." || typed.starts_with("./") || typed.starts_with("../") {
        let Some(base) = relative_base.filter(|p| p.is_absolute()) else {
            return Err(("no-relative-base", "Relative paths need a workspace folder to start from."));
        };
        return Ok(normalize_lexical(&base.join(typed)));
    }
    Err(("unsupported-prefix", "Start the path with /, ~ or ."))
}

/// `~/projects` when present and a directory, otherwise `home`.
pub fn default_clone_base_directory(home: &Path) -> PathBuf {
    let projects = home.join("projects");
    if std::fs::metadata(&projects).is_ok_and(|m| m.is_dir()) { projects } else { home.to_path_buf() }
}

/// Redacts embedded credentials (`scheme://user:pass@host` -> `scheme://***@host`).
fn redact_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("://") {
        let after_scheme = idx + 3;
        out.push_str(&rest[..after_scheme]);
        rest = &rest[after_scheme..];
        let end =
            rest.find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '/' | '?' | '#')).unwrap_or(rest.len());
        let authority = &rest[..end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***");
            out.push_str(&authority[at..]);
        } else {
            out.push_str(authority);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn is_progress_pct_line(line: &str) -> bool {
    let s = line.strip_prefix("remote: ").unwrap_or(line);
    let Some((prefix, rest)) = s.split_once(':') else {
        return false;
    };
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_alphabetic() || b == b' ') {
        return false;
    }
    let after = rest.trim_start();
    let digits_len = after.bytes().take_while(|b| b.is_ascii_digit()).count();
    (1..=3).contains(&digits_len) && after.as_bytes().get(digits_len) == Some(&b'%')
}

/// Redacts and shortens Git's last stderr line (`cloneFailureDetail`).
pub fn clone_failure_detail(stderr_tail: &str, home: &str) -> Option<String> {
    let last =
        stderr_tail.split(['\r', '\n']).map(str::trim).rfind(|line| !line.is_empty() && !is_progress_pct_line(line))?;
    let without_home = if !home.is_empty() { last.replace(home, "~") } else { last.to_owned() };
    let redacted = redact_url_credentials(&without_home);
    Some(redacted.chars().take(300).collect())
}

/// Maps Git's stderr to a typed failure code and short user-facing reason (`classifyCloneFailure`).
pub fn classify_clone_failure(stderr_tail: &str) -> (&'static str, &'static str) {
    let lower = stderr_tail.to_ascii_lowercase();
    if lower.contains("host key verification failed") || lower.contains("remote host identification has changed") {
        ("host-key", "The host's SSH key isn't trusted yet. Connect to it once from Terminal, then try again.")
    } else if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("terminal prompts disabled")
        || lower.contains("permission denied (")
        || lower.contains("http 401")
        || lower.contains("http 403")
        || lower.contains("returned error: 401")
        || lower.contains("returned error: 403")
    {
        ("auth-failed", "Git couldn't sign in. Check your Git credentials or SSH key for that host.")
    } else if lower.contains("repository not found")
        || lower.contains("not found")
        || lower.contains("does not appear to be a git repository")
        || lower.contains("http 404")
        || lower.contains("returned error: 404")
    {
        ("not-found", "That repository wasn't found, or you don't have access to it.")
    } else if lower.contains("could not resolve host")
        || lower.contains("could not resolve hostname")
        || lower.contains("connection refused")
        || lower.contains("connection timed out")
        || lower.contains("network is unreachable")
        || lower.contains("operation timed out")
        || lower.contains("unable to access")
        || lower.contains("failed to connect")
    {
        ("network", "Git couldn't reach that host. Check the URL and your connection.")
    } else {
        ("failed", "Git couldn't clone that repository.")
    }
}

// ---------------------------------------------------------------------------
// Git clone runner (`main/services/git-clone-runner.ts`)
// ---------------------------------------------------------------------------

/// One parsed `git clone --progress` update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCloneProgress {
    pub phase: String,
    pub percent: Option<u8>,
}

/// Parses one `git clone --progress` stderr line (`parseGitCloneProgress`).
pub fn parse_git_clone_progress(line: &str) -> Option<GitCloneProgress> {
    let text = line.trim();
    let text = text.strip_prefix("remote:").map_or(text, str::trim);
    if text.starts_with("Cloning into ") {
        return Some(GitCloneProgress { phase: "Cloning".to_owned(), percent: None });
    }
    let (prefix, rest) = text.split_once(':')?;
    if prefix.is_empty()
        || !prefix.as_bytes()[0].is_ascii_alphabetic()
        || !prefix.bytes().all(|b| b.is_ascii_alphabetic() || b == b' ')
    {
        return None;
    }
    let after = rest.trim_start();
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let remainder = &after[digits.len()..];
    if remainder.starts_with('%') && digits.len() <= 3 {
        let pct = digits.parse::<u16>().ok()?.min(100) as u8;
        return Some(GitCloneProgress { phase: prefix.trim_end().to_owned(), percent: Some(pct) });
    }
    Some(GitCloneProgress { phase: prefix.trim_end().to_owned(), percent: None })
}

/// Builds `git clone` arguments with hooks disabled and unsafe transports blocked (`gitCloneArguments`).
pub fn git_clone_arguments(url: &str, destination: &str, extra_config: &[(String, String)]) -> Vec<String> {
    let dev_null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut args = Vec::with_capacity(14 + extra_config.len() * 2);
    for (k, v) in [
        ("core.hooksPath", dev_null),
        ("protocol.ext.allow", "never"),
        ("protocol.fd.allow", "never"),
        ("protocol.file.allow", "never"),
    ] {
        args.push("-c".to_owned());
        args.push(format!("{k}={v}"));
    }
    for (k, v) in extra_config {
        args.push("-c".to_owned());
        args.push(format!("{k}={v}"));
    }
    args.push("clone".to_owned());
    args.push("--progress".to_owned());
    args.push("--".to_owned());
    args.push(url.to_owned());
    args.push(destination.to_owned());
    args
}

/// Cooperative cancellation signal for a clone operation.
#[derive(Clone, Default)]
pub struct IntakeCancel {
    aborted: Arc<AtomicBool>,
}

impl IntakeCancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
    }
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }
}

/// Request handed to a [`GitCloneRunner`].
pub struct GitCloneRequest {
    pub url: String,
    pub destination: PathBuf,
    pub cwd: PathBuf,
    pub signal: IntakeCancel,
    pub on_progress: Arc<dyn Fn(GitCloneProgress) + Send + Sync>,
}

/// Outcome returned by a [`GitCloneRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitCloneOutcome {
    Ok,
    Err { reason: GitCloneErrorReason, stderr_tail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitCloneErrorReason {
    Cancelled,
    Timeout,
    SpawnFailed,
    Exit,
}

/// Options for [`create_git_clone_runner`].
#[derive(Clone)]
pub struct GitCloneRunnerOptions {
    pub git_binary: Option<String>,
    pub timeout: Duration,
    pub extra_config: Vec<(String, String)>,
}

impl Default for GitCloneRunnerOptions {
    fn default() -> Self {
        Self { git_binary: None, timeout: Duration::from_secs(3600), extra_config: Vec::new() }
    }
}

/// Async clone runner function type.
pub type GitCloneRunnerFn = Arc<dyn Fn(GitCloneRequest) -> BoxFut<'static, GitCloneOutcome> + Send + Sync>;

fn clone_environment() -> Vec<(String, String)> {
    let mut env: HashMap<String, String> =
        EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    for key in GIT_ROUTING_ENV {
        env.remove(*key);
    }
    env.remove("GIT_CONFIG_COUNT");
    env.remove("GIT_CONFIG_PARAMETERS");
    let config_keys: Vec<String> = env
        .keys()
        .filter(|k| {
            k.strip_prefix("GIT_CONFIG_KEY_")
                .or_else(|| k.strip_prefix("GIT_CONFIG_VALUE_"))
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        })
        .cloned()
        .collect();
    for key in config_keys {
        env.remove(&key);
    }
    env.insert("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned());
    env.insert("LANG".to_owned(), "C".to_owned());
    env.insert("LC_ALL".to_owned(), "C".to_owned());
    env.into_iter().collect()
}

/// Stops Git and every helper in its process group, waiting until the entire process group is gone.
pub(crate) async fn terminate_process_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        let pid_str = pid.to_string();
        let send_sig = |sig: &str| {
            drop(
                Command::new("/bin/sh")
                    .args(["-c", &format!("kill -{sig} -\"$1\" 2>/dev/null"), "sh", pid_str.as_str()])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status(),
            );
        };
        let group_alive = || {
            Command::new("/bin/sh")
                .args(["-c", "kill -0 -\"$1\" 2>/dev/null", "sh", pid_str.as_str()])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        let clock = SystemClock::new();
        send_sig("TERM");
        let grace_deadline = clock.monotonic() + KILL_GRACE;
        while clock.monotonic() < grace_deadline {
            drop(child.try_wait());
            if !group_alive() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        send_sig("KILL");
        drop(child.kill());
        drop(child.wait());
        let kill_deadline = clock.monotonic() + Duration::from_secs(2);
        while clock.monotonic() < kill_deadline && group_alive() {
            send_sig("KILL");
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
    #[cfg(not(unix))]
    {
        drop(child.kill());
        drop(child.wait());
    }
}

/// Creates a real `git clone --progress` runner (`createGitCloneRunner`).
pub fn create_git_clone_runner(options: GitCloneRunnerOptions) -> GitCloneRunnerFn {
    Arc::new(move |request: GitCloneRequest| {
        let options = options.clone();
        Box::pin(async move { run_git_clone_async(request, &options).await })
    })
}

async fn run_git_clone_async(request: GitCloneRequest, options: &GitCloneRunnerOptions) -> GitCloneOutcome {
    if request.signal.is_aborted() {
        return GitCloneOutcome::Err { reason: GitCloneErrorReason::Cancelled, stderr_tail: String::new() };
    }
    let binary = options.git_binary.as_deref().unwrap_or("git");
    let args = git_clone_arguments(&request.url, &request.destination.to_string_lossy(), &options.extra_config);
    let mut cmd = Command::new(binary);
    cmd.args(&args)
        .current_dir(&request.cwd)
        .env_clear()
        .envs(clone_environment())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return GitCloneOutcome::Err { reason: GitCloneErrorReason::SpawnFailed, stderr_tail: err.to_string() };
        }
    };

    let tail = Arc::new(Mutex::new(String::new()));
    let stderr_handle = child.stderr.take().map(|mut stderr| {
        let tail = Arc::clone(&tail);
        let on_progress = Arc::clone(&request.on_progress);
        std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            let mut pending = String::new();
            let mut last_phase: Option<String> = None;
            let mut last_percent: Option<u8> = None;
            let mut last_emit: Option<Duration> = None;
            let clock = SystemClock::new();
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let chunk = String::from_utf8_lossy(&buf[..n]);
                {
                    let mut t = lock(&tail);
                    t.push_str(&chunk);
                    if t.len() > STDERR_TAIL_BYTES {
                        let drop_at = t.len() - STDERR_TAIL_BYTES;
                        let boundary = t.ceil_char_boundary(drop_at);
                        t.drain(..boundary);
                    }
                }
                pending.push_str(&chunk);
                if pending.len() > STDERR_TAIL_BYTES {
                    let drop_at = pending.len() - STDERR_TAIL_BYTES;
                    let boundary = pending.ceil_char_boundary(drop_at);
                    pending.drain(..boundary);
                }
                while let Some(pos) = pending.find(['\r', '\n']) {
                    let line = pending[..pos].to_owned();
                    pending.drain(..=pos);
                    if line.is_empty() {
                        continue;
                    }
                    if let Some(progress) = parse_git_clone_progress(&line) {
                        let now = clock.monotonic();
                        let phase_changed = last_phase.as_deref() != Some(progress.phase.as_str());
                        let finished = progress.percent == Some(100) && last_percent != Some(100);
                        let throttled = !phase_changed
                            && !finished
                            && (progress.percent == last_percent
                                || last_emit.is_some_and(|t| now.saturating_sub(t) < PROGRESS_INTERVAL));
                        if !throttled {
                            last_phase = Some(progress.phase.clone());
                            last_percent = progress.percent;
                            last_emit = Some(now);
                            (on_progress)(progress);
                        }
                    }
                }
            }
        })
    });

    let clock = SystemClock::new();
    let started = clock.monotonic();
    let termination = loop {
        if request.signal.is_aborted() {
            terminate_process_group(&mut child).await;
            break Some(GitCloneErrorReason::Cancelled);
        }
        if clock.monotonic().saturating_sub(started) >= options.timeout {
            terminate_process_group(&mut child).await;
            break Some(GitCloneErrorReason::Timeout);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    break None;
                } else {
                    break Some(GitCloneErrorReason::Exit);
                }
            }
            Ok(None) => {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            Err(_) => {
                terminate_process_group(&mut child).await;
                break Some(GitCloneErrorReason::Exit);
            }
        }
    };

    if let Some(h) = stderr_handle {
        drop(h.join());
    }
    let stderr_tail = lock(&tail).clone();
    match termination {
        None => GitCloneOutcome::Ok,
        Some(reason) => GitCloneOutcome::Err { reason, stderr_tail },
    }
}

// ---------------------------------------------------------------------------
// Workspace intake service (`main/services/workspace-intake.ts`)
// ---------------------------------------------------------------------------

/// Filesystem identity of a directory (`canonicalPath`, `dev`, `ino`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderIdentity {
    pub canonical_path: String,
    pub filesystem_device: Option<String>,
    pub filesystem_inode: Option<String>,
}

/// Callback checking that a workspace folder's identity has not changed before persistence.
pub type AssertFolderCurrentFn = Arc<dyn Fn(FolderIdentity) -> BoxFut<'static, Result<(), String>> + Send + Sync>;

/// Result of `WorkspaceIntakeService::inspect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspacePathInspection {
    Folder { path: String, is_git_repo: bool },
    ExistingWorkspace { workspace_id: String, path: String },
    Creatable { path: String },
    Invalid { code: String, reason: String },
}

/// Result of `WorkspaceIntakeService::open`.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkspaceOpenResult {
    Ok { workspace: Object, created: bool, existing: bool },
    Err { code: String, reason: String },
}

/// Result of `WorkspaceIntakeService::preview_clone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceClonePreview {
    Ok { url: String, repo_name: String, destination: String },
    Err { code: String, reason: String },
}

/// Progress event emitted during clone (`WorkspaceCloneProgress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceCloneProgress {
    pub clone_id: String,
    pub phase: String,
    pub percent: Option<u8>,
}

/// Result of `WorkspaceIntakeService::clone`.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkspaceCloneResult {
    Ok { workspace: Object, destination: String },
    Err { code: String, reason: String, detail: Option<String>, destination: Option<String> },
}

/// Input to `WorkspaceIntakeService::clone`.
#[derive(Debug, Clone)]
pub struct CloneRequestInput {
    pub url: Option<String>,
    pub destination: Option<String>,
}

/// Lifecycle hook called just before a cloned repository is published.
pub type BeforePublishHook = Arc<dyn Fn(PathBuf) -> BoxFut<'static, Result<(), HostError>> + Send + Sync>;

/// Lifecycle hook called just before the workspace record is registered.
pub type BeforeRegisterHook = Arc<dyn Fn() -> BoxFut<'static, Result<(), HostError>> + Send + Sync>;

/// Structured logger hook for workspace intake errors.
pub type IntakeErrorLogFn = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

/// Per-clone options & lifecycle hooks.
pub struct CloneRunOptions {
    pub clone_id: String,
    pub signal: IntakeCancel,
    pub on_progress: Arc<dyn Fn(WorkspaceCloneProgress) + Send + Sync>,
    pub before_publish: Option<BeforePublishHook>,
    pub before_register: Option<BeforeRegisterHook>,
    pub assert_current: Option<AssertFolderCurrentFn>,
}

/// Store seam used by [`WorkspaceIntakeService`].
pub trait WorkspaceIntakeStore: Send + Sync {
    fn list_workspaces(&self) -> BoxFut<'_, Result<Vec<Object>, String>>;
    fn get_workspace(&self, id: &str) -> BoxFut<'_, Result<Option<Object>, String>>;
    fn create_from_folder(
        &self,
        folder_path: &str,
        assert_current: Option<AssertFolderCurrentFn>,
    ) -> BoxFut<'_, Result<Object, String>>;
}

/// Dependencies for [`WorkspaceIntakeService`].
pub struct WorkspaceIntakeDeps {
    pub home: PathBuf,
    pub store: Arc<dyn WorkspaceIntakeStore>,
    pub run_clone: GitCloneRunnerFn,
    pub log_error: IntakeErrorLogFn,
    pub case_insensitive_paths: bool,
    pub allow_file_clone: bool,
}

impl WorkspaceIntakeDeps {
    pub fn with_defaults(home: PathBuf, store: Arc<dyn WorkspaceIntakeStore>, run_clone: GitCloneRunnerFn) -> Self {
        Self {
            home,
            store,
            run_clone,
            log_error: Arc::new(|_, _, _| {}),
            case_insensitive_paths: cfg!(any(target_os = "macos", target_os = "windows")),
            allow_file_clone: false,
        }
    }
}

/// Core workspace intake service (`createWorkspaceIntakeService`).
pub struct WorkspaceIntakeService {
    deps: WorkspaceIntakeDeps,
    active_destinations: Mutex<HashSet<String>>,
    token_counter: Mutex<u64>,
}

fn io_access_failure(err: &std::io::Error, subject: &str) -> WorkspacePathInspection {
    match err.kind() {
        std::io::ErrorKind::PermissionDenied => WorkspacePathInspection::Invalid {
            code: "permission-denied".to_owned(),
            reason: if subject == "path" {
                "Aiden can't access that folder.".to_owned()
            } else {
                "Aiden can't access the parent folder.".to_owned()
            },
        },
        _ => {
            #[cfg(unix)]
            if let Some(code) = err.raw_os_error() {
                if code == 20 {
                    // ENOTDIR on macOS/Linux
                    return WorkspacePathInspection::Invalid {
                        code: "parent-not-a-folder".to_owned(),
                        reason: "Part of that path is a file, not a folder.".to_owned(),
                    };
                }
                if code == 63 || code == 36 {
                    // ENAMETOOLONG on macOS (63) / Linux (36)
                    return WorkspacePathInspection::Invalid {
                        code: "too-long".to_owned(),
                        reason: "That path is too long.".to_owned(),
                    };
                }
            }
            WorkspacePathInspection::Invalid {
                code: "unreadable".to_owned(),
                reason: "Aiden couldn't read that path.".to_owned(),
            }
        }
    }
}

fn folder_identity(path: &Path) -> Result<FolderIdentity, String> {
    let canonical = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&canonical).map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Err("The workspace folder changed.".to_owned());
    }
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (Some(meta.dev().to_string()), Some(meta.ino().to_string()))
    };
    #[cfg(not(unix))]
    let (dev, ino) = (None, None);
    Ok(FolderIdentity {
        canonical_path: canonical.to_string_lossy().into_owned(),
        filesystem_device: dev,
        filesystem_inode: ino,
    })
}

fn check_clone_destination(destination: &Path) -> Result<bool, WorkspaceCloneResult> {
    let fail = |code: &str, reason: &str| WorkspaceCloneResult::Err {
        code: code.to_owned(),
        reason: reason.to_owned(),
        detail: None,
        destination: None,
    };
    let meta = match std::fs::symlink_metadata(destination) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(fail("invalid-destination", "Aiden can't read the destination folder.")),
    };
    if meta.file_type().is_symlink() {
        return Err(fail("invalid-destination", "The destination is a link. Choose a real folder."));
    }
    if !meta.is_dir() {
        return Err(fail("destination-exists", "The destination folder already exists and isn't empty."));
    }
    let mut entries = std::fs::read_dir(destination)
        .map_err(|_| fail("invalid-destination", "Aiden can't read the destination folder."))?;
    if entries.next().is_some() {
        return Err(fail("destination-exists", "The destination folder already exists and isn't empty."));
    }
    Ok(true)
}

impl WorkspaceIntakeService {
    pub fn new(deps: WorkspaceIntakeDeps) -> Self {
        Self { deps, active_destinations: Mutex::default(), token_counter: Mutex::new(0) }
    }

    fn next_token(&self) -> String {
        let mut c = lock(&self.token_counter);
        *c += 1;
        format!("tok-{}-{:08x}", std::process::id(), *c)
    }

    async fn relative_base(&self, workspace_id: Option<&str>) -> Option<PathBuf> {
        let id = workspace_id?;
        let ws = self.deps.store.get_workspace(id).await.ok()??;
        ws.get("folderPath").and_then(Value::as_str).map(PathBuf::from)
    }

    async fn registered_at(&self, canonical_path: &str) -> Option<Object> {
        let list = self.deps.store.list_workspaces().await.ok()?;
        list.into_iter().find(|w| w.get("folderPath").and_then(Value::as_str) == Some(canonical_path))
    }

    async fn inspect_resolved(&self, target: &Path) -> WorkspacePathInspection {
        let target_str = target.to_string_lossy().into_owned();
        match std::fs::metadata(target) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let Some(parent) = target.parent() else {
                    return WorkspacePathInspection::Invalid {
                        code: "parent-missing".to_owned(),
                        reason: "The parent folder doesn't exist.".to_owned(),
                    };
                };
                match std::fs::metadata(parent) {
                    Ok(m) if m.is_dir() => WorkspacePathInspection::Creatable { path: target_str },
                    Ok(_) => WorkspacePathInspection::Invalid {
                        code: "parent-not-a-folder".to_owned(),
                        reason: "The parent is a file, not a folder.".to_owned(),
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => WorkspacePathInspection::Invalid {
                        code: "parent-missing".to_owned(),
                        reason: "The parent folder doesn't exist.".to_owned(),
                    },
                    Err(e) => io_access_failure(&e, "parent"),
                }
            }
            Err(err) => io_access_failure(&err, "path"),
            Ok(meta) if !meta.is_dir() => WorkspacePathInspection::Invalid {
                code: "not-a-folder".to_owned(),
                reason: "That path is a file, not a folder.".to_owned(),
            },
            Ok(_) => {
                let canonical = match std::fs::canonicalize(target) {
                    Ok(c) => c.to_string_lossy().into_owned(),
                    Err(err) => return io_access_failure(&err, "path"),
                };
                if let Some(existing) = self.registered_at(&canonical).await {
                    let id = existing.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                    return WorkspacePathInspection::ExistingWorkspace { workspace_id: id, path: target_str };
                }
                let is_git_repo = std::fs::metadata(target.join(".git")).is_ok();
                WorkspacePathInspection::Folder { path: target_str, is_git_repo }
            }
        }
    }

    /// Read-only inspection of a typed workspace path (`service.inspect`).
    pub async fn inspect(
        &self,
        input: Option<&str>,
        relative_to_workspace_id: Option<&str>,
    ) -> WorkspacePathInspection {
        let base = self.relative_base(relative_to_workspace_id).await;
        let parsed = parse_workspace_path_input(input, &self.deps.home, base.as_deref());
        match parsed {
            Ok(path) => self.inspect_resolved(&path).await,
            Err((code, reason)) => {
                WorkspacePathInspection::Invalid { code: code.to_owned(), reason: reason.to_owned() }
            }
        }
    }

    async fn register(
        &self,
        folder_path: &str,
        assert_current: Option<AssertFolderCurrentFn>,
    ) -> Result<(Object, bool), String> {
        match self.deps.store.create_from_folder(folder_path, assert_current.clone()).await {
            Ok(ws) => Ok((ws, false)),
            Err(error) => {
                if let Ok(canonical) = std::fs::canonicalize(folder_path) {
                    let canonical_str = canonical.to_string_lossy().into_owned();
                    if let Some(existing) = self.registered_at(&canonical_str).await {
                        if let Some(guard) = assert_current {
                            let id = folder_identity(Path::new(folder_path))?;
                            let current_path = id.canonical_path.clone();
                            guard(id).await?;
                            if existing.get("folderPath").and_then(Value::as_str) != Some(current_path.as_str()) {
                                return Err("The workspace folder changed.".to_owned());
                            }
                        }
                        return Ok((existing, true));
                    }
                }
                Err(if error.is_empty() { "Aiden couldn't add that folder.".to_owned() } else { error })
            }
        }
    }

    /// Opens an existing folder or creates one final folder when `create == true` (`service.open`).
    pub async fn open(
        &self,
        input: Option<&str>,
        create: bool,
        relative_to_workspace_id: Option<&str>,
    ) -> WorkspaceOpenResult {
        match self.inspect(input, relative_to_workspace_id).await {
            WorkspacePathInspection::Invalid { code, reason } => WorkspaceOpenResult::Err { code, reason },
            WorkspacePathInspection::ExistingWorkspace { workspace_id, path } => {
                if let Ok(Some(ws)) = self.deps.store.get_workspace(&workspace_id).await {
                    return WorkspaceOpenResult::Ok { workspace: ws, created: false, existing: true };
                }
                match self.register(&path, None).await {
                    Ok((workspace, existing)) => WorkspaceOpenResult::Ok { workspace, created: false, existing },
                    Err(reason) => WorkspaceOpenResult::Err { code: "register-failed".to_owned(), reason },
                }
            }
            WorkspacePathInspection::Folder { path, .. } => match self.register(&path, None).await {
                Ok((workspace, existing)) => WorkspaceOpenResult::Ok { workspace, created: false, existing },
                Err(reason) => WorkspaceOpenResult::Err { code: "register-failed".to_owned(), reason },
            },
            WorkspacePathInspection::Creatable { path } => {
                if !create {
                    return WorkspaceOpenResult::Err {
                        code: "missing".to_owned(),
                        reason: "That folder doesn't exist yet.".to_owned(),
                    };
                }
                let mut created = true;
                if let Err(err) = std::fs::create_dir(&path) {
                    if err.kind() == std::io::ErrorKind::AlreadyExists {
                        created = false;
                    } else {
                        let reason = if err.kind() == std::io::ErrorKind::PermissionDenied {
                            "Aiden doesn't have permission to create a folder there."
                        } else {
                            "Aiden couldn't create that folder."
                        };
                        return WorkspaceOpenResult::Err {
                            code: "create-failed".to_owned(),
                            reason: reason.to_owned(),
                        };
                    }
                }
                match self.register(&path, None).await {
                    Ok((workspace, existing)) => WorkspaceOpenResult::Ok { workspace, created, existing },
                    Err(reason) => {
                        if created {
                            drop(std::fs::remove_dir(&path));
                        }
                        WorkspaceOpenResult::Err { code: "register-failed".to_owned(), reason }
                    }
                }
            }
        }
    }

    /// Previews a clone URL and default destination without touching disk (`service.previewClone`).
    pub fn preview_clone(&self, url: Option<&str>) -> WorkspaceClonePreview {
        match parse_clone_url_with_options(url, self.deps.allow_file_clone) {
            Ok((normalized, repo_name)) => {
                let dest = default_clone_base_directory(&self.deps.home).join(&repo_name);
                WorkspaceClonePreview::Ok {
                    url: normalized,
                    repo_name,
                    destination: dest.to_string_lossy().into_owned(),
                }
            }
            Err(reason) => WorkspaceClonePreview::Err { code: "invalid-url".to_owned(), reason },
        }
    }

    fn destination_key(&self, destination: &Path) -> Result<String, ()> {
        let name = destination.file_name().ok_or(())?.to_string_lossy();
        let parent = destination.parent().ok_or(())?;
        let canonical_parent = std::fs::canonicalize(parent).map_err(|_| ())?;
        let folded = if self.deps.case_insensitive_paths { name.to_ascii_lowercase() } else { name.into_owned() };
        Ok(canonical_parent.join(folded).to_string_lossy().into_owned())
    }

    fn create_staging(&self, parent: &Path) -> Result<(PathBuf, String), String> {
        let token = self.next_token();
        let staging = parent.join(format!(".aiden-clone-{token}"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            std::fs::DirBuilder::new().mode(0o700).create(&staging).map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&staging).map_err(|e| e.to_string())?;
        let marker = staging.join(CLONE_OWNER_MARKER);
        let write_res = (|| -> std::io::Result<()> {
            use std::io::Write as _;
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600);
            }
            let mut file = opts.open(&marker)?;
            file.write_all(token.as_bytes())
        })();
        if let Err(err) = write_res {
            drop(std::fs::remove_dir(&staging));
            return Err(err.to_string());
        }
        Ok((staging, token))
    }

    fn remove_staging(&self, staging: &Path, token: &str) {
        let marker = staging.join(CLONE_OWNER_MARKER);
        let verified = (|| -> Result<(), String> {
            let folder = std::fs::symlink_metadata(staging).map_err(|e| e.to_string())?;
            let marker_meta = std::fs::symlink_metadata(&marker).map_err(|e| e.to_string())?;
            if folder.file_type().is_symlink()
                || !folder.is_dir()
                || marker_meta.file_type().is_symlink()
                || !marker_meta.is_file()
                || std::fs::read_to_string(&marker).map_err(|e| e.to_string())? != token
            {
                return Err("The clone staging folder no longer carries Aiden's owner marker.".to_owned());
            }
            Ok(())
        })();
        if let Err(err) = verified {
            (self.deps.log_error)("workspace", "Left a clone staging folder Aiden could not verify as its own.", &err);
            return;
        }
        if let Err(err) = std::fs::remove_dir_all(staging) {
            (self.deps.log_error)("workspace", "Could not remove a clone staging folder.", &err.to_string());
        }
    }

    fn publish_clone(&self, staging: &Path, destination: &Path) -> Option<WorkspaceCloneResult> {
        let appeared = WorkspaceCloneResult::Err {
            code: "destination-exists".to_owned(),
            reason: "Something appeared in the destination folder during the clone, so the clone was discarded."
                .to_owned(),
            detail: None,
            destination: None,
        };
        match check_clone_destination(destination) {
            Ok(true) => {
                if std::fs::remove_dir(destination).is_err() {
                    return Some(appeared);
                }
            }
            Ok(false) => {}
            Err(_) => return Some(appeared),
        }
        if std::fs::rename(staging.join(CLONE_STAGING_REPO), destination).is_err() {
            return Some(appeared);
        }
        None
    }

    /// Runs a staged clone, publishes it atomically, and registers the workspace (`service.clone`).
    pub async fn clone_repo(
        &self,
        input: CloneRequestInput,
        options: CloneRunOptions,
    ) -> Result<WorkspaceCloneResult, HostError> {
        let fail = |code: &str, reason: String, detail: Option<String>, destination: Option<String>| {
            Ok(WorkspaceCloneResult::Err { code: code.to_owned(), reason, detail, destination })
        };
        let (url, repo_name) = match parse_clone_url_with_options(input.url.as_deref(), self.deps.allow_file_clone) {
            Ok(pair) => pair,
            Err(reason) => return fail("invalid-url", reason, None, None),
        };
        let destination = match input.destination.as_deref().filter(|s| !s.is_empty()) {
            None => default_clone_base_directory(&self.deps.home).join(&repo_name),
            Some(raw) => match parse_workspace_path_input(Some(raw), &self.deps.home, None) {
                Ok(p) => p,
                Err((_, reason)) => return fail("invalid-destination", reason.to_owned(), None, None),
            },
        };
        if destination.parent().is_none() {
            return fail("invalid-destination", "Choose a folder for the repository.".to_owned(), None, None);
        }
        if destination.components().any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case(".git")) {
            return fail("invalid-destination", "Choose a folder that isn't named .git.".to_owned(), None, None);
        }
        if let WorkspacePathInspection::Invalid { reason, .. } = self.inspect_resolved(&destination).await {
            return fail("invalid-destination", reason, None, None);
        }
        if let Err(err) = check_clone_destination(&destination) {
            return Ok(err);
        }
        let Ok(key) = self.destination_key(&destination) else {
            return fail(
                "invalid-destination",
                "Aiden can't read the folder that would contain the repository.".to_owned(),
                None,
                None,
            );
        };
        if !lock(&self.active_destinations).insert(key.clone()) {
            return fail("busy", "A clone into that folder is already running.".to_owned(), None, None);
        }

        struct ActiveGuard<'a> {
            set: &'a Mutex<HashSet<String>>,
            key: String,
        }
        impl Drop for ActiveGuard<'_> {
            fn drop(&mut self) {
                lock(self.set).remove(&self.key);
            }
        }
        let _active_guard = ActiveGuard { set: &self.active_destinations, key };

        let parent = destination.parent().unwrap_or(&self.deps.home);
        let Ok((staging, token)) = self.create_staging(parent) else {
            return fail(
                "invalid-destination",
                "Aiden couldn't create a folder for the clone there.".to_owned(),
                None,
                None,
            );
        };

        let staged_repo = staging.join(CLONE_STAGING_REPO);
        let stage_result: Result<Option<WorkspaceCloneResult>, HostError> = async {
            if options.signal.is_aborted() {
                return Ok(Some(WorkspaceCloneResult::Err {
                    code: "cancelled".to_owned(),
                    reason: "Clone cancelled.".to_owned(),
                    detail: None,
                    destination: None,
                }));
            }
            let clone_id = options.clone_id.clone();
            let progress_cb = Arc::clone(&options.on_progress);
            let outcome = (self.deps.run_clone)(GitCloneRequest {
                url: url.clone(),
                destination: staged_repo.clone(),
                cwd: staging.clone(),
                signal: options.signal.clone(),
                on_progress: Arc::new(move |p| {
                    (progress_cb)(WorkspaceCloneProgress {
                        clone_id: clone_id.clone(),
                        phase: p.phase,
                        percent: p.percent,
                    });
                }),
            })
            .await;

            if let GitCloneOutcome::Err { reason, stderr_tail } = outcome {
                let err = match reason {
                    GitCloneErrorReason::Cancelled => WorkspaceCloneResult::Err {
                        code: "cancelled".to_owned(),
                        reason: "Clone cancelled.".to_owned(),
                        detail: None,
                        destination: None,
                    },
                    GitCloneErrorReason::Timeout => WorkspaceCloneResult::Err {
                        code: "timeout".to_owned(),
                        reason: "The clone took too long and was stopped.".to_owned(),
                        detail: None,
                        destination: None,
                    },
                    GitCloneErrorReason::SpawnFailed => WorkspaceCloneResult::Err {
                        code: "git-unavailable".to_owned(),
                        reason: "Aiden couldn't run Git. Install Git and try again.".to_owned(),
                        detail: clone_failure_detail(&stderr_tail, &self.deps.home.to_string_lossy()),
                        destination: None,
                    },
                    GitCloneErrorReason::Exit => {
                        let (code, msg) = classify_clone_failure(&stderr_tail);
                        WorkspaceCloneResult::Err {
                            code: code.to_owned(),
                            reason: msg.to_owned(),
                            detail: clone_failure_detail(&stderr_tail, &self.deps.home.to_string_lossy()),
                            destination: None,
                        }
                    }
                };
                return Ok(Some(err));
            }
            if let Some(before_publish) = &options.before_publish {
                before_publish(staged_repo.clone()).await?;
            }
            if options.signal.is_aborted() {
                return Ok(Some(WorkspaceCloneResult::Err {
                    code: "cancelled".to_owned(),
                    reason: "Clone cancelled.".to_owned(),
                    detail: None,
                    destination: None,
                }));
            }
            Ok(self.publish_clone(&staging, &destination))
        }
        .await;

        self.remove_staging(&staging, &token);

        match stage_result {
            Err(host_err) => return Err(host_err),
            Ok(Some(failure)) => return Ok(failure),
            Ok(None) => {}
        }

        if let Some(before_register) = &options.before_register {
            before_register().await?;
        }
        let dest_str = destination.to_string_lossy().into_owned();
        match self.register(&dest_str, options.assert_current).await {
            Ok((workspace, _)) => Ok(WorkspaceCloneResult::Ok { workspace, destination: dest_str }),
            Err(reason) => fail(
                "register-failed",
                format!("The repository was cloned, but Aiden couldn't add it as a workspace: {reason}"),
                None,
                Some(dest_str),
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// Remote clone adapter (`main/services/aiden-remote-workspaces.ts` `mode: "clone"`)
// ---------------------------------------------------------------------------

fn assert_root_identity(expected: &FolderIdentity) -> Result<(), HostError> {
    let actual = folder_identity(Path::new(&expected.canonical_path)).map_err(|_| {
        HostError::service(
            ErrorCode::InvalidRequest,
            "The cloned project folder changed before Aiden could finish.",
            400,
        )
    })?;
    if actual != *expected {
        return Err(HostError::service(
            ErrorCode::InvalidRequest,
            "The cloned project folder changed before Aiden could finish.",
            400,
        ));
    }
    Ok(())
}

fn check_git_ignores_env_file(repo: &Path, file_name: &str) -> bool {
    for ignore_case in ["false", "true"] {
        let status = Command::new("git")
            .args([
                "-c",
                "core.excludesFile=/dev/null",
                "-c",
                &format!("core.ignoreCase={ignore_case}"),
                "check-ignore",
                "-q",
                "--",
                file_name,
            ])
            .current_dir(repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            return false;
        }
    }
    true
}

/// Implements [`WorkspaceClonePort`] using [`WorkspaceIntakeService`] with the full TS security
/// invariants: staged root identity, dual-case `git check-ignore`, `0o600` non-symlink env writes,
/// approved-root revalidation, and published-child identity guard.
pub struct IntakeWorkspaceClonePort {
    intake: Arc<WorkspaceIntakeService>,
    browser: Arc<dyn WorkspaceSelectionPort>,
}

impl IntakeWorkspaceClonePort {
    pub fn new(intake: Arc<WorkspaceIntakeService>, browser: Arc<dyn WorkspaceSelectionPort>) -> Self {
        Self { intake, browser }
    }
}

impl WorkspaceClonePort for IntakeWorkspaceClonePort {
    fn clone_project<'a>(
        &'a self,
        device_id: &'a str,
        selection: &'a ConsumedSelection,
        url: &'a str,
        files: &'a [CloneFile],
        aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let (normalized_url, repo_name) = parse_clone_url(Some(url))
                .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "The repository remote is invalid.", 400))?;
            let destination = PathBuf::from(&selection.canonical_path).join(&repo_name);
            let dest_str = destination.to_string_lossy().into_owned();

            let signal = IntakeCancel::new();
            if aborted() {
                signal.abort();
            }

            let child_slot: Arc<Mutex<Option<FolderIdentity>>> = Arc::new(Mutex::new(None));
            let browser_bp = Arc::clone(&self.browser);
            let browser_br = Arc::clone(&self.browser);
            let browser_reg = Arc::clone(&self.browser);
            let device_bp = device_id.to_owned();
            let device_br = device_id.to_owned();
            let device_reg = device_id.to_owned();
            let sel_bp = selection.clone();
            let sel_br = selection.clone();
            let sel_reg = selection.clone();
            let dest_bp = dest_str.clone();
            let files_bp: Vec<CloneFile> = files.to_vec();
            let child_bp = Arc::clone(&child_slot);
            let child_reg = Arc::clone(&child_slot);
            let sig_bp = signal.clone();

            let revalidate = |browser: &Arc<dyn WorkspaceSelectionPort>, device: &str, sel: &ConsumedSelection| {
                browser.revalidate_consumed_selection(device, sel).map_err(|_| {
                    HostError::service(ErrorCode::InvalidRequest, "The project could not be cloned safely.", 400)
                })
            };

            let before_publish = Arc::new(move |staged: PathBuf| {
                let browser = Arc::clone(&browser_bp);
                let device = device_bp.clone();
                let sel = sel_bp.clone();
                let dest = dest_bp.clone();
                let files = files_bp.clone();
                let child_slot = Arc::clone(&child_bp);
                let sig = sig_bp.clone();
                Box::pin(async move {
                    let unsafe_clone = || {
                        HostError::service(ErrorCode::InvalidRequest, "The project could not be cloned safely.", 400)
                    };
                    // `capturePeerProjectRoot(staged)`: the staged clone's real, non-link identity.
                    let pinned = capture_peer_project_root(&staged).map_err(|_| unsafe_clone())?;
                    *lock(&child_slot) = Some(FolderIdentity {
                        canonical_path: dest,
                        filesystem_device: Some(pinned.device.to_string()),
                        filesystem_inode: Some(pinned.inode.to_string()),
                    });
                    drop(revalidate(&browser, &device, &sel)?);
                    assert_peer_project_root(&pinned).map_err(|_| unsafe_clone())?;
                    for file in &files {
                        if sig.is_aborted() {
                            return Err(HostError::service(
                                ErrorCode::InvalidRequest,
                                "Project clone was stopped. Check the computer's project list before trying again.",
                                400,
                            ));
                        }
                        if !check_git_ignores_env_file(&pinned.path, &file.name) {
                            return Err(HostError::service(
                                ErrorCode::InvalidRequest,
                                "The destination repository must ignore each selected environment file.",
                                400,
                            ));
                        }
                        assert_peer_project_root(&pinned).map_err(|_| unsafe_clone())?;
                        // `createPeerProjectFile`: openat on the pinned root, O_CREAT|O_EXCL|O_NOFOLLOW, 0600.
                        create_peer_project_file(&pinned, &file.name, &file.content, &|| sig.is_aborted())
                            .map_err(|_| unsafe_clone())?;
                    }
                    drop(revalidate(&browser, &device, &sel)?);
                    Ok(())
                }) as BoxFut<'static, Result<(), HostError>>
            });

            let before_register = Arc::new(move || {
                let browser = Arc::clone(&browser_br);
                let device = device_br.clone();
                let sel = sel_br.clone();
                Box::pin(async move {
                    browser.revalidate_consumed_selection(&device, &sel).map_err(|_| {
                        HostError::service(
                            ErrorCode::InvalidRequest,
                            "The repository was cloned, but it could not be registered. Check the destination computer before retrying.",
                            400,
                        )
                    })?;
                    Ok(())
                }) as BoxFut<'static, Result<(), HostError>>
            });

            let assert_current: AssertFolderCurrentFn = Arc::new(move |identity: FolderIdentity| {
                let browser = Arc::clone(&browser_reg);
                let device = device_reg.clone();
                let sel = sel_reg.clone();
                let child_slot = Arc::clone(&child_reg);
                Box::pin(async move {
                    browser.revalidate_consumed_selection(&device, &sel).map_err(|e| e.to_string())?;
                    let expected = lock(&child_slot)
                        .clone()
                        .ok_or_else(|| "The cloned project folder changed before registration.".to_owned())?;
                    if identity != expected {
                        return Err("The cloned project folder changed before registration.".to_owned());
                    }
                    assert_root_identity(&expected).map_err(|e| e.to_string())?;
                    Ok(())
                })
            });

            let result = self
                .intake
                .clone_repo(
                    CloneRequestInput { url: Some(normalized_url), destination: Some(dest_str) },
                    CloneRunOptions {
                        clone_id: format!("remote-{}", selection.root_id),
                        signal,
                        on_progress: Arc::new(|_| {}),
                        before_publish: Some(before_publish),
                        before_register: Some(before_register),
                        assert_current: Some(assert_current),
                    },
                )
                .await?;

            match result {
                WorkspaceCloneResult::Ok { workspace, .. } => Ok(Value::Object(workspace)),
                WorkspaceCloneResult::Err { code, reason, .. } => {
                    let message = if code == "cancelled" {
                        "Project clone was stopped. Check the computer's project list before trying again.".to_owned()
                    } else if code == "register-failed" {
                        "The repository was cloned, but it could not be registered. Check the destination computer before retrying.".to_owned()
                    } else {
                        reason
                    };
                    Err(HostError::service(ErrorCode::InvalidRequest, message, 400))
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Document-scoped IPC handlers (`main/handlers/workspace-intake.ts`)
// ---------------------------------------------------------------------------

/// One renderer main-frame document owning workspace-intake IPC calls (`WorkspaceIntakeOwner`).
pub trait WorkspaceIntakeOwner: Send + Sync {
    fn key(&self) -> &str;
    fn is_destroyed(&self) -> bool;
    /// Registers a callback fired when the document reloads/navigates away; returns an unsubscribe fn.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
    /// Delivers `workspaces:clone-progress` to this document only.
    fn send_progress(&self, payload: WorkspaceCloneProgress);
}

struct RunningClone {
    owner_key: String,
    signal: IntakeCancel,
}

/// Document-scoped IPC dispatcher mirroring `registerWorkspaceIntakeHandlers`.
pub struct WorkspaceIntakeHandlers {
    service: Arc<WorkspaceIntakeService>,
    notify_changed: Arc<dyn Fn() + Send + Sync>,
    clones: Arc<Mutex<HashMap<String, RunningClone>>>,
}

const INACTIVE_DOC_MSG: &str = "The application document changed.";

fn require_active_owner(
    owner: Option<&Arc<dyn WorkspaceIntakeOwner>>,
) -> Result<&Arc<dyn WorkspaceIntakeOwner>, String> {
    let owner = owner.ok_or_else(|| "Workspace access requires the active renderer document.".to_owned())?;
    if owner.is_destroyed() {
        return Err(INACTIVE_DOC_MSG.to_owned());
    }
    Ok(owner)
}

fn optional_workspace_id(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() && s.len() <= 200 => Ok(Some(s.to_string())),
        _ => Err("Expected a workspace id for \"relativeToWorkspaceId\".".to_owned()),
    }
}

impl WorkspaceIntakeHandlers {
    pub fn new(service: Arc<WorkspaceIntakeService>, notify_changed: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { service, notify_changed, clones: Arc::default() }
    }

    /// `workspaces:inspectPath`.
    pub async fn inspect_path(
        &self,
        owner: Option<&Arc<dyn WorkspaceIntakeOwner>>,
        input: Option<&str>,
        relative_to_workspace_id: Option<&Value>,
    ) -> Result<WorkspacePathInspection, String> {
        let _ = require_active_owner(owner)?;
        let rel = optional_workspace_id(relative_to_workspace_id)?;
        Ok(self.service.inspect(input, rel.as_deref()).await)
    }

    /// `workspaces:openPath`.
    pub async fn open_path(
        &self,
        owner: Option<&Arc<dyn WorkspaceIntakeOwner>>,
        input: Option<&str>,
        raw_options: Option<&Value>,
    ) -> Result<WorkspaceOpenResult, String> {
        let _ = require_active_owner(owner)?;
        let options_obj = match raw_options {
            None | Some(Value::Null) => Object::new(),
            Some(Value::Object(obj)) => obj.clone(),
            _ => return Err("Expected an object for \"options\".".to_owned()),
        };
        let create = match options_obj.get("create") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            _ => return Err("Expected boolean \"create\".".to_owned()),
        };
        let rel = optional_workspace_id(options_obj.get("relativeToWorkspaceId"))?;
        let result = self.service.open(input, create, rel.as_deref()).await;
        if let WorkspaceOpenResult::Ok { existing: false, .. } = &result {
            (self.notify_changed)();
        }
        Ok(result)
    }

    /// `workspaces:clonePreview`.
    pub async fn clone_preview(
        &self,
        owner: Option<&Arc<dyn WorkspaceIntakeOwner>>,
        url: Option<&str>,
    ) -> Result<WorkspaceClonePreview, String> {
        let _ = require_active_owner(owner)?;
        Ok(self.service.preview_clone(url))
    }

    /// `workspaces:clone`.
    pub async fn clone_workspace(
        &self,
        owner: Option<&Arc<dyn WorkspaceIntakeOwner>>,
        raw_input: &Value,
    ) -> Result<WorkspaceCloneResult, String> {
        let owner = Arc::clone(require_active_owner(owner)?);
        let Some(input) = raw_input.as_object() else {
            return Err("Expected an object for \"input\".".to_owned());
        };
        let clone_id = workspace_clone_id(input.get("cloneId").and_then(Value::as_str))?;
        let signal = IntakeCancel::new();
        {
            let mut map = lock(&self.clones);
            if map.contains_key(&clone_id) {
                return Err("That clone is already running.".to_owned());
            }
            map.insert(clone_id.clone(), RunningClone { owner_key: owner.key().to_owned(), signal: signal.clone() });
        }
        let sig_inv = signal.clone();
        let detach = owner.on_invalidated(Box::new(move || sig_inv.abort()));
        let owner_prog = Arc::clone(&owner);
        let url = input.get("url").and_then(Value::as_str).map(str::to_owned);
        let destination = input.get("destination").and_then(Value::as_str).map(str::to_owned);
        let result = self
            .service
            .clone_repo(
                CloneRequestInput { url, destination },
                CloneRunOptions {
                    clone_id: clone_id.clone(),
                    signal,
                    on_progress: Arc::new(move |progress| {
                        if !owner_prog.is_destroyed() {
                            owner_prog.send_progress(progress);
                        }
                    }),
                    before_publish: None,
                    before_register: None,
                    assert_current: None,
                },
            )
            .await
            .map_err(|e| e.to_string());
        detach();
        lock(&self.clones).remove(&clone_id);
        let outcome = result?;
        if matches!(outcome, WorkspaceCloneResult::Ok { .. }) {
            (self.notify_changed)();
        }
        Ok(outcome)
    }

    /// `workspaces:cloneCancel`.
    pub fn clone_cancel(
        &self,
        owner: Option<&Arc<dyn WorkspaceIntakeOwner>>,
        clone_id: Option<&str>,
    ) -> Result<bool, String> {
        let owner = require_active_owner(owner)?;
        let clone_id = workspace_clone_id(clone_id)?;
        let map = lock(&self.clones);
        let Some(running) = map.get(&clone_id) else {
            return Ok(false);
        };
        if running.owner_key != owner.key() {
            return Ok(false);
        }
        running.signal.abort();
        Ok(true)
    }
}
