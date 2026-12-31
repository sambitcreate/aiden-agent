//! The Bot panel beside or over the Bot's chat (`renderer/main/bots/bot-workbench.tsx` and
//! `bot-panel-context.tsx`): which view shows, how it opens, closes and comes back, and where the
//! keyboard goes.
//!
//! Activity, Library and Settings are the panel's three views. Everything else opens from one of
//! them under a Back button. What the learning page, open work and the approved pairs are pages or
//! a dialog for in Electron opens here the same way.

pub(crate) mod browser;
mod library;
pub(crate) mod memory;
mod overview;
mod routines;
mod settings;
mod views;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_feature_bots::bot_panel::header::{
    BACK_KEY, BotPanelHeaderAction, BotPanelHeaderProps, BotPanelHeaderView, BotPanelRename, NAME_INPUT_KEY, NAME_KEY,
    bot_panel_header, tab_key,
};
use aiden_feature_bots::bot_panel::{
    BOT_PANEL_OPEN_KEY, BOT_PANEL_TAB_KEY, BOT_PANEL_TOGGLE_KEY, BotPanelTab, bot_panel_sub_view_title,
};
use aiden_feature_bots::bot_profile_photo::bot_profile_photo_panel;
use aiden_feature_bots_pages::browser_tab::BotPanelTab as LiveTab;
use aiden_feature_bots_pages::chat_pane::BotChatPaneAction;
use aiden_feature_bots_pages::chat_pane_view::bot_panel_handoff;
use aiden_feature_bots_pages::panel_overview::SUGGESTED_HIDDEN_KEY_PREFIX;
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::{Pal, Type};
use rune::{Anim, El, ScrollSpec, Transition, Tx, col, el, row};

pub use self::library::BotFilesRead;
pub(super) use self::library::land as land_files;
pub(super) use self::overview::{landed, read_again};
pub(super) use self::routines::pick_model;
use super::panel::BotPanelPart;
use super::ui;
use crate::app::App;
use crate::environment_ui::PanelLayout;
use crate::hosts::kit;

/// The panel, as the keyboard and a screen reader know it (`BOT_PANEL_ID`).
pub const PANEL_KEY: &str = "bot-side-panel";
/// The room the panel takes beside the chat.
pub const PANEL_ROOM_KEY: &str = "bot-side-panel-room";

/// What the panel keeps besides which view shows.
#[derive(Default)]
pub struct BotSidePanel {
    pub library: library::Library,
    pub rename: BotPanelRename,
    overview: overview::Overview,
    /// When each part on screen was read or changed last (`DesktopBots::report_panel`).
    landed: HashMap<BotPanelPart, u64>,
    /// The parts changed since they were read last: they take no other change until then.
    changed: HashSet<BotPanelPart>,
    /// The view Back returns to.
    last_primary: Option<BotPanelTab>,
    /// The person opened the panel or a view: the keyboard goes there.
    focus: bool,
    /// Where the keyboard was when the person opened the panel.
    opened_from: Option<String>,
    /// The Bot and view last read.
    read: Option<(String, String)>,
    /// The Bot's browser was here since its chat opened, so closing its last tab leaves the view.
    browser_seen: bool,
    /// The Bot's browser as last shown here.
    browser_revision: Option<u64>,
    /// The person chose Computer before the computer was read: it starts once it is.
    start_computer: bool,
    /// The Bot's work was running at the last look.
    was_running: bool,
    /// What is saved for the next launch.
    saved: Option<(bool, &'static str)>,
}

impl BotSidePanel {
    /// Another Bot's chat opened: nothing of the last one's stays.
    pub(super) fn follow_bot(&mut self, bot_id: &str, bot_name: &str, saved: &aiden_json::Object) {
        self.library = library::Library::of(bot_id, bot_name);
        self.rename.cancel();
        let hidden = saved.get(&format!("{SUGGESTED_HIDDEN_KEY_PREFIX}{bot_id}")).and_then(aiden_json::Value::as_str);
        self.overview = overview::Overview::of(hidden == Some("true"));
        self.read = None;
        self.changed.clear();
        self.browser_revision = None;
        self.browser_seen = false;
        self.start_computer = false;
        self.was_running = false;
    }

    /// Whether what happened to `part` at `at` is news. What was read before it is not any more.
    pub(super) fn advance(&mut self, part: BotPanelPart, at: u64) -> bool {
        let last = self.landed.entry(part).or_default();
        let news = at > *last;
        *last = at.max(*last);
        news
    }

    /// A change of `part` was answered: what is on screen has the revision from before it.
    pub(super) fn part_changed(&mut self, part: BotPanelPart) {
        self.changed.insert(part);
    }

    /// `part` is on screen as it is now. Whether a change was waiting for that.
    pub(super) fn part_read(&mut self, part: BotPanelPart) -> bool {
        self.changed.remove(&part)
    }

    /// Whether `part` waits to be read after a change.
    pub(super) fn awaits(&self, part: BotPanelPart) -> bool {
        self.changed.contains(&part)
    }
}

/// The saved open state and view of the last launch, as this app names its views.
pub(super) fn restore(saved: &aiden_json::Object) -> (bool, String) {
    let get = |key: &str| saved.get(key).and_then(aiden_json::Value::as_str);
    let tab = get(BOT_PANEL_TAB_KEY).and_then(BotPanelTab::parse).unwrap_or(BotPanelTab::Activity);
    (get(BOT_PANEL_OPEN_KEY) == Some("true"), view_id(tab).to_owned())
}

/// The app's name for one of Electron's views.
const fn view_id(tab: BotPanelTab) -> &'static str {
    match tab {
        BotPanelTab::Advanced => "settings",
        tab => tab.as_str(),
    }
}

/// The view under the app's name; none for the views only this app has.
fn view_of(id: &str) -> Option<BotPanelTab> {
    if id == "settings" { Some(BotPanelTab::Advanced) } else { BotPanelTab::parse(id) }
}

fn primary(id: &str) -> Option<BotPanelTab> {
    view_of(id).filter(|tab| bot_panel_sub_view_title(*tab).is_none())
}

/// What the Back bar calls a view.
fn sub_view_title(id: &str) -> Option<&'static str> {
    match id {
        "learning" => Some("What I’ve learned"),
        "open_work" => Some("Open work"),
        id => view_of(id).and_then(bot_panel_sub_view_title),
    }
}

/// The page under the view: Bot messaging is a dialog over Settings (`bot-peers.tsx:247`).
fn page_of(id: &str) -> &str {
    if id == "peers" { "settings" } else { id }
}

/// When the person's day began, in milliseconds since the epoch.
fn start_of_today(app: &App) -> f64 {
    let zone = aiden_schedule::tz::system_timezone();
    let now = app.now();
    aiden_schedule::tz::to_local_datetime(&zone, now.div_euclid(1_000))
        .and_then(|local| aiden_schedule::tz::from_local_datetime(&zone, local.date().midnight()))
        .map_or(now, |secs| secs * 1_000) as f64
}

#[cfg(test)]
pub(super) use overview::mark_read;

/// Whether the Bot chat on screen is the panel's Bot.
pub(crate) fn chat_open(app: &App) -> bool {
    super::chat_sync::open_chat(app).is_some()
}

/// The view on screen: a browser or computer the Bot no longer has gives way to Activity.
pub(super) fn shown_view(app: &App) -> &str {
    let ui = &app.bots_ui;
    let gone = match ui.panel_tab.as_str() {
        "browser" => !ui.side_panel.browser_seen && ui.browser_tab.tabs.is_empty(),
        "computer" => {
            ui.computer_tab.computer.is_none()
                && (ui.computer_section.status.is_some()
                    || ui.computer_section.status_error
                    || !ui.computer_section.supported)
        }
        _ => false,
    };
    if gone { "activity" } else { &ui.panel_tab }
}

/// Whether a dialog or a menu is open in what the panel shows now. A question left behind in another
/// view is not on screen and does not count.
pub(super) fn layer_open(app: &App) -> bool {
    let bots = &app.bots_ui;
    if !bots.panel_open || !chat_open(app) {
        return false;
    }
    let id = shown_view(app);
    let computer = &bots.computer_section;
    let in_view = match id {
        "activity" => bots.routine_editor.is_some(),
        "settings" => {
            bots.quiet_hours_open
                || bots.advanced.tools.picking
                || bots.model_picker.open
                || computer.confirm.is_some()
                || computer.picker_open
        }
        // The Bot's own page has the app's browser bar (`browser.rs`).
        "browser" => app.bot_browser_workspace().is_some() && app.browser.ui.layer_open(),
        "computer" => bots.computer_tab.computer.is_none() && (computer.confirm.is_some() || computer.picker_open),
        "routines" => bots.routine_editor.is_some() || bots.connector_watches.confirm_remove_id.is_some(),
        "memory" => bots.memory_page.edit_dialog.is_some() || bots.memory_page.confirm_forget_all,
        "open_work" => bots.open_work_page.evidence.is_some(),
        // The whole view is main's "Bot messaging" dialog (`bot-peers.tsx`).
        "peers" => true,
        _ => false,
    };
    in_view
        || bots.panel_select.any_open()
        || bots.routine_model_dialog.is_some()
        || (primary(id).is_some() && bots.photo_ui.look_open)
}

/// The person asks for a view: the panel opens on it and the keyboard follows. Choosing Computer
/// from another view starts a stopped computer (`handleSelectTab`).
pub(super) fn open(app: &mut App, id: &str) {
    if !app.bots_ui.panel_open {
        app.bots_ui.side_panel.opened_from = None;
    }
    let from_elsewhere = app.bots_ui.panel_tab != "computer";
    // Where the person sets one up when the Bot has none.
    let no_computer = id == "computer"
        && app.bots_ui.computer_tab.computer.is_none()
        && (app.bots_ui.computer_section.status.is_some() || !app.bots_ui.computer_section.supported);
    if id == "browser" {
        app.bots_ui.side_panel.browser_seen = true;
    }
    // A dialog takes the keyboard itself.
    app.bots_ui.side_panel.focus = id != "peers";
    show(app, if no_computer { "settings" } else { id });
    if id == "computer" && from_elsewhere && !no_computer {
        app.bots_ui.side_panel.start_computer = true;
        start_chosen_computer(app);
    }
}

/// The Bot, a phone or the floating screen puts a view here: the keyboard stays where it is, and
/// nothing starts.
pub(super) fn reveal(app: &mut App, id: &str) {
    show(app, id);
}

/// A tab a Bot opened to show brings the Browser view forward in that Bot's open chat (`onShow`,
/// `bot-browser-tab.tsx:89-91`). Returns whether the tab was a Bot's.
pub(crate) fn browser_tab_shown(app: &mut App, workspace_id: &str, tab_id: &str) -> bool {
    let Some(bot_id) = aiden_browser::bot_workspaces::bot_id_for_browser_workspace(workspace_id) else { return false };
    if chat_open(app) && app.bots_ui.active_bot_id.as_ref() == Some(&bot_id) {
        let state = app.services.bots.runtime.browser.get_state(workspace_id);
        ui::apply_browser_state(app, &state);
        app.bots_ui.browser_tab.on_browser_show(workspace_id, tab_id);
        app.bots_ui.side_panel.browser_seen = true;
        reveal(app, "browser");
    }
    true
}

fn show(app: &mut App, id: &str) {
    let ui = &mut app.bots_ui;
    ui.side_panel.start_computer = false;
    ui.panel_open = true;
    if ui.panel_tab != id {
        ui.side_panel.rename.cancel();
        ui.panel_select.close();
        ui.panel_tab = id.to_owned();
    }
    // Only a tab the Bot or a sign-in opens from here on brings the Browser view back.
    ui.browser_tab.active_tab = if id == "browser" { LiveTab::Browser } else { LiveTab::Activity };
    ui.browser_tab.panel_open = id == "browser";
    if id == "computer" {
        ui.computer_tab.panel_open = true;
        ui.computer_tab.active_tab = LiveTab::Computer;
        ui.computer_tab.saved_tab = LiveTab::Computer;
    } else {
        ui.computer_tab.back_to_activity();
    }
    load(app);
}

/// Starts the computer the person chose, once it is known to be stopped. Never while Set up is off:
/// then no computer starts for anybody.
pub(super) fn start_chosen_computer(app: &mut App) {
    use aiden_bot_computers::shared::{BotComputerSetupState, BotComputerUnsupportedReason};
    let ui = &mut app.bots_ui;
    if !ui.side_panel.start_computer || ui.computer_tab.computer.is_none() {
        return;
    }
    ui.side_panel.start_computer = false;
    let off = BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff };
    if ui.panel_tab != "computer" || ui.computer_section.status.as_ref().is_some_and(|status| status.setup == off) {
        return;
    }
    ui.computer_tab.open_from_activity();
    super::computer_screen::drain_starts(app);
}

/// Reads what the view on screen shows.
pub(super) fn load(app: &mut App) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let id = shown_view(app).to_owned();
    let page = page_of(&id);
    if page == "settings" {
        ui::load_settings_view(app);
    }
    ui::load_bot_panel(app, page);
    if page != id {
        ui::load_bot_panel(app, &id);
    }
    app.bots_ui.side_panel.read = Some((bot_id, id));
}

fn sync_editor_fields(app: &mut App) -> &mut aiden_feature_bots_pages::routines::RoutineEditorEdits {
    &mut app.bots_ui.routine_editor_edits
}

/// Opens a file of the open Bot in the Library.
pub(super) fn open_file(app: &mut App, path: &str) {
    app.bots_ui.side_panel.library.state.open_file(path);
    open(app, "files");
    // The file's name takes the keyboard, not the Library's tab.
    app.bots_ui.side_panel.focus = false;
}

fn focus_key(id: &str) -> String {
    primary(page_of(id)).map_or_else(|| BACK_KEY.to_owned(), tab_key)
}

/// Where the keyboard enters the open panel: its selected view, or the way back out of a focused one.
pub(crate) fn entry_key(app: &App) -> String {
    focus_key(shown_view(app))
}

/// `handleBackFromSubView`.
fn back(app: &mut App, tx: &mut Tx) {
    let tab = app.bots_ui.side_panel.last_primary.unwrap_or(BotPanelTab::Activity);
    select(app, tab, tx);
}

fn select(app: &mut App, tab: BotPanelTab, tx: &mut Tx) {
    show(app, view_id(tab));
    app.bots_ui.side_panel.focus = false;
    tx.focus_when_shown(tab_key(tab), false);
}

/// `environment.toggle` on a Bot's chat, and the button in its header.
pub(crate) fn toggle(app: &mut App, tx: &mut Tx) {
    if app.bots_ui.panel_open {
        close(app, tx);
    } else {
        let id = shown_view(app).to_owned();
        app.bots_ui.side_panel.focus = true;
        app.bots_ui.side_panel.opened_from = tx.focused().map(str::to_owned);
        show(app, &id);
    }
    app.sync();
}

/// Closes the panel. The keyboard goes back only when it was inside.
pub(super) fn close(app: &mut App, tx: &mut Tx) {
    let inside = tx.focus_within(PANEL_KEY);
    let ui = &mut app.bots_ui;
    ui.panel_open = false;
    ui.browser_tab.panel_open = false;
    ui.browser_tab.active_tab = LiveTab::Activity;
    ui.side_panel.rename.cancel();
    ui.side_panel.focus = false;
    ui.side_panel.start_computer = false;
    // Opening it again reads everything again.
    ui.side_panel.read = None;
    let from = ui.side_panel.opened_from.take();
    if inside {
        tx.focus(from.unwrap_or_else(|| BOT_PANEL_TOGGLE_KEY.to_owned()), false);
    }
    app.sync();
}

/// Escape closes the panel from inside it.
pub(crate) fn handle_escape(app: &mut App, tx: &mut Tx) -> bool {
    if !app.bots_ui.panel_open || !chat_open(app) || !tx.focus_within(PANEL_KEY) {
        return false;
    }
    close(app, tx);
    true
}

/// Keeps the panel level with the page: reads a view that opened with its Bot, moves the keyboard to
/// what the person opened, and saves what shows for the next launch.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let mut changed = follow_browser(app) | overview::poll(app, tx);
    follow_changes(app);
    let id = shown_view(app).to_owned();
    let open = app.bots_ui.panel_open && chat_open(app);
    if !open && page_of(&id) == "settings" {
        // The person may be connecting an app or a model for this Bot elsewhere.
        app.bots_ui.side_panel.read = None;
    }
    if open && app.services.bots.can_run() {
        let read = app.bots_ui.side_panel.read.as_ref();
        let level = read.is_some_and(|(bot, tab)| app.bots_ui.active_bot_id.as_ref() == Some(bot) && *tab == id);
        if !level {
            load(app);
            changed = true;
        }
    }
    if let Some(tab) = primary(&id) {
        app.bots_ui.side_panel.last_primary = Some(tab);
    }
    // A turn that ended may have written files.
    let running = app.bots_ui.chat_pause.session_state.is_running();
    if std::mem::replace(&mut app.bots_ui.side_panel.was_running, running) && !running {
        let bot_id = app.bots_ui.chat_pane.bot_id.clone();
        app.bots_ui.side_panel.library.state.on_bot_changed(&bot_id, true);
    }
    if open && std::mem::take(&mut app.bots_ui.side_panel.focus) {
        if app.bots_ui.side_panel.opened_from.is_none() && !tx.focus_within(PANEL_KEY) {
            app.bots_ui.side_panel.opened_from = tx.focused().map(str::to_owned);
        }
        tx.focus_when_shown(focus_key(&id), false);
    }
    changed |= library::poll(app, open && id == "files", tx);
    changed |= memory::poll(app, chat_open(app), tx);
    save(app);
    changed
}

/// Reads again what the view on screen shows of a store that changed, whoever changed it.
fn follow_changes(app: &mut App) {
    let saved = app.services.bots.runtime.panel_changes.take_settings();
    let ui = &app.bots_ui;
    let read = ui.side_panel.read.as_ref().filter(|(_, view)| page_of(view) == "settings");
    if let Some((bot, _)) = read.filter(|_| ui.panel_open && page_of(shown_view(app)) == "settings") {
        if saved.contains(bot) {
            ui::load_bot_settings(app);
        } else {
            super::tool_access::follow(app);
        }
    }
    let changes = app.services.bots.runtime.panel_changes.take();
    if changes.is_empty() || !app.bots_ui.panel_open {
        // Opening the panel reads its view again.
        return;
    }
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let id = shown_view(app);
    let shown = [BotPanelPart::of_tab(page_of(id)), BotPanelPart::of_tab(id)].concat();
    let page = &app.bots_ui.memory_page;
    let parts: Vec<BotPanelPart> = changes
        .into_iter()
        .filter(|((bot, part), revision)| {
            *bot == bot_id
                && shown.contains(part)
                && revision.as_deref().is_none_or(|revision| page.should_reload_on_push(bot, revision))
        })
        .map(|((_, part), _)| part)
        .collect();
    if !parts.is_empty() {
        app.services.bots.load_panel_async(&bot_id, &parts);
    }
}

/// Shows the Bot's browser as it is now: a tab the Bot opened, one held for a sign-in, or none.
fn follow_browser(app: &mut App) -> bool {
    if !chat_open(app) {
        return false;
    }
    let mut workspace = app.bots_ui.browser_tab.workspace_id.clone();
    if aiden_browser::bot_workspaces::bot_id_for_browser_workspace(&workspace).is_none() {
        // The chat opens before anything asked where this Bot's browser is.
        let bot_id = &app.bots_ui.chat_pane.bot_id;
        workspace = aiden_browser::bot_workspaces::browser_workspaces_of_bot(bot_id).pop().unwrap_or(workspace);
    }
    let state = app.services.bots.runtime.browser.get_state(&workspace);
    let before = app.bots_ui.side_panel.browser_revision.replace(state.revision);
    // Revision 0 is a browser nothing has used yet.
    let changed = before != Some(state.revision) && state.revision != 0;
    if changed {
        ui::apply_browser_state(app, &state);
        reveal_browser(app);
    }
    changed
}

/// The open Bot's browser workspace, while its panel shows the Browser view.
pub(crate) fn shown_browser(app: &App) -> Option<&str> {
    let ui = &app.bots_ui;
    let workspace = ui.browser_tab.workspace_id.as_str();
    let on_screen = ui.panel_open && shown_view(app) == "browser" && chat_open(app);
    (on_screen && aiden_browser::bot_workspaces::bot_id_for_browser_workspace(workspace).is_some()).then_some(workspace)
}

/// Shows the Browser view once for a tab held for the person, and remembers that the Bot has one.
pub(super) fn reveal_browser(app: &mut App) {
    let bots = &mut app.bots_ui;
    bots.side_panel.browser_seen |= !bots.browser_tab.tabs.is_empty();
    let asked = bots.browser_tab.active_tab == LiveTab::Browser;
    if asked && (!bots.panel_open || bots.panel_tab != "browser") {
        reveal(app, "browser");
    }
}

fn save(app: &mut App) {
    let ui = &app.bots_ui;
    // A view only this app has opens Settings next time, where its row is.
    let tab = view_of(&ui.panel_tab).unwrap_or(BotPanelTab::Advanced).as_str();
    let now = (ui.panel_open, tab);
    let before = ui.side_panel.saved;
    if before == Some(now) {
        return;
    }
    app.bots_ui.side_panel.saved = Some(now);
    if before.is_none() {
        // The first look only learns what was restored.
        return;
    }
    crate::ui_state::persist(app, BOT_PANEL_OPEN_KEY, if now.0 { "true" } else { "false" });
    crate::ui_state::persist(app, BOT_PANEL_TAB_KEY, tab);
}

fn header_action(app: &mut App, tx: &mut Tx, action: BotPanelHeaderAction) {
    let settings = app.bots_ui.panel_tab == "settings";
    match action {
        BotPanelHeaderAction::Close => return close(app, tx),
        BotPanelHeaderAction::Back => back(app, tx),
        BotPanelHeaderAction::SelectTab(tab) => select(app, tab, tx),
        BotPanelHeaderAction::ToggleLibrarySearch => {
            app.bots_ui.side_panel.library.state.toggle_search();
            library::settle_focus(app, tx);
        }
        BotPanelHeaderAction::StartRename => {
            let saved = &app.bots_ui.advanced;
            let name = if settings { saved.display_name() } else { &app.bots_ui.chat_pane.bot_name }.to_owned();
            app.bots_ui.side_panel.rename.start(&name);
            tx.focus_when_shown(NAME_INPUT_KEY, false);
        }
        // Settings' Save bar follows the name as it is typed.
        BotPanelHeaderAction::EditName => {
            if settings {
                let typed = app.bots_ui.side_panel.rename.edit.text.clone();
                let state = &mut app.bots_ui.advanced;
                state.draft.name = (typed.trim() != state.saved_name).then_some(typed);
            }
        }
        BotPanelHeaderAction::CommitRename { refocus } => {
            let saved = app.bots_ui.chat_pane.bot_name.clone();
            if settings {
                app.bots_ui.side_panel.rename.cancel();
            } else if let Some(name) = app.bots_ui.side_panel.rename.commit(&saved) {
                // A name typed in Settings and not saved gives way to this one (`onDraftNameRevert`).
                let settings = &mut app.bots_ui;
                settings.advanced.draft.name = None;
                settings.advanced_edits.sync(&settings.advanced);
                if let Err(error) = ui::update_open_bot(app, |input| input.name = name) {
                    app.toast_error_now(&error, None);
                }
            }
            if refocus {
                tx.focus_when_shown(NAME_KEY, false);
            }
        }
        BotPanelHeaderAction::CancelRename => {
            if settings {
                app.bots_ui.advanced.draft.name = None;
            }
            app.bots_ui.side_panel.rename.cancel();
            tx.focus_when_shown(NAME_KEY, false);
        }
    }
    app.sync();
}

/// The panel button in the chat's header (`data-bot-panel-toggle`).
pub(super) fn toggle_button(s: &App, p: &Pal, t: &Type) -> El {
    let open = s.bots_ui.panel_open;
    let (shown, read) = shortcut(s);
    let button = Button::<App>::new(BOT_PANEL_TOGGLE_KEY, "")
        .aria_label(if open { "Hide panel" } else { "Show panel" })
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(if open { &lucide::PANEL_RIGHT_CLOSE } else { &lucide::PANEL_RIGHT_OPEN })
        .icon_only()
        .pressed(open)
        .on_press(|app: &mut App, tx| toggle(app, tx))
        .build(p, t)
        .help(if shown.is_empty() { "Toggle panel".to_owned() } else { format!("Toggle panel ({shown})") });
    match read {
        Some(read) => button.shortcut_hint(read),
        None => button,
    }
}

/// The panel's shortcut as this computer writes it, and as a screen reader reads it.
fn shortcut(s: &App) -> (String, Option<String>) {
    let bound = s.bindings().get(aiden_keymap::CommandId::EnvironmentToggle);
    let keyboard = aiden_keymap::accelerator::KeyboardPlatform::from_host(s.env.platform);
    (
        aiden_keymap::accelerator::pretty_accelerator_for_platform(bound, keyboard),
        aiden_keymap::accelerator::aria_key_shortcut_for_platform(bound, keyboard),
    )
}

/// The room the open panel takes beside the chat, and the panel over it (`bot-workbench.tsx:366-382`).
pub(super) fn beside(s: &App, chat: El, p: &Pal, t: &Type) -> El {
    let open = s.bots_ui.panel_open;
    let layout = ui::bot_panel_layout(s);
    let m = kit(s).2;
    let moves = if s.bots_ui.panel_width.resizing { Anim::INSTANT } else { m.small() };
    let room = el()
        .key(PANEL_ROOM_KEY)
        .w(if open && layout.inline { layout.width } else { 0.0 })
        .h_full()
        .frame_motion(moves)
        .a11y_hidden();
    let split = chat.clip_rounded(0.0).child(room);
    if !open {
        return split;
    }
    let panel = view(s, layout, p, t);
    split.child(if m.reduced {
        popup_motion(panel, PopupMotion::None, &m)
    } else {
        // It comes in from the side it stands on (`workbench-panel.tsx:466-476`).
        let away = if layout.inline { layout.width } else { layout.width + aiden_shell::workbench::FLOATING_EDGE };
        panel
            .transition(Transition::offset(away, 0.0).combined(Transition::opacity()))
            .transition_motion(m.large(), m.large())
    })
}

/// "Use recommended": the first model that is set up, with one for photos when it reads text only.
pub(super) fn use_recommended_model(app: &mut App) {
    let best = settings::recommended(app);
    super::tool_access::pick_models(app, best);
}

/// Picks the open Bot's model, or its model for photos (`bot-advanced.tsx:221-250`): a model that reads
/// images needs none for photos, and one that reads text only gets one.
pub(super) fn choose_model(app: &mut App, photos: bool, provider_id: &str, model_id: &str) {
    let chosen = settings::chosen(app, photos, provider_id, model_id);
    super::tool_access::pick_models(app, chosen);
}

/// The dialogs of the view on screen, over the whole window.
pub(super) fn dialogs(s: &App) -> Vec<El> {
    if !s.bots_ui.panel_open || !chat_open(s) {
        return Vec::new();
    }
    let mut dialogs = routines::dialogs(s);
    let id = shown_view(s);
    if page_of(id) == "settings" {
        dialogs.extend(settings::dialogs(s));
    }
    dialogs.extend(views::dialogs(s, id));
    dialogs
}

/// The open panel.
fn view(s: &App, layout: PanelLayout, p: &Pal, t: &Type) -> El {
    let bots = &s.bots_ui;
    let id = page_of(shown_view(s));
    let primary_tab = primary(id);
    let header_view = match primary_tab {
        Some(tab) => BotPanelHeaderView::Hero(tab),
        None => BotPanelHeaderView::SubView(sub_view_title(id).unwrap_or("Bot panel")),
    };
    let look = aiden_feature_bots::Look { p: *p, t: *t, m: kit(s).2 };
    let name = bots.chat_pane.bot_name.as_str();
    let shown = shortcut(s).0;
    let header = bot_panel_header::<App>(
        BotPanelHeaderProps {
            view: header_view,
            bot_name: (!name.is_empty()).then_some(name),
            settings_name: bots.advanced.draft.name.as_deref().filter(|_| id == "settings"),
            look: el().key("bot-look-section").child(bot_profile_photo_panel::<App>(s, &look)),
            name_limit: aiden_bots::types::BOT_NAME_CHARS,
            rename: &bots.side_panel.rename,
            access: |app: &mut App| &mut app.bots_ui.side_panel.rename,
            search_pressed: bots.side_panel.library.state.search_pressed(),
            shortcut: (!shown.is_empty()).then_some(shown),
            // Floating, the panel stays clear of the window's own buttons.
            trailing_clearance: if layout.inline {
                aiden_shell::look::window_controls_inset(s.window_chrome, s.shell_cores.window.full_screen)
            } else {
                0.0
            },
        },
        Rc::new(header_action),
        p,
        t,
    );
    // The browser's page and the computer's screen take the whole area.
    let whole = matches!(id, "browser" | "computer");
    let mut body = col().key("bot-panel-body").grow(1.0).min_h(0.0).w_full().min_w(0.0);
    body = match primary_tab {
        Some(tab) => body.role("tabpanel").label(tab.label()),
        None => body.role("region").label(sub_view_title(id).unwrap_or_default()),
    };
    if !whole {
        body = body.px(16.0).pt(8.0).pb(20.0).gap(8.0).scroll(ScrollSpec { stick_bottom: false });
    }
    if id == "activity" {
        // The view's scroller takes a tab stop to scroll by keyboard.
        body = body.focusable(true).no_focus_ring();
    }
    body = match id {
        "activity" => body.child(overview::view(s, p, t)),
        "files" => body.child(library::view(s, p, t)),
        id => views::view(s, id, body, p, t),
    };

    let mut panel_body = col().grow(1.0).min_w(0.0).h_full().min_h(0.0).child(header);
    // Floating, the panel covers the hand-off card above the composer; it carries the card's
    // buttons instead (`BotPanelHandoff`).
    if !layout.inline && bots.chat_pane.handoff().is_some() {
        panel_body = panel_body.child(col().px(12.0).py(8.0).child(bot_panel_handoff::<App>(
            &bots.chat_pane,
            Rc::new(|app: &mut App, action: BotChatPaneAction| ui::handle_bot_pane_action(app, action)),
            p,
            t,
        )));
    }
    panel_body = panel_body.child(body);
    if id == "settings" {
        panel_body = panel_body.children(settings::save_bar(s, p, t));
    }
    let mut resize = aiden_shell::resize::ResizeOptions::new(layout.width, layout.min, layout.max);
    resize.collapsible = true;
    resize.disabled = layout.max <= layout.min;
    let divider = aiden_shell::workbench::workbench_divider::<App>(
        ui::BOT_PANEL_RESIZE_KEY,
        "Resize Bot panel",
        resize,
        |app: &mut App| &mut app.bots_ui.panel_resize_drag,
        Rc::new(|app: &mut App, event: aiden_shell::resize::ResizeEvent, tx: &mut Tx| match event {
            aiden_shell::resize::ResizeEvent::ToggleCollapse => close(app, tx),
            event => ui::apply_bot_panel_resize(app, event),
        }),
        layout.inline,
        p,
    );
    let surface = row().key(PANEL_KEY).role("complementary").label("Bot panel").w(layout.width).min_h(0.0);
    // Too narrow to sit beside the chat, the panel floats over it (`WorkbenchPanel`).
    let surface =
        aiden_shell::workbench::workbench_surface::<App>(surface, divider, panel_body, layout.inline, true, 0.0, p);
    if layout.inline { surface.pin(None, Some(0.0), Some(0.0), Some(0.0)).paint_order(30) } else { surface }
}
