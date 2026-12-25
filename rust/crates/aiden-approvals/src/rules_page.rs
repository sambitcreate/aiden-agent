//! Ports main/services/approval-rules/{store,file-store,rules-page}.ts
//!
//! The rules page's own rules (`approval-rules.json`, device-local and never portable) and the
//! one list that also shows every grant Aiden kept from before the page, each still stored where
//! it always was. Nothing is copied between stores or owners: a legacy row answers only for its
//! original owner because its old store still answers for it, and Remove goes through that store.
//!
//! A file this release can't read back exactly is never read around and never written over: its
//! Block rules may be the ones Aiden can't see. The book reports it unreadable, so every
//! workspace call asks once and Bots refuse, until the person fixes it or sets it aside.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Object, Value};

use crate::approval_mode::{ApprovalMode, MacGrantClass, workspace_approval_policy};
use crate::approval_rules::{
    APPROVAL_RULES_FILE, APPROVAL_RULES_MAX, APPROVAL_RULES_MAX_BYTES, ApprovalRule, ApprovalRuleAddInput,
    ApprovalRuleChangeInput, ApprovalRuleDecision, ApprovalRuleOwner, ApprovalRuleRowRef, ApprovalRuleTarget,
    ApprovalRulesDocument, approval_rule_decisions_for, approval_rule_kind_label, approval_rule_owner_key,
    approval_rule_target_key, describe_approval_rule_target, empty_approval_rules_document,
    is_approval_rules_document_safe, normalize_approval_rules_document, parse_approval_rule_target,
};
use aiden_shared::tool_approval_scope::describe_tool_approval_rule;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// ---------------------------------------------------------------------------------------------
// Store

/// What can go wrong saving or reading the book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleBookError {
    /// The rules file can't be read exactly.
    Unreadable,
    /// Too many rules.
    Limit,
    /// A refusal with its message.
    Message(String),
}

impl RuleBookError {
    /// The person-facing message.
    pub fn message(&self) -> String {
        match self {
            Self::Unreadable => "Your approval rules couldn’t be read.".to_owned(),
            Self::Limit => format!("Aiden keeps at most {APPROVAL_RULES_MAX} rules. Remove some first."),
            Self::Message(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for RuleBookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for RuleBookError {}

impl From<StoreError> for RuleBookError {
    fn from(error: StoreError) -> Self {
        Self::Message(error.to_string())
    }
}

/// One store update's return value.
pub type RuleMutationResult = Result<Value, RuleBookError>;
/// One store update.
pub type RuleMutation<'a> = dyn FnMut(&mut ApprovalRulesDocument) -> RuleMutationResult + 'a;

/// `ApprovalRuleStore`.
pub trait ApprovalRuleStore: Send + Sync {
    /// `load()`.
    fn load(&self) -> Result<ApprovalRulesDocument, RuleBookError>;
    /// `update(mutation)`: the mutation's value, saved when it returns `Ok`.
    fn update(&self, mutation: &mut RuleMutation<'_>) -> RuleMutationResult;
    /// `readable()`: false when the file did not read back exactly.
    fn readable(&self) -> Option<bool> {
        None
    }
    /// `refresh()`: read the file again.
    fn refresh(&self) -> Result<(), RuleBookError> {
        Ok(())
    }
    /// `setAside()`: keep an unreadable file's bytes beside it and start with no rules.
    fn set_aside(&self) -> Result<(), RuleBookError> {
        Err(RuleBookError::Message("These rules can’t be reset here.".to_owned()))
    }
}

/// `memoryApprovalRuleStore`.
pub struct MemoryApprovalRuleStore {
    document: Mutex<ApprovalRulesDocument>,
}

impl MemoryApprovalRuleStore {
    /// A store holding `initial`.
    pub fn new(initial: ApprovalRulesDocument) -> Self {
        Self { document: Mutex::new(initial) }
    }
}

impl Default for MemoryApprovalRuleStore {
    fn default() -> Self {
        Self::new(empty_approval_rules_document())
    }
}

impl ApprovalRuleStore for MemoryApprovalRuleStore {
    fn load(&self) -> Result<ApprovalRulesDocument, RuleBookError> {
        Ok(lock(&self.document).clone())
    }

    fn update(&self, mutation: &mut RuleMutation<'_>) -> RuleMutationResult {
        let mut draft = lock(&self.document).clone();
        let value = mutation(&mut draft)?;
        *lock(&self.document) = draft;
        Ok(value)
    }
}

/// `fileApprovalRuleStore`.
pub struct FileApprovalRuleStore {
    store: DataStore<ApprovalRulesDocument>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
}

/// `fileApprovalRuleStore(root, now)` with the TS `DataStore` options.
pub fn file_approval_rule_store(
    root: impl Fn() -> PathBuf + Send + Sync + 'static,
    now: impl Fn() -> i64 + Send + Sync + 'static,
) -> FileApprovalRuleStore {
    let options = DataStoreOptions::<ApprovalRulesDocument> {
        max_bytes: Some(APPROVAL_RULES_MAX_BYTES),
        file_mode: Some(0o600),
        normalize: Some(Arc::new(normalize_approval_rules_document)),
        is_safe: Some(Arc::new(is_approval_rules_document_safe)),
        reject_corrupt_write: true,
        reject_unsafe_write: true,
        preserve_corrupt_file: true,
        reload_before_write: true,
        ..DataStoreOptions::default()
    };
    FileApprovalRuleStore {
        store: DataStore::new(APPROVAL_RULES_FILE, empty_approval_rules_document(), Arc::new(root), options),
        now: Box::new(now),
    }
}

impl FileApprovalRuleStore {
    /// The backing file's path.
    pub fn path(&self) -> Result<PathBuf, RuleBookError> {
        self.store.path().map_err(RuleBookError::from)
    }
}

impl ApprovalRuleStore for FileApprovalRuleStore {
    fn load(&self) -> Result<ApprovalRulesDocument, RuleBookError> {
        self.store.load().map_err(RuleBookError::from)
    }

    fn update(&self, mutation: &mut RuleMutation<'_>) -> RuleMutationResult {
        let refused: Mutex<Option<RuleBookError>> = Mutex::new(None);
        let outcome = self.store.mutate(|draft| match mutation(draft) {
            Ok(value) => Ok(value),
            Err(error) => {
                let message = error.message();
                *lock(&refused) = Some(error);
                Err(StoreError::other(message))
            }
        });
        match outcome {
            Ok(value) => Ok(value),
            Err(error) => Err(lock(&refused).clone().unwrap_or_else(|| RuleBookError::from(error))),
        }
    }

    fn readable(&self) -> Option<bool> {
        Some(
            // A store that can't say how it loaded is treated as unreadable (TS lets the error throw).
            !self.store.loaded_from_corrupt_file().unwrap_or(true)
                && !self.store.loaded_from_unsafe_file().unwrap_or(true),
        )
    }

    fn refresh(&self) -> Result<(), RuleBookError> {
        self.store.reload().map(|_| ()).map_err(RuleBookError::from)
    }

    fn set_aside(&self) -> Result<(), RuleBookError> {
        if self.readable() != Some(false) {
            return Ok(());
        }
        let file = self.path()?;
        let stamp = crate::js_date::to_iso_string((self.now)()).replace([':', '.'], "-");
        let name = file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| APPROVAL_RULES_FILE.to_owned());
        let target = file.with_file_name(format!("{name}.unreadable-{stamp}"));
        match std::fs::rename(&file, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(RuleBookError::Message(error.to_string())),
        }
        self.store.reload().map(|_| ()).map_err(RuleBookError::from)
    }
}

// ---------------------------------------------------------------------------------------------
// The book

type Listener = Arc<dyn Fn() + Send + Sync>;

/// `ApprovalRuleBook`: the rules, read fresh on every call, and changed one at a time.
pub struct ApprovalRuleBook {
    store: Arc<dyn ApprovalRuleStore>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    new_id: Box<dyn Fn() -> String + Send + Sync>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
}

fn key_of(owner: &ApprovalRuleOwner, target: &ApprovalRuleTarget) -> String {
    format!("{}\u{0000}{}", approval_rule_owner_key(owner), approval_rule_target_key(target))
}

fn assert_budget(document: &ApprovalRulesDocument) -> Result<(), RuleBookError> {
    let text = aiden_json::to_string_pretty(&document.to_value());
    if text.len() + 1 > APPROVAL_RULES_MAX_BYTES as usize {
        return Err(RuleBookError::Limit);
    }
    Ok(())
}

impl ApprovalRuleBook {
    /// A book over `store`, with the system clock and random ids.
    pub fn new(store: Arc<dyn ApprovalRuleStore>) -> Self {
        Self::with(store, Box::new(now_ms), Box::new(|| RandomIds.uuid()))
    }

    /// A book with the given clock (epoch milliseconds) and id source.
    pub fn with(
        store: Arc<dyn ApprovalRuleStore>,
        now: Box<dyn Fn() -> i64 + Send + Sync>,
        new_id: Box<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self { store, now, new_id, listeners: Mutex::new(Vec::new()), next_listener: AtomicU64::new(0) }
    }

    /// Every rule. `Unreadable` when the file can't be read exactly.
    pub fn list(&self) -> Result<Vec<ApprovalRule>, RuleBookError> {
        let document = self.store.load()?;
        if self.store.readable() == Some(false) {
            return Err(RuleBookError::Unreadable);
        }
        Ok(document.rules)
    }

    /// Whether the rules file reads back exactly.
    pub fn readable(&self) -> bool {
        self.store.readable() != Some(false)
    }

    /// Read the file again (Try again on the page).
    pub fn refresh(&self) -> Result<(), RuleBookError> {
        self.store.refresh()?;
        self.notify();
        Ok(())
    }

    /// Start over from no rules, keeping the unreadable file's bytes beside it.
    pub fn set_aside(&self) -> Result<(), RuleBookError> {
        self.store.set_aside()?;
        self.notify();
        Ok(())
    }

    /// Add a rule, or change the decision of the rule that already exists for the same owner and
    /// target. Returns the saved rule.
    pub fn add(&self, input: &ApprovalRuleAddInput) -> Result<ApprovalRule, RuleBookError> {
        // The rule as it will read back: a target the reader would drop or change is refused here,
        // so a rule is never saved that later reads as nothing.
        let target = parse_approval_rule_target(&input.target.target_value())
            .ok_or_else(|| RuleBookError::Message("This rule can’t be saved as written.".to_owned()))?;
        if approval_rule_target_key(&target) != approval_rule_target_key(&input.target) {
            return Err(RuleBookError::Message("This rule can’t be saved as written.".to_owned()));
        }
        if !approval_rule_decisions_for(&target).contains(&input.decision) {
            return Err(RuleBookError::Message("Invalid rule.".to_owned()));
        }
        let key = key_of(input.owner.as_ref().unwrap_or(&ApprovalRuleOwner::Mac), &target);
        let hand_off = input.hand_off
            && input.decision == ApprovalRuleDecision::Ask
            && matches!(target, ApprovalRuleTarget::Text { .. });
        let now_iso = crate::js_date::to_iso_string((self.now)());
        let new_id = (self.new_id)();
        let saved = self.store.update(&mut |draft| {
            let existing = draft.rules.iter().position(|rule| key_of(&rule.owner, &rule.target) == key);
            if let Some(index) = existing {
                let updated = {
                    let existing = &mut draft.rules[index];
                    existing.decision = input.decision;
                    existing.hand_off = hand_off;
                    if let Some(label) = &input.label {
                        existing.label = Some(label.clone());
                    }
                    existing.to_value()
                };
                assert_budget(draft)?;
                return Ok(updated);
            }
            if draft.rules.len() >= APPROVAL_RULES_MAX {
                return Err(RuleBookError::Limit);
            }
            let rule = ApprovalRule {
                id: new_id.clone(),
                target: target.clone(),
                decision: input.decision,
                owner: input.owner.clone().unwrap_or(ApprovalRuleOwner::Mac),
                hand_off,
                label: input.label.clone(),
                created_at: now_iso.clone(),
            };
            draft.rules.push(rule.clone());
            assert_budget(draft)?;
            Ok(rule.to_value())
        })?;
        self.notify();
        aiden_json::from_value_ref(&saved).map_err(|error| RuleBookError::Message(error.to_string()))
    }

    /// Change a rule's decision or its "Do it myself". `None` when the rule is gone.
    pub fn change(
        &self,
        id: &str,
        decision: Option<ApprovalRuleDecision>,
        hand_off: Option<bool>,
    ) -> Result<bool, RuleBookError> {
        let changed = self.store.update(&mut |draft| {
            let Some(rule) = draft.rules.iter_mut().find(|candidate| candidate.id == id) else {
                return Ok(Value::Bool(false));
            };
            let next = decision.unwrap_or(rule.decision);
            if !approval_rule_decisions_for(&rule.target).contains(&next) {
                return Err(RuleBookError::Message("That rule can’t be set to this.".to_owned()));
            }
            rule.decision = next;
            let next_hand_off = hand_off.unwrap_or(rule.hand_off)
                && next == ApprovalRuleDecision::Ask
                && matches!(rule.target, ApprovalRuleTarget::Text { .. });
            if hand_off == Some(true) && !next_hand_off {
                return Err(RuleBookError::Message(
                    "Only an Always ask rule in your own words can be done by you.".to_owned(),
                ));
            }
            rule.hand_off = next_hand_off;
            Ok(Value::Bool(true))
        })?;
        let changed = changed.as_bool().unwrap_or(false);
        if changed {
            self.notify();
        }
        Ok(changed)
    }

    /// Remove one rule.
    pub fn remove(&self, id: &str) -> Result<bool, RuleBookError> {
        let removed = self.store.update(&mut |draft| {
            let before = draft.rules.len();
            draft.rules.retain(|rule| rule.id != id);
            Ok(Value::Bool(draft.rules.len() != before))
        })?;
        let removed = removed.as_bool().unwrap_or(false);
        if removed {
            self.notify();
        }
        Ok(removed)
    }

    /// A deleted Bot's or workspace's own rules go with it.
    pub fn forget_owner(&self, owner: &ApprovalRuleOwner) -> Result<usize, RuleBookError> {
        let key = approval_rule_owner_key(owner);
        let removed = self.store.update(&mut |draft| {
            let before = draft.rules.len();
            draft.rules.retain(|rule| approval_rule_owner_key(&rule.owner) != key);
            Ok(Value::from((before - draft.rules.len()) as f64))
        })?;
        let removed = removed.as_f64().unwrap_or(0.0) as usize;
        if removed > 0 {
            self.notify();
        }
        Ok(removed)
    }

    /// Observe every change; the returned id unsubscribes.
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.listeners).push((id, Arc::new(listener)));
        id
    }

    /// Stop listening.
    pub fn off_change(&self, id: u64) {
        lock(&self.listeners).retain(|(listener_id, _)| *listener_id != id);
    }

    fn notify(&self) {
        // Called with no lock held: a listener may subscribe or stop listening.
        let listeners = lock(&self.listeners).clone();
        for (_, listener) in listeners {
            // A listener's failure is caught in TS; nothing here can panic.
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener())));
        }
    }
}

fn now_ms() -> i64 {
    SystemClock::new().now_ms()
}

/// The target's JSON form (used by the book and the page).
pub trait TargetValue {
    /// The same value [`crate::approval_rules::parse_approval_rule_target`] reads.
    fn target_value(&self) -> Value;
}

impl TargetValue for ApprovalRuleTarget {
    fn target_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("kind", Value::from(self.kind()));
        match self {
            Self::Tool { tool } => {
                out.insert("tool", Value::from(tool.as_str()));
            }
            Self::Connector { server_id } => {
                out.insert("serverId", Value::from(server_id.as_str()));
            }
            Self::ConnectorTool { server_id, tool } => {
                out.insert("serverId", Value::from(server_id.as_str()));
                out.insert("tool", Value::from(tool.as_str()));
            }
            Self::Site { host } => {
                out.insert("host", Value::from(host.as_str()));
            }
            Self::Text { text } => {
                out.insert("text", Value::from(text.as_str()));
            }
        }
        Value::Object(out)
    }
}

// ---------------------------------------------------------------------------------------------
// The page

/// A workspace the page reads Mac grants from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRulesPageWorkspace {
    /// Workspace id.
    pub id: String,
    /// Workspace name.
    pub name: String,
    /// Its folder access (`full`, `ask`, `read-only`, `none`).
    pub permission: String,
    /// Its own approval mode, when customized.
    pub approval_mode: Option<ApprovalMode>,
    /// Its Mac grants.
    pub mac_grants: BTreeSet<MacGrantClass>,
}

impl ApprovalRulesPageWorkspace {
    fn record(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        out.insert("permission", Value::from(self.permission.as_str()));
        if let Some(mode) = self.approval_mode {
            out.insert("approvalMode", Value::from(mode.as_str()));
        }
        if !self.mac_grants.is_empty() {
            let mut grants = Object::new();
            for grant in &self.mac_grants {
                grants.insert(grant.as_str(), Value::Bool(true));
            }
            out.insert("macGrants", Value::Object(grants));
        }
        Value::Object(out)
    }
}

/// A Bot the page names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRulesPageBot {
    /// Bot id.
    pub id: String,
    /// Bot name.
    pub name: String,
}

/// A Bot allow-list entry (a tool allowance or a folder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAllowedEntry {
    /// Entry id.
    pub id: String,
    /// Bot id.
    pub bot_id: String,
    /// A folder a Bot may change (`true`), or a tool allowance.
    pub folder: bool,
    /// What it allows, as the row's title.
    pub what: String,
    /// ISO creation time.
    pub created_at: String,
}

/// The target an allow-list entry names, for a Block made from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAllowedTarget {
    /// Entry id.
    pub id: String,
    /// Its target.
    pub target: ApprovalRuleTarget,
}

/// A Bot's rule, as the rules page reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalRuleView {
    /// Rule id.
    pub id: String,
    /// A built-in action class, when built in.
    pub action_class: Option<String>,
    /// `ask` or `hand_off`.
    pub behavior: String,
    /// A custom rule's words.
    pub text: Option<String>,
    /// A locked rule (never listed).
    pub locked: bool,
}

/// A Bot's whole rule set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRulesView {
    /// Its revision.
    pub revision: u64,
    /// Its rules.
    pub rules: Vec<BotApprovalRuleView>,
    /// The Bot's rules file couldn't be read.
    pub unreadable: bool,
}

/// A change to a Bot's rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRuleChange {
    /// A built-in rule's behavior.
    SetBehavior {
        /// Rule id.
        rule_id: String,
        /// `ask` or `hand_off`.
        behavior: String,
    },
    /// A custom rule's behavior.
    EditCustom {
        /// Rule id.
        rule_id: String,
        /// `ask` or `hand_off`.
        behavior: String,
    },
    /// Remove a custom rule.
    RemoveCustom {
        /// Rule id.
        rule_id: String,
    },
}

/// "Allowed in this chat" on a Bot's Mac card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatMacGrantView {
    /// Grant id.
    pub id: String,
    /// Bot id.
    pub bot_id: String,
    /// The chat's label.
    pub chat_label: Option<String>,
    /// Which part of the Mac.
    pub grant: MacGrantClass,
    /// ISO creation time.
    pub created_at: String,
}

/// Bots' allow lists and folders, when the runtime exists (v0.5).
pub trait BotAllowedPort: Send + Sync {
    /// Every entry.
    fn list(&self) -> Vec<BotAllowedEntry>;
    /// Remove one entry; `true` when it existed. A failure is shown to the person.
    fn remove(&self, bot_id: &str, entry_id: &str) -> Result<bool, String>;
    /// The targets an entry names.
    fn targets(&self, bot_id: &str) -> Vec<BotAllowedTarget>;
}

/// A Bot's rules store (v0.5).
pub trait BotRulesPort: Send + Sync {
    /// Read one Bot's rules.
    fn get(&self, bot_id: &str) -> Result<BotRulesView, String>;
    /// Change them at `revision`.
    fn update(&self, bot_id: &str, revision: u64, change: &BotRuleChange) -> Result<(), String>;
}

/// "Allowed in this chat" grants for Bot Mac cards (v0.5).
pub trait BotChatMacPort: Send + Sync {
    /// Every grant.
    fn list(&self) -> Vec<BotChatMacGrantView>;
    /// Revoke one.
    fn revoke(&self, bot_id: &str, grant_id: &str) -> bool;
}

/// The legacy Computer Use switch "Always allow in every chat".
pub trait ComputerUseEverywherePort: Send + Sync {
    /// Whether it is on.
    fn get(&self) -> bool;
    /// Turn it off.
    fn turn_off(&self);
}

/// Revoke one workspace Mac grant.
pub type RevokeWorkspaceMac = Arc<dyn Fn(&str, MacGrantClass) + Send + Sync>;
/// A page read failed (message, error message).
pub type PageLog = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Everything the page reads and writes.
pub struct ApprovalRulesPagePorts {
    /// The page's own rules.
    pub book: Arc<ApprovalRuleBook>,
    /// A workspace's remembered exact commands and files.
    pub workspace_exact: Arc<dyn ExactRulePort>,
    /// Bots' allow lists and folders (absent until v0.5).
    pub bot_allowed: Option<Arc<dyn BotAllowedPort>>,
    /// Bots' rules (absent until v0.5).
    pub bot_rules: Option<Arc<dyn BotRulesPort>>,
    /// Bots' "Allowed in this chat" Mac grants (absent until v0.5).
    pub bot_chat_mac: Option<Arc<dyn BotChatMacPort>>,
    /// The legacy Computer Use switch.
    pub computer_use_everywhere: Option<Arc<dyn ComputerUseEverywherePort>>,
    /// The Bots, with names.
    pub bots: Arc<dyn Fn() -> Vec<ApprovalRulesPageBot> + Send + Sync>,
    /// The workspaces, with their Mac grants.
    pub workspaces: Arc<dyn Fn() -> Vec<ApprovalRulesPageWorkspace> + Send + Sync>,
    /// Revoke one workspace Mac grant.
    pub revoke_workspace_mac: RevokeWorkspaceMac,
    /// Add rule's searchable options.
    pub picker: Arc<dyn Fn() -> Vec<ApprovalRulePickerOption> + Send + Sync>,
    /// A read failed; returns a message for the log.
    pub log: Option<PageLog>,
}

/// A workspace's remembered exact commands and files (`ToolApprovalRuleBook` in TS).
pub trait ExactRulePort: Send + Sync {
    /// Every persisted rule, as Settings shows it.
    fn list(&self) -> Vec<crate::rules::ToolApprovalRuleView>;
    /// Remove one; `true` when it existed.
    fn revoke(&self, id: &str) -> bool;
}

/// Where a row's rule lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalRuleRowGroup {
    /// Always allow.
    Allow,
    /// Always ask.
    Ask,
    /// Blocked.
    Block,
    /// A Mac grant.
    Mac,
}

impl ApprovalRuleRowGroup {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Block => "block",
            Self::Mac => "mac",
        }
    }
}

/// A row's scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRuleRowScope {
    /// `mac`, `workspace`, `bot` or `chat`.
    pub kind: String,
    /// The workspace, Bot or chat's name.
    pub label: Option<String>,
}

/// One row on the rules page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRuleRow {
    /// Where Change and Remove reach the right store.
    pub row_ref: ApprovalRuleRowRef,
    /// Which list.
    pub group: ApprovalRuleRowGroup,
    /// The row's title.
    pub title: String,
    /// "Site", "Tool", "Connector", "When a Bot wants to", "Command"…
    pub kind: String,
    /// Whose it is.
    pub scope: ApprovalRuleRowScope,
    /// Migrated from a Bot or a workspace before this page.
    pub legacy: bool,
    /// The segments this row offers; empty is read and remove only.
    pub decisions: Vec<ApprovalRuleDecision>,
    /// The row menu's "Do it myself", when the row offers it.
    pub hand_off: Option<bool>,
    /// ISO creation time.
    pub created_at: Option<String>,
}

impl ApprovalRulePickerOption {
    /// The option as the JSON the page receives.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("target", self.target.target_value());
        out.insert("label", Value::from(self.label.as_str()));
        out.insert("group", Value::from(self.group.as_str()));
        if let Some(description) = &self.description {
            out.insert("description", Value::from(description.as_str()));
        }
        Value::Object(out)
    }
}

/// One option in Add rule's searchable picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRulePickerOption {
    /// What the rule would be about.
    pub target: ApprovalRuleTarget,
    /// How the picker names it.
    pub label: String,
    /// "Aiden", or the connected app's name.
    pub group: String,
    /// A second line.
    pub description: Option<String>,
}

impl ApprovalRuleRow {
    /// The row as the JSON the page receives.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("ref", self.row_ref.to_value());
        out.insert("group", Value::from(self.group.as_str()));
        out.insert("title", Value::from(self.title.as_str()));
        out.insert("kind", Value::from(self.kind.as_str()));
        let mut scope = Object::new();
        scope.insert("kind", Value::from(self.scope.kind.as_str()));
        if let Some(label) = &self.scope.label {
            scope.insert("label", Value::from(label.as_str()));
        }
        out.insert("scope", Value::Object(scope));
        if self.legacy {
            out.insert("legacy", Value::Bool(true));
        }
        out.insert(
            "decisions",
            Value::Array(self.decisions.iter().map(|decision| Value::from(decision.as_str())).collect()),
        );
        if let Some(on) = self.hand_off {
            let mut hand_off = Object::new();
            hand_off.insert("on", Value::Bool(on));
            out.insert("handOff", Value::Object(hand_off));
        }
        if let Some(created_at) = &self.created_at {
            out.insert("createdAt", Value::from(created_at.as_str()));
        }
        Value::Object(out)
    }
}

/// The page's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRulesView {
    /// Its rows.
    pub rows: Vec<ApprovalRuleRow>,
    /// The rules file couldn't be read exactly.
    pub unreadable: bool,
}

impl ApprovalRulesView {
    /// The view as the JSON the page receives.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("rows", Value::Array(self.rows.iter().map(ApprovalRuleRow::to_value).collect()));
        if self.unreadable {
            out.insert("unreadable", Value::Bool(true));
        }
        Value::Object(out)
    }
}

/// The result of Change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleChange {
    /// Whether anything changed.
    pub changed: bool,
}

/// The result of Remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleRemoval {
    /// Whether anything was removed.
    pub removed: bool,
}

const MAC_GRANT_KIND: [(&str, &str); 3] = [("shell", "Commands"), ("files", "Files"), ("computer-use", "Computer Use")];

fn grant_kind(grant: MacGrantClass) -> &'static str {
    MAC_GRANT_KIND.into_iter().find(|(name, _)| *name == grant.as_str()).map_or("Commands", |(_, kind)| kind)
}

fn by_newest(a: &ApprovalRuleRow, b: &ApprovalRuleRow) -> std::cmp::Ordering {
    let left = b.created_at.clone().unwrap_or_default();
    let right = a.created_at.clone().unwrap_or_default();
    left.cmp(&right).then_with(|| a.title.cmp(&b.title))
}

/// `createApprovalRulesPage`.
pub struct ApprovalRulesPage {
    ports: ApprovalRulesPagePorts,
}

impl ApprovalRulesPage {
    /// A page over these ports.
    pub fn new(ports: ApprovalRulesPagePorts) -> Self {
        Self { ports }
    }

    fn log(&self, message: &str, error: &str) {
        if let Some(log) = &self.ports.log {
            log(message, error);
        }
    }

    fn rule_rows(
        &self,
        names: &std::collections::HashMap<String, String>,
        workspaces: &std::collections::HashMap<String, String>,
    ) -> Result<Vec<ApprovalRuleRow>, RuleBookError> {
        let rules = match self.ports.book.list() {
            Ok(rules) => rules,
            Err(RuleBookError::Unreadable) => return Err(RuleBookError::Unreadable),
            Err(error) => return Err(error),
        };
        Ok(rules
            .into_iter()
            .map(|rule| {
                let owner = rule.owner.clone();
                let orphan = (matches!(owner, ApprovalRuleOwner::Bot { ref bot_id } if !names.contains_key(bot_id)))
                    || (matches!(owner, ApprovalRuleOwner::Workspace { ref workspace_id } if !workspaces.contains_key(workspace_id)));
                let scope = match &owner {
                    ApprovalRuleOwner::Mac => ApprovalRuleRowScope { kind: "mac".to_owned(), label: None },
                    ApprovalRuleOwner::Workspace { workspace_id } => ApprovalRuleRowScope {
                        kind: "workspace".to_owned(),
                        label: Some(workspaces.get(workspace_id).cloned().unwrap_or_else(|| "Workspace".to_owned())),
                    },
                    ApprovalRuleOwner::Bot { bot_id } => ApprovalRuleRowScope {
                        kind: "bot".to_owned(),
                        label: Some(
                            names
                                .get(bot_id)
                                .cloned()
                                .unwrap_or_else(|| "a deleted Bot".to_owned()),
                        ),
                    },
                };
                ApprovalRuleRow {
                    row_ref: ApprovalRuleRowRef::Rule { id: rule.id.clone() },
                    group: match rule.decision {
                        ApprovalRuleDecision::Allow => ApprovalRuleRowGroup::Allow,
                        ApprovalRuleDecision::Ask => ApprovalRuleRowGroup::Ask,
                        ApprovalRuleDecision::Block => ApprovalRuleRowGroup::Block,
                    },
                    title: describe_approval_rule_target(&rule.target, rule.label.as_deref()),
                    kind: approval_rule_kind_label(rule.target.kind()).to_owned(),
                    scope,
                    legacy: matches!(owner, ApprovalRuleOwner::Bot { .. }),
                    decisions: if orphan {
                        Vec::new()
                    } else {
                        approval_rule_decisions_for(&rule.target).to_vec()
                    },
                    hand_off: (matches!(rule.target, ApprovalRuleTarget::Text { .. })
                        && rule.decision == ApprovalRuleDecision::Ask)
                        .then_some(rule.hand_off),
                    created_at: Some(rule.created_at),
                }
            })
            .collect())
    }

    fn workspace_exact_rows(&self, workspaces: &std::collections::HashMap<String, String>) -> Vec<ApprovalRuleRow> {
        self.ports
            .workspace_exact
            .list()
            .into_iter()
            .map(|rule| {
                let tool = aiden_shared::tool_approval_scope::scoped_approval_tool_name(&rule.tool_name);
                ApprovalRuleRow {
                    row_ref: ApprovalRuleRowRef::WorkspaceExact { id: rule.id.clone() },
                    group: ApprovalRuleRowGroup::Allow,
                    title: tool.map_or_else(
                        || format!("Run exactly: {}", rule.pattern),
                        |tool| describe_tool_approval_rule(tool, &rule.pattern),
                    ),
                    kind: if rule.tool_name == "run_command" { "Command" } else { "File" }.to_owned(),
                    scope: ApprovalRuleRowScope {
                        kind: "workspace".to_owned(),
                        label: Some(
                            workspaces
                                .get(&rule.workspace_id)
                                .cloned()
                                .or(rule.workspace_label.clone())
                                .unwrap_or_else(|| "Workspace".to_owned()),
                        ),
                    },
                    legacy: true,
                    // An exact rule can be dropped (Ask), never widened into a Block of every command.
                    decisions: vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask],
                    hand_off: None,
                    created_at: Some(rule.created_at),
                }
            })
            .collect()
    }

    fn bot_allowed_rows(&self, names: &std::collections::HashMap<String, String>) -> Vec<ApprovalRuleRow> {
        let Some(port) = &self.ports.bot_allowed else { return Vec::new() };
        let mut rows = Vec::new();
        let mut targets: std::collections::HashMap<String, Vec<BotAllowedTarget>> = std::collections::HashMap::new();
        for entry in port.list() {
            let Some(name) = names.get(&entry.bot_id) else { continue };
            if entry.folder {
                rows.push(ApprovalRuleRow {
                    row_ref: ApprovalRuleRowRef::BotFolder { bot_id: entry.bot_id.clone(), entry_id: entry.id.clone() },
                    group: ApprovalRuleRowGroup::Mac,
                    title: entry.what,
                    kind: "Folder".to_owned(),
                    scope: ApprovalRuleRowScope { kind: "bot".to_owned(), label: Some(name.clone()) },
                    legacy: true,
                    decisions: Vec::new(),
                    hand_off: None,
                    created_at: Some(entry.created_at),
                });
                continue;
            }
            let target_list = targets.entry(entry.bot_id.clone()).or_insert_with(|| port.targets(&entry.bot_id));
            let target = target_list.iter().find(|target| target.id == entry.id).map(|target| &target.target);
            rows.push(ApprovalRuleRow {
                row_ref: ApprovalRuleRowRef::BotAllow { bot_id: entry.bot_id.clone(), entry_id: entry.id.clone() },
                group: ApprovalRuleRowGroup::Allow,
                title: entry.what,
                kind: if matches!(target, Some(ApprovalRuleTarget::Site { .. })) { "Site" } else { "Tool" }.to_owned(),
                scope: ApprovalRuleRowScope { kind: "bot".to_owned(), label: Some(name.clone()) },
                legacy: true,
                decisions: if target.is_some() {
                    vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block]
                } else {
                    vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask]
                },
                hand_off: None,
                created_at: Some(entry.created_at),
            });
        }
        rows
    }

    fn bot_rule_rows(&self, names: &std::collections::HashMap<String, String>) -> Vec<ApprovalRuleRow> {
        let Some(port) = &self.ports.bot_rules else { return Vec::new() };
        let mut rows = Vec::new();
        for (bot_id, name) in names {
            let view = match port.get(bot_id) {
                Ok(view) => view,
                Err(error) => {
                    self.log("Could not read a Bot's rules for the rules page.", &error);
                    continue;
                }
            };
            if view.unreadable {
                continue;
            }
            for rule in view.rules {
                if rule.locked {
                    continue;
                }
                if rule.action_class.is_some() && rule.behavior != "hand_off" {
                    continue;
                }
                rows.push(ApprovalRuleRow {
                    row_ref: ApprovalRuleRowRef::BotRule { bot_id: bot_id.clone(), rule_id: rule.id.clone() },
                    group: ApprovalRuleRowGroup::Ask,
                    title: bot_rule_label(&rule),
                    kind: if rule.action_class.is_none() { "When a Bot wants to" } else { "Built-in" }.to_owned(),
                    scope: ApprovalRuleRowScope { kind: "bot".to_owned(), label: Some(name.clone()) },
                    legacy: true,
                    decisions: if rule.action_class.is_none() {
                        vec![ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block]
                    } else {
                        vec![ApprovalRuleDecision::Ask]
                    },
                    hand_off: Some(rule.behavior == "hand_off"),
                    created_at: None,
                });
            }
        }
        rows
    }

    fn mac_rows(
        &self,
        workspaces: &[ApprovalRulesPageWorkspace],
        names: &std::collections::HashMap<String, String>,
    ) -> Vec<ApprovalRuleRow> {
        let mut rows = Vec::new();
        for workspace in workspaces {
            let policy = workspace_approval_policy(Some(&workspace.record()), ApprovalMode::Ask);
            if policy.chat_only {
                continue;
            }
            for grant in policy.mac_grants {
                rows.push(ApprovalRuleRow {
                    row_ref: ApprovalRuleRowRef::WorkspaceMac { workspace_id: workspace.id.clone(), grant },
                    group: ApprovalRuleRowGroup::Mac,
                    title: approval_mode_grant_label(grant).to_owned(),
                    kind: grant_kind(grant).to_owned(),
                    scope: ApprovalRuleRowScope { kind: "workspace".to_owned(), label: Some(workspace.name.clone()) },
                    legacy: policy.legacy_full,
                    decisions: Vec::new(),
                    hand_off: None,
                    created_at: None,
                });
            }
        }
        if let Some(port) = &self.ports.bot_chat_mac {
            for grant in port.list() {
                let Some(name) = names.get(&grant.bot_id) else { continue };
                rows.push(ApprovalRuleRow {
                    row_ref: ApprovalRuleRowRef::BotChatMac {
                        bot_id: grant.bot_id.clone(),
                        grant_id: grant.id.clone(),
                    },
                    group: ApprovalRuleRowGroup::Mac,
                    title: approval_mode_grant_label(grant.grant).to_owned(),
                    kind: grant_kind(grant.grant).to_owned(),
                    scope: ApprovalRuleRowScope {
                        kind: "chat".to_owned(),
                        label: Some(match grant.chat_label {
                            Some(label) => format!("{name} · {label}"),
                            None => name.clone(),
                        }),
                    },
                    legacy: false,
                    decisions: Vec::new(),
                    hand_off: None,
                    created_at: Some(grant.created_at),
                });
            }
        }
        if let Some(port) = &self.ports.computer_use_everywhere
            && port.get()
        {
            rows.push(ApprovalRuleRow {
                row_ref: ApprovalRuleRowRef::ComputerUseEverywhere,
                group: ApprovalRuleRowGroup::Mac,
                title: approval_mode_grant_label(MacGrantClass::ComputerUse).to_owned(),
                kind: grant_kind(MacGrantClass::ComputerUse).to_owned(),
                scope: ApprovalRuleRowScope { kind: "mac".to_owned(), label: Some("Every chat".to_owned()) },
                legacy: true,
                decisions: Vec::new(),
                hand_off: None,
                created_at: None,
            });
        }
        rows
    }

    fn bot_names(&self) -> std::collections::HashMap<String, String> {
        (self.ports.bots)().into_iter().map(|bot| (bot.id, bot.name)).collect()
    }

    /// The one list.
    pub fn list(&self) -> ApprovalRulesView {
        let names = self.bot_names();
        let workspace_list = (self.ports.workspaces)();
        let workspaces: std::collections::HashMap<String, String> =
            workspace_list.iter().map(|workspace| (workspace.id.clone(), workspace.name.clone())).collect();
        let own = self.rule_rows(&names, &workspaces);
        // TS rethrows any other read error; the page then shows no rules it can't vouch for, so
        // every failed read is shown as the unreadable book (Block rules may be hidden in it).
        let unreadable = own.is_err();
        let mut rows: Vec<ApprovalRuleRow> = own.unwrap_or_default();
        rows.extend(self.workspace_exact_rows(&workspaces));
        rows.extend(self.bot_allowed_rows(&names));
        rows.extend(self.bot_rule_rows(&names));
        rows.extend(self.mac_rows(&workspace_list, &names));
        rows.sort_by(by_newest);
        ApprovalRulesView { rows, unreadable }
    }

    /// Read an unreadable rules file again.
    pub fn refresh(&self) -> Result<ApprovalRulesView, RuleBookError> {
        self.ports.book.refresh()?;
        Ok(self.list())
    }

    /// Put an unreadable rules file aside (its bytes kept) and start with no rules.
    pub fn set_aside(&self) -> Result<ApprovalRulesView, RuleBookError> {
        self.ports.book.set_aside()?;
        Ok(self.list())
    }

    /// Add rule's options.
    pub fn picker(&self) -> Vec<ApprovalRulePickerOption> {
        (self.ports.picker)()
    }

    /// Add a rule.
    pub fn add(&self, input: &ApprovalRuleAddInput) -> Result<ApprovalRule, RuleBookError> {
        self.ports.book.add(input)
    }

    /// Change a row.
    pub fn change(&self, input: &ApprovalRuleChangeInput) -> Result<RuleChange, RuleBookError> {
        let decision = input.decision;
        let hand_off = input.hand_off;
        match &input.row_ref {
            ApprovalRuleRowRef::Rule { id } => {
                Ok(RuleChange { changed: self.ports.book.change(id, decision, hand_off)? })
            }
            ApprovalRuleRowRef::WorkspaceExact { id } => {
                if hand_off.is_some() || decision == Some(ApprovalRuleDecision::Block) {
                    return Err(RuleBookError::Message("This rule can only be allowed or asked.".to_owned()));
                }
                Ok(RuleChange {
                    changed: decision == Some(ApprovalRuleDecision::Ask) && self.ports.workspace_exact.revoke(id),
                })
            }
            ApprovalRuleRowRef::BotAllow { bot_id, entry_id } => {
                let Some(port) = &self.ports.bot_allowed else {
                    return Err(RuleBookError::Message("This rule can’t be changed here.".to_owned()));
                };
                if hand_off.is_some() {
                    return Err(RuleBookError::Message("This rule can’t be changed here.".to_owned()));
                }
                if decision != Some(ApprovalRuleDecision::Block) {
                    return Ok(RuleChange { changed: false });
                }
                // Read the target first: once removed, the entry no longer names it.
                let target =
                    port.targets(bot_id).into_iter().find(|target| &target.id == entry_id).map(|target| target.target);
                let Some(target) = target else {
                    return Err(RuleBookError::Message("This allowance changed. Try again.".to_owned()));
                };
                let block = ApprovalRuleAddInput {
                    target,
                    decision: ApprovalRuleDecision::Block,
                    owner: Some(ApprovalRuleOwner::Bot { bot_id: bot_id.clone() }),
                    hand_off: false,
                    label: None,
                };
                // The Block is saved before the allowance goes: a target the rule book can't hold
                // throws here and the allowance stays as it was.
                self.ports.book.add(&block)?;
                // `removed || target !== undefined`: the Block was saved, so the page changed.
                port.remove(bot_id, entry_id).map_err(RuleBookError::Message)?;
                Ok(RuleChange { changed: true })
            }
            ApprovalRuleRowRef::BotRule { bot_id, rule_id } => {
                let Some(port) = &self.ports.bot_rules else {
                    return Err(RuleBookError::Message("This rule can’t be changed here.".to_owned()));
                };
                let view = port.get(bot_id).map_err(RuleBookError::Message)?;
                let Some(rule) = view.rules.into_iter().find(|rule| &rule.id == rule_id) else {
                    return Err(RuleBookError::Message("That rule is gone. Try again.".to_owned()));
                };
                if rule.locked {
                    return Err(RuleBookError::Message("That rule is gone. Try again.".to_owned()));
                }
                if rule.action_class.is_some() {
                    if decision.is_some_and(|decision| decision != ApprovalRuleDecision::Ask) {
                        return Err(RuleBookError::Message(
                            "A built-in rule always asks or hands the step to you.".to_owned(),
                        ));
                    }
                    let Some(hand_off) = hand_off else { return Ok(RuleChange { changed: false }) };
                    port.update(
                        bot_id,
                        view.revision,
                        &BotRuleChange::SetBehavior {
                            rule_id: rule.id.clone(),
                            behavior: if hand_off { "hand_off" } else { "ask" }.to_owned(),
                        },
                    )
                    .map_err(RuleBookError::Message)?;
                    return Ok(RuleChange { changed: true });
                }
                if decision == Some(ApprovalRuleDecision::Block) {
                    let block = ApprovalRuleAddInput {
                        target: ApprovalRuleTarget::Text { text: rule.text.clone().unwrap_or_default() },
                        decision: ApprovalRuleDecision::Block,
                        owner: Some(ApprovalRuleOwner::Bot { bot_id: bot_id.clone() }),
                        hand_off: false,
                        label: None,
                    };
                    self.ports.book.add(&block)?;
                    port.update(bot_id, view.revision, &BotRuleChange::RemoveCustom { rule_id: rule.id.clone() })
                        .map_err(RuleBookError::Message)?;
                    return Ok(RuleChange { changed: true });
                }
                if decision == Some(ApprovalRuleDecision::Allow) {
                    return Err(RuleBookError::Message("A rule in your own words can only ask or block.".to_owned()));
                }
                let Some(hand_off) = hand_off else { return Ok(RuleChange { changed: false }) };
                port.update(
                    bot_id,
                    view.revision,
                    &BotRuleChange::EditCustom {
                        rule_id: rule.id.clone(),
                        behavior: if hand_off { "hand_off" } else { "ask" }.to_owned(),
                    },
                )
                .map_err(RuleBookError::Message)?;
                Ok(RuleChange { changed: true })
            }
            _ => Err(RuleBookError::Message("This grant can only be removed.".to_owned())),
        }
    }

    /// Remove a row.
    pub fn remove(&self, row_ref: &ApprovalRuleRowRef) -> Result<RuleRemoval, RuleBookError> {
        match row_ref {
            ApprovalRuleRowRef::Rule { id } => Ok(RuleRemoval { removed: self.ports.book.remove(id)? }),
            ApprovalRuleRowRef::WorkspaceExact { id } => {
                Ok(RuleRemoval { removed: self.ports.workspace_exact.revoke(id) })
            }
            ApprovalRuleRowRef::BotAllow { bot_id, entry_id } | ApprovalRuleRowRef::BotFolder { bot_id, entry_id } => {
                let Some(port) = &self.ports.bot_allowed else {
                    return Ok(RuleRemoval { removed: false });
                };
                Ok(RuleRemoval { removed: port.remove(bot_id, entry_id).map_err(RuleBookError::Message)? })
            }
            ApprovalRuleRowRef::BotRule { bot_id, rule_id } => {
                let Some(port) = &self.ports.bot_rules else {
                    return Ok(RuleRemoval { removed: false });
                };
                let view = port.get(bot_id).map_err(RuleBookError::Message)?;
                let Some(rule) = view.rules.into_iter().find(|rule| &rule.id == rule_id) else {
                    return Err(RuleBookError::Message("That rule is gone. Try again.".to_owned()));
                };
                if rule.locked {
                    return Err(RuleBookError::Message("That rule is gone. Try again.".to_owned()));
                }
                port.update(
                    bot_id,
                    view.revision,
                    &if rule.action_class.is_none() {
                        BotRuleChange::RemoveCustom { rule_id: rule.id.clone() }
                    } else {
                        BotRuleChange::SetBehavior { rule_id: rule.id.clone(), behavior: "ask".to_owned() }
                    },
                )
                .map_err(RuleBookError::Message)?;
                Ok(RuleRemoval { removed: true })
            }
            ApprovalRuleRowRef::WorkspaceMac { workspace_id, grant } => {
                (self.ports.revoke_workspace_mac)(workspace_id, *grant);
                Ok(RuleRemoval { removed: true })
            }
            ApprovalRuleRowRef::BotChatMac { bot_id, grant_id } => {
                let Some(port) = &self.ports.bot_chat_mac else {
                    return Ok(RuleRemoval { removed: false });
                };
                Ok(RuleRemoval { removed: port.revoke(bot_id, grant_id) })
            }
            ApprovalRuleRowRef::ComputerUseEverywhere => {
                let Some(port) = &self.ports.computer_use_everywhere else {
                    return Ok(RuleRemoval { removed: false });
                };
                port.turn_off();
                Ok(RuleRemoval { removed: true })
            }
        }
    }
}

fn approval_mode_grant_label(grant: MacGrantClass) -> &'static str {
    grant.label()
}

fn bot_rule_label(rule: &BotApprovalRuleView) -> String {
    match &rule.action_class {
        Some(action_class) => bot_action_class_label(action_class).to_owned(),
        None => {
            let text = crate::approval_rules::normalize_bot_rule_text(rule.text.as_deref().unwrap_or(""));
            if text.is_empty() {
                return "Your rule".to_owned();
            }
            let mut chars = text.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase().collect::<String>(), chars.as_str()),
                None => "Your rule".to_owned(),
            }
        }
    }
}

/// `botRuleLabel`'s built-in labels (renderer/shared/bot-rules.ts).
pub fn bot_action_class_label(action_class: &str) -> &'static str {
    match action_class {
        "credentials" => "Enter a password or 2FA code, or change account security",
        "money" => "Move money or enter card details",
        "purchase" => "Make a purchase or booking",
        "communicate" => "Send a message or email to someone",
        "publish" => "Post or publish something publicly",
        "delete" => "Permanently delete something",
        _ => "Install software",
    }
}

/// A file store rooted at `root` (a convenience for hosts and tests).
pub fn file_store_at(root: PathBuf) -> FileApprovalRuleStore {
    file_approval_rule_store(move || root.clone(), now_ms)
}

/// Whether `path` is this module's rules file.
pub fn is_rules_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == APPROVAL_RULES_FILE)
}
