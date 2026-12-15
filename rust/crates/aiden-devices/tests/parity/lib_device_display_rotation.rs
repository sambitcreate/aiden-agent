//! port-of: renderer/lib/device-display-rotation.test.ts
//!
//! Port of `renderer/lib/device-display-rotation.test.ts`. The CSS helpers (`rotatedMediaStyle`,
//! `fittedScreenStyle`) are computed sizes here: the decoder turns the pixels itself, so a turned
//! frame arrives already transposed, and the fitted box is laid out in points.

use aiden_devices::client::{
    DeviceScreenSize, device_display_rotation, displayed_aspect, displayed_ax_screen, fitted_screen_size,
};
use aiden_devices::shared::{DeviceOrientationValue, DevicePlatform};

use DeviceOrientationValue::{LandscapeLeft, LandscapeRight, Portrait, PortraitUpsideDown};
use DevicePlatform::{Android, Ios};

fn screen(orientation: DeviceOrientationValue) -> DeviceScreenSize {
    DeviceScreenSize { width: 1206.0, height: 2622.0, orientation }
}

/// ts: a portrait-sized iOS frame reporting landscape or upside down is turned upright
#[test]
fn a_portrait_sized_ios_frame_is_turned_upright() {
    for (orientation, rotation) in
        [(Portrait, 0), (LandscapeLeft, 90), (LandscapeRight, -90), (PortraitUpsideDown, 180)]
    {
        assert_eq!(device_display_rotation(Ios, Some(&screen(orientation))), rotation, "{orientation:?}");
    }
}

/// ts: frames that are already landscape, Android frames, and unknown screens are drawn as they come
#[test]
fn already_landscape_android_and_unknown_frames_are_drawn_as_they_come() {
    let landscape = DeviceScreenSize { width: 2622.0, height: 1206.0, orientation: LandscapeLeft };
    assert_eq!(device_display_rotation(Ios, Some(&landscape)), 0);
    assert_eq!(device_display_rotation(Android, Some(&screen(LandscapeLeft))), 0);
    assert_eq!(device_display_rotation(Ios, None), 0);
}

/// ts: a sideways turn shows the device landscape and draws the raw frame at the screen box's transposed size
#[test]
fn a_sideways_turn_shows_the_device_landscape() {
    let sideways = screen(LandscapeLeft);
    let rotation = device_display_rotation(Ios, Some(&sideways));
    let aspect = displayed_aspect(&sideways, rotation);
    assert!(aspect > 1.0, "the box is landscape");
    assert!((displayed_aspect(&sideways, 0) - 1206.0 / 2622.0).abs() < f64::EPSILON);
    // The turned media is the screen box's height wide and its width tall, so it covers the box exactly.
    let (width, height) = fitted_screen_size(aspect, (800.0, 600.0));
    assert!((height / width - sideways.width / sideways.height).abs() < 1e-9);
}

/// ts: the screen box keeps the displayed aspect whether its parent is width- or height-bound
#[test]
fn the_screen_box_keeps_the_displayed_aspect_in_any_parent() {
    for (parent_width, parent_height) in [(400.0, 600.0), (1200.0, 300.0), (800.0, 368.0)] {
        let (width, height) = fitted_screen_size(2.174, (parent_width, parent_height));
        assert!(width <= parent_width + 1e-6 && height <= parent_height + 1e-6, "fits the parent");
        assert!((width / height - 2.174).abs() < 1e-6, "keeps the aspect");
        let fills = (width - parent_width).abs() < 1e-6 || (height - parent_height).abs() < 1e-6;
        assert!(fills, "is as large as the parent allows");
    }
}

/// ts: the overlay maps its tree into the displayed screen once a raw frame is turned
#[test]
fn the_overlay_maps_its_tree_into_the_displayed_screen() {
    let raw = screen(LandscapeLeft);
    let turned = DeviceScreenSize { width: 2622.0, height: 1206.0, orientation: LandscapeLeft };
    assert_eq!(displayed_ax_screen(Some(raw), 90), Some(turned));
    assert_eq!(displayed_ax_screen(Some(screen(PortraitUpsideDown)), 180), Some(screen(Portrait)));
    assert_eq!(displayed_ax_screen(Some(raw), 0), Some(raw));
    assert_eq!(displayed_ax_screen(None, 90), None);
}
