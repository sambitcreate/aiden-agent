//! Bots Rune UI feature (v0.5): Bot avatar/sprite, the Bot chat cards (access request, hand-off,
//! plan, issue, connection, wake-up, skill/routine proposals, settings changes, needs-you slot),
//! Bot home/routing, sidebar, panel (activity/library/files/memory/routines), create/templates
//! flow, delete dialog, profile photo/look, status line/slot, model picker and access drafts.
//!
//! State lives in each surface's model; Rune views are `El` builders over `Pal`/`Type` from
//! [`Look`]. The desktop implements [`BotsHost`] (or the individual per-surface host traits, all
//! with defaulted methods) and mounts the Rune view entrypoints listed in [`host`].

#![forbid(unsafe_code)]
#![allow(
    clippy::type_complexity,
    clippy::large_enum_variant,
    clippy::derivable_impls,
    clippy::manual_is_multiple_of,
    clippy::match_single_binding,
    clippy::needless_return,
    clippy::collapsible_if,
    clippy::if_same_then_else,
    clippy::needless_range_loop,
    clippy::format_in_format_args,
    clippy::wrong_self_convention,
    clippy::unnecessary_sort_by,
    clippy::unnecessary_filter_map,
    clippy::manual_map,
    clippy::single_match,
    clippy::let_and_return,
    clippy::should_implement_trait,
    clippy::bind_instead_of_map,
    reason = "Rune UI state mirrors the TS view models; helpers are kept literal for parity"
)]

pub mod access_request_actions;
pub mod access_request_card;
pub mod bot_access_draft;
pub mod bot_activity;
pub mod bot_avatar;
pub mod bot_bubble_card;
pub mod bot_character_card;
pub mod bot_create_flow;
pub mod bot_delete_dialog;
pub mod bot_issue_card;
pub mod bot_model_choice;
pub mod bot_model_picker;
pub mod bot_panel;
pub mod bot_profile_photo;
pub mod bot_sidebar;
pub mod bot_status_line;
pub mod bot_status_slot;
pub mod bots_home;
pub mod bots_view;
pub mod connect_card;
pub mod fake;
pub mod handoff_card;
pub mod host;
pub mod live_guard;
pub mod needs_you_slot;
pub mod plan_card;
pub mod routine_proposal_card;
pub mod settings_change_cards;
pub mod shared_cards;
pub mod sidebar_preferences;
pub mod skill_proposal_card;
pub mod sprite;
pub mod wake_up_chip;

pub use fake::FakeBotsHost;
pub use host::BotsHost;
pub use live_guard::{BotLiveGuard, is_user_guarded, picked_live_guard};

/// The palette, type scale and motion one view renders with.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub p: aiden_ui::Pal,
    pub t: aiden_ui::Type,
    pub m: aiden_ui::Motion,
}

impl Look {
    /// The fallback look for a scheme at the default 14 pt UI size (tests and goldens).
    pub fn fallback(dark: bool) -> Self {
        let scheme = if dark { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light };
        Self { p: aiden_ui::Pal::fallback(scheme), t: aiden_ui::Type::at(14.0, 12.0), m: aiden_ui::Motion::new(true) }
    }

    /// The look of an applied appearance.
    pub fn applied(applied: &aiden_theme::AppliedAppearance, reduced_motion: bool) -> Self {
        Self {
            p: aiden_ui::Pal::new(applied),
            t: aiden_ui::Type::of(applied),
            m: aiden_ui::Motion::new(reduced_motion),
        }
    }
}
