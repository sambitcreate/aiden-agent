//! Keyboard focus (design.md 2.11): a 2 px `--focus-ring` (= text-primary), offset +2; flush rows
//! inset it by −2. Text entry never draws a ring: focus changes its fill instead.

use rune::El;

use crate::pal::Pal;

/// The ring width.
pub const RING_WIDTH: f32 = 2.0;
/// The default ring offset.
pub const RING_OFFSET: f32 = 2.0;
/// How far the ring reaches past its control. A box that scrolls or clips cuts off what lies past
/// its edge, so a strip or list whose controls can sit at its edge keeps this much padding there,
/// with the same negative margin so nothing moves.
pub const RING_REACH: f32 = RING_WIDTH + RING_OFFSET;

/// Focus treatments on `El`.
pub trait FocusExt: Sized {
    /// The 2 px ring at +2 px.
    fn focus_default(self, p: &Pal) -> Self;
    /// The 2 px ring inside the box (−2 px), for flush rows.
    fn focus_inset(self, p: &Pal) -> Self;
    /// The 2 px ring at an explicit offset.
    fn focus_offset(self, p: &Pal, offset: f32) -> Self;
    /// Text entry: no ring; focus switches the fill to `fill`.
    fn focus_text_entry(self, fill: rune::Color) -> Self;
}

impl FocusExt for El {
    fn focus_default(self, p: &Pal) -> Self {
        self.focus_offset(p, RING_OFFSET)
    }

    fn focus_inset(self, p: &Pal) -> Self {
        self.focus_offset(p, -RING_OFFSET)
    }

    fn focus_offset(self, p: &Pal, offset: f32) -> Self {
        self.focus_ring(RING_WIDTH, offset, p.focus_ring)
    }

    fn focus_text_entry(self, fill: rune::Color) -> Self {
        self.no_focus_ring().focus_fill(fill)
    }
}
