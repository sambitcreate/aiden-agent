//! Shared Bot card chrome (`renderer/components/bots/bot-notice-card.tsx`, `receipt-line.tsx`,
//! `suggestion-card.tsx`, and `approval-card-parts.tsx`'s `AskCard`/`ApprovalActions`).
//!
//! Every one of these cards asks the person for a decision (allow, connect, take over, accept a
//! proposal), so it carries the `"you"` Live guard marker and Aiden Live never presses anything
//! inside it, including menus they open. Status lives in the icon's fill, never in a coloured
//! border.

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{Ink, Step, badge, styled};
use aiden_ui::pal::{Pal, Tone};
use aiden_ui::typo::Type;
use rune::{Align, Color, El, Icon, Side, Tx, col, el, icon, row, text};

use crate::live_guard::live_guard_you;

/// `BotNoticeTone`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticeTone {
    #[default]
    Neutral,
    Warning,
    Red,
    Green,
}

impl NoticeTone {
    /// The soft status fill and ink for the icon tile.
    pub fn colors(self, p: &Pal) -> (Color, Color) {
        match self {
            Self::Neutral => (p.control, p.text2),
            Self::Warning => (p.status(Tone::Warning).surface, p.status(Tone::Warning).ink),
            Self::Red => (p.status(Tone::Red).surface, p.status(Tone::Red).ink),
            Self::Green => (p.status(Tone::Green).surface, p.status(Tone::Green).ink),
        }
    }
}

/// Everything `BotNoticeCard` draws.
pub struct NoticeCard {
    pub key: String,
    /// The card's accessible name.
    pub label: String,
    /// `"group"` (default) or `"alert"`.
    pub role: &'static str,
    pub icon: Option<(&'static Icon, NoticeTone)>,
    /// A ready-made tile instead, such as a connection's app icon.
    pub icon_tile: Option<El>,
    pub title: String,
    /// Supporting text under the title.
    pub body: Option<El>,
    pub actions: Vec<El>,
    /// Pending decisions above the composer float like the workspace approval card.
    pub elevated: bool,
}

impl NoticeCard {
    pub fn new(key: impl Into<String>, label: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            role: "group",
            icon: None,
            icon_tile: None,
            title: title.into(),
            body: None,
            actions: Vec::new(),
            elevated: false,
        }
    }

    pub fn role(mut self, role: &'static str) -> Self {
        self.role = role;
        self
    }

    pub fn icon(mut self, icon: &'static Icon, tone: NoticeTone) -> Self {
        self.icon = Some((icon, tone));
        self
    }

    pub fn icon_tile(mut self, tile: El) -> Self {
        self.icon_tile = Some(tile);
        self
    }

    pub fn body(mut self, body: El) -> Self {
        self.body = Some(body);
        self
    }

    pub fn actions(mut self, actions: Vec<El>) -> Self {
        self.actions = actions;
        self
    }

    pub fn elevated(mut self, elevated: bool) -> Self {
        self.elevated = elevated;
        self
    }
}

/// `BotNoticeCard`: soft status icon tile, short title, quiet supporting text, actions at the
/// trailing edge. Carries the `"you"` Live guard (`data-live-guard="you"`).
pub fn notice_card(card: NoticeCard, p: &Pal, t: &Type) -> El {
    let mut tile: Option<El> = card.icon_tile;
    if tile.is_none()
        && let Some((glyph, tone)) = card.icon
    {
        let (fill, ink) = tone.colors(p);
        tile = Some(
            el().key("notice-icon")
                .size(32.0, 32.0)
                .radius(16.0)
                .fill(fill)
                .items_center()
                .justify_center()
                .a11y_hidden()
                .child(icon(glyph, 16.0).color(ink)),
        );
    }
    let mut text_col =
        col().min_w(0.0).grow(1.0).pt(4.0).gap(2.0).child(styled(card.title, Step::SmallStrong, Ink::Primary, p, t));
    if let Some(body) = card.body {
        text_col = text_col.child(body);
    }
    let mut head = row().items_start().gap(10.0).min_w(0.0);
    if let Some(tile) = tile {
        head = head.child(tile);
    }
    head = head.child(text_col);
    let mut root = col()
        .key(card.key)
        .role(card.role)
        .label(card.label)
        .min_w(0.0)
        .radius(RADII.card)
        .padding(12.0)
        .fill(if card.elevated { p.popover } else { p.well })
        .child(head);
    if card.elevated {
        for shadow in p.elevation.popover {
            root = root.box_shadow(aiden_ui::pal::to_shadow(shadow));
        }
    }
    if !card.actions.is_empty() {
        let mut actions = row().flex_wrap().items_center().justify_end().gap(8.0).mt(10.0);
        for action in card.actions {
            actions = actions.child(action);
        }
        root = root.child(actions);
    }
    live_guard_you(root)
}

/// A receipt line's trailing action (`ReceiptAction`).
pub struct ReceiptActionSpec {
    pub key: String,
    pub label: String,
    /// A fuller accessible name when the label alone is ambiguous.
    pub aria_label: Option<String>,
    pub disabled: bool,
}

/// `ReceiptLine`: one quiet, centred line for something that already happened, with its trailing
/// links separated by `·`.
pub fn receipt_line<S: 'static>(
    key: &str,
    icon_glyph: Option<&'static Icon>,
    text_content: &str,
    actions: Vec<(ReceiptActionSpec, Option<Box<dyn Fn(&mut S, &mut Tx)>>)>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = row().key(key).flex_wrap().items_center().justify_center().gap(6.0).py(4.0).min_w(0.0);
    if let Some(glyph) = icon_glyph {
        root = root.child(el().a11y_hidden().child(icon(glyph, 14.0).color(p.text3)));
    }
    root = root.child(styled(text_content, Step::Small, Ink::Tertiary, p, t));
    for (spec, on_press) in actions {
        root = root.child(text("·").font(t.small).color(p.text3));
        let label = spec.aria_label.clone().unwrap_or_else(|| spec.label.clone());
        let mut button = Button::<S>::new(spec.key, spec.label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .aria_label(label)
            .disabled(spec.disabled);
        if let Some(handler) = on_press {
            button = button.on_press(move |s: &mut S, tx: &mut Tx| handler(s, tx));
        }
        root = root.child(button.build(p, t));
    }
    root
}

/// `SuggestionCard`: a Bot's offer to add a routine, skill or lesson, with Not now and Add.
#[allow(clippy::too_many_arguments)]
pub fn suggestion_card<S: 'static>(
    key: &str,
    label: &str,
    icon_glyph: &'static Icon,
    title: &str,
    body: Option<El>,
    busy: bool,
    adding: bool,
    on_add: impl Fn(&mut S, &mut Tx) + 'static,
    on_not_now: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let not_now = Button::<S>::new(format!("{key}-not-now"), "Not now")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(busy)
        .on_press(move |s: &mut S, tx: &mut Tx| on_not_now(s, tx))
        .build(p, t);
    let add_label = if adding { "Adding…" } else { "Add" };
    let add = Button::<S>::new(format!("{key}-add"), add_label)
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(busy)
        .on_press(move |s: &mut S, tx: &mut Tx| on_add(s, tx))
        .build(p, t);
    let mut card = NoticeCard::new(key, label, title).icon(icon_glyph, NoticeTone::Neutral);
    card.body = body;
    card.actions = vec![not_now, add];
    notice_card(card, p, t)
}

/// The ask card's frame for cards that ask like tool approvals: a large avatar/icon tile, an
/// optional quiet eyebrow, the question, the body, and Deny/Allow at the foot. Marked `"you"`.
#[allow(clippy::too_many_arguments)]
pub fn ask_card(
    key: &str,
    label: &str,
    tile: El,
    eyebrow: Option<String>,
    title: El,
    body: Option<El>,
    error: Option<&str>,
    actions: El,
    p: &Pal,
    t: &Type,
) -> El {
    let mut top = col().items_center().gap(6.0).child(tile);
    if let Some(eyebrow) = eyebrow {
        top = top.child(styled(eyebrow, Step::Small, Ink::Tertiary, p, t));
    }
    top = top.child(title);
    let mut root = col()
        .key(key)
        .role("group")
        .label(label)
        .min_h(0.0)
        .radius(RADII.composer)
        .fill(p.popover)
        .padding(16.0)
        .child(top);
    if let Some(body) = body {
        root = root.child(body);
    }
    if let Some(error) = error {
        root = root.child(styled(error, Step::Small, Ink::Red, p, t).role("alert").mt(6.0).w_full().justify_center());
    }
    root = root.child(actions);
    live_guard_you(root)
}

/// One remember option in `ApprovalActions`' chevron menu (`Always for this folder`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RememberOption {
    pub key: String,
    pub label: String,
    /// One line on what it covers and where to undo it.
    pub hint: String,
}

/// `DropdownMenuContent`'s frame: floats beside its trigger with the popover shadow, and closes on
/// Escape or a press outside, handing focus back to the trigger.
pub fn popup_menu<S: 'static>(
    menu: El,
    anchor: &str,
    side: Side,
    align: Align,
    p: &Pal,
    dismiss: impl Fn(&mut S) + 'static,
) -> El {
    let trigger = anchor.to_owned();
    let mut menu = menu
        .min_w(192.0)
        .padding(4.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(anchor.to_owned(), side, align, 6.0)
        .raise()
        .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
            dismiss(s);
            tx.focus(trigger.clone(), tx.focus_visible());
        });
    for shadow in p.elevation.popover {
        menu = menu.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    menu
}

/// A `Badge` with the green Connected state (used by connect cards).
pub fn connected_badge(p: &Pal, t: &Type) -> El {
    badge("Connected ✓", aiden_ui::components::text::BadgeColor::Green, false, p, t)
}

/// The accent button used by pending decisions.
pub fn accent_button<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    aria: Option<String>,
    disabled: bool,
    p: &Pal,
    t: &Type,
) -> Button<S> {
    let mut b = Button::new(key, label).variant(Variant::Accent).size(Size::Small).disabled(disabled);
    if let Some(aria) = aria {
        b = b.aria_label(aria);
    }
    let _ignored = (p, t);
    b
}
