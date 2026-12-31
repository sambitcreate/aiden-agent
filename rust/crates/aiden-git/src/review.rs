//! `GitService.review` / `diff`: workspace review files, per-file diffs, the authoritative
//! content snapshot a commit must match, and the descriptor-bound working-copy statistics that
//! never follow a replaced link or trust a stat read before content.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use aiden_json::{Object, Value};
use sha2::{Digest, Sha256};

use crate::cancel::{CancelToken, cancelled};
use crate::error::{GitError, GitErrorCode};
use crate::parse::{ReviewFile, ReviewFileStatus, parse_git_numstat, parse_git_review_status, parse_git_status};
use crate::service::{GitService, RepositoryPaths, RunOptions};

/// The snapshot hash's domain separator (`reviewSnapshot`).
const REVIEW_SNAPSHOT_DOMAIN: &[u8] = b"aiden-git-review-v1\0";

/// `GitReviewFile` with its working-copy statistics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewEntry {
    /// Workspace-relative path.
    pub path: String,
    /// The pre-rename path.
    pub previous_path: Option<String>,
    /// The status.
    pub status: ReviewFileStatus,
    /// Staged changes present.
    pub staged: bool,
    /// Unstaged changes present.
    pub unstaged: bool,
    /// Added lines (unknown for binary or unreadable files).
    pub additions: Option<u64>,
    /// Deleted lines (unknown for binary or unreadable files).
    pub deletions: Option<u64>,
    /// Git counts the file as binary.
    pub binary: bool,
}

impl ReviewEntry {
    fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("path", self.path.as_str().into());
        if let Some(previous) = &self.previous_path {
            o.insert("previousPath", previous.as_str().into());
        }
        o.insert("status", self.status.as_str().into());
        o.insert("staged", self.staged.into());
        o.insert("unstaged", self.unstaged.into());
        if let Some(additions) = self.additions {
            o.insert("additions", Value::Number(additions as f64));
        }
        if let Some(deletions) = self.deletions {
            o.insert("deletions", Value::Number(deletions as f64));
        }
        if self.binary {
            o.insert("binary", true.into());
        }
        Value::Object(o)
    }
}

/// `GitReviewSummary`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewSummary {
    /// Changed files.
    pub file_count: u64,
    /// Added lines across files that have statistics.
    pub additions: u64,
    /// Deleted lines across files that have statistics.
    pub deletions: u64,
    /// Files whose statistics are unknown.
    pub unavailable_stats: u64,
    /// Files with staged changes.
    pub staged_files: u64,
    /// Files with unstaged changes.
    pub unstaged_files: u64,
    /// Conflicted files.
    pub conflicted_files: u64,
}

impl ReviewSummary {
    /// The IPC shape.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("fileCount", Value::Number(self.file_count as f64));
        o.insert("additions", Value::Number(self.additions as f64));
        o.insert("deletions", Value::Number(self.deletions as f64));
        o.insert("unavailableStats", Value::Number(self.unavailable_stats as f64));
        o.insert("stagedFiles", Value::Number(self.staged_files as f64));
        o.insert("unstagedFiles", Value::Number(self.unstaged_files as f64));
        o.insert("conflictedFiles", Value::Number(self.conflicted_files as f64));
        Value::Object(o)
    }
}

/// `review.commit`: whether Aiden may commit, why not, and the snapshot it must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitState {
    /// Commit is allowed.
    pub allowed: bool,
    /// Why it is not (or the first blocker).
    pub reason: Option<String>,
    /// The authoritative content snapshot.
    pub snapshot: Option<String>,
    /// Every reviewed file was captured inside the snapshot bound.
    pub snapshot_complete: bool,
    /// The workspace folder is the repository root.
    pub repository_root: bool,
}

impl CommitState {
    fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("allowed", self.allowed.into());
        if let Some(reason) = &self.reason {
            o.insert("reason", reason.as_str().into());
        }
        if let Some(snapshot) = &self.snapshot {
            o.insert("snapshot", snapshot.as_str().into());
        }
        o.insert("snapshotComplete", self.snapshot_complete.into());
        o.insert("repositoryRoot", self.repository_root.into());
        Value::Object(o)
    }
}

/// `GitReview`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitReview {
    /// The folder is inside a work tree.
    pub is_repo: bool,
    /// The current branch.
    pub branch: Option<String>,
    /// The changed files.
    pub files: Vec<ReviewEntry>,
    /// Aggregated counts.
    pub summary: ReviewSummary,
    /// Commit admission.
    pub commit: CommitState,
}

impl GitReview {
    /// The IPC shape.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("isRepo", self.is_repo.into());
        if let Some(branch) = &self.branch {
            o.insert("branch", branch.as_str().into());
        }
        o.insert("files", Value::Array(self.files.iter().map(ReviewEntry::to_value).collect()));
        o.insert("summary", self.summary.to_value());
        o.insert("commit", self.commit.to_value());
        Value::Object(o)
    }
}

/// `GitFileDiff`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileDiff {
    /// The workspace-relative path.
    pub path: String,
    /// The unified patch.
    pub patch: String,
    /// The file is binary.
    pub binary: bool,
    /// The patch was cut at the output bound.
    pub truncated: bool,
}

impl FileDiff {
    /// The IPC shape.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("path", self.path.as_str().into());
        o.insert("patch", self.patch.as_str().into());
        o.insert("binary", self.binary.into());
        o.insert("truncated", self.truncated.into());
        Value::Object(o)
    }
}

/// `GitDiffInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffInput {
    /// The review's authoritative snapshot.
    pub expected_snapshot: String,
    /// The workspace-relative path to show.
    pub path: String,
}

struct SnapshotCapture {
    complete: bool,
    value: Option<String>,
    symlink_stats: HashMap<String, (String, u64)>,
}

/// What `reviewSnapshotOnly` returns.
struct SnapshotOnly {
    status: crate::parse::ParsedStatus,
    files: Vec<ReviewEntry>,
    has_head: bool,
    snapshot: SnapshotCapture,
}

/// Normalize a lexical join without touching disk (`path.resolve` + containment check).
fn lexical_join(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.contains('\0') || Path::new(relative).is_absolute() {
        return None;
    }
    let mut out = root.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    out.starts_with(root).then_some(out)
}

pub(crate) fn lexical_workspace_path_public(root: &Path, relative: &str) -> Option<PathBuf> {
    lexical_join(root, relative)
}

fn lexical_workspace_path(root: &Path, relative: &str) -> Result<PathBuf, GitError> {
    lexical_join(root, relative)
        .ok_or_else(|| GitError::new(GitErrorCode::CommandFailed, "Choose a changed file inside the workspace."))
}

/// `countTextLines`: newline-terminated lines, an unterminated last line counts.
fn count_text_lines(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let mut lines = text.split('\n').count() as u64;
    if text.ends_with('\n') {
        lines -= 1;
    }
    lines
}

/// `reviewFileSignature`: dev, inode, mode, size and nanosecond mtime/ctime (`mtimeNs`, `ctimeNs`).
fn file_signature(metadata: &std::fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        signature_of(
            [metadata.dev(), metadata.ino(), u64::from(metadata.mode()), metadata.size()],
            (metadata.mtime(), metadata.mtime_nsec()),
            (metadata.ctime(), metadata.ctime_nsec()),
        )
    }
    #[cfg(not(unix))]
    {
        format!("{}:{}:{:?}", metadata.len(), metadata.modified().is_ok(), metadata.modified().ok())
    }
}

/// `dev:ino:mode:size:mtimeNs:ctimeNs`, with each time as whole nanoseconds since the epoch.
#[cfg(unix)]
fn signature_of(fields: [u64; 4], mtime: (i64, i64), ctime: (i64, i64)) -> String {
    let nanos = |(seconds, nanoseconds): (i64, i64)| i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds);
    let [dev, ino, mode, size] = fields;
    format!("{dev}:{ino}:{mode}:{size}:{}:{}", nanos(mtime), nanos(ctime))
}

/// `workspaceRelativeStatusPath`: status paths are repository-relative; the review is
/// workspace-relative.
fn workspace_relative_status_path(repo: &RepositoryPaths, git_path: &str) -> String {
    let prefix =
        repo.cwd.strip_prefix(&repo.top_level).ok().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        return git_path.to_owned();
    }
    match git_path.strip_prefix(&format!("{prefix}/")) {
        Some(rest) => rest.to_owned(),
        None => git_path.to_owned(),
    }
}

impl GitService {
    /// `fs.lstat` for the review, through the installed seam.
    fn review_symlink_metadata(&self, path: &Path) -> std::io::Result<std::fs::Metadata> {
        match &self.review_fs.symlink_metadata {
            Some(hook) => hook(path),
            None => std::fs::symlink_metadata(path),
        }
    }

    /// `fs.readlink` for the review's snapshot, through the installed seam.
    fn review_read_link(&self, path: &Path) -> std::io::Result<std::path::PathBuf> {
        match &self.review_fs.read_link {
            Some(hook) => hook(path),
            None => std::fs::read_link(path),
        }
    }

    /// `fs.realpath` for the review's statistics loop, through the installed seam.
    fn review_canonicalize(&self, path: &Path) -> std::io::Result<std::path::PathBuf> {
        match &self.review_fs.canonicalize {
            Some(hook) => hook(path),
            None => std::fs::canonicalize(path),
        }
    }

    fn review_snapshot(
        &self,
        repo: &RepositoryPaths,
        raw_status: &str,
        files: &[ReviewEntry],
        core_file_mode: bool,
        cancel: Option<&CancelToken>,
    ) -> Result<SnapshotCapture, GitError> {
        let mut symlink_stats = HashMap::new();
        let mut hash = Sha256::new();
        hash.update(REVIEW_SNAPSHOT_DOMAIN);
        hash.update(raw_status.as_bytes());
        hash.update(format!("\0core.fileMode:{core_file_mode}\0").as_bytes());
        let mut total_bytes = raw_status.len();
        for file in files {
            if cancelled(cancel) {
                return Err(GitError::aborted());
            }
            hash.update(b"\0path\0");
            hash.update(file.path.as_bytes());
            let lexical_path = lexical_workspace_path(&repo.cwd, &file.path)?;
            let stats = match self.review_symlink_metadata(&lexical_path) {
                Ok(stats) => stats,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    hash.update(b"missing\0");
                    continue;
                }
                // Only ENOENT is `missing`; ENOTDIR, EACCES and the rest leave the snapshot incomplete.
                Err(_) => return Ok(SnapshotCapture { complete: false, value: None, symlink_stats }),
            };
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::MetadataExt;
                stats.mode()
            };
            #[cfg(not(unix))]
            let mode = 0_u32;
            hash.update(format!("\0mode:{mode:o}\0").as_bytes());
            if stats.file_type().is_symlink() {
                let target = match self.review_read_link(&lexical_path) {
                    Ok(target) => target,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        hash.update(b"missing\0");
                        continue;
                    }
                    Err(_) => return Ok(SnapshotCapture { complete: false, value: None, symlink_stats }),
                };
                let target = target.to_string_lossy().into_owned();
                let signature = file_signature(&stats);
                if target.len() as u64 == stats.len()
                    && self
                        .review_symlink_metadata(&lexical_path)
                        .map(|m| file_signature(&m))
                        .is_ok_and(|s| s == signature)
                {
                    symlink_stats.insert(file.path.clone(), (signature, count_text_lines(&target)));
                }
                total_bytes += target.len();
                if total_bytes > self.snapshot_max_bytes() {
                    return Ok(SnapshotCapture { complete: false, value: None, symlink_stats });
                }
                hash.update(b"symlink\0");
                hash.update(target.as_bytes());
                continue;
            }
            if !stats.is_file() {
                return Ok(SnapshotCapture { complete: false, value: None, symlink_stats });
            }
            if total_bytes + stats.len() as usize > self.snapshot_max_bytes() {
                return Ok(SnapshotCapture { complete: false, value: None, symlink_stats });
            }
            total_bytes += stats.len() as usize;
            let cache_key = format!("{}\0{}", repo.cwd.display(), file.path);
            let signature = file_signature(&stats);
            let cached =
                self.snapshot_file_cache_get(&cache_key).filter(|(cached_signature, _)| *cached_signature == signature);
            let digest = match cached {
                Some((_, digest)) => digest,
                None => {
                    let contents = match std::fs::read(&lexical_path) {
                        Ok(contents) => contents,
                        // A file removed after its lstat hashes as missing, like any ENOENT.
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            hash.update(b"missing\0");
                            continue;
                        }
                        Err(_) => return Ok(SnapshotCapture { complete: false, value: None, symlink_stats }),
                    };
                    if contents.len() != stats.len() as usize
                        || total_bytes - stats.len() as usize + contents.len() > self.snapshot_max_bytes()
                    {
                        return Ok(SnapshotCapture { complete: false, value: None, symlink_stats });
                    }
                    let digest = hex(&Sha256::digest(&contents));
                    self.snapshot_file_cache_put(cache_key, signature, digest.clone());
                    digest
                }
            };
            hash.update(b"file\0");
            hash.update(digest.as_bytes());
        }
        Ok(SnapshotCapture { complete: true, value: Some(hex(&hash.finalize())), symlink_stats })
    }

    /// `reviewSnapshotOnly`: which files changed and the review's snapshot, without counting lines or
    /// asking whether a commit is possible. A file's diff needs no more, and needs it twice.
    fn review_snapshot_only(
        &self,
        repo: &RepositoryPaths,
        cancel: Option<&CancelToken>,
    ) -> Result<SnapshotOnly, GitError> {
        let status_args = [
            "-c",
            "status.relativePaths=true",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ];
        let status_result = self.run(&repo.cwd, &status_args, &RunOptions { cancel, ..RunOptions::default() })?;
        let core_file_mode = self.core_file_mode(repo, cancel)?;
        let parsed_status = parse_git_status(&status_result.stdout);
        let files: Vec<ReviewEntry> =
            parse_git_review_status(&status_result.stdout).into_iter().map(|file| to_entry(repo, file)).collect();
        let head = self.run(
            &repo.cwd,
            &["rev-parse", "--verify", "HEAD"],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        let snapshot = self.review_snapshot(repo, &status_result.stdout, &files, core_file_mode, cancel)?;
        Ok(SnapshotOnly { status: parsed_status, files, has_head: head.exit_code == 0, snapshot })
    }

    /// `inspectReview`: the whole workspace review plus its authoritative snapshot.
    pub fn inspect_review(&self, repo: &RepositoryPaths, cancel: Option<&CancelToken>) -> Result<GitReview, GitError> {
        let SnapshotOnly { status: parsed_status, mut files, has_head, snapshot } =
            self.review_snapshot_only(repo, cancel)?;
        if let Some(hook) = &self.review_fs.after_snapshot {
            hook();
        }
        let mut stats_seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if has_head {
            let numstat = self.run(
                &repo.cwd,
                &["diff", "--no-ext-diff", "--no-textconv", "--numstat", "-z", "--relative", "HEAD", "--", "."],
                &RunOptions { cancel, ..RunOptions::default() },
            )?;
            let stats: BTreeMap<String, _> =
                parse_git_numstat(&numstat.stdout).into_iter().map(|entry| (entry.path.clone(), entry)).collect();
            for file in &mut files {
                if let Some(stat) = stats.get(&file.path) {
                    file.additions = stat.additions.map(|value| value as u64);
                    file.deletions = stat.deletions.map(|value| value as u64);
                    file.binary = stat.binary;
                    stats_seen.insert(file.path.clone());
                }
            }
        }
        // Serial inspection bounds active descriptors and buffers independently of file count.
        let mut remaining_stats_bytes = self.review_stats_max_bytes();
        for file in &mut files {
            if cancelled(cancel) {
                return Err(GitError::aborted());
            }
            if stats_seen.contains(&file.path) {
                continue;
            }
            if has_head && file.status != ReviewFileStatus::Untracked {
                continue;
            }
            let Ok(lexical_path) = lexical_workspace_path(&repo.cwd, &file.path) else { continue };
            let Ok(lexical_stats) = self.review_symlink_metadata(&lexical_path) else { continue };
            if lexical_stats.file_type().is_symlink() {
                if let Some((signature, additions)) = snapshot.symlink_stats.get(&file.path)
                    && *signature == file_signature(&lexical_stats)
                    && self
                        .review_symlink_metadata(&lexical_path)
                        .map(|m| file_signature(&m))
                        .is_ok_and(|s| s == *signature)
                {
                    file.additions = Some(*additions);
                    file.deletions = Some(0);
                    file.binary = false;
                }
                continue;
            }
            let Ok(canonical_path) = self.review_canonicalize(&lexical_path) else { continue };
            if !canonical_path.starts_with(&repo.cwd) {
                continue;
            }
            if !lexical_stats.is_file() || lexical_stats.len() > self.max_buffer_bytes() as u64 {
                continue;
            }
            let before = file_signature(&lexical_stats);
            let cache_key = format!("{}\0{}", repo.cwd.display(), file.path);
            let cached = self.review_stats_cache_get(&cache_key).filter(|entry| entry.0 == before);
            let capacity = lexical_stats.len() as usize + 1;
            if cached.is_none() && capacity > remaining_stats_bytes {
                continue;
            }
            let Ok(mut handle) = open_nonblocking(&canonical_path) else { continue };
            let Ok(opened) = handle.metadata() else { continue };
            if file_signature(&opened) != before {
                continue;
            }
            if let Some((_, additions, deletions, binary)) = cached {
                if self.review_symlink_metadata(&lexical_path).map(|m| file_signature(&m)).ok().as_deref()
                    != Some(before.as_str())
                {
                    continue;
                }
                file.additions = additions;
                file.deletions = deletions;
                file.binary = binary;
                continue;
            }
            remaining_stats_bytes -= capacity;
            let mut buffer = vec![0_u8; capacity];
            let mut length = 0;
            while length < capacity {
                if cancelled(cancel) {
                    return Err(GitError::aborted());
                }
                match handle.read(&mut buffer[length..(length + 64 * 1024).min(capacity)]) {
                    Ok(0) => break,
                    Ok(read) => {
                        length += read;
                        if let Some(observer) = &self.stats_read_observer {
                            observer(&canonical_path, read);
                        }
                    }
                    Err(_) => break,
                }
            }
            if cancelled(cancel) {
                return Err(GitError::aborted());
            }
            if length != lexical_stats.len() as usize
                || handle.metadata().map(|m| file_signature(&m)).ok().as_deref() != Some(before.as_str())
                || self.review_symlink_metadata(&lexical_path).map(|m| file_signature(&m)).ok().as_deref()
                    != Some(before.as_str())
            {
                continue;
            }
            let contents = &buffer[..length];
            let binary = contents.iter().take(8_192).any(|byte| *byte == 0);
            let additions = if binary { None } else { Some(count_text_lines(&String::from_utf8_lossy(contents))) };
            file.binary = binary;
            file.additions = additions;
            file.deletions = if binary { None } else { Some(0) };
            self.review_stats_cache_put(cache_key, before, additions, file.deletions, binary);
        }
        let summary = summary_of(&files);
        let repository_root = repo.cwd == repo.top_level;
        let reason = if !repository_root {
            Some("Commit from Aiden is available only when the workspace is the repository root.".to_owned())
        } else if parsed_status.detached {
            Some("Switch to a local branch before committing from Aiden.".to_owned())
        } else if summary.conflicted_files > 0 {
            Some("Resolve conflicted files before committing.".to_owned())
        } else if summary.file_count == 0 {
            Some("The working tree is clean.".to_owned())
        } else if !snapshot.complete || snapshot.value.is_none() {
            Some("These changes are too large or contain an unsupported path for a safe Aiden commit.".to_owned())
        } else if parsed_status.branch.is_none() {
            Some("Aiden could not determine the current branch.".to_owned())
        } else {
            match self.commit_state_blocker(repo, cancel)? {
                Some(blocker) => Some(blocker),
                None => {
                    let identity = self.run(
                        &repo.cwd,
                        &["var", "GIT_AUTHOR_IDENT"],
                        &RunOptions { allow_exit_codes: &[1, 128], cancel, ..RunOptions::default() },
                    )?;
                    (identity.exit_code != 0)
                        .then(|| "Configure Git user.name and user.email before committing.".to_owned())
                }
            }
        };
        Ok(GitReview {
            is_repo: true,
            branch: parsed_status.branch,
            files,
            summary,
            commit: CommitState {
                allowed: reason.is_none(),
                reason,
                snapshot: snapshot.value,
                snapshot_complete: snapshot.complete,
                repository_root,
            },
        })
    }

    /// `review`: the workspace review, or the empty not-a-repository shape.
    pub fn review(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<GitReview, GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Ok(GitReview {
                is_repo: false,
                files: Vec::new(),
                summary: ReviewSummary::default(),
                commit: CommitState {
                    allowed: false,
                    reason: Some("This workspace is not a Git repository.".to_owned()),
                    snapshot: None,
                    snapshot_complete: false,
                    repository_root: false,
                },
                ..GitReview::default()
            });
        };
        self.stable_read(&repo.common_dir, cancel, || self.inspect_review(&repo, cancel))
    }

    /// `diff`: a bounded per-file patch that revalidates the review snapshot before and after.
    pub fn diff(&self, cwd: &Path, input: &DiffInput, cancel: Option<&CancelToken>) -> Result<FileDiff, GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        lexical_workspace_path(&repo.cwd, &input.path)?;
        let review = self.review_snapshot_only(&repo, cancel)?;
        if !review.snapshot.complete || review.snapshot.value.as_deref() != Some(input.expected_snapshot.as_str()) {
            return Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                "The working tree changed after this review. Refresh changes before opening the diff.",
            ));
        }
        let Some(file) = review.files.iter().find(|candidate| candidate.path == input.path) else {
            return Err(GitError::new(GitErrorCode::StaleSnapshot, "That file is no longer part of this review."));
        };
        let diff = if file.status == ReviewFileStatus::Untracked || !review.has_head {
            self.current_file_patch(&repo, &input.path, cancel)?
        } else {
            let pathspecs: Vec<&str> = file
                .previous_path
                .as_deref()
                .map_or_else(|| vec![file.path.as_str()], |previous| vec![previous, file.path.as_str()]);
            for pathspec in &pathspecs {
                lexical_workspace_path(&repo.cwd, pathspec)?;
            }
            let mut args = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--find-renames",
                "--unified=3",
                "--relative",
                "HEAD",
                "--",
            ];
            args.extend(pathspecs.iter().copied());
            let result = self.run(
                &repo.cwd,
                &args,
                &RunOptions { cancel, allow_truncated_output: true, ..RunOptions::default() },
            )?;
            let binary = result.stdout.lines().any(|line| {
                line.starts_with("GIT binary patch") || (line.starts_with("Binary files ") && line.ends_with(" differ"))
            });
            FileDiff { path: input.path.clone(), patch: result.stdout, binary, truncated: result.truncated }
        };
        let verified = self.review_snapshot_only(&repo, cancel)?;
        if verified.snapshot.value.as_deref() != Some(input.expected_snapshot.as_str()) {
            return Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                "The working tree changed while Aiden prepared this diff. Refresh changes and try again.",
            ));
        }
        Ok(diff)
    }

    fn current_file_patch(
        &self,
        repo: &RepositoryPaths,
        relative_path: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<FileDiff, GitError> {
        let lexical_path = lexical_workspace_path(&repo.cwd, relative_path)?;
        let lexical_stats = std::fs::symlink_metadata(&lexical_path).map_err(|error| {
            GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not read this changed file: {error}"))
        })?;
        let symbolic = lexical_stats.file_type().is_symlink();
        let executable = !symbolic && {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                lexical_stats.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                false
            }
        };
        let core_file_mode = self.core_file_mode(repo, cancel)?;
        let git_mode = if symbolic {
            "120000"
        } else if executable && core_file_mode {
            "100755"
        } else {
            "100644"
        };
        let buffer: Vec<u8> = if symbolic {
            std::fs::read_link(&lexical_path)
                .map_err(|error| {
                    GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not read this link: {error}"))
                })?
                .to_string_lossy()
                .into_owned()
                .into_bytes()
        } else {
            let canonical_path = std::fs::canonicalize(&lexical_path).map_err(|error| {
                GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not read this changed file: {error}"))
            })?;
            if !canonical_path.starts_with(&repo.cwd) {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The changed file resolves outside the workspace.",
                ));
            }
            if !std::fs::metadata(&canonical_path).is_ok_and(|m| m.is_file()) {
                return Err(GitError::new(GitErrorCode::CommandFailed, "The changed path is not a file."));
            }
            read_regular_file_prefix(&canonical_path, self.max_buffer_bytes() + 1)?
        };
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        let limit = self.max_buffer_bytes();
        let limited = &buffer[..buffer.len().min(limit)];
        let from_path = git_diff_header_path("a", relative_path);
        let to_path = git_diff_header_path("b", relative_path);
        let binary = !symbolic && limited.iter().take(8_192).any(|byte| *byte == 0);
        if binary {
            return Ok(FileDiff {
                path: relative_path.to_owned(),
                patch: format!(
                    "diff --git {from_path} {to_path}\nnew file mode {git_mode}\nBinary file {to_path} is not shown.\n"
                ),
                binary: true,
                truncated: buffer.len() > limited.len(),
            });
        }
        let text = String::from_utf8_lossy(limited).into_owned();
        let mut lines: Vec<&str> = text.split('\n').collect();
        if lines.last() == Some(&"") {
            lines.pop();
        }
        let mut patch = vec![
            format!("diff --git {from_path} {to_path}"),
            format!("new file mode {git_mode}"),
            "--- /dev/null".to_owned(),
            format!("+++ {to_path}"),
            format!("@@ -0,0 +1,{} @@", lines.len()),
        ];
        patch.extend(lines.iter().map(|line| format!("+{line}")));
        if buffer.len() == limited.len() && !text.is_empty() && !text.ends_with('\n') {
            patch.push("\\ No newline at end of file".to_owned());
        }
        if buffer.len() > limited.len() {
            patch.push("+… [diff truncated by Aiden]".to_owned());
        }
        Ok(FileDiff {
            path: relative_path.to_owned(),
            patch: format!("{}\n", patch.join("\n")),
            binary: false,
            truncated: buffer.len() > limited.len(),
        })
    }
}

/// Open `path` for reading with `O_NONBLOCK` (`NO_FOLLOW_READ_FLAGS`), so a FIFO swapped in after
/// a regular-file check cannot hang the read; callers then require `fstat` to match their `lstat`.
fn open_nonblocking(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NONBLOCK: i32 = if cfg!(target_os = "macos") { 0x0004 } else { 0o4000 };
        options.custom_flags(O_NONBLOCK);
    }
    options.open(path)
}

/// Read at most `limit` bytes of the regular file at `path`, never blocking on a FIFO swapped in
/// after the caller's check and never following a symlink swapped in after `canonicalize`. One
/// byte past `maxBufferBytes` is all the diff needs to know it truncated.
fn read_regular_file_prefix(path: &Path, limit: usize) -> Result<Vec<u8>, GitError> {
    let unreadable = |error: std::io::Error| {
        GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not read this changed file: {error}"))
    };
    let file = open_nonblocking(path).map_err(unreadable)?;
    let opened = file.metadata().map_err(unreadable)?;
    let linked = std::fs::symlink_metadata(path).map_err(unreadable)?;
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        opened.dev() == linked.dev() && opened.ino() == linked.ino()
    };
    #[cfg(not(unix))]
    let same = true;
    if !opened.is_file() || linked.file_type().is_symlink() || !same {
        return Err(GitError::new(GitErrorCode::CommandFailed, "The changed path is not a file."));
    }
    let mut buffer = Vec::new();
    file.take(limit as u64).read_to_end(&mut buffer).map_err(unreadable)?;
    Ok(buffer)
}

fn to_entry(repo: &RepositoryPaths, file: ReviewFile) -> ReviewEntry {
    ReviewEntry {
        path: workspace_relative_status_path(repo, &file.path),
        previous_path: file.previous_path.as_deref().map(|previous| workspace_relative_status_path(repo, previous)),
        status: file.status,
        staged: file.staged,
        unstaged: file.unstaged,
        additions: None,
        deletions: None,
        binary: false,
    }
}

fn summary_of(files: &[ReviewEntry]) -> ReviewSummary {
    ReviewSummary {
        file_count: files.len() as u64,
        additions: files.iter().map(|file| file.additions.unwrap_or(0)).sum(),
        deletions: files.iter().map(|file| file.deletions.unwrap_or(0)).sum(),
        unavailable_stats: files.iter().filter(|file| file.additions.is_none() || file.deletions.is_none()).count()
            as u64,
        staged_files: files.iter().filter(|file| file.staged).count() as u64,
        unstaged_files: files.iter().filter(|file| file.unstaged).count() as u64,
        conflicted_files: files.iter().filter(|file| file.status == ReviewFileStatus::Conflicted).count() as u64,
    }
}

/// `gitDiffHeaderPath`: quote a path the way Git does when it needs escaping.
fn git_diff_header_path(prefix: &str, value: &str) -> String {
    let full = format!("{prefix}/{value}");
    let needs_quotes = full.chars().any(|character| {
        let code = character as u32;
        character.is_whitespace() || character == '"' || character == '\\' || code < 32 || code == 127
    });
    if !needs_quotes {
        return full;
    }
    let mut escaped = String::new();
    for character in full.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => {
                let code = other as u32;
                if code < 32 || code == 127 {
                    escaped.push_str(&format!("\\{code:03o}"));
                } else {
                    escaped.push(other);
                }
            }
        }
    }
    format!("\"{escaped}\"")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::signature_of;

    #[test]
    fn file_signatures_keep_seconds_and_nanoseconds_apart() {
        // 1000.5 s and 1500 s once both rendered as "1500" (seconds plus milliseconds), letting a
        // cached digest answer for different contents of the same size.
        let half_past = signature_of([1, 2, 0o100644, 4], (1_000, 500_000_000), (1_000, 500_000_000));
        let later = signature_of([1, 2, 0o100644, 4], (1_500, 0), (1_500, 0));
        assert_ne!(half_past, later);
        assert_eq!(half_past, "1:2:33188:4:1000500000000:1000500000000");
    }
}
