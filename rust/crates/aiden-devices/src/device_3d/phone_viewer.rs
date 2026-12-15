//! Phone and foldable 3D viewer controller. Port of `renderer/lib/device-3d/phone-viewer.ts`.

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;

use crate::client::{AbortSignal, DeviceScreen};

use super::android_fold_scene::{
    DEFAULT_FOLD_INNER_ASPECT, FoldScene, create_android_fold_scene, is_fold_inner_aspect,
};
use super::device_motion::{DeviceMotion, create_device_motion};
use super::framing::{DeviceFraming, create_device_framing};
use super::hardware_models::build_handset_model;
use super::interaction::{InteractionMode, Point, RenderScheduler, create_render_scheduler};
use super::math::{Box3, Matrix4, PerspectiveCamera, Quaternion, Vec3};
use super::model_registry::DeviceModelId;
use super::model_scene::{
    LoadedDeviceModel, ModelPhoneScene, create_model_phone_scene, dispose_device_model, load_device_model_local,
};
use super::model_source::{
    DeviceAccessorySource, DeviceAssetSource, DeviceModelSlot, DeviceModelSource, ModelCompletion, ModelResource,
};
use super::phone_scene::{PhoneDisplayLayout, PhoneScene, create_phone_scene, phone_display_layout};
use super::scene::{DirectionalLight, NodeExt, NodeRef, Scene, Texture};
use super::shape_profile::{DeviceShapeId, DeviceShapeProfile, IOS_PHONE_SHAPE};
use super::view_snap::{DeviceViewSnap, nearest_device_view};
use super::viewer_runtime::{
    CapturedImage, SourceCanvas, ViewerCanvasTarget, ViewerEnvironment, ViewerRenderer, ViewerRuntime, capture_canvas,
    viewer_pixel_ratio,
};

pub const ANDROID_ORIENTATION_TURN_MS: f64 = 450.0;
pub const ANDROID_FOLD_TURN_MS: f64 = 850.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoneZoomLimits {
    pub closer: f64,
    pub farther: f64,
}

/// Pinch zoom range, as natural-log steps from the fitted distance.
pub const PHONE_ZOOM_LIMITS: PhoneZoomLimits = PhoneZoomLimits { closer: 0.9, farther: 0.6 };

fn is_android(profile: &DeviceShapeProfile) -> bool {
    matches!(profile.id, DeviceShapeId::AndroidPhone | DeviceShapeId::AndroidTablet)
}

pub type SharedModelLoader =
    Rc<RefCell<dyn FnMut(&DeviceAssetSource, AbortSignal, ModelCompletion<LoadedDeviceModel>)>>;

/// The callbacks run while the viewer is busy: they must hand work to a queue, never call back
/// into (or dispose) the viewer directly.
pub struct PhoneViewerOptions {
    pub canvas: Rc<RefCell<dyn ViewerCanvasTarget>>,
    pub source: SourceCanvas,
    pub on_unavailable: Box<dyn FnMut()>,
    pub on_framing_aspect: Option<Box<dyn FnMut(f64)>>,
    pub profile: Option<&'static DeviceShapeProfile>,
    pub model: Option<DeviceModelId>,
    pub asset: Option<DeviceModelSource>,
    pub accessory: Option<DeviceAccessorySource>,
    pub fold_angle: Option<f64>,
    pub runtime: Rc<RefCell<dyn ViewerRuntime>>,
    pub load_model: Option<SharedModelLoader>,
    pub on_model_error: Option<Box<dyn FnMut(String)>>,
}

enum AnyScene {
    Phone(PhoneScene),
    Fold(FoldScene),
    Model(ModelPhoneScene),
}

impl AnyScene {
    fn root(&self) -> NodeRef {
        match self {
            Self::Phone(scene) => scene.root.clone(),
            Self::Fold(scene) => scene.root.clone(),
            Self::Model(scene) => scene.root.clone(),
        }
    }
    fn orientation(&self) -> NodeRef {
        match self {
            Self::Phone(scene) => scene.orientation.clone(),
            Self::Fold(scene) => scene.orientation.clone(),
            Self::Model(scene) => scene.orientation.clone(),
        }
    }
    fn width(&self) -> f64 {
        match self {
            Self::Phone(scene) => scene.width,
            Self::Fold(scene) => scene.width,
            Self::Model(scene) => scene.width,
        }
    }
    fn height(&self) -> f64 {
        match self {
            Self::Phone(scene) => scene.height,
            Self::Fold(scene) => scene.height,
            Self::Model(scene) => scene.height,
        }
    }
    fn has_set_angle(&self) -> bool {
        match self {
            Self::Phone(scene) => scene.has_set_angle(),
            Self::Fold(scene) => scene.has_set_angle(),
            Self::Model(_) => false,
        }
    }
    fn set_display(&self, texture: Texture, layout: PhoneDisplayLayout) {
        match self {
            Self::Phone(scene) => scene.set_display(texture, layout),
            Self::Fold(scene) => scene.set_display(texture, layout),
            Self::Model(scene) => scene.set_display(texture, layout),
        }
    }
    fn set_angle(&self, angle: f64) {
        if let Self::Fold(scene) = self {
            scene.set_angle(angle);
        }
    }
    fn screen_point(&self, x: f64, y: f64, camera: &PerspectiveCamera, captured: bool) -> Option<Point> {
        match self {
            Self::Phone(scene) => scene.screen_point(x, y, camera, captured),
            Self::Fold(scene) => scene.screen_point(x, y, camera, captured),
            Self::Model(scene) => scene.screen_point(x, y, camera, captured),
        }
    }
    fn dispose(&self) {
        match self {
            Self::Phone(scene) => scene.dispose(),
            Self::Fold(scene) => scene.dispose(),
            Self::Model(scene) => scene.dispose(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Viewport {
    width: f64,
    height: f64,
    pixel_ratio: f64,
}

impl Viewport {
    fn zero() -> Self {
        Self { width: 0.0, height: 0.0, pixel_ratio: 1.0 }
    }
}

#[derive(Debug, Clone, Copy)]
struct Turn {
    from: f64,
    to: f64,
    started_at: f64,
}

type FramingAspectCallback = Option<Box<dyn FnMut(f64)>>;
type ModelErrorCallback = Option<Box<dyn FnMut(String)>>;

struct PhoneViewerInner {
    runtime: Rc<RefCell<dyn ViewerRuntime>>,
    canvas: Rc<RefCell<dyn ViewerCanvasTarget>>,
    source: SourceCanvas,
    renderer: Rc<RefCell<dyn ViewerRenderer>>,
    texture: Texture,
    texture_width: u32,
    texture_height: u32,
    scene: Scene,
    environment: Option<ViewerEnvironment>,
    camera: PerspectiveCamera,
    screen: Option<DeviceScreen>,
    has_frame: bool,
    layout: PhoneDisplayLayout,
    profile: &'static DeviceShapeProfile,
    fold_angle: Option<f64>,
    orientation_angle: f64,
    orientation_turn: Option<Turn>,
    fold_turn: Option<Turn>,
    model_id: Option<DeviceModelId>,
    model_asset: Option<NodeRef>,
    glb: Option<LoadedDeviceModel>,
    asset_source: Option<DeviceModelSource>,
    accessory: Option<LoadedDeviceModel>,
    accessory_bounds: Option<Box3>,
    fold_aspect: f64,
    phone: AnyScene,
    disposed: bool,
    failed: bool,
    motion: DeviceMotion,
    framing: DeviceFraming,
    zoom: f64,
    viewport: Viewport,
    drawing_buffer: Viewport,
    framing_aspect: Option<f64>,
    scheduler: RenderScheduler,
    on_unavailable: Rc<RefCell<Box<dyn FnMut()>>>,
    on_framing_aspect: Rc<RefCell<FramingAspectCallback>>,
    on_model_error: Rc<RefCell<ModelErrorCallback>>,
}

impl PhoneViewerInner {
    fn raw_aspect(&self) -> f64 {
        if self.has_frame { f64::from(self.source.width()) / f64::from(self.source.height()) } else { f64::NAN }
    }

    fn source_width(&self) -> f64 {
        if self.has_frame { f64::from(self.source.width()) } else { 0.0 }
    }

    fn source_height(&self) -> f64 {
        if self.has_frame { f64::from(self.source.height()) } else { 0.0 }
    }

    fn now(&self) -> f64 {
        (self.runtime.borrow()).now()
    }

    fn reduced_motion(&self) -> bool {
        (self.runtime.borrow()).reduced_motion()
    }

    fn create_fold_scene(&self, angle: f64, layout: PhoneDisplayLayout) -> AnyScene {
        AnyScene::Fold(create_android_fold_scene(self.texture.clone(), layout, angle, self.fold_aspect))
    }

    fn family_scene(&self) -> AnyScene {
        if self.fold_angle.is_some() && is_android(self.profile) {
            self.create_fold_scene(self.fold_angle.unwrap_or(180.0), self.layout)
        } else {
            AnyScene::Phone(create_phone_scene(self.texture.clone(), self.layout, self.profile))
        }
    }

    fn visible_fold_angle(&self, fallback: f64) -> f64 {
        let Some(turn) = self.fold_turn else { return fallback };
        let progress = ((self.now() - turn.started_at) / ANDROID_FOLD_TURN_MS).min(1.0);
        let eased = progress * progress * (3.0 - 2.0 * progress);
        turn.from + (turn.to - turn.from) * eased
    }

    fn apply_pose(&self) {
        self.phone.root().set_quaternion(self.motion.rotation());
        self.phone.orientation().set_rotation_z(self.orientation_angle);
    }

    fn apply_camera(&mut self) {
        let distance = self.framing.distance();
        self.camera.position.set(self.framing.center.x, self.framing.center.y, distance * (-self.zoom).exp());
        self.camera.look_at(Vec3::new(self.framing.center.x, self.framing.center.y, 0.0));
        self.camera.update_projection_matrix();
    }

    fn fit(&mut self, immediate: bool) {
        if self.viewport.width == 0.0 || self.viewport.height == 0.0 {
            return;
        }
        self.camera.aspect = self.viewport.width / self.viewport.height;
        let width = self.phone.width();
        let height = self.phone.height();
        let mut bounds =
            Box3::new(Vec3::new(-width / 2.0, -height / 2.0, 0.0), Vec3::new(width / 2.0, height / 2.0, 0.0));
        if self.glb.is_some()
            && let Some(accessory_bounds) = self.accessory_bounds
        {
            bounds.union(&accessory_bounds);
        }
        bounds.apply_matrix4(&Matrix4::make_rotation_z(self.orientation_angle));
        let size = bounds.get_size();
        let aspect = size.x / size.y;
        if self.framing_aspect.is_none_or(|previous| previous != aspect) {
            self.framing_aspect = Some(aspect);
            if let Some(callback) = self.on_framing_aspect.borrow_mut().as_mut() {
                callback(aspect);
            }
        }
        self.phone.root().update_world();
        let root_bounds = self.phone.root().bounding_box();
        let now = self.now();
        let vertical = (self.camera.fov * PI) / 360.0;
        let aspect_ratio = self.camera.aspect;
        self.framing.set_bounds(root_bounds, vertical, aspect_ratio, now, immediate);
        self.apply_camera();
    }

    /// T3's GLB bodies were authored for T3's lights alone; the room reflections the procedural PBR
    /// bodies need wash their glossy black parts out to grey. Each body gets its own lighting.
    fn light_for(&mut self, bundled: bool) {
        let environment_texture = self.environment.as_ref().map(|environment| environment.texture.clone());
        self.scene.set_environment(if bundled { None } else { environment_texture });
        let ambient = if bundled || self.environment.is_none() { 2.4 } else { 0.6 };
        let (key, rim, fill) = if bundled { (5.0, 4.0, 2.0) } else { (3.2, 2.2, 1.2) };
        let (key_color, fill_color) = if bundled { (0xe4edff, 0x9facd4) } else { (0xffffff, 0xc7dcff) };
        self.scene.set_lights(
            ambient,
            vec![
                DirectionalLight::new(key_color, key, Vec3::new(-3.0, 4.0, 5.0)),
                DirectionalLight::new(0xffffff, rim, Vec3::new(3.0, 1.0, -3.0)),
                DirectionalLight::new(fill_color, fill, Vec3::new(-2.0, -2.0, -4.0)),
            ],
        );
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
        if self.drawing_buffer.width != self.viewport.width
            || self.drawing_buffer.height != self.viewport.height
            || self.drawing_buffer.pixel_ratio != self.viewport.pixel_ratio
        {
            (self.renderer.borrow_mut()).set_drawing_buffer_size(
                self.viewport.width,
                self.viewport.height,
                self.viewport.pixel_ratio,
            );
            self.drawing_buffer = self.viewport;
        }
        let renderer = self.renderer.clone();
        (renderer.borrow_mut()).render(&self.scene, &self.camera)
    }

    fn on_frame(&mut self) {
        if self.disposed || self.failed || self.viewport.width == 0.0 || self.viewport.height == 0.0 {
            return;
        }
        let now = self.now();
        let reduced = self.reduced_motion();
        if self.motion.advance(now, reduced) {
            self.apply_pose();
            self.fit(reduced);
        }
        if let Some(turn) = self.orientation_turn {
            let progress = ((now - turn.started_at) / ANDROID_ORIENTATION_TURN_MS).min(1.0);
            let eased = progress * progress * (3.0 - 2.0 * progress);
            self.orientation_angle = turn.from + (turn.to - turn.from) * eased;
            if progress >= 1.0 {
                self.orientation_turn = None;
            }
            self.apply_pose();
            self.fit(reduced);
        }
        if let Some(turn) = self.fold_turn
            && self.phone.has_set_angle()
        {
            let progress = ((now - turn.started_at) / ANDROID_FOLD_TURN_MS).min(1.0);
            let eased = progress * progress * (3.0 - 2.0 * progress);
            self.phone.set_angle(turn.from + (turn.to - turn.from) * eased);
            if progress >= 1.0 {
                self.fold_turn = None;
            }
            self.fit(reduced);
        }
        self.framing.advance(now, reduced);
        self.apply_camera();
        if self.draw().is_err() {
            self.fail();
            return;
        }
        if self.motion.needs_frame()
            || self.framing.needs_frame()
            || self.orientation_turn.is_some()
            || self.fold_turn.is_some()
        {
            self.scheduler.invalidate();
        }
    }

    fn swap(&mut self, next: AnyScene, procedural: Option<NodeRef>) {
        self.fold_turn = None;
        let old_root = self.phone.root();
        self.scene.remove(&old_root);
        self.phone.dispose();
        if let Some(model_asset) = self.model_asset.take() {
            dispose_device_model(&model_asset);
        }
        self.model_asset = procedural;
        self.phone = next;
        let new_root = self.phone.root();
        self.scene.add(&new_root);
        self.light_for(self.glb.is_some());
        if let Some(accessory) = self.accessory.clone() {
            if self.glb.is_some() {
                self.phone.orientation().add(&accessory.asset);
            } else {
                accessory.asset.remove_from_parent();
            }
        }
        self.apply_pose();
        self.fit(true);
        self.scheduler.invalidate();
    }

    fn install_model(&mut self, id: Option<DeviceModelId>) {
        let mut asset = id.filter(|id| *id != DeviceModelId::IphoneDuo).map(build_handset_model);
        let next = if let Some(model_asset) = asset.clone() {
            match create_model_phone_scene(model_asset.clone(), self.texture.clone(), self.layout) {
                Ok(scene) => AnyScene::Model(scene),
                Err(_) => {
                    dispose_device_model(&model_asset);
                    asset = None;
                    self.family_scene()
                }
            }
        } else {
            self.family_scene()
        };
        self.swap(next, asset);
    }

    fn model_slot_install(&mut self, model: Option<LoadedDeviceModel>) -> Result<(), String> {
        if self.disposed {
            self.glb = None;
            return Ok(());
        }
        // Validate and prepare the GLB scene before releasing the visible body; an error keeps it.
        let next = match &model {
            Some(loaded) => Some(AnyScene::Model(create_model_phone_scene(
                loaded.asset.clone(),
                self.texture.clone(),
                self.layout,
            )?)),
            None => None,
        };
        let showing_glb = self.glb.is_some();
        self.glb = model;
        if let Some(next) = next {
            self.swap(next, None);
        } else if showing_glb {
            let id = self.model_id;
            self.install_model(id);
        }
        Ok(())
    }

    fn accessory_slot_install(&mut self, model: Option<LoadedDeviceModel>) -> Result<(), String> {
        let bounds = model.as_ref().map(|loaded| {
            loaded.asset.update_world();
            loaded.asset.bounding_box()
        });
        if let Some(bounds) = bounds
            && (bounds.is_empty()
                || ![bounds.min.x, bounds.min.y, bounds.min.z, bounds.max.x, bounds.max.y, bounds.max.z]
                    .into_iter()
                    .all(f64::is_finite))
        {
            return Err("Device accessory has invalid bounds".to_string());
        }
        if let Some(accessory) = self.accessory.take() {
            accessory.asset.remove_from_parent();
        }
        self.accessory = model;
        self.accessory_bounds = bounds;
        if self.disposed {
            return Ok(());
        }
        if self.glb.is_some()
            && let Some(accessory) = &self.accessory
        {
            self.phone.orientation().add(&accessory.asset);
        }
        self.fit(true);
        self.scheduler.invalidate();
        Ok(())
    }

    fn update_layout(&mut self, next_profile: &'static DeviceShapeProfile) {
        let next = phone_display_layout(self.screen.as_ref(), self.source_width(), self.source_height());
        let resized = self.texture_width != self.source.width() || self.texture_height != self.source.height();
        let profile_changed = !std::ptr::eq(next_profile, self.profile);
        if resized
            || profile_changed
            || next.aspect != self.layout.aspect
            || next.raw_landscape != self.layout.raw_landscape
            || next.rotation != self.layout.rotation
        {
            if resized {
                let previous = self.texture.clone();
                self.texture = Texture::new();
                self.texture_width = self.source.width();
                self.texture_height = self.source.height();
                self.phone.set_display(self.texture.clone(), next);
                previous.dispose();
            }
            let frame_aspect = self.raw_aspect();
            let inner_changed = is_fold_inner_aspect(frame_aspect) && frame_aspect != self.fold_aspect;
            if inner_changed {
                self.fold_aspect = frame_aspect;
            }
            let imported = self.model_asset.is_some() || self.glb.is_some();
            if !imported && self.phone.has_set_angle() && inner_changed {
                let angle = self.visible_fold_angle(self.fold_angle.unwrap_or(180.0));
                let old_root = self.phone.root();
                self.scene.remove(&old_root);
                self.phone.dispose();
                self.phone = self.create_fold_scene(angle, next);
                self.scene.add(&self.phone.root());
            } else if !imported && !self.phone.has_set_angle() && (profile_changed || next.aspect != self.layout.aspect)
            {
                let old_root = self.phone.root();
                self.scene.remove(&old_root);
                self.phone.dispose();
                self.phone = AnyScene::Phone(create_phone_scene(self.texture.clone(), next, next_profile));
                self.scene.add(&self.phone.root());
            } else {
                self.phone.set_display(self.texture.clone(), next);
            }
            if next.rotation != self.layout.rotation {
                if is_android(next_profile) && !self.phone.has_set_angle() && !self.reduced_motion() {
                    let difference = (next.rotation - self.orientation_angle)
                        .sin()
                        .atan2((next.rotation - self.orientation_angle).cos());
                    let now = self.now();
                    self.orientation_turn = Some(Turn {
                        from: self.orientation_angle,
                        to: self.orientation_angle + difference,
                        started_at: now,
                    });
                } else {
                    self.orientation_turn = None;
                    self.orientation_angle = if self.phone.has_set_angle() { 0.0 } else { next.rotation };
                }
            }
            self.layout = next;
            self.profile = next_profile;
            self.apply_pose();
            let immediate = self.orientation_turn.is_none();
            self.fit(immediate);
        }
        self.apply_pose();
    }
}

pub struct PhoneViewer {
    inner: Rc<RefCell<PhoneViewerInner>>,
    model_slot: DeviceModelSlot<LoadedDeviceModel>,
    accessory_slot: DeviceModelSlot<LoadedDeviceModel>,
}

impl PhoneViewer {
    pub fn new(options: PhoneViewerOptions) -> Self {
        let PhoneViewerOptions {
            canvas,
            source,
            on_unavailable,
            on_framing_aspect,
            profile,
            model,
            asset,
            accessory,
            fold_angle,
            runtime,
            load_model,
            on_model_error,
        } = options;
        let profile = profile.unwrap_or(&IOS_PHONE_SHAPE);
        let renderer = (runtime.borrow_mut()).create_renderer(canvas.clone());
        let texture = Texture::new();
        let texture_width = source.width();
        let texture_height = source.height();
        let mut scene = Scene::new();
        let environment = (runtime.borrow_mut()).create_environment(&renderer);
        scene.set_environment(environment.as_ref().map(|environment| environment.texture.clone()));
        let mut camera = PerspectiveCamera::new(32.0, 1.0, 0.1, 30.0);
        camera.position.z = 5.5;
        let layout = phone_display_layout(None, 0.0, 0.0);
        let orientation_angle = if fold_angle.is_some() && is_android(profile) { 0.0 } else { layout.rotation };
        let on_unavailable = Rc::new(RefCell::new(on_unavailable));
        let on_framing_aspect = Rc::new(RefCell::new(on_framing_aspect));
        let on_model_error = Rc::new(RefCell::new(on_model_error));
        let snap = DeviceViewSnap { orientation: "", rotation: Quaternion::IDENTITY, yaw_limit: PI / 3.0 };
        let mut motion = create_device_motion(move |rotation| {
            nearest_device_view(rotation, std::slice::from_ref(&snap))
                .map(|chosen| chosen.rotation)
                .unwrap_or(*rotation)
        });
        let now = (runtime.borrow()).now();
        motion.set_pose(Quaternion::IDENTITY, now, true);
        let framing = create_device_framing();
        let scheduler_runtime = runtime.clone();
        let scheduler_request_runtime = runtime.clone();
        let phone = if fold_angle.is_some() && is_android(profile) {
            AnyScene::Fold(create_android_fold_scene(
                texture.clone(),
                layout,
                fold_angle.unwrap_or(180.0),
                DEFAULT_FOLD_INNER_ASPECT,
            ))
        } else {
            AnyScene::Phone(create_phone_scene(texture.clone(), layout, profile))
        };
        let inner = Rc::new_cyclic(|weak: &std::rc::Weak<RefCell<PhoneViewerInner>>| {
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
            RefCell::new(PhoneViewerInner {
                runtime,
                canvas,
                source,
                renderer,
                texture,
                texture_width,
                texture_height,
                scene,
                environment,
                camera,
                screen: None,
                has_frame: false,
                layout,
                profile,
                fold_angle,
                orientation_angle,
                orientation_turn: None,
                fold_turn: None,
                model_id: None,
                model_asset: None,
                glb: None,
                asset_source: None,
                accessory: None,
                accessory_bounds: None,
                fold_aspect: DEFAULT_FOLD_INNER_ASPECT,
                phone,
                disposed: false,
                failed: false,
                motion,
                framing,
                zoom: 0.0,
                viewport: Viewport::zero(),
                drawing_buffer: Viewport { width: 0.0, height: 0.0, pixel_ratio: 0.0 },
                framing_aspect: None,
                scheduler,
                on_unavailable,
                on_framing_aspect,
                on_model_error,
            })
        });
        {
            let root = inner.borrow().phone.root();
            inner.borrow_mut().scene.add(&root);
        }
        inner.borrow_mut().light_for(false);
        inner.borrow_mut().apply_pose();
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
        let model_loader = shared_loader.clone();
        let model_install_weak = load_weak.clone();
        let model_slot = DeviceModelSlot::new(
            move |source, signal, completion| {
                (model_loader.borrow_mut())(source, signal, completion);
            },
            move |model| {
                let Some(inner) = model_install_weak.upgrade() else {
                    if let Some(model) = model {
                        model.dispose();
                    }
                    return Ok(());
                };
                inner.borrow_mut().model_slot_install(model)
            },
            {
                let error_weak = load_weak.clone();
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
        let accessory_loader = shared_loader;
        let accessory_install_weak = load_weak.clone();
        let accessory_slot = DeviceModelSlot::new(
            move |source, signal, completion| {
                (accessory_loader.borrow_mut())(source, signal, completion);
            },
            move |model| {
                let Some(inner) = accessory_install_weak.upgrade() else {
                    if let Some(model) = model {
                        model.dispose();
                    }
                    return Ok(());
                };
                inner.borrow_mut().accessory_slot_install(model)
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
        let context_lost_weak = Rc::downgrade(&inner);
        {
            let canvas_handle = inner.borrow().canvas.clone();
            (canvas_handle.borrow_mut()).listen_context_lost(Box::new(move || {
                if let Some(inner) = context_lost_weak.upgrade() {
                    inner.borrow_mut().fail();
                }
            }));
        }
        let mut viewer = Self { inner, model_slot, accessory_slot };
        if let Some(id) = model {
            viewer.inner.borrow_mut().model_id = Some(id);
            viewer.inner.borrow_mut().install_model(Some(id));
        }
        viewer.set_asset_internal(asset);
        viewer.set_accessory_internal(accessory);
        viewer
    }

    pub fn set_model(&mut self, id: Option<DeviceModelId>) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed || id == inner.model_id {
            return;
        }
        inner.model_id = id;
        if inner.glb.is_none() {
            inner.install_model(id);
        }
    }

    fn set_asset_internal(&mut self, source: Option<DeviceModelSource>) {
        let disposed = self.inner.borrow().disposed;
        if disposed {
            return;
        }
        let current = self.inner.borrow().asset_source.clone();
        let changed = match (&source, &current) {
            (None, None) => false,
            (Some(next), Some(current)) => next.id != current.id || next.url != current.url,
            _ => true,
        };
        if changed {
            self.accessory_slot.set(None);
        }
        self.inner.borrow_mut().asset_source = source.clone();
        self.model_slot.set(source.map(DeviceAssetSource::Model));
    }

    pub fn set_asset(&mut self, source: Option<DeviceModelSource>) {
        self.set_asset_internal(source);
    }

    fn set_accessory_internal(&mut self, source: Option<DeviceAccessorySource>) {
        let disposed = self.inner.borrow().disposed;
        if disposed {
            return;
        }
        let asset_id = self.inner.borrow().asset_source.as_ref().map(|asset| asset.id);
        let chosen = match (source, asset_id) {
            (Some(source), Some(asset_id)) if source.model_id == asset_id => Some(DeviceAssetSource::Accessory(source)),
            _ => None,
        };
        self.accessory_slot.set(chosen);
    }

    pub fn set_accessory(&mut self, source: Option<DeviceAccessorySource>) {
        self.set_accessory_internal(source);
    }

    pub fn set_fold_angle(&mut self, next: Option<f64>) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed || next == inner.fold_angle {
            return;
        }
        let previous = inner.fold_angle;
        inner.fold_angle = next;
        if inner.model_asset.is_some() || inner.glb.is_some() {
            return;
        }
        if next.is_none() || !inner.phone.has_set_angle() {
            if next.is_some() && !is_android(inner.profile) {
                return;
            }
            let old_root = inner.phone.root();
            inner.scene.remove(&old_root);
            inner.phone.dispose();
            inner.phone = match next {
                None => AnyScene::Phone(create_phone_scene(inner.texture.clone(), inner.layout, inner.profile)),
                Some(angle) => inner.create_fold_scene(angle, inner.layout),
            };
            let new_root = inner.phone.root();
            inner.scene.add(&new_root);
            inner.orientation_turn = None;
            inner.orientation_angle = if next.is_none() { inner.layout.rotation } else { 0.0 };
            inner.fold_turn = None;
            inner.apply_pose();
            inner.fit(true);
        } else {
            let to = next.unwrap_or(180.0);
            let from = inner.visible_fold_angle(previous.unwrap_or(to));
            if inner.reduced_motion() {
                inner.fold_turn = None;
                inner.phone.set_angle(to);
                inner.fit(true);
            } else {
                let now = inner.now();
                inner.fold_turn = Some(Turn { from, to, started_at: now });
            }
        }
        inner.scheduler.invalidate();
    }

    pub fn frame_updated(&mut self) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed || inner.failed {
            return;
        }
        inner.has_frame = true;
        let profile = inner.profile;
        inner.update_layout(profile);
        inner.texture.mark_needs_update();
        inner.scheduler.invalidate();
    }

    pub fn set_screen(&mut self, next: Option<DeviceScreen>, next_profile: Option<&'static DeviceShapeProfile>) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed {
            return;
        }
        inner.screen = next;
        let profile = next_profile.unwrap_or(inner.profile);
        inner.update_layout(profile);
        inner.scheduler.invalidate();
    }

    pub fn resize(&mut self, width: f64, height: f64, pixel_ratio: f64) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed {
            return;
        }
        if ![width, height, pixel_ratio].into_iter().all(f64::is_finite) || width <= 0.0 || height <= 0.0 {
            return;
        }
        let ratio = viewer_pixel_ratio(pixel_ratio);
        if inner.viewport.width == width && inner.viewport.height == height && inner.viewport.pixel_ratio == ratio {
            return;
        }
        inner.viewport = Viewport { width, height, pixel_ratio: ratio };
        inner.fit(true);
        inner.scheduler.invalidate();
    }

    pub fn screen_point(&mut self, x: f64, y: f64, captured: bool) -> Option<Point> {
        let inner = self.inner.borrow();
        if inner.disposed || inner.viewport.width == 0.0 || inner.viewport.height == 0.0 {
            return None;
        }
        inner.apply_pose();
        inner.phone.screen_point(x, y, &inner.camera, captured)
    }

    pub fn orbit(&mut self, delta_x: f64, delta_y: f64) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed {
            return;
        }
        let now = inner.now();
        let width = inner.viewport.width;
        let height = inner.viewport.height;
        inner.motion.orbit(delta_x * width, delta_y * height, now);
        inner.scheduler.invalidate();
    }

    pub fn zoom_by(&mut self, log_delta: f64) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed || !log_delta.is_finite() {
            return;
        }
        let next = (inner.zoom + log_delta).clamp(-PHONE_ZOOM_LIMITS.farther, PHONE_ZOOM_LIMITS.closer);
        if next == inner.zoom {
            return;
        }
        inner.zoom = next;
        inner.apply_camera();
        inner.scheduler.invalidate();
    }

    pub fn set_interaction_active(&mut self, active: bool, mode: InteractionMode) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed {
            return;
        }
        let now = inner.now();
        match mode {
            InteractionMode::Orbit => inner.motion.drag_active(active, now),
            InteractionMode::Touch => {
                inner.motion.hold(active, now);
                inner.framing.hold(active, now);
            }
        }
        inner.scheduler.invalidate();
    }

    pub fn reset_pose(&mut self) {
        let mut inner = self.inner.borrow_mut();
        if inner.disposed {
            return;
        }
        inner.zoom = 0.0;
        let now = inner.now();
        inner.motion.reset(Quaternion::IDENTITY, now);
        inner.scheduler.invalidate();
    }

    pub fn capture(&mut self) -> Option<CapturedImage> {
        {
            let inner = self.inner.borrow();
            if inner.disposed || inner.failed || inner.viewport.width == 0.0 || inner.viewport.height == 0.0 {
                return None;
            }
        }
        let canvas = self.inner.borrow().canvas.clone();
        let weak = Rc::downgrade(&self.inner);
        capture_canvas(&canvas, &mut || {
            if let Some(inner) = weak.upgrade() {
                let mut inner = inner.borrow_mut();
                inner.apply_pose();
                inner.apply_camera();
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
                inner.disposed = true;
                inner.scheduler.dispose();
                let canvas = inner.canvas.clone();
                (canvas.borrow_mut()).remove_context_lost_listener();
                let old_root = inner.phone.root();
                inner.scene.remove(&old_root);
                inner.phone.dispose();
                if let Some(accessory) = inner.accessory.clone() {
                    accessory.asset.remove_from_parent();
                }
                false
            }
        };
        if disposed {
            return;
        }
        self.accessory_slot.dispose();
        self.model_slot.dispose();
        let mut inner = self.inner.borrow_mut();
        if let Some(model_asset) = inner.model_asset.take() {
            dispose_device_model(&model_asset);
        }
        inner.texture.dispose();
        inner.scene.set_environment(None);
        if let Some(mut environment) = inner.environment.take() {
            environment.dispose();
        }
        (inner.renderer.borrow_mut()).dispose();
        (inner.renderer.borrow_mut()).force_context_loss();
    }
}
