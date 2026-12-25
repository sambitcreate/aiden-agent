//! `BotNoticeCard` (`renderer/components/bots/bot-notice-card.tsx`): something a Bot tells the
//! person, with the answers they can give.

use aiden_theme::generated::RADII;
use rune::{Color, El, Icon, col, el, icon, row};

use crate::components::text::{Ink, Step, styled};
use crate::live_guard::live_guard_you;
use crate::pal::{Pal, Tone};
use crate::typo::Type;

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
            root = root.box_shadow(crate::pal::to_shadow(shadow));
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
