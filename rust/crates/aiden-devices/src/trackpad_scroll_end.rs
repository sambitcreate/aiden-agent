//! Trackpad scroll-end notification forwarding.
//! Port of `main/services/devices/trackpad-scroll-end.ts`.

pub const TRACKPAD_SCROLL_END_CHANNEL: &str = "devices:trackpad-scroll-end";

pub trait TrackpadInputSink {
    fn send(&mut self, channel: &str);
    fn is_destroyed(&self) -> bool;
}

/// Forwards only native `gestureScrollEnd` events to the renderer while the window is alive.
pub fn handle_trackpad_input_event<S: TrackpadInputSink>(sink: &mut S, input_type: &str) {
    if input_type == "gestureScrollEnd" && !sink.is_destroyed() {
        sink.send(TRACKPAD_SCROLL_END_CHANNEL);
    }
}
