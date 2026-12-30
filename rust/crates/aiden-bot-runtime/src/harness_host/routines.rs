//! The harnesses of a Bot's conversations: its own, and one for each of its routines (`openRoutine`,
//! `suspendTargets`, `interruptedRoutines` and `destroyRoutine` in
//! `main/services/bot-runtime/harness-host.ts`).

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::OwnedMutexGuard;

use super::routine_files::{routine_directory_name, routine_ids};
use super::{
    BOT_ROUTINES_DIR, BotHarnessHost, BotHarnessHostError, BotSuspendOutcome, DEFAULT_BOT_SUSPEND_TIMEOUT_MS,
    DESTROY_ABORT_TIMEOUT_MS, SessionSlot, assert_slot, bot_directory_name, bot_id_from_directory_name,
    remove_busy_dir, remove_dir,
};
use crate::pi_session::has_unfinished_input;
use crate::profile_lock::{ProfileLockResult, acquire_bot_profile_lock};

/// A routine whose own conversation has unfinished work, found by [`BotHarnessHost::interrupted_routines`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineInterruption {
    pub bot_id: String,
    pub routine_id: String,
    pub submission_id: String,
}

/// Removes the conversation of a routine that is gone while no Bots run in this process, as when
/// `aiden schedule remove` changes the schedule of a server that is off.
pub fn remove_closed_routine(profile_dir: &Path, slot: &SessionSlot) -> Result<(), BotHarnessHostError> {
    let Some(routine) = slot.routine_id() else { return Ok(()) };
    let bots_dir = profile_dir.join("bots");
    let folder = bots_dir.join(bot_directory_name(slot.bot_id())?).join(BOT_ROUTINES_DIR);
    let folder = folder.join(routine_directory_name(routine)?);
    if !folder.exists() {
        return Ok(());
    }
    match acquire_bot_profile_lock(&bots_dir).map_err(|error| BotHarnessHostError::Io(error.to_string()))? {
        ProfileLockResult::Ok(_held) => remove_dir(&folder),
        ProfileLockResult::Refused { .. } => Err(BotHarnessHostError::HeldElsewhere),
    }
}

impl BotHarnessHost {
    pub(super) fn slot_dir(&self, slot: &SessionSlot) -> Result<PathBuf, BotHarnessHostError> {
        let bot = self.bot_dir(slot.bot_id())?;
        Ok(match slot.routine_id() {
            Some(routine) => bot.join(BOT_ROUTINES_DIR).join(routine_directory_name(routine)?),
            None => bot,
        })
    }

    /// Nobody else reads what a Bot and its routines say.
    pub(super) fn create_slot_dir(&self, slot: &SessionSlot) -> Result<(), BotHarnessHostError> {
        let dir = self.slot_dir(slot)?;
        let mut folder = std::fs::DirBuilder::new();
        folder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.create(&dir).map_err(|e| BotHarnessHostError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    /// Whether the conversation is gone for good, with its Bot or on its own.
    pub(super) fn is_deleted(&self, slot: &SessionSlot) -> bool {
        let deleted = self.inner.deleted.lock().unwrap_or_else(|e| e.into_inner());
        deleted.contains(slot) || deleted.contains(&SessionSlot::main(slot.bot_id()))
    }

    /// Whether this conversation has an open harness.
    pub fn is_slot_open(&self, slot: &SessionSlot) -> bool {
        self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).contains_key(slot)
    }

    /// The routines of `bot_id` with an open harness.
    pub fn open_routines(&self, bot_id: &str) -> Vec<SessionSlot> {
        let open = self.inner.open.lock().unwrap_or_else(|e| e.into_inner());
        open.keys().filter(|slot| !slot.is_main() && slot.bot_id() == bot_id).cloned().collect()
    }

    /// Whether the conversation has a file or is open, without opening it.
    pub fn has_session(&self, slot: &SessionSlot) -> Result<bool, BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        assert_slot(slot)?;
        if self.is_deleted(slot) {
            return Ok(false);
        }
        if self.is_slot_open(slot) {
            return Ok(true);
        }
        match std::fs::metadata(self.session_file(slot)?) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(BotHarnessHostError::Io(error.to_string())),
        }
    }

    /// Whether the conversation has a folder, also one without a file.
    pub fn has_folder(&self, slot: &SessionSlot) -> bool {
        self.slot_dir(slot).is_ok_and(|dir| dir.exists())
    }

    /// Startup scan: the routines whose conversation an earlier run of the app left unfinished. A file
    /// is opened only when it has such work. One that can't be read is reported and stays: whoever needs
    /// it next moves it aside.
    pub async fn interrupted_routines(&self) -> Result<Vec<BotRoutineInterruption>, BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        if !self.inner.bots_dir.exists() {
            return Ok(Vec::new());
        }
        self.hold_profile()?;
        let mut found = Vec::new();
        for bot_id in self.list_bot_directories()?.iter().filter_map(|name| bot_id_from_directory_name(name)) {
            for slot in self.closed_routines(&bot_id).await? {
                if self.inner.shut_down.load(Ordering::SeqCst) {
                    return Err(BotHarnessHostError::Closed);
                }
                let Some(routine_id) = slot.routine_id().map(str::to_owned) else { continue };
                match self.inspect_slot(&slot).await {
                    Ok(inspection) => {
                        if let Some(submission_id) = inspection.interrupted_submissions.into_iter().next() {
                            found.push(BotRoutineInterruption { bot_id: bot_id.clone(), routine_id, submission_id });
                        }
                    }
                    Err(BotHarnessHostError::Closed) => return Err(BotHarnessHostError::Closed),
                    Err(BotHarnessHostError::Deleted(_)) => {}
                    Err(error) => self.report(&slot, &error.to_string()),
                }
            }
        }
        Ok(found)
    }

    /// The routines of `bot_id` that nobody opened since the start and whose file has unfinished work.
    async fn closed_routines(&self, bot_id: &str) -> Result<Vec<SessionSlot>, BotHarnessHostError> {
        let folder = self.bot_dir(bot_id)?.join(BOT_ROUTINES_DIR);
        let mut slots = Vec::new();
        for routine in routine_ids(&folder).map_err(|error| BotHarnessHostError::Io(error.to_string()))? {
            let slot = SessionSlot::of(bot_id, Some(&routine));
            if self.is_slot_open(&slot) || !self.has_session(&slot).unwrap_or(false) {
                continue;
            }
            let session = self.session_file(&slot)?;
            let read = tokio::task::spawn_blocking(move || has_unfinished_input(&session)).await;
            match read.map_err(|error| BotHarnessHostError::Io(error.to_string()))? {
                Ok(true) => slots.push(slot),
                Ok(false) => {}
                Err(error) => {
                    self.report(&slot, &format!("A routine's saved conversation could not be read: {error}"));
                }
            }
        }
        Ok(slots)
    }

    /// Suspend a Bot's harness and those of its routines (close while keeping any active turn
    /// `placed`/interrupted). One bound for all of them.
    pub async fn suspend(
        &self,
        bot_id: &str,
        timeout_ms: Option<u64>,
    ) -> Result<BotSuspendOutcome, BotHarnessHostError> {
        let mut slots = self.open_routines(bot_id);
        slots.push(SessionSlot::main(bot_id));
        self.suspend_slots(slots, timeout_ms).await
    }

    /// Suspend one conversation's harness and no other.
    pub async fn suspend_slot(
        &self,
        slot: &SessionSlot,
        timeout_ms: Option<u64>,
    ) -> Result<BotSuspendOutcome, BotHarnessHostError> {
        self.suspend_slots(vec![slot.clone()], timeout_ms).await
    }

    async fn suspend_slots(
        &self,
        mut slots: Vec<SessionSlot>,
        timeout_ms: Option<u64>,
    ) -> Result<BotSuspendOutcome, BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        slots.iter().try_for_each(assert_slot)?;
        slots.retain(|slot| self.is_slot_open(slot));
        let Some(first) = slots.first().cloned() else { return Ok(BotSuspendOutcome::NotOpen) };
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_BOT_SUSPEND_TIMEOUT_MS));
        let closing = slots.into_iter().map(|slot| {
            let host = self.clone();
            tokio::spawn(async move {
                let lock = host.slot_lock(&slot);
                let _guard = lock.lock().await;
                host.close_entry_locked(&slot).await
            })
        });
        // Each goes on closing on its own, whatever the others do.
        let closing: Vec<_> = closing.collect();
        let all = async {
            let mut failed = None;
            for one in closing {
                match one.await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => failed = failed.or(Some(error)),
                    Err(error) => {
                        let error = format!("The Bot's session did not close: {error}");
                        failed = failed.or(Some(BotHarnessHostError::Io(error)));
                    }
                }
            }
            failed.map_or(Ok(BotSuspendOutcome::Closed), Err)
        };
        match tokio::time::timeout(timeout, all).await {
            Ok(outcome) => outcome,
            Err(_) => {
                let bound = timeout.as_millis();
                self.report(&first, &format!("The Bot's session did not close within {bound} ms; it keeps closing."));
                Ok(BotSuspendOutcome::TimedOut)
            }
        }
    }

    /// Stop the shortening and the live run of a conversation that goes away, and close it. The guard
    /// keeps it closed. Both waits are bounded: a tool that ignores its signal cannot block deletion.
    pub(super) async fn end_harness(&self, slot: &SessionSlot) -> OwnedMutexGuard<()> {
        self.cancel_compaction(slot).await;
        let guard = self.slot_lock(slot).lock_owned().await;
        self.cancel_compaction(slot).await;
        let open = self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).get(slot).map(|e| e.conversation.clone());
        if let Some(conversation) = open {
            let bound = Duration::from_millis(DESTROY_ABORT_TIMEOUT_MS);
            if tokio::time::timeout(bound, conversation.abort()).await.is_err() {
                self.report(slot, "A tool did not stop while its Bot was deleted.");
            }
            let closed = tokio::time::timeout(bound, self.close_entry_locked(slot)).await;
            if !matches!(closed, Ok(Ok(()))) {
                self.inner.open.lock().unwrap_or_else(|e| e.into_inner()).remove(slot);
            }
        }
        guard
    }

    /// [`Self::end_harness`] for every routine of a Bot that ever had one: an open admitted just before
    /// the Bot was marked deleted still holds its lock.
    pub(super) async fn end_routine_harnesses(&self, bot_id: &str) {
        let routines: Vec<SessionSlot> = {
            let locks = self.inner.locks.lock().unwrap_or_else(|e| e.into_inner());
            locks.keys().filter(|slot| !slot.is_main() && slot.bot_id() == bot_id).cloned().collect()
        };
        let mut ending = tokio::task::JoinSet::new();
        for slot in routines {
            let host = self.clone();
            ending.spawn(async move { drop(host.end_harness(&slot).await) });
        }
        while ending.join_next().await.is_some() {}
    }

    /// Abort any live run of a routine, close its harness, and remove `bots/<dir>/routines/<dir>/`. It
    /// never opens again: a run that comes late finds the routine gone.
    pub async fn destroy_routine(&self, slot: &SessionSlot) -> Result<(), BotHarnessHostError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(BotHarnessHostError::Closed);
        }
        assert_slot(slot)?;
        if slot.is_main() {
            return Err(BotHarnessHostError::InvalidRoutineId(String::new()));
        }
        self.hold_profile()?;
        self.inner.deleted.lock().unwrap_or_else(|e| e.into_inner()).insert(slot.clone());
        let _guard = self.end_harness(slot).await;
        remove_busy_dir(&self.slot_dir(slot)?).await
    }
}
