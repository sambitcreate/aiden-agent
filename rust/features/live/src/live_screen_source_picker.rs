//! Aiden's own screen-source picker, for Linux under X11, where the desktop offers no picker of its
//! own (`LiveScreenSourcePicker`, `renderer/components/assistant/assistant-live.tsx`).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::controls::{option_key, radio_dot, radio_roving};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::text::glyph;
use aiden_ui::focus::FocusExt;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Tx, col, el, row, text};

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
    /// The person marked a source; nothing is shared yet.
    Select(String),
    /// Share this source.
    Choose(String),
    /// The picker was cancelled.
    Cancel,
}

/// The picker's dialog.
pub const LIVE_PICKER_KEY: &str = "live-picker-dialog";
const GROUP_KEY: &str = "live-screen-source-picker";
/// What the cards' keys start with.
const CARD_KEY: &str = "live-source";
/// The space between two cards, and between two rows of them.
const CARD_GAP: f32 = 8.0;

/// What a source is called in its card's key.
fn slug(id: &str) -> String {
    id.replace(':', "-")
}

/// The height of a card's picture well (`aspect-[16/10]`) in a dialog of `width`: half of what the
/// dialog's sides (24, and 8 of its body, each) and the gap leave, less the card's own sides (8 each).
fn well_height(width: f32) -> f32 {
    ((width - 64.0 - CARD_GAP) / 2.0 - 16.0) / 1.6
}

/// What the picker draws from.
#[derive(Clone, Copy, Debug)]
pub struct LiveScreenSourceLook<'a> {
    /// The marked source; the first one until the person marks another, so Share works at once.
    pub selected: Option<&'a str>,
    /// The window it opens in.
    pub viewport: (f32, f32),
}

/// The dialog with every screen and window as a radio card, Cancel and Share; `None` when there is
/// nothing to choose. `thumbnail` gives a source's picture once it can be drawn.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn live_screen_source_picker<S: 'static>(
    sources: &[LiveScreenSource],
    look: LiveScreenSourceLook<'_>,
    thumbnail: impl Fn(&LiveScreenSource) -> Option<rune::Image>,
    on_action: impl Fn(&mut S, LiveScreenSourceAction) + Clone + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let first = sources.first()?;
    let selected = look.selected.filter(|id| sources.iter().any(|source| source.id == *id)).unwrap_or(&first.id);
    let ids: Rc<[String]> = sources.iter().map(|source| source.id.clone()).collect();
    let slugs: Vec<String> = sources.iter().map(|source| slug(&source.id)).collect();
    let well = well_height(DialogSize::Large.width(look.viewport.0));
    let mut group = col()
        .key(GROUP_KEY)
        .role("radiogroup")
        .label("Screens and windows")
        .w_full()
        .min_w(0.0)
        .gap(CARD_GAP)
        .focus_group();
    for (line, pair) in sources.chunks(2).enumerate() {
        let mut cards = row().w_full().equal_columns(2).gap(CARD_GAP);
        for (place, source) in pair.iter().enumerate() {
            let (mark, rove) = (on_action.clone(), on_action.clone());
            let (id, ids) = (source.id.clone(), ids.clone());
            let card = source_card(source, source.id == selected, thumbnail(source), well, p, t)
                .on_press(move |s: &mut S| mark(s, LiveScreenSourceAction::Select(id.clone())))
                .on_key(radio_roving(CARD_KEY, &slugs, line * 2 + place, move |s: &mut S, to| {
                    if let Some(id) = ids.iter().find(|id| slug(id) == to) {
                        rove(s, LiveScreenSourceAction::Select(id.clone()));
                    }
                }));
            cards = cards.child(card);
        }
        group = group.child(cards);
    }

    // The setup dialog stays open under this one, so it is a modal of its own.
    let mut state = DialogState::new();
    state.open = true;
    let cancel = {
        let on_action = on_action.clone();
        move |s: &mut S, _: &mut Tx| on_action(s, LiveScreenSourceAction::Cancel)
    };
    let share = selected.to_owned();
    let footer = dialog_footer(
        DialogActions::<S> {
            key: LIVE_PICKER_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some("Share"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(cancel.clone()),
            on_confirm: Box::new(move |s, _| on_action(s, LiveScreenSourceAction::Choose(share.clone()))),
        },
        &state,
        p,
        t,
    );
    let frame = DialogFrame {
        key: LIVE_PICKER_KEY,
        title: "Choose what to share",
        description: Some("Aiden sees one frame a second, only while Live runs."),
        size: DialogSize::Large,
        layer: DialogLayer::Modal,
        viewport: look.viewport,
    };
    Some(dialog(frame, &state, group, Some(footer), cancel, m, p, t))
}

/// One source: its picture (or the mark of its kind) over its radio, name and kind.
fn source_card(
    source: &LiveScreenSource,
    checked: bool,
    picture: Option<rune::Image>,
    height: f32,
    p: &Pal,
    t: &Type,
) -> El {
    let screen = source.id.starts_with("screen:");
    let kind = if screen { "Screen" } else { "Window" };
    let mut well = el()
        .w_full()
        .h(height)
        .items_center()
        .justify_center()
        .clip_rounded(RADII.control)
        .fill(p.control)
        .a11y_hidden();
    well = match picture {
        Some(image) => well.child(el().w_full().h_full().pixels_fit(image.pixels(), rune::SurfaceFit::Fit)),
        None => well.child(glyph(if screen { &lucide::MONITOR } else { &lucide::APP_WINDOW }, 24.0, p.text3)),
    };
    col()
        .key(option_key(CARD_KEY, &slug(&source.id)))
        .role("radio")
        .label(format!("{} {kind}", source.name))
        .checked(checked)
        .focus_selected(checked)
        .focusable(true)
        .press_on_return()
        .min_w(0.0)
        .gap(8.0)
        .padding(8.0)
        .radius(RADII.control)
        .fill(if checked { p.list_selection } else { p.well })
        .hover_fill(if checked { p.list_selection } else { p.list_hover })
        .focus_default(p)
        .child(well)
        .child(
            row().w_full().min_w(0.0).items_center().gap(8.0).child(radio_dot(checked, p)).child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(source.name.clone()).font(t.regular).color(p.text).truncate())
                    .child(text(kind).font(t.small).color(p.text2)),
            ),
        )
}
