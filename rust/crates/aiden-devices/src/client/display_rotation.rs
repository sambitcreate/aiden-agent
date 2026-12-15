//! How a device screen is turned and fitted. Port of `renderer/lib/device-display-rotation.ts`.
//!
//! serve-sim streams the raw framebuffer. A simulator that reports a landscape or upside-down
//! orientation while its frames stay portrait-sized is drawn turned (`DecodedFrame::rotated`), so
//! what the user sees matches the touch remap in `device_stream::ios_raw_point`.

use crate::shared::{DeviceOrientationValue, DevicePlatform};

/// The stream's reported framebuffer size and the device's orientation (`DeviceScreenSize`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceScreenSize {
    pub width: f64,
    pub height: f64,
    pub orientation: DeviceOrientationValue,
}

/// How far to turn the raw frame, clockwise in degrees, so it shows upright: 0, 90, -90 or 180.
pub fn device_display_rotation(platform: DevicePlatform, screen: Option<&DeviceScreenSize>) -> i32 {
    let Some(screen) = screen.filter(|s| platform == DevicePlatform::Ios && s.width <= s.height) else {
        return 0;
    };
    match screen.orientation {
        DeviceOrientationValue::LandscapeLeft => 90,
        DeviceOrientationValue::LandscapeRight => -90,
        DeviceOrientationValue::PortraitUpsideDown => 180,
        DeviceOrientationValue::Portrait => 0,
    }
}

/// Width over height of the device as the user sees it, after any turn.
pub fn displayed_aspect(screen: &DeviceScreenSize, rotation: i32) -> f64 {
    if rotation.rem_euclid(180) == 90 { screen.height / screen.width } else { screen.width / screen.height }
}

/// The largest `aspect` (width over height) box that fits `parent` (`fittedScreenStyle`). The box
/// stays at the displayed aspect, so touches and the overlay normalize against the box itself.
pub fn fitted_screen_size(aspect: f64, parent: (f64, f64)) -> (f64, f64) {
    if !aspect.is_finite() || aspect <= 0.0 {
        return (0.0, 0.0);
    }
    let (width, height) = (parent.0.max(0.0), parent.1.max(0.0));
    (width.min(height * aspect), height.min(width / aspect))
}

/// The screen the accessibility overlay maps its tree into: the displayed one, in interface space
/// once a raw portrait frame is drawn turned.
pub fn displayed_ax_screen(screen: Option<DeviceScreenSize>, rotation: i32) -> Option<DeviceScreenSize> {
    let screen = screen?;
    Some(match rotation.rem_euclid(360) {
        0 => screen,
        180 => DeviceScreenSize { orientation: DeviceOrientationValue::Portrait, ..screen },
        _ => DeviceScreenSize { width: screen.height, height: screen.width, orientation: screen.orientation },
    })
}
