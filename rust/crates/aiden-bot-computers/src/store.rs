//! Durable atomic Bot-computers state store (`main/services/bot-computers/store.ts`).

use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
}

/// Empty default state (`emptyBotComputersState`).
pub fn empty_bot_computers_state() -> BotComputersState {
    BotComputersState {
        version: 1,
        settings: BotComputersSettings::default(),
        setup: BotComputersSetupRecord::default(),
        computers: IndexMap::new(),
    }
}

static DRIVER_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,4}\.\d{1,4}\.\d{1,6}$").expect("driver version regex"));
static DRIVER_HOME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/Users/[A-Za-z0-9._-]{1,64}$").expect("driver home regex"));

fn text(value: Option<&Value>, limit: usize) -> Option<String> {
    let s = value?.as_str()?;
    if s.is_empty() || s.len() > limit { None } else { Some(s.to_owned()) }
}

fn parse_guest_driver(value: Option<&Value>) -> Option<BotComputerGuestDriverRecord> {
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
    if let Some(settings) = input.get("settings").and_then(Value::as_object) {
        if let Some(mr) = settings.get("maxRunning").and_then(Value::as_u64)
            && (mr == 1 || mr == 2)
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

    fn load_sync(&self) -> Result<BotComputersState, String> {
        match std::fs::read_to_string(&self.file) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(val) => Ok(parse_bot_computers_state(&val)),
                Err(_) => Ok(empty_bot_computers_state()),
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(empty_bot_computers_state()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn save_sync(&self, state: &BotComputersState) -> Result<(), String> {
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

    pub async fn read(&self) -> Result<BotComputersState, String> {
        let _guard = self.lock.lock().await;
        self.load_sync()
    }

    pub async fn update(&self, change: impl FnOnce(&mut BotComputersState)) -> Result<BotComputersState, String> {
        let _guard = self.lock.lock().await;
        let mut state = self.load_sync()?;
        change(&mut state);
        self.save_sync(&state)?;
        let val = serde_json::to_value(&state).map_err(|e| e.to_string())?;
        Ok(parse_bot_computers_state(&val))
    }

    pub async fn clear(&self) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        self.save_sync(&empty_bot_computers_state())
    }
}
