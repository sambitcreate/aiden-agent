//! port-of: main/services/local-speech-lane.test.ts

use aiden_voice::local_speech::lane::LocalSpeechLane;

/// ts: cancelling queued local speech work leaves the active request running
#[test]
fn cancelling_queued_local_speech_work_leaves_active_request_running() {
    let mut lane = LocalSpeechLane::new();
    let (first, first_started) = lane.enqueue();
    let (queued, queued_started) = lane.enqueue();
    let (after_queued, after_started) = lane.enqueue();
    assert!(first_started && !queued_started && !after_started);
    assert_eq!(lane.active_id(), Some(first));

    // Cancelling queued task does NOT trigger active cancellation.
    assert!(!lane.cancel(queued));
    assert_eq!(lane.active_id(), Some(first));

    // Completing first skips cancelled `queued` and starts `after_queued`.
    assert_eq!(lane.complete_active(first), Some(after_queued));
    assert_eq!(lane.complete_active(after_queued), None);
}

/// ts: cancelling active local speech work restarts the lane for queued requests
#[test]
fn cancelling_active_local_speech_work_restarts_lane_for_queued_requests() {
    let mut lane = LocalSpeechLane::new();
    let (active, started) = lane.enqueue();
    let (next, next_started) = lane.enqueue();
    assert!(started && !next_started);

    // First cancel fires on_cancel_active; second cancel is idempotent.
    assert!(lane.cancel(active));
    assert!(!lane.cancel(active));
    assert!(lane.is_aborted(active));

    // Once active exits, `next` immediately becomes active.
    assert_eq!(lane.complete_active(active), Some(next));
    assert_eq!(lane.active_id(), Some(next));
    assert_eq!(lane.complete_active(next), None);
}
