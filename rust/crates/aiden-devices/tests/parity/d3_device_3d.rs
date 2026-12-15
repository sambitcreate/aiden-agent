//! port-of: renderer/lib/device-3d/device-3d.test.ts

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::rc::Rc;

use aiden_devices::client::DeviceScreen;
use aiden_devices::device_3d::frame_mode::StorageLike;
use aiden_devices::device_3d::interaction::PhoneWheelInput;
use aiden_devices::device_3d::{
    ANDROID_PHONE_SHAPE, ANDROID_TABLET_SHAPE, DeviceFramePreference, DeviceShapeKind, DeviceShapeOptions,
    DeviceShapePlatform, FrameBlocker, FrameBlockerInput, IOS_PHONE_SHAPE, IOS_TABLET_SHAPE, NodeExt,
    PerspectiveCamera, PhoneDisplayLayout, PhoneNavigation, Point, SCREEN_HEIGHT, Texture, TrackpadCanvas,
    TrackpadGestureEvent, TrackpadInteraction, TrackpadPinch, TrackpadRect, TrackpadTimers, TrackpadWheelEvent, Vec3,
    bind_phone_trackpad, box_geometry, create_phone_interaction, create_phone_scene, create_render_scheduler,
    frame_blocker, frame_blocker_label, phone_display_layout, phone_wheel_navigation, read_frame_preference,
    resolve_device_shape, update_display_uv, write_frame_preference,
};
use aiden_devices::shared::DeviceOrientationValue;

fn close(actual: f64, expected: f64, epsilon: f64, label: &str) {
    assert!((actual - expected).abs() <= epsilon, "{label} {actual} is not within {epsilon} of {expected}");
}

fn orientation(name: &str) -> DeviceOrientationValue {
    DeviceOrientationValue::parse(name).unwrap_or(DeviceOrientationValue::Portrait)
}

/// ts: the display layout keeps a portrait aspect and maps each orientation to a rotation
#[test]
fn display_layout_keeps_portrait_aspect_and_maps_rotation() {
    let portrait = phone_display_layout(
        Some(&DeviceScreen::new(1179.0, 2556.0, DeviceOrientationValue::Portrait)),
        1179.0,
        2556.0,
    );
    close(portrait.aspect, 1179.0 / 2556.0, 1e-6, "aspect");
    assert_eq!(portrait.rotation, 0.0);
    assert!(!portrait.landscape);
    assert!(!portrait.raw_landscape);
    let left = phone_display_layout(
        Some(&DeviceScreen::new(2556.0, 1179.0, DeviceOrientationValue::LandscapeLeft)),
        2556.0,
        1179.0,
    );
    close(left.aspect, 1179.0 / 2556.0, 1e-6, "left aspect");
    assert_eq!(left.rotation, -PI / 2.0);
    assert!(left.landscape);
    assert!(left.raw_landscape);
    assert_eq!(
        phone_display_layout(Some(&DeviceScreen::new(1.0, 2.0, DeviceOrientationValue::LandscapeRight)), 0.0, 0.0)
            .rotation,
        PI / 2.0
    );
    assert_eq!(
        phone_display_layout(Some(&DeviceScreen::new(1.0, 2.0, DeviceOrientationValue::PortraitUpsideDown)), 0.0, 0.0)
            .rotation,
        PI
    );
    let fallback = phone_display_layout(None, 0.0, 0.0);
    assert!(fallback.aspect > 0.4 && fallback.aspect < 0.5);
}

/// ts: texture coordinates follow the raw framebuffer in every orientation
#[test]
fn texture_coordinates_follow_raw_framebuffer() {
    let uv_at = |layout: PhoneDisplayLayout| {
        let geometry = box_geometry(1.0, 2.0, 0.0);
        update_display_uv(&geometry, 1.0, 2.0, &layout);
        for index in 0..geometry.position_count() {
            if geometry.get_x(index) == -0.5 && geometry.get_y(index) == 1.0 {
                return (geometry.get_uv_x(index), geometry.get_uv_y(index));
            }
        }
        panic!("no top-left vertex");
    };
    assert_eq!(
        uv_at(phone_display_layout(Some(&DeviceScreen::new(1.0, 2.0, DeviceOrientationValue::Portrait)), 1.0, 2.0)),
        (0.0, 1.0)
    );
    assert_eq!(
        uv_at(phone_display_layout(
            Some(&DeviceScreen::new(2.0, 1.0, DeviceOrientationValue::LandscapeLeft)),
            2.0,
            1.0
        )),
        (1.0, 1.0)
    );
    assert_eq!(
        uv_at(phone_display_layout(
            Some(&DeviceScreen::new(2.0, 1.0, DeviceOrientationValue::LandscapeRight)),
            2.0,
            1.0
        )),
        (0.0, 0.0)
    );
}

fn scene_and_camera(name: &str) -> (aiden_devices::device_3d::PhoneScene, PerspectiveCamera) {
    let raw = if name.starts_with("landscape") { [2556.0, 1179.0] } else { [1179.0, 2556.0] };
    let screen = DeviceScreen::new(raw[0], raw[1], orientation(name));
    let layout = phone_display_layout(Some(&screen), raw[0], raw[1]);
    let phone = create_phone_scene(Texture::new(), layout, &IOS_PHONE_SHAPE);
    phone.orientation.set_rotation_z(layout.rotation);
    let mut camera = PerspectiveCamera::new(32.0, 1.0, 0.1, 30.0);
    camera.position.set(0.0, 0.0, 8.0);
    camera.look_at(Vec3::ZERO);
    camera.update_projection_matrix();
    camera.update_matrix_world();
    phone.root.update_world();
    (phone, camera)
}

/// ts: a touch on the display maps to the device point, and the bezel and background miss
#[test]
fn touch_on_display_maps_to_device_point_and_bezel_misses() {
    let (phone, camera) = scene_and_camera("portrait");
    let centre = phone.screen_point(0.5, 0.5, &camera, false).expect("centre");
    close(centre.x, 0.5, 1e-3, "x");
    close(centre.y, 0.5, 1e-3, "y");
    let upper = phone.screen_point(0.5, 0.4, &camera, false).expect("upper");
    assert!(upper.y < 0.5);
    assert_eq!(phone.screen_point(0.02, 0.02, &camera, false), None);
    let captured = phone.screen_point(0.02, 0.5, &camera, true).expect("captured");
    assert_eq!(captured.x, 0.0);
    phone.dispose();
}

/// ts: touches land in the frame the viewer sees, whichever way the display is turned
#[test]
fn touches_land_in_viewed_frame_whichever_display_turn() {
    for name in ["portrait", "portrait_upside_down", "landscape_left", "landscape_right"] {
        let (phone, camera) = scene_and_camera(name);
        let up = phone.screen_point(0.5, 0.45, &camera, false).expect("up");
        let right = phone.screen_point(0.55, 0.5, &camera, false).expect("right");
        assert!(up.y < 0.5 && (up.x - 0.5).abs() < 1e-3, "{name} up: {up:?}");
        assert!(right.x > 0.5 && (right.y - 0.5).abs() < 1e-3, "{name} right: {right:?}");
        phone.dispose();
    }
}

/// ts: the render scheduler coalesces invalidations and stops when disposed
#[test]
fn render_scheduler_coalesces_and_stops_when_disposed() {
    let callbacks: Rc<RefCell<Vec<Option<Box<dyn FnOnce()>>>>> = Rc::new(RefCell::new(Vec::new()));
    let cancelled: Rc<RefCell<Vec<u64>>> = Rc::new(RefCell::new(Vec::new()));
    let renders = Rc::new(Cell::new(0usize));
    let callbacks_clone = callbacks.clone();
    let next_id = Rc::new(Cell::new(0u64));
    let next_id_clone = next_id.clone();
    let renders_clone = renders.clone();
    let cancelled_clone = cancelled.clone();
    let scheduler = create_render_scheduler(
        move || renders_clone.set(renders_clone.get() + 1),
        move |callback| {
            next_id_clone.set(next_id_clone.get() + 1);
            callbacks_clone.borrow_mut().push(Some(callback));
            next_id_clone.get()
        },
        move |id| cancelled_clone.borrow_mut().push(id),
    );
    scheduler.invalidate();
    scheduler.invalidate();
    assert_eq!(callbacks.borrow().len(), 1);
    if let Some(callback) = callbacks.borrow_mut()[0].take() {
        callback();
    }
    assert_eq!(renders.get(), 1);
    scheduler.invalidate();
    assert_eq!(callbacks.borrow().len(), 2);
    scheduler.dispose();
    assert_eq!(*cancelled.borrow(), vec![2]);
    if let Some(callback) = callbacks.borrow_mut()[1].take() {
        callback();
    }
    scheduler.invalidate();
    assert_eq!(renders.get(), 1);
    assert_eq!(callbacks.borrow().len(), 2);
}

/// ts: wheel navigation normalizes units, bounds coarse jumps, and turns Ctrl-wheel into a log zoom
#[test]
fn wheel_navigation_normalizes_units_and_ctrl_wheel_zooms() {
    let input =
        PhoneWheelInput { width: 400.0, height: 800.0, delta_x: 16.0, delta_y: 32.0, delta_mode: 0, ctrl_key: false };
    assert_eq!(phone_wheel_navigation(input), Some(PhoneNavigation::Orbit { x: -0.04, y: -0.04 }));
    assert_eq!(
        phone_wheel_navigation(PhoneWheelInput { delta_x: 1.0, delta_y: 2.0, delta_mode: 1, ..input }),
        phone_wheel_navigation(input)
    );
    assert_eq!(
        phone_wheel_navigation(PhoneWheelInput { delta_x: 1.0, delta_y: 1.0, delta_mode: 2, ..input }),
        Some(PhoneNavigation::Orbit { x: -0.25, y: -0.25 })
    );
    assert_eq!(
        phone_wheel_navigation(PhoneWheelInput { ctrl_key: true, ..input }),
        Some(PhoneNavigation::Zoom { delta: -0.32 })
    );
    assert_eq!(
        phone_wheel_navigation(PhoneWheelInput { delta_y: -10_000.0, ctrl_key: true, ..input }),
        Some(PhoneNavigation::Zoom { delta: 1.0 })
    );
    assert_eq!(phone_wheel_navigation(PhoneWheelInput { width: 0.0, ..input }), None);
    assert_eq!(phone_wheel_navigation(PhoneWheelInput { delta_y: f64::NAN, ..input }), None);
    assert_eq!(phone_wheel_navigation(PhoneWheelInput { delta_mode: 9, ..input }), None);
}

/// ts: one pointer owns either a touch or an orbit until it ends, and navigation waits for it
#[test]
fn one_pointer_owns_touch_or_orbit_until_end() {
    let events = Rc::new(RefCell::new(Vec::<String>::new()));
    let events_touch = events.clone();
    let events_orbit = events.clone();
    let events_zoom = events.clone();
    let events_active = events.clone();
    let mut interaction = create_phone_interaction(
        |point, _captured| (point.x > 0.25 && point.x < 0.75).then_some(point),
        move |phase, point| events_touch.borrow_mut().push(format!("{phase}:{}", point.x)),
        move |dx, _| events_orbit.borrow_mut().push(format!("orbit:{dx}")),
        move |delta| events_zoom.borrow_mut().push(format!("zoom:{delta}")),
        Some(Box::new(move |active, mode| {
            events_active.borrow_mut().push(format!("{}:{}", if active { "hold" } else { "free" }, mode.as_str()));
        })),
    );
    assert!(interaction.begin(1, Point::new(0.5, 0.5), false));
    assert!(!interaction.begin(2, Point::new(0.1, 0.5), false));
    assert!(!interaction.navigate(PhoneNavigation::Orbit { x: 0.1, y: 0.0 }));
    assert!(!interaction.navigate(PhoneNavigation::Zoom { delta: 0.2 }));
    interaction.move_to(2, Point::new(0.6, 0.5));
    interaction.move_to(1, Point::new(0.6, 0.5));
    interaction.move_to(1, Point::new(0.9, 0.5));
    interaction.end_wheel();
    interaction.end(Some(2));
    interaction.end(Some(1));
    assert_eq!(*events.borrow(), vec!["hold:touch", "begin:0.5", "move:0.6", "end:0.6", "free:touch"]);
    events.borrow_mut().clear();
    interaction.begin(3, Point::new(0.1, 0.5), false);
    interaction.move_to(3, Point::new(0.2, 0.5));
    interaction.end(None);
    assert_eq!(*events.borrow(), vec!["hold:orbit", "orbit:0.1", "free:orbit"]);
    events.borrow_mut().clear();
    interaction.begin(4, Point::new(0.5, 0.5), true);
    interaction.end(Some(4));
    assert!(!interaction.active());
    assert!(interaction.navigate(PhoneNavigation::Zoom { delta: 0.2 }));
    assert!(interaction.navigate(PhoneNavigation::Orbit { x: 0.1, y: 0.2 }));
    interaction.end_wheel();
    assert_eq!(*events.borrow(), vec!["hold:orbit", "free:orbit", "zoom:0.2", "orbit:0.1", "free:orbit"]);
}

struct TestCanvas {
    rect: TrackpadRect,
}
impl TrackpadCanvas for TestCanvas {
    fn bounding_rect(&self) -> TrackpadRect {
        self.rect
    }
}

struct TestInteraction {
    navigations: Rc<RefCell<Vec<PhoneNavigation>>>,
}
impl TrackpadInteraction for TestInteraction {
    fn navigate(&mut self, gesture: PhoneNavigation) -> bool {
        self.navigations.borrow_mut().push(gesture);
        true
    }
    fn end_wheel(&mut self) {}
}

struct ManualTimerState {
    now: Cell<f64>,
    next: Cell<u64>,
    pending: RefCell<BTreeMap<u64, (f64, Box<dyn FnOnce()>)>>,
}
#[derive(Clone)]
struct ManualTimers {
    state: Rc<ManualTimerState>,
}
impl ManualTimers {
    fn new() -> Self {
        Self {
            state: Rc::new(ManualTimerState {
                now: Cell::new(0.0),
                next: Cell::new(1),
                pending: RefCell::new(BTreeMap::new()),
            }),
        }
    }
    fn advance(&self, ms: f64) {
        let target = self.state.now.get() + ms;
        loop {
            let next = {
                let mut pending = self.state.pending.borrow_mut();
                let id = pending
                    .iter()
                    .filter(|(_, (at, _))| *at <= target)
                    .min_by(|a, b| a.1.0.partial_cmp(&b.1.0).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(b.0)))
                    .map(|(id, _)| *id);
                id.and_then(|id| pending.remove(&id).map(|(_, run)| run))
            };
            let Some(run) = next else { break };
            run();
        }
        self.state.now.set(target);
    }
}
impl TrackpadTimers for ManualTimers {
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        let id = self.state.next.get();
        self.state.next.set(id + 1);
        self.state.pending.borrow_mut().insert(id, (self.state.now.get() + ms as f64, callback));
        id
    }
    fn clear_timeout(&mut self, id: u64) {
        self.state.pending.borrow_mut().remove(&id);
    }
}

struct RecordingPinch {
    calls: Rc<RefCell<Vec<String>>>,
}
impl TrackpadPinch for RecordingPinch {
    fn begin(&mut self, _x: f64, _y: f64) -> bool {
        self.calls.borrow_mut().push("begin".to_string());
        true
    }
    fn move_by(&mut self, log_scale: f64) {
        self.calls.borrow_mut().push(format!("move:{log_scale:.3}"));
    }
    fn end(&mut self) {
        self.calls.borrow_mut().push("end".to_string());
    }
}

fn wheel_event(ctrl_key: bool) -> TrackpadWheelEvent {
    TrackpadWheelEvent { delta_x: 16.0, delta_y: -20.0, delta_mode: 0, ctrl_key, ..TrackpadWheelEvent::default() }
}

fn gesture_event(scale: f64) -> TrackpadGestureEvent {
    TrackpadGestureEvent { scale: Some(scale), ..TrackpadGestureEvent::default() }
}

/// ts: the trackpad consumes scrolling and page zoom only on the bound canvas, and pinch zooms the device
#[test]
fn trackpad_consumes_scrolling_and_pinch_zooms_device() {
    let canvas: Rc<RefCell<dyn TrackpadCanvas>> =
        Rc::new(RefCell::new(TestCanvas { rect: TrackpadRect { left: 0.0, top: 0.0, width: 400.0, height: 800.0 } }));
    let navigations = Rc::new(RefCell::new(Vec::<PhoneNavigation>::new()));
    let interaction: Rc<RefCell<dyn TrackpadInteraction>> =
        Rc::new(RefCell::new(TestInteraction { navigations: navigations.clone() }));
    let timers = ManualTimers::new();
    let timers_rc: Rc<RefCell<dyn TrackpadTimers>> = Rc::new(RefCell::new(timers));
    let binding = bind_phone_trackpad(canvas, interaction, None, timers_rc);
    let mut swipe = wheel_event(false);
    binding.wheel(&mut swipe);
    let mut pinch_event = wheel_event(true);
    binding.wheel(&mut pinch_event);
    assert!(swipe.default_prevented);
    assert!(pinch_event.default_prevented);
    assert_eq!(
        *navigations.borrow(),
        vec![PhoneNavigation::Orbit { x: -0.04, y: 0.025 }, PhoneNavigation::Zoom { delta: 0.2 },]
    );
    let mut start = gesture_event(1.0);
    binding.gesture_start(&mut start);
    let mut change = gesture_event(1.2);
    binding.gesture_change(&mut change);
    assert_eq!(navigations.borrow().last(), Some(&PhoneNavigation::Zoom { delta: 1.2f64.ln() }));
    let mut end = gesture_event(1.2);
    binding.gesture_end(&mut end);
    binding.dispose();
    let mut detached = wheel_event(true);
    binding.wheel(&mut detached);
    assert!(!detached.default_prevented);
    assert_eq!(navigations.borrow().len(), 3);
}

/// ts: a hinge pinch takes Ctrl-wheel and Safari scale, expires idle sequences, and ends on detach
#[test]
fn hinge_pinch_takes_ctrl_wheel_and_safari_scale() {
    let canvas: Rc<RefCell<dyn TrackpadCanvas>> =
        Rc::new(RefCell::new(TestCanvas { rect: TrackpadRect { left: 0.0, top: 0.0, width: 400.0, height: 800.0 } }));
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let pinch: Rc<RefCell<dyn TrackpadPinch>> = Rc::new(RefCell::new(RecordingPinch { calls: calls.clone() }));
    let navigations = Rc::new(RefCell::new(Vec::<PhoneNavigation>::new()));
    let interaction: Rc<RefCell<dyn TrackpadInteraction>> =
        Rc::new(RefCell::new(TestInteraction { navigations: navigations.clone() }));
    let timers = ManualTimers::new();
    let timers_handle = timers.clone();
    let timers_rc: Rc<RefCell<dyn TrackpadTimers>> = Rc::new(RefCell::new(timers));
    let binding = bind_phone_trackpad(canvas, interaction, Some(pinch), timers_rc);
    let mut first = wheel_event(true);
    binding.wheel(&mut first);
    let mut second = wheel_event(true);
    binding.wheel(&mut second);
    assert_eq!(*calls.borrow(), vec!["begin", "move:0.200", "move:0.200"]);
    timers_handle.advance(180.0);
    assert_eq!(calls.borrow().last().map(String::as_str), Some("end"));
    let mut start = gesture_event(1.0);
    binding.gesture_start(&mut start);
    let mut change = gesture_event(1.2);
    binding.gesture_change(&mut change);
    assert_eq!(calls.borrow().last(), Some(&format!("move:{:.3}", 1.2f64.ln())));
    let moves = calls.borrow().iter().filter(|call| call.starts_with("move")).count();
    let mut echo = wheel_event(true);
    binding.wheel(&mut echo);
    assert_eq!(calls.borrow().iter().filter(|call| call.starts_with("move")).count(), moves);
    binding.dispose();
    assert_eq!(calls.borrow().last().map(String::as_str), Some("end"));
    assert!(navigations.borrow().is_empty());
}

/// ts: a paused trackpad orbit stays held until the native release or the browser fallback
#[test]
fn paused_trackpad_orbit_held_until_release_or_fallback() {
    struct EndingInteraction {
        ended: Rc<Cell<usize>>,
    }
    impl TrackpadInteraction for EndingInteraction {
        fn navigate(&mut self, _gesture: PhoneNavigation) -> bool {
            true
        }
        fn end_wheel(&mut self) {
            self.ended.set(self.ended.get() + 1);
        }
    }
    let canvas: Rc<RefCell<dyn TrackpadCanvas>> =
        Rc::new(RefCell::new(TestCanvas { rect: TrackpadRect { left: 0.0, top: 0.0, width: 400.0, height: 800.0 } }));
    let ended = Rc::new(Cell::new(0usize));
    let interaction: Rc<RefCell<dyn TrackpadInteraction>> =
        Rc::new(RefCell::new(EndingInteraction { ended: ended.clone() }));
    let timers = ManualTimers::new();
    let timers_handle = timers.clone();
    let timers_rc: Rc<RefCell<dyn TrackpadTimers>> = Rc::new(RefCell::new(timers));
    let binding = bind_phone_trackpad(canvas, interaction, None, timers_rc);
    let mut first = wheel_event(false);
    binding.wheel(&mut first);
    timers_handle.advance(500.0);
    assert_eq!(ended.get(), 0);
    binding.end_orbit();
    assert_eq!(ended.get(), 1);
    let mut second = wheel_event(false);
    binding.wheel(&mut second);
    timers_handle.advance(1199.0);
    assert_eq!(ended.get(), 1);
    timers_handle.advance(1.0);
    assert_eq!(ended.get(), 2);
    let mut third = wheel_event(false);
    binding.wheel(&mut third);
    let mut momentum = wheel_event(false);
    momentum.momentum = true;
    binding.wheel(&mut momentum);
    assert_eq!(ended.get(), 3);
    binding.dispose();
}

struct MapStorage {
    store: BTreeMap<String, String>,
}
impl StorageLike for MapStorage {
    fn get_item(&mut self, key: &str) -> Result<Option<String>, String> {
        Ok(self.store.get(key).cloned())
    }
    fn set_item(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.store.insert(key.to_string(), value.to_string());
        Ok(())
    }
}
struct BrokenStorage;
impl StorageLike for BrokenStorage {
    fn get_item(&mut self, _key: &str) -> Result<Option<String>, String> {
        Err("blocked".to_string())
    }
    fn set_item(&mut self, _key: &str, _value: &str) -> Result<(), String> {
        Err("blocked".to_string())
    }
}

/// ts: the frame preference defaults to 3D and survives unreadable storage
#[test]
fn frame_preference_defaults_to_3d_and_survives_unreadable_storage() {
    let mut storage = MapStorage { store: BTreeMap::new() };
    assert_eq!(read_frame_preference(Some(&mut storage)), DeviceFramePreference::ThreeD);
    write_frame_preference(DeviceFramePreference::Flat, Some(&mut storage));
    assert_eq!(storage.store.get("aiden.devices.framePreference").map(String::as_str), Some("flat"));
    assert_eq!(read_frame_preference(Some(&mut storage)), DeviceFramePreference::Flat);
    storage.store.insert("aiden.devices.framePreference".to_string(), "sideways".to_string());
    assert_eq!(read_frame_preference(Some(&mut storage)), DeviceFramePreference::ThreeD);
    let mut broken = BrokenStorage;
    assert_eq!(read_frame_preference(Some(&mut broken)), DeviceFramePreference::ThreeD);
    write_frame_preference(DeviceFramePreference::Flat, Some(&mut broken));
    assert_eq!(read_frame_preference(None), DeviceFramePreference::ThreeD);
}

/// ts: MJPEG, a failed 3D view, and a Duo without hinge readback keep the flat screen; hinged Duos are framed
#[test]
fn mjpeg_failed_view_and_unhinged_duo_keep_flat_screen() {
    assert_eq!(frame_blocker(FrameBlockerInput { mjpeg: false, duo_without_hinge: false, frame_failed: false }), None);
    assert_eq!(
        frame_blocker(FrameBlockerInput { mjpeg: true, duo_without_hinge: true, frame_failed: true }),
        Some(FrameBlocker::Failed)
    );
    assert_eq!(
        frame_blocker(FrameBlockerInput { mjpeg: true, duo_without_hinge: true, frame_failed: false }),
        Some(FrameBlocker::Mjpeg)
    );
    assert_eq!(
        frame_blocker(FrameBlockerInput { mjpeg: false, duo_without_hinge: true, frame_failed: false }),
        Some(FrameBlocker::DuoHub)
    );
    assert_eq!(frame_blocker_label(None), "3D view");
    assert_eq!(frame_blocker_label(Some(FrameBlocker::DuoHub)), "iPhone Duo 3D requires Device Hub 0.11.0 or newer");
    for blocker in [FrameBlocker::Failed, FrameBlocker::Mjpeg] {
        assert!(frame_blocker_label(Some(blocker)).contains("unavailable"));
    }
}

/// ts: names and kinds pick a family without mistaking display rotation for device shape
#[test]
fn names_and_kinds_pick_family_without_rotation_confusion() {
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Ios),
            name: Some("iPad Pro 11-inch (M5)"),
            portrait_aspect: 0.75,
            ..DeviceShapeOptions::default()
        }),
        &IOS_TABLET_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Ios),
            name: Some("iPhone 18 Pro"),
            portrait_aspect: 0.46,
            ..DeviceShapeOptions::default()
        }),
        &IOS_PHONE_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Ios),
            kind: Some(DeviceShapeKind::Ipad),
            name: Some("Julius"),
            portrait_aspect: 0.46,
        }),
        &IOS_TABLET_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Ios),
            kind: Some(DeviceShapeKind::Iphone),
            portrait_aspect: 0.75,
            ..DeviceShapeOptions::default()
        }),
        &IOS_PHONE_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Android),
            name: Some("Pixel 9"),
            portrait_aspect: 0.45,
            ..DeviceShapeOptions::default()
        }),
        &ANDROID_PHONE_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Android),
            name: Some("Pixel Tablet"),
            portrait_aspect: 0.625,
            ..DeviceShapeOptions::default()
        }),
        &ANDROID_TABLET_SHAPE
    );
}

/// ts: renamed devices use the screen shape, with a phone before metadata arrives
#[allow(clippy::assertions_on_constants, reason = "TS asserts the exported screen height is positive")]
#[test]
fn renamed_devices_use_screen_shape_with_phone_default() {
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Ios),
            kind: Some(DeviceShapeKind::Other),
            name: Some("Julius"),
            portrait_aspect: 0.75,
        }),
        &IOS_TABLET_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Ios),
            kind: Some(DeviceShapeKind::Other),
            portrait_aspect: 0.46,
            ..DeviceShapeOptions::default()
        }),
        &IOS_PHONE_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Android),
            portrait_aspect: 0.45,
            ..DeviceShapeOptions::default()
        }),
        &ANDROID_PHONE_SHAPE
    );
    assert_eq!(
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(DeviceShapePlatform::Ios),
            portrait_aspect: f64::NAN,
            ..DeviceShapeOptions::default()
        }),
        &IOS_PHONE_SHAPE
    );
    assert!(SCREEN_HEIGHT > 0.0);
}
