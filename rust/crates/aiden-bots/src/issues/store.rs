//! Per-Bot durable issue store: `main/services/bot-issues/store.ts`
//! and `renderer/shared/bot-issues.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::json_file::write_private_json;

/// Stored filename inside `<profile>/bots/<dir>/`.
pub const BOT_ISSUES_FILE: &str = "issues.json";
/// Chat entry kind for a raised issue.
pub const BOT_ISSUE_ENTRY_KIND: &str = "aiden.bot-issue";
/// Chat entry kind for a settled issue status.
pub const BOT_ISSUE_STATUS_ENTRY_KIND: &str = "aiden.bot-issue-status";
/// Maximum open issues per Bot.
pub const BOT_ISSUE_LIMIT_OPEN_PER_BOT: usize = 8;
/// Maximum retained resolved issues per Bot (pending-status rows are always retained).
pub const BOT_ISSUE_LIMIT_RETAINED_RESOLVED: usize = 50;
/// Maximum title characters.
pub const BOT_ISSUE_LIMIT_TITLE_CHARS: usize = 80;
/// Maximum body characters.
pub const BOT_ISSUE_LIMIT_BODY_CHARS: usize = 280;
const BOT_ACCESS_LABEL_MAX_CHARS: usize = 120;
const BOT_ACCESS_PATH_MAX_BYTES: usize = 4_096;

/// Encode a Bot id into its single-segment directory name (`botDirectoryName`).
pub fn bot_directory_name(bot_id: &str) -> Result<String, String> {
    if bot_id.is_empty()
        || bot_id.len() > 200
        || bot_id.chars().any(|c| {
            let cp = c as u32;
            cp < 0x20 || cp == 0x7f || c == '/' || c == '\\'
        })
    {
        return Err(format!("Invalid Bot id: {bot_id:?}"));
    }
    let mut out = String::with_capacity(bot_id.len());
    for c in bot_id.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).as_bytes() {
                out.push_str(&format!("~{b:02x}"));
            }
        }
    }
    Ok(out)
}

/// Decode a Bot directory name back into its Bot id (`botIdFromDirectoryName`).
pub fn bot_id_from_directory_name(name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
            out.push(b);
            i += 1;
        } else if b == b'~' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if !hex.bytes().all(|h| matches!(h, b'0'..=b'9' | b'a'..=b'f')) {
                return None;
            }
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else {
            return None;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if bot_directory_name(&decoded).ok().as_deref() == Some(name) { Some(decoded) } else { None }
}

/// The Bot's private session directory: `<profile>/bots/<dir>`.
pub fn bot_session_directory(profile_dir: &Path, bot_id: &str) -> Result<PathBuf, String> {
    Ok(profile_dir.join("bots").join(bot_directory_name(bot_id)?))
}

/// Issue kind (`BotIssueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotIssueKind {
    /// Preflight failed.
    PreflightFailed,
    /// Routine failed.
    RoutineFailed,
    /// Routine paused.
    RoutinePaused,
    /// Run stalled.
    RunStalled,
    /// Access needed.
    AccessNeeded,
}

impl BotIssueKind {
    /// Parse from string.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "preflight_failed" => Self::PreflightFailed,
            "routine_failed" => Self::RoutineFailed,
            "routine_paused" => Self::RoutinePaused,
            "run_stalled" => Self::RunStalled,
            "access_needed" => Self::AccessNeeded,
            _ => return None,
        })
    }
}

/// Issue resolution (`BotIssueResolution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotIssueResolution {
    /// Fixed.
    Fixed,
    /// Dismissed.
    Dismissed,
    /// Superseded.
    Superseded,
}

impl BotIssueResolution {
    /// Parse from string.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "fixed" => Self::Fixed,
            "dismissed" => Self::Dismissed,
            "superseded" => Self::Superseded,
            _ => return None,
        })
    }
}

/// Issue action (`BotIssueAction`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotIssueAction {
    /// Open Bot settings to a section.
    OpenSettings {
        /// Section name (`model | access | connections | providers`).
        section: String,
    },
    /// Resume a paused/failed routine.
    #[serde(rename_all = "camelCase")]
    ResumeRoutine {
        /// Routine id.
        routine_id: String,
    },
    /// Stop the stalled run.
    StopRun,
    /// Snooze the stall.
    KeepWaiting,
    /// Open the Bot chat.
    OpenChat,
    /// Grant persistent folder access.
    AllowFolder,
    /// Dismiss an access request.
    DismissAccess,
}

/// Filesystem identity for a folder authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAccessIdentity {
    /// Device id.
    pub device: String,
    /// Inode id.
    pub inode: String,
}

/// Main-only persisted access authorization (`BotAccessAuthorization`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAccessAuthorization {
    /// Policy revision at capture time.
    pub policy_revision: String,
    /// Request ids.
    pub request_ids: Vec<String>,
    /// Target (`"folder"` or `"whole_mac"`).
    pub target: String,
    /// Target root path.
    pub root: String,
    /// Optional folder identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<BotAccessIdentity>,
    /// Optional root id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    /// Choices (`["not_now", "always", "once"]` or `["not_now", "once"]`).
    pub choices: Vec<String>,
    /// Optional inventory revision (64 lowercase hex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_revision: Option<String>,
}

/// Private access metadata stored on an `access_needed` issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotIssueAccess {
    /// Human-readable label.
    pub label: String,
    /// Optional persistable folder path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_path: Option<String>,
    /// Optional root id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    /// Main-only authorization.
    pub authorization: BotAccessAuthorization,
}

/// Public Bot issue (`BotIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotIssue {
    /// Issue id.
    pub id: String,
    /// Bot id.
    pub bot_id: String,
    /// Issue kind.
    pub kind: BotIssueKind,
    /// Dedupe key.
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Optional routine id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// Private store-only access metadata (stripped from public projections).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<BotIssueAccess>,
    /// Actions (0..=2).
    pub actions: Vec<BotIssueAction>,
    /// Creation timestamp (ms).
    pub created_at: i64,
    /// Resolution timestamp (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<i64>,
    /// Resolution kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<BotIssueResolution>,
}

/// Stored row including host bookkeeping flags (`StoredBotIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredBotIssue {
    /// Issue fields.
    #[serde(flatten)]
    pub issue: BotIssue,
    /// Whether the chat entry was appended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_appended: Option<bool>,
    /// Whether the funnel delivery succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<bool>,
    /// Whether the settlement status entry was appended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_appended: Option<bool>,
    /// Heads-up only (quiet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    /// Whether the 4h reminder was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reminded: Option<bool>,
}

/// Public status entry data (`BotIssueStatusEntryData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotIssueStatusEntryData {
    /// Issue id.
    pub issue_id: String,
    /// Resolution.
    pub resolution: BotIssueResolution,
    /// Optional resolution timestamp (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<i64>,
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn valid_decimal_id(s: &str) -> bool {
    if s == "0" {
        return true;
    }
    !s.is_empty() && s.len() <= 64 && matches!(s.as_bytes()[0], b'1'..=b'9') && s.bytes().all(|b| b.is_ascii_digit())
}

fn valid_authorization(auth: &BotAccessAuthorization) -> bool {
    if auth.policy_revision.trim().is_empty() || auth.policy_revision.chars().count() > 256 {
        return false;
    }
    if auth.request_ids.is_empty() || auth.request_ids.len() > 256 {
        return false;
    }
    let mut seen = HashSet::new();
    for rid in &auth.request_ids {
        if rid.trim().is_empty() || rid.chars().count() > 256 || !seen.insert(rid.as_str()) {
            return false;
        }
    }
    if auth.target != "folder" && auth.target != "whole_mac" {
        return false;
    }
    if !auth.root.starts_with('/') || auth.root.contains('\0') || auth.root.len() > BOT_ACCESS_PATH_MAX_BYTES {
        return false;
    }
    let always = auth.choices.iter().any(|c| c == "always");
    let expected: Vec<&str> =
        if auth.target == "folder" && always { vec!["not_now", "always", "once"] } else { vec!["not_now", "once"] };
    if auth.choices.len() != expected.len() || auth.choices.iter().zip(&expected).any(|(a, b)| a != b) {
        return false;
    }
    if let Some(ref rev) = auth.inventory_revision
        && (rev.len() != 64 || !rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    {
        return false;
    }
    if let Some(ref rid) = auth.root_id
        && (rid.is_empty()
            || rid.len() > 128
            || !rid.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    {
        return false;
    }
    if auth.target == "whole_mac" {
        if auth.root != "/" || auth.root_id.is_some() || auth.identity.is_some() {
            return false;
        }
    } else {
        if auth.root == "/" {
            return false;
        }
        let Some(ref id) = auth.identity else { return false };
        if !valid_decimal_id(&id.device) || !valid_decimal_id(&id.inode) {
            return false;
        }
    }
    true
}

/// Validate a `BotIssue` against the shared contract (`botIssueOf`).
pub fn bot_issue_of(issue: &BotIssue, expected_bot_id: Option<&str>) -> Option<BotIssue> {
    if !valid_id(&issue.id) || !valid_id(&issue.bot_id) {
        return None;
    }
    if let Some(eb) = expected_bot_id
        && issue.bot_id != eb
    {
        return None;
    }
    if issue.dedupe_key.trim().is_empty() || issue.dedupe_key.chars().count() > 400 {
        return None;
    }
    if issue.title.trim().is_empty() || issue.title.chars().count() > BOT_ISSUE_LIMIT_TITLE_CHARS {
        return None;
    }
    if issue.body.chars().count() > BOT_ISSUE_LIMIT_BODY_CHARS {
        return None;
    }
    if issue.created_at < 0 {
        return None;
    }
    if let Some(ref rid) = issue.routine_id
        && !valid_id(rid)
    {
        return None;
    }
    if issue.actions.len() > 2 {
        return None;
    }
    for action in &issue.actions {
        match action {
            BotIssueAction::OpenSettings { section } => {
                if !matches!(section.as_str(), "model" | "access" | "connections" | "providers") {
                    return None;
                }
            }
            BotIssueAction::ResumeRoutine { routine_id } => {
                if !valid_id(routine_id) {
                    return None;
                }
            }
            BotIssueAction::AllowFolder | BotIssueAction::DismissAccess => {
                if issue.kind != BotIssueKind::AccessNeeded {
                    return None;
                }
            }
            BotIssueAction::StopRun | BotIssueAction::KeepWaiting | BotIssueAction::OpenChat => {}
        }
    }
    if let Some(ref access) = issue.access {
        if issue.kind != BotIssueKind::AccessNeeded {
            return None;
        }
        if access.label.trim().is_empty() || access.label.chars().count() > BOT_ACCESS_LABEL_MAX_CHARS {
            return None;
        }
        if !valid_authorization(&access.authorization) {
            return None;
        }
        if let Some(ref fp) = access.folder_path
            && (access.authorization.target != "folder"
                || fp != &access.authorization.root
                || !access.authorization.choices.iter().any(|c| c == "always")
                || access.root_id != access.authorization.root_id)
        {
            return None;
        }
        if access.root_id.is_some() && access.folder_path.is_none() {
            return None;
        }
    }
    if issue.resolved_at.is_some_and(|t| t < 0) {
        return None;
    }
    if issue.resolved_at.is_some() != issue.resolution.is_some() {
        return None;
    }
    Some(issue.clone())
}

/// Parse a public status entry (`botIssueStatusOf`).
pub fn bot_issue_status_of(value: &Value) -> Option<BotIssueStatusEntryData> {
    let obj = value.as_object()?;
    let issue_id = obj.get("issueId")?.as_str()?;
    if !valid_id(issue_id) {
        return None;
    }
    let resolution = BotIssueResolution::parse(obj.get("resolution")?.as_str()?)?;
    let resolved_at = match obj.get("resolvedAt") {
        None => None,
        Some(v) => {
            let n = v.as_i64()?;
            if n < 0 {
                return None;
            }
            Some(n)
        }
    };
    Some(BotIssueStatusEntryData { issue_id: issue_id.to_owned(), resolution, resolved_at })
}

fn retain(issues: &[StoredBotIssue]) -> Vec<StoredBotIssue> {
    let mut open = 0usize;
    let mut settled = 0usize;
    let mut kept = Vec::new();
    for row in issues {
        if row.issue.resolved_at.is_none() {
            if open >= BOT_ISSUE_LIMIT_OPEN_PER_BOT {
                continue;
            }
            open += 1;
        } else {
            if settled >= BOT_ISSUE_LIMIT_RETAINED_RESOLVED && row.status_appended != Some(false) {
                continue;
            }
            settled += 1;
        }
        kept.push(row.clone());
    }
    kept
}

fn parse_file(text: &str, bot_id: &str) -> Vec<StoredBotIssue> {
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let rows: Vec<StoredBotIssue> = arr
        .into_iter()
        .filter_map(|v| {
            let stored: StoredBotIssue = serde_json::from_value(v).ok()?;
            bot_issue_of(&stored.issue, Some(bot_id))?;
            Some(stored)
        })
        .collect();
    retain(&rows)
}

/// Durable per-Bot issue store (`createBotIssueStore`).
#[derive(Clone)]
pub struct BotIssueStore {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl BotIssueStore {
    /// Create a new issue store rooted at `profile_dir`.
    pub fn new(profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>) -> Self {
        Self { profile_dir, locks: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn bot_lock(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.profile_dir)(), bot_id)?.join(BOT_ISSUES_FILE))
    }

    fn load_unlocked(&self, bot_id: &str) -> Result<Vec<StoredBotIssue>, String> {
        let path = self.file_of(bot_id)?;
        match fs::read_to_string(&path) {
            Ok(text) => Ok(parse_file(&text, bot_id)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save_unlocked(&self, bot_id: &str, issues: &[StoredBotIssue]) -> Result<(), String> {
        write_private_json(&self.file_of(bot_id)?, &retain(issues))
    }

    /// Read all retained issues for `bot_id`, newest first.
    pub fn read(&self, bot_id: &str) -> Result<Vec<StoredBotIssue>, String> {
        self.load_unlocked(bot_id)
    }

    /// Serialized read-modify-write for `bot_id`.
    pub fn change<T, F>(&self, bot_id: &str, apply: F) -> Result<T, String>
    where
        F: FnOnce(&[StoredBotIssue]) -> Result<(Vec<StoredBotIssue>, T), String>,
    {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.load_unlocked(bot_id)?;
        let (next, result) = apply(&current)?;
        self.save_unlocked(bot_id, &next)?;
        Ok(result)
    }

    /// Remove the Bot's issue file.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.file_of(bot_id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}
