//! Aiden's own screen-source picker (Linux X11) (`renderer/components/assistant/live-screen-source-picker.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, row};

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
    let mut list = col().key("live-screen-source-picker").role("radiogroup").label("Share your screen").gap(4.0);
    for source in sources {
        let id = source.id.clone();
        let cb = on_action.clone();
        list = list.child(
            Button::new(format!("live-source-{}", source.id.replace(':', "-")), source.name.clone())
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| cb(s, LiveScreenSourceAction::Choose(id.clone())))
                .build(p, t)
                .role("radio")
                .label(source.name.clone()),
        );
    }
    let cb = on_action;
    let cancel = Button::new("live-source-cancel", "Cancel")
        .variant(Variant::Muted)
        .size(Size::Small)
        .on_press(move |s: &mut S, _tx| cb(s, LiveScreenSourceAction::Cancel))
        .build(p, t);
    Some(list.child(row().child(cancel)))
}
