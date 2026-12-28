//! What a launch starts for the Bots, and how quitting deals with it (`initializeBotSessionRuntime` in
//! main/services/bot-runtime/bot-session-lifecycle-core.ts, `drainBotStartupForShutdown` in
//! main/services/bot-startup-drain.ts).

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;

use aiden_bots::messages::lifecycle::BotMessageLifecycle;
use aiden_core::QuitFence;

use super::runtime::DesktopBotRuntime;

/// What following the Bot messages waits for.
#[derive(Default)]
struct Waiting {
    lifecycle: Option<Arc<BotMessageLifecycle>>,
    sessions_open: bool,
}

#[derive(Default)]
pub(super) struct BotStartup {
    waiting: Mutex<Waiting>,
    /// Still running, or already waited for.
    messages: Mutex<Option<JoinHandle<()>>>,
    quit: OnceLock<QuitFence>,
}

impl BotStartup {
    /// The app runs, so the messages of `lifecycle` may be followed.
    pub(super) fn attach_messages(&self, lifecycle: Arc<BotMessageLifecycle>) {
        self.follow_when_ready(|waiting| waiting.lifecycle = Some(lifecycle));
    }

    /// Follows the messages once the app runs and the Bots are this Aiden's. Until then another one
    /// answers them.
    fn follow_when_ready(&self, change: impl FnOnce(&mut Waiting)) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut waiting);
        if waiting.sessions_open
            && let Some(lifecycle) = waiting.lifecycle.take()
        {
            self.follow_messages(lifecycle);
        }
    }

    /// Recovers and follows Bot messages. Recovery reads every open delivery, so it must not hold
    /// up the launch.
    fn follow_messages(&self, lifecycle: Arc<BotMessageLifecycle>) {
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

    /// Finishes deletes a quit cut short and finds the turns it interrupted, as soon as no other Aiden
    /// has the Bots, then follows their messages. Nothing keeps the Bots while this waits.
    pub(super) fn open_sessions(self: &Arc<Self>) -> impl Future<Output = ()> + Send + 'static {
        let opened = self.sessions.initialize_when_free(|error| eprintln!("[bots] The Bots wait: {error}"));
        let runtime = Arc::downgrade(self);
        async move {
            if opened.await.is_some()
                && let Some(runtime) = runtime.upgrade()
            {
                runtime.startup.follow_when_ready(|waiting| waiting.sessions_open = true);
            }
        }
    }

    /// The startup still under way, to wait for before the Bots close.
    pub fn take_startup(&self) -> Option<JoinHandle<()>> {
        self.startup.messages.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}
