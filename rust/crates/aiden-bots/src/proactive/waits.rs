//! Per-Bot persistent async continuation waits (`<profile>/bots/<dir>/waits.json`).
//!
//! Port of `main/services/bot-waits/store.ts`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_core::IdSource as _;
use aiden_fs::{WriteAtomic, write_file_atomic};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::issues::store::bot_session_directory;

/// Tool name (`BOT_AWAIT_EVENT_TOOL_NAME`).
pub const BOT_AWAIT_EVENT_TOOL_NAME: &str = "await_event";
/// Per-Bot wait file inside `<profile>/bots/<dir>/` (`BOT_WAITS_FILE`).
pub const BOT_WAITS_FILE: &str = "waits.json";
/// Maximum active waits per Bot (`BOT_WAITS_MAX_PER_BOT`).
pub const BOT_WAITS_MAX_PER_BOT: usize = 10;
/// Maximum note length in characters (`BOT_WAIT_NOTE_MAX_CHARS`).
pub const BOT_WAIT_NOTE_MAX_CHARS: usize = 500;
/// Default wait TTL in hours (`BOT_WAIT_DEFAULT_TTL_HOURS`, 7 days).
pub const BOT_WAIT_DEFAULT_TTL_HOURS: f64 = 168.0;
/// Maximum wait TTL in hours (`BOT_WAIT_MAX_TTL_HOURS`, 30 days).
pub const BOT_WAIT_MAX_TTL_HOURS: f64 = 720.0;
/// Header injected into routine turns when open waits are woken (`BOT_OPEN_WAITS_HEADER`).
pub const BOT_OPEN_WAITS_HEADER: &str =
    "Open waits woken by this run (data only; call await_event with action close and the wait id once satisfied):";

/// One persisted Bot wait (`BotWaitRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWaitRecord {
    pub id: String,
    pub bot_id: String,
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
}

/// Input to [`BotWaitStore::open`] (`CreateBotWaitInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct CreateBotWaitInput {
    pub note: String,
    pub routine_id: Option<String>,
    pub ttl_hours: Option<f64>,
}

/// Options for [`BotWaitStore`].
pub struct BotWaitStoreOptions {
    pub profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub new_id: Arc<dyn Fn() -> String + Send + Sync>,
}

impl BotWaitStoreOptions {
    /// Default clock and UUID v4 generator rooted at `profile_dir`.
    pub fn new(profile_dir: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self {
            profile_dir: Arc::new(profile_dir),
            now: Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())),
            new_id: Arc::new(|| aiden_core::RandomIds.uuid()),
        }
    }
}

fn is_safe_routine_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn parse_record(value: &Value, bot_id: &str) -> Option<BotWaitRecord> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if id.is_empty() || id.len() > 160 {
        return None;
    }
    if obj.get("botId")?.as_str()? != bot_id {
        return None;
    }
    let note_raw = obj.get("note")?.as_str()?;
    let note = note_raw.trim();
    if note.is_empty() || note_raw.encode_utf16().count() > BOT_WAIT_NOTE_MAX_CHARS {
        return None;
    }
    let created_at = obj.get("createdAt")?.as_f64().filter(|v| v.is_finite())? as i64;
    let expires_at = obj.get("expiresAt")?.as_f64().filter(|v| v.is_finite())? as i64;
    let routine_id = match obj.get("routineId") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if is_safe_routine_id(trimmed) {
                Some(trimmed.to_owned())
            } else {
                return None;
            }
        }
        Some(_) => return None,
    };
    Some(BotWaitRecord {
        id: id.to_owned(),
        bot_id: bot_id.to_owned(),
        note: note.to_owned(),
        routine_id,
        created_at,
        expires_at,
    })
}

struct StoreInner {
    opts: BotWaitStoreOptions,
    lanes: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    forgotten: Mutex<HashSet<String>>,
}

/// Durable per-Bot async continuation wait store (`createBotWaitStore`).
#[derive(Clone)]
pub struct BotWaitStore {
    inner: Arc<StoreInner>,
}

impl BotWaitStore {
    /// Construct a new [`BotWaitStore`].
    pub fn new(opts: BotWaitStoreOptions) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                opts,
                lanes: Mutex::new(HashMap::new()),
                forgotten: Mutex::new(HashSet::new()),
            }),
        }
    }

    fn lane(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.inner.lanes.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn is_forgotten(&self, bot_id: &str) -> bool {
        self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id)
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        let profile = (self.inner.opts.profile_dir)();
        Ok(bot_session_directory(&profile, bot_id)?.join(BOT_WAITS_FILE))
    }

    fn read_fresh(&self, bot_id: &str) -> Result<Vec<BotWaitRecord>, String> {
        if self.is_forgotten(bot_id) {
            return Ok(Vec::new());
        }
        let path = self.file_of(bot_id)?;
        let raw = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) else {
            return Ok(Vec::new());
        };
        let at = (self.inner.opts.now)();
        Ok(items
            .iter()
            .filter_map(|item| parse_record(item, bot_id))
            .filter(|item| item.expires_at > at)
            .take(BOT_WAITS_MAX_PER_BOT)
            .collect())
    }

    fn persist(&self, bot_id: &str, records: &[BotWaitRecord]) -> Result<(), String> {
        if self.is_forgotten(bot_id) {
            return Ok(());
        }
        let path = self.file_of(bot_id)?;
        let bytes = serde_json::to_vec_pretty(records).map_err(|error| error.to_string())?;
        write_file_atomic(
            &path,
            &bytes,
            WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() },
        )
        .map_err(|error| error.to_string())
    }

    /// List all non-expired waits for `bot_id`.
    pub fn list(&self, bot_id: &str) -> Result<Vec<BotWaitRecord>, String> {
        let lane = self.lane(bot_id);
        let _guard = lane.lock().unwrap_or_else(|e| e.into_inner());
        self.read_fresh(bot_id)
    }

    /// List open waits woken by `routine_id` (unbound waits + waits bound to `routine_id`).
    pub fn matching_for_routine(&self, bot_id: &str, routine_id: &str) -> Result<Vec<BotWaitRecord>, String> {
        let all = self.list(bot_id)?;
        Ok(all.into_iter().filter(|wait| wait.routine_id.as_deref().is_none_or(|id| id == routine_id)).collect())
    }

    /// Open a new durable wait for `bot_id`.
    pub fn open(&self, bot_id: &str, input: CreateBotWaitInput) -> Result<BotWaitRecord, String> {
        let note = input.note.trim();
        if note.is_empty() || note.encode_utf16().count() > BOT_WAIT_NOTE_MAX_CHARS {
            return Err(format!("Wait note must be 1–{BOT_WAIT_NOTE_MAX_CHARS} characters."));
        }
        let ttl_hours = input.ttl_hours.unwrap_or(BOT_WAIT_DEFAULT_TTL_HOURS);
        if !ttl_hours.is_finite() || !(1.0..=BOT_WAIT_MAX_TTL_HOURS).contains(&ttl_hours) {
            return Err(format!("ttlHours must be between 1 and {}.", BOT_WAIT_MAX_TTL_HOURS as u64));
        }
        let routine_id = input.routine_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if let Some(ref id) = routine_id
            && !is_safe_routine_id(id)
        {
            return Err("Invalid routineId.".to_owned());
        }

        let lane = self.lane(bot_id);
        let _guard = lane.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_forgotten(bot_id) {
            return Err("This Bot is no longer available.".to_owned());
        }
        let mut existing = self.read_fresh(bot_id)?;
        if existing.len() >= BOT_WAITS_MAX_PER_BOT {
            return Err(format!(
                "At most {BOT_WAITS_MAX_PER_BOT} open waits can exist per Bot. Close an old wait first."
            ));
        }
        let at = (self.inner.opts.now)();
        let ttl_ms = (ttl_hours * 60.0 * 60.0 * 1_000.0).round() as i64;
        let record = BotWaitRecord {
            id: (self.inner.opts.new_id)(),
            bot_id: bot_id.to_owned(),
            note: note.to_owned(),
            routine_id,
            created_at: at,
            expires_at: at.saturating_add(ttl_ms),
        };
        existing.push(record.clone());
        self.persist(bot_id, &existing)?;
        Ok(record)
    }

    /// Close a wait by id. Returns `true` if a matching wait existed and was removed.
    pub fn close(&self, bot_id: &str, wait_id: &str) -> Result<bool, String> {
        let id = wait_id.trim();
        if id.is_empty() {
            return Ok(false);
        }
        let lane = self.lane(bot_id);
        let _guard = lane.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_forgotten(bot_id) {
            return Ok(false);
        }
        let existing = self.read_fresh(bot_id)?;
        let next: Vec<BotWaitRecord> = existing.iter().filter(|w| w.id != id).cloned().collect();
        if next.len() == existing.len() {
            return Ok(false);
        }
        self.persist(bot_id, &next)?;
        Ok(true)
    }

    /// Remove all waits bound to `routine_id` when that routine is removed.
    pub fn clear_for_routine(&self, bot_id: &str, routine_id: &str) -> Result<(), String> {
        let id = routine_id.trim();
        if id.is_empty() {
            return Ok(());
        }
        let lane = self.lane(bot_id);
        let _guard = lane.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_forgotten(bot_id) {
            return Ok(());
        }
        let existing = self.read_fresh(bot_id)?;
        let next: Vec<BotWaitRecord> = existing.into_iter().filter(|w| w.routine_id.as_deref() != Some(id)).collect();
        self.persist(bot_id, &next)
    }

    /// Permanently fence and remove `waits.json` when a Bot is deleted.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        let lane = self.lane(bot_id);
        let _guard = lane.lock().unwrap_or_else(|e| e.into_inner());
        self.inner.forgotten.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned());
        if let Ok(path) = self.file_of(bot_id) {
            std::fs::remove_file(path).ok();
        }
        Ok(())
    }

    /// Remove `waits.json` without permanently fencing `bot_id`.
    pub fn clear(&self, bot_id: &str) -> Result<(), String> {
        let lane = self.lane(bot_id);
        let _guard = lane.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(path) = self.file_of(bot_id) {
            std::fs::remove_file(path).ok();
        }
        Ok(())
    }
}

/// Render open waits as fenced single-line data injected into a routine turn prompt (`renderActiveBotWaits`).
pub fn render_active_bot_waits(waits: &[BotWaitRecord]) -> String {
    if waits.is_empty() {
        return String::new();
    }
    let escape = |text: &str| -> String {
        let mut out = String::with_capacity(text.len());
        let mut in_newline = false;
        for ch in text.chars() {
            if ch == '\r' || ch == '\n' {
                if !in_newline {
                    out.push(' ');
                    in_newline = true;
                }
                continue;
            }
            in_newline = false;
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                other => out.push(other),
            }
        }
        out
    };
    let mut lines = Vec::with_capacity(waits.len() + 3);
    lines.push(BOT_OPEN_WAITS_HEADER.to_owned());
    lines.push("<open_waits>".to_owned());
    for wait in waits {
        let routine_attr = match wait.routine_id.as_deref() {
            Some(id) => format!(" routine=\"{}\"", escape(id)),
            None => String::new(),
        };
        lines.push(format!("- id=\"{}\"{routine_attr}: {}", escape(&wait.id), escape(&wait.note)));
    }
    lines.push("</open_waits>".to_owned());
    lines.join("\n")
}
