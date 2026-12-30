//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    clippy::unnecessary_filter_map,
    clippy::unnecessary_to_owned,
    clippy::if_same_then_else,
    clippy::collapsible_if,
    clippy::needless_lifetimes,
    clippy::useless_vec,
    reason = "tests fail loudly and fixtures mirror TS literals"
)]

mod access_request_card;
mod bot_access_draft;
mod bot_avatar;
mod bot_bubble_card;
mod bot_character_card;
mod bot_connection_ui;
mod bot_create_flow;
mod bot_delete_dialog;
mod bot_model_choice;
mod bot_model_picker;
mod bot_panel;
mod bot_profile_photo;
mod bot_sidebar;
mod bot_status_line;
mod bot_status_slot;
mod bot_tool_changes;
mod bots_home;
mod bots_view;
mod handoff_card;
mod look_popover;
mod needs_you_slot;
mod plan_card;
mod routine_proposal_card;
mod settings_change_cards;
mod skill_proposal_card;
mod use_bot_access_request_actions;
mod use_bot_sidebar_preferences;
mod wake_up_chip;
