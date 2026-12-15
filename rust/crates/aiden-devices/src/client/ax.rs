//! Accessibility tree normalization, orientation remapping, hit-testing, and Android uiautomator parsing.
//! Port of `renderer/lib/device-ax.ts`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub const MAX_AX_NODES: usize = 512;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

/// Flattens an iOS AX tree into normalized [0,1] frames relative to root,
/// skipping full-screen and empty nodes, capping at `MAX_AX_NODES`, and disambiguating duplicate ids.
pub fn flatten_ios_ax_tree(root: &Value, cap: usize) -> Vec<AxNode> {
    let Some(root_frame) = parse_frame(root) else {
        return Vec::new();
    };
    if root_frame.width <= 0.0 || root_frame.height <= 0.0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let limit = cap.min(MAX_AX_NODES);

    fn walk(
        node: &Value,
        root_frame: &AxRect,
        out: &mut Vec<AxNode>,
        seen: &mut HashMap<String, usize>,
        limit: usize,
        depth: usize,
    ) {
        if out.len() >= limit {
            return;
        }
        if depth > 0
            && let Some(f) = parse_frame(node)
            && f.width > 0.0
            && f.height > 0.0
        {
            let nx = ((f.x - root_frame.x) / root_frame.width).clamp(0.0, 1.0);
            let ny = ((f.y - root_frame.y) / root_frame.height).clamp(0.0, 1.0);
            let nw = (f.width / root_frame.width).clamp(0.0, 1.0 - nx);
            let nh = (f.height / root_frame.height).clamp(0.0, 1.0 - ny);
            let is_full_screen = nw >= 0.99 && nh >= 0.99;
            if !is_full_screen && nw > 0.0 && nh > 0.0 {
                let role = node
                    .get("role")
                    .or_else(|| node.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("Element")
                    .to_string();
                let label = node
                    .get("AXLabel")
                    .or_else(|| node.get("label"))
                    .or_else(|| node.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let base_id = node
                    .get("AXUniqueId")
                    .or_else(|| node.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("{role}-{depth}"));
                let count = seen.entry(base_id.clone()).or_insert(0);
                *count += 1;
                let id = if *count == 1 { base_id } else { format!("{base_id}#{}", *count) };
                out.push(AxNode { id, label, role, frame: AxRect { x: nx, y: ny, width: nw, height: nh } });
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                if out.len() >= limit {
                    break;
                }
                walk(child, root_frame, out, seen, limit, depth + 1);
            }
        }
    }

    walk(root, &root_frame, &mut out, &mut seen, limit, 0);
    out
}

fn parse_frame(node: &Value) -> Option<AxRect> {
    let f = node.get("frame")?;
    Some(AxRect {
        x: f.get("x")?.as_f64()?,
        y: f.get("y")?.as_f64()?,
        width: f.get("width")?.as_f64()?,
        height: f.get("height")?.as_f64()?,
    })
}

/// Rotates a normalized rect by clockwise quarter-turns (0, 90, 180, 270).
pub fn rotate_ax_rect(rect: &AxRect, degrees_cw: i32) -> AxRect {
    match degrees_cw.rem_euclid(360) {
        90 => AxRect { x: 1.0 - rect.y - rect.height, y: rect.x, width: rect.height, height: rect.width },
        180 => AxRect {
            x: 1.0 - rect.x - rect.width,
            y: 1.0 - rect.y - rect.height,
            width: rect.width,
            height: rect.height,
        },
        270 => AxRect { x: rect.y, y: 1.0 - rect.x - rect.width, width: rect.height, height: rect.width },
        _ => rect.clone(),
    }
}

/// Hit-tests normalized point `(x, y)` and picks the smallest area element containing it.
pub fn hit_test_ax(nodes: &[AxNode], x: f64, y: f64) -> Option<&AxNode> {
    nodes
        .iter()
        .filter(|n| {
            x >= n.frame.x && x <= n.frame.x + n.frame.width && y >= n.frame.y && y <= n.frame.y + n.frame.height
        })
        .min_by(|a, b| {
            let area_a = a.frame.width * a.frame.height;
            let area_b = b.frame.width * b.frame.height;
            area_a.total_cmp(&area_b)
        })
}

/// Parses Android uiautomator JSON nodes (`bounds: [x1, y1, x2, y2]` or `"[x1,y1][x2,y2]"`)
/// into normalized `AxNode` frames labelled by `text`, `content-desc`, or `resource-id`.
pub fn parse_android_uiautomator_nodes(nodes: &[Value], screen_width: f64, screen_height: f64) -> Vec<AxNode> {
    if screen_width <= 0.0 || screen_height <= 0.0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, n) in nodes.iter().enumerate() {
        let Some(bounds) = n.get("bounds").and_then(parse_android_bounds) else {
            continue;
        };
        let w = (bounds.2 - bounds.0).max(0.0);
        let h = (bounds.3 - bounds.1).max(0.0);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let nw = (w / screen_width).clamp(0.0, 1.0);
        let nh = (h / screen_height).clamp(0.0, 1.0);
        if nw >= 0.99 && nh >= 0.99 {
            continue;
        }
        let label = n
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                n.get("content-desc").or_else(|| n.get("contentDesc")).and_then(Value::as_str).filter(|s| !s.is_empty())
            })
            .or_else(|| {
                n.get("resource-id").or_else(|| n.get("resourceId")).and_then(Value::as_str).filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();
        let role = n.get("class").and_then(Value::as_str).unwrap_or("android.view.View").to_string();
        out.push(AxNode {
            id: format!("android-{idx}"),
            label,
            role,
            frame: AxRect {
                x: (bounds.0 / screen_width).clamp(0.0, 1.0),
                y: (bounds.1 / screen_height).clamp(0.0, 1.0),
                width: nw,
                height: nh,
            },
        });
    }
    out
}

fn parse_android_bounds(v: &Value) -> Option<(f64, f64, f64, f64)> {
    if let Some(s) = v.as_str() {
        let cleaned = s.replace("][", ",").replace(['[', ']'], "");
        let nums: Vec<f64> = cleaned.split(',').filter_map(|p| p.trim().parse::<f64>().ok()).collect();
        if nums.len() == 4 {
            return Some((nums[0], nums[1], nums[2], nums[3]));
        }
    }
    None
}
