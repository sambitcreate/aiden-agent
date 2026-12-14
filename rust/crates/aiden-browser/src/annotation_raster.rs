//! `captureBrowserAnnotation` (`renderer/lib/browser-annotation-capture.ts`): crop the captured
//! frame to the annotation and paint its boxes, numbers and drawings onto it, as a PNG.
//!
//! The renderer draws on a 2D canvas; here the same [`paint_browser_annotation`] operations run
//! on an RGBA buffer. Numbers use a bold 5×7 digit face at the canvas' 14px cap height, since the
//! only text ever painted is an element's index.

use base64::Engine as _;
use image::{Rgba, RgbaImage};

use crate::annotation_capture::{AnnotationPaintColors, AnnotationPaintOp, paint_browser_annotation};
use crate::types::{BrowserAnnotation, BrowserImage, BrowserSnapshot};
use crate::ui_state::browser_annotation_crop_bounds;

/// `captureBrowserAnnotation(annotation, snapshot)` with the theme's `--text-primary` and
/// `--surface-popover` as CSS colors. Without an image or a crop the annotation is returned as
/// is; an image that cannot be decoded is an error (the caller keeps the annotation without one).
pub fn capture_browser_annotation(
    annotation: &BrowserAnnotation,
    snapshot: &BrowserSnapshot,
    colors: &AnnotationPaintColors,
) -> Result<BrowserAnnotation, String> {
    let (Some(image), Some(crop)) = (&annotation.image, browser_annotation_crop_bounds(annotation, snapshot)) else {
        return Ok(annotation.clone());
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image.data.as_bytes())
        .map_err(|_| "The selected image could not be captured.".to_owned())?;
    let source = image::load_from_memory(&bytes).map_err(|_| "Image capture is unavailable.".to_owned())?.to_rgba8();
    let (cx, cy, cw, ch) = (crop.x as u32, crop.y as u32, crop.width as u32, crop.height as u32);
    let mut canvas = RgbaImage::new(cw.max(1), ch.max(1));
    for y in 0..ch {
        for x in 0..cw {
            if let Some(pixel) = source.get_pixel_checked(cx + x, cy + y) {
                canvas.put_pixel(x, y, *pixel);
            }
        }
    }
    let mut painter = Painter { canvas: &mut canvas, dx: 0.0, dy: 0.0 };
    for op in paint_browser_annotation(annotation, snapshot, crop, colors) {
        painter.run(&op);
    }
    let mut png = Vec::new();
    canvas
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|_| "The selected image could not be captured.".to_owned())?;
    Ok(BrowserAnnotation {
        image_bounds: Some(crop),
        image: Some(BrowserImage {
            data: base64::engine::general_purpose::STANDARD.encode(png),
            mime_type: "image/png".to_owned(),
            width: cw,
            height: ch,
        }),
        ..annotation.clone()
    })
}

/// Parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(…)` and `rgba(…)` (computed theme values).
pub fn parse_css_color(value: &str) -> Option<[u8; 4]> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        let digit = |i: usize, n: usize| u8::from_str_radix(hex.get(i..i + n)?, 16).ok();
        return match hex.len() {
            3 => Some([digit(0, 1)? * 17, digit(1, 1)? * 17, digit(2, 1)? * 17, 255]),
            6 => Some([digit(0, 2)?, digit(2, 2)?, digit(4, 2)?, 255]),
            8 => Some([digit(0, 2)?, digit(2, 2)?, digit(4, 2)?, digit(6, 2)?]),
            _ => None,
        };
    }
    let inner = value.strip_prefix("rgba(").or_else(|| value.strip_prefix("rgb("))?.strip_suffix(')')?;
    let parts: Vec<f64> = inner
        .split([',', ' ', '/'])
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('%').parse::<f64>().ok())
        .collect::<Option<_>>()?;
    let channel = |v: f64| v.clamp(0.0, 255.0).round() as u8;
    match parts.as_slice() {
        [r, g, b] => Some([channel(*r), channel(*g), channel(*b), 255]),
        [r, g, b, a] => Some([channel(*r), channel(*g), channel(*b), channel(a * 255.0)]),
        _ => None,
    }
}

struct Painter<'a> {
    canvas: &'a mut RgbaImage,
    dx: f64,
    dy: f64,
}

impl Painter<'_> {
    fn run(&mut self, op: &AnnotationPaintOp) {
        match op {
            AnnotationPaintOp::Save | AnnotationPaintOp::Restore => {}
            AnnotationPaintOp::Translate { x, y } => {
                self.dx += x;
                self.dy += y;
            }
            AnnotationPaintOp::StrokeRect { x, y, width, height, style, line_width } => {
                let color = parse_css_color(style).unwrap_or([0, 0, 0, 255]);
                let (l, t) = (x + self.dx, y + self.dy);
                let (r, b) = (l + width, t + height);
                for (a, z) in [((l, t), (r, t)), ((r, t), (r, b)), ((r, b), (l, b)), ((l, b), (l, t))] {
                    self.segment(a, z, *line_width / 2.0, color);
                }
            }
            AnnotationPaintOp::StrokePath { points, style, line_width } => {
                let color = parse_css_color(style).unwrap_or([0, 0, 0, 255]);
                let shifted: Vec<(f64, f64)> = points.iter().map(|(x, y)| (x + self.dx, y + self.dy)).collect();
                for pair in shifted.windows(2) {
                    self.segment(pair[0], pair[1], *line_width / 2.0, color);
                }
            }
            AnnotationPaintOp::StrokeText { text, x, y, style, line_width, .. } => {
                let color = parse_css_color(style).unwrap_or([0, 0, 0, 255]);
                self.digits(text, x + self.dx, y + self.dy, line_width / 2.0, color);
            }
            AnnotationPaintOp::FillText { text, x, y, style, .. } => {
                let color = parse_css_color(style).unwrap_or([0, 0, 0, 255]);
                self.digits(text, x + self.dx, y + self.dy, 0.0, color);
            }
        }
    }

    /// A round-capped line of half-width `radius` (`lineCap = lineJoin = "round"`).
    fn segment(&mut self, (ax, ay): (f64, f64), (bx, by): (f64, f64), radius: f64, color: [u8; 4]) {
        let radius = radius.max(0.5);
        let (w, h) = (f64::from(self.canvas.width()), f64::from(self.canvas.height()));
        let x0 = (ax.min(bx) - radius - 1.0).floor().max(0.0);
        let x1 = (ax.max(bx) + radius + 1.0).ceil().min(w);
        let y0 = (ay.min(by) - radius - 1.0).floor().max(0.0);
        let y1 = (ay.max(by) + radius + 1.0).ceil().min(h);
        let (vx, vy) = (bx - ax, by - ay);
        let len2 = vx * vx + vy * vy;
        let mut py = y0;
        while py < y1 {
            let mut px = x0;
            while px < x1 {
                let (cx, cy) = (px + 0.5, py + 0.5);
                let t = if len2 > 0.0 { (((cx - ax) * vx + (cy - ay) * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (qx, qy) = (ax + t * vx - cx, ay + t * vy - cy);
                let distance = (qx * qx + qy * qy).sqrt();
                let coverage = (radius + 0.5 - distance).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.blend(px as u32, py as u32, color, coverage);
                }
                px += 1.0;
            }
            py += 1.0;
        }
    }

    /// `fillText`/`strokeText` of a decimal index at the alphabetic baseline `(x, y)`.
    fn digits(&mut self, text: &str, x: f64, baseline: f64, grow: f64, color: [u8; 4]) {
        // `bold 14px system-ui` digits are ≈10px tall and ≈8px wide: 5×7 cells at 2px, 1px gap.
        const CELL: f64 = 10.0 / 7.0;
        let mut left = x;
        for ch in text.chars() {
            let Some(rows) = ch.to_digit(10).map(|d| DIGITS[d as usize]) else { continue };
            let top = baseline - 7.0 * CELL;
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..5 {
                    if bits & (0b10000 >> col) == 0 {
                        continue;
                    }
                    let cx = left + f64::from(col) * CELL * 1.2;
                    let cy = top + row as f64 * CELL;
                    self.fill_rect(cx - grow, cy - grow, CELL * 1.2 + 2.0 * grow, CELL + 2.0 * grow, color);
                }
            }
            left += 5.0 * CELL * 1.2 + 2.0;
        }
    }

    fn fill_rect(&mut self, x: f64, y: f64, width: f64, height: f64, color: [u8; 4]) {
        let (w, h) = (i64::from(self.canvas.width()), i64::from(self.canvas.height()));
        let x0 = (x.floor() as i64).max(0);
        let x1 = ((x + width).ceil() as i64).min(w);
        let y0 = (y.floor() as i64).max(0);
        let y1 = ((y + height).ceil() as i64).min(h);
        for py in y0..y1 {
            for px in x0..x1 {
                let cover_x = ((px + 1) as f64).min(x + width) - (px as f64).max(x);
                let cover_y = ((py + 1) as f64).min(y + height) - (py as f64).max(y);
                let coverage = (cover_x.clamp(0.0, 1.0)) * (cover_y.clamp(0.0, 1.0));
                if coverage > 0.0 {
                    self.blend(px as u32, py as u32, color, coverage);
                }
            }
        }
    }

    fn blend(&mut self, x: u32, y: u32, [r, g, b, a]: [u8; 4], coverage: f64) {
        let Some(pixel) = self.canvas.get_pixel_mut_checked(x, y) else { return };
        let alpha = f64::from(a) / 255.0 * coverage;
        let Rgba([dr, dg, db, da]) = *pixel;
        let mix = |s: u8, d: u8| (f64::from(s) * alpha + f64::from(d) * (1.0 - alpha)).round() as u8;
        let out_a = (alpha * 255.0 + f64::from(da) * (1.0 - alpha)).round() as u8;
        *pixel = Rgba([mix(r, dr), mix(g, dg), mix(b, db), out_a]);
    }
}

/// Bold 5×7 digit faces, one row per entry, high bit on the left.
const DIGITS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BrowserBounds, BrowserTab};

    fn snapshot(width: u32, height: u32) -> BrowserSnapshot {
        let tab: BrowserTab = serde_json::from_value(serde_json::json!({
            "id": "t", "workspaceId": "w", "profileId": "default", "url": "http://a.test/", "title": "",
            "loading": false, "canGoBack": false, "canGoForward": false, "crashed": false, "audible": false,
            "muted": false, "viewport": { "mode": "responsive", "width": width, "height": height },
            "appearance": "system", "zoom": 1.0, "recording": false, "agentControlling": false, "floating": false,
        }))
        .expect("tab");
        serde_json::from_value(serde_json::json!({ "tab": tab, "text": "", "elements": [], "diagnostics": [] }))
            .expect("snapshot")
    }

    fn white_png(width: u32, height: u32) -> BrowserImage {
        let mut png = Vec::new();
        RgbaImage::from_pixel(width, height, Rgba([255, 255, 255, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("png");
        BrowserImage {
            data: base64::engine::general_purpose::STANDARD.encode(png),
            mime_type: "image/png".to_owned(),
            width,
            height,
        }
    }

    fn annotation(image: Option<BrowserImage>) -> BrowserAnnotation {
        BrowserAnnotation {
            url: "http://a.test/".to_owned(),
            comment: String::new(),
            image,
            image_bounds: None,
            elements: Vec::new(),
            regions: vec![BrowserBounds { x: 10.0, y: 10.0, width: 10.0, height: 5.0 }],
            strokes: Vec::new(),
        }
    }

    const COLORS: fn() -> AnnotationPaintColors =
        || AnnotationPaintColors { foreground: "#000000".to_owned(), background: "rgb(255, 255, 255)".to_owned() };

    #[test]
    fn the_capture_is_the_padded_crop_with_the_region_outlined_and_its_inside_untouched() {
        let out = capture_browser_annotation(&annotation(Some(white_png(40, 30))), &snapshot(40, 30), &COLORS())
            .expect("captured");
        assert_eq!(out.image_bounds, Some(BrowserBounds { x: 2.0, y: 2.0, width: 26.0, height: 21.0 }));
        let image = out.image.expect("image");
        assert_eq!((image.mime_type.as_str(), image.width, image.height), ("image/png", 26, 21));
        let bytes = base64::engine::general_purpose::STANDARD.decode(image.data).expect("base64");
        let painted = image::load_from_memory(&bytes).expect("png").to_rgba8();
        assert_eq!(painted.dimensions(), (26, 21));
        // The region's left edge sits at crop x 8: the 1.5px ink darkens it.
        assert!(painted.get_pixel(8, 10).0[0] < 128, "{:?}", painted.get_pixel(8, 10));
        // Its middle is outside both strokes.
        assert_eq!(painted.get_pixel(13, 10).0, [255, 255, 255, 255]);
    }

    #[test]
    fn without_an_image_the_annotation_is_returned_as_is() {
        let plain = annotation(None);
        assert_eq!(capture_browser_annotation(&plain, &snapshot(40, 30), &COLORS()), Ok(plain));
    }

    #[test]
    fn an_undecodable_image_is_an_error_so_the_caller_keeps_the_annotation_without_one() {
        let broken = BrowserImage {
            data: "bm90IGFuIGltYWdl".to_owned(),
            mime_type: "image/png".to_owned(),
            width: 40,
            height: 30,
        };
        assert!(capture_browser_annotation(&annotation(Some(broken)), &snapshot(40, 30), &COLORS()).is_err());
    }

    #[test]
    fn theme_colors_parse_from_hex_and_rgb_forms() {
        assert_eq!(parse_css_color("#fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_css_color("#10203040"), Some([16, 32, 48, 64]));
        assert_eq!(parse_css_color("rgb(1, 2, 3)"), Some([1, 2, 3, 255]));
        assert_eq!(parse_css_color("rgba(10, 20, 30, 0.5)"), Some([10, 20, 30, 128]));
        assert_eq!(parse_css_color("color(display-p3 1 0 0)"), None);
    }
}
