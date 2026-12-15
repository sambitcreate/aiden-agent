//! What a bubbled Bot's chat shows in the Aiden window (`renderer/main/bots/bot-bubble-card.tsx`):
//! the chat lives in its bubble now (one home at a time), with a way to bring it back here or open
//! the bubble's mini chat. `useBotChatHome` decides whether this window holds the live feed.

use std::cell::RefCell;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::empty_state;
use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text, text_input};

use crate::access_request_actions::user_facing_error_message;
use crate::bot_avatar::{BotAvatarProps, BotAvatarSize, PhotoLoading, bot_avatar};
use crate::sprite::BotAvatar;

/// The bot info the bubble card and chat surface need (`Pick<BotDefinition, "id" | "name" | "avatar">`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotBubbleBot {
    pub id: String,
    pub name: String,
    pub avatar: BotAvatar,
}

impl BotBubbleBot {
    pub fn new(id: impl Into<String>, name: impl Into<String>, avatar: BotAvatar) -> Self {
        Self { id: id.into(), name: name.into(), avatar }
    }
}

/// `BotBubbleHost`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotBubbleHost {
    #[default]
    Off,
    Window,
    Overlay,
}

/// `BotBubbleState` (the fields the chat home and bubble card read).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotBubbleState {
    pub host: BotBubbleHost,
    /// Oldest first; each entry is a bubbled Bot's id.
    pub bubbles: Vec<String>,
    pub open_bot_id: Option<String>,
    pub recents: Vec<String>,
}

impl BotBubbleState {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn with_bubbles(host: BotBubbleHost, bubbles: &[&str]) -> Self {
        Self { host, bubbles: bubbles.iter().map(|id| (*id).to_owned()).collect(), ..Self::default() }
    }
}

/// `isBotBubbled`.
pub fn is_bot_bubbled(state: &BotBubbleState, bot_id: &str) -> bool {
    state.bubbles.iter().any(|id| id == bot_id)
}

/// `useBotChatHome`: `bubbled` when bubbles are on and this Bot is bubbled; `liveHere` is false
/// until this window has heard main's bubble state once, and never while bubbled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotChatHome {
    pub bubbled: bool,
    pub live_here: bool,
}

/// `useBotChatHome(botId)` over a bubble state and whether it has loaded.
pub fn use_bot_chat_home(state: &BotBubbleState, loaded: bool, bot_id: &str) -> BotChatHome {
    let bubbled = state.host != BotBubbleHost::Off && is_bot_bubbled(state, bot_id);
    BotChatHome { bubbled, live_here: loaded && !bubbled }
}

struct BubbleStoreInner {
    state: BotBubbleState,
    loaded: bool,
}

impl Default for BubbleStoreInner {
    fn default() -> Self {
        Self { state: BotBubbleState::default(), loaded: false }
    }
}

/// One shared copy of main's bubble state per window (`botBubbleStore`).
#[derive(Clone)]
pub struct BotBubbleStore {
    inner: Rc<RefCell<BubbleStoreInner>>,
}

impl Default for BotBubbleStore {
    fn default() -> Self {
        Self::new()
    }
}

impl BotBubbleStore {
    pub fn new() -> Self {
        Self { inner: Rc::new(RefCell::new(BubbleStoreInner::default())) }
    }

    /// `botBubbleStore.accept`: applies a state main returned or notified.
    pub fn accept(&self, next: BotBubbleState) {
        let mut inner = self.inner.borrow_mut();
        inner.state = next;
        inner.loaded = true;
    }

    pub fn state(&self) -> BotBubbleState {
        self.inner.borrow().state.clone()
    }

    pub fn loaded(&self) -> bool {
        self.inner.borrow().loaded
    }

    pub fn home(&self, bot_id: &str) -> BotChatHome {
        let inner = self.inner.borrow();
        use_bot_chat_home(&inner.state, inner.loaded, bot_id)
    }
}

/// `BubbleCardAction`: the card's two actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BubbleCardAction {
    OpenBubble,
    BringBackHere,
}

impl BubbleCardAction {
    fn channel(self) -> &'static str {
        match self {
            Self::OpenBubble => "bots:bubbles:open",
            Self::BringBackHere => "bots:bubbles:bringBack",
        }
    }

    fn fallback(self, bot_name: &str) -> String {
        match self {
            Self::OpenBubble => format!("Aiden couldn’t open {bot_name}’s bubble."),
            Self::BringBackHere => format!("Aiden couldn’t bring {bot_name} back."),
        }
    }
}

/// Marker attached to the bubble card root (`data-bot-bubble-card`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotBubbleCardMarker;

/// `BotBubbleCard`: avatar, status empty state ("<name> is in a bubble"), description, and Open
/// bubble / Bring back here, both disabled while an action is in flight.
pub fn bot_bubble_card<S: 'static>(
    bot: &BotBubbleBot,
    busy: bool,
    on_action: impl Fn(&mut S, BubbleCardAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let avatar = bot_avatar(
        &BotAvatarProps::new(bot.avatar.clone(), bot.name.clone())
            .bot_id(bot.id.clone())
            .size(BotAvatarSize::Large)
            .photo_loading(PhotoLoading::Immediate),
        p,
    );

    let open_action = on_action.clone();
    let open = Button::<S>::new("bot-bubble-open", "Open bubble")
        .variant(Variant::Filled)
        .size(Size::Medium)
        .disabled(busy)
        .on_press(move |s: &mut S, _tx| open_action(s, BubbleCardAction::OpenBubble))
        .build(p, t);
    let bring_action = on_action;
    let bring_back = Button::<S>::new("bot-bubble-bring-back", "Bring back here")
        .variant(Variant::Accent)
        .size(Size::Medium)
        .disabled(busy)
        .on_press(move |s: &mut S, _tx| bring_action(s, BubbleCardAction::BringBackHere))
        .build(p, t);

    let actions = row().gap(8.0).child(open).child(bring_back);
    let empty = empty_state(
        format!("{} is in a bubble", bot.name),
        Some("This chat is open in its bubble at the edge of your screen. Bring it back to chat here.".to_owned()),
        Some(actions),
        false,
        p,
        t,
    );

    col()
        .key("bot-bubble-card")
        .data(BotBubbleCardMarker)
        .items_center()
        .justify_center()
        .min_h(280.0)
        .gap(12.0)
        .child(avatar)
        .child(el().pt(16.0).child(empty))
}

/// `BotLiveSummary` (the paused state the ••• menu reads while the live feed is closed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotLiveSummary {
    pub bot_id: String,
    pub preview: Option<String>,
    pub updated_at: Option<i64>,
    /// `state.kind`: "paused", "idle", "running", …
    pub state_kind: String,
    pub needs_you: bool,
    pub last_reply_at: Option<i64>,
}

impl BotLiveSummary {
    pub fn paused(bot_id: impl Into<String>) -> Self {
        Self {
            bot_id: bot_id.into(),
            preview: None,
            updated_at: None,
            state_kind: "paused".to_owned(),
            needs_you: false,
            last_reply_at: None,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.state_kind == "paused"
    }
}

/// `BotMenuAction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotMenuAction {
    Pin,
    Pause,
    Unpause,
    Bubble,
    OpenBubble,
    BringBack,
    Delete,
}

/// One ••• menu entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotMenuItem {
    pub label: &'static str,
    pub action: BotMenuAction,
}

/// `bot_menu_items`: the ••• menu, with Resume Bot when the summary says the Bot is paused.
pub fn bot_menu_items(summary: Option<&BotLiveSummary>) -> Vec<BotMenuItem> {
    let paused = summary.is_some_and(BotLiveSummary::is_paused);
    vec![
        BotMenuItem { label: "Pin to top", action: BotMenuAction::Pin },
        if paused {
            BotMenuItem { label: "Resume Bot", action: BotMenuAction::Unpause }
        } else {
            BotMenuItem { label: "Pause Bot", action: BotMenuAction::Pause }
        },
        BotMenuItem { label: "Delete Bot", action: BotMenuAction::Delete },
    ]
}

/// One bubble IPC call made by the surface (`{ channel, args }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BubbleActionCall {
    pub channel: &'static str,
    pub bot_id: String,
}

impl BubbleActionCall {
    /// The invoke argument list: `[{ "botId": "…" }]`.
    pub fn args(&self) -> serde_json::Value {
        serde_json::json!([{ "botId": self.bot_id }])
    }
}

/// The chat surface: the header (name pill, panel toggle, ••• menu), the chat or bubble card, and
/// the side panel tabs. Holds the live-feed subscription decision so a bubbled chat never opens it.
pub struct BotChatSurface {
    pub store: BotBubbleStore,
    pub bot: BotBubbleBot,
    pub summary: Option<BotLiveSummary>,
    pub live_messages: Vec<String>,
    pub composer: TextEdit,
    /// The Bot whose live feed this surface holds, if any.
    pub live_subscription: Option<String>,
    /// One entry ("bots:live:subscribe") per live subscription opened.
    pub live_subscribe_calls: Vec<String>,
    pub panel_open: bool,
    pub panel_tab: &'static str,
    pub calls: Vec<BubbleActionCall>,
    pub toasts: Vec<String>,
    pub menu_open: bool,
    next_action_id: u64,
    pending_action: Option<(u64, BubbleCardAction)>,
}

impl BotChatSurface {
    /// Mounts the chat surface over `store` and starts its live feed only when the chat lives
    /// here.
    pub fn new(store: BotBubbleStore, bot: BotBubbleBot) -> Self {
        let mut surface = Self {
            store,
            bot,
            summary: None,
            live_messages: Vec::new(),
            composer: TextEdit::new(""),
            live_subscription: None,
            live_subscribe_calls: Vec::new(),
            panel_open: false,
            panel_tab: "activity",
            calls: Vec::new(),
            toasts: Vec::new(),
            menu_open: false,
            next_action_id: 1,
            pending_action: None,
        };
        surface.sync_live_feed();
        surface
    }

    pub fn home(&self) -> BotChatHome {
        self.store.home(&self.bot.id)
    }

    /// The chat holds its live subscription only while the chat lives in this window.
    pub fn sync_live_feed(&mut self) {
        let live_here = self.home().live_here;
        if live_here {
            if self.live_subscription.is_none() {
                self.live_subscription = Some(self.bot.id.clone());
                self.live_subscribe_calls.push("bots:live:subscribe".to_owned());
            }
        } else if self.live_subscription.take().is_some() {
            // Unsubscribed: a bubbled chat never keeps its live feed open here.
        }
    }

    /// `useBotLive(liveHere ? botId : undefined)` query key: the live feed's Bot id, if subscribed.
    pub fn live_bot_id(&self) -> Option<&str> {
        self.live_subscription.as_deref()
    }

    pub fn toggle_panel(&mut self) {
        self.panel_open = !self.panel_open;
        self.sync_live_feed();
    }

    pub fn busy(&self) -> bool {
        self.pending_action.is_some()
    }

    /// The in-flight card action's attempt id, while one is pending.
    pub fn pending_action_id(&self) -> Option<u64> {
        self.pending_action.map(|(id, _)| id)
    }

    /// Starts Open bubble / Bring back here: the busy guard ignores a second action, records the
    /// IPC call and returns the attempt id the completion resolves.
    pub fn begin_bubble_action(&mut self, action: BubbleCardAction) -> Option<u64> {
        if self.pending_action.is_some() {
            return None;
        }
        let id = self.next_action_id;
        self.next_action_id += 1;
        self.calls.push(BubbleActionCall { channel: action.channel(), bot_id: self.bot.id.clone() });
        self.pending_action = Some((id, action));
        Some(id)
    }

    /// Main answered the action: a state applies to the shared bubble store (and the chat/header
    /// update), an error shows the action's fallback toast; the card becomes enabled again.
    pub fn complete_bubble_action(&mut self, id: u64, result: Result<BotBubbleState, String>) {
        let Some((pending_id, action)) = self.pending_action else { return };
        if pending_id != id {
            return;
        }
        self.pending_action = None;
        match result {
            Ok(state) => {
                self.store.accept(state);
                self.sync_live_feed();
            }
            Err(error) => {
                self.toasts.push(user_facing_error_message(&error, &action.fallback(&self.bot.name)));
            }
        }
    }

    /// `BotChatSurface` view: header, chat or bubble card, side panel tabs.
    pub fn view(&self, p: &Pal, t: &Type) -> El {
        let home = self.home();
        let mut header = row().key("bot-chat-header").items_center().gap(4.0);

        let name_pill = Button::<BotChatSurface>::new("bot-chat-name-pill", self.bot.name.clone())
            .variant(Variant::Bar)
            .size(Size::Medium)
            .aria_label(format!("{} settings", self.bot.name))
            .build(p, t);
        let panel_toggle = Button::<BotChatSurface>::new(
            "bot-panel-toggle",
            if self.panel_open { "Hide panel" } else { "Show panel" },
        )
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::PANEL_RIGHT_OPEN)
        .aria_label(if self.panel_open { "Hide panel" } else { "Show panel" })
        .on_press(|s: &mut BotChatSurface, _tx| s.toggle_panel())
        .build(p, t);
        let more = Button::<BotChatSurface>::new("bot-more-trigger", format!("More for {}", self.bot.name))
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon_only()
            .icon(&lucide::ELLIPSIS)
            .aria_label(format!("More for {}", self.bot.name))
            .on_press(|s: &mut BotChatSurface, _tx| s.menu_open = !s.menu_open)
            .build(p, t)
            .on_key(|s: &mut BotChatSurface, ev: &KeyEvent, _tx: &mut Tx| {
                if matches!(ev.key, Key::Enter | Key::Down) {
                    s.menu_open = true;
                    true
                } else {
                    false
                }
            });

        header = header.child(name_pill).child(panel_toggle).child(more);
        if self.menu_open {
            let mut menu = col()
                .key("bot-more-menu")
                .role("menu")
                .label(format!("More for {}", self.bot.name))
                .gap(2.0)
                .padding(4.0)
                .fill(p.popover)
                .radius(RADII.menu);
            for (index, item) in bot_menu_items(self.summary.as_ref()).into_iter().enumerate() {
                menu = menu.child(
                    el().key(format!("bot-menu-item-{index}"))
                        .role("menuitem")
                        .label(item.label)
                        .focusable(true)
                        .padding(6.0)
                        .on_press(|_: &mut BotChatSurface| {})
                        .child(text(item.label).font(t.small).color(p.text)),
                );
            }
            header = header.child(menu);
        }

        let body = if home.bubbled {
            bot_bubble_card(
                &self.bot,
                self.busy(),
                |s: &mut BotChatSurface, action| {
                    let _ignored = s.begin_bubble_action(action);
                },
                p,
                t,
            )
        } else {
            let mut chat = col().key("bot-chat-live").gap(8.0);
            for message in &self.live_messages {
                chat = chat.child(text(message.clone()).font(t.regular).color(p.text));
            }
            chat = chat.child(
                text_input(&self.composer, t.regular)
                    .key("bot-chat-composer")
                    .label(format!("Message {}", self.bot.name))
                    .single_line()
                    .placeholder(format!("Message {}", self.bot.name), p.text2)
                    .caret(p.text, p.list_selection)
                    .color(p.text)
                    .on_edit(|s: &mut BotChatSurface| &mut s.composer),
            );
            chat
        };

        let mut root = col().key("bot-chat-surface").w_full().gap(8.0).child(header).child(body);
        if self.panel_open {
            let tabs = row()
                .key("bot-panel-tabs")
                .role("tablist")
                .label("Bot panel")
                .gap(4.0)
                .child(
                    el().key("bot-panel-tab-activity")
                        .role("tab")
                        .label("Activity")
                        .focusable(true)
                        .child(text("Activity").font(t.small).color(p.text)),
                )
                .child(
                    el().key("bot-panel-tab-library")
                        .role("tab")
                        .label("Library")
                        .focusable(true)
                        .child(text("Library").font(t.small).color(p.text2)),
                )
                .child(
                    el().key("bot-panel-tab-settings")
                        .role("tab")
                        .label("Settings")
                        .focusable(true)
                        .child(text("Settings").font(t.small).color(p.text2)),
                );
            root = root.child(col().key("bot-panel").gap(4.0).child(tabs));
        }
        root
    }
}
