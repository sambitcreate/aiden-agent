//! Annotation painting & cropping helpers (`renderer/lib/browser-annotation-capture.ts`).

use crate::types::{BrowserAnnotation, BrowserBounds, BrowserSnapshot};

/// Paint operations recorded when rendering an annotation overlay onto a 2D canvas context
/// (`paintBrowserAnnotation`).
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationPaintOp {
    /// `context.save()`.
    Save,
    /// `context.restore()`.
    Restore,
    /// `context.translate(dx, dy)`.
    Translate { x: f64, y: f64 },
    /// `context.strokeRect(x, y, w, h)` with stroke style and line width.
    StrokeRect { x: f64, y: f64, width: f64, height: f64, style: String, line_width: f64 },
    /// `context.strokeText(text, x, y)` with stroke style, line width, font.
    StrokeText { text: String, x: f64, y: f64, style: String, line_width: f64, font: String },
    /// `context.fillText(text, x, y)` with fill style, font.
    FillText { text: String, x: f64, y: f64, style: String, font: String },
    /// `context.beginPath(); moveTo; lineTo...; stroke()` with stroke style and line width.
    StrokePath { points: Vec<(f64, f64)>, style: String, line_width: f64 },
}

/// Foreground and background theme colors for painting annotation boxes and strokes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnotationPaintColors {
    /// Primary foreground ink (`--text-primary`).
    pub foreground: String,
    /// Background halo (`--surface-popover`).
    pub background: String,
}

/// Emit the exact 2D canvas paint operations for `annotation` (`paintBrowserAnnotation`).
pub fn paint_browser_annotation(
    annotation: &BrowserAnnotation,
    snapshot: &BrowserSnapshot,
    crop: BrowserBounds,
    colors: &AnnotationPaintColors,
) -> Vec<AnnotationPaintOp> {
    let Some(image) = &annotation.image else {
        return Vec::new();
    };
    let mut ops = Vec::new();
    let scale_x = f64::from(image.width) / f64::from(snapshot.tab.viewport.width);
    let scale_y = f64::from(image.height) / f64::from(snapshot.tab.viewport.height);
    let mut boxes: Vec<BrowserBounds> = annotation
        .elements
        .iter()
        .map(|el| BrowserBounds {
            x: el.bounds.x * scale_x,
            y: el.bounds.y * scale_y,
            width: el.bounds.width * scale_x,
            height: el.bounds.height * scale_y,
        })
        .collect();
    boxes.extend(annotation.regions.iter().copied());

    ops.push(AnnotationPaintOp::Save);
    ops.push(AnnotationPaintOp::Translate { x: -crop.x, y: -crop.y });
    for (index, b) in boxes.iter().enumerate() {
        ops.push(AnnotationPaintOp::StrokeRect {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
            style: colors.background.clone(),
            line_width: 4.0,
        });
        ops.push(AnnotationPaintOp::StrokeRect {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
            style: colors.foreground.clone(),
            line_width: 1.5,
        });
        if index < annotation.elements.len() {
            let label = (index + 1).to_string();
            ops.push(AnnotationPaintOp::StrokeText {
                text: label.clone(),
                x: b.x + 4.0,
                y: b.y + 16.0,
                style: colors.background.clone(),
                line_width: 3.0,
                font: "bold 14px system-ui".to_owned(),
            });
            ops.push(AnnotationPaintOp::FillText {
                text: label,
                x: b.x + 4.0,
                y: b.y + 16.0,
                style: colors.foreground.clone(),
                font: "bold 14px system-ui".to_owned(),
            });
        }
    }
    for stroke in &annotation.strokes {
        if stroke.is_empty() {
            continue;
        }
        let mut pts: Vec<(f64, f64)> = stroke.to_vec();
        if pts.len() == 1 {
            pts.push((pts[0].0 + 0.1, pts[0].1));
        }
        for (color, width) in [(&colors.background, 5.0), (&colors.foreground, 2.0)] {
            ops.push(AnnotationPaintOp::StrokePath { points: pts.clone(), style: color.clone(), line_width: width });
        }
    }
    ops.push(AnnotationPaintOp::Restore);
    ops
}
