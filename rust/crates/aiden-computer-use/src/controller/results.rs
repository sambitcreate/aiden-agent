//! What `computer_use` answers the model with: bounded public rows, never tokens.

use aiden_json::{Object, Value};

use super::driver_result::AppRecord;
use super::{
    ComputerUseImage, ComputerUseResultDetails, ComputerUseTargetDetails, ComputerUseToolResult, ToolContentBlock,
};
use crate::state_machine::{ElementRecord, WindowRecord};

pub(super) fn public_window(w: &WindowRecord) -> Value {
    let mut obj = Object::new();
    obj.insert("pid", Value::from(w.pid as f64));
    obj.insert("window_id", Value::from(w.window_id as f64));
    obj.insert("app_name", Value::from(w.app_name.as_str()));
    obj.insert("title", Value::from(w.title.as_str()));
    if let Some(bounds) = w.bounds {
        obj.insert("bounds", bounds.to_json());
    }
    obj.insert("z_index", Value::from(w.z_index));
    obj.insert("is_on_screen", Value::Bool(w.is_on_screen));
    Value::Object(obj)
}

pub(super) fn public_app(a: &AppRecord) -> Value {
    let mut obj = Object::new();
    if let Some(pid) = a.pid {
        obj.insert("pid", Value::from(pid as f64));
    }
    if let Some(name) = &a.name
        && !name.is_empty()
    {
        obj.insert("name", Value::from(name.as_str()));
    }
    if let Some(bid) = &a.bundle_id
        && !bid.is_empty()
    {
        obj.insert("bundle_id", Value::from(bid.as_str()));
    }
    if let Some(r) = a.running {
        obj.insert("running", Value::Bool(r));
    }
    if let Some(act) = a.active {
        obj.insert("active", Value::Bool(act));
    }
    Value::Object(obj)
}

pub(super) fn public_element(el: &ElementRecord) -> Value {
    let mut obj = Object::new();
    obj.insert("element_index", Value::from(el.index as f64));
    if let Some(role) = &el.role
        && !role.is_empty()
    {
        obj.insert("role", Value::from(role.as_str()));
    }
    if let Some(label) = &el.label
        && !label.is_empty()
    {
        obj.insert("label", Value::from(label.as_str()));
    }
    if let Some(value) = &el.value
        && !value.is_empty()
    {
        obj.insert("value", Value::from(value.as_str()));
    }
    if let Some(selected) = el.selected {
        obj.insert("selected", Value::Bool(selected));
    }
    if el.enabled == Some(false) {
        obj.insert("enabled", Value::Bool(false));
    }
    if let Some(actions) = &el.actions
        && !actions.is_empty()
    {
        obj.insert("actions", Value::Array(actions.iter().map(|s| Value::from(s.as_str())).collect()));
    }
    if let Some(frame) = el.frame {
        obj.insert("frame", frame.to_json());
    }
    if let Some(p) = el.parent_index {
        obj.insert("parent_index", Value::from(p as f64));
    }
    if let Some(d) = el.depth {
        obj.insert("depth", Value::from(d as f64));
    }
    Value::Object(obj)
}

pub(super) fn target_details(w: &WindowRecord) -> ComputerUseTargetDetails {
    ComputerUseTargetDetails {
        pid: w.pid,
        window_id: w.window_id,
        app: (!w.app_name.is_empty()).then(|| w.app_name.clone()),
        title: (!w.title.is_empty()).then(|| w.title.clone()),
    }
}

pub(super) fn approval_target_summary(w: &WindowRecord) -> String {
    let app = if w.app_name.is_empty() { "Unknown app" } else { w.app_name.as_str() };
    let app_json = aiden_json::to_string(&Value::from(app));
    let title = if w.title.is_empty() {
        String::new()
    } else {
        format!(", title {}", aiden_json::to_string(&Value::from(w.title.as_str())))
    };
    format!("{app_json}{title}, pid {}, window {}", w.pid, w.window_id)
}

pub(super) fn text_result(
    payload: Object,
    details: ComputerUseResultDetails,
    image: Option<ComputerUseImage>,
) -> ComputerUseToolResult {
    let mut content = vec![ToolContentBlock::Text { text: aiden_json::to_string(&Value::Object(payload)) }];
    if let Some(img) = image {
        content.push(ToolContentBlock::Image { data: img.data, mime_type: img.mime_type });
    }
    ComputerUseToolResult { content, details }
}

pub(super) fn with_capture_note(result: &mut ComputerUseToolResult, note: &str) {
    if let Some(ToolContentBlock::Text { text }) = result.content.first_mut()
        && let Ok(Value::Object(mut obj)) = aiden_json::parse(text)
    {
        obj.insert("note", Value::from(note));
        *text = aiden_json::to_string(&Value::Object(obj));
    }
}
