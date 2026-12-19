//! `renderer/lib/composer-context-chips.ts`: which chips the composer's context bar shows.
//!
//! The bar is a draft's setup strip: workspace, machine and branch. After the first user message
//! the window header already names the workspace, so the bar shrinks to a summary of the branch
//! and any pull request, or hides for a folder without Git.

/// `ComposerContextBarMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ComposerContextBarMode {
    /// A draft's setup strip.
    #[default]
    Full,
    /// Branch, pull request and running work.
    Summary,
    /// No strip.
    Hidden,
}

/// Where the chat is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ComposerContextStage {
    /// No user message yet.
    #[default]
    Draft,
    /// The chat has a user message.
    Started,
}

/// What the chat's pull requests offer the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContextPullRequests {
    /// Pull requests linked to the chat.
    pub linked: usize,
    /// Pull requests being created.
    pub pending: usize,
    /// GitHub has a pull request for the current branch.
    pub current: bool,
    /// The branch has work a pull request could open ([`branch_can_open_pull_request`]).
    pub branch_can_open: bool,
}

/// `ComposerContextChipsInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ComposerContextChipsInput {
    pub stage: ComposerContextStage,
    /// Appearance → collapse the bar after the first message (default on).
    pub auto_hide: bool,
    /// The workspace has a folder on disk.
    pub has_folder: bool,
    /// Workspace access is off.
    pub access_off: bool,
    /// The folder is a readable Git repository with a current branch.
    pub git_repo: bool,
    /// Uncommitted changes in this checkout.
    pub uncommitted: u64,
    /// A paired Mac can run this chat.
    pub machine_picker: bool,
    /// The remote may serve GitHub pull requests ([`remote_can_host_pull_requests`]).
    pub pull_request_remote: bool,
    pub pull_request: ContextPullRequests,
    /// Background jobs run, a pull request is followed, or a check-back is pending.
    pub follow_through: bool,
    /// Enabled scheduled tasks post into this chat.
    pub posting_tasks: bool,
    /// This chat started other chats.
    pub started_chats: bool,
}

/// `ComposerContextChips`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ComposerContextChips {
    pub workspace: bool,
    pub machine: bool,
    pub branch: bool,
    /// Uncommitted-change count shown on the branch chip; 0 shows nothing.
    pub changes_badge: u64,
    pub pull_request: bool,
    /// Background job, followed pull request and check-back chips.
    pub follow_through: bool,
    /// The chip for scheduled tasks that post into this chat.
    pub tasks: bool,
    /// The chip for the chats this chat started; needs no folder.
    pub started_chats: bool,
    pub bar_mode: ComposerContextBarMode,
}

/// `composerContextChips`.
#[must_use]
pub fn composer_context_chips(input: &ComposerContextChipsInput) -> ComposerContextChips {
    let started = input.stage == ComposerContextStage::Started;
    let folder = input.has_folder && !input.access_off;
    let branch = input.git_repo && folder;
    let offered = input.pull_request;
    let pull_request = started
        && branch
        && input.pull_request_remote
        && (offered.linked > 0 || offered.pending > 0 || offered.current || offered.branch_can_open);
    let follow_through = started && folder && input.follow_through;
    let tasks = started && folder && input.posting_tasks;
    let started_chats = started && input.started_chats;
    // Running work keeps a summary strip even in a folder without Git.
    let bar_mode = if !started || !input.auto_hide {
        ComposerContextBarMode::Full
    } else if branch || follow_through || tasks || started_chats {
        ComposerContextBarMode::Summary
    } else {
        ComposerContextBarMode::Hidden
    };
    let full = bar_mode == ComposerContextBarMode::Full;
    // A hidden bar has no branch, work, tasks or started chats by definition.
    ComposerContextChips {
        workspace: full,
        machine: full && input.machine_picker,
        branch,
        changes_badge: if branch { input.uncommitted } else { 0 },
        pull_request,
        follow_through,
        tasks,
        started_chats,
        bar_mode,
    }
}

/// What [`branch_can_open_pull_request`] reads of a Git status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GitBranchState<'a> {
    /// Current branch name.
    pub branch: Option<&'a str>,
    /// `HEAD` names no branch.
    pub detached: bool,
    /// The branch has no commits.
    pub unborn: bool,
    /// The remote's default branch, when known.
    pub default_branch: Option<&'a str>,
}

/// `branchCanOpenPullRequest`: a named branch with commits that is not the default branch, pushed
/// or not. With no known default, `main` and `master` are treated as it.
#[must_use]
pub fn branch_can_open_pull_request(git: Option<&GitBranchState<'_>>) -> bool {
    let Some(git) = git else { return false };
    let Some(branch) = git.branch.filter(|branch| !branch.is_empty()) else { return false };
    if git.detached || git.unborn {
        return false;
    }
    match git.default_branch.filter(|default| !default.is_empty()) {
        Some(default) => branch != default,
        None => branch != "main" && branch != "master",
    }
}

/// Hosts that never serve GitHub pull requests; their subdomains are excluded too.
const NON_GITHUB_FORGES: [&str; 9] = [
    "gitlab.com",
    "bitbucket.org",
    "codeberg.org",
    "dev.azure.com",
    "visualstudio.com",
    "sr.ht",
    "gitea.com",
    "gitee.com",
    "sourceforge.net",
];

/// `remoteCanHostPullRequests`: whether a repository's canonical key (`host/owner/name`) may host
/// GitHub pull requests. GitHub, GHE.com and unknown or self-hosted hosts qualify, as does a
/// missing key; known other forges do not.
#[must_use]
pub fn remote_can_host_pull_requests(canonical_key: Option<&str>) -> bool {
    let host = canonical_key.and_then(|key| key.split('/').next()).unwrap_or_default().to_ascii_lowercase();
    !NON_GITHUB_FORGES
        .iter()
        .any(|forge| host.strip_suffix(forge).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
}
