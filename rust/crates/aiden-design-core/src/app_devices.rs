//! Device presets and buckets for live app frames (`renderer/shared/design-canvas/app-devices.ts`).

use serde::{Deserialize, Serialize};

/// Preset device kind for live app frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppDevice {
    /// iPhone (390×844).
    Phone,
    /// iPad (768×1024).
    Tablet,
    /// Laptop (1280×800).
    Laptop,
    /// Desktop (1440×900).
    Desktop,
}

/// Dimensions and display label of one device preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppDevicePreset {
    /// Human-readable device label.
    pub label: &'static str,
    /// Preset viewport width in CSS px.
    pub width: i64,
    /// Preset viewport height in CSS px.
    pub height: i64,
}

/// Canonical order of the four device presets (`APP_DEVICE_NAMES`).
pub const APP_DEVICE_NAMES: [AppDevice; 4] =
    [AppDevice::Phone, AppDevice::Tablet, AppDevice::Laptop, AppDevice::Desktop];

impl AppDevice {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "phone" => Some(Self::Phone),
            "tablet" => Some(Self::Tablet),
            "laptop" => Some(Self::Laptop),
            "desktop" => Some(Self::Desktop),
            _ => None,
        }
    }

    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Tablet => "tablet",
            Self::Laptop => "laptop",
            Self::Desktop => "desktop",
        }
    }

    /// Preset label and dimensions (`APP_DEVICES[device]`).
    pub const fn preset(self) -> AppDevicePreset {
        match self {
            Self::Phone => AppDevicePreset { label: "iPhone", width: 390, height: 844 },
            Self::Tablet => AppDevicePreset { label: "iPad", width: 768, height: 1024 },
            Self::Laptop => AppDevicePreset { label: "Laptop", width: 1280, height: 800 },
            Self::Desktop => AppDevicePreset { label: "Desktop", width: 1440, height: 900 },
        }
    }
}

/// Returns true if `value` is one of the four device names (`"phone"`, `"tablet"`, `"laptop"`, `"desktop"`).
pub fn is_app_device(value: &str) -> bool {
    AppDevice::parse(value).is_some()
}

/// Returns true if an untyped JSON value is one of the four device names.
pub fn is_app_device_value(value: Option<&aiden_json::Value>) -> bool {
    value.and_then(aiden_json::Value::as_str).is_some_and(is_app_device)
}

/// The device bucket a viewport width reads as: phone up to 480, tablet to 1023, laptop to 1439,
/// desktop from 1440.
pub fn device_bucket(viewport_width: f64) -> AppDevice {
    if viewport_width <= 480.0 {
        AppDevice::Phone
    } else if viewport_width <= 1023.0 {
        AppDevice::Tablet
    } else if viewport_width <= 1439.0 {
        AppDevice::Laptop
    } else {
        AppDevice::Desktop
    }
}
