//! The "Scroll to bottom" button over the scrollport (`ui.tsx` `ScrollToBottomButton`).
//!
//! The button sits in a [`rune::RetainedRegion`] of its own, so its show delay redraws the button
//! alone. The layer mounts when the reader leaves the end and goes when they come back; both redraw
//! the view anyway, as the live rows pause while the reader is far from them. Until the delay is
//! over the island is laid out at the button's size and empty.

use aiden_markdown::MarkdownTheme;
use aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, Tx, col, el, row};

use crate::host::TranscriptHost;
use crate::list::{JUMP_BUTTON_GAP, JUMP_COLUMN_KEY, JUMP_LAYER_KEY, SCROLL_KEY, column_gutter_for};
use crate::strings::SCROLL_TO_BOTTOM;
use crate::ui::TranscriptUi;

/// The island the button redraws in.
pub const JUMP_ISLAND_KEY: &str = "transcript-jump-island";
/// `Size::Medium`'s icon-only edge, the island's fixed side.
const JUMP_BUTTON_SIDE: f32 = 32.0;

impl TranscriptUi {
    /// Redraws what a deadline of [`TranscriptUi::tick`] that came due changed only by the clock.
    /// The jump button's show delay redraws its island and returns false; anything else returns
    /// true, and the whole view must be drawn. Assistive technology always gets the whole view.
    pub fn redraw_due(&self, due: f64, tx: &mut Tx) -> bool {
        let jump = self.far && self.far_since.is_some_and(|since| since + JUMP_BUTTON_SHOW_DELAY_MS == due);
        if !jump || !self.jump_island.is_mounted() || tx.assistive_technology() {
            return true;
        }
        tx.invalidate_region(self.jump_island.token());
        false
    }
}

/// The button's layer. It floats over the scrollport like the footer, centred on the same chat
/// column as the composer (`.aiden-dock-inset.chat-content-column`), so a classic scrollbar's
/// gutter moves both alike.
pub(crate) fn jump_layer<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    layer_width: f32,
    gutter: f32,
    max_width: Option<f32>,
    lift: f32,
) -> El {
    let (p, t, reduced) = (theme.pal, theme.ty, theme.reduced_motion);
    let island = host
        .transcript_ui()
        .jump_island
        .view(JUMP_ISLAND_KEY, move |h: &H, _| {
            if h.transcript_ui().jump_visible(h.now_ms()) { jump_button::<H>(&p, &t, reduced) } else { el() }
        })
        .size(JUMP_BUTTON_SIDE, JUMP_BUTTON_SIDE);
    let mut column = col()
        .key(JUMP_COLUMN_KEY)
        .w_full()
        .px(column_gutter_for(layer_width, max_width))
        .pb(lift + JUMP_BUTTON_GAP)
        .items_center()
        .child(island);
    if let Some(max_w) = max_width {
        column = column.max_w(max_w);
    }
    row().key(JUMP_LAYER_KEY).pin(Some(0.0), None, Some(gutter), Some(0.0)).justify_center().child(column)
}

fn jump_button<H: TranscriptHost + 'static>(p: &aiden_ui::Pal, t: &aiden_ui::Type, reduced: bool) -> El {
    // `bg-popover/95 shadow-popover hover:bg-popover` (`ui.tsx` ScrollToBottomButton).
    let mut jump = Button::<H>::new("transcript-jump", SCROLL_TO_BOTTOM)
        .variant(Variant::Filled)
        .size(Size::Medium)
        .icon(&aiden_icons::lucide::ARROW_DOWN_TO_LINE)
        .icon_only()
        .reduced(reduced)
        .on_press(move |h, tx| {
            if reduced {
                tx.scroll_to_bottom_instant(SCROLL_KEY);
            } else {
                tx.scroll_to_bottom(SCROLL_KEY);
            }
            let now = h.now_ms();
            h.transcript_ui_mut().set_far(false, now);
        })
        .build(p, t)
        .help(SCROLL_TO_BOTTOM)
        .fill(p.popover.alpha(0.95))
        .hover_fill(p.popover);
    for shadow in aiden_ui::Pal::shadows(p.elevation.popover) {
        jump = jump.box_shadow(shadow);
    }
    jump
}
