//! Ports main/services/tool-approval-rules.ts
//!
//! Narrow, exact-match approval rules for the parent agent's workspace tools, the Bot rules and
//! their publication receipts, and the `tool-approval-rules.json` codec.
//!
//! A rule never covers more than what the user saw on the approval card: a `run_command` rule
//! matches only the identical (trimmed) command string and a file rule matches only the identical
//! normalized workspace-relative path for the same tool. Rules are always bound to one workspace id
//! and its verified folder incarnation, and "this chat" rules are additionally bound to one chat
//! id and live only in memory.
//!
//! The document keeps the key order JavaScript would give it (insertion order), so a file Rust
//! writes is byte-identical to the one the TypeScript book writes for the same operations, and a
//! file either one writes is accepted unchanged by the other.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use aiden_json::{Object, Value};
use aiden_shared::tool_approval_scope::{
    BOT_APPROVAL_RULES_PER_BOT_MAX, BotApprovalRuleTarget, BotApprovalSiteAction, ToolApprovalScope,
    bot_approval_rule_key, scoped_approval_tool_name,
};
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::js_date::{canonical_iso, parse_js_date, to_iso_string};
use crate::text::{has_control_character, js_trim, slice_utf16, utf16_len};

/// `TOOL_APPROVAL_RULES_FILE`.
pub const TOOL_APPROVAL_RULES_FILE: &str = "tool-approval-rules.json";
/// `TOOL_APPROVAL_RULES_MAX_BYTES`.
pub const TOOL_APPROVAL_RULES_MAX_BYTES: usize = 512 * 1024;
/// `MAX_PERSISTED_TOOL_APPROVAL_RULES`.
pub const MAX_PERSISTED_TOOL_APPROVAL_RULES: usize = 200;
/// `MAX_CHAT_TOOL_APPROVAL_RULES`.
pub const MAX_CHAT_TOOL_APPROVAL_RULES: usize = 100;
/// `BOT_APPROVAL_RULES_PROFILE_MAX`.
pub const BOT_APPROVAL_RULES_PROFILE_MAX: usize = 1_000;
const MAX_COMMAND_PATTERN_CHARS: usize = 2_000;
const MAX_PATH_PATTERN_CHARS: usize = 1_024;
const MAX_WORKSPACE_ID_CHARS: usize = 256;
const MAX_WORKSPACE_LABEL_CHARS: usize = 200;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// `SCOPED_APPROVAL_OFFER`: the scopes offered for a call that has a safe rule target.
pub const SCOPED_APPROVAL_OFFER: [ToolApprovalScope; 3] =
    [ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always];
/// `MAC_GRANT_OFFER`: a Mac card under an approval mode.
pub const MAC_GRANT_OFFER: [ToolApprovalScope; 2] = [ToolApprovalScope::Once, ToolApprovalScope::Workspace];

/// The message every changed-folder check fails with.
pub const WORKSPACE_CHANGED_MESSAGE: &str =
    "The approved workspace folder changed. Start a new response and review it again.";

// ---------------------------------------------------------------------------------------------
// Records

/// `WorkspaceApprovalIdentity`: one verified incarnation of a workspace folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorkspaceApprovalIdentity {
    /// `path.resolve(folder)`.
    pub lexical: String,
    /// The real path.
    pub canonical: String,
    /// Device number, decimal.
    pub device: String,
    /// Inode number, decimal.
    pub inode: String,
    /// Birth time in nanoseconds, decimal.
    pub birthtime: String,
}

impl WorkspaceApprovalIdentity {
    fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("lexical", Value::from(self.lexical.as_str()));
        out.insert("canonical", Value::from(self.canonical.as_str()));
        out.insert("device", Value::from(self.device.as_str()));
        out.insert("inode", Value::from(self.inode.as_str()));
        out.insert("birthtime", Value::from(self.birthtime.as_str()));
        Value::Object(out)
    }

    /// The identity as `normalizeWorkspaceIdentity` would accept it, or `None`.
    pub fn validated(&self) -> Option<Self> {
        normalize_workspace_identity(&self.to_value())
    }
}

/// `ToolApprovalRuleTarget`: the exact action a remembered approval covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolApprovalRuleTarget {
    /// `run_command`, `write_file` or `edit_file`.
    pub tool_name: String,
    /// The trimmed command or normalized relative path.
    pub pattern: String,
    /// The workspace id.
    pub workspace_id: String,
    /// The folder incarnation.
    pub workspace_identity: WorkspaceApprovalIdentity,
}

/// `ToolApprovalRuleRecord`: a persisted "always" rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolApprovalRuleRecord {
    /// Rule id.
    pub id: String,
    /// Tool name.
    pub tool_name: String,
    /// Exact pattern.
    pub pattern: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Folder incarnation (host-only).
    pub workspace_identity: WorkspaceApprovalIdentity,
    /// Workspace label shown in Settings.
    pub workspace_label: Option<String>,
    /// ISO creation time.
    pub created_at: String,
}

impl ToolApprovalRuleRecord {
    fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        out.insert("toolName", Value::from(self.tool_name.as_str()));
        out.insert("pattern", Value::from(self.pattern.as_str()));
        out.insert("workspaceId", Value::from(self.workspace_id.as_str()));
        out.insert("workspaceIdentity", self.workspace_identity.to_value());
        if let Some(label) = &self.workspace_label {
            out.insert("workspaceLabel", Value::from(label.as_str()));
        }
        out.insert("createdAt", Value::from(self.created_at.as_str()));
        Value::Object(out)
    }

    fn key(&self) -> String {
        target_key_parts(&self.workspace_id, &self.workspace_identity, &self.tool_name, &self.pattern)
    }
}

/// `ToolApprovalRuleView`: a persisted rule as Settings and Remote see it (no folder identity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolApprovalRuleView {
    /// Rule id.
    pub id: String,
    /// Tool name.
    pub tool_name: String,
    /// Exact pattern.
    pub pattern: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace label.
    pub workspace_label: Option<String>,
    /// ISO creation time.
    pub created_at: String,
}

impl ToolApprovalRuleView {
    /// The view as its JSON object.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        out.insert("toolName", Value::from(self.tool_name.as_str()));
        out.insert("pattern", Value::from(self.pattern.as_str()));
        out.insert("workspaceId", Value::from(self.workspace_id.as_str()));
        if let Some(label) = &self.workspace_label {
            out.insert("workspaceLabel", Value::from(label.as_str()));
        }
        out.insert("createdAt", Value::from(self.created_at.as_str()));
        Value::Object(out)
    }
}

/// `BotApprovalRuleView`: one thing a Bot may do without asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalRule {
    /// Rule id.
    pub id: String,
    /// The Bot.
    pub bot_id: String,
    /// The exact target.
    pub target: BotApprovalRuleTarget,
    /// The label captured at consent.
    pub label: String,
    /// ISO creation time.
    pub created_at: String,
    /// Times used.
    pub uses: u64,
    /// ISO time of the last use.
    pub last_used_at: Option<String>,
}

impl BotApprovalRule {
    /// The rule as its JSON object.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        out.insert("botId", Value::from(self.bot_id.as_str()));
        out.insert("target", bot_target_value(&self.target));
        out.insert("label", Value::from(self.label.as_str()));
        out.insert("createdAt", Value::from(self.created_at.as_str()));
        out.insert("uses", Value::Number(self.uses as f64));
        if let Some(at) = &self.last_used_at {
            out.insert("lastUsedAt", Value::from(at.as_str()));
        }
        Value::Object(out)
    }
}

/// `BotGrantOperation.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationStatus {
    /// The publication stands.
    Published,
    /// Tombstoned: replay is inert.
    Revoked,
}

impl OperationStatus {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Published => "published",
            Self::Revoked => "revoked",
        }
    }
}

/// `BotGrantOperation`: the receipt of one consent publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotGrantOperation {
    /// The decision's id.
    pub operation_id: String,
    /// The Bot.
    pub bot_id: String,
    /// `botApprovalRuleKey(target)`.
    pub target_key: String,
    /// The rule it published.
    pub rule_id: String,
    /// Published or revoked.
    pub status: OperationStatus,
    /// ISO publication time.
    pub published_at: String,
    /// ISO revocation time.
    pub revoked_at: Option<String>,
}

impl BotGrantOperation {
    /// The receipt as its JSON object.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("operationId", Value::from(self.operation_id.as_str()));
        out.insert("botId", Value::from(self.bot_id.as_str()));
        out.insert("targetKey", Value::from(self.target_key.as_str()));
        out.insert("ruleId", Value::from(self.rule_id.as_str()));
        out.insert("status", Value::from(self.status.as_str()));
        out.insert("publishedAt", Value::from(self.published_at.as_str()));
        if let Some(at) = &self.revoked_at {
            out.insert("revokedAt", Value::from(at.as_str()));
        }
        Value::Object(out)
    }
}

/// The optional keys of the document, tracked in the order they were first set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocKey {
    BotRules,
    BotGrantOperations,
    Unreadable,
    Evidence,
}

const DOC_KEYS: [DocKey; 4] = [DocKey::BotRules, DocKey::BotGrantOperations, DocKey::Unreadable, DocKey::Evidence];

/// `ToolApprovalRulesDocument` (version 2), keeping JavaScript's key insertion order.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolApprovalRulesDocument {
    /// Persisted workspace rules.
    pub rules: Vec<ToolApprovalRuleRecord>,
    bot_rules: Option<Vec<BotApprovalRule>>,
    bot_grant_operations: Option<Vec<BotGrantOperation>>,
    unreadable: bool,
    evidence: Option<Value>,
    order: Vec<DocKey>,
}

impl Default for ToolApprovalRulesDocument {
    fn default() -> Self {
        empty_tool_approval_rules_document()
    }
}

/// `emptyToolApprovalRulesDocument()`.
pub fn empty_tool_approval_rules_document() -> ToolApprovalRulesDocument {
    ToolApprovalRulesDocument {
        rules: Vec::new(),
        bot_rules: None,
        bot_grant_operations: None,
        unreadable: false,
        evidence: None,
        order: Vec::new(),
    }
}

impl ToolApprovalRulesDocument {
    fn touch(&mut self, key: DocKey) {
        if !self.order.contains(&key) {
            self.order.push(key);
        }
    }

    /// `botRules`, when present.
    pub fn bot_rules(&self) -> Option<&[BotApprovalRule]> {
        self.bot_rules.as_deref()
    }

    /// `draft.botRules = rules`.
    pub fn set_bot_rules(&mut self, rules: Vec<BotApprovalRule>) {
        self.touch(DocKey::BotRules);
        self.bot_rules = Some(rules);
    }

    /// `botRules`, mutable.
    pub fn bot_rules_mut(&mut self) -> Option<&mut Vec<BotApprovalRule>> {
        self.bot_rules.as_mut()
    }

    /// `botGrantOperations`, when present.
    pub fn bot_grant_operations(&self) -> Option<&[BotGrantOperation]> {
        self.bot_grant_operations.as_deref()
    }

    /// `botGrantOperations`, mutable.
    pub fn bot_grant_operations_mut(&mut self) -> Option<&mut Vec<BotGrantOperation>> {
        self.bot_grant_operations.as_mut()
    }

    /// `draft.botGrantOperations = operations`.
    pub fn set_bot_grant_operations(&mut self, operations: Vec<BotGrantOperation>) {
        self.touch(DocKey::BotGrantOperations);
        self.bot_grant_operations = Some(operations);
    }

    /// `draft.botGrantOperations ??= []`.
    fn operations_or_insert(&mut self) -> &mut Vec<BotGrantOperation> {
        self.touch(DocKey::BotGrantOperations);
        self.bot_grant_operations.get_or_insert_with(Vec::new)
    }

    /// `botGrantOperationsUnreadable === true`.
    pub fn bot_grant_operations_unreadable(&self) -> bool {
        self.unreadable
    }

    /// `draft.botGrantOperationsUnreadable = true`.
    pub fn mark_unreadable(&mut self) {
        self.touch(DocKey::Unreadable);
        self.unreadable = true;
    }

    /// `botGrantOperationsEvidence`.
    pub fn bot_grant_operations_evidence(&self) -> Option<&Value> {
        self.evidence.as_ref()
    }

    fn set_evidence(&mut self, evidence: Option<Value>) {
        self.touch(DocKey::Evidence);
        self.evidence = evidence;
    }

    /// The document as the JSON object `JSON.stringify` would write.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", Value::Number(2.0));
        out.insert("rules", Value::Array(self.rules.iter().map(ToolApprovalRuleRecord::to_value).collect()));
        let mut keys = self.order.clone();
        for key in DOC_KEYS {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        for key in keys {
            match key {
                DocKey::BotRules => {
                    if let Some(rules) = &self.bot_rules {
                        out.insert("botRules", Value::Array(rules.iter().map(BotApprovalRule::to_value).collect()));
                    }
                }
                DocKey::BotGrantOperations => {
                    if let Some(operations) = &self.bot_grant_operations {
                        out.insert(
                            "botGrantOperations",
                            Value::Array(operations.iter().map(BotGrantOperation::to_value).collect()),
                        );
                    }
                }
                DocKey::Unreadable => {
                    if self.unreadable {
                        out.insert("botGrantOperationsUnreadable", Value::Bool(true));
                    }
                }
                DocKey::Evidence => {
                    // `undefined` evidence is dropped by JSON.stringify.
                    if let Some(evidence) = &self.evidence {
                        out.insert("botGrantOperationsEvidence", evidence.clone());
                    }
                }
            }
        }
        Value::Object(out)
    }

    /// `JSON.stringify(document, null, 2) + "\n"`: the bytes DataStore writes.
    pub fn to_file_text(&self) -> String {
        format!("{}\n", aiden_json::to_string_pretty(&self.to_value()))
    }
}

impl Serialize for ToolApprovalRulesDocument {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ToolApprovalRulesDocument {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(normalize_tool_approval_rules_document(&value))
    }
}

// ---------------------------------------------------------------------------------------------
// Validation

fn normalize_command_pattern(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    if has_control_character(text, true) {
        return None;
    }
    let trimmed = js_trim(text);
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_COMMAND_PATTERN_CHARS {
        return None;
    }
    Some(trimmed.to_owned())
}

fn is_win32_absolute(text: &str) -> bool {
    let bytes = text.as_bytes();
    match bytes.first() {
        Some(b'/' | b'\\') => true,
        Some(letter) if letter.is_ascii_alphabetic() => {
            bytes.get(1) == Some(&b':') && matches!(bytes.get(2), Some(b'/' | b'\\'))
        }
        _ => false,
    }
}

/// `path.posix.normalize` for a relative path with no `..` segments.
fn posix_normalize_relative(text: &str) -> String {
    let parts: Vec<&str> = text.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    if parts.is_empty() {
        return ".".to_owned();
    }
    let mut out = parts.join("/");
    if text.ends_with('/') {
        out.push('/');
    }
    out
}

fn normalize_path_pattern(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    // Whitespace belongs to the filesystem target; never collapse distinct paths.
    if text.is_empty() || utf16_len(text) > MAX_PATH_PATTERN_CHARS {
        return None;
    }
    if has_control_character(text, false) {
        return None;
    }
    if text.starts_with('/') || is_win32_absolute(text) || text.starts_with('~') {
        return None;
    }
    if text.split(['\\', '/']).any(|segment| segment == "..") {
        return None;
    }
    let mut normalized = posix_normalize_relative(text);
    while normalized.ends_with('/') && normalized.len() > 1 {
        normalized.pop();
    }
    if normalized == "."
        || normalized == ".."
        || normalized.starts_with("../")
        || normalized.split('/').any(|s| s == "..")
    {
        return None;
    }
    Some(normalized)
}

fn valid_workspace_id(value: Option<&Value>) -> Option<&str> {
    let text = value?.as_str()?;
    (!text.is_empty() && utf16_len(text) <= MAX_WORKSPACE_ID_CHARS && !has_control_character(text, false))
        .then_some(text)
}

fn valid_id_str(text: &str) -> bool {
    !text.is_empty() && utf16_len(text) <= MAX_WORKSPACE_ID_CHARS && !has_control_character(text, false)
}

fn valid_rule_id_str(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_rule_id(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|text| valid_rule_id_str(text))
}

fn valid_date(value: Option<&Value>) -> Option<String> {
    canonical_iso(value?.as_str()?)
}

/// `normalizeWorkspaceIdentity`.
pub fn normalize_workspace_identity(value: &Value) -> Option<WorkspaceApprovalIdentity> {
    let item = value.as_object()?;
    let path_field = |key: &str| -> Option<String> {
        let text = item.get(key)?.as_str()?;
        (text.starts_with('/') && utf16_len(text) <= 4_096 && !has_control_character(text, false))
            .then(|| text.to_owned())
    };
    let number_field = |key: &str| -> Option<String> {
        let text = item.get(key)?.as_str()?;
        ((1..=30).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.to_owned())
    };
    let lexical = path_field("lexical");
    let canonical = path_field("canonical");
    let (lexical, canonical) = (lexical?, canonical?);
    Some(WorkspaceApprovalIdentity {
        lexical,
        canonical,
        device: number_field("device")?,
        inode: number_field("inode")?,
        birthtime: number_field("birthtime")?,
    })
}

fn identity_key(identity: &WorkspaceApprovalIdentity) -> String {
    aiden_json::to_string(&Value::Array(
        [&identity.lexical, &identity.canonical, &identity.device, &identity.inode, &identity.birthtime]
            .into_iter()
            .map(|text| Value::from(text.as_str()))
            .collect(),
    ))
}

/// `sameWorkspaceApprovalIdentity`.
pub fn same_workspace_approval_identity(left: &WorkspaceApprovalIdentity, right: &WorkspaceApprovalIdentity) -> bool {
    identity_key(left) == identity_key(right)
}

fn target_key_parts(
    workspace_id: &str,
    identity: &WorkspaceApprovalIdentity,
    tool_name: &str,
    pattern: &str,
) -> String {
    aiden_json::to_string(&Value::Array(vec![
        Value::from(workspace_id),
        Value::from(identity_key(identity)),
        Value::from(tool_name),
        Value::from(pattern),
    ]))
}

fn target_key(target: &ToolApprovalRuleTarget) -> String {
    target_key_parts(&target.workspace_id, &target.workspace_identity, &target.tool_name, &target.pattern)
}

/// `toolApprovalRuleTarget`: the exact rule a scoped approval of this call would create, or
/// `None` when the call cannot be remembered safely (and so only "once" is offered).
pub fn tool_approval_rule_target(
    tool_name: &str,
    args: &Value,
    workspace_id: Option<&str>,
    workspace_identity: Option<&WorkspaceApprovalIdentity>,
) -> Option<ToolApprovalRuleTarget> {
    let identity = workspace_identity?.validated()?;
    scoped_approval_tool_name(tool_name)?;
    let workspace_id = workspace_id.filter(|id| valid_id_str(id))?;
    let record = args.as_object()?;
    let pattern = if tool_name == "run_command" {
        normalize_command_pattern(record.get("command"))
    } else {
        normalize_path_pattern(record.get("path"))
    }?;
    Some(ToolApprovalRuleTarget {
        tool_name: tool_name.to_owned(),
        pattern,
        workspace_id: workspace_id.to_owned(),
        workspace_identity: identity,
    })
}

fn normalize_rule(value: &Value) -> Option<ToolApprovalRuleRecord> {
    let record = value.as_object()?;
    let workspace_identity = normalize_workspace_identity(record.get("workspaceIdentity")?)?;
    let id = valid_rule_id(record.get("id"))?;
    let tool_name = record.get("toolName")?.as_str()?;
    scoped_approval_tool_name(tool_name)?;
    let workspace_id = valid_workspace_id(record.get("workspaceId"))?;
    let pattern = if tool_name == "run_command" {
        normalize_command_pattern(record.get("pattern"))
    } else {
        normalize_path_pattern(record.get("pattern"))
    }?;
    // A stored pattern must already be canonical: a hand edit cannot widen it.
    if record.get("pattern").and_then(Value::as_str) != Some(pattern.as_str()) {
        return None;
    }
    let created_at = valid_date(record.get("createdAt"))?;
    let label = record
        .get("workspaceLabel")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|label| !label.is_empty())
        .map(|label| slice_utf16(label, MAX_WORKSPACE_LABEL_CHARS));
    Some(ToolApprovalRuleRecord {
        id: id.to_owned(),
        tool_name: tool_name.to_owned(),
        pattern,
        workspace_id: workspace_id.to_owned(),
        workspace_identity,
        workspace_label: label,
        created_at,
    })
}

/// The target as its JSON object.
pub fn bot_target_value(target: &BotApprovalRuleTarget) -> Value {
    let mut out = Object::new();
    match target {
        BotApprovalRuleTarget::Connection { server_id, tool } => {
            out.insert("kind", Value::from("connection"));
            out.insert("serverId", Value::from(server_id.as_str()));
            out.insert("tool", Value::from(tool.as_str()));
        }
        BotApprovalRuleTarget::Site { host, action } => {
            out.insert("kind", Value::from("site"));
            out.insert("host", Value::from(host.as_str()));
            out.insert("action", Value::from(action.as_str()));
        }
    }
    Value::Object(out)
}

/// `normalizeBotTarget`.
pub fn normalize_bot_target(value: &Value) -> Option<BotApprovalRuleTarget> {
    let v = value.as_object()?;
    let kind = v.get("kind").and_then(Value::as_str);
    if kind == Some("connection")
        && let (Some(server_id), Some(tool)) =
            (valid_workspace_id(v.get("serverId")), valid_workspace_id(v.get("tool")))
    {
        return Some(BotApprovalRuleTarget::Connection { server_id: server_id.to_owned(), tool: tool.to_owned() });
    }
    if kind == Some("site") {
        let host = v.get("host")?.as_str()?;
        let action = match v.get("action").and_then(Value::as_str)? {
            "click" => BotApprovalSiteAction::Click,
            "type" => BotApprovalSiteAction::Type,
            "press" => BotApprovalSiteAction::Press,
            _ => return None,
        };
        let host_ok = utf16_len(host) <= 253
            && !host.is_empty()
            && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
            && !host.starts_with("www.");
        return host_ok.then(|| BotApprovalRuleTarget::Site { host: host.to_owned(), action });
    }
    None
}

fn canonical_bot_target(target: &BotApprovalRuleTarget) -> Option<BotApprovalRuleTarget> {
    normalize_bot_target(&bot_target_value(target))
}

fn safe_integer(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_f64()?;
    (n.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER as f64).contains(&n)).then_some(n as u64)
}

fn normalize_bot_rule(value: &Value) -> Option<BotApprovalRule> {
    let v = value.as_object()?;
    let target = normalize_bot_target(v.get("target")?)?;
    let id = valid_rule_id(v.get("id"))?;
    let bot_id = valid_workspace_id(v.get("botId"))?;
    let label = v.get("label")?.as_str()?;
    let trimmed = js_trim(label);
    if trimmed.is_empty() || utf16_len(trimmed) > 200 || has_control_character(label, false) {
        return None;
    }
    let created_at = valid_date(v.get("createdAt"))?;
    let uses = v.get("uses").filter(|n| n.as_f64().is_some_and(|n| n >= 0.0));
    let uses = safe_integer(uses)?;
    let last_used_at = match v.get("lastUsedAt") {
        None => None,
        Some(value) => Some(valid_date(Some(value))?),
    };
    Some(BotApprovalRule {
        id: id.to_owned(),
        bot_id: bot_id.to_owned(),
        target,
        label: trimmed.to_owned(),
        created_at,
        uses,
        last_used_at,
    })
}

fn normalize_bot_operation(value: &Value) -> Option<BotGrantOperation> {
    let v = value.as_object()?;
    let operation_id = valid_workspace_id(v.get("operationId"))?;
    let bot_id = valid_workspace_id(v.get("botId"))?;
    let rule_id = valid_rule_id(v.get("ruleId"))?;
    let target_key = v.get("targetKey")?.as_str()?;
    let published_at = valid_date(v.get("publishedAt"))?;
    let status = match v.get("status").and_then(Value::as_str)? {
        "published" => OperationStatus::Published,
        "revoked" => OperationStatus::Revoked,
        _ => return None,
    };
    let revoked_at = match status {
        OperationStatus::Revoked => Some(valid_date(v.get("revokedAt"))?),
        OperationStatus::Published if v.contains_key("revokedAt") => return None,
        OperationStatus::Published => None,
    };
    let tuple = aiden_json::parse(target_key).ok()?;
    let parts = tuple.as_array().filter(|parts| parts.len() == 3)?;
    let mut candidate = Object::new();
    candidate.insert("kind", parts[0].clone());
    if parts[0].as_str() == Some("connection") {
        candidate.insert("serverId", parts[1].clone());
        candidate.insert("tool", parts[2].clone());
    } else {
        candidate.insert("host", parts[1].clone());
        candidate.insert("action", parts[2].clone());
    }
    let target = normalize_bot_target(&Value::Object(candidate))?;
    if bot_approval_rule_key(&target) != target_key {
        return None;
    }
    Some(BotGrantOperation {
        operation_id: operation_id.to_owned(),
        bot_id: bot_id.to_owned(),
        target_key: target_key.to_owned(),
        rule_id: rule_id.to_owned(),
        status,
        published_at,
        revoked_at,
    })
}

/// Reserve future tombstones and usage stamps before any publication, without pruning receipts.
fn assert_document_budget(document: &ToolApprovalRulesDocument) -> Result<(), RulesError> {
    let mut reserved = document.clone();
    let longest_date = "+275760-09-13T00:00:00.000Z";
    for operation in reserved.bot_grant_operations.iter_mut().flatten() {
        if operation.status == OperationStatus::Published {
            operation.status = OperationStatus::Revoked;
            operation.revoked_at = Some(longest_date.to_owned());
        }
    }
    for rule in reserved.bot_rules.iter_mut().flatten() {
        rule.uses = MAX_SAFE_INTEGER;
        rule.last_used_at = Some(longest_date.to_owned());
    }
    if reserved.to_file_text().len() > TOOL_APPROVAL_RULES_MAX_BYTES {
        return Err(RulesError::Message(
            "Aiden's approval receipt storage is full. New remembered approvals cannot be saved.".to_owned(),
        ));
    }
    Ok(())
}

/// `normalizeToolApprovalRulesDocument`: drop malformed or duplicate rules; retain damaged
/// receipt evidence and fail closed.
pub fn normalize_tool_approval_rules_document(value: &Value) -> ToolApprovalRulesDocument {
    let record = value.as_object();
    let version = record.and_then(|r| r.get("version")).and_then(Value::as_f64);
    let rules_value = record.and_then(|r| r.get("rules")).and_then(Value::as_array);
    let Some((record, candidates)) = record.zip(rules_value).filter(|_| version == Some(1.0) || version == Some(2.0))
    else {
        let mut empty = empty_tool_approval_rules_document();
        if let Some(record) = record
            && ["botRules", "botGrantOperations", "botGrantOperationsUnreadable", "botGrantOperationsEvidence"]
                .iter()
                .any(|key| record.contains_key(key))
        {
            empty.mark_unreadable();
            empty.set_evidence(Some(value.clone()));
        }
        return empty;
    };
    let mut seen = HashSet::new();
    let mut rules = Vec::new();
    // Version 1 workspace rules were not bound to a folder incarnation and must be re-approved;
    // preserve all Bot rules and grant receipts during migration.
    if version == Some(2.0) {
        for candidate in candidates {
            let Some(rule) = normalize_rule(candidate) else { continue };
            if !seen.insert(rule.key()) {
                continue;
            }
            rules.push(rule);
            if rules.len() >= MAX_PERSISTED_TOOL_APPROVAL_RULES {
                break;
            }
        }
    }
    let mut document = empty_tool_approval_rules_document();
    document.rules = rules;
    if let Some(bot_rules) = record.get("botRules") {
        let mut kept: Vec<BotApprovalRule> = Vec::new();
        let mut ids = HashSet::new();
        let mut targets = HashSet::new();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for candidate in bot_rules.as_array().map(Vec::as_slice).unwrap_or_default() {
            let Some(rule) = normalize_bot_rule(candidate) else { continue };
            let key = aiden_json::to_string(&Value::Array(vec![
                Value::from(rule.bot_id.as_str()),
                Value::from(bot_approval_rule_key(&rule.target)),
            ]));
            if ids.contains(&rule.id)
                || targets.contains(&key)
                || counts.get(&rule.bot_id).copied().unwrap_or(0) >= BOT_APPROVAL_RULES_PER_BOT_MAX
                || kept.len() >= BOT_APPROVAL_RULES_PROFILE_MAX
            {
                continue;
            }
            ids.insert(rule.id.clone());
            targets.insert(key);
            *counts.entry(rule.bot_id.clone()).or_insert(0) += 1;
            kept.push(rule);
        }
        document.set_bot_rules(kept);
    }
    let unreadable = record.get("botGrantOperationsUnreadable");
    let evidence = record.get("botGrantOperationsEvidence");
    if unreadable.is_some() || evidence.is_some() {
        document.mark_unreadable();
        // `evidence ?? unreadable`: a null evidence falls through.
        let kept = evidence.filter(|value| !value.is_null()).or(unreadable).cloned();
        document.set_evidence(kept);
    }
    if let Some(raw) = record.get("botGrantOperations") {
        let mut operations: Vec<BotGrantOperation> = Vec::new();
        let mut ids = HashSet::new();
        let mut damaged = raw.as_array().is_none();
        for candidate in raw.as_array().map(Vec::as_slice).unwrap_or_default() {
            let Some(mut operation) = normalize_bot_operation(candidate).filter(|op| !ids.contains(&op.operation_id))
            else {
                damaged = true;
                continue;
            };
            ids.insert(operation.operation_id.clone());
            // A missing/invalid visible rule must never be recreated by its old publication.
            let visible = document.bot_rules.iter().flatten().any(|rule| {
                rule.id == operation.rule_id
                    && rule.bot_id == operation.bot_id
                    && bot_approval_rule_key(&rule.target) == operation.target_key
            });
            if operation.status == OperationStatus::Published && !visible {
                operation.status = OperationStatus::Revoked;
                operation.revoked_at = Some(operation.published_at.clone());
            }
            operations.push(operation);
        }
        document.set_bot_grant_operations(operations);
        if damaged {
            document.mark_unreadable();
            // Keep the complete original array once.
            document.set_bot_grant_operations(Vec::new());
            document.set_evidence(Some(raw.clone()));
        }
    }
    document
}

// ---------------------------------------------------------------------------------------------
// Folder identity

/// `path.resolve(folder)` without touching the filesystem.
fn resolve_lexical(folder: &Path) -> io::Result<PathBuf> {
    let base = if folder.is_absolute() { PathBuf::new() } else { std::env::current_dir()? };
    let mut out = PathBuf::from("/");
    for component in base.join(folder).components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    Ok(out)
}

fn changed_error() -> io::Error {
    io::Error::other(WORKSPACE_CHANGED_MESSAGE)
}

/// `captureWorkspaceApprovalIdentity`: ordinary workspace records survive folder recreation, so
/// consent needs its own incarnation.
#[cfg(unix)]
pub fn capture_workspace_approval_identity(folder: &Path) -> io::Result<WorkspaceApprovalIdentity> {
    use std::os::unix::fs::MetadataExt;
    let lexical = resolve_lexical(folder)?;
    let canonical = std::fs::canonicalize(&lexical)?;
    let stat = std::fs::metadata(&canonical)?;
    if !stat.is_dir() || std::fs::canonicalize(&lexical)? != canonical {
        return Err(changed_error());
    }
    let birthtime = stat
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    Ok(WorkspaceApprovalIdentity {
        lexical: lexical.to_string_lossy().into_owned(),
        canonical: canonical.to_string_lossy().into_owned(),
        device: stat.dev().to_string(),
        inode: stat.ino().to_string(),
        birthtime: birthtime.to_string(),
    })
}

/// `assertWorkspaceApprovalIdentity`.
#[cfg(unix)]
pub fn assert_workspace_approval_identity(
    expected: &WorkspaceApprovalIdentity,
    folder: Option<&Path>,
) -> io::Result<()> {
    let Some(folder) = folder else { return Err(changed_error()) };
    if same_workspace_approval_identity(&capture_workspace_approval_identity(folder)?, expected) {
        Ok(())
    } else {
        Err(changed_error())
    }
}

/// `assertToolApprovalWorkspace`.
#[cfg(unix)]
pub fn assert_tool_approval_workspace(target: &ToolApprovalRuleTarget, folder: Option<&Path>) -> io::Result<()> {
    assert_workspace_approval_identity(&target.workspace_identity, folder)
}

/// `bindToolApprovalRuleTarget`.
#[cfg(unix)]
pub fn bind_tool_approval_rule_target(
    tool_name: &str,
    args: &Value,
    workspace_id: Option<&str>,
    folder: Option<&Path>,
) -> io::Result<Option<ToolApprovalRuleTarget>> {
    let Some(folder) = folder else { return Ok(None) };
    let identity = capture_workspace_approval_identity(folder)?;
    Ok(tool_approval_rule_target(tool_name, args, workspace_id, Some(&identity)))
}

// ---------------------------------------------------------------------------------------------
// Store

/// An error from the rule book or its store.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RulesError {
    /// Quarantine: distinct from a failed filesystem publication.
    #[error("Bot approval receipts could not be read. Remembered approvals are unavailable.")]
    ReceiptsUnreadable,
    /// Any other refusal or failure, with its message.
    #[error("{0}")]
    Message(String),
}

impl RulesError {
    fn msg(text: &str) -> Self {
        Self::Message(text.to_owned())
    }
}

/// A transaction body: mutate the draft or refuse.
pub type RulesMutation<'a> = &'a mut dyn FnMut(&mut ToolApprovalRulesDocument) -> Result<(), RulesError>;

/// `ToolApprovalRuleStore`: where the document lives.
pub trait RulesStore: Send + Sync {
    /// A fresh copy of the document.
    fn load(&self) -> Result<ToolApprovalRulesDocument, RulesError>;
    /// Whether the last load came from a corrupt file (`loadedFromCorruptFile`, optional).
    fn loaded_from_corrupt_file(&self) -> Option<bool> {
        None
    }
    /// A serialized read-modify-write transaction: the draft is published only when the
    /// mutation succeeds.
    fn update(&self, mutation: RulesMutation<'_>) -> Result<(), RulesError>;
}

/// An in-memory store with serialized transactions.
#[derive(Default)]
pub struct MemoryRulesStore {
    document: Mutex<ToolApprovalRulesDocument>,
    serial: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemoryRulesStore {
    /// A store holding `initial`.
    pub fn new(initial: ToolApprovalRulesDocument) -> Self {
        Self { document: Mutex::new(initial), serial: Mutex::new(()) }
    }
}

impl RulesStore for MemoryRulesStore {
    fn load(&self) -> Result<ToolApprovalRulesDocument, RulesError> {
        Ok(lock(&self.document).clone())
    }

    fn update(&self, mutation: RulesMutation<'_>) -> Result<(), RulesError> {
        let _serial = lock(&self.serial);
        let mut draft = lock(&self.document).clone();
        mutation(&mut draft)?;
        *lock(&self.document) = draft;
        Ok(())
    }
}

/// The `DataStore` options the rules file uses (`normalize`, reload before write, the byte cap
/// and mode 0600).
pub fn rules_data_store_options() -> aiden_fs::DataStoreOptions<ToolApprovalRulesDocument> {
    aiden_fs::DataStoreOptions {
        normalize: Some(Arc::new(normalize_tool_approval_rules_document)),
        reload_before_write: true,
        max_bytes: Some(TOOL_APPROVAL_RULES_MAX_BYTES as u64),
        file_mode: Some(0o600),
        ..Default::default()
    }
}

impl RulesStore for aiden_fs::DataStore<ToolApprovalRulesDocument> {
    fn load(&self) -> Result<ToolApprovalRulesDocument, RulesError> {
        aiden_fs::DataStore::load(self).map_err(|error| RulesError::Message(error.to_string()))
    }

    fn loaded_from_corrupt_file(&self) -> Option<bool> {
        Some(aiden_fs::DataStore::loaded_from_corrupt_file(self).unwrap_or(false))
    }

    fn update(&self, mutation: RulesMutation<'_>) -> Result<(), RulesError> {
        let mut refused: Option<RulesError> = None;
        let outcome = self.mutate(|draft| {
            mutation(draft).map_err(|error| {
                let message = error.to_string();
                refused = Some(error);
                aiden_fs::StoreError::other(message)
            })
        });
        match (outcome, refused) {
            (Ok(()), _) => Ok(()),
            (Err(_), Some(error)) => Err(error),
            (Err(error), None) => Err(RulesError::Message(error.to_string())),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The book

/// The exact-action rules this book holds (`ToolApprovalRuleMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleMatch {
    /// "This chat".
    Chat,
    /// "Always in this workspace".
    Always,
}

/// `grantBot`'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotGrantResult {
    /// The rule stands.
    Published(BotApprovalRule),
    /// The operation was revoked: replay is inert.
    Revoked,
}

impl BotGrantResult {
    /// `"published"` or `"revoked"`.
    pub fn status(&self) -> &'static str {
        match self {
            Self::Published(_) => "published",
            Self::Revoked => "revoked",
        }
    }
}

/// `BotApprovalPublicationOptions`: a guarded first publication.
pub struct BotPublication {
    /// The consent revision the caller read.
    pub expected_consent_revision: Option<String>,
    /// A pure live read, run last before publication.
    pub validate_publication: Option<Box<dyn FnOnce() -> Result<(), String> + Send>>,
}

/// Whether a Bot still exists (`options.knownBot`).
pub type KnownBot = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// The book's clock, in milliseconds since the epoch.
pub type NowMs = Arc<dyn Fn() -> i64 + Send + Sync>;
/// The book's rule-id source.
pub type NewId = Arc<dyn Fn() -> String + Send + Sync>;

type Listener = Arc<dyn Fn() + Send + Sync>;
type BotListener = Arc<dyn Fn(&str) + Send + Sync>;

/// Removes a listener (`onChange`'s returned function).
pub struct Unsubscribe(Box<dyn FnOnce() + Send>);

impl Unsubscribe {
    /// Stop listening.
    pub fn call(self) {
        (self.0)();
    }
}

/// Holds in-memory chat rules and the persisted "always" rules (`ToolApprovalRuleBook`).
pub struct ToolApprovalRuleBook {
    store: Arc<dyn RulesStore>,
    now: NowMs,
    new_id: NewId,
    known_bot: RwLock<Option<KnownBot>>,
    chat_rules: Mutex<IndexMap<String, IndexMap<String, String>>>,
    listeners: Arc<Mutex<Vec<(u64, Listener)>>>,
    bot_listeners: Arc<Mutex<Vec<(u64, BotListener)>>>,
    next_listener: AtomicU64,
    forgotten_bots: Mutex<HashSet<String>>,
}

/// `JSON.stringify(["bot-consent-v1", botId, key, operations])`, hashed.
fn bot_consent_revision_of(document: &ToolApprovalRulesDocument, bot_id: &str, key: &str) -> String {
    let mut operations: Vec<&BotGrantOperation> = document
        .bot_grant_operations
        .iter()
        .flatten()
        .filter(|op| op.bot_id == bot_id && op.target_key == key)
        .collect();
    operations.sort_by(|a, b| a.operation_id.encode_utf16().cmp(b.operation_id.encode_utf16()));
    let rows = operations
        .into_iter()
        .map(|op| {
            Value::Array(vec![
                Value::from(op.operation_id.as_str()),
                Value::from(op.rule_id.as_str()),
                Value::from(op.status.as_str()),
                Value::from(op.published_at.as_str()),
                op.revoked_at.as_deref().map_or(Value::Null, Value::from),
            ])
        })
        .collect();
    let text = aiden_json::to_string(&Value::Array(vec![
        Value::from("bot-consent-v1"),
        Value::from(bot_id),
        Value::from(key),
        Value::Array(rows),
    ]));
    hex(&Sha256::digest(text.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The production clock.
pub fn system_now() -> NowMs {
    let clock = aiden_core::SystemClock::new();
    Arc::new(move || aiden_core::Clock::now_ms(&clock))
}

/// The production id source: a random UUID without dashes.
pub fn random_rule_id() -> NewId {
    Arc::new(|| aiden_core::IdSource::uuid(&aiden_core::RandomIds).replace('-', ""))
}

impl ToolApprovalRuleBook {
    /// `new ToolApprovalRuleBook(store, now, newId, { knownBot })`; `None` takes the defaults.
    pub fn new(
        store: Arc<dyn RulesStore>,
        now: Option<NowMs>,
        new_id: Option<NewId>,
        known_bot: Option<KnownBot>,
    ) -> Self {
        Self {
            store,
            now: now.unwrap_or_else(system_now),
            new_id: new_id.unwrap_or_else(random_rule_id),
            known_bot: RwLock::new(known_bot),
            chat_rules: Mutex::new(IndexMap::new()),
            listeners: Arc::new(Mutex::new(Vec::new())),
            bot_listeners: Arc::new(Mutex::new(Vec::new())),
            next_listener: AtomicU64::new(0),
            forgotten_bots: Mutex::new(HashSet::new()),
        }
    }

    fn now_iso(&self) -> String {
        to_iso_string((self.now)())
    }

    /// Which remembered scope, if any, already authorizes this exact call.
    pub fn match_rule(&self, chat_id: &str, target: &ToolApprovalRuleTarget) -> Result<Option<RuleMatch>, RulesError> {
        let Some(identity) = target.workspace_identity.validated() else { return Ok(None) };
        let key = target_key(&ToolApprovalRuleTarget { workspace_identity: identity, ..target.clone() });
        if lock(&self.chat_rules).get(chat_id).is_some_and(|rules| rules.contains_key(&key)) {
            return Ok(Some(RuleMatch::Chat));
        }
        let document = self.store.load()?;
        Ok(document.rules.iter().any(|rule| rule.key() == key).then_some(RuleMatch::Always))
    }

    /// Remember an approval the user granted with a broader-than-once scope.
    pub fn grant(
        &self,
        scope: RuleMatch,
        chat_id: &str,
        target: &ToolApprovalRuleTarget,
        workspace_label: Option<&str>,
    ) -> Result<(), RulesError> {
        let Some(identity) = target.workspace_identity.validated() else {
            return Err(RulesError::msg("A remembered workspace approval requires a verified folder incarnation."));
        };
        let normalized = ToolApprovalRuleTarget { workspace_identity: identity, ..target.clone() };
        let key = target_key(&normalized);
        if scope == RuleMatch::Chat {
            let mut chats = lock(&self.chat_rules);
            let rules = chats.entry(chat_id.to_owned()).or_default();
            if rules.len() >= MAX_CHAT_TOOL_APPROVAL_RULES && !rules.contains_key(&key) {
                // Keep the newest rules: drop the oldest insertion.
                rules.shift_remove_index(0);
            }
            rules.insert(key, normalized.workspace_id.clone());
            return Ok(());
        }
        let label = workspace_label.map(|label| slice_utf16(js_trim(label), MAX_WORKSPACE_LABEL_CHARS));
        let mut changed = false;
        self.store.update(&mut |draft| {
            self.preserve_bot_receipt_health(draft);
            changed = false;
            if draft.rules.iter().any(|rule| rule.key() == key) {
                return Ok(());
            }
            if draft.rules.len() >= MAX_PERSISTED_TOOL_APPROVAL_RULES {
                return Err(RulesError::Message(format!(
                    "Aiden keeps at most {MAX_PERSISTED_TOOL_APPROVAL_RULES} always-allow rules. Remove some in Settings → Approvals & Automation → Approvals."
                )));
            }
            draft.rules.push(ToolApprovalRuleRecord {
                id: (self.new_id)(),
                tool_name: normalized.tool_name.clone(),
                pattern: normalized.pattern.clone(),
                workspace_id: normalized.workspace_id.clone(),
                workspace_identity: normalized.workspace_identity.clone(),
                workspace_label: label.clone().filter(|label| !label.is_empty()),
                created_at: self.now_iso(),
            });
            assert_document_budget(draft)?;
            changed = true;
            Ok(())
        })?;
        if changed {
            self.notify();
        }
        Ok(())
    }

    /// Persisted "always" rules, newest first. Private folder identities stay host-only.
    pub fn list(&self) -> Result<Vec<ToolApprovalRuleView>, RulesError> {
        let document = self.store.load()?;
        Ok(document
            .rules
            .iter()
            .rev()
            .map(|rule| ToolApprovalRuleView {
                id: rule.id.clone(),
                tool_name: rule.tool_name.clone(),
                pattern: rule.pattern.clone(),
                workspace_id: rule.workspace_id.clone(),
                workspace_label: rule.workspace_label.clone(),
                created_at: rule.created_at.clone(),
            })
            .collect())
    }

    /// Remove one persisted rule.
    pub fn revoke(&self, rule_id: &str) -> Result<bool, RulesError> {
        let mut removed = false;
        self.store.update(&mut |draft| {
            self.preserve_bot_receipt_health(draft);
            removed = false;
            if let Some(index) = draft.rules.iter().position(|rule| rule.id == rule_id) {
                draft.rules.remove(index);
                removed = true;
            }
            Ok(())
        })?;
        if removed {
            self.notify();
        }
        Ok(removed)
    }

    /// Remove every persisted rule.
    pub fn revoke_all(&self) -> Result<usize, RulesError> {
        let mut removed = 0;
        self.store.update(&mut |draft| {
            self.preserve_bot_receipt_health(draft);
            removed = draft.rules.len();
            draft.rules.clear();
            Ok(())
        })?;
        if removed > 0 {
            self.notify();
        }
        Ok(removed)
    }

    /// Forget every remembered "this chat" and persisted "always" rule bound to one workspace.
    /// Preserves other workspaces and all Bot rules.
    pub fn forget_workspace(&self, workspace_id: &str) -> Result<usize, RulesError> {
        {
            let mut chats = lock(&self.chat_rules);
            for rules in chats.values_mut() {
                rules.retain(|_, rule_workspace| rule_workspace != workspace_id);
            }
            chats.retain(|_, rules| !rules.is_empty());
        }
        let mut removed = 0;
        self.store.update(&mut |draft| {
            self.preserve_bot_receipt_health(draft);
            let before = draft.rules.len();
            draft.rules.retain(|rule| rule.workspace_id != workspace_id);
            removed = before - draft.rules.len();
            Ok(())
        })?;
        if removed > 0 {
            self.notify();
        }
        Ok(removed)
    }

    fn preserve_bot_receipt_health(&self, document: &mut ToolApprovalRulesDocument) {
        if self.store.loaded_from_corrupt_file() == Some(true) {
            document.mark_unreadable();
        }
    }

    fn assert_bot_receipts(&self, document: &mut ToolApprovalRulesDocument) -> Result<(), RulesError> {
        self.preserve_bot_receipt_health(document);
        if document.unreadable { Err(RulesError::ReceiptsUnreadable) } else { Ok(()) }
    }

    fn is_forgotten(&self, bot_id: &str) -> bool {
        lock(&self.forgotten_bots).contains(bot_id)
    }

    /// Whether `forgetBot` has fenced this Bot (its synchronous deletion fence).
    pub fn bot_forgotten(&self, bot_id: &str) -> bool {
        self.is_forgotten(bot_id)
    }

    /// Set how the book tells a Bot that exists from one that does not. An app opens its book
    /// before its Bots; until this is set every Bot counts as unknown, so nothing is allowed.
    pub fn set_known_bot(&self, known_bot: KnownBot) {
        *self.known_bot.write().unwrap_or_else(PoisonError::into_inner) = Some(known_bot);
    }

    fn is_known_bot(&self, bot_id: &str) -> bool {
        // Cloned out, so the check itself runs without the lock.
        let known_bot = self.known_bot.read().unwrap_or_else(PoisonError::into_inner).clone();
        valid_id_str(bot_id)
            && !self.is_forgotten(bot_id)
            && known_bot.is_some_and(|known| known(bot_id))
            && !self.is_forgotten(bot_id)
    }

    /// The rule that lets this Bot do this exact thing, if any.
    pub fn match_bot(
        &self,
        bot_id: &str,
        target: &BotApprovalRuleTarget,
    ) -> Result<Option<BotApprovalRule>, RulesError> {
        let Some(canonical) = canonical_bot_target(target) else { return Ok(None) };
        let mut document = self.store.load()?;
        self.assert_bot_receipts(&mut document)?;
        if !self.is_known_bot(bot_id) {
            return Ok(None);
        }
        let key = bot_approval_rule_key(&canonical);
        Ok(document
            .bot_rules
            .iter()
            .flatten()
            .find(|rule| rule.bot_id == bot_id && bot_approval_rule_key(&rule.target) == key)
            .cloned())
    }

    /// Main-only permission generation. Usage and unrelated consent never affect it.
    pub fn bot_consent_revision(&self, bot_id: &str, target: &BotApprovalRuleTarget) -> Result<String, RulesError> {
        let canonical = canonical_bot_target(target).filter(|_| valid_id_str(bot_id));
        let Some(canonical) = canonical else { return Err(RulesError::msg("Invalid Bot approval target.")) };
        let mut document = self.store.load()?;
        self.assert_bot_receipts(&mut document)?;
        if !self.is_known_bot(bot_id) {
            return Err(RulesError::msg("This Bot no longer exists."));
        }
        Ok(bot_consent_revision_of(&document, bot_id, &bot_approval_rule_key(&canonical)))
    }

    /// Historical receipt read. It grants nothing and needs no current Bot or binding.
    pub fn bot_grant_operation(
        &self,
        bot_id: &str,
        operation_id: &str,
    ) -> Result<Option<BotGrantOperation>, RulesError> {
        if !valid_id_str(bot_id) || !valid_id_str(operation_id) {
            return Err(RulesError::msg("Invalid Bot approval operation identity."));
        }
        let mut document = self.store.load()?;
        self.assert_bot_receipts(&mut document)?;
        let Some(operation) = document.bot_grant_operations.iter().flatten().find(|op| op.operation_id == operation_id)
        else {
            return Ok(None);
        };
        let Some(receipt) = normalize_bot_operation(&operation.to_value()) else {
            return Err(RulesError::msg("Bot approval operation receipt could not be read."));
        };
        if receipt.bot_id != bot_id {
            return Err(RulesError::msg("Bot approval operation changed its Bot identity."));
        }
        Ok(Some(receipt))
    }

    /// Publish (or replay) one consent decision for a Bot.
    pub fn grant_bot(
        &self,
        bot_id: &str,
        target: &BotApprovalRuleTarget,
        label: &str,
        operation_id: &str,
        options: Option<BotPublication>,
    ) -> Result<BotGrantResult, RulesError> {
        let canonical = canonical_bot_target(target);
        let Some(canonical) = canonical.filter(|_| {
            valid_id_str(bot_id)
                && valid_id_str(operation_id)
                && !js_trim(label).is_empty()
                && !has_control_character(label, false)
        }) else {
            return Err(RulesError::msg("Invalid Bot approval operation."));
        };
        let captured_label = slice_utf16(js_trim(label), 200);
        let key = bot_approval_rule_key(&canonical);
        let guarded = options.is_some();
        // The proof is captured before any await: later caller mutation cannot change it.
        let (expected_revision, mut validate) = match options {
            Some(options) => (options.expected_consent_revision, options.validate_publication),
            None => (None, None),
        };
        let mut result: Option<(BotGrantResult, bool)> = None;
        self.store.update(&mut |draft| {
            self.assert_bot_receipts(draft)?;
            let previous = draft.bot_grant_operations.iter().flatten().find(|op| op.operation_id == operation_id).cloned();
            if let Some(previous) = &previous
                && (previous.bot_id != bot_id || previous.target_key != key)
            {
                return Err(RulesError::msg("Bot approval operation changed its target."));
            }
            // Revoked replay is inert even after deletion. It can never release waiting cards.
            if previous.as_ref().is_some_and(|op| op.status == OperationStatus::Revoked) {
                result = Some((BotGrantResult::Revoked, false));
                return Ok(());
            }
            if !self.is_known_bot(bot_id) {
                return Err(RulesError::msg("This Bot no longer exists."));
            }
            let rules = draft.bot_rules.clone().unwrap_or_default();
            if let Some(previous) = &previous {
                let rule = rules
                    .iter()
                    .find(|r| r.id == previous.rule_id && r.bot_id == bot_id && bot_approval_rule_key(&r.target) == key);
                result = Some((rule.cloned().map_or(BotGrantResult::Revoked, BotGrantResult::Published), false));
                return Ok(());
            }
            if guarded {
                let revision_ok = expected_revision
                    .as_deref()
                    .is_some_and(|rev| rev.len() == 64 && rev.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
                if !revision_ok || validate.is_none() {
                    return Err(RulesError::msg(
                        "A Bot approval publication requires a consent revision and a live publication proof.",
                    ));
                }
                if Some(bot_consent_revision_of(draft, bot_id, &key)) != expected_revision {
                    return Err(RulesError::msg("Bot approval consent changed before publication."));
                }
                if !self.is_known_bot(bot_id) {
                    return Err(RulesError::msg("This Bot no longer exists."));
                }
                // The live proof must be the final authorization.
                if let Some(validate) = validate.take() {
                    validate().map_err(RulesError::Message)?;
                }
                // Deletion intent can arrive while the proof is held.
                if self.is_forgotten(bot_id) {
                    return Err(RulesError::msg("This Bot no longer exists."));
                }
            }
            let mut rules = rules;
            let existing = rules.iter().position(|r| r.bot_id == bot_id && bot_approval_rule_key(&r.target) == key);
            let index = match existing {
                Some(index) => index,
                None => {
                    if rules.iter().filter(|r| r.bot_id == bot_id).count() >= BOT_APPROVAL_RULES_PER_BOT_MAX {
                        return Err(RulesError::msg(
                            "Aiden keeps at most 50 things a Bot can do without asking. Remove some on its profile.",
                        ));
                    }
                    if rules.len() >= BOT_APPROVAL_RULES_PROFILE_MAX {
                        return Err(RulesError::msg(
                            "Aiden keeps at most 1,000 things Bots can do without asking. Remove some on their profiles.",
                        ));
                    }
                    let id = (self.new_id)();
                    if !valid_rule_id_str(&id)
                        || rules.iter().any(|r| r.id == id)
                        || draft.bot_grant_operations.iter().flatten().any(|op| op.rule_id == id)
                    {
                        return Err(RulesError::msg("Invalid or reused Bot approval rule id."));
                    }
                    rules.push(BotApprovalRule {
                        id,
                        bot_id: bot_id.to_owned(),
                        target: canonical.clone(),
                        label: captured_label.clone(),
                        created_at: self.now_iso(),
                        uses: 0,
                        last_used_at: None,
                    });
                    rules.len() - 1
                }
            };
            let rule = rules[index].clone();
            draft.set_bot_rules(rules);
            let published_at = self.now_iso();
            draft.operations_or_insert().push(BotGrantOperation {
                operation_id: operation_id.to_owned(),
                bot_id: bot_id.to_owned(),
                target_key: key.clone(),
                rule_id: rule.id.clone(),
                status: OperationStatus::Published,
                published_at,
                revoked_at: None,
            });
            assert_document_budget(draft)?;
            result = Some((BotGrantResult::Published(rule), true));
            Ok(())
        })?;
        let (outcome, changed) = result.unwrap_or((BotGrantResult::Revoked, false));
        if changed {
            self.notify_bot(bot_id);
        }
        Ok(outcome)
    }

    /// Bot rules, newest first, optionally for one Bot.
    pub fn list_bot(&self, bot_id: Option<&str>) -> Result<Vec<BotApprovalRule>, RulesError> {
        let mut document = self.store.load()?;
        self.assert_bot_receipts(&mut document)?;
        let mut rules: Vec<BotApprovalRule> = document
            .bot_rules
            .unwrap_or_default()
            .into_iter()
            .filter(|rule| bot_id.is_none_or(|id| rule.bot_id == id))
            .rev()
            .collect();
        // A stable sort, newest createdAt first (`b.createdAt.localeCompare(a.createdAt)`).
        rules.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(rules)
    }

    /// Count one use of a Bot rule.
    pub fn record_bot_use(&self, bot_id: &str, rule_id: &str) -> Result<(), RulesError> {
        let mut changed = false;
        self.store.update(&mut |draft| {
            self.assert_bot_receipts(draft)?;
            changed = false;
            if !self.is_known_bot(bot_id) {
                return Ok(());
            }
            let Some(rule) =
                draft.bot_rules.iter_mut().flatten().find(|rule| rule.id == rule_id && rule.bot_id == bot_id)
            else {
                return Ok(());
            };
            rule.uses = (rule.uses + 1).min(MAX_SAFE_INTEGER);
            rule.last_used_at = Some(self.now_iso());
            assert_document_budget(draft)?;
            changed = true;
            Ok(())
        })?;
        if changed {
            self.notify_bot(bot_id);
        }
        Ok(())
    }

    fn tombstone(&self, draft: &mut ToolApprovalRulesDocument, bot_id: &str, rule_id: Option<&str>) {
        let revoked_at = self.now_iso();
        for operation in draft.bot_grant_operations.iter_mut().flatten() {
            if operation.bot_id == bot_id
                && rule_id.is_none_or(|id| operation.rule_id == id)
                && operation.status == OperationStatus::Published
            {
                operation.status = OperationStatus::Revoked;
                operation.revoked_at = Some(revoked_at.clone());
            }
        }
    }

    /// Remove one Bot rule and tombstone its publications.
    pub fn revoke_bot(&self, bot_id: &str, rule_id: &str) -> Result<bool, RulesError> {
        let mut removed = false;
        self.store.update(&mut |draft| {
            self.assert_bot_receipts(draft)?;
            removed = false;
            let Some(rules) = draft.bot_rules.as_mut() else { return Ok(()) };
            let Some(index) = rules.iter().position(|r| r.bot_id == bot_id && r.id == rule_id) else { return Ok(()) };
            rules.remove(index);
            self.tombstone(draft, bot_id, Some(rule_id));
            removed = true;
            Ok(())
        })?;
        if removed {
            self.notify_bot(bot_id);
        }
        Ok(removed)
    }

    /// Forget a deleted Bot: its rules go and every publication is tombstoned.
    pub fn forget_bot(&self, bot_id: &str) -> Result<usize, RulesError> {
        lock(&self.forgotten_bots).insert(bot_id.to_owned());
        let mut removed = 0;
        let outcome = self.store.update(&mut |draft| {
            self.assert_bot_receipts(draft)?;
            let rules = draft.bot_rules.clone().unwrap_or_default();
            removed = rules.iter().filter(|r| r.bot_id == bot_id).count();
            draft.set_bot_rules(rules.into_iter().filter(|r| r.bot_id != bot_id).collect());
            self.tombstone(draft, bot_id, None);
            Ok(())
        });
        match outcome {
            Ok(()) => {}
            // Quarantine already fences every grant and match; deletion can erase the Bot
            // without rewriting evidence. Genuine write failures still surface.
            Err(RulesError::ReceiptsUnreadable) => return Ok(0),
            Err(error) => return Err(error),
        }
        if removed > 0 {
            self.notify_bot(bot_id);
        }
        Ok(removed)
    }

    /// Listen for Bot consent changes.
    pub fn on_bot_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> Unsubscribe {
        let id = self.next_listener.fetch_add(1, Ordering::Relaxed);
        lock(&self.bot_listeners).push((id, Arc::new(listener)));
        let listeners = Arc::clone(&self.bot_listeners);
        Unsubscribe(Box::new(move || lock(&listeners).retain(|(entry, _)| *entry != id)))
    }

    fn notify_bot(&self, bot_id: &str) {
        let listeners: Vec<BotListener> = lock(&self.bot_listeners).iter().map(|(_, l)| Arc::clone(l)).collect();
        for listener in listeners {
            // Observers cannot undo publication.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id))).ok();
        }
    }

    /// Forget every "this chat" rule for one chat (for example on deletion).
    pub fn forget_chat(&self, chat_id: &str) {
        lock(&self.chat_rules).shift_remove(chat_id);
    }

    /// Listen for workspace rule changes.
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) -> Unsubscribe {
        let id = self.next_listener.fetch_add(1, Ordering::Relaxed);
        lock(&self.listeners).push((id, Arc::new(listener)));
        let listeners = Arc::clone(&self.listeners);
        Unsubscribe(Box::new(move || lock(&listeners).retain(|(entry, _)| *entry != id)))
    }

    fn notify(&self) {
        let listeners: Vec<Listener> = lock(&self.listeners).iter().map(|(_, l)| Arc::clone(l)).collect();
        for listener in listeners {
            // A broken listener must not undo the persisted change.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener())).ok();
        }
    }
}

/// `Date.parse(value)` is a number: re-exported for callers that check receipt dates.
pub fn is_valid_date(text: &str) -> bool {
    parse_js_date(text).is_some()
}
