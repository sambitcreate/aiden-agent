//! Port of `main/services/aiden-remote-bot-allowed.ts` (contract revision 57, `bot:allowed`).
//!
//! Paginated, immutable per-device+Bot display snapshots with 120s TTL, 64 global / 4 per-device
//! / 8 MiB aggregate byte limits, per-Bot serialization lanes, and secret redaction.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::bot::session::{parse_bot_allowed_cursor, parse_bot_allowed_entry_id, parse_bot_allowed_list};
use aiden_remote_proto::bot::{BOT_ALLOWED_PAGE_SIZE, without_bot_handoff_controls};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tokio::sync::Mutex as AsyncMutex;

const SNAPSHOT_TTL_MS: i64 = 120_000;
const MAX_SNAPSHOTS: usize = 64;
const MAX_DEVICE_SNAPSHOTS: usize = 4;
const MAX_SNAPSHOT_BYTES: usize = 8 * 1_024 * 1_024;

/// One Bot allow-list row from the host's rulebook + folder grants (`BotAllowedEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAllowedSourceEntry {
    /// Entry id (`rule_...` or `folder_...`).
    pub id: String,
    /// Owning Bot id.
    pub bot_id: String,
    /// `"folder"` or `"rule"`.
    pub kind: String,
    /// Human-readable description.
    pub what: String,
    /// RFC 3339 creation timestamp.
    pub created_at: String,
    /// Use count (rules only).
    pub uses: u64,
    /// Last-used RFC 3339 timestamp (rules with `uses > 0` only).
    pub last_used_at: Option<String>,
}

/// Host port backing [`AidenRemoteBotAllowList`] (`Pick<BotAllowList, "list" | "remove">`).
pub trait BotAllowListSource: Send + Sync {
    /// Lists all rules and folder grants for `bot_id`.
    fn list(&self, bot_id: &str) -> BoxFut<'_, HostResult<Vec<BotAllowedSourceEntry>>>;
    /// Removes one rule or folder grant for `bot_id`.
    fn remove(&self, bot_id: &str, entry_id: &str) -> BoxFut<'_, HostResult<bool>>;
}

/// Port for checking live Bot existence.
pub type BotExistsFn = Arc<dyn Fn(&str) -> BoxFut<'static, bool> + Send + Sync>;

/// Redacts secrets, strips hand-off control characters, collapses whitespace, and clips to 200 scalars.
#[must_use]
pub fn format_allowed_display(value: &str) -> String {
    let cleaned = without_bot_handoff_controls(value);
    let redacted = redact_secret_tokens(&cleaned);
    let collapsed: String = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > 200 {
        let mut s: String = chars[..199].iter().collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}

fn redact_secret_tokens(input: &str) -> String {
    let prefixes = ["sk", "pk", "rk", "xoxa", "xoxb", "xoxp", "xoxr", "ghp", "gho", "ghu", "ghs", "ghr", "AIza"];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let at_word_start = i == 0 || !is_word_byte(bytes[i - 1]);
        if at_word_start {
            let mut matched = None;
            for p in prefixes {
                if bytes[i..].starts_with(p.as_bytes()) {
                    let after = i + p.len();
                    let mut end = after;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-' || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    if end - after >= 12 {
                        matched = Some(end);
                        break;
                    }
                }
            }
            if let Some(end) = matched {
                out.push_str("[redacted]");
                i = end;
                continue;
            }
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn project_entry(entry: &BotAllowedSourceEntry) -> Value {
    let mut obj = Object::new();
    obj.insert("id", entry.id.as_str().into());
    obj.insert("what", format_allowed_display(&entry.what).into());
    obj.insert("addedAt", entry.created_at.as_str().into());
    if entry.kind == "folder" {
        obj.insert("kind", "folder".into());
    } else {
        obj.insert("kind", "rule".into());
        obj.insert("uses", Value::from(entry.uses as f64));
        if entry.uses > 0
            && let Some(last) = &entry.last_used_at
        {
            obj.insert("lastUsedAt", last.as_str().into());
        }
    }
    Value::Object(obj)
}

#[derive(Clone)]
struct Snapshot {
    id: u64,
    device_id: String,
    bot_id: String,
    entries: Vec<Value>,
    expires_at: i64,
    bytes: usize,
    cursors: HashMap<usize, String>,
}

struct CursorRecord {
    snapshot_id: u64,
    offset: usize,
}

#[derive(Default)]
struct CacheState {
    next_id: u64,
    order: VecDeque<u64>,
    snapshots: HashMap<u64, Snapshot>,
    cursors: HashMap<String, CursorRecord>,
    held_bytes: usize,
    observed_time: i64,
}

impl CacheState {
    fn forget(&mut self, snapshot_id: u64) {
        if let Some(snap) = self.snapshots.remove(&snapshot_id) {
            self.held_bytes = self.held_bytes.saturating_sub(snap.bytes);
            for token in snap.cursors.values() {
                self.cursors.remove(token);
            }
            self.order.retain(|&id| id != snapshot_id);
        }
    }

    fn prune(&mut self, now: i64) {
        let expired: Vec<u64> = self.snapshots.iter().filter(|(_, s)| s.expires_at <= now).map(|(&id, _)| id).collect();
        for id in expired {
            self.forget(id);
        }
    }

    fn invalidate(&mut self, device_id: &str, bot_id: &str) {
        let doomed: Vec<u64> = self
            .snapshots
            .iter()
            .filter(|(_, s)| s.device_id == device_id && s.bot_id == bot_id)
            .map(|(&id, _)| id)
            .collect();
        for id in doomed {
            self.forget(id);
        }
    }

    /// An unguessable, unused cursor. A cursor is bound to its device and Bot as well, but it must
    /// not let one device count or predict another's pages.
    fn next_cursor_token(&self) -> HostResult<String> {
        loop {
            let mut raw = [0u8; 32];
            OsRandom.fill(&mut raw).map_err(|_| HostError::msg("The allow list cursor could not be made."))?;
            let token = format!("cur_{}", URL_SAFE_NO_PAD.encode(raw));
            if !self.cursors.contains_key(&token) {
                return Ok(token);
            }
        }
    }
}

/// Real production Remote Bot Allow-List service (`createAidenRemoteBotAllowList`).
pub struct AidenRemoteBotAllowList {
    source: Arc<dyn BotAllowListSource>,
    bot_exists: BotExistsFn,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    state: Mutex<CacheState>,
    lanes: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl AidenRemoteBotAllowList {
    /// Constructs a new Remote Bot Allow-List service.
    pub fn new(
        source: Arc<dyn BotAllowListSource>,
        bot_exists: BotExistsFn,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self { source, bot_exists, now, state: Mutex::new(CacheState::default()), lanes: Mutex::new(HashMap::new()) }
    }

    fn lane(&self, bot_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))))
    }

    /// Forgets a lane no other call holds, so Bot ids from requests never accumulate.
    fn leave(&self, bot_id: &str, lane: Arc<AsyncMutex<()>>) {
        let mut map = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        drop(lane);
        if map.get(bot_id).is_some_and(|held| Arc::strong_count(held) == 1) {
            map.remove(bot_id);
        }
    }

    fn monotonic_now(&self) -> i64 {
        let value = (self.now)();
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.observed_time = st.observed_time.max(value);
        st.observed_time
    }

    async fn require_known(&self, bot_id: &str) -> HostResult<()> {
        if !(self.bot_exists)(bot_id).await {
            return Err(HostError::service(ErrorCode::NotFound, "This Bot no longer exists.", 404));
        }
        Ok(())
    }

    fn invalid_cursor() -> HostError {
        ServiceError::new(
            ErrorCode::InvalidRequest,
            "This allow list cursor is invalid or expired. Refresh the list.",
            400,
        )
        .retryable()
        .into()
    }

    fn build_page(st: &mut CacheState, snapshot_id: u64, offset: usize) -> HostResult<Value> {
        let (bot_id, entries, next_offset, total_len, existing_cursor) = {
            let snap = st.snapshots.get(&snapshot_id).ok_or_else(Self::invalid_cursor)?;
            let end = (offset + BOT_ALLOWED_PAGE_SIZE).min(snap.entries.len());
            let entries = snap.entries[offset..end].to_vec();
            let next = offset + entries.len();
            let existing = snap.cursors.get(&next).cloned();
            (snap.bot_id.clone(), entries, next, snap.entries.len(), existing)
        };
        let next_cursor = if next_offset < total_len {
            if let Some(tok) = existing_cursor {
                Some(tok)
            } else {
                let tok = st.next_cursor_token()?;
                if let Some(snap) = st.snapshots.get_mut(&snapshot_id) {
                    snap.cursors.insert(next_offset, tok.clone());
                }
                st.cursors.insert(tok.clone(), CursorRecord { snapshot_id, offset: next_offset });
                Some(tok)
            }
        } else {
            None
        };
        let mut out = Object::new();
        out.insert("botId", bot_id.into());
        out.insert("entries", Value::Array(entries));
        if let Some(c) = next_cursor {
            out.insert("nextCursor", c.into());
        }
        parse_bot_allowed_list(&Value::Object(out)).map_err(|e| HostError::msg(e.message()))
    }

    async fn capture(&self, device_id: &str, bot_id: &str) -> HostResult<Value> {
        let source = self.source.list(bot_id).await?;
        self.require_known(bot_id).await?;
        if source.iter().any(|row| row.bot_id != bot_id) {
            return Err(HostError::service(ErrorCode::InternalError, "The allow list could not be read.", 500));
        }
        let mut entries: Vec<Value> = source.iter().map(project_entry).collect();
        entries.sort_by(|a, b| {
            let a_at = a.get("addedAt").and_then(Value::as_str).unwrap_or("");
            let b_at = b.get("addedAt").and_then(Value::as_str).unwrap_or("");
            let a_id = a.get("id").and_then(Value::as_str).unwrap_or("");
            let b_id = b.get("id").and_then(Value::as_str).unwrap_or("");
            b_at.cmp(a_at).then_with(|| a_id.cmp(b_id))
        });
        let unique: HashSet<&str> = entries.iter().filter_map(|e| e.get("id").and_then(Value::as_str)).collect();
        if unique.len() != entries.len() {
            return Err(HostError::service(ErrorCode::InternalError, "The allow list could not be read.", 500));
        }
        let serialized_bytes = aiden_json::to_string(&Value::Array(entries.clone())).len();
        let cursor_overhead = entries.len().div_ceil(BOT_ALLOWED_PAGE_SIZE) * 128;
        let bytes = serialized_bytes + cursor_overhead;
        if bytes > MAX_SNAPSHOT_BYTES {
            return Err(HostError::service(
                ErrorCode::PayloadTooLarge,
                "This complete allow list is too large to review remotely.",
                413,
            ));
        }
        for chunk in entries.chunks(BOT_ALLOWED_PAGE_SIZE) {
            let check = aiden_json::json!({ "botId": bot_id, "entries": chunk });
            parse_bot_allowed_list(&check).map_err(|e| HostError::msg(e.message()))?;
        }
        let now = self.monotonic_now();
        if entries.len() <= BOT_ALLOWED_PAGE_SIZE {
            return parse_bot_allowed_list(&aiden_json::json!({ "botId": bot_id, "entries": entries }))
                .map_err(|e| HostError::msg(e.message()));
        }
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.prune(now);
        let owned: Vec<u64> = st
            .order
            .iter()
            .copied()
            .filter(|id| st.snapshots.get(id).is_some_and(|s| s.device_id == device_id))
            .collect();
        for id in owned.into_iter().take(
            st.snapshots.values().filter(|s| s.device_id == device_id).count().saturating_sub(MAX_DEVICE_SNAPSHOTS - 1),
        ) {
            st.forget(id);
        }
        while st.snapshots.len() >= MAX_SNAPSHOTS || st.held_bytes + bytes > MAX_SNAPSHOT_BYTES {
            if let Some(oldest) = st.order.front().copied() {
                st.forget(oldest);
            } else {
                break;
            }
        }
        st.next_id += 1;
        let snap_id = st.next_id;
        st.order.push_back(snap_id);
        st.held_bytes += bytes;
        st.snapshots.insert(
            snap_id,
            Snapshot {
                id: snap_id,
                device_id: device_id.to_owned(),
                bot_id: bot_id.to_owned(),
                entries,
                expires_at: now + SNAPSHOT_TTL_MS,
                bytes,
                cursors: HashMap::new(),
            },
        );
        Self::build_page(&mut st, snap_id, 0)
    }

    /// `list(deviceId, botId, cursor?)`.
    pub async fn list(&self, device_id: &str, bot_id: &str, cursor: Option<&str>) -> HostResult<Value> {
        let lane = self.lane(bot_id);
        let guard = lane.lock().await;
        let result = self.list_in_lane(device_id, bot_id, cursor).await;
        drop(guard);
        self.leave(bot_id, lane);
        result
    }

    async fn list_in_lane(&self, device_id: &str, bot_id: &str, cursor: Option<&str>) -> HostResult<Value> {
        let now = self.monotonic_now();
        {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.prune(now);
        }
        self.require_known(bot_id).await?;
        let Some(cursor_str) = cursor else {
            return self.capture(device_id, bot_id).await;
        };
        if parse_bot_allowed_cursor(Some(&Value::from(cursor_str))).is_err() {
            return Err(Self::invalid_cursor());
        }
        let now = self.monotonic_now();
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (snap_id, offset) = {
            let record = st.cursors.get(cursor_str).ok_or_else(Self::invalid_cursor)?;
            let snap = st.snapshots.get(&record.snapshot_id).ok_or_else(Self::invalid_cursor)?;
            if snap.device_id != device_id || snap.bot_id != bot_id || snap.expires_at <= now {
                return Err(Self::invalid_cursor());
            }
            (snap.id, record.offset)
        };
        Self::build_page(&mut st, snap_id, offset)
    }

    /// `remove(deviceId, botId, entryId)`.
    pub async fn remove(&self, device_id: &str, bot_id: &str, entry_id: &str) -> HostResult<Value> {
        let lane = self.lane(bot_id);
        let guard = lane.lock().await;
        let result = self.remove_in_lane(device_id, bot_id, entry_id).await;
        drop(guard);
        self.leave(bot_id, lane);
        result
    }

    async fn remove_in_lane(&self, device_id: &str, bot_id: &str, entry_id: &str) -> HostResult<Value> {
        self.require_known(bot_id).await?;
        if parse_bot_allowed_entry_id(Some(&Value::from(entry_id))).is_err() {
            return Err(HostError::service(ErrorCode::InvalidRequest, "This allow list entry is invalid.", 400));
        }
        self.source.remove(bot_id, entry_id).await?;
        {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.invalidate(device_id, bot_id);
        }
        self.capture(device_id, bot_id).await
    }
}
