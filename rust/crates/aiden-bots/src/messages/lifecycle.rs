//! Bot message lifecycle: `main/services/bot-messages/lifecycle.ts`.
//!
//! Keeps quit closed even when a late tool asks for the process-wide service: after `dispose` a
//! post is refused, `forget_bot` fails, and only an explicit `start` reopens a new courier.

use std::sync::{Arc, Mutex, MutexGuard};

use super::courier::{
    BotMessageCourierApi, BotMessagePost, BotMessagePostResult, BotMessageRefusal, BotMessageWaitWindow,
};
use super::shared::is_bot_message_request_id;

/// Creates the courier on first use.
pub type BotMessageCourierFactory = Arc<dyn Fn() -> Arc<dyn BotMessageCourierApi> + Send + Sync>;

/// `createBotMessageLifecycle` deps.
pub struct BotMessageLifecycleOptions {
    /// The courier factory.
    pub create: BotMessageCourierFactory,
    /// Startup failure report (`logger.warn`).
    pub report: Arc<dyn Fn(&str) + Send + Sync>,
}

struct LifecycleState {
    current: Option<Arc<dyn BotMessageCourierApi>>,
    closed: bool,
}

/// The lifecycle-wrapped courier.
pub struct BotMessageLifecycle {
    options: BotMessageLifecycleOptions,
    state: Mutex<LifecycleState>,
}

impl BotMessageLifecycle {
    /// Create the lifecycle.
    pub fn new(options: BotMessageLifecycleOptions) -> Self {
        Self { options, state: Mutex::new(LifecycleState { current: None, closed: false }) }
    }

    fn lock(&self) -> MutexGuard<'_, LifecycleState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn require_current(&self) -> Result<Arc<dyn BotMessageCourierApi>, String> {
        let mut state = self.lock();
        if state.closed {
            return Err("Bot messaging is shut down.".to_owned());
        }
        if let Some(current) = &state.current {
            return Ok(Arc::clone(current));
        }
        let created = (self.options.create)();
        state.current = Some(Arc::clone(&created));
        Ok(created)
    }

    /// `post`: a closed lifecycle refuses without constructing the courier.
    pub fn post(&self, input: BotMessagePost) -> BotMessagePostResult {
        if self.lock().closed {
            return BotMessagePostResult::Refused {
                code: BotMessageRefusal::Unavailable,
                message: "Bot messaging is shut down.".to_owned(),
                retry_after: None,
                bots: None,
            };
        }
        match self.require_current() {
            Ok(courier) => courier.post(input),
            Err(message) => BotMessagePostResult::Refused {
                code: BotMessageRefusal::Unavailable,
                message,
                retry_after: None,
                bots: None,
            },
        }
    }

    /// `start`: only explicit runtime initialization may open a new lifecycle.
    pub fn start(&self) {
        {
            let mut state = self.lock();
            if state.closed {
                state.current = None;
                state.closed = false;
            }
        }
        let result = self.require_current().and_then(|courier| courier.start());
        if let Err(error) = result {
            (self.options.report)(&error);
        }
    }

    /// `announceWaiting`: a closed lifecycle only answers authoritative Bot message requests.
    pub fn announce_waiting(
        &self,
        bot_id: &str,
        ids: &[Option<String>],
        summary: &str,
        wait_id: &str,
    ) -> Result<Option<BotMessageWaitWindow>, String> {
        if self.lock().closed && !ids.iter().any(|id| is_bot_message_request_id(id.as_deref())) {
            return Ok(None);
        }
        self.require_current()?.announce_waiting(bot_id, ids, summary, wait_id)
    }

    /// `forgetBot`: fails synchronously once the lifecycle is closed.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.require_current()?.forget_bot(bot_id)
    }

    /// `dispose`: close the lifecycle and shut the current courier down.
    pub fn dispose(&self) {
        let current = {
            let mut state = self.lock();
            state.closed = true;
            state.current.take()
        };
        if let Some(courier) = current {
            courier.dispose();
        }
    }
}
