//! Port of `renderer/shared/agents-instructions-notice.ts`.

use std::collections::BTreeMap;

use aiden_json::Value;
use aiden_shared::js::is_safe_integer;
use serde::{Deserialize, Serialize};

/// Scope of an `AGENTS.md` file (`"global"` or `"workspace"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentsInstructionScope {
    /// Global `~/.aiden/AGENTS.md`.
    Global,
    /// Workspace `<root>/AGENTS.md`.
    Workspace,
}

/// Whether the file was truncated to `limit_bytes` or skipped past the reader cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentsInstructionNoticeKind {
    /// First `limit_bytes` were used.
    Truncated,
    /// Too large to read at all.
    Skipped,
}

/// `AgentsInstructionNotice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsInstructionNotice {
    /// Global or workspace.
    pub scope: AgentsInstructionScope,
    /// Truncated or skipped.
    pub kind: AgentsInstructionNoticeKind,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Limit in bytes.
    pub limit_bytes: u64,
    /// 16-char lowercase hex fingerprint.
    pub fingerprint: String,
}

fn kib(bytes: u64) -> String {
    let kb = ((bytes as f64) / 1024.0).round().max(1.0) as u64;
    format!("{kb} KB")
}

/// `agentsInstructionNoticeMessage`.
pub fn agents_instruction_notice_message(notice: &AgentsInstructionNotice) -> String {
    let file = match notice.scope {
        AgentsInstructionScope::Workspace => "This workspace's AGENTS.md",
        AgentsInstructionScope::Global => "Your global AGENTS.md",
    };
    match notice.kind {
        AgentsInstructionNoticeKind::Truncated => format!(
            "{file} is {}, over the {} limit. Aiden is using the first {}.",
            kib(notice.size_bytes),
            kib(notice.limit_bytes),
            kib(notice.limit_bytes)
        ),
        AgentsInstructionNoticeKind::Skipped => {
            format!("{file} is {}, too large to read. Aiden is responding without it.", kib(notice.size_bytes))
        }
    }
}

fn is_hex_16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `parseAgentsInstructionNotice`.
pub fn parse_agents_instruction_notice(value: &Value) -> Option<AgentsInstructionNotice> {
    let obj = value.as_object()?;
    let scope = match obj.get("scope")?.as_str()? {
        "global" => AgentsInstructionScope::Global,
        "workspace" => AgentsInstructionScope::Workspace,
        _ => return None,
    };
    let kind = match obj.get("kind")?.as_str()? {
        "truncated" => AgentsInstructionNoticeKind::Truncated,
        "skipped" => AgentsInstructionNoticeKind::Skipped,
        _ => return None,
    };
    let size_bytes = obj.get("sizeBytes")?.as_f64()?;
    let limit_bytes = obj.get("limitBytes")?.as_f64()?;
    if !is_safe_integer(size_bytes) || !is_safe_integer(limit_bytes) || size_bytes < 0.0 || limit_bytes < 1.0 {
        return None;
    }
    let fingerprint = obj.get("fingerprint")?.as_str()?;
    if !is_hex_16(fingerprint) {
        return None;
    }
    Some(AgentsInstructionNotice {
        scope,
        kind,
        size_bytes: size_bytes as u64,
        limit_bytes: limit_bytes as u64,
        fingerprint: fingerprint.to_owned(),
    })
}

/// `parseAgentsInstructionNotices`.
pub fn parse_agents_instruction_notices(value: &Value) -> Option<Vec<AgentsInstructionNotice>> {
    let arr = value.as_array()?;
    if arr.len() > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_agents_instruction_notice(item)?);
    }
    Some(out)
}

/// `createAgentsInstructionNoticeLog`: announces each chat's notices once per app session, and
/// again after the file changes or after it fit in between.
#[derive(Debug, Default)]
pub struct AgentsInstructionNoticeLog {
    announced: BTreeMap<String, BTreeMap<AgentsInstructionScope, String>>,
}

impl AgentsInstructionNoticeLog {
    /// Creates an empty log.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the current set for `chat_id` and returns only the fresh notices to announce now.
    pub fn update(&mut self, chat_id: &str, notices: &[AgentsInstructionNotice]) -> Vec<AgentsInstructionNotice> {
        let previous = self.announced.get(chat_id).cloned().unwrap_or_default();
        let mut current = BTreeMap::new();
        let mut fresh = Vec::new();
        for notice in notices {
            let kind_str = match notice.kind {
                AgentsInstructionNoticeKind::Truncated => "truncated",
                AgentsInstructionNoticeKind::Skipped => "skipped",
            };
            let key = format!("{kind_str}:{}", notice.fingerprint);
            current.insert(notice.scope, key.clone());
            if previous.get(&notice.scope) != Some(&key) {
                fresh.push(notice.clone());
            }
        }
        if current.is_empty() {
            self.announced.remove(chat_id);
        } else {
            self.announced.insert(chat_id.to_owned(), current);
        }
        fresh
    }
}
