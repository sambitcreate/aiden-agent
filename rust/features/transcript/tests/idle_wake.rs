//! An idle transcript asks for no frames: once a streamed reply finishes, its reveal gate stops
//! waking the window.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::list::sync;

#[test]
fn a_finished_stream_leaves_no_pending_wake() {
    let messages = FakeHost::messages(serde_json::json!([
        { "id": "user-1", "role": "user", "content": "Go", "createdAt": 1 }
    ]));
    let mut host = FakeHost::new("chat-1", messages);
    host.snapshot.streaming_text = Some("First paragraph.\n\nSecond paragraph still streaming".to_owned());
    host.now = 0.0;
    assert!(sync(&mut host).is_some(), "a streaming reply reveals over time");

    // The stream ends: the reply is saved and the live text goes away.
    host.snapshot.streaming_text = None;
    host.snapshot.stream_complete = true;
    host.snapshot.messages = FakeHost::messages(serde_json::json!([
        { "id": "user-1", "role": "user", "content": "Go", "createdAt": 1 },
        { "id": "reply-1", "role": "assistant", "content": "First paragraph.\n\nSecond paragraph.", "createdAt": 2 }
    ]));
    host.now = 60_000.0;
    let mut wakes = Vec::new();
    for frame in 0..5 {
        host.now += f64::from(frame) * 16.0;
        wakes.push(sync(&mut host));
    }
    assert_eq!(wakes, vec![None; 5], "an idle transcript must not keep waking the window");
}
