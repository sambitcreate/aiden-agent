//! port-of: renderer/lib/draft-worktree-send.test.ts
//!
//! The frame-0 seed of a New worktree draft's base from cached Git info
//! (`seedDraftWorktreeFromGitInfo`), and the draft it seeds.

use aiden_shell_core::drafts::CreateDraftOptions;
use aiden_shell_core::drafts::git_memory::{
    ChatDraftGitMemory, ChatDraftGitMode, DraftWorktreeGitInfoSeed, WorktreeDefaults, seed_draft_worktree_from_git_info,
};

use crate::drafts_support::fixture;

/// ts: seedDraftWorktreeFromGitInfo seeds baseRef on frame 0 and respects unborn/detached/remote flags
#[test]
fn seed_draft_worktree_from_git_info_seeds_base_ref_on_frame_zero_and_respects_unborn_detached_remote_flags() {
    let checkout = ChatDraftGitMemory::default();
    let worktree =
        ChatDraftGitMemory { git_mode: ChatDraftGitMode::Worktree, base_ref: None, from_origin: Some(false) };
    let seed = |memory: &ChatDraftGitMemory, git: DraftWorktreeGitInfoSeed<'_>| {
        seed_draft_worktree_from_git_info(memory, Some(&git))
    };

    assert_eq!(
        seed(
            &checkout,
            DraftWorktreeGitInfoSeed {
                is_repo: true,
                branch: Some("feature"),
                default_branch: Some("main"),
                has_remote: true,
                ..DraftWorktreeGitInfoSeed::default()
            }
        ),
        Some(WorktreeDefaults { base_ref: "main".to_owned(), from_origin: true })
    );
    assert_eq!(
        seed(
            &worktree,
            DraftWorktreeGitInfoSeed {
                is_repo: true,
                branch: Some("feature"),
                has_remote: true,
                ..DraftWorktreeGitInfoSeed::default()
            }
        ),
        Some(WorktreeDefaults { base_ref: "feature".to_owned(), from_origin: false })
    );
    assert_eq!(
        seed(
            &checkout,
            DraftWorktreeGitInfoSeed {
                is_repo: true,
                branch: Some("main"),
                has_remote: false,
                ..DraftWorktreeGitInfoSeed::default()
            }
        ),
        Some(WorktreeDefaults { base_ref: "main".to_owned(), from_origin: false })
    );
    assert_eq!(
        seed(
            &checkout,
            DraftWorktreeGitInfoSeed { is_repo: true, unborn: true, branch: Some("main"), ..Default::default() }
        ),
        None
    );
    assert_eq!(
        seed(
            &checkout,
            DraftWorktreeGitInfoSeed { is_repo: true, detached: true, branch: Some("HEAD"), ..Default::default() }
        ),
        None
    );
    assert_eq!(seed_draft_worktree_from_git_info(&checkout, None), None);

    // A draft created with the seeded choice keeps it.
    let fixture = fixture();
    let mut drafts = fixture.drafts;
    let draft = drafts
        .create(
            "ws-seed-test",
            CreateDraftOptions {
                git_mode: Some(ChatDraftGitMode::Worktree),
                worktree: Some(aiden_shell_core::drafts::ChatDraftWorktree {
                    base_ref: "main".to_owned(),
                    from_origin: true,
                    branch_name: None,
                }),
                ..CreateDraftOptions::default()
            },
        )
        .expect("a draft");
    assert_eq!(draft.git_mode, ChatDraftGitMode::Worktree);
    assert_eq!(
        draft.worktree,
        Some(aiden_shell_core::drafts::ChatDraftWorktree {
            base_ref: "main".to_owned(),
            from_origin: true,
            branch_name: None
        })
    );
    drafts.discard(&draft.chat.id);
}
