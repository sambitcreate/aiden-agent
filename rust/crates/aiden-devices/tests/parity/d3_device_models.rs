//! port-of: renderer/lib/device-3d/device-models.test.ts

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use aiden_devices::client::DeviceScreen;
use aiden_devices::device_3d::{
    AbortSignal, DeviceAccessorySource, DeviceAssetModelId, DeviceAssetSource, DeviceModelId, DeviceModelSlot,
    DeviceModelSource, DuoViewer, DuoViewerOptions, FetchResponse, Geometry, ModelCompletion, ModelResource, NodeExt,
    NodeRef, PhoneViewer, PhoneViewerOptions, SourceCanvas, box_geometry, device_has_keyboard_accessory,
    load_device_model_with, parse_device_model, plane_geometry, resolve_device_asset_model_id,
};
use aiden_devices::shared::DeviceOrientationValue;

use crate::device_3d_test_support::{TestHarness, TestModelLoader, minimal_glb};

fn pro() -> DeviceModelSource {
    DeviceModelSource { id: DeviceAssetModelId::Iphone18Pro, url: "/pro.glb".to_string() }
}
fn max_model() -> DeviceModelSource {
    DeviceModelSource { id: DeviceAssetModelId::Iphone18ProMax, url: "/max.glb".to_string() }
}
fn ipad() -> DeviceModelSource {
    DeviceModelSource { id: DeviceAssetModelId::IpadPro13M5, url: "/ipad.glb".to_string() }
}
fn duo() -> DeviceModelSource {
    DeviceModelSource { id: DeviceAssetModelId::IphoneDuo, url: "/duo.glb".to_string() }
}
fn keyboard() -> DeviceAccessorySource {
    DeviceAccessorySource { model_id: DeviceAssetModelId::IpadPro13M5, url: "/keyboard.glb".to_string() }
}

/// ts: only exact supported hardware gets a bundled model, including the iPad's size and generation
#[test]
fn only_exact_supported_hardware_gets_bundled_model() {
    let id = |platform: &str, name: &str| resolve_device_asset_model_id(platform, name).map(DeviceAssetModelId::as_str);
    assert_eq!(id("ios", "iPhone 18 Pro"), Some("iphone-18-pro"));
    assert_eq!(id("ios", "iPhone 18 Pro Max"), Some("iphone-18-pro-max"));
    assert_eq!(id("ios", "iPhone Duo"), Some("iphone-duo"));
    assert_eq!(id("ios", "iPad Pro 13-inch (M5)"), Some("ipad-pro-13-m5"));
    for name in [
        "iPhone 17 Pro",
        "iPhone 18",
        "iPad Pro 11-inch (M5)",
        "iPad Pro 13-inch (M4)",
        "Pixel_10_Pro",
        "My iPhone 18 Pro",
    ] {
        assert_eq!(id("ios", name), None, "{name}");
    }
    assert_eq!(id("android", "iPhone 18 Pro"), None);
    assert!(device_has_keyboard_accessory(Some(DeviceAssetModelId::IpadPro13M5)));
    assert!(!device_has_keyboard_accessory(Some(DeviceAssetModelId::Iphone18Pro)));
    assert!(!device_has_keyboard_accessory(None));
}

#[derive(Debug)]
struct CounterModel {
    id: u64,
    disposed: Rc<Cell<usize>>,
}
impl PartialEq for CounterModel {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl CounterModel {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), disposed: Rc::new(Cell::new(0)) }
    }
    fn disposed(&self) -> usize {
        self.disposed.get()
    }
}
impl Clone for CounterModel {
    fn clone(&self) -> Self {
        Self { id: self.id, disposed: self.disposed.clone() }
    }
}
impl ModelResource for CounterModel {
    fn dispose(&self) {
        self.disposed.set(self.disposed.get() + 1);
    }
}

struct DeferredLoads {
    pending: Rc<RefCell<Vec<(DeviceAssetSource, AbortSignal, Option<ModelCompletion<CounterModel>>)>>>,
}
impl DeferredLoads {
    fn new() -> Self {
        Self { pending: Rc::new(RefCell::new(Vec::new())) }
    }
    fn loader(&self) -> impl FnMut(&DeviceAssetSource, AbortSignal, ModelCompletion<CounterModel>) + 'static {
        let pending = self.pending.clone();
        move |source: &DeviceAssetSource, signal: AbortSignal, completion: ModelCompletion<CounterModel>| {
            pending.borrow_mut().push((source.clone(), signal, Some(completion)));
        }
    }
    fn len(&self) -> usize {
        self.pending.borrow().len()
    }
    fn signal_aborted(&self, index: usize) -> bool {
        self.pending.borrow()[index].1.is_aborted()
    }
    fn resolve_ok(&self, index: usize, model: CounterModel) {
        let completion = self.pending.borrow_mut()[index].2.take();
        if let Some(completion) = completion {
            completion(Ok(model));
        }
    }
    fn reject(&self, index: usize, message: &str) {
        let completion = self.pending.borrow_mut()[index].2.take();
        if let Some(completion) = completion {
            completion(Err(message.to_string()));
        }
    }
}

struct SlotFixture {
    slot: DeviceModelSlot<CounterModel>,
    loads: DeferredLoads,
    installs: Rc<RefCell<Vec<Option<CounterModel>>>>,
    install_error: Rc<RefCell<Option<String>>>,
}
impl SlotFixture {
    fn new() -> Self {
        let loads = DeferredLoads::new();
        let installs = Rc::new(RefCell::new(Vec::new()));
        let install_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let installs_clone = installs.clone();
        let error_clone = install_error.clone();
        let slot = DeviceModelSlot::new(
            loads.loader(),
            move |model| {
                if let Some(error) = error_clone.borrow_mut().take()
                    && model.is_some()
                {
                    return Err(error);
                }
                installs_clone.borrow_mut().push(model);
                Ok(())
            },
            None,
        );
        Self { slot, loads, installs, install_error }
    }
    fn installs(&self) -> Vec<Option<CounterModel>> {
        self.installs.borrow().clone()
    }
    fn last_install(&self) -> Option<Option<CounterModel>> {
        self.installs.borrow().last().cloned()
    }
    fn fail_next_install(&self, error: &str) {
        *self.install_error.borrow_mut() = Some(error.to_string());
    }
}

fn source(source: &DeviceModelSource) -> DeviceAssetSource {
    DeviceAssetSource::Model(source.clone())
}

/// ts: a superseded download is cancelled and a late decoded model is released without being installed
#[test]
fn superseded_download_cancelled_and_late_model_released() {
    let mut fixture = SlotFixture::new();
    fixture.slot.set(Some(source(&pro())));
    fixture.slot.set(Some(source(&pro())));
    assert_eq!(fixture.loads.len(), 1);
    fixture.slot.set(Some(source(&max_model())));
    assert!(fixture.loads.signal_aborted(0));
    let latest = CounterModel::new();
    let stale = CounterModel::new();
    fixture.loads.resolve_ok(1, latest.clone());
    fixture.loads.resolve_ok(0, stale.clone());
    assert_eq!(fixture.installs(), vec![Some(latest.clone())]);
    assert_eq!(stale.disposed(), 1);
    fixture.slot.set(None);
    assert_eq!(fixture.last_install(), Some(None));
    assert_eq!(latest.disposed(), 1);
    fixture.slot.dispose();
    assert_eq!(latest.disposed(), 1);
}

/// ts: a failed request keeps the fallback, and results that finish after teardown are released
#[test]
fn failed_request_keeps_fallback_and_late_results_released() {
    let mut fixture = SlotFixture::new();
    fixture.slot.set(Some(source(&pro())));
    fixture.loads.reject(0, "offline");
    assert!(fixture.installs().is_empty());
    fixture.slot.set(Some(source(&max_model())));
    fixture.slot.dispose();
    assert!(fixture.loads.signal_aborted(1));
    let late = CounterModel::new();
    fixture.loads.resolve_ok(1, late.clone());
    assert_eq!(late.disposed(), 1);
    assert!(fixture.installs().is_empty());
}

/// ts: a failed source can be retried, and a model the scene rejects is released and the fallback restored
#[test]
fn failed_source_retried_and_rejected_model_released() {
    let mut fixture = SlotFixture::new();
    fixture.slot.set(Some(source(&pro())));
    fixture.loads.reject(0, "offline");
    fixture.slot.set(Some(source(&pro())));
    assert_eq!(fixture.loads.len(), 2);
    fixture.fail_next_install("invalid display");
    let rejected = CounterModel::new();
    fixture.loads.resolve_ok(1, rejected.clone());
    assert_eq!(rejected.disposed(), 1);
    assert_eq!(fixture.last_install(), Some(None));
    fixture.slot.set(Some(source(&pro())));
    let recovered = CounterModel::new();
    fixture.loads.resolve_ok(2, recovered.clone());
    assert_eq!(fixture.last_install(), Some(Some(recovered.clone())));
    fixture.slot.dispose();
    assert_eq!(recovered.disposed(), 1);
}

fn phone_glb() -> Vec<u8> {
    let screen = plane_geometry(1.0, 2.2, 1, 1);
    screen.translate_z(0.043);
    let body = box_geometry(1.15, 2.3, 0.1);
    body.translate(0.0, 0.0, -0.02);
    minimal_glb(&[("body", body, None), ("device-screen", screen, None)])
}

fn duo_glb() -> Vec<u8> {
    let display = |x: f64, z: f64, rear: bool| {
        let geometry = plane_geometry(1.0, 2.0, 1, 1);
        if rear {
            geometry.rotate_y(PI);
        }
        geometry.translate(x, 0.0, z);
        geometry
    };
    minimal_glb(&[
        ("cover-display", display(-0.5, -0.05, true), Some("left-half")),
        ("inner-display-left", display(-0.5, 0.05, false), Some("left-half")),
        ("inner-display-right", display(0.5, 0.05, false), Some("right-half")),
    ])
}

fn geometry_handles(asset: &NodeRef) -> Vec<Geometry> {
    let mut handles: Vec<Geometry> = Vec::new();
    asset.traverse(&mut |node| {
        if let Some(geometry) = node.geometry()
            && !handles.iter().any(|existing| existing.same(&geometry))
        {
            handles.push(geometry);
        }
    });
    handles
}

fn all_disposed(handles: &[Geometry]) -> bool {
    handles.iter().all(Geometry::is_disposed)
}

/// ts: a bundled GLB is fetched, parsed by three's loader, and its named display survives the round trip
#[test]
fn bundled_glb_fetched_parsed_and_display_survives() {
    let fetched = Rc::new(RefCell::new(Vec::<String>::new()));
    let fetched_clone = fetched.clone();
    let bytes = phone_glb();
    let model = load_device_model_with(&source(&pro()), &AbortSignal::new(), move |url| {
        fetched_clone.borrow_mut().push(url.to_string());
        Ok(FetchResponse { status: 200, bytes: bytes.clone() })
    })
    .expect("loaded");
    assert_eq!(*fetched.borrow(), vec!["/pro.glb"]);
    let screen = model.asset.get_object_by_name("device-screen").expect("screen");
    assert!(screen.is_mesh());
    let bounds = screen.geometry().expect("geometry").compute_bounding_box();
    assert!((bounds.max.y - 1.1).abs() < 1e-6);
    let handles = geometry_handles(&model.asset);
    model.dispose();
    assert!(all_disposed(&handles));
    assert_eq!(handles.len(), 2);
    let error = load_device_model_with(&source(&pro()), &AbortSignal::new(), |_| {
        Ok(FetchResponse { status: 404, bytes: Vec::new() })
    })
    .err()
    .expect("404");
    assert!(error.contains("404"), "{error}");
    let aborted = AbortSignal::new();
    aborted.abort();
    assert!(parse_device_model(&phone_glb(), "/pro.glb", Some(&aborted)).is_err());
}

struct PhoneFixture {
    harness: TestHarness,
    viewer: PhoneViewer,
    loader: TestModelLoader,
    errors: Rc<RefCell<Vec<String>>>,
    unavailable: Rc<Cell<usize>>,
}

impl PhoneFixture {
    fn new(asset: Option<DeviceModelSource>, accessory: Option<DeviceAccessorySource>) -> Self {
        let harness = TestHarness::new(false, false);
        let loader = TestModelLoader::new();
        let errors = Rc::new(RefCell::new(Vec::new()));
        let errors_clone = errors.clone();
        let unavailable = Rc::new(Cell::new(0usize));
        let unavailable_clone = unavailable.clone();
        let mut viewer = PhoneViewer::new(PhoneViewerOptions {
            canvas: harness.canvas(),
            source: SourceCanvas::new(1206, 2622),
            on_unavailable: Box::new(move || unavailable_clone.set(unavailable_clone.get() + 1)),
            on_framing_aspect: None,
            profile: None,
            model: Some(DeviceModelId::IphonePro),
            asset,
            accessory,
            fold_angle: None,
            runtime: harness.runtime(),
            load_model: Some(loader.loader()),
            on_model_error: Some(Box::new(move |cause| errors_clone.borrow_mut().push(cause))),
        });
        viewer.resize(400.0, 700.0, 2.0);
        viewer.frame_updated();
        harness.draw(None);
        Self { harness, viewer, loader, errors, unavailable }
    }
    fn root(&self) -> NodeRef {
        self.harness.last_frame(0).root.expect("root")
    }
    fn unavailable(&self) -> usize {
        self.unavailable.get()
    }
    fn errors(&self) -> Vec<String> {
        self.errors.borrow().clone()
    }
}

fn contains(root: &NodeRef, asset: &NodeRef) -> bool {
    let mut found = false;
    root.traverse(&mut |object| {
        found = found || Rc::ptr_eq(object, asset);
    });
    found
}

/// ts: the procedural body shows at once, and the bundled GLB replaces it in place once it loads
#[test]
fn procedural_body_shows_then_glb_replaces_it() {
    let mut fixture = PhoneFixture::new(Some(pro()), None);
    let procedural = fixture.root();
    assert!(procedural.get_object_by_name("device-screen").is_some());
    assert_eq!(fixture.loader.source(0), source(&pro()));
    let glb = parse_device_model(&phone_glb(), "/pro.glb", None).expect("glb");
    fixture.loader.resolve(0, Ok(glb.clone()));
    fixture.harness.draw(None);
    assert!(!Rc::ptr_eq(&fixture.root(), &procedural));
    assert!(contains(&fixture.root(), &glb.asset));
    assert!(!fixture.harness.last_frame(0).environment_present);
    fixture.viewer.set_asset(None);
    fixture.harness.draw(None);
    assert!(fixture.harness.last_frame(0).environment_present);
    assert!(!fixture.harness.renderer_frames(0).is_empty());
    assert!(fixture.errors().is_empty());
    fixture.viewer.dispose();
}

/// ts: a GLB that fails to load or validate leaves the procedural body, not the flat screen
#[test]
fn failed_glb_leaves_procedural_body() {
    let mut failed = PhoneFixture::new(Some(pro()), None);
    let procedural = failed.root();
    failed.loader.resolve(0, Err("offline".to_string()));
    failed.harness.draw(None);
    assert!(Rc::ptr_eq(&failed.root(), &procedural));
    assert_eq!(failed.errors().len(), 1);
    assert_eq!(failed.unavailable(), 0);
    failed.viewer.dispose();

    let mut invalid = PhoneFixture::new(Some(pro()), None);
    let before = invalid.root();
    let unnormalized = plane_geometry(1.0, 4.0, 1, 1);
    let glb_bytes = minimal_glb(&[("device-screen", unnormalized, None)]);
    let glb = parse_device_model(&glb_bytes, "/model.glb", None).expect("glb");
    invalid.loader.resolve(0, Ok(glb));
    invalid.harness.draw(None);
    assert!(Rc::ptr_eq(&invalid.root(), &before));
    assert!(invalid.errors()[0].contains("not normalized"), "{:?}", invalid.errors());
    assert_eq!(invalid.unavailable(), 0);
    invalid.viewer.dispose();
}

/// ts: the Magic Keyboard attaches only to its own model, follows the GLB body, and detaches cleanly
#[test]
fn magic_keyboard_attaches_only_to_own_model() {
    let mut fixture = PhoneFixture::new(Some(ipad()), Some(keyboard()));
    assert_eq!(fixture.loader.len(), 2);
    let ipad_glb = parse_device_model(&phone_glb(), "/ipad.glb", None).expect("ipad");
    let keyboard_body = box_geometry(2.0, 0.1, 1.4);
    let keyboard_bytes = minimal_glb(&[("keyboard", keyboard_body, None)]);
    let keyboard_glb = parse_device_model(&keyboard_bytes, "/keyboard.glb", None).expect("keyboard");
    fixture.loader.resolve(1, Ok(keyboard_glb.clone()));
    fixture.harness.draw(None);
    assert!(!contains(&fixture.root(), &keyboard_glb.asset));
    fixture.loader.resolve(0, Ok(ipad_glb.clone()));
    fixture.harness.draw(None);
    assert!(contains(&fixture.root(), &ipad_glb.asset) && contains(&fixture.root(), &keyboard_glb.asset));
    let keyboard_geometries = geometry_handles(&keyboard_glb.asset);
    fixture.viewer.set_accessory(None);
    fixture.harness.draw(None);
    assert!(!contains(&fixture.root(), &keyboard_glb.asset));
    assert!(all_disposed(&keyboard_geometries));
    fixture.viewer.set_asset(Some(pro()));
    fixture.viewer.set_accessory(Some(keyboard()));
    assert_eq!(fixture.loader.len(), 3);
    assert_eq!(fixture.loader.source(2), source(&pro()));
    fixture.viewer.dispose();
}

/// ts: a GLB that loads after the viewer closed is released without being drawn
#[test]
fn glb_loading_after_viewer_closed_is_released() {
    let mut fixture = PhoneFixture::new(Some(max_model()), None);
    let frames = fixture.harness.frame_count(0);
    fixture.viewer.dispose();
    assert!(fixture.loader.signal_aborted(0));
    let late = parse_device_model(&phone_glb(), "/pro.glb", None).expect("late");
    let handles = geometry_handles(&late.asset);
    fixture.loader.resolve(0, Ok(late));
    assert!(all_disposed(&handles));
    assert_eq!(handles.len(), 2);
    assert_eq!(fixture.harness.frame_count(0), frames);
}

struct DuoFixture {
    harness: TestHarness,
    viewer: DuoViewer,
    loader: TestModelLoader,
    errors: Rc<RefCell<Vec<String>>>,
    unavailable: Rc<Cell<usize>>,
}
impl DuoFixture {
    fn new() -> Self {
        let harness = TestHarness::new(true, false);
        let loader = TestModelLoader::new();
        let errors = Rc::new(RefCell::new(Vec::new()));
        let errors_clone = errors.clone();
        let unavailable = Rc::new(Cell::new(0usize));
        let unavailable_clone = unavailable.clone();
        let mut viewer = DuoViewer::new(DuoViewerOptions {
            canvas: harness.canvas(),
            sources: [SourceCanvas::new(1398, 2034), SourceCanvas::new(2007, 2853)],
            on_unavailable: Box::new(move || unavailable_clone.set(unavailable_clone.get() + 1)),
            on_panel_requested: None,
            on_orientation_requested: None,
            build_model: None,
            asset: Some(duo()),
            load_model: Some(loader.loader()),
            on_model_error: Some(Box::new(move |cause| errors_clone.borrow_mut().push(cause))),
            runtime: harness.runtime(),
        })
        .expect("duo viewer");
        viewer.resize(500.0, 700.0, 2.0);
        let mut screen = DeviceScreen::new(2007.0, 2853.0, DeviceOrientationValue::Portrait);
        screen.screen_id = Some(3.0);
        screen.hinge_angle = Some(90.0);
        viewer.set_screen(Some(screen));
        harness.draw(None);
        Self { harness, viewer, loader, errors, unavailable }
    }
    fn root(&self) -> NodeRef {
        self.harness.last_frame(0).root.expect("root")
    }
    fn errors(&self) -> Vec<String> {
        self.errors.borrow().clone()
    }
    fn unavailable(&self) -> usize {
        self.unavailable.get()
    }
}

/// ts: the bundled Duo GLB takes over the hinge from the procedural body at the same fold
#[test]
fn bundled_duo_glb_takes_over_hinge_at_same_fold() {
    let mut fixture = DuoFixture::new();
    assert!(fixture.root().get_object_by_name("hinge-barrel").is_some());
    let glb = parse_device_model(&duo_glb(), "/duo.glb", None).expect("duo glb");
    fixture.loader.resolve(0, Ok(glb.clone()));
    fixture.harness.draw(None);
    assert!(contains(&fixture.root(), &glb.asset));
    assert!(fixture.root().get_object_by_name("hinge-barrel").is_none());
    let left = glb.asset.get_object_by_name("left-half").expect("left");
    assert!((left.rotation_y() - PI / 4.0).abs() < 1e-6, "rotation {}", left.rotation_y());
    assert!(fixture.errors().is_empty());
    fixture.viewer.dispose();
}

/// ts: a Duo GLB without the hinge rig keeps the procedural Duo, and the 3D view stays up
#[test]
fn duo_glb_without_hinge_rig_keeps_procedural_duo() {
    let mut fixture = DuoFixture::new();
    let plane = plane_geometry(1.0, 2.0, 1, 1);
    let bytes = minimal_glb(&[("body", plane, None)]);
    let glb = parse_device_model(&bytes, "/duo.glb", None).expect("glb");
    fixture.loader.resolve(0, Ok(glb));
    fixture.harness.draw(None);
    assert!(fixture.root().get_object_by_name("hinge-barrel").is_some());
    assert!(fixture.errors()[0].contains("hinge groups"), "{:?}", fixture.errors());
    assert_eq!(fixture.unavailable(), 0);
    fixture.viewer.dispose();
}
