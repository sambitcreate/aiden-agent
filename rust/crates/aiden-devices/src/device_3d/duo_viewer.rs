//! iPhone Duo 3D viewer controller. Port of `renderer/lib/device-3d/duo-viewer.ts`.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::{Rc, Weak};

use crate::client::{AbortSignal, DeviceScreen, DuoPose};
use crate::shared::DeviceOrientationValue;

use super::device_motion::{DeviceMotion, create_device_motion};
use super::duo_model::{DUO_COVER_PIXELS, DUO_INNER_PIXELS, build_duo_model};
use super::duo_scene::{
    DUO_PANEL_COVER, DUO_PANEL_INNER, DuoHingeLeaf, DuoScene, create_duo_scene, duo_display_key, duo_frame_matches,
};
use super::duo_snap::{DuoRestFace, DuoViewSnap, duo_view_snaps, nearest_duo_view};
use super::framing::{DeviceFraming, create_device_framing};
use super::interaction::{InteractionMode, Point, RenderScheduler, create_render_scheduler};
use super::math::{Euler, EulerOrder, PerspectiveCamera, Quaternion, Vec3};
use super::model_scene::{LoadedDeviceModel, dispose_device_model, load_device_model_local};
use super::model_source::{DeviceAssetSource, DeviceModelSlot, ModelCompletion, ModelResource};
use super::phone_viewer::SharedModelLoader;
use super::scene::{CanvasImage, DirectionalLight, NodeExt, NodeRef, Scene, Texture};
use super::viewer_runtime::{
    CapturedImage, SourceCanvas, ViewerCanvas, ViewerCanvasTarget, ViewerEnvironment, ViewerRenderer, ViewerRuntime,
    capture_canvas, viewer_pixel_ratio,
};

/// A display handoff the device has not confirmed rolls back after this long.
pub const DUO_HANDOFF_TIMEOUT_MS: f64 = 5_000.0;
/// Native shutdown blanks are ignored for this long after a display becomes active.
pub const DUO_BLANK_PROBE_MS: f64 = 1_500.0;
const BLANK_FILL: &str = "#080a10";

/// The callbacks run while the viewer is busy: they must hand work to a queue, never call back
/// into (or dispose) the viewer directly.
pub struct DuoViewerOptions {
    pub canvas: Rc<RefCell<dyn ViewerCanvasTarget>>,
    /// Cover (panel 1) and inner (panel 3) framebuffer sources.
    pub sources: [SourceCanvas; 2],
    pub on_unavailable: Box<dyn FnMut()>,
    pub on_panel_requested: Option<Box<dyn FnMut(u32)>>,
    pub on_orientation_requested: Option<Box<dyn FnMut(DeviceOrientationValue)>>,
    pub build_model: Option<Rc<dyn Fn() -> NodeRef>>,
    pub asset: Option<super::model_source::DeviceModelSource>,
    pub load_model: Option<SharedModelLoader>,
    pub on_model_error: Option<Box<dyn FnMut(String)>>,
    pub runtime: Rc<RefCell<dyn ViewerRuntime>>,
}

struct Surface {
    canvas: Rc<RefCell<dyn ViewerCanvas>>,
    texture: Texture,
}

#[derive(Debug, Clone, Copy)]
struct Viewport {
    width: f64,
    height: f64,
    ratio: f64,
}

impl Viewport {
    fn zero() -> Self {
        Self { width: 0.0, height: 0.0, ratio: 1.0 }
    }
}

struct OrbitState {
    rest_face: DuoRestFace,
    requested_panel: Option<u32>,
    requested_orientation: Option<DeviceOrientationValue>,
    view_orientation: Option<DeviceOrientationValue>,
    handoff_timer: Option<u64>,
    screen: Option<DeviceScreen>,
}

fn duo_screen_settled(screen: &DeviceScreen) -> bool {
    let angle = screen.hinge_angle.unwrap_or(if screen.is_cover() { 0.0 } else { 180.0 });
    screen.is_cover() == (angle == 0.0)
}

fn screen_id_is_cover(screen: Option<DeviceScreen>) -> bool {
    screen.is_some_and(|screen| screen.is_cover())
}

fn screen_id(screen: Option<DeviceScreen>) -> Option<f64> {
    screen.and_then(|screen| screen.screen_id)
}

fn screen_hinge_angle(screen: Option<DeviceScreen>) -> Option<f64> {
    screen.and_then(|screen| screen.hinge_angle)
}

fn screen_hinge_pose(screen: Option<DeviceScreen>) -> Option<DuoPose> {
    screen.and_then(|screen| screen.hinge_pose)
}

fn screen_orientation(screen: Option<DeviceScreen>) -> Option<DeviceOrientationValue> {
    screen.map(|screen| screen.orientation)
}

fn screen_angle_or_default(screen: Option<DeviceScreen>) -> f64 {
    screen_hinge_angle(screen).unwrap_or(if screen_id_is_cover(screen) { 0.0 } else { 180.0 })
}

type DuoOrientationCallback = Option<Box<dyn FnMut(DeviceOrientationValue)>>;
type DuoModelErrorCallback = Option<Box<dyn FnMut(String)>>;

struct DuoViewerInner {
    runtime: Rc<RefCell<dyn ViewerRuntime>>,
    canvas: Rc<RefCell<dyn ViewerCanvasTarget>>,
    sources: [SourceCanvas; 2],
    surfaces: [Surface; 2],
    renderer: Rc<RefCell<dyn ViewerRenderer>>,
    scene: Scene,
    environment: Option<ViewerEnvironment>,
    camera: PerspectiveCamera,
    model: Rc<RefCell<Option<DuoScene>>>,
    screen: Option<DeviceScreen>,
    ready_key: String,
    primary_key: String,
    activation_at: f64,
    disposed: bool,
    failed: bool,
    viewport: Viewport,
    buffer: Viewport,
    orbit_state: Rc<RefCell<OrbitState>>,
    angle: Rc<Cell<f64>>,
    target_angle: f64,
    preview_angle: Option<f64>,
    hinge_leaf: Option<DuoHingeLeaf>,
    applied_angle: f64,
    interaction_active: bool,
    framing: DeviceFraming,
    first_pose: bool,
    fold_pending: bool,
    physical_pose: DuoPose,
    presentation_angle: f64,
    target_presentation: Quaternion,
    last_time: f64,
    reduced: bool,
    pivot: Vec3,
    target_pivot: Vec3,
    procedural: Option<NodeRef>,
    orbit: DeviceMotion,
    scheduler: RenderScheduler,
    build_model: Rc<dyn Fn() -> NodeRef>,
    on_unavailable: Rc<RefCell<Box<dyn FnMut()>>>,
    on_orientation_requested: Rc<RefCell<DuoOrientationCallback>>,
    on_model_error: Rc<RefCell<DuoModelErrorCallback>>,
}

impl DuoViewerInner {
    fn now(&self) -> f64 {
        (self.runtime.borrow()).now()
    }

    fn clear_handoff(&mut self) {
        let timer = self.orbit_state.borrow_mut().handoff_timer.take();
        if let Some(timer) = timer {
            (self.runtime.borrow_mut()).clear_timeout(timer);
        }
        self.orbit_state.borrow_mut().requested_panel = None;
    }

    fn active_snaps(&self) -> Vec<DuoViewSnap> {
        let panel = if self.screen.is_some_and(|screen| screen.is_cover()) { DUO_PANEL_COVER } else { DUO_PANEL_INNER };
        let guard = self.model.borrow();
        let Some(model) = guard.as_ref() else { return Vec::new() };
        duo_view_snaps(&model.rest_frames(panel), panel)
    }

    fn moving(&self) -> bool {
        (self.angle.get() - self.target_angle).abs() > 0.01 || self.pivot.distance_to(self.target_pivot) > 0.001
    }

    fn apply_pose(&mut self) {
        let model_handle = self.model.clone();
        let guard = model_handle.borrow();
        let Some(model_scene) = guard.as_ref() else { return };
        let angle = self.angle.get();
        let before = if self.hinge_leaf.is_some() && self.applied_angle != angle {
            self.hinge_leaf.map(|leaf| model_scene.leaf_rotation(leaf))
        } else {
            None
        };
        model_scene.set_angle(angle);
        self.applied_angle = angle;
        if let (Some(before), Some(leaf)) = (before, self.hinge_leaf) {
            let mut correction = before;
            correction.multiply(&model_scene.leaf_rotation(leaf).inverted());
            if correction.angle_to(&Quaternion::IDENTITY) > 1e-8 {
                let rotated = self.orbit.rotation().multiplied(&correction);
                let now = self.now();
                self.orbit.set_pose(rotated, now, true);
            }
        }
        model_scene.root.set_quaternion(self.orbit.rotation());
        model_scene.root.set_position(Vec3::ZERO);
        let rest_face = self.orbit_state.borrow().rest_face;
        let frames =
            model_scene.rest_frames(if rest_face == DuoRestFace::Cover { DUO_PANEL_COVER } else { DUO_PANEL_INNER });
        let frame = frames.iter().find(|frame| frame.face == rest_face).or_else(|| frames.first());
        let target_pivot = frame.map_or(Vec3::ZERO, |frame| frame.center);
        let quaternion = model_scene.root.quaternion();
        let mut offset = self.pivot;
        offset.apply_quaternion(&quaternion);
        model_scene.root.set_position(-offset);
        self.target_pivot = target_pivot;
    }

    fn update_camera(&mut self) {
        let distance = self.framing.distance();
        self.camera.position.set(self.framing.center.x, self.framing.center.y, distance);
        self.camera.look_at(Vec3::new(self.framing.center.x, self.framing.center.y, 0.0));
        self.camera.update_projection_matrix();
    }

    fn fit(&mut self, immediate: bool) {
        if self.model.borrow().is_none() || self.viewport.width == 0.0 || self.viewport.height == 0.0 {
            return;
        }
        self.camera.aspect = self.viewport.width / self.viewport.height;
        let bounds = {
            let guard = self.model.borrow();
            let Some(model) = guard.as_ref() else { return };
            model.root.update_world();
            model.root.bounding_box()
        };
        let now = self.now();
        let vertical = (self.camera.fov * PI) / 360.0;
        let aspect = self.camera.aspect;
        self.framing.set_bounds(bounds, vertical, aspect, now, immediate);
        self.update_camera();
    }

    fn fail(&mut self) {
        if self.disposed || self.failed {
            return;
        }
        self.failed = true;
        self.scheduler.dispose();
        (self.on_unavailable.borrow_mut())();
    }

    fn draw(&mut self) -> Result<(), String> {
        if self.buffer.width != self.viewport.width
            || self.buffer.height != self.viewport.height
            || self.buffer.ratio != self.viewport.ratio
        {
            (self.renderer.borrow_mut()).set_drawing_buffer_size(
                self.viewport.width,
                self.viewport.height,
                self.viewport.ratio,
            );
            self.buffer = self.viewport;
        }
        let renderer = self.renderer.clone();
        (renderer.borrow_mut()).render(&self.scene, &self.camera)
    }

    fn on_frame(&mut self) {
        if self.disposed
            || self.failed
            || self.model.borrow().is_none()
            || self.viewport.width == 0.0
            || self.viewport.height == 0.0
        {
            return;
        }
        let now = self.now();
        let elapsed = ((now - self.last_time) / 1000.0).max(0.0);
        let mut seconds = (now - self.last_time) / 1000.0;
        if seconds == 0.0 {
            seconds = 0.016;
        }
        let amount = if self.reduced { 1.0 } else { 1.0 - (-14.0 * seconds.max(0.0)).exp() };
        self.last_time = now;
        let in_motion = self.moving();
        let orbit_changed = self.orbit.advance(now, self.reduced);
        if in_motion {
            let current = self.angle.get();
            let mut next = current + (self.target_angle - current) * amount;
            if (next - self.target_angle).abs() <= 0.01 {
                next = self.target_angle;
            }
            self.angle.set(next);
            self.apply_pose();
            self.pivot.lerp(self.target_pivot, amount);
            if self.pivot.distance_to(self.target_pivot) <= 0.001 {
                self.pivot = self.target_pivot;
            }
            self.apply_pose();
            self.fit(self.reduced || elapsed > 0.5);
        }
        if orbit_changed {
            self.apply_pose();
            self.fit(self.reduced || elapsed > 0.5);
        }
        if self.framing.advance(now, self.reduced) {
            self.update_camera();
        }
        if self.draw().is_err() {
            self.fail();
            return;
        }
        if in_motion || self.moving() || self.orbit.needs_frame() || self.framing.needs_frame() {
            self.scheduler.invalidate();
        }
    }

    fn install_body(&mut self, body: NodeRef, replacing: bool) -> Result<(), String> {
        let next = create_duo_scene(body, (self.surfaces[0].texture.clone(), self.surfaces[1].texture.clone()))?;
        {
            let old = self.model.borrow_mut().take();
            if let Some(old) = old {
                self.scene.remove(&old.root);
                old.dispose();
            }
        }
        let root = next.root.clone();
        *self.model.borrow_mut() = Some(next);
        self.applied_angle = f64::NAN;
        self.scene.add(&root);
        self.apply_pose();
        if replacing && screen_id_is_cover(self.screen) && self.physical_pose != DuoPose::Tent {
            let snaps = self.active_snaps();
            if let Some(snap) = nearest_duo_view(&self.orbit.rotation(), &snaps) {
                self.orbit_state.borrow_mut().rest_face = snap.face;
                let now = self.now();
                self.orbit.set_pose(snap.rotation, now, true);
                self.apply_pose();
            }
        }
        self.pivot = self.target_pivot;
        self.apply_pose();
        self.fit(replacing);
        Ok(())
    }

    fn model_slot_install(&mut self, model: Option<LoadedDeviceModel>) -> Result<(), String> {
        if self.disposed {
            return Ok(());
        }
        if let Some(loaded) = model {
            self.install_body(loaded.asset.clone(), true)?;
            if let Some(procedural) = self.procedural.take() {
                dispose_device_model(&procedural);
            }
        } else if self.procedural.is_none() {
            let procedural = (self.build_model)();
            self.install_body(procedural.clone(), true)?;
            self.procedural = Some(procedural);
        }
        self.scheduler.invalidate();
        Ok(())
    }

    fn handoff_timeout(&mut self) {
        self.clear_handoff();
        let snaps = self.active_snaps();
        if let Some(confirmed) = nearest_duo_view(&self.orbit.rotation(), &snaps) {
            self.orbit_state.borrow_mut().rest_face = confirmed.face;
            let now = self.now();
            self.orbit.set_pose(confirmed.rotation, now, false);
        }
        self.scheduler.invalidate();
    }

    fn blank(&self, source: &CanvasImage) -> bool {
        let probe = (self.runtime.borrow_mut()).create_canvas(8, 8);
        let Some(probe) = probe else { return false };
        (probe.borrow_mut()).probe_blank(source)
    }

    fn set_screen(&mut self, next: Option<DeviceScreen>) {
        if self.disposed {
            return;
        }
        let was_moving = self.moving() || self.orbit.needs_frame();
        if duo_display_key(self.screen.as_ref()) != duo_display_key(next.as_ref()) {
            self.ready_key.clear();
            self.activation_at = self.now();
            if let Some(model) = self.model.borrow().as_ref() {
                model.cancel_input();
            }
        }
        let previous = self.screen;
        let requested_panel = self.orbit_state.borrow().requested_panel;
        let owned_handoff = requested_panel.is_some();
        let close_handoff = next.is_none()
            || (screen_id(next).is_some()
                && requested_panel.is_some()
                && screen_id(next) == requested_panel.map(f64::from));
        if close_handoff {
            self.clear_handoff();
        }
        let requested_rotation = self.orbit_state.borrow().requested_orientation.is_some();
        let owned_rotation = requested_rotation && screen_id(next) == screen_id(previous);
        let changed_display = screen_id(next) != screen_id(previous);
        self.orbit_state.borrow_mut().requested_orientation = None;
        self.screen = next;
        self.orbit_state.borrow_mut().screen = next;
        let changed_pose = screen_hinge_pose(next).is_some() && screen_hinge_pose(next) != screen_hinge_pose(previous);
        let folding = self.hinge_leaf.is_some() && !changed_pose;
        let angle_before = screen_angle_or_default(previous);
        let angle_after = screen_angle_or_default(next);
        if next.is_none() || folding || changed_pose {
            self.fold_pending = false;
        } else if previous.is_some() && angle_before != angle_after {
            self.fold_pending = true;
        }
        let settled_next = next.is_some_and(|screen| duo_screen_settled(&screen));
        let landed_fold = self.fold_pending && next.is_some() && settled_next && !owned_handoff;
        if settled_next && next.is_some() {
            self.fold_pending = false;
        }
        let rotated = match (next, previous) {
            (Some(next), Some(previous)) => {
                next.screen_id == previous.screen_id
                    && next.hinge_angle == previous.hinge_angle
                    && next.orientation != previous.orientation
            }
            _ => false,
        };
        let left_physical_pose = rotated
            && !owned_rotation
            && !owned_handoff
            && !folding
            && screen_hinge_pose(next).is_none()
            && self.preview_angle.is_none();
        if self.first_pose || changed_pose || left_physical_pose || landed_fold {
            self.physical_pose = screen_hinge_pose(next).unwrap_or(if screen_id_is_cover(next) {
                DuoPose::Closed
            } else {
                DuoPose::Open
            });
            self.presentation_angle =
                screen_hinge_angle(next).unwrap_or(if screen_id_is_cover(next) { 0.0 } else { 180.0 });
        }
        self.target_angle = self
            .preview_angle
            .unwrap_or_else(|| screen_hinge_angle(next).unwrap_or(if screen_id_is_cover(next) { 0.0 } else { 180.0 }));
        if self.first_pose || changed_pose || landed_fold || (rotated && !owned_rotation && !owned_handoff && !folding)
        {
            self.hinge_leaf = None;
            self.orbit_state.borrow_mut().view_orientation = screen_orientation(next);
            let pose_angle = self.presentation_angle;
            let fold = ((180.0 - pose_angle) * PI) / 360.0;
            let mut roll = if self.physical_pose == DuoPose::Closed { 0.0 } else { PI / 2.0 };
            if let Some(screen) = next {
                if screen.width < screen.height {
                    if screen.orientation == DeviceOrientationValue::LandscapeLeft {
                        roll -= PI / 2.0;
                    }
                    if screen.orientation == DeviceOrientationValue::LandscapeRight {
                        roll += PI / 2.0;
                    }
                }
                if screen.orientation == DeviceOrientationValue::PortraitUpsideDown {
                    roll -= PI;
                }
            }
            let physical = match self.physical_pose {
                DuoPose::Laptop => Euler::with_order(-fold + PI / 9.0, -PI / 9.0, PI / 2.0, EulerOrder::Yxz),
                DuoPose::Tent => Euler::with_order(PI / 2.0 + PI / 18.0, -PI / 9.0, -PI / 2.0, EulerOrder::Yxz),
                _ => Euler::with_order(0.0, (PI / 2.0) * (1.0 - pose_angle / 180.0).powf(3.0), 0.0, EulerOrder::Yxz),
            };
            let mut target_presentation = Quaternion::from_euler(&physical);
            if self.physical_pose != DuoPose::Laptop && self.physical_pose != DuoPose::Tent {
                target_presentation.premultiply(&Quaternion::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), roll));
            }
            if screen_id_is_cover(next) && !landed_fold && self.physical_pose != DuoPose::Tent {
                // Native readback can retain the cover even for an open physical preset.
                let snaps = self.active_snaps();
                if let Some(snap) = nearest_duo_view(&target_presentation, &snaps) {
                    target_presentation = snap.rotation;
                }
            }
            self.target_presentation = target_presentation;
            if self.first_pose {
                self.angle.set(self.target_angle);
            }
            let rest_face = if screen_id_is_cover(next) {
                DuoRestFace::Cover
            } else if self.physical_pose == DuoPose::Laptop {
                DuoRestFace::Right
            } else {
                DuoRestFace::Inside
            };
            self.orbit_state.borrow_mut().rest_face = rest_face;
            let now = self.now();
            self.orbit.set_pose(target_presentation, now, self.first_pose);
            self.first_pose = false;
        } else if next.is_some()
            && changed_display
            && !owned_handoff
            && !folding
            && (self.orbit_state.borrow().rest_face == DuoRestFace::Cover) != screen_id_is_cover(next)
            && (requested_rotation || next.is_some_and(|screen| duo_screen_settled(&screen)))
        {
            let snaps = self.active_snaps();
            if let Some(snap) = nearest_duo_view(&self.orbit.rotation(), &snaps) {
                self.orbit_state.borrow_mut().rest_face = snap.face;
                let now = self.now();
                self.orbit.set_pose(snap.rotation, now, false);
            }
        }
        if !was_moving {
            self.last_time = self.now();
        }
        self.apply_pose();
        self.fit(false);
        self.scheduler.invalidate();
    }

    fn set_hinge_preview(&mut self, next: Option<f64>, pinch: bool) {
        if self.disposed {
            return;
        }
        if let Some(value) = next
            && (!value.is_finite() || !(0.0..=180.0).contains(&value))
        {
            return;
        }
        if !self.moving() {
            self.last_time = self.now();
        }
        self.preview_angle = next;
        if next.is_some() && !pinch {
            self.hinge_leaf = None;
        } else if next.is_some() && self.hinge_leaf.is_none() && self.model.borrow().is_some() {
            self.clear_handoff();
            self.orbit_state.borrow_mut().requested_orientation = None;
            let cover = self.screen.is_some_and(|screen| screen.is_cover());
            let angle = self.angle.get();
            self.hinge_leaf = Some(if cover && angle > 20.0 { DuoHingeLeaf::Left } else { DuoHingeLeaf::Right });
            let rotation = self.orbit.rotation();
            let now = self.now();
            self.orbit.set_pose(rotation, now, true);
        }
        let hold = self.interaction_active || (pinch && next.is_some());
        let now = self.now();
        self.orbit.hold(hold, now);
        self.target_angle = next.unwrap_or_else(|| {
            screen_hinge_angle(self.screen).unwrap_or(if screen_id_is_cover(self.screen) { 0.0 } else { 180.0 })
        });
        if let Some(value) = next
            && pinch
        {
            self.angle.set(value);
            self.apply_pose();
            self.fit(false);
        }
        if let Some(model) = self.model.borrow().as_ref() {
            model.cancel_input();
        }
        self.scheduler.invalidate();
    }

    fn set_interaction_active(&mut self, active: bool, mode: InteractionMode) {
        if self.disposed {
            return;
        }
        let now = self.now();
        match mode {
            InteractionMode::Orbit => {
                if active {
                    self.hinge_leaf = None;
                }
                self.orbit.drag_active(active, now);
            }
            InteractionMode::Touch => {
                self.interaction_active = active;
                self.orbit.hold(active || self.preview_angle.is_some(), now);
                self.framing.hold(active, now);
            }
        }
        self.scheduler.invalidate();
    }

    fn reject_orientation(&mut self) {
        let requested = {
            let state = self.orbit_state.borrow();
            state.requested_orientation.is_some() || state.requested_panel.is_some()
        };
        if self.disposed || !requested {
            return;
        }
        self.clear_handoff();
        self.orbit_state.borrow_mut().requested_orientation = None;
        self.orbit_state.borrow_mut().view_orientation = screen_orientation(self.screen);
        let confirmed: Vec<DuoViewSnap> = self
            .active_snaps()
            .into_iter()
            .filter(|snap| Some(snap.orientation) == screen_orientation(self.screen))
            .collect();
        if let Some(snap) = nearest_duo_view(&self.orbit.rotation(), &confirmed) {
            self.orbit_state.borrow_mut().rest_face = snap.face;
            let now = self.now();
            self.orbit.set_pose(snap.rotation, now, false);
        }
        self.scheduler.invalidate();
    }

    fn frame_updated(&mut self, id: u32, primary: Option<&CanvasImage>) {
        if self.disposed || screen_id(self.screen) != Some(f64::from(id)) {
            return;
        }
        let key = duo_display_key(self.screen.as_ref());
        // The elected native feed is authoritative during handoff. Fixed-panel encoders can retain
        // an inactive blank until that surface changes again.
        if primary.is_none() && self.primary_key == key {
            return;
        }
        let Some(screen) = self.screen else { return };
        let source = match primary {
            Some(primary) => primary.clone(),
            None => self.sources[if id == DUO_PANEL_COVER { 0 } else { 1 }].to_image(),
        };
        if !duo_frame_matches(f64::from(source.width), f64::from(source.height), &screen) {
            return;
        }
        // Ignore native shutdown blanks only while waiting for an activation. Steady black
        // application content remains valid.
        if primary.is_none()
            && self.ready_key.is_empty()
            && self.now() - self.activation_at < DUO_BLANK_PROBE_MS
            && self.blank(&source)
        {
            return;
        }
        let index = if id == DUO_PANEL_COVER { 0 } else { 1 };
        {
            let canvas = self.surfaces[index].canvas.clone();
            let mut canvas = canvas.borrow_mut();
            let width = canvas.width();
            let height = canvas.height();
            canvas.set_fill_style(BLANK_FILL);
            canvas.fill_rect(0.0, 0.0, width, height);
            canvas.save();
            canvas.translate(width / 2.0, height / 2.0);
            // The inner panel is mounted a quarter turn from the native framebuffer.
            let rotate = id == DUO_PANEL_INNER;
            if rotate {
                canvas.rotate(PI / 2.0);
            }
            let source_width = f64::from(source.width);
            let source_height = f64::from(source.height);
            let scale = (width / if rotate { source_height } else { source_width })
                .min(height / if rotate { source_width } else { source_height });
            canvas.draw_image(
                &source,
                (-source_width * scale) / 2.0,
                (-source_height * scale) / 2.0,
                source_width * scale,
                source_height * scale,
            );
            canvas.restore();
        }
        self.surfaces[index].texture.mark_needs_update();
        self.ready_key = key.clone();
        if primary.is_some() {
            self.primary_key = key;
        }
        self.scheduler.invalidate();
    }

    fn resize(&mut self, width: f64, height: f64, ratio: f64) {
        if self.disposed || ![width, height, ratio].into_iter().all(f64::is_finite) || width <= 0.0 || height <= 0.0 {
            return;
        }
        self.viewport = Viewport { width, height, ratio: viewer_pixel_ratio(ratio) };
        self.fit(true);
        self.scheduler.invalidate();
    }

    fn screen_point(&mut self, x: f64, y: f64, captured: bool) -> Option<Point> {
        let requested = {
            let state = self.orbit_state.borrow();
            state.requested_orientation.is_some() || state.requested_panel.is_some()
        };
        if self.disposed || self.moving() || self.preview_angle.is_some() || requested {
            return None;
        }
        self.apply_pose();
        let screen = self.screen;
        let guard = self.model.borrow();
        let model = guard.as_ref()?;
        model.screen_point(x, y, &self.camera, screen.as_ref(), &self.ready_key, captured)
    }

    fn cancel_input(&mut self) {
        self.hinge_leaf = None;
        if let Some(model) = self.model.borrow().as_ref() {
            model.cancel_input();
        }
    }

    fn orbit(&mut self, x: f64, y: f64) {
        if self.disposed {
            return;
        }
        self.hinge_leaf = None;
        let now = self.now();
        let width = self.viewport.width;
        let height = self.viewport.height;
        self.orbit.orbit(x * width, y * height, now);
        self.scheduler.invalidate();
    }

    fn begin_hinge(&mut self, x: f64, y: f64) -> bool {
        if self.disposed || self.model.borrow().is_none() || self.screen.is_none() {
            return false;
        }
        self.apply_pose();
        let leaf = {
            let guard = self.model.borrow();
            let Some(model) = guard.as_ref() else { return false };
            model.hinge_leaf_at(x, y, &self.camera)
        };
        let Some(_leaf) = leaf else { return false };
        self.clear_handoff();
        self.orbit_state.borrow_mut().requested_orientation = None;
        let cover = self.screen.is_some_and(|screen| screen.is_cover());
        let angle = self.angle.get();
        self.hinge_leaf = Some(if cover && angle > 20.0 { DuoHingeLeaf::Left } else { DuoHingeLeaf::Right });
        let rotation = self.orbit.rotation();
        let now = self.now();
        self.orbit.set_pose(rotation, now, true);
        if let Some(model) = self.model.borrow().as_ref() {
            model.cancel_input();
        }
        true
    }

    fn reset_pose(&mut self) {
        if self.disposed {
            return;
        }
        self.hinge_leaf = None;
        self.orbit_state.borrow_mut().requested_orientation = None;
        self.clear_handoff();
        let orientation = screen_orientation(self.screen);
        let snap = orientation.and_then(|orientation| {
            self.active_snaps().into_iter().find(|candidate| candidate.orientation == orientation)
        });
        let snap_orientation = snap.as_ref().map(|snap| snap.orientation);
        let should_request = snap.is_some()
            && snap_orientation != self.orbit_state.borrow().view_orientation
            && self.on_orientation_requested.borrow().is_some();
        if should_request && let Some(snap_orientation) = snap_orientation {
            self.orbit_state.borrow_mut().view_orientation = Some(snap_orientation);
            self.orbit_state.borrow_mut().requested_orientation = Some(snap_orientation);
            if let Some(callback) = self.on_orientation_requested.borrow_mut().as_mut() {
                callback(snap_orientation);
            }
        }
        let target = snap.map(|snap| snap.rotation).unwrap_or(self.target_presentation);
        let now = self.now();
        self.orbit.reset(target, now);
        self.apply_pose();
        self.fit(false);
        self.scheduler.invalidate();
    }

    fn dispose_first_stage(&mut self) {
        if self.disposed {
            return;
        }
        self.clear_handoff();
        self.disposed = true;
        self.scheduler.dispose();
        let canvas = self.canvas.clone();
        (canvas.borrow_mut()).remove_context_lost_listener();
        let old = self.model.borrow_mut().take();
        if let Some(old) = old {
            self.scene.remove(&old.root);
            old.dispose();
        }
    }

    fn dispose_second_stage(&mut self) {
        if let Some(procedural) = self.procedural.take() {
            dispose_device_model(&procedural);
        }
        for surface in &self.surfaces {
            surface.texture.dispose();
        }
        self.scene.set_environment(None);
        if let Some(mut environment) = self.environment.take() {
            environment.dispose();
        }
        (self.renderer.borrow_mut()).dispose();
        (self.renderer.borrow_mut()).force_context_loss();
    }
}

pub struct DuoViewer {
    inner: Rc<RefCell<DuoViewerInner>>,
    slot: DeviceModelSlot<LoadedDeviceModel>,
}

impl DuoViewer {
    pub fn new(options: DuoViewerOptions) -> Result<Self, String> {
        let DuoViewerOptions {
            canvas,
            sources,
            on_unavailable,
            on_panel_requested,
            on_orientation_requested,
            build_model,
            asset,
            load_model,
            on_model_error,
            runtime,
        } = options;
        let mut surfaces: Vec<Surface> = Vec::new();
        for (width, height) in [(DUO_COVER_PIXELS.0, DUO_COVER_PIXELS.1), (DUO_INNER_PIXELS.0, DUO_INNER_PIXELS.1)] {
            let created = (runtime.borrow_mut()).create_canvas(width, height);
            let Some(canvas_2d) = created else {
                for surface in &surfaces {
                    surface.texture.dispose();
                }
                return Err("Duo display canvas is unavailable".to_string());
            };
            {
                let mut context = canvas_2d.borrow_mut();
                context.set_fill_style(BLANK_FILL);
                context.fill_rect(0.0, 0.0, f64::from(width), f64::from(height));
            }
            let texture = Texture::new();
            surfaces.push(Surface { canvas: canvas_2d, texture });
        }
        let mut surface_iter = surfaces.into_iter();
        let Some(surface_cover) = surface_iter.next() else {
            return Err("Duo display canvas is unavailable".to_string());
        };
        let Some(surface_inner) = surface_iter.next() else {
            return Err("Duo display canvas is unavailable".to_string());
        };
        let surfaces = [surface_cover, surface_inner];
        let renderer = (runtime.borrow_mut()).create_renderer(canvas.clone());
        let mut scene = Scene::new();
        let environment = (runtime.borrow_mut()).create_environment(&renderer);
        scene.set_environment(environment.as_ref().map(|environment| environment.texture.clone()));
        scene.set_lights(
            if environment.is_some() { 1.2 } else { 2.4 },
            vec![
                DirectionalLight::new(0xffffff, 4.0, Vec3::new(-6.0, 10.0, 14.0)),
                DirectionalLight::new(0xc7dcff, 2.0, Vec3::new(8.0, -3.0, -5.0)),
            ],
        );
        let camera = PerspectiveCamera::new(36.0, 1.0, 0.1, 150.0);
        let build_model: Rc<dyn Fn() -> NodeRef> = build_model.unwrap_or_else(|| Rc::new(build_duo_model));
        let procedural = Some(build_model());
        let model: Rc<RefCell<Option<DuoScene>>> = Rc::new(RefCell::new(None));
        let orbit_state = Rc::new(RefCell::new(OrbitState {
            rest_face: DuoRestFace::Inside,
            requested_panel: None,
            requested_orientation: None,
            view_orientation: None,
            handoff_timer: None,
            screen: None,
        }));
        let angle = Rc::new(Cell::new(180.0));
        let on_unavailable = Rc::new(RefCell::new(on_unavailable));
        let on_panel_requested = Rc::new(RefCell::new(on_panel_requested));
        let on_orientation_requested = Rc::new(RefCell::new(on_orientation_requested));
        let on_model_error = Rc::new(RefCell::new(on_model_error));
        let reduced = (runtime.borrow()).reduced_motion();
        let scheduler_runtime = runtime.clone();
        let scheduler_request_runtime = runtime.clone();
        let choose_model = model.clone();
        let choose_state = orbit_state.clone();
        let choose_angle = angle.clone();
        let choose_runtime = runtime.clone();
        let choose_panel_cb = on_panel_requested.clone();
        let choose_orientation_cb = on_orientation_requested.clone();
        let inner = Rc::new_cyclic(|weak: &Weak<RefCell<DuoViewerInner>>| {
            let render_weak = weak.clone();
            let scheduler = create_render_scheduler(
                move || {
                    if let Some(inner) = render_weak.upgrade() {
                        inner.borrow_mut().on_frame();
                    }
                },
                move |callback| (scheduler_request_runtime.borrow_mut()).request_frame(callback),
                move |id| (scheduler_runtime.borrow_mut()).cancel_frame(id),
            );
            let choose_weak = weak.clone();
            let choose = move |rotation: &Quaternion| -> Quaternion {
                let snaps = {
                    let state = choose_state.borrow();
                    let model_guard = choose_model.borrow();
                    let Some(model) = model_guard.as_ref() else { return *rotation };
                    let screen = state.screen;
                    let physical = screen.is_some_and(|screen| screen.supports_physical_orientation());
                    let panel_cb_present = choose_panel_cb.borrow().is_some();
                    let panel =
                        if screen.is_some_and(|screen| screen.is_cover()) { DUO_PANEL_COVER } else { DUO_PANEL_INNER };
                    if !physical || !panel_cb_present {
                        duo_view_snaps(&model.rest_frames(panel), panel)
                    } else {
                        let cover = duo_view_snaps(&model.rest_frames(DUO_PANEL_COVER), DUO_PANEL_COVER);
                        let current_angle = choose_angle.get();
                        if current_angle > 20.0 && current_angle < 180.0 {
                            let mut combined = duo_view_snaps(&model.rest_frames(DUO_PANEL_INNER), DUO_PANEL_INNER);
                            combined.extend(cover);
                            combined
                        } else {
                            duo_view_snaps(&model.rest_frames(panel), panel)
                        }
                    }
                };
                let Some(snap) = nearest_duo_view(rotation, &snaps) else { return *rotation };
                let panel = if snap.face == DuoRestFace::Cover { DUO_PANEL_COVER } else { DUO_PANEL_INNER };
                let (screen, current_panel, requested_panel, view_orientation) = {
                    let state = choose_state.borrow();
                    (state.screen, state.requested_panel, state.requested_panel, state.view_orientation)
                };
                choose_state.borrow_mut().rest_face = snap.face;
                let requested_screen = screen.and_then(|screen| screen.screen_id);
                let current = current_panel.map(f64::from).or(requested_screen);
                let panel_cb_present = choose_panel_cb.borrow().is_some();
                let orientation_cb_present = choose_orientation_cb.borrow().is_some();
                if screen.is_some() && panel_cb_present && Some(f64::from(panel)) != current {
                    if let Some(timer) = choose_state.borrow_mut().handoff_timer.take() {
                        (choose_runtime.borrow_mut()).clear_timeout(timer);
                    }
                    choose_state.borrow_mut().requested_panel = Some(panel);
                    if let Some(model) = choose_model.borrow().as_ref() {
                        model.cancel_input();
                    }
                    if let Some(callback) = choose_panel_cb.borrow_mut().as_mut() {
                        callback(panel);
                    }
                    let timer_weak = choose_weak.clone();
                    let timer = (choose_runtime.borrow_mut()).set_timeout(
                        Box::new(move || {
                            if let Some(inner) = timer_weak.upgrade() {
                                inner.borrow_mut().handoff_timeout();
                            }
                        }),
                        DUO_HANDOFF_TIMEOUT_MS as u64,
                    );
                    choose_state.borrow_mut().handoff_timer = Some(timer);
                } else if screen.is_some()
                    && requested_panel.is_none()
                    && Some(snap.orientation) != view_orientation
                    && orientation_cb_present
                {
                    choose_state.borrow_mut().view_orientation = Some(snap.orientation);
                    choose_state.borrow_mut().requested_orientation = Some(snap.orientation);
                    if let Some(callback) = choose_orientation_cb.borrow_mut().as_mut() {
                        callback(snap.orientation);
                    }
                }
                snap.rotation
            };
            let orbit = create_device_motion(choose);
            RefCell::new(DuoViewerInner {
                runtime,
                canvas,
                sources,
                surfaces,
                renderer,
                scene,
                environment,
                camera,
                model,
                screen: None,
                ready_key: String::new(),
                primary_key: String::new(),
                activation_at: 0.0,
                disposed: false,
                failed: false,
                viewport: Viewport::zero(),
                buffer: Viewport { width: 0.0, height: 0.0, ratio: 0.0 },
                orbit_state,
                angle,
                target_angle: 180.0,
                preview_angle: None,
                hinge_leaf: None,
                applied_angle: f64::NAN,
                interaction_active: false,
                framing: create_device_framing(),
                first_pose: true,
                fold_pending: false,
                physical_pose: DuoPose::Open,
                presentation_angle: 180.0,
                target_presentation: Quaternion::IDENTITY,
                last_time: 0.0,
                reduced,
                pivot: Vec3::ZERO,
                target_pivot: Vec3::ZERO,
                procedural,
                orbit,
                scheduler,
                build_model,
                on_unavailable,
                on_orientation_requested,
                on_model_error,
            })
        });
        let procedural_asset = inner.borrow().procedural.clone();
        if let Some(procedural_asset) = procedural_asset {
            let install_result = inner.borrow_mut().install_body(procedural_asset, false);
            if let Err(cause) = install_result {
                // Clean up anything already created before reporting the construction failure.
                let mut inner_guard = inner.borrow_mut();
                if let Some(procedural) = inner_guard.procedural.take() {
                    dispose_device_model(&procedural);
                }
                for surface in &inner_guard.surfaces {
                    surface.texture.dispose();
                }
                if let Some(mut environment) = inner_guard.environment.take() {
                    environment.dispose();
                }
                (inner_guard.renderer.borrow_mut()).dispose();
                (inner_guard.renderer.borrow_mut()).force_context_loss();
                return Err(cause);
            }
        }
        let context_lost_weak = Rc::downgrade(&inner);
        {
            let canvas_handle = inner.borrow().canvas.clone();
            (canvas_handle.borrow_mut()).listen_context_lost(Box::new(move || {
                if let Some(inner) = context_lost_weak.upgrade() {
                    inner.borrow_mut().fail();
                }
            }));
        }
        let load_weak = Rc::downgrade(&inner);
        let shared_loader: SharedModelLoader = load_model.unwrap_or_else(|| {
            Rc::new(RefCell::new(
                move |source: &DeviceAssetSource,
                      signal: AbortSignal,
                      completion: ModelCompletion<LoadedDeviceModel>| {
                    let result = load_device_model_local(source, &signal);
                    completion(result);
                },
            ))
        });
        let slot_install_weak = load_weak.clone();
        let slot = DeviceModelSlot::new(
            move |source, signal, completion| {
                (shared_loader.borrow_mut())(source, signal, completion);
            },
            move |model| {
                let Some(inner) = slot_install_weak.upgrade() else {
                    if let Some(model) = model {
                        model.dispose();
                    }
                    return Ok(());
                };
                inner.borrow_mut().model_slot_install(model)
            },
            {
                let error_weak = load_weak;
                Some(Box::new(move |cause| {
                    if let Some(inner) = error_weak.upgrade() {
                        let callback = inner.borrow().on_model_error.clone();
                        if let Some(callback) = callback.borrow_mut().as_mut() {
                            callback(cause);
                        }
                    }
                }))
            },
        );
        let mut viewer = Self { inner, slot };
        viewer.slot.set(asset.map(DeviceAssetSource::Model));
        Ok(viewer)
    }

    pub fn set_screen(&mut self, next: Option<DeviceScreen>) {
        self.inner.borrow_mut().set_screen(next);
    }

    pub fn set_hinge_preview(&mut self, angle: Option<f64>, pinch: bool) {
        self.inner.borrow_mut().set_hinge_preview(angle, pinch);
    }

    pub fn set_interaction_active(&mut self, active: bool, mode: Option<InteractionMode>) {
        self.inner.borrow_mut().set_interaction_active(active, mode.unwrap_or(InteractionMode::Touch));
    }

    pub fn reject_orientation(&mut self) {
        self.inner.borrow_mut().reject_orientation();
    }

    pub fn frame_updated(&mut self, id: u32, primary: Option<&CanvasImage>) {
        self.inner.borrow_mut().frame_updated(id, primary);
    }

    pub fn resize(&mut self, width: f64, height: f64, ratio: f64) {
        self.inner.borrow_mut().resize(width, height, ratio);
    }

    pub fn screen_point(&mut self, x: f64, y: f64, captured: bool) -> Option<Point> {
        self.inner.borrow_mut().screen_point(x, y, captured)
    }

    pub fn orbit(&mut self, x: f64, y: f64) {
        self.inner.borrow_mut().orbit(x, y);
    }

    pub fn begin_hinge(&mut self, x: f64, y: f64) -> bool {
        self.inner.borrow_mut().begin_hinge(x, y)
    }

    pub fn reset_pose(&mut self) {
        self.inner.borrow_mut().reset_pose();
    }

    pub fn cancel_input(&mut self) {
        self.inner.borrow_mut().cancel_input();
    }

    pub fn capture(&mut self) -> Option<CapturedImage> {
        {
            let inner = self.inner.borrow();
            if inner.disposed
                || inner.failed
                || inner.model.borrow().is_none()
                || inner.viewport.width == 0.0
                || inner.viewport.height == 0.0
            {
                return None;
            }
        }
        let canvas = self.inner.borrow().canvas.clone();
        let weak = Rc::downgrade(&self.inner);
        capture_canvas(&canvas, &mut || {
            if let Some(inner) = weak.upgrade() {
                let mut inner = inner.borrow_mut();
                inner.apply_pose();
                inner.update_camera();
                let _ignored = inner.draw();
            }
        })
    }

    pub fn dispose(&mut self) {
        let disposed = {
            let mut inner = self.inner.borrow_mut();
            if inner.disposed {
                true
            } else {
                inner.dispose_first_stage();
                false
            }
        };
        if disposed {
            return;
        }
        self.slot.dispose();
        self.inner.borrow_mut().dispose_second_stage();
    }
}
