//! Test support for the 3D viewer parity tests: a recording renderer, manual frames and timers,
//! a canvas stand-in and deferred model loads. Mirrors `renderer/lib/device-3d/viewer-test-support.ts`.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_devices::device_3d::{
    AbortSignal, Box3, CanvasImage, CapturedImage, DeviceAssetSource, DirectionalLight, LoadedDeviceModel,
    ModelCompletion, NodeExt, NodeRef, PerspectiveCamera, Quaternion, Scene, Texture, ViewerCanvas, ViewerCanvasTarget,
    ViewerEnvironment, ViewerRenderer, ViewerRuntime,
};

pub struct TestCanvasState {
    context_lost_handlers: Vec<Box<dyn FnMut()>>,
}

#[derive(Clone)]
pub struct TestCanvas {
    pub state: Rc<RefCell<TestCanvasState>>,
}

impl TestCanvas {
    pub fn new() -> Self {
        Self { state: Rc::new(RefCell::new(TestCanvasState { context_lost_handlers: Vec::new() })) }
    }
    pub fn dispatch_context_lost(&self) {
        let handlers = {
            let mut state = self.state.borrow_mut();
            std::mem::take(&mut state.context_lost_handlers)
        };
        let mut handlers: Vec<Option<Box<dyn FnMut()>>> = handlers.into_iter().map(Some).collect();
        for slot in &mut handlers {
            if let Some(handler) = slot.as_mut() {
                handler();
            }
        }
        let mut state = self.state.borrow_mut();
        for handler in handlers.into_iter().flatten() {
            state.context_lost_handlers.push(handler);
        }
    }
}

impl ViewerCanvasTarget for TestCanvas {
    fn listen_context_lost(&mut self, callback: Box<dyn FnMut()>) {
        self.state.borrow_mut().context_lost_handlers.push(callback);
    }
    fn remove_context_lost_listener(&mut self) {
        self.state.borrow_mut().context_lost_handlers.clear();
    }
    fn to_png(&mut self, render: &mut dyn FnMut()) -> Option<CapturedImage> {
        render();
        Some(CapturedImage { mime: "image/png".to_string(), bytes: b"png".to_vec() })
    }
}

#[derive(Debug, Clone)]
pub struct RecordedFrame {
    pub scene_id: u64,
    pub scene_nodes: Vec<NodeRef>,
    pub root: Option<NodeRef>,
    pub rotation: Option<Quaternion>,
    pub display_angle: Option<f64>,
    pub yaw: Option<f64>,
    pub camera: PerspectiveCamera,
    pub bounds: Option<Box3>,
    pub environment_present: bool,
    pub ambient: f64,
    pub lights: Vec<DirectionalLight>,
}

#[derive(Debug, Clone)]
pub struct RendererState {
    pub blank: bool,
    pub allocations: usize,
    pub disposed: bool,
    pub context_lost: bool,
    pub size: (f64, f64, f64),
    pub frames: Vec<RecordedFrame>,
    pub fail_next_render: bool,
}

impl Default for RendererState {
    fn default() -> Self {
        Self {
            blank: true,
            allocations: 0,
            disposed: false,
            context_lost: false,
            size: (0.0, 0.0, 1.0),
            frames: Vec::new(),
            fail_next_render: false,
        }
    }
}

struct Shared {
    now: f64,
    next_frame: u64,
    next_timer: u64,
    frames: BTreeMap<u64, Box<dyn FnOnce()>>,
    timers: BTreeMap<u64, (f64, Box<dyn FnOnce()>)>,
    renderers: Vec<RendererState>,
    environments_disposed: usize,
    drawn: Vec<CanvasImage>,
    reduced: bool,
    blank_probe: bool,
}

pub struct TestHarness {
    pub runtime: Rc<RefCell<dyn ViewerRuntime>>,
    shared: Rc<RefCell<Shared>>,
    canvas: Rc<RefCell<dyn ViewerCanvasTarget>>,
    canvas_handle: TestCanvas,
}

struct TestRuntime {
    shared: Rc<RefCell<Shared>>,
}

struct TestRenderer {
    shared: Rc<RefCell<Shared>>,
    index: usize,
}

impl ViewerRenderer for TestRenderer {
    fn set_drawing_buffer_size(&mut self, width: f64, height: f64, pixel_ratio: f64) {
        let mut shared = self.shared.borrow_mut();
        let state = &mut shared.renderers[self.index];
        state.size = (width, height, pixel_ratio);
        state.allocations += 1;
        state.blank = true;
    }
    fn render(&mut self, scene: &Scene, camera: &PerspectiveCamera) -> Result<(), String> {
        let mut shared = self.shared.borrow_mut();
        if shared.renderers[self.index].fail_next_render {
            shared.renderers[self.index].fail_next_render = false;
            return Err("GPU lost".to_string());
        }
        let root = scene.children.first().cloned();
        if let Some(root) = &root {
            root.update_world();
        }
        let mut camera_clone = camera.clone();
        camera_clone.update_matrix_world();
        let frame = RecordedFrame {
            scene_id: scene.id,
            scene_nodes: scene.children.clone(),
            root: root.clone(),
            rotation: root.as_ref().map(|root| root.quaternion()),
            display_angle: root.as_ref().and_then(|root| root.children().first().map(|child| child.rotation_z())),
            yaw: root.as_ref().map(|root| root.rotation_y()),
            camera: camera_clone,
            bounds: root.as_ref().map(|root| root.bounding_box()),
            environment_present: scene.environment_present(),
            ambient: scene.ambient_intensity,
            lights: scene.directional_lights.clone(),
        };
        let state = &mut shared.renderers[self.index];
        state.frames.push(frame);
        state.blank = false;
        Ok(())
    }
    fn dispose(&mut self) {
        self.shared.borrow_mut().renderers[self.index].disposed = true;
    }
    fn force_context_loss(&mut self) {
        self.shared.borrow_mut().renderers[self.index].context_lost = true;
    }
}

struct TestCanvas2d {
    shared: Rc<RefCell<Shared>>,
    width: f64,
    height: f64,
}

impl ViewerCanvas for TestCanvas2d {
    fn width(&self) -> f64 {
        self.width
    }
    fn height(&self) -> f64 {
        self.height
    }
    fn set_fill_style(&mut self, _style: &str) {}
    fn fill_rect(&mut self, _x: f64, _y: f64, _width: f64, _height: f64) {}
    fn save(&mut self) {}
    fn restore(&mut self) {}
    fn translate(&mut self, _x: f64, _y: f64) {}
    fn rotate(&mut self, _radians: f64) {}
    fn draw_image(&mut self, source: &CanvasImage, _x: f64, _y: f64, _width: f64, _height: f64) {
        self.shared.borrow_mut().drawn.push(source.clone());
    }
    fn probe_blank(&mut self, source: &CanvasImage) -> bool {
        let mut shared = self.shared.borrow_mut();
        shared.drawn.push(source.clone());
        shared.blank_probe
    }
}

impl ViewerRuntime for TestRuntime {
    fn create_renderer(&mut self, _canvas: Rc<RefCell<dyn ViewerCanvasTarget>>) -> Rc<RefCell<dyn ViewerRenderer>> {
        let index = {
            let mut shared = self.shared.borrow_mut();
            shared.renderers.push(RendererState::default());
            shared.renderers.len() - 1
        };
        Rc::new(RefCell::new(TestRenderer { shared: self.shared.clone(), index }))
    }
    fn create_environment(&mut self, _renderer: &Rc<RefCell<dyn ViewerRenderer>>) -> Option<ViewerEnvironment> {
        let shared = self.shared.clone();
        Some(ViewerEnvironment::new(Texture::new(), move || {
            shared.borrow_mut().environments_disposed += 1;
        }))
    }
    fn create_canvas(&mut self, width: u32, height: u32) -> Option<Rc<RefCell<dyn ViewerCanvas>>> {
        Some(Rc::new(RefCell::new(TestCanvas2d {
            shared: self.shared.clone(),
            width: f64::from(width),
            height: f64::from(height),
        })))
    }
    fn now(&self) -> f64 {
        self.shared.borrow().now
    }
    fn request_frame(&mut self, callback: Box<dyn FnOnce()>) -> u64 {
        let mut shared = self.shared.borrow_mut();
        shared.next_frame += 1;
        let id = shared.next_frame;
        shared.frames.insert(id, callback);
        id
    }
    fn cancel_frame(&mut self, id: u64) {
        self.shared.borrow_mut().frames.remove(&id);
    }
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        let mut shared = self.shared.borrow_mut();
        shared.next_timer += 1;
        let id = shared.next_timer;
        let at = shared.now + ms as f64;
        shared.timers.insert(id, (at, callback));
        id
    }
    fn clear_timeout(&mut self, timer: u64) {
        self.shared.borrow_mut().timers.remove(&timer);
    }
    fn reduced_motion(&self) -> bool {
        self.shared.borrow().reduced
    }
}

impl TestHarness {
    pub fn new(reduced: bool, blank_probe: bool) -> Self {
        let shared = Rc::new(RefCell::new(Shared {
            now: 0.0,
            next_frame: 0,
            next_timer: 0,
            frames: BTreeMap::new(),
            timers: BTreeMap::new(),
            renderers: Vec::new(),
            environments_disposed: 0,
            drawn: Vec::new(),
            reduced,
            blank_probe,
        }));
        let runtime: Rc<RefCell<dyn ViewerRuntime>> = Rc::new(RefCell::new(TestRuntime { shared: shared.clone() }));
        let canvas_handle = TestCanvas::new();
        let canvas: Rc<RefCell<dyn ViewerCanvasTarget>> =
            Rc::new(RefCell::new(TestCanvas { state: canvas_handle.state.clone() }));
        Self { runtime, shared, canvas, canvas_handle }
    }

    pub fn runtime(&self) -> Rc<RefCell<dyn ViewerRuntime>> {
        self.runtime.clone()
    }

    pub fn canvas(&self) -> Rc<RefCell<dyn ViewerCanvasTarget>> {
        self.canvas.clone()
    }

    pub fn test_canvas(&self) -> TestCanvas {
        self.canvas_handle.clone()
    }

    pub fn draw(&self, time: Option<f64>) {
        let now = match time {
            Some(time) => time,
            None => self.shared.borrow().now,
        };
        self.shared.borrow_mut().now = now;
        let callbacks = {
            let mut shared = self.shared.borrow_mut();
            std::mem::take(&mut shared.frames)
        };
        for (_, callback) in callbacks {
            callback();
        }
    }

    pub fn settle(&self, step: f64, limit: f64) {
        let end = self.shared.borrow().now + limit;
        while self.pending_frames() > 0 && self.shared.borrow().now < end {
            let now = self.shared.borrow().now + step;
            self.draw(Some(now));
        }
    }

    pub fn settle_default(&self) {
        self.settle(16.0, 10_000.0);
    }

    pub fn pending_frames(&self) -> usize {
        self.shared.borrow().frames.len()
    }

    pub fn now(&self) -> f64 {
        self.shared.borrow().now
    }

    pub fn set_now(&self, time: f64) {
        self.shared.borrow_mut().now = time;
    }

    pub fn advance_timers(&self, ms: f64) {
        // Advance the clock and run every timer due by then, like the manual clock in tests.
        self.shared.borrow_mut().now += ms;
        loop {
            let next = {
                let mut shared = self.shared.borrow_mut();
                let now = shared.now;
                let id = shared
                    .timers
                    .iter()
                    .filter(|(_, (at, _))| *at <= now)
                    .min_by(|a, b| a.1.0.partial_cmp(&b.1.0).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(b.0)))
                    .map(|(id, _)| *id);
                id.and_then(|id| shared.timers.remove(&id).map(|(_, run)| run))
            };
            let Some(run) = next else { break };
            run();
        }
    }

    pub fn drawn(&self) -> Vec<CanvasImage> {
        self.shared.borrow().drawn.clone()
    }

    pub fn drawn_len(&self) -> usize {
        self.shared.borrow().drawn.len()
    }

    pub fn environments_disposed(&self) -> usize {
        self.shared.borrow().environments_disposed
    }

    pub fn set_reduced(&self, reduced: bool) {
        self.shared.borrow_mut().reduced = reduced;
    }

    pub fn renderer_state(&self, index: usize) -> RendererState {
        self.shared.borrow().renderers[index].clone()
    }

    pub fn renderer_frames(&self, index: usize) -> Vec<RecordedFrame> {
        self.shared.borrow().renderers[index].frames.clone()
    }

    pub fn last_frame(&self, index: usize) -> RecordedFrame {
        self.shared.borrow().renderers[index].frames.last().cloned().expect("a recorded frame")
    }

    pub fn frame_count(&self, index: usize) -> usize {
        self.shared.borrow().renderers[index].frames.len()
    }

    pub fn renderer_mutate(&self, index: usize, f: impl FnOnce(&mut RendererState)) {
        f(&mut self.shared.borrow_mut().renderers[index]);
    }
}

// ---------------------------------------------------------------------------
// Deferred model loader used by the viewer tests.
// ---------------------------------------------------------------------------

pub struct PendingModelLoad {
    pub source: DeviceAssetSource,
    pub signal: AbortSignal,
    pub completion: Option<ModelCompletion<LoadedDeviceModel>>,
}

#[derive(Clone, Default)]
pub struct TestModelLoader {
    pub pending: Rc<RefCell<Vec<PendingModelLoad>>>,
}

impl TestModelLoader {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn loader(
        &self,
    ) -> Rc<RefCell<dyn FnMut(&DeviceAssetSource, AbortSignal, ModelCompletion<LoadedDeviceModel>)>> {
        let pending = self.pending.clone();
        Rc::new(RefCell::new(
            move |source: &DeviceAssetSource, signal: AbortSignal, completion: ModelCompletion<LoadedDeviceModel>| {
                pending.borrow_mut().push(PendingModelLoad {
                    source: source.clone(),
                    signal,
                    completion: Some(completion),
                });
            },
        ))
    }
    pub fn len(&self) -> usize {
        self.pending.borrow().len()
    }
    pub fn source(&self, index: usize) -> DeviceAssetSource {
        self.pending.borrow()[index].source.clone()
    }
    pub fn signal(&self, index: usize) -> AbortSignal {
        self.pending.borrow()[index].signal.clone()
    }
    pub fn signal_aborted(&self, index: usize) -> bool {
        self.pending.borrow()[index].signal.is_aborted()
    }
    pub fn resolve(&self, index: usize, result: Result<LoadedDeviceModel, String>) {
        let completion = self.pending.borrow_mut()[index].completion.take();
        if let Some(completion) = completion {
            completion(result);
        }
    }
}

// Generic deferred load for the model-slot tests.
pub struct PendingSlotLoad<T> {
    pub source: DeviceAssetSource,
    pub signal: AbortSignal,
    pub completion: Option<ModelCompletion<T>>,
}

pub fn test_canvas_image(width: u32, height: u32) -> CanvasImage {
    CanvasImage::new(width, height)
}

/// A minimal binary glTF (GLB) built by hand: untextured meshes, optionally under named group nodes.
pub fn minimal_glb(meshes: &[(&str, aiden_devices::device_3d::Geometry, Option<&str>)]) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let mut buffer_views: Vec<serde_json::Value> = Vec::new();
    let mut accessors: Vec<serde_json::Value> = Vec::new();
    let mut push_view = |bytes: Vec<u8>, target: u32, bin: &mut Vec<u8>| -> usize {
        let offset = bin.len();
        let length = bytes.len();
        bin.extend_from_slice(&bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        buffer_views.push(serde_json::json!({
            "buffer": 0,
            "byteOffset": offset,
            "byteLength": length,
            "target": target,
        }));
        buffer_views.len() - 1
    };
    let mut groups: Vec<&str> = Vec::new();
    for (_, _, group) in meshes {
        if let Some(group) = group
            && !groups.contains(group)
        {
            groups.push(group);
        }
    }
    let mut nodes: Vec<serde_json::Value> =
        groups.iter().map(|name| serde_json::json!({ "name": name, "children": [] })).collect();
    let mut roots: Vec<usize> = (0..groups.len()).collect();
    let mut gltf_meshes: Vec<serde_json::Value> = Vec::new();
    for (mesh_index, (name, geometry, group)) in meshes.iter().enumerate() {
        let positions: Vec<[f64; 3]> = geometry.positions();
        let count = positions.len();
        let mut position_bytes = Vec::with_capacity(count * 12);
        for position in &positions {
            for value in position {
                position_bytes.extend_from_slice(&(*value as f32).to_le_bytes());
            }
        }
        let bounds = geometry.compute_bounding_box();
        let view = push_view(position_bytes, 34962, &mut bin);
        accessors.push(serde_json::json!({
            "bufferView": view,
            "componentType": 5126,
            "count": count,
            "type": "VEC3",
            "min": [bounds.min.x, bounds.min.y, bounds.min.z],
            "max": [bounds.max.x, bounds.max.y, bounds.max.z],
        }));
        let mut attributes = serde_json::Map::new();
        attributes.insert("POSITION".to_string(), serde_json::json!(accessors.len() - 1));
        if geometry.has_normal() {
            let normals = geometry.normals();
            let mut normal_bytes = Vec::with_capacity(count * 12);
            for normal in &normals {
                for value in normal {
                    normal_bytes.extend_from_slice(&(*value as f32).to_le_bytes());
                }
            }
            let view = push_view(normal_bytes, 34962, &mut bin);
            accessors.push(serde_json::json!({
                "bufferView": view,
                "componentType": 5126,
                "count": normals.len(),
                "type": "VEC3",
            }));
            attributes.insert("NORMAL".to_string(), serde_json::json!(accessors.len() - 1));
        }
        let mut primitive = serde_json::Map::new();
        primitive.insert("attributes".to_string(), serde_json::Value::Object(attributes));
        if let Some(indices) = geometry.index() {
            let mut index_bytes = Vec::with_capacity(indices.len() * 4);
            for index in &indices {
                index_bytes.extend_from_slice(&index.to_le_bytes());
            }
            let view = push_view(index_bytes, 34963, &mut bin);
            accessors.push(serde_json::json!({
                "bufferView": view,
                "componentType": 5125,
                "count": indices.len(),
                "type": "SCALAR",
            }));
            primitive.insert("indices".to_string(), serde_json::json!(accessors.len() - 1));
        }
        gltf_meshes.push(serde_json::json!({
            "name": name,
            "primitives": [serde_json::Value::Object(primitive)],
        }));
        nodes.push(serde_json::json!({ "name": name, "mesh": mesh_index }));
        let node = nodes.len() - 1;
        if let Some(group) = group {
            let group_index = groups.iter().position(|candidate| candidate == group).unwrap_or(0);
            if let Some(children) = nodes[group_index].get_mut("children").and_then(serde_json::Value::as_array_mut) {
                children.push(serde_json::json!(node));
            }
        } else {
            roots.push(node);
        }
    }
    let json = serde_json::json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": roots }],
        "nodes": nodes,
        "meshes": gltf_meshes,
        "accessors": accessors,
        "bufferViews": buffer_views,
        "buffers": [{ "byteLength": bin.len() }],
    });
    let mut json_bytes = serde_json::to_vec(&json).expect("glb json");
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let bin_len = bin.len();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&0x4654_6c67u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4e4f_534au32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin_len as u32).to_le_bytes());
    out.extend_from_slice(&0x004e_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    out
}
