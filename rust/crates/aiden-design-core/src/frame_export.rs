//! Export formats, safe download names, and PDF layout for design frames
//! (`renderer/shared/design-canvas/frame-export.ts`).

use serde::{Deserialize, Serialize};

use crate::schema::{DesignFrame, DesignFrameKind, DesignPaper, DesignPrintMode, is_design_printable};
use crate::unicode_prefix::{js_round, js_round_i64, slice_utf16_floor};

/// Formats a design frame can be exported as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignExportFormat {
    /// Raster PNG screenshot.
    Png,
    /// PDF document.
    Pdf,
    /// Original source file.
    Source,
}

impl DesignExportFormat {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Pdf => "pdf",
            Self::Source => "source",
        }
    }
}

/// All export formats in canonical order (`DESIGN_EXPORT_FORMATS`).
pub const DESIGN_EXPORT_FORMATS: [DesignExportFormat; 3] =
    [DesignExportFormat::Png, DesignExportFormat::Pdf, DesignExportFormat::Source];

/// Maximum height of a PNG export in page CSS pixels.
pub const DESIGN_EXPORT_MAX_HEIGHT: i64 = 8000;

/// Scale factor for PNG exports.
pub const DESIGN_EXPORT_PNG_SCALE: i64 = 2;

/// PDF margin on every side, in inches.
pub const DESIGN_PDF_MARGIN_IN: f64 = 0.4;

/// Formats offered for a frame kind, in Download menu order.
pub fn design_export_formats(kind: DesignFrameKind) -> &'static [DesignExportFormat] {
    if is_design_printable(kind) {
        return &[DesignExportFormat::Png, DesignExportFormat::Pdf, DesignExportFormat::Source];
    }
    if matches!(kind, DesignFrameKind::App | DesignFrameKind::Component) {
        return &[DesignExportFormat::Png, DesignExportFormat::Pdf];
    }
    if kind == DesignFrameKind::Image {
        return &[DesignExportFormat::Source];
    }
    &[]
}

/// Width a frame's page is laid out at when exported.
pub fn design_export_width(frame: &DesignFrame) -> i64 {
    if frame.kind == DesignFrameKind::File {
        return frame.design_width.map(i64::from).unwrap_or(1280);
    }
    if matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component)
        && let Some(vp) = frame.viewport
    {
        return vp.width;
    }
    js_round_i64(frame.w).clamp(320, 1440)
}

fn strip_short_extension(title: &str) -> &str {
    if let Some((head, ext)) = title.rsplit_once('.')
        && (1..=5).contains(&ext.len())
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return head;
    }
    title
}

/// Suggested filename for a frame export: original filename for `source` with a path, otherwise a
/// disk-safe stem from `title`.
pub fn design_export_file_name(title: &str, path: Option<&str>, format: DesignExportFormat) -> String {
    if format == DesignExportFormat::Source
        && let Some(p) = path
        && !p.is_empty()
    {
        return match p.rsplit_once('/') {
            Some((_, tail)) => tail.to_owned(),
            None => p.to_owned(),
        };
    }

    let without_ext = strip_short_extension(title);
    // Replace runs outside `[\p{L}\p{N}._ -]` with `-`, then collapse whitespace/hyphen runs to `-`.
    let mut collapsed = String::with_capacity(without_ext.len());
    let mut prev_dash = false;
    for ch in without_ext.chars() {
        let keep = ch.is_alphanumeric() || matches!(ch, '.' | '_');
        if keep {
            collapsed.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            collapsed.push('-');
            prev_dash = true;
        }
    }
    let trimmed = collapsed.trim_matches(['-', '.']);
    let clipped = slice_utf16_floor(trimmed, 80);
    let stem = if clipped.is_empty() { "design" } else { clipped };
    match format {
        DesignExportFormat::Source => format!("{stem}.html"),
        DesignExportFormat::Png => format!("{stem}.png"),
        DesignExportFormat::Pdf => format!("{stem}.pdf"),
    }
}

/// Electron `pageSize` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesignPdfPageSize {
    /// US Letter.
    Letter,
    /// ISO A4.
    A4,
}

/// Computed PDF layout parameters (`DesignPdfLayout`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignPdfLayout {
    /// Paper size enum.
    pub paper: DesignPaper,
    /// Electron `pageSize` name (`"Letter"` or `"A4"`).
    pub page_size: DesignPdfPageSize,
    /// Page margin in inches (`0.4`).
    pub margin_inches: f64,
    /// Scale factor (`1.0` for flow, `0.1..=2.0` for fixed).
    pub scale: f64,
}

/// Compute PDF layout for flow or fixed print mode.
pub fn design_pdf_layout(
    paper: Option<DesignPaper>,
    print_mode: Option<DesignPrintMode>,
    width: f64,
) -> DesignPdfLayout {
    let paper = paper.unwrap_or(DesignPaper::Letter);
    let paper_width_in = match paper {
        DesignPaper::Letter => 8.5,
        DesignPaper::A4 => 8.27,
    };
    let printable = (paper_width_in - DESIGN_PDF_MARGIN_IN * 2.0) * 96.0;
    let fixed = print_mode == Some(DesignPrintMode::Fixed) && width > 0.0;
    let scale = if fixed { (js_round((printable / width) * 1000.0) / 1000.0).clamp(0.1, 2.0) } else { 1.0 };
    let page_size = match paper {
        DesignPaper::A4 => DesignPdfPageSize::A4,
        DesignPaper::Letter => DesignPdfPageSize::Letter,
    };
    DesignPdfLayout { paper, page_size, margin_inches: DESIGN_PDF_MARGIN_IN, scale }
}
