//! port-of: main/services/shortcut-registration-core.test.ts

use std::collections::{BTreeMap, BTreeSet};

use aiden_desktop::core::shortcut_registration::{
    DesiredGlobalShortcut, RegisteredGlobalShortcut, ShortcutRegistrationPort, can_bind_portal_dictation_shortcut,
    exclude_portal_dictation_shortcut, reconcile_global_shortcuts,
};
use aiden_keymap::CommandId;

#[derive(Default)]
struct FakePort {
    active: BTreeSet<String>,
    blocked: BTreeSet<String>,
}

impl ShortcutRegistrationPort<()> for FakePort {
    fn register(&mut self, accelerator: &str, _handler: &()) -> bool {
        if self.blocked.contains(accelerator) || self.active.contains(accelerator) {
            return false;
        }
        self.active.insert(accelerator.to_owned());
        true
    }
    fn unregister(&mut self, accelerator: &str) {
        self.active.remove(accelerator);
    }
}

fn port(active: &[&str], blocked: &[&str]) -> FakePort {
    FakePort {
        active: active.iter().map(|s| (*s).to_owned()).collect(),
        blocked: blocked.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn registered(id: CommandId, accelerator: &str) -> RegisteredGlobalShortcut<()> {
    RegisteredGlobalShortcut { command_id: id, accelerator: accelerator.to_owned(), handler: () }
}

fn desired(id: CommandId, accelerator: Option<&str>) -> DesiredGlobalShortcut<()> {
    DesiredGlobalShortcut { command_id: id, accelerator: accelerator.map(str::to_owned), handler: () }
}

fn current(items: &[(CommandId, &str)]) -> BTreeMap<CommandId, RegisteredGlobalShortcut<()>> {
    items.iter().map(|(id, a)| (*id, registered(*id, a))).collect()
}

fn active(port: &FakePort) -> Vec<&str> {
    port.active.iter().map(String::as_str).collect()
}

/// ts: changes only the affected registration
#[test]
fn changes_only_the_affected_registration() {
    let mut port = port(&["Command+Alt+Space", "Command+Alt+A"], &[]);
    let current =
        current(&[(CommandId::ComposerFocus, "Command+Alt+Space"), (CommandId::AssistantOpen, "Command+Alt+A")]);
    let result = reconcile_global_shortcuts(
        &mut port,
        &current,
        &[
            desired(CommandId::ComposerFocus, Some("Command+Shift+Space")),
            desired(CommandId::AssistantOpen, Some("Command+Alt+A")),
        ],
    );
    assert!(result.ok);
    assert_eq!(active(&port), vec!["Command+Alt+A", "Command+Shift+Space"]);
}

/// ts: failed registration rolls back every released shortcut
#[test]
fn failed_registration_rolls_back_every_released_shortcut() {
    let mut port = port(&["Command+Alt+Space"], &["Command+Shift+Space"]);
    let current = current(&[(CommandId::ComposerFocus, "Command+Alt+Space")]);
    let result = reconcile_global_shortcuts(
        &mut port,
        &current,
        &[desired(CommandId::ComposerFocus, Some("Command+Shift+Space"))],
    );
    assert!(!result.ok);
    assert_eq!(active(&port), vec!["Command+Alt+Space"]);
    assert_eq!(
        result.registered.get(&CommandId::ComposerFocus).map(|r| r.accelerator.as_str()),
        Some("Command+Alt+Space")
    );
}

/// ts: supports atomic swaps by releasing both old accelerators first
#[test]
fn supports_atomic_swaps_by_releasing_both_old_accelerators_first() {
    let mut port = port(&["Command+Alt+Space", "Command+Alt+A"], &[]);
    let current =
        current(&[(CommandId::ComposerFocus, "Command+Alt+Space"), (CommandId::AssistantOpen, "Command+Alt+A")]);
    let result = reconcile_global_shortcuts(
        &mut port,
        &current,
        &[
            desired(CommandId::ComposerFocus, Some("Command+Alt+A")),
            desired(CommandId::AssistantOpen, Some("Command+Alt+Space")),
        ],
    );
    assert!(result.ok);
    assert_eq!(active(&port), vec!["Command+Alt+A", "Command+Alt+Space"]);
}

/// ts: recorder suspension releases every owned shortcut and restores them afterward
#[test]
fn recorder_suspension_releases_every_owned_shortcut_and_restores_them_afterward() {
    let mut port = port(&["Command+Alt+Space", "Command+Alt+A"], &[]);
    let current =
        current(&[(CommandId::ComposerFocus, "Command+Alt+Space"), (CommandId::AssistantOpen, "Command+Alt+A")]);
    let suspended = reconcile_global_shortcuts(
        &mut port,
        &current,
        &[desired(CommandId::ComposerFocus, None), desired(CommandId::AssistantOpen, None)],
    );
    assert!(suspended.ok);
    assert!(port.active.is_empty());
    let restored = reconcile_global_shortcuts(
        &mut port,
        &suspended.registered,
        &[
            desired(CommandId::ComposerFocus, Some("Command+Alt+Space")),
            desired(CommandId::AssistantOpen, Some("Command+Alt+A")),
        ],
    );
    assert!(restored.ok);
    assert_eq!(active(&port), vec!["Command+Alt+A", "Command+Alt+Space"]);
}

/// ts: an unrelated settings reconciliation preserves exclusive portal dictation ownership
#[test]
fn an_unrelated_settings_reconciliation_preserves_exclusive_portal_dictation_ownership() {
    let mut port = port(&["Command+Alt+Space"], &[]);
    let current = current(&[(CommandId::ComposerFocus, "Command+Alt+Space")]);
    let wanted = [
        desired(CommandId::ComposerFocus, Some("Command+Alt+Space")),
        desired(CommandId::DictationToggle, Some("Command+Shift+D")),
        desired(CommandId::AssistantOpen, Some("Command+Alt+A")),
    ];
    let portal_owned =
        reconcile_global_shortcuts(&mut port, &current, &exclude_portal_dictation_shortcut(&wanted, true));
    assert!(portal_owned.ok);
    assert!(!portal_owned.registered.contains_key(&CommandId::DictationToggle));
    assert_eq!(active(&port), vec!["Command+Alt+A", "Command+Alt+Space"]);
    let fallback = reconcile_global_shortcuts(
        &mut port,
        &portal_owned.registered,
        &exclude_portal_dictation_shortcut(&wanted, false),
    );
    assert!(fallback.ok);
    assert!(port.active.contains("Command+Shift+D"));
}

/// ts: portal setup cannot bypass disabled runtime policy, disabled binding, or chord recording
#[test]
fn portal_setup_cannot_bypass_disabled_runtime_policy_disabled_binding_or_chord_recording() {
    assert!(!can_bind_portal_dictation_shortcut(false, Some("Command+Shift+D"), false));
    assert!(!can_bind_portal_dictation_shortcut(true, None, false));
    assert!(!can_bind_portal_dictation_shortcut(true, Some(""), false));
    assert!(!can_bind_portal_dictation_shortcut(true, Some("Command+Shift+D"), true));
    assert!(can_bind_portal_dictation_shortcut(true, Some("Command+Shift+D"), false));
}
