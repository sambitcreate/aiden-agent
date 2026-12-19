//! port-of: renderer/lib/relative-time.test.ts
//!
//! The TS test compares with `Intl.RelativeTimeFormat(undefined, { numeric: "auto" })`; these are
//! that formatter's en-US labels.

use aiden_feature_composer::format::format_relative_time;

/// `Date.parse("2026-10-12T12:00:00Z")`.
const NOW: i64 = 1_791_806_400_000;

/// ts: relative labels pick the unit by distance, in the past and the future
#[test]
fn relative_labels_pick_the_unit_by_distance_in_the_past_and_the_future() {
    assert_eq!(format_relative_time(NOW - 30_000, NOW), "30 seconds ago");
    assert_eq!(format_relative_time(NOW + 5 * 60_000, NOW), "in 5 minutes");
    assert_eq!(format_relative_time(NOW - 2 * 3_600_000, NOW), "2 hours ago");
    assert_eq!(format_relative_time(NOW - 3 * 86_400_000, NOW), "3 days ago");
}

/// ts: unit boundaries switch at 90 seconds, 90 minutes and 36 hours
#[test]
fn unit_boundaries_switch_at_90_seconds_90_minutes_and_36_hours() {
    assert_eq!(format_relative_time(NOW - 89_000, NOW), "89 seconds ago");
    assert_eq!(format_relative_time(NOW - 95_000, NOW), "2 minutes ago");
    assert_eq!(format_relative_time(NOW - 89 * 60_000, NOW), "89 minutes ago");
    assert_eq!(format_relative_time(NOW - 95 * 60_000, NOW), "2 hours ago");
    assert_eq!(format_relative_time(NOW - 35 * 3_600_000, NOW), "35 hours ago");
    assert_eq!(format_relative_time(NOW - 37 * 3_600_000, NOW), "2 days ago");
}
