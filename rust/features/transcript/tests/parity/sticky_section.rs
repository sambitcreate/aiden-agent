//! port-of: renderer/lib/sticky-section.test.ts

use aiden_feature_transcript::sticky::sticky_header_is_stuck;

/// ts: a header counts as stuck only once its section has scrolled above it
#[test]
fn a_header_is_stuck_only_once_its_section_scrolled_above_it() {
    assert!(!sticky_header_is_stuck(120.0, 120.0), "resting at the top of its own section");
    assert!(!sticky_header_is_stuck(120.0, 120.5), "sub-point rounding is not a scroll");
    assert!(sticky_header_is_stuck(-400.0, 48.0), "the section began above the sticky line");
}
