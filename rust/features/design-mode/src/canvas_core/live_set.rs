//! Live iframe budget selection (`renderer/design/live-set-core.ts`).
//!
//! At most six frames stay live at once; below 25% zoom or when the canvas is hidden, no frame is
//! live. Entered and selected frames take priority; remaining slots go to the largest visible
//! screen area with a 1.5x stickiness bonus for frames that were previously live and remain at
//! least half on screen.

use std::collections::HashSet;

use aiden_design_core::schema::{DesignFrame, DesignFrameKind};

/// Maximum number of live frames allowed at once (`DESIGN_LIVE_LIMIT`).
pub const DESIGN_LIVE_LIMIT: usize = 6;

/// Minimum zoom factor at which frames may be live (`DESIGN_LIVE_MIN_ZOOM`).
pub const DESIGN_LIVE_MIN_ZOOM: f64 = 0.25;

/// Stickiness multiplier for a previously live frame still at least half in view.
const KEEP_LIVE_BONUS: f64 = 1.5;

/// Canvas viewport transform: `screen = canvas * zoom + (x, y)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveViewport {
    /// Horizontal pan offset in CSS pixels.
    pub x: f64,
    /// Vertical pan offset in CSS pixels.
    pub y: f64,
    /// Zoom factor.
    pub zoom: f64,
}

/// Canvas viewport dimensions in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveViewSize {
    /// Width in CSS pixels.
    pub w: f64,
    /// Height in CSS pixels.
    pub h: f64,
}

/// Input to [`select_live_frames`].
pub struct SelectLiveFramesInput<'a> {
    /// Frames on the current page.
    pub frames: &'a [DesignFrame],
    /// Current viewport pan/zoom.
    pub viewport: LiveViewport,
    /// Current canvas CSS pixel size.
    pub view: LiveViewSize,
    /// Selected frame ids.
    pub selected: &'a HashSet<String>,
    /// Currently entered frame id, if any.
    pub entered: Option<&'a str>,
    /// Frame ids that were live on the previous evaluation.
    pub previous: &'a HashSet<String>,
    /// Whether the canvas region itself is visible (`None` defaults to `true`).
    pub visible: Option<bool>,
}

fn can_be_live(frame: &DesignFrame) -> bool {
    matches!(
        frame.kind,
        DesignFrameKind::File | DesignFrameKind::Artifact | DesignFrameKind::App | DesignFrameKind::Component
    )
}

/// Selects up to [`DESIGN_LIVE_LIMIT`] frame ids that should host live iframes
/// (`selectLiveFrames`).
pub fn select_live_frames(input: SelectLiveFramesInput<'_>) -> HashSet<String> {
    let mut live = HashSet::new();
    if input.visible == Some(false) || input.viewport.zoom.is_nan() || input.viewport.zoom < DESIGN_LIVE_MIN_ZOOM {
        return live;
    }

    let candidates: Vec<&DesignFrame> = input.frames.iter().filter(|f| can_be_live(f)).collect();

    let add = |live: &mut HashSet<String>, id: &str| {
        if live.len() < DESIGN_LIVE_LIMIT {
            live.insert(id.to_owned());
        }
    };

    if let Some(entered) = input.entered
        && candidates.iter().any(|f| f.id == entered)
    {
        add(&mut live, entered);
    }
    for frame in &candidates {
        if input.selected.contains(&frame.id) {
            add(&mut live, &frame.id);
        }
    }

    struct Ranked<'a> {
        id: &'a str,
        score: f64,
        order: usize,
    }

    let mut ranked: Vec<Ranked<'_>> = Vec::new();
    for (order, frame) in candidates.iter().enumerate() {
        if live.contains(&frame.id) {
            continue;
        }
        let left = (frame.x * input.viewport.zoom + input.viewport.x).max(0.0);
        let top = (frame.y * input.viewport.zoom + input.viewport.y).max(0.0);
        let right = ((frame.x + frame.w) * input.viewport.zoom + input.viewport.x).min(input.view.w);
        let bottom = ((frame.y + frame.h) * input.viewport.zoom + input.viewport.y).min(input.view.h);
        let visible_area = (right - left).max(0.0) * (bottom - top).max(0.0);
        if visible_area <= 0.0 {
            continue;
        }
        let full = frame.w * frame.h * input.viewport.zoom * input.viewport.zoom;
        let keeps = input.previous.contains(&frame.id) && visible_area >= full / 2.0;
        let score = if keeps { visible_area * KEEP_LIVE_BONUS } else { visible_area };
        ranked.push(Ranked { id: frame.id.as_str(), score, order });
    }

    ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.order.cmp(&b.order)));
    for entry in ranked {
        add(&mut live, entry.id);
    }
    live
}
