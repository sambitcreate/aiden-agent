//! Port of `main/services/peer-host-feed-cache.ts`: bounded last-known projection of one host's
//! `/host/events` SSE feed (including chunked snapshots and deterministic oldest-chat eviction).

use aiden_json::Value;
use indexmap::IndexMap;

use crate::pairing::parse_iso_ms;
use crate::transport::{PeerTransportError, PeerTransportErrorCode};
use crate::types::{PeerHostFeedChange, PeerHostFeedSnapshot, PeerRunEvent, PeerRunState};

/// At most this many chats are kept per host (`PEER_FEED_MAX_CHATS`).
pub const PEER_FEED_MAX_CHATS: usize = 2_000;
/// Max workspaces kept per host (`PEER_FEED_MAX_WORKSPACES`).
pub const PEER_FEED_MAX_WORKSPACES: usize = 500;
/// Max bots kept per host (`PEER_FEED_MAX_BOTS`).
pub const PEER_FEED_MAX_BOTS: usize = 500;
/// Max run states kept per host (`PEER_FEED_MAX_RUNS`).
pub const PEER_FEED_MAX_RUNS: usize = 2_000;

fn malformed() -> PeerTransportError {
    PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
}

fn is_row_id(s: &str) -> bool {
    (1..=160).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_epoch(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_run_state(s: &str) -> bool {
    (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn parse_row(value: &Value) -> Result<(String, Value), PeerTransportError> {
    let obj = value.as_object().ok_or_else(malformed)?;
    let id = obj.get("id").and_then(Value::as_str).filter(|s| is_row_id(s)).ok_or_else(malformed)?;
    Ok((id.to_owned(), value.clone()))
}

fn parse_rows(value: Option<&Value>) -> Result<Vec<(String, Value)>, PeerTransportError> {
    let arr = value.and_then(Value::as_array).ok_or_else(malformed)?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        out.push(parse_row(entry)?);
    }
    Ok(out)
}

fn clip_attention_summary(raw: &str) -> String {
    let mut collapsed = String::new();
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !collapsed.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                collapsed.push(' ');
                pending_space = false;
            }
            collapsed.push(ch);
        }
    }
    if collapsed.chars().count() <= 200 {
        collapsed
    } else {
        let mut clipped: String = collapsed.chars().take(199).collect();
        clipped.push('…');
        clipped
    }
}

fn parse_run_state(payload: &aiden_json::Object) -> Result<PeerRunState, PeerTransportError> {
    let chat_id = payload.get("chatId").and_then(Value::as_str).filter(|s| is_row_id(s)).ok_or_else(malformed)?;
    let run_id = payload.get("runId").and_then(Value::as_str).filter(|s| is_row_id(s)).ok_or_else(malformed)?;
    let state = payload.get("state").and_then(Value::as_str).filter(|s| is_run_state(s)).ok_or_else(malformed)?;
    let unread = payload.get("unread").and_then(Value::as_bool).ok_or_else(malformed)?;
    let attention_summary =
        payload.get("attentionSummary").and_then(Value::as_str).map(clip_attention_summary).filter(|s| !s.is_empty());
    Ok(PeerRunState {
        chat_id: chat_id.to_owned(),
        run_id: run_id.to_owned(),
        state: state.to_owned(),
        unread,
        attention_summary,
    })
}

fn updated_at_ms(item: &Value) -> i64 {
    item.get("updatedAt").and_then(Value::as_str).and_then(parse_iso_ms).unwrap_or(0)
}

fn cmp_newest_first(left: &(String, Value), right: &(String, Value)) -> std::cmp::Ordering {
    updated_at_ms(&right.1).cmp(&updated_at_ms(&left.1)).then_with(|| left.0.cmp(&right.0))
}

fn cap_chats(mut items: Vec<(String, Value)>) -> Vec<(String, Value)> {
    if items.len() <= PEER_FEED_MAX_CHATS {
        return items;
    }
    items.sort_by(cmp_newest_first);
    items.truncate(PEER_FEED_MAX_CHATS);
    items
}

struct PendingSnapshot {
    epoch: String,
    sequence: u64,
    summaries: Vec<(String, Value)>,
    workspaces: Vec<(String, Value)>,
    bots: Vec<(String, Value)>,
}

/// Bounded last-known host-feed cache (`PeerHostFeedCache`).
pub struct PeerHostFeedCache {
    pub host_id: String,
    pub epoch: Option<String>,
    pub sequence: u64,
    pub stale: bool,
    summaries: IndexMap<String, Value>,
    workspaces: IndexMap<String, Value>,
    bots: IndexMap<String, Value>,
    runs: IndexMap<String, PeerRunState>,
    pending: Option<PendingSnapshot>,
}

impl PeerHostFeedCache {
    /// Creates an empty cache for `host_id`.
    pub fn new(host_id: impl Into<String>) -> Self {
        Self {
            host_id: host_id.into(),
            epoch: None,
            sequence: 0,
            stale: false,
            summaries: IndexMap::new(),
            workspaces: IndexMap::new(),
            bots: IndexMap::new(),
            runs: IndexMap::new(),
            pending: None,
        }
    }

    /// `Last-Event-ID` cursor for the next connection, once a snapshot has completed.
    pub fn cursor(&self) -> Option<String> {
        self.epoch.as_ref().map(|epoch| format!("{epoch}:{}", self.sequence))
    }

    /// Drops any mid-delivery partial snapshot on reconnect.
    pub fn abandon_partial(&mut self) {
        self.pending = None;
    }

    /// Current full snapshot.
    pub fn snapshot(&self) -> PeerHostFeedSnapshot {
        PeerHostFeedSnapshot {
            host_id: self.host_id.clone(),
            epoch: self.epoch.clone(),
            sequence: self.sequence,
            stale: self.stale,
            summaries: self.summaries.values().cloned().collect(),
            workspaces: self.workspaces.values().cloned().collect(),
            bots: self.bots.values().cloned().collect(),
            runs: self.runs.values().cloned().collect(),
        }
    }

    /// Looks up a run state by `run_id`.
    pub fn run(&self, run_id: &str) -> Option<&PeerRunState> {
        self.runs.get(run_id)
    }

    /// Returns the most recently updated run state for `chat_id`.
    pub fn run_for_chat(&self, chat_id: &str) -> Option<&PeerRunState> {
        self.runs.values().rev().find(|run| run.chat_id == chat_id)
    }

    /// Marks the cache stale or live, returning a change only on transitions.
    pub fn mark_stale(&mut self, stale: bool) -> Vec<PeerHostFeedChange> {
        if self.stale == stale {
            return Vec::new();
        }
        self.stale = stale;
        vec![PeerHostFeedChange::Stale { stale }]
    }

    /// Consumes one validated host-feed event and returns the changes to broadcast.
    pub fn apply(&mut self, event: &PeerRunEvent) -> Result<Vec<PeerHostFeedChange>, PeerTransportError> {
        if event.stream_id != "host" {
            return Err(malformed());
        }
        if event.event_type == "snapshot" {
            return self.apply_snapshot(event);
        }
        if self.epoch.is_none() || self.pending.is_some() {
            return Err(malformed());
        }
        if event.sequence <= self.sequence {
            return Ok(Vec::new());
        }
        self.sequence = event.sequence;
        let payload_val = Value::Object(event.payload.clone());
        match event.event_type.as_str() {
            "chat.upsert" => {
                let (id, row) = parse_row(&payload_val)?;
                Ok(self.upsert_chat(id, row))
            }
            "workspace.upsert" => {
                let (id, row) = parse_row(&payload_val)?;
                if !self.workspaces.contains_key(&id) && self.workspaces.len() >= PEER_FEED_MAX_WORKSPACES {
                    return Ok(Vec::new());
                }
                self.workspaces.insert(id, row.clone());
                Ok(vec![PeerHostFeedChange::WorkspaceUpsert { row }])
            }
            "bot.upsert" => {
                let (id, row) = parse_row(&payload_val)?;
                if !self.bots.contains_key(&id) && self.bots.len() >= PEER_FEED_MAX_BOTS {
                    return Ok(Vec::new());
                }
                self.bots.insert(id, row.clone());
                Ok(vec![PeerHostFeedChange::BotUpsert { row }])
            }
            "chat.remove" => {
                let (id, _) = parse_row(&payload_val)?;
                let forgot_runs = self.forget_runs(&id);
                let removed = self.summaries.shift_remove(&id).is_some();
                Ok(if removed || forgot_runs { vec![PeerHostFeedChange::ChatRemove { id }] } else { Vec::new() })
            }
            "workspace.remove" => {
                let (id, _) = parse_row(&payload_val)?;
                Ok(if self.workspaces.shift_remove(&id).is_some() {
                    vec![PeerHostFeedChange::WorkspaceRemove { id }]
                } else {
                    Vec::new()
                })
            }
            "bot.remove" => {
                let (id, _) = parse_row(&payload_val)?;
                Ok(if self.bots.shift_remove(&id).is_some() {
                    vec![PeerHostFeedChange::BotRemove { id }]
                } else {
                    Vec::new()
                })
            }
            "run.state" => {
                let run = parse_run_state(&event.payload)?;
                self.runs.shift_remove(&run.run_id);
                self.runs.insert(run.run_id.clone(), run.clone());
                if self.runs.len() > PEER_FEED_MAX_RUNS {
                    self.runs.shift_remove_index(0);
                }
                Ok(vec![PeerHostFeedChange::RunState { run }])
            }
            _ => Ok(Vec::new()),
        }
    }

    fn apply_snapshot(&mut self, event: &PeerRunEvent) -> Result<Vec<PeerHostFeedChange>, PeerTransportError> {
        let epoch = event.payload.get("epoch").and_then(Value::as_str).filter(|s| is_epoch(s)).ok_or_else(malformed)?;
        let seq_ok = event.payload.get("sequence").and_then(Value::as_f64) == Some(event.sequence as f64);
        let partial = match event.payload.get("partial") {
            None => false,
            Some(Value::Bool(true)) => true,
            Some(_) => return Err(malformed()),
        };
        if !seq_ok {
            return Err(malformed());
        }
        if self.pending.as_ref().is_some_and(|p| p.epoch != epoch || p.sequence != event.sequence) {
            self.pending = None;
        }
        let summaries_chunk = parse_rows(event.payload.get("summaries"))?;
        let workspaces_chunk = parse_rows(event.payload.get("workspaces"))?;
        let bots_chunk = parse_rows(event.payload.get("bots"))?;

        let pending = self.pending.get_or_insert_with(|| PendingSnapshot {
            epoch: epoch.to_owned(),
            sequence: event.sequence,
            summaries: Vec::new(),
            workspaces: Vec::new(),
            bots: Vec::new(),
        });
        pending.summaries.extend(summaries_chunk);
        if pending.summaries.len() > 2 * PEER_FEED_MAX_CHATS {
            let taken = std::mem::take(&mut pending.summaries);
            pending.summaries = cap_chats(taken);
        }
        pending.workspaces.extend(workspaces_chunk);
        if pending.workspaces.len() > PEER_FEED_MAX_WORKSPACES {
            pending.workspaces.truncate(PEER_FEED_MAX_WORKSPACES);
        }
        pending.bots.extend(bots_chunk);
        if pending.bots.len() > PEER_FEED_MAX_BOTS {
            pending.bots.truncate(PEER_FEED_MAX_BOTS);
        }
        if partial {
            return Ok(Vec::new());
        }
        let completed = self.pending.take().ok_or_else(malformed)?;
        if self.epoch.as_deref() != Some(completed.epoch.as_str()) {
            self.runs.clear();
        }
        self.epoch = Some(completed.epoch);
        self.sequence = completed.sequence;
        self.summaries = cap_chats(completed.summaries).into_iter().collect();
        self.workspaces = completed.workspaces.into_iter().collect();
        self.bots = completed.bots.into_iter().collect();
        let snap = self.snapshot();
        Ok(vec![PeerHostFeedChange::Reset {
            summaries: snap.summaries,
            workspaces: snap.workspaces,
            bots: snap.bots,
            runs: snap.runs,
        }])
    }

    fn upsert_chat(&mut self, id: String, row: Value) -> Vec<PeerHostFeedChange> {
        self.summaries.insert(id.clone(), row.clone());
        if self.summaries.len() <= PEER_FEED_MAX_CHATS {
            return vec![PeerHostFeedChange::ChatUpsert { row }];
        }
        let mut oldest: Option<(String, i64)> = None;
        for (cand_id, cand_val) in &self.summaries {
            let cand_ts = updated_at_ms(cand_val);
            let replace = match &oldest {
                None => true,
                Some((old_id, old_ts)) => {
                    // `newestFirst(candidate, oldest) > 0` means candidate is older (or larger id on tie).
                    cand_ts < *old_ts || (cand_ts == *old_ts && cand_id > old_id)
                }
            };
            if replace {
                oldest = Some((cand_id.clone(), cand_ts));
            }
        }
        let Some((oldest_id, _)) = oldest else {
            return vec![PeerHostFeedChange::ChatUpsert { row }];
        };
        self.summaries.shift_remove(&oldest_id);
        let forgot_runs = self.forget_runs(&oldest_id);
        if oldest_id == id {
            if forgot_runs { vec![PeerHostFeedChange::ChatRemove { id }] } else { Vec::new() }
        } else {
            vec![PeerHostFeedChange::ChatUpsert { row }, PeerHostFeedChange::ChatRemove { id: oldest_id }]
        }
    }

    fn forget_runs(&mut self, chat_id: &str) -> bool {
        let before = self.runs.len();
        self.runs.retain(|_, run| run.chat_id != chat_id);
        self.runs.len() != before
    }
}
