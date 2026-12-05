//! Offscreen rendering: a story under a variant to RGBA (and PNG), optionally cropped to one
//! keyed element. Never opens a window.

use std::path::Path;

use rune::{Env, Runtime};

use crate::stories::{SinkState, story_viewport, view};
use crate::variant::Variant;

/// The render contract's device scale.
pub const SCALE: f32 = 2.0;

/// A rendered image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    /// Crops to `[x, y, w, h]` in points.
    pub fn crop(&self, rect: [f32; 4], scale: f32) -> Image {
        let px = |v: f32| (v * scale).round().max(0.0) as u32;
        let (x0, y0) = (px(rect[0]).min(self.width), px(rect[1]).min(self.height));
        let x1 = (px(rect[0] + rect[2])).min(self.width);
        let y1 = (px(rect[1] + rect[3])).min(self.height);
        let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in y0..y1 {
            let start = ((y * self.width + x0) * 4) as usize;
            rgba.extend_from_slice(&self.rgba[start..start + (w * 4) as usize]);
        }
        Image { width: w, height: h, rgba }
    }

    /// Writes a PNG.
    pub fn write_png(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        rune::render::write_png(path, self.width, self.height, &self.rgba)
    }
}

/// A mounted story.
pub fn mount(story: usize, variant: Variant) -> Runtime<SinkState> {
    let viewport = story_viewport(story);
    let mut rt = Runtime::new(SinkState::new(story, variant), view, viewport, Env::new(variant.dark(), SCALE));
    rt.frame(0.0);
    rt
}

/// Runs every animation to its end (`--settle`).
pub fn settle(rt: &mut Runtime<SinkState>) {
    rt.settle_all();
    rt.frame(0.0);
}

/// Renders offscreen; `None` without a GPU.
pub fn render(rt: &mut Runtime<SinkState>, viewport: (f32, f32)) -> Option<Image> {
    let gpu = rune::render::Gpu::test_headless()?;
    let (pw, ph) = ((viewport.0 * SCALE).round() as u32, (viewport.1 * SCALE).round() as u32);
    let mut renderer = rune::render::Renderer::new(&gpu.device, rune::render::OFFSCREEN_FORMAT);
    let target = rune::render::Offscreen::new(&gpu.device, pw, ph);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, rt);
    Some(Image { width: pw, height: ph, rgba: target.read(&gpu.device) })
}

/// The presented rect of `key`.
pub fn rect_of(rt: &Runtime<SinkState>, key: &str) -> Option<[f32; 4]> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect)
}
