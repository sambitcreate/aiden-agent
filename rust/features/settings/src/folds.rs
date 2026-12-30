//! The cards that hold a page's rarely changed settings, closed behind a one-line summary
//! (`SettingsDisclosure`, #1192).

use aiden_ui::components::settings::{Chrome, DisclosureOpenState, field_rows, opened_by_itself, settings_disclosure};
use rune::{El, col};

use crate::Look;
use crate::host::SettingsHost;

/// One such card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageFold {
    ChatDetails,
    QuickChat,
    Window,
    BotComputersRunning,
    Diagnostics,
}

impl PageFold {
    pub const ALL: [Self; 5] =
        [Self::ChatDetails, Self::QuickChat, Self::Window, Self::BotComputersRunning, Self::Diagnostics];

    /// The key of the card's summary row.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::ChatDetails => crate::appearance::CHAT_DETAILS_KEY,
            Self::QuickChat => crate::quick_chat::GROUP_KEY,
            Self::Window => crate::appearance::WINDOW_GROUP_KEY,
            Self::BotComputersRunning => crate::bot_computers::RUNNING_KEY,
            Self::Diagnostics => crate::about::DIAGNOSTICS_KEY,
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::ChatDetails => crate::appearance::copy::CHAT_DETAILS,
            Self::QuickChat => crate::quick_chat::copy::TITLE,
            Self::Window => crate::appearance::copy::WINDOW,
            Self::BotComputersRunning => "Running",
            Self::Diagnostics => crate::about::copy::DIAGNOSTICS,
        }
    }

    /// The card's element. `opens` opens it until the person uses it (`defaultOpen`), and it stays
    /// open once that clears.
    pub(crate) fn view<H: SettingsHost + 'static>(
        self,
        host: &H,
        summary: &str,
        opens: bool,
        rows: Vec<El>,
        look: &Look,
    ) -> El {
        let (p, t) = (&look.p, &look.t);
        let card = settings_disclosure(
            self.key(),
            self.title(),
            Some(summary),
            None,
            host.settings_ui().folds.get(self).is_open(opens, false),
            col().w_full().children(field_rows(rows, p)),
            move |s: &mut H| {
                s.settings_ui_mut().folds.get_mut(self).toggle(opens, false);
            },
            Chrome::Settings,
            p,
            t,
        );
        if !opens {
            return card;
        }
        card.child(opened_by_itself(self.key(), move |s: &mut H| {
            s.settings_ui_mut().folds.get_mut(self).sync_default(true, false);
        }))
    }
}

/// Whether each [`PageFold`] is open, for as long as its page is on screen.
#[derive(Debug, Clone, Default)]
pub struct PageFolds([DisclosureOpenState; PageFold::ALL.len()]);

impl PageFolds {
    /// The state of `fold`.
    #[must_use]
    pub fn get(&self, fold: PageFold) -> DisclosureOpenState {
        self.0[fold as usize]
    }

    /// The state of `fold`, to change.
    pub fn get_mut(&mut self, fold: PageFold) -> &mut DisclosureOpenState {
        &mut self.0[fold as usize]
    }

    /// Opens the card keyed `key`, if it is one of these.
    pub(crate) fn open(&mut self, key: &str) {
        if let Some(fold) = PageFold::ALL.into_iter().find(|fold| fold.key() == key) {
            self.get_mut(fold).set_open(true);
        }
    }
}
