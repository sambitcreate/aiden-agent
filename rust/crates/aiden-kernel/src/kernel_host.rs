//! [`KernelHost`]: a state that holds its own kernel. A handler takes `&mut S` while the kernel
//! that knows it lives inside `S`, so each method copies the function pointer out first.

use aiden_keymap::CommandId;

use crate::{Dismissed, Kernel, TeardownEvent};

/// An app state with its kernel in a field.
pub trait KernelHost: Sized {
    /// The kernel.
    fn kernel(&self) -> &Kernel<Self>;
    /// The kernel, to change it.
    fn kernel_mut(&mut self) -> &mut Kernel<Self>;

    /// Run `id` if available and enabled; true when it ran.
    fn dispatch_command(&mut self, id: CommandId, tx: &mut rune::Tx) -> bool {
        let Some(handler) = self.kernel().commands.runnable(id, self) else { return false };
        (handler.run)(self, tx);
        true
    }

    /// Route a key to the open overlays, topmost first; true when one consumed it.
    fn dispatch_overlay_key(&mut self, key: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
        if !self.kernel().overlays.any_open() {
            return false;
        }
        self.kernel().overlays.key_handlers().into_iter().any(|on_key| on_key(self, key, tx))
    }

    /// Escape: dismiss the topmost overlay Escape may close.
    fn escape_overlay(&mut self, tx: &mut rune::Tx) -> Option<Dismissed> {
        let (dismissed, on_dismiss) = self.kernel_mut().overlays.take_escaped()?;
        if let Some(on_dismiss) = on_dismiss {
            on_dismiss(self, tx);
        }
        Some(dismissed)
    }

    /// Run every lifecycle stage once, in order; true when any changed something on screen.
    fn run_lifecycle(&mut self, tx: &mut rune::Tx) -> bool {
        let stages = self.kernel().lifecycle.run_list();
        let mut changed = false;
        for stage in stages.iter() {
            changed |= stage(self, tx);
        }
        changed
    }

    /// Quit: run every teardown step once, in order, telling `report` as each starts and ends.
    /// False when the teardown had already begun; a second quit runs nothing.
    fn run_teardown(&mut self, report: &mut dyn FnMut(TeardownEvent)) -> bool {
        crate::teardown::run(self, report)
    }
}
