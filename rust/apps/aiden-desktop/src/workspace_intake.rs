//! Desktop workspace intake backend (`main/services/workspace-intake.ts`,
//! `renderer/shared/workspace-intake.ts`): typed-path inspection, one-level folder creation,
//! clone URL preview, and staged `git clone` with progress and cancellation.
//!
//! Inspection is strictly read-only; folders are created only on explicit `create: true` (one
//! level, never recursive); Git runs only on explicit Clone press.

use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_feature_composer::{
    ComposerHost, WorkspaceCloneOutcome, WorkspaceClonePreview, WorkspaceCloneProgress, WorkspaceCloneRequest,
    WorkspaceEntry, WorkspacePathInspection,
};
use aiden_git::{CancelToken, ExecPlatform, GitExecutableResolver, env::git_environment};

use crate::app::{App, AppEvent, UiEvent};

const WORKSPACE_PATH_MAX_LENGTH: usize = 4_096;
const WORKSPACE_CLONE_URL_MAX_LENGTH: usize = 2_048;
const INVALID_URL: &str = "Enter an https:// or SSH repository URL, or owner/repo for GitHub.";
const CLONE_OWNER_MARKER: &str = ".aiden-clone-owner";
const CLONE_STAGING_REPO: &str = "repo";
/// `DEFAULT_TIMEOUT_MS` (`git-clone-runner.ts`): one hour.
const CLONE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Tracks in-flight repository clones for cancellation and destination locking.
#[derive(Default)]
pub struct WorkspaceCloneManager {
    tokens: HashMap<String, CancelToken>,
    active_destinations: Arc<Mutex<HashSet<PathBuf>>>,
}

impl WorkspaceCloneManager {
    pub fn cancel(&mut self, clone_id: &str) -> bool {
        if let Some(token) = self.tokens.get(clone_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn finish(&mut self, clone_id: &str) {
        self.tokens.remove(clone_id);
    }
}

/// Normalize a typed path (`parseWorkspacePathInput`).
pub fn parse_workspace_path_input(
    value: &str,
    home: &Path,
    relative_base: Option<&Path>,
) -> Result<PathBuf, (&'static str, &'static str)> {
    let typed = value.trim();
    if typed.is_empty() {
        return Err(("empty", "Enter a folder path."));
    }
    if typed.len() > WORKSPACE_PATH_MAX_LENGTH {
        return Err(("too-long", "That path is too long."));
    }
    if typed.chars().any(|c| (c as u32) <= 0x1f || c == '\x7f') {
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

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from("/") } else { out }
}

fn safe_repo_name(value: &str) -> Option<String> {
    let stripped = if value.len() >= 4 && value[value.len() - 4..].eq_ignore_ascii_case(".git") {
        &value[..value.len() - 4]
    } else {
        value
    };
    if stripped.is_empty()
        || stripped.starts_with('.')
        || !stripped.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return None;
    }
    Some(stripped.to_owned())
}

fn is_valid_github_owner(owner: &str) -> bool {
    let bytes = owner.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 39
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.starts_with('-') {
        return false;
    }
    if host.starts_with('[') && host.ends_with(']') {
        let inner = &host[1..host.len() - 1];
        return !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && label.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn has_unsafe_path_segment(pathname: &str) -> bool {
    pathname.split('/').any(|seg| seg == ".." || seg.starts_with('-'))
}

fn repo_name_from_path(pathname: &str) -> Option<String> {
    let last = pathname.split('/').rfind(|s| !s.is_empty())?;
    safe_repo_name(last)
}

/// Parse and validate a repository clone URL (`parseCloneUrl`).
///
/// `allow_file_url` is `false` in production and only enabled in tests via
/// `AIDEN_TEST_ALLOW_FILE_CLONE=1` so tests can exercise real `git clone` against local
/// `file://` repositories without touching the network.
pub fn parse_clone_url(value: &str, allow_file_url: bool) -> Result<(String, String), String> {
    let typed = value.trim();
    if typed.is_empty() {
        return Err("Enter a repository URL.".to_owned());
    }
    if typed.len() > WORKSPACE_CLONE_URL_MAX_LENGTH {
        return Err("That repository URL is too long.".to_owned());
    }
    if typed.chars().any(|c| c.is_whitespace() || (c as u32) <= 0x1f || c == '\x7f') {
        return Err("Repository URLs cannot contain spaces or control characters.".to_owned());
    }
    if typed.starts_with('-') || typed.contains("::") {
        return Err(INVALID_URL.to_owned());
    }

    // Local file:// URLs are test-only.
    if allow_file_url && let Some(rest) = typed.strip_prefix("file://") {
        if rest.starts_with('/')
            && !has_unsafe_path_segment(rest)
            && let Some(repo) = repo_name_from_path(rest)
        {
            return Ok((typed.to_owned(), repo));
        }
        return Err(INVALID_URL.to_owned());
    }

    // GitHub owner/repo shorthand.
    if !typed.contains(':') && !typed.contains('@') {
        let mut parts = typed.split('/');
        if let (Some(owner), Some(raw_repo), None) = (parts.next(), parts.next(), parts.next()) {
            if is_valid_github_owner(owner)
                && let Some(repo) = safe_repo_name(raw_repo)
            {
                return Ok((format!("https://github.com/{owner}/{repo}.git"), repo));
            }
            return Err(INVALID_URL.to_owned());
        }
    }

    // https:// or ssh://
    if let Some((scheme, rest)) = typed.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        if scheme_lower != "https" && scheme_lower != "ssh" {
            return Err(INVALID_URL.to_owned());
        }
        if rest.contains('?') || rest.contains('#') {
            return Err(INVALID_URL.to_owned());
        }
        let Some((authority, path_part)) = rest.split_once('/') else {
            return Err(INVALID_URL.to_owned());
        };
        if authority.is_empty() {
            return Err(INVALID_URL.to_owned());
        }
        let host_port = if let Some((userinfo, hp)) = authority.split_once('@') {
            if scheme_lower == "https" || userinfo.is_empty() || userinfo.contains(':') {
                return Err(INVALID_URL.to_owned());
            }
            hp
        } else {
            authority
        };
        let host = if host_port.starts_with('[') {
            match host_port.find(']') {
                Some(idx) => &host_port[..=idx],
                None => return Err(INVALID_URL.to_owned()),
            }
        } else {
            host_port.split(':').next().unwrap_or("")
        };
        if !is_valid_host(host) || has_unsafe_path_segment(path_part) {
            return Err(INVALID_URL.to_owned());
        }
        let Some(repo) = repo_name_from_path(path_part) else {
            return Err(INVALID_URL.to_owned());
        };
        return Ok((typed.to_owned(), repo));
    }

    // SCP-like: user@host:path
    if let Some((user, rest)) = typed.split_once('@')
        && let Some((host, path_part)) = rest.split_once(':')
        && !user.is_empty()
        && user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && is_valid_host(host)
        && !path_part.is_empty()
        && path_part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'/' | b'-'))
        && !has_unsafe_path_segment(path_part)
        && let Some(repo) = repo_name_from_path(path_part)
    {
        return Ok((typed.to_owned(), repo));
    }

    Err(INVALID_URL.to_owned())
}

fn allow_file_clone(app: &App) -> bool {
    app.env.env_snapshot.get("AIDEN_TEST_ALLOW_FILE_CLONE") == Some("1")
}

/// `~/projects` when it exists as a directory, otherwise `home`.
pub fn default_clone_base_directory(home: &Path) -> PathBuf {
    let projects = home.join("projects");
    if projects.is_dir() { projects } else { home.to_path_buf() }
}

/// Read-only inspection of a typed workspace path (`workspaces:inspectPath`).
pub fn inspect_path(app: &App, query: &str, relative_to_workspace_id: Option<&str>) -> WorkspacePathInspection {
    let relative_base = relative_to_workspace_id
        .and_then(|id| app.workspaces.iter().find(|w| w.id == id))
        .and_then(|w| w.folder_path.as_deref())
        .map(PathBuf::from);
    let target = match parse_workspace_path_input(query, &app.paths.home, relative_base.as_deref()) {
        Ok(p) => p,
        Err((code, reason)) => {
            return WorkspacePathInspection::Invalid { code: code.to_owned(), reason: reason.to_owned() };
        }
    };
    inspect_resolved(&target, &app.workspaces)
}

fn inspect_resolved(target: &Path, workspaces: &[WorkspaceEntry]) -> WorkspacePathInspection {
    match std::fs::metadata(target) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let Some(parent) = target.parent() else {
                return WorkspacePathInspection::Invalid {
                    code: "parent-missing".to_owned(),
                    reason: "The parent folder doesn't exist.".to_owned(),
                };
            };
            match std::fs::metadata(parent) {
                Ok(parent_meta) if parent_meta.is_dir() => {
                    WorkspacePathInspection::Creatable { path: target.to_string_lossy().into_owned() }
                }
                Ok(_) => WorkspacePathInspection::Invalid {
                    code: "parent-not-a-folder".to_owned(),
                    reason: "The parent is a file, not a folder.".to_owned(),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => WorkspacePathInspection::Invalid {
                    code: "parent-missing".to_owned(),
                    reason: "The parent folder doesn't exist.".to_owned(),
                },
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => WorkspacePathInspection::Invalid {
                    code: "permission-denied".to_owned(),
                    reason: "Aiden can't access the parent folder.".to_owned(),
                },
                Err(_) => WorkspacePathInspection::Invalid {
                    code: "unreadable".to_owned(),
                    reason: "Aiden couldn't read that path.".to_owned(),
                },
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => WorkspacePathInspection::Invalid {
            code: "permission-denied".to_owned(),
            reason: "Aiden can't access that folder.".to_owned(),
        },
        Err(_) => WorkspacePathInspection::Invalid {
            code: "unreadable".to_owned(),
            reason: "Aiden couldn't read that path.".to_owned(),
        },
        Ok(meta) if !meta.is_dir() => WorkspacePathInspection::Invalid {
            code: "not-a-folder".to_owned(),
            reason: "That path is a file, not a folder.".to_owned(),
        },
        Ok(_) => {
            let canonical = match std::fs::canonicalize(target) {
                Ok(c) => c,
                Err(_) => {
                    return WorkspacePathInspection::Invalid {
                        code: "unreadable".to_owned(),
                        reason: "Aiden couldn't read that path.".to_owned(),
                    };
                }
            };
            let canonical_str = canonical.to_string_lossy();
            if let Some(existing) = workspaces.iter().find(|w| w.folder_path.as_deref() == Some(canonical_str.as_ref()))
            {
                return WorkspacePathInspection::ExistingWorkspace {
                    workspace_id: existing.id.clone(),
                    path: target.to_string_lossy().into_owned(),
                };
            }
            let is_git_repo = target.join(".git").exists();
            WorkspacePathInspection::Folder { path: target.to_string_lossy().into_owned(), is_git_repo }
        }
    }
}

/// Opens an existing folder or creates one level (`create: true`) and registers it as a workspace.
pub fn open_workspace_path(
    app: &mut App,
    query: &str,
    create: bool,
    relative_to_workspace_id: Option<&str>,
) -> Result<WorkspaceEntry, String> {
    let inspection = inspect_path(app, query, relative_to_workspace_id);
    match inspection {
        WorkspacePathInspection::Invalid { reason, .. } => Err(reason),
        WorkspacePathInspection::ExistingWorkspace { workspace_id, .. } => {
            ComposerHost::select_workspace(app, &workspace_id);
            app.workspaces
                .iter()
                .find(|w| w.id == workspace_id)
                .cloned()
                .ok_or_else(|| "Workspace not found.".to_owned())
        }
        WorkspacePathInspection::Folder { path, .. } => {
            let id = crate::workspaces::add_folder(app, Path::new(&path))?;
            app.reload_workspaces();
            ComposerHost::select_workspace(app, &id);
            app.workspaces.iter().find(|w| w.id == id).cloned().ok_or_else(|| "Workspace not found.".to_owned())
        }
        WorkspacePathInspection::Creatable { path } => {
            if !create {
                return Err("That folder doesn't exist yet.".to_owned());
            }
            let target = PathBuf::from(&path);
            let mut created = true;
            if let Err(err) = std::fs::create_dir(&target) {
                if err.kind() == std::io::ErrorKind::AlreadyExists {
                    created = false;
                } else if err.kind() == std::io::ErrorKind::PermissionDenied {
                    return Err("Aiden doesn't have permission to create a folder there.".to_owned());
                } else {
                    return Err("Aiden couldn't create that folder.".to_owned());
                }
            }
            match crate::workspaces::add_folder(app, &target) {
                Ok(id) => {
                    app.reload_workspaces();
                    ComposerHost::select_workspace(app, &id);
                    app.workspaces.iter().find(|w| w.id == id).cloned().ok_or_else(|| "Workspace not found.".to_owned())
                }
                Err(err) => {
                    if created {
                        drop(std::fs::remove_dir(&target));
                    }
                    Err(err)
                }
            }
        }
    }
}

/// Preview a clone URL and its default destination (`workspaces:clonePreview`).
pub fn preview_clone(app: &App, url: &str) -> WorkspaceClonePreview {
    match parse_clone_url(url, allow_file_clone(app)) {
        Ok((normalized_url, repo_name)) => {
            let base = default_clone_base_directory(&app.paths.home);
            let destination = base.join(&repo_name).to_string_lossy().into_owned();
            WorkspaceClonePreview::Ok { url: normalized_url, repo_name, destination }
        }
        Err(reason) => WorkspaceClonePreview::Invalid { code: "invalid-url".to_owned(), reason },
    }
}

fn check_destination(destination: &Path) -> Result<bool, WorkspaceCloneOutcome> {
    let fail =
        |code: &str, reason: &str| WorkspaceCloneOutcome::Err { code: code.to_owned(), reason: reason.to_owned() };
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

fn parse_progress_line(line: &str) -> Option<(String, Option<u8>)> {
    let trimmed = line.trim();
    let trimmed = trimmed.strip_prefix("remote:").map_or(trimmed, str::trim);
    let (phase, rest) = trimmed.split_once(':')?;
    let phase = phase.trim();
    if phase.is_empty() || !phase.bytes().all(|b| b.is_ascii_alphabetic() || b == b' ') {
        return None;
    }
    let pct_str = rest.trim().split('%').next()?.trim();
    let pct = pct_str.parse::<u8>().ok().filter(|v| *v <= 100);
    Some((phase.to_owned(), pct))
}

fn classify_clone_failure(stderr: &str) -> (&'static str, &'static str) {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("host key verification failed") || lower.contains("remote host identification has changed") {
        ("host-key", "The host's SSH key isn't trusted yet. Connect to it once from Terminal, then try again.")
    } else if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("terminal prompts disabled")
        || lower.contains("permission denied (")
        || lower.contains("http 401")
        || lower.contains("http 403")
    {
        ("auth-failed", "Git couldn't sign in. Check your Git credentials or SSH key for that host.")
    } else if lower.contains("repository not found")
        || lower.contains("does not appear to be a git repository")
        || lower.contains("not found")
        || lower.contains("http 404")
    {
        ("not-found", "That repository wasn't found, or you don't have access to it.")
    } else if lower.contains("could not resolve host")
        || lower.contains("connection refused")
        || lower.contains("connection timed out")
        || lower.contains("network is unreachable")
        || lower.contains("failed to connect")
    {
        ("network", "Git couldn't reach that host. Check the URL and your connection.")
    } else {
        ("failed", "Git couldn't clone that repository.")
    }
}

fn remove_staging(staging: &Path, token: &str) {
    let marker = staging.join(CLONE_OWNER_MARKER);
    let ok = std::fs::symlink_metadata(staging).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        && std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
        && std::fs::read_to_string(&marker).is_ok_and(|s| s == token);
    if ok {
        drop(std::fs::remove_dir_all(staging));
    }
}

/// Starts a staged `git clone` on a background thread (`workspaces:clone`).
pub fn start_clone(app: &mut App, request: WorkspaceCloneRequest) -> Option<WorkspaceCloneOutcome> {
    let fail = |code: &str, reason: String| Some(WorkspaceCloneOutcome::Err { code: code.to_owned(), reason });
    let (url, repo_name) = match parse_clone_url(&request.url, allow_file_clone(app)) {
        Ok(pair) => pair,
        Err(reason) => return fail("invalid-url", reason),
    };
    let destination = match request.destination.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => default_clone_base_directory(&app.paths.home).join(&repo_name),
        Some(dest) => match parse_workspace_path_input(dest, &app.paths.home, None) {
            Ok(p) => p,
            Err((_, reason)) => return fail("invalid-destination", reason.to_owned()),
        },
    };
    if destination.parent().is_none() {
        return fail("invalid-destination", "Choose a folder for the repository.".to_owned());
    }
    if destination.components().any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case(".git")) {
        return fail("invalid-destination", "Choose a folder that isn't named .git.".to_owned());
    }
    if let WorkspacePathInspection::Invalid { reason, .. } = inspect_resolved(&destination, &app.workspaces) {
        return fail("invalid-destination", reason);
    }
    if let Err(err) = check_destination(&destination) {
        return Some(err);
    }
    let parent = destination.parent().unwrap_or(&app.paths.home).to_path_buf();
    let Ok(canonical_parent) = std::fs::canonicalize(&parent) else {
        return fail(
            "invalid-destination",
            "Aiden can't read the folder that would contain the repository.".to_owned(),
        );
    };
    let name = destination.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let dest_key = canonical_parent.join(name);
    {
        let mut active = app.workspace_clones.active_destinations.lock().unwrap_or_else(|e| e.into_inner());
        if !active.insert(dest_key.clone()) {
            return fail("busy", "A clone into that folder is already running.".to_owned());
        }
    }

    let token = CancelToken::new();
    app.workspace_clones.tokens.insert(request.clone_id.clone(), token.clone());
    let active_destinations = app.workspace_clones.active_destinations.clone();
    let ui = app.services.ui.clone();
    let env_snapshot = app.env.env_snapshot.clone();
    let exec_platform = match app.env.platform {
        aiden_core::Platform::MacOs => ExecPlatform::Darwin,
        aiden_core::Platform::Linux | aiden_core::Platform::Other => ExecPlatform::Linux,
    };
    let clock = app.env.clock.clone();
    let clone_id = request.clone_id;
    let marker_token = app.env.ids.uuid();
    let staging = canonical_parent.join(format!(".aiden-clone-{marker_token}"));
    // Tests clone local `file://` fixtures (`extraConfig` in the TS runner's tests).
    let extra_config: Vec<(String, String)> =
        if allow_file_clone(app) { vec![("protocol.file.allow".to_owned(), "always".to_owned())] } else { Vec::new() };

    std::thread::spawn(move || {
        let outcome = run_staged_clone(
            &clone_id,
            &url,
            &destination,
            &staging,
            &marker_token,
            &env_snapshot,
            exec_platform,
            clock,
            &token,
            &ui,
            &extra_config,
        );
        active_destinations.lock().unwrap_or_else(|e| e.into_inner()).remove(&dest_key);
        ui.send(UiEvent::App(AppEvent::WorkspaceCloneFinished {
            clone_id,
            destination: destination.to_string_lossy().into_owned(),
            result: outcome,
        }));
    });
    None
}

/// `gitCloneArguments`' config: hooks off and the `ext::`, `fd::` and local transports refused,
/// then `extra` (later entries win).
fn git_clone_config_args(extra: &[(String, String)]) -> Vec<String> {
    let dev_null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut config: Vec<(String, String)> = vec![
        ("core.hooksPath".to_owned(), dev_null.to_owned()),
        ("protocol.ext.allow".to_owned(), "never".to_owned()),
        ("protocol.fd.allow".to_owned(), "never".to_owned()),
        ("protocol.file.allow".to_owned(), "never".to_owned()),
    ];
    config.extend(extra.iter().cloned());
    config.into_iter().flat_map(|(key, value)| ["-c".to_owned(), format!("{key}={value}")]).collect()
}

/// `createProcessGroupTerminator`: stop Git and every helper it started.
fn kill_clone_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let _ignored = Command::new("/bin/sh")
            .args(["-c", "kill -9 -\"$1\" 2>/dev/null", "sh", pid.as_str()])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ignored = child.kill();
    let _ignored = child.wait();
}

#[allow(clippy::too_many_arguments)]
fn run_staged_clone(
    clone_id: &str,
    url: &str,
    destination: &Path,
    staging: &Path,
    marker_token: &str,
    env_snapshot: &aiden_core::EnvSnapshot,
    platform: ExecPlatform,
    clock: Arc<dyn aiden_core::Clock>,
    cancel: &CancelToken,
    ui: &crate::app::UiSender,
    extra_config: &[(String, String)],
) -> Result<(), WorkspaceCloneOutcome> {
    let err_out =
        |code: &str, reason: &str| WorkspaceCloneOutcome::Err { code: code.to_owned(), reason: reason.to_owned() };
    if std::fs::create_dir(staging).is_err() || std::fs::write(staging.join(CLONE_OWNER_MARKER), marker_token).is_err()
    {
        drop(std::fs::remove_dir_all(staging));
        return Err(err_out("invalid-destination", "Aiden couldn't create a folder for the clone there."));
    }

    let resolver = GitExecutableResolver::system(Arc::clone(&clock));
    let staging_str = staging.to_string_lossy();
    let git_bin = match resolver.resolve("git", &staging_str, env_snapshot, Some(cancel)) {
        Ok(p) => p,
        Err(_) => {
            remove_staging(staging, marker_token);
            return Err(err_out("git-unavailable", "Aiden couldn't run Git. Install Git and try again."));
        }
    };
    if cancel.is_cancelled() {
        remove_staging(staging, marker_token);
        return Err(err_out("cancelled", "Clone cancelled."));
    }

    let git_env = git_environment(env_snapshot, platform, true);
    let repo_dir = staging.join(CLONE_STAGING_REPO);
    let mut cmd = Command::new(&git_bin);
    cmd.args(git_clone_config_args(extra_config))
        .args(["clone", "--progress", "--", url])
        .arg(&repo_dir)
        .current_dir(staging)
        .env_clear()
        .envs(&git_env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // `detached: true`: Git's transport helpers join the group, so cancel stops them all.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = match aiden_core::spawn_lock::spawn(&mut cmd) {
        Ok(c) => c,
        Err(_) => {
            remove_staging(staging, marker_token);
            return Err(err_out("git-unavailable", "Aiden couldn't run Git. Install Git and try again."));
        }
    };

    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stderr_reader = child.stderr.take().map(|stderr| {
        let ui = ui.clone();
        let clone_id = clone_id.to_owned();
        let tail = stderr_tail.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 256];
            while let Ok(n) = std::io::Read::read(&mut reader, &mut chunk) {
                if n == 0 {
                    break;
                }
                for &b in &chunk[..n] {
                    if b == b'\r' || b == b'\n' {
                        let line = String::from_utf8_lossy(&buf).into_owned();
                        buf.clear();
                        if !line.trim().is_empty() {
                            if let Some((phase, percent)) = parse_progress_line(&line) {
                                ui.send(UiEvent::App(AppEvent::WorkspaceCloneProgress {
                                    progress: WorkspaceCloneProgress { clone_id: clone_id.clone(), phase, percent },
                                }));
                            }
                            let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                            t.push_str(&line);
                            t.push('\n');
                            if t.len() > 8192 {
                                let keep = t.len() - 4096;
                                t.drain(..keep);
                            }
                        }
                    } else {
                        buf.push(b);
                    }
                }
            }
            if !buf.is_empty() {
                let line = String::from_utf8_lossy(&buf);
                let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                t.push_str(&line);
            }
        })
    });

    let started = clock.monotonic();
    let status = loop {
        if cancel.is_cancelled() {
            kill_clone_group(&mut child);
            if let Some(h) = stderr_reader {
                drop(h.join());
            }
            remove_staging(staging, marker_token);
            return Err(err_out("cancelled", "Clone cancelled."));
        }
        if clock.monotonic().saturating_sub(started) > CLONE_TIMEOUT {
            kill_clone_group(&mut child);
            if let Some(h) = stderr_reader {
                drop(h.join());
            }
            remove_staging(staging, marker_token);
            return Err(err_out("timeout", "The clone took too long and was stopped."));
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            // Polls a real OS child process on this worker thread (as `turns/goals.rs` does).
            #[allow(clippy::disallowed_methods, reason = "polls a real OS child process on its own thread")]
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                kill_clone_group(&mut child);
                remove_staging(staging, marker_token);
                return Err(err_out("failed", "Git couldn't clone that repository."));
            }
        }
    };
    if let Some(h) = stderr_reader {
        drop(h.join());
    }

    if !status.success() {
        let tail = stderr_tail.lock().unwrap_or_else(|e| e.into_inner()).clone();
        remove_staging(staging, marker_token);
        let (code, reason) = classify_clone_failure(&tail);
        return Err(err_out(code, reason));
    }

    if cancel.is_cancelled() {
        remove_staging(staging, marker_token);
        return Err(err_out("cancelled", "Clone cancelled."));
    }

    // Publish <staging>/repo -> destination.
    let appeared = err_out(
        "destination-exists",
        "Something appeared in the destination folder during the clone, so the clone was discarded.",
    );
    match check_destination(destination) {
        Ok(true) => {
            if std::fs::remove_dir(destination).is_err() {
                remove_staging(staging, marker_token);
                return Err(appeared);
            }
        }
        Ok(false) => {}
        Err(_) => {
            remove_staging(staging, marker_token);
            return Err(appeared);
        }
    }
    if std::fs::rename(&repo_dir, destination).is_err() {
        remove_staging(staging, marker_token);
        return Err(appeared);
    }
    remove_staging(staging, marker_token);
    Ok(())
}

/// Applies a completed background clone on the UI thread: registers the workspace and delivers
/// the outcome to the composer picker.
pub fn apply_clone_finished(
    app: &mut App,
    clone_id: &str,
    destination: &str,
    result: Result<(), WorkspaceCloneOutcome>,
    tx: &mut rune::Tx,
) {
    app.workspace_clones.finish(clone_id);
    let outcome = match result {
        Ok(()) => match crate::workspaces::add_folder(app, Path::new(destination)) {
            Ok(id) => {
                app.reload_workspaces();
                match app.workspaces.iter().find(|w| w.id == id).cloned() {
                    Some(workspace) => WorkspaceCloneOutcome::Ok { workspace, destination: destination.to_owned() },
                    None => WorkspaceCloneOutcome::Err {
                        code: "register-failed".to_owned(),
                        reason: "The repository was cloned, but Aiden couldn't add it as a workspace.".to_owned(),
                    },
                }
            }
            Err(err) => WorkspaceCloneOutcome::Err {
                code: "register-failed".to_owned(),
                reason: format!("The repository was cloned, but Aiden couldn't add it as a workspace: {err}"),
            },
        },
        Err(err) => err,
    };
    aiden_feature_composer::deliver_clone_outcome(app, clone_id, outcome, tx);
    app.sync();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppPaths, LaunchEnv};
    use aiden_core::{EnvSnapshot, FakeClock, Platform, SequentialIds};
    use std::sync::Arc;

    fn test_app(allow_file_clone: bool) -> (App, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            user_data: dir.path().join("userData"),
            config_dir: dir.path().join("aiden"),
            home: dir.path().join("home"),
        };
        std::fs::create_dir_all(&paths.user_data).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::create_dir_all(&paths.home).unwrap();
        crate::launch::bootstrap(&paths).unwrap();
        // A fixed environment: system git on a standard PATH, and HOME in the temp profile so the
        // person's git config never reaches the test.
        let mut pairs = vec![
            ("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin".to_owned()),
            ("HOME".to_owned(), paths.home.to_string_lossy().into_owned()),
        ];
        if allow_file_clone {
            pairs.push(("AIDEN_TEST_ALLOW_FILE_CLONE".to_owned(), "1".to_owned()));
        }
        let env = LaunchEnv {
            platform: Platform::current(),
            env_snapshot: EnvSnapshot::from_pairs(pairs),
            clock: Arc::new(FakeClock::new(1_767_225_600_000)),
            ids: Arc::new(SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.2.0".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        crate::providers::services::install_memory_keyring_for_test();
        (App::new(paths, env), dir)
    }

    #[test]
    fn parse_clone_url_matches_ts_security_rules() {
        assert_eq!(
            parse_clone_url("acme/widget", false),
            Ok(("https://github.com/acme/widget.git".to_owned(), "widget".to_owned()))
        );
        assert_eq!(
            parse_clone_url("https://example.com/org/repo.git", false),
            Ok(("https://example.com/org/repo.git".to_owned(), "repo".to_owned()))
        );
        assert_eq!(
            parse_clone_url("git@github.com:acme/widget.git", false),
            Ok(("git@github.com:acme/widget.git".to_owned(), "widget".to_owned()))
        );
        // Rejects file:// in production, plain http, options, ext::, .git repo name.
        assert!(parse_clone_url("file:///tmp/repo", false).is_err());
        assert!(parse_clone_url("http://example.com/org/repo", false).is_err());
        assert!(parse_clone_url("--upload-pack=evil", false).is_err());
        assert!(parse_clone_url("ext::sh -c evil", false).is_err());
        assert!(parse_clone_url("acme/.git.git", false).is_err());
        // Local file:// allowed only when test flag is set.
        assert_eq!(
            parse_clone_url("file:///tmp/demo-repo.git", true),
            Ok(("file:///tmp/demo-repo.git".to_owned(), "demo-repo".to_owned()))
        );
    }

    #[test]
    fn typed_path_inspect_and_create_folder_one_level() {
        let (mut app, _dir) = test_app(false);
        assert!(ComposerHost::supports_workspace_clone(&app));
        let new_dir = app.paths.home.join("fresh-project");
        let query = new_dir.to_string_lossy().into_owned();
        assert_eq!(inspect_path(&app, &query, None), WorkspacePathInspection::Creatable { path: query.clone() });
        // Without create: true, refuses to create.
        assert!(open_workspace_path(&mut app, &query, false, None).is_err());
        assert!(!new_dir.exists());
        // With create: true, creates one level and registers + selects workspace.
        let ws = open_workspace_path(&mut app, &query, true, None).expect("create folder workspace");
        assert!(new_dir.is_dir());
        assert_eq!(ws.name, "fresh-project");
        assert!(app.workspaces.iter().any(|w| w.id == ws.id));
    }

    #[test]
    fn desktop_clone_from_local_file_repo_registers_and_selects_workspace() {
        let (mut app, dir) = test_app(true);
        let seed_repo = dir.path().join("seed-repo");
        std::fs::create_dir_all(&seed_repo).unwrap();
        let run_git = |cwd: &Path, args: &[&str]| {
            let status = Command::new("git").args(args).current_dir(cwd).status().expect("git");
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&seed_repo, &["init"]);
        run_git(&seed_repo, &["config", "user.email", "test@example.com"]);
        run_git(&seed_repo, &["config", "user.name", "Test"]);
        std::fs::write(seed_repo.join("README.md"), "hello\n").unwrap();
        run_git(&seed_repo, &["add", "README.md"]);
        run_git(&seed_repo, &["commit", "-m", "init"]);

        let file_url = format!("file://{}", seed_repo.display());
        let preview = preview_clone(&app, &file_url);
        let WorkspaceClonePreview::Ok { destination, repo_name, .. } = preview else {
            panic!("expected Ok preview, got {preview:?}");
        };
        assert_eq!(repo_name, "seed-repo");
        assert!(!Path::new(&destination).exists(), "preview never touches disk");

        let clone_id = "clone-local-0001".to_owned();
        app.composer.picker.clone_id = Some(clone_id.clone());
        let sync_res = start_clone(
            &mut app,
            WorkspaceCloneRequest { clone_id: clone_id.clone(), url: file_url, destination: Some(destination.clone()) },
        );
        assert!(sync_res.is_none(), "clone runs asynchronously");

        // Each wait is bounded; a missing finish event fails the test below.
        let mut finished = false;
        while !finished {
            let Ok(ev) = app.services.events.recv_timeout(Duration::from_secs(15)) else { break };
            if let UiEvent::App(AppEvent::WorkspaceCloneFinished { clone_id: cid, destination: dest, result }) = ev {
                assert_eq!(cid, clone_id);
                assert!(result.is_ok(), "clone failed: {result:?}");
                let id = crate::workspaces::add_folder(&mut app, Path::new(&dest)).expect("register");
                app.reload_workspaces();
                ComposerHost::select_workspace(&mut app, &id);
                finished = true;
            }
        }
        assert!(finished, "local file:// clone did not complete in time");
        assert!(Path::new(&destination).join("README.md").is_file());
        assert!(app.workspaces.iter().any(|w| w.name == "seed-repo"));
    }
}
