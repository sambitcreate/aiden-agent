//! The one way a Bot message reaches the person (`main/services/bot-delivery/funnel.ts` and
//! `funnel-main.ts`): a durable row in `<profile>/bots/<dir>/deliveries.json`, then the Mac
//! banner and Telegram. A peer-owned routine final is suppressed before the delivery log is read.
//!
//! Routine results are the class ported here; the issue/proposal/digest classes arrive with the
//! Bot surfaces.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::ScheduledTask;

/// The fixed line outside the Mac for a failed routine result (`BOT_ROUTINE_FAILED_PREVIEW`).
pub const BOT_ROUTINE_FAILED_PREVIEW: &str = "I couldn't finish this routine.";
/// Telegram request prefix for classes without a routine fire (`BOT_DELIVERY_REQUEST_PREFIX`).
pub const BOT_DELIVERY_REQUEST_PREFIX: &str = "bot-delivery:";
/// Newest rows kept per Bot (`BOT_DELIVERIES_MAX`).
pub const BOT_DELIVERIES_MAX: usize = 200;

/// One Bot message to deliver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotDeliveryInput {
    pub bot_id: String,
    pub class: String,
    pub dedupe_key: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub routine_task: Option<ScheduledTask>,
    pub request_id: Option<String>,
    pub chat_id: Option<String>,
    pub quiet: Option<bool>,
}

/// What delivering a message did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotDeliveryOutcome {
    Sent,
    Deferred,
    Suppressed,
    Duplicate,
}

/// One durable delivery row (`BotDeliveryRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDeliveryRow {
    pub id: String,
    pub bot_id: String,
    pub class: String,
    pub dedupe_key: String,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub status: String,
    pub created_at: i64,
    pub deliver_after: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_sent_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_sent_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_root_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_settled_at: Option<i64>,
}

/// What the funnel reaches (`createBotDeliveryFunnel` dependencies).
#[async_trait]
pub trait BotDeliveryDeps: Send + Sync {
    /// The profile directory; called only when the delivery log is first touched.
    fn profile_dir(&self) -> PathBuf;
    /// Whether a peer routine final already owns this request (`botPeerHost.ownsFinal`).
    async fn owns_peer_final(&self, _bot_id: &str, _request_id: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// The Mac banner (`mac` in `funnel-main.ts`).
    async fn mac(&self, input: &BotDeliveryInput) -> Result<(), String>;
    /// Telegram (`telegram` in `funnel-main.ts`).
    async fn telegram(&self, input: &BotDeliveryInput) -> Result<(), String>;
    async fn bot_name(&self, _bot_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// Whether that Bot's chat is open in a focused window while the person is at the Mac.
    fn in_front(&self, _bot_id: &str) -> bool {
        false
    }
    fn now_ms(&self) -> i64;
}

/// `botDirectoryName`: non `[A-Za-z0-9_-]` characters become `~xx` UTF-8 bytes.
pub fn bot_directory_name(bot_id: &str) -> String {
    let mut name = String::new();
    for character in bot_id.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            name.push(character);
        } else {
            let mut buffer = [0u8; 4];
            for byte in character.encode_utf8(&mut buffer).as_bytes() {
                name.push_str(&format!("~{byte:02x}"));
            }
        }
    }
    name
}

/// `<profile>/bots/<dir>/deliveries.json`.
pub fn bot_deliveries_path(profile_dir: &Path, bot_id: &str) -> PathBuf {
    profile_dir.join("bots").join(bot_directory_name(bot_id)).join("deliveries.json")
}

/// The one Bot delivery funnel (`createBotDeliveryFunnel`).
pub struct BotDeliveryFunnel<D: BotDeliveryDeps + ?Sized> {
    deps: std::sync::Arc<D>,
    serial: tokio::sync::Mutex<()>,
}

impl<D: BotDeliveryDeps + ?Sized> BotDeliveryFunnel<D> {
    pub fn new(deps: std::sync::Arc<D>) -> Self {
        Self { deps, serial: tokio::sync::Mutex::new(()) }
    }

    fn load(&self, path: &Path, bot_id: &str) -> Vec<BotDeliveryRow> {
        let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
        let mut rows: Vec<BotDeliveryRow> = serde_json::from_str::<Vec<BotDeliveryRow>>(&text)
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.bot_id == bot_id)
            .collect();
        rows.truncate(BOT_DELIVERIES_MAX);
        rows
    }

    fn save(&self, path: &Path, rows: &[BotDeliveryRow]) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let text = serde_json::to_string_pretty(rows).map_err(|error| error.to_string())?;
        aiden_fs::durable::write_file_atomic(path, text.as_bytes(), aiden_fs::durable::WriteAtomic::default())
            .map_err(|error| error.to_string())
    }

    /// Deliver one message: peer final ownership, the durable row, the Mac banner, Telegram.
    pub async fn deliver(&self, input: BotDeliveryInput) -> Result<BotDeliveryOutcome, String> {
        // A peer-owned routine final is suppressed before the delivery log is read or created.
        if input.class == "routine_result"
            && let Some(request_id) = &input.request_id
            && self.deps.owns_peer_final(&input.bot_id, request_id).await?
        {
            return Ok(BotDeliveryOutcome::Suppressed);
        }
        let at = self.deps.now_ms();
        let profile = self.deps.profile_dir();
        let path = bot_deliveries_path(&profile, &input.bot_id);
        let _guard = self.serial.lock().await;
        let rows = self.load(&path, &input.bot_id);
        let stored = rows.iter().find(|row| row.dedupe_key == input.dedupe_key).cloned();
        if let Some(existing) = &stored {
            if existing.suppressed == Some(true) {
                return Ok(BotDeliveryOutcome::Suppressed);
            }
            // Only a row that went out on every channel is a duplicate.
            if existing.sent_at.is_some() {
                return Ok(BotDeliveryOutcome::Duplicate);
            }
        }
        let mut rows = rows;
        // A stored row keeps its decision and its stamps: a retry sends only the channels it owes.
        let row = match stored {
            Some(row) => row,
            None => {
                let quiet = input.quiet == Some(true)
                    || input.routine_task.as_ref().is_some_and(|task| !task.notify)
                    || self.deps.in_front(&input.bot_id);
                let row = BotDeliveryRow {
                    id: uuid::Uuid::new_v4().to_string(),
                    bot_id: input.bot_id.clone(),
                    class: input.class.clone(),
                    dedupe_key: input.dedupe_key.clone(),
                    title: input.title.clone(),
                    body: input.body.clone(),
                    routine_id: input.routine_task.as_ref().map(|task| task.id.clone()),
                    request_id: input.request_id.clone(),
                    status: input.status.clone(),
                    created_at: at,
                    deliver_after: at,
                    released_at: None,
                    suppressed: None,
                    mac_sent_at: None,
                    telegram_sent_at: None,
                    sent_at: None,
                    covered_by: None,
                    quiet: quiet.then_some(true),
                    peer_root_ids: None,
                    peer_settled_at: None,
                };
                rows.insert(0, row.clone());
                rows.truncate(BOT_DELIVERIES_MAX);
                self.save(&path, &rows)?;
                row
            }
        };
        let quiet = row.quiet == Some(true);
        let update_row = |rows: &mut Vec<BotDeliveryRow>, change: &dyn Fn(&mut BotDeliveryRow)| -> Result<(), String> {
            if let Some(entry) = rows.iter_mut().find(|entry| entry.id == row.id) {
                change(entry);
            }
            self.save(&path, rows)
        };
        if quiet {
            update_row(&mut rows, &|entry| entry.sent_at = Some(at))?;
            return Ok(BotDeliveryOutcome::Suppressed);
        }
        if row.mac_sent_at.is_none() {
            self.deps.mac(&input).await?;
            update_row(&mut rows, &|entry| entry.mac_sent_at = Some(at))?;
        }
        if row.telegram_sent_at.is_none() {
            self.deps.telegram(&input).await?;
            update_row(&mut rows, &|entry| entry.telegram_sent_at = Some(at))?;
        }
        update_row(&mut rows, &|entry| entry.sent_at = Some(at))?;
        Ok(BotDeliveryOutcome::Sent)
    }

    /// The rows this Bot kept, newest first (`log.list`).
    pub fn rows(&self, bot_id: &str) -> Vec<BotDeliveryRow> {
        let profile = self.deps.profile_dir();
        self.load(&bot_deliveries_path(&profile, bot_id), bot_id)
    }

    /// The Bot's name for a digest title, or the fallback.
    pub async fn bot_name(&self, bot_id: &str) -> Option<String> {
        self.deps.bot_name(bot_id).await.ok().flatten()
    }

    /// `botDeliveryFunnel().deliver` result for serialized callers.
    pub fn input_for_row(row: &BotDeliveryRow) -> BotDeliveryInput {
        BotDeliveryInput {
            bot_id: row.bot_id.clone(),
            class: row.class.clone(),
            dedupe_key: row.dedupe_key.clone(),
            title: row.title.clone(),
            body: row.body.clone(),
            status: row.status.clone(),
            routine_task: None,
            request_id: row.request_id.clone(),
            chat_id: None,
            quiet: row.quiet,
        }
    }
}

/// `telegramService.deliverBotRoutineResult` input as funnel-main builds it.
pub fn telegram_routine_delivery(input: &BotDeliveryInput) -> (String, String, String, String) {
    let request_id =
        input.request_id.clone().unwrap_or_else(|| format!("{BOT_DELIVERY_REQUEST_PREFIX}{}", input.dedupe_key));
    let text = if input.status == "failed" { BOT_ROUTINE_FAILED_PREVIEW.to_owned() } else { input.body.clone() };
    (input.bot_id.clone(), request_id, input.title.clone(), text)
}

/// `requestAppPath` target a Bot notification click opens: `/bots/<encoded>:<id>/chat`.
pub fn bot_chat_path(bot_id: &str) -> String {
    let mut encoded = String::new();
    for byte in bot_id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')')
        {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("/bots/{encoded}/chat")
}

/// A stored row as a JSON value (for hosts that project the feed).
pub fn rows_json(rows: &[BotDeliveryRow]) -> Value {
    serde_json::to_value(rows).unwrap_or(Value::Null)
}
