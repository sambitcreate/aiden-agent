//! Bots Rune UI pages: chat pane, tabs, routines, memory, learning, open work, peers, spending, wake-ups.

#![forbid(unsafe_code)]

/// Shared callback type for Bot UI views dispatching typed actions into host state `S`.
pub type ActionCallback<S, A> = std::rc::Rc<dyn Fn(&mut S, A)>;

/// Shared zero-payload callback type for Bot UI views.
pub type SimpleCallback<S> = std::rc::Rc<dyn Fn(&mut S)>;

pub(crate) fn with_shadows(mut e: rune::El, layers: &[aiden_theme::ShadowSpec]) -> rune::El {
    for s in layers {
        e = e.box_shadow(aiden_ui::pal::to_shadow(s));
    }
    e
}

pub mod activity_log;
pub mod activity_recap;
pub mod activity_steps;
pub mod advanced;
pub mod approvals;
pub mod browser_tab;
pub mod chat_header;
pub mod chat_mode;
pub mod chat_pane;
pub mod chat_pane_view;
pub mod chat_pause;
pub mod chat_places;
pub mod computer_section;
pub mod computer_tab;
pub mod connector_watches;
pub mod event_routines;
pub mod health_section;
pub mod host;
pub mod interruptions_page;
pub mod learning_page;
pub mod memory_page;
pub mod open_work_page;
pub mod peers;
pub mod remote_bot_chat_view;
pub mod remote_bot_session;
pub mod remote_bot_session_follower;
pub mod routine_models;
pub mod routines;
pub mod spending_section;
pub mod transcript_rows;
pub mod turns;
pub mod wake_ups;
