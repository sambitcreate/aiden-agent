//! `renderer/lib/environment-panel-layout.ts`: how wide the Environment, Bot and Quick View
//! surfaces are, when they sit beside the chat and when they float over it. The design canvas
//! split of the same TS file lives in `aiden_feature_design_mode::panels::layout`.

/// Preferred Review/Files width when there is room for side-by-side.
pub const DEFAULT_PANEL_WIDTH: f64 = 560.0;
/// Narrowest useful Environment surface.
pub const MIN_PANEL_WIDTH: f64 = 480.0;
/// Widest Environment surface.
pub const MAX_PANEL_WIDTH: f64 = 720.0;
/// Conversation column that must stay usable beside an inline surface.
pub const MIN_CONVERSATION_WIDTH: f64 = 560.0;
/// The uncovered strip a floating surface leaves.
pub const PANEL_EDGE_GUTTER: f64 = 44.0;
/// Quick View's width, and the least it may have beside the tools.
pub const QUICK_VIEW_WIDTH: f64 = 380.0;
pub const QUICK_VIEW_MIN_WIDTH: f64 = 300.0;
/// Gap between surfaces.
pub const SURFACE_GAP: f64 = 12.0;
/// Below this width the chat column stops making room and Quick View floats over it.
pub const MIN_DOCKED_CHAT_COLUMN_WIDTH: f64 = 560.0;
/// Side-by-side needs at least this much container width.
pub const INLINE_MIN_CONTAINER_WIDTH: f64 = MIN_PANEL_WIDTH + MIN_CONVERSATION_WIDTH;

/// `PanelWidthBounds`: a side surface's own width range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelWidthBounds {
    pub min: f64,
    pub max: f64,
    pub default: f64,
}

/// The workspace Environment panel's range.
pub const ENVIRONMENT_PANEL_WIDTH_BOUNDS: PanelWidthBounds =
    PanelWidthBounds { min: MIN_PANEL_WIDTH, max: MAX_PANEL_WIDTH, default: DEFAULT_PANEL_WIDTH };
/// The Bot panel holds lists and a plain text viewer, so it may be narrower.
pub const BOT_PANEL_WIDTH_BOUNDS: PanelWidthBounds =
    PanelWidthBounds { min: 400.0, max: MAX_PANEL_WIDTH, default: 440.0 };

/// What is left beside the gutter, or `fallback` when nothing is.
fn available_or(container_width: f64, fallback: f64) -> f64 {
    let available = (container_width - PANEL_EDGE_GUTTER).max(0.0);
    if available > 0.0 { available } else { fallback }
}

/// `clampEnvironmentPanelWidth`.
#[must_use]
pub fn clamp_environment_panel_width(value: f64, container_width: f64, bounds: PanelWidthBounds) -> f64 {
    let maximum = bounds.max.min(available_or(container_width, bounds.max));
    let minimum = bounds.min.min(maximum);
    maximum.min(minimum.max(value))
}

/// The rendered panel: its width, and whether it sits beside the chat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnvironmentPanelLayout {
    pub width: f64,
    pub inline: bool,
}

/// `resolveEnvironmentPanelLayout`: shrinks the saved width down to the minimum before it floats.
#[must_use]
pub fn resolve_environment_panel_layout(
    preferred_width: f64,
    container_width: f64,
    bounds: PanelWidthBounds,
) -> EnvironmentPanelLayout {
    let min_panel = bounds.min.min(available_or(container_width, bounds.min));
    let preferred = clamp_environment_panel_width(preferred_width, container_width, bounds);
    if container_width - min_panel < MIN_CONVERSATION_WIDTH {
        return EnvironmentPanelLayout { width: preferred, inline: false };
    }
    EnvironmentPanelLayout { width: preferred.min(container_width - MIN_CONVERSATION_WIDTH), inline: true }
}

/// `resolveEnvironmentPanelResizeBounds`: the `(min, max)` the divider can really reach.
#[must_use]
pub fn resolve_environment_panel_resize_bounds(
    container_width: f64,
    inline: bool,
    bounds: PanelWidthBounds,
) -> (f64, f64) {
    let available = container_width - if inline { MIN_CONVERSATION_WIDTH } else { PANEL_EDGE_GUTTER };
    let max = bounds.max.min(available).max(0.0);
    (bounds.min.min(max), max)
}

/// Where Quick View goes (`QuickViewLayout` in the TS file).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuickViewPlacement {
    pub width: f64,
    pub right: f64,
    pub alongside_tools: bool,
}

/// `resolveQuickViewLayout`: beside the tools when both fit; otherwise the two share the right edge
/// and the front surface decides which one shows.
#[must_use]
pub fn resolve_quick_view_layout(
    container_width: f64,
    tools_open: bool,
    tools_width: f64,
    tools_inline: bool,
) -> QuickViewPlacement {
    if tools_open {
        let right = tools_width + if tools_inline { SURFACE_GAP } else { SURFACE_GAP * 2.0 };
        let available = container_width - right - 12.0;
        if available >= QUICK_VIEW_MIN_WIDTH {
            return QuickViewPlacement { width: QUICK_VIEW_WIDTH.min(available), right, alongside_tools: true };
        }
    }
    let detached = QUICK_VIEW_WIDTH.min(container_width - 24.0).max(0.0);
    QuickViewPlacement { width: detached, right: 12.0, alongside_tools: false }
}

/// The input of [`resolve_chat_card_inset`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatCardInset {
    pub chat_width: f64,
    pub max_column_width: f64,
    /// From the chat area's right edge to the card's left edge.
    pub card_inset: f64,
    /// The column's own inner padding, which the card may cover.
    pub content_gutter: f64,
    pub gap: f64,
    pub min_column_width: f64,
}

/// `resolveChatCardInset`: how much the centered chat column yields so Quick View docks beside it,
/// or 0 when it already clears the card, or when docking would crush the chat.
#[must_use]
pub fn resolve_chat_card_inset(input: ChatCardInset) -> f64 {
    let ChatCardInset { chat_width, max_column_width, card_inset, content_gutter, gap, min_column_width } = input;
    if chat_width <= 0.0 || card_inset <= 0.0 {
        return 0.0;
    }
    // The furthest right the column may reach while its content clears the card.
    let limit = chat_width - card_inset - gap + content_gutter;
    let centered_right = f64::midpoint(chat_width, max_column_width.min(chat_width));
    if centered_right <= limit {
        return 0.0;
    }
    let inset = (chat_width + max_column_width - 2.0 * limit).min(chat_width - limit).max(0.0);
    let column = max_column_width.min(chat_width - inset);
    if column < min_column_width { 0.0 } else { inset.ceil() }
}

/// `storedWorkbenchWidth`: a saved width, or the default when it is missing, unparsable or outside
/// the saved range.
#[must_use]
pub fn stored_workbench_width(stored: Option<&str>, bounds: PanelWidthBounds) -> f64 {
    stored
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|width| (bounds.min..=bounds.max).contains(width))
        .unwrap_or(bounds.default)
}
