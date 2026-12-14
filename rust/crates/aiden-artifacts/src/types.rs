//! Shared workspace-artifact contract, validators, JSON scanner, command resolution, and access rules
//! (`renderer/shared/workspace-artifacts.ts`).

use std::collections::HashSet;
use std::sync::LazyLock;

pub use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use aiden_genui_core::aiden_ui::{AIDEN_UI_LIMITS, is_wire_safe_key, parse_aiden_ui_state, parse_chat_ui_visual_v1};
use aiden_genui_core::generative_ui::is_html_artifact_title;
use fancy_regex::Regex as FancyRegex;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::markup_edits::{safe_cut_byte_index, utf16_len};
use crate::template::{
    TemplateProblemKind, WORKSPACE_ARTIFACT_PLACEHOLDER, WorkspaceArtifactArgvStep, check_workspace_artifact_template,
    fill_workspace_artifact_template, preview_workspace_artifact_template, workspace_artifact_argument_programs,
    workspace_artifact_template_has_params, workspace_artifact_value_problem,
};

/// `WORKSPACE_ARTIFACT_TOOL_NAME`.
pub const WORKSPACE_ARTIFACT_TOOL_NAME: &str = "workspace_artifact";

/// `WORKSPACE_ARTIFACT_LIMITS`.
#[derive(Debug, Clone, Copy)]
pub struct WorkspaceArtifactLimits {
    pub per_workspace: usize,
    pub sources: usize,
    pub actions: usize,
    pub params: usize,
    pub name_chars: usize,
    pub title_chars: usize,
    pub label_chars: usize,
    pub description_chars: usize,
    pub command_chars: usize,
    pub file_chars: usize,
    pub argument_chars: usize,
    pub source_output_bytes: usize,
    pub source_data_bytes: usize,
    pub error_chars: usize,
    pub action_output_chars: usize,
    pub lines: usize,
    pub source_timeout_ms: u64,
    pub action_timeout_ms: u64,
    pub min_interval_seconds: u64,
    pub max_interval_seconds: u64,
    pub history: usize,
    pub markup_chars: usize,
}

/// `WORKSPACE_ARTIFACT_LIMITS`.
pub const WORKSPACE_ARTIFACT_LIMITS: WorkspaceArtifactLimits = WorkspaceArtifactLimits {
    per_workspace: 20,
    sources: 8,
    actions: 16,
    params: 8,
    name_chars: 40,
    title_chars: 80,
    label_chars: 60,
    description_chars: 200,
    command_chars: 2_000,
    file_chars: 1_024,
    argument_chars: 512,
    source_output_bytes: 256 * 1024,
    source_data_bytes: AIDEN_UI_LIMITS.data_bytes,
    error_chars: 500,
    action_output_chars: 4_000,
    lines: 2_000,
    source_timeout_ms: 30_000,
    action_timeout_ms: 120_000,
    min_interval_seconds: 60,
    max_interval_seconds: 24 * 60 * 60,
    history: 5,
    markup_chars: 400_000,
};

/// `WorkspaceArtifactParse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceArtifactParse {
    Json,
    Lines,
    Text,
}

/// `WorkspaceArtifactPermission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceArtifactPermission {
    Full,
    Ask,
    None,
}

impl WorkspaceArtifactPermission {
    /// Parse `"full"`, `"ask"`, or `"none"`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "full" => Some(Self::Full),
            "ask" => Some(Self::Ask),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// `WorkspaceArtifactSourceV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WorkspaceArtifactSourceV1 {
    /// Shell command source.
    Shell { name: String, command: String, parse: WorkspaceArtifactParse },
    /// Workspace-relative file source.
    File { name: String, file: String, parse: WorkspaceArtifactParse },
}

impl WorkspaceArtifactSourceV1 {
    /// Source binding name.
    pub fn name(&self) -> &str {
        match self {
            Self::Shell { name, .. } | Self::File { name, .. } => name,
        }
    }

    /// Parse mode.
    pub fn parse_mode(&self) -> WorkspaceArtifactParse {
        match self {
            Self::Shell { parse, .. } | Self::File { parse, .. } => *parse,
        }
    }

    /// True for shell sources.
    pub fn is_shell(&self) -> bool {
        matches!(self, Self::Shell { .. })
    }
}

/// `WorkspaceArtifactParamType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceArtifactParamType {
    String,
    Number,
}

/// `WorkspaceArtifactParamV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceArtifactParamV1 {
    pub name: String,
    #[serde(rename = "type")]
    pub param_type: WorkspaceArtifactParamType,
}

/// `WorkspaceArtifactActionV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceArtifactActionV1 {
    pub name: String,
    pub label: String,
    pub command: String,
    pub params: Vec<WorkspaceArtifactParamV1>,
}

/// `WorkspaceArtifactRefreshV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactRefreshV1 {
    pub on_open: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<u64>,
}

impl Default for WorkspaceArtifactRefreshV1 {
    fn default() -> Self {
        Self { on_open: true, interval_seconds: None }
    }
}

/// `WorkspaceArtifactV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactV1 {
    pub version: u32,
    pub id: String,
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub visual: ChatUiVisualV1,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markup: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markup_dropped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_state: Option<IndexMap<String, Value>>,
    pub sources: Vec<WorkspaceArtifactSourceV1>,
    pub actions: Vec<WorkspaceArtifactActionV1>,
    pub refresh: WorkspaceArtifactRefreshV1,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by_chat_id: Option<String>,
    pub revision: u64,
    pub created_at: u64,
    pub updated_at: u64,
}

/// `WorkspaceArtifactSourceStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceArtifactSourceStatus {
    Ok,
    Error,
    Blocked,
}

/// `WorkspaceArtifactSourceResultV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactSourceResultV1 {
    pub status: WorkspaceArtifactSourceStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_denied: Option<bool>,
    pub at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_json: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// `WorkspaceArtifactSnapshotV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactSnapshotV1 {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_policy_version: Option<u32>,
    pub revision: u64,
    pub refreshed_at: u64,
    pub sources: IndexMap<String, WorkspaceArtifactSourceResultV1>,
}

/// `WorkspaceArtifactView`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactView {
    pub artifact: WorkspaceArtifactV1,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<WorkspaceArtifactSnapshotV1>,
    pub digest: String,
}

/// `WorkspaceArtifactRevisionSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactRevisionSummary {
    pub revision: u64,
    pub saved_at: u64,
    pub title: String,
    pub needs_approval: bool,
}

/// Label + verbatim command pair shown in review/import dialogs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceArtifactCommandEntry {
    pub label: String,
    pub command: String,
}

/// `WorkspaceArtifactImportPreview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum WorkspaceArtifactImportPreview {
    Cancelled,
    #[serde(rename_all = "camelCase")]
    Ready {
        token: String,
        title: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        commands: Vec<WorkspaceArtifactCommandEntry>,
        files: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        refresh: Option<WorkspaceArtifactRefreshV1>,
        shell_sources: bool,
    },
}

/// `WorkspaceArtifactChangeReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceArtifactChangeReason {
    Created,
    Updated,
    Deleted,
    Refreshed,
}

/// `WorkspaceArtifactsChangedEvent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactsChangedEvent {
    pub workspace_id: String,
    pub artifact_id: String,
    pub reason: WorkspaceArtifactChangeReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

static NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap_or_else(|_| unreachable!()));
static ARTIFACT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,64}$").unwrap_or_else(|_| unreachable!()));
static WORKSPACE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,128}$").unwrap_or_else(|_| unreachable!()));
static HEX64_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{64}$").unwrap_or_else(|_| unreachable!()));
static HEX16_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{16}$").unwrap_or_else(|_| unreachable!()));
static DRIVE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]:[\\/]").unwrap_or_else(|_| unreachable!()));
static DOUBLE_BLANK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n(?:[ \t]*\n){2,}").unwrap_or_else(|_| unreachable!()));
static INVISIBLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{Cf}\p{Default_Ignorable_Code_Point}\p{Bidi_Control}]").unwrap_or_else(|_| unreachable!())
});
static EMOJI_PARTS_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(r"(?<=[\p{Extended_Pictographic}#*0-9])[\u{fe0e}\u{fe0f}]|(?<=\p{Extended_Pictographic}[\p{Emoji_Modifier}\u{fe0f}]?)\u{200d}(?=\p{Extended_Pictographic})")
        .unwrap_or_else(|_| unreachable!())
});

const RESERVED_NAMES: &[&str] = &["__proto__", "constructor", "prototype"];

/// Whether `value` contains C0/C1 controls (except `\n`/`\t` when `allow_line_breaks`),
/// line/paragraph separators, or invisible format/bidi characters outside valid emoji sequences.
pub fn has_control_character(value: &str, allow_line_breaks: bool) -> bool {
    for ch in value.chars() {
        let code = ch as u32;
        if code < 0x20 || code == 0x7f {
            if allow_line_breaks && (code == 0x09 || code == 0x0a) {
                continue;
            }
            return true;
        }
        if (0x80..=0x9f).contains(&code) || code == 0x2028 || code == 0x2029 {
            return true;
        }
    }
    let stripped = EMOJI_PARTS_RE.replace_all(value, "");
    INVISIBLE_RE.is_match(&stripped)
}

/// `isWorkspaceArtifactId`.
pub fn is_workspace_artifact_id(value: &str) -> bool {
    ARTIFACT_ID_RE.is_match(value)
}

/// `isWorkspaceArtifactRevision`.
pub fn is_workspace_artifact_revision(value: u64) -> bool {
    (1..(1u64 << 53)).contains(&value)
}

/// `isWorkspaceArtifactWorkspaceId`.
pub fn is_workspace_artifact_workspace_id(value: &str) -> bool {
    WORKSPACE_ID_RE.is_match(value)
}

/// `isWorkspaceArtifactName`.
pub fn is_workspace_artifact_name(value: &str) -> bool {
    value.len() <= WORKSPACE_ARTIFACT_LIMITS.name_chars
        && NAME_RE.is_match(value)
        && !RESERVED_NAMES.contains(&value)
        && is_wire_safe_key(value)
}

fn invalid_name(where_at: &str, value: Option<&str>, example: &str) -> String {
    if let Some(s) = value
        && s.len() <= WORKSPACE_ARTIFACT_LIMITS.name_chars
        && NAME_RE.is_match(s)
    {
        let why = if RESERVED_NAMES.contains(&s) {
            "it is a built-in object property"
        } else {
            "Aiden's phone apps treat a key with that name as private"
        };
        let mut chars = s.chars();
        let suggestion = match chars.next() {
            Some(first) => format!("my{}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        };
        let free = if is_workspace_artifact_name(&suggestion) {
            format!(", so try \"{suggestion}\"")
        } else {
            ", so pick another".to_owned()
        };
        return format!("{where_at}: the name \"{s}\" is reserved ({why}){free}.");
    }
    format!(
        "{where_at}: name must be an identifier like \"{example}\" (letters, digits, _; at most {}).",
        WORKSPACE_ARTIFACT_LIMITS.name_chars
    )
}

/// `isWorkspaceArtifactTitle`.
pub fn is_workspace_artifact_title(value: &str) -> bool {
    is_html_artifact_title(value)
        && utf16_len(value) <= WORKSPACE_ARTIFACT_LIMITS.title_chars
        && !has_control_character(value, false)
}

fn parse_mode(value: Option<&Value>, where_at: &str) -> Result<WorkspaceArtifactParse, String> {
    match value {
        None => Ok(WorkspaceArtifactParse::Json),
        Some(Value::String(s)) => match s.as_str() {
            "json" => Ok(WorkspaceArtifactParse::Json),
            "lines" => Ok(WorkspaceArtifactParse::Lines),
            "text" => Ok(WorkspaceArtifactParse::Text),
            _ => Err(format!("{where_at}: parse must be \"json\", \"lines\" or \"text\".")),
        },
        _ => Err(format!("{where_at}: parse must be \"json\", \"lines\" or \"text\".")),
    }
}

fn workspace_relative_file(value: Option<&Value>, where_at: &str) -> Result<String, String> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(format!("{where_at}: file must be a workspace-relative path."));
    };
    if s.is_empty() || utf16_len(s) > WORKSPACE_ARTIFACT_LIMITS.file_chars {
        return Err(format!("{where_at}: file must be a workspace-relative path."));
    }
    if has_control_character(s, false) {
        return Err(format!("{where_at}: file contains control characters."));
    }
    if s.starts_with('/') || s.starts_with('~') || DRIVE_RE.is_match(s) || s.starts_with('\\') {
        return Err(format!("{where_at}: file must be relative to the workspace folder."));
    }
    if s.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(format!("{where_at}: file may not leave the workspace folder."));
    }
    Ok(s.to_owned())
}

fn parse_command(value: Option<&Value>, where_at: &str) -> Result<String, String> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err(format!("{where_at}: command must be text."));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > WORKSPACE_ARTIFACT_LIMITS.command_chars {
        return Err(format!("{where_at}: command must be 1–{} characters.", WORKSPACE_ARTIFACT_LIMITS.command_chars));
    }
    if has_control_character(trimmed, true) {
        return Err(format!(
            "{where_at}: command contains control or invisible characters (line breaks must be \\n, not \\r)."
        ));
    }
    if DOUBLE_BLANK_RE.is_match(trimmed) {
        return Err(format!("{where_at}: command has more than one blank line in a row."));
    }
    Ok(trimmed.to_owned())
}

/// `parseWorkspaceArtifactSources`.
pub fn parse_workspace_artifact_sources(value: Option<&Value>) -> Result<Vec<WorkspaceArtifactSourceV1>, String> {
    let Some(val) = value else { return Ok(Vec::new()) };
    let Some(arr) = val.as_array() else { return Err("sources must be a list.".to_owned()) };
    if arr.len() > WORKSPACE_ARTIFACT_LIMITS.sources {
        return Err(format!("An artifact has at most {} sources.", WORKSPACE_ARTIFACT_LIMITS.sources));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (index, entry) in arr.iter().enumerate() {
        let where_at = format!("sources[{index}]");
        let Some(obj) = entry.as_object() else {
            return Err(format!("{where_at} must be an object."));
        };
        let raw_name = obj.get("name").and_then(Value::as_str);
        if raw_name.is_none_or(|n| !is_workspace_artifact_name(n)) {
            return Err(invalid_name(&where_at, raw_name, "pulls"));
        }
        let name = raw_name.unwrap_or_default().to_owned();
        if !seen.insert(name.clone()) {
            return Err(format!("{where_at}: the name \"{name}\" is used twice."));
        }
        let parse = parse_mode(obj.get("parse"), &where_at)?;
        match obj.get("kind").and_then(Value::as_str) {
            Some("shell") => {
                let command = parse_command(obj.get("command"), &where_at)?;
                out.push(WorkspaceArtifactSourceV1::Shell { name, command, parse });
            }
            Some("file") => {
                let file = workspace_relative_file(obj.get("file"), &where_at)?;
                out.push(WorkspaceArtifactSourceV1::File { name, file, parse });
            }
            _ => return Err(format!("{where_at}: kind must be \"shell\" or \"file\".")),
        }
    }
    Ok(out)
}

const TEMPLATE_GRAMMAR: &str = "Put | && || ; or a line break between commands, quote text with ' or \", and use only 2>&1, >/dev/null or 2>/dev/null as redirections.";

fn action_placement_problem(template: &str) -> Option<String> {
    if !workspace_artifact_template_has_params(template) {
        return None;
    }
    match check_workspace_artifact_template(template) {
        Ok(_) => None,
        Err(problem) => Some(match problem.kind {
            TemplateProblemKind::Misplaced => problem.reason,
            TemplateProblemKind::Slot => format!("page data may not be passed {}", problem.reason),
            TemplateProblemKind::Syntax => format!(
                "a command with {{{{params}}}} runs without a shell, so it may not use {}. {TEMPLATE_GRAMMAR}",
                problem.reason
            ),
            TemplateProblemKind::Program => format!(
                "page data may not be passed to a command that uses {}. In a command with {{{{params}}}}, every command (piped or chained) must start with one of: {}, written as a plain word. A command without {{{{params}}}} is not limited this way (it runs in a shell, exactly as saved), so write a fixed command instead, or ask the person.",
                problem.reason,
                workspace_artifact_argument_programs()
            ),
        }),
    }
}

/// `workspaceArtifactActionProblem`.
pub fn workspace_artifact_action_problem(action: &WorkspaceArtifactActionV1) -> Option<String> {
    action_placement_problem(&action.command)
}

/// `parseWorkspaceArtifactActions`.
pub fn parse_workspace_artifact_actions(
    value: Option<&Value>,
    stored: bool,
) -> Result<Vec<WorkspaceArtifactActionV1>, String> {
    let Some(val) = value else { return Ok(Vec::new()) };
    let Some(arr) = val.as_array() else { return Err("actions must be a list.".to_owned()) };
    if arr.len() > WORKSPACE_ARTIFACT_LIMITS.actions {
        return Err(format!("An artifact has at most {} actions.", WORKSPACE_ARTIFACT_LIMITS.actions));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (index, entry) in arr.iter().enumerate() {
        let where_at = format!("actions[{index}]");
        let Some(obj) = entry.as_object() else {
            return Err(format!("{where_at} must be an object."));
        };
        let raw_name = obj.get("name").and_then(Value::as_str);
        if raw_name.is_none_or(|n| !is_workspace_artifact_name(n)) {
            return Err(invalid_name(&where_at, raw_name, "merge"));
        }
        let name = raw_name.unwrap_or_default().to_owned();
        if !seen.insert(name.clone()) {
            return Err(format!("{where_at}: the name \"{name}\" is used twice."));
        }
        let label = obj.get("label").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if label.is_empty()
            || utf16_len(label) > WORKSPACE_ARTIFACT_LIMITS.label_chars
            || has_control_character(label, false)
        {
            return Err(format!(
                "{where_at}: label must be 1–{} characters, like \"Merge pull request\".",
                WORKSPACE_ARTIFACT_LIMITS.label_chars
            ));
        }
        let raw_params = match obj.get("params") {
            None | Some(Value::Null) => &[] as &[Value],
            Some(Value::Array(arr)) if arr.len() <= WORKSPACE_ARTIFACT_LIMITS.params => arr.as_slice(),
            _ => {
                return Err(format!(
                    "{where_at}: params must be a list of at most {}.",
                    WORKSPACE_ARTIFACT_LIMITS.params
                ));
            }
        };
        let mut param_names = HashSet::new();
        let mut params = Vec::with_capacity(raw_params.len());
        for (p_idx, p_entry) in raw_params.iter().enumerate() {
            let at = format!("{where_at}.params[{p_idx}]");
            let Some(p_obj) = p_entry.as_object() else {
                return Err(format!("{at} must be an object."));
            };
            let p_name = p_obj.get("name").and_then(Value::as_str);
            if p_name.is_none_or(|n| !is_workspace_artifact_name(n)) {
                return Err(invalid_name(&at, p_name, "number"));
            }
            let p_name = p_name.unwrap_or_default().to_owned();
            if !param_names.insert(p_name.clone()) {
                return Err(format!("{at}: the name \"{p_name}\" is used twice."));
            }
            let param_type = match p_obj.get("type") {
                None => WorkspaceArtifactParamType::String,
                Some(Value::String(s)) if s == "string" => WorkspaceArtifactParamType::String,
                Some(Value::String(s)) if s == "number" => WorkspaceArtifactParamType::Number,
                _ => return Err(format!("{at}: type must be \"string\" or \"number\".")),
            };
            params.push(WorkspaceArtifactParamV1 { name: p_name, param_type });
        }
        let template = parse_command(obj.get("command"), &where_at)?;
        for cap in WORKSPACE_ARTIFACT_PLACEHOLDER.captures_iter(&template) {
            if let Some(m) = cap.get(1)
                && !param_names.contains(m.as_str())
            {
                return Err(format!("{where_at}: {{{{{}}}}} is not one of its params.", m.as_str()));
            }
        }
        if !stored && let Some(problem) = action_placement_problem(&template) {
            return Err(format!("{where_at}: {problem}"));
        }
        out.push(WorkspaceArtifactActionV1 { name, label: label.to_owned(), command: template, params });
    }
    Ok(out)
}

/// `parseWorkspaceArtifactRefresh`.
pub fn parse_workspace_artifact_refresh(value: Option<&Value>) -> Result<WorkspaceArtifactRefreshV1, String> {
    let Some(val) = value else { return Ok(WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None }) };
    let Some(obj) = val.as_object() else { return Err("refresh must be an object.".to_owned()) };
    let on_open = match obj.get("onOpen") {
        None => true,
        Some(Value::Bool(b)) => *b,
        _ => return Err("refresh.onOpen must be true or false.".to_owned()),
    };
    let interval_seconds = match obj.get("intervalSeconds") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => {
            if let Some(f) = n.as_f64() {
                if f == 0.0 {
                    None
                } else if f.fract() == 0.0
                    && f >= WORKSPACE_ARTIFACT_LIMITS.min_interval_seconds as f64
                    && f <= WORKSPACE_ARTIFACT_LIMITS.max_interval_seconds as f64
                {
                    Some(f as u64)
                } else {
                    return Err(format!(
                        "refresh.intervalSeconds must be a whole number from {} to {}.",
                        WORKSPACE_ARTIFACT_LIMITS.min_interval_seconds, WORKSPACE_ARTIFACT_LIMITS.max_interval_seconds
                    ));
                }
            } else {
                return Err(format!(
                    "refresh.intervalSeconds must be a whole number from {} to {}.",
                    WORKSPACE_ARTIFACT_LIMITS.min_interval_seconds, WORKSPACE_ARTIFACT_LIMITS.max_interval_seconds
                ));
            }
        }
        _ => {
            return Err(format!(
                "refresh.intervalSeconds must be a whole number from {} to {}.",
                WORKSPACE_ARTIFACT_LIMITS.min_interval_seconds, WORKSPACE_ARTIFACT_LIMITS.max_interval_seconds
            ));
        }
    };
    Ok(WorkspaceArtifactRefreshV1 { on_open, interval_seconds })
}

/// `parseWorkspaceArtifactDescription`.
pub fn parse_workspace_artifact_description(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if utf16_len(trimmed) > WORKSPACE_ARTIFACT_LIMITS.description_chars || has_control_character(trimmed, false)
            {
                return Err(format!(
                    "description must be one line of at most {} characters.",
                    WORKSPACE_ARTIFACT_LIMITS.description_chars
                ));
            }
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        _ => Err("description must be text.".to_owned()),
    }
}

fn finite_time(val: Option<&Value>) -> Option<u64> {
    let n = val?.as_u64()?;
    (n < (1u64 << 53)).then_some(n)
}

/// `parseWorkspaceArtifactV1`: lenient stored-record parser.
pub fn parse_workspace_artifact_v1(value: &Value) -> Option<WorkspaceArtifactV1> {
    let obj = value.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let id = obj.get("id").and_then(Value::as_str)?;
    let workspace_id = obj.get("workspaceId").and_then(Value::as_str)?;
    if !is_workspace_artifact_id(id) || !is_workspace_artifact_workspace_id(workspace_id) {
        return None;
    }
    let raw_visual = obj.get("visual")?;
    let aiden_vis = aiden_json::Value::from(raw_visual.clone());
    let visual = parse_chat_ui_visual_v1(&aiden_vis)?;
    if visual.id != id || !is_workspace_artifact_title(&visual.title) {
        return None;
    }
    let sources = parse_workspace_artifact_sources(obj.get("sources")).ok()?;
    let actions = parse_workspace_artifact_actions(obj.get("actions"), true).ok()?;
    let refresh = parse_workspace_artifact_refresh(obj.get("refresh")).ok()?;
    let description = parse_workspace_artifact_description(obj.get("description")).ok()?;
    if obj.get("description").is_some() && description.is_none() {
        return None;
    }
    let initial_state = match obj.get("initialState") {
        None => None,
        Some(raw_state) => {
            let aiden_state = aiden_json::Value::from(raw_state.clone());
            Some(parse_aiden_ui_state(&aiden_state)?)
        }
    };
    let markup = obj
        .get("markup")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty() && utf16_len(m) <= WORKSPACE_ARTIFACT_LIMITS.markup_chars)
        .map(str::to_owned);
    let markup_dropped = (markup.is_none() && obj.get("markupDropped") == Some(&Value::Bool(true))).then_some(true);
    let revision = obj.get("revision").and_then(Value::as_u64)?;
    if !is_workspace_artifact_revision(revision) {
        return None;
    }
    let created_at = finite_time(obj.get("createdAt"))?;
    let updated_at = finite_time(obj.get("updatedAt"))?;
    let approved_digest =
        obj.get("approvedDigest").and_then(Value::as_str).filter(|d| HEX64_RE.is_match(d)).map(str::to_owned);
    let created_by_chat_id =
        obj.get("createdByChatId").and_then(Value::as_str).filter(|c| c.len() <= 256).map(str::to_owned);
    Some(WorkspaceArtifactV1 {
        version: 1,
        id: id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        description,
        visual,
        markup,
        markup_dropped,
        initial_state,
        sources,
        actions,
        refresh,
        approved_digest,
        created_by_chat_id,
        revision,
        created_at,
        updated_at,
    })
}

/// `parseWorkspaceArtifactSnapshotV1`.
pub fn parse_workspace_artifact_snapshot_v1(value: &Value) -> Option<WorkspaceArtifactSnapshotV1> {
    let obj = value.as_object()?;
    let raw_sources = obj.get("sources")?.as_object()?;
    let revision = obj.get("revision").and_then(Value::as_u64)?;
    let refreshed_at = finite_time(obj.get("refreshedAt"))?;
    if !is_workspace_artifact_revision(revision) {
        return None;
    }
    let mut sources = IndexMap::new();
    for (name, entry) in raw_sources.iter().take(WORKSPACE_ARTIFACT_LIMITS.sources) {
        if !is_workspace_artifact_name(name) {
            continue;
        }
        let Some(eobj) = entry.as_object() else { continue };
        let Some(at) = finite_time(eobj.get("at")) else { continue };
        let status = match eobj.get("status").and_then(Value::as_str) {
            Some("ok") => WorkspaceArtifactSourceStatus::Ok,
            Some("error") => WorkspaceArtifactSourceStatus::Error,
            Some("blocked") => WorkspaceArtifactSourceStatus::Blocked,
            _ => continue,
        };
        let data_json = eobj
            .get("dataJson")
            .and_then(Value::as_str)
            .filter(|d| d.len() <= WORKSPACE_ARTIFACT_LIMITS.source_data_bytes)
            .map(str::to_owned);
        let error = eobj.get("error").and_then(Value::as_str).map(|e| {
            let cut = safe_cut_byte_index(e, WORKSPACE_ARTIFACT_LIMITS.error_chars);
            e[..cut].to_owned()
        });
        let folder = eobj.get("folder").and_then(Value::as_str).filter(|f| HEX16_RE.is_match(f)).map(str::to_owned);
        let policy_denied = (eobj.get("policyDenied") == Some(&Value::Bool(true))).then_some(true);
        sources.insert(
            name.clone(),
            WorkspaceArtifactSourceResultV1 { status, policy_denied, at, data_json, error, folder },
        );
    }
    let file_policy_version = (obj.get("filePolicyVersion").and_then(Value::as_u64) == Some(1)).then_some(1);
    Some(WorkspaceArtifactSnapshotV1 { file_policy_version, revision, refreshed_at, sources })
}

/// `workspaceArtifactDataJson`.
pub fn workspace_artifact_data_json(
    visual: &ChatUiVisualV1,
    sources: &[WorkspaceArtifactSourceV1],
    snapshot: Option<&WorkspaceArtifactSnapshotV1>,
) -> Option<String> {
    let mut data: serde_json::Map<String, Value> = serde_json::Map::new();
    if let Some(ref dj) = visual.data_json
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(dj)
    {
        data = map;
    }
    for source in sources {
        let result = snapshot.and_then(|s| s.sources.get(source.name()));
        let value = result
            .and_then(|r| r.data_json.as_deref())
            .and_then(|dj| serde_json::from_str::<Value>(dj).ok())
            .unwrap_or(Value::Null);
        data.insert(source.name().to_owned(), value);
    }
    if data.is_empty() {
        return None;
    }
    let serialized = serde_json::to_string(&Value::Object(data)).ok()?;
    if serialized.len() <= AIDEN_UI_LIMITS.data_bytes * (WORKSPACE_ARTIFACT_LIMITS.sources + 1) {
        Some(serialized)
    } else {
        visual.data_json.clone()
    }
}

const JSON_SNIPPET_CHARS: usize = 30;

fn is_json_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// `firstJsonErrorOffset(text)`: returns the UTF-16 code unit offset (matching JS `text.length` /
/// `charCodeAt` indexing) of the first syntax violation per RFC 8259, or `None` if valid.
pub fn first_json_error_offset(text: &str) -> Option<usize> {
    // Work on UTF-16 code units so offsets match JS `firstJsonErrorOffset` verbatim.
    let units: Vec<u16> = text.encode_utf16().collect();
    let len = units.len();
    let mut stack: Vec<u8> = Vec::new();
    let mut i = 0usize;

    let skip_space = |i: &mut usize| {
        while *i < len && units[*i] < 128 && is_json_space(units[*i] as u8) {
            *i += 1;
        }
    };
    let is_hex = |u: u16| matches!(u, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66);
    let scan_string = |i: &mut usize| -> Option<usize> {
        *i += 1;
        while *i < len {
            let code = units[*i];
            if code == 0x22 {
                *i += 1;
                return None;
            }
            if code < 0x20 {
                return Some(*i);
            }
            if code == 0x5c {
                if *i + 1 >= len {
                    return Some(len);
                }
                let esc = units[*i + 1];
                if esc == 0x75 {
                    for k in 2..6 {
                        if *i + k >= len {
                            return Some(len);
                        }
                        if !is_hex(units[*i + k]) {
                            return Some(*i + k);
                        }
                    }
                    *i += 6;
                    continue;
                }
                if !matches!(esc, 0x22 | 0x5c | 0x2f | 0x62 | 0x66 | 0x6e | 0x72 | 0x74) {
                    return Some(*i + 1);
                }
                *i += 2;
                continue;
            }
            *i += 1;
        }
        Some(len)
    };
    let digits = |i: &mut usize| -> usize {
        let from = *i;
        while *i < len && (0x30..=0x39).contains(&units[*i]) {
            *i += 1;
        }
        *i - from
    };
    let scan_number = |i: &mut usize| -> Option<usize> {
        if units[*i] == 0x2d {
            *i += 1;
        }
        if *i >= len {
            return Some(len);
        }
        if units[*i] == 0x30 {
            *i += 1;
        } else if digits(i) == 0 {
            return Some(*i);
        }
        if *i < len && units[*i] == 0x2e {
            *i += 1;
            if *i >= len {
                return Some(len);
            }
            if digits(i) == 0 {
                return Some(*i);
            }
        }
        if *i < len && (units[*i] == 0x65 || units[*i] == 0x45) {
            *i += 1;
            if *i < len && (units[*i] == 0x2b || units[*i] == 0x2d) {
                *i += 1;
            }
            if *i >= len {
                return Some(len);
            }
            if digits(i) == 0 {
                return Some(*i);
            }
        }
        None
    };

    loop {
        skip_space(&mut i);
        if i >= len {
            return Some(len);
        }
        let code = units[i];
        let failed = if code == 0x7b || code == 0x5b {
            stack.push(code as u8);
            i += 1;
            skip_space(&mut i);
            if i >= len {
                return Some(len);
            }
            let close = units[i];
            if (code == 0x5b && close == 0x5d) || (code == 0x7b && close == 0x7d) {
                stack.pop();
                i += 1;
                None
            } else if code == 0x7b {
                if close != 0x22 {
                    return Some(i);
                }
                if let Some(err) = scan_string(&mut i) {
                    return Some(err);
                }
                skip_space(&mut i);
                if i >= len {
                    return Some(len);
                }
                if units[i] != 0x3a {
                    return Some(i);
                }
                i += 1;
                continue;
            } else {
                continue;
            }
        } else if code == 0x22 {
            scan_string(&mut i)
        } else if code == 0x2d || (0x30..=0x39).contains(&code) {
            scan_number(&mut i)
        } else if matches!(code, 0x74 | 0x66 | 0x6e) {
            let word: &[u8] = match code {
                0x74 => b"true",
                0x66 => b"false",
                _ => b"null",
            };
            for (k, &wb) in word.iter().enumerate() {
                if i + k >= len {
                    return Some(len);
                }
                if units[i + k] != u16::from(wb) {
                    return Some(i + k);
                }
            }
            i += word.len();
            None
        } else {
            return Some(i);
        };
        if let Some(err) = failed {
            return Some(err);
        }
        loop {
            skip_space(&mut i);
            let Some(&top) = stack.last() else {
                return (i < len).then_some(i);
            };
            if i >= len {
                return Some(len);
            }
            let next = units[i];
            if (top == b'[' && next == 0x5d) || (top == b'{' && next == 0x7d) {
                stack.pop();
                i += 1;
                continue;
            }
            if next != 0x2c {
                return Some(i);
            }
            i += 1;
            if top == b'{' {
                skip_space(&mut i);
                if i >= len {
                    return Some(len);
                }
                if units[i] != 0x22 {
                    return Some(i);
                }
                if let Some(err) = scan_string(&mut i) {
                    return Some(err);
                }
                skip_space(&mut i);
                if i >= len {
                    return Some(len);
                }
                if units[i] != 0x3a {
                    return Some(i);
                }
                i += 1;
            }
            break;
        }
    }
}

fn invalid_json_message(text: &str) -> String {
    if text.trim().is_empty() {
        return "The output is empty, not JSON.".to_owned();
    }
    let Some(at_u16) = first_json_error_offset(text) else {
        return "The output is not valid JSON.".to_owned();
    };
    let total_u16 = utf16_len(text);
    let at_byte = safe_cut_byte_index(text, at_u16);
    let before = &text[..at_byte];
    let mut line = 1usize;
    let mut line_start = 0usize;
    let b = before.as_bytes();
    let mut idx = 0usize;
    while idx < b.len() {
        if b[idx] == b'\r' {
            line += 1;
            idx += if b.get(idx + 1) == Some(&b'\n') { 2 } else { 1 };
            line_start = idx;
        } else if b[idx] == b'\n' {
            line += 1;
            idx += 1;
            line_start = idx;
        } else {
            idx += 1;
        }
    }
    let column = text[line_start..at_byte].chars().count() + 1;
    let one_line = |part: &str| {
        let mut out = String::with_capacity(part.len());
        let mut in_ws = false;
        for ch in part.chars() {
            if ch.is_whitespace() {
                if !in_ws {
                    out.push(' ');
                    in_ws = true;
                }
            } else {
                in_ws = false;
                out.push(ch);
            }
        }
        out
    };
    let start_u16 = at_u16.saturating_sub(JSON_SNIPPET_CHARS);
    let end_u16 = (at_u16 + JSON_SNIPPET_CHARS).min(total_u16);
    let start_byte = safe_cut_byte_index(text, start_u16);
    let end_byte = safe_cut_byte_index(text, end_u16);
    let near = format!(
        "{}{}⟨here⟩{}{}",
        if start_byte > 0 { "…" } else { "" },
        one_line(&text[start_byte..at_byte]),
        one_line(&text[at_byte..end_byte]),
        if end_byte < text.len() { "…" } else { "" }
    );
    let where_str =
        if at_u16 >= total_u16 { "it ends early".to_owned() } else { format!("at line {line}, column {column}") };
    format!("The output is not valid JSON: {where_str}, near {}.", serde_json::to_string(&near).unwrap_or_default())
}

/// `parseWorkspaceArtifactOutput`.
pub fn parse_workspace_artifact_output(mode: WorkspaceArtifactParse, text: &str) -> Result<String, String> {
    let value: Value = match mode {
        WorkspaceArtifactParse::Json => serde_json::from_str::<Value>(text).map_err(|_| invalid_json_message(text))?,
        WorkspaceArtifactParse::Lines => {
            let mut lines = Vec::new();
            let mut start = 0usize;
            let bytes = text.as_bytes();
            let mut i = 0usize;
            while i <= bytes.len() {
                let is_end = i == bytes.len();
                let is_cr = !is_end && bytes[i] == b'\r';
                let is_lf = !is_end && bytes[i] == b'\n';
                if is_end || is_cr || is_lf {
                    let slice = text[start..i].trim_end();
                    if !slice.trim().is_empty() {
                        lines.push(Value::String(slice.to_owned()));
                        if lines.len() >= WORKSPACE_ARTIFACT_LIMITS.lines {
                            break;
                        }
                    }
                    if is_cr && bytes.get(i + 1) == Some(&b'\n') {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    start = i;
                } else {
                    i += 1;
                }
            }
            Value::Array(lines)
        }
        WorkspaceArtifactParse::Text => Value::String(text.trim_end().to_owned()),
    };
    let data_json = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_owned());
    if data_json.len() > WORKSPACE_ARTIFACT_LIMITS.source_data_bytes {
        return Err(format!(
            "The data is larger than {} KiB; select fewer fields or rows.",
            WORKSPACE_ARTIFACT_LIMITS.source_data_bytes / 1024
        ));
    }
    Ok(data_json)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// `ResolvedWorkspaceArtifactCommand`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedWorkspaceArtifactCommand {
    /// Fixed command (no placeholders), run via shell.
    Shell { command: String, preview: String },
    /// Parameterized command, run without a shell via argv plan.
    Argv { steps: Vec<WorkspaceArtifactArgvStep>, preview: String },
}

impl ResolvedWorkspaceArtifactCommand {
    /// Confirmation preview string.
    pub fn preview(&self) -> &str {
        match self {
            Self::Shell { preview, .. } | Self::Argv { preview, .. } => preview,
        }
    }
}

/// `resolveWorkspaceArtifactCommand`.
pub fn resolve_workspace_artifact_command(
    action: &WorkspaceArtifactActionV1,
    args: &[Value],
) -> Result<ResolvedWorkspaceArtifactCommand, String> {
    if let Some(problem) = workspace_artifact_action_problem(action) {
        return Err(format!(
            "{} is turned off: its command no longer passes Aiden's checks ({problem}) Update the page's actions to rewrite it.",
            action.label
        ));
    }
    if args.len() > action.params.len() {
        return Err(format!("{} takes {} value(s).", action.label, action.params.len()));
    }
    let mut values = Vec::with_capacity(action.params.len());
    for (index, param) in action.params.iter().enumerate() {
        let raw = args.get(index);
        match param.param_type {
            WorkspaceArtifactParamType::Number => {
                let num = match raw {
                    Some(Value::Number(n)) => n.as_f64(),
                    Some(Value::String(s)) if !s.trim().is_empty() => s.trim().parse::<f64>().ok(),
                    _ => None,
                };
                let Some(number) = num.filter(|n| n.is_finite()) else {
                    return Err(format!("{} needs a number for {}.", action.label, param.name));
                };
                if number < 0.0 {
                    return Err(format!("{}: {} cannot be negative.", action.label, param.name));
                }
                let formatted = if number.fract() == 0.0 && number <= (1u64 << 53) as f64 {
                    format!("{}", number as u64)
                } else {
                    number.to_string()
                };
                values.push(formatted);
            }
            WorkspaceArtifactParamType::String => {
                let text = match raw {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return Err(format!("{} needs text for {}.", action.label, param.name)),
                };
                if utf16_len(&text) > WORKSPACE_ARTIFACT_LIMITS.argument_chars {
                    return Err(format!(
                        "{}: {} is longer than {} characters.",
                        action.label, param.name, WORKSPACE_ARTIFACT_LIMITS.argument_chars
                    ));
                }
                if has_control_character(&text, true) {
                    return Err(format!("{}: {} contains a control character.", action.label, param.name));
                }
                values.push(text);
            }
        }
    }
    if !workspace_artifact_template_has_params(&action.command) {
        return Ok(ResolvedWorkspaceArtifactCommand::Shell {
            command: action.command.clone(),
            preview: action.command.clone(),
        });
    }
    let checked =
        check_workspace_artifact_template(&action.command).map_err(|_| format!("{} is turned off.", action.label))?;
    let mut position = std::collections::HashMap::new();
    for (idx, param) in action.params.iter().enumerate() {
        position.insert(param.name.as_str(), idx);
    }
    for cap in WORKSPACE_ARTIFACT_PLACEHOLDER.captures_iter(&action.command) {
        if let Some(m) = cap.get(1)
            && !position.contains_key(m.as_str())
        {
            return Err(format!("{} needs a value for {}.", action.label, m.as_str()));
        }
    }
    let lookup = |name: &str| -> String { position.get(name).map(|&i| values[i].clone()).unwrap_or_default() };
    if let Some(problem) = workspace_artifact_value_problem(&checked, &lookup) {
        return Err(format!("{}: {problem}", action.label));
    }
    let steps = fill_workspace_artifact_template(&checked, &lookup);
    let preview = preview_workspace_artifact_template(&action.command, &checked, &lookup, &shell_quote);
    Ok(ResolvedWorkspaceArtifactCommand::Argv { steps, preview })
}

/// `WorkspaceArtifactSourceAccess`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceArtifactSourceAccess {
    Run,
    NeedsApproval,
    Blocked,
}

/// `workspaceArtifactCommandAccess`.
pub fn workspace_artifact_command_access(
    permission: WorkspaceArtifactPermission,
    has_folder: bool,
    approved: bool,
) -> WorkspaceArtifactSourceAccess {
    if permission == WorkspaceArtifactPermission::None || !has_folder {
        return WorkspaceArtifactSourceAccess::Blocked;
    }
    if permission == WorkspaceArtifactPermission::Full {
        return WorkspaceArtifactSourceAccess::Run;
    }
    if approved { WorkspaceArtifactSourceAccess::Run } else { WorkspaceArtifactSourceAccess::NeedsApproval }
}

/// `workspaceArtifactSourceAccess`.
pub fn workspace_artifact_source_access(
    permission: WorkspaceArtifactPermission,
    has_folder: bool,
    source: &WorkspaceArtifactSourceV1,
    approved: bool,
) -> WorkspaceArtifactSourceAccess {
    if matches!(source, WorkspaceArtifactSourceV1::File { .. }) {
        return if permission == WorkspaceArtifactPermission::None || !has_folder {
            WorkspaceArtifactSourceAccess::Blocked
        } else {
            WorkspaceArtifactSourceAccess::Run
        };
    }
    workspace_artifact_command_access(permission, has_folder, approved)
}

/// `workspaceArtifactCommandList`.
pub fn workspace_artifact_command_list(
    sources: &[WorkspaceArtifactSourceV1],
    actions: &[WorkspaceArtifactActionV1],
) -> Vec<WorkspaceArtifactCommandEntry> {
    let mut out = Vec::new();
    for source in sources {
        if let WorkspaceArtifactSourceV1::Shell { name, command, .. } = source {
            out.push(WorkspaceArtifactCommandEntry { label: format!("Source {name}"), command: command.clone() });
        }
    }
    for action in actions {
        let label = if workspace_artifact_action_problem(action).is_some() {
            format!("Button “{}” (turned off: it won’t run)", action.label)
        } else {
            format!("Button “{}”", action.label)
        };
        out.push(WorkspaceArtifactCommandEntry { label, command: action.command.clone() });
    }
    out
}

/// `describeWorkspaceArtifactCommands`.
pub fn describe_workspace_artifact_commands(
    sources: &[WorkspaceArtifactSourceV1],
    actions: &[WorkspaceArtifactActionV1],
) -> String {
    workspace_artifact_command_list(sources, actions)
        .into_iter()
        .map(|entry| format!("• {}: {}", entry.label, entry.command))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `workspaceArtifactHasCommands`.
pub fn workspace_artifact_has_commands(
    sources: &[WorkspaceArtifactSourceV1],
    actions: &[WorkspaceArtifactActionV1],
) -> bool {
    !actions.is_empty() || sources.iter().any(WorkspaceArtifactSourceV1::is_shell)
}

/// `workspaceArtifactCommandsNeedApproval`.
pub fn workspace_artifact_commands_need_approval(
    sources: &[WorkspaceArtifactSourceV1],
    actions: &[WorkspaceArtifactActionV1],
    digest: &str,
    approved_digest: Option<&str>,
) -> bool {
    workspace_artifact_has_commands(sources, actions) && Some(digest) != approved_digest
}
