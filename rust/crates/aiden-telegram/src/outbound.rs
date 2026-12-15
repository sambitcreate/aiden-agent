//! Assistant-authored Telegram-native reply actions (buttons, attachments, voice)
//! and durable single-use button/callback receipt store.
//! Port of `main/services/telegram/telegram-outbound.ts`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use aiden_fs::{WriteAtomic, write_file_atomic};
use aiden_shared::js::trim;
use base64::Engine;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bot_api::{TelegramButtonStyle, TelegramInlineKeyboardButton, TelegramInlineKeyboardMarkup};
use crate::markdown::slice_utf16_prefix;

const BUTTON_TTL_MS: i64 = 24 * 60 * 60 * 1_000;
const PENDING_RECEIPT_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
const MAX_STORED_BUTTONS: usize = 500;
const MAX_STORED_RECEIPTS: usize = 500;
const MAX_STORED_STOP_TARGETS: usize = 500;

/// Assistant-authored inline button action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramButtonAction {
    pub label: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_style: Option<TelegramButtonStyle>,
}

/// Route and binding scope fencing a registered Telegram button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramButtonScope {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding_key: Option<String>,
}

/// Durable receipt recording a `/stop` target fence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramStopTargetReceipt {
    pub target_submission_id: Option<String>,
    pub stopped: bool,
    pub updated_at: i64,
}

/// Assistant-authored outbound file attachment directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramOutboundAttachment {
    pub path: String,
    pub caption: Option<String>,
}

/// Assistant-authored outbound voice reply directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramOutboundVoice {
    pub text: String,
    pub lang: Option<String>,
    pub rate: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredTelegramButtonAction {
    label: String,
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_style: Option<TelegramButtonStyle>,
    created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<TelegramButtonScope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredTelegramCallbackReceipt {
    callback_query_id: String,
    token: String,
    action: TelegramButtonAction,
    scope: TelegramButtonScope,
    completed: bool,
    created_at: i64,
    updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ButtonStoreFile {
    version: u32,
    // In insertion order: the oldest entries are the ones pruned after a restart.
    actions: IndexMap<String, StoredTelegramButtonAction>,
    receipts: IndexMap<String, StoredTelegramCallbackReceipt>,
    #[serde(default)]
    stop_targets: IndexMap<String, TelegramStopTargetReceipt>,
}

/// Result of [`TelegramButtonStore::prepare_callback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCallbackReceipt {
    pub action: TelegramButtonAction,
    pub already_completed: bool,
}

fn matches_button_scope(
    stored: Option<&TelegramButtonScope>,
    actual: Option<&TelegramButtonScope>,
    exact: bool,
) -> bool {
    let Some(stored) = stored else {
        let Some(actual) = actual else {
            return true;
        };
        if actual.binding_key.as_deref().is_some_and(|k| !k.is_empty() && k != "unbound") {
            return false;
        }
        return !exact;
    };
    let Some(actual) = actual else {
        return false;
    };
    if let Some(sp) = stored.profile.as_deref()
        && actual.profile.as_deref().unwrap_or("default") != sp
    {
        return false;
    }
    if exact && stored.profile.as_deref().unwrap_or("default") != actual.profile.as_deref().unwrap_or("default") {
        return false;
    }
    if stored.chat_id != actual.chat_id {
        return false;
    }
    if stored.thread_id != actual.thread_id {
        return false;
    }
    if stored.owner_user_id != actual.owner_user_id {
        return false;
    }
    if stored.binding_key.as_deref().unwrap_or("unbound") != actual.binding_key.as_deref().unwrap_or("unbound") {
        return false;
    }
    if exact {
        if stored.message_id != actual.message_id {
            return false;
        }
    } else if stored.message_id.is_some() && stored.message_id != actual.message_id {
        return false;
    }
    true
}

struct ButtonStoreState {
    actions: Vec<(String, StoredTelegramButtonAction)>,
    receipts: Vec<(String, StoredTelegramCallbackReceipt)>,
    stop_targets: Vec<(String, TelegramStopTargetReceipt)>,
    consumed: HashSet<String>,
    loaded_from_disk: bool,
}

/// Durable single-use store for Telegram inline button tokens, callback receipts, and stop fences.
pub struct TelegramButtonStore {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    file: Option<PathBuf>,
    state: Mutex<ButtonStoreState>,
}

impl TelegramButtonStore {
    pub fn new(now: Arc<dyn Fn() -> i64 + Send + Sync>, file: Option<PathBuf>) -> Self {
        let loaded_from_disk = file.is_none();
        Self {
            now,
            file,
            state: Mutex::new(ButtonStoreState {
                actions: Vec::new(),
                receipts: Vec::new(),
                stop_targets: Vec::new(),
                consumed: HashSet::new(),
                loaded_from_disk,
            }),
        }
    }

    fn prune_locked(state: &mut ButtonStoreState, current: i64) {
        state.actions.retain(|(_, stored)| current.saturating_sub(stored.created_at) <= BUTTON_TTL_MS);
        if state.actions.len() > MAX_STORED_BUTTONS {
            let excess = state.actions.len() - MAX_STORED_BUTTONS;
            state.actions.drain(0..excess);
        }
        state.receipts.retain(|(_, receipt)| {
            let ttl = if receipt.completed { BUTTON_TTL_MS } else { PENDING_RECEIPT_TTL_MS };
            current.saturating_sub(receipt.updated_at) <= ttl
        });
        if state.receipts.len() > MAX_STORED_RECEIPTS {
            let excess = state.receipts.len() - MAX_STORED_RECEIPTS;
            state.receipts.drain(0..excess);
        }
        state.stop_targets.retain(|(_, target)| current.saturating_sub(target.updated_at) <= BUTTON_TTL_MS);
        if state.stop_targets.len() > MAX_STORED_STOP_TARGETS {
            let excess = state.stop_targets.len() - MAX_STORED_STOP_TARGETS;
            state.stop_targets.drain(0..excess);
        }
    }

    fn ensure_loaded_locked(&self, state: &mut ButtonStoreState) -> Result<(), String> {
        if state.loaded_from_disk {
            return Ok(());
        }
        let Some(ref path) = self.file else {
            state.loaded_from_disk = true;
            return Ok(());
        };
        match fs::read_to_string(path) {
            Ok(raw) => {
                let parsed: ButtonStoreFile =
                    serde_json::from_str(&raw).map_err(|_| "Unreadable Telegram button state.".to_owned())?;
                if parsed.version != 1 {
                    return Err("Unreadable Telegram button state.".to_owned());
                }
                for (id, stored) in parsed.actions {
                    if !state.consumed.contains(&id) && !state.actions.iter().any(|(k, _)| k == &id) {
                        state.actions.push((id, stored));
                    }
                }
                for (id, receipt) in parsed.receipts {
                    if !state.receipts.iter().any(|(k, _)| k == &id) {
                        state.receipts.push((id, receipt));
                    }
                }
                for (id, target) in parsed.stop_targets {
                    if !state.stop_targets.iter().any(|(k, _)| k == &id) {
                        state.stop_targets.push((id, target));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        state.loaded_from_disk = true;
        Self::prune_locked(state, (self.now)());
        Ok(())
    }

    fn persist_locked(&self, state: &mut ButtonStoreState) -> Result<(), String> {
        let Some(ref path) = self.file else {
            return Ok(());
        };
        Self::prune_locked(state, (self.now)());
        let payload = ButtonStoreFile {
            version: 1,
            actions: state.actions.iter().cloned().collect(),
            receipts: state.receipts.iter().cloned().collect(),
            stop_targets: state.stop_targets.iter().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| e.to_string())?;
        write_file_atomic(
            path,
            &bytes,
            WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() },
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn register(&self, action: TelegramButtonAction, scope: Option<TelegramButtonScope>) -> String {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let current = (self.now)();
        Self::prune_locked(&mut state, current);
        let id = loop {
            let mut bytes = [0u8; 12];
            // A predictable token would let a forged callback run a prompt.
            getrandom::fill(&mut bytes).unwrap_or_else(|e| panic!("no random source for Telegram buttons: {e}"));
            let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
            let candidate = format!("tgbtn:{encoded}");
            if !state.actions.iter().any(|(k, _)| k == &candidate) {
                break candidate;
            }
        };
        state.actions.push((
            id.clone(),
            StoredTelegramButtonAction {
                label: action.label,
                prompt: action.prompt,
                selected_style: action.selected_style,
                created_at: current,
                scope,
            },
        ));
        id
    }

    pub fn bind_message(&self, ids: &[String], message_id: i64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            if let Some((_, stored)) = state.actions.iter_mut().find(|(k, _)| k == id)
                && let Some(ref mut scope) = stored.scope
            {
                scope.message_id = Some(message_id);
            }
        }
    }

    pub fn resolve(&self, id: &str, scope: Option<&TelegramButtonScope>) -> Option<TelegramButtonAction> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let current = (self.now)();
        let pos = state.actions.iter().position(|(k, _)| k == id)?;
        if current.saturating_sub(state.actions[pos].1.created_at) > BUTTON_TTL_MS {
            state.actions.remove(pos);
            return None;
        }
        if !matches_button_scope(state.actions[pos].1.scope.as_ref(), scope, false) {
            return None;
        }
        let (_, stored) = state.actions.remove(pos);
        state.consumed.insert(id.to_owned());
        Some(TelegramButtonAction { label: stored.label, prompt: stored.prompt, selected_style: stored.selected_style })
    }

    pub fn flush(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded_locked(&mut state)?;
        self.persist_locked(&mut state)
    }

    pub fn prepare_callback(
        &self,
        callback_query_id: &str,
        token: &str,
        scope: &TelegramButtonScope,
    ) -> Result<Option<PreparedCallbackReceipt>, String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded_locked(&mut state)?;
        let current = (self.now)();
        Self::prune_locked(&mut state, current);

        if let Some((_, existing)) = state.receipts.iter().find(|(k, _)| k == callback_query_id) {
            if existing.token != token || !matches_button_scope(Some(&existing.scope), Some(scope), true) {
                return Ok(None);
            }
            return Ok(Some(PreparedCallbackReceipt {
                action: existing.action.clone(),
                already_completed: existing.completed,
            }));
        }

        let Some((_, stored)) = state.actions.iter().find(|(k, _)| k == token) else {
            return Ok(None);
        };
        if !matches_button_scope(stored.scope.as_ref(), Some(scope), false) {
            return Ok(None);
        }
        let action = TelegramButtonAction {
            label: stored.label.clone(),
            prompt: stored.prompt.clone(),
            selected_style: stored.selected_style,
        };
        let created = StoredTelegramCallbackReceipt {
            callback_query_id: callback_query_id.to_owned(),
            token: token.to_owned(),
            action: action.clone(),
            scope: scope.clone(),
            completed: false,
            created_at: current,
            updated_at: current,
        };
        state.receipts.push((callback_query_id.to_owned(), created));
        if let Err(err) = self.persist_locked(&mut state) {
            state.receipts.retain(|(k, _)| k != callback_query_id);
            state.loaded_from_disk = self.file.is_none();
            return Err(err);
        }
        Ok(Some(PreparedCallbackReceipt { action, already_completed: false }))
    }

    pub fn complete_callback(&self, callback_query_id: &str, token: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded_locked(&mut state)?;
        state.actions.retain(|(k, _)| k != token);
        state.consumed.insert(token.to_owned());
        let current = (self.now)();
        if let Some((_, existing)) = state.receipts.iter_mut().find(|(k, _)| k == callback_query_id)
            && existing.token == token
        {
            existing.completed = true;
            existing.updated_at = current;
        }
        self.persist_locked(&mut state)
    }

    pub fn get_stop_target(&self, stop_identity: &str) -> Result<Option<TelegramStopTargetReceipt>, String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded_locked(&mut state)?;
        let current = (self.now)();
        Self::prune_locked(&mut state, current);
        Ok(state.stop_targets.iter().find(|(k, _)| k == stop_identity).map(|(_, v)| v.clone()))
    }

    pub fn record_stop_target(
        &self,
        stop_identity: &str,
        target_submission_id: Option<String>,
        stopped: bool,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded_locked(&mut state)?;
        let current = (self.now)();
        let receipt = TelegramStopTargetReceipt { target_submission_id, stopped, updated_at: current };
        match state.stop_targets.iter_mut().find(|(k, _)| k == stop_identity) {
            Some((_, existing)) => *existing = receipt,
            None => state.stop_targets.push((stop_identity.to_owned(), receipt)),
        }
        self.persist_locked(&mut state)
    }
}

/// Planned outbound Telegram reply with hidden directives stripped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramReplyPlan {
    pub markdown: String,
    pub reply_markup: Option<TelegramInlineKeyboardMarkup>,
    pub attachments: Vec<TelegramOutboundAttachment>,
    pub voices: Vec<TelegramOutboundVoice>,
}

fn parse_payload(source: &str) -> serde_json::Map<String, Value> {
    if source.starts_with('{') {
        return match serde_json::from_str::<Value>(source) {
            Ok(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
    }
    static ATTR_RE: OnceLock<Regex> = OnceLock::new();
    let re = ATTR_RE.get_or_init(|| {
        Regex::new(r#"([A-Za-z_][A-Za-z0-9_]*)="([^"]*)""#).unwrap_or_else(|e| panic!("invalid static regex: {e}"))
    });
    let mut map = serde_json::Map::new();
    for caps in re.captures_iter(source) {
        map.insert(caps[1].to_owned(), Value::String(caps[2].to_owned()));
    }
    map
}

fn string_value(map: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    let val = trim(map.get(key)?.as_str()?);
    if val.is_empty() { None } else { Some(val.to_owned()) }
}

/// Parse assistant-authored `<!-- telegram_button|telegram_attach|telegram_voice ... -->` directives.
pub fn plan_telegram_reply<F>(markdown: &str, mut register: F) -> TelegramReplyPlan
where
    F: FnMut(TelegramButtonAction) -> String,
{
    static DIRECTIVE_RE: OnceLock<Regex> = OnceLock::new();
    static MULTI_NL_RE: OnceLock<Regex> = OnceLock::new();
    let directive_re = DIRECTIVE_RE.get_or_init(|| {
        Regex::new(
            r#"(?m)^<!--\s*(telegram_button|telegram_attach|telegram_voice)\s*:?[ \t]*(\{.*\}|(?:[A-Za-z_][A-Za-z0-9_]*="[^"]*"\s*)+)\s*-->[ \t]*(?:\r?\n)?"#,
        )
        .unwrap_or_else(|e| panic!("invalid static regex: {e}"))
    });
    let multi_nl =
        MULTI_NL_RE.get_or_init(|| Regex::new(r"\n{3,}").unwrap_or_else(|e| panic!("invalid static regex: {e}")));

    let mut rows: Vec<Vec<TelegramInlineKeyboardButton>> = Vec::new();
    let mut attachments: Vec<TelegramOutboundAttachment> = Vec::new();
    let mut voices: Vec<TelegramOutboundVoice> = Vec::new();

    let replaced = directive_re
        .replace_all(markdown, |caps: &regex::Captures<'_>| {
            let command = &caps[1];
            let payload = parse_payload(caps[2].trim());
            match command {
                "telegram_attach" => {
                    if let Some(path) = string_value(&payload, "path").or_else(|| string_value(&payload, "value")) {
                        attachments
                            .push(TelegramOutboundAttachment { path, caption: string_value(&payload, "caption") });
                    }
                }
                "telegram_voice" => {
                    if let Some(text) = string_value(&payload, "text").or_else(|| string_value(&payload, "value")) {
                        voices.push(TelegramOutboundVoice {
                            text,
                            lang: string_value(&payload, "lang"),
                            rate: string_value(&payload, "rate"),
                        });
                    }
                }
                _ => {
                    let value = string_value(&payload, "value");
                    let label = string_value(&payload, "label").or_else(|| value.clone());
                    let prompt = string_value(&payload, "prompt").or(value);
                    let selected_style = match payload.get("selected_style").and_then(Value::as_str) {
                        Some("primary") => Some(TelegramButtonStyle::Primary),
                        Some("success") => Some(TelegramButtonStyle::Success),
                        Some("danger") => Some(TelegramButtonStyle::Danger),
                        _ => None,
                    };
                    if let (Some(label), Some(prompt)) = (label, prompt) {
                        let callback_data =
                            register(TelegramButtonAction { label: label.clone(), prompt, selected_style });
                        rows.push(vec![TelegramInlineKeyboardButton {
                            text: slice_utf16_prefix(&label, 64).to_owned(),
                            callback_data: Some(callback_data),
                            url: None,
                            style: None,
                        }]);
                    }
                }
            }
            ""
        })
        .into_owned();

    let visible = multi_nl.replace_all(&replaced, "\n\n").trim().to_owned();
    let final_markdown = if !visible.is_empty() {
        visible
    } else if !rows.is_empty() {
        "☑️ **Choose an option:**".to_owned()
    } else {
        String::new()
    };

    TelegramReplyPlan {
        markdown: final_markdown,
        reply_markup: if rows.is_empty() { None } else { Some(TelegramInlineKeyboardMarkup { inline_keyboard: rows }) },
        attachments,
        voices,
    }
}

/// Hide complete and in-progress host action comments from streamed previews.
pub fn strip_telegram_action_markup_for_preview(markdown: &str) -> String {
    static PREVIEW_LINE_RE: OnceLock<Regex> = OnceLock::new();
    let re = PREVIEW_LINE_RE.get_or_init(|| {
        Regex::new(r"(?i)^<!--[ \t]*telegram_(?:button|attach|voice)(?-u:\b)")
            .unwrap_or_else(|e| panic!("invalid static regex: {e}"))
    });
    markdown
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|line| !re.is_match(line))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// Mark the selected button in an inline keyboard with the requested style.
pub fn mark_telegram_button_selected(
    markup: &TelegramInlineKeyboardMarkup,
    callback_data: &str,
    style: TelegramButtonStyle,
) -> Option<TelegramInlineKeyboardMarkup> {
    let mut matched = false;
    let inline_keyboard = markup
        .inline_keyboard
        .iter()
        .map(|row| {
            row.iter()
                .map(|button| {
                    if button.callback_data.as_deref() == Some(callback_data) {
                        matched = true;
                        let mut updated = button.clone();
                        updated.style = Some(style);
                        updated
                    } else {
                        button.clone()
                    }
                })
                .collect()
        })
        .collect();
    matched.then_some(TelegramInlineKeyboardMarkup { inline_keyboard })
}
