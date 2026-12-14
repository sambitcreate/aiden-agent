//! Trusted Workspace `WATCHDOG.md` Discovery, TOCTOU Digest Pinning & Trust Store
//! (1:1 port of `main/services/subagents/watchdog/subagent-watchdog-trust.ts`).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

pub const WATCHDOG_GUIDANCE_TRUST_FILENAME: &str = "watchdog-guidance-trust.json";
pub const MAX_WATCHDOG_GUIDANCE_BYTES: usize = 16 * 1024;
pub const WATCHDOG_GUIDANCE_CANDIDATE_PATHS: &[&str] = &[".aiden/WATCHDOG.md", "WATCHDOG.md"];

static RE_ENVELOPE_BREAKOUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)</?(?:aiden_|trusted_watchdog_guidance|child_task|changed_files|lsp_diagnostics|recent_work)\b")
        .unwrap_or_else(|_| unreachable!())
});

fn has_disallowed_watchdog_chars(content: &str) -> bool {
    content.chars().any(|c| {
        let p = c as u32;
        (p <= 0x1f && p != 0x09 && p != 0x0a && p != 0x0d)
            || (0x7f..=0x9f).contains(&p)
            || p == 0x061c
            || p == 0x200e
            || p == 0x200f
            || (0x202a..=0x202e).contains(&p)
            || (0x2066..=0x2069).contains(&p)
    })
}

pub fn is_watchdog_relative_path(value: &str) -> bool {
    value == ".aiden/WATCHDOG.md" || value == "WATCHDOG.md"
}

pub fn watchdog_guidance_scope_key(canonical_workspace_root: &str) -> String {
    format!("watchdog:{canonical_workspace_root}")
}

pub fn compute_watchdog_guidance_digest(content: &str) -> String {
    Sha256::digest(content.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn is_path_inside_dir(root: &Path, candidate: &Path) -> bool {
    candidate.starts_with(root) && candidate != root
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadContainedWatchdogFileResult {
    Missing,
    Ok { canonical_workspace_root: PathBuf, relative_path: String, content: String, digest: String },
    Invalid { canonical_workspace_root: PathBuf, relative_path: String, error: String },
}

/// `readContainedWatchdogFile`.
pub fn read_contained_watchdog_file(workspace_root: &Path, relative_path: &str) -> ReadContainedWatchdogFileResult {
    if !is_watchdog_relative_path(relative_path) || workspace_root.as_os_str().is_empty() {
        return ReadContainedWatchdogFileResult::Missing;
    }
    let Ok(real_root) = fs::canonicalize(workspace_root) else {
        return ReadContainedWatchdogFileResult::Missing;
    };

    let segments: Vec<&str> = relative_path.split('/').collect();
    if segments.len() == 2 {
        let parent_dir = real_root.join(segments[0]);
        match fs::symlink_metadata(&parent_dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ReadContainedWatchdogFileResult::Missing,
            Err(_) => {
                return ReadContainedWatchdogFileResult::Invalid {
                    canonical_workspace_root: real_root,
                    relative_path: relative_path.to_owned(),
                    error: "Could not verify .aiden directory for WATCHDOG.md.".to_owned(),
                };
            }
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return ReadContainedWatchdogFileResult::Invalid {
                        canonical_workspace_root: real_root,
                        relative_path: relative_path.to_owned(),
                        error: "Symlinked .aiden directory is not allowed for WATCHDOG.md.".to_owned(),
                    };
                }
                if !fs::canonicalize(&parent_dir).is_ok_and(|p| is_path_inside_dir(&real_root, &p)) {
                    return ReadContainedWatchdogFileResult::Invalid {
                        canonical_workspace_root: real_root,
                        relative_path: relative_path.to_owned(),
                        error: ".aiden directory escapes workspace root.".to_owned(),
                    };
                }
            }
        }
    }

    let mut target = real_root.clone();
    for s in &segments {
        target.push(s);
    }
    let real_parent = target.parent().and_then(|p| fs::canonicalize(p).ok());
    let Some(real_parent) = real_parent.filter(|p| *p == real_root || is_path_inside_dir(&real_root, p)) else {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: "WATCHDOG.md parent escapes workspace root.".to_owned(),
        };
    };
    let contained = real_parent.join(target.file_name().unwrap_or_default());

    #[cfg(target_os = "macos")]
    const O_NOFOLLOW: i32 = 0x0100;
    #[cfg(target_os = "linux")]
    const O_NOFOLLOW: i32 = 0x20000;

    let mut file = match OpenOptions::new().read(true).custom_flags(O_NOFOLLOW).open(&contained) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ReadContainedWatchdogFileResult::Missing,
        Err(e) if e.raw_os_error() == Some(62) || e.raw_os_error() == Some(40) => {
            return ReadContainedWatchdogFileResult::Invalid {
                canonical_workspace_root: real_root,
                relative_path: relative_path.to_owned(),
                error: "WATCHDOG.md cannot be a symbolic link.".to_owned(),
            };
        }
        Err(_) => {
            return ReadContainedWatchdogFileResult::Invalid {
                canonical_workspace_root: real_root,
                relative_path: relative_path.to_owned(),
                error: "WATCHDOG.md could not be read.".to_owned(),
            };
        }
    };
    let Ok(meta) = file.metadata() else {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: "WATCHDOG.md could not be read.".to_owned(),
        };
    };
    if !meta.is_file() {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: "WATCHDOG.md must be a regular file.".to_owned(),
        };
    }
    if meta.len() as usize > MAX_WATCHDOG_GUIDANCE_BYTES {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: format!("WATCHDOG.md exceeds the {MAX_WATCHDOG_GUIDANCE_BYTES} byte limit."),
        };
    }

    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > MAX_WATCHDOG_GUIDANCE_BYTES {
                    return ReadContainedWatchdogFileResult::Invalid {
                        canonical_workspace_root: real_root,
                        relative_path: relative_path.to_owned(),
                        error: format!("WATCHDOG.md exceeds the {MAX_WATCHDOG_GUIDANCE_BYTES} byte limit."),
                    };
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(_) => {
                return ReadContainedWatchdogFileResult::Invalid {
                    canonical_workspace_root: real_root,
                    relative_path: relative_path.to_owned(),
                    error: "WATCHDOG.md could not be read.".to_owned(),
                };
            }
        }
    }

    let Ok(content) = String::from_utf8(buf) else {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: "WATCHDOG.md must be valid UTF-8 text.".to_owned(),
        };
    };
    if has_disallowed_watchdog_chars(&content) {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: "WATCHDOG.md contains disallowed control or bidi characters.".to_owned(),
        };
    }
    if RE_ENVELOPE_BREAKOUT.is_match(&content) {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: "WATCHDOG.md contains reserved XML envelope tags.".to_owned(),
        };
    }
    if content.trim().is_empty() {
        return ReadContainedWatchdogFileResult::Invalid {
            canonical_workspace_root: real_root,
            relative_path: relative_path.to_owned(),
            error: "WATCHDOG.md is empty.".to_owned(),
        };
    }
    let digest = compute_watchdog_guidance_digest(&content);
    ReadContainedWatchdogFileResult::Ok {
        canonical_workspace_root: real_root,
        relative_path: relative_path.to_owned(),
        content,
        digest,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DigestTrustVerdict {
    Approved,
    WaitingForApproval,
    Changed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrustEntry {
    digest: String,
    approved_at: i64,
    label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrustDocument {
    version: u8,
    entries: BTreeMap<String, TrustEntry>,
}

/// Persisted `0o600` digest trust store for `WATCHDOG.md` guidance.
pub struct SubagentWatchdogTrustStore {
    path_fn: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    entries: Mutex<BTreeMap<String, TrustEntry>>,
    read_error: Mutex<Option<String>>,
}

impl SubagentWatchdogTrustStore {
    pub fn new(
        profile_root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    ) -> Self {
        let clock = now.unwrap_or_else(|| {
            let c = SystemClock::new();
            Arc::new(move || c.now_ms())
        });
        let path_fn: Arc<dyn Fn() -> PathBuf + Send + Sync> =
            Arc::new(move || profile_root().join(WATCHDOG_GUIDANCE_TRUST_FILENAME));
        Self { path_fn, now: clock, entries: Mutex::new(BTreeMap::new()), read_error: Mutex::new(None) }
    }

    pub fn has_read_error(&self) -> bool {
        self.read_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
    }

    pub fn last_read_error(&self) -> Option<String> {
        self.read_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn load(&self) -> Result<(), String> {
        let path = (self.path_fn)();
        match fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = BTreeMap::new();
                *self.read_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                Ok(())
            }
            Err(e) => {
                let msg = format!("Failed to read watchdog trust store: {e}");
                *self.read_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(msg.clone());
                Err(msg)
            }
            Ok(raw) => match serde_json::from_str::<TrustDocument>(&raw) {
                Ok(doc) => {
                    *self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = doc.entries;
                    *self.read_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                    Ok(())
                }
                Err(e) => {
                    let msg = format!("Corrupt watchdog trust store: {e}");
                    *self.read_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(msg.clone());
                    Err(msg)
                }
            },
        }
    }

    fn persist(&self) -> Result<(), String> {
        let path = (self.path_fn)();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let doc = TrustDocument { version: 1, entries };
        let json = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json.as_bytes()).map_err(|e| e.to_string())?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn key(canonical_root: &str, relative_path: &str) -> String {
        format!("{}\0{}", watchdog_guidance_scope_key(canonical_root), relative_path)
    }

    pub fn verdict(&self, canonical_root: &str, relative_path: &str, digest: &str) -> DigestTrustVerdict {
        if self.has_read_error() {
            return DigestTrustVerdict::WaitingForApproval;
        }
        let guard = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.get(&Self::key(canonical_root, relative_path)) {
            None => DigestTrustVerdict::WaitingForApproval,
            Some(entry) if entry.digest == digest => DigestTrustVerdict::Approved,
            Some(_) => DigestTrustVerdict::Changed,
        }
    }

    pub fn approve(&self, canonical_root: &str, relative_path: &str, digest: &str) -> Result<(), String> {
        self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(
            Self::key(canonical_root, relative_path),
            TrustEntry { digest: digest.to_owned(), approved_at: (self.now)(), label: relative_path.to_owned() },
        );
        self.persist()
    }

    pub fn revoke(
        &self,
        canonical_root: &str,
        relative_path: &str,
        expected_digest: Option<&str>,
    ) -> Result<(), String> {
        let key = Self::key(canonical_root, relative_path);
        {
            let mut guard = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let should_remove = match (guard.get(&key), expected_digest) {
                (Some(e), Some(d)) => e.digest == d,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if should_remove {
                guard.remove(&key);
            }
        }
        self.persist()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWatchdogWorkspaceRef {
    pub id: String,
    pub name: String,
    pub folder_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedWatchdogGuidance {
    pub relative_path: String,
    pub digest: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWatchdogGuidanceItem {
    pub id: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub workspace_root: PathBuf,
    pub relative_path: String,
    pub status: String,
    pub digest: Option<String>,
    pub preview: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWatchdogGuidanceListResponse {
    pub enabled: bool,
    pub trust_store_error: Option<String>,
    pub items: Vec<SubagentWatchdogGuidanceItem>,
}

/// `SubagentWatchdogService`.
pub struct SubagentWatchdogService {
    pub trust_store: SubagentWatchdogTrustStore,
    list_workspaces: Arc<dyn Fn() -> Vec<SubagentWatchdogWorkspaceRef> + Send + Sync>,
    is_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl SubagentWatchdogService {
    pub fn new(
        profile_root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
        list_workspaces: Arc<dyn Fn() -> Vec<SubagentWatchdogWorkspaceRef> + Send + Sync>,
        is_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    ) -> Self {
        let trust_path = profile_root().join(WATCHDOG_GUIDANCE_TRUST_FILENAME);
        aiden_tools::coding::add_protected_agent_config_roots(&[trust_path]);
        Self { trust_store: SubagentWatchdogTrustStore::new(profile_root, now), list_workspaces, is_enabled }
    }

    pub fn list(&self) -> SubagentWatchdogGuidanceListResponse {
        self.trust_store.load().ok();
        let enabled = (self.is_enabled)();
        let mut items = Vec::new();
        for ws in (self.list_workspaces)() {
            for rel in WATCHDOG_GUIDANCE_CANDIDATE_PATHS {
                match read_contained_watchdog_file(&ws.folder_path, rel) {
                    ReadContainedWatchdogFileResult::Missing => {}
                    ReadContainedWatchdogFileResult::Invalid { canonical_workspace_root, relative_path, error } => {
                        items.push(SubagentWatchdogGuidanceItem {
                            id: format!("{}:{relative_path}", ws.id),
                            workspace_id: ws.id.clone(),
                            workspace_name: ws.name.clone(),
                            workspace_root: canonical_workspace_root,
                            relative_path,
                            status: "invalid".to_owned(),
                            digest: None,
                            preview: None,
                            error: Some(error),
                        });
                    }
                    ReadContainedWatchdogFileResult::Ok {
                        canonical_workspace_root,
                        relative_path,
                        content,
                        digest,
                    } => {
                        let v = self.trust_store.verdict(
                            &canonical_workspace_root.to_string_lossy(),
                            &relative_path,
                            &digest,
                        );
                        let status = match v {
                            DigestTrustVerdict::Approved => "approved",
                            DigestTrustVerdict::WaitingForApproval => "waiting-for-approval",
                            DigestTrustVerdict::Changed => "changed",
                        };
                        items.push(SubagentWatchdogGuidanceItem {
                            id: format!("{}:{relative_path}", ws.id),
                            workspace_id: ws.id.clone(),
                            workspace_name: ws.name.clone(),
                            workspace_root: canonical_workspace_root,
                            relative_path,
                            status: status.to_owned(),
                            digest: Some(digest),
                            preview: Some(content),
                            error: None,
                        });
                    }
                }
            }
        }
        SubagentWatchdogGuidanceListResponse { enabled, trust_store_error: self.trust_store.last_read_error(), items }
    }

    pub fn approve(
        &self,
        workspace_id: &str,
        relative_path: &str,
        expected_digest: &str,
    ) -> Result<SubagentWatchdogGuidanceListResponse, String> {
        self.trust_store.load().ok();
        if self.trust_store.has_read_error() {
            return Err(self.trust_store.last_read_error().unwrap_or_else(|| {
                "Watchdog guidance trust store could not be loaded; repair it before approving.".to_owned()
            }));
        }
        let ws = (self.list_workspaces)()
            .into_iter()
            .find(|w| w.id == workspace_id)
            .ok_or_else(|| "WATCHDOG.md approval requires a valid configured workspace.".to_owned())?;
        match read_contained_watchdog_file(&ws.folder_path, relative_path) {
            ReadContainedWatchdogFileResult::Missing => {
                Err(format!("{relative_path} does not exist in this workspace."))
            }
            ReadContainedWatchdogFileResult::Invalid { error, .. } => Err(error),
            ReadContainedWatchdogFileResult::Ok { canonical_workspace_root, relative_path: rel, digest, .. } => {
                if digest != expected_digest {
                    return Err(format!(
                        "{rel} changed on disk before approval. Refresh and review the updated digest."
                    ));
                }
                self.trust_store.approve(&canonical_workspace_root.to_string_lossy(), &rel, &digest)?;
                Ok(self.list())
            }
        }
    }

    pub fn revoke(
        &self,
        workspace_id: &str,
        relative_path: &str,
        digest: Option<&str>,
    ) -> Result<SubagentWatchdogGuidanceListResponse, String> {
        self.trust_store.load().ok();
        if self.trust_store.has_read_error() {
            return Err(self.trust_store.last_read_error().unwrap_or_else(|| {
                "Watchdog guidance trust store could not be loaded; repair it before revoking.".to_owned()
            }));
        }
        let ws = (self.list_workspaces)()
            .into_iter()
            .find(|w| w.id == workspace_id)
            .ok_or_else(|| "WATCHDOG.md revocation requires a valid configured workspace.".to_owned())?;
        let canonical_root = fs::canonicalize(&ws.folder_path).unwrap_or(ws.folder_path);
        self.trust_store.revoke(&canonical_root.to_string_lossy(), relative_path, digest)?;
        Ok(self.list())
    }

    /// `loadApprovedGuidanceForWorkspace`.
    pub fn load_approved_guidance_for_workspace(&self, workspace_root: &Path) -> Option<ApprovedWatchdogGuidance> {
        if !(self.is_enabled)() || workspace_root.as_os_str().is_empty() {
            return None;
        }
        self.trust_store.load().ok();
        if self.trust_store.has_read_error() {
            return None;
        }
        for rel in WATCHDOG_GUIDANCE_CANDIDATE_PATHS {
            match read_contained_watchdog_file(workspace_root, rel) {
                ReadContainedWatchdogFileResult::Missing => continue,
                ReadContainedWatchdogFileResult::Invalid { .. } => return None,
                ReadContainedWatchdogFileResult::Ok { canonical_workspace_root, relative_path, content, digest } => {
                    let v =
                        self.trust_store.verdict(&canonical_workspace_root.to_string_lossy(), &relative_path, &digest);
                    if v == DigestTrustVerdict::Approved {
                        return Some(ApprovedWatchdogGuidance { relative_path, digest, content });
                    }
                    // Fail closed: do NOT fall through from `.aiden/WATCHDOG.md` to `WATCHDOG.md`.
                    return None;
                }
            }
        }
        None
    }
}

/// Strict IPC request validator matching `main/handlers/subagent-watchdog.ts`.
pub fn validate_watchdog_approve_request(
    workspace_id: &str,
    relative_path: &str,
    expected_digest: &str,
) -> Result<(), String> {
    if workspace_id.trim().is_empty()
        || !is_watchdog_relative_path(relative_path)
        || expected_digest.len() != 64
        || !expected_digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Invalid subagent watchdog approval request.".to_owned());
    }
    Ok(())
}

/// Strict IPC handler dispatch matching `registerSubagentWatchdogHandlers`.
pub fn dispatch_watchdog_ipc(
    channel: &str,
    sender_authorized: bool,
    service: &SubagentWatchdogService,
    workspace_id: Option<&str>,
    relative_path: Option<&str>,
    expected_digest: Option<&str>,
) -> Result<SubagentWatchdogGuidanceListResponse, String> {
    if !sender_authorized {
        return Err("unauthorized sender".to_owned());
    }
    match channel {
        "subagents:watchdog:list" => Ok(service.list()),
        "subagents:watchdog:approve" => {
            let ws = workspace_id.ok_or_else(|| "Invalid subagent watchdog approval request.".to_owned())?;
            let rel = relative_path.ok_or_else(|| "Invalid subagent watchdog approval request.".to_owned())?;
            let dig = expected_digest.ok_or_else(|| "Invalid subagent watchdog approval request.".to_owned())?;
            validate_watchdog_approve_request(ws, rel, dig)?;
            service.approve(ws, rel, dig)
        }
        "subagents:watchdog:revoke" => {
            let ws = workspace_id.ok_or_else(|| "Invalid subagent watchdog revoke request.".to_owned())?;
            let rel = relative_path.ok_or_else(|| "Invalid subagent watchdog revoke request.".to_owned())?;
            if ws.trim().is_empty() || !is_watchdog_relative_path(rel) {
                return Err("Invalid subagent watchdog revoke request.".to_owned());
            }
            service.revoke(ws, rel, expected_digest)
        }
        _ => Err(format!("Unknown watchdog IPC channel: {channel}")),
    }
}
