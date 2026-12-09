//! port-of: renderer/lib/chat-pull-request-chip.test.ts

use aiden_github::chip::{
    ChatPullRequestChipCounts, ChatPullRequestListStatus, ChatPullRequestListStatusInput,
    chat_pull_request_chip_labels, chat_pull_request_list_status,
};

/// ts: chip labels are plain text and announce pending creations awaiting review
#[test]
fn chip_labels_are_plain_text_and_announce_pending_creations_awaiting_review() {
    let none = chat_pull_request_chip_labels(ChatPullRequestChipCounts { linked: 0, open: 0, pending: 0 });
    assert_eq!(none.text, "Pull Requests");
    assert_eq!(none.aria_label, "Pull requests for this chat");

    let busy = chat_pull_request_chip_labels(ChatPullRequestChipCounts { linked: 3, open: 2, pending: 1 });
    assert_eq!(busy.text, "2 open \u{00B7} 3 linked");
    assert_eq!(busy.aria_label, "Pull requests for this chat: 3 linked, 2 open, 1 pending creation needs review");
    for label in [&busy.text, &busy.aria_label] {
        assert!(label.chars().all(|c| (c >= '\x20' && c <= '\x7E') || c == '\u{00B7}'), "no decorative glyphs");
    }

    let plural = chat_pull_request_chip_labels(ChatPullRequestChipCounts { linked: 1, open: 0, pending: 2 });
    assert!(plural.aria_label.ends_with("2 pending creations need review"));
}

/// ts: the popover never claims nothing is linked before links load or after they fail
#[test]
fn the_popover_never_claims_nothing_is_linked_before_links_load_or_after_they_fail() {
    assert_eq!(
        chat_pull_request_list_status(ChatPullRequestListStatusInput {
            rows: 0,
            links_loaded: false,
            links_failed: false
        }),
        ChatPullRequestListStatus::Loading
    );
    assert_eq!(
        chat_pull_request_list_status(ChatPullRequestListStatusInput {
            rows: 0,
            links_loaded: false,
            links_failed: true
        }),
        ChatPullRequestListStatus::Error
    );
    assert_eq!(
        chat_pull_request_list_status(ChatPullRequestListStatusInput {
            rows: 0,
            links_loaded: true,
            links_failed: false
        }),
        ChatPullRequestListStatus::Empty
    );
    assert_eq!(
        chat_pull_request_list_status(ChatPullRequestListStatusInput {
            rows: 2,
            links_loaded: true,
            links_failed: true
        }),
        ChatPullRequestListStatus::List
    );
}
