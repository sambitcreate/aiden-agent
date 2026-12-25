//! GitHub pull request/check status service for workspace repositories.
//!
//! Port of `main/services/github-pull-request.ts`.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_shared::redaction::redact_url_credentials;
use regex::Regex;
#[cfg(unix)]
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

use crate::api::{CancelToken, GitHubApiError};
use crate::chat_pull_requests::{
    ChatPullRequestAvailability, ChatPullRequestState, normalize_github_host, parse_github_pull_request_url,
};
use crate::credentials::{GitHubCredentialMissingReason, github_cli_environment, resolve_github_cli_binary};
use crate::local_repository::{LocalRepositoryAvailability, LocalRepositoryResult, RepositoryResolver};
use crate::pr_graphql::{
    BRANCH_LOOKUP_LIMIT, PullRequestEntryReader, PullRequestEntryResult, PullRequestListState, PullRequestQueryEntry,
    PullRequestReadOptions,
};
use crate::pr_parse::{GitHubPullRequestSummary, GitHubRepositoryRef, bounded_string};
use crate::reconciliation::{GitHubPullRequestListStatus, ReconciliationGitHub};

const DEFAULT_CREATE_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_MAX_BUFFER_BYTES: usize = 1024 * 1024;
const KILL_GRACE_MS: u64 = 300;
const PIPE_DRAIN_MS: u64 = 400;
const RATE_LIMITED_MESSAGE: &str =
    "GitHub's API rate limit was reached. Pull request status will refresh after it resets.";

fn local_computer_noun() -> &'static str {
    if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(target_os = "windows") {
        "PC"
    } else {
        "computer"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubPullRequestStatus {
    pub availability: ChatPullRequestAvailability,
    pub message: Option<String>,
    pub retry_at: Option<i64>,
    pub pull_request: Option<GitHubPullRequestSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRepositoryStatus {
    pub availability: ChatPullRequestAvailability,
    pub message: Option<String>,
    pub retry_at: Option<i64>,
    pub repository: Option<GitHubRepositoryRef>,
    pub head_branch: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GitHubPullRequestCreateInput {
    pub title: String,
    pub body: Option<String>,
    pub base_branch: Option<String>,
    pub head_branch: Option<String>,
    pub draft: bool,
    pub repository: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubPullRequestCreateResult {
    Created { pull_request: GitHubPullRequestSummary },
    Failed { availability: ChatPullRequestAvailability, message: String },
    Unknown { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliCommandResult {
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone)]
pub struct CliCommandError {
    pub message: String,
    pub code: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub killed: bool,
    pub aborted: bool,
}

pub type GitHubCliRunner = Arc<
    dyn Fn(&Path, &[String], &str, u64, usize, Option<&CancelToken>) -> Result<CliCommandResult, CliCommandError>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryTarget {
    pub host: String,
    pub owner: String,
    pub name: String,
}

/// `owner/repo` on `github.com`, or `host/owner/repo`.
pub fn parse_repository_selector(selector: &str) -> Option<RepositoryTarget> {
    let parts: Vec<&str> = selector.trim().split('/').collect();
    let (host, owner, name) = match parts.as_slice() {
        [o, n] => ("github.com", *o, *n),
        [h, o, n] => (*h, *o, *n),
        _ => return None,
    };
    let normalized_host = normalize_github_host(host)?;
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    let clean_name = name.to_lowercase();
    let clean_name = clean_name.strip_suffix(".git").unwrap_or(&clean_name).to_owned();
    Some(RepositoryTarget { host: normalized_host, owner: owner.to_lowercase(), name: clean_name })
}

fn redact_absolute_paths(value: &str) -> String {
    Regex::new(r#"(^|[\s"'`=(:])/(?:[\w.-]+/)+[\w.-]+"#)
        .map(|re| re.replace_all(value, "$1[path]").into_owned())
        .unwrap_or_else(|_| value.to_owned())
}

fn public_command_message(raw: &str, cwd: &Path) -> String {
    let cwd_str = cwd.to_string_lossy();
    let without_ws = if cwd_str.is_empty() { raw.to_owned() } else { raw.replace(cwd_str.as_ref(), "the workspace") };
    let home = EnvSnapshot::capture(["HOME"]).get("HOME").map(str::to_owned).unwrap_or_default();
    let without_home = if home.is_empty() { without_ws } else { without_ws.replace(&home, "~") };
    let cleaned = redact_url_credentials(&redact_absolute_paths(&without_home));
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_ctrl = false;
    for ch in cleaned.chars() {
        if ch.is_control() {
            if !prev_ctrl {
                out.push(' ');
                prev_ctrl = true;
            }
        } else {
            out.push(ch);
            prev_ctrl = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() { "GitHub CLI failed.".to_owned() } else { trimmed.chars().take(600).collect() }
}

fn create_failure_kind(err: &CliCommandError) -> &'static str {
    if err.code.as_deref() == Some("ENOENT") {
        return "missing-tool";
    }
    let combined = format!("{}\n{}\n{}", err.stdout, err.stderr, err.message);
    if Regex::new(r"spawn .*gh ENOENT").is_ok_and(|re| re.is_match(&combined)) {
        return "missing-tool";
    }
    if Regex::new(r"(?i)auth login|not logged into|authentication required|HTTP 401|could not authenticate")
        .is_ok_and(|re| re.is_match(&combined))
    {
        return "unauthenticated";
    }
    "other"
}

fn wait_briefly(dur: Duration) {
    let gate = (std::sync::Mutex::new(false), std::sync::Condvar::new());
    let guard = gate.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    drop(gate.1.wait_timeout(guard, dur));
}

fn monotonic_now() -> Duration {
    use aiden_core::Clock as _;
    static CLOCK: std::sync::OnceLock<aiden_core::SystemClock> = std::sync::OnceLock::new();
    CLOCK.get_or_init(aiden_core::SystemClock::new).monotonic()
}

fn terminate_process_group(raw_pid: u32) {
    #[cfg(unix)]
    {
        if let Some(pid) = Pid::from_raw(raw_pid as i32) {
            if kill_process_group(pid, Signal::TERM).is_err() {
                return;
            }
            let deadline = monotonic_now() + Duration::from_millis(KILL_GRACE_MS);
            while monotonic_now() < deadline {
                if test_kill_process_group(pid).is_err() {
                    return;
                }
                wait_briefly(Duration::from_millis(20));
            }
            if kill_process_group(pid, Signal::KILL).is_err() {
                return;
            }
            let kill_deadline = monotonic_now() + Duration::from_millis(300);
            while monotonic_now() < kill_deadline {
                if test_kill_process_group(pid).is_err() {
                    return;
                }
                wait_briefly(Duration::from_millis(10));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = raw_pid;
    }
}

fn spawn_bounded_reader(
    mut stream: impl Read + Send + 'static,
    max_bytes: usize,
    overflow_flag: Arc<Mutex<Option<String>>>,
    label: &'static str,
    pgid: u32,
) -> BoundedReader {
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let written = Arc::clone(&bytes);
    let thread = thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut out = written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if out.len() + n > max_bytes {
                        let remaining = max_bytes.saturating_sub(out.len());
                        if remaining > 0 {
                            out.extend_from_slice(&buf[..remaining]);
                        }
                        let mut guard = overflow_flag.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if guard.is_none() {
                            *guard = Some(format!("{label} maxBuffer length exceeded"));
                        }
                        drop(guard);
                        drop(out);
                        terminate_process_group(pgid);
                        break;
                    }
                    out.extend_from_slice(&buf[..n]);
                }
            }
        }
    });
    BoundedReader { bytes, thread }
}

/// One output being read. A process that left the group can keep it open after the group was
/// killed, so the thread is never joined: the caller takes what was read.
struct BoundedReader {
    bytes: Arc<Mutex<Vec<u8>>>,
    thread: thread::JoinHandle<()>,
}

impl BoundedReader {
    fn take(self) -> Vec<u8> {
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

/// Whether both outputs ended within `PIPE_DRAIN_MS`.
fn drained(readers: [Option<&BoundedReader>; 2]) -> bool {
    let deadline = monotonic_now() + Duration::from_millis(PIPE_DRAIN_MS);
    loop {
        if readers.iter().flatten().all(|reader| reader.thread.is_finished()) {
            return true;
        }
        if monotonic_now() >= deadline {
            return false;
        }
        wait_briefly(Duration::from_millis(15));
    }
}

fn default_cli_runner(
    cwd: &Path,
    args: &[String],
    binary: &str,
    timeout_ms: u64,
    max_buffer_bytes: usize,
    cancel: Option<&CancelToken>,
) -> Result<CliCommandResult, CliCommandError> {
    if cancel.is_some_and(CancelToken::is_aborted) {
        return Err(CliCommandError {
            message: "The operation was aborted".into(),
            code: Some("ABORT_ERR".into()),
            stdout: String::new(),
            stderr: String::new(),
            killed: false,
            aborted: true,
        });
    }
    let snap = EnvSnapshot::capture([
        "PATH",
        "HOME",
        "USER",
        "TMPDIR",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_CONFIG_DIR",
        "XDG_CONFIG_HOME",
    ]);
    let mut base = std::collections::HashMap::new();
    for (k, v) in snap.iter() {
        base.insert(k.to_owned(), v.to_owned());
    }
    let env = github_cli_environment(&base);
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(&env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = aiden_core::spawn_lock::spawn(&mut cmd).map_err(|e| CliCommandError {
        message: format!("spawn {binary} {e}"),
        code: (e.kind() == std::io::ErrorKind::NotFound).then(|| "ENOENT".into()),
        stdout: String::new(),
        stderr: String::new(),
        killed: false,
        aborted: false,
    })?;
    let pgid = child.id();
    let overflow = Arc::new(Mutex::new(None::<String>));
    let out_handle =
        child.stdout.take().map(|s| spawn_bounded_reader(s, max_buffer_bytes, Arc::clone(&overflow), "stdout", pgid));
    let err_handle =
        child.stderr.take().map(|s| spawn_bounded_reader(s, max_buffer_bytes, Arc::clone(&overflow), "stderr", pgid));

    let deadline = monotonic_now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let mut aborted = false;
    let status = loop {
        if cancel.is_some_and(CancelToken::is_aborted) {
            aborted = true;
            terminate_process_group(pgid);
            break child.wait().ok();
        }
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if monotonic_now() >= deadline {
                    timed_out = true;
                    terminate_process_group(pgid);
                    break child.wait().ok();
                }
                wait_briefly(Duration::from_millis(15));
            }
            Err(_) => break None,
        }
    };

    // Wait briefly for pipes to drain; if a descendant holds a pipe open, stop the process group.
    if !drained([out_handle.as_ref(), err_handle.as_ref()]) {
        terminate_process_group(pgid);
        drained([out_handle.as_ref(), err_handle.as_ref()]);
    }

    let stdout_bytes = out_handle.map(BoundedReader::take).unwrap_or_default();
    let stderr_bytes = err_handle.map(BoundedReader::take).unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
    let cmd_str = format!("Command failed: {binary} {}", args.join(" "));

    if aborted {
        return Err(CliCommandError {
            message: "The operation was aborted".into(),
            code: Some("ABORT_ERR".into()),
            stdout,
            stderr,
            killed: false,
            aborted: true,
        });
    }
    if let Some(msg) = overflow.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
        return Err(CliCommandError {
            message: msg,
            code: Some("ERR_CHILD_PROCESS_STDIO_MAXBUFFER".into()),
            stdout,
            stderr,
            killed: false,
            aborted: false,
        });
    }
    if timed_out {
        return Err(CliCommandError { message: cmd_str, code: None, stdout, stderr, killed: true, aborted: false });
    }
    if !status.is_some_and(|s| s.success()) {
        let msg = if stderr.is_empty() { cmd_str } else { format!("{cmd_str}\n{stderr}") };
        return Err(CliCommandError { message: msg, code: None, stdout, stderr, killed: false, aborted: false });
    }
    Ok(CliCommandResult { stdout, stderr })
}

struct Failure {
    availability: ChatPullRequestAvailability,
    message: String,
    retry_at: Option<i64>,
}

fn failure_from(result: &PullRequestEntryResult, host: &str) -> Failure {
    match result {
        PullRequestEntryResult::RateLimited { retry_at, .. } => Failure {
            availability: ChatPullRequestAvailability::RateLimited,
            message: RATE_LIMITED_MESSAGE.to_owned(),
            retry_at: *retry_at,
        },
        PullRequestEntryResult::Unauthorized { .. } => Failure {
            availability: ChatPullRequestAvailability::Unauthenticated,
            message: format!(
                "GitHub rejected the saved credential. Run `gh auth login --hostname {host}` on this {}, or update GH_TOKEN, then refresh.",
                local_computer_noun()
            ),
            retry_at: None,
        },
        PullRequestEntryResult::Unavailable { reason, message } => Failure {
            availability: match reason {
                GitHubCredentialMissingReason::MissingTool => ChatPullRequestAvailability::MissingTool,
                GitHubCredentialMissingReason::Unauthenticated => ChatPullRequestAvailability::Unauthenticated,
            },
            message: message.clone(),
            retry_at: None,
        },
        PullRequestEntryResult::NotFound { message } | PullRequestEntryResult::Failed { message, .. } => {
            Failure { availability: ChatPullRequestAvailability::Error, message: message.clone(), retry_at: None }
        }
        PullRequestEntryResult::Ok { .. } => Failure {
            availability: ChatPullRequestAvailability::Error,
            message: "Unexpected ok.".into(),
            retry_at: None,
        },
    }
}

#[derive(Debug, Clone, Default)]
pub struct ListPullRequestsOptions {
    pub state: Option<String>,
    pub limit: Option<usize>,
    pub head_branch: Option<String>,
    pub interactive: bool,
}

pub struct GitHubPullRequestServiceOptions {
    pub reader: Arc<dyn PullRequestEntryReader>,
    pub repositories: Arc<dyn RepositoryResolver>,
    pub runner: Option<GitHubCliRunner>,
    pub resolve_binary: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    pub create_timeout_ms: Option<u64>,
    pub max_buffer_bytes: Option<usize>,
}

pub struct GitHubPullRequestService {
    reader: Arc<dyn PullRequestEntryReader>,
    repositories: Arc<dyn RepositoryResolver>,
    runner: GitHubCliRunner,
    resolve_binary: Arc<dyn Fn() -> String + Send + Sync>,
    create_timeout_ms: u64,
    max_buffer_bytes: usize,
}

impl GitHubPullRequestService {
    pub fn new(options: GitHubPullRequestServiceOptions) -> Self {
        Self {
            reader: options.reader,
            repositories: options.repositories,
            runner: options.runner.unwrap_or_else(|| Arc::new(default_cli_runner)),
            resolve_binary: options.resolve_binary.unwrap_or_else(|| Arc::new(resolve_github_cli_binary)),
            create_timeout_ms: options.create_timeout_ms.unwrap_or(DEFAULT_CREATE_TIMEOUT_MS),
            max_buffer_bytes: options.max_buffer_bytes.unwrap_or(DEFAULT_MAX_BUFFER_BYTES),
        }
    }

    fn resolve_target(
        &self,
        cwd: &Path,
        selector: Option<&str>,
    ) -> Result<(RepositoryTarget, Option<String>), Failure> {
        if let Some(sel) = selector {
            return parse_repository_selector(sel).map(|t| (t, None)).ok_or_else(|| Failure {
                availability: ChatPullRequestAvailability::Error,
                message: "The GitHub repository is invalid.".into(),
                retry_at: None,
            });
        }
        match self.repositories.resolve(cwd) {
            LocalRepositoryResult::Ok(repo) => {
                Ok((RepositoryTarget { host: repo.host, owner: repo.owner, name: repo.name }, repo.head_branch))
            }
            LocalRepositoryResult::Err { availability, message } => Err(Failure {
                availability: match availability {
                    LocalRepositoryAvailability::NotRepo => ChatPullRequestAvailability::NotRepo,
                    LocalRepositoryAvailability::NotGithub => ChatPullRequestAvailability::NotGithub,
                },
                message,
                retry_at: None,
            }),
        }
    }

    pub fn current_pull_request(
        &self,
        cwd: &Path,
        cancel: Option<CancelToken>,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        let repo = match self.repositories.resolve(cwd) {
            LocalRepositoryResult::Ok(r) => r,
            LocalRepositoryResult::Err { availability, message } => {
                return Ok(GitHubPullRequestStatus {
                    availability: match availability {
                        LocalRepositoryAvailability::NotRepo => ChatPullRequestAvailability::NotRepo,
                        LocalRepositoryAvailability::NotGithub => ChatPullRequestAvailability::NotGithub,
                    },
                    message: Some(message),
                    retry_at: None,
                    pull_request: None,
                });
            }
        };
        let Some(head_branch) = repo.head_branch.clone() else {
            return Ok(GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::NoPullRequest,
                message: Some("Check out a branch to see its GitHub pull request.".into()),
                retry_at: None,
                pull_request: None,
            });
        };
        let result = self.reader.read(
            &repo.host,
            PullRequestQueryEntry::Head { owner: repo.owner.clone(), name: repo.name.clone(), head_branch },
            PullRequestReadOptions {
                operation: "pr.current".into(),
                interactive,
                cancel,
                version: repo.head_sha.clone(),
                fresh: false,
            },
        )?;
        let PullRequestEntryResult::Ok { pull_requests, .. } = result else {
            let f = failure_from(&result, &repo.host);
            return Ok(GitHubPullRequestStatus {
                availability: f.availability,
                message: Some(f.message),
                retry_at: f.retry_at,
                pull_request: None,
            });
        };
        let from_head: Vec<_> = pull_requests
            .into_iter()
            .filter(|pr| {
                repo.head_owner.is_none()
                    || pr.head_owner.is_none()
                    || pr.head_owner.as_deref() == repo.head_owner.as_deref()
            })
            .collect();
        let chosen =
            from_head.iter().find(|pr| pr.summary.state == ChatPullRequestState::Open).or_else(|| from_head.first());
        match chosen {
            Some(pr) => Ok(GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::Ready,
                message: None,
                retry_at: None,
                pull_request: Some(pr.summary.clone()),
            }),
            None => Ok(GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::NoPullRequest,
                message: Some("No GitHub pull request is linked to the current branch.".into()),
                retry_at: None,
                pull_request: None,
            }),
        }
    }

    pub fn resolve_repository(
        &self,
        cwd: &Path,
        cancel: Option<CancelToken>,
        repository: Option<&str>,
        interactive: bool,
    ) -> Result<GitHubRepositoryStatus, GitHubApiError> {
        let (target, head_branch) = match self.resolve_target(cwd, repository) {
            Ok(pair) => pair,
            Err(f) => {
                return Ok(GitHubRepositoryStatus {
                    availability: f.availability,
                    message: Some(f.message),
                    retry_at: f.retry_at,
                    repository: None,
                    head_branch: None,
                });
            }
        };
        let result = self.reader.read(
            &target.host,
            PullRequestQueryEntry::Repository { owner: target.owner.clone(), name: target.name.clone() },
            PullRequestReadOptions {
                operation: "repo.resolve".into(),
                interactive,
                cancel,
                version: None,
                fresh: false,
            },
        )?;
        match result {
            PullRequestEntryResult::Ok { repository, .. } => Ok(GitHubRepositoryStatus {
                availability: ChatPullRequestAvailability::Ready,
                message: None,
                retry_at: None,
                repository: Some(repository),
                head_branch,
            }),
            PullRequestEntryResult::NotFound { .. } => Ok(GitHubRepositoryStatus {
                availability: ChatPullRequestAvailability::Error,
                message: Some(format!("GitHub could not find {}/{}.", target.owner, target.name)),
                retry_at: None,
                repository: None,
                head_branch: None,
            }),
            other => {
                let f = failure_from(&other, &target.host);
                Ok(GitHubRepositoryStatus {
                    availability: f.availability,
                    message: Some(f.message),
                    retry_at: f.retry_at,
                    repository: None,
                    head_branch: None,
                })
            }
        }
    }

    pub fn get_pull_request(
        &self,
        cwd: &Path,
        repo_selector: &str,
        number: u64,
        cancel: Option<CancelToken>,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        let (target, _) = match self.resolve_target(cwd, Some(repo_selector)) {
            Ok(pair) => pair,
            Err(f) => {
                return Ok(GitHubPullRequestStatus {
                    availability: f.availability,
                    message: Some(f.message),
                    retry_at: f.retry_at,
                    pull_request: None,
                });
            }
        };
        self.read_number(&target, number, cancel, interactive)
    }

    fn read_number(
        &self,
        target: &RepositoryTarget,
        number: u64,
        cancel: Option<CancelToken>,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        let result = self.reader.read(
            &target.host,
            PullRequestQueryEntry::Number { owner: target.owner.clone(), name: target.name.clone(), number },
            PullRequestReadOptions { operation: "pr.read".into(), interactive, cancel, version: None, fresh: false },
        )?;
        match result {
            PullRequestEntryResult::Ok { pull_requests, .. } => match pull_requests.into_iter().next() {
                Some(pr) => Ok(GitHubPullRequestStatus {
                    availability: ChatPullRequestAvailability::Ready,
                    message: None,
                    retry_at: None,
                    pull_request: Some(pr.summary),
                }),
                None => Ok(GitHubPullRequestStatus {
                    availability: ChatPullRequestAvailability::Error,
                    message: Some("GitHub returned an empty pull request response.".into()),
                    retry_at: None,
                    pull_request: None,
                }),
            },
            PullRequestEntryResult::NotFound { .. } => Ok(GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::Error,
                message: Some(format!(
                    "GitHub could not find pull request #{number} in {}/{}.",
                    target.owner, target.name
                )),
                retry_at: None,
                pull_request: None,
            }),
            other => {
                let f = failure_from(&other, &target.host);
                Ok(GitHubPullRequestStatus {
                    availability: f.availability,
                    message: Some(f.message),
                    retry_at: f.retry_at,
                    pull_request: None,
                })
            }
        }
    }

    pub fn get_pull_request_by_url(
        &self,
        _cwd: &Path,
        url: &str,
        cancel: Option<CancelToken>,
        interactive: bool,
    ) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        let Some(pr_ref) = parse_github_pull_request_url(url) else {
            return Ok(GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::Error,
                message: Some("That is not a GitHub pull request URL.".into()),
                retry_at: None,
                pull_request: None,
            });
        };
        let selector = format!("{}/{}", pr_ref.host, pr_ref.repository);
        let Some(target) = parse_repository_selector(&selector) else {
            return Ok(GitHubPullRequestStatus {
                availability: ChatPullRequestAvailability::Error,
                message: Some("That is not a GitHub pull request URL.".into()),
                retry_at: None,
                pull_request: None,
            });
        };
        self.read_number(&target, pr_ref.number, cancel, interactive)
    }

    pub fn find_for_branch_with_options(
        &self,
        cwd: &Path,
        branch: &str,
        cancel: Option<CancelToken>,
        repository: Option<&str>,
        interactive: bool,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError> {
        let (target, _) = match self.resolve_target(cwd, repository) {
            Ok(pair) => pair,
            Err(f) => {
                return Ok(GitHubPullRequestListStatus {
                    availability: f.availability,
                    message: Some(f.message),
                    retry_at: f.retry_at,
                    pull_requests: None,
                });
            }
        };
        let result = self.reader.read(
            &target.host,
            PullRequestQueryEntry::Head {
                owner: target.owner.clone(),
                name: target.name.clone(),
                head_branch: branch.to_owned(),
            },
            PullRequestReadOptions { operation: "pr.branch".into(), interactive, cancel, version: None, fresh: true },
        )?;
        let PullRequestEntryResult::Ok { pull_requests, .. } = result else {
            let f = failure_from(&result, &target.host);
            return Ok(GitHubPullRequestListStatus {
                availability: f.availability,
                message: Some(f.message),
                retry_at: f.retry_at,
                pull_requests: None,
            });
        };
        if pull_requests.len() >= BRANCH_LOOKUP_LIMIT {
            return Ok(GitHubPullRequestListStatus {
                availability: ChatPullRequestAvailability::Error,
                message: Some(
                    "The branch lookup reached its result limit. Check GitHub before retrying creation.".into(),
                ),
                retry_at: None,
                pull_requests: None,
            });
        }
        Ok(GitHubPullRequestListStatus {
            availability: ChatPullRequestAvailability::Ready,
            message: None,
            retry_at: None,
            pull_requests: Some(pull_requests.into_iter().map(|p| p.summary).collect()),
        })
    }

    pub fn list_pull_requests(
        &self,
        cwd: &Path,
        options: ListPullRequestsOptions,
        cancel: Option<CancelToken>,
    ) -> Result<GitHubPullRequestListStatus, GitHubApiError> {
        let (target, _) = match self.resolve_target(cwd, None) {
            Ok(pair) => pair,
            Err(f) => {
                return Ok(GitHubPullRequestListStatus {
                    availability: f.availability,
                    message: Some(f.message),
                    retry_at: f.retry_at,
                    pull_requests: None,
                });
            }
        };
        let states = match options.state.as_deref().unwrap_or("open") {
            "closed" => vec![PullRequestListState::Closed],
            "merged" => vec![PullRequestListState::Merged],
            "all" => vec![PullRequestListState::Open, PullRequestListState::Closed, PullRequestListState::Merged],
            _ => vec![PullRequestListState::Open],
        };
        let limit = options.limit.unwrap_or(30).clamp(1, 50);
        let entry = if let Some(branch) = options.head_branch {
            PullRequestQueryEntry::Head { owner: target.owner.clone(), name: target.name.clone(), head_branch: branch }
        } else {
            PullRequestQueryEntry::List {
                owner: target.owner.clone(),
                name: target.name.clone(),
                states: states.clone(),
                first: limit,
            }
        };
        let result = self.reader.read(
            &target.host,
            entry,
            PullRequestReadOptions {
                operation: "pr.list".into(),
                interactive: options.interactive,
                cancel,
                version: None,
                fresh: false,
            },
        )?;
        let PullRequestEntryResult::Ok { pull_requests, .. } = result else {
            let f = failure_from(&result, &target.host);
            return Ok(GitHubPullRequestListStatus {
                availability: f.availability,
                message: Some(f.message),
                retry_at: f.retry_at,
                pull_requests: None,
            });
        };
        let wanted: HashSet<ChatPullRequestState> = states
            .iter()
            .map(|s| match s {
                PullRequestListState::Open => ChatPullRequestState::Open,
                PullRequestListState::Closed => ChatPullRequestState::Closed,
                PullRequestListState::Merged => ChatPullRequestState::Merged,
            })
            .collect();
        let filtered: Vec<GitHubPullRequestSummary> =
            pull_requests.into_iter().map(|p| p.summary).filter(|pr| wanted.contains(&pr.state)).take(limit).collect();
        Ok(GitHubPullRequestListStatus {
            availability: ChatPullRequestAvailability::Ready,
            message: None,
            retry_at: None,
            pull_requests: Some(filtered),
        })
    }

    pub fn create_pull_request(
        &self,
        cwd: &Path,
        input: &GitHubPullRequestCreateInput,
        cancel: Option<CancelToken>,
    ) -> Result<GitHubPullRequestCreateResult, GitHubApiError> {
        let mut args = vec!["pr".into(), "create".into(), "--title".into(), input.title.clone()];
        args.push("--body".into());
        args.push(input.body.clone().unwrap_or_default());
        if let Some(base) = &input.base_branch {
            args.push("--base".into());
            args.push(base.clone());
        }
        if let Some(head) = &input.head_branch {
            args.push("--head".into());
            args.push(head.clone());
        }
        if input.draft {
            args.push("--draft".into());
        }
        if let Some(repo) = &input.repository {
            args.push("-R".into());
            args.push(repo.clone());
        }
        let binary = (self.resolve_binary)();
        match (self.runner)(cwd, &args, &binary, self.create_timeout_ms, self.max_buffer_bytes, cancel.as_ref()) {
            Ok(result) => {
                let val = serde_json::Value::String(result.stdout);
                let created_url = bounded_string(Some(&val), 2_048).and_then(|s| {
                    s.split_whitespace().find(|t| parse_github_pull_request_url(t).is_some()).map(str::to_owned)
                });
                let Some(url) = created_url else {
                    return Ok(GitHubPullRequestCreateResult::Unknown {
                        message: "GitHub CLI finished without reporting the new pull request URL.".into(),
                    });
                };
                let resolved = self.get_pull_request_by_url(cwd, &url, cancel, true)?;
                if resolved.availability == ChatPullRequestAvailability::Ready
                    && let Some(pr) = resolved.pull_request
                {
                    return Ok(GitHubPullRequestCreateResult::Created { pull_request: pr });
                }
                Ok(GitHubPullRequestCreateResult::Unknown {
                    message: resolved.message.unwrap_or_else(|| {
                        "GitHub created the pull request but its details could not be read back.".into()
                    }),
                })
            }
            Err(err) => {
                if cancel.as_ref().is_some_and(CancelToken::is_aborted) || err.aborted {
                    return Err(GitHubApiError::Aborted);
                }
                match create_failure_kind(&err) {
                    "missing-tool" => Ok(GitHubPullRequestCreateResult::Failed {
                        availability: ChatPullRequestAvailability::MissingTool,
                        message: "Install GitHub CLI, then run `gh auth login`.".into(),
                    }),
                    "unauthenticated" => Ok(GitHubPullRequestCreateResult::Failed {
                        availability: ChatPullRequestAvailability::Unauthenticated,
                        message: format!("Run `gh auth login` on this {}, then try again.", local_computer_noun()),
                    }),
                    _ => {
                        let message = if err.killed {
                            let secs = ((self.create_timeout_ms as f64) / 1000.0).round().max(1.0) as u64;
                            format!("GitHub CLI did not answer within {secs} seconds.")
                        } else {
                            public_command_message(&err.message, cwd)
                        };
                        Ok(GitHubPullRequestCreateResult::Unknown { message })
                    }
                }
            }
        }
    }
}

impl ReconciliationGitHub for GitHubPullRequestService {
    fn find_for_branch(&self, cwd: &Path, branch: &str, repository: Option<&str>) -> GitHubPullRequestListStatus {
        self.find_for_branch_with_options(cwd, branch, None, repository, false).unwrap_or_else(|e| {
            GitHubPullRequestListStatus {
                availability: ChatPullRequestAvailability::Error,
                message: Some(e.to_string()),
                retry_at: None,
                pull_requests: None,
            }
        })
    }
}
