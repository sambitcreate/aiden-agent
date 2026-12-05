//! `safeToolDescriptor`, `safeToolIssueDetails` and the label/target/detail sanitizers of
//! `main/services/generation-timeline.ts`.

use std::sync::LazyLock;

use aiden_json::{JsString, Object, Value};
use regex::Regex;

use crate::js::{collapse_whitespace, field, len16, num, safe_int, slice16, trim_js};
use crate::recaps::{
    CHECK_BACK_TOOL_NAME, CHILD_CHATS_TOOL_NAME, PROPOSE_GOAL_TOOL_NAME, SUBMIT_RESULT_TOOL_NAME,
    is_image_aspect_ratio, is_image_generation_provider_id,
};

pub(crate) const MAX_TOOL_NAME_LENGTH: usize = 80;
pub(crate) const MAX_TARGET_LENGTH: usize = 240;
pub(crate) const MAX_DETAIL_LENGTH: usize = 120;
/// The wire limit native clients and the renderer enforce on a step label (UTF-16 units).
pub(crate) const MAX_LABEL_LENGTH: usize = 120;
pub(crate) const MAX_LINE_CHANGE_COUNT: f64 = 100_000_000.0;

fn compile(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static TOOL_NAME_UNSAFE: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r"[^\p{L}\p{N}_:.\-]+"));
static TOOL_NAME_WORD_BREAK: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r"[_:.\-]+"));
static URL_WITH_SCHEME: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r"(?i)^[a-z][a-z\d+.\-]*://"));
static IMAGE_MODEL_ID: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r"^[A-Za-z0-9][A-Za-z0-9._:/\-]*$"));
// JavaScript's `.` stops at line terminators.
static SUBAGENT_BUDGET: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"(?i)Subagent (?:generation )?tree [^\n\r\u{2028}\u{2029}]*budget exhausted"));
static SUBAGENT_WIDEN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(r"(?i)subagent [^\n\r\u{2028}\u{2029}]*capability request[^\n\r\u{2028}\u{2029}]*cannot widen")
});
static SUBAGENT_INVALID: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"(?i)invalid subagent capability request"));

fn matches(regex: &LazyLock<Option<Regex>>, text: &str) -> bool {
    regex.as_ref().is_some_and(|regex| regex.is_match(text))
}

/// `SafeToolDescriptor`: the renderer-safe fields the activity feed reads for a call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SafeToolDescriptor {
    /// Activity label.
    pub label: JsString,
    /// A workspace-relative file or directory.
    pub target: Option<JsString>,
    /// The single-line object of the action.
    pub detail: Option<JsString>,
}

impl SafeToolDescriptor {
    fn label(label: &str) -> Self {
        Self { label: JsString::from(label), target: None, detail: None }
    }

    fn with_target(mut self, target: Option<JsString>) -> Self {
        self.target = target;
        self
    }

    fn with_detail(mut self, detail: Option<JsString>) -> Self {
        self.detail = detail;
        self
    }

    /// The descriptor as `JSON.stringify` sees it (`label`, `target`, `detail`; absent fields
    /// omitted).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("label", Value::String(self.label.clone()));
        if let Some(target) = &self.target {
            out.insert("target", Value::String(target.clone()));
        }
        if let Some(detail) = &self.detail {
            out.insert("detail", Value::String(detail.clone()));
        }
        Value::Object(out)
    }
}

/// `SafeToolIssueCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SafeToolIssueCode {
    /// `approval-background`.
    ApprovalBackground,
    /// `approval-cancelled`.
    ApprovalCancelled,
    /// `approval-unavailable`.
    ApprovalUnavailable,
    /// `subagent-budget-exhausted`.
    SubagentBudgetExhausted,
    /// `subagent-capability-invalid`.
    SubagentCapabilityInvalid,
}

impl SafeToolIssueCode {
    /// All codes.
    pub const ALL: [Self; 5] = [
        Self::ApprovalBackground,
        Self::ApprovalCancelled,
        Self::ApprovalUnavailable,
        Self::SubagentBudgetExhausted,
        Self::SubagentCapabilityInvalid,
    ];

    /// The wire code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApprovalBackground => "approval-background",
            Self::ApprovalCancelled => "approval-cancelled",
            Self::ApprovalUnavailable => "approval-unavailable",
            Self::SubagentBudgetExhausted => "subagent-budget-exhausted",
            Self::SubagentCapabilityInvalid => "subagent-capability-invalid",
        }
    }

    /// `SAFE_TOOL_ISSUE_DETAILS[code]`: the step detail a code renders as.
    pub fn detail(self) -> &'static str {
        match self {
            Self::ApprovalBackground => "approval unavailable while the response continues in the background",
            Self::ApprovalCancelled => "cancelled before approval",
            Self::ApprovalUnavailable => "approval request could not be presented; return to the chat and retry",
            Self::SubagentBudgetExhausted => "budget exhausted; start a new parent turn with narrower tasks",
            Self::SubagentCapabilityInvalid => "capability request was invalid; retry with the shown capability schema",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|candidate| candidate.as_str() == code)
    }
}

/// `safeLineChanges`: `{ additions, deletions }` from a write/edit result's `file_line_changes`.
pub(crate) fn safe_line_changes(tool_name: &str, value: Option<&Value>) -> Option<Value> {
    if tool_name != "write_file" && tool_name != "edit_file" {
        return None;
    }
    let details = value?;
    if field(details, "kind").and_then(Value::as_str) != Some("file_line_changes")
        || field(details, "version").and_then(Value::as_f64) != Some(1.0)
    {
        return None;
    }
    let count = |key: &str| safe_int(field(details, key)).filter(|n| (0.0..=MAX_LINE_CHANGE_COUNT).contains(n));
    let additions = count("additions")?;
    let deletions = count("deletions")?;
    let mut out = Object::new();
    out.insert("additions", num(additions));
    out.insert("deletions", num(deletions));
    Some(Value::Object(out))
}

/// `safeToolIssue`: the detail text of a `safe_tool_issue` result.
pub(crate) fn safe_tool_issue(value: Option<&Value>) -> Option<&'static str> {
    let details = value?;
    if field(details, "kind").and_then(Value::as_str) != Some("safe_tool_issue")
        || field(details, "version").and_then(Value::as_f64) != Some(1.0)
    {
        return None;
    }
    field(details, "code").and_then(Value::as_str).and_then(SafeToolIssueCode::from_code).map(SafeToolIssueCode::detail)
}

/// `safeFormFillOutcome`: a count-only summary of a `form_fill` result.
pub(crate) fn safe_form_fill_outcome(value: Option<&Value>) -> Option<String> {
    let details = value?;
    let count = |key: &str| safe_int(field(details, key));
    let filled = count("filled")?;
    let mut parts = vec![format!("{} filled", aiden_json::js_number_to_string(filled))];
    let truthy = |n: Option<f64>| n.filter(|n| *n != 0.0);
    if let Some(satisfied) = truthy(count("alreadySatisfied")) {
        parts.push(format!("{} already satisfied", aiden_json::js_number_to_string(satisfied)));
    }
    if let Some(review) = truthy(count("needsReview")) {
        let suffix = if review == 1.0 { "s" } else { "" };
        parts.push(format!("{} need{suffix} review", aiden_json::js_number_to_string(review)));
    }
    if let Some(failed) = truthy(count("failed")) {
        parts.push(format!("{} failed", aiden_json::js_number_to_string(failed)));
    }
    if let Some(not_attempted) = truthy(count("notAttempted")) {
        parts.push(format!("{} not attempted", aiden_json::js_number_to_string(not_attempted)));
    }
    if field(details, "stoppedEarly") == Some(&Value::Bool(true)) {
        parts.push("stopped early".to_owned());
    }
    Some(parts.join(" · "))
}

fn first_tool_result_text(result: Option<&Value>) -> Option<&str> {
    let content = field(result?, "content")?.as_array()?;
    content.iter().find_map(|candidate| {
        if field(candidate, "type").and_then(Value::as_str) == Some("text") {
            field(candidate, "text").and_then(Value::as_str)
        } else {
            None
        }
    })
}

/// `safeToolIssueDetails`: converts only recognized host failures to codes; raw result text is
/// never kept. `status` is `"failed"`, `"blocked"` or `"cancelled"`.
pub fn safe_tool_issue_details(tool_name: &str, status: &str, result: Option<&Value>) -> Option<SafeToolIssueCode> {
    let text = first_tool_result_text(result);
    match status {
        "blocked" => match text? {
            "Approval is unavailable while this response continues in the background. Return to the chat and retry the action." => {
                Some(SafeToolIssueCode::ApprovalBackground)
            }
            "Aiden could not present the approval request. Return to the chat and retry the action." => {
                Some(SafeToolIssueCode::ApprovalUnavailable)
            }
            "The action was cancelled before approval." => Some(SafeToolIssueCode::ApprovalCancelled),
            _ => None,
        },
        "failed" if tool_name == "subagent" => {
            let text = text.filter(|text| !text.is_empty())?;
            if matches(&SUBAGENT_BUDGET, text) {
                Some(SafeToolIssueCode::SubagentBudgetExhausted)
            } else if matches(&SUBAGENT_WIDEN, text) || matches(&SUBAGENT_INVALID, text) {
                Some(SafeToolIssueCode::SubagentCapabilityInvalid)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `{ kind: "safe_tool_issue", version: 1, code }`.
pub fn safe_tool_issue_value(code: SafeToolIssueCode) -> Value {
    let mut out = Object::new();
    out.insert("kind", Value::from("safe_tool_issue"));
    out.insert("version", num(1.0));
    out.insert("code", Value::from(code.as_str()));
    Value::Object(out)
}

/// `safeToolName`.
pub(crate) fn safe_tool_name(value: &str) -> JsString {
    let replaced = match TOOL_NAME_UNSAFE.as_ref() {
        Some(regex) => regex.replace_all(value, " ").into_owned(),
        None => value.to_owned(),
    };
    let cleaned = slice16(aiden_shared::js::trim(&replaced), MAX_TOOL_NAME_LENGTH);
    if cleaned.utf16_len() == 0 { JsString::from("tool") } else { cleaned }
}

/// `WINDOWS_ABSOLUTE_PATH`: `/^[a-z]:[\\/]/iu`.
pub(crate) fn windows_absolute(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'/' || bytes[2] == b'\\')
        || windows_absolute_folded(text)
}

/// `/[a-z]/iu` also matches U+017F and U+212A, which fold to `s` and `k`.
fn windows_absolute_folded(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some('\u{17f}' | '\u{212a}'))
        && chars.next() == Some(':')
        && matches!(chars.next(), Some('/' | '\\'))
}

/// `safeRelativeTarget`.
pub(crate) fn safe_relative_target(value: Option<&Value>) -> Option<JsString> {
    let text = value?.as_str()?;
    let filtered: String = text
        .replace('\\', "/")
        .chars()
        .filter(|character| u32::from(*character) > 31 && u32::from(*character) != 127)
        .collect();
    let cleaned = aiden_shared::js::trim(&filtered);
    if cleaned.is_empty() || cleaned.starts_with('/') || cleaned.starts_with('~') || windows_absolute(cleaned) {
        return None;
    }
    let segments: Vec<&str> = cleaned.split('/').filter(|segment| !segment.is_empty() && *segment != ".").collect();
    if segments.contains(&"..") {
        return None;
    }
    let joined = slice16(&segments.join("/"), MAX_TARGET_LENGTH);
    (joined.utf16_len() > 0).then_some(joined)
}

/// `safeDetail`: one printable feed line of at most 120 UTF-16 units.
pub(crate) fn safe_detail(value: Option<&Value>) -> Option<JsString> {
    let text = value?.as_str()?;
    let flat: String = text
        .chars()
        .map(|character| if u32::from(character) < 32 || u32::from(character) == 127 { ' ' } else { character })
        .collect();
    let collapsed = collapse_whitespace(&flat);
    let cleaned = trim_js(&slice16(aiden_shared::js::trim(&collapsed), MAX_DETAIL_LENGTH));
    (cleaned.utf16_len() > 0).then_some(cleaned)
}

fn safe_web_host(value: Option<&Value>) -> Option<JsString> {
    let input = aiden_shared::js::trim(value?.as_str()?);
    let candidate = if matches(&URL_WITH_SCHEME, input) { input.to_owned() } else { format!("https://{input}") };
    let url = url::Url::parse(&candidate).ok()?;
    let host = url.host_str().unwrap_or("").to_owned();
    safe_detail(Some(&Value::from(host)))
}

fn safe_image_model_target(provider: Option<&Value>, model: Option<&Value>) -> Option<JsString> {
    if !is_image_generation_provider_id(provider) {
        return None;
    }
    let provider = provider?.as_str()?;
    let model = model?.as_str()?;
    if !matches(&IMAGE_MODEL_ID, model) || model.contains("..") || model.contains("//") || model.ends_with('/') {
        return None;
    }
    let target = format!("{provider}/{model}");
    (len16(&target) <= MAX_TARGET_LENGTH).then(|| JsString::from(target))
}

/// `safeLabel`: one printable line within the step-label limit, never splitting a surrogate pair.
pub(crate) fn safe_label(value: Option<&str>) -> Option<JsString> {
    let value = value.filter(|value| !value.is_empty())?;
    let flat: String = value
        .chars()
        .map(|character| {
            let code = u32::from(character);
            if code < 32 || (127..160).contains(&code) || code == 0x2028 || code == 0x2029 { ' ' } else { character }
        })
        .collect();
    let collapsed = collapse_whitespace(&flat);
    let flat = aiden_shared::js::trim(&collapsed);
    let mut label = String::new();
    let mut length = 0;
    for character in flat.chars() {
        let width = character.len_utf16();
        if length + width > MAX_LABEL_LENGTH {
            break;
        }
        label.push(character);
        length += width;
    }
    let label = aiden_shared::js::trim(&label);
    (!label.is_empty()).then(|| JsString::from(label))
}

fn title_case_tool_name(tool_name: &str) -> String {
    let safe = safe_tool_name(tool_name);
    let text = safe.as_str();
    let words: Vec<String> = match TOOL_NAME_WORD_BREAK.as_ref() {
        Some(regex) => regex.split(text).filter(|word| !word.is_empty()).map(capitalize).collect(),
        None => vec![capitalize(text)],
    };
    words.join(" ")
}

/// `word.charAt(0).toUpperCase() + word.slice(1)`: only a BMP first character changes.
fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) if first.len_utf16() == 1 => first.to_uppercase().chain(chars).collect(),
        Some(first) => std::iter::once(first).chain(chars).collect(),
        None => String::new(),
    }
}

fn non_nullish<'a>(values: &'a Object, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| values.get(key).filter(|value| !value.is_null()))
}

/// `safeToolDescriptor`: projects a tool call onto the renderer-safe fields the activity feed
/// reads. `detail` is opt-in per tool; shell commands and file contents never are.
pub fn safe_tool_descriptor(tool_name: &str, args: Option<&Value>) -> SafeToolDescriptor {
    let empty = Object::new();
    let values = args.and_then(Value::as_object).unwrap_or(&empty);
    let get = |key: &str| values.get(key);
    let is = |key: &str, expected: &str| get(key).and_then(Value::as_str) == Some(expected);
    let path = safe_relative_target(non_nullish(values, &["path", "filePath", "directory"]));
    let plain = SafeToolDescriptor::label;
    match tool_name {
        "read_file" => plain("Read file").with_target(path),
        "list_dir" => plain("List directory").with_target(path),
        "glob" => plain("Find files").with_detail(safe_detail(get("pattern"))),
        "grep" => plain("Search files").with_target(path).with_detail(safe_detail(get("pattern"))),
        "write_file" => plain("Write file").with_target(path),
        "edit_file" => plain("Edit file").with_target(path),
        "display_image" => plain("Display image").with_target(path),
        "render_artifact" => plain("Render artifact").with_detail(safe_detail(get("title"))),
        "render_ui" => plain("Draw visual").with_detail(safe_detail(get("title"))),
        "run_command" => plain("Run command").with_detail(safe_detail(get("description"))),
        "background_job" => {
            let label = if is("action", "start") {
                "Start background job"
            } else if is("action", "stop") {
                "Stop background job"
            } else if is("action", "read") {
                "Read background job output"
            } else {
                "List background jobs"
            };
            let detail = if is("action", "start") { safe_detail(get("description")) } else { None };
            plain(label).with_detail(detail)
        }
        "follow_pull_request" => plain(if is("action", "stop") {
            "Stop following pull request"
        } else if is("action", "list") {
            "List followed pull requests"
        } else {
            "Follow pull request"
        }),
        PROPOSE_GOAL_TOOL_NAME => plain("Suggest a goal").with_detail(safe_detail(get("objective"))),
        CHECK_BACK_TOOL_NAME => plain(if is("action", "list") {
            "List check-backs"
        } else if is("action", "cancel") {
            "Cancel check-back"
        } else {
            "Set check-back"
        }),
        CHILD_CHATS_TOOL_NAME => {
            let count = get("chats").and_then(Value::as_array).map_or(0, Vec::len);
            match get("action").and_then(Value::as_str) {
                Some("start") => {
                    let descriptor = plain(if count == 1 { "Start a chat" } else { "Start chats" });
                    if count > 1 {
                        descriptor.with_detail(Some(JsString::from(format!("{count} chats"))))
                    } else {
                        descriptor
                    }
                }
                Some("send") => plain("Send to a started chat"),
                Some("wait") => plain("Wait for started chats"),
                Some("read") => plain("Read a started chat"),
                Some("stop") => plain("Stop a started chat"),
                _ => plain("List started chats"),
            }
        }
        SUBMIT_RESULT_TOOL_NAME => plain("Submit result"),
        "share_image" => plain("Share image").with_target(path),
        "generate_image" => {
            plain("Generate image").with_target(safe_image_model_target(get("provider"), get("model"))).with_detail(
                is_image_aspect_ratio(get("aspectRatio"))
                    .then(|| get("aspectRatio").and_then(Value::as_js_string).cloned())
                    .flatten(),
            )
        }
        "web_search" => plain("Web search").with_detail(safe_detail(get("query"))),
        "schedule_task" => plain("Schedule task").with_detail(safe_detail(get("action"))),
        "computer_use" => plain("Use computer").with_detail(safe_detail(get("action"))),
        "computer" => plain("Use its computer").with_detail(safe_detail(get("intent"))),
        "computer_shell" => plain("Run command in its computer").with_detail(safe_detail(get("description"))),
        "form_fill" => plain("Fill form fields"),
        "vcc_recall" => plain("Recall chat history"),
        "compact_context" => plain("Compact context"),
        "ask_user_question" => plain("Ask a question"),
        "todo" => plain("Update task list"),
        "workspace_artifact" => match get("operation").and_then(Value::as_str) {
            Some("create") => plain("Create artifact").with_detail(safe_detail(get("title"))),
            Some("list") => plain("List artifacts"),
            Some("delete") => plain("Delete artifact"),
            Some("run") => plain("Run artifact action").with_detail(safe_detail(get("action"))),
            Some("restore") => plain("Restore artifact"),
            _ => plain("Update artifact").with_detail(safe_detail(get("title"))),
        },
        "device_list" => plain("List simulators"),
        "device_open" => plain("Open simulator"),
        "device_screenshot" => plain("Screenshot simulator"),
        "device_close" => {
            plain(if get("shutdown") == Some(&Value::Bool(true)) { "Shut down simulator" } else { "Close simulator" })
        }
        "delete_file" => plain("Delete file").with_target(path),
        "move_file" => plain("Move file").with_target(path),
        "web_fetch" => plain("Fetch web page").with_detail(safe_web_host(get("url"))),
        "agent_subagents" => plain("Run subagents"),
        "agent_tool" => plain("Use agent tool"),
        "agent_context_rebuilt" => plain("Started a fresh agent session from this chat"),
        _ => {
            let title = title_case_tool_name(tool_name);
            SafeToolDescriptor::label(if title.is_empty() { "Use tool" } else { &title })
        }
    }
}
