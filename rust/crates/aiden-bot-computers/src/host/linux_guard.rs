//! Keeps this host, which only knows macOS guests, off the Linux computers a newer Aiden made: the
//! same folders and VM names hold both. It also holds the switch that stops this host from building
//! a new macOS base while the Linux ones can't run here yet.

use super::{BotComputerHostService, store_error};
use crate::shared::{
    BOT_COMPUTER_LINUX_UNSUPPORTED, BOT_COMPUTER_SET_UP_OFF, BotComputerSetupState, BotComputerUnsupportedReason,
};
use crate::types::{BotComputerError, BotComputerErrorCode};

impl BotComputerHostService {
    /// Stop offering and running Set up and Update base: both download about 20 GB of macOS for a
    /// computer Aiden no longer uses. A base that already exists keeps working, and so do its
    /// computers and Remove everything.
    pub fn turn_off_set_up(&self) {
        self.inner.lock().unwrap().set_up_off = true;
        self.emit(None);
    }

    /// The setup state of a profile with no base computer.
    pub(super) fn without_base(set_up_off: bool) -> BotComputerSetupState {
        if set_up_off {
            BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff }
        } else {
            BotComputerSetupState::NotSetUp
        }
    }

    /// Why a Bot can't have a computer while there is no base.
    pub(super) fn no_base_message(&self) -> &'static str {
        if self.inner.lock().unwrap().set_up_off {
            BOT_COMPUTER_SET_UP_OFF
        } else {
            "Set up Bot computers in Settings first."
        }
    }

    /// Refuse before the restore image is asked for or Lume runs.
    pub(super) async fn ensure_set_up_allowed(&self) -> Result<(), BotComputerError> {
        self.ensure_no_linux_computers().await?;
        if self.inner.lock().unwrap().set_up_off {
            return Err(BotComputerError::new(BotComputerErrorCode::Unsupported, BOT_COMPUTER_SET_UP_OFF));
        }
        Ok(())
    }

    /// Refuse before anything runs Lume, writes state or deletes a file.
    pub(super) async fn ensure_no_linux_computers(&self) -> Result<(), BotComputerError> {
        if self.store.read().await.map_err(store_error)?.linux_computers {
            return Err(BotComputerError::new(BotComputerErrorCode::Unsupported, BOT_COMPUTER_LINUX_UNSUPPORTED));
        }
        Ok(())
    }

    /// Take a deleted Bot off its Linux computer, and say whether Bot computers are Linux ones.
    /// Deleting the Bot still works; the computer is left for a version that can run it.
    pub(super) async fn left_linux_computer(&self, bot_id: &str) -> Result<bool, BotComputerError> {
        if !self.store.read().await.map_err(store_error)?.linux_computers {
            return Ok(false);
        }
        if let Err(err) = self.store.forget_linux_assignment(bot_id).await {
            self.log("Taking a deleted Bot off its Linux computer did not finish.", Some(&err));
        }
        self.emit(Some(bot_id));
        Ok(true)
    }
}
