//! Browser services a 3D device viewer needs, injectable so the viewers' behaviour runs without
//! WebGL, timers or a DOM. Port of `renderer/lib/device-3d/viewer-runtime.ts` and the canvas/source
//! plumbing shared with the GPU renderer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::math::PerspectiveCamera;
use super::scene::{CanvasImage, Scene, Texture};

pub trait ViewerRenderer {
    fn set_drawing_buffer_size(&mut self, width: f64, height: f64, pixel_ratio: f64);
    fn render(&mut self, scene: &Scene, camera: &PerspectiveCamera) -> Result<(), String>;
    fn dispose(&mut self);
    fn force_context_loss(&mut self);
}

pub struct ViewerEnvironment {
    pub texture: Texture,
    on_dispose: Option<Box<dyn FnMut()>>,
}

impl ViewerEnvironment {
    pub fn new(texture: Texture, on_dispose: impl FnMut() + 'static) -> Self {
        Self { texture, on_dispose: Some(Box::new(on_dispose)) }
    }
    pub fn dispose(&mut self) {
        if let Some(mut callback) = self.on_dispose.take() {
            callback();
        }
    }
}

pub trait ViewerCanvas {
    fn width(&self) -> f64;
    fn height(&self) -> f64;
    fn set_fill_style(&mut self, style: &str);
    fn fill_rect(&mut self, x: f64, y: f64, width: f64, height: f64);
    fn save(&mut self);
    fn restore(&mut self);
    fn translate(&mut self, x: f64, y: f64);
    fn rotate(&mut self, radians: f64);
    fn draw_image(&mut self, source: &CanvasImage, x: f64, y: f64, width: f64, height: f64);
    /// Draws `source` into an 8×8 probe and reports whether every pixel is black (alpha ignored).
    fn probe_blank(&mut self, source: &CanvasImage) -> bool;
}

pub trait ViewerCanvasTarget {
    fn listen_context_lost(&mut self, callback: Box<dyn FnMut()>);
    fn remove_context_lost_listener(&mut self);
    fn to_png(&mut self, render: &mut dyn FnMut()) -> Option<CapturedImage>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

impl CapturedImage {
    pub fn mime_type(&self) -> &str {
        &self.mime
    }
}

pub trait ViewerRuntime {
    fn create_renderer(&mut self, canvas: Rc<RefCell<dyn ViewerCanvasTarget>>) -> Rc<RefCell<dyn ViewerRenderer>>;
    /// Image-based lighting for the scene, or null when it cannot be prepared.
    fn create_environment(&mut self, renderer: &Rc<RefCell<dyn ViewerRenderer>>) -> Option<ViewerEnvironment>;
    fn create_canvas(&mut self, width: u32, height: u32) -> Option<Rc<RefCell<dyn ViewerCanvas>>>;
    fn now(&self) -> f64;
    fn request_frame(&mut self, callback: Box<dyn FnOnce()>) -> u64;
    fn cancel_frame(&mut self, id: u64);
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64;
    fn clear_timeout(&mut self, id: u64);
    fn reduced_motion(&self) -> bool;
}

/// Viewport clamp shared by both viewers: at least 1×, at most 2× device pixels.
pub fn viewer_pixel_ratio(ratio: f64) -> f64 {
    ratio.clamp(1.0, 2.0)
}

/// Encodes what the viewer just drew: the render and the snapshot run in the same task.
pub fn capture_canvas(canvas: &Rc<RefCell<dyn ViewerCanvasTarget>>, render: &mut dyn FnMut()) -> Option<CapturedImage> {
    (canvas.borrow_mut()).to_png(render)
}

/// A reference canvas whose size follows the stream's live framebuffer.
#[derive(Debug, Clone)]
pub struct SourceCanvas {
    id: u64,
    width: Rc<Cell<u32>>,
    height: Rc<Cell<u32>>,
}

impl SourceCanvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self { id: super::scene::next_id(), width: Rc::new(Cell::new(width)), height: Rc::new(Cell::new(height)) }
    }
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn width(&self) -> u32 {
        self.width.get()
    }
    pub fn height(&self) -> u32 {
        self.height.get()
    }
    pub fn set_size(&self, width: u32, height: u32) {
        self.width.set(width);
        self.height.set(height);
    }
    pub fn to_image(&self) -> CanvasImage {
        CanvasImage::new(self.width(), self.height())
    }
}
