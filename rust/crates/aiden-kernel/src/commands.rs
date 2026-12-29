//! The command registry: the handlers behind `aiden-keymap`'s command ids. Titles, bindings,
//! scopes and palette visibility stay in the keymap catalog; features only say what a command
//! does and when it is enabled. A [`CommandSurface`] keeps commands with no v0.1 surface out of
//! dispatch and the palette.

use std::collections::BTreeMap;
use std::fmt;

use aiden_keymap::{CommandDefinition, CommandId, CommandSurface};

use crate::KernelError;

/// A command's behaviour for host state `S`.
pub struct CommandHandler<S> {
    /// The keymap id.
    pub id: CommandId,
    /// Whether it can run now (greys the palette row and menu item).
    pub enabled: fn(&S) -> bool,
    /// Run it.
    pub run: fn(&mut S, &mut rune::Tx),
}

impl<S> Clone for CommandHandler<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for CommandHandler<S> {}

impl<S> fmt::Debug for CommandHandler<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandHandler").field("id", &self.id).finish_non_exhaustive()
    }
}

impl<S> CommandHandler<S> {
    /// An always-enabled handler.
    pub const fn new(id: CommandId, run: fn(&mut S, &mut rune::Tx)) -> Self {
        Self { id, enabled: |_| true, run }
    }

    /// With an enabled predicate.
    #[must_use]
    pub const fn enabled_when(mut self, enabled: fn(&S) -> bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// A palette row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteEntry {
    /// The command.
    pub id: CommandId,
    /// Its catalog definition (title, category, binding).
    pub definition: &'static CommandDefinition,
    /// Whether it can run now.
    pub enabled: bool,
}

/// Handlers by command id, filtered by a surface.
pub struct CommandRegistry<S> {
    handlers: BTreeMap<CommandId, CommandHandler<S>>,
    surface: CommandSurface,
}

impl<S> fmt::Debug for CommandRegistry<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandRegistry")
            .field("handlers", &self.handlers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl<S> Default for CommandRegistry<S> {
    fn default() -> Self {
        Self::new(CommandSurface::v0_1())
    }
}

impl<S> CommandRegistry<S> {
    /// An empty registry over `surface`.
    #[must_use]
    pub fn new(surface: CommandSurface) -> Self {
        Self { handlers: BTreeMap::new(), surface }
    }

    /// Register a handler.
    ///
    /// # Errors
    /// [`KernelError::DuplicateCommand`] for a second handler of the same id.
    pub fn register(&mut self, handler: CommandHandler<S>) -> Result<(), KernelError> {
        if self.handlers.contains_key(&handler.id) {
            return Err(KernelError::DuplicateCommand(handler.id));
        }
        self.handlers.insert(handler.id, handler);
        Ok(())
    }

    /// Whether `id` has a handler and a surface in this build.
    #[must_use]
    pub fn is_available(&self, id: CommandId) -> bool {
        self.surface.has(id) && self.handlers.contains_key(&id)
    }

    /// The available ids (for `aiden_keymap::palette_commands` and menu filtering).
    #[must_use]
    pub fn available(&self) -> Vec<CommandId> {
        self.handlers.keys().copied().filter(|id| self.surface.has(*id)).collect()
    }

    /// Whether `id` would run now. A global command too: the palette runs it in the window, though
    /// its key is the system's.
    #[must_use]
    pub fn can_run(&self, id: CommandId, state: &S) -> bool {
        self.surface.has(id) && self.handlers.get(&id).is_some_and(|h| (h.enabled)(state))
    }

    /// The handler for `id` when it would run now ([`Self::can_run`]). Handlers are `Copy`, so a
    /// state that holds this registry can take one out and run it on itself.
    #[must_use]
    pub fn runnable(&self, id: CommandId, state: &S) -> Option<CommandHandler<S>> {
        self.handlers.get(&id).copied().filter(|h| self.surface.has(id) && (h.enabled)(state))
    }

    /// Run `id` if available and enabled; true when it ran.
    pub fn dispatch(&self, id: CommandId, state: &mut S, tx: &mut rune::Tx) -> bool {
        let Some(handler) = self.runnable(id, state) else { return false };
        (handler.run)(state, tx);
        true
    }

    /// Palette rows in catalog order: registered, on the surface, and shown in the palette.
    #[must_use]
    pub fn palette(&self, state: &S) -> Vec<PaletteEntry> {
        aiden_keymap::COMMANDS
            .iter()
            .filter(|definition| definition.show_in_palette && self.is_available(definition.id))
            .map(|definition| PaletteEntry {
                id: definition.id,
                definition,
                enabled: self.can_run(definition.id, state),
            })
            .collect()
    }
}
