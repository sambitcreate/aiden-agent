//! Desktop 3D device viewer runtime (`aiden_devices::device_3d::ViewerRuntime` adapter).
//!
//! Renders the real [`PhoneViewer`] and [`DuoViewer`] scene graphs from `aiden-devices` into an
//! RGBA framebuffer via a software 3D perspective rasterizer with z-buffering, UV-mapped live
//! screen sampling, and directional shading for hardware bezels/bodies/hinges. The resulting RGBA
//! frame is presented directly into the desktop viewer's `rune::Image` canvas.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use aiden_devices::client::{AbortSignal, DeviceScreen, DuoCommand, DuoPinch};
use aiden_devices::device_3d::{
    CanvasImage, CapturedImage, DUO_PANEL_COVER, DUO_PANEL_INNER, DeviceAssetModelId, DeviceAssetSource,
    DeviceShapeKind, DeviceShapeOptions, DeviceShapePlatform, DeviceShapeProfile, DuoViewer, DuoViewerOptions,
    LoadedDeviceModel, ModelCompletion, NodeExt, NodeKind, NodeRef, PerspectiveCamera, PhoneInteraction, PhoneTrackpad,
    PhoneViewer, PhoneViewerOptions, Point, Scene, SharedModelLoader, SourceCanvas, Texture, TrackpadCanvas,
    TrackpadGestureEvent, TrackpadInteraction, TrackpadPinch, TrackpadRect, TrackpadTimers, TrackpadWheelEvent, Vec3,
    ViewerCanvas, ViewerCanvasTarget, ViewerEnvironment, ViewerRenderer, ViewerRuntime, bind_phone_trackpad,
    create_phone_interaction, device_has_keyboard_accessory, device_keyboard_source, device_model_source,
    device_model_source_opt, is_duo_device, parse_device_model, resolve_device_asset_model_id, resolve_device_model_id,
    resolve_device_shape,
};
use aiden_devices::shared::devices::{DeviceKind, DevicePlatform};

/// Maximum dimension of the software 3D drawing buffer, keeping interactive orbit and fold
/// updates crisp and fast on CPU.
const MAX_BUFFER_DIM: u32 = 640;
const MIN_BUFFER_DIM: u32 = 32;
/// One animation frame.
const FRAME_MS: f64 = 1_000.0 / 60.0;

/// One rendered RGBA framebuffer produced by the 3D software renderer.
#[derive(Clone, Debug)]
pub(crate) struct RenderedRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// The live pictures the rasterizer samples: the phone's newest frame, and the two Duo display
/// canvases the viewer paints.
#[derive(Default)]
struct SharedTextureStore {
    /// The frame last handed to the viewer, which its canvases draw from.
    latest: Option<RenderedRgba>,
    /// Cover and inner display canvases, in the order [`DuoViewer`] creates them.
    surfaces: Vec<Rc<RefCell<DesktopViewerCanvas>>>,
}

/// Which picture a mapped material shows. The Duo scene names its two display materials; every
/// other mapped material is a phone's screen.
fn duo_surface_index(material: &str) -> Option<usize> {
    match material {
        "duo-panel-1" => Some(0),
        "duo-panel-3" => Some(1),
        _ => None,
    }
}

/// Shared output buffer between the renderer and canvas target.
#[derive(Default)]
struct SharedOutput {
    frame: Option<RenderedRgba>,
    generation: u64,
    context_lost: Option<Box<dyn FnMut()>>,
}

/// Scheduled animation frame or timer callback.
type ScheduledTimer = (f64, Box<dyn FnOnce()>);

/// Scheduled animation frames and timers owned by [`DesktopViewerRuntime`].
struct RuntimeSchedule {
    now_ms: f64,
    reduced_motion: bool,
    next_id: u64,
    frames: BTreeMap<u64, Box<dyn FnOnce()>>,
    timers: BTreeMap<u64, ScheduledTimer>,
}

impl RuntimeSchedule {
    fn new(now_ms: f64, reduced_motion: bool) -> Self {
        Self { now_ms, reduced_motion, next_id: 1, frames: BTreeMap::new(), timers: BTreeMap::new() }
    }

    fn add_timer(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        let id = self.alloc_id();
        self.timers.insert(id, (self.now_ms + ms as f64, callback));
        id
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }
}

/// Longest side of a Duo display canvas: the viewer asks for the panel's full pixels, which the
/// drawing buffer could never show.
const MAX_CANVAS_DIM: f64 = 800.0;

/// A 2D canvas transform: `x' = a·x + c·y + e`, `y' = b·x + d·y + f`.
#[derive(Clone, Copy)]
struct Transform2d {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Transform2d {
    const IDENTITY: Self = Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
}

/// Software 2D canvas for [`DuoViewer`]'s display surfaces and blank-frame probe.
struct DesktopViewerCanvas {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    fill_rgba: [u8; 4],
    transform: Transform2d,
    saved: Vec<Transform2d>,
    textures: std::rc::Weak<RefCell<SharedTextureStore>>,
}

impl DesktopViewerCanvas {
    fn new(width: u32, height: u32, textures: &Rc<RefCell<SharedTextureStore>>) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let factor = (MAX_CANVAS_DIM / f64::from(width.max(height))).min(1.0);
        let scaled = |side: u32| ((f64::from(side) * factor).round() as u32).max(1);
        let (width, height) = (scaled(width), scaled(height));
        Self {
            width,
            height,
            rgba: vec![0; (width as usize) * (height as usize) * 4],
            fill_rgba: [8, 10, 16, 255],
            transform: Transform2d::IDENTITY,
            saved: Vec::new(),
            textures: Rc::downgrade(textures),
        }
    }

    fn latest(&self) -> Option<RenderedRgba> {
        self.textures.upgrade()?.borrow().latest.clone().filter(|frame| frame.width > 0 && frame.height > 0)
    }
}

fn parse_css_hex_color(style: &str) -> [u8; 4] {
    let hex = style.trim().trim_start_matches('#');
    if hex.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) =
            (u8::from_str_radix(&hex[0..2], 16), u8::from_str_radix(&hex[2..4], 16), u8::from_str_radix(&hex[4..6], 16))
    {
        return [r, g, b, 255];
    }
    [8, 10, 16, 255]
}

impl ViewerCanvas for DesktopViewerCanvas {
    fn width(&self) -> f64 {
        f64::from(self.width)
    }

    fn height(&self) -> f64 {
        f64::from(self.height)
    }

    fn set_fill_style(&mut self, style: &str) {
        self.fill_rgba = parse_css_hex_color(style);
    }

    fn fill_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let x0 = (x.floor() as i32).clamp(0, self.width as i32) as u32;
        let y0 = (y.floor() as i32).clamp(0, self.height as i32) as u32;
        let x1 = ((x + width).ceil() as i32).clamp(0, self.width as i32) as u32;
        let y1 = ((y + height).ceil() as i32).clamp(0, self.height as i32) as u32;
        for py in y0..y1 {
            for px in x0..x1 {
                let idx = ((py * self.width + px) as usize) * 4;
                self.rgba[idx..idx + 4].copy_from_slice(&self.fill_rgba);
            }
        }
    }

    fn save(&mut self) {
        self.saved.push(self.transform);
    }

    fn restore(&mut self) {
        if let Some(transform) = self.saved.pop() {
            self.transform = transform;
        }
    }

    fn translate(&mut self, x: f64, y: f64) {
        let m = self.transform;
        self.transform.e = m.a * x + m.c * y + m.e;
        self.transform.f = m.b * x + m.d * y + m.f;
    }

    fn rotate(&mut self, radians: f64) {
        let (sin, cos) = radians.sin_cos();
        let m = self.transform;
        self.transform = Transform2d {
            a: m.a * cos + m.c * sin,
            b: m.b * cos + m.d * sin,
            c: m.c * cos - m.a * sin,
            d: m.d * cos - m.b * sin,
            ..m
        };
    }

    fn draw_image(&mut self, _source: &CanvasImage, x: f64, y: f64, width: f64, height: f64) {
        let Some(frame) = self.latest() else { return };
        let m = self.transform;
        let determinant = m.a * m.d - m.b * m.c;
        if determinant.abs() < 1e-9 || width <= 0.0 || height <= 0.0 {
            return;
        }
        for py in 0..self.height {
            for px in 0..self.width {
                // Walks the canvas and asks which image pixel lands on each point.
                let (dx, dy) = (f64::from(px) + 0.5 - m.e, f64::from(py) + 0.5 - m.f);
                let u = ((m.d * dx - m.c * dy) / determinant - x) / width;
                let v = ((m.a * dy - m.b * dx) / determinant - y) / height;
                if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                    continue;
                }
                let sx = ((u * f64::from(frame.width)) as u32).min(frame.width - 1);
                let sy = ((v * f64::from(frame.height)) as u32).min(frame.height - 1);
                let from = ((sy * frame.width + sx) as usize) * 4;
                let to = ((py * self.width + px) as usize) * 4;
                if let Some(pixel) = frame.rgba.get(from..from + 4) {
                    self.rgba[to..to + 4].copy_from_slice(pixel);
                }
            }
        }
    }

    fn probe_blank(&mut self, _source: &CanvasImage) -> bool {
        let Some(frame) = self.latest() else { return true };
        // `drawImage` into 8×8, then "is every pixel black".
        (0..64u32).all(|cell| {
            let x = (cell % 8 * frame.width + frame.width / 2) / 8;
            let y = (cell / 8 * frame.height + frame.height / 2) / 8;
            let at = ((y * frame.width + x) as usize) * 4;
            frame.rgba.get(at..at + 3).is_none_or(|rgb| rgb == [0, 0, 0])
        })
    }
}

/// Target canvas that receives rendered frames and encodes PNG captures on demand.
struct DesktopViewerCanvasTarget {
    output: Rc<RefCell<SharedOutput>>,
}

impl ViewerCanvasTarget for DesktopViewerCanvasTarget {
    fn listen_context_lost(&mut self, callback: Box<dyn FnMut()>) {
        self.output.borrow_mut().context_lost = Some(callback);
    }

    fn remove_context_lost_listener(&mut self) {
        self.output.borrow_mut().context_lost = None;
    }

    fn to_png(&mut self, render: &mut dyn FnMut()) -> Option<CapturedImage> {
        render();
        let frame = self.output.borrow().frame.clone()?;
        let img = image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba.to_vec())?;
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
        Some(CapturedImage { mime: "image/png".to_owned(), bytes: cursor.into_inner() })
    }
}

/// Software 3D perspective rasterizer implementing [`ViewerRenderer`].
struct DesktopSoftwareRenderer {
    width: u32,
    height: u32,
    disposed: bool,
    output: Rc<RefCell<SharedOutput>>,
    textures: Rc<RefCell<SharedTextureStore>>,
}

impl DesktopSoftwareRenderer {
    fn new(output: Rc<RefCell<SharedOutput>>, textures: Rc<RefCell<SharedTextureStore>>) -> Self {
        Self { width: 220, height: 380, disposed: false, output, textures }
    }

    fn rasterize_node(
        &self,
        node_ref: &NodeRef,
        camera: &PerspectiveCamera,
        light_dir: Vec3,
        ambient: f64,
        color_buf: &mut [u8],
        depth_buf: &mut [f32],
    ) {
        let (visible, kind, matrix, children) = {
            let node = node_ref.borrow();
            (node.visible, node.kind.clone(), node.matrix_world, node.children.clone())
        };
        if !visible {
            return;
        }
        if let NodeKind::Mesh { geometry, material } = kind {
            let mat = material.borrow();
            let base_color = mat.color;
            let mapped = mat.map.is_some();
            let surface = duo_surface_index(&mat.name);
            drop(mat);
            let positions = geometry.positions();
            if positions.len() >= 3 {
                let uvs = geometry.uvs();
                let index = geometry.index();
                let store = self.textures.borrow();
                let surface = surface.filter(|_| mapped).and_then(|index| store.surfaces.get(index));
                let surface = surface.map(|canvas| canvas.borrow());
                let tex_frame: Option<(u32, u32, &[u8])> = match &surface {
                    Some(canvas) => Some((canvas.width, canvas.height, &canvas.rgba)),
                    None => store.latest.as_ref().filter(|_| mapped).map(|f| (f.width, f.height, f.rgba.as_ref())),
                };
                let mut draw_tri = |ia: usize, ib: usize, ic: usize| {
                    let (Some(pa), Some(pb), Some(pc)) = (positions.get(ia), positions.get(ib), positions.get(ic))
                    else {
                        return;
                    };
                    let wa = matrix.applied_to_vec3(Vec3::new(pa[0], pa[1], pa[2]));
                    let wb = matrix.applied_to_vec3(Vec3::new(pb[0], pb[1], pb[2]));
                    let wc = matrix.applied_to_vec3(Vec3::new(pc[0], pc[1], pc[2]));
                    let normal = (wb - wa).cross(wc - wa).normalized();
                    let ndotl = normal.dot(light_dir).abs();
                    let shade = (ambient + (1.0 - ambient) * ndotl).clamp(0.18, 1.0);

                    let na = camera.project(wa);
                    let nb = camera.project(wb);
                    let nc = camera.project(wc);
                    // The camera stays outside the device, so a triangle across a clip plane is simply left out.
                    if [na, nb, nc].iter().any(|v| !v.x.is_finite() || !(-1.0..=1.0).contains(&v.z)) {
                        return;
                    }
                    let fw = f64::from(self.width);
                    let fh = f64::from(self.height);
                    let sa = ((na.x * 0.5 + 0.5) * fw, (0.5 - na.y * 0.5) * fh, na.z as f32);
                    let sb = ((nb.x * 0.5 + 0.5) * fw, (0.5 - nb.y * 0.5) * fh, nb.z as f32);
                    let sc = ((nc.x * 0.5 + 0.5) * fw, (0.5 - nc.y * 0.5) * fh, nc.z as f32);

                    let uva = uvs.get(ia).copied().unwrap_or([0.0, 0.0]);
                    let uvb = uvs.get(ib).copied().unwrap_or([0.0, 0.0]);
                    let uvc = uvs.get(ic).copied().unwrap_or([0.0, 0.0]);

                    // Depth falls off linearly with 1/distance, so it also weighs the picture for perspective.
                    let nearness = (camera.far + camera.near) / (camera.far - camera.near);
                    let (qa, qb, qc) = (nearness - na.z, nearness - nb.z, nearness - nc.z);

                    let min_x = sa.0.min(sb.0).min(sc.0).floor().max(0.0) as u32;
                    let max_x = sa.0.max(sb.0).max(sc.0).ceil().min(fw - 1.0).max(0.0) as u32;
                    let min_y = sa.1.min(sb.1).min(sc.1).floor().max(0.0) as u32;
                    let max_y = sa.1.max(sb.1).max(sc.1).ceil().min(fh - 1.0).max(0.0) as u32;
                    if min_x > max_x || min_y > max_y {
                        return;
                    }
                    let denom = (sb.1 - sc.1) * (sa.0 - sc.0) + (sc.0 - sb.0) * (sa.1 - sc.1);
                    if denom.abs() < 1e-6 {
                        return;
                    }
                    let inv_denom = 1.0 / denom;

                    let base_r = f64::from((base_color >> 16) & 0xff);
                    let base_g = f64::from((base_color >> 8) & 0xff);
                    let base_b = f64::from(base_color & 0xff);
                    let lit = [
                        (base_r * shade).clamp(0.0, 255.0) as u8,
                        (base_g * shade).clamp(0.0, 255.0) as u8,
                        (base_b * shade).clamp(0.0, 255.0) as u8,
                        255,
                    ];

                    for py in min_y..=max_y {
                        let fy = f64::from(py) + 0.5;
                        for px in min_x..=max_x {
                            let fx = f64::from(px) + 0.5;
                            let w0 = ((sb.1 - sc.1) * (fx - sc.0) + (sc.0 - sb.0) * (fy - sc.1)) * inv_denom;
                            let w1 = ((sc.1 - sa.1) * (fx - sc.0) + (sa.0 - sc.0) * (fy - sc.1)) * inv_denom;
                            let w2 = 1.0 - w0 - w1;
                            if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                                continue;
                            }
                            let z = (w0 as f32) * sa.2 + (w1 as f32) * sb.2 + (w2 as f32) * sc.2;
                            let p_idx = (py * self.width + px) as usize;
                            if z >= depth_buf[p_idx] {
                                continue;
                            }
                            depth_buf[p_idx] = z;
                            let dst = p_idx * 4;
                            if let Some((tex_width, tex_height, tex_rgba)) = tex_frame
                                && tex_width > 0
                                && tex_height > 0
                            {
                                let (pa, pb, pc) = (w0 * qa, w1 * qb, w2 * qc);
                                let total = pa + pb + pc;
                                let u = ((pa * uva[0] + pb * uvb[0] + pc * uvc[0]) / total).clamp(0.0, 1.0);
                                let v = (1.0 - (pa * uva[1] + pb * uvb[1] + pc * uvc[1]) / total).clamp(0.0, 1.0);
                                let tx = ((u * f64::from(tex_width - 1)).round() as u32).min(tex_width - 1);
                                let ty = ((v * f64::from(tex_height - 1)).round() as u32).min(tex_height - 1);
                                let src = ((ty * tex_width + tx) as usize) * 4;
                                if src + 4 <= tex_rgba.len() {
                                    color_buf[dst..dst + 4].copy_from_slice(&tex_rgba[src..src + 4]);
                                    color_buf[dst + 3] = 255;
                                    continue;
                                }
                            }
                            color_buf[dst..dst + 4].copy_from_slice(&lit);
                        }
                    }
                };
                if let Some(indices) = index {
                    for tri in indices.as_chunks::<3>().0 {
                        draw_tri(tri[0] as usize, tri[1] as usize, tri[2] as usize);
                    }
                } else {
                    for tri in (0..positions.len()).step_by(3) {
                        if tri + 2 < positions.len() {
                            draw_tri(tri, tri + 1, tri + 2);
                        }
                    }
                }
            }
        }
        for child in &children {
            self.rasterize_node(child, camera, light_dir, ambient, color_buf, depth_buf);
        }
    }
}

impl ViewerRenderer for DesktopSoftwareRenderer {
    fn set_drawing_buffer_size(&mut self, width: f64, height: f64, pixel_ratio: f64) {
        let scaled_w = (width * pixel_ratio).round().max(f64::from(MIN_BUFFER_DIM));
        let scaled_h = (height * pixel_ratio).round().max(f64::from(MIN_BUFFER_DIM));
        let max_side = scaled_w.max(scaled_h);
        let factor = if max_side > f64::from(MAX_BUFFER_DIM) { f64::from(MAX_BUFFER_DIM) / max_side } else { 1.0 };
        self.width = ((scaled_w * factor).round() as u32).clamp(MIN_BUFFER_DIM, MAX_BUFFER_DIM);
        self.height = ((scaled_h * factor).round() as u32).clamp(MIN_BUFFER_DIM, MAX_BUFFER_DIM);
    }

    fn render(&mut self, scene: &Scene, camera: &PerspectiveCamera) -> Result<(), String> {
        if self.disposed {
            return Err("renderer is disposed".to_owned());
        }
        let pixels = (self.width as usize) * (self.height as usize);
        // Subtle dark studio backdrop matching the Devices stage well.
        let mut color_buf = vec![0u8; pixels * 4];
        for px in color_buf.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[18, 20, 26, 255]);
        }
        let mut depth_buf = vec![f32::INFINITY; pixels];
        let light_dir = scene
            .directional_lights
            .first()
            .map(|light| light.position.normalized())
            .unwrap_or_else(|| Vec3::new(0.4, 0.7, 1.0).normalized());
        let ambient = scene.ambient_intensity.clamp(0.25, 0.65);

        for child in &scene.children {
            child.update_world();
            self.rasterize_node(child, camera, light_dir, ambient, &mut color_buf, &mut depth_buf);
        }
        let mut out = self.output.borrow_mut();
        out.frame = Some(RenderedRgba { width: self.width, height: self.height, rgba: color_buf.into() });
        out.generation = out.generation.saturating_add(1);
        Ok(())
    }

    fn dispose(&mut self) {
        self.disposed = true;
    }

    fn force_context_loss(&mut self) {
        self.disposed = true;
    }
}

/// [`ViewerRuntime`] implementation for `aiden-desktop`.
pub(crate) struct DesktopViewerRuntime {
    schedule: Rc<RefCell<RuntimeSchedule>>,
    output: Rc<RefCell<SharedOutput>>,
    textures: Rc<RefCell<SharedTextureStore>>,
}

impl DesktopViewerRuntime {
    fn new(
        schedule: Rc<RefCell<RuntimeSchedule>>,
        output: Rc<RefCell<SharedOutput>>,
        textures: Rc<RefCell<SharedTextureStore>>,
    ) -> Self {
        Self { schedule, output, textures }
    }
}

impl ViewerRuntime for DesktopViewerRuntime {
    fn create_renderer(&mut self, _canvas: Rc<RefCell<dyn ViewerCanvasTarget>>) -> Rc<RefCell<dyn ViewerRenderer>> {
        Rc::new(RefCell::new(DesktopSoftwareRenderer::new(Rc::clone(&self.output), Rc::clone(&self.textures))))
    }

    fn create_environment(&mut self, _renderer: &Rc<RefCell<dyn ViewerRenderer>>) -> Option<ViewerEnvironment> {
        Some(ViewerEnvironment::new(Texture::new(), || {}))
    }

    fn create_canvas(&mut self, width: u32, height: u32) -> Option<Rc<RefCell<dyn ViewerCanvas>>> {
        let canvas = Rc::new(RefCell::new(DesktopViewerCanvas::new(width, height, &self.textures)));
        // The viewer makes its two display canvases first; later ones are probes.
        let surfaces = &mut self.textures.borrow_mut().surfaces;
        if surfaces.len() < 2 {
            surfaces.push(Rc::clone(&canvas));
        }
        Some(canvas)
    }

    fn now(&self) -> f64 {
        self.schedule.borrow().now_ms
    }

    fn request_frame(&mut self, callback: Box<dyn FnOnce()>) -> u64 {
        let mut sched = self.schedule.borrow_mut();
        let id = sched.alloc_id();
        sched.frames.insert(id, callback);
        id
    }

    fn cancel_frame(&mut self, id: u64) {
        self.schedule.borrow_mut().frames.remove(&id);
    }

    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        self.schedule.borrow_mut().add_timer(callback, ms)
    }

    fn clear_timeout(&mut self, id: u64) {
        self.schedule.borrow_mut().timers.remove(&id);
    }

    fn reduced_motion(&self) -> bool {
        self.schedule.borrow().reduced_motion
    }
}

/// The GLBs `renderer/assets/devices/models` bundles with the app, by `DeviceModelSource` url.
fn bundled_model(url: &str) -> Option<&'static [u8]> {
    macro_rules! model {
        ($name:literal) => {
            include_bytes!(concat!("../../../../renderer/assets/devices/models/", $name)).as_slice()
        };
    }
    Some(match url.rsplit('/').next()? {
        "iphone-duo.glb" => model!("iphone-duo.glb"),
        "iphone-18-pro.glb" => model!("iphone-18-pro.glb"),
        "iphone-18-pro-max.glb" => model!("iphone-18-pro-max.glb"),
        "ipad-pro-13-m5.glb" => model!("ipad-pro-13-m5.glb"),
        "ipad-pro-13-m5-magic-keyboard.glb" => model!("ipad-pro-13-m5-magic-keyboard.glb"),
        _ => return None,
    })
}

/// Parses a bundled model. One that cannot load keeps the procedural body; the 3D view stays up.
fn bundled_model_loader() -> SharedModelLoader {
    Rc::new(RefCell::new(
        |source: &DeviceAssetSource, signal: AbortSignal, done: ModelCompletion<LoadedDeviceModel>| {
            let url = source.url();
            let model = bundled_model(url)
                .ok_or_else(|| format!("No bundled device model at {url}"))
                .and_then(|bytes| parse_device_model(bytes, url, Some(&signal)));
            done(model);
        },
    ))
}

/// What the 3D view asks of the device: the host sends it through the stream client.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ViewerRequest {
    /// A contact on the device's screen, in the shown orientation.
    Touch {
        phase: &'static str,
        point: Point,
    },
    /// A contact on a Duo display, already in that panel's own coordinates.
    RawTouch {
        phase: &'static str,
        point: Point,
    },
    Duo(DuoCommand),
}

type Outbox = Rc<RefCell<Vec<ViewerRequest>>>;

#[derive(Clone)]
enum ActiveViewer {
    Phone { viewer: Rc<RefCell<PhoneViewer>>, source: SourceCanvas },
    Duo { viewer: Rc<RefCell<DuoViewer>>, sources: [SourceCanvas; 2] },
}

/// `bindPhoneTrackpad`'s canvas: events arrive in the surface's own points.
#[derive(Default)]
struct SurfaceRect(TrackpadRect);

impl TrackpadCanvas for SurfaceRect {
    fn bounding_rect(&self) -> TrackpadRect {
        self.0
    }
}

struct ScheduleTimers(Rc<RefCell<RuntimeSchedule>>);

impl TrackpadTimers for ScheduleTimers {
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        self.0.borrow_mut().add_timer(callback, ms)
    }

    fn clear_timeout(&mut self, id: u64) {
        self.0.borrow_mut().timers.remove(&id);
    }
}

/// What the Duo pinch reads: the device's reported screen and the angle a pending command asked for.
#[derive(Default)]
struct DuoHinge {
    screen: Option<DeviceScreen>,
    preview: Option<f64>,
}

/// A pinch over the Duo folds its hinge (`createDuoPinch` wired by `DeviceDuoViewport`).
struct HingePinch {
    pinch: Rc<RefCell<DuoPinch>>,
    viewer: Rc<RefCell<DuoViewer>>,
    interaction: Rc<RefCell<PhoneInteraction>>,
    hinge: Rc<RefCell<DuoHinge>>,
    outbox: Outbox,
}

impl TrackpadPinch for HingePinch {
    fn begin(&mut self, x: f64, y: f64) -> bool {
        self.interaction.borrow_mut().end(None);
        let (screen, preview) = {
            let hinge = self.hinge.borrow();
            (hinge.screen, hinge.preview)
        };
        let hit = screen.is_some() && self.viewer.borrow_mut().begin_hinge(x, y);
        let cover = screen.is_some_and(|screen| screen.screen_id == Some(f64::from(DUO_PANEL_COVER)));
        let reported = screen.and_then(|screen| screen.hinge_angle);
        let angle = preview.or(reported).unwrap_or(if cover { 0.0 } else { 180.0 });
        self.pinch.borrow_mut().begin(hit, angle)
    }

    fn move_by(&mut self, log_scale: f64) {
        let Some(angle) = self.pinch.borrow_mut().move_by(log_scale) else { return };
        // The model follows the fingers at once; the device confirms each angle in turn.
        self.viewer.borrow_mut().set_hinge_preview(Some(angle), true);
        self.outbox.borrow_mut().push(ViewerRequest::Duo(DuoCommand::Angle(angle)));
    }

    fn end(&mut self) {
        if self.pinch.borrow_mut().end() {
            let preview = self.hinge.borrow().preview;
            self.viewer.borrow_mut().set_hinge_preview(preview, true);
        }
    }
}

/// The device the 3D view draws, as the service lists it.
pub(crate) struct DeviceModel {
    pub platform: DevicePlatform,
    pub kind: DeviceKind,
    pub name: String,
}

impl DeviceModel {
    fn platform_name(&self) -> &'static str {
        match self.platform {
            DevicePlatform::Ios => "ios",
            DevicePlatform::Android => "android",
        }
    }

    fn asset(&self) -> Option<DeviceAssetModelId> {
        resolve_device_asset_model_id(self.platform_name(), &self.name)
    }

    fn profile(&self, screen: Option<DeviceScreen>) -> &'static DeviceShapeProfile {
        let aspect = screen.map(|s| s.width.min(s.height) / s.width.max(s.height).max(1.0));
        resolve_device_shape(DeviceShapeOptions {
            platform: Some(match self.platform {
                DevicePlatform::Ios => DeviceShapePlatform::Ios,
                DevicePlatform::Android => DeviceShapePlatform::Android,
            }),
            kind: Some(match self.kind {
                DeviceKind::Iphone => DeviceShapeKind::Iphone,
                DeviceKind::Ipad => DeviceShapeKind::Ipad,
                DeviceKind::Other => DeviceShapeKind::Other,
            }),
            name: Some(&self.name),
            portrait_aspect: aspect.unwrap_or(f64::NAN),
        })
    }
}

/// Mounted 3D viewer controller for one active device session in `aiden-desktop`.
pub(crate) struct Desktop3dViewer {
    device: DeviceModel,
    active: ActiveViewer,
    schedule: Rc<RefCell<RuntimeSchedule>>,
    output: Rc<RefCell<SharedOutput>>,
    textures: Rc<RefCell<SharedTextureStore>>,
    unavailable: Rc<Cell<bool>>,
    last_presented_gen: u64,
    interaction: Rc<RefCell<PhoneInteraction>>,
    trackpad: PhoneTrackpad,
    /// Where the held pointer last was.
    last_point: Option<Point>,
    surface: Rc<RefCell<SurfaceRect>>,
    hinge: Rc<RefCell<DuoHinge>>,
    pinch: Rc<RefCell<DuoPinch>>,
    outbox: Outbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerPhase {
    Begin,
    Move,
    End,
}

/// Two points of the surface (0..1) closer than this are one: less than a tenth of a pixel.
const SAME_POINT: f64 = 1e-4;

/// The one pointer a desktop window has.
const POINTER: u64 = 1;

impl Desktop3dViewer {
    /// Creates either a [`DuoViewer`] (when the device supports a Duo hinge) or a [`PhoneViewer`]
    /// with the matching bundled model, hardware model and shape profile.
    pub(crate) fn new(
        device: DeviceModel,
        screen: Option<DeviceScreen>,
        fold_angle: Option<f64>,
        now_ms: f64,
        reduced_motion: bool,
    ) -> Result<Self, String> {
        let schedule = Rc::new(RefCell::new(RuntimeSchedule::new(now_ms, reduced_motion)));
        let output = Rc::new(RefCell::new(SharedOutput::default()));
        let textures = Rc::new(RefCell::new(SharedTextureStore::default()));
        let unavailable = Rc::new(Cell::new(false));
        let outbox: Outbox = Rc::default();
        let hinge = Rc::new(RefCell::new(DuoHinge { screen, preview: None }));
        let pinch = Rc::new(RefCell::new(DuoPinch::default()));
        let surface = Rc::new(RefCell::new(SurfaceRect::default()));
        let runtime: Rc<RefCell<dyn ViewerRuntime>> = Rc::new(RefCell::new(DesktopViewerRuntime::new(
            Rc::clone(&schedule),
            Rc::clone(&output),
            Rc::clone(&textures),
        )));
        let canvas: Rc<RefCell<dyn ViewerCanvasTarget>> =
            Rc::new(RefCell::new(DesktopViewerCanvasTarget { output: Rc::clone(&output) }));
        let on_unavailable = {
            let unavailable = Rc::clone(&unavailable);
            Box::new(move || unavailable.set(true))
        };
        let timers: Rc<RefCell<dyn TrackpadTimers>> = Rc::new(RefCell::new(ScheduleTimers(Rc::clone(&schedule))));
        let touches = Rc::clone(&outbox);

        let platform = device.platform_name();
        let duo = is_duo_device(platform, &device.name, screen.and_then(|s| s.supports_hinge_angle));
        let (active, interaction, hinge_pinch) = if duo {
            let sources = [SourceCanvas::new(460, 1000), SourceCanvas::new(1000, 1000)];
            let (panels, orientations) = (Rc::clone(&outbox), Rc::clone(&outbox));
            let mut viewer = DuoViewer::new(DuoViewerOptions {
                canvas,
                sources: sources.clone(),
                on_unavailable,
                // Snapping to the other display turns the device over; the hub confirms or the view rolls back.
                on_panel_requested: Some(Box::new(move |panel| {
                    let face_up = panel != DUO_PANEL_COVER;
                    panels.borrow_mut().push(ViewerRequest::Duo(DuoCommand::Physical(face_up)));
                })),
                on_orientation_requested: Some(Box::new(move |value| {
                    orientations.borrow_mut().push(ViewerRequest::Duo(DuoCommand::Orientation(value)));
                })),
                build_model: None,
                // Every hinge-reporting iOS simulator is an iPhone Duo, so it gets the Duo's own body.
                asset: Some(device_model_source(DeviceAssetModelId::IphoneDuo)),
                load_model: Some(bundled_model_loader()),
                on_model_error: Some(Box::new(|cause| eprintln!("iPhone Duo 3D model could not load: {cause}"))),
                runtime,
            })?;
            viewer.set_screen(screen);
            let viewer = Rc::new(RefCell::new(viewer));
            let (points, orbits, active) = (Rc::clone(&viewer), Rc::clone(&viewer), Rc::clone(&viewer));
            let interaction = create_phone_interaction(
                move |point, captured| points.borrow_mut().screen_point(point.x, point.y, captured),
                move |phase, point| touches.borrow_mut().push(ViewerRequest::RawTouch { phase, point }),
                move |x, y| orbits.borrow_mut().orbit(x, y),
                // A pinch over the Duo folds its hinge; it never zooms.
                |_| {},
                Some(Box::new(move |on, mode| active.borrow_mut().set_interaction_active(on, Some(mode)))),
            );
            let interaction = Rc::new(RefCell::new(interaction));
            let hinge_pinch: Rc<RefCell<dyn TrackpadPinch>> = Rc::new(RefCell::new(HingePinch {
                pinch: Rc::clone(&pinch),
                viewer: Rc::clone(&viewer),
                interaction: Rc::clone(&interaction),
                hinge: Rc::clone(&hinge),
                outbox: Rc::clone(&outbox),
            }));
            (ActiveViewer::Duo { viewer, sources }, interaction, Some(hinge_pinch))
        } else {
            let source = SourceCanvas::new(460, 1000);
            let profile = device.profile(screen);
            let mut viewer = PhoneViewer::new(PhoneViewerOptions {
                canvas,
                source: source.clone(),
                on_unavailable,
                on_framing_aspect: None,
                profile: Some(profile),
                model: resolve_device_model_id(platform, &device.name),
                asset: device_model_source_opt(device.asset()),
                accessory: None,
                fold_angle,
                runtime,
                load_model: Some(bundled_model_loader()),
                on_model_error: Some(Box::new(|cause| eprintln!("Device 3D model could not load: {cause}"))),
            });
            viewer.set_screen(screen, Some(profile));
            let viewer = Rc::new(RefCell::new(viewer));
            let (points, orbits) = (Rc::clone(&viewer), Rc::clone(&viewer));
            let (zooms, active) = (Rc::clone(&viewer), Rc::clone(&viewer));
            let interaction = create_phone_interaction(
                move |point, captured| points.borrow_mut().screen_point(point.x, point.y, captured),
                move |phase, point| touches.borrow_mut().push(ViewerRequest::Touch { phase, point }),
                move |x, y| orbits.borrow_mut().orbit(x, y),
                move |delta| zooms.borrow_mut().zoom_by(delta),
                Some(Box::new(move |on, mode| active.borrow_mut().set_interaction_active(on, mode))),
            );
            (ActiveViewer::Phone { viewer, source }, Rc::new(RefCell::new(interaction)), None)
        };
        let trackpad_canvas: Rc<RefCell<dyn TrackpadCanvas>> = surface.clone();
        let trackpad_interaction: Rc<RefCell<dyn TrackpadInteraction>> = interaction.clone();
        let trackpad = bind_phone_trackpad(trackpad_canvas, trackpad_interaction, hinge_pinch, timers);
        let mut this = Self {
            device,
            active,
            schedule,
            output,
            textures,
            unavailable,
            last_presented_gen: 0,
            interaction,
            trackpad,
            last_point: None,
            surface,
            hinge,
            pinch,
            outbox,
        };
        this.resize(320.0, 420.0, 1.0);
        Ok(this)
    }

    pub(crate) fn is_duo(&self) -> bool {
        matches!(self.active, ActiveViewer::Duo { .. })
    }

    pub(crate) fn is_unavailable(&self) -> bool {
        self.unavailable.get()
    }

    /// Uploads a newly decoded frame into the display it belongs to and schedules a redraw.
    /// `panel` names the Duo display; `primary` marks the elected active display's own feed.
    pub(crate) fn update_frame(&mut self, frame: RenderedRgba, panel: Option<u32>, primary: bool) {
        let (width, height) = (frame.width, frame.height);
        self.textures.borrow_mut().latest = Some(frame);
        match &self.active {
            ActiveViewer::Phone { viewer, source } => {
                source.set_size(width, height);
                viewer.borrow_mut().frame_updated();
            }
            ActiveViewer::Duo { viewer, sources } => {
                let Some(panel) = panel.filter(|id| [DUO_PANEL_COVER, DUO_PANEL_INNER].contains(id)) else { return };
                sources[usize::from(panel != DUO_PANEL_COVER)].set_size(width, height);
                let image = primary.then(|| CanvasImage::new(width, height));
                viewer.borrow_mut().frame_updated(panel, image.as_ref());
            }
        }
    }

    /// A new screen shape or orientation ends any captured touch before the layout changes.
    pub(crate) fn set_screen(&mut self, screen: Option<DeviceScreen>) {
        self.interaction.borrow_mut().end(None);
        self.hinge.borrow_mut().screen = screen;
        match &self.active {
            ActiveViewer::Phone { viewer, .. } => {
                viewer.borrow_mut().set_screen(screen, Some(self.device.profile(screen)));
            }
            ActiveViewer::Duo { viewer, .. } => viewer.borrow_mut().set_screen(screen),
        }
    }

    pub(crate) fn set_fold_angle(&mut self, angle: Option<f64>) {
        if let ActiveViewer::Phone { viewer, .. } = &self.active {
            viewer.borrow_mut().set_fold_angle(angle);
        }
    }

    /// The hinge angle a pending Duo command asked for, and whether the device refused one.
    pub(crate) fn set_duo_control(&mut self, preview: Option<f64>, refused: bool) {
        let ActiveViewer::Duo { viewer, .. } = &self.active else { return };
        if refused {
            self.trackpad.cancel();
            viewer.borrow_mut().reject_orientation();
        }
        let changed = self.hinge.borrow().preview != preview;
        self.hinge.borrow_mut().preview = preview;
        if changed && !self.pinch.borrow().active() {
            viewer.borrow_mut().set_hinge_preview(preview, false);
        }
    }

    pub(crate) fn resize(&mut self, width: f64, height: f64, pixel_ratio: f64) {
        let rect = TrackpadRect { width, height, ..TrackpadRect::default() };
        if std::mem::replace(&mut self.surface.borrow_mut().0, rect) == rect {
            return;
        }
        match &self.active {
            ActiveViewer::Phone { viewer, .. } => viewer.borrow_mut().resize(width, height, pixel_ratio),
            ActiveViewer::Duo { viewer, .. } => viewer.borrow_mut().resize(width, height, pixel_ratio),
        }
    }

    /// One pointer phase at a 0..1 point of the surface. It touches the screen it lands on, and
    /// turns the device anywhere else or while Option is held.
    pub(crate) fn pointer(&mut self, phase: PointerPhase, point: Point, orbit: bool) {
        let mut interaction = self.interaction.borrow_mut();
        // While the view still grows into place, the same point of the window rounds differently.
        let stayed = self
            .last_point
            .is_some_and(|last| (last.x - point.x).abs() < SAME_POINT && (last.y - point.y).abs() < SAME_POINT);
        match phase {
            PointerPhase::Begin => {
                let _captured = interaction.begin(POINTER, point, orbit);
            }
            // A tap that never moved is a press and a release, nothing between.
            PointerPhase::Move if stayed => {}
            PointerPhase::Move => interaction.move_to(POINTER, point),
            PointerPhase::End => {
                if !stayed {
                    interaction.move_to(POINTER, point);
                }
                interaction.end(Some(POINTER));
            }
        }
        if !stayed {
            self.last_point = Some(point);
        }
    }

    /// Whether this body has a Magic Keyboard to attach.
    pub(crate) fn takes_keyboard(&self) -> bool {
        device_has_keyboard_accessory(self.device.asset())
    }

    pub(crate) fn set_keyboard(&mut self, attached: bool) {
        let source = attached.then(|| device_keyboard_source(self.device.asset())).flatten();
        if let ActiveViewer::Phone { viewer, .. } = &self.active {
            viewer.borrow_mut().set_accessory(source);
        }
    }

    /// A two-finger swipe or mouse wheel, in DOM wheel units, at a surface point.
    pub(crate) fn scroll(&mut self, (delta_x, delta_y): (f64, f64), at: (f64, f64), momentum: bool) {
        self.wheel(TrackpadWheelEvent {
            delta_x,
            delta_y,
            momentum,
            client_x: Some(at.0),
            client_y: Some(at.1),
            ..TrackpadWheelEvent::default()
        });
    }

    /// One pinch step at a surface point: the Ctrl-wheel Chromium sends for a trackpad pinch.
    pub(crate) fn pinch(&mut self, log_scale: f64, at: (f64, f64)) {
        self.wheel(TrackpadWheelEvent {
            delta_y: -100.0 * log_scale,
            ctrl_key: true,
            client_x: Some(at.0),
            client_y: Some(at.1),
            ..TrackpadWheelEvent::default()
        });
    }

    fn wheel(&mut self, mut event: TrackpadWheelEvent) {
        self.trackpad.wheel(&mut event);
    }

    /// The fingers lifted after a swipe (`devices:trackpad-scroll-end`): the device settles now.
    pub(crate) fn end_orbit(&mut self) {
        self.trackpad.end_orbit();
    }

    /// The fingers lifted after a pinch.
    pub(crate) fn end_pinch(&mut self) {
        self.trackpad.gesture_end(&mut TrackpadGestureEvent::default());
    }

    /// The window lost focus, or a command is about to move the device under a captured touch.
    pub(crate) fn cancel_input(&mut self) {
        self.interaction.borrow_mut().end(None);
        self.trackpad.cancel();
        if let ActiveViewer::Duo { viewer, .. } = &self.active {
            viewer.borrow_mut().cancel_input();
        }
    }

    pub(crate) fn reset_pose(&mut self) {
        match &self.active {
            ActiveViewer::Phone { viewer, .. } => viewer.borrow_mut().reset_pose(),
            ActiveViewer::Duo { viewer, .. } => viewer.borrow_mut().reset_pose(),
        }
    }

    /// The framed device as a PNG (`capture`).
    pub(crate) fn capture_png(&mut self) -> Option<Vec<u8>> {
        let captured = match &self.active {
            ActiveViewer::Phone { viewer, .. } => viewer.borrow_mut().capture(),
            ActiveViewer::Duo { viewer, .. } => viewer.borrow_mut().capture(),
        };
        captured.map(|image| image.bytes)
    }

    /// What the viewer asked of the device since the last call, in order.
    pub(crate) fn take_requests(&mut self) -> Vec<ViewerRequest> {
        std::mem::take(&mut self.outbox.borrow_mut())
    }

    /// When the next animation frame or timer is due, if any.
    pub(crate) fn next_wake_ms(&self) -> Option<f64> {
        let schedule = self.schedule.borrow();
        if !schedule.frames.is_empty() {
            return Some(schedule.now_ms + FRAME_MS);
        }
        schedule.timers.values().map(|(due, _)| *due).min_by(f64::total_cmp)
    }

    /// Moves the viewer's clock to `now_ms`, which input and [`Self::pump`] then run at.
    pub(crate) fn advance_to(&mut self, now_ms: f64) {
        self.schedule.borrow_mut().now_ms = now_ms;
    }

    /// Runs the timers that are due and one animation frame.
    pub(crate) fn pump(&mut self) {
        let now_ms = self.schedule.borrow().now_ms;
        // Fire due timers first.
        loop {
            let due_id = {
                let sched = self.schedule.borrow();
                sched.timers.iter().find(|(_, (due, _))| *due <= now_ms).map(|(id, _)| *id)
            };
            let Some(id) = due_id else { break };
            let callback = self.schedule.borrow_mut().timers.remove(&id).map(|(_, cb)| cb);
            if let Some(cb) = callback {
                cb();
            }
        }
        // Drain one wave of queued animation frames.
        let frames: Vec<Box<dyn FnOnce()>> = {
            let mut sched = self.schedule.borrow_mut();
            std::mem::take(&mut sched.frames).into_values().collect()
        };
        for cb in frames {
            cb();
        }
    }

    /// The newest drawing, until [`Self::mark_drawn`] says it was shown.
    pub(crate) fn undrawn_frame(&self) -> Option<RenderedRgba> {
        let output = self.output.borrow();
        output.frame.clone().filter(|_| output.generation != self.last_presented_gen)
    }

    pub(crate) fn mark_drawn(&mut self) {
        self.last_presented_gen = self.output.borrow().generation;
    }

    fn dispose(&mut self) {
        self.trackpad.dispose();
        self.interaction.borrow_mut().end(None);
        match &self.active {
            ActiveViewer::Phone { viewer, .. } => viewer.borrow_mut().dispose(),
            ActiveViewer::Duo { viewer, .. } => viewer.borrow_mut().dispose(),
        }
    }
}

impl Drop for Desktop3dViewer {
    fn drop(&mut self) {
        self.dispose();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_devices::shared::devices::DeviceOrientationValue;

    fn model(platform: DevicePlatform, kind: DeviceKind, name: &str) -> DeviceModel {
        DeviceModel { platform, kind, name: name.to_owned() }
    }

    fn solid(width: u32, height: u32, color: [u8; 4]) -> RenderedRgba {
        RenderedRgba { width, height, rgba: color.repeat((width * height) as usize).into() }
    }

    /// Runs the viewer until it stops asking for frames, and answers with what it drew last.
    fn settle(viewer: &mut Desktop3dViewer, now: &mut f64) -> RenderedRgba {
        for _ in 0..600 {
            let Some(due) = viewer.next_wake_ms() else { break };
            *now = due.max(*now);
            viewer.advance_to(*now);
            viewer.pump();
        }
        assert_eq!(viewer.next_wake_ms(), None, "the viewer never came to rest");
        viewer.mark_drawn();
        viewer.output.borrow().frame.clone().expect("a drawing")
    }

    fn pixels(frame: &RenderedRgba, like: impl Fn(&[u8; 4]) -> bool) -> usize {
        frame.rgba.as_chunks::<4>().0.iter().filter(|px| like(px)).count()
    }

    const CENTRE: Point = Point { x: 0.5, y: 0.5 };
    const CORNER: Point = Point { x: 0.02, y: 0.02 };

    fn portrait() -> DeviceScreen {
        DeviceScreen::new(460.0, 1000.0, DeviceOrientationValue::Portrait)
    }

    #[test]
    fn a_phone_shows_the_live_frame_and_a_drag_touches_it_or_turns_it() {
        let mut now = 1_000.0;
        let iphone = model(DevicePlatform::Ios, DeviceKind::Iphone, "iPhone 17 Pro");
        let mut viewer = Desktop3dViewer::new(iphone, Some(portrait()), None, now, true).expect("a phone viewer");
        viewer.update_frame(solid(46, 100, [40, 180, 240, 255]), None, true);
        let facing = settle(&mut viewer, &mut now);
        let screen = |px: &[u8; 4]| *px == [40, 180, 240, 255];
        assert!(pixels(&facing, screen) > 1_000, "the screen shows the stream's own pixels");

        viewer.pointer(PointerPhase::Begin, CENTRE, false);
        viewer.pointer(PointerPhase::End, CENTRE, false);
        let sent = viewer.take_requests();
        let [ViewerRequest::Touch { phase: "begin", point }, .., ViewerRequest::Touch { phase: "end", .. }] = &sent[..]
        else {
            panic!("a tap on the screen: {sent:?}")
        };
        assert!((point.x - 0.5).abs() < 0.05 && (point.y - 0.5).abs() < 0.05, "{point:?}");

        // Around the device, or with Option held over it, the same drag turns the model instead.
        for (from, orbit) in [(CORNER, false), (CENTRE, true)] {
            viewer.reset_pose();
            settle(&mut viewer, &mut now);
            viewer.pointer(PointerPhase::Begin, from, orbit);
            viewer.pointer(PointerPhase::Move, Point { x: from.x + 0.3, y: from.y }, orbit);
            viewer.pump();
            let turned = viewer.undrawn_frame().expect("a turned drawing");
            assert!(turned.rgba != facing.rgba, "the model turned");
            viewer.pointer(PointerPhase::End, from, orbit);
            assert_eq!(viewer.take_requests(), [], "turning never touches the device");
        }
        assert!(viewer.capture_png().expect("a capture").starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn a_swipe_turns_the_phone_and_a_pinch_zooms_it() {
        let mut now = 1_000.0;
        let iphone = model(DevicePlatform::Ios, DeviceKind::Iphone, "iPhone 17 Pro");
        let mut viewer = Desktop3dViewer::new(iphone, Some(portrait()), None, now, true).expect("a phone viewer");
        viewer.update_frame(solid(46, 100, [40, 180, 240, 255]), None, true);
        let rest = settle(&mut viewer, &mut now);
        let shown = |frame: &RenderedRgba| pixels(frame, |px| *px == [40, 180, 240, 255]);

        viewer.scroll((60.0, 0.0), (160.0, 210.0), true);
        assert!(settle(&mut viewer, &mut now).rgba == rest.rgba, "coasting does not turn it");
        viewer.scroll((60.0, 0.0), (160.0, 210.0), false);
        viewer.pump();
        assert!(viewer.undrawn_frame().expect("a turned drawing").rgba != rest.rgba, "the swipe turned it");
        viewer.end_orbit();

        viewer.reset_pose();
        settle(&mut viewer, &mut now);
        viewer.pinch(-0.4, (160.0, 210.0));
        viewer.end_pinch();
        let small = settle(&mut viewer, &mut now);
        assert!(shown(&small) < shown(&rest), "{} then {}", shown(&rest), shown(&small));
        assert_eq!(viewer.take_requests(), []);
    }

    #[test]
    fn an_android_fold_angle_bends_the_drawn_body() {
        let mut now = 1_000.0;
        let fold = model(DevicePlatform::Android, DeviceKind::Other, "Pixel_Fold_API_34");
        let screen = DeviceScreen::new(1080.0, 2400.0, DeviceOrientationValue::Portrait);
        let mut viewer = Desktop3dViewer::new(fold, Some(screen), Some(180.0), now, true).expect("a fold viewer");
        viewer.update_frame(solid(64, 128, [220, 90, 60, 255]), None, true);
        let open = settle(&mut viewer, &mut now);
        viewer.set_fold_angle(Some(90.0));
        assert!(settle(&mut viewer, &mut now).rgba != open.rgba, "the fold bent the body");
    }

    #[test]
    fn a_duo_draws_its_display_and_a_pinch_folds_the_hinge() {
        let mut now = 1_000.0;
        let screen = DeviceScreen {
            supports_hinge_angle: Some(true),
            screen_id: Some(f64::from(DUO_PANEL_INNER)),
            hinge_angle: Some(180.0),
            ..DeviceScreen::new(1000.0, 1000.0, DeviceOrientationValue::Portrait)
        };
        let duo = model(DevicePlatform::Ios, DeviceKind::Iphone, "iPhone Duo");
        let mut viewer = Desktop3dViewer::new(duo, Some(screen), None, now, true).expect("a Duo viewer");
        assert!(viewer.is_duo());
        viewer.update_frame(solid(64, 64, [90, 220, 120, 255]), Some(DUO_PANEL_INNER), true);
        let open = settle(&mut viewer, &mut now);
        assert!(pixels(&open, |px| *px == [90, 220, 120, 255]) > 1_000, "the inner display shows its feed");

        viewer.pinch(-0.3, (160.0, 210.0));
        let asked = viewer.take_requests();
        assert!(
            matches!(asked[..], [ViewerRequest::Duo(DuoCommand::Angle(angle))] if angle < 180.0),
            "a pinch closes the hinge: {asked:?}"
        );
        viewer.end_pinch();
    }

    #[test]
    fn every_bundled_model_loads() {
        for id in [
            DeviceAssetModelId::IphoneDuo,
            DeviceAssetModelId::Iphone18Pro,
            DeviceAssetModelId::Iphone18ProMax,
            DeviceAssetModelId::IpadPro13M5,
        ] {
            let source = device_model_source(id);
            let bytes = bundled_model(&source.url).expect("a bundled model");
            parse_device_model(bytes, &source.url, None).expect("a model that loads");
        }
        let keyboard = device_keyboard_source(Some(DeviceAssetModelId::IpadPro13M5)).expect("a keyboard");
        let bytes = bundled_model(&keyboard.url).expect("a bundled keyboard");
        parse_device_model(bytes, &keyboard.url, None).expect("a keyboard that loads");
    }
}
