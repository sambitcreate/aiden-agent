//! The kernel registration: `model.change` (Cmd-Shift-M) opens the composer's model popover.

use aiden_kernel::{CommandHandler, Feature, KernelBuilder, KernelError};
use aiden_keymap::CommandId;

use crate::host::ModelsHost;
use crate::popover::{can_open_popover, open_model_popover};

/// The models feature.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModelsFeature;

fn run<S: ModelsHost>(s: &mut S, tx: &mut rune::Tx) {
    open_model_popover(s, tx);
}

fn enabled<S: ModelsHost>(s: &S) -> bool {
    can_open_popover(s)
}

/// The `model.change` handler.
pub fn model_change_handler<S: ModelsHost + 'static>() -> CommandHandler<S> {
    CommandHandler::new(CommandId::ModelChange, run::<S>).enabled_when(enabled::<S>)
}

impl<S: ModelsHost + 'static> Feature<S> for ModelsFeature {
    fn id(&self) -> &'static str {
        "models"
    }

    fn register(&self, builder: &mut KernelBuilder<S>) -> Result<(), KernelError> {
        builder.add_command(model_change_handler::<S>())?;
        Ok(())
    }
}
