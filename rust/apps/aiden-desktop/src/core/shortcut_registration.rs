//! Port of `main/services/shortcut-registration-core.ts`: the pure diff that replaces only the
//! global shortcut registrations that changed, rolling back on a failed claim. v0.1 registers no
//! global shortcut (the M2 Quick Chat and assistant shortcuts are hidden, D10), so the desktop
//! app runs this diff with an empty desired list; the rules ship and are tested now.

use std::collections::BTreeMap;

use aiden_keymap::CommandId;

/// `ShortcutRegistrationPort`.
pub trait ShortcutRegistrationPort<H> {
    fn register(&mut self, accelerator: &str, handler: &H) -> bool;
    fn unregister(&mut self, accelerator: &str);
}

/// `DesiredGlobalShortcut`.
#[derive(Debug, Clone, PartialEq)]
pub struct DesiredGlobalShortcut<H> {
    pub command_id: CommandId,
    pub accelerator: Option<String>,
    pub handler: H,
}

/// `RegisteredGlobalShortcut`.
#[derive(Debug, Clone, PartialEq)]
pub struct RegisteredGlobalShortcut<H> {
    pub command_id: CommandId,
    pub accelerator: String,
    pub handler: H,
}

/// `ShortcutReconcileResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct ShortcutReconcileResult<H> {
    pub ok: bool,
    pub registered: BTreeMap<CommandId, RegisteredGlobalShortcut<H>>,
    pub failed_command_id: Option<CommandId>,
    pub failed_accelerator: Option<String>,
    pub rollback_failed: Option<bool>,
}

/// `reconcileGlobalShortcuts`.
pub fn reconcile_global_shortcuts<H: Clone>(
    port: &mut dyn ShortcutRegistrationPort<H>,
    current: &BTreeMap<CommandId, RegisteredGlobalShortcut<H>>,
    desired: &[DesiredGlobalShortcut<H>],
) -> ShortcutReconcileResult<H> {
    let mut changed: Vec<CommandId> = Vec::new();
    for item in desired {
        if current.get(&item.command_id).map(|r| Some(r.accelerator.as_str())) != Some(item.accelerator.as_deref())
            && !changed.contains(&item.command_id)
        {
            changed.push(item.command_id);
        }
    }
    for id in current.keys() {
        if !desired.iter().any(|d| d.command_id == *id) && !changed.contains(id) {
            changed.push(*id);
        }
    }
    let done = |ok, registered| ShortcutReconcileResult {
        ok,
        registered,
        failed_command_id: None,
        failed_accelerator: None,
        rollback_failed: None,
    };
    if changed.is_empty() {
        return done(true, current.clone());
    }
    let mut next = current.clone();
    let mut released: Vec<RegisteredGlobalShortcut<H>> = Vec::new();
    for id in &changed {
        let Some(existing) = current.get(id) else { continue };
        port.unregister(&existing.accelerator);
        released.push(existing.clone());
        next.remove(id);
    }
    let mut newly: Vec<RegisteredGlobalShortcut<H>> = Vec::new();
    for item in desired {
        let Some(accelerator) = item.accelerator.as_deref().filter(|a| !a.is_empty()) else { continue };
        if !changed.contains(&item.command_id) {
            continue;
        }
        if port.register(accelerator, &item.handler) {
            let registered = RegisteredGlobalShortcut {
                command_id: item.command_id,
                accelerator: accelerator.to_owned(),
                handler: item.handler.clone(),
            };
            newly.push(registered.clone());
            next.insert(item.command_id, registered);
            continue;
        }
        for registered in &newly {
            port.unregister(&registered.accelerator);
            next.remove(&registered.command_id);
        }
        let mut rollback_failed = false;
        for previous in &released {
            if port.register(&previous.accelerator, &previous.handler) {
                next.insert(previous.command_id, previous.clone());
            } else {
                rollback_failed = true;
            }
        }
        return ShortcutReconcileResult {
            ok: false,
            registered: next,
            failed_command_id: Some(item.command_id),
            failed_accelerator: Some(accelerator.to_owned()),
            rollback_failed: Some(rollback_failed),
        };
    }
    done(true, next)
}

/// `excludePortalDictationShortcut`.
pub fn exclude_portal_dictation_shortcut<H: Clone>(
    desired: &[DesiredGlobalShortcut<H>],
    portal_active: bool,
) -> Vec<DesiredGlobalShortcut<H>> {
    desired
        .iter()
        .map(|s| {
            if portal_active && s.command_id == CommandId::DictationToggle {
                DesiredGlobalShortcut { accelerator: None, ..s.clone() }
            } else {
                s.clone()
            }
        })
        .collect()
}

/// `canBindPortalDictationShortcut`.
pub fn can_bind_portal_dictation_shortcut(
    global_shortcuts_enabled: bool,
    dictation_binding: Option<&str>,
    recording_suspended: bool,
) -> bool {
    global_shortcuts_enabled && dictation_binding.is_some_and(|b| !b.is_empty()) && !recording_suspended
}
