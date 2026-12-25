//! Turns one approved action into the single driver call it makes (`buildDriverCall`), pure apart
//! from validation: numbers resolve to the latest capture's tokens, pixels are checked against its
//! screenshot, and every argument must be one the pinned closed schema declares.

use std::collections::BTreeMap;

use aiden_json::{Object, Value};

use super::ComputerUseApprovalElement;
use crate::contract::{CUA_DRIVER_TYPED_TARGET_TOOLS, CuaDriverToolInfo};
use crate::safety::{ComputerUseSafetyError, parse_computer_use_key_chord};
use crate::state_machine::{ElementRecord, TargetSnapshot};

#[derive(Debug)]
pub(super) struct DriverCall {
    pub(super) tool: String,
    pub(super) args: Object,
}

fn element_at(target: &TargetSnapshot, coord: [f64; 2]) -> Option<&ElementRecord> {
    let [x, y] = coord;
    let mut best: Option<&ElementRecord> = None;
    let mut best_area = f64::INFINITY;
    for el in target.view.iter().flat_map(|view| view.elements.values()) {
        let Some(frame) = el.screenshot_frame else {
            continue;
        };
        if x < frame.x || y < frame.y || x >= frame.x + frame.width || y >= frame.y + frame.height {
            continue;
        }
        let area = frame.width * frame.height;
        if area < best_area {
            best = Some(el);
            best_area = area;
        }
    }
    best
}

pub(super) fn acted_element(args: &Object, target: &TargetSnapshot) -> Option<ComputerUseApprovalElement> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    let rec = if action == "drag" {
        if let Some(idx) = args.get("from_element").and_then(Value::as_f64).map(|n| n as u64) {
            target.element(idx)
        } else if let Some(coord) = read_coord(args.get("from_coordinate")) {
            element_at(target, coord)
        } else {
            None
        }
    } else if let Some(idx) = args.get("element").and_then(Value::as_f64).map(|n| n as u64) {
        target.element(idx)
    } else if let Some(coord) = read_coord(args.get("coordinate")) {
        element_at(target, coord)
    } else {
        None
    }?;
    if rec.role.is_none() && rec.label.is_none() {
        return None;
    }
    Some(ComputerUseApprovalElement { role: rec.role.clone(), label: rec.label.clone() })
}

pub(super) fn driver_predicate(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    if let Some(win) = obj.get("window") {
        let mut out = Object::new();
        out.insert("window", win.clone());
        return Value::Object(out);
    }
    let mut selector = Object::new();
    let mut el_out = Object::new();
    if let Some(el) = obj.get("element").and_then(Value::as_object) {
        if let Some(role) = el.get("role") {
            selector.insert("role", role.clone());
        }
        if let Some(label) = el.get("label_contains") {
            selector.insert("label_contains", label.clone());
        }
        el_out.insert("selector", Value::Object(selector));
        el_out.insert("exists", Value::Bool(true));
        for (k, v) in el.iter() {
            if k != "role" && k != "label_contains" {
                el_out.insert(k.as_str(), v.clone());
            }
        }
    }
    let mut out = Object::new();
    out.insert("element", Value::Object(el_out));
    Value::Object(out)
}

/// Whether the tool's pinned schema declares `key` (`schemaAcceptsProperty`).
pub(super) fn schema_accepts_property(tool: Option<&CuaDriverToolInfo>, key: &str) -> bool {
    tool.and_then(|t| t.input_schema.as_ref())
        .and_then(Value::as_object)
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object)
        .is_some_and(|properties| properties.contains_key(key))
}

/// The pinned schemas are closed, so an undeclared argument is refused here, before approval or
/// dispatch.
pub(super) fn assert_schema_accepts(
    tool: Option<&CuaDriverToolInfo>,
    name: &str,
    args: &Object,
) -> Result<(), ComputerUseSafetyError> {
    for (key, _) in args.iter() {
        if !schema_accepts_property(tool, key) {
            return Err(ComputerUseSafetyError::new(
                "unsupported_arguments",
                format!("The pinned cua-driver {name} schema does not accept {key}."),
            ));
        }
    }
    Ok(())
}

fn read_coord(value: Option<&Value>) -> Option<[f64; 2]> {
    let arr = value?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?])
}

fn require_captured_element(target: &TargetSnapshot, index: u64) -> Result<&ElementRecord, ComputerUseSafetyError> {
    target.element(index).ok_or_else(|| {
        ComputerUseSafetyError::new(
            "stale_element",
            format!("Element {index} is not present in the latest capture. Capture again before acting."),
        )
    })
}

fn element_args(
    catalog: Option<&BTreeMap<String, CuaDriverToolInfo>>,
    tool: &str,
    target: &TargetSnapshot,
    index: u64,
) -> Result<Object, ComputerUseSafetyError> {
    let element = require_captured_element(target, index)?;
    if let Some(cat) = catalog
        && !cat.get(tool).is_some_and(|t| t.capabilities.contains("accessibility.element_tokens"))
    {
        return Err(ComputerUseSafetyError::new(
            "element_unsupported",
            format!("The pinned cua-driver {tool} tool does not accept element tokens. Use pixel coordinates instead."),
        ));
    }
    let Some(token) = &element.token else {
        return Err(ComputerUseSafetyError::new(
            "stale_element",
            format!(
                "Element {index} has no element token in the latest capture. Capture the window again before acting on it."
            ),
        ));
    };
    let mut out = Object::new();
    out.insert("element_token", Value::from(token.as_str()));
    Ok(out)
}

fn point_args(target: &TargetSnapshot, coord: [f64; 2]) -> Result<(f64, f64), ComputerUseSafetyError> {
    let Some(screenshot) = target.screenshot() else {
        return Err(ComputerUseSafetyError::new(
            "snapshot_required",
            "Pixel coordinates require a fresh screenshot of this exact window.",
        ));
    };
    if coord[0] >= f64::from(screenshot.width) || coord[1] >= f64::from(screenshot.height) {
        return Err(ComputerUseSafetyError::new(
            "coordinate_out_of_bounds",
            "The coordinate falls outside the latest captured window.",
        ));
    }
    Ok((coord[0], coord[1]))
}

fn element_screenshot_center(target: &TargetSnapshot, index: u64) -> Result<[f64; 2], ComputerUseSafetyError> {
    let el = require_captured_element(target, index)?;
    let (Some(frame), Some(screenshot)) = (el.screenshot_frame, target.screenshot()) else {
        return Err(ComputerUseSafetyError::new(
            "drag_frame_unavailable",
            format!(
                "Element {index} has no screenshot frame in the latest capture. Capture with a screenshot, or drag by pixel coordinates."
            ),
        ));
    };
    let cx = frame.x + frame.width / 2.0;
    let cy = frame.y + frame.height / 2.0;
    if cx < 0.0 || cy < 0.0 || cx >= f64::from(screenshot.width) || cy >= f64::from(screenshot.height) {
        return Err(ComputerUseSafetyError::new(
            "drag_frame_unavailable",
            format!(
                "Element {index} lies outside the captured window. Scroll it into view and capture again, or drag by pixel coordinates."
            ),
        ));
    }
    Ok([cx, cy])
}

pub(super) fn build_driver_call(
    args: &Object,
    target: &TargetSnapshot,
    catalog: Option<&BTreeMap<String, CuaDriverToolInfo>>,
) -> Result<DriverCall, ComputerUseSafetyError> {
    let window_args = |name: &str| -> Object {
        let mut obj = Object::new();
        if CUA_DRIVER_TYPED_TARGET_TOOLS.contains(&name) {
            let mut t = Object::new();
            t.insert("kind", Value::from("window"));
            t.insert("pid", Value::from(target.window.pid as f64));
            t.insert("window_id", Value::from(target.window.window_id as f64));
            obj.insert("target", Value::Object(t));
        } else {
            obj.insert("pid", Value::from(target.window.pid as f64));
            obj.insert("window_id", Value::from(target.window.window_id as f64));
        }
        obj
    };
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    let (tool, mut driver_args) = match action {
        "click" | "double_click" | "right_click" | "middle_click" => {
            let tool = match action {
                "double_click" => "double_click",
                "right_click" => "right_click",
                _ => "click",
            };
            let mut d = window_args(tool);
            if let Some(idx) = args.get("element").and_then(Value::as_f64).map(|n| n as u64) {
                for (k, v) in element_args(catalog, tool, target, idx)?.iter() {
                    d.insert(k.as_str(), v.clone());
                }
            } else if let Some(coord) = read_coord(args.get("coordinate")) {
                let (x, y) = point_args(target, coord)?;
                d.insert("x", Value::from(x));
                d.insert("y", Value::from(y));
            }
            if tool == "click" {
                let btn = args.get("button").and_then(Value::as_str).unwrap_or("left");
                d.insert("button", Value::from(btn));
            }
            if let Some(mods) = args.get("modifiers").and_then(Value::as_array)
                && !mods.is_empty()
            {
                d.insert("modifier", Value::Array(mods.clone()));
            }
            (tool, d)
        }
        "drag" => {
            let tool = "drag";
            let from = if let Some(idx) = args.get("from_element").and_then(Value::as_f64).map(|n| n as u64) {
                Some(element_screenshot_center(target, idx)?)
            } else {
                read_coord(args.get("from_coordinate"))
            };
            let to = if let Some(idx) = args.get("to_element").and_then(Value::as_f64).map(|n| n as u64) {
                Some(element_screenshot_center(target, idx)?)
            } else {
                read_coord(args.get("to_coordinate"))
            };
            let (Some(from), Some(to)) = (from, to) else {
                return Err(ComputerUseSafetyError::new("invalid_drag", "drag requires a source and a target."));
            };
            let (fx, fy) = point_args(target, from)?;
            let (tx, ty) = point_args(target, to)?;
            let mut d = window_args(tool);
            d.insert("from_x", Value::from(fx));
            d.insert("from_y", Value::from(fy));
            d.insert("to_x", Value::from(tx));
            d.insert("to_y", Value::from(ty));
            d.insert("button", Value::from(args.get("button").and_then(Value::as_str).unwrap_or("left")));
            if let Some(mods) = args.get("modifiers").and_then(Value::as_array)
                && !mods.is_empty()
            {
                d.insert("modifier", Value::Array(mods.clone()));
            }
            (tool, d)
        }
        "scroll" => {
            let tool = "scroll";
            let mut d = window_args(tool);
            if let Some(dir) = args.get("direction") {
                d.insert("direction", dir.clone());
            }
            d.insert("amount", args.get("amount").cloned().unwrap_or_else(|| Value::from(3)));
            if let Some(idx) = args.get("element").and_then(Value::as_f64).map(|n| n as u64) {
                for (k, v) in element_args(catalog, tool, target, idx)?.iter() {
                    d.insert(k.as_str(), v.clone());
                }
            } else if let Some(coord) = read_coord(args.get("coordinate")) {
                let (x, y) = point_args(target, coord)?;
                d.insert("x", Value::from(x));
                d.insert("y", Value::from(y));
            }
            (tool, d)
        }
        "type" => {
            let tool = "type_text";
            let mut d = window_args(tool);
            if let Some(text) = args.get("text") {
                d.insert("text", text.clone());
            }
            // The driver must not read the text as key names or markup.
            if schema_accepts_property(catalog.and_then(|c| c.get(tool)), "literal") {
                d.insert("literal", Value::Bool(true));
            }
            (tool, d)
        }
        "key" => {
            let chord = parse_computer_use_key_chord(args.get("keys"))?;
            let tool = if chord.modifiers.is_empty() { "press_key" } else { "hotkey" };
            let mut d = window_args(tool);
            if tool == "hotkey" {
                let mut keys: Vec<Value> = chord.modifiers.into_iter().map(Value::from).collect();
                keys.push(Value::from(chord.key));
                d.insert("keys", Value::Array(keys));
            } else {
                d.insert("key", Value::from(chord.key));
            }
            (tool, d)
        }
        "set_value" => {
            let tool = "set_value";
            let mut d = window_args(tool);
            let idx = args.get("element").and_then(Value::as_f64).map(|n| n as u64).unwrap_or(0);
            for (k, v) in element_args(catalog, tool, target, idx)?.iter() {
                d.insert(k.as_str(), v.clone());
            }
            if let Some(v) = args.get("value") {
                d.insert("value", v.clone());
            }
            (tool, d)
        }
        "menu" => {
            // 0.84.1 declares delivery_mode here and leaves a background app inactive. Aiden still
            // approves menu as foreground, and leaves the argument out to use the driver's default.
            let tool = "invoke_menu";
            let mut d = window_args(tool);
            d.insert("path", args.get("menu_path").cloned().unwrap_or_else(|| Value::Array(Vec::new())));
            (tool, d)
        }
        "set_window_frame" => {
            let tool = "set_window_frame";
            let mut d = window_args(tool);
            for key in ["x", "y", "width", "height"] {
                if let Some(v) = args.get(key) {
                    d.insert(key, v.clone());
                }
            }
            (tool, d)
        }
        other => {
            return Err(ComputerUseSafetyError::new("invalid_action", format!("Unsupported mutation {other}.")));
        }
    };
    if args.get("delivery_mode").and_then(Value::as_str) == Some("foreground") && tool != "invoke_menu" {
        driver_args.insert("delivery_mode", Value::from("foreground"));
    }
    if let Some(cat) = catalog {
        assert_schema_accepts(cat.get(tool), tool, &driver_args)?;
    }
    Ok(DriverCall { tool: tool.to_owned(), args: driver_args })
}
