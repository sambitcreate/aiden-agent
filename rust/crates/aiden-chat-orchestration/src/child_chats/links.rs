//! The local record of which chat started which (`main/services/chat-orchestration/links.ts`).
//!
//! Persisted in `<userData>/chat-orchestration.json` (mode 0600); never projected to a phone,
//! paired Mac, or outside app. Reads are synchronous from memory once restored; writes are
//! serialized and coalesced.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::run_approval::{ApprovalCeiling, narrow_approval_ceiling};
use aiden_json::{Object, Value};
use aiden_worktrees::is_valid_branch_name;
use async_trait::async_trait;
use indexmap::IndexMap;

use super::result_schema::{is_storable_result, is_storable_result_schema};

/// Links kept, oldest dropped first; a memory guard, not a limit on started chats.
pub const CHAT_LINK_LIMIT: usize = 5_000;
const DELIVERED_LIMIT: usize = 16;
/// Only the newest links keep a result schema and a submitted result.
pub const CHAT_LINK_RESULTS_KEPT: usize = 64;
const TITLE_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatLinkRunEnd {
    Done,
    Stopped,
    Failed,
    Interrupted,
}

impl ChatLinkRunEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "done" => Some(Self::Done),
            "stopped" => Some(Self::Stopped),
            "failed" => Some(Self::Failed),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLinkOwed {
    pub run_id: String,
    pub end: ChatLinkRunEnd,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatLinkResult {
    pub value: Value,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatLink {
    pub child_chat_id: String,
    pub lead_chat_id: String,
    pub lead_bot_id: Option<String>,
    pub key: String,
    pub title: String,
    pub created_at: u64,
    pub ceiling: ApprovalCeiling,
    pub lead_sent_at: Option<u64>,
    pub lead_tainted: bool,
    pub child_tainted: bool,
    pub took_over_at: Option<u64>,
    pub run_id: Option<String>,
    pub owed: Option<ChatLinkOwed>,
    pub delivered: Vec<String>,
    pub branch: Option<String>,
    pub result_schema: Option<Value>,
    pub result: Option<ChatLinkResult>,
}

impl ChatLink {
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("childChatId", Value::from(self.child_chat_id.as_str()));
        obj.insert("leadChatId", Value::from(self.lead_chat_id.as_str()));
        if let Some(bot_id) = &self.lead_bot_id {
            obj.insert("leadBotId", Value::from(bot_id.as_str()));
        }
        obj.insert("key", Value::from(self.key.as_str()));
        obj.insert("title", Value::from(self.title.as_str()));
        obj.insert("createdAt", Value::Number(self.created_at as f64));
        obj.insert("ceiling", ceiling_to_value(&self.ceiling));
        if let Some(v) = self.lead_sent_at {
            obj.insert("leadSentAt", Value::Number(v as f64));
        }
        if self.lead_tainted {
            obj.insert("leadTainted", Value::Bool(true));
        }
        if self.child_tainted {
            obj.insert("childTainted", Value::Bool(true));
        }
        if let Some(v) = self.took_over_at {
            obj.insert("tookOverAt", Value::Number(v as f64));
        }
        if let Some(run_id) = &self.run_id {
            obj.insert("runId", Value::from(run_id.as_str()));
        }
        if let Some(owed) = &self.owed {
            let mut o = Object::new();
            o.insert("runId", Value::from(owed.run_id.as_str()));
            o.insert("end", Value::from(owed.end.as_str()));
            o.insert("at", Value::Number(owed.at as f64));
            obj.insert("owed", Value::Object(o));
        }
        if !self.delivered.is_empty() {
            obj.insert("delivered", Value::Array(self.delivered.iter().map(|s| Value::from(s.as_str())).collect()));
        }
        if let Some(branch) = &self.branch {
            obj.insert("branch", Value::from(branch.as_str()));
        }
        if let Some(schema) = &self.result_schema {
            obj.insert("resultSchema", schema.clone());
        }
        if let Some(res) = &self.result {
            let mut r = Object::new();
            r.insert("value", res.value.clone());
            r.insert("at", Value::Number(res.at as f64));
            obj.insert("result", Value::Object(r));
        }
        Value::Object(obj)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatLinkDocument {
    pub version: u32,
    pub links: Vec<ChatLink>,
}

impl ChatLinkDocument {
    pub fn empty() -> Self {
        Self { version: 1, links: Vec::new() }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::Number(f64::from(self.version)));
        obj.insert("links", Value::Array(self.links.iter().map(ChatLink::to_value).collect()));
        Value::Object(obj)
    }
}

pub fn empty_chat_link_document() -> ChatLinkDocument {
    ChatLinkDocument::empty()
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn valid_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 300
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn valid_bot_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn parse_time(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_f64()?;
    if aiden_shared::js::is_safe_integer(n) && n >= 0.0 { Some(n as u64) } else { None }
}

fn parse_mode(s: &str) -> Option<ApprovalMode> {
    match s {
        "ask" => Some(ApprovalMode::Ask),
        "auto" => Some(ApprovalMode::Auto),
        "never" => Some(ApprovalMode::Never),
        _ => None,
    }
}

fn mode_str(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::Ask => "ask",
        ApprovalMode::Auto => "auto",
        ApprovalMode::Never => "never",
    }
}

fn parse_mac_grant(s: &str) -> Option<MacGrantClass> {
    match s {
        "shell" => Some(MacGrantClass::Shell),
        "files" => Some(MacGrantClass::Files),
        "computer_use" => Some(MacGrantClass::ComputerUse),
        _ => None,
    }
}

fn mac_grant_str(grant: MacGrantClass) -> &'static str {
    grant.as_str()
}

fn ceiling_to_value(ceiling: &ApprovalCeiling) -> Value {
    let mut obj = Object::new();
    obj.insert("mode", Value::from(mode_str(ceiling.mode)));
    obj.insert("macGrants", Value::Array(ceiling.mac_grants.iter().map(|g| Value::from(mac_grant_str(*g))).collect()));
    obj.insert("chatOnly", Value::Bool(ceiling.chat_only));
    Value::Object(obj)
}

fn parse_ceiling(value: Option<&Value>) -> Option<ApprovalCeiling> {
    let record = value?.as_object()?;
    let mode = record.get("mode").and_then(Value::as_str).and_then(parse_mode)?;
    let chat_only = record.get("chatOnly").and_then(Value::as_bool)?;
    let raw_grants = record.get("macGrants").and_then(Value::as_array)?;
    let mut mac_grants = Vec::new();
    for item in raw_grants {
        let g = item.as_str().and_then(parse_mac_grant)?;
        if !mac_grants.contains(&g) {
            mac_grants.push(g);
        }
    }
    Some(ApprovalCeiling { mode, mac_grants, chat_only })
}

/// One link, or `None` when any required part is missing or damaged.
/// Optional parts that are damaged are dropped.
pub fn parse_chat_link(value: &Value) -> Option<ChatLink> {
    let record = value.as_object()?;
    let ceiling = parse_ceiling(record.get("ceiling"))?;
    let created_at = parse_time(record.get("createdAt"))?;
    let child_chat_id = record.get("childChatId").and_then(Value::as_str).filter(|s| valid_id(s))?;
    let lead_chat_id = record.get("leadChatId").and_then(Value::as_str).filter(|s| valid_id(s))?;
    if child_chat_id == lead_chat_id {
        return None;
    }
    let key = record.get("key").and_then(Value::as_str).filter(|s| valid_key(s))?;
    let title = record.get("title").and_then(Value::as_str)?;
    if title.chars().count() > TITLE_CHARS {
        return None;
    }
    let lead_bot_id = match record.get("leadBotId") {
        None => None,
        Some(v) => {
            let s = v.as_str().filter(|s| valid_bot_id(s))?;
            Some(s.to_owned())
        }
    };
    let lead_sent_at = parse_time(record.get("leadSentAt"));
    let lead_tainted = record.get("leadTainted") == Some(&Value::Bool(true));
    let child_tainted = record.get("childTainted") == Some(&Value::Bool(true));
    let took_over_at = parse_time(record.get("tookOverAt"));
    let run_id = record.get("runId").and_then(Value::as_str).filter(|s| valid_key(s)).map(str::to_owned);
    let owed = record.get("owed").and_then(Value::as_object).and_then(|o| {
        let run_id = o.get("runId").and_then(Value::as_str).filter(|s| valid_key(s))?.to_owned();
        let end = o.get("end").and_then(Value::as_str).and_then(ChatLinkRunEnd::parse)?;
        let at = parse_time(o.get("at"))?;
        Some(ChatLinkOwed { run_id, end, at })
    });
    let branch = record
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 255 && is_valid_branch_name(s))
        .map(str::to_owned);
    let (result_schema, result) = match record.get("resultSchema").filter(|s| is_storable_result_schema(s)) {
        Some(schema) => {
            let res = record.get("result").and_then(Value::as_object).and_then(|r| {
                let val = r.get("value")?;
                if !is_storable_result(Some(val)) {
                    return None;
                }
                let at = parse_time(r.get("at"))?;
                Some(ChatLinkResult { value: val.clone(), at })
            });
            (Some(schema.clone()), res)
        }
        None => (None, None),
    };
    let delivered = record
        .get("delivered")
        .and_then(Value::as_array)
        .map(|arr| {
            let mut items: Vec<String> =
                arr.iter().filter_map(|v| v.as_str().filter(|s| valid_key(s)).map(str::to_owned)).collect();
            if items.len() > DELIVERED_LIMIT {
                items.drain(..items.len() - DELIVERED_LIMIT);
            }
            items
        })
        .unwrap_or_default();

    Some(ChatLink {
        child_chat_id: child_chat_id.to_owned(),
        lead_chat_id: lead_chat_id.to_owned(),
        lead_bot_id,
        key: key.to_owned(),
        title: title.to_owned(),
        created_at,
        ceiling,
        lead_sent_at,
        lead_tainted,
        child_tainted,
        took_over_at,
        run_id,
        owed,
        delivered,
        branch,
        result_schema,
        result,
    })
}

/// The document with every damaged link dropped; a damaged file reads as empty.
pub fn parse_chat_link_document(value: &Value) -> ChatLinkDocument {
    let Some(record) = value.as_object() else {
        return empty_chat_link_document();
    };
    if record.get("version").and_then(Value::as_f64) != Some(1.0) {
        return empty_chat_link_document();
    }
    let Some(raw_links) = record.get("links").and_then(Value::as_array) else {
        return empty_chat_link_document();
    };
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for candidate in raw_links {
        let Some(link) = parse_chat_link(candidate) else { continue };
        if !seen.insert(link.child_chat_id.clone()) {
            continue;
        }
        links.push(link);
    }
    if links.len() > CHAT_LINK_LIMIT {
        links.drain(..links.len() - CHAT_LINK_LIMIT);
    }
    ChatLinkDocument { version: 1, links }
}

/// What a started chat whose link is lost runs under: Ask, no Mac grants.
pub fn lost_link_ceiling() -> ApprovalCeiling {
    ApprovalCeiling { mode: ApprovalMode::Ask, mac_grants: Vec::new(), chat_only: false }
}

/// The ceiling for a chat: its link's, or the lost-link one when only its `startedBy` survives.
pub fn started_chat_ceiling(
    links: &ChatLinkStore,
    chat_id: &str,
    started_by_chat_id: Option<&str>,
) -> Option<ApprovalCeiling> {
    links.ceiling_for(chat_id).or_else(|| started_by_chat_id.map(|_| lost_link_ceiling()))
}

/// The ceiling a started chat's turn runs under now: its stored ceiling (or the lost-link one)
/// narrowed by what its lead's workspace allows today.
pub async fn started_chat_turn_ceiling<F, Fut>(
    links: &ChatLinkStore,
    chat_id: &str,
    started_by_chat_id: Option<&str>,
    lead_ceiling: F,
) -> Option<ApprovalCeiling>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Option<ApprovalCeiling>>,
{
    let stored = started_chat_ceiling(links, chat_id, started_by_chat_id)?;
    let lead_chat_id =
        links.get(chat_id).map(|link| link.lead_chat_id).or_else(|| started_by_chat_id.map(str::to_owned));
    let now = match lead_chat_id {
        Some(lead_id) => lead_ceiling(lead_id).await,
        None => None,
    };
    Some(narrow_approval_ceiling(&stored, now.as_ref()))
}

#[async_trait]
pub trait ChatLinkStorage: Send + Sync {
    async fn load(&self) -> Result<Value, String>;
    async fn save(&self, document: ChatLinkDocument) -> Result<(), String>;
}

/// Production file storage at `<userData>/chat-orchestration.json` (mode 0600).
pub struct FileChatLinkStorage {
    path: PathBuf,
}

impl FileChatLinkStorage {
    pub fn new(user_data: &std::path::Path) -> Self {
        Self { path: user_data.join("chat-orchestration.json") }
    }
}

#[async_trait]
impl ChatLinkStorage for FileChatLinkStorage {
    async fn load(&self) -> Result<Value, String> {
        let path = self.path.clone();
        match tokio::fs::read_to_string(&path).await {
            Ok(raw) => aiden_json::parse(&raw).map_err(|e| e.to_string()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn save(&self, document: ChatLinkDocument) -> Result<(), String> {
        let path = self.path.clone();
        let body = aiden_json::to_string(&document.to_value());
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
            std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).ok();
            }
            std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

type LogCallback = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

struct StoreInner {
    links: IndexMap<String, ChatLink>,
    restored: bool,
    save_in_flight: bool,
    save_dirty: bool,
}

pub struct ChatLinkStore {
    storage: Arc<dyn ChatLinkStorage>,
    log: LogCallback,
    inner: Mutex<StoreInner>,
    restore_lock: tokio::sync::Mutex<()>,
    save_notify: tokio::sync::Notify,
    save_lock: tokio::sync::Mutex<()>,
}

impl ChatLinkStore {
    pub fn new(storage: Arc<dyn ChatLinkStorage>) -> Self {
        Self::with_logger(storage, Arc::new(|_, _| {}))
    }

    pub fn with_logger(storage: Arc<dyn ChatLinkStorage>, log: LogCallback) -> Self {
        Self {
            storage,
            log,
            inner: Mutex::new(StoreInner {
                links: IndexMap::new(),
                restored: false,
                save_in_flight: false,
                save_dirty: false,
            }),
            restore_lock: tokio::sync::Mutex::new(()),
            save_notify: tokio::sync::Notify::new(),
            save_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Loads the saved links once; later calls wait for the same load.
    pub async fn restore(&self) {
        if self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).restored {
            return;
        }
        let _guard = self.restore_lock.lock().await;
        if self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).restored {
            return;
        }
        let saved = match self.storage.load().await {
            Ok(v) => v,
            Err(err) => {
                (self.log)("Could not read the started-chat links.", Some(&err));
                Value::Null
            }
        };
        let doc = parse_chat_link_document(&saved);
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for link in doc.links {
            inner.links.entry(link.child_chat_id.clone()).or_insert(link);
        }
        inner.restored = true;
    }

    pub fn get(&self, child_chat_id: &str) -> Option<ChatLink> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).links.get(child_chat_id).cloned()
    }

    pub fn by_key(&self, lead_chat_id: &str, key: &str) -> Option<ChatLink> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .links
            .values()
            .find(|link| link.lead_chat_id == lead_chat_id && link.key == key)
            .cloned()
    }

    pub fn all(&self) -> Vec<ChatLink> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).links.values().cloned().collect()
    }

    pub fn children_of(&self, lead_chat_id: &str) -> Vec<ChatLink> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .links
            .values()
            .filter(|link| link.lead_chat_id == lead_chat_id)
            .cloned()
            .collect()
    }

    pub fn ceiling_for(&self, chat_id: &str) -> Option<ApprovalCeiling> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .links
            .get(chat_id)
            .map(|link| link.ceiling.clone())
    }

    /// Records a started chat. A chat already linked keeps its first link.
    pub async fn add(&self, link: ChatLink) -> Result<ChatLink, String> {
        let parsed = parse_chat_link(&link.to_value()).ok_or_else(|| "Invalid started-chat link.".to_owned())?;
        {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = inner.links.get(&parsed.child_chat_id) {
                return Ok(existing.clone());
            }
            inner.links.insert(parsed.child_chat_id.clone(), parsed.clone());
            while inner.links.len() > CHAT_LINK_LIMIT {
                inner.links.shift_remove_index(0);
            }
            let total = inner.links.len();
            if total > CHAT_LINK_RESULTS_KEPT {
                let drop_count = total - CHAT_LINK_RESULTS_KEPT;
                for (_, kept) in inner.links.iter_mut().take(drop_count) {
                    kept.result_schema = None;
                    kept.result = None;
                }
            }
        }
        self.persist().await;
        Ok(parsed)
    }

    /// A run in this started chat held outside content (`childTainted`).
    pub async fn mark_child_tainted(&self, child_chat_id: &str) {
        self.restore().await;
        if self.get(child_chat_id).is_none_or(|l| l.child_tainted) {
            return;
        }
        drop(
            self.update(child_chat_id, |draft| {
                draft.child_tainted = true;
            })
            .await,
        );
    }

    /// [`Self::mark_child_tainted`] for a caller that cannot wait: the mark is there when this
    /// returns, and its save runs on `runtime`.
    pub fn mark_child_tainted_now(self: &Arc<Self>, child_chat_id: &str, runtime: &tokio::runtime::Handle) {
        let (marked, restored) = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let link = inner.links.get_mut(child_chat_id).filter(|link| !link.child_tainted);
            (link.map(|link| link.child_tainted = true).is_some(), inner.restored)
        };
        if !marked && restored {
            return;
        }
        let (this, child_chat_id) = (Arc::clone(self), child_chat_id.to_owned());
        runtime.spawn(async move {
            if marked {
                this.persist().await;
            } else {
                this.mark_child_tainted(&child_chat_id).await;
            }
        });
    }

    /// Changes one link. An edit that would leave the link damaged is refused.
    pub async fn update<F>(&self, child_chat_id: &str, change: F) -> Result<Option<ChatLink>, String>
    where
        F: FnOnce(&mut ChatLink),
    {
        self.update_document(child_chat_id, |draft| {
            if let Some(mut link) = parse_chat_link(&Value::Object(draft.clone())) {
                change(&mut link);
                if let Value::Object(edited) = link.to_value() {
                    *draft = edited;
                }
            }
        })
        .await
    }

    /// `update(childChatId, change)` on the link as it is stored: `change` edits a copy of its
    /// JSON, and an edit that would leave the link damaged (an unknown ceiling mode, a moved
    /// lead) is refused.
    pub async fn update_document<F>(&self, child_chat_id: &str, change: F) -> Result<Option<ChatLink>, String>
    where
        F: FnOnce(&mut Object),
    {
        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(current) = inner.links.get(child_chat_id).cloned() else {
                return Ok(None);
            };
            let Value::Object(mut draft) = current.to_value() else {
                return Err("Invalid started-chat link.".to_owned());
            };
            change(&mut draft);
            if let Some(Value::Array(delivered)) = draft.get_mut("delivered")
                && delivered.len() > DELIVERED_LIMIT
            {
                let excess = delivered.len() - DELIVERED_LIMIT;
                delivered.drain(..excess);
            }
            let parsed =
                parse_chat_link(&Value::Object(draft)).ok_or_else(|| "Invalid started-chat link.".to_owned())?;
            if parsed.child_chat_id != child_chat_id
                || parsed.lead_chat_id != current.lead_chat_id
                || parsed.lead_bot_id != current.lead_bot_id
            {
                return Err("Invalid started-chat link.".to_owned());
            }
            inner.links.insert(child_chat_id.to_owned(), parsed.clone());
            parsed
        };
        self.persist().await;
        Ok(Some(updated))
    }

    /// A deleted chat: its own link goes, and so do the links of chats it started (except Bot-led ones).
    pub async fn delete_chat(&self, chat_id: &str) {
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut changed = inner.links.shift_remove(chat_id).is_some();
            let to_remove: Vec<String> = inner
                .links
                .iter()
                .filter(|(_, link)| link.lead_chat_id == chat_id && link.lead_bot_id.is_none())
                .map(|(child, _)| child.clone())
                .collect();
            for child in to_remove {
                inner.links.shift_remove(&child);
                changed = true;
            }
            changed
        };
        if changed {
            self.persist().await;
        }
    }

    /// Waits for every save started so far.
    pub async fn flush(&self) {
        let _guard = self.save_lock.lock().await;
    }

    /// Coalesced save: bursts of updates share one trailing write behind the one in progress.
    async fn persist(&self) {
        let should_run = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.save_dirty = true;
            if inner.save_in_flight {
                false
            } else {
                inner.save_in_flight = true;
                true
            }
        };
        if !should_run {
            let notified = self.save_notify.notified();
            // Wait until the active writer finishes draining dirty snapshots.
            let still_dirty = {
                let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                inner.save_in_flight || inner.save_dirty
            };
            if still_dirty {
                notified.await;
            }
            return;
        }
        let _guard = self.save_lock.lock().await;
        loop {
            let snapshot = {
                let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !inner.save_dirty {
                    inner.save_in_flight = false;
                    self.save_notify.notify_waiters();
                    break;
                }
                inner.save_dirty = false;
                ChatLinkDocument { version: 1, links: inner.links.values().cloned().collect() }
            };
            if let Err(err) = self.storage.save(snapshot).await {
                (self.log)("Could not save the started-chat links.", Some(&err));
            }
        }
    }
}
