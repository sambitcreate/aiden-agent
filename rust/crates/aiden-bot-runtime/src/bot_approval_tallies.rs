//! Private decision receipts and bounded approval history beside each Bot's rules
//! (`main/services/bot-runtime/bot-approval-tallies.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};

use aiden_fs::durable::{WriteAtomic, WriteJson, write_json_atomic};
use aiden_fs::read_regular_utf8_file;
use aiden_shared::tool_approval_scope::{
    BOT_APPROVAL_REPEAT_COUNT, BotApprovalRuleTarget, BotApprovalSiteAction, bot_approval_rule_key,
};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::contracts::bot_session_directory;
use crate::error::{BotError, BotResult};

/// `BOT_APPROVAL_TALLIES_FILE`.
pub const BOT_APPROVAL_TALLIES_FILE: &str = "approval-tallies.json";
/// `BOT_APPROVAL_NUDGE_THRESHOLD`.
pub const BOT_APPROVAL_NUDGE_THRESHOLD: u32 = BOT_APPROVAL_REPEAT_COUNT;
/// `BOT_APPROVAL_NUDGE_WINDOW_MS`.
pub const BOT_APPROVAL_NUDGE_WINDOW_MS: i64 = 14 * 24 * 60 * 60 * 1000;
/// `BOT_APPROVAL_HINT_COOLDOWN_MS`.
pub const BOT_APPROVAL_HINT_COOLDOWN_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// `BotApprovalAnswer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotApprovalAnswer {
    /// Allow once.
    Allow,
    /// Always allow.
    AllowAlways,
    /// Deny.
    Deny,
}

impl BotApprovalAnswer {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AllowAlways => "allow_always",
            Self::Deny => "deny",
        }
    }

    /// Parse a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "allow" => Some(Self::Allow),
            "allow_always" => Some(Self::AllowAlways),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// `BotApprovalDecision.source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotApprovalSource {
    /// The person.
    Person,
    /// Expiry.
    Expiry,
    /// The allow list.
    AllowList,
}

impl BotApprovalSource {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Expiry => "expiry",
            Self::AllowList => "allow_list",
        }
    }

    /// Parse a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "person" => Some(Self::Person),
            "expiry" => Some(Self::Expiry),
            "allow_list" => Some(Self::AllowList),
            _ => None,
        }
    }
}

/// `BotApprovalDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalDecision {
    /// Decision id.
    pub id: String,
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
    /// The answer.
    pub answer: BotApprovalAnswer,
    /// Who answered.
    pub source: BotApprovalSource,
}

/// `BotApprovalPublicationContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalPublicationContext {
    /// Consent revision.
    pub consent_revision: String,
    /// Card label.
    pub label: String,
    /// Card title.
    pub title: String,
}

/// `BotApprovalPublicationRecord.publication`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotApprovalPublicationStatus {
    /// Pending.
    Pending,
    /// Published.
    Published,
    /// Revoked.
    Revoked,
}

impl BotApprovalPublicationStatus {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Published => "published",
            Self::Revoked => "revoked",
        }
    }

    /// Parse a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "published" => Some(Self::Published),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

/// `BotApprovalPublicationRecord`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalPublicationRecord {
    /// The original decision.
    pub decision: BotApprovalDecision,
    /// The rule target.
    pub target: BotApprovalRuleTarget,
    /// Whether Always was offered.
    pub offered: bool,
    /// Original decision time.
    pub decided_at: i64,
    /// Original publication context.
    pub context: BotApprovalPublicationContext,
    /// Publication status.
    pub status: BotApprovalPublicationStatus,
}

/// `BotApprovalTallyKey`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotApprovalTallyKey {
    /// A remembered rule target.
    Target(BotApprovalRuleTarget),
    /// A folder path.
    Folder {
        /// Absolute canonical path.
        path: String,
    },
}

/// `BotApprovalHintContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalHintContext {
    /// Display label.
    pub label: String,
    /// Choice text.
    pub choice: String,
    /// Optional place text.
    pub place: Option<String>,
}

/// `botApprovalNudgeHint`.
pub fn bot_approval_nudge_hint(input: &BotApprovalHintContext, count: u32) -> String {
    format!(
        "Aiden note: the person has approved “{}” {} times in the last 14 days. Once, in one short sentence of your own, tell them they can stop being asked: “{}” on the next card{}. Don't bring it up again.",
        input.label,
        count,
        input.choice,
        input.place.as_ref().map(|place| format!(", or {place}")).unwrap_or_default()
    )
}

/// `BotApprovalTallyResult`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotApprovalTallyResult {
    /// Whether this counted as person consent.
    pub counted: bool,
    /// Hint count when this event owns the hint.
    pub hint_count: Option<u32>,
    /// Hint text when supplied and owned.
    pub hint: Option<String>,
}

/// `BotApprovalRecordingContext.origin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotApprovalOrigin {
    /// Live.
    Live,
    /// Historical recovery.
    Historical,
}

/// `BotApprovalRecordingContext.replayOffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotApprovalReplayOffer {
    /// The offer was recomputed; keep the stored value.
    Stored,
}

/// `BotApprovalRecordingContext`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotApprovalRecordingContext {
    /// Whether a person decision can consume the hint.
    pub hint_eligible: Option<bool>,
    /// Provenance of this bookkeeping call.
    pub origin: Option<BotApprovalOrigin>,
    /// Recomputed card offer replay.
    pub replay_offer: Option<BotApprovalReplayOffer>,
    /// Display text captured before I/O.
    pub hint: Option<BotApprovalHintContext>,
}

/// `BotApprovalDecision` with its record fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalDecisionEntry {
    /// The decision.
    pub decision: BotApprovalDecision,
    /// Whether the card offered Always.
    pub offered: bool,
    /// Original event time.
    pub decided_at: Option<i64>,
    /// Publication context.
    pub publication_context: Option<BotApprovalPublicationContext>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClassHistory {
    key: String,
    allowed: Vec<i64>,
    allowed_decision_ids: Vec<String>,
    denied_at: Option<i64>,
    hinted_at: Option<i64>,
}

impl ClassHistory {
    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("key".into(), json!(self.key));
        out.insert("allowed".into(), json!(self.allowed));
        out.insert("allowedDecisionIds".into(), json!(self.allowed_decision_ids));
        if let Some(denied_at) = self.denied_at {
            out.insert("deniedAt".into(), json!(denied_at));
        }
        if let Some(hinted_at) = self.hinted_at {
            out.insert("hintedAt".into(), json!(hinted_at));
        }
        Value::Object(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecisionReceipt {
    id: String,
    authorization_fingerprint: String,
    answer: BotApprovalAnswer,
    source: BotApprovalSource,
    key: String,
    offered: bool,
    at: i64,
    result: BotApprovalTallyResult,
    publication: Option<BotApprovalPublicationStatus>,
    publication_context: Option<BotApprovalPublicationContext>,
}

impl DecisionReceipt {
    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".into(), json!(self.id));
        out.insert("authorizationFingerprint".into(), json!(self.authorization_fingerprint));
        out.insert("answer".into(), json!(self.answer.as_str()));
        out.insert("source".into(), json!(self.source.as_str()));
        out.insert("key".into(), json!(self.key));
        out.insert("offered".into(), json!(self.offered));
        out.insert("at".into(), json!(self.at));
        out.insert("result".into(), self.result.to_value());
        if let Some(context) = &self.publication_context {
            out.insert("publicationContext".into(), context_to_value(context));
        }
        if let Some(publication) = self.publication {
            out.insert("publication".into(), json!(publication.as_str()));
        }
        Value::Object(out)
    }

    fn decision(&self) -> BotApprovalDecision {
        BotApprovalDecision {
            id: self.id.clone(),
            authorization_fingerprint: self.authorization_fingerprint.clone(),
            answer: self.answer,
            source: self.source,
        }
    }
}

impl BotApprovalTallyResult {
    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("counted".into(), json!(self.counted));
        if let Some(count) = self.hint_count {
            out.insert("hintCount".into(), json!(count));
        }
        if let Some(hint) = &self.hint {
            out.insert("hint".into(), json!(hint));
        }
        Value::Object(out)
    }
}

fn context_to_value(context: &BotApprovalPublicationContext) -> Value {
    json!({
        "consentRevision": context.consent_revision,
        "label": context.label,
        "title": context.title,
    })
}

fn publication_context_identity(context: Option<&BotApprovalPublicationContext>) -> String {
    match context {
        Some(context) => json!([context.consent_revision, context.label, context.title]).to_string(),
        None => "null".to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct TallyFile {
    classes: Vec<ClassHistory>,
    decisions: Vec<DecisionReceipt>,
}

impl TallyFile {
    fn to_value(&self) -> Value {
        json!({
            "version": 1,
            "classes": self.classes.iter().map(ClassHistory::to_value).collect::<Vec<_>>(),
            "decisions": self.decisions.iter().map(DecisionReceipt::to_value).collect::<Vec<_>>(),
        })
    }
}

#[derive(Debug, Clone, Default)]
struct FileState {
    observed: bool,
    blocked: bool,
    forgotten: bool,
    receipts: BTreeMap<String, String>,
    publications: BTreeMap<String, Option<BotApprovalPublicationStatus>>,
}

static INVISIBLE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}]").ok());
static STATES: LazyLock<Mutex<HashMap<PathBuf, FileState>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static SERIALS: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn serial_for(path: &Path) -> Arc<tokio::sync::Mutex<()>> {
    let mut serials = SERIALS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(serials.entry(path.to_path_buf()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))))
}

fn state_set(path: &Path, update: impl FnOnce(&mut FileState)) {
    let mut states = STATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = states.entry(path.to_path_buf()).or_default();
    update(state);
}

fn state_get<T>(path: &Path, read: impl FnOnce(&FileState) -> T, default: T) -> T {
    let states = STATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    states.get(path).map(read).unwrap_or(default)
}

fn text(value: &Value, max: usize) -> Option<String> {
    let raw = value.as_str()?;
    let length = raw.encode_utf16().count();
    if raw.trim().is_empty() || length > max {
        return None;
    }
    if raw.chars().any(|character| (character as u32) < 0x20 || character == '\u{7f}') {
        return None;
    }
    Some(raw.to_owned())
}

fn decision_fields(value: &Value) -> Option<BotApprovalDecision> {
    let object = value.as_object()?;
    Some(BotApprovalDecision {
        id: text(object.get("id")?, 256)?,
        authorization_fingerprint: text(object.get("authorizationFingerprint")?, 512)?,
        answer: BotApprovalAnswer::parse(object.get("answer")?.as_str()?)?,
        source: BotApprovalSource::parse(object.get("source")?.as_str()?)?,
    })
}

fn timestamp(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    if number.is_finite() && number >= 0.0 && number <= i64::MAX as f64 { Some(number as i64) } else { None }
}

fn integer_number(value: &Value) -> Option<u32> {
    let number = value.as_f64()?;
    if number.is_finite() && number.fract() == 0.0 && number >= 0.0 && number <= u32::MAX as f64 {
        Some(number as u32)
    } else {
        None
    }
}

fn safe_publication_display(value: &Value) -> Option<String> {
    let raw = text(value, 200)?;
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if raw != collapsed || raw != raw.trim() {
        return None;
    }
    if INVISIBLE.as_ref().is_none_or(|invisible| invisible.is_match(&raw)) {
        return None;
    }
    let lower = raw.to_lowercase();
    if lower.contains("http://") || lower.contains("https://") || lower.contains("file://") {
        return None;
    }
    Some(raw)
}

fn valid_publication_context(value: &Value) -> Option<BotApprovalPublicationContext> {
    let object = value.as_object()?;
    if object.len() != 3 || !["consentRevision", "label", "title"].iter().all(|key| object.contains_key(*key)) {
        return None;
    }
    let consent_revision = object.get("consentRevision")?.as_str()?;
    if consent_revision.len() != 64
        || !consent_revision.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    Some(BotApprovalPublicationContext {
        consent_revision: consent_revision.to_owned(),
        label: safe_publication_display(object.get("label")?)?,
        title: safe_publication_display(object.get("title")?)?,
    })
}

fn valid_folder_path(path: &str) -> bool {
    if path.contains('\0')
        || path.len() > 4_096
        || !Path::new(path).is_absolute()
        || path == "/"
        || path.ends_with('/')
        || path.split('/').skip(1).any(|part| part.is_empty() || part == "." || part == "..")
    {
        return false;
    }
    Path::new(path).components().all(|component| matches!(component, Component::RootDir | Component::Normal(_)))
}

fn key_of(key: &BotApprovalTallyKey) -> BotResult<String> {
    match key {
        BotApprovalTallyKey::Target(target) => match target {
            BotApprovalRuleTarget::Connection { server_id, tool } => {
                if text(&json!(server_id), 256).is_none() || text(&json!(tool), 256).is_none() {
                    return Err(BotError::new("Invalid Bot approval tally class."));
                }
                Ok(bot_approval_rule_key(target))
            }
            BotApprovalRuleTarget::Site { host, action } => {
                let valid_host = text(&json!(host), 253).is_some()
                    && !host.starts_with("www.")
                    && host
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'-');
                if !valid_host
                    || !matches!(
                        action,
                        BotApprovalSiteAction::Click | BotApprovalSiteAction::Type | BotApprovalSiteAction::Press
                    )
                {
                    return Err(BotError::new("Invalid Bot approval tally class."));
                }
                Ok(bot_approval_rule_key(target))
            }
        },
        BotApprovalTallyKey::Folder { path } => {
            if !valid_folder_path(path) {
                return Err(BotError::new("Invalid Bot approval tally class."));
            }
            Ok(json!(["folder", path]).to_string())
        }
    }
}

fn canonical_key(value: &Value) -> bool {
    let Some(raw) = value.as_str() else { return false };
    let Ok(tuple) = serde_json::from_str::<Value>(raw) else { return false };
    let Some(items) = tuple.as_array() else { return false };
    let key = match items.first().and_then(Value::as_str) {
        Some("connection") if items.len() == 3 => {
            let (Some(server_id), Some(tool)) = (items[1].as_str(), items[2].as_str()) else { return false };
            BotApprovalTallyKey::Target(BotApprovalRuleTarget::Connection {
                server_id: server_id.to_owned(),
                tool: tool.to_owned(),
            })
        }
        Some("site") if items.len() == 3 => {
            let (Some(host), Some(action)) = (items[1].as_str(), items[2].as_str()) else { return false };
            let action = match action {
                "click" => BotApprovalSiteAction::Click,
                "type" => BotApprovalSiteAction::Type,
                "press" => BotApprovalSiteAction::Press,
                _ => return false,
            };
            BotApprovalTallyKey::Target(BotApprovalRuleTarget::Site { host: host.to_owned(), action })
        }
        Some("folder") if items.len() == 2 => {
            let Some(path) = items[1].as_str() else { return false };
            BotApprovalTallyKey::Folder { path: path.to_owned() }
        }
        _ => return false,
    };
    key_of(&key).is_ok_and(|canonical| canonical == raw)
}

fn publication_target(key: &str) -> Option<BotApprovalRuleTarget> {
    let tuple: Vec<String> = serde_json::from_str(key).ok()?;
    match tuple.first().map(String::as_str) {
        Some("connection") if tuple.len() == 3 => {
            Some(BotApprovalRuleTarget::Connection { server_id: tuple[1].clone(), tool: tuple[2].clone() })
        }
        Some("site") if tuple.len() == 3 => {
            let action = match tuple[2].as_str() {
                "click" => BotApprovalSiteAction::Click,
                "type" => BotApprovalSiteAction::Type,
                "press" => BotApprovalSiteAction::Press,
                _ => return None,
            };
            Some(BotApprovalRuleTarget::Site { host: tuple[1].clone(), action })
        }
        _ => None,
    }
}

fn publication_record(receipt: &DecisionReceipt) -> Option<BotApprovalPublicationRecord> {
    let context = receipt.publication_context.as_ref()?;
    let status = receipt.publication?;
    let target = publication_target(&receipt.key)?;
    Some(BotApprovalPublicationRecord {
        decision: receipt.decision(),
        target,
        offered: receipt.offered,
        decided_at: receipt.at,
        context: context.clone(),
        status,
    })
}

fn keys_only(object: &Map<String, Value>, allowed: &[&str]) -> bool {
    object.keys().all(|key| allowed.contains(&key.as_str()))
}

fn parse_decision(value: &Value) -> Option<DecisionReceipt> {
    let object = value.as_object()?;
    const ALLOWED: [&str; 11] = [
        "id",
        "authorizationFingerprint",
        "answer",
        "source",
        "key",
        "offered",
        "at",
        "result",
        "publication",
        "publicationContext",
        "hint",
    ];
    if !keys_only(object, &ALLOWED[..10]) {
        return None;
    }
    let decision = decision_fields(value)?;
    let raw_key = object.get("key")?.as_str()?;
    if raw_key.is_empty() || raw_key.encode_utf16().count() > 4_096 {
        return None;
    }
    let key = raw_key.to_owned();
    if !canonical_key(&json!(key)) {
        return None;
    }
    let offered = object.get("offered")?.as_bool()?;
    let at = timestamp(object.get("at")?)?;
    let result_object = object.get("result")?.as_object()?;
    if !keys_only(result_object, &["counted", "hintCount", "hint"]) {
        return None;
    }
    let counted = result_object.get("counted")?.as_bool()?;
    if counted != (decision.source == BotApprovalSource::Person) {
        return None;
    }
    let hint_count = match result_object.get("hintCount") {
        None | Some(Value::Null) => None,
        Some(value) => Some(integer_number(value)?),
    };
    let hint = match result_object.get("hint") {
        None | Some(Value::Null) => None,
        Some(value) => {
            hint_count?;
            Some(text(value, 2_048)?)
        }
    };
    let publication = match object.get("publication") {
        None | Some(Value::Null) => None,
        Some(value) => Some(BotApprovalPublicationStatus::parse(value.as_str()?)?),
    };
    let expected_publication =
        decision.source == BotApprovalSource::Person && decision.answer == BotApprovalAnswer::AllowAlways;
    if expected_publication && publication.is_none() {
        return None;
    }
    if !expected_publication && publication.is_some() {
        return None;
    }
    let publication_context = match object.get("publicationContext") {
        None | Some(Value::Null) => None,
        Some(value) => {
            if decision.source != BotApprovalSource::Person
                || decision.answer != BotApprovalAnswer::AllowAlways
                || publication_target(&key).is_none()
            {
                return None;
            }
            Some(valid_publication_context(value)?)
        }
    };
    Some(DecisionReceipt {
        id: decision.id,
        authorization_fingerprint: decision.authorization_fingerprint,
        answer: decision.answer,
        source: decision.source,
        key,
        offered,
        at,
        result: BotApprovalTallyResult { counted, hint_count, hint },
        publication,
        publication_context,
    })
}

fn parse_class(value: &Value) -> Option<ClassHistory> {
    let object = value.as_object()?;
    if !keys_only(object, &["key", "allowed", "allowedDecisionIds", "deniedAt", "hintedAt"]) {
        return None;
    }
    let raw_key = object.get("key")?.as_str()?;
    if raw_key.is_empty() || raw_key.encode_utf16().count() > 4_096 {
        return None;
    }
    let key = raw_key.to_owned();
    if !canonical_key(&json!(key)) {
        return None;
    }
    let allowed = object.get("allowed")?.as_array()?;
    if allowed.len() > 20 {
        return None;
    }
    let mut allowed_ts = Vec::with_capacity(allowed.len());
    for item in allowed {
        allowed_ts.push(timestamp(item)?);
    }
    if allowed_ts.windows(2).any(|pair| pair[1] < pair[0]) {
        return None;
    }
    let ids = object.get("allowedDecisionIds")?.as_array()?;
    if ids.len() != allowed.len() {
        return None;
    }
    let mut allowed_decision_ids = Vec::with_capacity(ids.len());
    let mut seen = HashSet::new();
    for id in ids {
        let id = text(id, 256)?;
        if !seen.insert(id.clone()) {
            return None;
        }
        allowed_decision_ids.push(id);
    }
    let denied_at = match object.get("deniedAt") {
        None | Some(Value::Null) => None,
        Some(value) => Some(timestamp(value)?),
    };
    let hinted_at = match object.get("hintedAt") {
        None | Some(Value::Null) => None,
        Some(value) => Some(timestamp(value)?),
    };
    Some(ClassHistory { key, allowed: allowed_ts, allowed_decision_ids, denied_at, hinted_at })
}

fn parse_file(value: &Value) -> Option<TallyFile> {
    let object = value.as_object()?;
    if object.len() != 3
        || !["version", "classes", "decisions"].iter().all(|key| object.contains_key(*key))
        || object.get("version")?.as_f64() != Some(1.0)
    {
        return None;
    }
    let raw_classes = object.get("classes")?.as_array()?;
    if raw_classes.len() > 100 {
        return None;
    }
    let raw_decisions = object.get("decisions")?.as_array()?;
    let mut decisions = Vec::with_capacity(raw_decisions.len());
    let mut ids = HashSet::new();
    let mut hints: HashMap<String, i64> = HashMap::new();
    for raw in raw_decisions {
        let receipt = parse_decision(raw)?;
        if !ids.insert(receipt.id.clone()) {
            return None;
        }
        if let Some(hint_count) = receipt.result.hint_count {
            if receipt.source != BotApprovalSource::Person
                || receipt.answer != BotApprovalAnswer::Allow
                || !receipt.offered
                || !(4..=21).contains(&hint_count)
            {
                return None;
            }
            if let Some(previous) = hints.get(&receipt.key)
                && receipt.at - *previous < BOT_APPROVAL_HINT_COOLDOWN_MS
            {
                return None;
            }
            hints.insert(receipt.key.clone(), receipt.at);
        }
        decisions.push(receipt);
    }
    let receipt_by_id: HashMap<&str, &DecisionReceipt> =
        decisions.iter().map(|receipt| (receipt.id.as_str(), receipt)).collect();
    let mut classes = Vec::with_capacity(raw_classes.len());
    let mut class_keys = HashSet::new();
    for raw in raw_classes {
        let class = parse_class(raw)?;
        if !class_keys.insert(class.key.clone()) {
            return None;
        }
        for (index, id) in class.allowed_decision_ids.iter().enumerate() {
            let receipt = receipt_by_id.get(id.as_str())?;
            if receipt.key != class.key
                || receipt.source != BotApprovalSource::Person
                || receipt.answer == BotApprovalAnswer::Deny
                || receipt.at != class.allowed[index]
            {
                return None;
            }
        }
        let related: Vec<&DecisionReceipt> =
            decisions.iter().filter(|r| r.key == class.key && r.source == BotApprovalSource::Person).collect();
        if let Some(denied_at) = class.denied_at
            && !related.iter().any(|r| r.answer == BotApprovalAnswer::Deny && r.at == denied_at)
        {
            return None;
        }
        if let Some(hinted_at) = class.hinted_at
            && !related.iter().any(|r| r.result.hint_count.is_some() && r.at == hinted_at)
        {
            return None;
        }
        classes.push(class);
    }
    Some(TallyFile { classes, decisions })
}

fn unreadable_error() -> BotError {
    BotError::new("This Bot's approval receipt ledger couldn't be read. Bookkeeping is blocked.")
}

fn unreadable(path: &Path) -> BotError {
    state_set(path, |state| state.blocked = true);
    unreadable_error()
}

fn assert_active(path: &Path) -> BotResult<()> {
    let (forgotten, blocked) = state_get(path, |state| (state.forgotten, state.blocked), (false, false));
    if forgotten {
        return Err(BotError::new("This Bot no longer exists."));
    }
    if blocked {
        return Err(unreadable_error());
    }
    Ok(())
}

fn receipt_identity(receipt: &DecisionReceipt) -> String {
    json!([
        receipt.id,
        receipt.authorization_fingerprint,
        receipt.answer.as_str(),
        receipt.source.as_str(),
        receipt.key,
        receipt.offered,
        receipt.at,
        receipt.result.counted,
        receipt.result.hint_count.map_or(Value::Null, |count| json!(count)),
        receipt.result.hint.clone().map_or(Value::Null, Value::String),
        publication_context_identity(receipt.publication_context.as_ref()),
    ])
    .to_string()
}

fn observe(path: &Path, document: &TallyFile) -> BotResult<()> {
    let next: BTreeMap<String, String> =
        document.decisions.iter().map(|receipt| (receipt.id.clone(), receipt_identity(receipt))).collect();
    let publications: BTreeMap<String, Option<BotApprovalPublicationStatus>> =
        document.decisions.iter().map(|receipt| (receipt.id.clone(), receipt.publication)).collect();
    let blocked = state_get(
        path,
        |state| {
            for (id, previous) in &state.receipts {
                if next.get(id) != Some(previous) {
                    return true;
                }
                let before = state.publications.get(id).copied().flatten();
                let after = publications.get(id).copied().flatten();
                if before != after
                    && !(before == Some(BotApprovalPublicationStatus::Pending)
                        && matches!(
                            after,
                            Some(BotApprovalPublicationStatus::Published | BotApprovalPublicationStatus::Revoked)
                        ))
                {
                    return true;
                }
            }
            false
        },
        false,
    );
    if blocked {
        return Err(unreadable(path));
    }
    state_set(path, |state| {
        state.receipts = next;
        state.publications = publications;
        state.observed = true;
    });
    Ok(())
}

struct Loaded {
    document: TallyFile,
    text: Option<String>,
}

fn load_sync(path: &Path) -> BotResult<Loaded> {
    assert_active(path)?;
    let contents = match read_regular_utf8_file(path) {
        Ok(contents) => Some(contents),
        Err(error) => {
            if error.is_not_found()
                && !state_get(path, |state| state.observed, false)
                && std::fs::symlink_metadata(path).is_err_and(|meta| meta.kind() == std::io::ErrorKind::NotFound)
            {
                return Ok(Loaded { document: TallyFile::default(), text: None });
            }
            return Err(unreadable(path));
        }
    };
    let text = contents.unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(&text).ok().and_then(|value| parse_file(&value));
    let Some(document) = parsed else {
        return Err(unreadable(path));
    };
    observe(path, &document)?;
    Ok(Loaded { document, text: Some(text) })
}

fn publish_sync(path: &Path, loaded: &Loaded) -> BotResult<()> {
    assert_active(path)?;
    let value = aiden_json::to_value(&loaded.document.to_value()).map_err(|error| BotError::new(error.to_string()))?;
    let fence = || {
        assert_active(path).map_err(|error| aiden_fs::StoreError::other(error.message()))?;
        let current = load_sync(path).map_err(|error| aiden_fs::StoreError::other(error.message()))?;
        if current.text != loaded.text {
            return Err(aiden_fs::StoreError::other(unreadable(path).message()));
        }
        assert_active(path).map_err(|error| aiden_fs::StoreError::other(error.message()))?;
        Ok(())
    };
    write_json_atomic(
        path,
        &value,
        WriteJson {
            space: None,
            trailing_newline: false,
            write: WriteAtomic {
                mode: Some(0o600),
                mkdir_mode: Some(0o700),
                before_publish: Some(&fence),
                ..WriteAtomic::default()
            },
        },
    )
    .map_err(|error| BotError::new(error.to_string()))?;
    observe(path, &loaded.document)?;
    Ok(())
}

fn publication_cutoff(document: &TallyFile, key: &str) -> i64 {
    let mut cutoff = 0;
    for receipt in &document.decisions {
        if receipt.key == key && receipt.publication == Some(BotApprovalPublicationStatus::Published) {
            cutoff = cutoff.max(receipt.at);
        }
    }
    cutoff
}

fn cached_approvals<'a>(document: &'a TallyFile, key: &str) -> Vec<&'a DecisionReceipt> {
    let Some(history) = document.classes.iter().find(|class| class.key == key) else {
        return Vec::new();
    };
    let by_id: HashMap<&str, &DecisionReceipt> =
        document.decisions.iter().map(|receipt| (receipt.id.as_str(), receipt)).collect();
    history.allowed_decision_ids.iter().filter_map(|id| by_id.get(id.as_str()).copied()).collect()
}

fn current_approvals<'a>(document: &'a TallyFile, key: &str, at: i64) -> Vec<&'a DecisionReceipt> {
    let cutoff = publication_cutoff(document, key);
    cached_approvals(document, key)
        .into_iter()
        .filter(|receipt| {
            receipt.publication != Some(BotApprovalPublicationStatus::Published)
                && receipt.at >= cutoff
                && receipt.at >= at - BOT_APPROVAL_NUDGE_WINDOW_MS
                && receipt.at <= at
        })
        .collect()
}

fn last_receipt_time(document: &TallyFile, key: &str, kind: &str) -> Option<i64> {
    let cutoff = if kind == "deny" { publication_cutoff(document, key) } else { 0 };
    let mut latest: Option<i64> = None;
    for receipt in &document.decisions {
        if receipt.key != key
            || receipt.source != BotApprovalSource::Person
            || receipt.at < cutoff
            || (if kind == "deny" {
                receipt.answer != BotApprovalAnswer::Deny
            } else {
                receipt.result.hint_count.is_none()
            })
        {
            continue;
        }
        latest = Some(latest.map_or(receipt.at, |value| value.max(receipt.at)));
    }
    latest
}

fn recent_denial(document: &TallyFile, key: &str, at: i64) -> bool {
    last_receipt_time(document, key, "deny").is_some_and(|denied_at| denied_at >= at - BOT_APPROVAL_NUDGE_WINDOW_MS)
}

/// `createBotApprovalTallies`: private receipts and bounded approval history.
#[derive(Clone)]
pub struct BotApprovalTallies {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl BotApprovalTallies {
    /// Build a tallies service over a profile directory.
    pub fn new(
        profile_dir: impl Fn() -> PathBuf + Send + Sync + 'static,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    ) -> Self {
        Self { profile_dir: Arc::new(profile_dir), now: now.unwrap_or_else(|| Arc::new(crate::error::now_ms)) }
    }

    fn file_of(&self, bot_id: &str) -> PathBuf {
        bot_session_directory(&(self.profile_dir)(), bot_id).join(BOT_APPROVAL_TALLIES_FILE)
    }

    fn clock(&self) -> BotResult<i64> {
        let at = (self.now)();
        if at < 0 {
            return Err(BotError::new("Invalid Bot approval tally time."));
        }
        Ok(at)
    }

    async fn serialized<T>(&self, path: &Path, operation: impl FnOnce() -> BotResult<T>) -> BotResult<T> {
        let serial = serial_for(path);
        let _guard = serial.lock().await;
        operation()
    }

    /// Record a decision (or replay an exact existing receipt).
    pub async fn record(
        &self,
        bot_id: &str,
        key: BotApprovalTallyKey,
        entry: BotApprovalDecisionEntry,
        context: Option<BotApprovalRecordingContext>,
    ) -> BotResult<BotApprovalTallyResult> {
        let key = key_of(&key)?;
        let decision = entry.decision;
        let valid_decision = decision_fields(&json!({
            "id": decision.id,
            "authorizationFingerprint": decision.authorization_fingerprint,
            "answer": decision.answer.as_str(),
            "source": decision.source.as_str(),
        }))
        .is_some();
        if !valid_decision || entry.decided_at.is_some_and(|at| at < 0) {
            return Err(BotError::new("Invalid Bot approval decision."));
        }
        let context = context.unwrap_or_default();
        let origin = context.origin.unwrap_or(BotApprovalOrigin::Live);
        let hint_eligible = context.hint_eligible.unwrap_or(true);
        if context.hint.as_ref().is_some_and(|hint| {
            safe_publication_display(&json!(hint.label)).is_none()
                || safe_publication_display(&json!(hint.choice)).is_none()
                || hint.place.as_ref().is_some_and(|place| safe_publication_display(&json!(place)).is_none())
        }) {
            return Err(BotError::new("Invalid Bot approval recording context."));
        }
        if let Some(publication_context) = &entry.publication_context {
            let valid = valid_publication_context(&context_to_value(publication_context)).is_some()
                && decision.source == BotApprovalSource::Person
                && decision.answer == BotApprovalAnswer::AllowAlways
                && publication_target(&key).is_some();
            if !valid {
                return Err(BotError::new("Invalid Bot approval publication context."));
            }
        }
        let captured = decision.clone();
        let offered = entry.offered;
        let decided_at = entry.decided_at;
        let publication_context = entry.publication_context.clone();
        let file = self.file_of(bot_id);
        self.serialized(&file, || {
            let loaded = load_sync(&file)?;
            let mut document = loaded.document.clone();
            if let Some(existing) = document.decisions.iter().find(|receipt| receipt.id == captured.id) {
                let offered_matches =
                    context.replay_offer == Some(BotApprovalReplayOffer::Stored) || existing.offered == offered;
                let publication_matches = publication_context.as_ref().is_none_or(|context| {
                    publication_context_identity(Some(context))
                        == publication_context_identity(existing.publication_context.as_ref())
                });
                if existing.authorization_fingerprint != captured.authorization_fingerprint
                    || existing.key != key
                    || existing.answer != captured.answer
                    || existing.source != captured.source
                    || !offered_matches
                    || decided_at.is_some_and(|at| existing.at != at)
                    || !publication_matches
                {
                    return Err(BotError::new("Bot approval decision changed its immutable identity."));
                }
                return Ok(existing.result.clone());
            }
            let observed_at = self.clock()?;
            let at = decided_at.unwrap_or(observed_at);
            let cutoff = publication_cutoff(&document, &key);
            let allowed = current_approvals(&document, &key, observed_at);
            let denied = recent_denial(&document, &key, observed_at);
            let hinted_at = last_receipt_time(&document, &key, "hint");
            let mut result = BotApprovalTallyResult {
                counted: captured.source == BotApprovalSource::Person,
                hint_count: None,
                hint: None,
            };
            let pending_publication =
                captured.source == BotApprovalSource::Person && captured.answer == BotApprovalAnswer::AllowAlways;
            let mut receipt = DecisionReceipt {
                id: captured.id.clone(),
                authorization_fingerprint: captured.authorization_fingerprint.clone(),
                answer: captured.answer,
                source: captured.source,
                key: key.clone(),
                offered,
                at,
                result: result.clone(),
                publication: pending_publication.then_some(BotApprovalPublicationStatus::Pending),
                publication_context: publication_context.clone(),
            };
            if captured.source == BotApprovalSource::Person {
                if captured.answer == BotApprovalAnswer::Allow
                    && offered
                    && origin == BotApprovalOrigin::Live
                    && hint_eligible
                    && at <= observed_at
                    && at >= observed_at - BOT_APPROVAL_NUDGE_WINDOW_MS
                    && allowed.len() as u32 >= BOT_APPROVAL_NUDGE_THRESHOLD
                    && !denied
                    && hinted_at.is_none_or(|hinted| at - hinted >= BOT_APPROVAL_HINT_COOLDOWN_MS)
                {
                    result.hint_count = Some(allowed.len() as u32 + 1);
                    if let Some(hint_context) = &context.hint {
                        result.hint =
                            Some(bot_approval_nudge_hint(hint_context, result.hint_count.unwrap_or_default()));
                    }
                }
                let denied_at = if captured.answer == BotApprovalAnswer::Deny && at >= cutoff {
                    Some(last_receipt_time(&document, &key, "deny").map_or(at, |last| last.max(at)))
                } else {
                    last_receipt_time(&document, &key, "deny")
                };
                receipt.result = result.clone();
                let mut allowed_receipts: Vec<DecisionReceipt> = allowed.into_iter().cloned().collect();
                if captured.answer != BotApprovalAnswer::Deny
                    && at >= cutoff
                    && at >= observed_at - BOT_APPROVAL_NUDGE_WINDOW_MS
                    && at <= observed_at
                {
                    allowed_receipts.push(receipt.clone());
                }
                allowed_receipts.sort_by_key(|receipt| receipt.at);
                if allowed_receipts.len() > 20 {
                    let start = allowed_receipts.len() - 20;
                    allowed_receipts.drain(..start);
                }
                let history = ClassHistory {
                    key: key.clone(),
                    allowed: allowed_receipts.iter().map(|receipt| receipt.at).collect(),
                    allowed_decision_ids: allowed_receipts.iter().map(|receipt| receipt.id.clone()).collect(),
                    denied_at,
                    hinted_at: if result.hint_count.is_some() { Some(at) } else { hinted_at },
                };
                document.classes.retain(|class| class.key != key);
                document.classes.push(history);
                if document.classes.len() > 100 {
                    let start = document.classes.len() - 100;
                    document.classes.drain(..start);
                }
            }
            document.decisions.push(receipt);
            publish_sync(&file, &Loaded { document, text: loaded.text })?;
            Ok(result)
        })
        .await
    }

    /// Complete a pending Always publication (first terminal result wins).
    pub async fn complete_publication(
        &self,
        bot_id: &str,
        decision_id: &str,
        authorization_fingerprint: &str,
        status: BotApprovalPublicationStatus,
    ) -> BotResult<()> {
        if text(&json!(decision_id), 256).is_none()
            || text(&json!(authorization_fingerprint), 512).is_none()
            || !matches!(status, BotApprovalPublicationStatus::Published | BotApprovalPublicationStatus::Revoked)
        {
            return Err(BotError::new("Invalid Bot approval publication decision."));
        }
        let file = self.file_of(bot_id);
        self.serialized(&file, || {
            let loaded = load_sync(&file)?;
            let mut document = loaded.document.clone();
            let Some(index) = document.decisions.iter().position(|receipt| receipt.id == decision_id) else {
                return Err(BotError::new("Unknown or changed Bot approval publication decision."));
            };
            let receipt = document.decisions[index].clone();
            if receipt.authorization_fingerprint != authorization_fingerprint
                || receipt.source != BotApprovalSource::Person
                || receipt.answer != BotApprovalAnswer::AllowAlways
                || receipt.publication.is_none()
            {
                return Err(BotError::new("Unknown or changed Bot approval publication decision."));
            }
            if receipt.publication != Some(BotApprovalPublicationStatus::Pending) {
                return Ok(());
            }
            document.decisions[index].publication = Some(status);
            if status == BotApprovalPublicationStatus::Published {
                let cutoff = publication_cutoff(&document, &receipt.key);
                let remaining: Vec<DecisionReceipt> = cached_approvals(&document, &receipt.key)
                    .into_iter()
                    .filter(|event| {
                        event.publication != Some(BotApprovalPublicationStatus::Published) && event.at >= cutoff
                    })
                    .cloned()
                    .collect();
                if let Some(history) = document.classes.iter_mut().find(|class| class.key == receipt.key) {
                    history.allowed = remaining.iter().map(|event| event.at).collect();
                    history.allowed_decision_ids = remaining.iter().map(|event| event.id.clone()).collect();
                    if history.denied_at.is_some_and(|denied_at| denied_at < cutoff) {
                        history.denied_at = None;
                    }
                }
            }
            publish_sync(&file, &Loaded { document, text: loaded.text })
        })
        .await
    }

    /// Read a recorded decision.
    pub async fn decision(
        &self,
        bot_id: &str,
        id: &str,
        authorization_fingerprint: &str,
    ) -> BotResult<Option<BotApprovalDecision>> {
        if text(&json!(id), 256).is_none() || text(&json!(authorization_fingerprint), 512).is_none() {
            return Err(BotError::new("Invalid Bot approval decision identity."));
        }
        let file = self.file_of(bot_id);
        self.serialized(&file, || {
            let loaded = load_sync(&file)?;
            Ok(loaded
                .document
                .decisions
                .iter()
                .find(|receipt| receipt.id == id && receipt.authorization_fingerprint == authorization_fingerprint)
                .map(DecisionReceipt::decision))
        })
        .await
    }

    /// Read a decision's publication record.
    pub async fn publication(
        &self,
        bot_id: &str,
        id: &str,
        authorization_fingerprint: &str,
    ) -> BotResult<Option<BotApprovalPublicationRecord>> {
        if text(&json!(id), 256).is_none() || text(&json!(authorization_fingerprint), 512).is_none() {
            return Err(BotError::new("Invalid Bot approval decision identity."));
        }
        let file = self.file_of(bot_id);
        self.serialized(&file, || {
            let loaded = load_sync(&file)?;
            Ok(loaded
                .document
                .decisions
                .iter()
                .find(|receipt| receipt.id == id && receipt.authorization_fingerprint == authorization_fingerprint)
                .and_then(publication_record))
        })
        .await
    }

    /// Pending publication records for one Bot.
    pub async fn pending_publications(&self, bot_id: &str) -> BotResult<Vec<BotApprovalPublicationRecord>> {
        let file = self.file_of(bot_id);
        self.serialized(&file, || {
            let loaded = load_sync(&file)?;
            Ok(loaded
                .document
                .decisions
                .iter()
                .filter(|receipt| receipt.publication == Some(BotApprovalPublicationStatus::Pending))
                .filter_map(publication_record)
                .collect())
        })
        .await
    }

    /// Whether the repeat nudge is offered for this class, and its count.
    pub async fn nudge(&self, bot_id: &str, key: BotApprovalTallyKey) -> BotResult<Option<u32>> {
        let key = key_of(&key)?;
        let file = self.file_of(bot_id);
        self.serialized(&file, || {
            let loaded = load_sync(&file)?;
            let at = self.clock()?;
            let count = current_approvals(&loaded.document, &key, at).len() as u32;
            Ok((count >= BOT_APPROVAL_NUDGE_THRESHOLD && !recent_denial(&loaded.document, &key, at)).then_some(count))
        })
        .await
    }

    /// Forget one class's cached history while keeping receipts and cooldowns.
    pub async fn forget(&self, bot_id: &str, key: BotApprovalTallyKey) -> BotResult<()> {
        let key = key_of(&key)?;
        let file = self.file_of(bot_id);
        self.serialized(&file, || {
            let loaded = load_sync(&file)?;
            let mut document = loaded.document.clone();
            let before = document.classes.len();
            document.classes.retain(|class| class.key != key);
            if before != document.classes.len() {
                publish_sync(&file, &Loaded { document, text: loaded.text })?;
            }
            Ok(())
        })
        .await
    }

    /// Forget a deleted Bot, fencing in-flight writers immediately.
    pub fn forget_bot(&self, bot_id: &str) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> {
        let file = self.file_of(bot_id);
        state_set(&file, |state| state.forgotten = true);
        Box::pin(async move {
            let serial = serial_for(&file);
            let _guard = serial.lock().await;
            if let Err(error) = std::fs::remove_file(&file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(BotError::new(error.to_string()));
            }
            let directory = file.parent().map(Path::to_path_buf);
            if let Some(directory) = &directory
                && let Err(error) = aiden_fs::sync_directory(directory)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(BotError::new(error.to_string()));
            }
            state_set(&file, |state| {
                state.receipts.clear();
                state.publications.clear();
            });
            if let Some(directory) = directory
                && let Err(error) = std::fs::remove_dir(&directory)
                && !matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::DirectoryNotEmpty
                        | std::io::ErrorKind::AlreadyExists
                )
            {
                return Err(BotError::new(error.to_string()));
            }
            Ok(())
        })
    }
}

/// `createBotApprovalTallies({ profileDir, now })`.
pub fn create_bot_approval_tallies(
    profile_dir: impl Fn() -> PathBuf + Send + Sync + 'static,
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
) -> BotApprovalTallies {
    BotApprovalTallies::new(profile_dir, now)
}
