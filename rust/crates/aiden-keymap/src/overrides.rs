//! Keybinding overrides v1: normalize, migrate, repair, validate and mutate
//! (TS `renderer/shared/keybindings.ts`).
//!
//! The TS module keeps the unavailable capabilities in a module global
//! (`setUnavailableCommandCapabilities`); here they are an explicit [`BindingRules`] context.
//! Documents stay JSON objects in JavaScript key order so unknown (future) fields survive
//! byte-for-byte and `JSON.stringify` comparisons match TS.

use std::collections::BTreeSet;

use aiden_json::{Object, Value};

use crate::accelerator::{
    KeyboardPlatform, normalize_accelerator, normalize_accelerator_in, pretty_accelerator_for_platform,
};
use crate::command::{CommandCapability, CommandDefinition, CommandScope, command};
use crate::commands::{COMMAND_IDS, COMMANDS, CommandId};

/// TS `KeybindingValidationError.code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeybindingErrorCode {
    /// `invalid`.
    Invalid,
    /// `reserved`.
    Reserved,
    /// `conflict`.
    Conflict,
    /// `registration`.
    Registration,
    /// `future-version`.
    FutureVersion,
}

/// TS `KeybindingValidationError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct KeybindingValidationError {
    /// Human-readable message (same text as TS).
    pub message: String,
    /// Error code.
    pub code: KeybindingErrorCode,
    /// The command the error is about, when known.
    pub command_id: Option<CommandId>,
}

impl KeybindingValidationError {
    fn new(message: impl Into<String>, code: KeybindingErrorCode, command_id: Option<CommandId>) -> Self {
        Self { message: message.into(), code, command_id }
    }
}

/// TS `LegacyGlobalKeybindings`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyGlobalKeybindings {
    /// `shortcutEnabled`.
    pub shortcut_enabled: Option<bool>,
    /// `shortcutAccelerator`.
    pub shortcut_accelerator: Option<String>,
    /// `dictationEnabled`.
    pub dictation_enabled: Option<bool>,
    /// `dictationAccelerator`.
    pub dictation_accelerator: Option<String>,
    /// `assistant`.
    pub assistant: Option<LegacyAssistantHotkey>,
}

/// TS `LegacyGlobalKeybindings.assistant`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyAssistantHotkey {
    /// `hotkeyEnabled`.
    pub hotkey_enabled: Option<bool>,
    /// `hotkeyAccelerator`.
    pub hotkey_accelerator: Option<String>,
}

/// TS `KeybindingMutation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeybindingMutation {
    /// `{ commandId, binding, replace? }`.
    Bind {
        /// Target command.
        command_id: CommandId,
        /// Requested chord.
        binding: String,
        /// Disable the previous owner instead of refusing.
        replace: bool,
    },
    /// `{ commandId, disabled }`.
    SetDisabled {
        /// Target command.
        command_id: CommandId,
        /// New disabled flag.
        disabled: bool,
    },
    /// `{ commandId, reset: true }`.
    Reset {
        /// Target command.
        command_id: CommandId,
    },
}

impl KeybindingMutation {
    /// The mutation's command.
    #[must_use]
    pub const fn command_id(&self) -> CommandId {
        match self {
            Self::Bind { command_id, .. } | Self::SetDisabled { command_id, .. } | Self::Reset { command_id } => {
                *command_id
            }
        }
    }

    /// `{ commandId, binding }`.
    #[must_use]
    pub fn bind(command_id: CommandId, binding: &str) -> Self {
        Self::Bind { command_id, binding: binding.to_owned(), replace: false }
    }
}

/// A canonical `KeybindingOverridesV1` document: always an object with `version: 1` and a
/// `commands` object, plus any unknown root fields from a newer build.
#[derive(Debug, Clone, PartialEq)]
pub struct KeybindingOverrides {
    doc: Value,
}

impl KeybindingOverrides {
    fn empty() -> Self {
        let mut root = Object::new();
        root.insert("version", Value::from(1));
        root.insert("commands", Value::Object(Object::new()));
        Self { doc: Value::Object(root) }
    }

    /// The whole document as JSON.
    #[must_use]
    pub const fn as_value(&self) -> &Value {
        &self.doc
    }

    /// `document[key]` at the root.
    #[must_use]
    pub fn root_field(&self, key: &str) -> Option<&Value> {
        self.doc.get(key)
    }

    /// `document.commands`.
    #[must_use]
    pub fn commands(&self) -> &Object {
        static EMPTY: std::sync::OnceLock<Object> = std::sync::OnceLock::new();
        self.doc.get("commands").and_then(Value::as_object).unwrap_or_else(|| EMPTY.get_or_init(Object::new))
    }

    /// `document.commands[id]` for any key (known or future).
    #[must_use]
    pub fn command_entry(&self, id: &str) -> Option<&Value> {
        self.commands().get(id)
    }

    fn commands_mut(&mut self) -> &mut Object {
        if !self.doc.get("commands").is_some_and(Value::is_object)
            && let Some(root) = self.doc.as_object_mut()
        {
            root.insert("commands", Value::Object(Object::new()));
        }
        match self.doc.as_object_mut().and_then(|root| root.get_mut("commands")).and_then(Value::as_object_mut) {
            Some(commands) => commands,
            None => unreachable_commands(),
        }
    }
}

#[allow(clippy::panic, reason = "commands_mut inserts the object first, so this cannot happen")]
fn unreachable_commands() -> ! {
    panic!("keybinding document lost its commands object")
}

/// Anything the TS `unknown` keybinding inputs accept.
pub trait KeybindingInput {
    /// The JSON value, or `None` for `undefined`.
    fn input(&self) -> Option<&Value>;
}

/// TS `undefined` as a keybinding input.
#[derive(Debug, Clone, Copy)]
pub struct Undefined;

impl KeybindingInput for Undefined {
    fn input(&self) -> Option<&Value> {
        None
    }
}
impl KeybindingInput for Value {
    fn input(&self) -> Option<&Value> {
        Some(self)
    }
}
impl KeybindingInput for KeybindingOverrides {
    fn input(&self) -> Option<&Value> {
        Some(&self.doc)
    }
}
impl KeybindingInput for Option<&Value> {
    fn input(&self) -> Option<&Value> {
        *self
    }
}
impl<T: KeybindingInput + ?Sized> KeybindingInput for &T {
    fn input(&self) -> Option<&Value> {
        (**self).input()
    }
}

/// Effective chords for all 73 commands, indexed by [`CommandId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveBindings(Vec<Option<String>>);

impl EffectiveBindings {
    /// The effective chord of `id` (`None` is TS `null`).
    #[must_use]
    pub fn get(&self, id: CommandId) -> Option<&str> {
        self.0.get(id as usize).and_then(Option::as_deref)
    }

    /// Replace one chord (for validation of hypothetical maps).
    pub fn set(&mut self, id: CommandId, binding: Option<&str>) {
        if let Some(slot) = self.0.get_mut(id as usize) {
            *slot = binding.map(str::to_owned);
        }
    }

    /// `(id, chord)` pairs in `COMMAND_IDS` order.
    pub fn iter(&self) -> impl Iterator<Item = (CommandId, Option<&str>)> {
        COMMAND_IDS.iter().map(|id| (*id, self.get(*id)))
    }
}

const RESERVED_BINDINGS: [&str; 22] = [
    "Command+A",
    "Command+C",
    "Command+Q",
    "Command+H",
    "Command+Alt+H",
    "Command+Alt+I",
    "Command+M",
    "Command+W",
    "Command+X",
    "Command+V",
    "Command+Shift+V",
    "Command+Alt+Shift+V",
    "Command+Z",
    "Command+Shift+Z",
    "Command+0",
    "Command+=",
    "Command+Shift+=",
    "Command+-",
    "Command+R",
    "Command+Shift+R",
    "Command+Control+F",
    "Command+`",
];

/// Whether a normalized chord is reserved by Aiden or the OS.
#[must_use]
pub fn is_reserved_binding(binding: &str) -> bool {
    RESERVED_BINDINGS.contains(&binding)
}

const FOCUS_AREA_PAIRS: [(CommandId, CommandId); 1] = [(CommandId::DesignCanvasFind, CommandId::ChatFind)];

/// TS `INTRODUCED_DEFAULT_COMMANDS`.
pub const INTRODUCED_DEFAULT_COMMANDS: [CommandId; 21] = [
    CommandId::ChatNewIn,
    CommandId::WorkspaceOpenFolder,
    CommandId::ModelChange,
    CommandId::NavigateBack,
    CommandId::NavigateForward,
    CommandId::ChatStop,
    CommandId::ChatFind,
    CommandId::ComposerAttach,
    CommandId::SubagentsToggleTray,
    CommandId::ShortcutsShow,
    CommandId::WorkspaceSettings,
    CommandId::DesignToggle,
    CommandId::DesignExpand,
    CommandId::QuickChatToggle,
    CommandId::AgentSliderPrevious,
    CommandId::AgentSliderNext,
    CommandId::BotsBubble,
    CommandId::DesignCanvasFind,
    CommandId::ComposerSubmit,
    CommandId::ComposerNewline,
    CommandId::ComposerSubmitAlternate,
];

fn focus_area_pair(left: &CommandDefinition, right: &CommandDefinition) -> bool {
    FOCUS_AREA_PAIRS.iter().any(|(a, b)| (left.id == *a && right.id == *b) || (left.id == *b && right.id == *a))
}

/// TS `commandScopesOverlap`.
#[must_use]
pub fn command_scopes_overlap(left: &CommandDefinition, right: &CommandDefinition) -> bool {
    if left.global || right.global {
        return true;
    }
    if left.native_menu == Some(true) || right.native_menu == Some(true) {
        return true;
    }
    if focus_area_pair(left, right) {
        return false;
    }
    if left.scope == right.scope {
        return true;
    }
    // A message box reads its own keys, so inside it they win over the page's.
    if left.scope == CommandScope::Composer || right.scope == CommandScope::Composer {
        return false;
    }
    let app = if left.scope == CommandScope::App {
        Some((left, right))
    } else if right.scope == CommandScope::App {
        Some((right, left))
    } else {
        None
    };
    if let Some((app_command, other)) = app {
        if other.scope == CommandScope::FileEditor {
            return app_command.allow_in_editable == Some(true);
        }
        return true;
    }
    let chat = if left.scope == CommandScope::Chat {
        Some((left, right))
    } else if right.scope == CommandScope::Chat {
        Some((right, left))
    } else {
        None
    };
    if let Some((chat_command, file_command)) = chat
        && file_command.scope == CommandScope::FileEditor
    {
        return chat_command.allow_in_editable == Some(true);
    }
    false
}

fn record(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

fn future_fields(item: Option<&Object>) -> Object {
    let mut out = Object::new();
    if let Some(item) = item {
        for (key, entry) in item.iter() {
            if key != "binding" && key != "disabled" {
                out.insert(key.clone(), entry.clone());
            }
        }
    }
    out
}

/// TS `normalizeKeybindingOverrides`.
#[must_use]
pub fn normalize_keybinding_overrides(value: impl KeybindingInput) -> KeybindingOverrides {
    let Some(root) = record(value.input()) else { return KeybindingOverrides::empty() };
    let mut result = Object::new();
    for (key, entry) in root.iter() {
        if key != "version" && key != "commands" {
            result.insert(key.clone(), entry.clone());
        }
    }
    result.insert("version", Value::from(1));
    result.insert("commands", Value::Object(Object::new()));
    let mut out = KeybindingOverrides { doc: Value::Object(result) };
    let commands = match (root.get("version"), record(root.get("commands"))) {
        (Some(Value::Number(n)), Some(commands)) if *n == 1.0 => commands,
        _ => return out,
    };
    let target = out.commands_mut();
    for (id, raw) in commands.iter() {
        let Some(known) = CommandId::parse(id) else {
            target.insert(id.clone(), raw.clone());
            continue;
        };
        let Some(item) = raw.as_object() else { continue };
        let binding_null = matches!(item.get("binding"), Some(Value::Null));
        let binding = if binding_null {
            None
        } else {
            item.get("binding")
                .and_then(Value::as_str)
                .and_then(|binding| normalize_accelerator_in(command(known).scope, binding))
        };
        let disabled = matches!(item.get("disabled"), Some(Value::Bool(true)));
        let mut entry = future_fields(Some(item));
        if binding.is_some() || binding_null || disabled || !entry.is_empty() {
            if binding.is_some() || binding_null {
                entry.insert("binding", Value::from(binding));
            }
            if disabled {
                entry.insert("disabled", Value::Bool(true));
            }
            target.insert(id.clone(), Value::Object(entry));
        }
    }
    out
}

/// TS `hasCanonicalKeybindings`.
#[must_use]
pub fn has_canonical_keybindings(value: impl KeybindingInput) -> bool {
    let Some(root) = record(value.input()) else { return false };
    matches!(root.get("version"), Some(Value::Number(n)) if *n == 1.0) && record(root.get("commands")).is_some()
}

/// TS `hasFutureKeybindings`: a document from a newer Aiden stays owned by that version.
#[must_use]
pub fn has_future_keybindings(value: impl KeybindingInput) -> bool {
    let Some(root) = record(value.input()) else { return false };
    matches!(root.get("version"), Some(Value::Number(n)) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && *n > 1.0)
}

/// TS `shouldPersistCanonicalKeybindings`.
#[must_use]
pub fn should_persist_canonical_keybindings(stored: impl KeybindingInput, canonical: &KeybindingOverrides) -> bool {
    if has_future_keybindings(&stored) {
        return false;
    }
    !has_canonical_keybindings(&stored)
        || aiden_json::to_string(normalize_keybinding_overrides(&stored).as_value())
            != aiden_json::to_string(canonical.as_value())
}

fn legacy_binding(command_id: CommandId, legacy: Option<&LegacyGlobalKeybindings>) -> Option<Object> {
    let legacy = legacy?;
    let build = |accelerator: Option<&str>, disabled: bool| {
        let mut out = Object::new();
        if let Some(binding) = accelerator.and_then(normalize_accelerator) {
            out.insert("binding", Value::from(binding));
        }
        if disabled {
            out.insert("disabled", Value::Bool(true));
        }
        out
    };
    match command_id {
        CommandId::ComposerFocus => {
            Some(build(legacy.shortcut_accelerator.as_deref(), legacy.shortcut_enabled == Some(false)))
        }
        CommandId::DictationToggle => {
            Some(build(legacy.dictation_accelerator.as_deref(), legacy.dictation_enabled != Some(true)))
        }
        CommandId::AssistantOpen => {
            let assistant = legacy.assistant.as_ref();
            Some(build(
                assistant.and_then(|a| a.hotkey_accelerator.as_deref()),
                assistant.and_then(|a| a.hotkey_enabled) == Some(false),
            ))
        }
        _ => None,
    }
}

fn truthy_disabled(entry: &Object) -> bool {
    match entry.get("disabled") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) | None => false,
        Some(Value::Number(n)) => *n != 0.0 && !n.is_nan(),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Binding resolution context: which capabilities this process lacks, and the keyboard platform
/// used in messages. Replaces TS `setUnavailableCommandCapabilities` and `detectedKeyboardPlatform`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindingRules {
    unavailable: BTreeSet<CommandCapability>,
    platform: KeyboardPlatform,
}

impl BindingRules {
    /// Every capability available, darwin labels (the TS defaults).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// TS `setUnavailableCommandCapabilities(capabilities)`.
    #[must_use]
    pub fn with_unavailable(mut self, capabilities: impl IntoIterator<Item = CommandCapability>) -> Self {
        self.unavailable = capabilities.into_iter().collect();
        self
    }

    /// The keyboard platform used to label chords in messages.
    #[must_use]
    pub const fn with_platform(mut self, platform: KeyboardPlatform) -> Self {
        self.platform = platform;
        self
    }

    /// Whether `id` needs a capability this process lacks.
    #[must_use]
    pub fn command_unavailable(&self, id: CommandId) -> bool {
        command(id).requires_capability.is_some_and(|capability| self.unavailable.contains(&capability))
    }

    /// The catalog default that applies (`defaultEnabled: false` and unavailable commands have none).
    #[must_use]
    pub fn default_binding(&self, id: CommandId) -> Option<&'static str> {
        if self.command_unavailable(id) {
            return None;
        }
        let definition = command(id);
        if definition.default_enabled == Some(false) { None } else { definition.default_binding }
    }

    fn effective_from_normalized(
        &self,
        id: CommandId,
        overrides: Option<&KeybindingOverrides>,
        legacy: Option<&LegacyGlobalKeybindings>,
    ) -> Option<String> {
        if self.command_unavailable(id) {
            return None;
        }
        let legacy_entry;
        let entry: Option<&Object> = match overrides {
            Some(doc) => doc.command_entry(id.as_str()).and_then(Value::as_object),
            None => {
                legacy_entry = legacy_binding(id, legacy);
                legacy_entry.as_ref()
            }
        };
        if let Some(entry) = entry {
            if truthy_disabled(entry) {
                return None;
            }
            if entry.contains_key("binding") {
                return entry.get("binding").and_then(Value::as_str).map(str::to_owned);
            }
            return command(id).default_binding.map(str::to_owned);
        }
        self.default_binding(id).map(str::to_owned)
    }

    /// TS `effectiveBinding`.
    #[must_use]
    pub fn effective_binding(
        &self,
        id: CommandId,
        overrides: impl KeybindingInput,
        legacy: Option<&LegacyGlobalKeybindings>,
    ) -> Option<String> {
        let normalized = has_canonical_keybindings(&overrides).then(|| normalize_keybinding_overrides(&overrides));
        self.effective_from_normalized(id, normalized.as_ref(), legacy)
    }

    /// TS `effectiveBindings`.
    #[must_use]
    pub fn effective_bindings(
        &self,
        overrides: impl KeybindingInput,
        legacy: Option<&LegacyGlobalKeybindings>,
    ) -> EffectiveBindings {
        let normalized = has_canonical_keybindings(&overrides).then(|| normalize_keybinding_overrides(&overrides));
        self.bindings_of(normalized.as_ref(), legacy)
    }

    fn bindings_of(
        &self,
        normalized: Option<&KeybindingOverrides>,
        legacy: Option<&LegacyGlobalKeybindings>,
    ) -> EffectiveBindings {
        EffectiveBindings(
            COMMAND_IDS.iter().map(|id| self.effective_from_normalized(*id, normalized, legacy)).collect(),
        )
    }

    /// TS `validateEffectiveBindings`.
    ///
    /// # Errors
    /// The first invalid, reserved or conflicting chord, in `COMMAND_IDS` order.
    pub fn validate_effective_bindings(&self, bindings: &EffectiveBindings) -> Result<(), KeybindingValidationError> {
        let mut owners: Vec<(String, Vec<CommandId>)> = Vec::new();
        for id in COMMAND_IDS {
            let Some(binding) = bindings.get(id).filter(|binding| !binding.is_empty()) else { continue };
            let Some(normalized) = normalize_accelerator_in(command(id).scope, binding) else {
                return Err(KeybindingValidationError::new(
                    format!("“{binding}” is not a valid shortcut."),
                    KeybindingErrorCode::Invalid,
                    Some(id),
                ));
            };
            let pretty = pretty_accelerator_for_platform(Some(&normalized), self.platform);
            if is_reserved_binding(&normalized) {
                return Err(KeybindingValidationError::new(
                    format!("{pretty} is reserved by Aiden or the operating system."),
                    KeybindingErrorCode::Reserved,
                    Some(id),
                ));
            }
            let slot = owners.iter().position(|(chord, _)| *chord == normalized);
            if let Some(index) = slot {
                if let Some(existing) =
                    owners[index].1.iter().find(|existing| command_scopes_overlap(command(id), command(**existing)))
                {
                    return Err(KeybindingValidationError::new(
                        format!("{pretty} is already used by {}.", command(*existing).title),
                        KeybindingErrorCode::Conflict,
                        Some(id),
                    ));
                }
                owners[index].1.push(id);
            } else {
                owners.push((normalized, vec![id]));
            }
        }
        Ok(())
    }

    /// TS `migrateLegacyKeybindings`.
    ///
    /// # Errors
    /// When the migrated map still fails validation (or repair cannot settle).
    pub fn migrate_legacy_keybindings(
        &self,
        current: impl KeybindingInput,
        legacy: Option<&LegacyGlobalKeybindings>,
    ) -> Result<KeybindingOverrides, KeybindingValidationError> {
        if has_canonical_keybindings(&current) {
            return self.repair_keybinding_overrides(&current);
        }
        let mut next = normalize_keybinding_overrides(&current);
        let mut claimed: Vec<String> = Vec::new();
        let introduced = |id: CommandId| INTRODUCED_DEFAULT_COMMANDS.contains(&id);
        let global_commands: Vec<&CommandDefinition> = COMMANDS
            .iter()
            .filter(|item| item.global && !introduced(item.id))
            .chain(COMMANDS.iter().filter(|item| item.global && introduced(item.id)))
            .collect();
        for definition in global_commands {
            let mut binding = self.effective_from_normalized(definition.id, None, legacy);
            if let Some(chord) = binding.as_deref()
                && (is_reserved_binding(chord) || claimed.iter().any(|c| c == chord))
            {
                let fallback = self.default_binding(definition.id);
                binding = fallback
                    .filter(|fallback| !is_reserved_binding(fallback) && !claimed.iter().any(|c| c == fallback))
                    .map(str::to_owned);
            }
            let mut entry = Object::new();
            match binding {
                Some(chord) => {
                    entry.insert("binding", Value::from(chord.clone()));
                    entry.insert("disabled", Value::Bool(false));
                    claimed.push(chord);
                }
                None => {
                    entry.insert("disabled", Value::Bool(true));
                }
            }
            next.commands_mut().insert(definition.id.as_str(), Value::Object(entry));
        }
        for definition in COMMANDS.iter().filter(|item| !item.global) {
            if let Some(binding) = self.default_binding(definition.id)
                && claimed.iter().any(|c| c == binding)
            {
                next.commands_mut().insert(definition.id.as_str(), disabled_entry());
            }
        }
        self.validate_effective_bindings(&self.bindings_of(Some(&next), None))?;
        Ok(next)
    }

    fn yield_introduced_defaults(&self, next: &mut KeybindingOverrides) {
        for introduced in INTRODUCED_DEFAULT_COMMANDS {
            let Some(binding) = self.default_binding(introduced) else { continue };
            if next.command_entry(introduced.as_str()).is_some() {
                continue;
            }
            let claimed = COMMAND_IDS.iter().any(|id| {
                *id != introduced
                    && next.command_entry(id.as_str()).and_then(Value::as_object).is_some_and(|entry| {
                        !truthy_disabled(entry)
                            && entry.get("binding").and_then(Value::as_str) == Some(binding)
                            && command_scopes_overlap(command(introduced), command(*id))
                    })
            });
            if claimed {
                next.commands_mut().insert(introduced.as_str(), disabled_entry());
            }
        }
    }

    fn reset_or_disable(&self, next: &mut KeybindingOverrides, id: CommandId, binding: &str) {
        if Some(binding) != self.default_binding(id) {
            let future = future_fields(next.command_entry(id.as_str()).and_then(Value::as_object));
            if future.is_empty() {
                next.commands_mut().remove(id.as_str());
            } else {
                next.commands_mut().insert(id.as_str(), Value::Object(future));
            }
        } else {
            let mut previous = next.command_entry(id.as_str()).and_then(Value::as_object).cloned().unwrap_or_default();
            previous.insert("disabled", Value::Bool(true));
            next.commands_mut().insert(id.as_str(), Value::Object(previous));
        }
    }

    /// TS `repairKeybindingOverrides`: defaults and globals win; a conflicting custom local
    /// binding resets to its default, a conflicting default local command is disabled.
    ///
    /// # Errors
    /// `conflict` when repair does not settle within `2 × 73` passes.
    pub fn repair_keybinding_overrides(
        &self,
        value: impl KeybindingInput,
    ) -> Result<KeybindingOverrides, KeybindingValidationError> {
        let mut next = normalize_keybinding_overrides(value);
        self.yield_introduced_defaults(&mut next);
        for _pass in 0..COMMAND_IDS.len() * 2 {
            let bindings = self.bindings_of(Some(&next), None);
            if let Some((id, chord)) = bindings.iter().find(|(_, binding)| binding.is_some_and(is_reserved_binding)) {
                let chord = chord.unwrap_or_default().to_owned();
                self.reset_or_disable(&mut next, id, &chord);
                continue;
            }
            let mut conflict: Option<(CommandId, CommandId)> = None;
            'outer: for (left_index, left_id) in COMMAND_IDS.iter().enumerate() {
                let Some(left_binding) = bindings.get(*left_id).filter(|b| !b.is_empty()) else { continue };
                for right_id in &COMMAND_IDS[left_index + 1..] {
                    if bindings.get(*right_id) == Some(left_binding)
                        && command_scopes_overlap(command(*left_id), command(*right_id))
                    {
                        conflict = Some((*left_id, *right_id));
                        break 'outer;
                    }
                }
            }
            let Some((left_id, right_id)) = conflict else {
                self.validate_effective_bindings(&bindings)?;
                return Ok(next);
            };
            let left_binding = bindings.get(left_id).unwrap_or_default();
            let right_binding = bindings.get(right_id).unwrap_or_default();
            let left_global = command(left_id).global;
            let right_global = command(right_id).global;
            let left_custom = Some(left_binding) != self.default_binding(left_id);
            let right_custom = Some(right_binding) != self.default_binding(right_id);
            let loser = if left_global != right_global {
                if left_global { right_id } else { left_id }
            } else if left_custom != right_custom {
                if left_custom { left_id } else { right_id }
            } else {
                right_id
            };
            let chord = bindings.get(loser).unwrap_or_default().to_owned();
            self.reset_or_disable(&mut next, loser, &chord);
        }
        Err(KeybindingValidationError::new(
            "Saved shortcuts could not be repaired safely.",
            KeybindingErrorCode::Conflict,
            None,
        ))
    }

    /// TS `applyKeybindingMutation`.
    ///
    /// # Errors
    /// `future-version` for a newer document, `invalid` for an unusable chord, and any
    /// validation error of the resulting map (the input is never changed).
    pub fn apply_keybinding_mutation(
        &self,
        current: impl KeybindingInput,
        mutation: &KeybindingMutation,
        legacy: Option<&LegacyGlobalKeybindings>,
    ) -> Result<KeybindingOverrides, KeybindingValidationError> {
        let command_id = mutation.command_id();
        if has_future_keybindings(&current) {
            return Err(KeybindingValidationError::new(
                "This shortcut document was created by a newer Aiden version and cannot be edited safely.",
                KeybindingErrorCode::FutureVersion,
                Some(command_id),
            ));
        }
        let mut next = self.migrate_legacy_keybindings(&current, legacy)?;
        match mutation {
            KeybindingMutation::Reset { .. } => {
                let future = future_fields(next.command_entry(command_id.as_str()).and_then(Value::as_object));
                if future.is_empty() {
                    next.commands_mut().remove(command_id.as_str());
                } else {
                    next.commands_mut().insert(command_id.as_str(), Value::Object(future));
                }
            }
            KeybindingMutation::Bind { binding, replace, .. } => {
                let scope = command(command_id).scope;
                let Some(binding) = normalize_accelerator_in(scope, binding) else {
                    return Err(KeybindingValidationError::new(
                        if scope.allows_bare_return() {
                            "Use Return, or at least one modifier and one letter, number, function key, arrow, Return, or Space."
                        } else {
                            "Use at least one modifier and one letter, number, function key, arrow, Return, or Space."
                        },
                        KeybindingErrorCode::Invalid,
                        Some(command_id),
                    ));
                };
                if *replace {
                    for id in COMMAND_IDS {
                        if id != command_id
                            && self.effective_from_normalized(id, Some(&next), None).as_deref()
                                == Some(binding.as_str())
                            && command_scopes_overlap(command(command_id), command(id))
                        {
                            let mut previous =
                                next.command_entry(id.as_str()).and_then(Value::as_object).cloned().unwrap_or_default();
                            previous.insert("disabled", Value::Bool(true));
                            next.commands_mut().insert(id.as_str(), Value::Object(previous));
                        }
                    }
                }
                let mut entry =
                    next.command_entry(command_id.as_str()).and_then(Value::as_object).cloned().unwrap_or_default();
                entry.insert("binding", Value::from(binding));
                entry.insert("disabled", Value::Bool(false));
                next.commands_mut().insert(command_id.as_str(), Value::Object(entry));
            }
            KeybindingMutation::SetDisabled { disabled, .. } => {
                let mut entry =
                    next.command_entry(command_id.as_str()).and_then(Value::as_object).cloned().unwrap_or_default();
                let binding_missing = matches!(entry.get("binding"), None | Some(Value::Null));
                if !*disabled
                    && binding_missing
                    && let Some(default) = command(command_id).default_binding
                {
                    entry.insert("binding", Value::from(default));
                }
                entry.insert("disabled", Value::Bool(*disabled));
                next.commands_mut().insert(command_id.as_str(), Value::Object(entry));
            }
        }
        self.validate_effective_bindings(&self.bindings_of(Some(&next), None))?;
        Ok(next)
    }
}

fn disabled_entry() -> Value {
    let mut entry = Object::new();
    entry.insert("disabled", Value::Bool(true));
    Value::Object(entry)
}

/// [`BindingRules::effective_binding`] with every capability available.
#[must_use]
pub fn effective_binding(
    id: CommandId,
    overrides: impl KeybindingInput,
    legacy: Option<&LegacyGlobalKeybindings>,
) -> Option<String> {
    BindingRules::default().effective_binding(id, overrides, legacy)
}

/// [`BindingRules::effective_bindings`] with every capability available.
#[must_use]
pub fn effective_bindings(
    overrides: impl KeybindingInput,
    legacy: Option<&LegacyGlobalKeybindings>,
) -> EffectiveBindings {
    BindingRules::default().effective_bindings(overrides, legacy)
}

/// [`BindingRules::validate_effective_bindings`] with default rules.
///
/// # Errors
/// See [`BindingRules::validate_effective_bindings`].
pub fn validate_effective_bindings(bindings: &EffectiveBindings) -> Result<(), KeybindingValidationError> {
    BindingRules::default().validate_effective_bindings(bindings)
}

/// [`BindingRules::migrate_legacy_keybindings`] with default rules.
///
/// # Errors
/// See [`BindingRules::migrate_legacy_keybindings`].
pub fn migrate_legacy_keybindings(
    current: impl KeybindingInput,
    legacy: Option<&LegacyGlobalKeybindings>,
) -> Result<KeybindingOverrides, KeybindingValidationError> {
    BindingRules::default().migrate_legacy_keybindings(current, legacy)
}

/// [`BindingRules::repair_keybinding_overrides`] with default rules.
///
/// # Errors
/// See [`BindingRules::repair_keybinding_overrides`].
pub fn repair_keybinding_overrides(
    value: impl KeybindingInput,
) -> Result<KeybindingOverrides, KeybindingValidationError> {
    BindingRules::default().repair_keybinding_overrides(value)
}

/// [`BindingRules::apply_keybinding_mutation`] with default rules.
///
/// # Errors
/// See [`BindingRules::apply_keybinding_mutation`].
pub fn apply_keybinding_mutation(
    current: impl KeybindingInput,
    mutation: &KeybindingMutation,
    legacy: Option<&LegacyGlobalKeybindings>,
) -> Result<KeybindingOverrides, KeybindingValidationError> {
    BindingRules::default().apply_keybinding_mutation(current, mutation, legacy)
}
