//! ↑ for sent messages in a Bot's message box, as in every other chat's (`Composer` as
//! `bot-chat-pane.tsx` and `remote-bot-chat-view.tsx` mount it).

use std::rc::Rc;

use aiden_composer_core::history::{
    BotEntry, CLOSED_COMPOSER_HISTORY, HistoryEntry, HistoryMove, HistoryState, composer_history_from_bot_entries,
    dismiss_composer_history, follow_composer_history, open_composer_history, resolve_composer_history_index,
    select_composer_history_entry, step_composer_history_down, step_composer_history_up,
};
use aiden_feature_bots_pages::activity_steps::BotToolResultStatus;
use aiden_feature_bots_pages::chat_pane::BotVoiceInputState;
use aiden_feature_bots_pages::composer_extras::BotComposerExtras;
use aiden_feature_bots_pages::turns::{BotPeerDirection, BotPeerMessageKind, BotTranscriptEntry};
use aiden_feature_composer::{HISTORY_LIST_KEY, HistoryList, history_list_popover, history_option_key};
use rune::{El, Key, KeyEvent, Tx};

use super::ui::{DesktopBotsRoute, parse_bots_route};
use crate::app::App;
use crate::hosts::kit;

/// The message box of a Bot on this computer, and of one on a paired computer.
pub(super) const LOCAL_BOX: &str = "bcp-composer";
pub(super) const REMOTE_BOX: &str = "rb-composer";

/// Sent-message browsing in the Bot composer on screen.
#[derive(Debug, Clone, Default)]
pub struct BotComposerHistory {
    pub(super) state: HistoryState,
    /// The chat it belongs to.
    pub(super) chat: Option<DesktopBotsRoute>,
    composer_width: f32,
    /// Files are dragged over the message box.
    dragged_over: bool,
}

/// The Bot chat on screen, if its composer is a live one.
pub(crate) fn open_box(app: &App) -> Option<DesktopBotsRoute> {
    let route = parse_bots_route(&app.route().path())?;
    let shown = match &route {
        DesktopBotsRoute::Bot { bot_id } => app.bots_ui.chat_pane.bot_id == *bot_id,
        DesktopBotsRoute::RemoteBot { host_id, bot_id } => app
            .bots_ui
            .remote_bot
            .as_ref()
            .is_some_and(|active| active.state.host_id == *host_id && active.state.bot_id == *bot_id),
        DesktopBotsRoute::Home | DesktopBotsRoute::Create => false,
    };
    shown.then_some(route)
}

/// Keeps open history level with the chat: a highlighted message that is gone gives way to the newest
/// one, and the person's draft comes back when browsing can't go on. Returns whether anything changed.
pub(crate) fn poll(app: &mut App) -> bool {
    if !app.bots_ui.composer_history.state.open {
        return false;
    }
    let here = open_box(app);
    if here.is_none() || here != app.bots_ui.composer_history.chat {
        leave(app);
        return true;
    }
    let followed = follow_composer_history(&entries(app), &app.bots_ui.composer_history.state);
    let changed = followed.is_some();
    if let Some(next) = followed {
        apply(app, next, false);
    }
    if app.bots_ui.composer_history.state.open && blocked(app) {
        dismiss(app);
        return true;
    }
    changed
}

/// Closes history and puts the person's draft back.
fn dismiss(app: &mut App) {
    let back = dismiss_composer_history(&app.bots_ui.composer_history.state);
    apply(app, back, false);
}

/// Run before a refused send puts its words back in this computer's Bot box: they join the person's
/// draft, not a message that is only being looked at (`closeHistoryForExternalUpdate`).
pub(super) fn before_give_back(app: &mut App, request_id: &str) {
    let ours = matches!(app.bots_ui.composer_history.chat, Some(DesktopBotsRoute::Bot { .. }));
    if ours && app.bots_ui.chat_pane.pending_sends.iter().any(|send| send.request_id == request_id) {
        close_for_give_back(app);
    }
}

/// [`before_give_back`] for a paired computer's Bot.
pub(super) fn before_remote_give_back(app: &mut App) {
    if matches!(app.bots_ui.composer_history.chat, Some(DesktopBotsRoute::RemoteBot { .. })) {
        close_for_give_back(app);
    }
}

fn close_for_give_back(app: &mut App) {
    let history = &app.bots_ui.composer_history;
    if history.state.open && open_box(app) == history.chat {
        dismiss(app);
    }
}

/// Nothing is browsed while the composer is listening.
fn blocked(app: &App) -> bool {
    match open_box(app) {
        Some(DesktopBotsRoute::Bot { .. }) => app.bots_ui.chat_pane.voice_state != BotVoiceInputState::Idle,
        Some(DesktopBotsRoute::RemoteBot { .. }) => {
            app.bots_ui.remote_bot.as_ref().is_none_or(|active| active.state.voice_state != BotVoiceInputState::Idle)
        }
        _ => true,
    }
}

/// The composer holds nothing at all: no words, no files.
fn empty(app: &App) -> bool {
    match open_box(app) {
        Some(DesktopBotsRoute::Bot { .. }) => {
            app.bots_ui.chat_pane.draft.is_empty() && app.bots_ui.chat_pane.nothing_to_send()
        }
        Some(DesktopBotsRoute::RemoteBot { .. }) => app
            .bots_ui
            .remote_bot
            .as_ref()
            .is_some_and(|active| active.state.draft.is_empty() && active.state.attachments.is_empty()),
        _ => false,
    }
}

fn history_entry(entry: &BotTranscriptEntry) -> BotEntry {
    match entry {
        BotTranscriptEntry::User { id, text, image_count, at } => {
            BotEntry::User { id: id.clone(), text: text.clone(), image_count: *image_count, at: at.map(|at| at as f64) }
        }
        BotTranscriptEntry::Assistant { text, stop_reason, .. } => {
            BotEntry::Assistant { text: text.clone(), stop_reason: stop_reason.clone(), error_message: None }
        }
        BotTranscriptEntry::FailedTurn { error_message, .. } => {
            BotEntry::FailedTurn { error_message: error_message.clone() }
        }
        BotTranscriptEntry::SharedImage { .. } => BotEntry::SharedImage,
        BotTranscriptEntry::File { path, .. } => BotEntry::File { path: path.clone() },
        BotTranscriptEntry::ToolResult { status, .. } => {
            BotEntry::ToolResult { status: (*status == BotToolResultStatus::Stopped).then(|| "stopped".to_owned()) }
        }
        BotTranscriptEntry::Peer { direction, message_kind, .. } => BotEntry::Peer {
            direction: if *direction == BotPeerDirection::Received { "received" } else { "sent" }.to_owned(),
            message_kind: match message_kind {
                BotPeerMessageKind::Request => "request",
                BotPeerMessageKind::Question => "question",
                BotPeerMessageKind::Status => "status",
                BotPeerMessageKind::Fyi => "fyi",
                BotPeerMessageKind::Result => "result",
            }
            .to_owned(),
        },
        BotTranscriptEntry::Routine { .. }
        | BotTranscriptEntry::Notice { .. }
        | BotTranscriptEntry::BotMessage { .. } => BotEntry::Boundary,
        _ => BotEntry::Other,
    }
}

/// `composerHistoryFromBotEntries(snapshot.entries)` for the chat on screen.
fn entries(app: &App) -> Vec<HistoryEntry> {
    let shown: &[BotTranscriptEntry] = match open_box(app) {
        Some(DesktopBotsRoute::Bot { .. }) => app.bots_ui.chat_pane.entries(),
        Some(DesktopBotsRoute::RemoteBot { .. }) => app
            .bots_ui
            .remote_bot
            .as_ref()
            .and_then(|active| active.state.snapshot())
            .map(|snapshot| snapshot.entries.as_slice())
            .unwrap_or_default(),
        _ => &[],
    };
    let mut entries = composer_history_from_bot_entries(&shown.iter().map(history_entry).collect::<Vec<_>>());
    crate::dock_badge::label_history_times(app, &mut entries);
    entries
}

/// Puts a recalled message in the box. Only a message the person keeps is saved as their draft.
fn apply(app: &mut App, next: HistoryMove, keep: bool) {
    let text = next.text;
    app.bots_ui.composer_history.state = next.state;
    match open_box(app) {
        Some(DesktopBotsRoute::RemoteBot { .. }) => {
            if let Some(active) = &mut app.bots_ui.remote_bot {
                active.state.draft.clone_from(&text);
                active.edits.composer.replace_text(text);
            }
            if keep {
                super::ui::save_remote_draft(app);
            }
        }
        _ => {
            // A recalled "/…" is a message, not the start of a command.
            app.bots_ui.composer_slash_dismissed = (!text.is_empty()).then(|| text.clone());
            app.bots_ui.chat_edits.composer.replace_text(text.as_str());
            app.bots_ui.chat_pane.draft = text;
        }
    }
}

/// Puts the open pane's words in its fields: a refused send gives them back to the pane alone.
pub(super) fn show_draft(app: &mut App) {
    let ui = &mut app.bots_ui;
    ui.chat_pane.sync_edits(&mut ui.chat_edits);
}

/// Ends browsing in a chat the person left: a message that was only being looked at is nobody's draft.
pub(super) fn leave(app: &mut App) {
    let ui = &mut app.bots_ui;
    if !ui.composer_history.state.open {
        return;
    }
    let draft = std::mem::replace(&mut ui.composer_history.state, CLOSED_COMPOSER_HISTORY).saved_draft;
    match ui.composer_history.chat.take() {
        Some(DesktopBotsRoute::Bot { bot_id }) if ui.chat_pane.bot_id == bot_id => {
            ui.chat_edits.composer.replace_text(draft.as_str());
            ui.chat_pane.draft = draft;
        }
        Some(DesktopBotsRoute::RemoteBot { host_id, bot_id }) => {
            let open = ui.remote_bot.as_mut();
            if let Some(active) = open.filter(|open| open.state.host_id == host_id && open.state.bot_id == bot_id) {
                active.edits.composer.replace_text(draft.as_str());
                active.state.draft = draft;
            }
        }
        _ => {}
    }
}

/// Leaves the recalled message in the box as an ordinary draft (`detachComposerHistory`).
pub(super) fn detach(app: &mut App) {
    if !app.bots_ui.composer_history.state.open {
        return;
    }
    app.bots_ui.composer_history.state = CLOSED_COMPOSER_HISTORY;
    if let Some(DesktopBotsRoute::RemoteBot { .. }) = open_box(app) {
        super::ui::save_remote_draft(app);
    }
}

/// The history keys: ↑ in an empty box opens it, ↑ and ↓ browse, Return keeps the message without
/// sending, Escape puts the draft back without stopping the reply, and any caret key starts editing.
pub(super) fn history_keys(app: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift);
    let composing = match open_box(app) {
        Some(DesktopBotsRoute::RemoteBot { .. }) => {
            app.bots_ui.remote_bot.as_ref().is_some_and(|active| active.edits.composer.is_composing())
        }
        _ => app.bots_ui.chat_edits.composer.is_composing(),
    };
    if composing {
        return false;
    }
    let state = app.bots_ui.composer_history.state.clone();
    if !state.open {
        if ev.key != Key::Up || !plain || !empty(app) || blocked(app) {
            return false;
        }
        let Some(opened) = open_composer_history(&entries(app), "") else { return false };
        app.bots_ui.composer_history.chat = open_box(app);
        apply(app, opened, false);
        reveal(app, tx);
        return true;
    }
    let step = match ev.key {
        Key::Up if plain => step_composer_history_up(&entries(app), &state),
        Key::Down if plain => step_composer_history_down(&entries(app), &state),
        Key::Escape if plain => Some(dismiss_composer_history(&state)),
        Key::Enter if plain => {
            detach(app);
            return true;
        }
        // Edit in a fork: a Bot's chat has none, so the keys do nothing.
        Key::Enter if ev.mods.alt => return true,
        Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End | Key::PageUp | Key::PageDown => {
            detach(app);
            return false;
        }
        _ => return false,
    };
    if let Some(step) = step {
        apply(app, step, false);
        reveal(app, tx);
    }
    true
}

/// Shows the highlighted row.
fn reveal(app: &App, tx: &mut Tx) {
    if let Some(id) = &app.bots_ui.composer_history.state.active_id {
        tx.scroll_into_view_in(HISTORY_LIST_KEY, history_option_key(id));
    }
}

/// Mounts the history in a Bot composer: its list above the card, its keys (after `keys`), and
/// what the message box controls.
pub(super) fn extras(
    s: &App,
    card: &'static str,
    input: &'static str,
    palette: Option<El>,
    keys: impl Fn(&mut App, &KeyEvent) -> bool + 'static,
) -> BotComposerExtras<App> {
    let history = &s.bots_ui.composer_history;
    let open = history.state.open && open_box(s) == history.chat;
    let entries = if open { entries(s) } else { Vec::new() };
    let highlighted = resolve_composer_history_index(&entries, &history.state).and_then(|index| entries.get(index));
    let (p, t, m) = kit(s);
    let list = highlighted.is_some().then(|| {
        let list = HistoryList {
            entries: &entries,
            state: &history.state,
            anchor: card,
            composer_width: history.composer_width,
            // A Bot has one chat, so its messages do not open in a fork.
            can_fork: false,
        };
        let pick = Rc::new(move |app: &mut App, id: &str, tx: &mut Tx| {
            if let Some(picked) = select_composer_history_entry(&self::entries(app), id) {
                apply(app, picked, true);
                tx.focus(input, false);
            }
        });
        history_list_popover(&list, pick, &m, &p, &t)
    });
    BotComposerExtras {
        palette: list.or(palette),
        on_key_preview: Some(Rc::new(move |app: &mut App, ev: &KeyEvent, tx: &mut Tx| {
            let browsing = app.bots_ui.composer_history.state.open;
            (!browsing && keys(app, ev)) || history_keys(app, ev, tx)
        })),
        on_blur: Some(Rc::new(|app: &mut App, ()| detach(app))),
        on_width: Some(Rc::new(|app: &mut App, width: f32| app.bots_ui.composer_history.composer_width = width)),
        on_files: Some(Rc::new(super::message_files::receive)),
        on_drag_over: Some(Rc::new(|app: &mut App, over: bool| app.bots_ui.composer_history.dragged_over = over)),
        dragged_over: history.dragged_over,
        heard: super::chat_sync::heard(s).to_owned(),
        active_option: highlighted.map(|entry| (HISTORY_LIST_KEY.to_owned(), history_option_key(&entry.id))),
        thumbnails: thumbnails(s),
        keys: s.composer_keys_now(),
    }
}

/// Small pictures of the files in the open Bot's message box, in their order.
fn thumbnails(s: &App) -> Vec<Option<rune::Image>> {
    let picture = |mime: &str, name: &str, data: Option<&str>| {
        let data = data.filter(|_| mime.starts_with("image/"))?;
        // A paired Bot's files have no id: the end of the data tells two files of one name apart.
        let tail = data.get(data.len().saturating_sub(48)..).unwrap_or_default();
        crate::turns::queue::thumbnail(s, &format!("bot/{name}/{}/{tail}", data.len()), data)
    };
    match open_box(s) {
        Some(DesktopBotsRoute::Bot { .. }) => {
            let files = s.bots_ui.chat_pane.attachments.iter();
            files.map(|file| picture(&file.mime_type, &file.name, file.data.as_deref())).collect()
        }
        Some(DesktopBotsRoute::RemoteBot { .. }) => {
            let files = s.bots_ui.remote_bot.iter().flat_map(|active| &active.state.attachments);
            files.map(|file| picture(&file.mime_type, &file.name, Some(&file.data))).collect()
        }
        _ => Vec::new(),
    }
}
