//! Device-local records for live design apps (`app-records.ts`): launch consent per app root,
//! install stamps per install root, sticky ports, attach approvals, and board consents/ports.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};

use aiden_core::{Clock, SystemClock};
use aiden_design_core::design_app::PackageManagerName;
use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

/// Maximum retained workspaces and app roots per workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignAppRecordCaps {
    /// Maximum workspaces kept.
    pub workspaces: usize,
    /// Maximum app roots kept per category per workspace.
    pub app_roots: usize,
}

/// Default record retention caps (`DESIGN_APP_RECORD_CAPS`).
pub const DESIGN_APP_RECORD_CAPS: DesignAppRecordCaps = DesignAppRecordCaps { workspaces: 256, app_roots: 16 };

/// Launch consent record for an app root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppConsentRecord {
    /// Launch surface SHA-256 fingerprint.
    pub fingerprint: String,
    /// Script name approved.
    pub script: String,
    /// Whether the approved card showed the install command.
    pub install_shown: bool,
    /// Epoch ms timestamp.
    pub at: i64,
}

/// Install progress state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallRecordState {
    /// Install started.
    Started,
    /// Install finished.
    Done,
}

/// Install stamp for an install root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppInstallRecord {
    /// Started vs done.
    pub state: InstallRecordState,
    /// Package manager used.
    pub manager: PackageManagerName,
    /// Lockfile (or package.json) hash.
    pub lock_hash: String,
    /// Epoch ms timestamp.
    pub at: i64,
}

/// Input for [`DesignAppRecords::mark_install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRecordInput {
    /// Started vs done.
    pub state: InstallRecordState,
    /// Package manager used.
    pub manager: PackageManagerName,
    /// Lockfile (or package.json) hash.
    pub lock_hash: String,
}

/// Approved attach record for an `apps[].url` root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppAttachRecord {
    /// Canonical loopback origin shown on card.
    pub origin: String,
    /// `.aiden/canvas.json` url as written.
    pub config_url: String,
    /// Workspace realpath at approval time.
    pub workspace_real: String,
    /// Epoch ms timestamp.
    pub at: i64,
}

/// Input for [`DesignAppRecords::approve_attach`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachRecordInput {
    /// Canonical loopback origin.
    pub origin: String,
    /// `.aiden/canvas.json` url as written.
    pub config_url: String,
    /// Workspace realpath at approval time.
    pub workspace_real: String,
}

/// Component board runtime kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignBoardRuntime {
    /// App's own Vite.
    AppVite,
    /// Aiden's bundled Vite.
    BundledVite,
}

/// Approved board consent per app root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignBoardConsentRecord {
    /// Board launch fingerprint.
    pub fingerprint: String,
    /// Runtime kind.
    pub runtime: DesignBoardRuntime,
    /// Whether install command was shown.
    pub install_shown: bool,
    /// Epoch ms timestamp.
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PortEntry {
    port: u16,
    at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRecords {
    at: i64,
    consents: IndexMap<String, DesignAppConsentRecord>,
    installs: IndexMap<String, DesignAppInstallRecord>,
    ports: IndexMap<String, PortEntry>,
    attaches: IndexMap<String, DesignAppAttachRecord>,
    boards: IndexMap<String, DesignBoardConsentRecord>,
    board_ports: IndexMap<String, PortEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecordsFile {
    version: u32,
    workspaces: IndexMap<String, WorkspaceRecords>,
}

impl Default for RecordsFile {
    fn default() -> Self {
        Self { version: 1, workspaces: IndexMap::new() }
    }
}

fn parse_time(val: Option<&Value>) -> Option<i64> {
    let n = val?.as_f64()?;
    if n.is_finite() { Some(n as i64) } else { None }
}

fn parse_pm(s: &str) -> Option<PackageManagerName> {
    match s {
        "npm" => Some(PackageManagerName::Npm),
        "pnpm" => Some(PackageManagerName::Pnpm),
        "yarn" => Some(PackageManagerName::Yarn),
        "bun" => Some(PackageManagerName::Bun),
        _ => None,
    }
}

fn parse_consent(val: &Value) -> Option<DesignAppConsentRecord> {
    let obj = val.as_object()?;
    Some(DesignAppConsentRecord {
        fingerprint: obj.get("fingerprint")?.as_str()?.to_owned(),
        script: obj.get("script")?.as_str()?.to_owned(),
        install_shown: obj.get("installShown")?.as_bool()?,
        at: parse_time(obj.get("at"))?,
    })
}

fn parse_install(val: &Value) -> Option<DesignAppInstallRecord> {
    let obj = val.as_object()?;
    let state = match obj.get("state")?.as_str()? {
        "started" => InstallRecordState::Started,
        "done" => InstallRecordState::Done,
        _ => return None,
    };
    let manager = parse_pm(obj.get("manager")?.as_str()?)?;
    Some(DesignAppInstallRecord {
        state,
        manager,
        lock_hash: obj.get("lockHash")?.as_str()?.to_owned(),
        at: parse_time(obj.get("at"))?,
    })
}

fn parse_port(val: &Value) -> Option<PortEntry> {
    let obj = val.as_object()?;
    let port_f = obj.get("port")?.as_f64()?;
    if !port_f.is_finite() || port_f.fract() != 0.0 || !(1.0..=65_535.0).contains(&port_f) {
        return None;
    }
    Some(PortEntry { port: port_f as u16, at: parse_time(obj.get("at"))? })
}

fn parse_attach(val: &Value) -> Option<DesignAppAttachRecord> {
    let obj = val.as_object()?;
    Some(DesignAppAttachRecord {
        origin: obj.get("origin")?.as_str()?.to_owned(),
        config_url: obj.get("configUrl")?.as_str()?.to_owned(),
        workspace_real: obj.get("workspaceReal")?.as_str()?.to_owned(),
        at: parse_time(obj.get("at"))?,
    })
}

fn parse_board_consent(val: &Value) -> Option<DesignBoardConsentRecord> {
    let obj = val.as_object()?;
    let runtime = match obj.get("runtime")?.as_str()? {
        "app-vite" => DesignBoardRuntime::AppVite,
        "bundled-vite" => DesignBoardRuntime::BundledVite,
        _ => return None,
    };
    Some(DesignBoardConsentRecord {
        fingerprint: obj.get("fingerprint")?.as_str()?.to_owned(),
        runtime,
        install_shown: obj.get("installShown")?.as_bool()?,
        at: parse_time(obj.get("at"))?,
    })
}

fn parse_entries<T>(val: Option<&Value>, parse_fn: fn(&Value) -> Option<T>) -> IndexMap<String, T> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return IndexMap::new();
    };
    let mut out = IndexMap::new();
    for (k, v) in obj {
        if let Some(parsed) = parse_fn(v) {
            out.insert(k.clone(), parsed);
        }
    }
    out
}

fn parse_records(text: &str) -> RecordsFile {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(text) else {
        return RecordsFile::default();
    };
    if root.get("version").and_then(Value::as_u64) != Some(1) {
        return RecordsFile::default();
    }
    let Some(raw_workspaces) = root.get("workspaces").and_then(Value::as_object) else {
        return RecordsFile::default();
    };
    let mut workspaces = IndexMap::new();
    for (id, raw) in raw_workspaces {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(at) = parse_time(obj.get("at")) else {
            continue;
        };
        workspaces.insert(
            id.clone(),
            WorkspaceRecords {
                at,
                consents: parse_entries(obj.get("consents"), parse_consent),
                installs: parse_entries(obj.get("installs"), parse_install),
                ports: parse_entries(obj.get("ports"), parse_port),
                attaches: parse_entries(obj.get("attaches"), parse_attach),
                boards: parse_entries(obj.get("boards"), parse_board_consent),
                board_ports: parse_entries(obj.get("boardPorts"), parse_port),
            },
        );
    }
    RecordsFile { version: 1, workspaces }
}

fn cap_by_age<T>(map: IndexMap<String, T>, cap: usize, at_of: fn(&T) -> i64) -> IndexMap<String, T> {
    let mut pairs: Vec<(String, T)> = map.into_iter().collect();
    pairs.sort_by_key(|(_, left)| std::cmp::Reverse(at_of(left)));
    pairs.truncate(cap);
    pairs.into_iter().collect()
}

fn to_aiden_json(file: &RecordsFile) -> Result<aiden_json::Value, String> {
    let text = serde_json::to_string(file).map_err(|e| e.to_string())?;
    aiden_json::parse(&text).map_err(|e| e.to_string())
}

static PATH_LOCKS: LazyLock<StdMutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

fn normalize_lock_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn lock_for_path(path: &Path) -> Arc<Mutex<()>> {
    let key = normalize_lock_path(path);
    let mut table = match PATH_LOCKS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    Arc::clone(table.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

/// Serialized, atomic, mode-0600 device-local design app records store.
#[derive(Clone)]
pub struct DesignAppRecords {
    file: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl DesignAppRecords {
    /// Create a records store pointing at `file` with the system wall clock.
    pub fn new(file: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        let clock = SystemClock::new();
        Self::with_now(file, move || clock.now_ms())
    }

    /// Create a records store with an injectable `now` clock (milliseconds).
    pub fn with_now(
        file: impl Fn() -> PathBuf + Send + Sync + 'static,
        now: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self { file: Arc::new(file), now: Arc::new(now) }
    }

    fn load_sync(path: &Path) -> RecordsFile {
        match std::fs::read_to_string(path) {
            Ok(text) => parse_records(&text),
            Err(_) => RecordsFile::default(),
        }
    }

    fn save_sync(path: &Path, data: &RecordsFile) -> Result<(), String> {
        let val = to_aiden_json(data)?;
        let opts = WriteJson {
            space: Some(2),
            trailing_newline: false,
            write: WriteAtomic { mode: Some(0o600), ..Default::default() },
        };
        write_json_atomic(path, &val, opts).map_err(|e| e.to_string())
    }

    async fn read<T>(&self, pick: impl FnOnce(&RecordsFile) -> T) -> T {
        let path = (self.file)();
        let lock = lock_for_path(&path);
        let _guard = lock.lock().await;
        let data = Self::load_sync(&path);
        pick(&data)
    }

    async fn update(&self, workspace_id: &str, change: impl FnOnce(&mut WorkspaceRecords, i64)) -> Result<(), String> {
        let path = (self.file)();
        let lock = lock_for_path(&path);
        let _guard = lock.lock().await;
        let mut data = Self::load_sync(&path);
        let at = (self.now)();
        let mut records =
            data.workspaces.shift_remove(workspace_id).unwrap_or_else(|| WorkspaceRecords { at, ..Default::default() });
        change(&mut records, at);
        records.at = at;
        records.consents = cap_by_age(records.consents, DESIGN_APP_RECORD_CAPS.app_roots, |r| r.at);
        records.installs = cap_by_age(records.installs, DESIGN_APP_RECORD_CAPS.app_roots, |r| r.at);
        records.ports = cap_by_age(records.ports, DESIGN_APP_RECORD_CAPS.app_roots, |r| r.at);
        records.attaches = cap_by_age(records.attaches, DESIGN_APP_RECORD_CAPS.app_roots, |r| r.at);
        records.boards = cap_by_age(records.boards, DESIGN_APP_RECORD_CAPS.app_roots, |r| r.at);
        records.board_ports = cap_by_age(records.board_ports, DESIGN_APP_RECORD_CAPS.app_roots, |r| r.at);
        data.workspaces.insert(workspace_id.to_owned(), records);
        data.workspaces = cap_by_age(data.workspaces, DESIGN_APP_RECORD_CAPS.workspaces, |r| r.at);
        Self::save_sync(&path, &data)
    }

    /// Stored launch consent for `(workspace_id, app_root)`.
    pub async fn consent_of(&self, workspace_id: &str, app_root: &str) -> Option<DesignAppConsentRecord> {
        self.read(|data| data.workspaces.get(workspace_id).and_then(|w| w.consents.get(app_root)).cloned()).await
    }

    /// Stores the consent only when `shown` still equals `current`; returns `Ok(true)` when stored.
    pub async fn approve_shown(
        &self,
        workspace_id: &str,
        app_root: &str,
        script: &str,
        install_shown: bool,
        shown: &str,
        current: &str,
    ) -> Result<bool, String> {
        if shown != current {
            return Ok(false);
        }
        let app_root_owned = app_root.to_owned();
        let script_owned = script.to_owned();
        let shown_owned = shown.to_owned();
        self.update(workspace_id, move |records, at| {
            records.consents.insert(
                app_root_owned,
                DesignAppConsentRecord { fingerprint: shown_owned, script: script_owned, install_shown, at },
            );
        })
        .await?;
        Ok(true)
    }

    /// Stored install stamp for `(workspace_id, install_root)`.
    pub async fn install_of(&self, workspace_id: &str, install_root: &str) -> Option<DesignAppInstallRecord> {
        self.read(|data| data.workspaces.get(workspace_id).and_then(|w| w.installs.get(install_root)).cloned()).await
    }

    /// Records an install stamp for `(workspace_id, install_root)`.
    pub async fn mark_install(
        &self,
        workspace_id: &str,
        install_root: &str,
        record: InstallRecordInput,
    ) -> Result<(), String> {
        let key = install_root.to_owned();
        self.update(workspace_id, move |records, at| {
            records.installs.insert(
                key,
                DesignAppInstallRecord {
                    state: record.state,
                    manager: record.manager,
                    lock_hash: record.lock_hash,
                    at,
                },
            );
        })
        .await
    }

    /// Stored sticky port for `(workspace_id, app_root)`.
    pub async fn port_of(&self, workspace_id: &str, app_root: &str) -> Option<u16> {
        self.read(|data| data.workspaces.get(workspace_id).and_then(|w| w.ports.get(app_root)).map(|p| p.port)).await
    }

    /// Stores a sticky port for `(workspace_id, app_root)`.
    pub async fn set_port(&self, workspace_id: &str, app_root: &str, port: u16) -> Result<(), String> {
        let key = app_root.to_owned();
        self.update(workspace_id, move |records, at| {
            records.ports.insert(key, PortEntry { port, at });
        })
        .await
    }

    /// Stored attach approval for `(workspace_id, app_root)`.
    pub async fn attach_of(&self, workspace_id: &str, app_root: &str) -> Option<DesignAppAttachRecord> {
        self.read(|data| data.workspaces.get(workspace_id).and_then(|w| w.attaches.get(app_root)).cloned()).await
    }

    /// Stores an attach approval for `(workspace_id, app_root)`.
    pub async fn approve_attach(
        &self,
        workspace_id: &str,
        app_root: &str,
        record: AttachRecordInput,
    ) -> Result<(), String> {
        let key = app_root.to_owned();
        self.update(workspace_id, move |records, at| {
            records.attaches.insert(
                key,
                DesignAppAttachRecord {
                    origin: record.origin,
                    config_url: record.config_url,
                    workspace_real: record.workspace_real,
                    at,
                },
            );
        })
        .await
    }

    /// Stored board consent for `(workspace_id, app_root)`.
    pub async fn board_consent_of(&self, workspace_id: &str, app_root: &str) -> Option<DesignBoardConsentRecord> {
        self.read(|data| data.workspaces.get(workspace_id).and_then(|w| w.boards.get(app_root)).cloned()).await
    }

    /// Stores a board consent only when `shown` still matches `current`.
    pub async fn approve_board_shown(
        &self,
        workspace_id: &str,
        app_root: &str,
        runtime: DesignBoardRuntime,
        install_shown: bool,
        shown: &str,
        current: &str,
    ) -> Result<bool, String> {
        if shown != current {
            return Ok(false);
        }
        let key = app_root.to_owned();
        let shown_owned = shown.to_owned();
        self.update(workspace_id, move |records, at| {
            records
                .boards
                .insert(key, DesignBoardConsentRecord { fingerprint: shown_owned, runtime, install_shown, at });
        })
        .await?;
        Ok(true)
    }

    /// Stored sticky board port for `(workspace_id, app_root)`.
    pub async fn board_port_of(&self, workspace_id: &str, app_root: &str) -> Option<u16> {
        self.read(|data| data.workspaces.get(workspace_id).and_then(|w| w.board_ports.get(app_root)).map(|p| p.port))
            .await
    }

    /// Stores a sticky board port for `(workspace_id, app_root)`.
    pub async fn set_board_port(&self, workspace_id: &str, app_root: &str, port: u16) -> Result<(), String> {
        let key = app_root.to_owned();
        self.update(workspace_id, move |records, at| {
            records.board_ports.insert(key, PortEntry { port, at });
        })
        .await
    }

    /// Removes all records for `workspace_id`.
    pub async fn forget_workspace(&self, workspace_id: &str) -> Result<(), String> {
        let path = (self.file)();
        let lock = lock_for_path(&path);
        let _guard = lock.lock().await;
        let mut data = Self::load_sync(&path);
        if !data.workspaces.contains_key(workspace_id) {
            return Ok(());
        }
        data.workspaces.shift_remove(workspace_id);
        Self::save_sync(&path, &data)
    }
}
