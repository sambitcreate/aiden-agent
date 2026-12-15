//! The Needs-you slot (`renderer/components/bots/needs-you-slot.tsx`): one place above a Bot
//! chat's composer for everything waiting on the person, one item at a time. Take control comes
//! first, then the ask cards (approvals, a folder or Mac request, a plan, a held settings change),
//! then the host's "Needs you" issues, then the Bot's question. With more than one item a quiet
//! header reads "Needs you · 1 of 3" with Previous and Next. The card on show stays on show while
//! others arrive: an arrival only raises the count, so a half-answered question or an opened plan
//! is never swapped away.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{El, LiveRegion, Tx, col, el, row, text};

/// The focus scope element key.
pub const NEEDS_YOU_SCOPE_KEY: &str = "needs-you-scope";
/// The slot container key (`data-needs-you-slot`).
pub const NEEDS_YOU_SLOT_KEY: &str = "needs-you-slot";
/// One card's wrapper key (`data-needs-you-card`).
pub const NEEDS_YOU_CARD_KEY: &str = "needs-you-card";
/// The header's element key (`data-needs-you-header`).
pub const NEEDS_YOU_HEADER_KEY: &str = "needs-you-header";
/// The polite live region's key (`data-needs-you-announcement`).
pub const NEEDS_YOU_ANNOUNCER_KEY: &str = "needs-you-announcement";
/// The position text's key (`data-needs-you-position`).
pub const NEEDS_YOU_POSITION_KEY: &str = "needs-you-position";
/// Previous button key.
pub const NEEDS_YOU_PREVIOUS_KEY: &str = "needs-you-previous";
/// Next button key.
pub const NEEDS_YOU_NEXT_KEY: &str = "needs-you-next";
/// The composer's textbox key (focus target when the last card is answered).
pub const NEEDS_YOU_COMPOSER_KEY: &str = "needs-you-composer";
/// The styled card group's key prefix.
pub const NEEDS_YOU_CARD_GROUP_PREFIX: &str = "needs-you-card-group-";
/// The card answer button's key prefix.
pub const NEEDS_YOU_ANSWER_PREFIX: &str = "needs-you-answer-";

/// The card group key for an item key.
pub fn needs_you_card_group_key(item_key: &str) -> String {
    format!("{NEEDS_YOU_CARD_GROUP_PREFIX}{item_key}")
}

/// The answer button key for an item key.
pub fn needs_you_answer_key(item_key: &str) -> String {
    format!("{NEEDS_YOU_ANSWER_PREFIX}{item_key}")
}

/// What an item is, which fixes its place in the slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedsYouKind {
    TakeControl,
    Approval,
    Access,
    Plan,
    Change,
    Issue,
    Question,
}

impl NeedsYouKind {
    /// `NEEDS_YOU_ORDER`: take control, then the ask cards, then issues, then the question.
    pub const fn order(self) -> u8 {
        match self {
            Self::TakeControl => 0,
            Self::Approval => 1,
            Self::Access => 2,
            Self::Plan => 3,
            Self::Change => 4,
            Self::Issue => 5,
            Self::Question => 6,
        }
    }
}

/// `NeedsYouItem` plus the text its card shows (for labels and tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsYouItem {
    pub key: String,
    pub kind: NeedsYouKind,
    pub text: String,
}

impl NeedsYouItem {
    pub fn new(key: impl Into<String>, kind: NeedsYouKind, text: impl Into<String>) -> Self {
        Self { key: key.into(), kind, text: text.into() }
    }
}

/// `orderNeedsYouItems`: the items in slot order; equal kinds keep the order they came in.
pub fn order_needs_you_items(items: &[NeedsYouItem]) -> Vec<NeedsYouItem> {
    let mut indexed: Vec<(usize, &NeedsYouItem)> = items.iter().enumerate().collect();
    indexed.sort_by_key(|(index, item)| (item.kind.order(), *index));
    indexed.into_iter().map(|(_, item)| item.clone()).collect()
}

/// What the slot shows on this render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsYouSlotView {
    /// The item on show, or `None` when nothing waits.
    pub current: Option<NeedsYouItem>,
    /// Its place, from 0.
    pub index: usize,
    pub count: usize,
}

impl NeedsYouSlotView {
    /// "2 of 3" when more than one item waits; `None` with one item.
    pub fn position_text(&self) -> Option<String> {
        (self.count > 1).then(|| format!("{} of {}", self.index + 1, self.count))
    }
}

/// The slot's state: items, the key the person chose to stay on, the announcement and shown key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NeedsYouSlotState {
    pub items: Vec<NeedsYouItem>,
    /// The key on show (`chosen` in React); `None` before the first resolve.
    pub chosen: Option<String>,
    /// The key last spoken in the live region.
    pub spoken_for: Option<String>,
    /// "Needs you, 2 of 3" when the card on show changed; empty otherwise.
    pub announcement: String,
    /// The shown key as of the last resolve (for focus recovery).
    pub shown_key: Option<String>,
}

impl NeedsYouSlotState {
    /// A slot holding `items`, already resolved (starts on the first in order).
    pub fn new(items: Vec<NeedsYouItem>) -> Self {
        let mut state = Self { items: Vec::new(), ..Self::default() };
        state.items = items;
        let view = state.view();
        state.chosen = view.current.as_ref().map(|item| item.key.clone());
        state.shown_key = state.chosen.clone();
        if view.current.is_some() {
            state.spoken_for = state.chosen.clone();
            state.announcement = if view.count > 1 { format!("Needs you, 1 of {}", view.count) } else { String::new() };
        }
        state
    }

    /// The current view without changing state (for rendering).
    pub fn view(&self) -> NeedsYouSlotView {
        let ordered = order_needs_you_items(&self.items);
        let found = self.chosen.as_ref().and_then(|chosen| ordered.iter().position(|item| &item.key == chosen));
        let index = found.unwrap_or(0);
        let current = ordered.get(index).cloned();
        NeedsYouSlotView { current, index, count: ordered.len() }
    }

    fn update_announcement(&mut self, view: &NeedsYouSlotView) {
        let key = view.current.as_ref().map(|item| item.key.clone());
        if key != self.spoken_for {
            self.spoken_for = key.clone();
            self.announcement = if key.is_some() && view.count > 1 {
                format!("Needs you, {} of {}", view.index + 1, view.count)
            } else {
                String::new()
            };
        }
    }

    fn move_by(&mut self, by: isize) -> NeedsYouSlotView {
        let ordered = order_needs_you_items(&self.items);
        let view = self.view();
        if ordered.is_empty() {
            return view;
        }
        let count = ordered.len() as isize;
        let next = (view.index as isize + by + count).rem_euclid(count) as usize;
        self.chosen = Some(ordered[next].key.clone());
        self.shown_key = self.chosen.clone();
        let next_view = self.view();
        self.update_announcement(&next_view);
        next_view
    }

    /// Moves to the previous item, wrapping to the last.
    pub fn previous(&mut self) -> NeedsYouSlotView {
        self.move_by(-1)
    }

    /// Moves to the next item, wrapping to the first.
    pub fn next(&mut self) -> NeedsYouSlotView {
        self.move_by(1)
    }

    /// Replaces the waiting items. The card on show stays when its key is still waiting; when it
    /// was answered, the slot returns to the first item still waiting. The announcement speaks
    /// only when the card on show changes. When focus was inside the card that went away, focus
    /// moves to the card that took its place, or to the composer when nothing is left.
    pub fn set_items(&mut self, items: Vec<NeedsYouItem>, tx: &mut Tx) {
        let old_view = self.view();
        let old_key = old_view.current.as_ref().map(|item| item.key.clone());
        let focused = tx.focused().map(str::to_owned);
        self.items = items;
        let new_view = self.view();
        let new_key = new_view.current.as_ref().map(|item| item.key.clone());
        if new_view.current.is_some() {
            if self.chosen.as_deref() != new_key.as_deref() {
                self.chosen = new_key.clone();
            }
        } else {
            self.chosen = None;
        }
        self.shown_key = new_key.clone();
        self.update_announcement(&new_view);
        if old_key != new_key
            && let Some(focused) = focused
            && let Some(old) = old_key.as_deref()
            && (focused == needs_you_card_group_key(old) || focused == needs_you_answer_key(old))
        {
            match &new_key {
                Some(key) => tx.focus(needs_you_card_group_key(key), false),
                None => tx.focus(NEEDS_YOU_COMPOSER_KEY, true),
            }
        }
    }
}

/// `useNeedsYouSlot`: a slot with its own choice.
pub fn use_needs_you_slot(items: Vec<NeedsYouItem>) -> NeedsYouSlotState {
    NeedsYouSlotState::new(items)
}

/// `NeedsYouAnnouncer`: where the card on show sits ("Needs you, 2 of 3"), in a polite live
/// region. It speaks only when the card on show changes, never because another item arrived.
pub fn needs_you_announcer(slot: &NeedsYouSlotState, t: &Type, p: &Pal) -> El {
    let mut region = col()
        .key(NEEDS_YOU_ANNOUNCER_KEY)
        .role("status")
        .live_region(LiveRegion::Polite)
        .absolute(0.0, 0.0)
        .w(1.0)
        .h(1.0)
        .clip_rounded(0.0);
    if !slot.announcement.is_empty() {
        region = region.child(text(slot.announcement.clone()).font(t.small).color(p.text));
    }
    region
}

/// `NeedsYouHeader`: the slot's header when more than one item waits: "Needs you · 2 of 3" with
/// Previous and Next. An empty element when one or zero items wait.
pub fn needs_you_header<S: 'static>(
    view: &NeedsYouSlotView,
    p: &Pal,
    t: &Type,
    on_previous: impl Fn(&mut S, &mut Tx) + 'static,
    on_next: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    if view.count <= 1 {
        return el();
    }
    let previous = Button::<S>::new(NEEDS_YOU_PREVIOUS_KEY, "Previous")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::CHEVRON_LEFT)
        .aria_label("Previous")
        .on_press(move |s: &mut S, tx: &mut Tx| on_previous(s, tx))
        .build(p, t);
    let next = Button::<S>::new(NEEDS_YOU_NEXT_KEY, "Next")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::CHEVRON_RIGHT)
        .aria_label("Next")
        .on_press(move |s: &mut S, tx: &mut Tx| on_next(s, tx))
        .build(p, t);
    row()
        .key(NEEDS_YOU_HEADER_KEY)
        .role("navigation")
        .label("Needs you")
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(8.0)
        .child(
            row()
                .items_center()
                .gap(0.0)
                .child(text("Needs you").font(t.small_strong).color(p.text))
                .child(text(" · ").a11y_hidden().font(t.small).color(p.text2))
                .child(
                    text(format!("{} of {}", view.index + 1, view.count))
                        .key(NEEDS_YOU_POSITION_KEY)
                        .font(t.small)
                        .color(p.text2),
                ),
        )
        .child(row().items_center().gap(4.0).child(previous).child(next))
}

/// The focus scope container (`NeedsYouFocusScope`).
pub fn needs_you_scope(children: Vec<El>) -> El {
    let mut scope = col().key(NEEDS_YOU_SCOPE_KEY);
    for child in children {
        scope = scope.child(child);
    }
    scope
}

/// `NeedsYouSlotBody`: the slot container, header, active card, or fallback status line.
pub fn needs_you_slot_body(header: El, card: Option<El>, fallback: Option<El>) -> El {
    let mut body = col().key(NEEDS_YOU_SLOT_KEY).gap(8.0).pb(8.0).child(header);
    if let Some(card) = card {
        body = body.child(col().key(NEEDS_YOU_CARD_KEY).child(card));
    } else if let Some(fallback) = fallback {
        body = body.child(fallback);
    }
    body
}

/// The `NeedsYouHeader` mounted over a slot state, for hosts that store the slot directly.
pub fn needs_you_header_for<S: 'static>(
    slot: &NeedsYouSlotState,
    on_previous: impl Fn(&mut S, &mut Tx) + 'static,
    on_next: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    needs_you_header(&slot.view(), p, t, on_previous, on_next)
}
