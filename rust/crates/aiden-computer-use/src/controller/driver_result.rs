//! Reads one `cua-driver` answer: its text, screenshot, action outcome, windows, apps, elements and
//! observations, each bounded and checked against the pinned contract.

use std::sync::LazyLock;

use aiden_json::{Object, Value};
use base64::Engine as _;
use regex::Regex;

use super::ComputerUseImage;
use super::refusals::{refusal_code, refusal_hint, rejected_action_message};
use crate::contract::CUA_DRIVER_ELEMENT_TOKEN_PATTERN;
use crate::state_machine::{Bounds, ElementRecord, WindowRecord};

/// The most observations one capture repeats to the model.
const MAX_OBSERVATIONS: usize = 200;
/// The most recovery advice one successful action repeats.
const ACTION_HINT_MAX_CHARS: usize = 400;
/// End-of-edit verdicts 0.84.1 text actions may report.
const ACTION_COMMITS: [&str; 3] = ["committed", "not_committed", "unproven"];
const MAX_DRIVER_TEXT_CHARS: usize = 96_000;
const MAX_IMAGE_BASE64_CHARS: usize = 60 * 1024 * 1024;

static DATA_IMAGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)data:image/[a-z0-9.+-]+;base64,[a-z0-9+/=]+").unwrap_or_else(|e| panic!("valid regex: {e}"))
});
static ENCODED_BLOB_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[a-z0-9+/]{256,}={0,2}").unwrap_or_else(|e| panic!("valid regex: {e}")));
static IDENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]{0,63}$").unwrap_or_else(|e| panic!("valid regex: {e}")));
static BASE64_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]*={0,2}$").unwrap_or_else(|e| panic!("valid regex: {e}")));
static SECURE_TEXT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)secure\s*text\s*field|password[\s_-]*text").unwrap_or_else(|e| panic!("valid regex: {e}"))
});
static TOGGLE_ROLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)checkbox|radiobutton").unwrap_or_else(|e| panic!("valid regex: {e}")));

const ACTION_EFFECTS: [&str; 5] = ["confirmed", "partial", "unverifiable", "suspected_noop", "refused"];
const ACTION_ROUTES: [&str; 6] =
    ["accessibility", "synthetic_events", "global_input", "system_api", "dom", "trusted_input"];
const DELIVERY_MODES: [&str; 4] = ["background", "foreground", "not_applicable", "unknown"];
const EVIDENCE_KINDS: [&str; 2] = ["value_readback", "window_change"];
const ESCALATION_TARGETS: [&str; 4] = ["pixel", "foreground", "page", "session"];
const ESCALATION_REASONS: [&str; 5] =
    ["route_unavailable", "delivery_failed", "effect_unconfirmed", "suspected_noop", "permission_required"];
const VERIFY_STATUSES: [&str; 3] = ["satisfied", "unsatisfied", "unknown"];
const UNKNOWN_REASONS: [&str; 7] = [
    "invalid_predicate",
    "unsupported_predicate",
    "untrusted_source",
    "multi_match",
    "target_missing",
    "observation_unavailable",
    "stability_unproven",
];

#[derive(Debug, Clone)]
pub(super) struct AppRecord {
    pub(super) pid: Option<u64>,
    pub(super) name: Option<String>,
    pub(super) bundle_id: Option<String>,
    pub(super) running: Option<bool>,
    pub(super) active: Option<bool>,
}

#[derive(Debug)]
pub(super) struct ParsedDriverResult {
    pub(super) text: String,
    pub(super) image: Option<ComputerUseImage>,
    pub(super) structured: Option<Object>,
}

#[derive(Debug)]
pub(super) struct DriverActionOutcome {
    pub(super) effect: String,
    pub(super) route: String,
    pub(super) delivery_mode: Option<String>,
    pub(super) delivered_count: Option<u64>,
    pub(super) evidence: Vec<(String, Option<String>)>,
    pub(super) escalation: Option<(String, String)>,
    /// Whether the app kept the edit (`committed`, `not_committed` or `unproven`).
    pub(super) committed: Option<String>,
    /// The driver's own advice after an uncertain effect.
    pub(super) hint: Option<String>,
}

#[derive(Debug)]
pub(super) struct InternalDriverActionError {
    pub(super) message: String,
    pub(super) poisons_session: bool,
    pub(super) code: Option<String>,
    pub(super) execution_unknown: bool,
    pub(super) effect: Option<String>,
    pub(super) reason: Option<String>,
}

impl InternalDriverActionError {
    /// An answer outside the pinned contract: the session cannot be trusted any more.
    pub(super) fn contract_drift(message: &str) -> Self {
        Self {
            message: message.to_owned(),
            poisons_session: true,
            code: None,
            execution_unknown: false,
            effect: None,
            reason: None,
        }
    }
}

pub(super) fn safe_string(value: Option<&Value>, maximum: usize) -> Option<String> {
    let s = value?.as_str()?;
    Some(s.replace('\0', "").chars().take(maximum).collect())
}

pub(super) fn safe_number(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    n.is_finite().then_some(n)
}

pub(super) fn safe_u64(value: Option<&Value>, min: u64) -> Option<u64> {
    let n = value?.as_f64()?;
    if !n.is_finite() || n.fract() != 0.0 || n < min as f64 || n > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(n as u64)
}

pub(super) fn safe_u32(value: Option<&Value>, min: u32) -> Option<u32> {
    let v = safe_u64(value, u64::from(min))?;
    u32::try_from(v).ok()
}

pub(super) fn parse_bounds(value: Option<&Value>) -> Option<Bounds> {
    let obj = value?.as_object()?;
    let x = safe_number(obj.get("x"))?;
    let y = safe_number(obj.get("y"))?;
    let width = safe_number(obj.get("width").or_else(|| obj.get("w")))?;
    let height = safe_number(obj.get("height").or_else(|| obj.get("h")))?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Bounds { x, y, width, height })
}

pub(super) fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || bytes[0..8] != SIG {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

pub(super) fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2;
    while offset + 9 < bytes.len() {
        if bytes[offset] != 0xff {
            offset += 1;
            continue;
        }
        let marker = bytes[offset + 1];
        offset += 2;
        if marker == 0xd8 || marker == 0xd9 {
            continue;
        }
        if marker == 0xda || offset + 2 > bytes.len() {
            break;
        }
        let length = usize::from(u16::from_be_bytes([bytes[offset], bytes[offset + 1]]));
        if length < 2 || offset + length > bytes.len() {
            break;
        }
        if matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf) {
            let height = u32::from(u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]));
            return (width > 0 && height > 0).then_some((width, height));
        }
        offset += length;
    }
    None
}

pub(super) fn parse_driver_image(data: &str, mime_type: &str) -> Result<ComputerUseImage, InternalDriverActionError> {
    if data.is_empty()
        || data.len() > MAX_IMAGE_BASE64_CHARS
        || data.starts_with("data:")
        || !data.len().is_multiple_of(4)
        || !BASE64_RE.is_match(data)
    {
        return Err(InternalDriverActionError::contract_drift("Computer Use returned an invalid screenshot."));
    }
    if mime_type != "image/png" && mime_type != "image/jpeg" {
        return Err(InternalDriverActionError::contract_drift("Computer Use returned an unsupported screenshot type."));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| InternalDriverActionError::contract_drift("Computer Use returned an invalid screenshot."))?;
    let dims = if mime_type == "image/png" { parse_png_dimensions(&bytes) } else { parse_jpeg_dimensions(&bytes) };
    let Some((width, height)) = dims.filter(|(w, h)| *w >= 8 && *h >= 8) else {
        return Err(InternalDriverActionError::contract_drift("Computer Use returned an unusable screenshot."));
    };
    Ok(ComputerUseImage { data: data.to_owned(), mime_type: mime_type.to_owned(), width, height })
}

pub(super) fn identifier(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    IDENT_RE.is_match(s).then(|| s.to_owned())
}

pub(super) fn parse_driver_result(raw: &Value) -> Result<ParsedDriverResult, InternalDriverActionError> {
    let malformed = || InternalDriverActionError::contract_drift("Computer Use returned a malformed tool result.");
    let obj = raw.as_object().ok_or_else(malformed)?;
    let content = obj.get("content").and_then(Value::as_array).ok_or_else(malformed)?;
    let mut text_parts = Vec::new();
    let mut image: Option<ComputerUseImage> = None;
    for part in content {
        let p = part.as_object().ok_or_else(malformed)?;
        match p.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = p.get("text").and_then(Value::as_str).ok_or_else(malformed)?;
                text_parts.push(text.to_owned());
            }
            Some("image") => {
                if image.is_some() {
                    return Err(InternalDriverActionError::contract_drift(
                        "Computer Use returned multiple screenshots.",
                    ));
                }
                let data = p.get("data").and_then(Value::as_str).ok_or_else(malformed)?;
                let mime = p.get("mimeType").and_then(Value::as_str).ok_or_else(malformed)?;
                image = Some(parse_driver_image(data, mime)?);
            }
            _ => {
                return Err(InternalDriverActionError::contract_drift(
                    "Computer Use returned unsupported result content.",
                ));
            }
        }
    }
    let joined = text_parts.join("\n").replace('\0', "");
    let stripped_img = DATA_IMAGE_RE.replace_all(&joined, "[screenshot omitted]");
    let stripped_blob = ENCODED_BLOB_RE.replace_all(&stripped_img, "[encoded data omitted]");
    let text: String = stripped_blob.chars().take(MAX_DRIVER_TEXT_CHARS).collect();
    let structured = obj.get("structuredContent").and_then(Value::as_object).cloned();
    if obj.get("isError") == Some(&Value::Bool(true)) {
        let message = rejected_action_message(&text, refusal_hint(structured.as_ref()).as_deref());
        let effect = structured.as_ref().and_then(|s| identifier(s.get("effect")));
        let reason = structured.as_ref().and_then(|s| identifier(s.get("reason")));
        let exec_unknown =
            structured.as_ref().and_then(|s| s.get("execution_state")).and_then(Value::as_str) == Some("unknown");
        return Err(InternalDriverActionError {
            message,
            poisons_session: false,
            code: refusal_code(structured.as_ref()),
            execution_unknown: exec_unknown,
            effect,
            reason,
        });
    }
    Ok(ParsedDriverResult { text, image, structured })
}

pub(super) fn enum_str<'a>(value: Option<&'a Value>, allowed: &[&str]) -> Option<&'a str> {
    let s = value?.as_str()?;
    allowed.contains(&s).then_some(s)
}

pub(super) fn parse_action_result(
    structured: Option<&Object>,
) -> Result<DriverActionOutcome, InternalDriverActionError> {
    let Some(s) = structured else {
        return Err(InternalDriverActionError::contract_drift(
            "Computer Use returned an action result outside the pinned contract.",
        ));
    };
    let (Some(effect), Some(route)) =
        (enum_str(s.get("effect"), &ACTION_EFFECTS), enum_str(s.get("route"), &ACTION_ROUTES))
    else {
        return Err(InternalDriverActionError::contract_drift(
            "Computer Use returned an action result outside the pinned contract.",
        ));
    };
    if effect == "refused" {
        let msg = match refusal_hint(Some(s)) {
            Some(h) => format!("cua-driver refused the action: {h}"),
            None => "cua-driver refused the action.".to_owned(),
        };
        return Err(InternalDriverActionError {
            message: msg,
            poisons_session: false,
            code: refusal_code(Some(s)),
            execution_unknown: false,
            effect: None,
            reason: None,
        });
    }
    let delivery = s.get("delivery").and_then(Value::as_object);
    let delivery_mode = delivery.and_then(|d| enum_str(d.get("mode"), &DELIVERY_MODES)).map(ToOwned::to_owned);
    let delivered_count = delivery.and_then(|d| safe_u64(d.get("delivered_count"), 0));
    let mut evidence = Vec::new();
    if let Some(arr) = s.get("evidence").and_then(Value::as_array) {
        for item in arr.iter().take(16) {
            if let Some(o) = item.as_object()
                && let Some(kind) = enum_str(o.get("kind"), &EVIDENCE_KINDS)
            {
                let det = safe_string(o.get("detail"), 1_000).filter(|detail| !detail.is_empty());
                evidence.push((kind.to_owned(), det));
            }
        }
    }
    let escalation = s.get("escalation").and_then(Value::as_object).and_then(|e| {
        let t = enum_str(e.get("target"), &ESCALATION_TARGETS)?;
        let r = enum_str(e.get("reason"), &ESCALATION_REASONS)?;
        Some((t.to_owned(), r.to_owned()))
    });
    let hint = safe_string(s.get("hint"), ACTION_HINT_MAX_CHARS)
        .map(|hint| hint.trim().to_owned())
        .filter(|hint| !hint.is_empty());
    Ok(DriverActionOutcome {
        effect: effect.to_owned(),
        route: route.to_owned(),
        delivery_mode,
        delivered_count,
        evidence,
        escalation,
        committed: enum_str(s.get("committed"), &ACTION_COMMITS).map(ToOwned::to_owned),
        hint,
    })
}

pub(super) fn normalize_windows(result: &ParsedDriverResult) -> Vec<WindowRecord> {
    let Some(raw) = result.structured.as_ref().and_then(|s| s.get("windows")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for val in raw.iter().take(2_000) {
        let Some(w) = val.as_object() else {
            continue;
        };
        // macOS's window-sharing indicator is an overlay, never one of the app's own windows.
        if w.get("kind").and_then(Value::as_str) == Some("window_sharing_indicator") {
            continue;
        }
        let Some(pid) = safe_u64(w.get("pid"), 1) else {
            continue;
        };
        let Some(window_id) = safe_u64(w.get("window_id").or_else(|| w.get("windowId")), 1) else {
            continue;
        };
        let is_on_screen = w
            .get("is_on_screen")
            .and_then(Value::as_bool)
            .or_else(|| w.get("on_screen").and_then(Value::as_bool))
            .unwrap_or_else(|| w.get("off_screen") != Some(&Value::Bool(true)));
        windows.push(WindowRecord {
            pid,
            window_id,
            app_name: safe_string(w.get("app_name").or_else(|| w.get("appName")), 512).unwrap_or_default(),
            title: safe_string(w.get("title"), 1_000).unwrap_or_default(),
            bounds: parse_bounds(w.get("bounds")),
            z_index: safe_number(w.get("z_index").or_else(|| w.get("zIndex"))).unwrap_or(0.0),
            is_on_screen,
        });
    }
    windows.sort_by(|left, right| {
        right.is_on_screen.cmp(&left.is_on_screen).then_with(|| right.z_index.total_cmp(&left.z_index))
    });
    windows
}

pub(super) fn normalize_apps(result: &ParsedDriverResult) -> Vec<AppRecord> {
    let Some(raw) = result.structured.as_ref().and_then(|s| s.get("apps")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    for val in raw.iter().take(2_000) {
        let Some(a) = val.as_object() else {
            continue;
        };
        let rec = AppRecord {
            pid: safe_u64(a.get("pid"), 1),
            name: safe_string(a.get("name").or_else(|| a.get("app_name")).or_else(|| a.get("display_name")), 512),
            bundle_id: safe_string(a.get("bundle_id").or_else(|| a.get("bundleId")), 512),
            running: a.get("running").and_then(Value::as_bool),
            active: a.get("active").and_then(Value::as_bool),
        };
        if rec.pid.is_some() || rec.name.is_some() || rec.bundle_id.is_some() {
            apps.push(rec);
        }
    }
    apps
}

/// `AXSecureTextField` (macOS) or AT-SPI `password text` (Linux), as a role or subrole.
pub(super) fn is_secure_text_role(role: Option<&str>) -> bool {
    let Some(r) = role else {
        return false;
    };
    let stripped = r.strip_prefix("AX").unwrap_or(r);
    SECURE_TEXT_RE.is_match(stripped)
}

pub(super) fn normalize_elements(result: &ParsedDriverResult, maximum: usize) -> Vec<ElementRecord> {
    let Some(raw) = result.structured.as_ref().and_then(|s| s.get("elements")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for val in raw.iter().take(maximum) {
        let Some(el) = val.as_object() else {
            continue;
        };
        let Some(index) = safe_u64(el.get("element_index").or_else(|| el.get("index")), 0) else {
            continue;
        };
        let role = safe_string(el.get("role"), 256);
        let selected = el.get("selected").and_then(Value::as_bool);
        let toggle = role.as_deref().is_some_and(|r| TOGGLE_ROLE_RE.is_match(r));
        let token = safe_string(el.get("element_token"), 512).filter(|t| CUA_DRIVER_ELEMENT_TOKEN_PATTERN.is_match(t));
        let actions = el
            .get("actions")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|a| safe_string(Some(a), 128)).take(32).collect::<Vec<_>>());
        out.push(ElementRecord {
            index,
            token,
            role,
            label: safe_string(el.get("label"), 1_000),
            value: safe_string(el.get("value"), 1_000),
            checked: if toggle { selected } else { None },
            selected,
            enabled: el.get("enabled").and_then(Value::as_bool),
            actions,
            frame: parse_bounds(el.get("frame")),
            screenshot_frame: parse_bounds(el.get("screenshot_frame")),
            parent_index: safe_u64(el.get("parent_index"), 0),
            depth: safe_u64(el.get("depth"), 0),
        });
    }
    out
}

pub(super) fn parse_verification(structured: Option<&Object>) -> Result<(String, Object), InternalDriverActionError> {
    let bad = || {
        InternalDriverActionError::contract_drift(
            "Computer Use returned a verification result outside the pinned contract.",
        )
    };
    let s = structured.ok_or_else(bad)?;
    let status = enum_str(s.get("status"), &VERIFY_STATUSES).ok_or_else(bad)?;
    let preds_raw = s.get("predicates").and_then(Value::as_array).ok_or_else(bad)?;
    let mut out = Object::new();
    out.insert("status", Value::from(status));
    out.insert("stable", Value::Bool(s.get("stable") == Some(&Value::Bool(true))));
    if let Some(samples) = safe_u64(s.get("samples"), 0) {
        out.insert("samples", Value::from(samples as f64));
    }
    if let Some(elapsed) = safe_u64(s.get("elapsed_ms"), 0) {
        out.insert("elapsed_ms", Value::from(elapsed as f64));
    }
    let mut preds = Vec::new();
    for item in preds_raw.iter().take(8) {
        let Some(p) = item.as_object() else {
            continue;
        };
        let Some(idx) = safe_u64(p.get("index"), 0) else {
            continue;
        };
        let Some(ps) = enum_str(p.get("status"), &VERIFY_STATUSES) else {
            continue;
        };
        let mut po = Object::new();
        po.insert("index", Value::from(idx as f64));
        po.insert("status", Value::from(ps));
        if let Some(reason) = enum_str(p.get("unknown_reason"), &UNKNOWN_REASONS) {
            po.insert("unknown_reason", Value::from(reason));
        }
        if let Some(obs) = safe_string(p.get("observed_json"), 1_000)
            && !obs.is_empty()
        {
            po.insert("observed", Value::from(obs));
        }
        preds.push(Value::Object(po));
    }
    out.insert("predicates", Value::Array(preds));
    Ok((status.to_owned(), out))
}

/// The capture's extra window text the element rows leave out (`normalizeObservations`), and whether
/// some was cut.
pub(super) fn normalize_observations(result: &ParsedDriverResult) -> (Vec<Value>, bool) {
    let structured = result.structured.as_ref();
    let cut_by_driver = structured.and_then(|s| s.get("observations_truncated")) == Some(&Value::Bool(true));
    let Some(raw) = structured.and_then(|s| s.get("observations")).and_then(Value::as_array) else {
        return (Vec::new(), cut_by_driver);
    };
    let observations = raw.iter().take(MAX_OBSERVATIONS).filter_map(public_observation).collect();
    (observations, cut_by_driver || raw.len() > MAX_OBSERVATIONS)
}

fn public_observation(item: &Value) -> Option<Value> {
    let Some(record) = item.as_object() else {
        let text = safe_string(Some(item), 500)?;
        let text = text.trim();
        return (!text.is_empty()).then(|| Value::from(text));
    };
    let mut out = Object::new();
    for (key, maximum) in [("role", 128), ("label", 500), ("value", 500)] {
        if let Some(text) = safe_string(record.get(key), maximum).filter(|text| !text.is_empty()) {
            out.insert(key, Value::from(text));
        }
    }
    if out.is_empty() {
        return None;
    }
    for key in ["depth", "parent_index"] {
        if let Some(number) = safe_u64(record.get(key), 0) {
            out.insert(key, Value::from(number as f64));
        }
    }
    if let Some(frame) = parse_bounds(record.get("frame")) {
        out.insert("frame", frame.to_json());
    }
    if let Some(id) = safe_string(record.get("automation_id"), 256).filter(|id| !id.is_empty()) {
        out.insert("automation_id", Value::from(id));
    }
    if let Some(in_web_content) = record.get("in_web_content").and_then(Value::as_bool) {
        out.insert("in_web_content", Value::Bool(in_web_content));
    }
    Some(Value::Object(out))
}
