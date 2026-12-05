//! Port of `main/native-ipc-core.ts`: media type checks and the broadcast receiver table that
//! routes notifications to the windows (here: in-process views) that subscribed.

use std::collections::BTreeSet;

/// `MediaStatusType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaStatusType {
    Microphone,
    Camera,
    Screen,
}

/// `MediaRequestType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaRequestType {
    Microphone,
    Camera,
}

/// The one error the parsers raise.
pub const INVALID_MEDIA_TYPE: &str = "Invalid media type.";

/// `parseMediaStatusType`.
pub fn parse_media_status_type(value: &aiden_json::Value) -> Result<MediaStatusType, String> {
    match value.as_str() {
        Some("microphone") => Ok(MediaStatusType::Microphone),
        Some("camera") => Ok(MediaStatusType::Camera),
        Some("screen") => Ok(MediaStatusType::Screen),
        _ => Err(INVALID_MEDIA_TYPE.to_owned()),
    }
}

/// `parseMediaRequestType`: screen recording has no ask API.
pub fn parse_media_request_type(value: &aiden_json::Value) -> Result<MediaRequestType, String> {
    match value.as_str() {
        Some("microphone") => Ok(MediaRequestType::Microphone),
        Some("camera") => Ok(MediaRequestType::Camera),
        _ => Err(INVALID_MEDIA_TYPE.to_owned()),
    }
}

/// `BroadcastReceiver`.
pub trait BroadcastReceiver {
    fn is_destroyed(&self) -> bool;
    fn send(&self, channel: &str, payload: &aiden_json::Value) -> Result<(), String>;
}

struct Entry<R> {
    receiver: R,
    channels: Option<BTreeSet<String>>,
}

/// `createBroadcastReceivers`: receivers in registration order, each with the channels it
/// listens to (`None` is every channel).
pub struct BroadcastReceivers<K, R> {
    entries: Vec<(K, Entry<R>)>,
}

impl<K: PartialEq, R: BroadcastReceiver + Clone> Default for BroadcastReceivers<K, R> {
    fn default() -> Self {
        Self { entries: Vec::new() }
    }
}

impl<K: PartialEq, R: BroadcastReceiver + Clone> BroadcastReceivers<K, R> {
    pub fn new() -> Self {
        Self::default()
    }

    /// A key registered again replaces its earlier registration (a `Map.set`, which keeps the
    /// original insertion position).
    pub fn register(&mut self, key: K, receiver: R, channels: Option<BTreeSet<String>>) {
        let entry = Entry { receiver, channels };
        match self.entries.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = entry,
            None => self.entries.push((key, entry)),
        }
    }

    pub fn unregister(&mut self, key: &K) {
        self.entries.retain(|(k, _)| k != key);
    }

    /// Receivers for `channel`, dropping any whose window is gone.
    pub fn targets(&mut self, channel: &str) -> Vec<R> {
        self.entries.retain(|(_, e)| !e.receiver.is_destroyed());
        self.entries
            .iter()
            .filter(|(_, e)| e.channels.as_ref().is_none_or(|c| c.contains(channel)))
            .map(|(_, e)| e.receiver.clone())
            .collect()
    }

    /// Sends `payload` to every receiver for `channel`; one failing send is reported and skipped.
    pub fn deliver(&mut self, channel: &str, payload: &aiden_json::Value, mut on_error: impl FnMut(String)) {
        for receiver in self.targets(channel) {
            if let Err(error) = receiver.send(channel, payload) {
                on_error(error);
            }
        }
    }
}
