//! The command system's key bridge (TS `renderer/lib/command-system.tsx`): a key press resolves
//! against the effective bindings in the focus's scope, runs its command from the kernel
//! [`CommandRegistry`] when one is registered and allowed, and otherwise falls through to area
//! navigation (F6). A focus-area command with nothing registered (Find a frame outside a
//! presenting canvas) gives its key to the command it shares it with.

use aiden_core::Platform;
use aiden_kernel::CommandRegistry;
use aiden_kernel::rune_input::from_tx;
use aiden_keymap::accelerator::KeyboardPlatform;
use aiden_keymap::command::command;
use aiden_keymap::dispatch::{
    CommandExecutionContext, DispatchFlags, command_execution_allowed, resolve_command_for_key_event,
};
use aiden_keymap::{CommandId, EffectiveBindings};
use rune::{KeyEvent, Tx};

/// What the dispatcher knows about the window and the focused element when a key arrives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyScope {
    /// The resolver's flags (editable target, design canvas scope, recorder, composing, …).
    pub flags: DispatchFlags,
    /// Which dialogs are open, for `commandExecutionAllowed`.
    pub execution: CommandExecutionContext,
}

/// The command `ev` runs in `scope`, if any: resolved against `bindings`, re-resolved outside the
/// design canvas when the canvas command has no handler.
pub fn resolve_key<S>(
    registry: &CommandRegistry<S>,
    bindings: &EffectiveBindings,
    ev: &KeyEvent,
    scope: KeyScope,
    platform: Platform,
    tx: &Tx,
) -> Option<CommandId> {
    let dom = from_tx(ev, tx, platform);
    let keyboard = KeyboardPlatform::from_host(platform);
    let mut flags = scope.flags;
    flags.repeat = dom.repeat;
    let mut id = resolve_command_for_key_event(&dom.event, bindings, &flags, keyboard)?;
    if command(id).focus_area.is_some() && !registry.is_available(id) {
        flags.design_canvas = false;
        id = resolve_command_for_key_event(&dom.event, bindings, &flags, keyboard)?;
    }
    Some(id)
}

/// TS `CommandSystemProvider`'s capture-phase key handler, minus area navigation: runs the
/// saved command `ev` resolves to. True when the key was taken (a runnable command matched,
/// even if `commandExecutionAllowed` then refused it, as the web prevents the default).
pub fn dispatch_key<S>(
    registry: &CommandRegistry<S>,
    bindings: &EffectiveBindings,
    ev: &KeyEvent,
    scope: KeyScope,
    platform: Platform,
    state: &mut S,
    tx: &mut Tx,
) -> bool {
    let Some(id) = resolve_key(registry, bindings, ev, scope, platform, tx) else { return false };
    if !registry.is_available(id) {
        return false;
    }
    if command_execution_allowed(id, &scope.execution) {
        registry.dispatch(id, state, tx);
    }
    true
}
