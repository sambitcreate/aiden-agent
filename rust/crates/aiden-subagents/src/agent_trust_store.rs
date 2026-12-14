//! Profile-owned generic digest trust store and custom subagent trust store
//! (`main/services/subagents/agent-trust-store.ts`).
//!
//! - Atomic `0o600` writes (`mkdirMode: 0o700`), serialized per file.
//! - Keyed by `(scopeKey, canonicalPath, sha256Digest)` ->
//!   `"approved" | "waiting-for-approval" | "changed"`.
//! - Fail-closed on corrupted or unreadable JSON.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_fs::durable::{WriteAtomic, WriteJson, write_json_atomic};
use indexmap::IndexMap;
use serde_json::Value;

const MAX_SCOPE_KEYS: usize = 256;
const MAX_RECORDS_PER_SCOPE: usize = 256;

/// `SUBAGENT_AGENTS_TRUST_FILENAME`.
pub const SUBAGENT_AGENTS_TRUST_FILENAME: &str = "subagent-agents-trust.json";

/// `DigestTrustVerdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestTrustVerdict {
    Approved,
    WaitingForApproval,
    Changed,
}

impl DigestTrustVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::WaitingForApproval => "waiting-for-approval",
            Self::Changed => "changed",
        }
    }
}

/// `DigestApprovalRecord`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestApprovalRecord {
    pub canonical_path: String,
    pub digest: String,
    pub approved_at: i64,
    pub label: Option<String>,
}

fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn has_exact_keys(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    obj.len() == keys.len() && keys.iter().all(|k| obj.contains_key(*k))
}

fn parse_record(value: &Value) -> Option<DigestApprovalRecord> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["canonicalPath", "digest", "approvedAt"])
        && !has_exact_keys(obj, &["canonicalPath", "digest", "approvedAt", "label"])
    {
        return None;
    }
    let canonical_path = obj.get("canonicalPath")?.as_str()?;
    if canonical_path.is_empty() || canonical_path.encode_utf16().count() > 1024 {
        return None;
    }
    let digest = obj.get("digest")?.as_str()?;
    if !is_digest(digest) {
        return None;
    }
    let approved_at = obj.get("approvedAt")?.as_f64()?;
    if !approved_at.is_finite() || approved_at < 0.0 {
        return None;
    }
    let label = match obj.get("label") {
        None => None,
        Some(Value::String(s)) if s.encode_utf16().count() <= 128 => Some(s.clone()),
        Some(_) => return None,
    };
    Some(DigestApprovalRecord {
        canonical_path: canonical_path.to_owned(),
        digest: digest.to_owned(),
        approved_at: approved_at.floor() as i64,
        label,
    })
}

type Approvals = IndexMap<String, Vec<DigestApprovalRecord>>;

fn sanitize_state(raw: &Value) -> Result<Approvals, String> {
    let obj = raw.as_object().filter(|o| has_exact_keys(o, &["version", "approvals"]));
    let Some(obj) = obj.filter(|o| o.get("version").and_then(Value::as_f64) == Some(1.0)) else {
        return Err("Invalid digest trust store header.".to_owned());
    };
    let Some(approvals) = obj.get("approvals").and_then(Value::as_object) else {
        return Err("Digest trust store approvals must be an object.".to_owned());
    };
    if approvals.len() > MAX_SCOPE_KEYS {
        return Err("Digest trust store exceeds scope limit.".to_owned());
    }
    let mut out = Approvals::new();
    for (scope_key, list) in approvals {
        let Some(list) = list.as_array().filter(|_| !scope_key.is_empty() && scope_key.encode_utf16().count() <= 2048)
        else {
            return Err("Invalid digest trust scope entry.".to_owned());
        };
        if list.len() > MAX_RECORDS_PER_SCOPE {
            return Err("Digest trust scope exceeds record limit.".to_owned());
        }
        let records: Option<Vec<_>> = list.iter().map(parse_record).collect();
        let Some(records) = records else {
            return Err("Unreadable digest trust approval record.".to_owned());
        };
        if !records.is_empty() {
            out.insert(scope_key.clone(), records);
        }
    }
    Ok(out)
}

fn state_to_json(approvals: &Approvals) -> aiden_json::Value {
    let mut map = serde_json::Map::new();
    for (scope, records) in approvals {
        let list: Vec<Value> = records
            .iter()
            .map(|r| {
                let mut o = serde_json::Map::new();
                o.insert("canonicalPath".to_owned(), Value::from(r.canonical_path.clone()));
                o.insert("digest".to_owned(), Value::from(r.digest.clone()));
                o.insert("approvedAt".to_owned(), Value::from(r.approved_at));
                if let Some(ref label) = r.label {
                    o.insert("label".to_owned(), Value::from(label.clone()));
                }
                Value::Object(o)
            })
            .collect();
        map.insert(scope.clone(), Value::Array(list));
    }
    let doc = serde_json::json!({ "version": 1, "approvals": Value::Object(map) });
    aiden_json::parse(&doc.to_string()).unwrap_or(aiden_json::Value::Null)
}

#[derive(Default)]
struct DigestTrustInner {
    approvals: Approvals,
    read_failed: bool,
    loaded: bool,
}

/// Input of [`DigestTrustStore::approve`].
#[derive(Debug, Clone, Default)]
pub struct DigestApproveInput {
    pub scope_key: String,
    pub canonical_path: String,
    pub digest: String,
    pub label: Option<String>,
}

type PathFn = Arc<dyn Fn() -> PathBuf + Send + Sync>;
type NowFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// `DigestTrustStore`: missing files read as empty; corrupted or unreadable files set
/// `readFailed` and fail closed on every verdict and write until repaired and reloaded.
#[derive(Clone)]
pub struct DigestTrustStore {
    file_path: PathFn,
    now: NowFn,
    inner: Arc<Mutex<DigestTrustInner>>,
}

impl DigestTrustStore {
    pub fn new(file_path: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self::with_now(file_path, || aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()))
    }

    pub fn with_now(
        file_path: impl Fn() -> PathBuf + Send + Sync + 'static,
        now: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self { file_path: Arc::new(file_path), now: Arc::new(now), inner: Arc::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DigestTrustInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn has_read_error(&self) -> bool {
        self.lock().read_failed
    }

    pub fn is_loaded(&self) -> bool {
        self.lock().loaded
    }

    pub fn load(&self) -> Result<(), String> {
        let file = (self.file_path)();
        let mut inner = self.lock();
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                inner.read_failed = false;
                inner.loaded = true;
                inner.approvals = Approvals::new();
                return Ok(());
            }
            Err(e) => {
                inner.read_failed = true;
                inner.loaded = false;
                inner.approvals = Approvals::new();
                return Err(format!("Digest trust store could not be read ({e})."));
            }
        };
        let raw: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                inner.read_failed = true;
                inner.loaded = false;
                inner.approvals = Approvals::new();
                return Err(format!("Digest trust store is not valid JSON ({e})."));
            }
        };
        match sanitize_state(&raw) {
            Ok(approvals) => {
                inner.approvals = approvals;
                inner.read_failed = false;
                inner.loaded = true;
                Ok(())
            }
            Err(e) => {
                inner.read_failed = true;
                inner.loaded = false;
                inner.approvals = Approvals::new();
                Err(format!("Digest trust store is corrupted ({e})."))
            }
        }
    }

    fn save(&self, inner: &DigestTrustInner) -> Result<(), String> {
        if inner.read_failed {
            return Err("Digest trust store could not be loaded, so it was not modified.".to_owned());
        }
        let doc = state_to_json(&inner.approvals);
        write_json_atomic(
            &(self.file_path)(),
            &doc,
            WriteJson {
                space: Some(2),
                trailing_newline: true,
                write: WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() },
            },
        )
        .map_err(|e| e.to_string())
    }

    /// Evaluates trust for `(scopeKey, canonicalPath, digest)`; fail-closed on read error.
    pub fn verdict(&self, scope_key: &str, canonical_path: &str, digest: &str) -> DigestTrustVerdict {
        let inner = self.lock();
        if inner.read_failed || !is_digest(digest) {
            return DigestTrustVerdict::WaitingForApproval;
        }
        let Some(record) = inner
            .approvals
            .get(scope_key)
            .and_then(|records| records.iter().find(|r| r.canonical_path == canonical_path))
        else {
            return DigestTrustVerdict::WaitingForApproval;
        };
        if record.digest == digest { DigestTrustVerdict::Approved } else { DigestTrustVerdict::Changed }
    }

    pub fn approve(&self, input: DigestApproveInput) -> Result<(), String> {
        let mut inner = self.lock();
        if inner.read_failed {
            return Err("Digest trust store could not be loaded, so approval cannot be saved.".to_owned());
        }
        if input.scope_key.is_empty() || input.canonical_path.is_empty() || !is_digest(&input.digest) {
            return Err("Invalid digest trust approval request.".to_owned());
        }
        let mut remaining: Vec<DigestApprovalRecord> = inner
            .approvals
            .get(&input.scope_key)
            .map(|list| list.iter().filter(|r| r.canonical_path != input.canonical_path).cloned().collect())
            .unwrap_or_default();
        if remaining.len() >= MAX_RECORDS_PER_SCOPE {
            return Err("Digest trust scope reached its approval limit.".to_owned());
        }
        remaining.push(DigestApprovalRecord {
            canonical_path: input.canonical_path,
            digest: input.digest,
            approved_at: (self.now)(),
            label: input.label.filter(|l| !l.is_empty()).map(|l| l.chars().take(128).collect()),
        });
        inner.approvals.insert(input.scope_key, remaining);
        self.save(&inner)
    }

    pub fn revoke(&self, scope_key: &str, canonical_path: &str, digest: Option<&str>) -> Result<(), String> {
        let mut inner = self.lock();
        if inner.read_failed {
            return Err("Digest trust store could not be loaded, so revocation cannot be saved.".to_owned());
        }
        let remaining: Vec<DigestApprovalRecord> = inner
            .approvals
            .get(scope_key)
            .map(|list| {
                list.iter()
                    .filter(|r| !(r.canonical_path == canonical_path && digest.is_none_or(|d| r.digest == d)))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if remaining.is_empty() {
            inner.approvals.shift_remove(scope_key);
        } else {
            inner.approvals.insert(scope_key.to_owned(), remaining);
        }
        self.save(&inner)
    }
}

/// `CustomAgentSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomAgentSource {
    Builtin,
    User,
    Project,
}

impl CustomAgentSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

/// `subagentAgentScopeKey`.
pub fn subagent_agent_scope_key(source: CustomAgentSource, canonical_root: &str) -> String {
    if source == CustomAgentSource::User {
        format!("user:{canonical_root}")
    } else {
        format!("project:{canonical_root}")
    }
}

/// Input of [`SubagentAgentTrustStore::verdict`].
#[derive(Debug, Clone)]
pub struct SubagentAgentVerdictInput<'a> {
    pub source: CustomAgentSource,
    pub canonical_root: &'a str,
    pub canonical_path: &'a str,
    pub digest: &'a str,
    pub shadows_builtin: bool,
}

/// `SubagentAgentTrustStore` at `<profileRoot>/subagent-agents-trust.json` (`0o600`).
///
/// Built-in roles are always approved; non-shadowing user agents are trusted by default unless the
/// store is unreadable; project agents and any built-in-shadowing agent require digest approval.
#[derive(Clone)]
pub struct SubagentAgentTrustStore {
    store: DigestTrustStore,
}

impl SubagentAgentTrustStore {
    pub fn new(profile_root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { store: DigestTrustStore::new(move || profile_root().join(SUBAGENT_AGENTS_TRUST_FILENAME)) }
    }

    pub fn has_read_error(&self) -> bool {
        self.store.has_read_error()
    }

    pub fn load(&self) -> Result<(), String> {
        self.store.load()
    }

    pub fn verdict(&self, input: SubagentAgentVerdictInput<'_>) -> DigestTrustVerdict {
        if input.source == CustomAgentSource::Builtin {
            return DigestTrustVerdict::Approved;
        }
        if self.store.has_read_error() {
            return DigestTrustVerdict::WaitingForApproval;
        }
        let requires_explicit = input.source == CustomAgentSource::Project || input.shadows_builtin;
        if !requires_explicit {
            return DigestTrustVerdict::Approved;
        }
        self.store.verdict(
            &subagent_agent_scope_key(input.source, input.canonical_root),
            input.canonical_path,
            input.digest,
        )
    }

    pub fn approve(
        &self,
        source: CustomAgentSource,
        canonical_root: &str,
        canonical_path: &str,
        digest: &str,
        agent_name: &str,
    ) -> Result<(), String> {
        self.store.approve(DigestApproveInput {
            scope_key: subagent_agent_scope_key(source, canonical_root),
            canonical_path: canonical_path.to_owned(),
            digest: digest.to_owned(),
            label: Some(agent_name.to_owned()),
        })
    }

    pub fn revoke(
        &self,
        source: CustomAgentSource,
        canonical_root: &str,
        canonical_path: &str,
        digest: Option<&str>,
    ) -> Result<(), String> {
        self.store.revoke(&subagent_agent_scope_key(source, canonical_root), canonical_path, digest)
    }
}
