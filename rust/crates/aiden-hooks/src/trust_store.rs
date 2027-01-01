//! Profile-owned trust state for hooks (`main/services/hooks/hook-trust-store.ts`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use indexmap::IndexSet;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{hook_scope_key, is_hook_event};
use crate::json_file::HookJsonFile;
use crate::types::{HookCommandHandler, HookDefinition, HookEvent, HookScope};

pub const HOOK_FAILURE_LIMIT: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookApprovalRecord {
    #[serde(rename = "hookId")]
    pub hook_id: String,
    pub digest: String,
    pub event: HookEvent,
    pub matcher: String,
    #[serde(rename = "approvedAt")]
    pub approved_at: i64,
    #[serde(rename = "blocksWhenFailing", skip_serializing_if = "Option::is_none")]
    pub blocks_when_failing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Whether approving this hook makes it a guard that outlives an edit or removal.
pub fn hook_blocks_when_failing(event: HookEvent, handler: &HookCommandHandler) -> bool {
    event == HookEvent::PreToolUse && handler.fail_closed == Some(true) && handler.runs_async != Some(true)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFailureEntry {
    pub consecutive: u32,
    #[serde(rename = "autoDisabled", skip_serializing_if = "Option::is_none")]
    pub auto_disabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookTrustState {
    pub version: u32,
    pub paused: bool,
    pub approvals: BTreeMap<String, Vec<HookApprovalRecord>>,
    pub disabled: Vec<String>,
    pub failures: BTreeMap<String, HookFailureEntry>,
}

fn empty_trust() -> HookTrustState {
    HookTrustState {
        version: 1,
        paused: false,
        approvals: BTreeMap::new(),
        disabled: Vec::new(),
        failures: BTreeMap::new(),
    }
}

/// Key for per-hook flags: the scope and the exact digest the flag applies to.
pub fn hook_state_key(scope: &HookScope, digest: &str) -> String {
    format!("{}\u{0000}{digest}", hook_scope_key(scope))
}

fn is_hex_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_state_key(key: &str) -> bool {
    if key.len() <= 65 {
        return false;
    }
    let bytes = key.as_bytes();
    bytes[bytes.len() - 65] == 0 && is_hex_digest(&key[key.len() - 64..])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookTrustVerdict {
    Approved,
    WaitingForApproval,
    Changed,
}

fn parse_approval_record(item: &Value) -> Option<HookApprovalRecord> {
    let obj = item.as_object()?;
    let hook_id = obj.get("hookId")?.as_str()?.to_owned();
    let digest = obj.get("digest")?.as_str()?.to_owned();
    if !is_hex_digest(&digest) {
        return None;
    }
    let event_str = obj.get("event")?.as_str()?;
    if !is_hook_event(event_str) {
        return None;
    }
    let event = HookEvent::parse(event_str)?;
    let matcher = obj.get("matcher")?.as_str()?.to_owned();
    let blocks_when_failing = match obj.get("blocksWhenFailing") {
        None => None,
        Some(Value::Bool(true)) => Some(true),
        _ => return None,
    };
    let name = obj.get("name").and_then(Value::as_str).map(ToOwned::to_owned);
    let approved_at = obj
        .get("approvedAt")
        .and_then(Value::as_i64)
        .or_else(|| obj.get("approvedAt").and_then(Value::as_f64).map(|f| f as i64))
        .unwrap_or(0);
    Some(HookApprovalRecord { hook_id, digest, event, matcher, approved_at, blocks_when_failing, name })
}

fn sanitize_trust(raw: &Value) -> Result<HookTrustState, String> {
    let mut state = empty_trust();
    let obj = raw.as_object().ok_or_else(|| "it has no approvals".to_owned())?;
    let approvals = obj.get("approvals").and_then(Value::as_object).ok_or_else(|| "it has no approvals".to_owned())?;
    state.paused = obj.get("paused").and_then(Value::as_bool) == Some(true);

    for (scope, list_val) in approvals {
        let Some(list) = list_val.as_array() else {
            return Err(format!(
                "the approvals for {} are not a list",
                serde_json::to_string(scope).unwrap_or_else(|_| format!("\"{scope}\""))
            ));
        };
        let mut parsed_list = Vec::with_capacity(list.len());
        for item in list {
            let Some(rec) = parse_approval_record(item) else {
                return Err(format!(
                    "an approval for {} is unreadable",
                    serde_json::to_string(scope).unwrap_or_else(|_| format!("\"{scope}\""))
                ));
            };
            parsed_list.push(rec);
        }
        if !parsed_list.is_empty() {
            state.approvals.insert(scope.clone(), parsed_list);
        }
    }

    if let Some(disabled) = obj.get("disabled").and_then(Value::as_array) {
        let mut seen = IndexSet::new();
        for item in disabled {
            if let Some(k) = item.as_str()
                && is_state_key(k)
            {
                seen.insert(k.to_owned());
            }
        }
        state.disabled = seen.into_iter().collect();
    }

    if let Some(failures) = obj.get("failures").and_then(Value::as_object) {
        for (key, value) in failures {
            if !is_state_key(key) {
                continue;
            }
            let Some(rec) = value.as_object() else {
                continue;
            };
            let consecutive = rec
                .get("consecutive")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite() && *f > 0.0)
                .map_or(0, |f| f.floor() as u32);
            let auto_disabled =
                if rec.get("autoDisabled").and_then(Value::as_bool) == Some(true) { Some(true) } else { None };
            state.failures.insert(key.clone(), HookFailureEntry { consecutive, auto_disabled });
        }
    }

    Ok(state)
}

/// Profile-owned hook trust store (`<root>/hooks-trust.json`).
pub struct HookTrustStore {
    state: RwLock<HookTrustState>,
    file: HookJsonFile<HookTrustState>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl HookTrustStore {
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        let file = HookJsonFile::new(move || root().join("hooks-trust.json"), sanitize_trust, empty_trust);
        Self { state: RwLock::new(empty_trust()), file, now }
    }

    pub async fn load(&self) -> Result<(), String> {
        let loaded = self.file.read().await?;
        if let Ok(mut guard) = self.state.write() {
            *guard = loaded;
        }
        Ok(())
    }

    pub async fn flush(&self) {
        self.file.flush().await;
    }

    fn snapshot(&self) -> HookTrustState {
        self.state.read().map(|g| g.clone()).unwrap_or_else(|_| empty_trust())
    }

    async fn save_snapshot(&self, snapshot: HookTrustState) -> Result<(), String> {
        self.file.write(&snapshot).await
    }

    pub fn paused(&self) -> bool {
        self.state.read().map(|g| g.paused).unwrap_or(false)
    }

    /// A pause that can't be stored does not count, so the switch and the hooks agree with the file.
    pub async fn set_paused(&self, paused: bool) -> Result<(), String> {
        let (before, snap) = {
            let mut guard = self.state.write().map_err(|_| "trust lock poisoned")?;
            (std::mem::replace(&mut guard.paused, paused), guard.clone())
        };
        let saved = self.save_snapshot(snap).await;
        if saved.is_err()
            && let Ok(mut guard) = self.state.write()
        {
            guard.paused = before;
        }
        saved
    }

    pub fn approvals_for(&self, scope: &HookScope) -> Vec<HookApprovalRecord> {
        let key = hook_scope_key(scope);
        self.state.read().ok().and_then(|g| g.approvals.get(&key).cloned()).unwrap_or_default()
    }

    pub fn verdict(&self, id: &str, digest: &str, scope: &HookScope) -> HookTrustVerdict {
        let approvals = self.approvals_for(scope);
        if approvals.iter().any(|r| r.digest == digest) {
            return HookTrustVerdict::Approved;
        }
        if approvals.iter().any(|r| r.hook_id == id) {
            HookTrustVerdict::Changed
        } else {
            HookTrustVerdict::WaitingForApproval
        }
    }

    pub async fn approve(&self, hook: &HookDefinition, current: &[(String, String)]) -> Result<(), String> {
        let snap = {
            let mut guard = self.state.write().map_err(|_| "trust lock poisoned")?;
            let key = hook_scope_key(&hook.scope);
            let existing = guard.approvals.get(&key).cloned().unwrap_or_default();
            let mut others = Vec::new();
            for record in &existing {
                if record.digest == hook.digest {
                    continue;
                }
                if record.hook_id != hook.id {
                    others.push(record.clone());
                    continue;
                }
                if let Some((moved_id, _)) =
                    current.iter().find(|(cid, cdig)| cdig == &record.digest && cid != &hook.id)
                    && !existing.iter().any(|other| &other.hook_id == moved_id)
                {
                    let mut moved_rec = record.clone();
                    moved_rec.hook_id = moved_id.clone();
                    others.push(moved_rec);
                }
            }
            let is_guard = hook_blocks_when_failing(hook.event, &hook.handler);
            others.push(HookApprovalRecord {
                hook_id: hook.id.clone(),
                digest: hook.digest.clone(),
                event: hook.event,
                matcher: hook.matcher.clone(),
                approved_at: (self.now)(),
                blocks_when_failing: if is_guard { Some(true) } else { None },
                name: if is_guard { Some(hook.name.clone()) } else { None },
            });
            guard.approvals.insert(key, others);
            Self::clear_flags_locked(&mut guard, &hook.scope, &hook.digest);
            guard.clone()
        };
        self.save_snapshot(snap).await
    }

    pub async fn revoke(
        &self,
        id: &str,
        digest: &str,
        scope: &HookScope,
        current: &[(String, String)],
    ) -> Result<(), String> {
        let snap = {
            let mut guard = self.state.write().map_err(|_| "trust lock poisoned")?;
            let key = hook_scope_key(scope);
            let all = guard.approvals.get(&key).cloned().unwrap_or_default();
            let held_elsewhere = |d: &str| current.iter().any(|(cid, cdig)| cdig == d && cid != id);
            let is_revoked =
                |rec: &HookApprovalRecord| rec.digest == digest || (rec.hook_id == id && !held_elsewhere(&rec.digest));
            let mut remaining = Vec::new();
            for rec in &all {
                if is_revoked(rec) {
                    Self::clear_flags_locked(&mut guard, scope, &rec.digest);
                } else {
                    remaining.push(rec.clone());
                }
            }
            Self::clear_flags_locked(&mut guard, scope, digest);
            if remaining.is_empty() {
                guard.approvals.remove(&key);
            } else {
                guard.approvals.insert(key, remaining);
            }
            guard.clone()
        };
        self.save_snapshot(snap).await
    }

    fn clear_flags_locked(state: &mut HookTrustState, scope: &HookScope, digest: &str) {
        let key = hook_state_key(scope, digest);
        state.disabled.retain(|entry| entry != &key);
        state.failures.remove(&key);
    }

    pub fn is_disabled(&self, scope: &HookScope, digest: &str) -> bool {
        let key = hook_state_key(scope, digest);
        self.state.read().map(|g| g.disabled.contains(&key)).unwrap_or(false)
    }

    pub fn is_disabled_after_failures(&self, scope: &HookScope, digest: &str) -> bool {
        let key = hook_state_key(scope, digest);
        self.state.read().ok().and_then(|g| g.failures.get(&key).and_then(|f| f.auto_disabled)) == Some(true)
    }

    /// As [`Self::set_paused`]: a switch that can't be stored stays as it was.
    pub async fn set_enabled(&self, scope: &HookScope, digest: &str, enabled: bool) -> Result<(), String> {
        let key = hook_state_key(scope, digest);
        let (disabled, failure, snap) = {
            let mut guard = self.state.write().map_err(|_| "trust lock poisoned")?;
            let before = (guard.disabled.clone(), guard.failures.get(&key).cloned());
            if enabled {
                Self::clear_flags_locked(&mut guard, scope, digest);
            } else if !guard.disabled.contains(&key) {
                guard.disabled.push(key.clone());
            }
            (before.0, before.1, guard.clone())
        };
        let saved = self.save_snapshot(snap).await;
        if saved.is_err()
            && let Ok(mut guard) = self.state.write()
        {
            guard.disabled = disabled;
            if let Some(failure) = failure {
                guard.failures.insert(key, failure);
            }
        }
        saved
    }

    pub async fn record_failure(
        &self,
        scope: &HookScope,
        digest: &str,
        can_disable: bool,
    ) -> Result<(bool, u32), String> {
        let (result, snap) = {
            let mut guard = self.state.write().map_err(|_| "trust lock poisoned")?;
            let key = hook_state_key(scope, digest);
            let entry = guard.failures.entry(key).or_default();
            if entry.auto_disabled == Some(true) {
                return Ok((false, entry.consecutive));
            }
            entry.consecutive += 1;
            let reached = entry.consecutive >= HOOK_FAILURE_LIMIT && can_disable;
            if reached {
                entry.auto_disabled = Some(true);
            }
            let consecutive = entry.consecutive;
            ((reached, consecutive), guard.clone())
        };
        self.save_snapshot(snap).await?;
        Ok(result)
    }

    pub async fn record_success(&self, scope: &HookScope, digest: &str) -> Result<(), String> {
        let snap = {
            let mut guard = self.state.write().map_err(|_| "trust lock poisoned")?;
            let key = hook_state_key(scope, digest);
            let needs_clear =
                guard.failures.get(&key).is_some_and(|e| e.consecutive > 0 || e.auto_disabled == Some(true));
            if !needs_clear {
                return Ok(());
            }
            guard.failures.remove(&key);
            guard.clone()
        };
        self.save_snapshot(snap).await
    }

    pub fn consecutive_failures(&self, scope: &HookScope, digest: &str) -> u32 {
        let key = hook_state_key(scope, digest);
        self.state.read().ok().and_then(|g| g.failures.get(&key).map(|f| f.consecutive)).unwrap_or(0)
    }

    pub fn approved_scope_keys(&self) -> Vec<String> {
        self.snapshot().approvals.into_keys().collect()
    }
}
