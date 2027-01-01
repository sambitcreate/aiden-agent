//! Bots Rune UI pages: chat pane, tabs, routines, memory, learning, open work, peers, spending, wake-ups.

#![forbid(unsafe_code)]

/// Shared callback type for Bot UI views dispatching typed actions into host state `S`.
pub type ActionCallback<S, A> = std::rc::Rc<dyn Fn(&mut S, A)>;

/// Shared zero-payload callback type for Bot UI views.
pub type SimpleCallback<S> = std::rc::Rc<dyn Fn(&mut S)>;

/// The card on show as a whole, whichever it is: where the keyboard goes when the card before it, or
/// the button that was pressed, goes away.
pub(crate) fn needs_you_card_key(slot: &str) -> String {
    format!("{slot}-card")
}

/// One thing that waits for the person, in the slot over the message box. Each has its own key, so the
/// keyboard never stays on a button that now answers the next one: it goes to the next card as a whole,
/// and to the message box only when nothing is left (`NeedsYouFocusScope`). There a second Return
/// answers nothing, and what is half written in the box is not sent.
///
/// While the card's answer is `busy`, its buttons are off and the card itself takes the Tab stop, so
/// the keyboard waits on it instead of falling into the message box.
pub(crate) fn needs_you_card(slot: &str, item: &str, busy: bool, card: rune::El) -> rune::El {
    let whole = needs_you_card_key(slot);
    let card = card.focusable(true).tab_index(if busy { 0 } else { -1 });
    let card = rune::col().key(whole.clone()).w_full().min_w(0.0).child(card);
    let card = rune::col().key(format!("{slot}:{item}")).focus_return(whole).w_full().min_w(0.0).child(card);
    rune::col().key(slot.to_owned()).w_full().min_w(0.0).child(card)
}

/// Wraps a Bot chat pane's Needs-you attention slot in a priority-ordered `BannerStack` (`#1153`).
pub(crate) fn needs_you_banner_stack(
    key: &str,
    attention: Option<rune::El>,
    p: &aiden_ui::Pal,
    t: &aiden_ui::Type,
) -> Option<rune::El> {
    use aiden_ui::components::banner_stack::{BannerGroup, BannerSlot, BannerStack};
    BannerStack::new(key)
        .maybe_slot(attention.map(|el| BannerSlot::custom("needs-you", BannerGroup::Attention, el)))
        .build(p, t)
}

pub mod activity_log;
pub mod activity_recap;
pub mod activity_steps;
pub mod advanced;
pub mod advanced_tools;
pub mod approvals;
pub mod browser_tab;
pub mod chat_header;
pub mod chat_mode;
pub mod chat_pane;
pub mod chat_pane_view;
pub mod chat_pause;
pub mod chat_places;
pub mod composer_busy;
pub mod composer_extras;
pub mod computer_section;
pub mod computer_tab;
pub mod connector_watches;
pub mod event_routines;
pub mod health_section;
pub mod host;
pub mod interruptions_page;
pub mod issue_card;
pub mod learning_page;
pub mod look;
pub mod memory_page;
pub mod message_box;
pub mod open_work_page;
mod paired_bot_chat;
pub mod panel_fields;
pub mod panel_overview;
pub mod peers;
pub mod question_draft;
pub mod remote_bot_chat_view;
pub mod remote_bot_session;
pub mod remote_bot_session_follower;
mod routine_change_card;
pub mod routine_models;
pub mod routines;
pub mod running_routines;
pub mod shared_computers;
pub mod spending_section;
pub mod transcript_rows;
pub mod turns;
pub mod wake_ups;
