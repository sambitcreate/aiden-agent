//! `stickyHeaderIsStuck` and `useStickySectionCollapse` (`renderer/lib/sticky-section.ts`).

/// Composites a translucent layer over an opaque surface (`linear-gradient(top, top), base`) in
/// sRGB (matching CSS/browser compositing) so a stuck header stays opaque on its surface and on
/// hover/focus and scrolled text never bleeds through.
pub(crate) fn opaque_over(top: rune::Color, base: rune::Color) -> rune::Color {
    let a = top.a.clamp(0.0, 1.0);
    let mix = |fg: f32, dst: f32| -> f32 {
        let fg_s = lin_to_srgb(fg);
        let dst_s = lin_to_srgb(dst);
        srgb_to_lin(fg_s * a + dst_s * (1.0 - a))
    };
    rune::Color { r: mix(top.r, base.r), g: mix(top.g, base.g), b: mix(top.b, base.b), a: 1.0 }
}

fn lin_to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn srgb_to_lin(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// A sticky header counts as stuck only once its section has scrolled above it; sub-point
/// rounding is not a scroll.
pub fn sticky_header_is_stuck(section_top: f32, header_top: f32) -> bool {
    header_top - section_top > 1.0
}

/// Viewport and section geometry measured right before a sticky disclosure collapses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyCollapseGeometry {
    /// Whether the transcript is following the tail (`[data-follow="true"]`).
    pub follow: bool,
    /// Viewport top edge (`viewport.getBoundingClientRect().top`).
    pub viewport_top: f32,
    /// Viewport bottom edge (`viewport.getBoundingClientRect().bottom`).
    pub viewport_bottom: f32,
    /// Sticky top inset reserved by the toolbar (`--scroll-area-sticky-top`).
    pub sticky_top: f32,
    /// Section top edge (`section.getBoundingClientRect().top`).
    pub section_top: f32,
    /// Header top edge (`header.getBoundingClientRect().top`).
    pub header_top: f32,
    /// Header bottom edge (`header.getBoundingClientRect().bottom`).
    pub header_bottom: f32,
}

/// Actions to perform once a sticky section finishes collapsing (`restoreAfterCollapse`). Focus
/// return lives in the activity feed's trail (`on_focus_within_change`), where it sees the
/// focused trail go away.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickyCollapseOutcome {
    /// Scroll the section back to the top of the reading area (`scrollIntoView({ block: "start", behavior: "auto" })`).
    pub restore_scroll: bool,
}

/// Per-section collapse scroll restoration (`useStickySectionCollapse`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickySectionCollapse {
    was_open: bool,
    restore_pending: bool,
    /// Cumulative number of scroll restorations triggered for this section.
    pub restore_count: usize,
    /// Whether focus inside the trail showed keyboard focus (`:focus-visible`), so focus handed
    /// back to the header after an automatic collapse shows it too.
    pub trail_focus_ring: bool,
}

impl StickySectionCollapse {
    /// Whether the section was open at the last reconcile.
    pub fn was_open(&self) -> bool {
        self.was_open
    }

    /// Whether collapsing with `geom` should scroll the section back into view.
    pub fn should_restore_collapse(automatic: bool, geom: StickyCollapseGeometry) -> bool {
        if automatic {
            if geom.follow {
                return false;
            }
            let reading_top = geom.viewport_top + geom.sticky_top.max(0.0);
            if geom.header_bottom <= reading_top || geom.header_top >= geom.viewport_bottom {
                return false;
            }
        }
        sticky_header_is_stuck(geom.section_top, geom.header_top)
    }

    /// Call just before a collapse; remembers whether the header was stuck (`noteCollapse`).
    pub fn note_collapse(&mut self, automatic: bool, geom: StickyCollapseGeometry) {
        self.restore_pending = Self::should_restore_collapse(automatic, geom);
    }

    /// Reconciles an open -> closed transition (`DisclosureCollapseBoundary` + `restoreAfterCollapse`).
    pub fn sync_open(&mut self, open: bool, geom: Option<StickyCollapseGeometry>) -> StickyCollapseOutcome {
        let was_open = self.was_open;
        self.was_open = open;
        if !(was_open && !open) {
            return StickyCollapseOutcome::default();
        }
        if !self.restore_pending
            && let Some(g) = geom
        {
            self.note_collapse(true, g);
        }
        let restore_scroll = std::mem::take(&mut self.restore_pending);
        if restore_scroll {
            self.restore_count += 1;
        }
        StickyCollapseOutcome { restore_scroll }
    }
}
