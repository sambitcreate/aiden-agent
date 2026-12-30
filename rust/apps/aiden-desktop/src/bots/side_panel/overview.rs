//! The panel's Activity view on this app's state.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use aiden_bot_computers::shared::BotComputerRunState;
use aiden_feature_bots::bot_avatar::{BotAvatarProps, BotAvatarSize, bot_avatar};
use aiden_feature_bots_pages::activity_log::{BotActivityReply, bot_activity_log};
use aiden_feature_bots_pages::chat_pane::BotChatPaneAction;
use aiden_feature_bots_pages::panel_overview::{
    BotOverviewAction, BotOverviewActivity, BotOverviewProps, SUGGESTED_HIDDEN_KEY_PREFIX, bot_memory_value,
    bot_open_work_value, bot_panel_overview,
};
use aiden_feature_bots_pages::routines::BotRoutinesAction;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, el};

use super::super::panel::BotPanelPart;
use super::super::ui;
use super::shown_view;
use crate::app::App;
use crate::hosts::kit;

/// How often the starting computer's mark is drawn again.
const MARK_FRAME: Duration = Duration::from_millis(16);

/// What the overview keeps about the open Bot.
#[derive(Default)]
pub(super) struct Overview {
    /// The suggested first routine was hidden for this Bot.
    suggested_hidden: bool,
    show_all: bool,
    routines_read: bool,
    memory_read: bool,
    open_work_read: bool,
    /// The parts that were read, and those that could not be.
    shown: HashSet<BotPanelPart>,
    failed: HashSet<BotPanelPart>,
    replies: Vec<BotActivityReply>,
    /// The conversation `replies` were read from.
    replies_of: Option<(String, u64)>,
}

impl Overview {
    /// Another Bot's overview: nothing is read yet.
    pub(super) fn of(suggested_hidden: bool) -> Self {
        Self { suggested_hidden, ..Self::default() }
    }

    /// The Bot's routines were read, whatever that brought.
    pub(super) fn routines_read(&self) -> bool {
        self.routines_read
    }
}

/// A read of `part` came back, whatever it brought.
pub(in crate::bots) fn landed(app: &mut App, part: BotPanelPart, read: bool) {
    let overview = &mut app.bots_ui.side_panel.overview;
    if read {
        overview.shown.insert(part);
        overview.failed.remove(&part);
    } else {
        overview.failed.insert(part);
    }
    match part {
        BotPanelPart::Routines => overview.routines_read = true,
        // A failed read leaves the row without a value.
        BotPanelPart::Memory => overview.memory_read = read,
        BotPanelPart::OpenWork => overview.open_work_read = true,
        _ => {}
    }
}

/// Whether `part` is still being read for the first time, and whether that failed.
pub(super) fn read_of(s: &App, part: BotPanelPart) -> (bool, bool) {
    let overview = &s.bots_ui.side_panel.overview;
    let failed = overview.failed.contains(&part);
    let shown = overview.shown.contains(&part);
    (!shown && !failed, !shown && failed)
}

/// As if `part` had been read, for a test that puts what it shows there itself.
#[cfg(test)]
pub(in crate::bots) fn mark_read(app: &mut App, part: BotPanelPart) {
    let overview = &mut app.bots_ui.side_panel.overview;
    overview.shown.insert(part);
    overview.routines_read |= part == BotPanelPart::Routines;
}

/// The person asks for `part` again after it could not be read.
pub(in crate::bots) fn read_again(app: &mut App, part: BotPanelPart) {
    app.bots_ui.side_panel.overview.failed.remove(&part);
    super::load(app);
}

/// Reads the steps of the conversation again when it moved on, while they are on screen.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    if !app.bots_ui.panel_open || !matches!(shown_view(app), "activity" | "computer") {
        return false;
    }
    let on_computer = shown_view(app) == "computer";
    // The mark of a computer that is starting moves, and beside its screen the one of what the Bot does.
    let works = app.bots_ui.computer_tab.computer.as_ref().is_some_and(|computer| match computer.state {
        BotComputerRunState::Starting | BotComputerRunState::WaitingForSlot => true,
        BotComputerRunState::Stopping => on_computer,
        BotComputerRunState::Running => on_computer && computer.activity.is_some(),
        _ => false,
    });
    let moves = works && super::chat_open(app) && !kit(app).2.reduced;
    if moves {
        tx.wake_after(MARK_FRAME);
    }
    if on_computer {
        return moves;
    }
    let bots = &mut app.bots_ui;
    let overview = &mut bots.side_panel.overview;
    let shown = bots.chat_pane.snapshot();
    let now = shown.map(|shown| (shown.epoch.clone(), shown.seq));
    if overview.replies_of == now {
        return moves;
    }
    overview.replies =
        shown.map(|shown| bot_activity_log(&shown.entries, shown.state.is_running())).unwrap_or_default();
    overview.replies_of = now;
    true
}

/// The clock on the person's wall, in milliseconds.
pub(super) fn to_local(ms: i64) -> i64 {
    let zone = aiden_schedule::tz::system_timezone();
    let offset = aiden_schedule::tz::utc_offset_secs(&zone, ms.div_euclid(1_000)).unwrap_or(0);
    ms + i64::from(offset) * 1_000
}

/// How much the Bot remembers, once that was read.
pub(super) fn memory_words(s: &App) -> Option<String> {
    let bots = &s.bots_ui;
    let memory = &bots.memory_page.view;
    bots.side_panel
        .overview
        .memory_read
        .then(|| bot_memory_value(memory.readable, memory.user.entries.len() + memory.memory.entries.len()))
}

fn open_items(s: &App) -> usize {
    let items = &s.bots_ui.open_work_page.snapshot.items;
    items.iter().filter(|item| matches!(item.state.as_str(), "open" | "waiting")).count()
}

/// The count on Settings' "Open work" row (`BotOpenWorkRow`).
pub(super) fn open_work_count(s: &App) -> String {
    if s.bots_ui.open_work_page.error.is_some() {
        "Unavailable".to_owned()
    } else if s.bots_ui.side_panel.overview.open_work_read {
        open_items(s).to_string()
    } else {
        "Loading…".to_owned()
    }
}

pub(super) fn view(s: &App, p: &Pal, t: &Type) -> El {
    let bots = &s.bots_ui;
    let overview = &bots.side_panel.overview;
    let bot = bots.sidebar.bots_data.iter().flatten().find(|bot| Some(&bot.id) == bots.active_bot_id.as_ref());
    let avatar = bot.map_or_else(el, |bot| {
        let props =
            BotAvatarProps::new(bot.avatar.clone(), bot.name.clone()).bot_id(bot.id.clone()).size(BotAvatarSize::Small);
        bot_avatar(&props, p)
    });
    let wake_ups = super::routines::wake_ups(s);
    let routines = super::routines::loaded(s, &wake_ups);
    let activity = if overview.replies_of.is_some() {
        BotOverviewActivity::Ready(&overview.replies)
    } else if bots.chat_pane.live_failed.is_some() {
        BotOverviewActivity::Failed
    } else {
        BotOverviewActivity::Loading
    };
    let open_work = &bots.open_work_page;
    let props = BotOverviewProps {
        bot_id: bots.active_bot_id.as_deref().unwrap_or_default(),
        bot_name: &bots.chat_pane.bot_name,
        routines,
        suggested_hidden: overview.suggested_hidden,
        computer: bots.computer_tab.computer.as_ref().filter(|_| bots.computer_section.supported),
        avatar,
        browser_shown: bots.browser_tab.browser_shown(),
        memory: memory_words(s),
        open_work: overview.open_work_read.then(|| match open_work.error {
            Some(_) => "Unavailable".to_owned(),
            None => bot_open_work_value(open_items(s)),
        }),
        instructions: bots
            .cached_bots
            .iter()
            .find(|bot| Some(&bot.id) == bots.active_bot_id.as_ref())
            .map_or("", |bot| bot.instructions.as_str()),
        activity,
        show_all_activity: overview.show_all,
        now: s.now(),
        to_local: &to_local,
        reduced_motion: kit(s).2.reduced,
        clock: s.now() as f64 / 1_000.0,
    };
    bot_panel_overview(props, Rc::new(act), p, t)
}

fn act(app: &mut App, action: BotOverviewAction) {
    match action {
        BotOverviewAction::OpenRoutines => super::open(app, "routines"),
        BotOverviewAction::AddRoutine => ui::handle_bot_routines_action(app, BotRoutinesAction::OpenAdd),
        BotOverviewAction::CreateSuggested => {
            ui::handle_bot_routines_action(app, BotRoutinesAction::OpenDailyCheckIn);
        }
        BotOverviewAction::HideSuggested => {
            app.bots_ui.side_panel.overview.suggested_hidden = true;
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                crate::ui_state::persist(app, &format!("{SUGGESTED_HIDDEN_KEY_PREFIX}{bot_id}"), "true");
            }
        }
        BotOverviewAction::RetryRoutines => {
            app.bots_ui.routines_load_error = false;
            app.bots_ui.side_panel.overview.routines_read = false;
            super::load(app);
        }
        BotOverviewAction::EditRoutine(id) => {
            ui::handle_bot_routines_action(app, BotRoutinesAction::OpenEdit(id));
        }
        BotOverviewAction::ToggleRoutine { id, enabled } => {
            ui::handle_bot_routines_action(app, BotRoutinesAction::ToggleEnabled { id, enabled });
        }
        BotOverviewAction::CancelWakeUp(id) => ui::cancel_wake_up(app, id),
        BotOverviewAction::OpenComputer => super::open(app, "computer"),
        BotOverviewAction::OpenBrowser => super::open(app, "browser"),
        BotOverviewAction::OpenMemory => super::open(app, "memory"),
        BotOverviewAction::OpenOpenWork => super::open(app, "open_work"),
        BotOverviewAction::OpenInstructions => {
            ui::open_bot_settings_panel(app);
            super::super::instructions::open(app);
        }
        BotOverviewAction::RetryActivity => ui::handle_bot_pane_action(app, BotChatPaneAction::Reload),
        BotOverviewAction::ShowAllActivity(all) => app.bots_ui.side_panel.overview.show_all = all,
    }
    app.sync();
}
