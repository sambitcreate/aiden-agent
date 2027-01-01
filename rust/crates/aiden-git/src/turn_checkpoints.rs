//! What one turn changed (`captureTurnCheckpoint`, `diffTurnCheckpoints`, `restoreTurnCheckpoint`
//! and `pruneTurnCheckpoints` in `main/services/git.ts`, and `git-turn-checkpoints.ts`).
//!
//! The files of a repository are recorded before and after a turn under
//! `refs/aiden/checkpoints/<chat>/<turn>/{pre,post}`, the names the Electron app uses, so either
//! app reads the other's. Recording never touches the person's index, `HEAD`, branches or files:
//! a clean checkout points its ref at `HEAD`, anything else becomes a commit no branch holds.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use aiden_json::Value;
use aiden_shared::turn_checkpoints::{
    CHECKPOINT_REF_PREFIX, MAX_TURN_DIFF_BYTES, TurnCheckpointSummary, is_safe_checkpoint_segment,
    parse_turn_checkpoint_summary_v1,
};

use crate::cancel::CancelToken;
use crate::error::{GitError, GitErrorCode};
use crate::managed::{is_git_object_id, normalized_relative_worktree_path};
use crate::parse::{parse_git_name_status, parse_git_numstat};
use crate::review::{ReviewEntry, ReviewSummary};
use crate::service::{GitCommandResult, GitService, RepositoryPaths, RunOptions};

/// The smallest patch limit a caller can ask for.
const MIN_TURN_DIFF_BYTES: usize = 1_024;
/// The most path text one Git command is given.
const MAX_PATH_ARGUMENT_BYTES: usize = 128 * 1024;
/// The most path text a patch without the imported files is asked for.
const MAX_PATCH_PATH_BYTES: usize = 512 * 1024;
const GITLINK_MODE: &str = "160000";
const SYMLINK_MODE: &str = "120000";

/// `"pre" | "post"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStage {
    /// Before the turn's first tool.
    Pre,
    /// Once the turn ended.
    Post,
}

impl TurnStage {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Pre => "pre",
            Self::Post => "post",
        }
    }
}

/// `encodeTurnCheckpointSegment`.
fn encoded_segment(segment: &str, label: &str) -> Result<String, GitError> {
    if !is_safe_checkpoint_segment(segment) {
        return Err(GitError::new(GitErrorCode::InvalidInput, format!("The turn checkpoint {label} is invalid.")));
    }
    Ok(segment.replace('_', "_u").replace(':', "_c"))
}

/// `turnCheckpointChatRefPrefix`: every checkpoint ref of a chat starts with it.
pub fn turn_checkpoint_chat_ref_prefix(chat_id: &str) -> Result<String, GitError> {
    Ok(format!("{CHECKPOINT_REF_PREFIX}{}/", encoded_segment(chat_id, "chatId")?))
}

/// `turnCheckpointRef`.
pub fn turn_checkpoint_ref(chat_id: &str, turn_id: &str, stage: TurnStage) -> Result<String, GitError> {
    let prefix = turn_checkpoint_chat_ref_prefix(chat_id)?;
    Ok(format!("{prefix}{}/{}", encoded_segment(turn_id, "turnId")?, stage.as_str()))
}

/// `TurnCheckpointCapture`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnCheckpointCapture {
    /// The checkpoint's ref.
    pub reference: String,
    /// The commit it points to.
    pub commit: String,
    /// The files it holds.
    pub tree: String,
    /// `HEAD` at that moment; none before the first commit.
    pub head: Option<String>,
    /// The checkout was clean, so the ref points at `HEAD` itself.
    pub used_clean_head_fast_path: bool,
}

/// `TurnCheckpointDiffOptions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnDiffInput {
    /// The ref before the turn.
    pub pre_ref: String,
    /// The ref after it.
    pub post_ref: String,
    /// `HEAD` before the turn.
    pub pre_head: Option<String>,
    /// `HEAD` after it.
    pub post_head: Option<String>,
    /// The patch of this file only.
    pub path: Option<String>,
    /// The patch that takes the turn back.
    pub reverse: bool,
    /// A smaller patch limit than [`MAX_TURN_DIFF_BYTES`].
    pub max_bytes: Option<usize>,
}

/// `GitTurnDiffResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnDiff {
    /// The files the turn changed, by path from the repository's root.
    pub files: Vec<ReviewEntry>,
    /// Their counts.
    pub summary: ReviewSummary,
    /// The patch, at most the limit.
    pub patch: String,
    /// The patch only says that binary files differ.
    pub binary: bool,
    /// The patch was cut: it must not be applied.
    pub truncated: bool,
    /// `HEAD` moved during the turn.
    pub head_changed: bool,
    /// Files left out because only the move of `HEAD` brought them.
    pub excluded_import_file_count: u64,
}

/// What the turn changed, before any patch is read.
struct TurnChanges {
    files: Vec<ReviewEntry>,
    summary: ReviewSummary,
    head_changed: bool,
    imported: HashSet<String>,
    excluded: u64,
}

/// `RestoreTurnCheckpointResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreTurnCheckpoint {
    /// The files are as before the turn.
    Restored {
        /// The tree they came from.
        tree: String,
    },
    /// `worktree_diverged`: files or `HEAD` changed since the turn; nothing was touched.
    Diverged,
    /// The caller's own check refused right before the write; nothing was touched.
    Refused,
}

/// What a file on disk looks like without reading it. Equal before and after a read, the read saw
/// what is there now.
#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    kind: std::fs::FileType,
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    node: (u64, i64, i64),
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let found = std::fs::symlink_metadata(path).ok()?;
    Some(FileStamp {
        kind: found.file_type(),
        // A folder's own size and time move with what is in it.
        len: if found.is_dir() { 0 } else { found.len() },
        modified: if found.is_dir() { None } else { found.modified().ok() },
        #[cfg(unix)]
        node: {
            use std::os::unix::fs::MetadataExt as _;
            if found.is_dir() { (found.ino(), 0, 0) } else { (found.ino(), found.ctime(), found.ctime_nsec()) }
        },
    })
}

/// `GitTurnCheckpointListItem`.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCheckpointListItem {
    /// The reply that keeps it.
    pub message_id: String,
    /// When that reply was saved.
    pub created_at: f64,
    /// The stored `TurnCheckpointSummaryV1`.
    pub checkpoint: Value,
}

/// `GitTurnCheckpointsResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatTurnCheckpoints {
    /// The folder is in a repository.
    pub is_repo: bool,
    /// Turns whose two refs still exist, newest last.
    pub checkpoints: Vec<TurnCheckpointListItem>,
}

/// One entry of `git diff-tree --raw -z`.
struct TreeChange {
    old_mode: String,
    new_mode: String,
    new_oid: String,
    status: char,
    path: String,
}

fn parse_tree_changes(raw: &str) -> Vec<TreeChange> {
    let mut records = raw.split('\0');
    let mut changes = Vec::new();
    while let Some(meta) = records.next() {
        let mut fields = meta.trim_start_matches(':').split(' ');
        let (Some(old_mode), Some(new_mode), Some(_), Some(new_oid), Some(status), Some(path)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next(), records.next())
        else {
            break;
        };
        changes.push(TreeChange {
            old_mode: old_mode.to_owned(),
            new_mode: new_mode.to_owned(),
            new_oid: new_oid.to_owned(),
            status: status.chars().next().unwrap_or('M'),
            path: path.to_owned(),
        });
    }
    changes
}

fn is_ignore_file(path: &str) -> bool {
    path.rsplit('/').next() == Some(".gitignore")
}

/// `paths` in groups that fit on one command line.
fn argument_groups<'a>(paths: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut groups: Vec<Vec<&str>> = Vec::new();
    let mut size = 0;
    for path in paths {
        size += path.len() + 1;
        match groups.last_mut() {
            Some(group) if size <= MAX_PATH_ARGUMENT_BYTES => group.push(path),
            _ => {
                size = path.len() + 1;
                groups.push(vec![path]);
            }
        }
    }
    groups
}

/// `decodeCappedUtf8`: the text up to `limit` bytes, without half a character.
fn capped(mut text: String, limit: usize) -> String {
    let end = (0..=limit.min(text.len())).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
    text.truncate(end);
    text
}

fn says_binary(patch: &str) -> bool {
    patch.lines().any(|line| line.starts_with("Binary files ") && line.ends_with(" differ"))
}

fn checkpoint_reference(reference: &str, message: &str) -> Result<(), GitError> {
    if reference.starts_with(CHECKPOINT_REF_PREFIX) {
        Ok(())
    } else {
        Err(GitError::new(GitErrorCode::InvalidInput, message))
    }
}

fn restore_failed(error: &std::io::Error) -> GitError {
    GitError::new(GitErrorCode::CommandFailed, format!("A file could not be removed: {error}"))
}

/// The one per-command setting of every ref write: a repository's own hooks do not run for it.
fn without_hooks() -> [(String, String); 1] {
    [("core.hooksPath".to_owned(), "/dev/null".to_owned())]
}

impl GitService {
    /// The repository whose files a turn in `cwd` may change. None outside a repository, and for
    /// one that holds the person's whole home folder: recording that would read everything in it.
    fn checkpoint_repository(
        &self,
        cwd: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<RepositoryPaths>, GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else { return Ok(None) };
        let home = self.env_snapshot().get("HOME").and_then(|home| std::fs::canonicalize(home).ok());
        Ok(home.is_none_or(|home| !home.starts_with(&repo.top_level)).then_some(repo))
    }

    fn required_checkpoint_repository(
        &self,
        cwd: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<RepositoryPaths, GitError> {
        self.checkpoint_repository(cwd, cancel)?
            .ok_or_else(|| GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."))
    }

    /// One read from the repository's root, where Git's own paths start.
    fn checkpoint_read(
        &self,
        repo: &RepositoryPaths,
        args: &[&str],
        cancel: Option<&CancelToken>,
    ) -> Result<GitCommandResult, GitError> {
        self.run(&repo.top_level, args, &RunOptions { allow_exit_codes: &[1, 128], cancel, ..RunOptions::default() })
    }

    /// Reads that must answer: any exit code but 0 is a failure.
    fn checkpoint_output(
        &self,
        repo: &RepositoryPaths,
        args: &[&str],
        cancel: Option<&CancelToken>,
    ) -> Result<String, GitError> {
        Ok(self.run(&repo.top_level, args, &RunOptions { cancel, ..RunOptions::default() })?.stdout)
    }

    /// The object id `name` stands for, or none when there is no such object.
    fn checkpoint_object(
        &self,
        repo: &RepositoryPaths,
        name: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<String>, GitError> {
        let result = self.checkpoint_read(repo, &["rev-parse", "--verify", "--quiet", name], cancel)?;
        let oid = result.stdout.trim();
        Ok((result.exit_code == 0 && is_git_object_id(oid)).then(|| oid.to_owned()))
    }

    /// Runs `work` with an index of its own, which is gone afterwards.
    fn with_checkpoint_index<T>(&self, work: impl FnOnce(&Path) -> Result<T, GitError>) -> Result<T, GitError> {
        let index = self.temporary_index_path();
        let result = work(&index);
        let mut lock = index.clone().into_os_string();
        lock.push(".lock");
        let _ignored = std::fs::remove_file(&index);
        // A `git add` that ran out of time leaves its lock behind.
        let _ignored = std::fs::remove_file(PathBuf::from(lock));
        result
    }

    /// The files as they are now, on top of `head`'s.
    ///
    /// The work starts from a copy of the person's index, so tracked files they hid from Git
    /// (`--skip-worktree`, `--assume-unchanged`, a sparse checkout) stay as committed, as they do
    /// for `git status` on a clean checkout. main starts from an empty index and records them.
    fn present_tree(
        &self,
        repo: &RepositoryPaths,
        head: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<String, GitError> {
        self.with_checkpoint_index(|index| {
            let read = match head {
                Some(head) => {
                    self.copy_persons_index(repo, index, cancel)?;
                    vec!["read-tree", "--reset", head]
                }
                None => vec!["read-tree", "--empty"],
            };
            let index_file = index.to_string_lossy().into_owned();
            let options =
                RunOptions { git_index_file: Some(&index_file), mutation: true, cancel, ..RunOptions::default() };
            if let Err(error) = self.run(&repo.top_level, &read, &options) {
                // Git does not reset the entry of a hidden file that was staged with other text
                // before. Then the state is read over the person's index as it is: the file has its
                // staged text in every state of the turn, so the turn never seems to change it.
                if error.code != GitErrorCode::CommandFailed || head.is_none() {
                    return Err(error);
                }
            }
            match self.worktree_tree_over(&repo.top_level, Vec::new(), index, cancel) {
                // A sparse checkout with a file of its own outside its folders: `git add` names it
                // and records nothing unless it is told to.
                Err(error) if error.code == GitErrorCode::CommandFailed && head.is_some() => {
                    self.run(&repo.top_level, &["add", "-A", "--sparse", "--", "."], &options).map_err(|_| error)?;
                    Ok(self
                        .run(&repo.top_level, &["write-tree"], &RunOptions { mutation: false, ..options })?
                        .stdout
                        .trim()
                        .to_owned())
                }
                tree => tree,
            }
        })
    }

    /// Copies the person's index to `index`, if there is one.
    fn copy_persons_index(
        &self,
        repo: &RepositoryPaths,
        index: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<(), GitError> {
        let own = self.checkpoint_output(repo, &["rev-parse", "--git-path", "index"], cancel)?;
        let own = repo.top_level.join(own.trim_end_matches(['\r', '\n']));
        let copy = || {
            // Git compares files changed since the index was written by content, so the copy must
            // not look newer. Read before the copy, the time can only be too old, which is safe.
            let written = std::fs::metadata(&own)?.modified()?;
            std::fs::copy(&own, index)?;
            std::fs::File::options().write(true).open(index)?.set_modified(written)
        };
        match copy() {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(GitError::new(
                GitErrorCode::CommandFailed,
                format!("The repository's index could not be read: {error}"),
            )),
            _ => Ok(()),
        }
    }

    /// `captureTurnCheckpoint`: records the files as they are now, without the ignored ones.
    pub fn capture_turn_checkpoint(
        &self,
        cwd: &Path,
        chat_id: &str,
        turn_id: &str,
        stage: TurnStage,
        cancel: Option<&CancelToken>,
    ) -> Result<TurnCheckpointCapture, GitError> {
        let reference = turn_checkpoint_ref(chat_id, turn_id, stage)?;
        let repo = self.required_checkpoint_repository(cwd, cancel)?;
        self.enqueue_mutation(&repo.common_dir, || {
            let head = self.checkpoint_object(&repo, "HEAD", cancel)?;
            if let Some(head) = &head {
                let status = self.run(
                    &repo.top_level,
                    &["status", "--porcelain=v1", "--untracked-files=normal"],
                    &RunOptions { cancel, allow_truncated_output: true, ..RunOptions::default() },
                )?;
                if !status.truncated && status.stdout.trim().is_empty() {
                    let tree = self.checkpoint_output(&repo, &["rev-parse", &format!("{head}^{{tree}}")], cancel)?;
                    self.write_checkpoint_ref(&repo, &reference, head, cancel)?;
                    return Ok(TurnCheckpointCapture {
                        reference: reference.clone(),
                        commit: head.clone(),
                        tree: tree.trim().to_owned(),
                        head: Some(head.clone()),
                        used_clean_head_fast_path: true,
                    });
                }
            }
            let tree = self.present_tree(&repo, head.as_deref(), cancel)?;
            if !is_git_object_id(&tree) {
                return Err(GitError::new(
                    GitErrorCode::UnsupportedScope,
                    "Turn checkpoints need a repository with SHA-1 object names.",
                ));
            }
            let message = format!("aiden checkpoint {chat_id} {turn_id} {}", stage.as_str());
            let mut args = vec!["commit-tree", tree.as_str()];
            if let Some(head) = &head {
                args.extend(["-p", head]);
            }
            args.extend(["-m", &message]);
            let commit = self.run(
                &repo.cwd,
                &args,
                &RunOptions {
                    mutation: true,
                    cancel,
                    extra_config: &[
                        ("user.name".to_owned(), "Aiden".to_owned()),
                        ("user.email".to_owned(), "aiden@localhost.invalid".to_owned()),
                    ],
                    ..RunOptions::default()
                },
            )?;
            let commit = commit.stdout.trim().to_owned();
            self.write_checkpoint_ref(&repo, &reference, &commit, cancel)?;
            Ok(TurnCheckpointCapture {
                reference: reference.clone(),
                commit,
                tree,
                head,
                used_clean_head_fast_path: false,
            })
        })
    }

    fn write_checkpoint_ref(
        &self,
        repo: &RepositoryPaths,
        reference: &str,
        commit: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<(), GitError> {
        // Not through a symbolic ref: this name alone moves, whatever someone pointed it at.
        self.run(
            &repo.cwd,
            &["update-ref", "--no-deref", reference, commit],
            &RunOptions { mutation: true, cancel, extra_config: &without_hooks(), ..RunOptions::default() },
        )
        .map(drop)
    }

    /// `capturePreTurnCheckpoint`: none outside a repository.
    pub fn capture_pre_turn_checkpoint(
        &self,
        folder: &Path,
        chat_id: &str,
        turn_id: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<TurnCheckpointCapture>, GitError> {
        if self.checkpoint_repository(folder, cancel)?.is_none() {
            return Ok(None);
        }
        self.capture_turn_checkpoint(folder, chat_id, turn_id, TurnStage::Pre, cancel).map(Some)
    }

    /// `capturePostTurnCheckpointAndPrune` without its prune: records the state after the turn
    /// and what changed since `pre`.
    pub fn capture_post_turn_checkpoint(
        &self,
        folder: &Path,
        chat_id: &str,
        turn_id: &str,
        pre: &TurnCheckpointCapture,
        cancel: Option<&CancelToken>,
    ) -> Result<TurnCheckpointSummary, GitError> {
        let post = self.capture_turn_checkpoint(folder, chat_id, turn_id, TurnStage::Post, cancel)?;
        let summary = if pre.tree == post.tree {
            ReviewSummary::default()
        } else {
            let repo = self.required_checkpoint_repository(folder, cancel)?;
            let input = TurnDiffInput {
                pre_ref: pre.reference.clone(),
                post_ref: post.reference.clone(),
                pre_head: pre.head.clone(),
                post_head: post.head.clone(),
                ..TurnDiffInput::default()
            };
            self.turn_changes(&repo, &input, cancel)?.summary
        };
        Ok(TurnCheckpointSummary {
            turn_id: turn_id.to_owned(),
            pre_ref: pre.reference.clone(),
            post_ref: post.reference,
            pre_commit: pre.commit.clone(),
            post_commit: post.commit,
            pre_head: pre.head.clone(),
            post_head: post.head,
            used_clean_head_fast_path: pre.used_clean_head_fast_path || post.used_clean_head_fast_path,
            file_count: summary.file_count,
            additions: summary.additions,
            deletions: summary.deletions,
            captured_at_ms: self.clock().now_ms(),
        })
    }

    /// `listTurnCheckpointRefs`: the chat's checkpoint refs that exist.
    pub fn list_turn_checkpoint_refs(
        &self,
        cwd: &Path,
        chat_id: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<HashSet<String>, GitError> {
        let prefix = turn_checkpoint_chat_ref_prefix(chat_id)?;
        let Some(repo) = self.repository_paths(cwd, cancel)? else { return Ok(HashSet::new()) };
        Ok(self.checkpoint_refs(&repo, &prefix, cancel)?.into_iter().collect())
    }

    /// Newest commit first, as Git sorts them.
    fn checkpoint_refs(
        &self,
        repo: &RepositoryPaths,
        prefix: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Vec<String>, GitError> {
        let listed = self.run(
            &repo.cwd,
            &["for-each-ref", "--sort=-committerdate", "--format=%(refname)", prefix],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        Ok(listed.stdout.lines().map(str::trim).filter(|line| line.starts_with(prefix)).map(str::to_owned).collect())
    }

    /// `listChatTurnCheckpoints`: the turns of a saved chat that can still be compared. A chat of
    /// another workspace has none here.
    pub fn list_chat_turn_checkpoints(
        &self,
        folder: &Path,
        chat_id: &str,
        chat: Option<&Value>,
        workspace_id: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<ChatTurnCheckpoints, GitError> {
        if self.repository_paths(folder, cancel)?.is_none() {
            return Ok(ChatTurnCheckpoints::default());
        }
        let mut listed = ChatTurnCheckpoints { is_repo: true, checkpoints: Vec::new() };
        let Some(chat) = chat else { return Ok(listed) };
        if workspace_id.is_some_and(|id| chat.get("workspaceId").and_then(Value::as_str) != Some(id)) {
            return Ok(listed);
        }
        let refs = self.list_turn_checkpoint_refs(folder, chat_id, cancel)?;
        for message in chat.get("messages").and_then(Value::as_array).into_iter().flatten() {
            let exists = |checkpoint: &Value, key| {
                checkpoint.get(key).and_then(Value::as_str).is_some_and(|reference| refs.contains(reference))
            };
            if message.get("role").and_then(Value::as_str) == Some("assistant")
                && let Some(checkpoint) = message.get("turnCheckpoint").and_then(parse_turn_checkpoint_summary_v1)
                && exists(&checkpoint, "preRef")
                && exists(&checkpoint, "postRef")
            {
                listed.checkpoints.push(TurnCheckpointListItem {
                    message_id: message.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    created_at: message.get("createdAt").and_then(Value::as_f64).unwrap_or_default(),
                    checkpoint,
                });
            }
        }
        Ok(listed)
    }

    /// The paths that differ between two commits or trees.
    fn differing_paths(
        &self,
        repo: &RepositoryPaths,
        from: &str,
        to: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<HashSet<String>, GitError> {
        let names = self.checkpoint_output(repo, &["diff-tree", "-r", "-z", "--name-only", from, to, "--"], cancel)?;
        Ok(names.split('\0').filter(|name| !name.is_empty()).map(str::to_owned).collect())
    }

    /// Files that only the move of `HEAD` brought: they differ between the two `HEAD`s, and each
    /// checkpoint had them exactly as its `HEAD` did.
    fn imported_paths(
        &self,
        repo: &RepositoryPaths,
        input: &TurnDiffInput,
        cancel: Option<&CancelToken>,
    ) -> Result<HashSet<String>, GitError> {
        let (Some(pre_head), Some(post_head)) = (&input.pre_head, &input.post_head) else {
            return Ok(HashSet::new());
        };
        if pre_head == post_head || !is_git_object_id(pre_head) || !is_git_object_id(post_head) {
            return Ok(HashSet::new());
        }
        let ancestor = self.checkpoint_read(repo, &["merge-base", "--is-ancestor", pre_head, post_head], cancel)?;
        if ancestor.exit_code == 0 {
            return Ok(HashSet::new());
        }
        let mut imported = self.differing_paths(repo, pre_head, post_head, cancel)?;
        for (head, checkpoint) in [(pre_head, &input.pre_ref), (post_head, &input.post_ref)] {
            for own in self.differing_paths(repo, head, checkpoint, cancel)? {
                imported.remove(&own);
            }
        }
        Ok(imported)
    }

    fn turn_changes(
        &self,
        repo: &RepositoryPaths,
        input: &TurnDiffInput,
        cancel: Option<&CancelToken>,
    ) -> Result<TurnChanges, GitError> {
        for reference in [&input.pre_ref, &input.post_ref] {
            checkpoint_reference(reference, "The checkpoint reference is invalid.")?;
            if self.checkpoint_object(repo, reference, cancel)?.is_none() {
                return Err(GitError::new(
                    GitErrorCode::InvalidRef,
                    "The checkpoint references for this turn are no longer available.",
                ));
            }
        }
        let imported = self.imported_paths(repo, input, cancel)?;
        let (pre, post) = (input.pre_ref.as_str(), input.post_ref.as_str());
        let names =
            self.checkpoint_output(repo, &["diff-tree", "-r", "-z", "--name-status", pre, post, "--"], cancel)?;
        let stats = self.checkpoint_output(repo, &["diff-tree", "-r", "-z", "--numstat", pre, post, "--"], cancel)?;
        let stats: std::collections::HashMap<String, _> =
            parse_git_numstat(&stats).into_iter().map(|entry| (entry.path.clone(), entry)).collect();
        let (mut files, mut excluded) = (Vec::new(), 0);
        let mut summary = ReviewSummary::default();
        for file in parse_git_name_status(&names) {
            if imported.contains(&file.path) {
                excluded += 1;
                continue;
            }
            let stat = stats.get(&file.path);
            let additions = stat.and_then(|entry| entry.additions).map(|count| count as u64);
            let deletions = stat.and_then(|entry| entry.deletions).map(|count| count as u64);
            match additions.zip(deletions) {
                Some((added, deleted)) => {
                    summary.additions += added;
                    summary.deletions += deleted;
                }
                None => summary.unavailable_stats += 1,
            }
            files.push(ReviewEntry {
                path: file.path,
                previous_path: None,
                status: file.status,
                staged: false,
                unstaged: true,
                additions,
                deletions,
                binary: stat.is_some_and(|entry| entry.binary),
            });
        }
        summary.file_count = files.len() as u64;
        summary.unstaged_files = summary.file_count;
        // Git's own order, which main shows.
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let head_changed = matches!((&input.pre_head, &input.post_head), (Some(pre), Some(post)) if pre != post);
        Ok(TurnChanges { files, summary, head_changed, imported, excluded })
    }

    /// `diffTurnCheckpoints`: what the turn changed, with one bounded patch of all of it or of
    /// one file.
    pub fn diff_turn_checkpoints(
        &self,
        cwd: &Path,
        input: &TurnDiffInput,
        cancel: Option<&CancelToken>,
    ) -> Result<TurnDiff, GitError> {
        let repo = self.required_checkpoint_repository(cwd, cancel)?;
        let changes = self.turn_changes(&repo, input, cancel)?;
        let mut diff = TurnDiff {
            files: changes.files,
            summary: changes.summary,
            head_changed: changes.head_changed,
            excluded_import_file_count: changes.excluded,
            ..TurnDiff::default()
        };
        let requested = match &input.path {
            Some(path) => Some(
                normalized_relative_worktree_path(path)
                    .ok_or_else(|| GitError::new(GitErrorCode::InvalidInput, "The requested diff path is invalid."))?,
            ),
            None => None,
        };
        let mut paths: Vec<&str> = Vec::new();
        match &requested {
            Some(path) if changes.imported.contains(path) => return Ok(diff),
            Some(path) => paths.push(path),
            None if changes.imported.is_empty() => {}
            None => {
                let mut size = 0;
                for file in &diff.files {
                    size += file.path.len() + 1;
                    if size > MAX_PATCH_PATH_BYTES {
                        diff.truncated = true;
                        break;
                    }
                    paths.push(&file.path);
                }
                if paths.is_empty() {
                    return Ok(diff);
                }
            }
        }
        let (from, to) =
            if input.reverse { (&input.post_ref, &input.pre_ref) } else { (&input.pre_ref, &input.post_ref) };
        // The person's own diff settings must not change what a patch looks like.
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--unified=3",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            from,
            to,
        ];
        if input.reverse {
            // It is there to be applied, and one binary file it only names would stop all of it.
            args.push("--binary");
        }
        args.push("--");
        args.extend(paths);
        let result = self.run(
            &repo.top_level,
            &args,
            &RunOptions { cancel, allow_truncated_output: true, ..RunOptions::default() },
        )?;
        let limit = input.max_bytes.unwrap_or(MAX_TURN_DIFF_BYTES).clamp(MIN_TURN_DIFF_BYTES, MAX_TURN_DIFF_BYTES);
        diff.truncated |= result.truncated || result.stdout.len() > limit;
        diff.patch = capped(result.stdout, limit);
        diff.binary = says_binary(&diff.patch)
            && (requested.is_some() || (!diff.files.is_empty() && diff.files.iter().all(|file| file.binary)));
        if let Some(path) = &requested {
            diff.binary |= diff.files.iter().any(|file| &file.path == path && file.binary);
        }
        Ok(diff)
    }

    /// `restoreTurnCheckpoint`: puts the files back as `pre_ref` recorded them. `HEAD`, branches,
    /// the person's index and ignored files stay. With the state after the turn given, it refuses
    /// when anything changed since.
    ///
    /// `may_write` is the caller's own check. It runs once everything is ready, under the lock that
    /// every change Aiden makes to this repository takes, so a turn that starts meanwhile waits
    /// with its checkpoint until the files are back. It must not use Git on this repository. After
    /// it the files are read once more: an edit made during all of this refuses too.
    ///
    /// Only files that differ are written. main writes every file of the repository again, and it
    /// deletes files the turn stopped ignoring (an `.env` once `.gitignore` is gone); this keeps
    /// them.
    pub fn restore_turn_checkpoint(
        &self,
        cwd: &Path,
        pre_ref: &str,
        expected_post_ref: Option<&str>,
        expected_post_head: Option<&str>,
        may_write: &dyn Fn() -> bool,
        cancel: Option<&CancelToken>,
    ) -> Result<RestoreTurnCheckpoint, GitError> {
        checkpoint_reference(pre_ref, "The checkpoint reference is invalid.")?;
        if let Some(post_ref) = expected_post_ref {
            checkpoint_reference(post_ref, "The post-turn checkpoint reference is invalid.")?;
        }
        let repo = self.required_checkpoint_repository(cwd, cancel)?;
        self.enqueue_mutation(&repo.common_dir, || {
            let gone = |message: &str| GitError::new(GitErrorCode::InvalidRef, message);
            let target = self
                .checkpoint_object(&repo, &format!("{pre_ref}^{{tree}}"), cancel)?
                .ok_or_else(|| gone("The checkpoint target tree no longer exists."))?;
            let head = self.checkpoint_object(&repo, "HEAD", cancel)?;
            if expected_post_head.is_some() && head.as_deref() != expected_post_head {
                return Ok(RestoreTurnCheckpoint::Diverged);
            }
            let present = self.present_tree(&repo, head.as_deref(), cancel)?;
            if let Some(post_ref) = expected_post_ref {
                let after = self
                    .checkpoint_object(&repo, &format!("{post_ref}^{{tree}}"), cancel)?
                    .ok_or_else(|| gone("The post-turn checkpoint tree no longer exists."))?;
                // Without a commit at the end of the turn, the first one since is a move as well.
                if (present != after && present != target) || head.as_deref() != expected_post_head {
                    return Ok(RestoreTurnCheckpoint::Diverged);
                }
            }
            let raw = self.checkpoint_output(&repo, &["diff-tree", "-r", "-z", &present, &target, "--"], cancel)?;
            let changes = parse_tree_changes(&raw);
            if changes.iter().any(|change| change.path.contains(char::REPLACEMENT_CHARACTER)) {
                return Err(GitError::new(
                    GitErrorCode::UnsupportedScope,
                    "A changed file has a name Aiden cannot write safely.",
                ));
            }
            if self.hidden_by_the_person(&repo, &changes, cancel)? || self.hides_other_work(&repo, &changes, cancel)? {
                return Ok(RestoreTurnCheckpoint::Diverged);
            }
            self.with_checkpoint_index(|index| {
                let index = index.to_string_lossy().into_owned();
                let options = RunOptions { git_index_file: Some(&index), mutation: true, ..RunOptions::default() };
                self.run(&repo.top_level, &["read-tree", &target], &options)?;
                if !may_write() {
                    return Ok(RestoreTurnCheckpoint::Refused);
                }
                let paths: Vec<PathBuf> = changes.iter().map(|change| repo.top_level.join(&change.path)).collect();
                let stamps = || paths.iter().map(|path| file_stamp(path)).collect::<Vec<_>>();
                let seen = stamps();
                if self.checkpoint_object(&repo, "HEAD", cancel)? != head
                    || self.present_tree(&repo, head.as_deref(), cancel)? != present
                    || self.hides_other_work(&repo, &changes, cancel)?
                    || stamps() != seen
                {
                    return Ok(RestoreTurnCheckpoint::Diverged);
                }
                // From here on the files change, so nothing stops it halfway.
                let written = self.put_files_back(&repo, &index, &changes);
                self.invalidate_worktree_display_cache(&repo.top_level);
                written?;
                Ok(RestoreTurnCheckpoint::Restored { tree: target.clone() })
            })
        })
    }

    /// Whether the person hid one of the changed files from Git, so that nothing here can tell
    /// what is in it.
    fn hidden_by_the_person(
        &self,
        repo: &RepositoryPaths,
        changes: &[TreeChange],
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitError> {
        let paths: Vec<&str> = changes.iter().map(|change| change.path.as_str()).collect();
        for group in argument_groups(&paths) {
            let list = ["--literal-pathspecs", "ls-files", "-v", "-z", "--"];
            let listed = self.checkpoint_output(repo, &[list.as_slice(), group.as_slice()].concat(), cancel)?;
            // `S` is skip-worktree, a small letter assume-unchanged.
            if listed.split('\0').any(|entry| entry.starts_with(|tag: char| tag == 'S' || tag.is_ascii_lowercase())) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a file about to be written would take the place of something the comparison could
    /// not see: a file that is ignored by now, a repository of its own, or a folder that holds one.
    fn hides_other_work(
        &self,
        repo: &RepositoryPaths,
        changes: &[TreeChange],
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitError> {
        let removed: HashSet<String> =
            changes.iter().filter(|change| change.status == 'D').map(|change| change.path.to_lowercase()).collect();
        // What goes away before the files are written. Once the ignore rules change as well, some
        // of these may stay, and none of them may make room for a file; nor may an ignored file,
        // which stays.
        let rules_change = changes.iter().any(|change| is_ignore_file(&change.path));
        let mut going: HashSet<&str> = changes
            .iter()
            .filter(|change| change.status == 'D' && change.old_mode != GITLINK_MODE && !rules_change)
            .map(|change| change.path.as_str())
            .collect();
        if changes.iter().any(|change| change.status == 'A') {
            // An index that isn't there tracks nothing, so the rules speak for every file.
            let paths: Vec<&str> = going.iter().copied().collect();
            let staying =
                self.with_checkpoint_index(|index| self.ignored_among(repo, &index.to_string_lossy(), &paths))?;
            going.retain(|path| !staying.contains(*path));
        }
        for change in changes.iter().filter(|change| change.status != 'D' && change.new_mode != GITLINK_MODE) {
            if change.old_mode == GITLINK_MODE {
                return Ok(true);
            }
            if change.status != 'A' {
                continue;
            }
            if place_is_taken(&repo.top_level, &change.path, &going) {
                return Ok(true);
            }
            // The same file under another case is the one the turn renamed.
            if removed.contains(&change.path.to_lowercase()) {
                continue;
            }
            let Ok(found) = std::fs::symlink_metadata(repo.top_level.join(&change.path)) else { continue };
            if found.is_dir() {
                continue;
            }
            if found.is_symlink() || change.new_mode == SYMLINK_MODE {
                return Ok(true);
            }
            let hash = self.checkpoint_output(repo, &["hash-object", "--", &change.path], cancel)?;
            if hash.trim() != change.new_oid {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Writes `changes` from `index`, which holds the files as they were. A file whose place
    /// something else took at the last moment is left out and named in the error: Git would delete
    /// a whole folder for it.
    fn put_files_back(&self, repo: &RepositoryPaths, index: &str, changes: &[TreeChange]) -> Result<(), GitError> {
        let options = RunOptions { git_index_file: Some(index), mutation: true, ..RunOptions::default() };
        let nothing = HashSet::new();
        let write = |paths: &[&str]| -> Result<(), GitError> {
            let (taken, free): (Vec<&str>, Vec<&str>) =
                paths.iter().partition(|path| place_is_taken(&repo.top_level, path, &nothing));
            for group in argument_groups(&free) {
                let args = [&["checkout-index", "-f", "--"], group.as_slice()].concat();
                self.run(&repo.top_level, &args, &options)?;
            }
            match taken.first() {
                None => Ok(()),
                Some(path) => Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    format!("{path} could not be put back: something else is in its place now."),
                )),
            }
        };
        let removed: Vec<&str> = changes
            .iter()
            .filter(|change| change.status == 'D' && change.old_mode != GITLINK_MODE)
            .map(|change| change.path.as_str())
            .collect();
        let written: Vec<&str> = changes
            .iter()
            .filter(|change| change.status != 'D' && change.new_mode != GITLINK_MODE)
            .map(|change| change.path.as_str())
            .collect();
        let (rules_removed, removed): (Vec<&str>, Vec<&str>) =
            removed.into_iter().partition(|path| is_ignore_file(path));
        let (rules_written, written): (Vec<&str>, Vec<&str>) =
            written.into_iter().partition(|path| is_ignore_file(path));
        for path in rules_removed {
            remove_file(repo, path)?;
        }
        if !rules_written.is_empty() {
            write(&rules_written)?;
        }
        // An ignored file is the person's, also when the turn committed it (`git add -f .env`): no
        // checkpoint says what was in it before.
        let kept = self.ignored_among(repo, index, &removed)?;
        for path in removed.into_iter().filter(|path| !kept.contains(*path)) {
            remove_file(repo, path)?;
        }
        write(&written)
    }

    /// The ones of `paths` that the ignore rules in the folder cover now, `index` being tracked.
    fn ignored_among(&self, repo: &RepositoryPaths, index: &str, paths: &[&str]) -> Result<HashSet<String>, GitError> {
        let mut ignored = HashSet::new();
        for group in argument_groups(paths) {
            let list = ["--literal-pathspecs", "ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--"];
            let args = [list.as_slice(), group.as_slice()].concat();
            let options = RunOptions { git_index_file: Some(index), ..RunOptions::default() };
            let listed = self.run(&repo.top_level, &args, &options)?;
            ignored.extend(listed.stdout.split('\0').filter(|path| !path.is_empty()).map(str::to_owned));
        }
        Ok(ignored)
    }

    /// `pruneTurnCheckpoints`: keeps the refs of `keep_turn_ids` and of the `newest` other turns
    /// by commit date, and deletes the chat's others. Returns how many went.
    ///
    /// A clean checkout's ref points at `HEAD`, whose date says nothing about the turn, so a
    /// caller that knows the turns names them.
    pub fn prune_turn_checkpoints(
        &self,
        cwd: &Path,
        chat_id: &str,
        keep_turn_ids: &[String],
        newest: usize,
        cancel: Option<&CancelToken>,
    ) -> Result<usize, GitError> {
        let prefix = turn_checkpoint_chat_ref_prefix(chat_id)?;
        let Some(repo) = self.repository_paths(cwd, cancel)? else { return Ok(0) };
        let named: HashSet<String> = keep_turn_ids.iter().filter_map(|id| encoded_segment(id, "turnId").ok()).collect();
        self.enqueue_mutation(&repo.common_dir, || {
            let refs = self.checkpoint_refs(&repo, &prefix, cancel)?;
            let mut retained: HashSet<&str> = HashSet::new();
            let mut deleted = 0;
            for reference in &refs {
                let turn = reference[prefix.len()..].split('/').next().unwrap_or_default();
                if named.contains(turn) || retained.contains(turn) {
                    continue;
                }
                if retained.len() < newest {
                    retained.insert(turn);
                    continue;
                }
                let result = self.run(
                    &repo.cwd,
                    &["update-ref", "--no-deref", "-d", reference],
                    &RunOptions {
                        allow_exit_codes: &[1],
                        mutation: true,
                        cancel,
                        extra_config: &without_hooks(),
                        ..RunOptions::default()
                    },
                )?;
                deleted += usize::from(result.exit_code == 0);
            }
            Ok(deleted)
        })
    }
}

/// Whether writing `path` below `root` would delete something other than the files in `going`:
/// what is in a folder of that name, or a file where one of its own folders has to be. Folders
/// with nothing in them don't count, and whatever cannot be read does.
fn place_is_taken(root: &Path, path: &str, going: &HashSet<&str>) -> bool {
    for (end, _) in path.match_indices('/') {
        let parent = &path[..end];
        match std::fs::symlink_metadata(root.join(parent)) {
            Ok(found) if found.is_dir() => {}
            // Nothing can be below a file that goes away, or below a folder that isn't there.
            Ok(_) => return !going.contains(parent),
            Err(error) => return error.kind() != std::io::ErrorKind::NotFound,
        }
    }
    match std::fs::symlink_metadata(root.join(path)) {
        Ok(found) => found.is_dir() && holds_other_files(&root.join(path), path, going),
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Whether the folder at `absolute`, `path` from the repository's root, holds a file that isn't
/// one of `going`. Links are not followed.
fn holds_other_files(absolute: &Path, path: &str, going: &HashSet<&str>) -> bool {
    let Ok(entries) = std::fs::read_dir(absolute) else { return true };
    entries.into_iter().any(|entry| {
        let Ok(entry) = entry else { return true };
        let name = entry.file_name();
        let (Some(name), Ok(kind)) = (name.to_str(), entry.file_type()) else { return true };
        let below = format!("{path}/{name}");
        if kind.is_dir() { holds_other_files(&entry.path(), &below, going) } else { !going.contains(below.as_str()) }
    })
}

/// Deletes one file and the folders it leaves empty, never the workspace folder itself.
fn remove_file(repo: &RepositoryPaths, path: &str) -> Result<(), GitError> {
    let Some(path) = normalized_relative_worktree_path(path) else { return Ok(()) };
    let absolute = repo.top_level.join(path);
    match std::fs::remove_file(&absolute) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(restore_failed(&error)),
    }
    let mut parent = absolute.parent();
    while let Some(folder) = parent.filter(|folder| *folder != repo.top_level && *folder != repo.cwd) {
        if !folder.starts_with(&repo.top_level) || std::fs::remove_dir(folder).is_err() {
            break;
        }
        parent = folder.parent();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_have_the_names_the_electron_app_gives_them() {
        assert_eq!(
            turn_checkpoint_ref("chat_1:a", "turn-1", TurnStage::Pre).unwrap(),
            "refs/aiden/checkpoints/chat_u1_ca/turn-1/pre"
        );
        assert_eq!(turn_checkpoint_chat_ref_prefix("a.b").unwrap(), "refs/aiden/checkpoints/a.b/");
        for bad in ["", "..", ".a", "a.", "a/b", "a b", &"x".repeat(161)] {
            let error = turn_checkpoint_ref(bad, "turn", TurnStage::Post).unwrap_err();
            assert_eq!(error.message, "The turn checkpoint chatId is invalid.", "{bad:?}");
            assert_eq!(
                turn_checkpoint_ref("chat", bad, TurnStage::Post).unwrap_err().message,
                "The turn checkpoint turnId is invalid."
            );
        }
    }

    #[test]
    fn a_cut_patch_keeps_whole_characters() {
        assert_eq!(capped("aé".to_owned(), 2), "a");
        assert_eq!(capped("aé".to_owned(), 3), "aé");
    }

    #[test]
    fn long_path_lists_are_split_and_none_is_lost() {
        let paths: Vec<String> = (0..3_000).map(|n| format!("{n:0>100}")).collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let groups = argument_groups(&paths);
        assert!(groups.len() > 1);
        assert!(groups.iter().all(|group| group.iter().map(|p| p.len() + 1).sum::<usize>() <= MAX_PATH_ARGUMENT_BYTES));
        assert_eq!(groups.concat(), paths);
        assert!(argument_groups(&[]).is_empty());
    }
}
