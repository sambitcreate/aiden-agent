//! Durable Open Work store (`main/services/bot-open-work/store.ts`).

#![allow(clippy::type_complexity)]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::StoreError;
use icu_normalizer::ComposingNormalizer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::capability::shared::sha256_hex;
use crate::issues::store::bot_session_directory;
use crate::json_file::write_private_json_fenced;
use crate::open_work::parse::{
    parse_bot_open_work_mutation, parse_bot_open_work_snapshot, valid_bot_open_work_id, valid_decimal, valid_stop,
};
use crate::open_work::types::*;

/// Filename for per-Bot open work state.
pub const BOT_OPEN_WORK_FILE: &str = "open-work.json";

/// Store limits matching `BOT_OPEN_WORK_STORE_LIMITS`.
pub struct BotOpenWorkStoreLimits {
    /// Max active + peer-reserved items.
    pub active: usize,
    /// Max terminal items.
    pub terminal: usize,
    /// Max mutation receipts.
    pub receipts: usize,
    /// Retry/undo window in ms (24 hours).
    pub receipt_ms: i64,
    /// Max serialized public snapshot bytes.
    pub public_bytes: usize,
    /// Max serialized private file bytes.
    pub private_bytes: usize,
}

/// Default store limits.
pub const BOT_OPEN_WORK_STORE_LIMITS: BotOpenWorkStoreLimits = BotOpenWorkStoreLimits {
    active: 64,
    terminal: 128,
    receipts: 512,
    receipt_ms: 86_400_000,
    public_bytes: 768 * 1024,
    private_bytes: 8 * 1024 * 1024,
};

/// Provenance origin passed when a Bot creates/mutates Open Work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOpenWorkOrigin {
    /// Host-verified source.
    pub source: BotOpenWorkSource,
    /// Host request id.
    pub request_id: String,
}

/// Optional publication fence checked immediately before atomic file rename.
pub trait PublicationGuard: Send + Sync {
    /// Assert that the original Bot identity is still current.
    fn assert_current(&self) -> Result<(), String>;
}

/// Input for reserving a peer work slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerReservationInput {
    /// Peer exchange id.
    pub exchange_id: String,
    /// `"incoming"` or `"outgoing"`.
    pub role: String,
    /// Peer Bot id.
    pub peer_bot_id: String,
    /// Bounded title.
    pub title: String,
    /// Reservation expiry (ms).
    pub expires_at: i64,
    /// Optional submission id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// Optional entry id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
}

/// Stored peer work reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PeerReservation {
    /// Reserved public-bytes cushion (4096 spaces).
    pub capacity_reserve: String,
    /// Peer exchange id.
    pub exchange_id: String,
    /// Deterministic item id.
    pub item_id: String,
    /// `"incoming"` or `"outgoing"`.
    pub role: String,
    /// Peer Bot id.
    pub peer_bot_id: String,
    /// Bounded title.
    pub title: String,
    /// Reservation expiry (ms).
    pub expires_at: i64,
    /// Optional submission id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// Optional entry id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredItem {
    id: String,
    revision: String,
    title: String,
    note: String,
    state: BotOpenWorkState,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_reason: Option<String>,
    created_at: i64,
    updated_at: i64,
    source: BotOpenWorkSource,
    links: Vec<BotOpenWorkLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completion: Option<BotOpenWorkCompletion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_stop: Option<BotOpenWorkStopReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logical_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer_managed_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer_outcome_reserve: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    mutation_id: String,
    signature: String,
    item_id: String,
    expires_at: i64,
    after_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<StoredItem>,
    undoable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<BotOpenWorkStopReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_and_dismiss: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct State {
    version: u32,
    bot_id: String,
    revision: String,
    items: Vec<StoredItem>,
    receipts: Vec<Receipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    peer_reservations: Vec<PeerReservation>,
}

/// Options for [`BotOpenWorkStore`].
pub struct BotOpenWorkStoreOptions {
    /// Profile directory provider.
    pub profile_dir: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// Predicate checking whether `bot_id` still exists.
    pub bot_exists: Box<dyn Fn(&str) -> Result<bool, String> + Send + Sync>,
    /// Clock returning Unix ms.
    pub now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    /// UUID minter.
    pub id: Option<Box<dyn Fn() -> String + Send + Sync>>,
    /// Optional test barrier called right before atomic rename publication.
    pub before_publish: Option<Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>>,
}

fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Array(arr) => Value::Array(arr.iter().map(canonical_json).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for k in keys {
                out.insert(k.clone(), canonical_json(&map[k]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn digest_value(value: &Value) -> String {
    let c = canonical_json(value);
    sha256_hex(serde_json::to_string(&c).unwrap_or_default().as_bytes())
}

fn normalize_title_key(title: &str) -> String {
    let nfc = ComposingNormalizer::new_nfc().normalize(title);
    nfc.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn pending_stop(item: &StoredItem) -> bool {
    item.last_stop.as_ref().is_some_and(|s| s.state == "requested" || s.state == "uncertain")
}

fn public_item(item: &StoredItem) -> BotOpenWorkItem {
    BotOpenWorkItem {
        id: item.id.clone(),
        revision: item.revision.clone(),
        title: item.title.clone(),
        note: item.note.clone(),
        state: item.state,
        waiting_reason: item.waiting_reason.clone(),
        created_at: item.created_at,
        updated_at: item.updated_at,
        source: item.source.clone(),
        links: item.links.clone(),
        completion: item.completion.clone(),
        execution: BotOpenWorkExecution { state: "idle".to_owned(), can_stop: false, blocked_reason: None },
        last_stop: item.last_stop.clone(),
    }
}

fn options_for(state: &State, at: i64) -> Vec<BotOpenWorkUndoOption> {
    state
        .receipts
        .iter()
        .filter(|r| {
            r.undoable
                && r.expires_at > at
                && state
                    .items
                    .iter()
                    .any(|item| item.id == r.item_id && item.revision == r.after_revision && !pending_stop(item))
        })
        .map(|r| BotOpenWorkUndoOption {
            mutation_id: r.mutation_id.clone(),
            item_id: r.item_id.clone(),
            expected_revision: r.after_revision.clone(),
            expires_at: r.expires_at,
        })
        .collect()
}

fn project(state: &State, at: i64) -> BotOpenWorkSnapshot {
    BotOpenWorkSnapshot {
        bot_id: state.bot_id.clone(),
        revision: state.revision.clone(),
        items: state.items.iter().map(public_item).collect(),
        undo: options_for(state, at),
    }
}

struct WorkRefusal(BotOpenWorkErrorCode, String);

/// Why a store call stopped: a refusal the caller is shown, or storage that could not be trusted.
enum Failure {
    Refused(WorkRefusal),
    Storage(String),
}

impl Failure {
    fn message(self) -> String {
        match self {
            Self::Refused(WorkRefusal(_, message)) | Self::Storage(message) => message,
        }
    }
}

impl From<WorkRefusal> for Failure {
    fn from(refusal: WorkRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Storage(message)
    }
}

fn valid_token(value: &str) -> bool {
    (1..=200).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'-'))
}

fn lower_hex_64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// A stored item as the snapshot parser reads it.
fn shown_item(item: &StoredItem) -> Value {
    json!(public_item(item))
}

fn valid_snapshot(bot_id: &str, revision: &str, items: Vec<Value>) -> Result<BotOpenWorkSnapshot, String> {
    parse_bot_open_work_snapshot(&json!({ "botId": bot_id, "revision": revision, "items": items, "undo": [] }))
}

/// `parseState` on a typed state. Anything it cannot vouch for stops the store; nothing is repaired.
fn check_state(state: &State, bot_id: &str) -> Result<(), String> {
    let ensure = |valid: bool, message: &str| if valid { Ok(()) } else { Err(message.to_owned()) };
    ensure(
        state.version == 1
            && state.bot_id == bot_id
            && state.receipts.len() <= BOT_OPEN_WORK_STORE_LIMITS.receipts
            && state.peer_reservations.len() <= BOT_OPEN_WORK_STORE_LIMITS.active,
        "Open work storage is invalid.",
    )?;
    let mut exchanges = HashSet::new();
    for row in &state.peer_reservations {
        ensure(
            [&row.exchange_id, &row.item_id, &row.peer_bot_id].into_iter().all(|id| valid_bot_open_work_id(id))
                && row.capacity_reserve == " ".repeat(4096)
                && matches!(row.role.as_str(), "incoming" | "outgoing")
                && row.expires_at >= 0
                && !row.title.trim().is_empty()
                && row.title.len() <= 640
                && row.title.chars().count() <= 160,
            "Invalid pending peer work reservation.",
        )?;
        ensure(
            match (&row.submission_id, &row.entry_id) {
                (None, None) => true,
                (Some(submission), Some(entry)) => valid_decimal(submission) && valid_decimal(entry),
                _ => false,
            },
            "Invalid peer work source.",
        )?;
        ensure(exchanges.insert(&row.exchange_id), "Duplicate peer work reservation.")?;
    }
    let snapshot = valid_snapshot(bot_id, &state.revision, state.items.iter().map(shown_item).collect())?;
    ensure(
        state.items.iter().all(|item| {
            item.logical_key.as_deref().is_none_or(lower_hex_64)
                && item.peer_managed_revision.as_deref().is_none_or(valid_token)
                && item.peer_outcome_reserve.as_ref().is_none_or(|reserve| *reserve == " ".repeat(1024))
        }),
        "Open work storage has an invalid logical identity.",
    )?;
    let active = snapshot.items.iter().filter(|item| item.state.is_active()).count();
    ensure(
        active + state.peer_reservations.len() <= BOT_OPEN_WORK_STORE_LIMITS.active,
        "Open work storage exceeds its item limits.",
    )?;
    let mut mutations = HashSet::new();
    for receipt in &state.receipts {
        ensure(
            [&receipt.mutation_id, &receipt.item_id, &receipt.after_revision].into_iter().all(|id| valid_token(id))
                && mutations.insert(&receipt.mutation_id)
                && lower_hex_64(&receipt.signature)
                && receipt.expires_at >= 0,
            "Open work storage has an invalid mutation receipt.",
        )?;
        if let Some(before) = &receipt.before {
            valid_snapshot(bot_id, &state.revision, vec![shown_item(before)])?;
        }
        if let Some(stop) = &receipt.stop {
            let item = state.items.iter().find(|item| item.id == receipt.item_id);
            let pending = matches!(stop.state.as_str(), "requested" | "uncertain");
            ensure(
                valid_stop(&json!(stop))
                    && stop.mutation_id == receipt.mutation_id
                    && (!pending
                        || item.is_some_and(|item| {
                            item.revision == receipt.after_revision && item.last_stop.as_ref() == Some(stop)
                        })),
                "Open work storage has an invalid stop receipt.",
            )?;
        }
    }
    ensure(
        state.items.iter().filter(|item| pending_stop(item)).all(|item| {
            state.receipts.iter().any(|receipt| {
                receipt.item_id == item.id
                    && item.last_stop.as_ref().is_some_and(|stop| stop.mutation_id == receipt.mutation_id)
                    && receipt
                        .stop
                        .as_ref()
                        .is_some_and(|stop| matches!(stop.state.as_str(), "requested" | "uncertain"))
            })
        }),
        "Open work storage lost a pending Stop receipt.",
    )
}

fn prune(state: &mut State, at: i64) -> Result<(), WorkRefusal> {
    let active_count = state.items.iter().filter(|i| i.state.is_active()).count();
    if active_count + state.peer_reservations.len() > BOT_OPEN_WORK_STORE_LIMITS.active {
        return Err(WorkRefusal(
            BotOpenWorkErrorCode::ActiveFull,
            "This Bot already has 64 active or reserved work items.".to_owned(),
        ));
    }
    loop {
        let terminal_count = state.items.iter().filter(|i| !i.state.is_active()).count();
        let stop_reservations = state
            .receipts
            .iter()
            .filter(|r| {
                r.stop_and_dismiss == Some(true)
                    && r.stop.as_ref().is_some_and(|s| s.state == "requested" || s.state == "uncertain")
                    && state.items.iter().any(|i| i.id == r.item_id && i.state.is_active())
            })
            .count();
        if terminal_count + stop_reservations <= BOT_OPEN_WORK_STORE_LIMITS.terminal {
            break;
        }
        let protected: HashSet<String> = options_for(state, at).into_iter().map(|o| o.item_id).collect();
        let oldest_id = state
            .items
            .iter()
            .filter(|i| !i.state.is_active() && !pending_stop(i) && !protected.contains(&i.id))
            .min_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.id.cmp(&b.id)))
            .map(|i| i.id.clone());
        let Some(oldest_id) = oldest_id else {
            return Err(WorkRefusal(
                BotOpenWorkErrorCode::HistoryFull,
                "Work history is full while Undo or Stop is pending. Try again after those changes expire or settle."
                    .to_owned(),
            ));
        };
        state.items.retain(|i| i.id != oldest_id);
    }
    let pub_bytes = serde_json::to_string(&project(state, at)).unwrap_or_default().len()
        + state.peer_reservations.iter().map(|r| r.capacity_reserve.len()).sum::<usize>()
        + state.items.iter().filter_map(|i| i.peer_outcome_reserve.as_ref()).map(String::len).sum::<usize>();
    if pub_bytes > BOT_OPEN_WORK_STORE_LIMITS.public_bytes {
        return Err(WorkRefusal(
            BotOpenWorkErrorCode::ActiveFull,
            "This Bot's work list is full. Shorten or dismiss an item before adding more.".to_owned(),
        ));
    }
    Ok(())
}

/// Durable per-Bot Open Work store (`createBotOpenWorkStore`).
pub struct BotOpenWorkStore {
    profile_dir: Box<dyn Fn() -> PathBuf + Send + Sync>,
    bot_exists: Box<dyn Fn(&str) -> Result<bool, String> + Send + Sync>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    id: Box<dyn Fn() -> String + Send + Sync>,
    before_publish: Option<Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>>,
    deleted: Mutex<HashSet<String>>,
    bot_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl BotOpenWorkStore {
    /// Construct a new store.
    pub fn new(options: BotOpenWorkStoreOptions) -> Self {
        Self {
            profile_dir: options.profile_dir,
            bot_exists: options.bot_exists,
            now: options.now.unwrap_or_else(|| Box::new(|| SystemClock::new().now_ms())),
            id: options.id.unwrap_or_else(|| Box::new(|| RandomIds.uuid())),
            before_publish: options.before_publish,
            deleted: Mutex::new(HashSet::new()),
            bot_locks: Mutex::new(HashMap::new()),
        }
    }

    fn lock_for(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.bot_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.profile_dir)(), bot_id)?.join(BOT_OPEN_WORK_FILE))
    }

    fn assert_current(&self, bot_id: &str) -> Result<(), Failure> {
        if self.deleted.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) || !(self.bot_exists)(bot_id)? {
            let message = "This Bot is no longer available.".to_owned();
            return Err(WorkRefusal(BotOpenWorkErrorCode::Deleted, message).into());
        }
        Ok(())
    }

    /// Initial empty revision matching TS `ow_<sha256({botId,empty:true})[0..32]>`.
    pub fn initial_revision(bot_id: &str) -> String {
        let payload = format!(r#"{{"botId":{},"empty":true}}"#, serde_json::to_string(bot_id).unwrap_or_default());
        format!("ow_{}", &sha256_hex(payload.as_bytes())[..32])
    }

    fn load(&self, bot_id: &str) -> Result<State, Failure> {
        self.assert_current(bot_id)?;
        let file = self.file_of(bot_id)?;
        let meta = match fs::symlink_metadata(&file) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(State {
                    version: 1,
                    bot_id: bot_id.to_owned(),
                    revision: Self::initial_revision(bot_id),
                    items: Vec::new(),
                    receipts: Vec::new(),
                    peer_reservations: Vec::new(),
                });
            }
            Err(error) => return Err(error.to_string().into()),
        };
        if !meta.is_file() || meta.len() > BOT_OPEN_WORK_STORE_LIMITS.private_bytes as u64 {
            return Err("Open work storage is unavailable.".to_owned().into());
        }
        let raw = fs::read(&file).map_err(|error| error.to_string())?;
        let state: State = serde_json::from_slice(&raw).map_err(|_| "Open work storage is invalid.".to_owned())?;
        check_state(&state, bot_id)?;
        Ok(state)
    }

    fn save(&self, state: &State, guard: Option<&dyn PublicationGuard>) -> Result<(), Failure> {
        let bot_id = state.bot_id.as_str();
        let guarded = || guard.map_or(Ok(()), PublicationGuard::assert_current);
        guarded()?;
        self.assert_current(bot_id)?;
        let bytes = serde_json::to_vec(state).map_err(|error| error.to_string())?.len();
        if bytes > BOT_OPEN_WORK_STORE_LIMITS.private_bytes {
            return Err(WorkRefusal(
                BotOpenWorkErrorCode::ReceiptsFull,
                "Open work history is full until its retry records expire.".to_owned(),
            )
            .into());
        }
        let fenced = RefCell::new(None);
        let fence = || {
            let checked = self
                .before_publish
                .as_ref()
                .map_or(Ok(()), |hook| hook(bot_id))
                .map_err(Failure::from)
                .and_then(|()| self.assert_current(bot_id))
                .and_then(|()| guarded().map_err(Failure::from));
            checked.map_err(|failure| {
                fenced.replace(Some(failure));
                StoreError::NotCurrent
            })
        };
        let written = write_private_json_fenced(&self.file_of(bot_id)?, state, Some(&fence));
        match fenced.take() {
            Some(failure) => Err(failure),
            None => Ok(written?),
        }
    }

    fn make_ok(&self, state: &State, receipt: &Receipt, replayed: bool) -> BotOpenWorkResult {
        let snapshot = project(state, (self.now)());
        let undo = snapshot.undo.iter().find(|o| o.mutation_id == receipt.mutation_id).cloned();
        BotOpenWorkResult::Ok {
            ok: true,
            mutation_id: receipt.mutation_id.clone(),
            replayed,
            item_id: Some(receipt.item_id.clone()),
            snapshot,
            undo,
            stop: receipt.stop.clone(),
        }
    }

    /// Read current snapshot for `bot_id`.
    pub fn snapshot(&self, bot_id: &str) -> Result<BotOpenWorkSnapshot, String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let state = self.load(bot_id).map_err(Failure::message)?;
        Ok(project(&state, (self.now)()))
    }

    /// Apply a person or Bot mutation with idempotency, revision checks, and Undo support.
    pub fn mutate(
        &self,
        bot_id: &str,
        command: BotOpenWorkMutation,
        actor: &str,
        origin: Option<BotOpenWorkOrigin>,
    ) -> Result<BotOpenWorkResult, String> {
        let command = parse_bot_open_work_mutation(&json!(command))?;
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut signed = json!({ "command": &command, "actor": actor });
        if let Some(origin) = &origin {
            signed["origin"] = json!(origin);
        }
        let signature = digest_value(&signed);
        let mut current = None;
        match self.operate(bot_id, &command, &signature, actor, origin, &mut current) {
            Ok(result) => Ok(result),
            Err(Failure::Refused(WorkRefusal(code, error))) => Ok(BotOpenWorkResult::Err {
                ok: false,
                code,
                error,
                snapshot: current.map(|state| project(&state, (self.now)())),
            }),
            Err(Failure::Storage(error)) => {
                // The write may have landed before its failure: an exact receipt settles it. An
                // unreadable store keeps the original error and is never read as empty.
                if let Ok(observed) = self.load(bot_id)
                    && let Some(receipt) = observed
                        .receipts
                        .iter()
                        .find(|receipt| receipt.mutation_id == command.mutation_id() && receipt.signature == signature)
                {
                    return Ok(self.make_ok(&observed, receipt, false));
                }
                Err(error)
            }
        }
    }

    fn operate(
        &self,
        bot_id: &str,
        command: &BotOpenWorkMutation,
        signature: &str,
        actor: &str,
        origin: Option<BotOpenWorkOrigin>,
        loaded: &mut Option<State>,
    ) -> Result<BotOpenWorkResult, Failure> {
        let current = loaded.insert(self.load(bot_id)?).clone();
        let signature = signature.to_owned();

        if let Some(old) = current.receipts.iter().find(|r| r.mutation_id == command.mutation_id()) {
            if old.signature != signature {
                return Ok(BotOpenWorkResult::Err {
                    ok: false,
                    code: BotOpenWorkErrorCode::MutationConflict,
                    error: "That mutation identity belongs to another change.".to_owned(),
                    snapshot: Some(project(&current, (self.now)())),
                });
            }
            return Ok(self.make_ok(&current, old, true));
        }

        let at = (self.now)();
        let mut next = current.clone();
        next.receipts.retain(|r| {
            r.expires_at > at || r.stop.as_ref().is_some_and(|s| s.state == "requested" || s.state == "uncertain")
        });
        if next.receipts.len() >= BOT_OPEN_WORK_STORE_LIMITS.receipts {
            return Ok(BotOpenWorkResult::Err {
                ok: false,
                code: BotOpenWorkErrorCode::ReceiptsFull,
                error: "Too many work changes are waiting for their retry window to expire.".to_owned(),
                snapshot: Some(project(&current, at)),
            });
        }

        let res: Result<(String, String, Option<StoredItem>, bool, Option<BotOpenWorkStopReceipt>, bool), WorkRefusal> =
            match command {
                BotOpenWorkMutation::Add { expected_revision, title, note, .. } => {
                    if expected_revision != &current.revision {
                        Err(WorkRefusal(
                            BotOpenWorkErrorCode::Stale,
                            "Open work changed. Review the current list and try again.".to_owned(),
                        ))
                    } else {
                        let trimmed_title = title.trim().to_owned();
                        {
                            let norm_title = normalize_title_key(&trimmed_title);
                            let logical_key = origin
                                .as_ref()
                                .map(|o| digest_value(&json!({ "source": &o.source, "title": &norm_title })));
                            let existing = logical_key.as_ref().and_then(|lk| {
                                next.items.iter().find(|c| {
                                    c.logical_key.as_deref() == Some(lk.as_str())
                                        || match (&origin, &c.source) {
                                            (
                                                Some(BotOpenWorkOrigin {
                                                    source:
                                                        BotOpenWorkSource::Peer {
                                                            exchange_id: e1,
                                                            role: r1,
                                                            peer_bot_id: p1,
                                                            ..
                                                        },
                                                    ..
                                                }),
                                                BotOpenWorkSource::Peer {
                                                    exchange_id: e2,
                                                    role: r2,
                                                    peer_bot_id: p2,
                                                    ..
                                                },
                                            ) => {
                                                e1 == e2
                                                    && r1 == r2
                                                    && p1 == p2
                                                    && normalize_title_key(&c.title) == norm_title
                                            }
                                            _ => false,
                                        }
                                })
                            });
                            if let Some(ex) = existing {
                                let receipt = Receipt {
                                    mutation_id: command.mutation_id().to_owned(),
                                    signature,
                                    item_id: ex.id.clone(),
                                    expires_at: at + BOT_OPEN_WORK_STORE_LIMITS.receipt_ms,
                                    after_revision: ex.revision.clone(),
                                    before: None,
                                    undoable: false,
                                    stop: None,
                                    stop_and_dismiss: None,
                                };
                                next.receipts.push(receipt.clone());
                                next.revision = (self.id)();
                                self.save(&next, None)?;
                                return Ok(self.make_ok(&next, &receipt, false));
                            }
                            let item_id = (self.id)();
                            let item_rev = (self.id)();
                            let source = origin
                                .as_ref()
                                .map(|o| o.source.clone())
                                .unwrap_or(BotOpenWorkSource::Person { submission_id: None, entry_id: None });
                            let mut links = Vec::new();
                            if let (Some(sub), Some(ent)) = (source.submission_id(), source.entry_id()) {
                                links.push(BotOpenWorkLink::Source {
                                    submission_id: sub.to_owned(),
                                    entry_id: ent.to_owned(),
                                });
                            }
                            match &source {
                                BotOpenWorkSource::Peer { exchange_id, peer_bot_id, .. } => {
                                    links.push(BotOpenWorkLink::Peer {
                                        exchange_id: exchange_id.clone(),
                                        peer_bot_id: peer_bot_id.clone(),
                                    });
                                }
                                BotOpenWorkSource::Routine { routine_id, run_id, .. } => {
                                    links.push(BotOpenWorkLink::Routine {
                                        routine_id: routine_id.clone(),
                                        run_id: run_id.clone(),
                                    });
                                }
                                BotOpenWorkSource::Person { .. } => {}
                            }
                            next.items.push(StoredItem {
                                id: item_id.clone(),
                                revision: item_rev.clone(),
                                title: trimmed_title,
                                note: note.clone().unwrap_or_default(),
                                state: BotOpenWorkState::Open,
                                waiting_reason: None,
                                created_at: at,
                                updated_at: at,
                                source,
                                links,
                                completion: None,
                                last_stop: None,
                                logical_key,
                                peer_managed_revision: None,
                                peer_outcome_reserve: None,
                            });
                            Ok((item_id, item_rev, None, true, None, false))
                        }
                    }
                }
                BotOpenWorkMutation::Undo { undo_of, expected_revision, .. } => {
                    let Some(undone) = current.receipts.iter().find(|r| r.mutation_id == *undo_of) else {
                        return Ok(BotOpenWorkResult::Err {
                            ok: false,
                            code: BotOpenWorkErrorCode::UndoExpired,
                            error: "This change can no longer be undone.".to_owned(),
                            snapshot: Some(project(&current, at)),
                        });
                    };
                    if !undone.undoable {
                        Err(WorkRefusal(
                            BotOpenWorkErrorCode::UndoExpired,
                            "This change can no longer be undone.".into(),
                        ))
                    } else if undone.expires_at <= at {
                        Err(WorkRefusal(BotOpenWorkErrorCode::UndoExpired, "This change's Undo window expired.".into()))
                    } else {
                        let idx = next.items.iter().position(|c| c.id == undone.item_id);
                        match idx {
                            Some(i)
                                if next.items[i].revision == undone.after_revision
                                    && *expected_revision == undone.after_revision
                                    && !pending_stop(&next.items[i]) =>
                            {
                                let mut restored = match &undone.before {
                                    Some(b) => b.clone(),
                                    None => {
                                        let mut cur = next.items[i].clone();
                                        cur.state = BotOpenWorkState::Dismissed;
                                        cur
                                    }
                                };
                                if restored.state != BotOpenWorkState::Waiting {
                                    restored.waiting_reason = None;
                                }
                                if restored.state != BotOpenWorkState::Done {
                                    restored.completion = None;
                                }
                                restored.revision = (self.id)();
                                restored.updated_at = at;
                                restored.peer_outcome_reserve = None;
                                let item_id = restored.id.clone();
                                let item_rev = restored.revision.clone();
                                next.items[i] = restored;
                                Ok((item_id, item_rev, None, false, None, false))
                            }
                            _ => Err(WorkRefusal(
                                BotOpenWorkErrorCode::UndoConflict,
                                "This item changed after that action. Undo would overwrite a later change.".into(),
                            )),
                        }
                    }
                }
                BotOpenWorkMutation::Edit { id, expected_revision, patch, .. } => {
                    if let Some(found) = next.items.iter_mut().find(|c| c.id == *id) {
                        if found.revision != *expected_revision {
                            Err(WorkRefusal(
                                BotOpenWorkErrorCode::Stale,
                                "This work item changed. Review it and try again.".into(),
                            ))
                        } else if pending_stop(found) {
                            Err(WorkRefusal(
                                BotOpenWorkErrorCode::Unavailable,
                                "This item's Stop is still being confirmed. Retry that action first.".into(),
                            ))
                        } else {
                            let mut before = found.clone();
                            before.peer_outcome_reserve = None;
                            found.peer_outcome_reserve = None;
                            if let Some(t) = &patch.title {
                                found.title = t.trim().to_owned();
                            }
                            if let Some(n) = &patch.note {
                                found.note = n.clone();
                            }
                            if let Some(s) = patch.state {
                                found.state = s;
                            }
                            if let Some(w) = &patch.waiting_reason {
                                found.waiting_reason = Some(w.trim().to_owned());
                            }
                            if found.state != BotOpenWorkState::Waiting {
                                found.waiting_reason = None;
                            }
                            if found.state == BotOpenWorkState::Waiting
                                && found.waiting_reason.as_deref().is_none_or(|s| s.trim().is_empty())
                            {
                                Err(WorkRefusal(
                                    BotOpenWorkErrorCode::Invalid,
                                    "Say what this work is waiting for.".into(),
                                ))
                            } else {
                                if found.state == BotOpenWorkState::Done && before.state != BotOpenWorkState::Done {
                                    found.completion =
                                        Some(BotOpenWorkCompletion { by: actor.to_owned(), at, result: None });
                                }
                                if found.state != BotOpenWorkState::Done {
                                    found.completion = None;
                                }
                                found.revision = (self.id)();
                                found.updated_at = at;
                                Ok((found.id.clone(), found.revision.clone(), Some(before), true, None, false))
                            }
                        }
                    } else {
                        Err(WorkRefusal(
                            BotOpenWorkErrorCode::NotFound,
                            "This work item is no longer available.".into(),
                        ))
                    }
                }
                BotOpenWorkMutation::Dismiss { id, expected_revision, .. }
                | BotOpenWorkMutation::Stop { id, expected_revision, .. }
                | BotOpenWorkMutation::StopAndDismiss { id, expected_revision, .. } => {
                    let is_stop = matches!(
                        command,
                        BotOpenWorkMutation::Stop { .. } | BotOpenWorkMutation::StopAndDismiss { .. }
                    );
                    let is_stop_and_dismiss = matches!(command, BotOpenWorkMutation::StopAndDismiss { .. });
                    let is_dismiss = matches!(command, BotOpenWorkMutation::Dismiss { .. });
                    if let Some(found) = next.items.iter_mut().find(|c| c.id == *id) {
                        if found.revision != *expected_revision {
                            Err(WorkRefusal(
                                BotOpenWorkErrorCode::Stale,
                                "This work item changed. Review it and try again.".into(),
                            ))
                        } else if pending_stop(found) {
                            Err(WorkRefusal(
                                BotOpenWorkErrorCode::Unavailable,
                                "This item's Stop is still being confirmed. Retry that action first.".into(),
                            ))
                        } else {
                            let mut before = found.clone();
                            before.peer_outcome_reserve = None;
                            found.peer_outcome_reserve = None;
                            if is_dismiss {
                                found.state = BotOpenWorkState::Dismissed;
                                found.waiting_reason = None;
                                found.completion = None;
                            }
                            let stop_receipt = if is_stop {
                                let r = BotOpenWorkStopReceipt {
                                    mutation_id: command.mutation_id().to_owned(),
                                    state: "requested".to_owned(),
                                    requested_at: at,
                                    finished_at: None,
                                    reason: None,
                                };
                                found.last_stop = Some(r.clone());
                                Some(r)
                            } else {
                                None
                            };
                            found.revision = (self.id)();
                            found.updated_at = at;
                            Ok((
                                found.id.clone(),
                                found.revision.clone(),
                                if is_stop { None } else { Some(before) },
                                !is_stop,
                                stop_receipt,
                                is_stop_and_dismiss,
                            ))
                        }
                    } else {
                        Err(WorkRefusal(
                            BotOpenWorkErrorCode::NotFound,
                            "This work item is no longer available.".into(),
                        ))
                    }
                }
            };

        let (item_id, after_revision, before, undoable, stop, stop_and_dismiss) = res?;

        let receipt = Receipt {
            mutation_id: command.mutation_id().to_owned(),
            signature: signature.clone(),
            item_id,
            expires_at: at + BOT_OPEN_WORK_STORE_LIMITS.receipt_ms,
            after_revision,
            before,
            undoable,
            stop,
            stop_and_dismiss: stop_and_dismiss.then_some(true),
        };
        next.receipts.push(receipt.clone());
        next.revision = (self.id)();
        prune(&mut next, at)?;
        // The public parser decides what is kept, so nothing stored can fail to load again.
        parse_bot_open_work_snapshot(&json!(project(&next, at)))?;
        self.save(&next, None)?;
        Ok(self.make_ok(&next, &receipt, false))
    }

    /// Acknowledge a pending Stop mutation with its host outcome.
    pub fn acknowledge_stop(
        &self,
        bot_id: &str,
        mutation_id: &str,
        state_str: &str,
        reason: Option<String>,
    ) -> Result<BotOpenWorkResult, String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load(bot_id).map_err(Failure::message)?;
        let Some(rec_idx) = state.receipts.iter().position(|r| r.mutation_id == mutation_id && r.stop.is_some()) else {
            return Ok(BotOpenWorkResult::Err {
                ok: false,
                code: BotOpenWorkErrorCode::NotFound,
                error: "This Stop is no longer available.".to_owned(),
                snapshot: Some(project(&state, (self.now)())),
            });
        };
        let Some(existing_stop) = state.receipts[rec_idx].stop.as_ref() else {
            return Ok(BotOpenWorkResult::Err {
                ok: false,
                code: BotOpenWorkErrorCode::NotFound,
                error: "This Stop is no longer available.".to_owned(),
                snapshot: Some(project(&state, (self.now)())),
            });
        };
        let stop_state = existing_stop.state.clone();
        let stop_requested_at = existing_stop.requested_at;
        if stop_state != "requested" && stop_state != "uncertain" {
            let rec = state.receipts[rec_idx].clone();
            return Ok(self.make_ok(&state, &rec, true));
        }
        let target_item_id = state.receipts[rec_idx].item_id.clone();
        let expected_rev = state.receipts[rec_idx].after_revision.clone();
        let stop_and_dismiss = state.receipts[rec_idx].stop_and_dismiss == Some(true);
        let Some(item_idx) = state.items.iter().position(|i| {
            i.id == target_item_id
                && i.revision == expected_rev
                && i.last_stop.as_ref().map(|s| s.mutation_id.as_str()) == Some(mutation_id)
        }) else {
            return Ok(BotOpenWorkResult::Err {
                ok: false,
                code: BotOpenWorkErrorCode::Stale,
                error: "The work item changed before Stop was confirmed.".to_owned(),
                snapshot: Some(project(&state, (self.now)())),
            });
        };
        let at = (self.now)();
        let finished_at = (state_str != "uncertain" && state_str != "requested").then_some(at);
        let updated_stop = BotOpenWorkStopReceipt {
            mutation_id: mutation_id.to_owned(),
            state: state_str.to_owned(),
            requested_at: stop_requested_at,
            finished_at,
            reason,
        };
        state.receipts[rec_idx].stop = Some(updated_stop.clone());
        state.items[item_idx].last_stop = Some(updated_stop);
        if stop_and_dismiss && matches!(state_str, "stopped" | "already_finished" | "not_running") {
            state.items[item_idx].state = BotOpenWorkState::Dismissed;
            state.items[item_idx].waiting_reason = None;
            state.items[item_idx].completion = None;
        }
        let new_item_rev = (self.id)();
        state.items[item_idx].revision = new_item_rev.clone();
        state.items[item_idx].updated_at = at;
        state.receipts[rec_idx].after_revision = new_item_rev;
        state.revision = (self.id)();
        if let Err(WorkRefusal(code, error)) = prune(&mut state, at) {
            return Ok(BotOpenWorkResult::Err { ok: false, code, error, snapshot: Some(project(&state, at)) });
        }
        let rec = state.receipts[rec_idx].clone();
        self.save(&state, None).map_err(Failure::message)?;
        Ok(self.make_ok(&state, &rec, false))
    }

    /// Reserve an active slot for a peer exchange before admission.
    pub fn reserve_peer(
        &self,
        bot_id: &str,
        input: PeerReservationInput,
        guard: Option<&dyn PublicationGuard>,
    ) -> Result<(), String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(g) = guard {
            g.assert_current()?;
        }
        let mut state = self.load(bot_id).map_err(Failure::message)?;
        if let Some(item) = state.items.iter().find(
            |i| matches!(&i.source, BotOpenWorkSource::Peer { exchange_id, .. } if exchange_id == &input.exchange_id),
        ) {
            if let BotOpenWorkSource::Peer { peer_bot_id, role, .. } = &item.source
                && peer_bot_id == &input.peer_bot_id
                && role == &input.role
            {
                return Ok(());
            }
            return Err("The peer work item belongs to another source.".to_owned());
        }
        if let Some(pending) = state.peer_reservations.iter().find(|r| r.exchange_id == input.exchange_id) {
            let saved = PeerReservationInput {
                exchange_id: pending.exchange_id.clone(),
                role: pending.role.clone(),
                peer_bot_id: pending.peer_bot_id.clone(),
                title: pending.title.clone(),
                expires_at: pending.expires_at,
                submission_id: pending.submission_id.clone(),
                entry_id: pending.entry_id.clone(),
            };
            if saved != input {
                return Err("The peer work reservation changed its exact source.".to_owned());
            }
            return Ok(());
        }
        let id_digest = digest_value(&json!({ "botId": bot_id, "exchangeId": &input.exchange_id }));
        state.peer_reservations.push(PeerReservation {
            capacity_reserve: " ".repeat(4096),
            exchange_id: input.exchange_id,
            item_id: format!("peer_work_{}", &id_digest[..48]),
            role: input.role,
            peer_bot_id: input.peer_bot_id,
            title: input.title,
            expires_at: input.expires_at,
            submission_id: input.submission_id,
            entry_id: input.entry_id,
        });
        prune(&mut state, (self.now)()).map_err(|WorkRefusal(_, m)| m)?;
        check_state(&state, bot_id)?;
        self.save(&state, guard).map_err(Failure::message)
    }

    /// Activate a reserved peer work slot into a visible `waiting` item.
    pub fn activate_peer(
        &self,
        bot_id: &str,
        exchange_id: &str,
        source: Option<(String, String)>,
        guard: Option<&dyn PublicationGuard>,
    ) -> Result<(), String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(g) = guard {
            g.assert_current()?;
        }
        let mut state = self.load(bot_id).map_err(Failure::message)?;
        if let Some(existing) = state
            .items
            .iter_mut()
            .find(|i| matches!(&i.source, BotOpenWorkSource::Peer { exchange_id: ex, .. } if ex == exchange_id))
        {
            if let Some((sub, ent)) = source
                && let BotOpenWorkSource::Peer { submission_id, entry_id, .. } = &mut existing.source
                && (submission_id.is_none() || entry_id.is_none())
            {
                let managed = existing.peer_managed_revision.as_deref() == Some(existing.revision.as_str());
                *submission_id = Some(sub);
                *entry_id = Some(ent);
                existing.revision = (self.id)();
                if managed {
                    existing.peer_managed_revision = Some(existing.revision.clone());
                }
                existing.updated_at = (self.now)();
                state.revision = (self.id)();
                check_state(&state, bot_id)?;
                self.save(&state, guard).map_err(Failure::message)?;
            }
            return Ok(());
        }
        let Some(pos) = state.peer_reservations.iter().position(|r| r.exchange_id == exchange_id) else {
            if state.receipts.iter().any(|r| {
                r.before.as_ref().is_some_and(
                    |b| matches!(&b.source, BotOpenWorkSource::Peer { exchange_id: ex, .. } if ex == exchange_id),
                )
            }) {
                return Ok(());
            }
            return Err("This peer work has no reserved item slot.".to_owned());
        };
        let reservation = state.peer_reservations.remove(pos);
        let at = (self.now)();
        let rev = (self.id)();
        let (submission_id, entry_id) = match source {
            Some((s, e)) => (Some(s), Some(e)),
            None => (reservation.submission_id, reservation.entry_id),
        };
        state.items.push(StoredItem {
            id: reservation.item_id,
            revision: rev.clone(),
            title: reservation.title,
            note: String::new(),
            state: BotOpenWorkState::Waiting,
            waiting_reason: Some("Waiting for the linked Bot exchange".to_owned()),
            created_at: at,
            updated_at: at,
            source: BotOpenWorkSource::Peer {
                exchange_id: exchange_id.to_owned(),
                role: reservation.role,
                peer_bot_id: reservation.peer_bot_id.clone(),
                submission_id,
                entry_id,
            },
            links: vec![BotOpenWorkLink::Peer {
                exchange_id: exchange_id.to_owned(),
                peer_bot_id: reservation.peer_bot_id,
            }],
            completion: None,
            last_stop: None,
            logical_key: None,
            peer_managed_revision: Some(rev),
            peer_outcome_reserve: Some(" ".repeat(1024)),
        });
        state.revision = (self.id)();
        prune(&mut state, at).map_err(|WorkRefusal(_, m)| m)?;
        check_state(&state, bot_id)?;
        self.save(&state, guard).map_err(Failure::message)
    }

    /// Complete a peer-managed item without overwriting any later person edit.
    pub fn complete_peer(
        &self,
        bot_id: &str,
        exchange_id: &str,
        outcome: &str,
        at: i64,
        guard: Option<&dyn PublicationGuard>,
    ) -> Result<(), String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(g) = guard {
            g.assert_current()?;
        }
        let mut state = self.load(bot_id).map_err(Failure::message)?;
        let Some(item) = state
            .items
            .iter_mut()
            .find(|i| matches!(&i.source, BotOpenWorkSource::Peer { exchange_id: ex, .. } if ex == exchange_id))
        else {
            return Ok(());
        };
        if item.peer_managed_revision.as_deref() != Some(item.revision.as_str())
            || item.state != BotOpenWorkState::Waiting
            || pending_stop(item)
        {
            return Ok(());
        }
        item.peer_outcome_reserve = None;
        if outcome == "completed" {
            item.state = BotOpenWorkState::Done;
            item.waiting_reason = None;
            item.completion = Some(BotOpenWorkCompletion { by: "bot".to_owned(), at, result: None });
        } else {
            if item.waiting_reason.as_deref() == Some("Review the linked Bot exchange") {
                return Ok(());
            }
            item.waiting_reason = Some("Review the linked Bot exchange".to_owned());
        }
        let new_rev = (self.id)();
        item.revision = new_rev.clone();
        item.peer_managed_revision = Some(new_rev);
        item.updated_at = (self.now)();
        state.revision = (self.id)();
        prune(&mut state, (self.now)()).map_err(|WorkRefusal(_, m)| m)?;
        check_state(&state, bot_id)?;
        self.save(&state, guard).map_err(Failure::message)
    }

    /// List active peer reservations.
    pub fn peer_reservations(&self, bot_id: &str) -> Result<Vec<PeerReservation>, String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load(bot_id).map_err(Failure::message)?.peer_reservations)
    }

    /// Discard a peer reservation by exchange id.
    pub fn discard_peer_reservation(&self, bot_id: &str, exchange_id: &str) -> Result<(), String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load(bot_id).map_err(Failure::message)?;
        let before = state.peer_reservations.len();
        state.peer_reservations.retain(|r| r.exchange_id != exchange_id);
        if state.peer_reservations.len() != before {
            self.save(&state, None).map_err(Failure::message)?;
        }
        Ok(())
    }

    /// Release an expired peer reservation.
    pub fn release_peer_reservation(&self, bot_id: &str, exchange_id: &str, expires_at: i64) -> Result<(), String> {
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load(bot_id).map_err(Failure::message)?;
        let now = (self.now)();
        if state
            .peer_reservations
            .iter()
            .any(|r| r.exchange_id == exchange_id && r.expires_at == expires_at && expires_at <= now)
        {
            state.peer_reservations.retain(|r| r.exchange_id != exchange_id);
            self.save(&state, None).map_err(Failure::message)?;
        }
        Ok(())
    }

    /// Forget a deleted Bot: fence future writes and remove its `open-work.json`.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.deleted.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned());
        let lock = self.lock_for(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let file = self.file_of(bot_id)?;
        let missing_is_fine = |result: std::io::Result<()>| match result {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        };
        missing_is_fine(fs::remove_file(&file))?;
        match file.parent() {
            Some(directory) => missing_is_fine(File::open(directory).and_then(|directory| directory.sync_all())),
            None => Ok(()),
        }
    }
}
