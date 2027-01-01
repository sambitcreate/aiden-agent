//! Shell kernel: [`Feature`], [`StateSlots`]/[`Slot`], [`CommandRegistry`] bound to
//! `aiden-keymap` command ids, the [`OverlayDispatcher`] with layer ids as data, the
//! [`LifecycleScheduler`] behind a poll, the [`TeardownRegistry`] a quit runs, and the host traits [`AppEnv`], [`AppFeedback`] and
//! [`AppOverlays`].
//!
//! Adapted from opencode-rune's `opencode-kernel` (MIT, see `NOTICE`): registration conflicts
//! are [`KernelError`]s returned at build time rather than panics.

#![forbid(unsafe_code)]

pub mod commands;
pub mod composer_keys;
mod error;
pub mod feature;
pub mod host;
mod kernel_host;
pub mod overlay;
pub mod rune_input;
pub mod scheduler;
pub mod slots;
pub mod teardown;

use std::any::type_name;
use std::fmt;

pub use commands::{CommandHandler, CommandRegistry, PaletteEntry};
pub use error::KernelError;
pub use feature::Feature;
pub use host::{AppEnv, AppFeedback, AppOverlays};
pub use kernel_host::KernelHost;
pub use overlay::{Dismissed, LayerId, OverlayDismissFn, OverlayDispatcher, OverlayKeyFn, OverlayRegistration};
pub use scheduler::{LifecycleScheduler, Phase, Stage, StageFn};
pub use slots::{Slot, StateSlots};
pub use teardown::{TeardownEvent, TeardownOutcome, TeardownRegistry, TeardownStep, TeardownWork};

use aiden_keymap::CommandSurface;

/// The assembled kernel for host state `S`.
pub struct Kernel<S> {
    /// Feature state.
    pub slots: StateSlots,
    /// Command handlers.
    pub commands: CommandRegistry<S>,
    /// Overlays.
    pub overlays: OverlayDispatcher<S>,
    /// Poll stages.
    pub lifecycle: LifecycleScheduler<S>,
    /// Quit steps.
    pub teardown: TeardownRegistry<S>,
    features: Vec<&'static str>,
}

impl<S> fmt::Debug for Kernel<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kernel")
            .field("features", &self.features)
            .field("slots", &self.slots)
            .field("commands", &self.commands)
            .field("overlays", &self.overlays)
            .field("lifecycle", &self.lifecycle)
            .field("teardown", &self.teardown)
            .finish()
    }
}

impl<S> Kernel<S> {
    /// A builder over `surface`.
    #[must_use]
    pub fn builder(surface: CommandSurface) -> KernelBuilder<S> {
        KernelBuilder::new(surface)
    }

    /// Feature ids in registration order.
    #[must_use]
    pub fn features(&self) -> &[&'static str] {
        &self.features
    }

    /// Whether feature `id` is registered.
    #[must_use]
    pub fn has_feature(&self, id: &str) -> bool {
        self.features.contains(&id)
    }

    /// Open overlay `id` with its state in `slot`. Neither changes when either is unregistered.
    ///
    /// # Errors
    /// [`KernelError::NotRegistered`], or [`KernelError::SlotNotRegistered`].
    pub fn open_with<T: 'static>(
        &mut self,
        id: &'static str,
        slot: &'static Slot<Option<T>>,
        value: T,
        return_focus: Option<String>,
    ) -> Result<(), KernelError> {
        let state = self.slots.get_mut(slot).ok_or(KernelError::SlotNotRegistered(type_name::<T>()))?;
        self.overlays.open(id, return_focus)?;
        *state = Some(value);
        Ok(())
    }

    /// Close overlay `id` and take its state. A closed overlay's slot is not written.
    pub fn close_with<T: 'static>(&mut self, id: &str, slot: &'static Slot<Option<T>>) -> Option<T> {
        self.overlays.close(id);
        if self.slots.peek(slot)?.is_none() {
            return None;
        }
        self.slots.get_mut(slot)?.take()
    }
}

/// Assembles features into a [`Kernel`].
pub struct KernelBuilder<S> {
    kernel: Kernel<S>,
}

impl<S> fmt::Debug for KernelBuilder<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KernelBuilder").field("kernel", &self.kernel).finish()
    }
}

impl<S> KernelBuilder<S> {
    /// An empty builder over `surface`.
    #[must_use]
    pub fn new(surface: CommandSurface) -> Self {
        Self {
            kernel: Kernel {
                slots: StateSlots::new(),
                commands: CommandRegistry::new(surface),
                overlays: OverlayDispatcher::new(),
                lifecycle: LifecycleScheduler::new(),
                teardown: TeardownRegistry::new(),
                features: Vec::new(),
            },
        }
    }

    /// Register a feature once (a repeated id is ignored).
    ///
    /// # Errors
    /// The feature's registration conflict.
    pub fn with_feature(&mut self, feature: &dyn Feature<S>) -> Result<&mut Self, KernelError> {
        let id = feature.id();
        if !self.kernel.features.contains(&id) {
            self.kernel.features.push(id);
            feature.register(self)?;
        }
        Ok(self)
    }

    /// Register a slot with `T::default()`.
    ///
    /// # Errors
    /// [`KernelError::DuplicateSlot`].
    pub fn register_slot<T: Default + 'static>(&mut self, slot: &'static Slot<T>) -> Result<&mut Self, KernelError> {
        self.kernel.slots.register(slot, T::default())?;
        Ok(self)
    }

    /// Register a slot with `value`.
    ///
    /// # Errors
    /// [`KernelError::DuplicateSlot`].
    pub fn register_slot_with<T: 'static>(
        &mut self,
        slot: &'static Slot<T>,
        value: T,
    ) -> Result<&mut Self, KernelError> {
        self.kernel.slots.register(slot, value)?;
        Ok(self)
    }

    /// Register a command handler.
    ///
    /// # Errors
    /// [`KernelError::DuplicateCommand`].
    pub fn add_command(&mut self, handler: CommandHandler<S>) -> Result<&mut Self, KernelError> {
        self.kernel.commands.register(handler)?;
        Ok(self)
    }

    /// Declare overlay layers bottom to top.
    ///
    /// # Errors
    /// [`KernelError::DuplicateLayer`].
    pub fn add_overlay_layers(&mut self, layers: &[LayerId]) -> Result<&mut Self, KernelError> {
        self.kernel.overlays.add_layers(layers)?;
        Ok(self)
    }

    /// Register an overlay.
    ///
    /// # Errors
    /// [`KernelError::DuplicateOverlay`].
    pub fn register_overlay(&mut self, registration: OverlayRegistration<S>) -> Result<&mut Self, KernelError> {
        self.kernel.overlays.register(registration)?;
        Ok(self)
    }

    /// Register a lifecycle stage.
    ///
    /// # Errors
    /// [`KernelError::DuplicateStage`].
    pub fn add_stage(&mut self, stage: Stage<S>) -> Result<&mut Self, KernelError> {
        self.kernel.lifecycle.register(stage)?;
        Ok(self)
    }

    /// Register a quit step.
    ///
    /// # Errors
    /// [`KernelError::DuplicateTeardownStep`].
    pub fn add_teardown_step(&mut self, step: TeardownStep<S>) -> Result<&mut Self, KernelError> {
        self.kernel.teardown.register(step)?;
        Ok(self)
    }

    /// Validate the overlay and stage tables and return the kernel.
    ///
    /// # Errors
    /// A table error from [`OverlayDispatcher::resolve`] or [`LifecycleScheduler::resolve`].
    pub fn build(mut self) -> Result<Kernel<S>, KernelError> {
        self.kernel.overlays.resolve()?;
        self.kernel.lifecycle.resolve()?;
        Ok(self.kernel)
    }
}

#[cfg(test)]
mod tests {
    use aiden_keymap::{CommandId, CommandSurface};

    use super::*;

    #[derive(Default)]
    struct App {
        new_chats: u32,
        busy: bool,
        dismissed: Vec<&'static str>,
        keys: Vec<&'static str>,
    }

    static SPLIT_WIDTH: Slot<u32> = Slot::new();
    static NOT_REGISTERED: Slot<String> = Slot::new();

    struct Sidebar;

    impl Feature<App> for Sidebar {
        fn id(&self) -> &'static str {
            "sidebar"
        }
        fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
            builder.register_slot_with(&SPLIT_WIDTH, 272)?;
            builder.add_command(
                CommandHandler::new(CommandId::ChatNew, |app: &mut App, _| app.new_chats += 1)
                    .enabled_when(|app: &App| !app.busy),
            )?;
            Ok(())
        }
    }

    const POPOVER: LayerId = LayerId("popover");
    const DIALOG: LayerId = LayerId("dialog");
    const TOAST: LayerId = LayerId("toast");

    fn builder() -> KernelBuilder<App> {
        let mut builder = Kernel::builder(CommandSurface::v0_1());
        builder.add_overlay_layers(&[POPOVER, DIALOG, TOAST]).unwrap();
        builder
    }

    #[test]
    fn features_register_once_and_own_their_slots_and_commands() {
        let mut builder = builder();
        builder.with_feature(&Sidebar).unwrap().with_feature(&Sidebar).unwrap();
        let mut kernel = builder.build().unwrap();
        assert_eq!(kernel.features(), ["sidebar"]);
        assert_eq!(kernel.slots.get(&SPLIT_WIDTH), Some(&272));
        *kernel.slots.get_mut(&SPLIT_WIDTH).unwrap() = 300;
        assert_eq!(kernel.slots.peek(&SPLIT_WIDTH), Some(&300));
        assert_eq!(kernel.slots.get(&NOT_REGISTERED), None);

        let mut app = App::default();
        let mut tx = rune::Tx::default();
        assert!(kernel.commands.dispatch(CommandId::ChatNew, &mut app, &mut tx));
        app.busy = true;
        assert!(!kernel.commands.dispatch(CommandId::ChatNew, &mut app, &mut tx), "disabled while busy");
        assert_eq!(app.new_chats, 1);
        assert!(!kernel.commands.dispatch(CommandId::SettingsOpen, &mut app, &mut tx), "no handler");
    }

    #[test]
    fn duplicates_are_errors() {
        let mut builder = builder();
        builder.add_command(CommandHandler::new(CommandId::ChatNew, |_, _| {})).unwrap();
        assert_eq!(
            builder.add_command(CommandHandler::new(CommandId::ChatNew, |_, _| {})).unwrap_err(),
            KernelError::DuplicateCommand(CommandId::ChatNew)
        );
        assert_eq!(builder.add_overlay_layers(&[DIALOG]).unwrap_err(), KernelError::DuplicateLayer("dialog"));
        builder.register_overlay(OverlayRegistration::new("menu", POPOVER)).unwrap();
        assert_eq!(
            builder.register_overlay(OverlayRegistration::new("menu", POPOVER)).unwrap_err(),
            KernelError::DuplicateOverlay("menu")
        );
        static TWICE: Slot<u8> = Slot::new();
        builder.register_slot(&TWICE).unwrap();
        assert!(matches!(builder.register_slot(&TWICE).unwrap_err(), KernelError::DuplicateSlot(_)));
    }

    #[test]
    fn commands_without_a_v0_1_surface_stay_out_of_dispatch_and_the_palette() {
        let mut kernel = builder().build().unwrap();
        kernel
            .commands
            .register(CommandHandler::new(CommandId::ChatNew, |app: &mut App, _| app.new_chats += 1))
            .unwrap();
        kernel
            .commands
            .register(CommandHandler::new(CommandId::QuickViewToggle, |app: &mut App, _| app.new_chats += 10))
            .unwrap();
        let mut app = App::default();
        let mut tx = rune::Tx::default();
        assert!(!kernel.commands.dispatch(CommandId::QuickViewToggle, &mut app, &mut tx));
        assert_eq!(kernel.commands.available(), [CommandId::ChatNew]);
        let palette = kernel.commands.palette(&app);
        assert!(palette.iter().all(|entry| entry.id != CommandId::QuickViewToggle));
        assert!(palette.iter().any(|entry| entry.id == CommandId::ChatNew && entry.enabled));
    }

    #[test]
    fn overlay_table_errors_are_reported_not_panicked() {
        let mut unknown_layer = builder();
        unknown_layer.register_overlay(OverlayRegistration::new("sheet", LayerId("sheet"))).unwrap();
        assert_eq!(unknown_layer.build().unwrap_err(), KernelError::UnknownLayer { overlay: "sheet", layer: "sheet" });

        let mut unknown_overlay = builder();
        unknown_overlay.register_overlay(OverlayRegistration::new("menu", POPOVER).above("ghost")).unwrap();
        assert_eq!(
            unknown_overlay.build().unwrap_err(),
            KernelError::UnknownOverlay { overlay: "menu", above: "ghost" }
        );

        let mut backward = builder();
        backward.register_overlay(OverlayRegistration::new("confirm", DIALOG)).unwrap();
        backward.register_overlay(OverlayRegistration::new("menu", POPOVER).above("confirm")).unwrap();
        assert_eq!(backward.build().unwrap_err(), KernelError::BackwardEdge { overlay: "menu", above: "confirm" });

        let mut cycle = builder();
        cycle.register_overlay(OverlayRegistration::new("a", POPOVER).above("b")).unwrap();
        cycle.register_overlay(OverlayRegistration::new("b", POPOVER).above("a")).unwrap();
        cycle.register_overlay(OverlayRegistration::new("c", POPOVER)).unwrap();
        let error = cycle.build().unwrap_err();
        assert_eq!(error, KernelError::Cycle(vec!["a", "b"]));
        assert!(error.to_string().contains("cycle"));
    }

    #[test]
    fn stacking_follows_layers_then_edges_then_registration() {
        let mut builder = builder();
        builder.register_overlay(OverlayRegistration::new("toast", TOAST).ignore_escape()).unwrap();
        builder.register_overlay(OverlayRegistration::new("submenu", POPOVER).above("menu")).unwrap();
        builder.register_overlay(OverlayRegistration::new("rename", DIALOG)).unwrap();
        builder.register_overlay(OverlayRegistration::new("menu", POPOVER)).unwrap();
        let kernel = builder.build().unwrap();
        assert_eq!(kernel.overlays.stacking_order(), ["menu", "submenu", "rename", "toast"]);
    }

    #[test]
    fn escape_dismisses_the_topmost_dismissible_overlay_and_returns_focus() {
        let mut builder = builder();
        builder.register_overlay(OverlayRegistration::new("toast", TOAST).ignore_escape()).unwrap();
        builder
            .register_overlay(
                OverlayRegistration::new("menu", POPOVER)
                    .on_dismiss(|app: &mut App, _| app.dismissed.push("menu"))
                    .on_key(|app: &mut App, _, _| {
                        app.keys.push("menu");
                        true
                    }),
            )
            .unwrap();
        builder
            .register_overlay(
                OverlayRegistration::new("rename", DIALOG)
                    .on_dismiss(|app: &mut App, _| app.dismissed.push("rename"))
                    .on_key(|app: &mut App, _, _| {
                        app.keys.push("rename");
                        false
                    }),
            )
            .unwrap();
        let mut kernel = builder.build().unwrap();
        let mut app = App::default();
        let mut tx = rune::Tx::default();
        kernel.overlays.open("toast", None).unwrap();
        kernel.overlays.open("rename", Some("row:chat-1".into())).unwrap();
        kernel.overlays.open("menu", Some("more:chat-1".into())).unwrap();
        assert_eq!(kernel.overlays.open_topmost_first(), ["toast", "rename", "menu"]);
        assert_eq!(kernel.overlays.open("ghost", None).unwrap_err(), KernelError::NotRegistered("ghost"));

        let key = rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() };
        assert!(kernel.overlays.dispatch_key(&mut app, &key, &mut tx));
        assert_eq!(app.keys, ["rename", "menu"], "topmost first; the dialog passed the key on");

        let first = kernel.overlays.escape(&mut app, &mut tx).unwrap();
        assert_eq!(first, Dismissed { id: "rename", return_focus: Some("row:chat-1".into()) });
        let second = kernel.overlays.escape(&mut app, &mut tx).unwrap();
        assert_eq!(second.id, "menu");
        assert_eq!(kernel.overlays.escape(&mut app, &mut tx), None, "the toast ignores Escape");
        assert_eq!(app.dismissed, ["rename", "menu"]);
        assert!(kernel.overlays.is_open("toast"));
        assert_eq!(kernel.overlays.close("toast"), Some(None));
        assert!(!kernel.overlays.any_open());
    }
}
