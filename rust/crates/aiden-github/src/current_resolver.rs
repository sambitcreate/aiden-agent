//! Chat-aware "which PR is current" resolution.
//!
//! Port of `main/services/pull-request-current-resolver.ts`.

use crate::chat_pull_requests::{
    ChatPullRequestCurrentReason, ChatPullRequestLink, ChatPullRequestSource, ChatPullRequestState, ChatPullRequestView,
};

#[derive(Debug, Clone, Default)]
pub struct PullRequestResolverContext {
    pub host: Option<String>,
    pub repository: Option<String>,
    pub branch: Option<String>,
    pub discovered: Option<ChatPullRequestView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCurrentPullRequest {
    pub pull_request: Option<ChatPullRequestView>,
    pub reason: ChatPullRequestCurrentReason,
}

pub fn pull_request_view_from_link(link: &ChatPullRequestLink) -> ChatPullRequestView {
    ChatPullRequestView::from_link(link)
}

pub fn resolve_current_pull_request(
    links: &[ChatPullRequestLink],
    context: &PullRequestResolverContext,
) -> ResolvedCurrentPullRequest {
    let open_links: Vec<&ChatPullRequestLink> =
        links.iter().filter(|l| l.snapshot.as_ref().is_some_and(|s| s.state == ChatPullRequestState::Open)).collect();

    // 1. Open linked PR on the workspace's repository + current branch.
    if let (Some(branch), Some(repository)) = (context.branch.as_deref(), context.repository.as_deref()) {
        let mut matching: Vec<&ChatPullRequestLink> = links
            .iter()
            .filter(|l| {
                l.snapshot.as_ref().is_some_and(|s| s.state == ChatPullRequestState::Open && s.head_branch == branch)
                    && l.repository == repository
                    && context.host.as_deref().is_none_or(|h| l.host == h)
            })
            .collect();
        matching.sort_by_key(|a| std::cmp::Reverse(a.linked_at));
        if let Some(first) = matching.first() {
            return ResolvedCurrentPullRequest {
                pull_request: Some(pull_request_view_from_link(first)),
                reason: ChatPullRequestCurrentReason::WorkspaceBranch,
            };
        }
    }

    // 2. Open linked PR Aiden created for this chat.
    let mut created: Vec<&ChatPullRequestLink> =
        open_links.iter().copied().filter(|l| l.source == ChatPullRequestSource::Created).collect();
    created.sort_by_key(|a| std::cmp::Reverse(a.linked_at));
    if let Some(first) = created.first() {
        return ResolvedCurrentPullRequest {
            pull_request: Some(pull_request_view_from_link(first)),
            reason: ChatPullRequestCurrentReason::Created,
        };
    }

    // 3. Most recently linked open PR.
    let mut recent_open = open_links;
    recent_open.sort_by_key(|a| std::cmp::Reverse(a.linked_at));
    if let Some(first) = recent_open.first() {
        return ResolvedCurrentPullRequest {
            pull_request: Some(pull_request_view_from_link(first)),
            reason: ChatPullRequestCurrentReason::RecentOpen,
        };
    }

    // 4. Most recently linked PR regardless of state.
    let mut recent: Vec<&ChatPullRequestLink> = links.iter().collect();
    recent.sort_by_key(|a| std::cmp::Reverse(a.linked_at));
    if let Some(first) = recent.first() {
        return ResolvedCurrentPullRequest {
            pull_request: Some(pull_request_view_from_link(first)),
            reason: ChatPullRequestCurrentReason::RecentLinked,
        };
    }

    // 5. Workspace discovery (unlinked).
    if let Some(discovered) = &context.discovered {
        let mut view = discovered.clone();
        view.linked = false;
        return ResolvedCurrentPullRequest {
            pull_request: Some(view),
            reason: ChatPullRequestCurrentReason::Discovered,
        };
    }

    ResolvedCurrentPullRequest { pull_request: None, reason: ChatPullRequestCurrentReason::None }
}
