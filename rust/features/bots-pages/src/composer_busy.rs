//! What a Bot composer does with a message sent while the Bot is still replying (`busyMode` in
//! `composer.tsx`): it steers the reply or waits in the queue. Shared by this computer's Bots and
//! a paired computer's.

use std::rc::Rc;

use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, text};

use crate::chat_pane::{BotChatPaneAction, BotChatPaneState};
use crate::remote_bot_chat_view::{RemoteBotChatAction, RemoteBotChatViewState};

/// A queued/steered send's mode (`whenBusy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BusySendMode {
    Steer,
    #[default]
    Queue,
}

/// Why a message that carries files can't steer (`composer.tsx` `submit`).
pub const STEER_TEXT_ONLY: &str = "Steer accepts text only. Remove the attachments first.";

/// The busy send button's mode: the person's setting, unless they chose otherwise for this reply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotBusySend {
    /// Settings → Appearance → Send behavior while busy.
    pub setting: BusySendMode,
    /// What the person picked in the button's menu, for this reply only (`busyChoice`).
    pub choice: Option<BusySendMode>,
    /// The button's menu is open.
    pub menu_open: bool,
}

impl BotBusySend {
    /// `effectiveBusySendMode(busyChoice ?? busyDefault, steerEligible)`: only text can steer.
    pub fn mode(&self, text_only: bool) -> BusySendMode {
        if text_only { self.choice.unwrap_or(self.setting) } else { BusySendMode::Queue }
    }

    /// ⌘↩ sends the other way once.
    pub fn other(&self, text_only: bool) -> BusySendMode {
        match self.mode(text_only) {
            BusySendMode::Queue => BusySendMode::Steer,
            BusySendMode::Steer => BusySendMode::Queue,
        }
    }

    /// Follows the saved setting; a choice ends with the reply it was made for. Returns whether
    /// anything changed.
    pub fn follow(&mut self, setting: BusySendMode, replying: bool) -> bool {
        let before = self.clone();
        self.setting = setting;
        if !replying {
            self.choice = None;
            self.menu_open = false;
        }
        *self != before
    }

    /// Picks a mode for this reply and closes the menu.
    pub fn choose(&mut self, mode: BusySendMode) {
        self.choice = Some(mode);
        self.menu_open = false;
    }
}

impl BotChatPaneState {
    /// No words and no files: the composer has nothing to send.
    pub fn nothing_to_send(&self) -> bool {
        self.draft.trim().is_empty() && self.text_only()
    }

    /// Only a message without files can steer (`steerEligible`).
    pub fn text_only(&self) -> bool {
        self.attached_photos == 0 && self.attachments.is_empty()
    }

    /// What Enter does while the Bot replies.
    pub fn busy_mode(&self) -> BusySendMode {
        self.busy.mode(self.text_only())
    }
}

impl RemoteBotChatViewState {
    /// No words and no files: the composer has nothing to send.
    pub fn nothing_to_send(&self) -> bool {
        self.draft.trim().is_empty() && self.attachments.is_empty()
    }

    /// What Enter does while the Bot replies.
    pub fn busy_mode(&self) -> BusySendMode {
        self.busy_send.mode(self.attachments.is_empty())
    }

    pub(crate) fn choose_busy_mode(&mut self, mode: BusySendMode) -> Option<RemoteBotChatAction> {
        self.busy_send.choose(mode);
        (!self.nothing_to_send()).then(|| remote_busy_action(BusyPress::Send(mode)))
    }
}

/// A press on the busy send button or its menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BusyPress {
    /// Send now, this way.
    Send(BusySendMode),
    /// Open or close the menu.
    Menu,
    /// Pick a mode, and send if there is something to send.
    Choose(BusySendMode),
}

/// The pane's action for a press.
pub(crate) fn busy_action(press: BusyPress) -> BotChatPaneAction {
    match press {
        BusyPress::Send(BusySendMode::Steer) => BotChatPaneAction::Steer,
        BusyPress::Send(BusySendMode::Queue) => BotChatPaneAction::Queue,
        BusyPress::Menu => BotChatPaneAction::ToggleBusyMenu,
        BusyPress::Choose(mode) => BotChatPaneAction::ChooseBusyMode { mode },
    }
}

/// [`busy_action`] for a paired computer's Bot.
pub(crate) fn remote_busy_action(press: BusyPress) -> RemoteBotChatAction {
    match press {
        BusyPress::Send(BusySendMode::Steer) => RemoteBotChatAction::Steer,
        BusyPress::Send(BusySendMode::Queue) => RemoteBotChatAction::Queue,
        BusyPress::Menu => RemoteBotChatAction::ToggleBusyMenu,
        BusyPress::Choose(mode) => RemoteBotChatAction::ChooseBusyMode { mode },
    }
}

/// The busy send button, its menu button, and the open menu. `prefix` starts their keys.
pub(crate) fn busy_send_controls<S: 'static>(
    prefix: &str,
    busy: &BotBusySend,
    text_only: bool,
    can_send: bool,
    on_press: crate::ActionCallback<S, BusyPress>,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let mode = busy.mode(text_only);
    let (word, label) = match mode {
        BusySendMode::Steer => ("Steer", "Steer response"),
        BusySendMode::Queue => ("Queue", "Queue message"),
    };
    let (send, menu, choose) = (Rc::clone(&on_press), Rc::clone(&on_press), Rc::clone(&on_press));
    let mut out = vec![
        Button::<S>::new(format!("{prefix}-busy-send"), word)
            .aria_label(label)
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(!can_send)
            .on_press(move |s: &mut S, _tx: &mut Tx| send(s, BusyPress::Send(mode)))
            .build(p, t)
            .on_secondary_press(move |s: &mut S, _press, _tx: &mut Tx| menu(s, BusyPress::Menu)),
        Button::<S>::new(format!("{prefix}-busy-choose"), "Choose message action")
            .aria_label("Choose message action")
            .icon(&aiden_icons::lucide::CHEVRON_DOWN)
            .icon_only()
            .size(Size::Small)
            .variant(Variant::Accent)
            .on_press(move |s: &mut S, _tx: &mut Tx| choose(s, BusyPress::Menu))
            .build(p, t),
    ];
    if busy.menu_open {
        let mut menu = col().key(format!("{prefix}-busy-menu")).role("menu").label("Choose message action");
        for (entry, name, line) in [
            (BusySendMode::Steer, "steer", "Steer Add guidance without stopping"),
            (BusySendMode::Queue, "queue", "Queue Run after this response"),
        ] {
            let mut item = el()
                .key(format!("{prefix}-busy-menu-{name}"))
                .role("menuitemradio")
                .label(line)
                .checked(mode == entry)
                .child(text(line).font(t.small).color(p.text));
            if entry == BusySendMode::Steer && !text_only {
                item = item.aria_disabled(true).opacity(DISABLED_OPACITY);
            } else {
                let pick = Rc::clone(&on_press);
                item = item.focusable(true).on_press(move |s: &mut S| pick(s, BusyPress::Choose(entry)));
            }
            menu = menu.child(item);
        }
        out.push(menu);
    }
    out
}
