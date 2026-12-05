//! `stickyHeaderIsStuck` (`renderer/lib/sticky-section.ts`).

/// A sticky header counts as stuck only once its section has scrolled above it; sub-point
/// rounding is not a scroll.
pub fn sticky_header_is_stuck(section_top: f32, header_top: f32) -> bool {
    header_top - section_top > 1.0
}
