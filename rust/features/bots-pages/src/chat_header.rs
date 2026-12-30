//! Bot chat header toolbar: name pill, bubble button, ••• menu (`renderer/main/bots/bot-chat-header.tsx`).

use std::rc::Rc;

use aiden_ui::components::bot_cards::{popup_menu, popup_menu_row, popup_menu_separator};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{Align, El, Key, Side, TextStyle, Tx, col, row, text};
use serde::{Deserialize, Serialize};

/// Keyboard callback for the header's ••• menu, with access to Rune's focus operations.
pub type BotChatHeaderKeyCallback<S> = Rc<dyn Fn(&mut S, Key, &mut Tx)>;

/// Bubble host mode (`BotBubbleState["host"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotBubbleHost {
    #[default]
    Off,
    Window,
    Overlay,
}

/// Summary of bubble state needed by the chat header and ••• menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotHeaderBubbleState {
    pub host: BotBubbleHost,
    pub bubbled_bot_ids: Vec<String>,
    pub recent_bot_ids: Vec<String>,
}

impl BotHeaderBubbleState {
    pub fn is_bubbled(&self, bot_id: &str) -> bool {
        self.host != BotBubbleHost::Off && self.bubbled_bot_ids.iter().any(|id| id == bot_id)
    }

    pub fn is_recent(&self, bot_id: &str) -> bool {
        self.host != BotBubbleHost::Off && self.recent_bot_ids.iter().any(|id| id == bot_id)
    }
}

/// Actions emitted by the Bot chat header & ••• menu (`BotMenuAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotHeaderAction {
    OpenProfile,
    Pin,
    Pause,
    Unpause,
    Bubble,
    OpenBubble,
    BringBack,
    Delete,
    BubbleButtonClick,
}

/// One entry in the ••• menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotHeaderMenuItem {
    Action { label: &'static str, action: BotHeaderAction, destructive: bool },
    Separator,
}

/// Builds the exact ••• menu items in spec order (`bot-chat-header.test.tsx`).
pub fn bot_header_menu_items(
    bot_id: &str,
    pinned: bool,
    paused: bool,
    bubbles: &BotHeaderBubbleState,
) -> Vec<BotHeaderMenuItem> {
    let mut items = vec![
        BotHeaderMenuItem::Action {
            label: if pinned { "Unpin" } else { "Pin to top" },
            action: BotHeaderAction::Pin,
            destructive: false,
        },
        BotHeaderMenuItem::Action {
            label: if paused { "Resume Bot" } else { "Pause Bot" },
            action: if paused { BotHeaderAction::Unpause } else { BotHeaderAction::Pause },
            destructive: false,
        },
    ];
    if bubbles.host != BotBubbleHost::Off {
        if bubbles.is_bubbled(bot_id) {
            items.push(BotHeaderMenuItem::Action {
                label: "Open bubble",
                action: BotHeaderAction::OpenBubble,
                destructive: false,
            });
            items.push(BotHeaderMenuItem::Action {
                label: "Bring back to window",
                action: BotHeaderAction::BringBack,
                destructive: false,
            });
        } else {
            items.push(BotHeaderMenuItem::Action {
                label: if bubbles.is_recent(bot_id) { "Bubble again" } else { "Bubble" },
                action: BotHeaderAction::Bubble,
                destructive: false,
            });
        }
    }
    items.push(BotHeaderMenuItem::Separator);
    items.push(BotHeaderMenuItem::Action { label: "Delete Bot", action: BotHeaderAction::Delete, destructive: true });
    items
}

/// Interactive state for the header's ••• menu (keyboard navigation + focus return).
#[derive(Debug, Clone, Default)]
pub struct BotChatHeaderState {
    pub bot_id: String,
    pub bot_name: String,
    pub pinned: bool,
    pub paused: bool,
    pub bubbles: BotHeaderBubbleState,
    pub menu_open: bool,
    pub active_index: usize,
    pub focus_returned_to_trigger: bool,
}

impl BotChatHeaderState {
    pub fn actionable_items(&self) -> Vec<(usize, &'static str, BotHeaderAction)> {
        bot_header_menu_items(&self.bot_id, self.pinned, self.paused, &self.bubbles)
            .into_iter()
            .filter_map(|item| match item {
                BotHeaderMenuItem::Action { label, action, .. } => Some((label, action)),
                BotHeaderMenuItem::Separator => None,
            })
            .enumerate()
            .map(|(i, (l, a))| (i, l, a))
            .collect()
    }

    pub fn open_menu(&mut self) {
        self.menu_open = true;
        self.active_index = 0;
        self.focus_returned_to_trigger = false;
    }

    pub fn close_menu(&mut self) {
        self.menu_open = false;
        self.focus_returned_to_trigger = true;
    }

    pub fn move_next(&mut self) {
        let len = self.actionable_items().len();
        if len > 0 {
            self.active_index = (self.active_index + 1) % len;
        }
    }

    pub fn move_prev(&mut self) {
        let len = self.actionable_items().len();
        if len > 0 {
            self.active_index = (self.active_index + len - 1) % len;
        }
    }

    pub fn activate_current(&mut self) -> Option<BotHeaderAction> {
        let items = self.actionable_items();
        let action = items.get(self.active_index).map(|(_, _, a)| *a);
        self.close_menu();
        action
    }
}

/// The element key of the menu row holding actionable item `action_index` (skipping separators).
pub fn bot_menu_item_key(state: &BotChatHeaderState, action_index: usize) -> String {
    let mut seen = 0usize;
    for (i, item) in
        bot_header_menu_items(&state.bot_id, state.pinned, state.paused, &state.bubbles).into_iter().enumerate()
    {
        if matches!(item, BotHeaderMenuItem::Action { .. }) {
            if seen == action_index {
                return format!("bot-menu-item-{i}");
            }
            seen += 1;
        }
    }
    "bot-menu-item-0".to_owned()
}

/// Renders `BotChatNamePill` (`bot-chat-header.tsx`).
pub fn bot_chat_name_pill<S: 'static>(
    bot_name: &str,
    face: Option<El>,
    on_open_profile: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let name = text(bot_name.to_owned()).font(TextStyle { weight: 500.0, ..t.strong }).color(p.text);
    let (left, right) = (if face.is_some() { 2.0 } else { 8.0 }, 8.0);
    let content = row().min_w(0.0).items_center().gap(6.0).children(face).child(name.min_w(0.0).truncate());
    Button::new("bot-chat-name-pill", bot_name)
        .aria_label(format!("{bot_name} settings"))
        .size(Size::Medium)
        .variant(Variant::Bar)
        .content(content)
        .on_press(on_open_profile)
        .build(p, t)
        .max_w_full()
        .min_w(0.0)
        .pl(left)
        .pr(right)
}

/// Renders `BotChatActions` (bubble button + ••• menu) (`bot-chat-header.tsx`).
///
/// The trigger opens the menu on click, Enter, Space or ArrowDown and focuses the first item;
/// closing an item or Escape hands focus back to the trigger (`return_focus`).
pub fn bot_chat_actions<S: 'static>(
    state: &BotChatHeaderState,
    on_toggle_menu: crate::ActionCallback<S, bool>,
    on_key: BotChatHeaderKeyCallback<S>,
    on_action: crate::ActionCallback<S, BotHeaderAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut bar = row().key("bot-chat-actions").items_center().gap(4.0);

    if state.bubbles.host != BotBubbleHost::Off && !state.bubbles.is_bubbled(&state.bot_id) {
        let cb = on_action.clone();
        bar = bar.child(
            Button::new("bot-bubble-btn", format!("Bubble {}", state.bot_name))
                .icon(&aiden_icons::lucide::MESSAGE_CIRCLE)
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Bar)
                .on_press(move |s: &mut S, _tx| cb(s, BotHeaderAction::BubbleButtonClick))
                .build(p, t),
        );
    }

    let menu_open = state.menu_open;
    let cb_toggle = on_toggle_menu.clone();
    let cb_trigger_key = on_key.clone();
    let first_item_key = bot_menu_item_key(state, 0);
    let first_item_key_key = first_item_key.clone();
    let more_btn = Button::new("bot-more-trigger", format!("More for {}", state.bot_name))
        .icon(&aiden_icons::lucide::ELLIPSIS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Bar)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            cb_toggle(s, !menu_open);
            if menu_open {
                tx.return_focus("bot-more-trigger", false);
            } else {
                tx.focus_when_shown(first_item_key.clone(), false);
            }
        })
        .build(p, t)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            if (matches!(ev.key, Key::Enter | Key::Down) || matches!(&ev.key, Key::Text(t) if t == " ")) && !menu_open {
                cb_trigger_key(s, ev.key.clone(), tx);
                tx.focus_when_shown(first_item_key_key.clone(), false);
                true
            } else if matches!(ev.key, Key::Escape) && menu_open {
                cb_trigger_key(s, ev.key.clone(), tx);
                tx.return_focus("bot-more-trigger", false);
                true
            } else {
                false
            }
        });

    bar = bar.child(more_btn);

    if state.menu_open {
        let items = bot_header_menu_items(&state.bot_id, state.pinned, state.paused, &state.bubbles);
        let cb_menu_key = on_key;
        let mut menu = col().key("bot-more-menu").role("menu").label(format!("More for {}", state.bot_name)).on_key(
            move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                cb_menu_key(s, ev.key.clone(), tx);
                if matches!(ev.key, Key::Escape | Key::Enter) {
                    tx.return_focus("bot-more-trigger", false);
                }
                true
            },
        );

        let mut action_idx = 0usize;
        for (i, item) in items.into_iter().enumerate() {
            match item {
                BotHeaderMenuItem::Separator => {
                    menu = menu.child(popup_menu_separator(p).key(format!("bot-menu-sep-{i}")));
                }
                BotHeaderMenuItem::Action { label, action, destructive } => {
                    let cb = on_action.clone();
                    let active = action_idx == state.active_index;
                    action_idx += 1;
                    let chosen = move |s: &mut S, tx: &mut Tx| {
                        cb(s, action);
                        tx.return_focus("bot-more-trigger", false);
                    };
                    let key = format!("bot-menu-item-{i}");
                    menu =
                        menu.child(popup_menu_row(key, label, None, destructive, p, t, chosen).focus_selected(active));
                }
            }
        }
        let menu = popup_menu(menu, "bot-more-trigger", Side::Bottom, Align::End, p, move |s: &mut S| {
            on_toggle_menu(s, false);
        });
        bar = bar.child(menu);
    }

    bar
}
