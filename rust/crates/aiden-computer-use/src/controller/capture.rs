//! Reads one exact window: elements, screenshot, or only what changed since the last read.

use aiden_json::{Object, Value};
use tokio_util::sync::CancellationToken;

use super::driver_call::{assert_schema_accepts, schema_accepts_property};
use super::driver_result::{
    ParsedDriverResult, is_secure_text_role, normalize_elements, normalize_observations, safe_string, safe_u32,
    safe_u64,
};
use super::results::{public_element, target_details, text_result, with_capture_note};
use super::{
    CAPTURE_TIMEOUT_MS, ComputerUseController, ComputerUseResultDetails, ComputerUseToolResult, ControllerError,
    WindowFacts,
};
use crate::driver::CuaDriverSessionLike;
use crate::state_machine::{CaptureInput, CaptureMode, TargetPlatform, TargetSnapshot, WindowRecord};

const AX_WALK_CEILING: i64 = 2_000;
const AX_WALK_FLOOR: i64 = 500;
/// JPEG is smaller than PNG and as readable to a model.
const JPEG_DEFAULT_QUALITY: i64 = 80;

/// How to read a window beyond its mode and element budget.
#[derive(Debug, Default)]
pub(super) struct CaptureOptions<'a> {
    pub(super) max_image_dimension: Option<i64>,
    pub(super) query: Option<&'a str>,
    pub(super) max_depth: Option<i64>,
    /// The driver snapshot to report changes since.
    pub(super) since: Option<String>,
    /// The target before this capture cleared or invalidated it.
    pub(super) previous: Option<TargetSnapshot>,
}

/// Which system drives the window: what the session says, else what its catalog shows (only the
/// macOS driver encodes screenshots), else this one (`driverPlatform`).
fn driver_platform(session: &dyn CuaDriverSessionLike) -> TargetPlatform {
    if let Some(platform) = session.platform() {
        return platform;
    }
    let catalog = session.tool_catalog();
    let encodes = catalog.get("get_window_state").map(|tool| schema_accepts_property(Some(tool), "screenshot_format"));
    if encodes != Some(false) && cfg!(target_os = "macos") { TargetPlatform::Darwin } else { TargetPlatform::Linux }
}

fn ax_walk_budget(maximum_elements: i64) -> i64 {
    (maximum_elements * 5).clamp(AX_WALK_FLOOR, AX_WALK_CEILING)
}

impl ComputerUseController {
    pub(super) async fn capture(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let requested_mode = args.get("mode").and_then(Value::as_str).map_or(CaptureMode::Som, CaptureMode::parse);
        let previous = self.target();
        self.clear_target();
        let res = async {
            let app = args.get("app").and_then(Value::as_str);
            let target = if app.is_some_and(|a| matches!(a.trim().to_lowercase().as_str(), "screen" | "desktop")) {
                self.resolve_desktop_window(signal).await?
            } else {
                let pid = args.get("pid").and_then(Value::as_f64).map(|n| n as u64);
                let wid = args.get("window_id").and_then(Value::as_f64).map(|n| n as u64);
                self.resolve_target(app, pid, wid, signal).await?
            };
            let changes_only = args.get("changes_only") == Some(&Value::Bool(true));
            let since = if changes_only {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                s.last_tree_snapshot
                    .as_ref()
                    .filter(|(p, w, _)| *p == target.pid && *w == target.window_id)
                    .map(|(_, _, id)| id.clone())
            } else {
                None
            };
            let max_elements = args.get("max_elements").and_then(Value::as_f64).map_or(100, |n| n as i64);
            let full_read = since.is_none();
            let options = CaptureOptions {
                max_image_dimension: args.get("max_image_dimension").and_then(Value::as_f64).map(|n| n as i64),
                query: args.get("query").and_then(Value::as_str),
                max_depth: args.get("max_depth").and_then(Value::as_f64).map(|n| n as i64),
                since,
                previous,
            };
            let mut result = self.capture_window(target, requested_mode, max_elements, signal, options).await?;
            if changes_only && full_read {
                with_capture_note(
                    &mut result,
                    "changes_only: no previous capture of this window in this session to compare against, so this is a full capture.",
                );
            }
            Ok(result)
        }
        .await;
        if res.is_err() {
            self.clear_target();
        }
        res
    }

    pub(super) async fn capture_window(
        &self,
        window: WindowRecord,
        requested_mode: CaptureMode,
        maximum_elements: i64,
        signal: &CancellationToken,
        options: CaptureOptions<'_>,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let CaptureOptions { max_image_dimension, query, max_depth, since, previous } = options;
        // A new driver snapshot stales every earlier number even when the read then fails, so they go
        // first; the window stays bound for a later capture.
        self.set_target(TargetSnapshot::bound(previous.as_ref(), window.clone()));
        let session = self.get_session(signal).await?;
        let catalog = session.tool_catalog();
        let capture_tool = catalog.get("get_window_state");
        let degraded = requested_mode == CaptureMode::Vision && !self.supports_images;
        let effective_mode = if degraded || since.is_some() { CaptureMode::Ax } else { requested_mode };
        let include_screenshot = self.supports_images && effective_mode != CaptureMode::Ax;
        let mut driver_args = Object::new();
        driver_args.insert("pid", Value::from(window.pid as f64));
        driver_args.insert("window_id", Value::from(window.window_id as f64));
        if effective_mode == CaptureMode::Vision {
            driver_args.insert("include_accessibility_tree", Value::Bool(false));
            driver_args.insert("include_screenshot", Value::Bool(true));
            driver_args.insert("tree_format", Value::from("markdown"));
        } else {
            driver_args.insert("include_screenshot", Value::Bool(include_screenshot));
            driver_args.insert("max_elements", Value::from(ax_walk_budget(maximum_elements)));
            driver_args.insert("tree_format", Value::from("elements"));
            if let Some(query) = query {
                driver_args.insert("query", Value::from(query));
            }
            if let Some(max_depth) = max_depth {
                driver_args.insert("max_depth", Value::from(max_depth));
            }
            if let Some(since_id) = &since {
                driver_args.insert("since", Value::from(since_id.as_str()));
            }
        }
        if include_screenshot {
            if schema_accepts_property(capture_tool, "screenshot_format") {
                driver_args.insert("screenshot_format", Value::from("jpeg"));
                if schema_accepts_property(capture_tool, "screenshot_quality") {
                    driver_args.insert("screenshot_quality", Value::from(JPEG_DEFAULT_QUALITY));
                }
            }
            if let Some(dim) = max_image_dimension {
                driver_args.insert("max_image_dimension", Value::from(dim));
            }
        }
        assert_schema_accepts(capture_tool, "get_window_state", &driver_args)?;

        let result = self.call_driver("get_window_state", driver_args, signal, CAPTURE_TIMEOUT_MS).await?;
        if include_screenshot && result.image.is_none() {
            return Err(ControllerError::DriverAction {
                message: "Window capture returned no screenshot.".to_owned(),
                code: None,
            });
        }
        let snapshot_id = result.structured.as_ref().and_then(|s| safe_string(s.get("snapshot_id"), 128));
        if effective_mode != CaptureMode::Vision {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.last_tree_snapshot = snapshot_id.map(|id| (window.pid, window.window_id, id));
        }
        let since_status = if since.is_some() {
            result.structured.as_ref().and_then(|s| safe_string(s.get("since_status"), 64))
        } else {
            None
        };
        if since.is_some() && matches!(since_status.as_deref(), Some("no_change" | "diff")) {
            self.set_target(TargetSnapshot::bound(previous.as_ref(), window.clone()));
            let no_change = since_status.as_deref() == Some("no_change");
            return Ok(capture_changes_result(&window, requested_mode, &result, no_change));
        }
        let elements = if effective_mode == CaptureMode::Vision {
            Vec::new()
        } else {
            normalize_elements(&result, maximum_elements as usize)
        };
        let has_secure = elements.iter().any(|el| is_secure_text_role(el.role.as_deref()));
        self.set_target(TargetSnapshot::captured(
            previous.as_ref(),
            CaptureInput {
                window: window.clone(),
                effective_mode,
                elements: elements.clone(),
                screenshot: result.image.as_ref().map(|image| (image.width, image.height)),
                max_image_dimension,
                platform: driver_platform(session.as_ref()),
            },
        ));
        // A vision capture reads no elements, so it cannot rule a secure field out. Neither can a
        // filtered or cut-off read, which only ever adds one (`controller.ts` forgets it there).
        if effective_mode != CaptureMode::Vision {
            let partial = query.is_some() || max_depth.is_some() || elements.len() as i64 >= maximum_elements;
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let earlier = s.window_facts.take();
            let has_secure = has_secure || (partial && earlier.as_ref().is_some_and(|f| f.secure_field));
            let focused = earlier.and_then(|f| f.focused);
            s.window_facts =
                Some(WindowFacts { pid: window.pid, window_id: window.window_id, focused, secure_field: has_secure });
        }
        let reported = |key| result.structured.as_ref().and_then(|s| safe_u32(s.get(key), 1));
        let width = result.image.as_ref().map(|img| img.width).or_else(|| reported("screenshot_width"));
        let height = result.image.as_ref().map(|img| img.height).or_else(|| reported("screenshot_height"));
        let tdetails = target_details(&window);
        let total_elements = result
            .structured
            .as_ref()
            .and_then(|s| safe_u64(s.get("total_element_count"), 0).or_else(|| safe_u64(s.get("element_count"), 0)))
            .unwrap_or(elements.len() as u64);
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("capture"));
        payload.insert("mode", Value::from(effective_mode.as_str()));
        payload.insert("requested_mode", Value::from(requested_mode.as_str()));
        payload.insert("target", tdetails.to_json());
        if let Some(w) = width {
            payload.insert("width", Value::from(w as i64));
        }
        if let Some(h) = height {
            payload.insert("height", Value::from(h as i64));
        }
        payload.insert("elements", Value::Array(elements.iter().map(public_element).collect()));
        payload.insert("total_elements", Value::from(total_elements as f64));
        let (observations, observations_truncated) = normalize_observations(&result);
        if !observations.is_empty() {
            payload.insert("observations", Value::Array(observations));
        }
        if observations_truncated {
            payload.insert("observations_truncated", Value::Bool(true));
        }
        if degraded {
            payload.insert("note", Value::from("Vision capture degraded to accessibility text for this model."));
        }
        if let Some(s) = result.structured.as_ref()
            && s.get("degraded") == Some(&Value::Bool(true))
            && let Some(reason) = safe_string(s.get("degraded_reason"), 1_000)
        {
            payload.insert("capture_note", Value::from(reason));
        }
        if since.is_some() {
            let reason = since_status.as_deref().unwrap_or("no since_status");
            payload.insert(
                "note",
                Value::from(format!(
                    "changes_only: cua-driver could not diff against the previous capture ({reason}), so this is a full accessibility capture without a screenshot."
                )),
            );
        }
        Ok(text_result(
            payload,
            ComputerUseResultDetails {
                action: "capture".to_owned(),
                mode: Some(effective_mode.as_str().to_owned()),
                requested_mode: Some(requested_mode.as_str().to_owned()),
                target: Some(tdetails),
                width,
                height,
                element_count: Some(elements.len()),
                degraded_to_accessibility: Some(degraded),
                ..Default::default()
            },
            if include_screenshot { result.image } else { None },
        ))
    }
}

/// A `since` read the driver answered with a diff or "no change". It never carries or keeps element
/// numbers: even "no change" compares only the rows the driver rendered, so a hidden row that
/// disappeared can have shifted them.
fn capture_changes_result(
    window: &WindowRecord,
    requested_mode: CaptureMode,
    result: &ParsedDriverResult,
    no_change: bool,
) -> ComputerUseToolResult {
    let tdetails = target_details(window);
    let mut payload = Object::new();
    payload.insert("ok", Value::Bool(true));
    payload.insert("action", Value::from("capture"));
    payload.insert("mode", Value::from("ax"));
    payload.insert("requested_mode", Value::from(requested_mode.as_str()));
    payload.insert("changes_only", Value::Bool(true));
    payload.insert("target", tdetails.to_json());
    if no_change {
        payload.insert("no_change", Value::Bool(true));
        if let Some(focused) = result.structured.as_ref().and_then(|s| safe_string(s.get("focused_element"), 500))
            && !focused.is_empty()
        {
            payload.insert("focused_element", Value::from(focused));
        }
        payload.insert(
            "note",
            Value::from("No visible rows changed since the previous capture, but element numbers may have shifted, so none are current. A changes_only read carries no element numbers; take a full capture before acting by element number or pixel."),
        );
    } else {
        let changes =
            result.structured.as_ref().and_then(|s| safe_string(s.get("tree_diff"), 20_000)).unwrap_or_default();
        payload.insert("changes", Value::from(changes));
        let counts = result.structured.as_ref().and_then(|s| s.get("diff_counts")).and_then(Value::as_object);
        let mut dc = Object::new();
        dc.insert("added", Value::from(counts.and_then(|c| safe_u64(c.get("added"), 0)).unwrap_or(0) as f64));
        dc.insert("changed", Value::from(counts.and_then(|c| safe_u64(c.get("changed"), 0)).unwrap_or(0) as f64));
        dc.insert("removed", Value::from(counts.and_then(|c| safe_u64(c.get("removed"), 0)).unwrap_or(0) as f64));
        payload.insert("diff_counts", Value::Object(dc));
        payload.insert(
            "note",
            Value::from("A changes_only read carries no element numbers; earlier element numbers are no longer valid. Take a full capture before acting by element number or pixel."),
        );
    }
    text_result(
        payload,
        ComputerUseResultDetails {
            action: "capture".to_owned(),
            mode: Some("ax".to_owned()),
            requested_mode: Some(requested_mode.as_str().to_owned()),
            target: Some(tdetails),
            element_count: Some(0),
            changes_only: Some(true),
            ..Default::default()
        },
        None,
    )
}
