//! The places computers run in: how many may be on at once, and which gives up its place.

use std::collections::HashSet;
use std::sync::Arc;

use super::runtime::Runtime;
use super::{BotComputerHostService, cancelled_start, error, quitting, setup_cancelled};
use crate::bounded_process::CancelToken;
use crate::linux::shared::BotComputerRunState;
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerStopReason};
use crate::vm_names::{BOT_COMPUTER_BASE_VM, BOT_COMPUTER_STAGING_BASE_VM};

/// A computer used this recently is in use, not idle, even between actions.
const ACTIVE_USE_MS: u64 = 60_000;

impl BotComputerHostService {
    /// The longest-idle running computer, which gives up its place to another.
    fn idle_candidate(&self, except: Option<&str>) -> Option<String> {
        let runtimes: Vec<(String, Arc<Runtime>)> = {
            let inner = self.inner.lock().unwrap();
            inner.runtimes.iter().map(|(id, entry)| (id.clone(), Arc::clone(entry))).collect()
        };
        let now = self.now();
        let idle = |(id, entry): (String, Arc<Runtime>)| {
            let last_used = {
                let entry = entry.lock();
                (entry.state == BotComputerRunState::Running).then(|| entry.last_used_at.unwrap_or(0))?
            };
            let idle = Some(id.as_str()) != except
                && now.saturating_sub(last_used) >= ACTIVE_USE_MS
                && !self.is_busy(&id, &entry);
            idle.then_some((last_used, id))
        };
        runtimes.into_iter().filter_map(idle).min_by_key(|(last_used, _)| *last_used).map(|(_, id)| id)
    }

    async fn running_cap(&self) -> Result<usize, BotComputerError> {
        let settings = self.read_state().await?.settings;
        Ok(usize::from(settings.max_running.min(self.max_running_limit().await)))
    }

    /// Take a place for a computer, waiting for one if every running computer is in use.
    pub(super) async fn acquire_slot(
        &self,
        computer_id: &str,
        entry: &Arc<Runtime>,
        cancel: &CancelToken,
        progress: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<(), BotComputerError> {
        loop {
            // Listening before looking, so a place freed in between isn't missed.
            let freed = self.slot_freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if cancel.is_cancelled() {
                return Err(cancelled_start());
            }
            if self.shutting_down() {
                return Err(quitting());
            }
            let cap = self.running_cap().await?;
            {
                let inner = self.inner.lock().unwrap();
                if Self::occupied_in(&inner) < cap {
                    entry.lock().state = BotComputerRunState::Starting;
                    return Ok(());
                }
            }
            if let Some(idle) = self.idle_candidate(Some(computer_id)) {
                self.stop_vm_runtime(&idle, BotComputerStopReason::Limit, None).await?;
                continue;
            }
            let waiting = BotComputerRunState::WaitingForSlot;
            let before = std::mem::replace(&mut entry.lock().state, waiting);
            if before != waiting {
                self.emit_vm(computer_id);
            }
            progress("Waiting for another Bot's computer");
            tokio::select! {
                () = freed => {}
                () = cancel.cancelled() => return Err(cancelled_start()),
            }
        }
    }

    /// A base being built boots as a VM, so it takes one of the places. An idle computer gives up its
    /// own, as at the cap. When all are in use the build is refused, rather than pushed past the cap
    /// or left waiting silently. Computers that start meanwhile wait for the place like any other.
    pub(super) async fn acquire_base_slot(&self, cancel: &CancelToken) -> Result<(), BotComputerError> {
        loop {
            if cancel.is_cancelled() {
                return Err(setup_cancelled());
            }
            if self.shutting_down() {
                return Err(quitting());
            }
            let cap = self.running_cap().await?;
            {
                let mut inner = self.inner.lock().unwrap();
                if Self::occupied_in(&inner) < cap {
                    inner.base_holds_slot = true;
                    return Ok(());
                }
            }
            let Some(idle) = self.idle_candidate(None) else {
                return Err(error(
                    BotComputerErrorCode::Busy,
                    "Building the base computer needs one of the places Bot computers run in, and they're all in use. Stop a Bot's computer in its profile, then try again.",
                ));
            };
            self.stop_vm_runtime(&idle, BotComputerStopReason::Limit, None).await?;
        }
    }

    pub(super) fn release_base_slot(&self) {
        if std::mem::take(&mut self.inner.lock().unwrap().base_holds_slot) {
            self.slot_freed.notify_waiters();
        }
    }

    /// The VMs this launch is using right now: computers starting, running or stopping (Lume reports
    /// a starting VM as running before Aiden holds its connection), and the base while it is built.
    pub(super) async fn vms_in_use(&self) -> Result<HashSet<String>, BotComputerError> {
        let state = self.read_state().await?;
        let inner = self.inner.lock().unwrap();
        let mut names = HashSet::new();
        if inner.setup_task.is_some() || inner.base_holds_slot {
            names.extend([BOT_COMPUTER_BASE_VM.to_owned(), BOT_COMPUTER_STAGING_BASE_VM.to_owned()]);
        }
        for (id, entry) in &inner.runtimes {
            let entry = entry.lock();
            if entry.state == BotComputerRunState::Stopped && entry.start.is_none() && entry.stopping.is_none() {
                continue;
            }
            let connected = entry.connection.as_ref().map(|connection| connection.vm_name.clone());
            names.extend(connected.or_else(|| state.vms.get(id).map(|vm| vm.vm_name.clone())));
        }
        Ok(names)
    }
}
