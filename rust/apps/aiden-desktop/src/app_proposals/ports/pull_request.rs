//! `pull_request`.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::pull_request::{MergeRequest, NewPullRequest, PullRequestPort};
use aiden_github::api::CancelToken;
use aiden_github::pr_service::GitHubPullRequestCreateInput;
use aiden_github::workspace_pull_request::{GitHubServices, MergePullRequest, WorkspacePullRequest};
use aiden_json::Value;

use super::super::host::StopLink;

/// The pull request of the branch in one workspace folder.
pub struct PullRequests(WorkspacePullRequest);

impl PullRequests {
    /// For the repository in `folder`.
    pub fn new(folder: PathBuf, github: Arc<GitHubServices>) -> Self {
        Self(WorkspacePullRequest::new(folder, github))
    }

    fn run<T>(
        &self,
        signal: Option<&AbortSignal>,
        work: impl FnOnce(&WorkspacePullRequest, Option<&CancelToken>) -> Result<T, String>,
    ) -> Result<T, String> {
        let cancel = CancelToken::new();
        let stop = cancel.clone();
        let _link = StopLink::new(signal, move || stop.abort());
        work(&self.0, Some(&cancel))
    }

    fn json(
        &self,
        signal: Option<&AbortSignal>,
        work: impl FnOnce(&WorkspacePullRequest, Option<&CancelToken>) -> Result<serde_json::Value, String>,
    ) -> Result<Value, String> {
        let answer = self.run(signal, work)?;
        aiden_json::parse(&answer.to_string()).map_err(|error| error.to_string())
    }
}

impl PullRequestPort for PullRequests {
    fn current(&self, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.json(signal, |pr, cancel| pr.read(cancel))
    }

    fn checks(&self, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.json(signal, |pr, cancel| pr.checks(cancel))
    }

    fn job_log(&self, job_id: u64, signal: Option<&AbortSignal>) -> Result<String, String> {
        self.run(signal, |pr, cancel| pr.job_log(job_id, cancel))
    }

    fn rerun_failed(&self, run_id: u64, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.json(signal, |pr, cancel| pr.rerun_failed(run_id, cancel))
    }

    fn create(&self, input: &NewPullRequest, signal: Option<&AbortSignal>) -> Result<Value, String> {
        let input = GitHubPullRequestCreateInput {
            title: input.title.clone(),
            body: input.body.clone(),
            base_branch: input.base.clone(),
            head_branch: None,
            draft: input.draft == Some(true),
            repository: None,
        };
        self.json(signal, |pr, cancel| pr.create(&input, cancel))
    }

    fn reply(
        &self,
        thread_id: &str,
        body: &str,
        allow_human: bool,
        signal: Option<&AbortSignal>,
    ) -> Result<Value, String> {
        self.json(signal, |pr, cancel| pr.reply(thread_id, body, allow_human, cancel))
    }

    fn resolve(&self, thread_id: &str, allow_human: bool, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.json(signal, |pr, cancel| pr.resolve(thread_id, allow_human, cancel))
    }

    fn merge(&self, input: &MergeRequest, signal: Option<&AbortSignal>) -> Result<Value, String> {
        let input = MergePullRequest {
            number: input.number,
            expected_head: input.expected_head.clone(),
            method: input.method.clone(),
            auto: input.auto,
        };
        self.json(signal, |pr, cancel| pr.merge(&input, cancel))
    }
}
