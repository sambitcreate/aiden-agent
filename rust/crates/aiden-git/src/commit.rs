//! `GitService.commit`: an isolated index transaction, commit hooks with the non-editor
//! environment of `git commit -m`, a candidate commit built with `commit-tree`, and a
//! compare-and-swap ref update that never overwrites an external branch advance.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use aiden_json::{Object, Value};

use crate::cancel::CancelToken;
use crate::error::{GitError, GitErrorCode};
use crate::parse::parse_git_status;
use crate::service::{GitService, RepositoryPaths, RunOptions};

/// `GitCommitInput.mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitMode {
    /// Only what is already staged.
    Staged,
    /// Every reviewed change.
    All,
}

/// `GitCommitInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInput {
    /// The review's authoritative snapshot.
    pub expected_snapshot: String,
    /// The commit message.
    pub message: String,
    /// Which changes to include.
    pub mode: CommitMode,
}

/// `GitCommitResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitResult {
    /// The new commit.
    pub commit: String,
    /// The branch it was committed on.
    pub branch: String,
    /// The first line of the final message.
    pub subject: String,
    /// Changes left in the working tree, when refresh succeeded.
    pub remaining_changes: Option<u64>,
    /// Anything that happened after the commit succeeded.
    pub warning: Option<String>,
}

impl CommitResult {
    /// The IPC shape.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("commit", self.commit.as_str().into());
        o.insert("branch", self.branch.as_str().into());
        o.insert("subject", self.subject.as_str().into());
        if let Some(remaining) = self.remaining_changes {
            o.insert("remainingChanges", Value::Number(remaining as f64));
        }
        if let Some(warning) = &self.warning {
            o.insert("warning", warning.as_str().into());
        }
        Value::Object(o)
    }
}

/// `CommitRefReconciliation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefReconciliation {
    Absent,
    Advanced,
    Exact,
    Unknown,
}

/// `IndexFinalization`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndexFinalization {
    BranchMoved,
    Failed,
    Finalized,
    HeadLocked,
    HeadMoved,
}

struct IndexTransaction {
    index_path: PathBuf,
    lock_path: PathBuf,
    message_path: PathBuf,
    temp_dir: PathBuf,
    temp_index_path: PathBuf,
    lock_open: bool,
}

impl IndexTransaction {
    fn release(&mut self) {
        self.lock_open = false;
        let _ignored = std::fs::remove_file(&self.lock_path);
        let _ignored = std::fs::remove_dir_all(&self.temp_dir);
    }
}

struct HeadGuard {
    head_lock_path: PathBuf,
    ref_lock_path: PathBuf,
}

impl HeadGuard {
    fn release(self) {
        let _ignored = std::fs::remove_file(&self.ref_lock_path);
        let _ignored = std::fs::remove_file(&self.head_lock_path);
    }
}

fn create_new(path: &Path, mode: u32) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

fn hook_args(name: &str, args: &[&str]) -> Vec<String> {
    let mut out = vec!["hook".to_owned(), "run".to_owned(), "--ignore-missing".to_owned(), name.to_owned()];
    if !args.is_empty() {
        out.push("--".to_owned());
        out.extend(args.iter().map(|arg| (*arg).to_owned()));
    }
    out
}

fn subject_of(message: &str) -> String {
    message.split(['\r', '\n']).next().unwrap_or(message).to_owned()
}

fn status_uncommitted(git: &GitService, repo: &RepositoryPaths, cancel: Option<&CancelToken>) -> Result<u64, GitError> {
    let raw = git.run(
        &repo.cwd,
        &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"],
        &RunOptions { cancel, ..RunOptions::default() },
    )?;
    Ok(parse_git_status(&raw.stdout).uncommitted)
}

impl GitService {
    fn begin_index_transaction(
        &self,
        repo: &RepositoryPaths,
        cancel: Option<&CancelToken>,
    ) -> Result<IndexTransaction, GitError> {
        let index_path = self.repository_git_path(repo, "index", cancel)?;
        let lock_path = PathBuf::from(format!("{}.lock", index_path.display()));
        let lock_file = match create_new(&lock_path, 0o666) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "Git's index is busy. Wait for the other Git operation to finish, then refresh Review.",
                ));
            }
            Err(_) => {
                return Err(GitError::new(GitErrorCode::CommandFailed, "Aiden could not lock Git's index safely."));
            }
        };
        // `fs.mkdtemp`: a fresh, owner-only folder that cannot have been planted in advance.
        let temp_dir = match crate::runner::create_private_temp_dir("aiden-git-index-") {
            Ok(dir) => dir,
            Err(_) => {
                drop(lock_file);
                let _ignored = std::fs::remove_file(&lock_path);
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "Aiden could not create an isolated Git index.",
                ));
            }
        };
        let temp_index_path = temp_dir.join("index");
        let message_path = temp_dir.join("COMMIT_EDITMSG");
        let setup = (|| -> Result<(), GitError> {
            match std::fs::copy(&index_path, &temp_index_path) {
                Ok(_) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let index = temp_index_path.to_string_lossy().into_owned();
                    self.run(
                        &repo.cwd,
                        &["read-tree", "--empty"],
                        &RunOptions { git_index_file: Some(&index), mutation: true, cancel, ..RunOptions::default() },
                    )?;
                    Ok(())
                }
                Err(_) => {
                    Err(GitError::new(GitErrorCode::CommandFailed, "Aiden could not create an isolated Git index."))
                }
            }
        })();
        if let Err(error) = setup {
            drop(lock_file);
            let _ignored = std::fs::remove_file(&lock_path);
            let _ignored = std::fs::remove_dir_all(&temp_dir);
            return Err(error);
        }
        // The lock file is re-opened during finalization; keep the handle alive by holding it here
        // is unnecessary when we reopen with truncate, but the lock itself must exist.
        drop(lock_file);
        Ok(IndexTransaction { index_path, lock_path, message_path, temp_dir, temp_index_path, lock_open: true })
    }

    fn finalize_index_transaction(&self, transaction: &mut IndexTransaction) -> Result<(), GitError> {
        if !transaction.lock_open {
            return Ok(());
        }
        let contents = std::fs::read(&transaction.temp_index_path).map_err(|error| {
            GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not read its isolated index: {error}"))
        })?;
        let mut handle =
            OpenOptions::new().write(true).truncate(false).open(&transaction.lock_path).map_err(|error| {
                GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not finalize Git's index: {error}"))
            })?;
        {
            use std::io::Write;
            handle.set_len(0).map_err(|error| {
                GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not finalize Git's index: {error}"))
            })?;
            if !contents.is_empty() {
                handle.write_all(&contents).map_err(|error| {
                    GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not finalize Git's index: {error}"))
                })?;
            }
            handle.sync_all().map_err(|error| {
                GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not finalize Git's index: {error}"))
            })?;
        }
        drop(handle);
        std::fs::rename(&transaction.lock_path, &transaction.index_path).map_err(|error| {
            GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not finalize Git's index: {error}"))
        })?;
        transaction.lock_open = false;
        Ok(())
    }

    fn begin_head_guard_for(&self, repo: &RepositoryPaths, branch_ref: &str) -> std::io::Result<HeadGuard> {
        let head_path =
            self.repository_git_path(repo, "HEAD", None).map_err(|error| std::io::Error::other(error.message))?;
        let ref_path =
            self.repository_git_path(repo, branch_ref, None).map_err(|error| std::io::Error::other(error.message))?;
        let head_lock_path = PathBuf::from(format!("{}.lock", head_path.display()));
        let ref_lock_path = PathBuf::from(format!("{}.lock", ref_path.display()));
        let head_lock = create_new(&head_lock_path, 0o600)?;
        match create_new(&ref_lock_path, 0o600) {
            Ok(ref_lock) => {
                drop(ref_lock);
                drop(head_lock);
                Ok(HeadGuard { head_lock_path, ref_lock_path })
            }
            Err(error) => {
                drop(head_lock);
                let _ignored = std::fs::remove_file(&head_lock_path);
                Err(error)
            }
        }
    }

    fn reconcile_commit_ref(
        &self,
        repo: &RepositoryPaths,
        branch_ref: &str,
        candidate_commit: &str,
    ) -> RefReconciliation {
        let run = |args: &[&str], allow: &[i32]| {
            self.run(
                &repo.cwd,
                args,
                &RunOptions { allow_exit_codes: allow, timeout_ms: Some(4_000), ..RunOptions::default() },
            )
        };
        let show = match run(&["show-ref", "--verify", "--hash", branch_ref], &[1]) {
            Ok(result) => result,
            Err(_) => return RefReconciliation::Unknown,
        };
        if show.exit_code != 0 {
            return RefReconciliation::Absent;
        }
        let current = show.stdout.trim();
        if current == candidate_commit {
            return RefReconciliation::Exact;
        }
        let ancestor = match run(&["merge-base", "--is-ancestor", candidate_commit, current], &[1]) {
            Ok(result) => result,
            Err(_) => return RefReconciliation::Unknown,
        };
        if ancestor.exit_code == 0 {
            return RefReconciliation::Advanced;
        }
        match run(&["reflog", "show", "--format=%H", branch_ref], &[1]) {
            Ok(reflog) => {
                if reflog.stdout.lines().any(|line| line.trim() == candidate_commit) {
                    RefReconciliation::Advanced
                } else {
                    RefReconciliation::Absent
                }
            }
            Err(_) => RefReconciliation::Unknown,
        }
    }

    fn uncancelled_symbolic_head(&self, repo: &RepositoryPaths) -> Result<Option<String>, GitError> {
        match self.run(
            &repo.cwd,
            &["symbolic-ref", "--quiet", "HEAD"],
            &RunOptions { allow_exit_codes: &[1], timeout_ms: Some(4_000), ..RunOptions::default() },
        ) {
            Ok(result) if result.exit_code == 0 => Ok(Some(result.stdout.trim().to_owned())),
            Ok(_) => Ok(None),
            Err(error) if error.is_aborted() => Err(error),
            Err(_) => Ok(None),
        }
    }

    fn finalize_index_for_head(
        &self,
        repo: &RepositoryPaths,
        branch_ref: &str,
        candidate_commit: &str,
        transaction: &mut IndexTransaction,
    ) -> IndexFinalization {
        let guard = match self.begin_head_guard_for(repo, branch_ref) {
            Ok(guard) => guard,
            Err(_) => return IndexFinalization::HeadLocked,
        };
        let outcome = (|| {
            match self.uncancelled_symbolic_head(repo) {
                Ok(Some(head)) if head == branch_ref => {}
                _ => return IndexFinalization::BranchMoved,
            }
            if self.reconcile_commit_ref(repo, branch_ref, candidate_commit) != RefReconciliation::Exact {
                return IndexFinalization::BranchMoved;
            }
            if self.finalize_index_transaction(transaction).is_err() {
                transaction.lock_open = false;
                let _ignored = std::fs::remove_file(&transaction.lock_path);
                return IndexFinalization::Failed;
            }
            match self.uncancelled_symbolic_head(repo) {
                Ok(Some(head)) if head == branch_ref => {}
                _ => return IndexFinalization::HeadMoved,
            }
            if self.reconcile_commit_ref(repo, branch_ref, candidate_commit) == RefReconciliation::Exact {
                IndexFinalization::Finalized
            } else {
                IndexFinalization::HeadMoved
            }
        })();
        guard.release();
        outcome
    }

    fn run_hook(
        &self,
        repo: &RepositoryPaths,
        name: &str,
        args: &[&str],
        git_index_file: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<(), GitError> {
        let owned = hook_args(name, args);
        let borrowed: Vec<&str> = owned.iter().map(String::as_str).collect();
        self.run(
            &repo.cwd,
            &borrowed,
            &RunOptions {
                git_index_file,
                mutation: true,
                non_interactive_commit: true,
                cancel,
                ..RunOptions::default()
            },
        )?;
        Ok(())
    }

    fn write_message(transaction: &IndexTransaction, text: &str) -> Result<(), GitError> {
        crate::runner::write_file_with_mode(&transaction.message_path, format!("{text}\n").as_bytes(), 0o600).map_err(
            |error| {
                GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not write the commit message: {error}"))
            },
        )
    }

    fn read_bounded_message(transaction: &IndexTransaction, invalid: &str) -> Result<String, GitError> {
        let text = std::fs::read_to_string(&transaction.message_path)
            .map_err(|error| {
                GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not read the commit message: {error}"))
            })?
            .trim()
            .to_owned();
        if text.is_empty() || text.contains('\0') || text.encode_utf16().count() > 10_000 {
            return Err(GitError::new(GitErrorCode::InvalidInput, invalid));
        }
        Ok(text)
    }

    /// `commit`: commit reviewed changes through an isolated index and a compare-and-swap ref.
    pub fn commit(
        &self,
        cwd: &Path,
        input: &CommitInput,
        cancel: Option<&CancelToken>,
    ) -> Result<CommitResult, GitError> {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(GitError::aborted());
        }
        let message = input.message.trim().to_owned();
        // `message.length`: UTF-16 code units, as JavaScript counts them.
        if message.is_empty() || message.contains('\0') || message.encode_utf16().count() > 10_000 {
            return Err(GitError::new(
                GitErrorCode::InvalidInput,
                "Enter a commit message between 1 and 10,000 characters.",
            ));
        }
        let is_hex = |value: &str, low: usize, high: usize| {
            (low..=high).contains(&value.len())
                && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        };
        if !is_hex(&input.expected_snapshot, 64, 64) {
            return Err(GitError::new(GitErrorCode::InvalidInput, "Refresh Review before committing these changes."));
        }
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        let committed =
            self.enqueue_mutation(&repo.common_dir, || self.commit_inner(&repo, input, &message, cancel))?;
        // `reportAnalyticsEvent("git_commit", {})` once the mutation resolves, recovered commits included.
        aiden_analytics::report::report_analytics_event("git_commit", None);
        Ok(committed)
    }

    fn commit_inner(
        &self,
        repo: &RepositoryPaths,
        input: &CommitInput,
        message: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<CommitResult, GitError> {
        let mut transaction = self.begin_index_transaction(repo, cancel)?;
        let mut candidate_commit: Option<String> = None;
        let mut branch_ref: Option<String> = None;
        let mut ref_update_attempted = false;
        let branch = std::cell::RefCell::new("current branch".to_owned());
        let subject = std::cell::RefCell::new(subject_of(message));
        let temp_index = transaction.temp_index_path.to_string_lossy().into_owned();
        let outcome = (|| -> Result<CommitResult, GitError> {
            let review = self.inspect_review(repo, cancel)?;
            if let Some(name) = &review.branch {
                *branch.borrow_mut() = name.clone();
            }
            if review.commit.snapshot.as_deref() != Some(input.expected_snapshot.as_str()) {
                return Err(GitError::new(
                    GitErrorCode::StaleSnapshot,
                    "The working tree changed after this review. Refresh the changes before committing.",
                ));
            }
            if !review.commit.allowed {
                let code = if !review.commit.repository_root {
                    GitErrorCode::UnsupportedScope
                } else if review.summary.conflicted_files > 0 {
                    GitErrorCode::Conflicted
                } else {
                    GitErrorCode::CommandFailed
                };
                return Err(GitError::new(
                    code,
                    review
                        .commit
                        .reason
                        .clone()
                        .unwrap_or_else(|| "These changes cannot be committed from Aiden.".to_owned()),
                ));
            }
            if input.mode == CommitMode::Staged && review.summary.staged_files == 0 {
                return Err(GitError::new(GitErrorCode::InvalidInput, "There are no staged changes to commit."));
            }
            let head = self.run(
                &repo.cwd,
                &["rev-parse", "--verify", "HEAD"],
                &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
            )?;
            let symbolic = self.run(
                &repo.cwd,
                &["symbolic-ref", "--quiet", "HEAD"],
                &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
            )?;
            if symbolic.exit_code != 0 || !symbolic.stdout.trim().starts_with("refs/heads/") {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "Switch to a local branch before committing from Aiden.",
                ));
            }
            let expected_head = (head.exit_code == 0).then(|| head.stdout.trim().to_owned());
            let ref_name = symbolic.stdout.trim().to_owned();
            branch_ref = Some(ref_name.clone());
            *branch.borrow_mut() = ref_name.strip_prefix("refs/heads/").unwrap_or(&ref_name).to_owned();
            if input.mode == CommitMode::All {
                self.run(
                    &repo.cwd,
                    &["add", "-A", "--", "."],
                    &RunOptions { git_index_file: Some(&temp_index), mutation: true, cancel, ..RunOptions::default() },
                )?;
            }
            let intended_tree = self
                .run(
                    &repo.cwd,
                    &["write-tree"],
                    &RunOptions { git_index_file: Some(&temp_index), mutation: true, cancel, ..RunOptions::default() },
                )?
                .stdout
                .trim()
                .to_owned();
            let verified = self.inspect_review(repo, cancel)?;
            if verified.commit.snapshot.as_deref() != Some(input.expected_snapshot.as_str()) {
                return Err(GitError::new(
                    GitErrorCode::StaleSnapshot,
                    "The working tree changed while Aiden prepared the commit. Refresh Review before retrying.",
                ));
            }
            Self::write_message(&transaction, message)?;
            self.run_hook(repo, "pre-commit", &[], Some(&temp_index), cancel)?;
            let message_path = transaction.message_path.to_string_lossy().into_owned();
            self.run_hook(repo, "prepare-commit-msg", &[&message_path, "message"], Some(&temp_index), cancel)?;
            let final_message = Self::read_bounded_message(
                &transaction,
                "The prepared commit message must be between 1 and 10,000 characters.",
            )?;
            Self::write_message(&transaction, &final_message)?;
            self.run_hook(repo, "commit-msg", &[&message_path], Some(&temp_index), cancel)?;
            let final_message = Self::read_bounded_message(
                &transaction,
                "The commit-message hook produced an invalid commit message.",
            )?;
            Self::write_message(&transaction, &final_message)?;
            *subject.borrow_mut() = subject_of(&final_message);
            let hook_tree = self
                .run(
                    &repo.cwd,
                    &["write-tree"],
                    &RunOptions { git_index_file: Some(&temp_index), mutation: true, cancel, ..RunOptions::default() },
                )?
                .stdout
                .trim()
                .to_owned();
            if hook_tree != intended_tree {
                return Err(GitError::new(
                    GitErrorCode::StaleSnapshot,
                    "A Git hook changed the selected index. Review the hook's changes before committing.",
                ));
            }
            let signing = self.run(
                &repo.cwd,
                &["config", "--bool", "--get", "commit.gpgSign"],
                &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
            )?;
            let mut commit_args = vec!["commit-tree".to_owned(), intended_tree];
            if let Some(head) = &expected_head {
                commit_args.push("-p".to_owned());
                commit_args.push(head.clone());
            }
            if signing.exit_code == 0 && signing.stdout.trim() == "true" {
                commit_args.push("-S".to_owned());
            }
            commit_args.push("-F".to_owned());
            commit_args.push(message_path);
            let borrowed: Vec<&str> = commit_args.iter().map(String::as_str).collect();
            let candidate = self
                .run(&repo.cwd, &borrowed, &RunOptions { mutation: true, cancel, ..RunOptions::default() })?
                .stdout
                .trim()
                .to_owned();
            candidate_commit = Some(candidate.clone());
            let current_symbolic = self.run(
                &repo.cwd,
                &["symbolic-ref", "--quiet", "HEAD"],
                &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
            )?;
            if current_symbolic.exit_code != 0 || current_symbolic.stdout.trim() != ref_name {
                return Err(GitError::new(
                    GitErrorCode::StaleSnapshot,
                    "The current branch changed while Aiden prepared the commit. Refresh Review before retrying.",
                ));
            }
            let mut warnings: Vec<String> = Vec::new();
            let mut ref_update_confirmed = false;
            let mut reconciliation: Option<RefReconciliation> = None;
            let expected_old = expected_head.clone().unwrap_or_default();
            ref_update_attempted = true;
            let update_ref = self.run(
                &repo.cwd,
                &[
                    "update-ref",
                    "-m",
                    &format!("commit: {}", truncate_chars(&subject.borrow(), 240)),
                    &ref_name,
                    &candidate,
                    &expected_old,
                ],
                &RunOptions { mutation: true, cancel, ..RunOptions::default() },
            );
            match update_ref {
                Ok(_) => ref_update_confirmed = true,
                Err(detail) => match self.reconcile_commit_ref(repo, &ref_name, &candidate) {
                    RefReconciliation::Absent => return Err(detail),
                    RefReconciliation::Unknown => {
                        return Err(GitError::new(
                            GitErrorCode::CommandFailed,
                            "Git stopped responding while Aiden updated the branch, and the commit outcome could not be verified.",
                        ));
                    }
                    other => {
                        reconciliation = Some(other);
                        warnings.push(
                            "The commit completed, but Git stopped responding before Aiden received confirmation."
                                .to_owned(),
                        );
                    }
                },
            }
            // `reconciliation ??= …`: a reconciliation from the failed update stands.
            let reconciliation =
                reconciliation.unwrap_or_else(|| self.reconcile_commit_ref(repo, &ref_name, &candidate));
            let finalization = if reconciliation == RefReconciliation::Exact {
                Some(self.finalize_index_for_head(repo, &ref_name, &candidate, &mut transaction))
            } else {
                None
            };
            match (reconciliation, finalization) {
                (RefReconciliation::Absent | RefReconciliation::Advanced, _) | (_, Some(IndexFinalization::BranchMoved)) => {
                    warnings.push("The commit was created, but the checked-out branch moved again. Aiden left the real index unchanged; refresh Review before continuing.".to_owned());
                }
                (RefReconciliation::Unknown, _) => warnings.push(if ref_update_confirmed {
                    "Git confirmed the commit, but Aiden could not verify the branch afterward. Aiden left the real index unchanged; refresh Review before continuing.".to_owned()
                } else {
                    "The commit outcome could not be verified. Aiden left the real index unchanged; refresh Review before continuing.".to_owned()
                }),
                (_, Some(IndexFinalization::HeadLocked)) => warnings.push(
                    "The commit was created, but another Git process locked HEAD. Aiden left the real index unchanged; refresh Review before continuing."
                        .to_owned(),
                ),
                (_, Some(IndexFinalization::Failed)) => warnings.push(
                    "The commit was created, but Aiden could not refresh Git's index. Refresh Review and restage if needed.".to_owned(),
                ),
                (_, Some(IndexFinalization::HeadMoved)) => warnings.push(
                    "The commit was created, but HEAD changed while Aiden finalized Git's index. Refresh Review and restage before continuing."
                        .to_owned(),
                ),
                _ => {}
            }
            let index_finalized = finalization == Some(IndexFinalization::Finalized);
            if index_finalized {
                if let Err(error) = self.run_hook(repo, "post-commit", &[], None, None) {
                    warnings.push(format!(
                        "The commit was created, but its post-commit hook did not finish cleanly: {}",
                        error.message
                    ));
                }
            } else {
                warnings.push(
                    "Aiden did not run the post-commit hook because the branch and index could not be finalized together."
                        .to_owned(),
                );
            }
            let remaining_changes = match status_uncommitted(self, repo, None) {
                Ok(count) => Some(count),
                Err(_) => {
                    warnings.push(
                        "Aiden could not refresh the remaining-change count. Refresh Review to reconcile it."
                            .to_owned(),
                    );
                    None
                }
            };
            Ok(CommitResult {
                commit: candidate,
                branch: branch.borrow().clone(),
                subject: subject.borrow().clone(),
                remaining_changes,
                warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
            })
        })();
        match outcome {
            Ok(result) => {
                transaction.release();
                Ok(result)
            }
            Err(error) => {
                let reconciled = match (&candidate_commit, &branch_ref) {
                    (Some(candidate), Some(ref_name)) if ref_update_attempted => {
                        self.reconcile_commit_ref(repo, ref_name, candidate)
                    }
                    _ => RefReconciliation::Absent,
                };
                if let (Some(candidate), Some(ref_name)) = (&candidate_commit, &branch_ref)
                    && matches!(reconciled, RefReconciliation::Exact | RefReconciliation::Advanced)
                {
                    let mut warning =
                        "The commit was created, but Aiden could not finish reconciling its result. Refresh Review before continuing.".to_owned();
                    let finalization = if reconciled == RefReconciliation::Exact {
                        self.finalize_index_for_head(repo, ref_name, candidate, &mut transaction)
                    } else {
                        IndexFinalization::BranchMoved
                    };
                    if matches!(finalization, IndexFinalization::Failed | IndexFinalization::HeadMoved) {
                        warning.push_str(" Git's index may need to be restaged.");
                    } else if finalization != IndexFinalization::Finalized {
                        warning.push_str(" Aiden left the real index unchanged because HEAD could not be locked to the committed branch.");
                    }
                    if finalization == IndexFinalization::Finalized {
                        if let Err(hook_error) = self.run_hook(repo, "post-commit", &[], None, None) {
                            warning.push_str(&format!(
                                " The post-commit hook did not finish cleanly: {}",
                                hook_error.message
                            ));
                        }
                    } else {
                        warning.push_str(" Aiden did not run the post-commit hook.");
                    }
                    transaction.release();
                    return Ok(CommitResult {
                        commit: candidate.clone(),
                        branch: branch.borrow().clone(),
                        subject: subject.borrow().clone(),
                        remaining_changes: None,
                        warning: Some(warning),
                    });
                }
                transaction.release();
                // The TS wraps every failure, a cancellation included, with what happened to the index.
                let code = error.code;
                let base = error.message;
                let message = if reconciled == RefReconciliation::Unknown {
                    format!(
                        "{base} Aiden could not determine whether the branch was updated. The real Git index was left unchanged; refresh Review and inspect the branch before retrying."
                    )
                } else {
                    format!(
                        "{base} No commit was created, and Aiden left the real Git index unchanged. Refresh Review before retrying because a hook or external editor may have changed files."
                    )
                };
                Err(GitError::new(code, message))
            }
        }
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}
