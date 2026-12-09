//! Visual destination routing rule (`main/services/visual-routing.ts`).

/// Design canvas availability for visual routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DesignCanvasState {
    /// Canvas tools are active.
    On,
    /// `design_mode` can ask to open it.
    Offered,
    /// Not available.
    #[default]
    Off,
}

/// Which destinations the turn has tools for.
#[derive(Debug, Clone, Copy, Default)]
pub struct VisualDestinations {
    /// `render_ui` or `render_artifact`.
    pub inline: bool,
    /// `workspace_artifact`.
    pub workspace_artifact: bool,
    /// Design canvas state.
    pub design_canvas: DesignCanvasState,
    /// `generate_image` and siblings.
    pub images: bool,
}

const INLINE: &str = "an answer to this message goes in your reply as an inline visual";
const ARTIFACT: &str = "a page the person will come back to (a dashboard they check daily, a status board, a checklist) is a workspace artifact (workspace_artifact)";
const ARTIFACT_IN_DESIGN_MODE: &str = "a page the person will come back to (a dashboard they check daily, a status board, a checklist) is a workspace artifact (workspace_artifact), even in design mode";
const CANVAS_ON: &str = "screens, pages and directions to design and iterate on go on the design canvas as live app routes or component cards";
const CANVAS_OFFERED: &str = "screens, pages and directions to design and iterate on go on the design canvas: call design_mode to ask to open it";
const IMAGES: &str = "a picture, photo or illustration comes from the image tools (generate_image), not from HTML";

/// `visualRoutingRule`.
pub fn visual_routing_rule(destinations: VisualDestinations) -> String {
    let mut parts = Vec::new();
    if destinations.inline {
        parts.push(INLINE);
    }
    if destinations.workspace_artifact {
        parts.push(if destinations.design_canvas == DesignCanvasState::Off {
            ARTIFACT
        } else {
            ARTIFACT_IN_DESIGN_MODE
        });
    }
    match destinations.design_canvas {
        DesignCanvasState::On => parts.push(CANVAS_ON),
        DesignCanvasState::Offered => parts.push(CANVAS_OFFERED),
        DesignCanvasState::Off => {}
    }
    if destinations.images {
        parts.push(IMAGES);
    }
    if parts.len() < 2 {
        return String::new();
    }
    format!("Where a visual goes: {}.", parts.join("; "))
}
