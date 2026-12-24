//! What a computer is doing right now, and whose turn it is on it (`Runtime` in `host.ts`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{oneshot, watch};

use super::deps::ScheduleCancel;
use crate::bounded_process::CancelToken;
use crate::linux::lease::LeaseSignal;
use crate::linux::shared::BotComputerRunState;
use crate::linux::vnc_tunnel::GuestVncTunnel;
use crate::types::{BotComputerConnection, BotComputerError};

pub(super) type Settled<T> = watch::Receiver<Option<Result<T, BotComputerError>>>;
pub(super) type Progress = Arc<dyn Fn(&str) + Send + Sync>;

/// One start, shared by every caller that asked for the computer while it was starting. It is
/// abandoned only once all of them have given up.
pub(super) struct SharedStart {
    pub(super) cancel: CancelToken,
    pub(super) callers: Mutex<usize>,
    pub(super) progress: Mutex<Vec<Progress>>,
    pub(super) result: Settled<BotComputerConnection>,
}

/// A Bot waiting for its turn.
pub(super) struct QueueWaiter {
    pub(super) id: u64,
    pub(super) bot_id: String,
    pub(super) turn: oneshot::Sender<Result<super::BotComputerLease, BotComputerError>>,
}

pub(super) struct RuntimeState {
    pub(super) state: BotComputerRunState,
    pub(super) connection: Option<BotComputerConnection>,
    /// The tunnel to its screen, by the id its start gave it: an older one that ends late is ignored.
    pub(super) tunnel: Option<(u64, Arc<dyn GuestVncTunnel>)>,
    pub(super) start: Option<Arc<SharedStart>>,
    pub(super) stopping: Option<Settled<()>>,
    pub(super) cancel_idle: Option<ScheduleCancel>,
    pub(super) last_used_at: Option<u64>,
    /// Commands running over ssh.
    pub(super) commands: u32,
    /// The Bot whose turn it is, how many times it holds it, and what ends when the turn is taken away.
    pub(super) active_bot_id: Option<String>,
    pub(super) active_count: u32,
    pub(super) active_signal: LeaseSignal,
    /// Goes up when a turn is taken away, so its late release changes nothing.
    pub(super) lease_epoch: u64,
    pub(super) waiters: VecDeque<QueueWaiter>,
}

impl RuntimeState {
    /// Whether the computer holds one of the places computers run in.
    pub(super) fn holds_slot(&self) -> bool {
        matches!(
            self.state,
            BotComputerRunState::Starting | BotComputerRunState::Running | BotComputerRunState::Stopping
        )
    }

    pub(super) fn live(&self) -> bool {
        self.holds_slot() || self.start.is_some() || self.stopping.is_some()
    }

    pub(super) fn disarm_idle(&mut self) {
        if let Some(cancel) = self.cancel_idle.take() {
            cancel.cancel();
        }
    }
}

/// One computer's runtime. Holders compare it with [`Arc::ptr_eq`]: a computer that was deleted and
/// made again has a new one. Its lock is taken after the host's, never before it.
pub(super) struct Runtime(Mutex<RuntimeState>);

impl Runtime {
    pub(super) fn lock(&self) -> MutexGuard<'_, RuntimeState> {
        self.0.lock().unwrap()
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self(Mutex::new(RuntimeState {
            state: BotComputerRunState::Stopped,
            connection: None,
            tunnel: None,
            start: None,
            stopping: None,
            cancel_idle: None,
            last_used_at: None,
            commands: 0,
            active_bot_id: None,
            active_count: 0,
            active_signal: LeaseSignal::default(),
            lease_epoch: 0,
            waiters: VecDeque::new(),
        }))
    }
}

/// The answer once there is one.
pub(super) async fn settled<T: Clone>(mut result: Settled<T>) -> Result<T, BotComputerError> {
    match result.wait_for(Option::is_some).await {
        Ok(answer) => answer.clone().unwrap_or_else(|| Err(super::cancelled_start())),
        Err(_) => Err(super::cancelled_start()),
    }
}
