//! `SettingsSubpage` (`settings-page.tsx`): the page that takes the place of a whole Settings page
//! while it is open. A Back button, one level 1 heading that can take focus, and optionally a
//! description, a leading icon, a status line and an action.

use rune::{El, Tx, col, row, text};

use crate::Motion;
use crate::components::Handler;
use crate::components::button::{Button, Size, Variant};
use crate::pal::Pal;
use crate::typo::Type;

/// The Settings content's scroll area, which every subpage opens at the top of.
pub const SETTINGS_CONTENT_KEY: &str = "settings-content";

/// What a subpage opens with: the content at its top and focus on the heading.
pub fn enter_settings_subpage(heading_key: &str, tx: &mut Tx) {
    tx.scroll_to_instant(SETTINGS_CONTENT_KEY, 0.0, 0.0);
    tx.focus_when_shown(heading_key, false);
}

/// Goes back from a subpage: focus returns to the control that opened it.
pub fn leave_settings_subpage(opener_key: impl Into<String>, tx: &mut Tx) {
    let ring = tx.focus_visible();
    tx.focus_when_shown(opener_key, ring);
}

/// The Back button of a [`SettingsSubpage`].
pub struct SubpageBack<S> {
    pub key: &'static str,
    pub label: &'static str,
    /// The button's name when its label alone doesn't say where it goes.
    pub name: Option<&'static str>,
    pub on_press: Handler<S>,
}

/// One subpage. `gap` is the space between its parts.
pub struct SettingsSubpage<'a, S> {
    pub key: String,
    pub back: SubpageBack<S>,
    pub heading_key: &'static str,
    pub title: &'a str,
    pub description: &'a str,
    /// Cuts the title and the description to one line each.
    pub truncate: bool,
    pub leading: Option<El>,
    /// The status line under the description.
    pub meta: Option<El>,
    pub action: Option<El>,
    pub gap: f32,
}

impl<S: 'static> SettingsSubpage<'_, S> {
    /// Builds the page around `body`.
    pub fn build(self, body: Vec<El>, m: &Motion, p: &Pal, t: &Type) -> El {
        let mut back = Button::new(self.back.key, self.back.label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::CHEVRON_LEFT)
            .tint(p.text2)
            .reduced(m.reduced)
            .on_press(self.back.on_press);
        if let Some(name) = self.back.name {
            back = back.aria_label(name);
        }

        // `.settings-page-heading` without its bottom margin.
        let mut title = text(self.title.to_owned())
            .key(self.heading_key)
            .role("heading")
            .level(1)
            .label(self.title.to_owned())
            .focusable(true)
            .tab_index(-1)
            .no_focus_ring()
            .font(t.settings_h1)
            .color(p.text);
        let mut description = text(self.description.to_owned()).font(t.small.lh(t.small.size * 1.5)).color(p.text2);
        if self.truncate {
            title = title.truncate();
            description = description.truncate();
        } else {
            title = title.wrap();
            description = description.wrap();
        }
        let copy = col()
            .grow(1.0)
            .min_w(0.0)
            .child(title)
            .child(description.mt(6.0))
            .children(self.meta.map(|meta| row().w_full().min_w(0.0).mt(6.0).child(meta)));
        let header = row()
            .key(format!("{}-header", self.key))
            .mx(4.0)
            .min_w(0.0)
            .items_center()
            .gap(16.0)
            .children(self.leading)
            .child(copy)
            .children(self.action);

        col()
            .key(self.key)
            .w_full()
            .min_w(0.0)
            .gap(self.gap)
            // `-ml-2`: the chevron lines up with the page's edge.
            .child(row().ml(-8.0).child(back.build(p, t)))
            .child(header)
            .children(body)
    }
}
