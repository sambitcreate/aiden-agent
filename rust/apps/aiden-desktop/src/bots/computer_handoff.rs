//! A sign-in card's page on the Bot's own computer (`botComputerHandoffOpener` in
//! `bot-computers-main.ts`). There is one opener for the window and the phone: it remembers which
//! computer each card holds, so settling one card never gives back a screen that another still needs.

use std::pin::Pin;
use std::sync::Arc;

use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerStartReason, BotComputerStatus,
};
use aiden_bot_runtime::bot_computer_handoff::{
    BotComputerHandoffDeps, BotComputerHandoffHost, BotComputerHandoffOpener, create_bot_computer_handoff_opener,
};

use super::runtime::DesktopBotRuntime;

type Answer<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The Bot's own computer, for a card that names it.
struct DesktopComputerHandoffHost(aiden_bot_computers::host::BotComputerHostService);

impl BotComputerHandoffHost for DesktopComputerHandoffHost {
    fn computer(&self, bot_id: &str) -> Answer<Option<BotComputerStatus>> {
        let (host, bot_id) = (self.0.clone(), bot_id.to_owned());
        Box::pin(async move { host.computer(&bot_id).await })
    }

    fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
    ) -> Answer<Result<BotComputerConnection, BotComputerError>> {
        let (host, bot_id) = (self.0.clone(), bot_id.to_owned());
        Box::pin(async move { host.ensure_running(&bot_id, reason, None).await })
    }

    fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
    ) -> Answer<Result<BotComputerGuestCommandResult, BotComputerError>> {
        let (host, bot_id, command) = (self.0.clone(), bot_id.to_owned(), command.to_owned());
        Box::pin(async move { host.run_guest_command(&bot_id, &command, timeout_ms, max_output_bytes, None).await })
    }
}

impl DesktopBotRuntime {
    /// What opens a card on the Bot's computer, where there are Bot computers.
    pub(super) fn computer_handoff_opener(&self) -> Option<BotComputerHandoffOpener> {
        if !self.bot_computers.supported() {
            return None;
        }
        let opener = self.computer_handoff.get_or_init(|| {
            create_bot_computer_handoff_opener(BotComputerHandoffDeps {
                host: Arc::new(DesktopComputerHandoffHost(self.bot_computers.host())),
                control: self.bot_computers.tool_services().control,
                handoffs: (*self.handoffs).clone(),
                enabled: true,
                on_error: Some(Arc::new(|error| {
                    eprintln!("[bots] A sign-in couldn't open on the Bot's computer: {error}");
                })),
            })
        });
        Some(Arc::clone(opener))
    }
}
