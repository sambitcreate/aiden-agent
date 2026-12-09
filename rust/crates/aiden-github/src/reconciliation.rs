//! Unknown-outcome reconciliation for PR creation.
//!
//! Port of `main/services/pull-request-create-reconciliation.ts`.

use std::path::Path;

use crate::chat_pull_requests::{
    ChatPullRequestAvailability, ChatPullRequestCreateCandidate, ChatPullRequestCreateIntent, ChatPullRequestRef,
    canonical_github_pull_request_url, normalize_chat_pull_request_create_intent, parse_github_pull_request_url,
};
use crate::pr_parse::GitHubPullRequestSummary;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubPullRequestListStatus {
    pub availability: ChatPullRequestAvailability,
    pub message: Option<String>,
    pub retry_at: Option<i64>,
    pub pull_requests: Option<Vec<GitHubPullRequestSummary>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestCreateReconciliation {
    Adopted(GitHubPullRequestSummary),
    None,
    Multiple(Vec<ChatPullRequestCreateCandidate>),
    Unavailable { message: String },
}

pub trait ReconciliationGitHub: Send + Sync {
    fn find_for_branch(&self, cwd: &Path, branch: &str, repository: Option<&str>) -> GitHubPullRequestListStatus;
}

fn intent_identity_matches(intent: &ChatPullRequestCreateIntent, summary: &GitHubPullRequestSummary) -> bool {
    let Some(pr_ref) = parse_github_pull_request_url(&summary.url) else {
        return false;
    };
    if pr_ref.number != summary.number || pr_ref.repository != intent.repository || pr_ref.host != intent.host {
        return false;
    }
    summary.head_branch == intent.head_branch && summary.base_branch == intent.base_branch
}

pub fn matches_create_intent(intent: &ChatPullRequestCreateIntent, summary: &GitHubPullRequestSummary) -> bool {
    let Ok(val) = serde_json::to_value(intent) else {
        return false;
    };
    let Some(normalized) = normalize_chat_pull_request_create_intent(&val) else {
        return false;
    };
    if !intent_identity_matches(&normalized, summary) {
        return false;
    }
    if let Some(expected) = &normalized.expected_head_sha
        && summary.head_sha.as_deref() != Some(expected.as_str())
    {
        return false;
    }
    true
}

fn to_candidate(summary: &GitHubPullRequestSummary) -> Option<ChatPullRequestCreateCandidate> {
    let pr_ref = parse_github_pull_request_url(&summary.url)?;
    let url = if summary.url.is_empty() { canonical_github_pull_request_url(&pr_ref) } else { summary.url.clone() };
    Some(ChatPullRequestCreateCandidate {
        pr_ref,
        url,
        title: summary.title.clone(),
        state: summary.state,
        head_sha: summary.head_sha.clone(),
    })
}

pub fn reconcile_pull_request_create(
    github: &dyn ReconciliationGitHub,
    cwd: &Path,
    raw_intent: &ChatPullRequestCreateIntent,
) -> PullRequestCreateReconciliation {
    let intent = serde_json::to_value(raw_intent).ok().and_then(|v| normalize_chat_pull_request_create_intent(&v));
    let Some(intent) = intent else {
        return PullRequestCreateReconciliation::Unavailable {
            message: "The recorded create intent is invalid; it cannot be safely reconciled.".into(),
        };
    };
    let repo_selector = format!("{}/{}", intent.host, intent.repository);
    let found = github.find_for_branch(cwd, &intent.head_branch, Some(&repo_selector));
    if found.availability != ChatPullRequestAvailability::Ready {
        return PullRequestCreateReconciliation::Unavailable {
            message: found
                .message
                .unwrap_or_else(|| "Could not check GitHub for the pull request that may have been created.".into()),
        };
    }
    let Some(pull_requests) = found.pull_requests else {
        return PullRequestCreateReconciliation::Unavailable {
            message: found
                .message
                .unwrap_or_else(|| "Could not check GitHub for the pull request that may have been created.".into()),
        };
    };
    let on_branch: Vec<&GitHubPullRequestSummary> =
        pull_requests.iter().filter(|s| intent_identity_matches(&intent, s)).collect();
    let verified: Vec<&GitHubPullRequestSummary> =
        on_branch.iter().copied().filter(|s| matches_create_intent(&intent, s)).collect();

    if verified.len() == 1 && on_branch.len() == 1 {
        return PullRequestCreateReconciliation::Adopted(verified[0].clone());
    }
    let candidates: Vec<ChatPullRequestCreateCandidate> = on_branch.iter().filter_map(|s| to_candidate(s)).collect();
    if !candidates.is_empty() {
        return PullRequestCreateReconciliation::Multiple(candidates);
    }
    PullRequestCreateReconciliation::None
}

pub fn intent_matches_ref(intent: &ChatPullRequestCreateIntent, pr_ref: &ChatPullRequestRef) -> bool {
    intent.host == pr_ref.host && intent.repository == pr_ref.repository
}
