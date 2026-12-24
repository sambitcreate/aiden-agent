//! What `state.json` records about Linux computers (`parseBotComputersState` in `store.ts`): the
//! computers themselves, which Bot uses which, and the removal of the older macOS ones.
//!
//! This only reads. [`crate::store::BotComputersStore`] keeps these fields as they are when it
//! changes the file.

use crate::store::{BotComputerGuestDriverRecord, parse_guest_driver, text};
use crate::vm_names::{BOT_COMPUTER_BASE_VM, BOT_COMPUTER_SHARED_VM, is_aiden_vm_name};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// The id of the computer Bots share.
pub const BOT_COMPUTER_SHARED_ID: &str = "shared";
const SHARED_NAME: &str = "Shared computer";
const DEDICATED_NAME: &str = "Dedicated computer";
/// Names JavaScript objects already answer to. Aiden never uses them as a Bot or computer id.
const RESERVED_KEYS: [&str; 9] = [
    "__proto__",
    "constructor",
    "prototype",
    "tostring",
    "tolocalestring",
    "valueof",
    "hasownproperty",
    "isprototypeof",
    "propertyisenumerable",
];

#[allow(clippy::expect_used, reason = "the pattern is compiled in")]
static COMPUTER_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z0-9][a-z0-9_-]{0,63}\z").expect("computer id pattern"));
#[allow(clippy::expect_used, reason = "the pattern is compiled in")]
static UNPRINTABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{Cf}\x00-\x1f\x7f]").expect("name pattern"));

/// One Linux computer (`BotComputerVmRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxComputer {
    pub name: String,
    /// Several Bots may use it.
    pub shared: bool,
    pub vm_name: String,
    /// Empty when its macOS computer was removed and no Linux one has been made yet.
    pub base_build: String,
    pub created_at: u64,
    pub last_used_at: Option<u64>,
    pub guest_driver: Option<BotComputerGuestDriverRecord>,
    pub migrated_from_macos: bool,
    /// The Bot an older `aiden-bot-*` computer was made for, whose folder it keeps.
    pub legacy_owner_bot_id: Option<String>,
}

/// The one-time removal of macOS computers (`BotComputersMacosMigrationRecord`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacosRemoval {
    /// Set once every macOS computer, installer and password is gone.
    pub completed_at: Option<u64>,
    pub freed_bytes: u64,
    pub notice_dismissed: bool,
    pub pending_secret_cleanup: bool,
    /// Bots that still need [`super::BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE`] in their memory.
    pub pending_notes: Vec<String>,
}

/// The Linux half of `state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinuxComputers {
    /// By computer id: `shared`, or a dedicated computer's own.
    pub computers: IndexMap<String, LinuxComputer>,
    /// Bot id to computer id. Every computer id here is in `computers`.
    pub assignments: IndexMap<String, String>,
    pub macos_removal: Option<MacosRemoval>,
}

fn safe_key(key: &str) -> bool {
    !key.is_empty() && !RESERVED_KEYS.contains(&key.to_ascii_lowercase().as_str())
}

fn bot_id_ok(bot_id: &str) -> bool {
    bot_id.len() <= 200 && safe_key(bot_id)
}

/// A name a person gave a computer (`parseBotComputerName`), or `None` when it can't be shown.
pub fn parse_computer_name(name: &str) -> Option<String> {
    let name = name.trim();
    let length = name.encode_utf16().count();
    ((1..=64).contains(&length) && !UNPRINTABLE.is_match(name)).then(|| name.to_owned())
}

/// Only the shared computer has the shared VM, and nothing has the base.
fn vm_name_fits(id: &str, vm_name: &str) -> bool {
    is_aiden_vm_name(vm_name)
        && vm_name != BOT_COMPUTER_BASE_VM
        && (id == BOT_COMPUTER_SHARED_ID) == (vm_name == BOT_COMPUTER_SHARED_VM)
}

/// What `vms` and the older `computers` entries both hold.
fn parse_computer(id: &str, name: String, shared: bool, entry: &Map<String, Value>) -> Option<LinuxComputer> {
    let vm_name = text(entry.get("vmName"), 64).filter(|vm_name| vm_name_fits(id, vm_name))?;
    let base_build = entry.get("baseBuild")?.as_str().filter(|build| build.len() <= 32)?.to_owned();
    Some(LinuxComputer {
        name,
        shared,
        vm_name,
        base_build,
        created_at: entry.get("createdAt")?.as_u64()?,
        last_used_at: entry.get("lastUsedAt").and_then(Value::as_u64),
        guest_driver: parse_guest_driver(entry.get("guestDriver")),
        migrated_from_macos: entry.get("migratedFromMacos") == Some(&Value::Bool(true)),
        legacy_owner_bot_id: None,
    })
}

fn entries<'a>(state: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    state.get(key).and_then(Value::as_object).into_iter().flatten()
}

impl LinuxComputers {
    fn id_of_vm(&self, vm_name: &str) -> Option<String> {
        self.computers.iter().find(|(_, computer)| computer.vm_name == vm_name).map(|(id, _)| id.clone())
    }

    /// Read what is valid and leave out the rest, so one bad entry never hides every computer.
    pub fn parse(state: &Value) -> Self {
        let mut parsed = Self { macos_removal: parse_removal(state.get("macosMigration")), ..Self::default() };
        for (id, raw) in entries(state, "vms") {
            let Some(entry) = raw.as_object().filter(|_| COMPUTER_ID.is_match(id) && safe_key(id)) else {
                continue;
            };
            let Some(kind @ ("shared" | "dedicated")) = entry.get("kind").and_then(Value::as_str) else {
                continue;
            };
            let default = if id == BOT_COMPUTER_SHARED_ID { SHARED_NAME } else { DEDICATED_NAME };
            let name = entry.get("name").and_then(Value::as_str).and_then(parse_computer_name);
            let shared = id == BOT_COMPUTER_SHARED_ID || kind == "shared";
            let Some(mut computer) = parse_computer(id, name.unwrap_or_else(|| default.to_owned()), shared, entry)
            else {
                continue;
            };
            if parsed.id_of_vm(&computer.vm_name).is_none() {
                computer.legacy_owner_bot_id =
                    text(entry.get("legacyOwnerBotId"), 200).filter(|bot_id| safe_key(bot_id));
                parsed.computers.insert(id.clone(), computer);
            }
        }
        for (bot_id, id) in entries(state, "assignments") {
            if let Some(id) = id.as_str().filter(|id| bot_id_ok(bot_id) && parsed.computers.contains_key(*id)) {
                parsed.assignments.insert(bot_id.clone(), id.to_owned());
            }
        }
        parsed.add_older_entries(state);
        parsed
    }

    /// `computers` names one VM per Bot: all there was before `vms`, and all that is left when an
    /// older version rewrote the file.
    fn add_older_entries(&mut self, state: &Value) {
        let mut dedicated = 0;
        for (bot_id, raw) in entries(state, "computers") {
            let Some(entry) = raw.as_object().filter(|_| bot_id_ok(bot_id) && !self.assignments.contains_key(bot_id))
            else {
                continue;
            };
            let Some(vm_name) = entry.get("vmName").and_then(Value::as_str) else {
                continue;
            };
            let shared = vm_name == BOT_COMPUTER_SHARED_VM;
            let own_id = if shared { BOT_COMPUTER_SHARED_ID } else { vm_name };
            let name = match (shared, dedicated) {
                (true, _) => SHARED_NAME.to_owned(),
                (false, 0) => DEDICATED_NAME.to_owned(),
                (false, earlier) => format!("{DEDICATED_NAME} {}", earlier + 1),
            };
            let Some(mut computer) = parse_computer(own_id, name, shared, entry) else {
                continue;
            };
            let id = self.id_of_vm(vm_name).unwrap_or_else(|| {
                if !shared {
                    dedicated += 1;
                    computer.legacy_owner_bot_id = Some(bot_id.clone());
                }
                self.computers.insert(own_id.to_owned(), computer);
                own_id.to_owned()
            });
            self.assignments.insert(bot_id.clone(), id);
        }
    }

    /// The computer a Bot uses.
    pub fn computer_of(&self, bot_id: &str) -> Option<&LinuxComputer> {
        self.computers.get(self.assignments.get(bot_id)?)
    }

    /// Every Bot on a computer.
    pub fn bots_on(&self, computer_id: &str) -> Vec<&str> {
        self.assignments.iter().filter(|(_, id)| *id == computer_id).map(|(bot_id, _)| bot_id.as_str()).collect()
    }
}

fn parse_removal(value: Option<&Value>) -> Option<MacosRemoval> {
    let input = value?.as_object()?;
    let completed_at = match input.get("completedAt") {
        Some(at) => Some(at.as_u64()?),
        None => None,
    };
    let flag = |key: &str| input.get(key) == Some(&Value::Bool(true));
    let mut pending_notes: Vec<String> = Vec::new();
    for bot_id in input.get("pendingMigrationNotes").and_then(Value::as_array).into_iter().flatten() {
        if let Some(bot_id) = bot_id.as_str().filter(|bot_id| bot_id_ok(bot_id))
            && !pending_notes.iter().any(|known| known == bot_id)
        {
            pending_notes.push(bot_id.to_owned());
        }
    }
    Some(MacosRemoval {
        completed_at,
        freed_bytes: input.get("freedBytes")?.as_u64()?,
        notice_dismissed: flag("noticeDismissed"),
        pending_secret_cleanup: flag("pendingSecretCleanup"),
        pending_notes,
    })
}
