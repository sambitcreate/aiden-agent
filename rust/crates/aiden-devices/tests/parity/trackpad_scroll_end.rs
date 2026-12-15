//! port-of: main/services/devices/trackpad-scroll-end.test.ts

use aiden_devices::trackpad_scroll_end::{TRACKPAD_SCROLL_END_CHANNEL, TrackpadInputSink, handle_trackpad_input_event};

struct FakeSink {
    sent: Vec<String>,
    destroyed: bool,
}

impl TrackpadInputSink for FakeSink {
    fn send(&mut self, channel: &str) {
        self.sent.push(channel.to_string());
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed
    }
}

/// ts: a native trackpad release reaches the renderer, and other input does not
#[test]
fn native_trackpad_release_reaches_renderer() {
    let mut sink = FakeSink { sent: Vec::new(), destroyed: false };
    handle_trackpad_input_event(&mut sink, "gestureScrollUpdate");
    handle_trackpad_input_event(&mut sink, "mouseWheel");
    assert!(sink.sent.is_empty());

    handle_trackpad_input_event(&mut sink, "gestureScrollEnd");
    assert_eq!(sink.sent, vec![TRACKPAD_SCROLL_END_CHANNEL]);
    assert_eq!(TRACKPAD_SCROLL_END_CHANNEL, "devices:trackpad-scroll-end");

    sink.destroyed = true;
    handle_trackpad_input_event(&mut sink, "gestureScrollEnd");
    assert_eq!(sink.sent.len(), 1);
}
