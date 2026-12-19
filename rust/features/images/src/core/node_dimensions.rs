//! Image node sizes and where a new node lands (`renderer/images/node-dimensions-core.ts`).

use aiden_create_images::run_types::OutputRef;
use aiden_create_images::schema::{
    IMAGE_WORKFLOW_LIMITS, WorkflowNode, WorkflowNodeData, WorkflowNodeDimensions, WorkflowPosition, WorkflowViewport,
};

/// Every image node renders at this width unless its document stores a size.
pub const IMAGE_NODE_WIDTH: f64 = 280.0;

/// What the node frame takes from a media node's image: the side padding (12 + 12), and the title
/// row (36), the gap (8), the small button (28) and the bottom padding (12).
pub const MEDIA_NODE_FRAME_HORIZONTAL: f64 = 24.0;
/// See [`MEDIA_NODE_FRAME_HORIZONTAL`].
pub const MEDIA_NODE_FRAME_VERTICAL: f64 = 36.0 + 8.0 + 28.0 + 12.0;

const MAX_WIDTH: f64 = 1_200.0;

/// `Math.round`: halves go up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// Size a media node so its frame holds the image at its aspect: the node keeps its width (the
/// shared node width by default) and its height is the frame plus the image scaled to fit.
pub fn fit_node_to_media_aspect(
    current: Option<WorkflowNodeDimensions>,
    media_width: f64,
    media_height: f64,
) -> Option<WorkflowNodeDimensions> {
    if !media_width.is_finite() || !media_height.is_finite() || media_width <= 0.0 || media_height <= 0.0 {
        return None;
    }
    let limits = IMAGE_WORKFLOW_LIMITS;
    let width = js_round(current.map_or(IMAGE_NODE_WIDTH, |size| size.width).clamp(limits.min_node_size, MAX_WIDTH));
    let image_height = (width - MEDIA_NODE_FRAME_HORIZONTAL) * (media_height / media_width);
    let height = js_round((MEDIA_NODE_FRAME_VERTICAL + image_height).clamp(limits.min_node_size, limits.max_node_size));
    Some(WorkflowNodeDimensions { width, height })
}

/// Where a new node of `size` goes so it sits at the middle of the visible canvas. `cascade` nudges
/// repeated additions down and right so they do not stack exactly.
pub fn node_position_at_pane_centre(
    viewport: WorkflowViewport,
    pane: (f64, f64),
    size: WorkflowNodeDimensions,
    cascade: usize,
) -> WorkflowPosition {
    let zoom = if viewport.zoom.is_finite() && viewport.zoom > 0.0 { viewport.zoom } else { 1.0 };
    let centre_x = (pane.0 / 2.0 - viewport.x) / zoom;
    let centre_y = (pane.1 / 2.0 - viewport.y) / zoom;
    let offset = (cascade % 6) as f64 * 24.0;
    WorkflowPosition {
        x: js_round(centre_x - size.width / 2.0 + offset),
        y: js_round(centre_y - size.height / 2.0 + offset),
    }
}

/// An Image Input holding an existing image (Use as Input), sized to the image's aspect and centred
/// in the visible canvas.
pub fn image_input_node_for_asset(
    image: &OutputRef,
    id: String,
    viewport: WorkflowViewport,
    pane: (f64, f64),
    cascade: usize,
) -> WorkflowNode {
    let dimensions = fit_node_to_media_aspect(None, f64::from(image.width), f64::from(image.height));
    let size = dimensions.unwrap_or(WorkflowNodeDimensions { width: IMAGE_NODE_WIDTH, height: IMAGE_NODE_WIDTH });
    WorkflowNode {
        id,
        position: node_position_at_pane_centre(viewport, pane, size, cascade),
        title: None,
        dimensions,
        data: WorkflowNodeData::ImageInput { asset_id: Some(image.asset_id.clone()), label: None },
    }
}
