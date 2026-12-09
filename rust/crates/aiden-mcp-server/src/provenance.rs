//! Local-only chat provenance record (`aiden-mcp-chat-provenance.json`).
//!
//! 1:1 port of `main/services/aiden-mcp-provenance.ts`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

/// Maximum number of provenance entries kept on disk.
pub const AIDEN_MCP_PROVENANCE_LIMIT: usize = 1_000;

/// Provenance note for a chat started by an outside app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpChatProvenance {
    pub kind: String,
    pub app_id: String,
    pub name: String,
    pub started_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpProvenanceEntry {
    pub chat_id: String,
    pub kind: String,
    pub app_id: String,
    pub name: String,
    pub started_at: i64,
}

/// Persisted provenance document (`version: 1`, oldest first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpProvenanceDocument {
    pub version: u32,
    pub entries: Vec<AidenMcpProvenanceEntry>,
}

pub fn empty_aiden_mcp_provenance_document() -> AidenMcpProvenanceDocument {
    AidenMcpProvenanceDocument { version: 1, entries: Vec::new() }
}

fn short_str(val: Option<&Value>, max: usize) -> Option<String> {
    let s = val?.as_str()?;
    if s.is_empty() || s.chars().count() > max {
        return None;
    }
    Some(s.to_owned())
}

/// Parse and sanitize a provenance document, keeping at most the newest `limit` valid entries.
pub fn parse_aiden_mcp_provenance_document(value: &Value, limit: usize) -> AidenMcpProvenanceDocument {
    let Some(obj) = value.as_object() else {
        return empty_aiden_mcp_provenance_document();
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return empty_aiden_mcp_provenance_document();
    }
    let Some(arr) = obj.get("entries").and_then(Value::as_array) else {
        return empty_aiden_mcp_provenance_document();
    };
    let mut entries = Vec::new();
    for item in arr {
        let Some(rec) = item.as_object() else {
            continue;
        };
        if rec.get("kind").and_then(Value::as_str) != Some("app") {
            continue;
        }
        let Some(chat_id) = short_str(rec.get("chatId"), 128) else {
            continue;
        };
        let Some(app_id) = short_str(rec.get("appId"), 128) else {
            continue;
        };
        let Some(name) = short_str(rec.get("name"), 80) else {
            continue;
        };
        let Some(started_at) = rec.get("startedAt").and_then(Value::as_i64).filter(|&t| t >= 0) else {
            continue;
        };
        entries.push(AidenMcpProvenanceEntry { chat_id, kind: "app".to_owned(), app_id, name, started_at });
    }
    if entries.len() > limit {
        let drop_n = entries.len() - limit;
        entries.drain(0..drop_n);
    }
    AidenMcpProvenanceDocument { version: 1, entries }
}

/// Serialized provenance log backed by memory or `<profile>/aiden-mcp-chat-provenance.json`.
#[derive(Clone)]
pub struct AidenMcpProvenanceLog {
    path: Option<PathBuf>,
    limit: usize,
    doc: Arc<Mutex<AidenMcpProvenanceDocument>>,
}

impl AidenMcpProvenanceLog {
    pub fn in_memory(limit: usize) -> Self {
        Self { path: None, limit, doc: Arc::new(Mutex::new(empty_aiden_mcp_provenance_document())) }
    }

    pub fn open(profile_dir: &Path) -> Self {
        let path = profile_dir.join("aiden-mcp-chat-provenance.json");
        let doc = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .map(|v| parse_aiden_mcp_provenance_document(&v, AIDEN_MCP_PROVENANCE_LIMIT))
            .unwrap_or_else(empty_aiden_mcp_provenance_document);
        Self { path: Some(path), limit: AIDEN_MCP_PROVENANCE_LIMIT, doc: Arc::new(Mutex::new(doc)) }
    }

    /// Record provenance for `chat_id`. First note for a chat wins.
    pub async fn record(&self, chat_id: &str, provenance: AidenMcpChatProvenance) -> Result<(), String> {
        let mut guard = self.doc.lock().await;
        if guard.entries.iter().any(|e| e.chat_id == chat_id) {
            return Ok(());
        }
        guard.entries.push(AidenMcpProvenanceEntry {
            chat_id: chat_id.to_owned(),
            kind: "app".to_owned(),
            app_id: provenance.app_id,
            name: provenance.name,
            started_at: provenance.started_at,
        });
        if guard.entries.len() > self.limit {
            let drop_n = guard.entries.len() - self.limit;
            guard.entries.drain(0..drop_n);
        }
        if let Some(p) = &self.path {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            // Compact and owner-only, as TS's `DataStore` (`compact: true`, `fileMode: 0o600`).
            let json = serde_json::to_string(&*guard).map_err(|e| e.to_string())?;
            aiden_fs::write_file_atomic(
                p,
                json.as_bytes(),
                aiden_fs::WriteAtomic { mode: Some(0o600), ..aiden_fs::WriteAtomic::default() },
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub async fn get(&self, chat_id: &str) -> Option<AidenMcpChatProvenance> {
        let guard = self.doc.lock().await;
        guard.entries.iter().find(|e| e.chat_id == chat_id).map(|e| AidenMcpChatProvenance {
            kind: e.kind.clone(),
            app_id: e.app_id.clone(),
            name: e.name.clone(),
            started_at: e.started_at,
        })
    }
}
