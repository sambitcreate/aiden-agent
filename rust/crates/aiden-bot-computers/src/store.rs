//! What Bot computers record between launches (`main/services/bot-computers/store.ts`): the
//! computers, which Bot uses which, the base they are made from, and the removal of the older macOS
//! ones.

use aiden_core::{Clock as _, SystemClock};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use tokio::sync::Mutex;

use crate::shared::{
    BOT_COMPUTER_IDLE_STOP_CHOICES, BOT_COMPUTER_MAX_RUNNING_CHOICES, BOT_COMPUTER_SHARED_DEFAULT_NAME,
    BOT_COMPUTER_SHARED_ID, BotComputerDefaultMode, BotComputerKind, BotComputersSettings, is_safe_bot_computer_key,
    parse_bot_computer_id, parse_bot_computer_name,
};
use crate::vm_names::{BOT_COMPUTER_BASE_VM, BOT_COMPUTER_SHARED_VM, is_aiden_vm_name};

/// The guest driver a base passed its readiness probe with, and so every computer made from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerGuestDriverRecord {
    pub version: String,
    /// The guest user's home and uid the driver was installed under.
    pub home: String,
    pub uid: u32,
}

/// One Linux computer (`BotComputerVmRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerVmRecord {
    pub id: String,
    pub name: String,
    pub kind: BotComputerKind,
    pub vm_name: String,
    /// Empty when its macOS computer was removed and no Linux one has been made yet.
    pub base_build: String,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<u64>,
    /// Copied from the base when this computer was made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_driver: Option<BotComputerGuestDriverRecord>,
    /// Its macOS computer was removed; the Bot keeps "has a computer" and gets a Linux one once
    /// there is a base.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub migrated_from_macos: bool,
    /// The Bot an older `aiden-bot-*` computer was made for, whose folder it keeps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_owner_bot_id: Option<String>,
}

/// One Bot's computer, as `computers` mirrors it for older versions (`BotComputerRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerRecord {
    pub vm_name: String,
    pub base_build: String,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_driver: Option<BotComputerGuestDriverRecord>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub migrated_from_macos: bool,
}

impl From<&BotComputerVmRecord> for BotComputerRecord {
    fn from(vm: &BotComputerVmRecord) -> Self {
        Self {
            vm_name: vm.vm_name.clone(),
            base_build: vm.base_build.clone(),
            created_at: vm.created_at,
            last_used_at: vm.last_used_at,
            guest_driver: vm.guest_driver.clone(),
            migrated_from_macos: vm.migrated_from_macos,
        }
    }
}

/// The guest OS of a base. macOS bases recorded none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BotComputerGuestOs {
    Linux,
}

/// The base every computer is cloned from (`BotComputersSetupRecord`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersSetupRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_os: Option<BotComputerGuestOs>,
    /// The Debian build the base was made from; unset until a base is ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_version: Option<String>,
    /// The verified disk image waiting to become a base, so a failed build retries without a
    /// download. The key is from when it was a macOS `.ipsw`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipsw_path: Option<String>,
    /// Set when the base's guest driver passed its probe; unset keeps every computer on VNC input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_driver: Option<BotComputerGuestDriverRecord>,
}

/// The one-time removal of macOS computers (`BotComputersMacosMigrationRecord`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersMacosMigrationRecord {
    /// Set once every macOS computer, installer and password is gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<u64>,
    pub freed_bytes: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub notice_dismissed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pending_secret_cleanup: bool,
    /// Bots that still need [`crate::types::BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE`] in their memory.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_migration_notes: Vec<String>,
}

/// `<userData>/bot-computers/state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputersState {
    pub version: u32,
    pub settings: BotComputersSettings,
    pub setup: BotComputersSetupRecord,
    /// By computer id: `"shared"`, or a dedicated computer's own.
    pub vms: IndexMap<String, BotComputerVmRecord>,
    /// Bot id to computer id. Every computer id here is in `vms`.
    pub assignments: IndexMap<String, String>,
    /// `assignments` and `vms` as older versions read them. [`Self::sync_projection`] owns it.
    pub computers: IndexMap<String, BotComputerRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos_migration: Option<BotComputersMacosMigrationRecord>,
}

const STATE_VERSION: u32 = 1;
const DEDICATED_NAME: &str = "Dedicated computer";

impl Default for BotComputersState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            settings: BotComputersSettings::default(),
            setup: BotComputersSetupRecord::default(),
            vms: IndexMap::new(),
            assignments: IndexMap::new(),
            computers: IndexMap::new(),
            macos_migration: None,
        }
    }
}

impl BotComputersState {
    /// The computer a Bot uses.
    pub fn computer_of(&self, bot_id: &str) -> Option<&BotComputerVmRecord> {
        self.vms.get(self.assignments.get(bot_id)?)
    }

    /// Every Bot on a computer.
    pub fn bots_on(&self, computer_id: &str) -> Vec<String> {
        self.assignments.iter().filter(|(_, id)| *id == computer_id).map(|(bot_id, _)| bot_id.clone()).collect()
    }

    fn id_of_vm(&self, vm_name: &str) -> Option<String> {
        self.vms.values().find(|vm| vm.vm_name == vm_name).map(|vm| vm.id.clone())
    }

    /// Rebuild `computers`, dropping assignments to a computer that is gone
    /// (`syncBotComputersProjection`).
    pub fn sync_projection(&mut self) {
        let vms = &self.vms;
        self.assignments.retain(|bot_id, id| is_safe_bot_computer_key(bot_id) && vms.contains_key(id));
        self.computers =
            self.assignments.iter().map(|(bot_id, id)| (bot_id.clone(), BotComputerRecord::from(&vms[id]))).collect();
    }

    /// `computers` names one VM per Bot: all there was before `vms`, and all that is left when an
    /// older version rewrote the file.
    fn add_older_entries(&mut self, input: &Map<String, Value>) {
        let mut dedicated = 0;
        for (bot_id, raw) in entries(input, "computers") {
            let Some(entry) = raw.as_object().filter(|_| bot_id_ok(bot_id) && !self.assignments.contains_key(bot_id))
            else {
                continue;
            };
            let Some(vm_name) = entry.get("vmName").and_then(Value::as_str) else {
                continue;
            };
            let shared = vm_name == BOT_COMPUTER_SHARED_VM;
            let own_id = if shared { BOT_COMPUTER_SHARED_ID } else { vm_name };
            let Some(mut computer) = parse_vm(own_id, BotComputerKind::Dedicated, entry) else {
                continue;
            };
            let id = self.id_of_vm(vm_name).unwrap_or_else(|| {
                if !shared {
                    dedicated += 1;
                    if dedicated > 1 {
                        computer.name = format!("{DEDICATED_NAME} {dedicated}");
                    }
                    computer.legacy_owner_bot_id = Some(bot_id.clone());
                }
                self.vms.insert(own_id.to_owned(), computer);
                own_id.to_owned()
            });
            self.assignments.insert(bot_id.clone(), id);
        }
    }
}

/// Whether the file's `version` is one this code doesn't know, so it must not be written.
fn unknown_version(input: &Map<String, Value>) -> bool {
    input.get("version").is_some_and(|version| version.as_u64() != Some(u64::from(STATE_VERSION)))
}

static DRIVER_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,4}\.\d{1,4}\.\d{1,6}$").expect("driver version regex"));
static DRIVER_HOME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/(?:Users|home)/[A-Za-z0-9._-]{1,64}$").expect("driver home regex"));

fn text(value: Option<&Value>, limit: usize) -> Option<String> {
    value?.as_str().filter(|s| (1..=limit).contains(&s.len())).map(str::to_owned)
}

fn entries<'a>(input: &'a Map<String, Value>, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    input.get(key).and_then(Value::as_object).into_iter().flatten()
}

fn bot_id_ok(bot_id: &str) -> bool {
    bot_id.len() <= 200 && is_safe_bot_computer_key(bot_id)
}

fn parse_guest_driver(value: Option<&Value>) -> Option<BotComputerGuestDriverRecord> {
    let obj = value?.as_object()?;
    Some(BotComputerGuestDriverRecord {
        version: obj.get("version")?.as_str().filter(|s| DRIVER_VERSION_RE.is_match(s))?.to_owned(),
        home: obj.get("home")?.as_str().filter(|s| DRIVER_HOME_RE.is_match(s))?.to_owned(),
        uid: obj.get("uid")?.as_u64().filter(|uid| *uid <= 9_999_999).and_then(|uid| u32::try_from(uid).ok())?,
    })
}

/// Only the shared computer has the shared VM, and nothing has the base.
fn vm_name_fits(id: &str, vm_name: &str) -> bool {
    is_aiden_vm_name(vm_name)
        && vm_name != BOT_COMPUTER_BASE_VM
        && (id == BOT_COMPUTER_SHARED_ID) == (vm_name == BOT_COMPUTER_SHARED_VM)
}

/// What `vms` and the older `computers` entries both hold, under the computer's default name.
fn parse_vm(id: &str, kind: BotComputerKind, entry: &Map<String, Value>) -> Option<BotComputerVmRecord> {
    let shared = id == BOT_COMPUTER_SHARED_ID;
    Some(BotComputerVmRecord {
        id: id.to_owned(),
        name: if shared { BOT_COMPUTER_SHARED_DEFAULT_NAME } else { DEDICATED_NAME }.to_owned(),
        kind: if shared { BotComputerKind::Shared } else { kind },
        vm_name: text(entry.get("vmName"), 64).filter(|vm_name| vm_name_fits(id, vm_name))?,
        base_build: entry.get("baseBuild")?.as_str().filter(|build| build.len() <= 32)?.to_owned(),
        created_at: entry.get("createdAt")?.as_u64()?,
        last_used_at: entry.get("lastUsedAt").and_then(Value::as_u64),
        guest_driver: parse_guest_driver(entry.get("guestDriver")),
        migrated_from_macos: entry.get("migratedFromMacos") == Some(&Value::Bool(true)),
        legacy_owner_bot_id: None,
    })
}

fn parse_migration(value: Option<&Value>) -> Option<BotComputersMacosMigrationRecord> {
    let input = value?.as_object()?;
    let completed_at = match input.get("completedAt") {
        Some(at) => Some(at.as_u64()?),
        None => None,
    };
    let flag = |key: &str| input.get(key) == Some(&Value::Bool(true));
    let mut pending_migration_notes: Vec<String> = Vec::new();
    for bot_id in input.get("pendingMigrationNotes").and_then(Value::as_array).into_iter().flatten() {
        if let Some(bot_id) = bot_id.as_str().filter(|bot_id| bot_id_ok(bot_id))
            && !pending_migration_notes.iter().any(|known| known == bot_id)
        {
            pending_migration_notes.push(bot_id.to_owned());
        }
    }
    Some(BotComputersMacosMigrationRecord {
        completed_at,
        freed_bytes: input.get("freedBytes")?.as_u64()?,
        notice_dismissed: flag("noticeDismissed"),
        pending_secret_cleanup: flag("pendingSecretCleanup"),
        pending_migration_notes,
    })
}

/// Read what is valid and leave out the rest, so one bad entry never hides every computer
/// (`parseBotComputersState`).
pub fn parse_bot_computers_state(value: &Value) -> BotComputersState {
    let mut state = BotComputersState::default();
    let Some(input) = value.as_object() else {
        return state;
    };
    if let Some(settings) = input.get("settings").and_then(Value::as_object) {
        let max_running = settings.get("maxRunning").and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok());
        if let Some(max) = max_running.filter(|max| BOT_COMPUTER_MAX_RUNNING_CHOICES.contains(max)) {
            state.settings.max_running = max;
        }
        let idle = settings.get("idleStopMinutes").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok());
        if let Some(idle) = idle.filter(|idle| BOT_COMPUTER_IDLE_STOP_CHOICES.contains(idle)) {
            state.settings.idle_stop_minutes = idle;
        }
        if settings.get("defaultComputerMode").and_then(Value::as_str) == Some("dedicated") {
            state.settings.default_computer_mode = BotComputerDefaultMode::Dedicated;
        }
    }
    if let Some(setup) = input.get("setup").and_then(Value::as_object) {
        let linux = setup.get("guestOs").and_then(Value::as_str) == Some("linux");
        state.setup = BotComputersSetupRecord {
            guest_os: linux.then_some(BotComputerGuestOs::Linux),
            base_build: text(setup.get("baseBuild"), 32),
            base_version: text(setup.get("baseVersion"), 32),
            ipsw_path: text(setup.get("ipswPath"), 4096).filter(|path| Path::new(path).is_absolute()),
            guest_driver: parse_guest_driver(setup.get("guestDriver")),
        };
        if state.setup.base_build.is_none() {
            state.setup.guest_driver = None;
        }
    }
    for (id, raw) in entries(input, "vms") {
        let Some(entry) = raw.as_object().filter(|_| parse_bot_computer_id(id).is_ok()) else {
            continue;
        };
        let kind = match entry.get("kind").and_then(Value::as_str) {
            Some("shared") => BotComputerKind::Shared,
            Some("dedicated") => BotComputerKind::Dedicated,
            _ => continue,
        };
        let Some(mut vm) = parse_vm(id, kind, entry) else {
            continue;
        };
        if state.id_of_vm(&vm.vm_name).is_some() {
            continue;
        }
        if let Some(name) = entry.get("name").and_then(Value::as_str).and_then(|n| parse_bot_computer_name(n).ok()) {
            vm.name = name;
        }
        vm.legacy_owner_bot_id =
            text(entry.get("legacyOwnerBotId"), 200).filter(|bot_id| is_safe_bot_computer_key(bot_id));
        state.vms.insert(id.clone(), vm);
    }
    for (bot_id, id) in entries(input, "assignments") {
        if let Some(id) = id.as_str().filter(|id| bot_id_ok(bot_id) && state.vms.contains_key(*id)) {
            state.assignments.insert(bot_id.clone(), id.to_owned());
        }
    }
    state.add_older_entries(input);
    state.sync_projection();
    state.macos_migration = parse_migration(input.get("macosMigration"));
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
        Ok(self.load_raw(false)?.map_or_else(BotComputersState::default, |raw| parse_bot_computers_state(&raw)))
    }

    pub async fn update(&self, change: impl FnOnce(&mut BotComputersState)) -> Result<BotComputersState, String> {
        let _guard = self.lock.lock().await;
        let raw = self.load_for_change()?;
        let mut state = raw.as_ref().map_or_else(BotComputersState::default, parse_bot_computers_state);
        let before = serde_json::to_value(&state).map_err(|e| e.to_string())?;
        change(&mut state);
        state.sync_projection();
        let after = serde_json::to_value(&state).map_err(|e| e.to_string())?;
        let mut saved = raw.unwrap_or_else(|| after.clone());
        apply_changes(&mut saved, Some(&before), &after);
        self.save_sync(&saved)?;
        Ok(parse_bot_computers_state(&saved))
    }

    /// Forget everything (Remove everything).
    pub async fn clear(&self) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        self.load_for_change()?;
        self.save_sync(&serde_json::to_value(BotComputersState::default()).map_err(|e| e.to_string())?)
    }
}
