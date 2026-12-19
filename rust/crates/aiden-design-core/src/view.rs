//! A chat's view of its workspace canvas (`renderer/shared/design-canvas/view.ts`).

use aiden_core::utf16_len;
use aiden_json::Value;
use serde::{Deserialize, Serialize};

use crate::schema::{DesignCanvasLimits, DesignPage, DesignViewport};

/// On-screen size of the canvas region in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignViewSize {
    /// Width in CSS pixels.
    pub w: f64,
    /// Height in CSS pixels.
    pub h: f64,
}

/// A chat's view of its workspace canvas: page, viewport, and optional on-screen size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignChatView {
    /// The page on screen.
    pub page_id: String,
    /// Pan/zoom viewport.
    pub viewport: DesignViewport,
    /// Canvas size on screen in CSS pixels, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<DesignViewSize>,
}

/// Where a page is looked at before anyone has moved around it.
pub const DESIGN_FRESH_VIEWPORT: DesignViewport = DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 };

const MAX_PAGE_ID_CHARS: usize = 128;
const MAX_SIZE: f64 = 100_000.0;

/// The page a view shows: its own when that page still exists, else the first page.
pub fn view_page_id<'a>(pages: &'a [DesignPage], wanted: Option<&'a str>) -> &'a str {
    if let Some(id) = wanted
        && pages.iter().any(|p| p.id == id)
    {
        return id;
    }
    pages.first().map_or("", |p| p.id.as_str())
}

/// A viewport, with its coordinates and zoom clamped to the canvas's bounds.
pub fn parse_design_viewport(value: Option<&Value>) -> Option<DesignViewport> {
    let obj = value?.as_object()?;
    let x = finite(obj.get("x"))?;
    let y = finite(obj.get("y"))?;
    let zoom = finite(obj.get("zoom"))?;
    Some(DesignViewport {
        x: x.clamp(-DesignCanvasLimits::MAX_COORD, DesignCanvasLimits::MAX_COORD),
        y: y.clamp(-DesignCanvasLimits::MAX_COORD, DesignCanvasLimits::MAX_COORD),
        zoom: zoom.clamp(DesignCanvasLimits::MIN_ZOOM, DesignCanvasLimits::MAX_ZOOM),
    })
}

/// A chat's view as the renderer reports it; `None` when it names no page or has no usable viewport.
pub fn parse_design_chat_view(value: Option<&Value>) -> Option<DesignChatView> {
    let obj = value?.as_object()?;
    let page_id = obj.get("pageId")?.as_str()?;
    let len = utf16_len(page_id);
    if len == 0 || len > MAX_PAGE_ID_CHARS {
        return None;
    }
    let viewport = parse_design_viewport(obj.get("viewport"))?;
    let size = obj.get("size").and_then(Value::as_object).and_then(|s| {
        let w = finite(s.get("w"))?;
        let h = finite(s.get("h"))?;
        if w > 0.0 && h > 0.0 { Some(DesignViewSize { w: w.min(MAX_SIZE), h: h.min(MAX_SIZE) }) } else { None }
    });
    Some(DesignChatView { page_id: page_id.to_owned(), viewport, size })
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|n| n.is_finite())
}
