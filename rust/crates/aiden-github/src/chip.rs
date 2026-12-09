//! Presentation for the composer's pull-request chip and its popover list.
//!
//! Port of `renderer/lib/chat-pull-request-chip.ts`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatPullRequestChipCounts {
    pub linked: usize,
    pub open: usize,
    pub pending: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPullRequestChipLabels {
    pub text: String,
    pub aria_label: String,
}

pub fn chat_pull_request_chip_labels(counts: ChatPullRequestChipCounts) -> ChatPullRequestChipLabels {
    let text = if counts.linked == 0 {
        "Pull Requests".to_owned()
    } else if counts.open > 0 {
        format!("{} open \u{00B7} {} linked", counts.open, counts.linked)
    } else {
        format!("Pull Requests \u{00B7} {}", counts.linked)
    };
    let mut parts = if counts.linked == 0 {
        vec!["Pull requests for this chat".to_owned()]
    } else {
        let mut p = vec![format!("Pull requests for this chat: {} linked", counts.linked)];
        if counts.open > 0 {
            p.push(format!("{} open", counts.open));
        }
        p
    };
    if counts.pending > 0 {
        let noun = if counts.pending == 1 { "creation needs" } else { "creations need" };
        parts.push(format!("{} pending {} review", counts.pending, noun));
    }
    ChatPullRequestChipLabels { text, aria_label: parts.join(", ") }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPullRequestListStatus {
    Loading,
    Error,
    Empty,
    List,
}

pub struct ChatPullRequestListStatusInput {
    pub rows: usize,
    pub links_loaded: bool,
    pub links_failed: bool,
}

/// "Nothing linked" is only claimed once the saved links have actually loaded.
pub fn chat_pull_request_list_status(input: ChatPullRequestListStatusInput) -> ChatPullRequestListStatus {
    if input.rows > 0 {
        return ChatPullRequestListStatus::List;
    }
    if input.links_failed {
        return ChatPullRequestListStatus::Error;
    }
    if !input.links_loaded {
        return ChatPullRequestListStatus::Loading;
    }
    ChatPullRequestListStatus::Empty
}
