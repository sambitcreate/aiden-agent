//! `GitService.pushCapability` / `push`: a reviewed remote endpoint frozen into a temporary
//! alias, a pre-push proxy that hands the real hook the reviewed remote name and URL, and a
//! ref update that is reconciled against the exact remote after a timeout, abort or output cap.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aiden_json::{Object, Value};
use sha2::{Digest, Sha256};

use crate::cancel::{CancelToken, cancelled};
use crate::error::{GitError, GitErrorCode};
use crate::review::hex;
use crate::service::{GitService, RepositoryPaths, RunOptions};

/// One resolved push endpoint and its remote-scoped transport policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTransport {
    /// The single push URL.
    pub endpoint: String,
    /// `remote.<name>.proxy`.
    pub proxy: Option<String>,
    /// `remote.<name>.proxyAuthMethod`.
    pub proxy_auth_method: Option<String>,
    /// `remote.<name>.receivepack` (a remote-scoped receive-pack policy).
    pub receive_pack: Option<String>,
}

/// `GitPushCapability`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushCapability {
    /// Push is allowed.
    pub allowed: bool,
    /// Why it is not.
    pub reason: Option<String>,
    /// The current branch.
    pub branch: Option<String>,
    /// The reviewed head.
    pub expected_head: Option<String>,
    /// Remotes with exactly one push URL.
    pub remotes: Vec<String>,
    /// Remote → credential-free transport identity.
    pub remote_identities: BTreeMap<String, String>,
    /// The remote the review suggested.
    pub suggested_remote: Option<String>,
    /// The branch the review suggested pushing to.
    pub destination_branch: Option<String>,
    /// The current upstream.
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: u64,
    /// Commits behind upstream.
    pub behind: u64,
    /// The workspace folder is the repository root.
    pub repository_root: bool,
    /// `remoteState`: `local-ref`.
    pub remote_state: String,
}

impl PushCapability {
    /// The IPC shape.
    pub fn to_value(&self) -> Value {
        let mut seen = Object::new();
        let o = &mut seen;
        o.insert("allowed", self.allowed.into());
        if let Some(reason) = &self.reason {
            o.insert("reason", reason.as_str().into());
        }
        if let Some(branch) = &self.branch {
            o.insert("branch", branch.as_str().into());
        }
        if let Some(head) = &self.expected_head {
            o.insert("expectedHead", head.as_str().into());
        }
        o.insert("remotes", Value::Array(self.remotes.iter().map(|remote| remote.as_str().into()).collect()));
        let mut identities = Object::new();
        for (remote, identity) in &self.remote_identities {
            identities.insert(remote.as_str(), identity.as_str().into());
        }
        o.insert("remoteIdentities", Value::Object(identities));
        if let Some(suggested) = &self.suggested_remote {
            o.insert("suggestedRemote", suggested.as_str().into());
        }
        if let Some(destination) = &self.destination_branch {
            o.insert("destinationBranch", destination.as_str().into());
        }
        if let Some(upstream) = &self.upstream {
            o.insert("upstream", upstream.as_str().into());
        }
        o.insert("ahead", Value::Number(self.ahead as f64));
        o.insert("behind", Value::Number(self.behind as f64));
        o.insert("repositoryRoot", self.repository_root.into());
        o.insert("remoteState", self.remote_state.as_str().into());
        Value::Object(seen)
    }
}

/// `GitPushInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushInput {
    /// The branch to update on the remote.
    pub destination_branch: String,
    /// The branch the review saw.
    pub expected_branch: String,
    /// The head the review saw.
    pub expected_head: String,
    /// The remote transport identity the review saw.
    pub expected_remote_identity: String,
    /// The configured remote.
    pub remote: String,
    /// Remember the upstream after the push.
    pub set_upstream: bool,
}

/// `GitPushResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushResult {
    /// The local branch.
    pub branch: String,
    /// The pushed commit.
    pub commit: String,
    /// The remote branch.
    pub destination_branch: String,
    /// The remote.
    pub remote: String,
    /// `owner/repo` when the endpoint is a GitHub URL.
    pub pull_request_repository: Option<String>,
    /// The upstream now points at the pushed branch.
    pub upstream_set: bool,
    /// Anything that happened after the push succeeded.
    pub warning: Option<String>,
}

impl PushResult {
    /// The IPC shape (absent values are left out the way the TS object is built).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("branch", self.branch.as_str().into());
        o.insert("commit", self.commit.as_str().into());
        o.insert("destinationBranch", self.destination_branch.as_str().into());
        o.insert("remote", self.remote.as_str().into());
        if let Some(repository) = &self.pull_request_repository {
            o.insert("pullRequestRepository", repository.as_str().into());
        }
        o.insert("upstreamSet", self.upstream_set.into());
        if let Some(warning) = &self.warning {
            o.insert("warning", warning.as_str().into());
        }
        Value::Object(o)
    }
}

/// The cohesive push head: branch, ref, expected commit and status.
type CohesiveHead = (Option<String>, Option<String>, Option<String>, crate::service::GitInfo);

struct PrePushProxy {
    completed_path: PathBuf,
    hooks_path: PathBuf,
    original_hook_path: Option<String>,
    remote: String,
    temp_dir: PathBuf,
}

fn transport_identity(transport: &PushTransport) -> String {
    let payload = Value::Array(vec![
        transport.endpoint.as_str().into(),
        transport.proxy.as_deref().map_or(Value::Null, |value| value.into()),
        transport.proxy_auth_method.as_deref().map_or(Value::Null, |value| value.into()),
        transport.receive_pack.as_deref().map_or(Value::Null, |value| value.into()),
    ]);
    let mut hash = Sha256::new();
    hash.update(b"aiden-reviewed-push-transport-v2\0");
    hash.update(aiden_json::to_string(&payload).as_bytes());
    hex(&hash.finalize())
}

fn alias_id(clock: &dyn aiden_core::Clock) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = clock.monotonic().as_nanos();
    format!("{nanos:032x}{:016x}{:08x}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// `pullRequestRepositoryFromPushEndpoint`: `owner/repo` for a GitHub endpoint only.
pub fn pull_request_repository_from_push_endpoint(endpoint: &str) -> Option<String> {
    if endpoint != endpoint.trim() || endpoint.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let (host, repository) = if let Some(rest) = endpoint.strip_prefix("git@")
        && let Some((scp_host, scp_path)) = rest.split_once(':')
        && !scp_path.contains(':')
        && scp_path.matches('/').count() == 1
    {
        (scp_host.to_owned(), scp_path.to_owned())
    } else {
        let (scheme, rest) = endpoint.split_once("://")?;
        if !matches!(scheme, "https" | "ssh") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let authority_host = if authority.contains('@') {
            let (user, authority_host) = authority.rsplit_once('@')?;
            if scheme != "ssh" || user != "git" {
                return None;
            }
            authority_host
        } else {
            authority
        };
        if authority_host.contains(':') || authority_host.contains('?') || authority_host.contains('#') {
            return None;
        }
        (authority_host.to_owned(), path.to_owned())
    };
    match host.to_ascii_lowercase().as_str() {
        "github.com" | "www.github.com" => {}
        _ => return None,
    }
    let repository = repository.trim_end_matches('/').trim_end_matches(".git").to_owned();
    let mut parts = repository.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if parts.next().is_some() || owner.is_empty() || name.is_empty() {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

impl GitService {
    fn cohesive_push_head(
        &self,
        repo: &RepositoryPaths,
        cancel: Option<&CancelToken>,
    ) -> Result<CohesiveHead, GitError> {
        for _ in 0..3 {
            let symbolic_before = self.run(
                &repo.cwd,
                &["symbolic-ref", "--quiet", "HEAD"],
                &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
            )?;
            let head_before = self.run(
                &repo.cwd,
                &["rev-parse", "--verify", "HEAD"],
                &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
            )?;
            let branch_ref = (symbolic_before.exit_code == 0).then(|| symbolic_before.stdout.trim().to_owned());
            let branch = branch_ref.as_deref().and_then(|name| name.strip_prefix("refs/heads/").map(str::to_owned));
            let status = self.raw_status(repo, cancel)?;
            let branch_head = match &branch_ref {
                Some(name) => Some(self.run(
                    &repo.cwd,
                    &["rev-parse", "--verify", name],
                    &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
                )?),
                None => None,
            };
            let symbolic_after = self.run(
                &repo.cwd,
                &["symbolic-ref", "--quiet", "HEAD"],
                &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
            )?;
            let head_after = self.run(
                &repo.cwd,
                &["rev-parse", "--verify", "HEAD"],
                &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
            )?;
            let symbolic_stable = symbolic_before.exit_code == symbolic_after.exit_code
                && symbolic_before.stdout.trim() == symbolic_after.stdout.trim();
            let head_stable =
                head_before.exit_code == head_after.exit_code && head_before.stdout.trim() == head_after.stdout.trim();
            let expected_head = (head_before.exit_code == 0).then(|| head_before.stdout.trim().to_owned());
            let branch_matches_head = match (&branch_ref, &branch_head) {
                (Some(name), Some(branch_head)) => {
                    branch_head.exit_code == head_before.exit_code
                        && branch_head.stdout.trim() == head_before.stdout.trim()
                        && status.branch.as_deref() == branch.as_deref()
                        && !status.detached
                        && !name.is_empty()
                }
                _ => status.detached && !status.unborn,
            };
            let unborn_branch = branch_ref.is_some()
                && head_before.exit_code != 0
                && branch_head.as_ref().is_none_or(|result| result.exit_code != 0)
                && status.unborn
                && status.branch.as_deref() == branch.as_deref();
            if symbolic_stable && head_stable && (branch_matches_head || unborn_branch) {
                return Ok((branch, branch_ref, expected_head, status));
            }
        }
        Err(GitError::new(
            GitErrorCode::StaleSnapshot,
            "The current branch changed while Aiden inspected push state. Refresh before pushing.",
        ))
    }

    fn push_endpoint(
        &self,
        repo: &RepositoryPaths,
        remote: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<String>, GitError> {
        let result = match self.run(
            &repo.cwd,
            &["remote", "get-url", "--push", "--all", remote],
            &RunOptions { cancel, ..RunOptions::default() },
        ) {
            Ok(result) => result,
            Err(error) if error.is_aborted() => return Err(error),
            Err(_) => return Ok(None),
        };
        let endpoints: Vec<&str> = result
            .stdout
            .split('\n')
            .map(|value| value.strip_suffix('\r').unwrap_or(value))
            .filter(|value| !value.is_empty())
            .collect();
        Ok((endpoints.len() == 1 && !endpoints[0].contains('\0')).then(|| endpoints[0].to_owned()))
    }

    fn remote_config_value(
        &self,
        repo: &RepositoryPaths,
        remote: &str,
        key: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<String>, GitError> {
        let result = self.run(
            &repo.cwd,
            &["config", "--get", &format!("remote.{remote}.{key}")],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        if result.exit_code != 0 {
            return Ok(None);
        }
        let value = result.stdout.trim_end_matches(['\r', '\n']).to_owned();
        Ok((!value.contains('\0')).then_some(value))
    }

    /// `pushTransport`: the reviewed endpoint and its remote-scoped policy.
    pub fn push_transport(
        &self,
        cwd: &Path,
        remote: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<PushTransport>, GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else { return Ok(None) };
        self.push_transport_for(&repo, remote, cancel)
    }

    fn push_transport_for(
        &self,
        repo: &RepositoryPaths,
        remote: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<PushTransport>, GitError> {
        let Some(endpoint) = self.push_endpoint(repo, remote, cancel)? else { return Ok(None) };
        Ok(Some(PushTransport {
            endpoint,
            proxy: self.remote_config_value(repo, remote, "proxy", cancel)?,
            proxy_auth_method: self.remote_config_value(repo, remote, "proxyAuthMethod", cancel)?,
            receive_pack: self.remote_config_value(repo, remote, "receivepack", cancel)?,
        }))
    }

    fn inspect_push_capability(
        &self,
        repo: &RepositoryPaths,
        cancel: Option<&CancelToken>,
    ) -> Result<PushCapability, GitError> {
        let (branch, branch_ref, expected_head, status) = self.cohesive_push_head(repo, cancel)?;
        let remotes_result = self.run(&repo.cwd, &["remote"], &RunOptions { cancel, ..RunOptions::default() })?;
        let push_default = self.run(
            &repo.cwd,
            &["config", "--get", "remote.pushDefault"],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        let upstream = match &branch_ref {
            Some(name) => Some(self.run(
                &repo.cwd,
                &["for-each-ref", "--format=%(upstream:remotename)%00%(upstream:remoteref)%00", name],
                &RunOptions { cancel, ..RunOptions::default() },
            )?),
            None => None,
        };
        let upstream_fields: Vec<&str> =
            upstream.as_ref().map(|result| result.stdout.split('\0').collect()).unwrap_or_default();
        let upstream_remote = upstream_fields.first().copied().unwrap_or("");
        let upstream_ref = upstream_fields.get(1).copied().unwrap_or("");
        let configured_remotes: Vec<String> = remotes_result
            .stdout
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect();
        let mut remote_identities = BTreeMap::new();
        for remote in &configured_remotes {
            if let Some(transport) = self.push_transport_for(repo, remote, cancel)? {
                remote_identities.insert(remote.clone(), transport_identity(&transport));
            }
        }
        let remotes: Vec<String> =
            configured_remotes.iter().filter(|remote| remote_identities.contains_key(*remote)).cloned().collect();
        let configured_push_default = (push_default.exit_code == 0).then(|| push_default.stdout.trim().to_owned());
        let suggested_remote = [
            (!upstream_remote.is_empty()).then(|| upstream_remote.to_owned()),
            configured_push_default,
            Some("origin".to_owned()),
            (remotes.len() == 1).then(|| remotes[0].clone()),
            remotes.first().cloned(),
        ]
        .into_iter()
        .flatten()
        .find(|candidate| !candidate.is_empty() && remotes.contains(candidate));
        let destination_branch = upstream_ref.strip_prefix("refs/heads/").map(str::to_owned).or_else(|| branch.clone());
        let repository_root = repo.cwd == repo.top_level;
        let reason = if !repository_root {
            Some("Push from Aiden is available only when the workspace is the repository root.".to_owned())
        } else if expected_head.is_none() || status.unborn {
            Some("Create the repository's first commit before pushing.".to_owned())
        } else if branch.is_none() || status.detached {
            Some("Switch to a local branch before pushing from Aiden.".to_owned())
        } else if configured_remotes.is_empty() {
            Some("Add a Git remote before pushing from Aiden.".to_owned())
        } else if remotes.is_empty() {
            Some("Configure exactly one push URL for a remote before pushing from Aiden.".to_owned())
        } else {
            self.in_progress_operation(repo, "pushing", cancel)?
        };
        Ok(PushCapability {
            allowed: reason.is_none(),
            reason,
            branch,
            expected_head,
            remotes,
            remote_identities,
            suggested_remote,
            destination_branch,
            upstream: status.upstream.clone(),
            ahead: status.ahead,
            behind: status.behind,
            repository_root,
            remote_state: "local-ref".to_owned(),
        })
    }

    /// `pushCapability`.
    pub fn push_capability(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<PushCapability, GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Ok(PushCapability {
                reason: Some("This workspace is not a Git repository.".to_owned()),
                remote_state: "local-ref".to_owned(),
                ..PushCapability::default()
            });
        };
        self.stable_read(&repo.common_dir, cancel, || self.inspect_push_capability(&repo, cancel))
    }

    fn snapshot_pushed_tracking_ref(
        &self,
        repo: &RepositoryPaths,
        remote: &str,
        destination_branch: &str,
        expected_head: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<(String, String)>, GitError> {
        let tracking_ref = format!("refs/remotes/{remote}/{destination_branch}");
        let valid = self.run(
            &repo.cwd,
            &["check-ref-format", &tracking_ref],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        if valid.exit_code != 0 {
            return Ok(None);
        }
        let current = self.run(
            &repo.cwd,
            &["rev-parse", "--verify", &tracking_ref],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        let expected_old =
            if current.exit_code == 0 { current.stdout.trim().to_owned() } else { "0".repeat(expected_head.len()) };
        Ok(Some((tracking_ref, expected_old)))
    }

    fn record_pushed_tracking_ref(
        &self,
        repo: &RepositoryPaths,
        snapshot: &(String, String),
        expected_head: &str,
    ) -> bool {
        self.run(
            &repo.cwd,
            &["update-ref", "-m", "aiden: record reviewed push", &snapshot.0, expected_head, &snapshot.1],
            &RunOptions { mutation: true, ..RunOptions::default() },
        )
        .is_ok()
    }

    fn frozen_remote_ref_head(
        &self,
        repo: &RepositoryPaths,
        alias: &str,
        transport: &PushTransport,
        destination_ref: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<String>, GitError> {
        let env = config_environment(&frozen_config(alias, transport));
        let options = RunOptions {
            allow_exit_codes: &[2],
            timeout_ms: Some(self.push_timeout_ms()),
            extra_env: &env,
            cancel,
            ..RunOptions::default()
        };
        let result =
            self.run(&repo.cwd, &["ls-remote", "--refs", "--exit-code", "--", alias, destination_ref], &options)?;
        if result.exit_code == 2 {
            return Ok(None);
        }
        Ok(result.stdout.split_whitespace().next().map(str::to_owned))
    }

    fn reconcile_remote_ref(
        &self,
        repo: &RepositoryPaths,
        alias: &str,
        transport: &PushTransport,
        destination_ref: &str,
        expected_head: &str,
    ) -> &'static str {
        match self.frozen_remote_ref_head(repo, alias, transport, destination_ref, None) {
            Ok(Some(head)) if head == expected_head => "exact",
            Ok(_) => "different",
            Err(_) => "unknown",
        }
    }

    fn prepare_reviewed_pre_push_proxy(
        &self,
        repo: &RepositoryPaths,
        input: &PushInput,
        cancel: Option<&CancelToken>,
    ) -> Result<PrePushProxy, GitError> {
        let hook_path_result = self.run(
            &repo.cwd,
            &["rev-parse", "--path-format=absolute", "--git-path", "hooks/pre-push"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        let resolved_hook_path = hook_path_result.stdout.trim().to_owned();
        let mut original_hook_path = None;
        if !resolved_hook_path.is_empty() && !resolved_hook_path.contains('\0') {
            let path = Path::new(&resolved_hook_path);
            let executable = {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
                }
                #[cfg(not(unix))]
                {
                    false
                }
            };
            if executable {
                original_hook_path = Some(resolved_hook_path.clone());
            }
        }
        // `fs.mkdtemp`: a fresh, owner-only folder, so no one can plant a hook in it first.
        let temp_dir = crate::runner::create_private_temp_dir("aiden-pre-push-").map_err(|error| {
            GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not prepare its pre-push proxy: {error}"))
        })?;
        let completed_path = temp_dir.join("completed");
        let proxy_path = temp_dir.join("pre-push");
        let script = [
            "#!/bin/sh",
            "completed_path=$AIDEN_PRE_PUSH_COMPLETED_PATH",
            "frozen_url=$AIDEN_PRE_PUSH_FROZEN_URL",
            "hook_path=$AIDEN_PRE_PUSH_HOOK_PATH",
            "remote=$AIDEN_PRE_PUSH_REMOTE",
            "config_count=${AIDEN_GIT_CONFIG_COUNT:-}",
            "case $config_count in ''|*[!0-9]*) exit 1 ;; esac",
            "if [ -z \"$completed_path\" ] || [ -z \"$frozen_url\" ] || [ -z \"$remote\" ]; then exit 1; fi",
            "unset GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS",
            "config_index=0",
            "while [ \"$config_index\" -lt \"$config_count\" ]; do",
            "  unset \"GIT_CONFIG_KEY_$config_index\" \"GIT_CONFIG_VALUE_$config_index\"",
            "  config_index=$((config_index + 1))",
            "done",
            "unset AIDEN_GIT_CONFIG_COUNT AIDEN_PRE_PUSH_COMPLETED_PATH AIDEN_PRE_PUSH_FROZEN_URL AIDEN_PRE_PUSH_HOOK_PATH AIDEN_PRE_PUSH_REMOTE",
            "if [ -n \"$hook_path\" ]; then",
            "  \"$hook_path\" \"$remote\" \"$frozen_url\"",
            "  hook_status=$?",
            "  if [ \"$hook_status\" -ne 0 ]; then exit \"$hook_status\"; fi",
            "fi",
            "umask 077",
            "printf 'complete\\n' > \"$completed_path\" || exit 1",
            "",
        ]
        .join("\n");
        crate::runner::write_file_with_mode(&proxy_path, script.as_bytes(), 0o700).map_err(|error| {
            let _ignored = std::fs::remove_dir_all(&temp_dir);
            GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not write its pre-push proxy: {error}"))
        })?;
        Ok(PrePushProxy {
            completed_path,
            hooks_path: temp_dir.clone(),
            original_hook_path,
            remote: input.remote.clone(),
            temp_dir,
        })
    }

    /// `push`: push the reviewed commit to an explicit remote branch.
    pub fn push(&self, cwd: &Path, input: &PushInput, cancel: Option<&CancelToken>) -> Result<PushResult, GitError> {
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        let is_lower_hex =
            |value: &str| value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !(40..=64).contains(&input.expected_head.len()) || !is_lower_hex(&input.expected_head) {
            return Err(GitError::new(GitErrorCode::InvalidInput, "Refresh the branch state before pushing."));
        }
        if input.expected_remote_identity.len() != 64 || !is_lower_hex(&input.expected_remote_identity) {
            return Err(GitError::new(GitErrorCode::InvalidInput, "Refresh the remote state before pushing."));
        }
        if input.remote.is_empty() || input.remote != input.remote.trim() || input.remote.contains('\0') {
            return Err(GitError::new(GitErrorCode::InvalidInput, "Choose a configured Git remote."));
        }
        if input.expected_branch.is_empty()
            || input.expected_branch != input.expected_branch.trim()
            || input.expected_branch.contains('\0')
        {
            return Err(GitError::new(GitErrorCode::InvalidInput, "Refresh the branch state before pushing."));
        }
        if input.destination_branch.is_empty() || input.destination_branch != input.destination_branch.trim() {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid destination branch."));
        }
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        self.enqueue_mutation(&repo.common_dir, || self.push_inner(&repo, input, cancel))
    }

    fn push_inner(
        &self,
        repo: &RepositoryPaths,
        input: &PushInput,
        cancel: Option<&CancelToken>,
    ) -> Result<PushResult, GitError> {
        let capability = self.inspect_push_capability(repo, cancel)?;
        let (Some(branch), Some(head)) = (capability.branch.clone(), capability.expected_head.clone()) else {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                capability.reason.clone().unwrap_or_else(|| "This branch cannot be pushed from Aiden.".to_owned()),
            ));
        };
        if !capability.allowed {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                capability.reason.clone().unwrap_or_else(|| "This branch cannot be pushed from Aiden.".to_owned()),
            ));
        }
        if branch != input.expected_branch {
            return Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                "The current branch changed after this push was reviewed. Refresh before pushing.",
            ));
        }
        if head != input.expected_head {
            return Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                "The branch moved after this push was reviewed. Refresh before pushing.",
            ));
        }
        if !capability.remotes.contains(&input.remote) {
            return Err(GitError::new(
                GitErrorCode::InvalidInput,
                format!("Remote \u{201c}{}\u{201d} is no longer configured.", input.remote),
            ));
        }
        if capability.remote_identities.get(&input.remote) != Some(&input.expected_remote_identity) {
            return Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                format!(
                    "Remote \u{201c}{}\u{201d} changed after this push was reviewed. Refresh before pushing.",
                    input.remote
                ),
            ));
        }
        let frozen_remote = self.push_transport_for(repo, &input.remote, cancel)?;
        let Some(frozen_remote) =
            frozen_remote.filter(|transport| transport_identity(transport) == input.expected_remote_identity)
        else {
            return Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                format!(
                    "Remote \u{201c}{}\u{201d} changed while Aiden prepared the push. Refresh before pushing.",
                    input.remote
                ),
            ));
        };
        let destination_ref = format!("refs/heads/{}", input.destination_branch);
        let valid_destination = self.run(
            &repo.cwd,
            &["check-ref-format", &destination_ref],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        if valid_destination.exit_code != 0 {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid destination branch."));
        }
        let tracking_snapshot = self.snapshot_pushed_tracking_ref(
            repo,
            &input.remote,
            &input.destination_branch,
            &input.expected_head,
            cancel,
        )?;
        let mut warning: Option<String> = None;
        let alias = format!("aiden-reviewed-{}", alias_id(self.clock()));
        let proxy = self.prepare_reviewed_pre_push_proxy(repo, input, cancel)?;
        let mut push_config = frozen_config(&alias, &frozen_remote);
        push_config.push(("core.hooksPath".to_owned(), proxy.hooks_path.to_string_lossy().into_owned()));
        let mut env = config_environment(&push_config);
        let config_count = push_config.len().to_string();
        env.push(("AIDEN_GIT_CONFIG_COUNT".to_owned(), config_count));
        env.push(("AIDEN_PRE_PUSH_COMPLETED_PATH".to_owned(), proxy.completed_path.to_string_lossy().into_owned()));
        env.push(("AIDEN_PRE_PUSH_FROZEN_URL".to_owned(), frozen_remote.endpoint.clone()));
        env.push(("AIDEN_PRE_PUSH_HOOK_PATH".to_owned(), proxy.original_hook_path.clone().unwrap_or_default()));
        env.push(("AIDEN_PRE_PUSH_REMOTE".to_owned(), proxy.remote.clone()));
        let refspec = format!("{}:{destination_ref}", input.expected_head);
        let push_result = self.run(
            &repo.cwd,
            &[
                "push",
                "--porcelain",
                "--no-force",
                "--no-mirror",
                "--no-prune",
                "--no-follow-tags",
                "--no-recurse-submodules",
                "--",
                &alias,
                &refspec,
            ],
            &RunOptions {
                extra_env: &env,
                mutation: true,
                timeout_ms: Some(self.push_timeout_ms()),
                hook_completed_path: proxy.original_hook_path.as_ref().map(|_| proxy.completed_path.as_path()),
                hook_timeout_ms: Some(self.pre_push_hook_timeout_ms()),
                cancel,
                ..RunOptions::default()
            },
        );
        if let Err(error) = push_result {
            if !matches!(error.code, GitErrorCode::Timeout | GitErrorCode::Aborted | GitErrorCode::OutputLimit) {
                let _ignored = std::fs::remove_dir_all(&proxy.temp_dir);
                return Err(error);
            }
            if !proxy.completed_path.exists() {
                let _ignored = std::fs::remove_dir_all(&proxy.temp_dir);
                return Err(error);
            }
            let reconciliation =
                self.reconcile_remote_ref(repo, &alias, &frozen_remote, &destination_ref, &input.expected_head);
            let _ignored = std::fs::remove_dir_all(&proxy.temp_dir);
            match reconciliation {
                "different" => {
                    return Err(GitError::new(
                        error.code,
                        "Git stopped before Aiden received confirmation, and the remote no longer points to the reviewed commit. Inspect the remote before retrying.",
                    ));
                }
                "unknown" => {
                    return Err(GitError::new(
                        error.code,
                        "Aiden could not determine whether the remote branch was updated. Refresh or inspect the remote before retrying.",
                    ));
                }
                _ => {
                    warning = Some(if error.code == GitErrorCode::OutputLimit {
                        "The push completed, but Git produced more output than Aiden could retain.".to_owned()
                    } else {
                        "The push completed, but Git stopped responding before Aiden received confirmation.".to_owned()
                    });
                }
            }
        } else {
            let _ignored = std::fs::remove_dir_all(&proxy.temp_dir);
        }
        let mut tracking_recorded = false;
        let mut remote_still_matches = false;
        if let Ok(Some(current)) = self.push_transport_for(repo, &input.remote, None) {
            remote_still_matches = transport_identity(&current) == input.expected_remote_identity;
            if remote_still_matches && let Some(snapshot) = &tracking_snapshot {
                tracking_recorded = self.record_pushed_tracking_ref(repo, snapshot, &input.expected_head);
            }
        }
        let mut add_warning = |message: String| {
            warning = Some(match warning.take() {
                Some(existing) => format!("{existing} {message}"),
                None => message,
            });
        };
        if !tracking_recorded {
            add_warning(if remote_still_matches {
                "The push completed, but Aiden could not safely update its local tracking ref.".to_owned()
            } else {
                "The push completed, but the remote configuration changed before Aiden could update its local tracking ref.".to_owned()
            });
        }
        let expected_upstream = format!("{}/{}", input.remote, input.destination_branch);
        let mut upstream_set = capability.upstream.as_deref() == Some(expected_upstream.as_str());
        if input.set_upstream && !upstream_set {
            if cancelled(cancel) {
                add_warning(
                    "The push completed, but the cancelled request did not change the local upstream setting."
                        .to_owned(),
                );
            } else {
                let head_after = self.run(
                    &repo.cwd,
                    &["rev-parse", "--verify", "HEAD"],
                    &RunOptions { allow_exit_codes: &[128], ..RunOptions::default() },
                )?;
                let symbolic_after = self.run(
                    &repo.cwd,
                    &["symbolic-ref", "--quiet", "HEAD"],
                    &RunOptions { allow_exit_codes: &[1], ..RunOptions::default() },
                )?;
                if cancelled(cancel) {
                    add_warning(
                        "The push completed, but the cancelled request did not change the local upstream setting."
                            .to_owned(),
                    );
                } else if !remote_still_matches {
                    add_warning(
                        "The push completed, but the remote configuration changed before Aiden could remember its upstream.".to_owned(),
                    );
                } else if head_after.exit_code == 0
                    && head_after.stdout.trim() == input.expected_head
                    && symbolic_after.exit_code == 0
                    && symbolic_after.stdout.trim() == format!("refs/heads/{}", input.expected_branch)
                {
                    if !tracking_recorded {
                        add_warning(if cancelled(cancel) {
                            "The push completed, but the cancelled request did not change the local upstream setting."
                                .to_owned()
                        } else {
                            "The push completed, but Aiden could not safely update its local tracking ref or upstream setting.".to_owned()
                        });
                    } else {
                        match self.run(
                            &repo.cwd,
                            &[
                                "branch",
                                &format!("--set-upstream-to={expected_upstream}"),
                                "--",
                                &input.expected_branch,
                            ],
                            &RunOptions { mutation: true, cancel, ..RunOptions::default() },
                        ) {
                            Ok(_) => upstream_set = true,
                            Err(error) => {
                                if cancelled(cancel) {
                                    add_warning(
                                        "The push completed, but the cancelled request did not change the local upstream setting."
                                            .to_owned(),
                                    );
                                } else {
                                    add_warning(format!(
                                        "The push completed, but Aiden could not remember its upstream: {}",
                                        error.message
                                    ));
                                }
                            }
                        }
                    }
                } else {
                    add_warning(
                        "The push completed, but the local branch moved before Aiden could remember its upstream."
                            .to_owned(),
                    );
                }
            }
        }
        Ok(PushResult {
            branch: input.expected_branch.clone(),
            commit: input.expected_head.clone(),
            destination_branch: input.destination_branch.clone(),
            remote: input.remote.clone(),
            pull_request_repository: pull_request_repository_from_push_endpoint(&frozen_remote.endpoint),
            upstream_set,
            warning,
        })
    }
}

/// `gitCommandConfigEnvironment` for Aiden's own reviewed entries: unlike `extraConfig`, these
/// may carry URL-shaped keys (the reviewed endpoint) and are trusted code.
fn config_environment(entries: &[(String, String)]) -> Vec<(String, String)> {
    let mut env = vec![("GIT_CONFIG_COUNT".to_owned(), entries.len().to_string())];
    for (index, (key, value)) in entries.iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{index}"), key.clone()));
        env.push((format!("GIT_CONFIG_VALUE_{index}"), value.clone()));
    }
    env
}

fn frozen_config(alias: &str, transport: &PushTransport) -> Vec<(String, String)> {
    let placeholder = format!("aiden-frozen://{alias}");
    let mut config = vec![
        (format!("remote.{alias}.url"), placeholder.clone()),
        (format!("remote.{alias}.pushurl"), placeholder.clone()),
        (format!("url.{}.insteadOf", transport.endpoint), placeholder.clone()),
        (format!("url.{}.pushInsteadOf", transport.endpoint), placeholder),
    ];
    if let Some(receive_pack) = &transport.receive_pack {
        config.push((format!("remote.{alias}.receivepack"), receive_pack.clone()));
    }
    if let Some(proxy) = &transport.proxy {
        config.push((format!("remote.{alias}.proxy"), proxy.clone()));
    }
    if let Some(method) = &transport.proxy_auth_method {
        config.push((format!("remote.{alias}.proxyAuthMethod"), method.clone()));
    }
    config
}
