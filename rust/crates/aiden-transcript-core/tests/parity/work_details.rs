//! port-of: renderer/lib/work-details.test.ts

use aiden_transcript_core::work_details::{WorkDetailsMode, latest_work_details_start, work_details_open};

/// ts: detail levels distinguish automatic trail visibility from manual disclosure
#[test]
fn detail_levels_distinguish_automatic_trail_visibility_from_manual_disclosure() {
    assert!(!work_details_open(WorkDetailsMode::Compact, true));
    assert!(!work_details_open(WorkDetailsMode::Standard, true));
    assert!(work_details_open(WorkDetailsMode::Detailed, true));
    assert!(!work_details_open(WorkDetailsMode::Detailed, false));
    assert!(work_details_open(WorkDetailsMode::Verbose, false));
}

/// ts: latest exchange includes assistant continuations and refines a partial history
#[test]
fn latest_exchange_includes_assistant_continuations_and_refines_a_partial_history() {
    let history = ["user", "assistant", "user", "assistant", "assistant"];
    assert_eq!(latest_work_details_start(history.iter().copied()), 2);
    assert_eq!(latest_work_details_start(history[3..].iter().copied()), 0);
    let next = ["user", "assistant", "user", "assistant", "assistant", "user"];
    assert_eq!(latest_work_details_start(next.iter().copied()), 5);
}
