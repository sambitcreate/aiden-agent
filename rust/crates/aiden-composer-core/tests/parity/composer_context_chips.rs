//! port-of: renderer/lib/composer-context-chips.test.ts

use aiden_composer_core::context_chips::{
    ComposerContextBarMode::{Full, Hidden, Summary},
    ComposerContextChips, ComposerContextChipsInput,
    ComposerContextStage::Started,
    ContextPullRequests, GitBranchState, branch_can_open_pull_request, composer_context_chips,
    remote_can_host_pull_requests,
};

const NO_PULL_REQUEST: ContextPullRequests =
    ContextPullRequests { linked: 0, pending: 0, current: false, branch_can_open: false };

fn plain_folder() -> ComposerContextChipsInput {
    ComposerContextChipsInput { auto_hide: true, has_folder: true, ..Default::default() }
}

fn git_hub_repo() -> ComposerContextChipsInput {
    ComposerContextChipsInput { git_repo: true, pull_request_remote: true, ..plain_folder() }
}

/// ts: composer context chips: ${name}
#[test]
fn plain_folder_draft_workspace_only_no_local_label_no_pr_chip() {
    // name: plain folder draft: workspace only, no Local label, no PR chip
    let input = plain_folder();
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, bar_mode: Full, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn clean_git_draft_workspace_and_branch() {
    // name: clean git draft: workspace and branch
    let input = git_hub_repo();
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, branch: true, bar_mode: Full, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn dirty_git_draft_branch_carries_the_change_count() {
    // name: dirty git draft: branch carries the change count
    let input = ComposerContextChipsInput { uncommitted: 3, ..git_hub_repo() };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, branch: true, changes_badge: 3, bar_mode: Full, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn draft_with_a_paired_mac_machine_picker_shows() {
    // name: draft with a paired Mac: machine picker shows
    let input = ComposerContextChipsInput { machine_picker: true, ..plain_folder() };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, machine: true, bar_mode: Full, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn draft_never_shows_the_pr_chip_even_with_a_linked_pr() {
    // name: draft never shows the PR chip, even with a linked PR
    let input = ComposerContextChipsInput {
        pull_request: ContextPullRequests { linked: 1, ..NO_PULL_REQUEST },
        ..git_hub_repo()
    };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, branch: true, bar_mode: Full, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_github_chat_with_a_linked_pr_summary_of_branch_and_pr() {
    // name: started GitHub chat with a linked PR: summary of branch and PR
    let input = ComposerContextChipsInput {
        stage: Started,
        machine_picker: true,
        pull_request: ContextPullRequests { linked: 1, ..NO_PULL_REQUEST },
        ..git_hub_repo()
    };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { branch: true, pull_request: true, bar_mode: Summary, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_github_chat_with_a_pending_create_pr_chip_shows() {
    // name: started GitHub chat with a pending create: PR chip shows
    let input = ComposerContextChipsInput {
        stage: Started,
        pull_request: ContextPullRequests { pending: 1, ..NO_PULL_REQUEST },
        ..git_hub_repo()
    };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { branch: true, pull_request: true, bar_mode: Summary, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_github_chat_whose_branch_has_work_to_open_pr_chip_shows() {
    // name: started GitHub chat whose branch has work to open: PR chip shows
    let input = ComposerContextChipsInput {
        stage: Started,
        uncommitted: 2,
        pull_request: ContextPullRequests { branch_can_open: true, ..NO_PULL_REQUEST },
        ..git_hub_repo()
    };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips {
            branch: true,
            changes_badge: 2,
            pull_request: true,
            bar_mode: Summary,
            ..Default::default()
        }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_github_chat_with_nothing_to_open_branch_only() {
    // name: started GitHub chat with nothing to open: branch only
    let input = ComposerContextChipsInput { stage: Started, ..git_hub_repo() };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { branch: true, bar_mode: Summary, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_git_chat_whose_remote_is_a_non_github_forge_or_no_remote_branch_only() {
    // name: started git chat whose remote is a non-GitHub forge (or no remote): branch only
    let input = ComposerContextChipsInput {
        stage: Started,
        pull_request_remote: false,
        pull_request: ContextPullRequests { linked: 1, pending: 1, current: true, branch_can_open: true },
        ..git_hub_repo()
    };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { branch: true, bar_mode: Summary, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_chat_in_a_plain_folder_bar_hidden() {
    // name: started chat in a plain folder: bar hidden
    let input = ComposerContextChipsInput { stage: Started, ..plain_folder() };
    assert_eq!(composer_context_chips(&input), ComposerContextChips { bar_mode: Hidden, ..Default::default() });
}

/// ts: composer context chips: ${name}
#[test]
fn started_chat_with_access_off_no_branch_bar_hidden() {
    // name: started chat with access off: no branch, bar hidden
    let input = ComposerContextChipsInput {
        stage: Started,
        access_off: true,
        uncommitted: 4,
        pull_request: ContextPullRequests { current: true, ..NO_PULL_REQUEST },
        ..git_hub_repo()
    };
    assert_eq!(composer_context_chips(&input), ComposerContextChips { bar_mode: Hidden, ..Default::default() });
}

/// ts: composer context chips: ${name}
#[test]
fn auto_hide_off_started_github_chat_with_current_pr_full_bar() {
    // name: auto-hide off, started GitHub chat with current PR: full bar
    let input = ComposerContextChipsInput {
        stage: Started,
        auto_hide: false,
        pull_request: ContextPullRequests { current: true, ..NO_PULL_REQUEST },
        ..git_hub_repo()
    };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips {
            workspace: true,
            branch: true,
            pull_request: true,
            bar_mode: Full,
            ..Default::default()
        }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn auto_hide_off_started_plain_folder_full_bar_with_workspace_only() {
    // name: auto-hide off, started plain folder: full bar with workspace only
    let input = ComposerContextChipsInput { stage: Started, auto_hide: false, ..plain_folder() };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, bar_mode: Full, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_plain_folder_with_a_background_job_running_summary_strip_with_its_chips() {
    // name: started plain folder with a background job running: summary strip with its chips
    let input = ComposerContextChipsInput { stage: Started, follow_through: true, ..plain_folder() };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { follow_through: true, bar_mode: Summary, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn started_github_chat_following_its_pr_branch_pr_and_follow_through_chips() {
    // name: started GitHub chat following its PR: branch, PR and follow-through chips
    let input = ComposerContextChipsInput {
        stage: Started,
        follow_through: true,
        pull_request: ContextPullRequests { current: true, ..NO_PULL_REQUEST },
        ..git_hub_repo()
    };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips {
            branch: true,
            pull_request: true,
            follow_through: true,
            bar_mode: Summary,
            ..Default::default()
        }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn follow_through_with_folder_access_off_bar_hidden_no_chips() {
    // name: follow-through with folder access off: bar hidden, no chips
    let input = ComposerContextChipsInput { stage: Started, access_off: true, follow_through: true, ..plain_folder() };
    assert_eq!(composer_context_chips(&input), ComposerContextChips { bar_mode: Hidden, ..Default::default() });
}

/// ts: composer context chips: ${name}
#[test]
fn a_draft_never_shows_follow_through_chips() {
    // name: a draft never shows follow-through chips
    let input = ComposerContextChipsInput { follow_through: true, ..plain_folder() };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, bar_mode: Full, ..Default::default() }
    );
}

/// ts: composer context chips: ${name}
#[test]
fn git_draft_in_a_folder_less_workspace_no_branch_chip() {
    // name: git draft in a folder-less workspace: no branch chip
    let input = ComposerContextChipsInput { has_folder: false, uncommitted: 1, ..git_hub_repo() };
    assert_eq!(
        composer_context_chips(&input),
        ComposerContextChips { workspace: true, bar_mode: Full, ..Default::default() }
    );
}

/// ts: a branch can open a pull request when it is a named branch other than the default
#[test]
fn a_branch_can_open_a_pull_request_when_it_is_a_named_branch_other_than_the_default() {
    let on = |branch: &'static str, default_branch: Option<&'static str>| GitBranchState {
        branch: Some(branch),
        default_branch,
        ..Default::default()
    };
    let cases = [
        (on("main", Some("main")), false),
        (on("trunk", Some("trunk")), false),
        (on("fix/login", Some("main")), true),
        // Never pushed: no upstream, still a pull request candidate.
        (on("fix/login", None), true),
        // No remote HEAD recorded: main and master count as the default branch.
        (on("master", None), false),
        (on("main", None), false),
        (on("main", Some("trunk")), true),
        (GitBranchState { detached: true, ..on("feature", None) }, false),
        (GitBranchState { unborn: true, ..on("feature", None) }, false),
    ];
    assert!(!branch_can_open_pull_request(None));
    for (git, expected) in cases {
        assert_eq!(branch_can_open_pull_request(Some(&git)), expected, "{git:?}");
    }
}

/// ts: any remote host may host pull requests except known non-GitHub forges
#[test]
fn any_remote_host_may_host_pull_requests_except_known_non_git_hub_forges() {
    for key in [
        Some("github.com/acme/app"),
        Some("acme.ghe.com/team/app"),
        Some("git.example.com/acme/app"),
        None,
        Some("notgitlab.com/acme/app"),
    ] {
        assert!(remote_can_host_pull_requests(key), "{key:?}");
    }
    for key in [
        "gitlab.com/acme/app",
        "bitbucket.org/acme/app",
        "codeberg.org/acme/app",
        "dev.azure.com/acme/app",
        "ssh.dev.azure.com/acme/app",
        "acme.visualstudio.com/team/app",
        "git.sr.ht/acme/app",
    ] {
        assert!(!remote_can_host_pull_requests(Some(key)), "{key}");
    }
}
