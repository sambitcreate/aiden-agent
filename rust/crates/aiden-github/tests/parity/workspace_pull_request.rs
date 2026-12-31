//! rust-only: the cases of `main/services/github/pull-request-port-main.test.ts` as of main #1129.
//!
//! port-of: main/services/github/pull-request-port-main.test.ts

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_github::api::{CancelToken, GitHubApiError, GitHubApiResult, GitHubGraphQlRequest, GitHubRestRequest};
use aiden_github::chat_pull_requests::ChatPullRequestAvailability;
use aiden_github::local_repository::{LocalGitHubRepository, LocalRepositoryResult};
use aiden_github::pr_parse::GitHubPullRequestSummary;
use aiden_github::pr_service::{GitHubPullRequestCreateInput, GitHubPullRequestCreateResult, GitHubPullRequestStatus};
use aiden_github::workspace_pull_request::{MergePullRequest, WorkspacePullRequest, WorkspacePullRequestSource};
use serde_json::{Value, json};

const REPO: &str = "sambitcreate/aiden-agent";
const HEAD: &str = "1111111111111111111111111111111111111111";

struct Thread {
    repo: String,
    number: u64,
    authors: Value,
}

struct FakeGitHub {
    thread: Mutex<Thread>,
    mutations: Mutex<Vec<String>>,
}

impl FakeGitHub {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            thread: Mutex::new(Thread { repo: REPO.to_owned(), number: 42, authors: bot() }),
            mutations: Mutex::new(Vec::new()),
        })
    }

    fn set_authors(&self, authors: Value) {
        self.thread.lock().unwrap().authors = authors;
    }

    fn set_target(&self, repo: &str, number: u64) {
        let mut thread = self.thread.lock().unwrap();
        thread.repo = repo.to_owned();
        thread.number = number;
    }

    fn mutations(&self) -> Vec<String> {
        self.mutations.lock().unwrap().clone()
    }

    fn comments(&self) -> Value {
        let thread = self.thread.lock().unwrap();
        let nodes: Vec<Value> = thread
            .authors
            .as_array()
            .unwrap()
            .iter()
            .map(|author| json!({ "body": "Please check this", "author": author }))
            .collect();
        json!({ "pageInfo": { "hasNextPage": false }, "nodes": nodes })
    }
}

fn bot() -> Value {
    json!([{ "__typename": "Bot", "login": "pullfrog[bot]" }])
}

fn answer(data: Value) -> Result<GitHubApiResult, GitHubApiError> {
    Ok(GitHubApiResult::Ok { data, status: 200, etag: None, errors: None })
}

impl WorkspacePullRequestSource for FakeGitHub {
    fn repository(&self, _folder: &Path) -> LocalRepositoryResult {
        LocalRepositoryResult::Ok(LocalGitHubRepository {
            host: "github.com".to_owned(),
            owner: "sambitcreate".to_owned(),
            name: "aiden-agent".to_owned(),
            branch: None,
            head_branch: None,
            head_owner: None,
            head_sha: None,
        })
    }

    fn current(&self, _folder: &Path, _cancel: Option<CancelToken>) -> Result<GitHubPullRequestStatus, GitHubApiError> {
        let pull_request: GitHubPullRequestSummary = serde_json::from_value(json!({
            "number": 42,
            "title": "Test PR",
            "url": format!("https://github.com/{REPO}/pull/42"),
            "state": "open",
            "isDraft": false,
            "headBranch": "feat/test",
            "baseBranch": "main",
            "headSha": HEAD,
            "checks": [{
                "name": "ci",
                "status": "failure",
                "url": format!("https://github.com/{REPO}/actions/runs/555/job/999"),
            }],
        }))
        .unwrap();
        Ok(GitHubPullRequestStatus {
            availability: ChatPullRequestAvailability::Ready,
            message: None,
            retry_at: None,
            pull_request: Some(pull_request),
        })
    }

    fn create(
        &self,
        _folder: &Path,
        _input: &GitHubPullRequestCreateInput,
        _cancel: Option<CancelToken>,
    ) -> Result<GitHubPullRequestCreateResult, GitHubApiError> {
        Ok(GitHubPullRequestCreateResult::Unknown { message: "not used".to_owned() })
    }

    fn rest(&self, request: GitHubRestRequest) -> Result<GitHubApiResult, GitHubApiError> {
        if request.operation == "pr.tool.rerun_verify" {
            return answer(json!({
                "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "repository": { "full_name": REPO },
                "pull_requests": [{ "number": 999 }],
            }));
        }
        self.mutations.lock().unwrap().push(format!("{}:{}", request.operation, request.path));
        answer(json!({ "merged": true, "message": "Merged" }))
    }

    fn graphql(&self, request: GitHubGraphQlRequest) -> Result<GitHubApiResult, GitHubApiError> {
        match request.operation.as_str() {
            "pr.tool.read" => answer(json!({ "repository": { "pullRequest": {
                "id": "PR_node_42",
                "headRefOid": HEAD,
                "reviewThreads": { "nodes": [{
                    "id": "PRRT_bot_1",
                    "isResolved": false,
                    "path": "main/index.ts",
                    "line": 10,
                    "comments": self.comments(),
                }] },
            } } })),
            "pr.tool.thread_check" => {
                let comments = self.comments();
                let thread = self.thread.lock().unwrap();
                answer(json!({ "node": {
                    "__typename": "PullRequestReviewThread",
                    "pullRequest": { "number": thread.number, "repository": { "nameWithOwner": thread.repo } },
                    "comments": comments,
                } }))
            }
            "pr.tool.auto_merge_check" => {
                answer(json!({ "repository": { "pullRequest": { "id": "PR_node_42", "headRefOid": HEAD } } }))
            }
            operation => {
                self.mutations.lock().unwrap().push(operation.to_owned());
                answer(json!({}))
            }
        }
    }
}

fn port(github: &Arc<FakeGitHub>) -> WorkspacePullRequest {
    WorkspacePullRequest::new(PathBuf::from("/tmp/repo"), github.clone())
}

fn refused(result: Result<Value, String>, expected: &str) {
    let message = result.unwrap_err();
    assert!(message.contains(expected), "{message}");
}

fn merge(number: u64, head: &str, auto: bool) -> MergePullRequest {
    MergePullRequest { number, expected_head: head.to_owned(), method: "squash".to_owned(), auto }
}

// port: "pull-request-port-main revalidates bot-only threads live (no stale cache) and blocks cross-PR/cross-repo IDOR"
/// ts: pull-request-port-main revalidates bot-only threads live (no stale cache) and blocks cross-PR/cross-repo IDOR
#[test]
fn a_thread_is_checked_again_before_every_answer() {
    let github = FakeGitHub::new();
    let port = port(&github);
    let read = port.read(None).unwrap();
    assert_eq!(read["reviewThreads"][0]["isBotAuthor"], true);
    assert_eq!(read["checks"][0]["runId"], 555);
    assert_eq!(read["checks"][0]["jobId"], 999);

    // A person joined the thread after it was read.
    github.set_authors(json!([
        { "__typename": "Bot", "login": "pullfrog[bot]" },
        { "__typename": "User", "login": "sambit" },
    ]));
    refused(port.reply("PRRT_bot_1", "Fixed", false, None), "human participation");
    refused(port.resolve("PRRT_bot_1", false, None), "human participation");
    assert!(github.mutations().is_empty());

    github.set_authors(bot());
    github.set_target(REPO, 999);
    refused(port.resolve("PRRT_other_pr", true, None), "does not belong to current pull request #42");
    github.set_target("evil/other-repo", 42);
    refused(port.reply("PRRT_other_repo", "hi", true, None), "does not belong to repository");

    github.set_target(REPO, 42);
    assert_eq!(port.resolve("PRRT_bot_1", false, None).unwrap()["resolved"], true);
    assert_eq!(github.mutations(), ["pr.tool.resolve_thread"]);
}

// port: "pull-request-port-main binds mergePullRequest and rerunFailedJobs strictly to current branch PR"
/// ts: pull-request-port-main binds mergePullRequest and rerunFailedJobs strictly to current branch PR
#[test]
fn merging_and_rerunning_stay_on_the_branch_pull_request() {
    let github = FakeGitHub::new();
    let port = port(&github);
    refused(port.merge(&merge(99, HEAD, false), None), "does not match the current branch's pull request #42");
    refused(port.rerun_failed(777, None), "does not belong to current pull request #42");
    refused(port.merge(&merge(42, &"2".repeat(40), true), None), "Head commit changed");
    assert!(github.mutations().is_empty());

    assert_eq!(port.rerun_failed(555, None).unwrap()["requested"], true);
    assert_eq!(port.merge(&merge(42, HEAD, false), None).unwrap()["merged"], true);
    assert_eq!(port.merge(&merge(42, HEAD, true), None).unwrap()["autoMergeEnabled"], true);
    assert_eq!(
        github.mutations(),
        [
            "pr.tool.rerun_failed:/repos/sambitcreate/aiden-agent/actions/runs/555/rerun-failed-jobs",
            "pr.tool.merge:/repos/sambitcreate/aiden-agent/pulls/42/merge",
            "pr.tool.enable_auto_merge",
        ]
    );
}
