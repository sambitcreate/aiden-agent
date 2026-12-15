//! A Bot's rules on disk: `main/services/bot-rules/store.ts`.
//!
//! `<profile>/bots/<dir>/rules.json` holds only what the person changed: each built-in
//! rule's behavior and the custom rules. Locked rules are code constants, so a tampered or
//! missing file can never remove them. A missing file is the defaults; a file that does not
//! parse exactly fails closed: the Bot's calls cannot read its rules, the editor shows the
//! defaults marked `unreadable`, and its next change starts again from them, replacing the
//! file after keeping the damaged bytes beside it as `rules.json.unreadable` (`.2`, `.3`, …).
//! Every edit names the revision it was made against, so two editors never overwrite each
//! other silently.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, TryLockError};

use aiden_core::{IdSource, RandomIds};
use aiden_fs::{StoreError, WriteAtomic, WriteJson, write_json_atomic};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::browser::bot_directory_name;

use super::types::{
    BOT_CHANGEABLE_ACTION_CLASSES, BOT_CUSTOM_RULES_MAX, BOT_RULE_TEXT_MAX_CHARS, BotActionClass, BotRule,
    BotRuleBehavior, BotRuleChange, BotRuleRefusal, BotRulesUpdateResult, BotRulesView, bot_default_rules,
    bot_locked_rules, is_bot_custom_rule_id, normalize_bot_rule_text,
};
use super::words::content_stems;

/// `rules.json`.
pub const BOT_RULES_FILE: &str = "rules.json";
/// A damaged rules file is kept under this name (then `.2`, `.3`, …) before a change replaces it.
pub const BOT_RULES_UNREADABLE_COPY: &str = "rules.json.unreadable";
const FILE_VERSION: i64 = 1;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const LOCKED_IDS: [&str; 2] = ["locked.credentials", "locked.money"];

/// A rules store failure.
#[derive(Debug, Clone, thiserror::Error)]
pub enum BotRuleStoreError {
    /// The rules file is there but does not parse.
    #[error("This Bot's rules file couldn't be read.")]
    Unreadable,
    /// The Bot store no longer knows this Bot.
    #[error("This Bot no longer exists.")]
    Unavailable,
    /// The file could not be read or written.
    #[error("{0}")]
    Io(String),
}

impl From<StoreError> for BotRuleStoreError {
    fn from(error: StoreError) -> Self {
        Self::Io(error.to_string())
    }
}

fn io_error(error: std::io::Error) -> BotRuleStoreError {
    BotRuleStoreError::Io(error.to_string())
}

/// Options for [`BotRuleStore`].
#[derive(Clone)]
pub struct BotRuleStoreOptions {
    /// The profile root: rules live under `<profile>/bots/<dir>/rules.json`.
    pub profile_dir: PathBuf,
    /// Whether the Bot store still has this Bot. Writes are refused when it does not.
    pub known_bot: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Id source for custom rule ids; defaults to random UUID v4.
    pub ids: Option<Arc<dyn IdSource>>,
}

impl BotRuleStoreOptions {
    /// Options rooted at one profile directory.
    pub fn new(profile_dir: impl Into<PathBuf>, known_bot: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        Self { profile_dir: profile_dir.into(), known_bot: Arc::new(known_bot), ids: None }
    }

    /// Use an explicit id source.
    pub fn with_ids(mut self, ids: Arc<dyn IdSource>) -> Self {
        self.ids = Some(ids);
        self
    }
}

/// A custom rule as stored in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCustomRule {
    /// `custom.<uuid>`.
    pub id: String,
    /// The normalized rule text.
    pub text: String,
    /// The behavior.
    pub behavior: BotRuleBehavior,
}

/// The rules file exactly as written by this store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesFile {
    /// The file version.
    pub version: i64,
    /// The edit revision, 1 after the first save.
    pub revision: i64,
    /// Each changeable built-in rule's behavior, keyed by its action-class string.
    pub behaviors: BTreeMap<String, BotRuleBehavior>,
    /// The person's own rules.
    pub custom: Vec<StoredCustomRule>,
}

impl RulesFile {
    fn empty() -> Self {
        Self { version: FILE_VERSION, revision: 0, behaviors: BTreeMap::new(), custom: Vec::new() }
    }
}

struct StoredRules {
    file: RulesFile,
    unreadable: bool,
    /// The damaged file's exact bytes, kept aside before a change replaces them.
    damaged: Option<Vec<u8>>,
}

fn view_of(bot_id: &str, stored: &StoredRules) -> BotRulesView {
    let file = &stored.file;
    let mut rules: Vec<BotRule> = bot_locked_rules();
    for rule in bot_default_rules() {
        let behavior = rule
            .action_class
            .and_then(|action_class| file.behaviors.get(action_class.as_str()).copied())
            .unwrap_or(rule.behavior);
        rules.push(BotRule { behavior, ..rule });
    }
    rules.extend(file.custom.iter().map(|rule| BotRule {
        id: rule.id.clone(),
        action_class: None,
        text: Some(rule.text.clone()),
        behavior: rule.behavior,
        locked: false,
    }));
    BotRulesView {
        bot_id: bot_id.to_owned(),
        revision: file.revision,
        rules,
        unreadable: stored.unreadable.then_some(true),
    }
}

/// A custom rule's text as stored, or `None` when it is not a usable rule.
pub fn valid_custom_rule_text(text: &str) -> Option<String> {
    let normalized = normalize_bot_rule_text(text);
    if normalized.is_empty() || normalized.chars().count() > BOT_RULE_TEXT_MAX_CHARS {
        return None;
    }
    // Only stop words ("do something") would match nothing at all.
    if content_stems(&normalized).is_empty() {
        return None;
    }
    Some(normalized)
}

fn has_exact_keys(object: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))
}

/// The file exactly as written by this store, or `None`.
fn parse_rules_file(value: &Value) -> Option<RulesFile> {
    let object = value.as_object()?;
    if !has_exact_keys(object, &["version", "revision", "behaviors", "custom"]) {
        return None;
    }
    if object.get("version").and_then(Value::as_i64) != Some(FILE_VERSION) {
        return None;
    }
    let revision = object.get("revision").and_then(Value::as_i64)?;
    if !(1..=MAX_SAFE_INTEGER).contains(&revision) {
        return None;
    }
    let behaviors_value = object.get("behaviors")?.as_object()?;
    let mut behaviors = BTreeMap::new();
    for (key, behavior) in behaviors_value {
        let action_class = BotActionClass::parse(key)?;
        if !BOT_CHANGEABLE_ACTION_CLASSES.contains(&action_class) {
            return None;
        }
        let behavior = behavior.as_str().and_then(BotRuleBehavior::parse)?;
        behaviors.insert(key.clone(), behavior);
    }
    let custom_value = object.get("custom")?.as_array()?;
    if custom_value.len() > BOT_CUSTOM_RULES_MAX {
        return None;
    }
    let mut ids: HashSet<String> = HashSet::new();
    let mut custom = Vec::new();
    for entry in custom_value {
        let entry = entry.as_object()?;
        if !has_exact_keys(entry, &["id", "text", "behavior"]) {
            return None;
        }
        let id = entry.get("id")?.as_str()?;
        if !is_bot_custom_rule_id(id) || ids.contains(id) {
            return None;
        }
        let text = entry.get("text")?.as_str()?;
        let normalized = valid_custom_rule_text(text)?;
        if normalized != text {
            return None;
        }
        let behavior = entry.get("behavior").and_then(Value::as_str).and_then(BotRuleBehavior::parse)?;
        ids.insert(id.to_owned());
        custom.push(StoredCustomRule { id: id.to_owned(), text: normalized, behavior });
    }
    Some(RulesFile { version: FILE_VERSION, revision, behaviors, custom })
}

fn built_in_action_class(rule_id: &str) -> Option<BotActionClass> {
    bot_default_rules().into_iter().find(|rule| rule.id == rule_id).and_then(|rule| rule.action_class)
}

/// The file after `change`, or why it is refused. Never mutates `file`.
fn apply_change(file: &RulesFile, change: &BotRuleChange, ids: &dyn IdSource) -> Result<RulesFile, BotRuleRefusal> {
    let rule_id = match change {
        BotRuleChange::SetBehavior { rule_id, .. }
        | BotRuleChange::EditCustom { rule_id, .. }
        | BotRuleChange::RemoveCustom { rule_id } => Some(rule_id.as_str()),
        BotRuleChange::AddCustom { .. } => None,
    };
    if let Some(rule_id) = rule_id
        && LOCKED_IDS.contains(&rule_id)
    {
        return Err(BotRuleRefusal::Locked);
    }
    let next = |patch: RulesFile| RulesFile { revision: file.revision + 1, ..patch };
    match change {
        BotRuleChange::SetBehavior { rule_id, behavior } => {
            let Some(action_class) = built_in_action_class(rule_id) else {
                return Err(if file.custom.iter().any(|rule| rule.id == *rule_id) {
                    BotRuleRefusal::Invalid
                } else {
                    BotRuleRefusal::NotFound
                });
            };
            let mut behaviors = file.behaviors.clone();
            behaviors.insert(action_class.as_str().to_owned(), *behavior);
            Ok(next(RulesFile {
                version: FILE_VERSION,
                revision: file.revision,
                behaviors,
                custom: file.custom.clone(),
            }))
        }
        BotRuleChange::AddCustom { text, behavior } => {
            let Some(text) = valid_custom_rule_text(text) else {
                return Err(BotRuleRefusal::Invalid);
            };
            if file.custom.len() >= BOT_CUSTOM_RULES_MAX {
                return Err(BotRuleRefusal::Limit);
            }
            let mut custom = file.custom.clone();
            custom.push(StoredCustomRule { id: format!("custom.{}", ids.uuid()), text, behavior: *behavior });
            Ok(next(RulesFile {
                version: FILE_VERSION,
                revision: file.revision,
                behaviors: file.behaviors.clone(),
                custom,
            }))
        }
        BotRuleChange::EditCustom { rule_id, text, behavior } => {
            if built_in_action_class(rule_id).is_some() {
                return Err(BotRuleRefusal::Invalid);
            }
            let Some(index) = file.custom.iter().position(|rule| rule.id == *rule_id) else {
                return Err(BotRuleRefusal::NotFound);
            };
            if text.is_none() && behavior.is_none() {
                return Err(BotRuleRefusal::Invalid);
            }
            let existing = &file.custom[index];
            let text = match text {
                None => existing.text.clone(),
                Some(text) => valid_custom_rule_text(text).ok_or(BotRuleRefusal::Invalid)?,
            };
            let behavior = behavior.unwrap_or(existing.behavior);
            let mut custom = file.custom.clone();
            custom[index] = StoredCustomRule { id: rule_id.clone(), text, behavior };
            Ok(next(RulesFile {
                version: FILE_VERSION,
                revision: file.revision,
                behaviors: file.behaviors.clone(),
                custom,
            }))
        }
        BotRuleChange::RemoveCustom { rule_id } => {
            // Built-in rules can change behavior but never go away.
            if built_in_action_class(rule_id).is_some() {
                return Err(BotRuleRefusal::Locked);
            }
            if !file.custom.iter().any(|rule| rule.id == *rule_id) {
                return Err(BotRuleRefusal::NotFound);
            }
            let custom: Vec<StoredCustomRule> =
                file.custom.iter().filter(|rule| rule.id != *rule_id).cloned().collect();
            Ok(next(RulesFile {
                version: FILE_VERSION,
                revision: file.revision,
                behaviors: file.behaviors.clone(),
                custom,
            }))
        }
    }
}

fn is_unreadable_copy_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(BOT_RULES_UNREADABLE_COPY) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(number) = rest.strip_prefix('.') else {
        return false;
    };
    !number.starts_with('0') && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// A Bot's rules store (`createBotRuleStore`).
pub struct BotRuleStore {
    profile_dir: PathBuf,
    known_bot: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ids: Arc<dyn IdSource>,
    serial: Mutex<()>,
    forgotten: Mutex<HashSet<String>>,
    pending_delete: Mutex<HashSet<String>>,
}

impl BotRuleStore {
    /// Create the store from options.
    pub fn new(options: BotRuleStoreOptions) -> Self {
        Self {
            profile_dir: options.profile_dir,
            known_bot: options.known_bot,
            ids: options.ids.unwrap_or_else(|| Arc::new(RandomIds)),
            serial: Mutex::new(()),
            forgotten: Mutex::new(HashSet::new()),
            pending_delete: Mutex::new(HashSet::new()),
        }
    }

    fn lock_serial(&self) -> std::sync::MutexGuard<'_, ()> {
        self.serial.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_forgotten(&self, bot_id: &str) -> bool {
        self.forgotten.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(bot_id)
    }

    fn bot_directory(&self, bot_id: &str) -> Result<PathBuf, BotRuleStoreError> {
        let name = bot_directory_name(bot_id).map_err(BotRuleStoreError::Io)?;
        Ok(self.profile_dir.join("bots").join(name))
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, BotRuleStoreError> {
        Ok(self.bot_directory(bot_id)?.join(BOT_RULES_FILE))
    }

    fn read(&self, bot_id: &str) -> Result<StoredRules, BotRuleStoreError> {
        let path = self.file_of(bot_id)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if aiden_fs::io_code(&error).is_some_and(|code| code == "ENOENT" || code == "ENOTDIR") => {
                return Ok(StoredRules { file: RulesFile::empty(), unreadable: false, damaged: None });
            }
            Err(error) => return Err(io_error(error)),
        };
        let parsed = serde_json::from_slice::<Value>(&bytes).ok().and_then(|value| parse_rules_file(&value));
        Ok(match parsed {
            Some(file) => StoredRules { file, unreadable: false, damaged: None },
            None => StoredRules { file: RulesFile::empty(), unreadable: true, damaged: Some(bytes) },
        })
    }

    /// Keeps a damaged file's bytes under the first free copy name, never over an earlier copy.
    fn keep_damaged_copy(&self, bot_id: &str, bytes: &[u8]) -> Result<(), BotRuleStoreError> {
        let directory = self.bot_directory(bot_id)?;
        let mut number = 1usize;
        loop {
            let name = if number == 1 {
                BOT_RULES_UNREADABLE_COPY.to_owned()
            } else {
                format!("{BOT_RULES_UNREADABLE_COPY}.{number}")
            };
            match OpenOptions::new().write(true).create_new(true).mode(0o600).open(directory.join(name)) {
                Ok(mut file) => {
                    file.write_all(bytes).map_err(io_error)?;
                    return Ok(());
                }
                Err(error) if aiden_fs::io_code(&error) == Some("EEXIST") => {
                    number += 1;
                }
                Err(error) => return Err(io_error(error)),
            }
        }
    }

    fn ensure_directory(&self, bot_id: &str) -> Result<(), BotRuleStoreError> {
        let bots = self.profile_dir.join("bots");
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&bots).map_err(io_error)?;
        let directory = self.bot_directory(bot_id)?;
        match fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => Ok(()),
            Err(error) if aiden_fs::io_code(&error) == Some("EEXIST") => Ok(()),
            Err(error) => Err(io_error(error)),
        }
    }

    fn assert_writable(&self, bot_id: &str) -> Result<(), BotRuleStoreError> {
        let known = (self.known_bot)(bot_id);
        // Checked after the lookup, so a delete that started meanwhile still wins.
        if !known || self.is_forgotten(bot_id) {
            return Err(BotRuleStoreError::Unavailable);
        }
        Ok(())
    }

    fn delete_bot_files(&self, bot_id: &str) -> Result<(), BotRuleStoreError> {
        let directory = self.bot_directory(bot_id)?;
        if let Err(error) = fs::remove_file(directory.join(BOT_RULES_FILE))
            && aiden_fs::io_code(&error) != Some("ENOENT")
        {
            return Err(io_error(error));
        }
        let names: Vec<String> = match fs::read_dir(&directory) {
            Ok(entries) => {
                entries.filter_map(Result::ok).filter_map(|entry| entry.file_name().into_string().ok()).collect()
            }
            Err(error) if matches!(aiden_fs::io_code(&error), Some("ENOENT" | "ENOTDIR")) => Vec::new(),
            Err(error) => return Err(io_error(error)),
        };
        for name in names {
            if !is_unreadable_copy_name(&name) {
                continue;
            }
            if let Err(error) = fs::remove_file(directory.join(&name))
                && aiden_fs::io_code(&error) != Some("ENOENT")
            {
                return Err(io_error(error));
            }
        }
        // A write that raced the Bot's deletion may have recreated an empty directory.
        if let Err(error) = fs::remove_dir(&directory)
            && !matches!(aiden_fs::io_code(&error), Some("ENOENT" | "ENOTEMPTY" | "EEXIST"))
        {
            return Err(io_error(error));
        }
        Ok(())
    }

    fn run_pending_deletions(&self) -> Result<(), BotRuleStoreError> {
        let _guard = self.lock_serial();
        let pending: Vec<String> = {
            let mut pending = self.pending_delete.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            pending.drain().collect()
        };
        for bot_id in pending {
            self.delete_bot_files(&bot_id)?;
        }
        Ok(())
    }

    /// A deletion queued by `forget_bot` while this store's serial was busy. Its caller
    /// already returned; the Bot stays forgotten either way, so the next operation retries.
    fn drain_pending_deletions_best_effort(&self) {
        self.run_pending_deletions().unwrap_or(());
    }

    /// Missing file: the defaults, revision 0. A file that does not parse: the same, marked
    /// `unreadable`. An error when the file cannot be read at all.
    pub fn get(&self, bot_id: &str) -> Result<BotRulesView, BotRuleStoreError> {
        let stored = self.read(bot_id)?;
        Ok(view_of(bot_id, &stored))
    }

    /// The effective rules: locked, then built-in, then custom. Fails closed for a file that
    /// does not parse, since the defaults may be looser than what the person set.
    pub fn rules(&self, bot_id: &str) -> Result<Vec<BotRule>, BotRuleStoreError> {
        let stored = self.read(bot_id)?;
        if stored.unreadable {
            return Err(BotRuleStoreError::Unreadable);
        }
        Ok(view_of(bot_id, &stored).rules)
    }

    fn update_serial(
        &self,
        bot_id: &str,
        revision: i64,
        change: &BotRuleChange,
    ) -> Result<BotRulesUpdateResult, BotRuleStoreError> {
        self.assert_writable(bot_id)?;
        // An unreadable file is the defaults at revision 0 here: the editor showed them, and
        // its change replaces the file.
        let current = self.read(bot_id)?;
        if revision != current.file.revision {
            return Ok(BotRulesUpdateResult {
                ok: false,
                reason: Some(BotRuleRefusal::Stale),
                view: view_of(bot_id, &current),
            });
        }
        let applied = match apply_change(&current.file, change, &*self.ids) {
            Ok(file) => file,
            Err(reason) => {
                return Ok(BotRulesUpdateResult { ok: false, reason: Some(reason), view: view_of(bot_id, &current) });
            }
        };
        self.ensure_directory(bot_id)?;
        if let Some(damaged) = &current.damaged {
            self.keep_damaged_copy(bot_id, damaged)?;
        }
        let path = self.file_of(bot_id)?;
        let value = aiden_json::to_value(&applied).map_err(|error| BotRuleStoreError::Io(error.to_string()))?;
        let fence = || self.assert_writable(bot_id).map_err(|error| StoreError::other(error.to_string()));
        write_json_atomic(
            &path,
            &value,
            WriteJson {
                space: Some(2),
                trailing_newline: true,
                write: WriteAtomic { mode: Some(0o600), before_publish: Some(&fence), ..Default::default() },
            },
        )
        .map_err(|error| {
            if error.to_string() == BotRuleStoreError::Unavailable.to_string() {
                BotRuleStoreError::Unavailable
            } else {
                BotRuleStoreError::Io(error.to_string())
            }
        })?;
        Ok(BotRulesUpdateResult {
            ok: true,
            reason: None,
            view: view_of(bot_id, &StoredRules { file: applied, unreadable: false, damaged: None }),
        })
    }

    /// Apply one edit made against `revision`. A refusal is a result, never a throw; an
    /// unknown Bot or an I/O failure is an error.
    pub fn update(
        &self,
        bot_id: &str,
        revision: i64,
        change: &BotRuleChange,
    ) -> Result<BotRulesUpdateResult, BotRuleStoreError> {
        let result = {
            let _guard = self.lock_serial();
            self.update_serial(bot_id, revision, change)
        };
        self.drain_pending_deletions_best_effort();
        result
    }

    /// Deleting the Bot: remove its rules and refuse every later write.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), BotRuleStoreError> {
        self.forgotten.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(bot_id.to_owned());
        match self.serial.try_lock() {
            Ok(guard) => {
                let result = self.delete_bot_files(bot_id);
                drop(guard);
                let pending = self.run_pending_deletions();
                result.and(pending)
            }
            Err(TryLockError::WouldBlock) => {
                // An update on this thread holds the serial: its caller drains the deletion
                // once it finishes, which is exactly the TS queue's order.
                self.pending_delete.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(bot_id.to_owned());
                // The holder may have finished between our try and the insert; drain then.
                if let Ok(guard) = self.serial.try_lock() {
                    drop(guard);
                    return self.run_pending_deletions();
                }
                Ok(())
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                let guard = poisoned.into_inner();
                let result = self.delete_bot_files(bot_id);
                drop(guard);
                let pending = self.run_pending_deletions();
                result.and(pending)
            }
        }
    }
}
