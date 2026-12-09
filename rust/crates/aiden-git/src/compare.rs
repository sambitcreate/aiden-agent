//! `GitService.compare` / `comparisonDiff`: the current branch's divergence from a local or
//! last-fetched branch, computed from the merge base and frozen into a snapshot.

use std::collections::BTreeMap;
use std::path::Path;

use aiden_json::{Object, Value};
use sha2::{Digest, Sha256};

use crate::cancel::CancelToken;
use crate::error::{GitError, GitErrorCode};
use crate::parse::{parse_git_name_status, parse_git_numstat};
use crate::review::{FileDiff, ReviewEntry, ReviewSummary, hex};
use crate::service::{GitService, RepositoryPaths, RunOptions};

/// `GitComparison`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comparison {
    /// The current branch.
    pub current_branch: Option<String>,
    /// The reviewed head.
    pub expected_head: String,
    /// The reviewed target commit.
    pub expected_target: String,
    /// The target ref (`refs/heads/...` or `refs/remotes/...`).
    pub target_ref: String,
    /// The display label.
    pub target_label: String,
    /// The merge base.
    pub merge_base: String,
    /// Commits the target has that the branch does not.
    pub behind: u64,
    /// Commits the branch has that the target does not.
    pub ahead: u64,
    /// The changed files.
    pub files: Vec<ReviewEntry>,
    /// Aggregated counts.
    pub summary: ReviewSummary,
    /// The comparison snapshot.
    pub snapshot: String,
    /// `remoteState`: `local-ref`.
    pub remote_state: String,
}

impl Comparison {
    /// The IPC shape.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        if let Some(branch) = &self.current_branch {
            o.insert("currentBranch", branch.as_str().into());
        }
        o.insert("expectedHead", self.expected_head.as_str().into());
        o.insert("expectedTarget", self.expected_target.as_str().into());
        o.insert("targetRef", self.target_ref.as_str().into());
        o.insert("targetLabel", self.target_label.as_str().into());
        o.insert("mergeBase", self.merge_base.as_str().into());
        o.insert("ahead", Value::Number(self.ahead as f64));
        o.insert("behind", Value::Number(self.behind as f64));
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|file| {
                let mut file_o = Object::new();
                file_o.insert("path", file.path.as_str().into());
                if let Some(previous) = &file.previous_path {
                    file_o.insert("previousPath", previous.as_str().into());
                }
                file_o.insert("status", file.status.as_str().into());
                file_o.insert("staged", file.staged.into());
                file_o.insert("unstaged", file.unstaged.into());
                if let Some(additions) = file.additions {
                    file_o.insert("additions", Value::Number(additions as f64));
                }
                if let Some(deletions) = file.deletions {
                    file_o.insert("deletions", Value::Number(deletions as f64));
                }
                if file.binary {
                    file_o.insert("binary", true.into());
                }
                Value::Object(file_o)
            })
            .collect();
        o.insert("files", Value::Array(files));
        o.insert("summary", self.summary.to_value());
        o.insert("snapshot", self.snapshot.as_str().into());
        o.insert("remoteState", self.remote_state.as_str().into());
        Value::Object(o)
    }
}

/// `GitComparisonDiffInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonDiffInput {
    /// The comparison's head.
    pub expected_head: String,
    /// The comparison's target commit.
    pub expected_target: String,
    /// The comparison's merge base.
    pub merge_base: String,
    /// The workspace-relative path.
    pub path: String,
    /// The comparison's target ref.
    pub target_ref: String,
}

struct ComparisonRefs {
    head: String,
    target: String,
    branch: Option<String>,
}

fn summary_of(files: &[ReviewEntry]) -> ReviewSummary {
    ReviewSummary {
        file_count: files.len() as u64,
        additions: files.iter().map(|file| file.additions.unwrap_or(0)).sum(),
        deletions: files.iter().map(|file| file.deletions.unwrap_or(0)).sum(),
        unavailable_stats: files.iter().filter(|file| file.additions.is_none() || file.deletions.is_none()).count()
            as u64,
        staged_files: 0,
        unstaged_files: 0,
        conflicted_files: 0,
    }
}

impl GitService {
    fn validate_comparison_target(
        &self,
        repo: &RepositoryPaths,
        target_ref: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<(), GitError> {
        if target_ref.contains('\0')
            || (!target_ref.starts_with("refs/heads/") && !target_ref.starts_with("refs/remotes/"))
        {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Choose a local or last-fetched branch to compare."));
        }
        let valid = self.run(
            &repo.cwd,
            &["check-ref-format", target_ref],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        if valid.exit_code != 0 {
            return Err(GitError::new(
                GitErrorCode::InvalidRef,
                "Choose a valid local or last-fetched branch to compare.",
            ));
        }
        Ok(())
    }

    fn comparison_refs(
        &self,
        repo: &RepositoryPaths,
        target_ref: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<ComparisonRefs, GitError> {
        let head = self.run(
            &repo.cwd,
            &["rev-parse", "--verify", "HEAD"],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        let target = self.run(
            &repo.cwd,
            &["show-ref", "--verify", "--hash", target_ref],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        let symbolic = self.run(
            &repo.cwd,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        if head.exit_code != 0 {
            return Err(GitError::new(GitErrorCode::Unborn, "Create the first commit before comparing branches."));
        }
        if target.exit_code != 0 {
            return Err(GitError::new(GitErrorCode::InvalidRef, "That comparison branch no longer exists locally."));
        }
        Ok(ComparisonRefs {
            head: head.stdout.trim().to_owned(),
            target: target.stdout.trim().to_owned(),
            branch: (symbolic.exit_code == 0).then(|| symbolic.stdout.trim().to_owned()),
        })
    }

    fn inspect_comparison(
        &self,
        repo: &RepositoryPaths,
        target_ref: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Comparison, GitError> {
        self.validate_comparison_target(repo, target_ref, cancel)?;
        for _ in 0..2 {
            let before = self.comparison_refs(repo, target_ref, cancel)?;
            let merge_base = self.run(
                &repo.cwd,
                &["merge-base", &before.target, &before.head],
                &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
            )?;
            if merge_base.exit_code != 0 {
                return Err(GitError::new(GitErrorCode::InvalidRef, "These branches do not share a common commit."));
            }
            let merge_base = merge_base.stdout.trim().to_owned();
            let counts = self.run(
                &repo.cwd,
                &["rev-list", "--left-right", "--count", &format!("{}...{}", before.target, before.head)],
                &RunOptions { cancel, ..RunOptions::default() },
            )?;
            let range = format!("{merge_base}..{}", before.head);
            let names = self.run(
                &repo.cwd,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--name-status",
                    "-z",
                    "--find-renames",
                    "--relative",
                    &range,
                    "--",
                    ".",
                ],
                &RunOptions { cancel, ..RunOptions::default() },
            )?;
            let numstat = self.run(
                &repo.cwd,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--numstat",
                    "-z",
                    "--find-renames",
                    "--relative",
                    &range,
                    "--",
                    ".",
                ],
                &RunOptions { cancel, ..RunOptions::default() },
            )?;
            let after = self.comparison_refs(repo, target_ref, cancel)?;
            if before.head != after.head || before.target != after.target {
                continue;
            }
            let stats: BTreeMap<String, _> =
                parse_git_numstat(&numstat.stdout).into_iter().map(|entry| (entry.path.clone(), entry)).collect();
            let files: Vec<ReviewEntry> = parse_git_name_status(&names.stdout)
                .into_iter()
                .map(|file| {
                    let stat = stats.get(&file.path);
                    ReviewEntry {
                        path: file.path,
                        previous_path: file.previous_path,
                        status: file.status,
                        staged: false,
                        unstaged: false,
                        additions: stat.and_then(|entry| entry.additions).map(|value| value as u64),
                        deletions: stat.and_then(|entry| entry.deletions).map(|value| value as u64),
                        binary: stat.is_some_and(|entry| entry.binary),
                    }
                })
                .collect();
            let mut counts_text = counts.stdout.split_whitespace();
            let behind = counts_text.next().and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
            let ahead = counts_text.next().and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
            let summary = summary_of(&files);
            let target_label = target_ref
                .strip_prefix("refs/heads/")
                .or_else(|| target_ref.strip_prefix("refs/remotes/"))
                .unwrap_or(target_ref)
                .to_owned();
            let mut hash = Sha256::new();
            hash.update(
                [
                    before.head.clone(),
                    before.target.clone(),
                    target_ref.to_owned(),
                    merge_base.clone(),
                    aiden_json::to_string(&ComparisonFilesJson::files(&files)),
                ]
                .join("\0"),
            );
            return Ok(Comparison {
                current_branch: before.branch,
                expected_head: before.head,
                expected_target: before.target,
                target_ref: target_ref.to_owned(),
                target_label,
                merge_base,
                ahead,
                behind,
                files,
                summary,
                snapshot: hex(&hash.finalize()),
                remote_state: "local-ref".to_owned(),
            });
        }
        Err(GitError::new(
            GitErrorCode::StaleSnapshot,
            "The branch moved while Aiden prepared this comparison. Refresh and try again.",
        ))
    }

    /// `compare`: the branch comparison, or an error outside a repository.
    pub fn compare(&self, cwd: &Path, target_ref: &str, cancel: Option<&CancelToken>) -> Result<Comparison, GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        self.stable_read(&repo.common_dir, cancel, || self.inspect_comparison(&repo, target_ref, cancel))
    }

    /// `comparisonDiff`: a bounded patch inside the frozen comparison.
    pub fn comparison_diff(
        &self,
        cwd: &Path,
        input: &ComparisonDiffInput,
        cancel: Option<&CancelToken>,
    ) -> Result<FileDiff, GitError> {
        let is_hex = |value: &str| {
            (40..=64).contains(&value.len())
                && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        for value in [&input.expected_head, &input.expected_target, &input.merge_base] {
            if !is_hex(value) {
                return Err(GitError::new(
                    GitErrorCode::InvalidInput,
                    "Refresh the branch comparison before opening this diff.",
                ));
            }
        }
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        if crate::review::lexical_workspace_path_public(&repo.cwd, &input.path).is_none() {
            return Err(GitError::new(GitErrorCode::CommandFailed, "Choose a changed file inside the workspace."));
        }
        let comparison =
            self.stable_read(&repo.common_dir, cancel, || self.inspect_comparison(&repo, &input.target_ref, cancel))?;
        if comparison.expected_head != input.expected_head
            || comparison.expected_target != input.expected_target
            || comparison.merge_base != input.merge_base
        {
            return Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                "The comparison changed. Refresh before opening this diff.",
            ));
        }
        let Some(file) = comparison.files.iter().find(|candidate| candidate.path == input.path) else {
            return Err(GitError::new(GitErrorCode::StaleSnapshot, "That file is no longer part of this comparison."));
        };
        let pathspecs: Vec<&str> = file
            .previous_path
            .as_deref()
            .map_or_else(|| vec![file.path.as_str()], |previous| vec![previous, file.path.as_str()]);
        for pathspec in &pathspecs {
            if crate::review::lexical_workspace_path_public(&repo.cwd, pathspec).is_none() {
                return Err(GitError::new(GitErrorCode::CommandFailed, "Choose a changed file inside the workspace."));
            }
        }
        let mut args =
            vec!["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--find-renames", "--unified=3", "--relative"];
        let range = format!("{}..{}", input.merge_base, input.expected_head);
        args.push(&range);
        args.push("--");
        args.extend(pathspecs.iter().copied());
        let result =
            self.run(&repo.cwd, &args, &RunOptions { cancel, allow_truncated_output: true, ..RunOptions::default() })?;
        let binary = result.stdout.lines().any(|line| {
            line.starts_with("GIT binary patch") || (line.starts_with("Binary files ") && line.ends_with(" differ"))
        });
        Ok(FileDiff { path: input.path.clone(), patch: result.stdout, binary, truncated: result.truncated })
    }
}

/// The exact JSON of the comparison's files used in its snapshot.
struct ComparisonFilesJson;

impl ComparisonFilesJson {
    fn files(files: &[ReviewEntry]) -> Value {
        Value::Array(
            files
                .iter()
                .map(|file| {
                    let mut o = Object::new();
                    o.insert("path", file.path.as_str().into());
                    if let Some(previous) = &file.previous_path {
                        o.insert("previousPath", previous.as_str().into());
                    }
                    o.insert("status", file.status.as_str().into());
                    o.insert("staged", file.staged.into());
                    o.insert("unstaged", file.unstaged.into());
                    if let Some(additions) = file.additions {
                        o.insert("additions", Value::Number(additions as f64));
                    }
                    if let Some(deletions) = file.deletions {
                        o.insert("deletions", Value::Number(deletions as f64));
                    }
                    if file.binary {
                        o.insert("binary", true.into());
                    }
                    Value::Object(o)
                })
                .collect(),
        )
    }
}
