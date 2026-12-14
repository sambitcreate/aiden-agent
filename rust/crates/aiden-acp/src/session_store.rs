//! Chat -> ACP session bindings persisted on disk (`main/services/acp/session-store.ts`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

const MAX_RECORDS: usize = 256;
const MAX_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionRecord {
    pub chat_id: String,
    pub session_id: String,
    pub cwd: String,
    pub message_count: usize,
    pub history_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_instructions_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_assistant_fingerprint: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct AcpSessionRecordInput {
    pub chat_id: String,
    pub session_id: String,
    pub cwd: String,
    pub message_count: usize,
    pub history_fingerprint: String,
    pub host_instructions_fingerprint: Option<String>,
    pub expected_assistant_fingerprint: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct PersistedSessions {
    version: u64,
    records: Vec<AcpSessionRecord>,
}

pub struct AcpSessionStore {
    file: PathBuf,
    clock: Arc<dyn Clock>,
    records: Mutex<Vec<AcpSessionRecord>>,
}

impl AcpSessionStore {
    pub fn new(file: impl Into<PathBuf>, clock: Option<Arc<dyn Clock>>) -> Self {
        let file = file.into();
        let records = read_records(&file);
        Self { file, clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())), records: Mutex::new(records) }
    }

    pub fn get(&self, chat_id: &str) -> Option<AcpSessionRecord> {
        let now = self.clock.now_ms();
        let records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let record = records.iter().find(|r| r.chat_id == chat_id)?;
        if now.saturating_sub(record.updated_at) > MAX_AGE_MS {
            return None;
        }
        Some(record.clone())
    }

    pub fn save(&self, input: AcpSessionRecordInput) {
        let now = self.clock.now_ms();
        let snapshot = {
            let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
            records.retain(|r| r.chat_id != input.chat_id);
            records.push(AcpSessionRecord {
                chat_id: input.chat_id,
                session_id: input.session_id,
                cwd: input.cwd,
                message_count: input.message_count,
                history_fingerprint: input.history_fingerprint,
                host_instructions_fingerprint: input.host_instructions_fingerprint,
                expected_assistant_fingerprint: input.expected_assistant_fingerprint,
                updated_at: now,
            });
            records.retain(|r| now.saturating_sub(r.updated_at) <= MAX_AGE_MS);
            records.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
            records.truncate(MAX_RECORDS);
            records.clone()
        };
        persist_records(&self.file, &snapshot);
    }

    pub fn remove(&self, chat_id: &str) {
        let snapshot = {
            let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
            let before = records.len();
            records.retain(|r| r.chat_id != chat_id);
            if records.len() == before {
                return;
            }
            records.clone()
        };
        persist_records(&self.file, &snapshot);
    }

    pub fn clear(&self) {
        {
            let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
            records.clear();
        }
        persist_records(&self.file, &[]);
    }
}

fn persist_records(file: &Path, records: &[AcpSessionRecord]) {
    let payload = PersistedSessions { version: 1, records: records.to_vec() };
    let Ok(mut body) = serde_json::to_string(&payload) else {
        return;
    };
    body.push('\n');
    if let Some(parent) = file.parent() {
        drop(std::fs::create_dir_all(parent));
        #[cfg(unix)]
        drop(std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)));
    }
    let tmp = file.with_extension(format!("json.{}.{}.tmp", std::process::id(), Uuid::new_v4().simple()));
    if std::fs::write(&tmp, body).is_ok() {
        #[cfg(unix)]
        drop(std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)));
        drop(std::fs::rename(&tmp, file));
    }
}

fn read_records(file: &Path) -> Vec<AcpSessionRecord> {
    let Ok(raw) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<PersistedSessions>(&raw) else {
        return Vec::new();
    };
    if parsed.version != 1 {
        return Vec::new();
    }
    parsed.records
}
