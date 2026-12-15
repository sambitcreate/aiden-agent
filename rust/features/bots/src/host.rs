//! `BotsHost`: the desktop mounting contract for the Bots feature.
//!
//! Each Bots surface owns a small host trait (create flow, sidebar, header/panel, profile photos,
//! memory, routines, files, live feed). [`BotsHost`] is the one umbrella the desktop implements:
//! the app's Bot service, IPC bridge, stores and navigation implement the per-surface contracts
//! and the desktop mounts each surface's Rune view with that single host value:
//!
//! - Sidebar: [`crate::bot_sidebar::bot_sidebar_view`] over [`crate::bot_sidebar::BotSidebarState`].
//! - Create flow / Templates: [`crate::bot_create_flow::bot_create_dialog`],
//!   [`crate::bot_create_flow::bot_templates_dialog`], [`crate::bot_create_flow::bots_create_page`].
//! - Header / panel: [`crate::bot_panel::bot_panel_view`] over [`crate::bot_panel::BotPanelScreen`].
//! - Profile photo / look: [`crate::bot_profile_photo::bot_profile_photo_view`].
//! - Cards: [`crate::access_request_card`], [`crate::handoff_card`], [`crate::plan_card`],
//!   [`crate::bot_issue_card`], [`crate::connect_card`], [`crate::wake_up_chip`],
//!   [`crate::skill_proposal_card`], [`crate::routine_proposal_card`],
//!   [`crate::settings_change_cards`] and [`crate::needs_you_slot`].
//! - Bot model picker / look picker: [`crate::bot_model_picker`] and
//!   [`crate::bot_character_card::bot_look_picker`].
//!
//! All surface traits have defaulted methods so a host implements only what it supports. The
//! desktop's in-memory fake is [`crate::fake::FakeBotsHost`].

use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_theme::AppliedAppearance;

use crate::Look;
use crate::bot_create_flow::BotCreateHost;
use crate::bot_delete_dialog::BotDeleteHost as BotDeleteFlowHost;
use crate::bot_panel::{BotDeleteHost, BotFilesHost, BotLiveHost, BotMemoryHost, BotRoutinesHost};
use crate::bot_profile_photo::BotProfilePhotoHost;
use crate::bot_sidebar::BotSidebarHost;

/// The single host the desktop implements for every Bots surface.
///
/// The umbrella inherits the per-surface contracts:
/// [`BotCreateHost`], [`BotSidebarHost`], [`BotProfilePhotoHost`], [`BotLiveHost`],
/// [`BotMemoryHost`], [`BotRoutinesHost`], [`BotFilesHost`] and [`BotDeleteHost`]. (`BotsHost`
/// supplies the applied appearance so every Bots view draws in the desktop's theme.)
pub trait BotsHost:
    AppEnv
    + AppFeedback
    + AppOverlays
    + BotCreateHost
    + BotDeleteFlowHost
    + BotSidebarHost
    + BotProfilePhotoHost
    + BotLiveHost
    + BotMemoryHost
    + BotRoutinesHost
    + BotFilesHost
    + BotDeleteHost
{
    /// The applied appearance (theme, accent, contrast, font sizes). `None` draws the built-in
    /// fallback palette at 14 pt (tests and goldens).
    fn appearance(&self) -> Option<&AppliedAppearance> {
        None
    }

    /// The look the Bots views draw with: the applied appearance, or the fallback scheme.
    fn bots_look(&self, system_dark: bool) -> Look {
        match self.appearance() {
            Some(applied) => Look::applied(applied, self.reduced_motion()),
            None => {
                let mut look = Look::fallback(system_dark);
                look.m = aiden_ui::Motion::new(self.reduced_motion());
                look
            }
        }
    }
}

/// The host's appearance as a [`Look`] for a view with a [`rune::Cx`].
pub fn host_look<H: BotsHost>(host: &H, system_dark: bool) -> Look {
    host.bots_look(system_dark)
}
