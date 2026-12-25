//! One Bot at a time on each computer, in the order they asked (`acquireLease` in `host.ts`).

use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::oneshot;

use super::runtime::{Progress, QueueWaiter, Runtime, RuntimeState};
use super::{
    BotComputerHostService, LEASE_CANCELLED, cancelled, is_cancelled, quitting, until_cancelled, until_passed,
};
use crate::bounded_process::CancelToken;
use crate::lease::{ComputerLease, LeaseSignal};
use crate::shared::BotComputerController;
use crate::store::BotComputersState;
use crate::types::{BotComputerError, BotComputerTakeOverSource};

/// A Bot's turn on its computer. Dropping it lets the next Bot in.
pub struct BotComputerLease {
    host: BotComputerHostService,
    computer_id: String,
    entry: Arc<Runtime>,
    bot_id: String,
    epoch: u64,
    signal: LeaseSignal,
}

impl BotComputerLease {
    /// Ends when the turn is taken away: the Bot moved to another computer, or this one was reset
    /// or deleted.
    pub fn signal(&self) -> &LeaseSignal {
        &self.signal
    }
}

impl From<BotComputerLease> for ComputerLease {
    fn from(lease: BotComputerLease) -> Self {
        Self::new(lease.signal.clone(), lease)
    }
}

/// A turn to hand to a waiter, once no lock is held.
type Handover = (oneshot::Sender<Result<BotComputerLease, BotComputerError>>, BotComputerLease);

impl Drop for BotComputerLease {
    fn drop(&mut self) {
        let next = {
            let mut entry = self.entry.lock();
            if entry.lease_epoch != self.epoch || entry.active_bot_id.as_deref() != Some(&self.bot_id) {
                return;
            }
            entry.active_count = entry.active_count.saturating_sub(1);
            if entry.active_count > 0 {
                return;
            }
            self.host.pass_on(&self.computer_id, &self.entry, &mut entry)
        };
        self.host.emit_vm(&self.computer_id);
        match next {
            // A waiter that has just given up hands its turn straight back, and so to the next.
            Some((waiter, lease)) => drop(waiter.send(Ok(lease))),
            None => self.host.touch(&self.bot_id),
        }
    }
}

/// Takes a waiter out of line when it stops waiting.
struct Waiting<'a> {
    host: &'a BotComputerHostService,
    computer_id: &'a str,
    entry: &'a Runtime,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let left = {
            let mut entry = self.entry.lock();
            let before = entry.waiters.len();
            entry.waiters.retain(|waiter| waiter.id != self.id);
            entry.waiters.len() < before
        };
        if left {
            self.host.emit_vm(self.computer_id);
        }
    }
}

impl BotComputerHostService {
    fn lease(&self, computer_id: &str, entry: &Arc<Runtime>, state: &RuntimeState, bot_id: &str) -> BotComputerLease {
        BotComputerLease {
            host: self.clone(),
            computer_id: computer_id.to_owned(),
            entry: Arc::clone(entry),
            bot_id: bot_id.to_owned(),
            epoch: state.lease_epoch,
            signal: state.active_signal.clone(),
        }
    }

    /// End the current turn and give it to the first Bot in line, if there is one.
    fn pass_on(&self, computer_id: &str, entry: &Arc<Runtime>, state: &mut RuntimeState) -> Option<Handover> {
        state.active_signal = LeaseSignal::default();
        let next = state.waiters.pop_front();
        state.active_bot_id = next.as_ref().map(|waiter| waiter.bot_id.clone());
        state.active_count = u32::from(next.is_some());
        let next = next?;
        let lease = self.lease(computer_id, entry, state, &next.bot_id);
        Some((next.turn, lease))
    }

    /// Take the turn if nobody has it, or again if this Bot does.
    fn take_turn(&self, computer_id: &str, entry: &Arc<Runtime>, bot_id: &str) -> Option<BotComputerLease> {
        let (lease, new) = {
            let mut state = entry.lock();
            let new = state.active_bot_id.is_none();
            if new {
                state.active_bot_id = Some(bot_id.to_owned());
                state.active_count = 0;
                state.active_signal = LeaseSignal::default();
            } else if state.active_bot_id.as_deref() != Some(bot_id) {
                return None;
            }
            state.active_count += 1;
            (self.lease(computer_id, entry, &state, bot_id), new)
        };
        if new {
            self.emit_vm(computer_id);
        }
        Some(lease)
    }

    /// Wait for this Bot's turn on its computer. It doesn't start the computer.
    pub async fn acquire_lease(
        &self,
        bot_id: &str,
        cancel: Option<&CancelToken>,
        on_progress: Option<Progress>,
    ) -> Result<BotComputerLease, BotComputerError> {
        loop {
            while let Some(gate) = self.turns.holding(bot_id, self.assigned(bot_id).as_deref()) {
                until_passed(gate, cancel, LEASE_CANCELLED).await?;
            }
            if self.shutting_down() {
                return Err(quitting());
            }
            let state = self.read_state().await?;
            let Some(vm) = state.computer_of(bot_id) else {
                return Err(self.no_computer(bot_id).await);
            };
            if let Some(gate) = self.turns.holding(bot_id, Some(&vm.id)) {
                until_passed(gate, cancel, LEASE_CANCELLED).await?;
                continue;
            }
            let entry = self.runtime(&vm.id);
            // Checked after taking a place too: whatever empties the line afterwards then sees it.
            let moved = || self.drifted(bot_id, &vm.id, &entry) || self.shutting_down();
            if let Some(lease) = self.take_turn(&vm.id, &entry, bot_id) {
                if moved() {
                    continue;
                }
                return Ok(lease);
            }
            if is_cancelled(cancel) {
                return Err(cancelled(LEASE_CANCELLED));
            }
            let Some(active) = entry.lock().active_bot_id.clone() else { continue };
            let active = self.name(&active).await;
            if is_cancelled(cancel) {
                return Err(cancelled(LEASE_CANCELLED));
            }
            let id = self.next_id();
            let (turn, granted) = oneshot::channel();
            let position = {
                let mut state = entry.lock();
                if state.active_bot_id.as_deref().is_none_or(|active| active == bot_id) {
                    continue;
                }
                state.waiters.push_back(QueueWaiter { id, bot_id: bot_id.to_owned(), turn });
                state.waiters.len()
            };
            let _waiting = Waiting { host: self, computer_id: &vm.id, entry: &entry, id };
            if moved() {
                continue;
            }
            if let Some(on_progress) = &on_progress {
                on_progress(&match position {
                    1 => format!("Waiting for {active} to finish using {}…", vm.name),
                    _ => format!("Waiting in queue (#{position}) for {}…", vm.name),
                });
            }
            self.emit_vm(&vm.id);
            return tokio::select! {
                biased;
                turn = granted => turn.unwrap_or_else(|_| Err(cancelled(LEASE_CANCELLED))),
                () = until_cancelled(cancel) => Err(cancelled(LEASE_CANCELLED)),
            };
        }
    }

    /// Take a Bot out of line without touching the turn it may hold.
    pub(super) fn leave_queue(&self, computer_id: &str, bot_id: &str) {
        let Some(entry) = self.existing_runtime(computer_id) else { return };
        let gone: VecDeque<QueueWaiter> = {
            let mut entry = entry.lock();
            let (gone, kept) = std::mem::take(&mut entry.waiters).into_iter().partition(|w| w.bot_id == bot_id);
            entry.waiters = kept;
            gone
        };
        if gone.is_empty() {
            return;
        }
        for waiter in gone {
            drop(waiter.turn.send(Err(cancelled(LEASE_CANCELLED))));
        }
        self.emit_vm(computer_id);
    }

    /// Send everyone in line away with `message`; `end_turn` also takes the current turn back.
    pub(super) fn clear_queue(&self, computer_id: &str, message: &str, end_turn: bool) {
        let Some(entry) = self.existing_runtime(computer_id) else { return };
        let (waiters, ended) = {
            let mut entry = entry.lock();
            let waiters = std::mem::take(&mut entry.waiters);
            let ended = end_turn.then(|| {
                entry.lease_epoch += 1;
                entry.active_bot_id = None;
                entry.active_count = 0;
                std::mem::take(&mut entry.active_signal)
            });
            (waiters, ended)
        };
        for waiter in waiters {
            drop(waiter.turn.send(Err(cancelled(message))));
        }
        if let Some(ended) = ended {
            ended.end(message);
        }
    }

    /// The Bot is leaving this computer: out of line, and its turn goes to the next Bot.
    pub(super) fn revoke_lease(&self, computer_id: &str, bot_id: &str, reason: &str) {
        self.leave_queue(computer_id, bot_id);
        let Some(entry) = self.existing_runtime(computer_id) else { return };
        let (ended, next) = {
            let mut state = entry.lock();
            if state.active_bot_id.as_deref() != Some(bot_id) {
                return;
            }
            state.lease_epoch += 1;
            let ended = std::mem::take(&mut state.active_signal);
            (ended, self.pass_on(computer_id, &entry, &mut state))
        };
        self.emit_vm(computer_id);
        if let Some((waiter, lease)) = next {
            drop(waiter.send(Ok(lease)));
        }
        ended.end(reason);
    }

    /// Nobody is on this computer any more, so a person who took it over has nothing to give back.
    /// A sign-in card still ends its own take-over.
    pub(super) fn release_empty_scope(&self, computer_id: &str, state: &BotComputersState) {
        if state.bots_on(computer_id).is_empty() {
            self.give_back_unless_signing_in(computer_id);
        }
    }

    pub(super) fn give_back_unless_signing_in(&self, computer_id: &str) {
        if self.control.controller_for_scope(computer_id) == BotComputerController::Person
            && self.control.taken_over_by_scope(computer_id) != Some(BotComputerTakeOverSource::SignIn)
        {
            self.control.give_back_scope(computer_id);
        }
    }
}
