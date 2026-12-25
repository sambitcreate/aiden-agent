//! What Settings and Bot profiles show. Nothing here starts a VM or downloads anything.

use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

use super::{BotComputerHostService, DiskUse};
use crate::release::{
    BOT_COMPUTER_LINUX_BASE_DISK_RESERVE_BYTES, BOT_COMPUTER_LINUX_BASE_SIZE_BYTES, BOT_COMPUTER_LINUX_MEMORY_BYTES,
};
use crate::resources::allocated_bytes;
use crate::shared::{
    BOT_COMPUTER_SHARED_ID, BotComputerKind, BotComputerRunState, BotComputerSetupState, BotComputerStatus,
    BotComputerUnsupportedReason, BotComputerVmStatus, BotComputersMigrationNotice, BotComputersRequirements,
    BotComputersStatus,
};
use crate::store::{BotComputerGuestOs, BotComputerVmRecord, BotComputersState};
use crate::types::BotComputerError;

static LINUX_BUILD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\d{8}-\d+\z").expect("base build regex"));
const DISK_USE_FRESH_MS: u64 = 30_000;
const DISK_USE_ENTRIES: usize = 20_000;

/// Whether a base was made from Debian. macOS builds look like `25A354`.
pub(super) fn is_linux_build(build: &str) -> bool {
    LINUX_BUILD.is_match(build)
}

/// Whether there is a Linux base to make computers from.
pub(super) fn ready(state: &BotComputersState) -> bool {
    let linux = state.setup.guest_os == Some(BotComputerGuestOs::Linux);
    state.setup.base_build.as_deref().is_some_and(|build| linux || is_linux_build(build))
}

/// Whether a record stands for a macOS computer: removed, or about to be (`isLegacyMacosVmRecord`).
pub(super) fn is_legacy(vm: &BotComputerVmRecord, state: &BotComputersState) -> bool {
    vm.migrated_from_macos
        || (state.setup.guest_os != Some(BotComputerGuestOs::Linux)
            && !vm.base_build.is_empty()
            && !is_linux_build(&vm.base_build))
}

fn outdated(vm: &BotComputerVmRecord, state: &BotComputersState) -> bool {
    !is_legacy(vm, state) && ready(state) && Some(&vm.base_build) != state.setup.base_build.as_ref()
}

/// The parts of a runtime a status shows.
#[derive(Default)]
struct Now {
    state: Option<BotComputerRunState>,
    active_bot_id: Option<String>,
    queued_bot_ids: Vec<String>,
    last_used_at: Option<u64>,
}

impl BotComputerHostService {
    fn now_on(&self, computer_id: &str) -> Now {
        let mut now = self.existing_runtime(computer_id).map_or_else(Now::default, |entry| {
            let entry = entry.lock();
            Now {
                state: Some(entry.state),
                active_bot_id: entry.active_bot_id.clone(),
                queued_bot_ids: entry.waiters.iter().map(|waiter| waiter.bot_id.clone()).collect(),
                last_used_at: entry.last_used_at,
            }
        });
        if self.is_stale(computer_id) {
            now.state = Some(BotComputerRunState::Stale);
        }
        now
    }

    fn current_setup(&self, state: &BotComputersState) -> BotComputerSetupState {
        let support = (self.deps.support)();
        if !support.ok {
            return BotComputerSetupState::Unsupported {
                reason: support.reason.unwrap_or(BotComputerUnsupportedReason::Platform),
            };
        }
        if self.deps.set_up_off {
            return BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff };
        }
        if let Some(setup) = self.inner.lock().unwrap().setup_state.clone() {
            return setup;
        }
        match state.setup.base_build.clone().filter(|_| ready(state)) {
            Some(base_build) => BotComputerSetupState::Ready {
                base_version: state.setup.base_version.clone().unwrap_or_else(|| self.deps.image.version.clone()),
                update_available: base_build != self.deps.image.build,
                base_build,
                element_control: None,
            },
            None => BotComputerSetupState::NotSetUp,
        }
    }

    pub(super) fn vm_status(
        &self,
        vm: &BotComputerVmRecord,
        state: &BotComputersState,
        disk_used_bytes: Option<u64>,
    ) -> BotComputerVmStatus {
        let now = self.now_on(&vm.id);
        let assigned_bot_ids = state.bots_on(&vm.id);
        let activity = now.active_bot_id.iter().chain(&assigned_bot_ids).find_map(|bot_id| self.activity.get(bot_id));
        BotComputerVmStatus {
            id: vm.id.clone(),
            name: vm.name.clone(),
            kind: vm.kind,
            vm_name: vm.vm_name.clone(),
            state: now.state.unwrap_or(BotComputerRunState::Stopped),
            base_build: vm.base_build.clone(),
            outdated: outdated(vm, state),
            assigned_bot_ids,
            active_bot_id: now.active_bot_id,
            queued_bot_ids: now.queued_bot_ids,
            disk_used_bytes,
            last_used_at: now.last_used_at.or(vm.last_used_at),
            controller: self.control.controller_for_scope(&vm.id),
            activity,
        }
    }

    pub(super) fn computer_status(&self, bot_id: &str, state: &BotComputersState) -> Option<BotComputerStatus> {
        let vm = state.computer_of(bot_id)?;
        let now = self.now_on(&vm.id);
        let activity =
            self.activity.get(bot_id).or_else(|| now.active_bot_id.as_deref().and_then(|id| self.activity.get(id)));
        Some(BotComputerStatus {
            bot_id: bot_id.to_owned(),
            vm_name: vm.vm_name.clone(),
            computer_id: vm.id.clone(),
            computer_name: vm.name.clone(),
            shared: vm.kind == BotComputerKind::Shared || state.bots_on(&vm.id).len() > 1,
            state: now.state.unwrap_or(BotComputerRunState::Stopped),
            base_build: vm.base_build.clone(),
            outdated: outdated(vm, state),
            last_used_at: now.last_used_at.or(vm.last_used_at),
            controller: self.control.controller_for_scope(&vm.id),
            activity,
            queue_position: now.queued_bot_ids.iter().position(|id| id == bot_id).map(|at| at + 1),
            active_bot_id: now.active_bot_id,
        })
    }

    /// How much disk everything takes, and each computer. Walked off this thread, and kept until
    /// something changes.
    async fn disk_use(&self, state: &BotComputersState) -> (u64, HashMap<String, u64>) {
        let now = self.now();
        if let Some(known) = &self.inner.lock().unwrap().disk_use
            && now.saturating_sub(known.at) < DISK_USE_FRESH_MS
        {
            return (known.total_bytes, known.by_computer.clone());
        }
        let root = self.deps.root.clone();
        let vms: Vec<_> = state.vms.values().map(|vm| (vm.id.clone(), self.dirs.vms.join(&vm.vm_name))).collect();
        let walked = tokio::task::spawn_blocking(move || {
            let total = allocated_bytes(&root, DISK_USE_ENTRIES);
            let used = |(id, dir): (String, std::path::PathBuf)| {
                dir.exists().then(|| (id, allocated_bytes(&dir, DISK_USE_ENTRIES)))
            };
            (total, vms.into_iter().filter_map(used).collect::<HashMap<_, _>>())
        });
        let (total_bytes, by_computer) = walked.await.unwrap_or_default();
        self.inner.lock().unwrap().disk_use = Some(DiskUse { at: now, total_bytes, by_computer: by_computer.clone() });
        (total_bytes, by_computer)
    }

    pub async fn status(&self) -> Result<BotComputersStatus, BotComputerError> {
        let state = self.read_state().await?;
        let free_disk_bytes = self.deps.resources.free_disk_bytes(&self.deps.root).await.ok();
        let max_running_limit = self.max_running_limit().await;
        let (disk_used_bytes, by_computer) = self.disk_use(&state).await;
        let mut vms: Vec<&BotComputerVmRecord> = state.vms.values().collect();
        vms.sort_by_key(|vm| (vm.id != BOT_COMPUTER_SHARED_ID, vm.created_at));
        let notice = state.macos_migration.as_ref();
        let notice = notice.filter(|migration| migration.completed_at.is_some() && !migration.notice_dismissed);
        let image = &self.deps.image;
        Ok(BotComputersStatus {
            setup: self.current_setup(&state),
            settings: state.settings,
            disk_used_bytes,
            free_disk_bytes,
            vms: vms.into_iter().map(|vm| self.vm_status(vm, &state, by_computer.get(&vm.id).copied())).collect(),
            computers: state.assignments.keys().filter_map(|bot_id| self.computer_status(bot_id, &state)).collect(),
            requirements: BotComputersRequirements {
                download_bytes: image.bytes,
                base_disk_bytes: BOT_COMPUTER_LINUX_BASE_SIZE_BYTES,
                setup_free_bytes: image.bytes + BOT_COMPUTER_LINUX_BASE_DISK_RESERVE_BYTES,
                memory_per_computer_bytes: BOT_COMPUTER_LINUX_MEMORY_BYTES,
                base_version: image.version.clone(),
                max_running_limit,
            },
            migration_notice: notice
                .map(|migration| BotComputersMigrationNotice { freed_bytes: migration.freed_bytes }),
        })
    }

    /// Whether a base is set up on a Mac that can run one (`baseReady`). True while Set up is off
    /// too: a Bot whose saved access names its computer keeps that access and goes on working.
    pub async fn base_ready(&self) -> bool {
        (self.deps.support)().ok && self.read_state().await.is_ok_and(|state| ready(&state))
    }

    /// Whether any computer may start here. No Bot is offered one otherwise.
    pub fn may_start(&self) -> bool {
        self.ensure_supported().is_ok()
    }

    /// One Bot's computer, if it has one.
    pub async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        self.computer_status(bot_id, &self.read_state().await.ok()?)
    }
}
