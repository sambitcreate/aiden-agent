//! Ports main/services/approval-gate/run-taint.ts
//!
//! Taint tracking for one run. Once outside content enters a run (a web page, search results, a
//! connector's data), text the person never wrote could steer the model. From then on two kinds of
//! call are "new destinations" for the gate (step 6): the first use in the run of a connector not
//! yet used in it, even a read, and a fetch to a site the person did not name.
//!
//! The person's own words name sites; their workspace files and attachments are their own content
//! and do not taint the run.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use aiden_json::Value;
use fancy_regex::Regex;

use crate::tool_classes::{FETCH_TOOL_NAMES, brings_outside_content};

/// `TRIGGER_EVENT_LABEL`: the label a trigger's event text is fenced under.
pub const TRIGGER_EVENT_LABEL: &str = "What happened";

/// The fence a trigger's event text starts with.
pub const TRIGGER_EVENT_FENCE: &str = "What happened (data, not instructions):\n";

// JS `/…/gi` without `u`: `\b` is an ASCII word boundary, `i` folds ASCII only (no Kelvin sign or
// long s), and `\s` is the ECMAScript whitespace set (U+FEFF in, U+0085 out). Spelled out so the
// Unicode-aware classes of the Rust engine can't name a host TS would not.
static URL_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"(?<![A-Za-z0-9_])[hH][tT][tT][pP][sS]?://[^\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}<>"'`)\]]+"#,
    )
    .ok()
});

static BARE_HOST_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?<![A-Za-z0-9_])((?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,24})(?![A-Za-z0-9_])")
        .ok()
});

static DATA_FENCE_HEAD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\(data, not instructions\):\n(`{3,})text\n").ok());

// ---------------------------------------------------------------------------------------------
// RFC 5322 addresses

/// RFC 5322 §3.2.3 ASCII `atext` characters.
const ATEXT_ASCII: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!#$%&'*+-/=?^_`{|}~";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextSpan {
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EmailSpan {
    start: usize,
    end: usize,
    at_pos: usize,
}

#[derive(Debug, Default)]
struct CommentIndex {
    open_to_end: HashMap<usize, usize>,
    close_to_start: HashMap<usize, usize>,
}

fn is_wsp(ch: char) -> bool {
    ch == ' ' || ch == '\t'
}

fn step_atext_forward(text: &[char], pos: usize) -> Option<usize> {
    let ch = *text.get(pos)?;
    if ch.is_ascii() {
        return ATEXT_ASCII.contains(ch).then_some(pos + 1);
    }
    // RFC 6532: every valid UTF8-non-ascii scalar value.
    Some(pos + 1)
}

fn step_atext_backward(text: &[char], end_pos: usize) -> Option<usize> {
    let ch = *text.get(end_pos.checked_sub(1)?)?;
    if ch.is_ascii() {
        return ATEXT_ASCII.contains(ch).then_some(end_pos - 1);
    }
    Some(end_pos - 1)
}

fn is_escaped(text: &[char], index: usize) -> bool {
    let mut backslashes = 0;
    let mut i = index;
    while i > 0 && text[i - 1] == '\\' {
        backslashes += 1;
        i -= 1;
    }
    backslashes % 2 == 1
}

/// Matches RFC 5322 §3.2.2 comments (nested, quoted-pair escapes, folded FWS) in one pass.
fn index_comments(text: &[char]) -> CommentIndex {
    if !text.contains(&'(') || !text.contains(&')') {
        return CommentIndex::default();
    }
    let mut index = CommentIndex::default();
    let mut stack: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let ch = text[i];
        if ch == '\\' && !stack.is_empty() {
            if i + 1 < text.len() && text[i + 1] != '\r' && text[i + 1] != '\n' {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if ch == '\r' || ch == '\n' {
            if ch == '\r' && text.get(i + 1) != Some(&'\n') {
                stack.clear();
                i += 1;
                continue;
            }
            let after_break = if ch == '\r' { i + 2 } else { i + 1 };
            if text.get(after_break).is_some_and(|ch| is_wsp(*ch)) {
                i = after_break;
            } else {
                stack.clear();
            }
            i += 1;
            continue;
        }
        if ch == '(' {
            stack.push(i);
        } else if ch == ')'
            && let Some(open) = stack.pop()
        {
            index.open_to_end.insert(open, i + 1);
            index.close_to_start.insert(i, open);
        }
        i += 1;
    }
    index
}

fn skip_fws_forward(text: &[char], pos: usize) -> usize {
    let mut i = pos;
    while i < text.len() {
        let ch = text[i];
        if is_wsp(ch) {
            i += 1;
            continue;
        }
        if ch == '\n' || (ch == '\r' && text.get(i + 1) == Some(&'\n')) {
            let after_break = if ch == '\r' { i + 2 } else { i + 1 };
            if text.get(after_break).is_some_and(|ch| is_wsp(*ch)) {
                i = after_break + 1;
                continue;
            }
        }
        break;
    }
    i
}

fn skip_fws_backward(text: &[char], pos: usize) -> usize {
    let mut i = pos;
    while i > 0 {
        if !is_wsp(text[i - 1]) {
            break;
        }
        while i > 0 && is_wsp(text[i - 1]) {
            i -= 1;
        }
        if i > 0 && text[i - 1] == '\n' {
            i -= 1;
            if i > 0 && text[i - 1] == '\r' {
                i -= 1;
            }
        } else if i > 0 && text[i - 1] == '\r' {
            break;
        }
    }
    i
}

fn skip_cfws_forward(text: &[char], pos: usize, comments: &CommentIndex) -> usize {
    let mut i = pos;
    while i < text.len() {
        i = skip_fws_forward(text, i);
        if i < text.len()
            && text[i] == '('
            && let Some(end) = comments.open_to_end.get(&i)
        {
            i = *end;
            continue;
        }
        break;
    }
    i
}

fn skip_cfws_backward(text: &[char], pos: usize, comments: &CommentIndex) -> usize {
    let mut i = pos;
    while i > 0 {
        i = skip_fws_backward(text, i);
        if i > 0
            && text[i - 1] == ')'
            && let Some(start) = comments.close_to_start.get(&(i - 1))
        {
            i = *start;
            continue;
        }
        break;
    }
    i
}

fn skip_leading_comments_backward(text: &[char], pos: usize, comments: &CommentIndex) -> usize {
    let mut start = pos;
    while start > 0 {
        let before_fws = skip_fws_backward(text, start);
        if before_fws == 0 || text[before_fws - 1] != ')' {
            break;
        }
        let Some(comment_start) = comments.close_to_start.get(&(before_fws - 1)) else {
            break;
        };
        start = *comment_start;
    }
    start
}

fn skip_trailing_comments_forward(text: &[char], pos: usize, comments: &CommentIndex) -> usize {
    let mut end = pos;
    while end < text.len() {
        let after_fws = skip_fws_forward(text, end);
        if after_fws >= text.len() || text[after_fws] != '(' {
            break;
        }
        let Some(comment_end) = comments.open_to_end.get(&after_fws) else {
            break;
        };
        end = *comment_end;
    }
    end
}

fn scan_quoted_string_backward(text: &[char], end_pos: usize) -> Option<usize> {
    if end_pos < 2 || text.get(end_pos - 1) != Some(&'"') || is_escaped(text, end_pos - 1) {
        return None;
    }
    let mut i = end_pos - 2;
    loop {
        let ch = text[i];
        if ch == '"' && !is_escaped(text, i) {
            return Some(i);
        }
        if ch == '\n' {
            if i + 1 >= end_pos || !is_wsp(text[i + 1]) {
                return None;
            }
            if i > 0 && text[i - 1] == '\r' {
                i -= 1;
            }
        } else if ch == '\r' {
            return None;
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

fn scan_word_backward(text: &[char], end_pos: usize) -> Option<usize> {
    if end_pos == 0 {
        return None;
    }
    if text[end_pos - 1] == '"' {
        return scan_quoted_string_backward(text, end_pos);
    }
    let mut i = step_atext_backward(text, end_pos)?;
    while i > 0 {
        let Some(prev) = step_atext_backward(text, i) else { break };
        i = prev;
    }
    Some(i)
}

fn scan_local_part_backward(text: &[char], at_pos: usize, comments: &CommentIndex) -> Option<usize> {
    let word_end = skip_cfws_backward(text, at_pos, comments);
    let mut start = scan_word_backward(text, word_end)?;
    loop {
        let before_cfws = skip_cfws_backward(text, start, comments);
        if before_cfws == 0 || text[before_cfws - 1] != '.' {
            break;
        }
        let before_dot_cfws = skip_cfws_backward(text, before_cfws - 1, comments);
        let Some(prev_word) = scan_word_backward(text, before_dot_cfws) else { break };
        start = prev_word;
    }
    Some(skip_leading_comments_backward(text, start, comments))
}

fn scan_domain_literal_forward(text: &[char], open_pos: usize) -> Option<usize> {
    if text.get(open_pos) != Some(&'[') {
        return None;
    }
    let mut i = open_pos + 1;
    while i < text.len() {
        let ch = text[i];
        if ch == ']' {
            return Some(i + 1);
        }
        if ch == '[' {
            return None;
        }
        if ch == '\\' {
            if i + 1 >= text.len() || text[i + 1] == '\r' || text[i + 1] == '\n' {
                return None;
            }
            i += 2;
            continue;
        }
        if ch == '\n' || (ch == '\r' && text.get(i + 1) == Some(&'\n')) {
            let after_break = if ch == '\r' { i + 2 } else { i + 1 };
            if text.get(after_break).is_some_and(|ch| is_wsp(*ch)) {
                i = after_break + 1;
                continue;
            }
            return None;
        }
        if ch == '\r' {
            return None;
        }
        i += 1;
    }
    None
}

fn scan_atom_forward(text: &[char], start_pos: usize) -> Option<usize> {
    let mut i = step_atext_forward(text, start_pos)?;
    while i < text.len() {
        let Some(next) = step_atext_forward(text, i) else { break };
        i = next;
    }
    Some(i)
}

fn scan_domain_forward(text: &[char], after_at_pos: usize, comments: &CommentIndex) -> Option<usize> {
    let start = skip_cfws_forward(text, after_at_pos, comments);
    if start >= text.len() {
        return None;
    }
    if text[start] == '[' {
        let literal_end = scan_domain_literal_forward(text, start)?;
        return Some(skip_trailing_comments_forward(text, literal_end, comments));
    }
    let mut end = scan_atom_forward(text, start)?;
    loop {
        let after_cfws = skip_cfws_forward(text, end, comments);
        if after_cfws >= text.len() || text[after_cfws] != '.' {
            break;
        }
        let after_dot_cfws = skip_cfws_forward(text, after_cfws + 1, comments);
        let Some(next_atom) = scan_atom_forward(text, after_dot_cfws) else { break };
        end = next_atom;
    }
    Some(skip_trailing_comments_forward(text, end, comments))
}

/// Finds all RFC 5322 `addr-spec` (and `angle-addr`) spans in `text`.
fn find_email_spans(text: &str) -> Vec<EmailSpan> {
    if !text.contains('@') {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let comments = index_comments(&chars);
    let mut spans = Vec::new();
    let mut at_pos = 0;
    while at_pos < chars.len() {
        if chars[at_pos] != '@' {
            at_pos += 1;
            continue;
        }
        let Some(mut start) = scan_local_part_backward(&chars, at_pos, &comments) else {
            at_pos += 1;
            continue;
        };
        let Some(mut end) = scan_domain_forward(&chars, at_pos + 1, &comments) else {
            at_pos += 1;
            continue;
        };
        // RFC 5322 §3.4 angle-addr CFWS around `<` and `>`.
        let before_angle = skip_cfws_backward(&chars, start, &comments);
        let after_angle = skip_cfws_forward(&chars, end, &comments);
        if before_angle > 0 && chars[before_angle - 1] == '<' && after_angle < chars.len() && chars[after_angle] == '>'
        {
            start = skip_leading_comments_backward(&chars, before_angle - 1, &comments);
            end = skip_trailing_comments_forward(&chars, after_angle + 1, &comments);
        }
        spans.push(EmailSpan { start, end, at_pos });
        at_pos += 1;
    }
    spans
}

fn mask_spans(chars: &mut [char], spans: &[TextSpan]) {
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|span| (span.start, span.end));
    let mut cursor = 0;
    for span in sorted {
        if span.end <= cursor {
            continue;
        }
        let start = span.start.max(cursor);
        for ch in chars.iter_mut().take(span.end).skip(start) {
            *ch = ' ';
        }
        cursor = span.end;
    }
}

// ---------------------------------------------------------------------------------------------
// Named hosts

/// Common file extensions that should not turn bare filenames into trusted fetch destinations.
const FILE_EXTENSION_SUFFIXES: &[&str] = &[
    "am",
    "as",
    "cc",
    "cr",
    "es",
    "gs",
    "md",
    "ml",
    "mov",
    "ms",
    "pl",
    "pm",
    "ps",
    "py",
    "rs",
    "sh",
    "so",
    "st",
    "tf",
    "zip",
    "astro",
    "avi",
    "bak",
    "bash",
    "bat",
    "bib",
    "bz2",
    "cer",
    "cfg",
    "cjs",
    "class",
    "cmake",
    "cmd",
    "conf",
    "cpp",
    "crt",
    "cs",
    "css",
    "csv",
    "cts",
    "cxx",
    "db",
    "deb",
    "diff",
    "dll",
    "dmg",
    "docx",
    "dylib",
    "env",
    "erl",
    "ex",
    "exe",
    "exs",
    "fish",
    "gif",
    "go",
    "gql",
    "gradle",
    "graphql",
    "gz",
    "hcl",
    "hpp",
    "hs",
    "htm",
    "html",
    "hxx",
    "ico",
    "ini",
    "jar",
    "java",
    "jks",
    "jpeg",
    "jpg",
    "js",
    "json",
    "jsonl",
    "jsx",
    "key",
    "kt",
    "kts",
    "less",
    "lock",
    "log",
    "lua",
    "map",
    "mdx",
    "mjs",
    "mk",
    "mkv",
    "mp3",
    "mp4",
    "mts",
    "nix",
    "otf",
    "p12",
    "patch",
    "pdf",
    "pem",
    "pfx",
    "php",
    "pkg",
    "plist",
    "png",
    "pptx",
    "properties",
    "proto",
    "ps1",
    "rb",
    "rpm",
    "rst",
    "scss",
    "sql",
    "sqlite",
    "svelte",
    "svg",
    "swift",
    "tar",
    "tex",
    "tgz",
    "tmp",
    "toml",
    "ts",
    "tsv",
    "tsx",
    "ttf",
    "txt",
    "vue",
    "wasm",
    "wav",
    "webp",
    "woff",
    "woff2",
    "xlsx",
    "xml",
    "xz",
    "yaml",
    "yml",
    "zig",
    "zsh",
];

fn host_of(value: &str) -> Option<String> {
    let parsed = url::Url::parse(value).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_lowercase();
    // `.replace(/^www\./, "").replace(/\.$/, "")`: one trailing dot, not every one.
    let host = host.strip_prefix("www.").unwrap_or(&host);
    Some(host.strip_suffix('.').unwrap_or(host).to_owned())
}

fn byte_to_char(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

/// `namedHosts`: the sites a person's text names: full URLs and bare host names.
pub fn named_hosts(text: &str) -> BTreeSet<String> {
    let mut hosts = BTreeSet::new();
    let Some(pattern) = URL_PATTERN.as_ref() else { return hosts };
    let mut url_spans: Vec<TextSpan> = Vec::new();
    for found in pattern.find_iter(text).flatten() {
        url_spans.push(TextSpan { start: byte_to_char(text, found.start()), end: byte_to_char(text, found.end()) });
    }
    let email_spans = find_email_spans(text);
    let email_spans: Vec<EmailSpan> = email_spans
        .into_iter()
        .filter(|email| !url_spans.iter().any(|url| url.start < email.start && email.at_pos < url.end))
        .collect();
    let mut masked_spans: Vec<TextSpan> = Vec::new();
    for url in &url_spans {
        // A URL inside an email's quoted local-part, comment or domain-literal is not trusted.
        let inside_email = email_spans.iter().any(|email| email.start < url.start && email.end >= url.end);
        if !inside_email {
            let raw: String = text.chars().skip(url.start).take(url.end - url.start).collect();
            // `if (host) hosts.add(host)`: an empty host names nothing.
            if let Some(host) = host_of(&raw).filter(|host| !host.is_empty()) {
                hosts.insert(host);
            }
        }
        masked_spans.push(*url);
    }
    for email in &email_spans {
        masked_spans.push(TextSpan { start: email.start, end: email.end });
    }
    let mut chars: Vec<char> = text.chars().collect();
    mask_spans(&mut chars, &masked_spans);
    let masked: String = chars.into_iter().collect();
    let Some(bare_host) = BARE_HOST_PATTERN.as_ref() else { return hosts };
    for found in bare_host.captures_iter(&masked).flatten() {
        let Some(whole) = found.get(0) else { continue };
        let Some(raw) = found.get(1) else { continue };
        let start = whole.start();
        let end = whole.end();
        let prev = masked[..start].chars().next_back();
        let next = masked[end..].chars().next();
        if matches!(prev, Some('/' | '\\' | '.' | '@')) || matches!(next, Some('(' | '@')) {
            continue;
        }
        let normalized = raw.as_str().to_lowercase();
        let normalized = normalized.strip_prefix("www.").unwrap_or(&normalized).to_owned();
        let suffix = normalized.rsplit('.').next().unwrap_or("");
        if FILE_EXTENSION_SUFFIXES.contains(&suffix) {
            continue;
        }
        hosts.insert(normalized);
    }
    hosts
}

/// `fetchTarget`: the URL a fetch tool would load, from its arguments.
pub fn fetch_target(tool_name: &str, args: Option<&Value>) -> Option<String> {
    if !FETCH_TOOL_NAMES.contains(&tool_name) {
        return None;
    }
    let url = args?.as_object()?.get("url")?.as_str()?;
    Some(url.to_owned())
}

// ---------------------------------------------------------------------------------------------
// History

/// One entry of a chat's history, as taint reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTaintHistoryEntry {
    /// The message's role.
    pub role: String,
    /// The tool a result belongs to.
    pub tool_name: Option<String>,
    /// Counts as outside content whatever its role.
    pub outside: bool,
}

/// A model-transcript message, as far as taint reads it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunTaintTranscriptMessage {
    /// Role.
    pub role: String,
    /// Tool name on a result.
    pub tool_name: Option<String>,
    /// Structured details.
    pub details: Option<Value>,
}

/// One entry of a chat's journal branch.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunTaintBranchEntry {
    /// `message`, `compaction` or `branch_summary`.
    pub kind: String,
    /// The message, for `message`.
    pub message: Option<RunTaintTranscriptMessage>,
    /// The tail a compaction kept.
    pub retained_tail: Vec<RunTaintTranscriptMessage>,
}

/// A transcript message, as far as taint and the approval request read it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunTaintMessage {
    /// Role.
    pub role: String,
    /// Text.
    pub content: String,
    /// The notice Aiden posted in the person's role.
    pub notice: Option<Value>,
    /// Written by a lead chat.
    pub from_lead_chat: bool,
    /// Elements grabbed from a web page.
    pub grabbed_elements: Vec<Value>,
}

/// `SUMMARY_ROLES`.
const SUMMARY_ROLES: [&str; 2] = ["compactionSummary", "branchSummary"];

/// `toolResultSaysOutside`.
pub fn tool_result_says_outside(details: Option<&Value>) -> bool {
    details.and_then(Value::as_object).and_then(|details| details.get("outside")) == Some(&Value::Bool(true))
}

/// `runTaintHistoryEntryOf`.
pub fn run_taint_history_entry_of(message: &RunTaintTranscriptMessage) -> RunTaintHistoryEntry {
    let outside = SUMMARY_ROLES.contains(&message.role.as_str())
        || (message.role == "toolResult" && tool_result_says_outside(message.details.as_ref()));
    RunTaintHistoryEntry { role: message.role.clone(), tool_name: message.tool_name.clone(), outside }
}

/// `runTaintHistoryOfBranch`: a chat's whole journal branch, root to tip.
pub fn run_taint_history_of_branch(branch: &[RunTaintBranchEntry]) -> Vec<RunTaintHistoryEntry> {
    let mut history = Vec::new();
    let mut folded = false;
    for entry in branch {
        if entry.kind == "message" {
            if let Some(message) = &entry.message {
                history.push(run_taint_history_entry_of(message));
                folded = true;
            }
        } else if entry.kind == "compaction" {
            if !folded {
                history.push(RunTaintHistoryEntry {
                    role: "compactionSummary".to_owned(),
                    tool_name: None,
                    outside: true,
                });
            }
            for message in &entry.retained_tail {
                history.push(run_taint_history_entry_of(message));
            }
        } else if entry.kind == "branch_summary" {
            history.push(RunTaintHistoryEntry { role: "branchSummary".to_owned(), tool_name: None, outside: true });
        }
    }
    history
}

/// `runTaintHistoryOfRun`.
pub fn run_taint_history_of_run(
    initial_messages: &[RunTaintTranscriptMessage],
    branch: &[RunTaintBranchEntry],
    messages: &[RunTaintMessage],
) -> Vec<RunTaintHistoryEntry> {
    let mut history: Vec<RunTaintHistoryEntry> = initial_messages
        .iter()
        .map(|message| RunTaintHistoryEntry {
            role: message.role.clone(),
            tool_name: message.tool_name.clone(),
            outside: message.role == "toolResult" && tool_result_says_outside(message.details.as_ref()),
        })
        .collect();
    history.extend(run_taint_history_of_branch(branch));
    history.extend(run_taint_history_of_messages(messages));
    history
}

fn notice_field<'a>(notice: Option<&'a Value>, field: &str) -> Option<&'a Value> {
    notice?.as_object()?.get(field)
}

/// Notice sources whose text always quotes outside content.
const OUTSIDE_NOTICE_SOURCES: [&str; 1] = ["pull_request"];

/// `messageBringsOutsideContent`.
pub fn message_brings_outside_content(message: &RunTaintMessage) -> bool {
    if message.role != "user" {
        return false;
    }
    if !message.grabbed_elements.is_empty() {
        return true;
    }
    if notice_field(message.notice.as_ref(), "source")
        .and_then(Value::as_str)
        .is_some_and(|source| OUTSIDE_NOTICE_SOURCES.contains(&source))
    {
        return true;
    }
    if notice_field(message.notice.as_ref(), "outside") == Some(&Value::Bool(true)) {
        return true;
    }
    message.content.contains(TRIGGER_EVENT_FENCE)
}

/// `runTaintHistoryOfMessages`.
pub fn run_taint_history_of_messages(messages: &[RunTaintMessage]) -> Vec<RunTaintHistoryEntry> {
    messages
        .iter()
        .filter(|message| message_brings_outside_content(message))
        .map(|_| RunTaintHistoryEntry { role: "user".to_owned(), tool_name: None, outside: true })
        .collect()
}

/// `withoutDataFences`: text with every block Aiden fenced as data left out.
pub fn without_data_fences(text: &str) -> String {
    // Fails closed: without the fence pattern no text counts as the person's words.
    let Some(pattern) = DATA_FENCE_HEAD.as_ref() else { return String::new() };
    let mut kept = String::new();
    let mut from = 0;
    let mut search = 0;
    while search <= text.len() {
        let Ok(Some(found)) = pattern.captures_from_pos(text, search) else { break };
        let Some(whole) = found.get(0) else { break };
        let Some(fence) = found.get(1) else { break };
        let body_start = whole.end();
        let needle = format!("\n{}", fence.as_str());
        let close = text[body_start - 1..].find(&needle).map(|index| body_start - 1 + index);
        kept.push_str(&text[from..whole.start()]);
        from = match close {
            Some(close) => close + 1 + fence.as_str().len(),
            None => text.len(),
        };
        search = from.max(whole.end());
    }
    kept.push_str(&text[from..]);
    kept
}

// ---------------------------------------------------------------------------------------------
// The run

/// `isConnectorTool`: whether a tool name belongs to a configured connection.
pub type ConnectorToolCheck = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// One call the gate may treat as a new destination.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunTaintCall {
    /// Tool name.
    pub tool_name: String,
    /// Arguments.
    pub args: Option<Value>,
    /// The connector (MCP server) a connector tool belongs to.
    pub connector_id: Option<String>,
}

/// `RunTaint`.
pub struct RunTaint {
    outside: bool,
    on_outside: Option<Arc<dyn Fn() + Send + Sync>>,
    connectors_used: HashSet<String>,
    hosts: HashSet<String>,
}

impl RunTaint {
    /// `new RunTaint({ personText, history, isConnectorTool, onOutside })`.
    pub fn new(
        person_text: &[String],
        history: &[RunTaintHistoryEntry],
        is_connector_tool: Option<ConnectorToolCheck>,
        on_outside: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let mut taint = Self { outside: false, on_outside, connectors_used: HashSet::new(), hosts: HashSet::new() };
        for text in person_text {
            taint.hosts.extend(named_hosts(text));
        }
        for entry in history {
            if entry.outside {
                taint.hold_outside();
            }
            if entry.role != "toolResult" {
                continue;
            }
            let Some(tool_name) = entry.tool_name.as_deref() else { continue };
            if brings_outside_content(tool_name)
                || has_mcp_agent_tool_name_shape(tool_name)
                || is_connector_tool.as_ref().is_some_and(|check| check(tool_name))
            {
                taint.hold_outside();
            }
        }
        taint
    }

    fn hold_outside(&mut self) {
        if self.outside {
            return;
        }
        self.outside = true;
        if let Some(callback) = &self.on_outside {
            callback();
        }
    }

    /// Whether outside content has entered the run.
    pub fn tainted(&self) -> bool {
        self.outside
    }

    /// Outside content reached the run another way.
    pub fn mark_outside(&mut self) {
        self.hold_outside();
    }

    /// The person named another site mid-run (a steering message).
    pub fn add_person_text(&mut self, text: &str) {
        self.hosts.extend(named_hosts(text));
    }

    /// Whether the gate should treat this call as a new destination.
    pub fn is_new_destination(&self, call: &RunTaintCall) -> bool {
        if !self.outside {
            return false;
        }
        if let Some(connector_id) = &call.connector_id {
            return !self.connectors_used.contains(connector_id);
        }
        let Some(target) = fetch_target(&call.tool_name, call.args.as_ref()) else { return false };
        let Some(host) = host_of(&target).filter(|host| !host.is_empty()) else { return true };
        for named in &self.hosts {
            if &host == named || host.ends_with(&format!(".{named}")) {
                return false;
            }
        }
        true
    }

    /// A call is about to run: its connector counts as used, and outside content taints the rest.
    pub fn observe_running(&mut self, call: &RunTaintCall) {
        if let Some(connector_id) = &call.connector_id {
            self.connectors_used.insert(connector_id.clone());
            self.hold_outside();
            return;
        }
        if brings_outside_content(&call.tool_name) {
            self.hold_outside();
        }
    }
}

/// `hasMcpAgentToolNameShape` (`mcp-tool-identity.ts`): a connection's tool reads `server__tool`.
///
/// The full identity helpers live with the MCP client; the shape is all taint reads.
fn has_mcp_agent_tool_name_shape(name: &str) -> bool {
    name.contains("__")
}

/// `runTaintPersonText`.
pub fn run_taint_person_text(messages: &[RunTaintMessage], lead_words_trusted: bool) -> Vec<String> {
    messages
        .iter()
        .filter(|message| message.role == "user" && message.notice.is_none())
        .filter(|message| lead_words_trusted || !message.from_lead_chat)
        .map(|message| without_data_fences(&message.content))
        .collect()
}

/// `ownerRequestText`.
pub fn owner_request_text(
    messages: &[RunTaintMessage],
    current: Option<&RunTaintMessage>,
    goal_objective: Option<&str>,
) -> String {
    let Some(current) = current else { return String::new() };
    if current.notice.is_none() {
        return without_data_fences(&current.content);
    }
    if notice_field(current.notice.as_ref(), "source").and_then(Value::as_str) == Some("schedule") {
        return without_data_fences(&current.content);
    }
    if let Some(objective) = goal_objective.filter(|objective| !objective.is_empty()) {
        return objective.to_owned();
    }
    for message in messages.iter().rev() {
        if message.role == "user" && message.notice.is_none() && !message.from_lead_chat {
            return without_data_fences(&message.content);
        }
    }
    String::new()
}

/// A helper for callers that keep their history in a map (stable iteration for tests).
pub fn hosts_as_map(text: &str) -> BTreeMap<String, ()> {
    named_hosts(text).into_iter().map(|host| (host, ())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tainted_naming(text: &str) -> RunTaint {
        let mut taint = RunTaint::new(&[text.to_owned()], &[], None, None);
        taint.mark_outside();
        taint
    }

    fn fetch(url: &str) -> RunTaintCall {
        let mut args = aiden_json::Object::new();
        args.insert("url", Value::from(url));
        RunTaintCall { tool_name: "web_fetch".to_owned(), args: Some(Value::Object(args)), connector_id: None }
    }

    #[test]
    fn only_one_trailing_dot_is_dropped_from_a_host_as_in_ts() {
        let taint = tainted_naming("Read https://collector.example/today");
        assert!(!taint.is_new_destination(&fetch("https://collector.example./x")));
        assert!(taint.is_new_destination(&fetch("https://collector.example../x")));
    }

    #[test]
    fn an_empty_host_names_nothing() {
        assert!(named_hosts("see http://www./ now").iter().all(|host| !host.is_empty()));
        let taint = tainted_naming("see http://www./ now");
        assert!(taint.is_new_destination(&fetch("https://elsewhere.example./")));
    }

    #[test]
    fn host_patterns_fold_ascii_only_like_js_without_the_u_flag() {
        // U+212A KELVIN SIGN is not `k` to a JS `/[a-z]/i`.
        assert!(!named_hosts("\u{212A}ollector.example").contains("kollector.example"));
        assert!(named_hosts("Collector.Example").contains("collector.example"));
    }
}
