//! Step recaps the timeline projects onto completed tool steps.
//!
//! `renderer/shared/produced-file.ts` and the `parseBrowserRecordingRecap` part of
//! `renderer/shared/browser-recording.ts` port here because the timeline is their first Rust
//! reader. Recaps whose parsers belong to other crates (an `ask_user_question` questionnaire, a
//! `web_fetch` extraction, a `check_back` time) are injected through [`StepRecaps`].

use std::sync::{LazyLock, OnceLock};

use aiden_json::{Object, Value};
use regex::Regex;

use crate::js::{num, safe_int, str_at};

/// `ASK_USER_QUESTION_TOOL_NAME`.
pub const ASK_USER_QUESTION_TOOL_NAME: &str = "ask_user_question";
/// `WEB_FETCH_TOOL_NAME`.
pub const WEB_FETCH_TOOL_NAME: &str = "web_fetch";
/// `BROWSER_RECORDING_STOP_TOOL_NAME`.
pub const BROWSER_RECORDING_STOP_TOOL_NAME: &str = "browser_recording_stop";
/// `CHECK_BACK_TOOL_NAME`.
pub const CHECK_BACK_TOOL_NAME: &str = "check_back";
/// `PROPOSE_GOAL_TOOL_NAME`.
pub const PROPOSE_GOAL_TOOL_NAME: &str = "propose_goal";
/// `CHILD_CHATS_TOOL_NAME`.
pub const CHILD_CHATS_TOOL_NAME: &str = "child_chats";
/// `SUBMIT_RESULT_TOOL_NAME`.
pub const SUBMIT_RESULT_TOOL_NAME: &str = "submit_result";

/// `IMAGE_ASPECT_RATIOS` (`renderer/shared/image-generation/aspect-ratio.ts`).
pub const IMAGE_ASPECT_RATIOS: [&str; 7] = ["1:1", "16:9", "9:16", "4:3", "3:4", "3:2", "2:3"];
/// `IMAGE_GENERATION_PROVIDER_IDS` (`renderer/shared/image-generation/types.ts`).
pub const IMAGE_GENERATION_PROVIDER_IDS: [&str; 3] = ["openrouter", "replicate", "fal"];

/// `BROWSER_RECORDING_MIME_TYPES`.
pub const BROWSER_RECORDING_MIME_TYPES: [&str; 2] = ["video/mp4", "video/webm"];
/// `BROWSER_RECORDING_MAX_BYTES`.
pub const BROWSER_RECORDING_MAX_BYTES: f64 = 128.0 * 1024.0 * 1024.0;
/// `BROWSER_RECORDING_MAX_DURATION_MS`.
pub const BROWSER_RECORDING_MAX_DURATION_MS: f64 = 6.0 * 60_000.0;

static BROWSER_RECORDING_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^recording-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").ok());

/// `isImageAspectRatio`.
pub fn is_image_aspect_ratio(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|ratio| IMAGE_ASPECT_RATIOS.contains(&ratio))
}

/// `isImageGenerationProviderId`.
pub fn is_image_generation_provider_id(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|id| IMAGE_GENERATION_PROVIDER_IDS.contains(&id))
}

/// `isBrowserRecordingId`.
pub fn is_browser_recording_id(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|id| BROWSER_RECORDING_ID.as_ref().is_some_and(|regex| regex.is_match(id)))
}

/// `parseProducedFile`: `{ relativePath, operation, bytes }` for a host-confirmed write or edit.
pub fn parse_produced_file(value: Option<&Value>, tool_name: &str) -> Option<Value> {
    let file = value?.as_object()?;
    let expected = match tool_name {
        "write_file" => "written",
        "edit_file" => "edited",
        _ => return None,
    };
    if str_at(file, "operation") != Some(expected) {
        return None;
    }
    let relative_path = file.get("relativePath")?.as_js_string()?;
    let text = relative_path.as_str();
    if text.is_empty() || relative_path.utf16_len() > 480 || text.chars().count() > 240 {
        return None;
    }
    if text.chars().any(|character| character == '\\' || u32::from(character) < 32 || u32::from(character) == 127)
        || text.starts_with('~')
        || text.starts_with('/')
        || windows_drive_slash(text)
        || text.split('/').any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    let bytes = safe_int(file.get("bytes")).filter(|bytes| (0.0..=1_000_000_000.0).contains(bytes))?;
    let mut out = Object::new();
    out.insert("relativePath", Value::String(relative_path.clone()));
    out.insert("operation", Value::from(expected));
    out.insert("bytes", num(bytes));
    Some(Value::Object(out))
}

/// `/^[A-Za-z]:\//u`.
fn windows_drive_slash(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

/// `parseBrowserRecordingRecap`: the recap with exactly `id`, `mimeType`, `durationMs` and
/// `sizeBytes`, or `None`.
pub fn parse_browser_recording_recap(value: Option<&Value>) -> Option<Value> {
    let input = value?.as_object()?;
    if input.len() != 4 || !["id", "mimeType", "durationMs", "sizeBytes"].iter().all(|key| input.contains_key(key)) {
        return None;
    }
    if !is_browser_recording_id(input.get("id")) {
        return None;
    }
    let mime_type = str_at(input, "mimeType").filter(|mime| BROWSER_RECORDING_MIME_TYPES.contains(mime))?;
    let duration =
        safe_int(input.get("durationMs")).filter(|ms| (0.0..=BROWSER_RECORDING_MAX_DURATION_MS).contains(ms))?;
    let size = safe_int(input.get("sizeBytes")).filter(|bytes| (1.0..=BROWSER_RECORDING_MAX_BYTES).contains(bytes))?;
    let mut out = Object::new();
    out.insert("id", input.get("id")?.clone());
    out.insert("mimeType", Value::from(mime_type));
    out.insert("durationMs", num(duration));
    out.insert("sizeBytes", num(size));
    Some(Value::Object(out))
}

/// Parsers for recaps whose contracts other crates own. Every method defaults to "not
/// recognized", which leaves the recap off the step (and makes a stored step that carries one
/// fail to parse).
pub trait StepRecaps: Send + Sync {
    /// `parseAskUserQuestionRecap` (`renderer/shared/ask-user-question.ts`).
    fn questionnaire(&self, _value: &Value) -> Option<Value> {
        None
    }
    /// `parseWebExtractRecap` (`renderer/shared/web-extract.ts`).
    fn extraction(&self, _value: &Value) -> Option<Value> {
        None
    }
    /// `checkBackWhen(fireAt, now)` (`renderer/shared/check-backs.ts`): the settled
    /// `check_back` row's time.
    fn check_back_when(&self, _fire_at: f64, _now: f64) -> Option<String> {
        None
    }
}

/// No injected recap parsers.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRecaps;

impl StepRecaps for NoRecaps {}

static INSTALLED: OnceLock<&'static dyn StepRecaps> = OnceLock::new();

/// Gives this process its recap parsers, which crates above this one own. The desktop and
/// `aiden serve` call it before they open a chat store; the first call wins.
pub fn install_step_recaps(recaps: &'static dyn StepRecaps) {
    INSTALLED.set(recaps).ok();
}

/// The parsers given to [`install_step_recaps`], or [`NoRecaps`] before that call.
#[derive(Debug, Clone, Copy, Default)]
pub struct InstalledRecaps;

impl InstalledRecaps {
    fn get() -> &'static dyn StepRecaps {
        INSTALLED.get().copied().unwrap_or(&NoRecaps)
    }
}

impl StepRecaps for InstalledRecaps {
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        Self::get().questionnaire(value)
    }
    fn extraction(&self, value: &Value) -> Option<Value> {
        Self::get().extraction(value)
    }
    fn check_back_when(&self, fire_at: f64, now: f64) -> Option<String> {
        Self::get().check_back_when(fire_at, now)
    }
}
