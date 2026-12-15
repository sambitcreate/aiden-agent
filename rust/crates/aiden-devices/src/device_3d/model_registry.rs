//! Simulator name → Aiden's hardware-accurate procedural model. Port of
//! `renderer/lib/device-3d/model-registry.ts`.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceModelId {
    IphonePro,
    IphoneProMax,
    IpadPro13,
    IphoneDuo,
}

impl DeviceModelId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IphonePro => "iphone-pro",
            Self::IphoneProMax => "iphone-pro-max",
            Self::IpadPro13 => "ipad-pro-13",
            Self::IphoneDuo => "iphone-duo",
        }
    }
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Self::IphonePro => &["iPhone 17 Pro", "iPhone 18 Pro"],
            Self::IphoneProMax => &["iPhone 17 Pro Max", "iPhone 18 Pro Max"],
            Self::IpadPro13 => &["iPad Pro 13-inch (M4)", "iPad Pro 13-inch (M5)"],
            Self::IphoneDuo => &["iPhone Duo"],
        }
    }
}

/// Match actual hardware by exact simulator name; never stretch a model to impersonate another device.
pub fn resolve_device_model_id(platform: &str, name: &str) -> Option<DeviceModelId> {
    if platform != "ios" {
        return None;
    }
    let trimmed = name.trim().to_ascii_lowercase();
    [DeviceModelId::IphonePro, DeviceModelId::IphoneProMax, DeviceModelId::IpadPro13, DeviceModelId::IphoneDuo]
        .into_iter()
        .find(|id| id.names().iter().any(|candidate| candidate.to_ascii_lowercase() == trimmed))
}

/// The hinged iPhone Duo is the only iOS simulator that reports hinge fields.
pub fn is_duo_device(platform: &str, name: &str, supports_hinge_angle: Option<bool>) -> bool {
    resolve_device_model_id(platform, name) == Some(DeviceModelId::IphoneDuo)
        || (platform == "ios" && supports_hinge_angle == Some(true))
}
