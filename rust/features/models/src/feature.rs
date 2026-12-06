//! The kernel registration: `model.change` (Cmd-Shift-M) opens the composer's model popover, and
//! `agentSlider.previous` / `agentSlider.next` (⌘⌥[ / ⌘⌥]) step the open chat's Agent Slider
//! (master plan 8.1(1)).

use aiden_kernel::{CommandHandler, Feature, KernelBuilder, KernelError};
use aiden_keymap::CommandId;

use crate::host::ModelsHost;
use crate::popover::{can_open_popover, open_model_popover, step_agent_slider};

/// The models feature.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModelsFeature;

fn run<S: ModelsHost>(s: &mut S, tx: &mut rune::Tx) {
    open_model_popover(s, tx);
}

fn enabled<S: ModelsHost>(s: &S) -> bool {
    can_open_popover(s)
}

fn previous<S: ModelsHost>(s: &mut S, _: &mut rune::Tx) {
    step_agent_slider(s, -1);
}

fn next<S: ModelsHost>(s: &mut S, _: &mut rune::Tx) {
    step_agent_slider(s, 1);
}

/// A step shortcut needs a slider to step and a chat that is not answering.
fn can_step<S: ModelsHost>(s: &S) -> bool {
    !s.generation_busy() && s.agent_slider().is_some()
}

/// The `model.change` handler.
pub fn model_change_handler<S: ModelsHost + 'static>() -> CommandHandler<S> {
    CommandHandler::new(CommandId::ModelChange, run::<S>).enabled_when(enabled::<S>)
}

/// The `agentSlider.previous` handler.
pub fn agent_slider_previous_handler<S: ModelsHost + 'static>() -> CommandHandler<S> {
    CommandHandler::new(CommandId::AgentSliderPrevious, previous::<S>).enabled_when(can_step::<S>)
}

/// The `agentSlider.next` handler.
pub fn agent_slider_next_handler<S: ModelsHost + 'static>() -> CommandHandler<S> {
    CommandHandler::new(CommandId::AgentSliderNext, next::<S>).enabled_when(can_step::<S>)
}

impl<S: ModelsHost + 'static> Feature<S> for ModelsFeature {
    fn id(&self) -> &'static str {
        "models"
    }

    fn register(&self, builder: &mut KernelBuilder<S>) -> Result<(), KernelError> {
        builder.add_command(model_change_handler::<S>())?;
        builder.add_command(agent_slider_previous_handler::<S>())?;
        builder.add_command(agent_slider_next_handler::<S>())?;
        Ok(())
    }
}
