//! The Quote button beside selected text of one finished message (`renderer/lib/selection-quote.ts`,
//! `renderer/components/selection-quote-toolbar.tsx`).
//!
//! A drag costs what it did before: while it runs nothing is stored and the view is not drawn
//! again. The button's place is read from the selection's line boxes only while it shows.

use aiden_composer_core::text_quotes::{QuoteRole, QuoteSource, TextQuoteInput};
use aiden_markdown::MarkdownTheme;
use aiden_protocol::{ChatMessage, ChatRole};
use rune::{Cx, El, Key, KeyEvent, Mods, SelectionChange, Tx, icon, row, text};

use crate::host::TranscriptHost;
use crate::list::{RowSlot, TRANSCRIPT_KEY};
use crate::strings::QUOTE;

/// Key of the floating toolbar (`data-selection-quote-toolbar`).
pub const QUOTE_TOOLBAR_KEY: &str = "selection-quote-toolbar";
/// Key of its button (`data-selection-quote-button`).
pub const QUOTE_BUTTON_KEY: &str = "selection-quote-button";

/// `DEFAULT_TOOLBAR_WIDTH`, `DEFAULT_TOOLBAR_HEIGHT`.
const TOOLBAR_SIZE: [f32; 2] = [86.0, 30.0];
/// `DEFAULT_GAP_PX`: between the toolbar and the selection.
const GAP: f32 = 8.0;
/// `DEFAULT_PADDING_PX`: between the toolbar and the edge of the scroll area.
const PADDING: f32 = 8.0;
/// `MULTI_LINE_HEIGHT_THRESHOLD_PX`: a taller selection counts as several lines.
const MULTI_LINE_HEIGHT: f32 = 32.0;

/// Selected text of one finished message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedQuote {
    /// The row the text is in.
    pub row_key: String,
    pub quote: TextQuoteInput,
    /// Dragged up or to the left.
    pub backward: bool,
    pub button: QuoteButton,
}

/// Whether the Quote button of a selection shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuoteButton {
    Shown,
    /// Escape was pressed; the next [`poll`] takes the button away.
    Hiding,
    /// Hidden until the selection changes.
    Hidden,
}

/// An area in window points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Area {
    /// The area around all `[x, y, w, h]` boxes that are not empty.
    fn around(boxes: &[[f32; 4]]) -> Option<Self> {
        boxes
            .iter()
            .filter(|[_, _, w, h]| *w > 0.0 || *h > 0.0)
            .map(|&[x, y, w, h]| Self { left: x, top: y, right: x + w, bottom: y + h })
            .reduce(|a, b| Self {
                left: a.left.min(b.left),
                top: a.top.min(b.top),
                right: a.right.max(b.right),
                bottom: a.bottom.max(b.bottom),
            })
    }

    fn height(&self) -> f32 {
        self.bottom - self.top
    }

    fn meets(&self, other: &Self) -> bool {
        self.right > other.left && self.left < other.right && self.bottom > other.top && self.top < other.bottom
    }

    fn is_empty(&self) -> bool {
        self.right <= self.left && self.bottom <= self.top
    }
}

/// `QuoteToolbarPlacementInput`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacementInput {
    pub selection: Area,
    pub viewport: Area,
    /// Width and height of the toolbar.
    pub toolbar: [f32; 2],
    pub backward: bool,
    pub multi_line: bool,
}

/// Which side of the selection the toolbar is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

/// `QuoteToolbarPlacement`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub left: f32,
    pub top: f32,
    pub side: Side,
}

fn clamp(value: f32, min: f32, max: f32) -> f32 {
    if max < min { min } else { value.clamp(min, max) }
}

/// `computeQuoteToolbarPlacement`: above a selection of one line or one dragged backward, below a
/// longer one; on the other side when only that has room, and always inside the scroll area. `None`
/// when the selection is scrolled out of it.
pub fn place_toolbar(input: PlacementInput) -> Option<Placement> {
    let PlacementInput { selection, viewport, toolbar: [width, height], backward, multi_line } = input;
    if selection.is_empty() || !selection.meets(&viewport) {
        return None;
    }
    let (above, below) = (selection.top - height - GAP, selection.bottom + GAP);
    let (min_top, max_top) = (viewport.top + PADDING, viewport.bottom - height - PADDING);
    let (fits_above, fits_below) = (above >= min_top, below <= max_top);
    let side = if backward || !multi_line {
        if fits_above || !fits_below { Side::Above } else { Side::Below }
    } else if fits_below || !fits_above {
        Side::Below
    } else {
        Side::Above
    };
    let top = if side == Side::Above { above } else { below };
    let centered = f32::midpoint(selection.left, selection.right) - width / 2.0;
    Some(Placement {
        left: clamp(centered, viewport.left + PADDING, viewport.right - width - PADDING),
        top: clamp(top, min_top, max_top),
        side,
    })
}

/// `data-quote-role`, `data-quote-message-id`: where a quote of `message` is from. `None` for a
/// message that cannot be quoted.
fn quote_source(message: &ChatMessage) -> Option<QuoteSource> {
    let role = match message.role {
        ChatRole::User => QuoteRole::User,
        ChatRole::Assistant => QuoteRole::Assistant,
        ChatRole::System => return None,
    };
    (!message.extra.contains_key("notice")).then(|| QuoteSource::Message { role, message_id: Some(message.id.clone()) })
}

/// `resolveSelectionWithinScope`: the selection, when both its ends are in one finished message.
fn selected_quote<H: TranscriptHost>(host: &H, change: &SelectionChange, tx: &Tx) -> Option<SelectedQuote> {
    let ends = change.virtual_document_selection()?;
    let row_key = ends.start().row_key();
    if ends.end().row_key() != row_key {
        return None;
    }
    let snap = host.transcript();
    let live_tl = crate::list::resolved_live_timeline(host);
    let (plan, _) = crate::stamp_cache::plan_rows_cached(snap, live_tl, host.transcript_ui());
    // The live reply's row is another kind of slot, also while it settles.
    let message = plan.rows.iter().find_map(|slot| match slot {
        RowSlot::Message { index, key } if key == row_key => snap.messages.get(*index),
        _ => None,
    })?;
    let source = quote_source(message)?;
    // The release of a drag tells its ends again and not always the text, which the window has.
    let selection = change.selection().or_else(|| tx.text_selection())?;
    let text = selection.text();
    (!selection.truncated() && !text.trim().is_empty()).then(|| SelectedQuote {
        row_key: row_key.to_owned(),
        quote: TextQuoteInput { source, text: text.to_owned() },
        backward: selection.backward(),
        button: QuoteButton::Shown,
    })
}

/// The transcript's `El::on_selection_change`.
pub(crate) fn selection_changed<H: TranscriptHost>(h: &mut H, change: &SelectionChange, tx: &mut Tx) {
    let mut selected = if change.dragging() { None } else { selected_quote(h, change, tx) };
    let current = &mut h.transcript_ui_mut().selected_quote;
    // The same selection is told again when its text is laid out again. Escape still counts then.
    if let (Some(new), Some(old)) = (&mut selected, &*current)
        && new.row_key == old.row_key
        && new.quote == old.quote
    {
        new.button = old.button;
    }
    if *current == selected {
        tx.live_only();
    } else {
        *current = selected;
    }
}

/// The text selected in the row `key`, for its context menu.
pub(crate) fn selected_in<H: TranscriptHost>(h: &H, key: &str, tx: &Tx) -> Option<TextQuoteInput> {
    // The window can have let go of the text while the transcript was away.
    tx.text_selection()?;
    h.transcript_ui().selected_quote.as_ref().filter(|selected| selected.row_key == key).map(|s| s.quote.clone())
}

/// The app's poll: whether Escape hid the button since the last one.
pub fn poll<H: TranscriptHost>(h: &mut H) -> bool {
    match &mut h.transcript_ui_mut().selected_quote {
        Some(selected) if selected.button == QuoteButton::Hiding => {
            selected.button = QuoteButton::Hidden;
            true
        }
        _ => false,
    }
}

/// The keys of selected text. Shift+F10 opens the message's menu, as a right click on the text does.
/// Escape hides the button until the selection changes and goes on to whatever else hears it; Rune
/// does not draw again for a key that nothing took, so [`poll`] hides the button.
pub fn handle_key<H: TranscriptHost>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Escape => {
            if let Some(selected) = &mut h.transcript_ui_mut().selected_quote
                && selected.button == QuoteButton::Shown
            {
                selected.button = QuoteButton::Hiding;
                tx.request_poll();
            }
            false
        }
        Key::Function(10) if ev.mods == (Mods { shift: true, ..Mods::default() }) => {
            crate::list::open_selected_text_menu(h, tx)
        }
        Key::ContextMenu if ev.mods == Mods::default() => crate::list::open_selected_text_menu(h, tx),
        _ => false,
    }
}

/// Hands `quote` to the message box, and lets the selection go.
pub(crate) fn deliver<H: TranscriptHost>(h: &mut H, quote: TextQuoteInput, tx: &mut Tx) {
    h.transcript_ui_mut().selected_quote = None;
    tx.clear_text_selection();
    h.quote_selection(quote, tx);
}

/// `SelectionQuoteToolbar`, placed in the transcript's root. The toolbar and the message box float
/// over the scroll area, so the button keeps to the part between them, `insets` from its edges.
pub(crate) fn toolbar<H: TranscriptHost + 'static>(
    host: &H,
    cx: &Cx<H>,
    theme: &MarkdownTheme,
    [inset_top, inset_bottom]: [f32; 2],
) -> Option<El> {
    let ui = host.transcript_ui();
    let selected = ui.selected_quote.as_ref().filter(|selected| selected.button == QuoteButton::Shown)?;
    // A menu stands in for the button, unless it hangs from it.
    let menu_from_keys = ui.fork_context_menu.as_ref().map(|menu| menu.anchor_key == QUOTE_TOOLBAR_KEY);
    if menu_from_keys == Some(false) {
        return None;
    }
    let boxes = cx.selection_rects();
    let [x, y, w, h] = cx.window_layout_with(TRANSCRIPT_KEY, |rect| rect)?;
    let viewport = Area { left: x, top: y + inset_top, right: x + w, bottom: y + h - inset_bottom };
    // The menu opens also when its text is scrolled out of sight.
    let selection = Area::around(&boxes)
        .filter(|selection| selection.meets(&viewport))
        .or_else(|| menu_from_keys.map(|_| viewport))?;
    let multi_line = boxes.len() > 1 || selected.quote.text.contains('\n') || selection.height() > MULTI_LINE_HEIGHT;
    let placement = place_toolbar(PlacementInput {
        selection,
        viewport,
        toolbar: cx.layout_size(QUOTE_TOOLBAR_KEY).unwrap_or(TOOLBAR_SIZE),
        backward: selected.backward,
        multi_line,
    })?;
    let bar = row()
        .key(QUOTE_TOOLBAR_KEY)
        .role("toolbar")
        .label("Quote selection")
        .absolute((placement.left - x).round(), (placement.top - y).round())
        .min_w(TOOLBAR_SIZE[0])
        .min_h(TOOLBAR_SIZE[1])
        .padding(2.0)
        .items_center()
        .radius(aiden_theme::generated::RADII.pill)
        .fill(theme.pal.popover)
        .keeps_text_selection()
        // It stands beside the text at once and never slides over from the last selection.
        .instant_changes()
        .child(quote_button::<H>(theme));
    Some(theme.pal.apply_shadows(bar, theme.pal.elevation.popover))
}

fn quote_button<H: TranscriptHost + 'static>(theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    row()
        .key(QUOTE_BUTTON_KEY)
        .role("button")
        .label(QUOTE)
        // Tab would let go of the selected text and take the button away. Shift+F10 is its key.
        .focusable(false)
        .grow(1.0)
        .items_center()
        .justify_center()
        .gap(6.0)
        .px(10.0)
        .py(4.0)
        .radius(aiden_theme::generated::RADII.pill)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .child(icon(&aiden_icons::QUOTE, 14.0).color(p.accent_text).a11y_hidden())
        .child(text(QUOTE).font(rune::TextStyle { weight: 500.0, ..theme.ty.small }).color(p.text).nowrap())
        .on_press(|h: &mut H, tx: &mut Tx| {
            if let Some(selected) = h.transcript_ui_mut().selected_quote.take() {
                deliver(h, selected.quote, tx);
            }
        })
}
