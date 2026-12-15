//! The device's accessibility tree for the element-frame overlay. Port of
//! `renderer/lib/device-ax.ts`.
//!
//! serve-sim's helper answers with the native nested tree; serve-emu answers with a flattened
//! `uiautomator dump`. Both are normalized to the root frame and, when the tree and the stream
//! disagree about rotation, mapped into the displayed stream.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::display_rotation::DeviceScreenSize;
use crate::client::stream_core::device_hub_url;
use crate::shared::{DeviceOrientationValue, DevicePlatform, DeviceStreamGrant};

/// Normalized 0..1 on both axes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    pub id: String,
    pub label: String,
    pub role: String,
    pub frame: AxRect,
}

/// `DeviceAxTree`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DeviceAxTree {
    pub elements: Vec<AxNode>,
    /// The root application frame's width and height, in the tree's own points.
    pub root: Option<(f64, f64)>,
    pub errors: Vec<String>,
}

impl DeviceAxTree {
    fn failed(error: &str) -> Self {
        Self { errors: vec![error.to_owned()], ..Self::default() }
    }
}

pub const DEVICE_AX_ELEMENT_LIMIT: usize = 500;
const MAX_AX_DEPTH: usize = 64;

fn number_or(value: Option<&Value>, fallback: f64) -> f64 {
    value.and_then(Value::as_f64).filter(|n| n.is_finite()).unwrap_or(fallback)
}

fn text_of<'a>(node: &'a Value, key: &str) -> Option<&'a str> {
    node.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// Flattens serve-sim's nested tree the way its own overlay does: skips nodes with the root's
/// frame (they would tint the whole screen) and caps the count.
pub fn flatten_ios_ax_tree(roots: &[Value]) -> DeviceAxTree {
    let root_frame = roots.first().and_then(|root| root.get("frame")).filter(|frame| frame.is_object());
    let size = |key: &str| number_or(root_frame.and_then(|frame| frame.get(key)), 1.0).max(1.0);
    let screen = (size("width"), size("height"));
    let mut elements = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        visit_ios_node(root, index.to_string(), 0, screen, &mut elements);
    }
    // Ids must be unique for keyed rendering; a repeated AXUniqueId gets its position.
    let mut seen = HashSet::new();
    for (index, element) in elements.iter_mut().enumerate() {
        if !seen.insert(element.id.clone()) {
            element.id = format!("{}#{index}", element.id);
            seen.insert(element.id.clone());
        }
    }
    DeviceAxTree { elements, root: root_frame.map(|_| screen), errors: Vec::new() }
}

fn visit_ios_node(node: &Value, path: String, depth: usize, screen: (f64, f64), elements: &mut Vec<AxNode>) {
    let Some(frame) = node.get("frame").filter(|frame| frame.is_object()) else { return };
    if elements.len() >= DEVICE_AX_ELEMENT_LIMIT || depth > MAX_AX_DEPTH {
        return;
    }
    let (width, height) = (number_or(frame.get("width"), 0.0), number_or(frame.get("height"), 0.0));
    let covers_screen = (width - screen.0).abs() < 0.5 && (height - screen.1).abs() < 0.5;
    if !covers_screen && width > 0.0 && height > 0.0 {
        elements.push(AxNode {
            id: text_of(node, "AXUniqueId").unwrap_or(&path).to_owned(),
            label: text_of(node, "AXLabel").unwrap_or_default().to_owned(),
            role: text_of(node, "type").unwrap_or_default().to_owned(),
            frame: AxRect {
                x: number_or(frame.get("x"), 0.0) / screen.0,
                y: number_or(frame.get("y"), 0.0) / screen.1,
                width: width / screen.0,
                height: height / screen.1,
            },
        });
    }
    for (index, child) in node.get("children").and_then(Value::as_array).into_iter().flatten().enumerate() {
        visit_ios_node(child, format!("{path}.{index}"), depth + 1, screen, elements);
    }
}

/// `left, top, right, bottom` in pixels; `None` for a missing, inverted or empty box.
fn android_bounds(node: &Value) -> Option<[f64; 4]> {
    let bounds = node.get("bounds")?;
    let side = |key: &str| bounds.get(key).and_then(Value::as_f64).filter(|n| n.is_finite());
    let [left, top, right, bottom] = [side("left")?, side("top")?, side("right")?, side("bottom")?];
    (right > left && bottom > top).then_some([left, top, right, bottom])
}

/// Normalizes serve-emu's `/api/accessibility` snapshot. Bounds are pixels in the dump's own
/// rotation; `screen` is that rotated size (when serve-emu could not read it, the furthest bound
/// stands in). The label is the text, then the content description, then the resource id's name.
pub fn flatten_android_ax_snapshot(snapshot: &Value) -> DeviceAxTree {
    let nodes = snapshot.get("nodes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let screen = snapshot.get("screen");
    let mut width = number_or(screen.and_then(|screen| screen.get("width")), 0.0);
    let mut height = number_or(screen.and_then(|screen| screen.get("height")), 0.0);
    if width <= 0.0 || height <= 0.0 {
        for [_, _, right, bottom] in nodes.iter().filter_map(android_bounds) {
            width = width.max(right);
            height = height.max(bottom);
        }
    }
    if width <= 0.0 || height <= 0.0 {
        return DeviceAxTree::default();
    }
    let elements = nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| Some((index, node, android_bounds(node)?)))
        .filter(|(_, _, [left, top, right, bottom])| {
            !(*left <= 0.0 && *top <= 0.0 && *right >= width && *bottom >= height)
        })
        .take(DEVICE_AX_ELEMENT_LIMIT)
        .map(|(index, node, [left, top, right, bottom])| {
            let resource = text_of(node, "resourceId").unwrap_or_default();
            let resource = resource.split_once('/').map_or(resource, |(_, name)| name);
            let label = text_of(node, "text").or_else(|| text_of(node, "contentDescription")).unwrap_or(resource);
            let class = text_of(node, "className").unwrap_or_default();
            let (x, y) = (left.max(0.0) / width, top.max(0.0) / height);
            AxNode {
                id: text_of(node, "id").map_or_else(|| index.to_string(), str::to_owned),
                label: label.chars().take(512).collect(),
                role: class.rsplit('.').next().unwrap_or_default().to_owned(),
                frame: AxRect { x, y, width: (right / width).min(1.0) - x, height: (bottom / height).min(1.0) - y },
            }
        })
        .collect();
    DeviceAxTree { elements, root: Some((width, height)), errors: Vec::new() }
}

/// Maps a tree-normalized rect into the displayed stream.
///
/// Current serve-sim sends a rotated framebuffer and the tree in the same interface space, so
/// nothing moves. When the stream stays portrait-shaped while the device is turned, interface
/// frames are turned into the raw framebuffer; a tree that reports portrait frames for a landscape
/// device is turned the other way.
pub fn ax_rect_to_display(rect: AxRect, root: Option<(f64, f64)>, screen: Option<&DeviceScreenSize>) -> AxRect {
    use DeviceOrientationValue::{LandscapeLeft, LandscapeRight, Portrait, PortraitUpsideDown};
    let Some(screen) = screen.filter(|screen| screen.orientation != Portrait) else { return rect };
    let landscape = matches!(screen.orientation, LandscapeLeft | LandscapeRight);
    let display_raw = screen.width <= screen.height;
    // Upside down cannot be told apart by shape; the tree is taken to be in interface space.
    let tree_raw = landscape && root.is_some_and(|(width, height)| width <= height);
    if display_raw == tree_raw {
        return rect;
    }
    let left = (screen.orientation == LandscapeLeft) == display_raw;
    let map = |x: f64, y: f64| match screen.orientation {
        PortraitUpsideDown if display_raw => (1.0 - x, 1.0 - y),
        LandscapeLeft | LandscapeRight if left => (y, 1.0 - x),
        LandscapeLeft | LandscapeRight => (1.0 - y, x),
        _ => (x, y),
    };
    let (a, b) = (map(rect.x, rect.y), map(rect.x + rect.width, rect.y + rect.height));
    AxRect { x: a.0.min(b.0), y: a.1.min(b.1), width: (b.0 - a.0).abs(), height: (b.1 - a.1).abs() }
}

/// The smallest element under a displayed point, which is the one a tap there most likely hits.
/// `display` maps each element's own frame into the displayed screen.
pub fn hit_test_ax(nodes: &[AxNode], point: (f64, f64), display: impl Fn(AxRect) -> AxRect) -> Option<&AxNode> {
    let mut best: Option<(&AxNode, f64)> = None;
    for node in nodes {
        let frame = display(node.frame);
        let inside = (frame.x..=frame.x + frame.width).contains(&point.0)
            && (frame.y..=frame.y + frame.height).contains(&point.1);
        let area = frame.width * frame.height;
        if inside && best.is_none_or(|(_, smallest)| area < smallest) {
            best = Some((node, area));
        }
    }
    best.map(|(node, _)| node)
}

/// The hub path that answers with a device's tree.
pub fn device_ax_path(platform: DevicePlatform, device_id: &str) -> String {
    if platform == DevicePlatform::Android {
        let device: String = url::form_urlencoded::byte_serialize(device_id.as_bytes()).collect();
        format!("/vendor/serve-emu/api/accessibility?device={device}")
    } else {
        format!("/vendor/serve-sim/helper/{}/ax", crate::client::tabs::encode_component(device_id))
    }
}

/// The same path through the token proxy.
pub fn device_ax_url(grant: &DeviceStreamGrant, host_id: &str, platform: DevicePlatform, device_id: &str) -> String {
    device_hub_url(grant, &device_ax_path(platform, device_id), host_id, false)
}

/// The grant expired; the caller should mint a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The simulator grant expired.")]
pub struct DeviceAxUnauthorizedError;

/// Reads a tree response. A helper error is reported in the tree, not returned as an error.
pub fn read_device_ax_response(
    platform: DevicePlatform,
    status: u16,
    body: &str,
) -> Result<DeviceAxTree, DeviceAxUnauthorizedError> {
    if status == 401 {
        return Err(DeviceAxUnauthorizedError);
    }
    let Ok(payload) = serde_json::from_str::<Value>(body) else {
        return Ok(DeviceAxTree::failed("The accessibility tree could not be read."));
    };
    let unavailable = |key: &str| {
        let reported = payload.get(key).and_then(Value::as_str);
        DeviceAxTree::failed(reported.unwrap_or("The accessibility tree is unavailable."))
    };
    if platform == DevicePlatform::Android {
        // serve-emu answers `{ ok: false, error }` when `uiautomator dump` fails.
        if payload.get("ok") != Some(&Value::Bool(true)) {
            return Ok(unavailable("error"));
        }
        return Ok(flatten_android_ax_snapshot(&payload));
    }
    Ok(match payload.as_array() {
        Some(roots) => flatten_ios_ax_tree(roots),
        None => unavailable("message"),
    })
}
