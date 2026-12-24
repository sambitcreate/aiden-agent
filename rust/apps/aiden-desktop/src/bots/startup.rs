//! What a launch starts for the Bots, and how quitting deals with it
//! (`drainBotStartupForShutdown` in main/services/bot-startup-drain.ts).

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;

use aiden_bots::messages::lifecycle::BotMessageLifecycle;
use aiden_core::QuitFence;

use super::runtime::DesktopBotRuntime;

#[derive(Default)]
pub(super) struct BotStartup {
    /// Still running, or already waited for.
    messages: Mutex<Option<JoinHandle<()>>>,
    quit: OnceLock<QuitFence>,
}

impl BotStartup {
    /// Recovers and follows Bot messages. Recovery reads every open delivery, so it must not hold
    /// up the launch.
    pub(super) fn follow_messages(&self, lifecycle: Arc<BotMessageLifecycle>) {
        let quit = self.quit.get().cloned().unwrap_or_default();
        let started = std::thread::Builder::new().name("aiden-bot-messages".to_owned()).spawn(move || {
            if !quit.is_committed() {
                lifecycle.start();
            }
        });
        *self.messages.lock().unwrap_or_else(PoisonError::into_inner) = started.ok();
    }
}

impl DesktopBotRuntime {
    /// Shares the app's quit fence, so no Bot turn starts once quitting is final.
    pub fn attach_quit_fence(&self, quit: QuitFence) {
        self.execution.attach_quit_fence(quit.clone());
        self.startup.quit.set(quit).ok();
    }

    /// The startup still under way, to wait for before the Bots close.
    pub fn take_startup(&self) -> Option<JoinHandle<()>> {
        self.startup.messages.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}
