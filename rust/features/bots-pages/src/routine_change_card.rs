//! The card that changes a routine the person asked the Bot to fix (`aiden_bots`
//! `BotRoutineProposalChange`). Rust only: in main the Bot can only suggest a second routine.
//!
//! The Bot may have written the change after reading an error or a page somebody else wrote, so
//! both versions are shown in full and Aiden Live can't press the buttons.

use aiden_icons::lucide;
use aiden_ui::Pal;
use aiden_ui::components::button::{Size, Variant};
use aiden_ui::components::notice_card::{NoticeCard, NoticeTone, notice_card};
use aiden_ui::typo::Type;
use rune::{El, col, text};
use serde_json::Value;

use crate::ActionCallback;
use crate::chat_pane::{BotChatPaneAction, json_str, proposal_when};
use crate::chat_pane_view::button;

/// The words around a suggestion, which differ when it changes a routine instead of adding one.
pub(crate) struct SuggestionWords {
    pub label: String,
    pub accepted: &'static str,
    pub declined: &'static str,
    /// "Why not?" asks about suggestions; a fix was asked for.
    pub asks_why: bool,
}

pub(crate) fn suggestion_words(proposal: &Value, name: &str) -> SuggestionWords {
    if proposal.get("change").is_none() {
        let label = format!("Routine suggestion: {name}");
        return SuggestionWords { label, accepted: "Added", declined: "Not added", asks_why: true };
    }
    let label = format!("Routine change: {}", current_name(proposal));
    SuggestionWords { label, accepted: "Changed", declined: "Not changed", asks_why: false }
}

fn current_name(proposal: &Value) -> String {
    json_str(&proposal["change"], "name").unwrap_or_default()
}

/// One part of the routine: what it is now, and what it becomes.
fn part(what: &str, now: &str, next: &str, p: &Pal, t: &Type) -> El {
    let line = |caption: &str, words: &str| {
        col()
            .child(text(format!("{what} {caption}")).font(t.small).color(p.text3))
            .child(text(words.to_owned()).font(t.small).color(p.text).wrap())
    };
    if now == next {
        return line("(stays the same)", now);
    }
    col().gap(4.0).child(line("now", now)).child(line("after", next))
}

/// The waiting card.
pub(crate) fn routine_change_card<S: 'static>(
    row_id: &str,
    proposal: &Value,
    busy: bool,
    on_action: &ActionCallback<S, BotChatPaneAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let change = &proposal["change"];
    let field = |value: &Value, key: &str| json_str(value, key).unwrap_or_default();
    let (now_name, next_name) = (current_name(proposal), field(proposal, "name"));
    let mut body = col().gap(8.0);
    if now_name != next_name {
        body = body.child(part("Name", &now_name, &next_name, p, t));
    }
    body = body.child(part("Instructions", &field(change, "prompt"), &field(proposal, "prompt"), p, t));
    body = body.child(part("Runs", &field(change, "label"), &proposal_when(proposal), p, t));

    let answer = |key: &str, words: &str, variant, decision: &str| {
        let action = BotChatPaneAction::RespondProposal {
            proposal_id: field(proposal, "proposalId"),
            decision: decision.to_owned(),
            reason: None,
        };
        button(format!("{key}-{row_id}"), words, variant, Size::Small, busy, on_action.clone(), action, p, t)
    };
    let accept = if busy { "Changing…" } else { "Change" };
    let card = NoticeCard::new(
        format!("bcp-proposal-{row_id}"),
        suggestion_words(proposal, &next_name).label,
        format!("Change {now_name}?"),
    )
    .icon(&lucide::CALENDAR_CLOCK, NoticeTone::Neutral)
    .body(body)
    .actions(vec![
        answer("bcp-proposal-not-now", "Not now", Variant::Transparent, "dismiss"),
        answer("bcp-proposal-change", accept, Variant::Accent, "accept"),
    ]);
    notice_card(card, p, t)
}
