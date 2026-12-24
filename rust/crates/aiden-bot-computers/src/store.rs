//! Durable atomic Bot-computers state store (`main/services/bot-computers/store.ts`).

use aiden_core::{Clock as _, SystemClock};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use tokio::sync::Mutex;

use crate::shared::{BOT_COMPUTER_IDLE_STOP_CHOICES, BotComputersSettings};
use crate::vm_names::is_aiden_vm_name;

/// Guest driver record stored on the base and copied to cloned Bot computers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerGuestDriverRecord {
    pub version: String,
    pub home: String,
    pub uid: u32,
}

/// One Bot's computer record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerRecord {
    pub vm_name: String,
    pub base_build: String,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_driver: Option<BotComputerGuestDriverRecord>,
}

/// Persisted setup state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersSetupRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ipsw_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_driver: Option<BotComputerGuestDriverRecord>,
}

/// Root persisted state file (`<userData>/bot-computers/state.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersState {
    pub version: u32,
    pub settings: BotComputersSettings,
    pub setup: BotComputersSetupRecord,
    pub computers: IndexMap<String, BotComputerRecord>,
    /// The file holds what Aiden's Linux Bot computers record, which this version can't run yet.
    #[serde(skip)]
    pub linux_computers: bool,
}

const STATE_VERSION: u32 = 1;

/// Whether the file's `version` is one this code doesn't know, so it must not be written.
fn unknown_version(input: &Map<String, Value>) -> bool {
    input.get("version").is_some_and(|version| version.as_u64() != Some(u64::from(STATE_VERSION)))
}

/// Whether a version of Aiden with Linux Bot computers has written this file. It adds these keys on
/// its first launch, even when they are empty, and deletes the macOS computers it finds. A Debian
/// build or an `aiden-vm-*` name still says so after an older version dropped the keys.
fn has_linux_computers(input: &Map<String, Value>) -> bool {
    let setup = |key: &str| input.get("setup").and_then(|setup| setup.get(key));
    let linux_vm = |entry: &Value| {
        entry.get("vmName").and_then(Value::as_str).is_some_and(|name| name.starts_with("aiden-vm-"))
            || entry.get("migratedFromMacos").is_some()
    };
    unknown_version(input)
        || ["vms", "assignments", "macosMigration"].iter().any(|key| input.contains_key(*key))
        || input.get("settings").is_some_and(|settings| settings.get("defaultComputerMode").is_some())
        || setup("guestOs").is_some()
        || setup("baseBuild").and_then(Value::as_str).is_some_and(|build| LINUX_BUILD_RE.is_match(build))
        || input.get("computers").and_then(Value::as_object).is_some_and(|all| all.values().any(linux_vm))
}

/// Empty default state (`emptyBotComputersState`).
pub fn empty_bot_computers_state() -> BotComputersState {
    BotComputersState {
        version: STATE_VERSION,
        settings: BotComputersSettings::default(),
        setup: BotComputersSetupRecord::default(),
        computers: IndexMap::new(),
        linux_computers: false,
    }
}

/// A Debian image's build (`20261123-2671`); macOS builds look like `25G83`.
static LINUX_BUILD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{8}-\d+$").expect("Linux build regex"));
static DRIVER_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,4}\.\d{1,4}\.\d{1,6}$").expect("driver version regex"));
static DRIVER_HOME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/(?:Users|home)/[A-Za-z0-9._-]{1,64}$").expect("driver home regex"));

pub(crate) fn text(value: Option<&Value>, limit: usize) -> Option<String> {
    let s = value?.as_str()?;
    if s.is_empty() || s.len() > limit { None } else { Some(s.to_owned()) }
}

pub(crate) fn parse_guest_driver(value: Option<&Value>) -> Option<BotComputerGuestDriverRecord> {
    let obj = value?.as_object()?;
    let version = obj.get("version")?.as_str()?;
    let home = obj.get("home")?.as_str()?;
    let uid = obj.get("uid")?.as_u64()?;
    if !DRIVER_VERSION_RE.is_match(version) {
        return None;
    }
    if !DRIVER_HOME_RE.is_match(home) {
        return None;
    }
    if uid > 9_999_999 {
        return None;
    }
    Some(BotComputerGuestDriverRecord { version: version.to_owned(), home: home.to_owned(), uid: uid as u32 })
}

/// Parse persisted state, keeping valid fields and dropping invalid/foreign entries (`parseBotComputersState`).
pub fn parse_bot_computers_state(value: &Value) -> BotComputersState {
    let mut state = empty_bot_computers_state();
    let Some(input) = value.as_object() else {
        return state;
    };
    state.linux_computers = has_linux_computers(input);
    if let Some(settings) = input.get("settings").and_then(Value::as_object) {
        if let Some(mr) = settings.get("maxRunning").and_then(Value::as_u64)
            && (1..=4).contains(&mr)
        {
            state.settings.max_running = mr as u8;
        }
        if let Some(idle) = settings.get("idleStopMinutes").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok())
            && BOT_COMPUTER_IDLE_STOP_CHOICES.contains(&idle)
        {
            state.settings.idle_stop_minutes = idle;
        }
    }
    if let Some(setup) = input.get("setup").and_then(Value::as_object) {
        let base_build = text(setup.get("baseBuild"), 32);
        let base_version = text(setup.get("baseVersion"), 32);
        let ipsw_path = text(setup.get("ipswPath"), 4096);
        if let Some(b) = &base_build {
            state.setup.base_build = Some(b.clone());
        }
        if let Some(v) = base_version {
            state.setup.base_version = Some(v);
        }
        if let Some(p) = ipsw_path
            && Path::new(&p).is_absolute()
        {
            state.setup.ipsw_path = Some(p);
        }
        if base_build.is_some()
            && let Some(driver) = parse_guest_driver(setup.get("guestDriver"))
        {
            state.setup.guest_driver = Some(driver);
        }
    }
    if let Some(computers) = input.get("computers").and_then(Value::as_object) {
        for (bot_id, raw) in computers {
            if bot_id.is_empty() || bot_id.len() > 200 {
                continue;
            }
            let Some(entry) = raw.as_object() else {
                continue;
            };
            let Some(vm_name) = text(entry.get("vmName"), 64) else {
                continue;
            };
            if !is_aiden_vm_name(&vm_name) {
                continue;
            }
            let Some(base_build) = entry.get("baseBuild").and_then(Value::as_str).filter(|s| s.len() <= 32) else {
                continue;
            };
            let Some(created_at) = entry.get("createdAt").and_then(Value::as_u64) else {
                continue;
            };
            let last_used_at = entry.get("lastUsedAt").and_then(Value::as_u64);
            let guest_driver = parse_guest_driver(entry.get("guestDriver"));
            state.computers.insert(
                bot_id.clone(),
                BotComputerRecord {
                    vm_name,
                    base_build: base_build.to_owned(),
                    created_at,
                    last_used_at,
                    guest_driver,
                },
            );
        }
    }
    state
}

/// Write into `raw` only what changed between `before` and `after`, so everything this version
/// doesn't read (another version's fields, or entries it skipped) stays as it was.
fn apply_changes(raw: &mut Value, before: Option<&Value>, after: &Value) {
    if let (Value::Object(raw), Some(Value::Object(before)), Value::Object(after)) = (&mut *raw, before, after) {
        for key in before.keys().filter(|key| !after.contains_key(*key)) {
            raw.shift_remove(key);
        }
        for (key, value) in after {
            match raw.get_mut(key) {
                Some(current) => apply_changes(current, before.get(key), value),
                None => {
                    raw.insert(key.clone(), value.clone());
                }
            }
        }
    } else if before != Some(after) {
        *raw = after.clone();
    }
}

/// Serialized, atomic JSON store (`createBotComputersStore`).
#[derive(Debug, Clone)]
pub struct BotComputersStore {
    file: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl BotComputersStore {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        Self { file: file.into(), lock: Arc::new(Mutex::new(())) }
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// The file as it is, or `None` when there is none or it isn't a JSON object.
    fn load_raw(&self, backup_corrupt: bool) -> Result<Option<Value>, String> {
        let bytes = match std::fs::read(&self.file) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.to_string()),
        };
        if let Ok(value @ Value::Object(_)) = serde_json::from_slice(&bytes) {
            return Ok(Some(value));
        }
        if backup_corrupt {
            let mut name = self.file.clone().into_os_string();
            name.push(format!(".corrupt-{}", SystemClock::new().now_ms()));
            std::fs::copy(&self.file, name).map_err(|e| e.to_string())?;
        }
        Ok(None)
    }

    fn save_sync(&self, state: &Value) -> Result<(), String> {
        if let Some(parent) = self.file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
        json.push('\n');
        let tmp = self.file.with_extension(format!("json.tmp.{}", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, json.as_bytes()).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, &self.file).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The file for a change. One from an unknown version is refused: its fields may mean
    /// something else there.
    fn load_for_change(&self) -> Result<Option<Value>, String> {
        let raw = self.load_raw(true)?;
        if raw.as_ref().and_then(Value::as_object).is_some_and(unknown_version) {
            return Err("Bot computers were saved by a newer version of Aiden.".to_owned());
        }
        Ok(raw)
    }

    pub async fn read(&self) -> Result<BotComputersState, String> {
        let _guard = self.lock.lock().await;
        Ok(self.load_raw(false)?.map_or_else(empty_bot_computers_state, |raw| parse_bot_computers_state(&raw)))
    }

    pub async fn update(&self, change: impl FnOnce(&mut BotComputersState)) -> Result<BotComputersState, String> {
        let _guard = self.lock.lock().await;
        let raw = self.load_for_change()?;
        let mut state = raw.as_ref().map_or_else(empty_bot_computers_state, parse_bot_computers_state);
        let before = serde_json::to_value(&state).map_err(|e| e.to_string())?;
        change(&mut state);
        let after = serde_json::to_value(&state).map_err(|e| e.to_string())?;
        let mut saved = raw.unwrap_or_else(|| after.clone());
        apply_changes(&mut saved, Some(&before), &after);
        self.save_sync(&saved)?;
        Ok(parse_bot_computers_state(&saved))
    }

    /// Take a deleted Bot off its Linux computer. The computer stays listed in `vms`: other Bots
    /// may use it, and a version that runs Linux computers can delete it.
    pub async fn forget_linux_assignment(&self, bot_id: &str) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        let Some(mut raw) = self.load_for_change()? else {
            return Ok(());
        };
        let before = raw.clone();
        for key in ["assignments", "computers"] {
            if let Some(entries) = raw.get_mut(key).and_then(Value::as_object_mut) {
                entries.shift_remove(bot_id);
            }
        }
        if let Some(migration) = raw.get_mut("macosMigration").and_then(Value::as_object_mut)
            && let Some(notes) = migration.get_mut("pendingMigrationNotes").and_then(Value::as_array_mut)
        {
            notes.retain(|note| note.as_str() != Some(bot_id));
            if notes.is_empty() {
                migration.shift_remove("pendingMigrationNotes");
            }
        }
        if raw == before { Ok(()) } else { self.save_sync(&raw) }
    }

    /// Forget everything (Remove everything). Linux computers this version can't delete keep their
    /// records.
    pub async fn clear(&self) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        if self.load_for_change()?.as_ref().and_then(Value::as_object).is_some_and(has_linux_computers) {
            return Err("Linux Bot computers are still recorded.".to_owned());
        }
        self.save_sync(&serde_json::to_value(empty_bot_computers_state()).map_err(|e| e.to_string())?)
    }
}
