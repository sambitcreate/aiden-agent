//! The per-Bot delivery log: `main/services/bot-delivery/log.ts`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_fs::StoreError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::issues::store::{bot_id_from_directory_name, bot_session_directory};
use crate::json_file::write_private_json_fenced;

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = (getrandom::fill(&mut b)).ok();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// `BOT_DELIVERIES_FILE`.
pub const BOT_DELIVERIES_FILE: &str = "deliveries.json";
/// `BOT_DELIVERIES_MAX`.
pub const BOT_DELIVERIES_MAX: usize = 200;
/// `BOT_DELIVERIES_DUE_MAX`.
pub const BOT_DELIVERIES_DUE_MAX: usize = 100;
/// Maximum peer roots on one stored delivery row.
const BOT_DELIVERY_PEER_ROOTS_MAX: usize = 200;

/// Error returned when 200 owed peer deliveries fill the log (`BotDeliveryHistoryFullError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Pending peer deliveries fill this Bot’s delivery history. No owed result was discarded.")]
pub struct BotDeliveryHistoryFullError;

/// Error returned by `BotDeliveryLog` operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotDeliveryLogError {
    /// Owed peer rows fill the 200-row capacity.
    #[error(transparent)]
    HistoryFull(#[from] BotDeliveryHistoryFullError),
    /// Publication fence or I/O failure.
    #[error("{0}")]
    Other(String),
}

/// Host-only publication fence (`publication?: { incarnation?: string; assertCurrent(): Promise<void> }`).
pub trait BotDeliveryPublication: Send + Sync {
    /// Optional incarnation tag.
    fn incarnation(&self) -> Option<&str> {
        None
    }
    /// Assert that the original Bot/root identity is still current.
    fn assert_current(&self) -> Result<(), String>;
}

/// Closure-backed publication fence.
pub struct FnPublication {
    incarnation: Option<String>,
    check: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

impl FnPublication {
    /// Create a closure-backed publication fence.
    pub fn new(incarnation: Option<String>, check: impl Fn() -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self { incarnation, check: Arc::new(check) }
    }
}

impl BotDeliveryPublication for FnPublication {
    fn incarnation(&self) -> Option<&str> {
        self.incarnation.as_deref()
    }
    fn assert_current(&self) -> Result<(), String> {
        (self.check)()
    }
}

/// The two live channels a row has to clear (`BotDeliveryChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotDeliveryChannel {
    /// Mac notification banner.
    Mac,
    /// Telegram message.
    Telegram,
}

/// `BotDeliveryClass`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotDeliveryClass {
    /// Bot message.
    #[default]
    BotMessage,
    /// Routine result.
    RoutineResult,
    /// Peer result.
    PeerResult,
    /// Issue.
    Issue,
    /// Proposal.
    Proposal,
    /// Digest.
    Digest,
}

impl BotDeliveryClass {
    /// The TS string value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BotMessage => "bot_message",
            Self::RoutineResult => "routine_result",
            Self::PeerResult => "peer_result",
            Self::Issue => "issue",
            Self::Proposal => "proposal",
            Self::Digest => "digest",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "bot_message" => Self::BotMessage,
            "routine_result" => Self::RoutineResult,
            "peer_result" => Self::PeerResult,
            "issue" => Self::Issue,
            "proposal" => Self::Proposal,
            "digest" => Self::Digest,
            _ => return None,
        })
    }
}

/// The stored delivery row (`BotDeliveryRow`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDeliveryRow {
    /// Row id.
    pub id: String,
    /// Bot id.
    pub bot_id: String,
    /// Delivery class.
    pub class: BotDeliveryClass,
    /// Persisted phone audience gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_capability: Option<String>,
    /// Stable dedupe key.
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Routine id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// Request id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Display status.
    pub status: String,
    /// Created time.
    pub created_at: i64,
    /// Earliest visible time.
    pub deliver_after: i64,
    /// When a held row was released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<i64>,
    /// Kept for the record, never delivered.
    #[serde(default, skip_serializing_if = "is_false")]
    pub suppressed: bool,
    /// Mac banner sent time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_sent_at: Option<i64>,
    /// Telegram sent time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_sent_at: Option<i64>,
    /// Sent time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<i64>,
    /// Digest group key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by: Option<String>,
    /// Quiet record.
    #[serde(default, skip_serializing_if = "is_false")]
    pub quiet: bool,
    /// Peer roots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_root_ids: Option<Vec<String>>,
    /// Peer settled time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_settled_at: Option<i64>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `deliveryVisibleAt`: when a row became visible to the phone feed.
pub fn delivery_visible_at(row: &BotDeliveryRow) -> Option<i64> {
    if let Some(released) = row.released_at {
        return Some(released);
    }
    if row.deliver_after <= row.created_at
        || row.mac_sent_at.is_some()
        || row.telegram_sent_at.is_some()
        || row.sent_at.is_some()
    {
        return Some(row.deliver_after);
    }
    None
}

/// Input to `BotDeliveryLog::append`.
#[derive(Debug, Clone, Default)]
pub struct BotDeliveryAppendInput {
    /// Row fields (id is generated on insert).
    pub row: BotDeliveryRow,
    /// When true, `created_at` and `deliver_after` are stamped with `now()` inside the serialized write.
    pub stamp_now: bool,
}

/// Facts passed to `settle_peer_references`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotDeliveryPeerSettlementFacts {
    /// Roots where every referencing row is complete.
    pub settled: Vec<String>,
    /// Roots still referenced by at least one incomplete row.
    pub pending: Vec<String>,
}

fn valid_peer_root_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b':'))
}

/// One stored row, or `None` when it is not the current shape. An unusable optional id, flag or
/// release time reads as absent; an unusable sent or settled time refuses the row.
fn parse_row(mut val: Value, expected_bot_id: &str) -> Option<BotDeliveryRow> {
    let fields = val.as_object_mut()?;
    for key in ["routineId", "requestId", "coveredBy"] {
        let usable =
            |value: &Value| value.as_str().is_some_and(|text| !text.is_empty() && text.encode_utf16().count() <= 160);
        if fields.get(key).is_some_and(|value| !usable(value)) {
            fields.remove(key);
        }
    }
    for key in ["suppressed", "quiet"] {
        if fields.get(key).is_some_and(|value| value != &Value::Bool(true)) {
            fields.remove(key);
        }
    }
    let timestamp = |value: &Value| value.as_i64().is_some_and(|at| at >= 0);
    if fields.get("releasedAt").is_some_and(|value| !timestamp(value)) {
        fields.remove("releasedAt");
    }
    for key in ["macSentAt", "telegramSentAt", "sentAt", "peerSettledAt"] {
        if fields.get(key).is_some_and(|value| !timestamp(value)) {
            return None;
        }
    }
    if ["requiredCapability", "peerRootIds"].iter().any(|key| fields.get(*key).is_some_and(Value::is_null)) {
        return None;
    }
    let row: BotDeliveryRow = serde_json::from_value(val).ok()?;
    if row.bot_id != expected_bot_id
        || row.id.is_empty()
        || row.id.encode_utf16().count() > 160
        || row.dedupe_key.is_empty()
        || row.dedupe_key.encode_utf16().count() > 400
        || row.title.is_empty()
        || row.title.encode_utf16().count() > 200
        || !matches!(row.status.as_str(), "succeeded" | "failed" | "info")
        || row.created_at < 0
        || row.deliver_after < 0
    {
        return None;
    }
    if let Some(ref cap) = row.required_capability
        && (cap != "bot:access-requests" || row.class != BotDeliveryClass::Issue)
    {
        return None;
    }
    if let Some(ref roots) = row.peer_root_ids
        && (roots.len() > BOT_DELIVERY_PEER_ROOTS_MAX || roots.iter().any(|r| !valid_peer_root_id(r)))
    {
        return None;
    }
    Some(row)
}

fn parse_file(text: &str, bot_id: &str) -> Vec<BotDeliveryRow> {
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    arr.into_iter().filter_map(|v| parse_row(v, bot_id)).take(BOT_DELIVERIES_MAX).collect()
}

fn row_roots(row: &BotDeliveryRow) -> Vec<String> {
    if let Some(ref ids) = row.peer_root_ids {
        ids.clone()
    } else if row.class == BotDeliveryClass::PeerResult
        && let Some(ref rid) = row.request_id
    {
        vec![rid.clone()]
    } else {
        Vec::new()
    }
}

fn is_protected_peer_row(candidate: &BotDeliveryRow) -> bool {
    let has_peer = candidate.class == BotDeliveryClass::PeerResult
        || candidate.peer_root_ids.as_ref().is_some_and(|v| !v.is_empty());
    if !has_peer {
        return false;
    }
    candidate.peer_settled_at.is_none() || (candidate.sent_at.is_none() && !candidate.suppressed && !candidate.quiet)
}

/// Per-Bot durable delivery log (`createBotDeliveryLog`).
#[derive(Clone)]
pub struct BotDeliveryLog {
    inner: Arc<LogInner>,
}

struct LogInner {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    forgotten: Mutex<HashSet<String>>,
}

impl BotDeliveryLog {
    /// Create a new durable delivery log.
    pub fn new(profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            inner: Arc::new(LogInner {
                profile_dir,
                now,
                locks: Mutex::new(HashMap::new()),
                forgotten: Mutex::new(HashSet::new()),
            }),
        }
    }

    fn bot_lock(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.inner.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, BotDeliveryLogError> {
        bot_session_directory(&(self.inner.profile_dir)(), bot_id)
            .map(|d| d.join(BOT_DELIVERIES_FILE))
            .map_err(BotDeliveryLogError::Other)
    }

    fn load_unlocked(&self, bot_id: &str) -> Result<Vec<BotDeliveryRow>, BotDeliveryLogError> {
        let path = self.file_of(bot_id)?;
        match fs::read_to_string(&path) {
            Ok(text) => Ok(parse_file(&text, bot_id)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(BotDeliveryLogError::Other(e.to_string())),
        }
    }

    fn save_unlocked(
        &self,
        bot_id: &str,
        rows: &[BotDeliveryRow],
        publication: Option<&dyn BotDeliveryPublication>,
    ) -> Result<(), BotDeliveryLogError> {
        let fenced = RefCell::new(None);
        let fence = || match publication.map_or(Ok(()), BotDeliveryPublication::assert_current) {
            Ok(()) => Ok(()),
            Err(error) => {
                fenced.replace(Some(error));
                Err(StoreError::NotCurrent)
            }
        };
        let written = match publication.map_or(Ok(()), BotDeliveryPublication::assert_current) {
            Ok(()) => write_private_json_fenced(&self.file_of(bot_id)?, &rows, Some(&fence)),
            Err(error) => Err(error),
        };
        written.map_err(|error| BotDeliveryLogError::Other(fenced.take().unwrap_or(error)))
    }

    /// Append a row deduped by `(bot_id, dedupe_key)`.
    pub fn append(
        &self,
        input: BotDeliveryAppendInput,
        publication: Option<&dyn BotDeliveryPublication>,
    ) -> Result<(BotDeliveryRow, bool), BotDeliveryLogError> {
        let bot_id = input.row.bot_id.clone();
        let lock = self.bot_lock(&bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pub_fence) = publication {
            pub_fence.assert_current().map_err(BotDeliveryLogError::Other)?;
        }
        if self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(&bot_id) {
            let mut row = input.row;
            row.id = "forgotten".to_owned();
            row.sent_at = Some((self.inner.now)());
            return Ok((row, false));
        }
        let rows = self.load_unlocked(&bot_id)?;
        if let Some(existing) = rows.iter().find(|r| r.dedupe_key == input.row.dedupe_key) {
            return Ok((existing.clone(), false));
        }
        let mut row = input.row;
        row.id = random_uuid_v4();
        if input.stamp_now {
            let now = (self.inner.now)();
            row.created_at = now;
            row.deliver_after = now;
        }
        let mut next = Vec::with_capacity(rows.len() + 1);
        next.push(row.clone());
        next.extend(rows);
        while next.len() > BOT_DELIVERIES_MAX {
            let mut idx = next.len() - 1;
            while idx > 0 {
                if !is_protected_peer_row(&next[idx]) {
                    break;
                }
                idx -= 1;
            }
            if idx < 1 {
                return Err(BotDeliveryLogError::HistoryFull(BotDeliveryHistoryFullError));
            }
            next.remove(idx);
        }
        self.save_unlocked(&bot_id, &next, publication)?;
        Ok((row, true))
    }

    /// Find a row by `(bot_id, dedupe_key)`.
    pub fn find(&self, bot_id: &str, dedupe_key: &str) -> Result<Option<BotDeliveryRow>, BotDeliveryLogError> {
        Ok(self.load_unlocked(bot_id)?.into_iter().find(|r| r.dedupe_key == dedupe_key))
    }

    /// List all retained rows for `bot_id`, newest first.
    pub fn list(&self, bot_id: &str) -> Result<Vec<BotDeliveryRow>, BotDeliveryLogError> {
        self.load_unlocked(bot_id)
    }

    /// List all Bot ids that have a directory under `<profile>/bots/`.
    pub fn bot_ids(&self) -> Result<Vec<String>, BotDeliveryLogError> {
        let root = (self.inner.profile_dir)().join("bots");
        let entries = match fs::read_dir(&root) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(BotDeliveryLogError::Other(e.to_string())),
        };
        let mut ids = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else { continue };
            if name_str.starts_with('.') {
                continue;
            }
            if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            if let Some(bot_id) = bot_id_from_directory_name(name_str) {
                ids.push(bot_id);
            }
        }
        Ok(ids)
    }

    /// Rows due at `at`, newest first, at most 100 (`since` is exclusive).
    pub fn due(&self, since: Option<i64>, at: i64) -> Result<Vec<BotDeliveryRow>, BotDeliveryLogError> {
        let mut due = Vec::new();
        for bot_id in self.bot_ids()? {
            let lock = self.bot_lock(&bot_id);
            let rows = {
                let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                self.load_unlocked(&bot_id)?
            };
            for row in rows {
                if row.suppressed {
                    continue;
                }
                let Some(visible_at) = delivery_visible_at(&row) else { continue };
                if visible_at > at {
                    continue;
                }
                if let Some(s) = since
                    && visible_at <= s
                {
                    continue;
                }
                due.push(row);
            }
        }
        due.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
        due.truncate(BOT_DELIVERIES_DUE_MAX);
        Ok(due)
    }

    /// Release held rows or mark them suppressed.
    pub fn release_held(
        &self,
        bot_id: &str,
        ids: &[String],
        at: i64,
        suppressed: &HashSet<String>,
        publication: Option<&dyn BotDeliveryPublication>,
    ) -> Result<(), BotDeliveryLogError> {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Ok(());
        }
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut rows = self.load_unlocked(bot_id)?;
        let released_at = at.max((self.inner.now)());
        for row in &mut rows {
            if wanted.contains(row.id.as_str()) && delivery_visible_at(row).is_none() {
                row.released_at = Some(released_at);
                if suppressed.contains(&row.id) {
                    row.suppressed = true;
                }
            }
        }
        self.save_unlocked(bot_id, &rows, publication)
    }

    /// Record one channel's success; first timestamp sticks.
    pub fn mark_channel(
        &self,
        bot_id: &str,
        id: &str,
        channel: BotDeliveryChannel,
        at: i64,
        publication: Option<&dyn BotDeliveryPublication>,
    ) -> Result<(), BotDeliveryLogError> {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Ok(());
        }
        let mut rows = self.load_unlocked(bot_id)?;
        let Some(row) = rows.iter_mut().find(|r| r.id == id) else { return Ok(()) };
        match channel {
            BotDeliveryChannel::Mac => {
                if row.mac_sent_at.is_some() {
                    return Ok(());
                }
                row.mac_sent_at = Some(at);
            }
            BotDeliveryChannel::Telegram => {
                if row.telegram_sent_at.is_some() {
                    return Ok(());
                }
                row.telegram_sent_at = Some(at);
            }
        }
        self.save_unlocked(bot_id, &rows, publication)
    }

    /// Record that every channel went out; keeps first timestamp.
    pub fn mark_sent(
        &self,
        bot_id: &str,
        id: &str,
        at: i64,
        publication: Option<&dyn BotDeliveryPublication>,
    ) -> Result<(), BotDeliveryLogError> {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Ok(());
        }
        let mut rows = self.load_unlocked(bot_id)?;
        let Some(row) = rows.iter_mut().find(|r| r.id == id) else { return Ok(()) };
        if row.sent_at.is_some() || row.mac_sent_at.is_none() || row.telegram_sent_at.is_none() {
            return Ok(());
        }
        row.sent_at = Some(at);
        self.save_unlocked(bot_id, &rows, publication)
    }

    /// Tie additional peer roots to an incomplete note row.
    pub fn add_peer_roots(
        &self,
        bot_id: &str,
        id: &str,
        roots: &[String],
        publication: Option<&dyn BotDeliveryPublication>,
    ) -> Result<(), BotDeliveryLogError> {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Ok(());
        }
        let mut rows = self.load_unlocked(bot_id)?;
        let Some(row) = rows.iter_mut().find(|r| r.id == id) else { return Ok(()) };
        if row.sent_at.is_some() {
            return Ok(());
        }
        let known = row.peer_root_ids.clone().unwrap_or_default();
        let mut merged = known.clone();
        for r in roots {
            if !merged.contains(r) {
                merged.push(r.clone());
            }
        }
        if merged.len() == known.len() {
            return Ok(());
        }
        if merged.len() > BOT_DELIVERY_PEER_ROOTS_MAX {
            return Err(BotDeliveryLogError::HistoryFull(BotDeliveryHistoryFullError));
        }
        row.peer_root_ids = Some(merged);
        self.save_unlocked(bot_id, &rows, publication)
    }

    /// Settle peer references for `id` atomically across all rows referencing those roots.
    pub fn settle_peer_references<F>(
        &self,
        bot_id: &str,
        id: &str,
        apply: F,
        at: i64,
    ) -> Result<(), BotDeliveryLogError>
    where
        F: FnOnce(BotDeliveryPeerSettlementFacts) -> Result<(), String>,
    {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Ok(());
        }
        let mut rows = self.load_unlocked(bot_id)?;
        let Some(target) = rows.iter().find(|r| r.id == id) else { return Ok(()) };
        if target.peer_settled_at.is_some() {
            return Ok(());
        }
        let target_roots = row_roots(target);
        if target_roots.is_empty() {
            return Ok(());
        }
        let is_complete = |row: &BotDeliveryRow, all: &[BotDeliveryRow]| -> bool {
            row.peer_settled_at.is_some()
                || row.quiet
                || row.suppressed
                || (row.sent_at.is_some()
                    && match row.covered_by.as_deref() {
                        None => true,
                        Some(cov) => all.iter().any(|d| d.dedupe_key == cov && d.sent_at.is_some()),
                    })
        };
        let mut settled = Vec::new();
        let mut pending = Vec::new();
        for root in &target_roots {
            let all_done = rows.iter().filter(|r| row_roots(r).contains(root)).all(|r| is_complete(r, &rows));
            if all_done {
                settled.push(root.clone());
            } else {
                pending.push(root.clone());
            }
        }
        apply(BotDeliveryPeerSettlementFacts { settled: settled.clone(), pending })
            .map_err(BotDeliveryLogError::Other)?;
        let eligible: HashSet<String> = settled.into_iter().collect();
        let snapshot = rows.clone();
        let mut changed = false;
        for row in &mut rows {
            let refs = row_roots(row);
            if row.peer_settled_at.is_none()
                && !refs.is_empty()
                && refs.iter().all(|r| eligible.contains(r))
                && is_complete(row, &snapshot)
            {
                row.peer_settled_at = Some(at);
                changed = true;
            }
        }
        if changed {
            self.save_unlocked(bot_id, &rows, None)?;
        }
        Ok(())
    }

    /// Mark rows as covered by a digest.
    pub fn mark_covered(
        &self,
        bot_id: &str,
        ids: &[String],
        digest_key: &str,
        at: i64,
        publication: Option<&dyn BotDeliveryPublication>,
    ) -> Result<(), BotDeliveryLogError> {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Ok(());
        }
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut rows = self.load_unlocked(bot_id)?;
        for row in &mut rows {
            if wanted.contains(row.id.as_str()) {
                if row.mac_sent_at.is_none() {
                    row.mac_sent_at = Some(at);
                }
                if row.telegram_sent_at.is_none() {
                    row.telegram_sent_at = Some(at);
                }
                if row.sent_at.is_none() {
                    row.sent_at = Some(at);
                }
                row.covered_by = Some(digest_key.to_owned());
            }
        }
        self.save_unlocked(bot_id, &rows, publication)
    }

    /// Forget a deleted Bot so in-flight deliveries write nothing.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), BotDeliveryLogError> {
        self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned());
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.file_of(bot_id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(BotDeliveryLogError::Other(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stored(extra: Value) -> Value {
        let mut row = json!({
            "id": "row-1", "botId": "bot-1", "class": "routine_result", "dedupeKey": "key", "title": "Title",
            "body": "", "status": "succeeded", "createdAt": 1, "deliverAfter": 1,
        });
        for (key, value) in extra.as_object().unwrap() {
            row[key] = value.clone();
        }
        row
    }

    #[test]
    fn an_unusable_optional_field_never_costs_the_row() {
        let row = parse_row(
            stored(json!({
                "routineId": "r".repeat(161), "requestId": 7, "coveredBy": "", "releasedAt": -1,
                "suppressed": "yes", "quiet": null,
            })),
            "bot-1",
        )
        .unwrap();
        assert_eq!((row.routine_id, row.request_id, row.covered_by, row.released_at), (None, None, None, None));
        assert!(!row.suppressed && !row.quiet);
        assert_eq!(
            parse_row(stored(json!({ "routineId": "r".repeat(160) })), "bot-1").unwrap().routine_id,
            Some("r".repeat(160))
        );
    }

    #[test]
    fn an_unusable_sent_time_refuses_the_row() {
        for key in ["macSentAt", "telegramSentAt", "sentAt", "peerSettledAt"] {
            for value in [json!(-1), json!(null), json!("1")] {
                assert!(parse_row(stored(json!({ key: value })), "bot-1").is_none(), "{key}");
            }
        }
    }
}
