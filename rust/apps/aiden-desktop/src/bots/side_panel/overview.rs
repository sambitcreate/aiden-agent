//! The panel's Activity view on this app's state, and the routine editor over it.

use std::rc::Rc;
use std::time::Duration;

use aiden_bot_computers::shared::BotComputerRunState;
use aiden_feature_bots::bot_avatar::{BotAvatarProps, BotAvatarSize, bot_avatar};
use aiden_feature_bots_pages::activity_log::{BotActivityReply, bot_activity_log};
use aiden_feature_bots_pages::chat_pane::BotChatPaneAction;
use aiden_feature_bots_pages::panel_overview::{
    ADD_ROUTINE_KEY, BotOverviewAction, BotOverviewActivity, BotOverviewProps, BotOverviewRoutines,
    SUGGESTED_HIDDEN_KEY_PREFIX, bot_memory_value, bot_open_work_value, bot_panel_overview,
};
use aiden_feature_bots_pages::routines::{BotRoutinesAction, RoutineEditorChange, bot_routine_editor_parts};
use aiden_feature_bots_pages::wake_ups::BotWakeUpRoutine;
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, el};

use super::super::panel::BotPanelPart;
use super::super::ui;
use super::{shown_view, sync_editor_fields};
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
    replies: Vec<BotActivityReply>,
    /// The conversation `replies` were read from.
    replies_of: Option<(String, u64)>,
}

impl Overview {
    /// Another Bot's overview: nothing is read yet.
    pub(super) fn of(suggested_hidden: bool) -> Self {
        Self { suggested_hidden, ..Self::default() }
    }
}

/// A read of `part` came back, whatever it brought.
pub(in crate::bots) fn landed(app: &mut App, part: BotPanelPart, read: bool) {
    let overview = &mut app.bots_ui.side_panel.overview;
    match part {
        BotPanelPart::Routines => overview.routines_read = true,
        // A failed read leaves the row without a value.
        BotPanelPart::Memory => overview.memory_read = read,
        BotPanelPart::OpenWork => overview.open_work_read = true,
        _ => {}
    }
}

/// Reads the steps of the conversation again when it moved on, while they are on screen.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    if !app.bots_ui.panel_open || shown_view(app) != "activity" {
        return false;
    }
    // The mark of a computer that is starting moves.
    let starting = app.bots_ui.computer_tab.computer.as_ref().is_some_and(|computer| {
        matches!(computer.state, BotComputerRunState::Starting | BotComputerRunState::WaitingForSlot)
    });
    let moves = starting && super::chat_open(app) && !kit(app).2.reduced;
    if moves {
        tx.wake_after(MARK_FRAME);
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
fn to_local(ms: i64) -> i64 {
    let zone = aiden_schedule::tz::system_timezone();
    let offset = aiden_schedule::tz::utc_offset_secs(&zone, ms.div_euclid(1_000)).unwrap_or(0);
    ms + i64::from(offset) * 1_000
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
    let wake_ups: Vec<BotWakeUpRoutine> =
        bots.wake_ups.iter().filter(|wake_up| !bots.cancelled_wake_ups.contains(&wake_up.id)).cloned().collect();
    let routines = if bots.routines_load_error {
        BotOverviewRoutines::Failed
    } else if overview.routines_read {
        BotOverviewRoutines::Ready { routines: &bots.routines, wake_ups: &wake_ups, toggling: &bots.toggling_routines }
    } else {
        BotOverviewRoutines::Loading
    };
    let activity = if overview.replies_of.is_some() {
        BotOverviewActivity::Ready(&overview.replies)
    } else if bots.chat_pane.live_failed.is_some() {
        BotOverviewActivity::Failed
    } else {
        BotOverviewActivity::Loading
    };
    let memory = &bots.memory_page.view;
    let open_work = &bots.open_work_page;
    let open_items =
        open_work.snapshot.items.iter().filter(|item| matches!(item.state.as_str(), "open" | "waiting")).count();
    let props = BotOverviewProps {
        bot_id: bots.active_bot_id.as_deref().unwrap_or_default(),
        bot_name: &bots.chat_pane.bot_name,
        routines,
        suggested_hidden: overview.suggested_hidden,
        computer: bots.computer_tab.computer.as_ref().filter(|_| bots.computer_section.supported),
        avatar,
        browser_shown: bots.browser_tab.browser_shown(),
        memory: overview
            .memory_read
            .then(|| bot_memory_value(memory.readable, memory.user.entries.len() + memory.memory.entries.len())),
        open_work: overview.open_work_read.then(|| match open_work.error {
            Some(_) => "Unavailable".to_owned(),
            None => bot_open_work_value(open_items),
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

/// The routine editor over the overview; the Routines view shows it in place.
pub(in crate::bots) fn routine_dialog(s: &App) -> Option<El> {
    let bots = &s.bots_ui;
    let draft = bots.routine_editor.as_ref()?;
    if !bots.panel_open || !super::chat_open(s) || shown_view(s) != "activity" {
        return None;
    }
    let (p, t, m) = kit(s);
    let (title, fields, footer) = bot_routine_editor_parts::<App>(
        draft,
        &bots.routine_editor_edits,
        sync_editor_fields,
        &(Rc::new(|app: &mut App, action: BotRoutinesAction| ui::handle_bot_routines_action(app, action)) as _),
        Rc::new(|app: &mut App, change: RoutineEditorChange| ui::handle_routine_editor_change(app, change)),
        &p,
        &t,
    );
    let mut state = DialogState::new();
    state.busy = bots.saving.is_some();
    state.opener = Some(match &draft.editing_id {
        Some(id) => format!("bot-overview-routine-open-{id}"),
        None => ADD_ROUTINE_KEY.to_owned(),
    });
    Some(dialog(
        DialogFrame {
            key: "bot-routine-dialog",
            title,
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        fields,
        Some(footer),
        |app: &mut App, _: &mut Tx| ui::handle_bot_routines_action(app, BotRoutinesAction::CancelEditor),
        &m,
        &p,
        &t,
    ))
}
