//! port-of: renderer/shared/design-canvas/page-text.test.ts

use aiden_design_core::page_text::{page_text, page_text_str};
use aiden_json::json;

/// ts: pageText squashes every whitespace run, removes Cc and Cf, trims and clips at a surrogate boundary
#[test]
fn page_text_squashes_every_whitespace_run_removes_cc_and_cf_trims_and_clips_at_a_surrogate_boundary() {
    assert_eq!(
        page_text_str("  Price\r\n\tcard\u{000b}\u{000c} here\u{2028}and\u{2029}there  ", 100),
        "Price card here and there"
    );
    assert_eq!(page_text_str("a\u{0000}b\u{007f}c\u{202e}d\u{200b}e\u{2066}f", 100), "abcdef");
    assert_eq!(page_text_str("\n\n", 10), "");
    let clipped = page_text_str("ab😀cd", 3);
    assert!(clipped == "ab" || clipped == "ab😀", "{clipped}");
    assert_eq!(page_text(Some(&json!(42)), 10), None);
    assert_eq!(page_text(None, 10), None);
}

/// ts: a\u0020\u200b\u0020b becomes 'a b', and a clip that lands after a space leaves no trailing space
#[test]
fn space_zwsp_space_becomes_single_space_and_clip_leaves_no_trailing_space() {
    assert_eq!(page_text_str("a \u{200b} b", 10), "a b");
    assert_eq!(page_text_str("abc def", 4), "abc");
    assert_eq!(page_text_str(&"x".repeat(100_000), 80).len(), 80);
}
