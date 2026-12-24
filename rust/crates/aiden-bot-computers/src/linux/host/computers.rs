//! Giving Bots computers, and making, renaming, resetting and deleting them.

use super::turns::{Turn, bot_key, vm_key};
use super::{BotComputerHostService, error, invalid, random_hex};
use crate::linux::bot_computer_pool_vm_name;
use crate::linux::shared::{
    BOT_COMPUTER_SHARED_DEFAULT_NAME, BOT_COMPUTER_SHARED_ID, BotComputerAssignTarget, BotComputerDefaultMode,
    BotComputerKind, BotComputerStatus, BotComputerVmStatus, parse_bot_computer_id, parse_bot_computer_name,
};
use crate::linux::store::{BotComputerVmRecord, BotComputersState};
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerStopReason};
use crate::vm_names::{BOT_COMPUTER_BASE_VM, bot_computer_vm_name};

const NO_SUCH_COMPUTER: &str = "That computer doesn't exist.";
const NAME_LENGTH: usize = 64;

/// A computer an assignment made, so undoing that assignment can delete it and nothing else can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedComputer {
    pub computer_id: String,
    pub creation_token: String,
}

/// `assignComputerWithProvenance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotComputerAssignResult {
    pub status: BotComputerStatus,
    pub created_computer: Option<CreatedComputer>,
}

#[derive(Debug, Clone, Default)]
pub struct DeleteComputerOptions {
    /// The person confirmed: delete it even while Bots are on it.
    pub force: bool,
    /// Delete it only if the change that got this token made it.
    pub creation_token: Option<String>,
}

fn no_such_computer() -> BotComputerError {
    error(BotComputerErrorCode::NoComputer, NO_SUCH_COMPUTER)
}

/// At most `length` UTF-16 units of `text`, as names are measured.
fn clipped(text: &str, length: usize) -> &str {
    let mut units = 0;
    let end = text.char_indices().find(|(_, ch)| {
        units += ch.len_utf16();
        units > length
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// The first free name: `Ada's computer`, `Ada's computer 2`, or `Computer 1` with no Bot
/// (`nextDedicatedComputerName`).
fn next_name(state: &BotComputersState, bot_name: Option<&str>) -> String {
    let taken: Vec<String> = state.vms.values().map(|vm| vm.name.to_lowercase()).collect();
    let free = |name: &String| !taken.contains(&name.to_lowercase());
    let own = bot_name.map(str::trim).filter(|name| !name.is_empty()).and_then(|name| {
        let base = clipped(&format!("{name}'s computer"), NAME_LENGTH).to_owned();
        let numbered = |index: u32| {
            let suffix = format!(" {index}");
            format!("{}{suffix}", clipped(&base, NAME_LENGTH - suffix.len()))
        };
        std::iter::once(base.clone()).chain((2..1000).map(numbered)).find(free)
    });
    own.or_else(|| (1..).map(|index: u32| format!("Computer {index}")).find(free)).expect("names never run out")
}

fn new_id(state: &BotComputersState) -> String {
    loop {
        let id = format!("vm-{}", random_hex(6));
        if !state.vms.contains_key(&id) {
            return id;
        }
    }
}

/// Forget that a Bot still needs the note about its removed macOS computer.
pub(super) fn drop_pending_note(state: &mut BotComputersState, bot_id: &str) {
    if let Some(migration) = &mut state.macos_migration {
        migration.pending_migration_notes.retain(|id| id != bot_id);
    }
}

impl BotComputerHostService {
    /// A computer that doesn't exist yet. Cloning fills in the base it came from.
    fn new_record(
        &self,
        id: &str,
        name: String,
        kind: BotComputerKind,
    ) -> Result<BotComputerVmRecord, BotComputerError> {
        Ok(BotComputerVmRecord {
            id: id.to_owned(),
            name,
            kind,
            vm_name: bot_computer_pool_vm_name(id)?,
            base_build: String::new(),
            created_at: 0,
            last_used_at: None,
            guest_driver: None,
            migrated_from_macos: false,
            legacy_owner_bot_id: None,
        })
    }

    /// Make `vm`'s computer anew from the base, under the id, name and VM name it has. The caller
    /// holds the base still with [`Self::begin_copy`].
    pub(super) async fn clone_vm_from_base(
        &self,
        vm: &BotComputerVmRecord,
        assigned: &[String],
        primary: Option<&str>,
        state: &BotComputersState,
    ) -> Result<BotComputerVmRecord, BotComputerError> {
        let record = BotComputerVmRecord {
            base_build: state.setup.base_build.clone().unwrap_or_else(|| self.deps.image.build.clone()),
            created_at: self.now(),
            last_used_at: None,
            guest_driver: state.setup.guest_driver.clone(),
            migrated_from_macos: false,
            ..vm.clone()
        };
        self.shared_dir_for(&record, assigned, primary, true).await?;
        self.delete_vm(&record.vm_name).await?;
        let failed = "Aiden couldn't make the computer from the base. Try again.";
        self.clone_vm(BOT_COMPUTER_BASE_VM, &record.vm_name, failed).await?;
        Ok(record)
    }

    /// Save a computer that was made again, unless it was deleted meanwhile.
    pub(super) async fn replace_record(&self, vm: &BotComputerVmRecord) -> Result<BotComputersState, BotComputerError> {
        let state = self
            .update_state(|state| {
                if let Some(old) = state.vms.get_mut(&vm.id) {
                    old.clone_from(vm);
                }
            })
            .await?;
        self.inner.lock().unwrap().stale.remove(&vm.id);
        Ok(state)
    }

    /// Clone a new computer and save it, on `bot_id` if there is one. The token names this creation.
    async fn make(
        &self,
        vm: &BotComputerVmRecord,
        assigned: &[String],
        bot_id: Option<&str>,
        state: &BotComputersState,
    ) -> Result<(BotComputersState, CreatedComputer), BotComputerError> {
        let copying = self.begin_copy()?;
        let record = self.clone_vm_from_base(vm, assigned, bot_id, state).await?;
        drop(copying);
        let id = record.id.clone();
        let next = self
            .update_state(|state| {
                state.vms.insert(id.clone(), record);
                if let Some(bot_id) = bot_id {
                    state.assignments.insert(bot_id.to_owned(), id.clone());
                }
            })
            .await?;
        let creation_token = random_hex(16);
        let mut inner = self.inner.lock().unwrap();
        inner.stale.remove(&id);
        inner.creation_tokens.insert(id.clone(), creation_token.clone());
        drop(inner);
        Ok((next, CreatedComputer { computer_id: id, creation_token }))
    }

    /// Put a Bot on the shared computer, making it first if there is none.
    async fn put_on_shared(
        &self,
        bot_id: &str,
        turn: &Turn,
    ) -> Result<(BotComputersState, Option<CreatedComputer>), BotComputerError> {
        let _turn = self.turns.enter(vm_key(BOT_COMPUTER_SHARED_ID), Some(turn)).await;
        let state = self.read_state().await?;
        let existing = state.vms.get(BOT_COMPUTER_SHARED_ID);
        let mut assigned = state.bots_on(BOT_COMPUTER_SHARED_ID);
        assigned.push(bot_id.to_owned());
        if let Some(vm) = existing.filter(|vm| !vm.migrated_from_macos) {
            self.shared_dir_for(vm, &assigned, Some(bot_id), false).await?;
            return Ok((self.assign(bot_id, BOT_COMPUTER_SHARED_ID).await?, None));
        }
        self.ensure_base(&state)?;
        let name = existing.map_or(BOT_COMPUTER_SHARED_DEFAULT_NAME, |vm| &vm.name).to_owned();
        let vm = self.new_record(BOT_COMPUTER_SHARED_ID, name, BotComputerKind::Shared)?;
        let (state, created) = self.make(&vm, &assigned, Some(bot_id), &state).await?;
        Ok((state, Some(created)))
    }

    async fn assign(&self, bot_id: &str, computer_id: &str) -> Result<BotComputersState, BotComputerError> {
        self.update_state(|state| {
            state.assignments.insert(bot_id.to_owned(), computer_id.to_owned());
        })
        .await
    }

    /// The Bot is leaving a computer: it loses its turn there, and any take-over it asked for ends.
    fn leave(&self, computer_id: Option<&String>, bot_id: &str) {
        if let Some(computer_id) = computer_id {
            self.revoke_lease(computer_id, bot_id, "The Bot was reassigned to another computer.");
            self.control.forget(bot_id);
        }
    }

    async fn bot_name(&self, bot_id: &str) -> Option<String> {
        self.deps.bot_name.as_ref()?.bot_name(bot_id).await.ok()
    }

    /// Give a Bot a computer, of the kind Settings chose. One that has a computer keeps it.
    pub async fn give(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError> {
        self.ensure_supported()?;
        let (host, bot_id) = (self.clone(), bot_id.to_owned());
        self.to_the_end(async move {
            let turn = host.turns.enter(bot_key(&bot_id), None).await;
            let state = host.read_state().await?;
            if let Some(existing) = host.computer_status(&bot_id, &state) {
                return Ok(existing);
            }
            host.ensure_base(&state)?;
            let state = match state.settings.default_computer_mode {
                BotComputerDefaultMode::Shared => host.put_on_shared(&bot_id, &turn).await?.0,
                BotComputerDefaultMode::Dedicated => {
                    let own = bot_computer_vm_name(&bot_id).map_err(invalid)?;
                    let name = next_name(&state, host.bot_name(&bot_id).await.as_deref());
                    let vm = if state.vms.contains_key(&own) {
                        host.new_record(&new_id(&state), name, BotComputerKind::Dedicated)?
                    } else {
                        BotComputerVmRecord {
                            vm_name: own.clone(),
                            legacy_owner_bot_id: Some(bot_id.clone()),
                            ..host.new_record(&own, name, BotComputerKind::Dedicated)?
                        }
                    };
                    host.make(&vm, std::slice::from_ref(&bot_id), Some(&bot_id), &state).await?.0
                }
            };
            host.emit(None);
            match host.computer_status(&bot_id, &state) {
                Some(status) => Ok(status),
                None => Err(host.no_computer(&bot_id).await),
            }
        })
        .await
    }

    pub async fn assign_computer(
        &self,
        bot_id: &str,
        target: BotComputerAssignTarget,
    ) -> Result<BotComputerStatus, BotComputerError> {
        Ok(self.assign_computer_with_provenance(bot_id, target).await?.status)
    }

    /// Put a Bot on another computer, and say whether that made one. The Bot's files stay on the old
    /// computer: a switch never deletes any.
    pub async fn assign_computer_with_provenance(
        &self,
        bot_id: &str,
        target: BotComputerAssignTarget,
    ) -> Result<BotComputerAssignResult, BotComputerError> {
        self.ensure_supported()?;
        let target = match target {
            BotComputerAssignTarget::Shared => target,
            BotComputerAssignTarget::Existing { computer_id } => {
                BotComputerAssignTarget::Existing { computer_id: parse_bot_computer_id(&computer_id).map_err(invalid)? }
            }
            BotComputerAssignTarget::New { name } => BotComputerAssignTarget::New {
                name: name.as_deref().map(parse_bot_computer_name).transpose().map_err(invalid)?,
            },
        };
        let (host, bot_id) = (self.clone(), bot_id.to_owned());
        self.to_the_end(async move { host.assign_in_turn(&bot_id, target).await }).await
    }

    async fn assign_in_turn(
        &self,
        bot_id: &str,
        target: BotComputerAssignTarget,
    ) -> Result<BotComputerAssignResult, BotComputerError> {
        let turn = self.turns.enter(bot_key(bot_id), None).await;
        let state = self.read_state().await?;
        let old = state.assignments.get(bot_id);
        let (computer_id, created) = match target {
            BotComputerAssignTarget::Shared => {
                if old.is_some_and(|id| id == BOT_COMPUTER_SHARED_ID)
                    && let Some(status) = self.computer_status(bot_id, &state)
                {
                    return Ok(BotComputerAssignResult { status, created_computer: None });
                }
                self.ensure_base(&state)?;
                self.leave(old, bot_id);
                let (next, created) = self.put_on_shared(bot_id, &turn).await?;
                if let Some(old) = old {
                    self.release_empty_scope(old, &next);
                }
                (BOT_COMPUTER_SHARED_ID.to_owned(), created)
            }
            BotComputerAssignTarget::Existing { computer_id } => {
                self.put_on_existing(bot_id, &computer_id, &turn).await?;
                (computer_id, None)
            }
            BotComputerAssignTarget::New { name } => {
                self.ensure_base(&state)?;
                self.leave(old, bot_id);
                let name = match name {
                    Some(name) => name,
                    None => next_name(&state, self.bot_name(bot_id).await.as_deref()),
                };
                let vm = self.new_record(&new_id(&state), name, BotComputerKind::Dedicated)?;
                let (next, created) = self.make(&vm, &[bot_id.to_owned()], Some(bot_id), &state).await?;
                if let Some(old) = old {
                    self.release_empty_scope(old, &next);
                }
                (vm.id, Some(created))
            }
        };
        // A Delete of that computer asked for meanwhile takes its turn first.
        let state = {
            let _turn = self.turns.enter(vm_key(&computer_id), Some(&turn)).await;
            self.read_state().await?
        };
        let status = self.computer_status(bot_id, &state).filter(|status| status.computer_id == computer_id);
        let status = status.ok_or_else(|| error(BotComputerErrorCode::NoComputer, "That computer was deleted."))?;
        let created_computer = created.filter(|created| self.made_by(&computer_id, &created.creation_token));
        self.emit(None);
        Ok(BotComputerAssignResult { status, created_computer })
    }

    fn made_by(&self, computer_id: &str, creation_token: &str) -> bool {
        self.inner.lock().unwrap().creation_tokens.get(computer_id).is_some_and(|token| token == creation_token)
    }

    async fn put_on_existing(&self, bot_id: &str, computer_id: &str, turn: &Turn) -> Result<(), BotComputerError> {
        let _turn = self.turns.enter(vm_key(computer_id), Some(turn)).await;
        let state = self.read_state().await?;
        let vm = state.vms.get(computer_id).ok_or_else(no_such_computer)?;
        let old = state.assignments.get(bot_id);
        if old.is_some_and(|id| id == computer_id) {
            return Ok(());
        }
        self.leave(old, bot_id);
        let mut assigned = state.bots_on(computer_id);
        assigned.push(bot_id.to_owned());
        self.shared_dir_for(vm, &assigned, Some(bot_id), false).await?;
        let next = self.assign(bot_id, computer_id).await?;
        if let Some(old) = old {
            self.release_empty_scope(old, &next);
        }
        Ok(())
    }

    /// Make a computer no Bot is on yet.
    pub async fn create_computer(&self, name: Option<&str>) -> Result<BotComputerVmStatus, BotComputerError> {
        self.ensure_supported()?;
        let name = name.map(parse_bot_computer_name).transpose().map_err(invalid)?;
        let id = new_id(&self.read_state().await?);
        let host = self.clone();
        self.to_the_end(async move {
            let _turn = host.turns.enter(vm_key(&id), None).await;
            let state = host.read_state().await?;
            host.ensure_base(&state)?;
            let name = name.unwrap_or_else(|| next_name(&state, None));
            let vm = host.new_record(&id, name, BotComputerKind::Dedicated)?;
            let (state, _) = host.make(&vm, &[], None, &state).await?;
            host.emit(None);
            host.status_of(&id, &state)
        })
        .await
    }

    fn status_of(&self, computer_id: &str, state: &BotComputersState) -> Result<BotComputerVmStatus, BotComputerError> {
        state.vms.get(computer_id).map(|vm| self.vm_status(vm, state, None)).ok_or_else(no_such_computer)
    }

    pub async fn rename_computer(
        &self,
        computer_id: &str,
        name: &str,
    ) -> Result<BotComputerVmStatus, BotComputerError> {
        let id = parse_bot_computer_id(computer_id).map_err(invalid)?;
        let name = parse_bot_computer_name(name).map_err(invalid)?;
        let _turn = self.turns.enter(vm_key(&id), None).await;
        if !self.read_state().await?.vms.contains_key(&id) {
            return Err(no_such_computer());
        }
        let state = self
            .update_state(|state| {
                if let Some(vm) = state.vms.get_mut(&id) {
                    vm.name = name;
                }
            })
            .await?;
        self.emit(None);
        self.status_of(&id, &state)
    }

    pub async fn delete_computer(
        &self,
        computer_id: &str,
        options: DeleteComputerOptions,
    ) -> Result<(), BotComputerError> {
        let id = parse_bot_computer_id(computer_id).map_err(invalid)?;
        let host = self.clone();
        self.to_the_end(async move {
            let _turn = host.turns.enter(vm_key(&id), None).await;
            let state = host.read_state().await?;
            let vm = state.vms.get(&id).ok_or_else(no_such_computer)?;
            let name = &vm.name;
            let busy = |why: String| Err(error(BotComputerErrorCode::Busy, format!("{name} {why}")));
            if options.creation_token.as_deref().is_some_and(|token| !host.made_by(&id, token)) {
                return busy("was not created by this change.".to_owned());
            }
            let assigned = state.bots_on(&id);
            if !assigned.is_empty() && !options.force {
                let bots = if assigned.len() == 1 { "1 Bot".to_owned() } else { format!("{} Bots", assigned.len()) };
                return busy(format!("is still assigned to {bots}. Reassign or confirm deletion first."));
            }
            let in_use = host.existing_runtime(&id).is_some_and(|entry| {
                let entry = entry.lock();
                entry.active_bot_id.is_some() || entry.start.is_some() || !entry.waiters.is_empty()
            });
            if in_use && !options.force {
                return busy("is currently in use. Wait for the Bot to finish or confirm deletion.".to_owned());
            }
            host.clear_queue(&id, &format!("{name} was deleted."), true);
            host.stop_vm_runtime(&id, BotComputerStopReason::Person, None).await?;
            host.delete_vm(&vm.vm_name).await?;
            host.remove_computer_dir(&id);
            host.update_state(|state| {
                state.vms.shift_remove(&id);
                state.assignments.retain(|_, computer_id| *computer_id != id);
            })
            .await?;
            host.forget_computer(&id);
            for bot_id in &assigned {
                host.activity.set(bot_id, None);
            }
            host.emit(None);
            Ok(())
        })
        .await
    }

    /// Drop everything held in memory about a deleted computer.
    fn forget_computer(&self, computer_id: &str) {
        let entry = {
            let mut inner = self.inner.lock().unwrap();
            inner.creation_tokens.remove(computer_id);
            inner.stale.remove(computer_id);
            inner.runtimes.shift_remove(computer_id)
        };
        if let Some(entry) = entry {
            entry.lock().disarm_idle();
        }
        self.control.forget_scope(computer_id);
    }

    /// Replace a computer with a fresh copy of the base. `force` takes it from the Bot using it.
    pub async fn reset_computer(
        &self,
        computer_id: &str,
        force: bool,
    ) -> Result<BotComputerVmStatus, BotComputerError> {
        self.ensure_supported()?;
        let id = parse_bot_computer_id(computer_id).map_err(invalid)?;
        let host = self.clone();
        self.to_the_end(async move { host.reset_in_turn(&id, force, None).await }).await
    }

    async fn reset_in_turn(
        &self,
        id: &str,
        force: bool,
        parent: Option<&Turn>,
    ) -> Result<BotComputerVmStatus, BotComputerError> {
        let _turn = self.turns.enter(vm_key(id), parent).await;
        let state = self.read_state().await?;
        let vm = state.vms.get(id).ok_or_else(no_such_computer)?;
        self.ensure_base(&state)?;
        let in_use = self.existing_runtime(id).is_some_and(|entry| entry.lock().active_bot_id.is_some());
        if in_use && !force {
            return Err(error(
                BotComputerErrorCode::Busy,
                format!("{} is currently in use. Wait for the Bot to finish before resetting it.", vm.name),
            ));
        }
        // Before anything is deleted, so an Update base can't take the base away in between.
        let copying = self.begin_copy()?;
        self.clear_queue(id, &format!("{} is being reset.", vm.name), force);
        if force {
            self.control.forget_scope(id);
        }
        self.stop_vm_runtime(id, BotComputerStopReason::Person, None).await?;
        self.delete_vm(&vm.vm_name).await?;
        let assigned = state.bots_on(id);
        let fresh = self.clone_vm_from_base(vm, &assigned, assigned.first().map(String::as_str), &state).await?;
        drop(copying);
        let state = self.replace_record(&fresh).await?;
        self.inner.lock().unwrap().creation_tokens.remove(id);
        self.emit_vm(id);
        Ok(self.vm_status(&fresh, &state, None))
    }

    /// Reset the computer a Bot is on, whoever else is on it too.
    pub async fn reset(&self, bot_id: &str, force: bool) -> Result<BotComputerStatus, BotComputerError> {
        self.ensure_supported()?;
        let (host, bot_id) = (self.clone(), bot_id.to_owned());
        self.to_the_end(async move {
            let turn = host.turns.enter(bot_key(&bot_id), None).await;
            // Read in its turn: a Delete or Remove everything asked for first has finished.
            let state = host.read_state().await?;
            let Some(vm) = state.computer_of(&bot_id) else {
                return Err(host.no_computer(&bot_id).await);
            };
            host.reset_in_turn(&vm.id, force, Some(&turn)).await?;
            match host.computer_status(&bot_id, &host.read_state().await?) {
                Some(status) => Ok(status),
                None => Err(host.no_computer(&bot_id).await),
            }
        })
        .await
    }

    /// The Bot is being deleted. Its own computer goes with it; one that others may use loses only
    /// the Bot's folder.
    pub async fn delete_for_bot(&self, bot_id: &str) -> Result<(), BotComputerError> {
        let (host, bot_id) = (self.clone(), bot_id.to_owned());
        self.to_the_end(async move {
            let turn = host.turns.enter(bot_key(&bot_id), None).await;
            let state = host.read_state().await?;
            let Some(vm) = state.computer_of(&bot_id) else {
                host.delete_unrecorded(&bot_id, &state).await?;
                host.activity.set(&bot_id, None);
                host.emit(Some(&bot_id));
                return Ok(());
            };
            host.delete_bot_on(&bot_id, &vm.id, &turn).await?;
            host.activity.set(&bot_id, None);
            host.emit(None);
            Ok(())
        })
        .await
    }

    /// A clone that never reached the state file can still exist under the Bot's own name. That guess
    /// never holds up deleting a Bot with no computer, even when Lume can't run.
    async fn delete_unrecorded(&self, bot_id: &str, state: &BotComputersState) -> Result<(), BotComputerError> {
        let guess = bot_computer_vm_name(bot_id).map_err(invalid)?;
        // Another Bot may have been put on the computer once made for this one.
        if !state.vms.values().any(|vm| vm.vm_name == guess)
            && let Err(failed) = self.delete_vm(&guess).await
        {
            self.log("Deleting a VM no record names did not finish.", Some(&failed.message));
        }
        let pending = state.macos_migration.as_ref();
        if pending.is_some_and(|migration| migration.pending_migration_notes.iter().any(|id| id == bot_id)) {
            self.update_state(|state| drop_pending_note(state, bot_id)).await?;
        }
        self.control.forget(bot_id);
        Ok(())
    }

    async fn delete_bot_on(&self, bot_id: &str, computer_id: &str, turn: &Turn) -> Result<(), BotComputerError> {
        let _turn = self.turns.enter(vm_key(computer_id), Some(turn)).await;
        let state = self.read_state().await?;
        let Some(vm) = state.computer_of(bot_id) else {
            self.control.forget(bot_id);
            return Ok(());
        };
        let id = &vm.id;
        if vm.kind == BotComputerKind::Dedicated && state.bots_on(id).iter().all(|other| other == bot_id) {
            self.clear_queue(id, &format!("{} was deleted.", vm.name), true);
            if let Err(failed) = self.stop_vm_runtime(id, BotComputerStopReason::Quit, Some(bot_id)).await {
                self.log("Stopping a deleted Bot's computer did not finish.", Some(&failed.message));
            }
            self.delete_vm(&vm.vm_name).await?;
            self.remove_computer_dir(id);
            self.update_state(|state| {
                state.assignments.shift_remove(bot_id);
                state.vms.shift_remove(id);
                drop_pending_note(state, bot_id);
            })
            .await?;
            self.forget_computer(id);
            return Ok(());
        }
        self.revoke_lease(id, bot_id, "The Bot was removed from this computer.");
        self.control.forget(bot_id);
        let next = self
            .update_state(|state| {
                state.assignments.shift_remove(bot_id);
                drop_pending_note(state, bot_id);
            })
            .await?;
        self.release_empty_scope(id, &next);
        self.remove_bot_dir(id, bot_id).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(names: &[&str]) -> BotComputersState {
        let mut state = BotComputersState::default();
        for (index, name) in names.iter().enumerate() {
            let id = format!("vm-{index}");
            let vm = BotComputerVmRecord {
                id: id.clone(),
                name: (*name).to_owned(),
                kind: BotComputerKind::Dedicated,
                vm_name: id.clone(),
                base_build: String::new(),
                created_at: 0,
                last_used_at: None,
                guest_driver: None,
                migrated_from_macos: false,
                legacy_owner_bot_id: None,
            };
            state.vms.insert(id, vm);
        }
        state
    }

    #[test]
    fn a_new_computer_takes_the_first_free_name() {
        assert_eq!(next_name(&named(&[]), Some(" Ada ")), "Ada's computer");
        assert_eq!(next_name(&named(&["ADA's computer", "Ada's computer 2"]), Some("Ada")), "Ada's computer 3");
        assert_eq!(next_name(&named(&["computer 1"]), None), "Computer 2");
        assert_eq!(next_name(&named(&["computer 1"]), Some("  ")), "Computer 2");
    }

    #[test]
    fn a_long_name_is_cut_without_splitting_a_character() {
        let long = "🦊".repeat(40);
        let first = next_name(&named(&[]), Some(&long));
        assert_eq!(first, "🦊".repeat(32));
        let second = next_name(&named(&[&first]), Some(&long));
        assert_eq!(second, format!("{} 2", "🦊".repeat(31)));
        assert!(second.encode_utf16().count() <= NAME_LENGTH);
    }
}
