//! Aiden's own screen-source picker (Linux X11) (`renderer/components/assistant/live-screen-source-picker.tsx`).

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, icon, row, text};

/// One source offered by Aiden's picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveScreenSource {
    /// Source id (`screen:…` or `window:…`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Base64 thumbnail data URL, when available.
    pub thumbnail: String,
}

/// Actions from the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveScreenSourceAction {
    /// The person chose a source.
    Choose(String),
    /// The picker was cancelled.
    Cancel,
}

/// Renders the radios and Cancel; returns None when there is nothing to choose.
pub fn live_screen_source_picker<S: 'static>(
    sources: &[LiveScreenSource],
    on_action: impl Fn(&mut S, LiveScreenSourceAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if sources.is_empty() {
        return None;
    }
    let mut list = col()
        .key("live-screen-source-picker")
        .role("radiogroup")
        .label("Share your screen")
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    for source in sources {
        let id = source.id.clone();
        let cb = on_action.clone();
        let glyph = if source.id.starts_with("screen:") { &lucide::MONITOR } else { &lucide::APP_WINDOW };
        list = list.child(
            row()
                .key(format!("live-source-{}", source.id.replace(':', "-")))
                .role("radio")
                .label(source.name.clone())
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .px(10.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(p.control)
                .hover_fill(p.control_hover)
                .focusable(true)
                .press_on_return()
                .on_press(move |s: &mut S| cb(s, LiveScreenSourceAction::Choose(id.clone())))
                .child(icon(glyph, 16.0).color(p.text2).a11y_hidden())
                .child(text(source.name.clone()).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0)),
        );
    }
    let cb = on_action;
    let cancel = Button::new("live-source-cancel", "Cancel")
        .variant(Variant::Muted)
        .size(Size::Small)
        .on_press(move |s: &mut S, _tx| cb(s, LiveScreenSourceAction::Cancel))
        .build(p, t);
    Some(col().w_full().min_w(0.0).gap(12.0).child(list).child(row().w_full().justify_end().child(cancel)))
}
