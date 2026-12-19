//! Behind the image viewer: stepping, the filmstrip window, fit and actual-size geometry, the
//! details list and the words shown after an image action (`renderer/images/viewer/viewer-core.ts`).

use aiden_create_images::ipc_types::{GalleryItem, ImageActionFailure, ImageActionResponse};
use aiden_create_images::port::ImageModelOption;
use aiden_create_images::run_types::ImageMediaType;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// The next index after a step, clamped to the list: the viewer never wraps around.
pub fn step_index(index: usize, delta: isize, count: usize) -> usize {
    index.saturating_add_signed(delta).min(count.saturating_sub(1))
}

/// "3 of 12": the active image's position, counted from one.
pub fn position_label(index: usize, count: usize) -> String {
    format!("{} of {count}", (index + 1).min(count))
}

/// The slice of a long list the filmstrip renders, at most `size` long and centred on the active
/// image except where the list starts or ends.
pub fn filmstrip_window(index: usize, count: usize, size: usize) -> std::ops::Range<usize> {
    if count <= size {
        return 0..count;
    }
    let start = index.saturating_sub(size / 2).min(count - size);
    start..start + size
}

impl Size {
    fn usable(self) -> bool {
        self.width.is_finite() && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }
}

/// The scale that fits an image inside the stage. Never above 1: a small image is never upscaled.
pub fn fit_scale(natural: Size, stage: Size) -> f64 {
    if !natural.usable() || !stage.usable() {
        return 1.0;
    }
    (stage.width / natural.width).min(stage.height / natural.height).min(1.0)
}

/// Whether 100% shows more than the fitted image, so a click has something to zoom into.
pub fn can_zoom(natural: Size, stage: Size) -> bool {
    fit_scale(natural, stage) < 1.0
}

/// Keeps an actual-size image covering the stage: its centre may move from the stage's centre only
/// as far as the image overhangs that side.
pub fn clamp_pan(offset: Point, natural: Size, stage: Size) -> Point {
    let clamp = |value: f64, image: f64, stage: f64| {
        let limit = ((image - stage) / 2.0).max(0.0);
        if limit == 0.0 { 0.0 } else { value.clamp(-limit, limit) }
    };
    Point { x: clamp(offset.x, natural.width, stage.width), y: clamp(offset.y, natural.height, stage.height) }
}

/// The pan for switching from fit to 100% with the clicked spot staying under the pointer. `point`
/// is the click relative to the stage's centre; at fit the image is centred.
pub fn zoom_anchor_pan(point: Point, natural: Size, stage: Size) -> Point {
    let scale = fit_scale(natural, stage);
    clamp_pan(Point { x: point.x * (1.0 - 1.0 / scale), y: point.y * (1.0 - 1.0 / scale) }, natural, stage)
}

pub fn format_label(media_type: ImageMediaType) -> &'static str {
    match media_type {
        ImageMediaType::Png => "PNG",
        ImageMediaType::Jpeg => "JPEG",
        ImageMediaType::Webp => "WebP",
    }
}

/// The model's and provider's display names from the configured catalog, else the raw ids; `None`
/// when nothing was recorded.
pub fn model_names<'a>(
    provider: &'a str,
    model: &'a str,
    models: &'a [ImageModelOption],
) -> (Option<&'a str>, Option<&'a str>) {
    let recorded = |value: &'a str| (!value.is_empty()).then_some(value);
    let option = models.iter().find(|option| option.provider == provider && option.model == model);
    let provider_option = option.or_else(|| models.iter().find(|option| option.provider == provider));
    (
        option.map(|option| option.label.as_str()).or_else(|| recorded(model)),
        provider_option.map(|option| option.provider_label.as_str()).or_else(|| recorded(provider)),
    )
}

/// What the viewer's Details list shows, leaving out anything that was not recorded.
pub fn detail_rows(
    item: &GalleryItem,
    models: &[ImageModelOption],
    format_time: impl FnOnce(i64) -> String,
) -> Vec<(&'static str, String)> {
    let (model, provider) = model_names(&item.provider, &item.model, models);
    let title = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    [
        ("Model", model.map(str::to_owned)),
        ("Provider", provider.map(str::to_owned)),
        ("Size", (item.width > 0 && item.height > 0).then(|| format!("{} × {}", item.width, item.height))),
        ("Format", Some(format_label(item.media_type).to_owned())),
        ("Created", (item.created_at > 0).then(|| format_time(item.created_at))),
        ("Workflow", title(&item.workflow_title)),
        ("Node", title(&item.node_title)),
    ]
    .into_iter()
    .filter_map(|(label, value)| value.map(|value| (label, value)))
    .collect()
}

/// The file-manager action's name on this platform.
pub fn reveal_label(is_mac: bool) -> &'static str {
    if is_mac { "Show in Finder" } else { "Show in folder" }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageActionOp {
    SaveAs,
    SaveAll,
    Copy,
    Reveal,
    RevealSaved,
    RevealFolder,
    Drag,
    View,
}

/// What to tell the person after an image action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    pub error: bool,
    pub text: String,
    /// What a save wrote, so the toast can offer to show it (also after a partial Save All).
    pub saved_id: Option<String>,
}

impl ImageActionOp {
    fn failed(self) -> &'static str {
        match self {
            Self::SaveAs => "Aiden couldn't save the image.",
            Self::SaveAll => "Aiden couldn't save the images.",
            Self::Copy => "Aiden couldn't copy the image.",
            Self::Reveal => "Aiden couldn't show the image.",
            Self::RevealSaved => "Aiden couldn't show what it saved.",
            Self::RevealFolder => "Aiden couldn't open the folder.",
            Self::Drag => "Aiden couldn't drag the image.",
            Self::View => "Aiden couldn't open the full-size image.",
        }
    }

    fn unsupported(self) -> &'static str {
        match self {
            Self::SaveAs | Self::SaveAll => "Saving images isn't available on this computer.",
            Self::Copy => "Copying images isn't available on this computer.",
            Self::Reveal | Self::RevealSaved | Self::RevealFolder => "Showing files isn't available on this computer.",
            Self::Drag => "Dragging images out isn't available on this computer.",
            Self::View => "The full-size image isn't available on this computer.",
        }
    }
}

/// The words after an image action. A cancelled dialog says nothing, and a successful reveal or drag
/// speaks for itself.
pub fn action_outcome(op: ImageActionOp, response: &ImageActionResponse) -> Option<ActionOutcome> {
    let (error, text, saved_id) = match response {
        ImageActionResponse::Done { count, saved_id, .. } => {
            let text = match op {
                ImageActionOp::SaveAs => "Image saved".to_owned(),
                ImageActionOp::Copy => "Image copied".to_owned(),
                ImageActionOp::SaveAll if *count == Some(1) => "Saved 1 image".to_owned(),
                ImageActionOp::SaveAll => format!("Saved {} images", count.unwrap_or(0)),
                _ => return None,
            };
            (false, text, saved_id)
        }
        ImageActionResponse::Refused { reason, message, saved_id } => {
            let text = match reason {
                ImageActionFailure::Cancelled => return None,
                ImageActionFailure::NotFound => match op {
                    ImageActionOp::RevealSaved => "Aiden no longer knows where that was saved.",
                    ImageActionOp::SaveAll => "These images are no longer available.",
                    _ => "This image is no longer available.",
                },
                ImageActionFailure::Unsupported => op.unsupported(),
                ImageActionFailure::Failed => {
                    message.as_deref().map(str::trim).filter(|message| !message.is_empty()).unwrap_or(op.failed())
                }
            };
            (true, text.to_owned(), saved_id)
        }
    };
    Some(ActionOutcome { error, text, saved_id: saved_id.clone() })
}

/// The same outcome for a call that never got an answer.
pub fn thrown_outcome(op: ImageActionOp) -> ActionOutcome {
    ActionOutcome { error: true, text: op.failed().to_owned(), saved_id: None }
}

/// Whether a prompt is folded to four lines behind "Show full prompt".
pub fn prompt_likely_clamped(prompt: &str) -> bool {
    prompt.split('\n').count() > 4 || prompt.encode_utf16().count() > 220
}
