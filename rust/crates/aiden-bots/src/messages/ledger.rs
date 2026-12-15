//! Durable Bot message ledger: `main/services/bot-messages/ledger.ts`.
//!
//! One JSON book per profile (`bots/bot-messages.json`) holds bounded display/outbox rows,
//! immutable replay receipts, quota counters, and deletion tombstones. Transactions on one file
//! are serialized across adapters, every write is validated and atomic (0600 files, 0700
//! directories), and deletion fences survive damaged bookkeeping through purge markers in
//! `.bot-messages.json.pending-purges`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use aiden_fs::{WriteAtomic, read_regular_utf8_file, write_file_atomic};
use aiden_json::Value;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::shared::{BOT_MESSAGE_LIMITS, BotMessageOutcome, BotMessageStatusEntryData, BotMessageStatusOutcome};

/// The default unavailability message (`BotMessageLedgerUnavailable`).
pub const BOT_MESSAGE_LEDGER_UNAVAILABLE_MESSAGE: &str =
    "Bot message bookkeeping is unavailable. Restore or repair bots/bot-messages.json before sending again.";

/// `BotMessageDeliveryStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageDeliveryStatus {
    /// Waiting for its answer or settlement.
    Delivered,
    /// Settled with an answer.
    Answered,
    /// Settled without an answer.
    Failed,
    /// Passed its deadline.
    Expired,
}

/// `BotMessageEffect["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageEffectKind {
    /// Sends the message to the target Bot.
    Target,
    /// Sends a reply back to the asking Bot.
    Reply,
    /// Writes a transcript status entry.
    Notice,
    /// Delivers a notification through the funnel.
    Notification,
}

/// `BotMessageEffect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageEffect {
    /// Stable effect id.
    pub id: String,
    /// What the effect does.
    pub kind: BotMessageEffectKind,
    /// The Bot the effect belongs to.
    pub bot_id: String,
    /// Request id of a target or reply send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Message or reply text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Status row data for notices and notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<BotMessageStatusEntryData>,
    /// Submission id once a send was accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// When the effect was published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at: Option<i64>,
}

/// One approval wait recorded on a delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageWaiting {
    /// The approval wait id.
    pub wait_id: String,
    /// The approval summary.
    pub summary: String,
    /// When the wait was announced.
    pub at: i64,
}

/// `parentFallbackOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageParentFallbackOutcome {
    /// The parent turn failed.
    Failed,
    /// The parent turn expired.
    Expired,
}

/// `BotMessageDelivery`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageDelivery {
    /// Delivery id.
    pub id: String,
    /// Sending Bot.
    pub from_bot_id: String,
    /// Receiving Bot.
    pub to_bot_id: String,
    /// 1 for an origin message, 2 for a nested message.
    pub hop: u8,
    /// The message this delivery continues, when nested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_delivery_id: Option<String>,
    /// The nested delivery this one started, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_delivery_id: Option<String>,
    /// The request id that delivers the message.
    pub target_request_id: String,
    /// Submission id of the target turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// When the delivery was reserved.
    pub created_at: i64,
    /// When the delivery expires.
    pub deadline: i64,
    /// When the delivery settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<i64>,
    /// Delivery status.
    pub status: BotMessageDeliveryStatus,
    /// Delivery outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<BotMessageOutcome>,
    /// Message text.
    pub message: String,
    /// Sending Bot's name.
    pub from_name: String,
    /// Receiving Bot's name.
    pub to_name: String,
    /// Saved answer waiting for a paused parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_answer: Option<String>,
    /// Settled outcome of the nested child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_outcome: Option<BotMessageStatusOutcome>,
    /// Ancestor settlement recovered from a child fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_fallback_outcome: Option<BotMessageParentFallbackOutcome>,
    /// Whether the single child reservation was taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_reserved: Option<bool>,
    /// The target as the sender wrote it, for replay identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_target: Option<String>,
    /// The durable tool task the delivery belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Approval waits announced for this delivery.
    pub waiting: Vec<BotMessageWaiting>,
    /// Outbox effects.
    pub effects: Vec<BotMessageEffect>,
}

impl BotMessageDelivery {
    /// `unfinished(row)`: still waiting for its answer.
    pub fn is_unfinished(&self) -> bool {
        self.status == BotMessageDeliveryStatus::Delivered
    }

    /// `terminal(row)`: settled.
    pub fn is_terminal(&self) -> bool {
        self.status != BotMessageDeliveryStatus::Delivered
    }

    /// `pending(row)`: not terminal, or with an unacknowledged effect.
    pub fn is_pending(&self) -> bool {
        !self.is_terminal() || self.effects.iter().any(|effect| effect.acknowledged_at.is_none())
    }
}

/// `BotMessageLimitHit["reason"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageLimitReason {
    /// Too many unfinished deliveries from this sender.
    InFlight,
    /// The sender is in its burst cooldown.
    Burst,
    /// The pair reached its daily count.
    PairDaily,
    /// The parent already spent its one child.
    OncePerTurn,
    /// The 500-row book has no terminal row to evict.
    Capacity,
}

/// `BotMessageLimitHit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageLimitHit {
    /// Which limit refused admission.
    pub reason: BotMessageLimitReason,
    /// Milliseconds until the sender may try again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<i64>,
}

/// `BotMessageReceipt`: the immutable replay identity of an accepted message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageReceipt {
    /// Delivery id.
    pub id: String,
    /// Sending Bot.
    pub from_bot_id: String,
    /// Receiving Bot.
    pub to_bot_id: String,
    /// Receiving Bot's name at acceptance.
    pub to_name: String,
    /// Replay hash.
    pub input_hash: String,
    /// The durable tool task, when the send came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// The replay hash input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMessageReplayInput {
    /// Sending Bot.
    pub from_bot_id: String,
    /// Target id or name as written.
    pub target: String,
    /// Message text (trimmed inside the hash).
    pub message: String,
    /// Hop.
    pub hop: u8,
    /// Parent delivery id, when nested.
    pub parent_delivery_id: Option<String>,
}

/// `botMessageReplayHash`: SHA-256 of `JSON.stringify([from, target, message, hop, parent])`.
pub fn bot_message_replay_hash(input: &BotMessageReplayInput) -> String {
    let target = input.target.trim().to_lowercase();
    let message = input.message.trim();
    let array = Value::Array(vec![
        Value::from(input.from_bot_id.as_str()),
        Value::from(target.as_str()),
        Value::from(message),
        Value::from(i64::from(input.hop)),
        match input.parent_delivery_id.as_deref() {
            Some(parent) => Value::from(parent),
            None => Value::Null,
        },
    ]);
    let json = aiden_json::to_string(&array);
    let digest = Sha256::digest(json.as_bytes());
    hex_lower(&digest)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// A Bot message ledger failure with the TS error message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BotMessageLedgerUnavailable {
    /// The user-visible message.
    pub message: String,
}

impl Default for BotMessageLedgerUnavailable {
    fn default() -> Self {
        Self { message: BOT_MESSAGE_LEDGER_UNAVAILABLE_MESSAGE.to_owned() }
    }
}

impl BotMessageLedgerUnavailable {
    /// A specific message.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }

    /// Thrown when a Bot was deleted or never existed.
    pub fn missing_bot() -> Self {
        Self::new("This Bot no longer exists.")
    }

    /// Thrown when a replay's saved identity differs.
    pub fn replay_mismatch() -> Self {
        Self::new("The saved Bot message does not match this replay.")
    }

    /// Thrown when a row lacks its recovery payload.
    pub fn missing_intent() -> Self {
        Self::new("The Bot message intent is missing its recovery payload.")
    }

    /// Thrown when a nested message's parent is gone or ended.
    pub fn missing_parent() -> Self {
        Self::new("The parent message is no longer available.")
    }

    /// Thrown when an update tries to change a delivery's identity.
    pub fn identity_change() -> Self {
        Self::new("Cannot change delivery identity.")
    }

    /// Thrown when a purge marker is damaged or unreadable.
    pub fn repair_needed() -> Self {
        Self::new("Bot message deletion bookkeeping needs repair.")
    }
}

/// `reserve` outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "the stored delivery row is returned inline")]
pub enum BotMessageReserve {
    /// The row is in the book.
    Row {
        /// The stored row.
        row: BotMessageDelivery,
        /// Whether this call created it.
        created: bool,
    },
    /// A quota or capacity limit refused it.
    Refused(BotMessageLimitHit),
}

/// `BotMessageLedger`.
pub trait BotMessageLedger: Send + Sync {
    /// One receipt by delivery id.
    fn receipt(&self, id: &str) -> Result<Option<BotMessageReceipt>, BotMessageLedgerUnavailable>;
    /// Every receipt.
    fn receipts(&self) -> Result<Vec<BotMessageReceipt>, BotMessageLedgerUnavailable>;
    /// Remove a settled tool task's receipt.
    fn collect_receipt(&self, id: &str, task_id: &str) -> Result<(), BotMessageLedgerUnavailable>;
    /// One row by delivery id.
    fn get(&self, id: &str) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable>;
    /// Admit a new delivery (or return the stored one for a matching replay).
    fn reserve(&self, row: BotMessageDelivery) -> Result<BotMessageReserve, BotMessageLedgerUnavailable>;
    /// Compare-and-set one row.
    fn update(
        &self,
        id: &str,
        change: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery,
    ) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable>;
    /// Rows that are unfinished or still have unacknowledged effects.
    fn open(&self) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable>;
    /// Tombstone a Bot, purge its rows, and return what was removed.
    fn forget_bot(&self, bot_id: &str) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable>;
}

/// Options for [`FileBotMessageLedger`].
#[derive(Clone)]
pub struct BotMessageLedgerOptions {
    /// The book path (`file: () => path.join(userData, "bots", "bot-messages.json")`).
    pub file: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// The time source (`Date.now`).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// The zone whose calendar day bounds the daily pair limit: this computer's.
    pub time_zone: Arc<dyn Fn() -> String + Send + Sync>,
}

impl BotMessageLedgerOptions {
    /// Options for one requested file path.
    pub fn new(
        file: impl Fn() -> PathBuf + Send + Sync + 'static,
        now: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self { file: Arc::new(file), now: Arc::new(now), time_zone: Arc::new(aiden_schedule::tz::system_timezone) }
    }

    /// The same options in another zone.
    #[must_use]
    pub fn with_time_zone(mut self, time_zone: impl Fn() -> String + Send + Sync + 'static) -> Self {
        self.time_zone = Arc::new(time_zone);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PairCounter {
    key: String,
    day: String,
    count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SenderCounter {
    id: String,
    times: Vec<i64>,
    cooldown_until: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Counters {
    pairs: Vec<PairCounter>,
    senders: Vec<SenderCounter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Book {
    version: i64,
    rows: Vec<BotMessageDelivery>,
    counters: Counters,
    receipts: Vec<BotMessageReceipt>,
    tombstones: Vec<String>,
}

impl Book {
    fn empty() -> Self {
        Self {
            version: 1,
            rows: Vec::new(),
            counters: Counters { pairs: Vec::new(), senders: Vec::new() },
            receipts: Vec::new(),
            tombstones: Vec::new(),
        }
    }
}

struct SerialMap {
    entries: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

fn serials() -> &'static SerialMap {
    static SERIALS: OnceLock<SerialMap> = OnceLock::new();
    SERIALS.get_or_init(|| SerialMap { entries: Mutex::new(HashMap::new()) })
}

fn serial_lock(file: &Path) -> Arc<Mutex<()>> {
    let mut entries = serials().entries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    entries.entry(file.to_path_buf()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

struct TombstoneMap {
    entries: Mutex<HashMap<PathBuf, HashSet<String>>>,
}

fn tombstones() -> &'static TombstoneMap {
    static TOMBSTONES: OnceLock<TombstoneMap> = OnceLock::new();
    TOMBSTONES.get_or_init(|| TombstoneMap { entries: Mutex::new(HashMap::new()) })
}

fn memory_tombstones(file: &Path) -> HashSet<String> {
    let guard = tombstones().entries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.get(file).cloned().unwrap_or_default()
}

fn remember_tombstone(file: &Path, bot_id: &str) {
    let mut guard = tombstones().entries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.entry(file.to_path_buf()).or_default().insert(bot_id.to_owned());
}

fn remember_tombstones(file: &Path, ids: &HashSet<String>) {
    let mut guard = tombstones().entries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.entry(file.to_path_buf()).or_default().extend(ids.iter().cloned());
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn valid_effect(effect: &BotMessageEffect) -> bool {
    if effect.text.as_ref().is_some_and(|text| utf16_len(text) > BOT_MESSAGE_LIMITS.reply_chars) {
        return false;
    }
    if matches!(effect.kind, BotMessageEffectKind::Target | BotMessageEffectKind::Reply) {
        return effect.request_id.is_some() && effect.text.is_some();
    }
    let Some(data) = &effect.data else {
        return effect.kind == BotMessageEffectKind::Notification && effect.text.is_some();
    };
    if data.summary.as_ref().is_some_and(|summary| utf16_len(summary) > 160) {
        return false;
    }
    if data.text.as_ref().is_some_and(|text| utf16_len(text) > BOT_MESSAGE_LIMITS.reply_chars) {
        return false;
    }
    true
}

/// `validRow`.
pub fn valid_delivery_row(row: &BotMessageDelivery) -> bool {
    (row.hop == 1 || row.hop == 2)
        && utf16_len(&row.message) <= BOT_MESSAGE_LIMITS.message_chars
        && row.initial_answer.as_ref().is_none_or(|answer| utf16_len(answer) <= BOT_MESSAGE_LIMITS.reply_chars)
        && row.effects.iter().all(valid_effect)
        && {
            let mut seen = HashSet::new();
            row.effects.iter().all(|effect| seen.insert(effect.id.as_str()))
        }
}

/// `recoverable`.
pub fn recoverable(row: &BotMessageDelivery) -> bool {
    row.effects.iter().any(|effect| {
        effect.kind == BotMessageEffectKind::Target
            && effect.bot_id == row.to_bot_id
            && effect.request_id.as_deref() == Some(row.target_request_id.as_str())
            && effect.text.as_deref() == Some(row.message.as_str())
    }) || (row.id.starts_with("deleted:")
        && row.from_bot_id == row.to_bot_id
        && row.status == BotMessageDeliveryStatus::Failed
        && row.message.is_empty())
}

fn valid_receipt(receipt: &BotMessageReceipt) -> bool {
    receipt.input_hash.len() == 64 && receipt.input_hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate(book: &Book) -> Result<(), BotMessageLedgerUnavailable> {
    if book.version != 1 {
        return Err(BotMessageLedgerUnavailable::default());
    }
    if !book.rows.iter().all(|row| valid_delivery_row(row) && recoverable(row)) {
        return Err(BotMessageLedgerUnavailable::default());
    }
    if !book.receipts.iter().all(valid_receipt) {
        return Err(BotMessageLedgerUnavailable::default());
    }
    if !book.counters.pairs.iter().all(|pair| pair.count >= 0 && pair.count <= 9_007_199_254_740_991) {
        return Err(BotMessageLedgerUnavailable::default());
    }
    let pair_keys: HashSet<(String, String)> =
        book.counters.pairs.iter().map(|pair| (pair.key.clone(), pair.day.clone())).collect();
    if pair_keys.len() != book.counters.pairs.len() {
        return Err(BotMessageLedgerUnavailable::default());
    }
    let sender_ids: HashSet<&str> = book.counters.senders.iter().map(|sender| sender.id.as_str()).collect();
    if sender_ids.len() != book.counters.senders.len() {
        return Err(BotMessageLedgerUnavailable::default());
    }
    let row_ids: HashSet<&str> = book.rows.iter().map(|row| row.id.as_str()).collect();
    if row_ids.len() != book.rows.len() {
        return Err(BotMessageLedgerUnavailable::default());
    }
    let receipt_ids: HashSet<&str> = book.receipts.iter().map(|receipt| receipt.id.as_str()).collect();
    if receipt_ids.len() != book.receipts.len() {
        return Err(BotMessageLedgerUnavailable::default());
    }
    Ok(())
}

fn receipt_of(row: &BotMessageDelivery) -> BotMessageReceipt {
    BotMessageReceipt {
        id: row.id.clone(),
        from_bot_id: row.from_bot_id.clone(),
        to_bot_id: row.to_bot_id.clone(),
        to_name: row.to_name.clone(),
        input_hash: bot_message_replay_hash(&BotMessageReplayInput {
            from_bot_id: row.from_bot_id.clone(),
            target: row.replay_target.clone().unwrap_or_else(|| row.to_bot_id.clone()),
            message: row.message.clone(),
            hop: row.hop,
            parent_delivery_id: row.parent_delivery_id.clone(),
        }),
        task_id: row.task_id.clone(),
    }
}

/// The local calendar day, like `getFullYear()-getMonth()-getDate()`.
fn day_of(ms: i64, time_zone: &str) -> String {
    let secs = ms.div_euclid(1000);
    crate::timezone::local_parts(time_zone, secs)
        .or_else(|| crate::timezone::local_parts("UTC", secs))
        .map_or_else(|| "1970-01-01".to_owned(), |(year, month, day, ..)| format!("{year}-{month:02}-{day:02}"))
}

fn purge_directory(file: &Path) -> PathBuf {
    let parent = file.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    parent.join(format!(".{name}.pending-purges"))
}

fn valid_marker_name(name: &str) -> bool {
    let Some(rest) = name.strip_suffix(".json") else { return false };
    let Some((hash, uuid)) = rest.split_once('.') else { return false };
    hash.len() == 64
        && hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && uuid.len() == 36
        && uuid.bytes().all(|byte| byte == b'-' || matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_hex(text: &str) -> String {
    hex_lower(&Sha256::digest(text.as_bytes()))
}

fn read_book(file: &Path) -> Result<Book, BotMessageLedgerUnavailable> {
    match read_regular_utf8_file(file) {
        Ok(text) => {
            let book: Book = serde_json::from_str(&text).map_err(|_| BotMessageLedgerUnavailable::default())?;
            validate(&book)?;
            Ok(book)
        }
        Err(error) if error.is_not_found() => Ok(Book::empty()),
        Err(_) => Err(BotMessageLedgerUnavailable::default()),
    }
}

fn write_book(file: &Path, book: &Book) -> Result<(), BotMessageLedgerUnavailable> {
    let text = serde_json::to_string(book).map_err(|_| BotMessageLedgerUnavailable::default())?;
    write_file_atomic(
        file,
        text.as_bytes(),
        WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() },
    )
    .map_err(|_| BotMessageLedgerUnavailable::default())
}

/// Read pending purge markers for `file`, validating each against its Bot id hash.
fn deferred(file: &Path) -> Result<HashSet<String>, BotMessageLedgerUnavailable> {
    let mut ids = memory_tombstones(file);
    let directory = purge_directory(file);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ids),
        Err(_) => return Err(BotMessageLedgerUnavailable::repair_needed()),
    };
    for entry in entries {
        let entry = entry.map_err(|_| BotMessageLedgerUnavailable::repair_needed())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let text = read_regular_utf8_file(&entry.path()).map_err(|_| BotMessageLedgerUnavailable::repair_needed())?;
        let saved = aiden_json::parse(&text)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or_else(BotMessageLedgerUnavailable::repair_needed)?;
        if !valid_marker_name(&name) || !name.starts_with(&format!("{}.", sha256_hex(&saved))) {
            return Err(BotMessageLedgerUnavailable::repair_needed());
        }
        ids.insert(saved);
    }
    remember_tombstones(file, &ids);
    Ok(ids)
}

/// `purge`: remove one Bot's rows and leave the surviving peer's outcome intact.
fn purge(book: &mut Book, bot_id: &str, now: i64) -> Vec<BotMessageDelivery> {
    if !book.tombstones.iter().any(|tombstone| tombstone == bot_id) {
        book.tombstones.push(bot_id.to_owned());
    }
    let removed: Vec<BotMessageDelivery> =
        book.rows.iter().filter(|row| row.from_bot_id == bot_id || row.to_bot_id == bot_id).cloned().collect();
    book.rows.retain(|row| row.from_bot_id != bot_id && row.to_bot_id != bot_id);
    book.receipts.retain(|receipt| receipt.from_bot_id != bot_id && receipt.to_bot_id != bot_id);
    book.counters.senders.retain(|sender| sender.id != bot_id);
    for row in &removed {
        let parent_index = row
            .parent_delivery_id
            .as_ref()
            .and_then(|parent_id| book.rows.iter().position(|candidate| &candidate.id == parent_id));
        if let Some(index) = parent_index
            && !book.rows[index].is_terminal()
        {
            book.rows[index].child_outcome = Some(BotMessageStatusOutcome::Failed);
            book.rows[index].child_reserved = Some(true);
            book.rows[index].child_delivery_id = None;
        }
        if row.from_bot_id == bot_id || book.tombstones.iter().any(|tombstone| tombstone.as_str() == row.from_bot_id) {
            continue;
        }
        let owed = !row.is_terminal()
            || row.effects.iter().any(|effect| effect.acknowledged_at.is_none() && effect.bot_id == row.from_bot_id);
        if !owed || parent_index.is_some() {
            continue;
        }
        let id = format!("deleted:{}", row.id);
        if book.rows.iter().any(|candidate| candidate.id == id) {
            continue;
        }
        book.rows.push(BotMessageDelivery {
            id: id.clone(),
            from_bot_id: row.from_bot_id.clone(),
            to_bot_id: row.from_bot_id.clone(),
            hop: 1,
            parent_delivery_id: None,
            child_delivery_id: None,
            target_request_id: String::new(),
            submission_id: None,
            created_at: now,
            deadline: row.deadline,
            settled_at: Some(now),
            status: BotMessageDeliveryStatus::Failed,
            outcome: Some(BotMessageOutcome::Failed),
            message: String::new(),
            from_name: String::new(),
            to_name: row.to_name.clone(),
            initial_answer: None,
            child_outcome: None,
            parent_fallback_outcome: None,
            child_reserved: None,
            replay_target: None,
            task_id: None,
            waiting: Vec::new(),
            effects: vec![BotMessageEffect {
                id: format!("{id}:notice"),
                kind: BotMessageEffectKind::Notice,
                bot_id: row.from_bot_id.clone(),
                request_id: None,
                text: None,
                data: Some(BotMessageStatusEntryData {
                    delivery_id: row.id.clone(),
                    bot_id: row.to_bot_id.clone(),
                    bot_name: row.to_name.clone(),
                    outcome: BotMessageStatusOutcome::Failed,
                    wait_id: None,
                    summary: None,
                    text: None,
                }),
                submission_id: None,
                acknowledged_at: None,
            }],
        });
    }
    removed
}

struct TxOutput<T> {
    value: T,
    write: bool,
}

/// The file-backed ledger (`createBotMessageLedger`).
pub struct FileBotMessageLedger {
    options: BotMessageLedgerOptions,
}

impl FileBotMessageLedger {
    /// Create the ledger from options.
    pub fn new(options: BotMessageLedgerOptions) -> Self {
        Self { options }
    }

    fn tx<T>(
        &self,
        run: impl FnOnce(&mut Book, &Path) -> Result<TxOutput<T>, BotMessageLedgerUnavailable>,
    ) -> Result<T, BotMessageLedgerUnavailable> {
        let file = (self.options.file)();
        let serial = serial_lock(&file);
        let _guard = serial.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut book = read_book(&file)?;
        let mut purged = false;
        for bot_id in deferred(&file)? {
            if !book.tombstones.iter().any(|tombstone| tombstone.as_str() == bot_id) {
                purge(&mut book, &bot_id, (self.options.now)());
                purged = true;
            }
        }
        let output = run(&mut book, &file)?;
        if output.write || purged {
            validate(&book)?;
            write_book(&file, &book)?;
        }
        Ok(output.value)
    }
}

impl BotMessageLedger for FileBotMessageLedger {
    fn receipt(&self, id: &str) -> Result<Option<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.tx(|book, _| {
            Ok(TxOutput { value: book.receipts.iter().find(|receipt| receipt.id == id).cloned(), write: false })
        })
    }

    fn receipts(&self) -> Result<Vec<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.tx(|book, _| Ok(TxOutput { value: book.receipts.clone(), write: false }))
    }

    fn collect_receipt(&self, id: &str, task_id: &str) -> Result<(), BotMessageLedgerUnavailable> {
        self.tx(|book, _| {
            let Some(position) = book
                .receipts
                .iter()
                .position(|receipt| receipt.id == id && receipt.task_id.as_deref() == Some(task_id))
            else {
                return Ok(TxOutput { value: (), write: false });
            };
            book.receipts.remove(position);
            Ok(TxOutput { value: (), write: true })
        })
    }

    fn get(&self, id: &str) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.tx(|book, _| Ok(TxOutput { value: book.rows.iter().find(|row| row.id == id).cloned(), write: false }))
    }

    fn reserve(&self, row: BotMessageDelivery) -> Result<BotMessageReserve, BotMessageLedgerUnavailable> {
        self.tx(|book, file| {
            let tombstoned = book.tombstones.contains(&row.from_bot_id)
                || book.tombstones.contains(&row.to_bot_id)
                || memory_tombstones(file).iter().any(|id| *id == row.from_bot_id || *id == row.to_bot_id);
            if !valid_delivery_row(&row) || tombstoned {
                return Err(BotMessageLedgerUnavailable::missing_bot());
            }
            if let Some(receipt) = book.receipts.iter().find(|receipt| receipt.id == row.id).cloned() {
                if receipt.input_hash != receipt_of(&row).input_hash
                    || receipt.to_bot_id != row.to_bot_id
                    || receipt.task_id != row.task_id
                {
                    return Err(BotMessageLedgerUnavailable::replay_mismatch());
                }
                let stored = book.rows.iter().find(|stored| stored.id == row.id).cloned().unwrap_or(row);
                return Ok(TxOutput { value: BotMessageReserve::Row { row: stored, created: false }, write: false });
            }
            if !recoverable(&row) || row.status != BotMessageDeliveryStatus::Delivered {
                return Err(BotMessageLedgerUnavailable::missing_intent());
            }
            let now = (self.options.now)();
            let day = day_of(now, &(self.options.time_zone)());
            let mut pair_endpoints = [row.from_bot_id.as_str(), row.to_bot_id.as_str()];
            pair_endpoints.sort_unstable();
            let pair = aiden_json::to_string(&Value::Array(vec![
                Value::from(pair_endpoints[0]),
                Value::from(pair_endpoints[1]),
            ]));
            let sender_index = book.counters.senders.iter().position(|sender| sender.id == row.from_bot_id);
            let mut sender = sender_index
                .and_then(|index| book.counters.senders.get(index).cloned())
                .unwrap_or(SenderCounter { id: row.from_bot_id.clone(), times: Vec::new(), cooldown_until: 0 });
            let refuse = |reason: BotMessageLimitReason,
                          retry_after: Option<i64>|
             -> Result<TxOutput<BotMessageReserve>, BotMessageLedgerUnavailable> {
                Ok(TxOutput {
                    value: BotMessageReserve::Refused(BotMessageLimitHit { reason, retry_after }),
                    write: false,
                })
            };
            if sender.cooldown_until > now {
                return refuse(BotMessageLimitReason::Burst, Some(sender.cooldown_until - now));
            }
            if book
                .rows
                .iter()
                .filter(|candidate| candidate.from_bot_id == row.from_bot_id && candidate.is_pending())
                .count()
                >= BOT_MESSAGE_LIMITS.in_flight_per_sender
            {
                return refuse(BotMessageLimitReason::InFlight, None);
            }
            let parent_index = row
                .parent_delivery_id
                .as_ref()
                .and_then(|parent_id| book.rows.iter().position(|candidate| &candidate.id == parent_id));
            if row.hop == 2 {
                let parent_ok = parent_index.is_some_and(|index| {
                    let parent = &book.rows[index];
                    !parent.is_terminal()
                        && parent.to_bot_id == row.from_bot_id
                        && parent.hop == 1
                        && parent.deadline > now
                });
                if !parent_ok {
                    return Err(BotMessageLedgerUnavailable::missing_parent());
                }
            }
            if let Some(index) = parent_index {
                let parent = &book.rows[index];
                if parent.child_reserved == Some(true) || parent.child_delivery_id.is_some() {
                    return refuse(BotMessageLimitReason::OncePerTurn, None);
                }
            }
            let pair_count = book
                .counters
                .pairs
                .iter()
                .find(|counter| counter.key == pair && counter.day == day)
                .map(|counter| counter.count)
                .unwrap_or(0);
            if pair_count >= BOT_MESSAGE_LIMITS.daily_per_pair {
                return refuse(BotMessageLimitReason::PairDaily, None);
            }
            // Display retention never removes receipts or quotas. Parents with live children remain.
            while book.rows.len() >= 500 {
                let evictable = book.rows.iter().position(|candidate| {
                    candidate.is_terminal()
                        && !candidate.is_pending()
                        && !book.rows.iter().any(|child| {
                            !child.is_terminal()
                                && (child.parent_delivery_id.as_deref() == Some(candidate.id.as_str())
                                    || candidate.parent_delivery_id.as_deref() == Some(child.id.as_str()))
                        })
                });
                let Some(index) = evictable else {
                    return refuse(BotMessageLimitReason::Capacity, None);
                };
                book.rows.remove(index);
            }
            // Previous local days are no longer admission windows. Preserve a future day
            // across clock rollback; never discard a still-active cooldown.
            book.counters.pairs.retain(|counter| counter.day >= day);
            book.counters.senders.retain(|candidate| {
                candidate.id == row.from_bot_id
                    || candidate.cooldown_until > now
                    || candidate.times.iter().any(|time| *time > now - BOT_MESSAGE_LIMITS.burst_window_ms)
            });
            sender.times.retain(|time| *time > now - BOT_MESSAGE_LIMITS.burst_window_ms);
            sender.times.push(now);
            if sender.times.len() >= BOT_MESSAGE_LIMITS.burst_count {
                sender.cooldown_until = now + BOT_MESSAGE_LIMITS.cooldown_ms;
            }
            let sender_index = book.counters.senders.iter().position(|candidate| candidate.id == row.from_bot_id);
            match sender_index {
                Some(index) => book.counters.senders[index] = sender,
                None => book.counters.senders.push(sender),
            }
            if let Some(counter) =
                book.counters.pairs.iter_mut().find(|counter| counter.key == pair && counter.day == day)
            {
                counter.count += 1;
            } else {
                book.counters.pairs.push(PairCounter { key: pair, day, count: 1 });
            }
            if let Some(index) = parent_index {
                book.rows[index].child_delivery_id = Some(row.id.clone());
                book.rows[index].child_reserved = Some(true);
            }
            let mut stored = row.clone();
            if let Some(index) = parent_index {
                stored.deadline = stored.deadline.min(book.rows[index].deadline);
            }
            book.receipts.push(receipt_of(&stored));
            book.rows.push(stored.clone());
            Ok(TxOutput { value: BotMessageReserve::Row { row: stored, created: true }, write: true })
        })
    }

    fn update(
        &self,
        id: &str,
        change: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery,
    ) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.tx(|book, _| {
            let Some(index) = book.rows.iter().position(|row| row.id == id) else {
                return Ok(TxOutput { value: None, write: false });
            };
            let old = book.rows[index].clone();
            let next = change(&old);
            if next.id != old.id || next.from_bot_id != old.from_bot_id || next.to_bot_id != old.to_bot_id {
                return Err(BotMessageLedgerUnavailable::identity_change());
            }
            if old.is_terminal() && (next.status != old.status || next.outcome != old.outcome) {
                return Ok(TxOutput { value: Some(old), write: false });
            }
            if old == next {
                return Ok(TxOutput { value: Some(old), write: false });
            }
            book.rows[index] = next.clone();
            Ok(TxOutput { value: Some(next), write: true })
        })
    }

    fn open(&self) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.tx(|book, _| {
            Ok(TxOutput { value: book.rows.iter().filter(|row| row.is_pending()).cloned().collect(), write: false })
        })
    }

    fn forget_bot(&self, bot_id: &str) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        let file = (self.options.file)();
        remember_tombstone(&file, bot_id);
        let serial = serial_lock(&file);
        let _guard = serial.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let hash = sha256_hex(bot_id);
        let marker_name = format!("{hash}.{}.json", random_uuid_tag());
        let marker_path = purge_directory(&file).join(marker_name);
        let marker_text = aiden_json::to_string(&Value::from(bot_id));
        write_file_atomic(
            &marker_path,
            marker_text.as_bytes(),
            WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), exclusive: true, ..WriteAtomic::default() },
        )
        .map_err(|_| BotMessageLedgerUnavailable::default())?;
        let readable = (|| -> Result<(HashSet<String>, Book), BotMessageLedgerUnavailable> {
            let ids = deferred(&file)?;
            let book = read_book(&file)?;
            Ok((ids, book))
        })();
        let (ids, mut book) = match readable {
            Ok(value) => value,
            Err(_) => return Ok(Vec::new()),
        };
        let mut removed = Vec::new();
        for id in &ids {
            removed.extend(purge(&mut book, id, (self.options.now)()));
        }
        validate(&book)?;
        write_book(&file, &book)?;
        Ok(removed)
    }
}

/// A random UUID-shaped tag for purge marker names.
fn random_uuid_tag() -> String {
    use aiden_core::{IdSource, RandomIds};
    RandomIds.uuid()
}

/// `createBotMessageLedger`.
pub fn create_bot_message_ledger(options: BotMessageLedgerOptions) -> Arc<dyn BotMessageLedger> {
    Arc::new(FileBotMessageLedger::new(options))
}
