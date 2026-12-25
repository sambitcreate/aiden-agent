//! Computer Use argument validation, safety policy, approval summaries, and one-use grant ledger
//! (`main/services/computer-use/safety.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock, Mutex};

use aiden_approvals::coordinator::canonical_json;
use aiden_json::{Object, Value};
use fancy_regex::Regex as FancyRegex;
use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Read-only Computer Use actions (`COMPUTER_USE_READ_ONLY_ACTIONS`).
pub const COMPUTER_USE_READ_ONLY_ACTIONS: [&str; 5] = ["capture", "wait", "list_apps", "list_windows", "verify"];

const MODIFIERS: [&str; 6] = ["cmd", "ctrl", "option", "shift", "fn", "win"];
const MODIFIER_ORDER: [&str; 6] = ["ctrl", "option", "shift", "cmd", "fn", "win"];
const BLOCKED_KEY_COMBOS: [&[&str]; 11] = [
    &["cmd", "q"],
    &["cmd", "shift", "backspace"],
    &["cmd", "shift", "delete"],
    &["cmd", "option", "backspace"],
    &["cmd", "ctrl", "q"],
    &["cmd", "shift", "q"],
    &["cmd", "option", "shift", "q"],
    &["win", "l"],
    &["ctrl", "option", "delete"],
    &["ctrl", "option", "del"],
    &["option", "f4"],
];
const APPROVAL_PAYLOAD_MAX_CHARS: usize = 4_000;
const MAX_VERIFY_PREDICATES: usize = 8;
const FRAME_LIMIT: i64 = 100_000;
const MAX_PID: i64 = 2_147_483_647;
/// The most presses one approved key action may send.
const MAX_KEY_REPEAT: i64 = 20;

/// JavaScript's `\s` (and `String.prototype.trim`) set, which differs from Unicode `White_Space`:
/// it includes U+FEFF and excludes U+0085.
const JS_WHITESPACE: &str =
    r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

// JS `\b` under the `u` flag is ASCII-only, so `(?-u:\b)` keeps the same boundaries.
static BLOCKED_MENU_LEAVES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^quit(?-u:\b)",
        r"^log ?out(?-u:\b)",
        r"^shut ?down(?-u:\b)",
        r"^restart(?-u:\b)",
        r"^sleep$",
        r"^lock screen$",
        r"^force quit(?-u:\b)",
        r"^empty (trash|bin)(?-u:\b)",
    ]
    .into_iter()
    .map(|pat| Regex::new(pat).unwrap_or_else(|e| panic!("valid regex {pat}: {e}")))
    .collect()
});

static ELLIPSIS_RUNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.{3,}").unwrap_or_else(|e| panic!("valid regex: {e}")));
static WS_RUNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("[{JS_WHITESPACE}]+")).unwrap_or_else(|e| panic!("valid regex: {e}")));
static LINE_CONTINUATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\\r?\n").unwrap_or_else(|e| panic!("valid regex: {e}")));
static QUOTED_EXEC: LazyLock<FancyRegex> =
    LazyLock::new(|| FancyRegex::new(r#"(["'`])([A-Za-z0-9_./-]+)\1"#).unwrap_or_else(|e| panic!("valid regex: {e}")));
static BLOCKED_CURL_PIPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?-u:\b)(?:curl|wget)(?-u:\b)[^|]{{0,8192}}\|[{JS_WHITESPACE}]*(?:(?:/(?:usr/)?bin/)?(?:env|command|exec|sudo)[{JS_WHITESPACE}]+)*(?:/(?:usr/)?bin/)?(?:ba|z|da|k)?sh(?-u:\b)"
    ))
    .unwrap_or_else(|e| panic!("valid regex: {e}"))
});
static BLOCKED_FORK_BOMB: LazyLock<Regex> = LazyLock::new(|| {
    let ws = format!("[{JS_WHITESPACE}]*");
    Regex::new(&format!(r"(?i):{ws}\(\){ws}\{{{ws}:\|:{ws}&{ws}\}}")).unwrap_or_else(|e| panic!("valid regex: {e}"))
});
static SHELL_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("[^{JS_WHITESPACE};&|()]+")).unwrap_or_else(|e| panic!("valid regex: {e}")));

/// `ComputerUseSafetyError`.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct ComputerUseSafetyError {
    /// Machine-readable refusal/error code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

impl ComputerUseSafetyError {
    /// Constructs a safety error.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }
}

fn fail<T>(code: &str, message: impl Into<String>) -> Result<T, ComputerUseSafetyError> {
    Err(ComputerUseSafetyError::new(code, message))
}

fn key_alias(raw: &str) -> &str {
    match raw {
        "command" | "\u{2318}" => "cmd",
        "control" => "ctrl",
        "alt" | "\u{2325}" => "option",
        "windows" | "super" | "meta" => "win",
        other => other,
    }
}

fn modifier_rank(modifier: &str) -> usize {
    MODIFIER_ORDER.iter().position(|m| *m == modifier).unwrap_or(MODIFIER_ORDER.len())
}

fn action_keys(action: &str) -> Option<&'static [&'static str]> {
    Some(match action {
        "capture" => &[
            "mode",
            "app",
            "pid",
            "window_id",
            "max_elements",
            "query",
            "max_depth",
            "max_image_dimension",
            "changes_only",
        ],
        "click" | "right_click" | "middle_click" => {
            &["element", "coordinate", "button", "modifiers", "delivery_mode", "bring_to_front", "capture_after"]
        }
        "double_click" => &["element", "coordinate", "button", "delivery_mode", "bring_to_front", "capture_after"],
        "drag" => &[
            "from_element",
            "to_element",
            "from_coordinate",
            "to_coordinate",
            "button",
            "modifiers",
            "delivery_mode",
            "bring_to_front",
            "capture_after",
        ],
        "scroll" => {
            &["direction", "amount", "element", "coordinate", "delivery_mode", "bring_to_front", "capture_after"]
        }
        "type" => &["text", "delivery_mode", "bring_to_front", "capture_after"],
        "key" => &["keys", "repeat", "delivery_mode", "bring_to_front", "capture_after"],
        "set_value" => &["element", "value", "capture_after"],
        "wait" => &["seconds"],
        "list_apps" => &["running_only"],
        "list_windows" => &["pid", "app", "on_screen_only"],
        "focus_app" => &["app", "raise_window", "capture_after"],
        "verify" => &["expect", "stable_samples", "timeout_ms", "include_screenshot"],
        "menu" => &["menu_path", "delivery_mode", "capture_after"],
        "set_window_frame" => &["x", "y", "width", "height", "capture_after"],
        _ => return None,
    })
}

fn is_safe_integer(value: &Value) -> Option<i64> {
    let n = value.as_f64()?;
    if !n.is_finite() || n.fract() != 0.0 || n.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(n as i64)
}

fn normalize_pid(value: Option<&Value>) -> Result<Value, ComputerUseSafetyError> {
    match value.and_then(is_safe_integer) {
        Some(pid) if (1..=MAX_PID).contains(&pid) => Ok(Value::from(pid)),
        _ => fail("invalid_target", "pid must be a positive 32-bit integer."),
    }
}

/// Keeps a listing filter only when it is on.
fn copy_filter(source: &Object, key: &str, target: &mut Object) -> Result<(), ComputerUseSafetyError> {
    match source.get(key).map(Value::as_bool) {
        None | Some(Some(false)) => Ok(()),
        Some(Some(true)) => {
            target.insert(key, Value::Bool(true));
            Ok(())
        }
        Some(None) => fail(&format!("invalid_{key}"), format!("{key} must be a boolean.")),
    }
}

fn menu_policy_title(title: &str) -> String {
    let nfkc = ComposingNormalizerBorrowed::new_nfkc().normalize(title);
    let replaced = nfkc.replace('\u{2026}', "...");
    let no_dots = ELLIPSIS_RUNS.replace_all(&replaced, " ");
    let collapsed = WS_RUNS.replace_all(&no_dots, " ");
    js_trim(&collapsed).to_lowercase()
}

fn assert_menu_path_allowed(path: &[String]) -> Result<(), ComputerUseSafetyError> {
    let titles: Vec<String> = path.iter().map(|s| menu_policy_title(s)).collect();
    let first_is_apple = titles.first().is_some_and(|t| matches!(t.as_str(), "apple" | "\u{f8ff}" | ""));
    let has_blocked = titles.iter().any(|t| BLOCKED_MENU_LEAVES.iter().any(|re| re.is_match(t)));
    if first_is_apple || has_blocked {
        return fail("blocked_menu", "That system or destructive menu command is blocked by Aiden.");
    }
    Ok(())
}

fn only_keys(value: &Object, allowed: &[&str], name: &str) -> Result<(), ComputerUseSafetyError> {
    for (key, _) in value.iter() {
        if !allowed.contains(&key.as_str()) {
            return fail("invalid_predicate", format!("{name}.{key} is not supported."));
        }
    }
    Ok(())
}

fn bounded_string(
    value: Option<&Value>,
    maximum: usize,
    name: &str,
    allow_empty: bool,
) -> Result<String, ComputerUseSafetyError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return fail(
            "invalid_predicate",
            format!(
                "{name} must be a{} string of at most {maximum} characters.",
                if allow_empty { "" } else { " non-empty" }
            ),
        );
    };
    if s.encode_utf16().count() > maximum || (!allow_empty && js_trim(s).is_empty()) {
        return fail(
            "invalid_predicate",
            format!(
                "{name} must be a{} string of at most {maximum} characters.",
                if allow_empty { "" } else { " non-empty" }
            ),
        );
    }
    Ok(s.to_owned())
}

fn optional_boolean(source: &Object, key: &str, name: &str, target: &mut Object) -> Result<(), ComputerUseSafetyError> {
    let Some(val) = source.get(key) else {
        return Ok(());
    };
    let Some(b) = val.as_bool() else {
        return fail("invalid_predicate", format!("{name}.{key} must be a boolean."));
    };
    target.insert(key, Value::Bool(b));
    Ok(())
}

fn normalize_verify_predicate(value: &Value, index: usize) -> Result<Value, ComputerUseSafetyError> {
    let name = format!("expect[{index}]");
    let Some(predicate) = value.as_object() else {
        return fail("invalid_predicate", format!("{name} must be an object."));
    };
    only_keys(predicate, &["element", "window"], &name)?;
    let has_element = predicate.contains_key("element");
    let has_window = predicate.contains_key("window");
    if has_element == has_window {
        return fail("invalid_predicate", format!("{name} needs exactly one of element or window."));
    }
    if has_element {
        let Some(element) = predicate.get("element").and_then(Value::as_object) else {
            return fail("invalid_predicate", format!("{name}.element must be an object."));
        };
        let ename = format!("{name}.element");
        only_keys(element, &["role", "label_contains", "value_equals", "enabled", "selected"], &ename)?;
        let mut result = Object::new();
        if element.contains_key("role") {
            let s = bounded_string(element.get("role"), 128, &format!("{ename}.role"), false)?;
            result.insert("role", Value::from(js_trim(&s)));
        }
        if element.contains_key("label_contains") {
            let s = bounded_string(element.get("label_contains"), 256, &format!("{ename}.label_contains"), false)?;
            result.insert("label_contains", Value::from(js_trim(&s)));
        }
        if !result.contains_key("role") && !result.contains_key("label_contains") {
            return fail("invalid_predicate", format!("{ename} needs role or label_contains."));
        }
        if element.contains_key("value_equals") {
            let s = bounded_string(element.get("value_equals"), 1_000, &format!("{ename}.value_equals"), true)?;
            result.insert("value_equals", Value::from(s));
        }
        optional_boolean(element, "enabled", &ename, &mut result)?;
        optional_boolean(element, "selected", &ename, &mut result)?;
        let mut outer = Object::new();
        outer.insert("element", Value::Object(result));
        return Ok(Value::Object(outer));
    }
    let Some(window) = predicate.get("window").and_then(Value::as_object) else {
        return fail("invalid_predicate", format!("{name}.window must be an object."));
    };
    let wname = format!("{name}.window");
    only_keys(window, &["exists", "bounds"], &wname)?;
    let mut result = Object::new();
    optional_boolean(window, "exists", &wname, &mut result)?;
    if window.contains_key("bounds") {
        let Some(bounds) = window.get("bounds").and_then(Value::as_object) else {
            return fail("invalid_predicate", format!("{wname}.bounds must be an object."));
        };
        let bname = format!("{wname}.bounds");
        only_keys(bounds, &["x", "y", "width", "height", "tolerance_px"], &bname)?;
        let mut normalized = Object::new();
        for key in ["x", "y", "width", "height"] {
            let Some(coord) = bounds.get(key).and_then(Value::as_f64) else {
                return fail("invalid_predicate", format!("{bname}.{key} must be a finite number."));
            };
            if !coord.is_finite() || ((key == "width" || key == "height") && coord <= 0.0) {
                return fail("invalid_predicate", format!("{bname}.{key} must be a finite number."));
            }
            normalized.insert(key, Value::from(coord));
        }
        if bounds.contains_key("tolerance_px") {
            let Some(tol) = bounds.get("tolerance_px").and_then(Value::as_f64) else {
                return fail("invalid_predicate", format!("{bname}.tolerance_px must be from 0 through 100."));
            };
            if !(0.0..=100.0).contains(&tol) {
                return fail("invalid_predicate", format!("{bname}.tolerance_px must be from 0 through 100."));
            }
            normalized.insert("tolerance_px", Value::from(tol));
        }
        result.insert("bounds", Value::Object(normalized));
    }
    if result.is_empty() {
        return fail("invalid_predicate", format!("{wname} needs exists or bounds."));
    }
    let mut outer = Object::new();
    outer.insert("window", Value::Object(result));
    Ok(Value::Object(outer))
}

fn frame_integer(value: Option<&Value>, name: &str, minimum: i64) -> Result<i64, ComputerUseSafetyError> {
    let Some(n) = value.and_then(is_safe_integer) else {
        return fail("invalid_frame", format!("{name} must be an integer from {minimum} through {FRAME_LIMIT}."));
    };
    if n < minimum || n > FRAME_LIMIT {
        return fail("invalid_frame", format!("{name} must be an integer from {minimum} through {FRAME_LIMIT}."));
    }
    Ok(n)
}

fn finite_coordinate(value: Option<&Value>, name: &str) -> Result<[f64; 2], ComputerUseSafetyError> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return fail("invalid_coordinate", format!("{name} must be a two-number non-negative coordinate."));
    };
    if arr.len() != 2 {
        return fail("invalid_coordinate", format!("{name} must be a two-number non-negative coordinate."));
    }
    let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) else {
        return fail("invalid_coordinate", format!("{name} must be a two-number non-negative coordinate."));
    };
    if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
        return fail("invalid_coordinate", format!("{name} must be a two-number non-negative coordinate."));
    }
    Ok([x, y])
}

fn non_negative_index(value: Option<&Value>, name: &str) -> Result<i64, ComputerUseSafetyError> {
    let Some(n) = value.and_then(is_safe_integer) else {
        return fail("invalid_element", format!("{name} must be a zero-based non-negative integer."));
    };
    if n < 0 {
        return fail("invalid_element", format!("{name} must be a zero-based non-negative integer."));
    }
    Ok(n)
}

fn canonical_modifiers(value: Option<&Value>) -> Result<Option<Vec<String>>, ComputerUseSafetyError> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(arr) = val.as_array() else {
        return fail("invalid_modifiers", "modifiers must be an array containing at most four keys.");
    };
    if arr.len() > 4 {
        return fail("invalid_modifiers", "modifiers must be an array containing at most four keys.");
    }
    let mut set = BTreeSet::new();
    for raw in arr {
        let Some(s) = raw.as_str() else {
            return fail("invalid_modifiers", "Every modifier must be a string.");
        };
        let lower = js_trim(s).to_lowercase();
        let canonical = key_alias(&lower);
        if !MODIFIERS.contains(&canonical) {
            return fail("invalid_modifiers", format!("Unsupported modifier {s}."));
        }
        set.insert(canonical.to_owned());
    }
    let mut out: Vec<String> = set.into_iter().collect();
    out.sort_by_key(|m| modifier_rank(m));
    Ok(Some(out))
}

/// `ParsedKeyChord`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedKeyChord {
    /// Non-modifier key name (lowercase).
    pub key: String,
    /// Canonical sorted modifiers.
    pub modifiers: Vec<String>,
}

/// Parses and validates a Computer Use key chord (`parseComputerUseKeyChord`).
pub fn parse_computer_use_key_chord(value: Option<&Value>) -> Result<ParsedKeyChord, ComputerUseSafetyError> {
    let Some(raw) = value.and_then(Value::as_str).filter(|s| !js_trim(s).is_empty()) else {
        return fail("invalid_keys", "key requires a non-empty keys chord.");
    };
    let parts: Vec<String> = raw
        .split('+')
        .map(|part| js_trim(part).to_lowercase())
        .filter(|part| !part.is_empty())
        .map(|part| key_alias(&part).to_owned())
        .collect();
    let keys: Vec<&String> = parts.iter().filter(|p| !MODIFIERS.contains(&p.as_str())).collect();
    if keys.len() != 1 {
        return fail("invalid_keys", "keys must contain exactly one non-modifier key.");
    }
    let combo: BTreeSet<&str> = parts.iter().map(String::as_str).collect();
    for blocked in BLOCKED_KEY_COMBOS {
        if blocked.iter().all(|part| combo.contains(*part)) {
            return fail("blocked_key_combo", "That destructive system shortcut is blocked by Aiden.");
        }
    }
    let mut modifiers: Vec<String> = parts
        .iter()
        .filter(|p| MODIFIERS.contains(&p.as_str()))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    modifiers.sort_by_key(|m| modifier_rank(m));
    Ok(ParsedKeyChord { key: keys[0].clone(), modifiers })
}

fn validate_typed_text(value: Option<&Value>, typed_as_keys: bool) -> Result<String, ComputerUseSafetyError> {
    let Some(text) = value.and_then(Value::as_str) else {
        return fail("invalid_text", "type requires text.");
    };
    if text.encode_utf16().count() > APPROVAL_PAYLOAD_MAX_CHARS {
        return fail(
            "payload_too_large",
            "type and set_value payloads are limited to 4,000 characters for approval safety.",
        );
    }
    if typed_as_keys && text.chars().any(|c| matches!(c, '\n' | '\r' | '\t')) {
        return fail(
            "blocked_text",
            "Line breaks and tabs are not typed through Computer Use because cua-driver sends them as Return and Tab. Type the text without them, then send Return or Tab with the key action.",
        );
    }
    let nfkc = ComposingNormalizerBorrowed::new_nfkc().normalize(text);
    let no_cont = LINE_CONTINUATION.replace_all(&nfkc, "");
    let unquoted = QUOTED_EXEC.replace_all(&no_cont, "$2");
    let collapsed = WS_RUNS.replace_all(&unquoted, " ");
    let policy_text = js_trim(&collapsed);
    if BLOCKED_CURL_PIPE.is_match(policy_text) || BLOCKED_FORK_BOMB.is_match(policy_text) {
        return fail("blocked_text", "Dangerous shell-like text cannot be typed through Computer Use.");
    }
    let lower = policy_text.to_lowercase();
    let shell_tokens: Vec<&str> = SHELL_TOKEN_RE.find_iter(&lower).map(|m| m.as_str()).collect();
    for (index, token) in shell_tokens.iter().enumerate() {
        let executable = token.rsplit('/').next().unwrap_or(token);
        if executable != "rm" {
            continue;
        }
        let mut recursive = false;
        let mut forced = false;
        let mut targets_root = false;
        for arg in &shell_tokens[index + 1..] {
            if *arg == "--" {
                continue;
            }
            if *arg == "--recursive" {
                recursive = true;
            } else if *arg == "--force" {
                forced = true;
            } else if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
                let flags = &arg[1..];
                recursive |= flags.contains('r') || flags.contains('R');
                forced |= flags.contains('f');
            } else if *arg == "/" || *arg == "/*" {
                targets_root = true;
            }
        }
        if recursive && forced && targets_root {
            return fail("blocked_text", "Dangerous shell-like text cannot be typed through Computer Use.");
        }
    }
    Ok(text.to_owned())
}

fn require_exclusive_target(source: &Object) -> Result<(), ComputerUseSafetyError> {
    let has_element = source.contains_key("element");
    let has_coordinate = source.contains_key("coordinate");
    if has_element == has_coordinate {
        return fail("invalid_target", "Provide exactly one of element or coordinate.");
    }
    Ok(())
}

fn apply_delivery(
    source: &Object,
    target: &mut Object,
    required_foreground: Option<&str>,
) -> Result<(), ComputerUseSafetyError> {
    let delivery = match nullish(source, "delivery_mode") {
        Some(v) => v.as_str().unwrap_or(""),
        None => {
            if required_foreground.is_some() {
                "foreground"
            } else {
                "background"
            }
        }
    };
    if delivery != "background" && delivery != "foreground" {
        return fail("invalid_delivery", "delivery_mode must be background or foreground.");
    }
    if let Some(reason) = required_foreground
        && delivery != "foreground"
    {
        return fail("foreground_required", reason);
    }
    target.insert("delivery_mode", Value::from(delivery));
    let bring_to_front = source.get("bring_to_front") == Some(&Value::Bool(true));
    if bring_to_front && delivery != "foreground" {
        return fail("invalid_delivery", "bring_to_front requires foreground delivery.");
    }
    if bring_to_front {
        target.insert("bring_to_front", Value::Bool(true));
    }
    Ok(())
}

/// `source[key] ?? fallback`: JavaScript's nullish coalescing treats `null` like a missing key.
fn nullish<'a>(source: &'a Object, key: &str) -> Option<&'a Value> {
    source.get(key).filter(|v| !v.is_null())
}

fn copy_capture_after(source: &Object, target: &mut Object) {
    if source.get("capture_after") == Some(&Value::Bool(true)) {
        target.insert("capture_after", Value::Bool(true));
    }
}

/// Validates action-specific argument combinations and produces the normalized semantic shape
/// (`normalizeComputerUseArgs`).
pub fn normalize_computer_use_args(input: &Value) -> Result<Object, ComputerUseSafetyError> {
    let Some(source) = input.as_object() else {
        return fail("invalid_action", "Computer Use requires an action.");
    };
    let Some(action) = source.get("action").and_then(Value::as_str) else {
        return fail("invalid_action", "Computer Use requires an action.");
    };
    let Some(allowed_keys) = action_keys(action) else {
        return fail("invalid_action", format!("Unsupported Computer Use action {action}."));
    };
    for (key, _) in source.iter() {
        if key != "action" && !allowed_keys.contains(&key.as_str()) {
            let hint = if matches!(key.as_str(), "pid" | "window_id") && !matches!(action, "capture" | "list_windows") {
                format!(" {action} targets the last captured window automatically.")
            } else {
                String::new()
            };
            return fail("irrelevant_argument", format!("{key} is not valid for {action}.{hint}"));
        }
    }

    let mut result = Object::new();
    result.insert("action", Value::from(action));

    match action {
        "capture" => {
            let mode = match nullish(source, "mode") {
                None => "som",
                Some(v) => v.as_str().unwrap_or(""),
            };
            if mode != "som" && mode != "vision" && mode != "ax" {
                return fail("invalid_mode", "capture mode must be som, vision, or ax.");
            }
            result.insert("mode", Value::from(mode));
            if let Some(app_val) = source.get("app") {
                let Some(app_str) = app_val.as_str().filter(|s| !js_trim(s).is_empty()) else {
                    return fail("invalid_app", "app must be a non-empty string.");
                };
                result.insert("app", Value::from(js_trim(app_str)));
            }
            let has_pid = source.contains_key("pid");
            let has_window = source.contains_key("window_id");
            if has_pid != has_window {
                return fail("invalid_target", "pid and window_id must be supplied together.");
            }
            if has_pid {
                let pid = normalize_pid(source.get("pid"))?;
                let Some(wid) = source.get("window_id").and_then(is_safe_integer).filter(|n| *n > 0) else {
                    return fail("invalid_target", "window_id must be a positive integer.");
                };
                result.insert("pid", pid);
                result.insert("window_id", Value::from(wid));
            }
            let max_elements = match nullish(source, "max_elements") {
                None => 100,
                Some(v) => match is_safe_integer(v) {
                    Some(n) if (1..=1000).contains(&n) => n,
                    _ => return fail("invalid_max_elements", "max_elements must be an integer from 1 through 1000."),
                },
            };
            result.insert("max_elements", Value::from(max_elements));
            if let Some(query_val) = source.get("query") {
                let Some(query) =
                    query_val.as_str().filter(|q| q.encode_utf16().count() <= 256 && !js_trim(q).is_empty())
                else {
                    return fail("invalid_query", "query must be a non-empty string of at most 256 characters.");
                };
                if mode == "vision" {
                    return fail("invalid_query", "query needs mode som or ax, not vision.");
                }
                result.insert("query", Value::from(js_trim(query)));
            }
            if let Some(depth_val) = source.get("max_depth") {
                let Some(depth) = is_safe_integer(depth_val).filter(|n| (1..=64).contains(n)) else {
                    return fail("invalid_max_depth", "max_depth must be an integer from 1 through 64.");
                };
                if mode == "vision" {
                    return fail("invalid_max_depth", "max_depth needs mode som or ax, not vision.");
                }
                result.insert("max_depth", Value::from(depth));
            }
            if let Some(dim_val) = source.get("max_image_dimension") {
                let Some(dim) = is_safe_integer(dim_val).filter(|n| (256..=4096).contains(n)) else {
                    return fail(
                        "invalid_max_image_dimension",
                        "max_image_dimension must be an integer from 256 through 4096.",
                    );
                };
                result.insert("max_image_dimension", Value::from(dim));
            }
            if let Some(co_val) = source.get("changes_only") {
                let Some(co) = co_val.as_bool() else {
                    return fail("invalid_changes_only", "changes_only must be a boolean.");
                };
                if co {
                    if mode == "vision" {
                        return fail("invalid_changes_only", "changes_only needs mode som or ax, not vision.");
                    }
                    result.insert("changes_only", Value::Bool(true));
                }
            }
        }
        "click" | "double_click" | "right_click" | "middle_click" => {
            require_exclusive_target(source)?;
            if source.contains_key("element") {
                let idx = non_negative_index(source.get("element"), "element")?;
                result.insert("element", Value::from(idx));
            } else {
                let [x, y] = finite_coordinate(source.get("coordinate"), "coordinate")?;
                result.insert("coordinate", Value::Array(vec![Value::from(x), Value::from(y)]));
            }
            let forced_button = match action {
                "right_click" => "right",
                "middle_click" => "middle",
                _ => "left",
            };
            let button = match nullish(source, "button") {
                None => forced_button,
                Some(v) => v.as_str().unwrap_or(""),
            };
            if button != forced_button && action != "click" {
                return fail("invalid_button", format!("{action} only supports the {forced_button} button."));
            }
            if button != "left" && button != "right" && button != "middle" {
                return fail("invalid_button", "button must be left, right, or middle.");
            }
            result.insert("button", Value::from(button));
            let modifiers = canonical_modifiers(source.get("modifiers"))?;
            let has_mods = modifiers.as_ref().is_some_and(|m| !m.is_empty());
            if action == "double_click" && has_mods {
                return fail("unsupported_modifiers", "The pinned double_click contract does not accept modifiers.");
            }
            if has_mods && action == "right_click" && result.contains_key("element") {
                return fail(
                    "unsupported_modifiers",
                    "right_click modifiers apply only to pixel coordinates. Use coordinate instead of element.",
                );
            }
            if let Some(mods) = modifiers
                && !mods.is_empty()
            {
                result.insert("modifiers", Value::Array(mods.into_iter().map(Value::from).collect()));
            }
            apply_delivery(
                source,
                &mut result,
                if has_mods && action != "right_click" {
                    Some("A modified click needs foreground delivery on macOS.")
                } else {
                    None
                },
            )?;
            copy_capture_after(source, &mut result);
        }
        "drag" => {
            let has_from_el = source.contains_key("from_element");
            let has_from_coord = source.contains_key("from_coordinate");
            let has_to_el = source.contains_key("to_element");
            let has_to_coord = source.contains_key("to_coordinate");
            if has_from_el == has_from_coord || has_to_el == has_to_coord {
                return fail(
                    "invalid_drag",
                    "drag requires exactly one source and target, using element or coordinate for each.",
                );
            }
            if has_from_el {
                let idx = non_negative_index(source.get("from_element"), "from_element")?;
                result.insert("from_element", Value::from(idx));
            } else {
                let [x, y] = finite_coordinate(source.get("from_coordinate"), "from_coordinate")?;
                result.insert("from_coordinate", Value::Array(vec![Value::from(x), Value::from(y)]));
            }
            if has_to_el {
                let idx = non_negative_index(source.get("to_element"), "to_element")?;
                result.insert("to_element", Value::from(idx));
            } else {
                let [x, y] = finite_coordinate(source.get("to_coordinate"), "to_coordinate")?;
                result.insert("to_coordinate", Value::Array(vec![Value::from(x), Value::from(y)]));
            }
            let button = match nullish(source, "button") {
                None => "left",
                Some(v) => v.as_str().unwrap_or(""),
            };
            if button != "left" && button != "right" && button != "middle" {
                return fail("invalid_button", "button must be left, right, or middle.");
            }
            result.insert("button", Value::from(button));
            if let Some(mods) = canonical_modifiers(source.get("modifiers"))?
                && !mods.is_empty()
            {
                result.insert("modifiers", Value::Array(mods.into_iter().map(Value::from).collect()));
            }
            apply_delivery(source, &mut result, None)?;
            copy_capture_after(source, &mut result);
        }
        "scroll" => {
            let dir = source.get("direction").and_then(Value::as_str).unwrap_or("");
            if !matches!(dir, "up" | "down" | "left" | "right") {
                return fail("invalid_scroll", "scroll requires direction up, down, left, or right.");
            }
            result.insert("direction", Value::from(dir));
            let amount = match nullish(source, "amount") {
                None => 3,
                Some(v) => match is_safe_integer(v) {
                    Some(n) if (1..=50).contains(&n) => n,
                    _ => return fail("invalid_scroll", "scroll amount must be an integer from 1 through 50."),
                },
            };
            result.insert("amount", Value::from(amount));
            if source.contains_key("element") && source.contains_key("coordinate") {
                return fail("invalid_target", "scroll accepts either element or coordinate, not both.");
            }
            if source.contains_key("element") {
                let idx = non_negative_index(source.get("element"), "element")?;
                result.insert("element", Value::from(idx));
            }
            if source.contains_key("coordinate") {
                let [x, y] = finite_coordinate(source.get("coordinate"), "coordinate")?;
                result.insert("coordinate", Value::Array(vec![Value::from(x), Value::from(y)]));
            }
            apply_delivery(source, &mut result, None)?;
            copy_capture_after(source, &mut result);
        }
        "type" => {
            let text = validate_typed_text(source.get("text"), true)?;
            result.insert("text", Value::from(text));
            apply_delivery(source, &mut result, None)?;
            copy_capture_after(source, &mut result);
        }
        "key" => {
            let chord = parse_computer_use_key_chord(source.get("keys"))?;
            let mut joined = chord.modifiers;
            joined.push(chord.key);
            result.insert("keys", Value::from(joined.join("+")));
            if let Some(repeat_val) = source.get("repeat") {
                let Some(repeat) = is_safe_integer(repeat_val).filter(|n| (1..=MAX_KEY_REPEAT).contains(n)) else {
                    return fail("invalid_repeat", "repeat must be an integer from 1 through 20.");
                };
                if repeat > 1 {
                    result.insert("repeat", Value::from(repeat));
                }
            }
            apply_delivery(source, &mut result, None)?;
            copy_capture_after(source, &mut result);
        }
        "set_value" => {
            let idx = non_negative_index(source.get("element"), "element")?;
            result.insert("element", Value::from(idx));
            if source.get("value").and_then(Value::as_str).is_none() {
                return fail("invalid_value", "set_value requires value.");
            }
            let val = validate_typed_text(source.get("value"), false)?;
            result.insert("value", Value::from(val));
            copy_capture_after(source, &mut result);
        }
        "wait" => {
            let seconds = match nullish(source, "seconds") {
                None => 1.0,
                Some(v) => match v.as_f64() {
                    Some(n) if n.is_finite() && (0.0..=30.0).contains(&n) => n,
                    _ => return fail("invalid_wait", "wait seconds must be between 0 and 30."),
                },
            };
            result.insert("seconds", Value::from(seconds));
        }
        "list_apps" => copy_filter(source, "running_only", &mut result)?,
        "list_windows" => {
            if source.contains_key("pid") {
                result.insert("pid", normalize_pid(source.get("pid"))?);
            }
            if let Some(app_val) = source.get("app") {
                let Some(app) = app_val.as_str().map(js_trim).filter(|app| !app.is_empty()) else {
                    return fail("invalid_app", "app must be a non-empty string.");
                };
                result.insert("app", Value::from(app));
            }
            copy_filter(source, "on_screen_only", &mut result)?;
        }
        "verify" => {
            let Some(expect_arr) = source.get("expect").and_then(Value::as_array) else {
                return fail(
                    "invalid_predicate",
                    format!("verify requires one to {MAX_VERIFY_PREDICATES} expect predicates."),
                );
            };
            if expect_arr.is_empty() || expect_arr.len() > MAX_VERIFY_PREDICATES {
                return fail(
                    "invalid_predicate",
                    format!("verify requires one to {MAX_VERIFY_PREDICATES} expect predicates."),
                );
            }
            let normalized: Vec<Value> = expect_arr
                .iter()
                .enumerate()
                .map(|(i, p)| normalize_verify_predicate(p, i))
                .collect::<Result<Vec<_>, _>>()?;
            result.insert("expect", Value::Array(normalized));
            let mut stable_samples = None;
            if let Some(val) = source.get("stable_samples") {
                let Some(n) = is_safe_integer(val).filter(|n| (1..=5).contains(n)) else {
                    return fail("invalid_verify", "stable_samples must be an integer from 1 through 5.");
                };
                stable_samples = Some(n);
                result.insert("stable_samples", Value::from(n));
            }
            let mut timeout_ms = None;
            if let Some(val) = source.get("timeout_ms") {
                let Some(n) = is_safe_integer(val).filter(|n| (0..=10_000).contains(n)) else {
                    return fail("invalid_verify", "timeout_ms must be an integer from 0 through 10000.");
                };
                timeout_ms = Some(n);
                result.insert("timeout_ms", Value::from(n));
            }
            if timeout_ms == Some(0) && stable_samples.is_some_and(|s| s > 1) {
                return fail("invalid_verify", "timeout_ms 0 takes one sample, so stable_samples must be 1.");
            }
            if let Some(val) = source.get("include_screenshot") {
                let Some(b) = val.as_bool() else {
                    return fail("invalid_verify", "include_screenshot must be a boolean.");
                };
                if b {
                    result.insert("include_screenshot", Value::Bool(true));
                }
            }
        }
        "menu" => {
            let Some(path) = source.get("menu_path").and_then(Value::as_array) else {
                return fail("invalid_menu", "menu_path must list one to sixteen menu titles.");
            };
            if path.is_empty() || path.len() > 16 {
                return fail("invalid_menu", "menu_path must list one to sixteen menu titles.");
            }
            let mut segments = Vec::with_capacity(path.len());
            for seg in path {
                let Some(s) = seg.as_str().filter(|s| !js_trim(s).is_empty() && s.encode_utf16().count() <= 200) else {
                    return fail(
                        "invalid_menu",
                        "Every menu_path title must be a non-empty string of at most 200 characters.",
                    );
                };
                segments.push(js_trim(s).to_owned());
            }
            assert_menu_path_allowed(&segments)?;
            result.insert("menu_path", Value::Array(segments.into_iter().map(Value::from).collect()));
            apply_delivery(
                source,
                &mut result,
                Some("menu interacts with the target app's menu bar on macOS, so it is foreground-only."),
            )?;
            copy_capture_after(source, &mut result);
        }
        "set_window_frame" => {
            let x = frame_integer(source.get("x"), "x", -FRAME_LIMIT)?;
            let y = frame_integer(source.get("y"), "y", -FRAME_LIMIT)?;
            let w = frame_integer(source.get("width"), "width", 1)?;
            let h = frame_integer(source.get("height"), "height", 1)?;
            result.insert("x", Value::from(x));
            result.insert("y", Value::from(y));
            result.insert("width", Value::from(w));
            result.insert("height", Value::from(h));
            copy_capture_after(source, &mut result);
        }
        "focus_app" => {
            let Some(app) = source.get("app").and_then(Value::as_str).filter(|s| !js_trim(s).is_empty()) else {
                return fail("invalid_app", "focus_app requires a non-empty app name or bundle id.");
            };
            result.insert("app", Value::from(js_trim(app)));
            if source.get("raise_window") == Some(&Value::Bool(true)) {
                result.insert("raise_window", Value::Bool(true));
            }
            copy_capture_after(source, &mut result);
        }
        _ => return fail("invalid_action", format!("Unsupported Computer Use action {action}.")),
    }

    Ok(result)
}

/// Returns whether the Computer Use action requires approval (`computerUseNeedsApproval`).
#[must_use]
pub fn computer_use_needs_approval(args: &Object) -> bool {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    !COMPUTER_USE_READ_ONLY_ACTIONS.contains(&action)
}

/// JSON-encodes a typed payload for approval display (`summarizeTypedApprovalPayload`).
#[must_use]
pub fn summarize_typed_approval_payload(value: &str) -> String {
    aiden_json::to_string(&Value::from(value))
}

fn modifier_prefix(normalized: &Object) -> String {
    let Some(mods) = normalized.get("modifiers").and_then(Value::as_array) else {
        return String::new();
    };
    let parts: Vec<&str> = mods.iter().filter_map(Value::as_str).collect();
    if parts.is_empty() { String::new() } else { format!("{} ", parts.join("+")) }
}

fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.to_string(),
        Some(other) => aiden_json::to_string(other),
        None => "undefined".to_owned(),
    }
}

/// Human-readable approval summary (`summarizeComputerUseApproval`).
pub fn summarize_computer_use_approval(args: &Value) -> Result<String, ComputerUseSafetyError> {
    let normalized = normalize_computer_use_args(args)?;
    let foreground = if normalized.get("delivery_mode").and_then(Value::as_str) == Some("foreground") {
        " [VISIBLE FOREGROUND]"
    } else {
        ""
    };
    let after = if normalized.get("capture_after") == Some(&Value::Bool(true)) { " then capture" } else { "" };
    let action = normalized.get("action").and_then(Value::as_str).unwrap_or("");
    let summary = match action {
        "click" | "double_click" | "right_click" | "middle_click" => {
            let button = normalized.get("button").and_then(Value::as_str).unwrap_or("left");
            let btn_prefix =
                if action == "click" && button != "left" { format!("{button}-button ") } else { String::new() };
            let target_str = if let Some(el) = normalized.get("element") {
                format!("element {}", aiden_json::to_string(el))
            } else {
                format!("at {}", normalized.get("coordinate").map(aiden_json::to_string).unwrap_or_default())
            };
            format!("{}{btn_prefix}{action} {target_str}{foreground}{after}", modifier_prefix(&normalized))
        }
        "drag" => {
            let from = normalized
                .get("from_element")
                .map(aiden_json::to_string)
                .unwrap_or_else(|| normalized.get("from_coordinate").map(aiden_json::to_string).unwrap_or_default());
            let to = normalized
                .get("to_element")
                .map(aiden_json::to_string)
                .unwrap_or_else(|| normalized.get("to_coordinate").map(aiden_json::to_string).unwrap_or_default());
            let button = normalized.get("button").and_then(Value::as_str).unwrap_or("left");
            let btn_suffix = if button != "left" { format!(" with the {button} button") } else { String::new() };
            format!("{}drag {from} to {to}{btn_suffix}{foreground}{after}", modifier_prefix(&normalized))
        }
        "scroll" => {
            let dir = val_str(normalized.get("direction"));
            let amount = val_str(normalized.get("amount"));
            format!("scroll {dir} x{amount}{foreground}{after}")
        }
        "type" => {
            let text = normalized.get("text").and_then(Value::as_str).unwrap_or("");
            format!("type {}{foreground}{after}", summarize_typed_approval_payload(text))
        }
        "key" => {
            let keys = normalized.get("keys").map(aiden_json::to_string).unwrap_or_default();
            let times = normalized.get("repeat").and_then(Value::as_i64).map(|n| format!(" ×{n}")).unwrap_or_default();
            format!("press {keys}{times}{foreground}{after}")
        }
        "set_value" => {
            let el = val_str(normalized.get("element"));
            let val = normalized.get("value").and_then(Value::as_str).unwrap_or("");
            format!("set element {el} to {}{after}", summarize_typed_approval_payload(val))
        }
        "menu" => {
            let joined = normalized
                .get("menu_path")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" > "))
                .unwrap_or_default();
            format!("choose menu {}{foreground}{after}", aiden_json::to_string(&Value::from(joined)))
        }
        "set_window_frame" => {
            format!(
                "move and resize the window to x {}, y {}, {}\u{00d7}{} points{after}",
                val_str(normalized.get("x")),
                val_str(normalized.get("y")),
                val_str(normalized.get("width")),
                val_str(normalized.get("height")),
            )
        }
        "focus_app" => {
            let app = normalized.get("app").map(aiden_json::to_string).unwrap_or_default();
            let raise = if normalized.get("raise_window") == Some(&Value::Bool(true)) {
                " and bring it to front [VISIBLE FOREGROUND]"
            } else {
                " in the background"
            };
            format!("target {app}{raise}{after}")
        }
        other => other.to_owned(),
    };
    Ok(summary)
}

/// Bound window identity carried on an approval grant (`ComputerUseBoundTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputerUseBoundTarget {
    /// Target process id.
    pub pid: u64,
    /// Target window id.
    pub window_id: u64,
}

/// Prepared grant returned before approval is presented (`ComputerUseGrantPrepared`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerUseGrantPrepared {
    /// Active target revision when prepared.
    pub target_revision: u64,
    /// SHA-256 fingerprint of generation, revision, bound target, and normalized args.
    pub fingerprint: String,
    /// Optional bound window target (for `focus_app`).
    pub bound_target: Option<ComputerUseBoundTarget>,
}

/// Result of consuming a one-use grant (`ComputerUseGrantConsumed`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComputerUseGrantConsumed {
    /// Optional bound target captured at approval time.
    pub bound_target: Option<ComputerUseBoundTarget>,
}

#[derive(Debug, Clone)]
struct StoredGrant {
    fingerprint: String,
    bound_target: Option<ComputerUseBoundTarget>,
}

/// Per-generation, one-use approval capability ledger (`ComputerUseGrantLedger`).
pub struct ComputerUseGrantLedger {
    generation_id: String,
    target_revision: Arc<dyn Fn() -> u64 + Send + Sync>,
    grants: Mutex<BTreeMap<String, StoredGrant>>,
}

impl ComputerUseGrantLedger {
    /// Creates a new grant ledger bound to `generation_id` and `target_revision`.
    #[must_use]
    pub fn new(generation_id: impl Into<String>, target_revision: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self { generation_id: generation_id.into(), target_revision, grants: Mutex::new(BTreeMap::new()) }
    }

    /// Prepares a grant fingerprint for a mutating Computer Use call.
    pub fn prepare(
        &self,
        args: &Value,
        bound_target: Option<ComputerUseBoundTarget>,
    ) -> Result<ComputerUseGrantPrepared, ComputerUseSafetyError> {
        let normalized = normalize_computer_use_args(args)?;
        if !computer_use_needs_approval(&normalized) {
            return fail("approval_invalid", "A read-only Computer Use action does not need approval.");
        }
        let rev = (self.target_revision)();
        Ok(ComputerUseGrantPrepared {
            target_revision: rev,
            fingerprint: self.fingerprint(&normalized, rev, bound_target),
            bound_target,
        })
    }

    /// Issues a one-use authorization for `tool_call_id` matching `prepared`.
    pub fn authorize(
        &self,
        tool_call_id: &str,
        args: &Value,
        prepared: &ComputerUseGrantPrepared,
    ) -> Result<(), ComputerUseSafetyError> {
        let normalized = normalize_computer_use_args(args)?;
        if !computer_use_needs_approval(&normalized) {
            return Ok(());
        }
        let mut grants = self.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if tool_call_id.is_empty() || grants.contains_key(tool_call_id) {
            return fail("approval_invalid", "Computer Use approval could not be issued safely.");
        }
        let current_rev = (self.target_revision)();
        if prepared.target_revision != current_rev
            || prepared.fingerprint != self.fingerprint(&normalized, prepared.target_revision, prepared.bound_target)
        {
            return fail(
                "approval_expired",
                "The Computer Use target or action changed after the approval prompt. Capture and approve it again.",
            );
        }
        grants.insert(
            tool_call_id.to_owned(),
            StoredGrant { fingerprint: prepared.fingerprint.clone(), bound_target: prepared.bound_target },
        );
        Ok(())
    }

    /// Consumes the one-use authorization for `tool_call_id`.
    pub fn consume(
        &self,
        tool_call_id: &str,
        args: &Value,
    ) -> Result<ComputerUseGrantConsumed, ComputerUseSafetyError> {
        let normalized = normalize_computer_use_args(args)?;
        if !computer_use_needs_approval(&normalized) {
            return Ok(ComputerUseGrantConsumed::default());
        }
        let expected = self.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(tool_call_id);
        let current_rev = (self.target_revision)();
        let Some(expected) = expected else {
            return fail(
                "approval_required",
                "This Computer Use action was not approved, changed after approval, or was already used.",
            );
        };
        if expected.fingerprint != self.fingerprint(&normalized, current_rev, expected.bound_target) {
            return fail(
                "approval_required",
                "This Computer Use action was not approved, changed after approval, or was already used.",
            );
        }
        Ok(ComputerUseGrantConsumed { bound_target: expected.bound_target })
    }

    /// Clears all pending grants.
    pub fn clear(&self) {
        self.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    /// Returns how many unused grants are currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len()
    }

    /// Returns whether no unused grants are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn fingerprint(&self, args: &Object, target_revision: u64, bound_target: Option<ComputerUseBoundTarget>) -> String {
        let mut obj = Object::new();
        obj.insert("generation", Value::from(self.generation_id.as_str()));
        obj.insert("targetRevision", Value::from(target_revision as f64));
        if let Some(bt) = bound_target {
            let mut bt_obj = Object::new();
            bt_obj.insert("pid", Value::from(bt.pid as f64));
            bt_obj.insert("windowId", Value::from(bt.window_id as f64));
            obj.insert("boundTarget", Value::Object(bt_obj));
        }
        obj.insert("args", Value::Object(args.clone()));
        let canonical = canonical_json(&Value::Object(obj)).unwrap_or_default();
        let digest = Sha256::digest(canonical.as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
}
