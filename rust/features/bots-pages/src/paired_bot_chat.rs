//! Shorter ways to draw a paired computer's Bot chat, for a host that mounts nothing in it.

use aiden_ui::{Pal, Type};
use rune::El;

use crate::chat_pane::{BotChatPaneEdits, BotPaneText};
use crate::composer_extras::BotComposerExtras;
use crate::remote_bot_chat_view::{
    RemoteBotChatAction, RemoteBotChatHooks, RemoteBotChatViewHooks, RemoteBotChatViewState,
    remote_bot_chat_view_with_composer,
};

type Cb<S> = crate::ActionCallback<S, RemoteBotChatAction>;

/// Renders `RemoteBotChatView` (`remote-bot-chat-view.tsx`).
pub fn remote_bot_chat_view<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    p: &Pal,
    t: &Type,
) -> El {
    remote_bot_chat_view_with_hooks(
        state,
        edits,
        edits_access,
        &RemoteBotChatViewHooks::default(),
        on_action,
        on_text,
        p,
        t,
    )
}

/// Renders `RemoteBotChatView` with host-supplied avatar/photo and Markdown hooks.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props plus hooks")]
pub fn remote_bot_chat_view_with_hooks<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    hooks: &RemoteBotChatHooks<'_>,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    p: &Pal,
    t: &Type,
) -> El {
    let composer = BotComposerExtras::default();
    remote_bot_chat_view_with_composer(state, edits, edits_access, hooks, composer, on_action, on_text, p, t)
}
