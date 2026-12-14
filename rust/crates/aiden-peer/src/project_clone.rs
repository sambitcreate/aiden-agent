//! Port of `main/services/peer-project-file-io.ts`, `main/services/peer-project-source.ts`, and
//! `main/handlers/peer-project-clone.ts`: fd-confined, symlink/FIFO/hardlink-safe environment
//! file I/O (via `rustix::fs::openat` with `O_NOFOLLOW | O_NONBLOCK`) and repository inspection.

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use aiden_remote_host::workspaces::parse_clone_url;
use async_trait::async_trait;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::types::{
    PEER_PROJECT_FILE_MAX_BYTES, PEER_PROJECT_FILES_MAX_BYTES, PEER_PROJECT_FILES_MAX_COUNT, PeerProjectFile,
    PeerProjectFileInfo, PeerProjectSource, is_peer_project_environment_file,
};

pub use aiden_remote_host::peer_project_file_io::{
    PeerProjectFileIdentity, PeerProjectRootIdentity, assert_peer_project_root, capture_peer_project_root,
    read_peer_project_file,
};

/// Atomically creates a private (`0o600`), non-overwriting environment file directly beneath
/// `root` (`createPeerProjectFile`), stopping when `signal` is cancelled.
pub fn create_peer_project_file(
    root: &PeerProjectRootIdentity,
    name: &str,
    content: &str,
    signal: &CancellationToken,
) -> Result<(), String> {
    aiden_remote_host::peer_project_file_io::create_peer_project_file(root, name, content, &|| signal.is_cancelled())
}

/// Workspace lookup record needed by [`PeerProjectSourceService`].
#[derive(Debug, Clone)]
pub struct ProjectWorkspaceRecord {
    pub id: String,
    pub name: String,
    pub folder_path: Option<PathBuf>,
}

/// Pluggable Git command runner for project source inspection.
#[async_trait]
pub trait PeerProjectGit: Send + Sync {
    async fn run(&self, cwd: &Path, args: &[&str]) -> Result<String, String>;
}

/// Production Git runner matching `peerProjectGit` (isolated env, `core.fsmonitor=false`, 5s timeout).
pub struct SystemPeerProjectGit;

#[async_trait]
impl PeerProjectGit for SystemPeerProjectGit {
    async fn run(&self, cwd: &Path, args: &[&str]) -> Result<String, String> {
        let mut cmd = Command::new("git");
        cmd.arg("-c").arg("core.fsmonitor=false").args(args).current_dir(cwd);
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_CONFIG",
            "GIT_CONFIG_COUNT",
        ] {
            cmd.env_remove(key);
        }
        cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0");
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = tokio::time::timeout(std::time::Duration::from_secs(5), cmd.output())
            .await
            .map_err(|_| "git timed out".to_owned())?
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("git failed".to_owned());
        }
        if output.stdout.len() > 64 * 1024 {
            return Err("git output too large".to_owned());
        }
        String::from_utf8(output.stdout).map_err(|_| "git non-utf8 output".to_owned())
    }
}

/// Extracts the primary remote URL (`origin` preferred, else first alphabetically) from `git remote -v`.
pub fn primary_remote_url(remote_v_output: &str) -> Option<String> {
    let mut origin: Option<String> = None;
    let mut others: Vec<(String, String)> = Vec::new();
    for line in remote_v_output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(url)) = (parts.next(), parts.next()) else {
            continue;
        };
        let kind = parts.next().unwrap_or("");
        if kind == "(push)" {
            continue;
        }
        if name == "origin" {
            origin = Some(url.to_owned());
            break;
        }
        others.push((name.to_owned(), url.to_owned()));
    }
    if origin.is_some() {
        return origin;
    }
    others.sort_by(|a, b| a.0.cmp(&b.0));
    others.into_iter().next().map(|(_, url)| url)
}

/// Extracts the repository leaf name from a validated clone URL.
pub fn repository_name_from_url(url: &str) -> String {
    let tail = url.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or("repository");
    let stripped = tail.strip_suffix(".git").unwrap_or(tail);
    if stripped.is_empty() { "repository".to_owned() } else { stripped.to_owned() }
}

/// Workspace lookup port for [`PeerProjectSourceService`].
#[async_trait]
pub trait WorkspaceLookup: Send + Sync {
    async fn get_workspace(&self, id: &str) -> Result<Option<ProjectWorkspaceRecord>, String>;
}

/// Inspects a local Git project and reads explicitly selected ignored env files (`createPeerProjectSource`).
pub struct PeerProjectSourceService {
    workspaces: Arc<dyn WorkspaceLookup>,
    git: Arc<dyn PeerProjectGit>,
}

impl PeerProjectSourceService {
    /// Creates a project source service.
    pub fn new(workspaces: Arc<dyn WorkspaceLookup>, git: Option<Arc<dyn PeerProjectGit>>) -> Self {
        Self { workspaces, git: git.unwrap_or_else(|| Arc::new(SystemPeerProjectGit)) }
    }

    async fn inspect(&self, id: &str) -> Result<(PeerProjectRootIdentity, PeerProjectSource), String> {
        let workspace = self
            .workspaces
            .get_workspace(id)
            .await?
            .ok_or_else(|| "Choose a project with a repository folder.".to_owned())?;
        let folder_path =
            workspace.folder_path.as_deref().ok_or_else(|| "Choose a project with a repository folder.".to_owned())?;
        let root = capture_peer_project_root(folder_path)?;
        let toplevel = self
            .git
            .run(&root.path, &["rev-parse", "--show-toplevel"])
            .await
            .map_err(|_| "Choose a project at its Git repository root.".to_owned())?;
        let toplevel_real = std::fs::canonicalize(toplevel.trim())
            .map_err(|_| "Choose a project at its Git repository root.".to_owned())?;
        if toplevel_real != root.path {
            return Err("Choose a project at its Git repository root.".to_owned());
        }
        assert_peer_project_root(&root).map_err(|_| "Choose a project at its Git repository root.".to_owned())?;
        let remotes = self
            .git
            .run(&root.path, &["remote", "-v"])
            .await
            .map_err(|_| "Choose a project at its Git repository root.".to_owned())?;
        assert_peer_project_root(&root).map_err(|_| "Choose a project at its Git repository root.".to_owned())?;
        let remote = primary_remote_url(&remotes).unwrap_or_default();
        let url = parse_clone_url(&remote)
            .ok_or_else(|| "This project needs a credential-free HTTPS or SSH Git remote.".to_owned())?;
        let repository_name = repository_name_from_url(&url);

        let mut names: Vec<String> = Vec::new();
        let entries = std::fs::read_dir(&root.path).map_err(|_| "Could not read project folder.".to_owned())?;
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string()
                && is_peer_project_environment_file(&name)
            {
                names.push(name);
            }
        }
        names.sort();

        let mut files: Vec<PeerProjectFileInfo> = Vec::new();
        for name in names {
            let meta = match std::fs::symlink_metadata(root.path.join(&name)) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !meta.file_type().is_file() || meta.nlink() != 1 || meta.len() as usize > PEER_PROJECT_FILE_MAX_BYTES {
                continue;
            }
            if self.git.run(&root.path, &["check-ignore", "-q", "--", &name]).await.is_err() {
                assert_peer_project_root(&root)?;
                continue;
            }
            assert_peer_project_root(&root)?;
            if files.len() < PEER_PROJECT_FILES_MAX_COUNT {
                files.push(PeerProjectFileInfo { name, bytes: meta.len() as usize });
            }
        }
        assert_peer_project_root(&root)?;
        Ok((root, PeerProjectSource { name: workspace.name, url, repository_name, files }))
    }

    /// Returns metadata-only preview (file contents never cross into renderer preview).
    pub async fn preview(&self, id: &str) -> Result<PeerProjectSource, String> {
        Ok(self.inspect(id).await?.1)
    }

    /// Reads the selected ignored environment files for transport to the destination peer.
    pub async fn read(
        &self,
        id: &str,
        selected: &[String],
    ) -> Result<(PeerProjectSource, Vec<PeerProjectFile>), String> {
        let mut seen = HashSet::new();
        if selected.len() > PEER_PROJECT_FILES_MAX_COUNT
            || selected.iter().any(|n| !is_peer_project_environment_file(n) || !seen.insert(n.as_str()))
        {
            return Err("Choose valid environment files to copy.".to_owned());
        }
        let (root, source) = self.inspect(id).await?;
        if selected.iter().any(|name| !source.files.iter().any(|f| &f.name == name)) {
            return Err("The environment file list changed. Open the transfer again.".to_owned());
        }
        let mut files = Vec::with_capacity(selected.len());
        let mut total: usize = 0;
        for name in selected {
            assert_peer_project_root(&root)?;
            let meta = std::fs::symlink_metadata(root.path.join(name))
                .map_err(|_| "An environment file changed or is too large.".to_owned())?;
            if !meta.file_type().is_file() || meta.nlink() != 1 || meta.len() as usize > PEER_PROJECT_FILE_MAX_BYTES {
                return Err("An environment file changed or is too large.".to_owned());
            }
            let buf =
                read_peer_project_file(&root, name, PeerProjectFileIdentity { device: meta.dev(), inode: meta.ino() })?;
            total = total.saturating_add(buf.len());
            if total > PEER_PROJECT_FILES_MAX_BYTES {
                return Err("The selected environment files exceed the transfer limit.".to_owned());
            }
            let content =
                String::from_utf8(buf).map_err(|_| "Only UTF-8 environment text files can be copied.".to_owned())?;
            if content.contains('\0') {
                return Err("Only UTF-8 environment text files can be copied.".to_owned());
            }
            files.push(PeerProjectFile { name: name.clone(), content });
        }
        assert_peer_project_root(&root)?;
        Ok((source, files))
    }
}
