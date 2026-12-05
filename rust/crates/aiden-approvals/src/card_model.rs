//! Ports renderer/shared/approval-card-model.ts
//!
//! The one approval card model: the card's question, the arguments it shows,
//! the buttons it offers and the line an answer collapses to. The desktop card
//! and the Aiden Remote `card` projection read the same words from here.
//!
//! Details arrive as loose JSON, as on the wire. Where the TS model would throw
//! on a field of the wrong type outside its own fail-closed `try`, this port
//! fails closed the same way the `try` does (Deny only, allow on the Mac).

use aiden_json::{Object, Value};

use crate::text::js_trim;

fn tool_label_known(tool_name: &str) -> Option<&'static str> {
    Some(match tool_name {
        "edit_file" => "Edit file",
        "run_command" => "Run command",
        "write_file" => "Write file",
        "read_file" => "Read file",
        "delete_file" => "Delete file",
        "move_file" => "Move file",
        "web_fetch" => "Fetch web page",
        "agent_tool" => "Agent tool",
        "computer_use" => "Computer Use",
        "form_fill" => "Form fill",
        "workspace_artifact" => "Artifact",
        _ => return None,
    })
}

/// `toolLabel`: a tool's name as an approval heading.
pub fn tool_label(tool_name: &str) -> String {
    if let Some(known) = tool_label_known(tool_name) {
        return known.to_owned();
    }
    let mut spaced = String::with_capacity(tool_name.len());
    let mut in_run = false;
    for ch in tool_name.chars() {
        if ch == '_' || ch == '-' {
            if !in_run {
                spaced.push(' ');
            }
            in_run = true;
        } else {
            spaced.push(ch);
            in_run = false;
        }
    }
    let words = js_trim(&spaced);
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Tool".to_owned(),
    }
}

/// A tool approval preview, as far as the card reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardPreview {
    /// The exact command.
    Command {
        /// Command.
        command: String,
    },
    /// One file.
    File {
        /// Path.
        path: String,
    },
    /// Any other preview kind.
    Other,
}

/// `ApprovalCardSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCardSource {
    /// Tool name.
    pub tool_name: String,
    /// Summary line.
    pub summary: String,
    /// Preview.
    pub preview: Option<CardPreview>,
}

const COMMAND_SUMMARY_PREFIX: &str = "Run command: ";

/// `approvalCommand`.
pub fn approval_command(pending: &ApprovalCardSource) -> Option<String> {
    if let Some(CardPreview::Command { command }) = &pending.preview {
        return Some(command.clone());
    }
    if pending.tool_name == "run_command"
        && let Some(command) = pending.summary.strip_prefix(COMMAND_SUMMARY_PREFIX)
    {
        return (!js_trim(command).is_empty()).then(|| command.to_owned());
    }
    None
}

/// `approvalFilePath`.
pub fn approval_file_path(pending: &ApprovalCardSource) -> Option<String> {
    if let Some(CardPreview::File { path }) = &pending.preview {
        return Some(path.clone());
    }
    let prefix = match pending.tool_name.as_str() {
        "edit_file" => "Edit file: ",
        "write_file" => "Create or replace file: ",
        _ => return None,
    };
    let path = js_trim(pending.summary.strip_prefix(prefix)?);
    (!path.is_empty() && !path.contains(['\r', '\n'])).then(|| path.to_owned())
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `approvalTarget`: the site a generic card's call reaches, when its summary names one.
pub fn approval_target(summary: &str) -> Option<String> {
    let lower = summary.to_ascii_lowercase();
    let bytes = summary.as_bytes();
    let mut search = 0;
    while search < lower.len() {
        let index = search + lower[search..].find("http")?;
        search = index + 4;
        if index > 0 && is_word_byte(bytes[index - 1]) {
            continue;
        }
        let rest = &lower[index + 4..];
        let scheme_end = if rest.starts_with("s://") {
            index + 8
        } else if rest.starts_with("://") {
            index + 7
        } else {
            continue;
        };
        let tail = &summary[scheme_end..];
        let length = tail
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || "<>\"'()[]{}".contains(*c))
            .map_or(tail.len(), |(i, _)| i);
        if length == 0 {
            continue;
        }
        let candidate = &summary[index..scheme_end + length];
        let trimmed = candidate.trim_end_matches(['.', ',', ';', ':', '!', '?', '…']);
        let parsed = url::Url::parse(trimmed).ok()?;
        return parsed.host_str().filter(|h| !h.is_empty()).map(str::to_owned);
    }
    None
}

/// Which part of the Mac a Mac card is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacPart {
    /// `shell`.
    Shell,
    /// `files`.
    Files,
    /// `computer_use`.
    ComputerUse,
}

impl MacPart {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Files => "files",
            Self::ComputerUse => "computer_use",
        }
    }
}

/// `approvalMacPart`.
pub fn approval_mac_part(pending: &ApprovalCardSource) -> Option<MacPart> {
    let tool = pending.tool_name.as_str();
    if matches!(pending.preview, Some(CardPreview::Command { .. })) || matches!(tool, "run_command" | "background_job")
    {
        return Some(MacPart::Shell);
    }
    if matches!(pending.preview, Some(CardPreview::File { .. }))
        || matches!(tool, "edit_file" | "write_file" | "delete_file" | "move_file")
    {
        return Some(MacPart::Files);
    }
    (tool == "computer_use").then_some(MacPart::ComputerUse)
}

/// `approvalHeadline`.
pub fn approval_headline(pending: &ApprovalCardSource) -> String {
    match approval_mac_part(pending) {
        Some(MacPart::Shell) => return "Run on your Mac?".to_owned(),
        Some(MacPart::Files) => return "Change files on your Mac?".to_owned(),
        Some(MacPart::ComputerUse) => return "Use your Mac with Computer Use?".to_owned(),
        None => {}
    }
    match pending.tool_name.as_str() {
        "schedule_task" => return "Save this scheduled task?".to_owned(),
        "edit_automation" => return "Change this automation?".to_owned(),
        _ => {}
    }
    match approval_target(&pending.summary) {
        Some(target) => format!("Review before {} → {target}", tool_label(&pending.tool_name)),
        None => format!("Review before {}", tool_label(&pending.tool_name)),
    }
}

fn schedule_headline_of(action: &str) -> Option<&'static str> {
    Some(match action {
        "create" => "Save this scheduled task?",
        "update" => "Update this scheduled task?",
        "pause" => "Pause this scheduled task?",
        "resume" => "Resume this scheduled task?",
        "remove" => "Delete this scheduled task?",
        "run_now" => "Run this scheduled task now?",
        _ => return None,
    })
}

/// `scheduleApprovalHeadline` over a details record.
pub fn schedule_approval_headline(details: &Object) -> Option<&'static str> {
    let action = details.get("action").and_then(Value::as_str).unwrap_or("");
    if details.get("kind").and_then(Value::as_str) == Some("scheduled-task") {
        return schedule_headline_of(action);
    }
    Some(if action == "create" { "Save this scheduled task?" } else { "Change this automation?" })
}

/// `hookProposalHeadline`.
pub fn hook_proposal_headline(action: Option<&str>) -> &'static str {
    match action {
        Some("delete") => "Delete this hook?",
        Some("update") => "Change this hook?",
        _ => "Add this hook?",
    }
}

/// `subagentWorkspaceWriteOperationLabel`.
pub fn subagent_workspace_write_operation_label(operation: &str) -> Option<&'static str> {
    Some(match operation {
        "create" => "Create file",
        "replace" => "Replace file",
        "edit" => "Edit file",
        _ => return None,
    })
}

/// `ApprovalStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalStatus {
    /// Denied.
    Deny,
    /// Allowed, with its reach.
    Allow {
        /// `chat`, `workspace` or `always`; `None` is once.
        scope: Option<&'static str>,
        /// `always` reaching only the workspace.
        workspace_always: bool,
    },
    /// Went away unanswered.
    Stale,
}

/// `approvalStatusLabel`.
pub fn approval_status_label(status: ApprovalStatus) -> &'static str {
    match status {
        ApprovalStatus::Deny => "Denied",
        ApprovalStatus::Stale => "No longer active",
        ApprovalStatus::Allow { scope: Some("chat"), .. } => "Allowed in this chat",
        ApprovalStatus::Allow { scope: Some("workspace"), .. } => "Allowed in this workspace",
        ApprovalStatus::Allow { scope: Some("always"), workspace_always: true } => "Allowed in this workspace",
        ApprovalStatus::Allow { scope: Some("always"), workspace_always: false } => "Always allowed",
        ApprovalStatus::Allow { .. } => "Allowed once",
    }
}

/// JS template-literal text of a field.
fn js_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(s)) => s.as_str().to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(other) => aiden_json::to_string(other),
    }
}

/// `approvalDetailsHeadline`.
pub fn approval_details_headline(details: Option<&Value>) -> Option<String> {
    let record = details?.as_object()?;
    let field = |key: &str| js_text(record.get(key));
    match record.get("kind")?.as_str()? {
        "subagent-workspace-write" => {
            let operation = subagent_workspace_write_operation_label(record.get("operation")?.as_str()?)?;
            Some(format!("{} wants to {}", field("childLabel"), operation.to_lowercase()))
        }
        "subagent-mcp-mutation" => {
            Some(format!("{} wants to call {}:{}", field("childLabel"), field("serverId"), field("toolName")))
        }
        "subagent-shell" => Some(format!("{} wants to run a full-host command", field("childLabel"))),
        "subagent-run-grant" => {
            let lane = if record.get("lane").and_then(Value::as_str) == Some("write") { "writes" } else { "shell" };
            Some(format!("Allow {lane} for {}", field("childLabel")))
        }
        "hook-proposal" => Some(hook_proposal_headline(record.get("action").and_then(Value::as_str)).to_owned()),
        "scheduled-task" | "assistant-automation" => schedule_approval_headline(record).map(str::to_owned),
        _ => None,
    }
}

/// `ApprovalCardKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalCardKind {
    /// `generic`.
    Generic,
    /// `explicit`.
    Explicit,
    /// `mac`.
    Mac,
    /// `batch`.
    Batch,
    /// `held_change`.
    HeldChange,
    /// `schedule`.
    Schedule,
}

impl ApprovalCardKind {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Explicit => "explicit",
            Self::Mac => "mac",
            Self::Batch => "batch",
            Self::HeldChange => "held_change",
            Self::Schedule => "schedule",
        }
    }
}

/// `ApprovalCardArgument`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCardArgument {
    /// Key.
    pub key: String,
    /// Value.
    pub value: String,
}

/// `ApprovalCardButton`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCardButton {
    /// Label.
    pub label: String,
    /// `allow` or `deny`.
    pub decision: &'static str,
    /// `chat` or `always`.
    pub scope: Option<&'static str>,
    /// The status line once accepted.
    pub answered: String,
}

/// A body or previous body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardText {
    /// `command` or `text`.
    pub format: &'static str,
    /// The text.
    pub text: String,
}

/// `CommandTag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandTag {
    /// Label.
    pub label: String,
    /// `calm` or `risk`.
    pub tone: &'static str,
}

/// `CommandReading`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReading {
    /// The plain-words description.
    pub explanation: Option<String>,
    /// Tags.
    pub tags: Vec<CommandTag>,
}

/// `ApprovalCardBatchRow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCardBatchRow {
    /// Label.
    pub label: String,
    /// Value.
    pub value: String,
}

/// `ApprovalCard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCard {
    /// Kind.
    pub kind: ApprovalCardKind,
    /// Mac part.
    pub mac: Option<MacPart>,
    /// Title.
    pub title: String,
    /// Arguments, short values first.
    pub arguments: Vec<ApprovalCardArgument>,
    /// The whole thing under review.
    pub body: Option<CardText>,
    /// Plain words (plain-words holders only).
    pub explanation: Option<String>,
    /// Tags (plain-words holders only).
    pub tags: Option<Vec<CommandTag>>,
    /// The hook as it is now.
    pub previous: Option<CardText>,
    /// Batch rows.
    pub rows: Option<Vec<ApprovalCardBatchRow>>,
    /// Notes.
    pub notes: Option<Vec<String>>,
    /// Deny first, then the allows.
    pub buttons: Vec<ApprovalCardButton>,
    /// Set when this device may only deny.
    pub allow_on_mac: Option<&'static str>,
}

/// `APPROVAL_CARD_LIMITS`.
pub mod limits {
    /// Title.
    pub const TITLE: usize = 200;
    /// Argument count.
    pub const ARGUMENT_COUNT: usize = 16;
    /// Key.
    pub const KEY: usize = 40;
    /// Value.
    pub const VALUE: usize = 500;
    /// Body.
    pub const BODY: usize = 16_000;
    /// Rows.
    pub const ROWS: usize = 60;
    /// Notes.
    pub const NOTES: usize = 6;
    /// Note.
    pub const NOTE: usize = 400;
    /// Explanation.
    pub const EXPLANATION: usize = 400;
    /// Tags.
    pub const TAGS: usize = 8;
    /// Tag label.
    pub const TAG_LABEL: usize = 80;
}

/// `orderApprovalArguments`: short values first, stable.
pub fn order_approval_arguments(entries: Vec<ApprovalCardArgument>) -> Vec<ApprovalCardArgument> {
    let mut entries = entries;
    entries.sort_by_key(|entry| entry.value.chars().count());
    entries
}

/// `ApprovalCardInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalCardInput {
    /// The approval's source.
    pub source: ApprovalCardSource,
    /// The host lets this device allow.
    pub can_allow: bool,
    /// Broader-than-once scopes offered (`chat`, `always`).
    pub scopes: Vec<String>,
    /// Details.
    pub details: Option<Value>,
    /// The host could not keep the details.
    pub details_omitted: bool,
    /// A Bot's Always label.
    pub always_label: Option<String>,
    /// Notes.
    pub notes: Vec<String>,
    /// The command reading, unvalidated.
    pub reading: Option<Value>,
    /// The device holds `approval:plain-words`.
    pub plain_words: bool,
}

impl ApprovalCardInput {
    /// A plain card for `tool_name` with `summary`.
    pub fn new(tool_name: &str, summary: &str, can_allow: bool) -> Self {
        Self {
            source: ApprovalCardSource { tool_name: tool_name.to_owned(), summary: summary.to_owned(), preview: None },
            can_allow,
            scopes: Vec::new(),
            details: None,
            details_omitted: false,
            always_label: None,
            notes: Vec::new(),
            reading: None,
            plain_words: false,
        }
    }
}

const ALLOW_ON_MAC: &str = "Allow it on your Mac.";

fn clip(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_owned(), true);
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    (format!("{kept}…"), false)
}

fn has_hidden_character(ch: char) -> bool {
    let code = u32::from(ch);
    matches!(code, 0x00..=0x08 | 0x0b..=0x1f | 0x7f..=0x9f | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x2069 | 0xfeff)
}

/// `commandExplanation`: one trimmed line, bounded.
pub fn command_explanation(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let replaced: String = text.chars().map(|c| if has_hidden_character(c) { ' ' } else { c }).collect();
    let mut line = String::with_capacity(replaced.len());
    let mut in_space = false;
    for ch in replaced.chars() {
        if crate::text::is_js_whitespace(ch) {
            if !in_space {
                line.push(' ');
            }
            in_space = true;
        } else {
            line.push(ch);
            in_space = false;
        }
    }
    let line = js_trim(&line);
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= limits::EXPLANATION {
        return Some(line.to_owned());
    }
    let kept: String = line.chars().take(limits::EXPLANATION - 1).collect();
    Some(format!("{}…", kept.trim_end()))
}

/// `parseCommandReading`: strict, or dropped whole.
pub fn parse_command_reading(value: Option<&Value>) -> Option<CommandReading> {
    let record = value?.as_object()?;
    if record.keys().any(|key| key != "explanation" && key != "tags") {
        return None;
    }
    let raw_tags = record.get("tags")?.as_array()?;
    if raw_tags.len() > limits::TAGS {
        return None;
    }
    let mut tags = Vec::with_capacity(raw_tags.len());
    for entry in raw_tags {
        let entry = entry.as_object()?;
        if entry.keys().any(|key| key != "label" && key != "tone") {
            return None;
        }
        let label = entry.get("label")?.as_str()?;
        if js_trim(label).is_empty() || label.chars().count() > limits::TAG_LABEL {
            return None;
        }
        let tone = match entry.get("tone")?.as_str()? {
            "calm" => "calm",
            "risk" => "risk",
            _ => return None,
        };
        tags.push(CommandTag { label: label.to_owned(), tone });
    }
    match record.get("explanation") {
        Some(raw) => {
            let explanation = command_explanation(raw)?;
            (raw.as_str() == Some(explanation.as_str()))
                .then_some(CommandReading { explanation: Some(explanation), tags })
        }
        None => Some(CommandReading { explanation: None, tags }),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.as_str().is_empty(),
        Some(other) => other.as_f64().is_none_or(|n| n != 0.0 && !n.is_nan()),
    }
}

/// A required string field; anything else fails the card closed.
fn text_of(record: &Object, key: &str) -> Result<String, ()> {
    record.get(key).and_then(Value::as_str).map(str::to_owned).ok_or(())
}

/// `a ?? b` over two string fields.
fn text_or(record: &Object, first: &str, second: &str) -> Result<String, ()> {
    match record.get(first) {
        Some(value) if !value.is_null() => value.as_str().map(str::to_owned).ok_or(()),
        _ => text_of(record, second),
    }
}

fn hook_text(hook: &Object) -> Result<String, ()> {
    let event = text_of(hook, "event")?;
    let matcher = text_of(hook, "matcher")?;
    let command = text_of(hook, "command")?;
    let env_allow = hook.get("envAllow").and_then(Value::as_array).ok_or(())?;
    let mut lines = vec![
        format!("event: {event}"),
        format!("matcher: {}", if matcher.is_empty() { "Everything" } else { matcher.as_str() }),
        format!("command: {command}"),
        format!("timeout: {}s", js_text(hook.get("timeoutSeconds"))),
        format!("runs: {}", if truthy(hook.get("async")) { "in the background" } else { "before the chat goes on" }),
        format!("if it fails: {}", if truthy(hook.get("failClosed")) { "block" } else { "continue" }),
    ];
    if !env_allow.is_empty() {
        let names: Vec<String> = env_allow.iter().map(|v| js_text(Some(v))).collect();
        lines.push(format!("environment: {}", names.join(", ")));
    }
    Ok(lines.join("\n"))
}

struct Draft {
    args: Vec<ApprovalCardArgument>,
    notes: Vec<String>,
    complete: bool,
    kind: ApprovalCardKind,
    mac: Option<MacPart>,
    body: Option<CardText>,
    previous: Option<CardText>,
    rows: Option<Vec<ApprovalCardBatchRow>>,
    reading: Option<CommandReading>,
    allow_label: String,
    deny_label: String,
    title: String,
    host_only: bool,
}

impl Draft {
    fn arg(&mut self, key: &str, value: String) {
        self.args.push(ApprovalCardArgument { key: key.to_owned(), value });
    }

    fn text(&mut self, value: &str, format: &'static str) -> CardText {
        let (text, complete) = clip(value, limits::BODY);
        self.complete &= complete;
        CardText { format, text }
    }
}

fn fill_details(
    draft: &mut Draft,
    input: &ApprovalCardInput,
    kind: Option<&str>,
    details: Option<&Object>,
) -> Result<(), ()> {
    let Some(kind) = kind else {
        let source = &input.source;
        let part = approval_mac_part(source);
        let command = approval_command(source);
        let path = approval_file_path(source);
        let site = approval_target(&source.summary);
        if let Some(part) = part {
            draft.kind = ApprovalCardKind::Mac;
            draft.mac = Some(part);
        }
        if part == Some(MacPart::ComputerUse) {
            draft.host_only = true;
        }
        if source.tool_name == "classify" || source.tool_name == "generate_image" {
            draft.kind = ApprovalCardKind::Explicit;
            draft.host_only = true;
        }
        if let Some(site) = site {
            draft.arg("site", site);
        }
        if let Some(path) = path {
            draft.arg("path", path);
        }
        draft.arg("tool", tool_label(&source.tool_name));
        draft.body = Some(match &command {
            Some(command) => draft.text(command, "command"),
            None => draft.text(&source.summary, "text"),
        });
        if input.plain_words && part == Some(MacPart::Shell) && command.is_some() {
            draft.reading = parse_command_reading(input.reading.as_ref());
        }
        return Ok(());
    };
    let record = details.ok_or(())?;
    match kind {
        "omitted" => draft.host_only = true,
        "scheduled-task" | "assistant-automation" => {
            draft.kind = ApprovalCardKind::Schedule;
            draft.arg("name", text_of(record, "name")?);
            draft.arg("when", text_of(record, "cron")?);
            draft.arg("time zone", text_of(record, "timezone")?);
            let access = if record.get("permission").and_then(Value::as_str) == Some("full") {
                "Full access"
            } else {
                "Read-only"
            };
            draft.arg("access", access.to_owned());
            let task = kind == "scheduled-task";
            let work = if task {
                [record.get("prompt"), record.get("script")]
                    .into_iter()
                    .flatten()
                    .find(|v| !v.is_null())
                    .map_or(Ok(String::new()), |v| v.as_str().map(str::to_owned).ok_or(()))?
            } else {
                record.get("prompt").and_then(Value::as_str).unwrap_or("").to_owned()
            };
            if !work.is_empty() {
                let format = if task && record.get("mode").and_then(Value::as_str) == Some("script") {
                    "command"
                } else {
                    "text"
                };
                draft.body = Some(draft.text(&work, format));
            }
        }
        "hook-proposal" => {
            draft.kind = ApprovalCardKind::HeldChange;
            draft.allow_label = "Apply".to_owned();
            draft.deny_label = "Dismiss".to_owned();
            draft.arg("name", text_of(record, "name")?);
            draft.arg("where", text_of(record, "scopeLabel")?);
            draft.arg("event", text_of(record, "event")?);
            let body = hook_text(record)?;
            draft.body = Some(draft.text(&body, "command"));
            if let Some(previous) = record.get("previous").filter(|v| truthy(Some(v))) {
                let text = hook_text(previous.as_object().ok_or(())?)?;
                draft.previous = Some(draft.text(&text, "command"));
            }
            let warnings = record.get("warnings").and_then(Value::as_array).ok_or(())?;
            for warning in warnings {
                draft.notes.push(js_text(Some(warning)));
            }
            if record.get("scriptCoverage").and_then(Value::as_str) == Some("partial") {
                draft.notes.push("The command also runs something Aiden can’t follow to a file.".to_owned());
            }
        }
        "subagent-shell" => {
            draft.kind = ApprovalCardKind::Mac;
            draft.mac = Some(MacPart::Shell);
            draft.arg("who", text_of(record, "childLabel")?);
            draft.arg("folder", text_of(record, "initialCwd")?);
            draft.arg("workspace", text_or(record, "worktreeLabel", "workspaceLabel")?);
            let command = text_of(record, "command")?;
            draft.body = Some(draft.text(&command, "command"));
        }
        "subagent-workspace-write" => {
            draft.kind = ApprovalCardKind::Mac;
            draft.mac = Some(MacPart::Files);
            draft.arg("who", text_of(record, "childLabel")?);
            draft.arg("path", text_of(record, "path")?);
            draft.arg("workspace", text_or(record, "worktreeLabel", "workspaceLabel")?);
            draft.arg(
                "size",
                format!("{} → {} bytes", js_text(record.get("beforeBytes")), js_text(record.get("afterBytes"))),
            );
            let diff = text_of(record, "diffPreview")?;
            draft.body = Some(draft.text(&diff, "command"));
            if js_trim(&diff).is_empty() {
                draft.complete = false;
            }
            if record.get("diffTruncated") != Some(&Value::Bool(false)) {
                draft.complete = false;
            }
        }
        "subagent-mcp-mutation" => {
            draft.arg("who", text_of(record, "childLabel")?);
            draft.arg("server", text_of(record, "serverId")?);
            draft.arg("tool", text_of(record, "toolName")?);
            draft.arg("effect", text_of(record, "destructive")?);
            let changes = if record.get("classification").and_then(Value::as_str) == Some("declared_mutating") {
                "declared"
            } else {
                "not proven read-only"
            };
            draft.arg("changes", changes.to_owned());
            draft.allow_label = if truthy(record.get("priorUnknownEffect")) {
                "Allow once after unknown outcome".to_owned()
            } else {
                "Allow once".to_owned()
            };
            let arguments = text_of(record, "canonicalArguments")?;
            draft.body = Some(draft.text(&arguments, "command"));
            if js_trim(&arguments).is_empty() {
                draft.complete = false;
            }
        }
        "subagent-run-grant" => {
            draft.kind = ApprovalCardKind::Explicit;
            draft.allow_label = "Allow for run".to_owned();
            draft.arg("who", text_of(record, "childLabel")?);
            draft.arg("workspace", text_or(record, "worktreeLabel", "workspaceLabel")?);
            let reach = if truthy(record.get("fullHostAccess")) { "Full host" } else { "This workspace" };
            draft.arg("reach", reach.to_owned());
            if truthy(record.get("noRollback")) {
                draft.notes.push("Changes in this run can’t be rolled back.".to_owned());
            }
            draft.host_only = true;
        }
        "form-fill-batch" => {
            let rows = record.get("rows").and_then(Value::as_array).ok_or(())?;
            draft.kind = ApprovalCardKind::Batch;
            draft.deny_label = "Cancel".to_owned();
            draft.allow_label = format!("Fill {} field{}", rows.len(), if rows.len() == 1 { "" } else { "s" });
            draft.arg("app", text_of(record, "targetApp")?);
            draft.arg("window", text_of(record, "targetTitle")?);
            draft.arg("from", text_of(record, "sourceDocument")?);
            draft.complete &= rows.len() <= limits::ROWS;
            let mut shown = Vec::new();
            for row in rows.iter().take(limits::ROWS) {
                let row = row.as_object().ok_or(())?;
                let (value, complete) = clip(&text_of(row, "value")?, limits::VALUE);
                draft.complete &= complete;
                shown.push(ApprovalCardBatchRow { label: clip(&text_of(row, "label")?, limits::KEY * 2).0, value });
            }
            draft.rows = Some(shown);
        }
        "model-classification" => {
            draft.kind = ApprovalCardKind::Explicit;
            draft.host_only = true;
        }
        "computer-use-access" => {
            draft.kind = ApprovalCardKind::Mac;
            draft.mac = Some(MacPart::ComputerUse);
            draft.title = "Use your Mac with Computer Use?".to_owned();
            draft.arg("reach", "Every app".to_owned());
            draft.notes.push("macOS permissions for Computer Use are set up on the Mac.".to_owned());
        }
        _ => draft.host_only = true,
    }
    Ok(())
}

fn allow_button(label: &str, scope: Option<&'static str>, answered: &str) -> ApprovalCardButton {
    ApprovalCardButton { label: label.to_owned(), decision: "allow", scope, answered: answered.to_owned() }
}

/// `buildApprovalCard`: complete or deny-only, never an allow for something the device could not see.
pub fn build_approval_card(input: &ApprovalCardInput) -> ApprovalCard {
    let details = input.details.as_ref();
    let record = details.and_then(Value::as_object);
    let details_kind = record.and_then(|r| r.get("kind")).and_then(Value::as_str);
    let mut draft = Draft {
        args: Vec::new(),
        notes: input.notes.clone(),
        complete: !input.details_omitted,
        kind: ApprovalCardKind::Generic,
        mac: None,
        body: None,
        previous: None,
        rows: None,
        reading: None,
        allow_label: "Allow once".to_owned(),
        deny_label: "Deny".to_owned(),
        title: approval_details_headline(details).unwrap_or_else(|| approval_headline(&input.source)),
        host_only: false,
    };
    let case = if input.details_omitted && details_kind.is_some() { Some("omitted") } else { details_kind };
    if fill_details(&mut draft, input, case, record).is_err() {
        draft.host_only = true;
        draft.args.clear();
        draft.rows = None;
        draft.body = None;
        draft.previous = None;
        draft.reading = None;
    }

    let mut complete = draft.complete;
    let bounded: Vec<ApprovalCardArgument> = draft
        .args
        .iter()
        .filter(|entry| !js_trim(&entry.value).is_empty())
        .take(limits::ARGUMENT_COUNT)
        .map(|entry| {
            let (value, fits) = clip(&entry.value, limits::VALUE);
            complete &= fits;
            ApprovalCardArgument { key: clip(&entry.key, limits::KEY).0, value }
        })
        .collect();
    let arguments = order_approval_arguments(bounded);
    let title = clip(&draft.title, limits::TITLE).0;
    let may_allow = input.can_allow && complete && !draft.host_only;
    let mut buttons = vec![ApprovalCardButton {
        label: draft.deny_label.clone(),
        decision: "deny",
        scope: None,
        answered: approval_status_label(ApprovalStatus::Deny).to_owned(),
    }];
    if may_allow {
        let answered = if draft.allow_label == "Apply" {
            "Applied"
        } else {
            approval_status_label(ApprovalStatus::Allow { scope: None, workspace_always: false })
        };
        buttons.push(allow_button(&draft.allow_label, None, answered));
        if details_kind.is_none() {
            let offers = |scope: &str| input.scopes.iter().any(|s| s == scope);
            if offers("chat") {
                let answered =
                    approval_status_label(ApprovalStatus::Allow { scope: Some("chat"), workspace_always: false });
                buttons.push(allow_button("Allow in this chat", Some("chat"), answered));
            }
            if offers("always") {
                buttons.push(match &input.always_label {
                    Some(label) => allow_button(
                        label,
                        Some("always"),
                        approval_status_label(ApprovalStatus::Allow { scope: Some("always"), workspace_always: false }),
                    ),
                    None => allow_button(
                        "Allow in this workspace",
                        Some("always"),
                        approval_status_label(ApprovalStatus::Allow { scope: Some("always"), workspace_always: true }),
                    ),
                });
            }
        }
    }
    let body = draft.body.filter(|b| !js_trim(&b.text).is_empty());
    let explanation = body.as_ref().and(draft.reading.as_ref()).and_then(|r| r.explanation.clone());
    let tags = body.as_ref().and(draft.reading.as_ref()).filter(|r| !r.tags.is_empty()).map(|r| r.tags.clone());
    let notes = (!draft.notes.is_empty())
        .then(|| draft.notes.iter().take(limits::NOTES).map(|note| clip(note, limits::NOTE).0).collect());
    ApprovalCard {
        kind: draft.kind,
        mac: draft.mac,
        title,
        arguments,
        body,
        explanation,
        tags,
        previous: draft.previous,
        rows: draft.rows,
        notes,
        buttons,
        allow_on_mac: (!may_allow).then_some(ALLOW_ON_MAC),
    }
}

/// `approvalCardAllows`: whether a card lets this device allow at `scope` (`None` is once).
pub fn approval_card_allows(card: &ApprovalCard, scope: Option<&str>) -> bool {
    let wanted = scope.unwrap_or("once");
    card.buttons.iter().any(|button| button.decision == "allow" && button.scope.unwrap_or("once") == wanted)
}
