//! Commands that act on the conversation on screen: Attach Files, Stop Reply and Find in Chat. A
//! workspace chat, a chat on a paired computer and a Bot's chat each have their own message box and
//! find bar, and main registers these commands from whichever one is mounted (`composer.tsx`,
//! `use-chat-find.tsx`).

use aiden_feature_bots_pages::chat_pane::BotChatPaneAction;
use aiden_feature_bots_pages::remote_bot_chat_view::{self, RemoteBotChatAction, RemoteBotChatViewState};
use aiden_feature_composer::ComposerHost;
use aiden_kernel::CommandHandler;
use aiden_keymap::CommandId;
use rune::Tx;

use super::{on_chat_page, open_chat};
use crate::app::App;
use crate::bots::ui::{self as bots, DesktopBotsRoute};
use crate::hosts::slash_commands;

pub(super) fn handlers() -> Vec<CommandHandler<App>> {
    vec![
        CommandHandler::new(CommandId::ComposerAttach, attach).enabled_when(can_attach),
        CommandHandler::new(CommandId::ChatStop, stop).enabled_when(can_stop),
        CommandHandler::new(CommandId::ChatFind, find).enabled_when(can_find),
    ]
}

/// The Bot chat on screen, once it shows the conversation and not why it cannot.
fn bot_chat(s: &App) -> Option<DesktopBotsRoute> {
    let route = crate::bots::composer_sync::open_box(s)?;
    let shown = match &route {
        DesktopBotsRoute::Bot { .. } => s.bots_ui.chat_pane.shows_conversation(),
        _ => remote_bot(s).is_some_and(RemoteBotChatViewState::shows_conversation),
    };
    shown.then_some(route)
}

fn on_bot_chat(s: &App) -> bool {
    crate::bots::composer_sync::open_box(s).is_some()
}

fn remote_bot(s: &App) -> Option<&RemoteBotChatViewState> {
    s.bots_ui.remote_bot.as_ref().map(|active| &active.state)
}

/// Whether the page has the workspace message box: a chat, a new chat, or either on a paired computer.
fn on_composer_page(s: &App) -> bool {
    on_chat_page(s) || crate::peers::active_peer_route(s).is_some()
}

/// `surfaces.attachments && !attachDisabled` of the message box on screen. A question takes its place.
fn can_attach(s: &App) -> bool {
    if on_bot_chat(s) {
        return match bot_chat(s) {
            Some(DesktopBotsRoute::Bot { .. }) => {
                let pane = &s.bots_ui.chat_pane;
                !pane.question_on_show() && !pane.composer_blocked()
            }
            Some(_) => remote_bot(s).is_some_and(|bot| {
                // Without a queue the running reply holds the box, unless it waits for a hand-off.
                let held = remote_running(bot) && bot.handoff().is_none() && !bot.offers_queue();
                !bot.question_on_show() && !bot.composer_blocked() && !held
            }),
            None => false,
        };
    }
    on_composer_page(s)
        && s.surfaces().attachments
        && s.composer_snap.question.is_none()
        && !s.composer.attach_op.is_busy()
        && !s.composer.sending
        && !s.environment_ui.git_busy
        && (!slash_commands::session_command_busy(s) || s.composer_snap.queue_during_compaction)
}

fn attach(s: &mut App, tx: &mut Tx) {
    match bot_chat(s) {
        Some(DesktopBotsRoute::RemoteBot { host_id, bot_id }) => {
            bots::handle_remote_bot_action(s, &host_id, &bot_id, RemoteBotChatAction::PickAttachments);
        }
        Some(_) => bots::handle_bot_pane_action(s, BotChatPaneAction::OpenAttachmentPicker),
        // Says why when the message holds as many files as it can.
        None => {
            aiden_feature_composer::request_attach(s, tx);
            return;
        }
    }
    bots::pick_bot_files(s, tx);
}

fn remote_running(bot: &RemoteBotChatViewState) -> bool {
    bot.snapshot().is_some_and(|snapshot| snapshot.state.is_running())
}

/// `isGenerating && canStopGeneration` of the message box on screen. While a Bot waits for a hand-off
/// or an answer, its own Stop button is there instead.
fn can_stop(s: &App) -> bool {
    if on_bot_chat(s) {
        return match bot_chat(s) {
            Some(DesktopBotsRoute::Bot { .. }) => {
                let pane = &s.bots_ui.chat_pane;
                pane.is_running() && pane.handoff().is_none() && !pane.question_on_show()
            }
            Some(_) => remote_bot(s)
                .is_some_and(|bot| remote_running(bot) && bot.handoff().is_none() && !bot.question_on_show()),
            None => false,
        };
    }
    if crate::remote_chat::active(s) {
        return s.composer_snap.is_generating && !s.composer_snap.stopping;
    }
    on_chat_page(s) && s.open_chat_busy()
}

fn stop(s: &mut App, _tx: &mut Tx) {
    match bot_chat(s) {
        Some(DesktopBotsRoute::RemoteBot { host_id, bot_id }) => {
            bots::handle_remote_bot_action(s, &host_id, &bot_id, RemoteBotChatAction::Stop);
        }
        Some(_) => bots::handle_bot_pane_action(s, BotChatPaneAction::Stop),
        None => ComposerHost::stop(s),
    }
}

fn can_find(s: &App) -> bool {
    bot_chat(s).is_some() || (on_chat_page(s) && open_chat(s)) || crate::remote_chat::active(s)
}

fn find(s: &mut App, tx: &mut Tx) {
    match bot_chat(s) {
        Some(DesktopBotsRoute::RemoteBot { host_id, bot_id }) => {
            remote_bot_chat_view::open_find(tx, |action| {
                bots::handle_remote_bot_action(s, &host_id, &bot_id, action);
            });
        }
        Some(DesktopBotsRoute::Bot { bot_id }) => crate::bots::find::open(s, &bot_id, tx),
        _ => s.transcript_ui.find.open(tx),
    }
}
