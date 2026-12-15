//! Port of `renderer/lib/device-3d/frame-mode.ts`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFramePreference {
    ThreeD,
    Flat,
}

impl DeviceFramePreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThreeD => "3d",
            Self::Flat => "flat",
        }
    }
}

pub const DEVICE_FRAME_PREFERENCE_KEY: &str = "aiden.devices.framePreference";

pub trait StorageLike {
    fn get_item(&mut self, key: &str) -> Result<Option<String>, String>;
    fn set_item(&mut self, key: &str, value: &str) -> Result<(), String>;
}

/// A per-viewer convenience. Unreadable storage falls back to the 3D view.
pub fn read_frame_preference(storage: Option<&mut dyn StorageLike>) -> DeviceFramePreference {
    let Some(storage) = storage else {
        return DeviceFramePreference::ThreeD;
    };
    match storage.get_item(DEVICE_FRAME_PREFERENCE_KEY) {
        Ok(Some(value)) if value == "flat" => DeviceFramePreference::Flat,
        _ => DeviceFramePreference::ThreeD,
    }
}

pub fn write_frame_preference(preference: DeviceFramePreference, storage: Option<&mut dyn StorageLike>) {
    if let Some(storage) = storage {
        let _ignored = storage.set_item(DEVICE_FRAME_PREFERENCE_KEY, preference.as_str());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameBlocker {
    Mjpeg,
    DuoHub,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameBlockerInput {
    pub mjpeg: bool,
    /// The device is an iPhone Duo but its screen config has no hinge fields.
    pub duo_without_hinge: bool,
    /// WebGL failed or was lost, or a Duo display feed could not be decoded. Sticky until reopened.
    pub frame_failed: bool,
}

/// The 3D view needs decoded canvas frames and WebGL. The MJPEG fallback keeps the flat screen,
/// and the iPhone Duo's articulated body needs a hub that reports hinge state.
pub fn frame_blocker(input: FrameBlockerInput) -> Option<FrameBlocker> {
    if input.frame_failed {
        return Some(FrameBlocker::Failed);
    }
    if input.mjpeg {
        return Some(FrameBlocker::Mjpeg);
    }
    if input.duo_without_hinge {
        return Some(FrameBlocker::DuoHub);
    }
    None
}

pub fn frame_blocker_label(blocker: Option<FrameBlocker>) -> &'static str {
    match blocker {
        Some(FrameBlocker::Failed) => "3D view unavailable until this simulator is reopened",
        Some(FrameBlocker::Mjpeg) => "3D view unavailable with the compatibility stream",
        Some(FrameBlocker::DuoHub) => "iPhone Duo 3D requires Device Hub 0.11.0 or newer",
        None => "3D view",
    }
}
