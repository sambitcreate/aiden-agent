//! `ShortcutHint` (`renderer/features/bots/bot-sidebar.tsx:116-133`): the keys that open a Bot,
//! shown while ⌘ is held.

use aiden_theme::generated::RADII;
use aiden_ui::typo::{TABULAR, weight};
use aiden_ui::{Pal, Type};
use rune::{El, TextStyle, row, text};

/// A pill over the ••• button, so no row grows. The pinned Bot's sits at the top (`top-2`), the
/// others' in the middle.
pub(crate) fn shortcut_hint(p: &Pal, t: &Type, bot_id: &str, shortcut: &str, pinned: bool) -> El {
    let place = row().key(format!("row-hint-place-{bot_id}")).a11y_hidden();
    let place = if pinned {
        place.pin(None, Some(8.0), Some(6.0), None)
    } else {
        place.pin(None, Some(0.0), Some(6.0), Some(0.0)).items_center()
    };
    let font = TextStyle { weight: weight::MEDIUM, ..t.mini }.features(TABULAR);
    place.child(
        row()
            .key(format!("row-hint-{bot_id}"))
            .min_h(20.0)
            .min_w(32.0)
            .px(6.0)
            .py(2.0)
            .items_center()
            .justify_center()
            .radius(RADII.pill)
            .fill(p.control)
            .child(text(shortcut.to_owned()).font(font).color(p.text3)),
    )
}
