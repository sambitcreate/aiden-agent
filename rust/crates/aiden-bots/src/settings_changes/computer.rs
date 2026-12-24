//! A Bot's own Linux computer in settings from chat: what `update_bot`'s `computer` accepts, how the
//! card names it, and putting the Bot back where it was when the rest of a change is refused
//! (`computer` in `renderer/shared/bot-settings-changes.ts` and
//! `main/services/bot-settings-changes/ports.ts`).
//!
//! A computer change always waits for the person: making one takes disk space, and a shared one is
//! seen by other Bots.

use aiden_shared::bot_computer_target::{
    BOT_COMPUTER_SHARED_DEFAULT_NAME, BOT_COMPUTER_SHARED_ID, BotComputerAssignTarget, BotComputerKind,
    parse_bot_computer_assign_target,
};
use serde::Serialize;
use serde_json::Value;

/// A computer this Bot may be put on, as `update_bot` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BotSettingsComputer {
    /// Its id.
    pub id: String,
    /// The name the person gave it.
    pub name: String,
    /// Shared or dedicated.
    pub kind: BotComputerKind,
}

/// A computer a change made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedBotComputer {
    /// Its id.
    pub computer_id: String,
    /// Proves it is still the one this change made.
    pub creation_token: String,
}

/// The Bot computers, as settings from chat uses them. None exists on a device without them.
pub trait BotSettingsComputers: Send + Sync {
    /// The computer the Bot is on.
    fn read(&self, bot_id: &str) -> Result<Option<BotComputerAssignTarget>, String>;
    /// The computers this Bot may use. Never another Bot's own.
    fn list(&self, bot_id: &str) -> Result<Vec<BotSettingsComputer>, String>;
    /// Why the Bot can't go on `target`, in a sentence for the Bot or the person.
    fn refusal(&self, bot_id: &str, target: &BotComputerAssignTarget) -> Result<Option<String>, String>;
    /// Puts the Bot on `target`, and says whether that made a computer.
    fn assign(&self, bot_id: &str, target: &BotComputerAssignTarget) -> Result<Option<CreatedBotComputer>, String>;
    /// Takes the Bot off its computer.
    fn unassign(&self, bot_id: &str) -> Result<(), String>;
    /// Deletes a computer this change made. One that is gone, or that another Bot uses by now, is left
    /// as it is, which is not an error.
    fn delete_created(&self, created: &CreatedBotComputer) -> Result<(), String>;
}

/// `{ kind: "existing", computerId: "shared" }` is the shared computer.
fn normalized(target: BotComputerAssignTarget) -> BotComputerAssignTarget {
    match target {
        BotComputerAssignTarget::Existing { computer_id } if computer_id == BOT_COMPUTER_SHARED_ID => {
            BotComputerAssignTarget::Shared
        }
        target => target,
    }
}

/// Reads `computer` in `update_bot`'s arguments, or in a change entry.
pub fn parse_bot_settings_computer(value: &Value) -> Result<BotComputerAssignTarget, String> {
    match value.as_str() {
        Some("shared") => Ok(BotComputerAssignTarget::Shared),
        Some("new") => Ok(BotComputerAssignTarget::New { name: None }),
        _ => parse_bot_computer_assign_target(value).map(normalized).map_err(|_| {
            r#"computer takes "shared", "new", or { kind: "shared" | "existing" | "new", ... }."#.to_owned()
        }),
    }
}

/// `formatBotSettingsComputerLine`. `name_of` names an existing computer by its id.
pub fn bot_settings_computer_line(
    target: Option<&BotComputerAssignTarget>,
    name_of: &dyn Fn(&str) -> Option<String>,
) -> String {
    let named = |id: &str, otherwise: &str| name_of(id).unwrap_or_else(|| otherwise.to_owned());
    match target {
        None => "Computer: None".to_owned(),
        Some(BotComputerAssignTarget::Shared) => {
            format!("Computer: {}", named(BOT_COMPUTER_SHARED_ID, BOT_COMPUTER_SHARED_DEFAULT_NAME))
        }
        Some(BotComputerAssignTarget::New { name: None }) => "Computer: New dedicated computer".to_owned(),
        Some(BotComputerAssignTarget::New { name: Some(name) }) => {
            format!("Computer: New dedicated computer ({name})")
        }
        Some(BotComputerAssignTarget::Existing { computer_id }) => {
            format!("Computer: {}", named(computer_id, computer_id))
        }
    }
}

/// A Bot this change put on another computer, until the rest of the change is written too.
pub(super) struct MovedBot<'a> {
    computers: &'a dyn BotSettingsComputers,
    bot_id: &'a str,
    before: Option<BotComputerAssignTarget>,
    created: Option<CreatedBotComputer>,
}

impl<'a> MovedBot<'a> {
    /// Moves the Bot. Goes before the rest of a change: making a computer is what fails most.
    pub(super) fn put_on(
        computers: &'a dyn BotSettingsComputers,
        bot_id: &'a str,
        target: &BotComputerAssignTarget,
    ) -> Result<Self, String> {
        let before = computers.read(bot_id)?;
        let created = computers.assign(bot_id, target)?;
        Ok(Self { computers, bot_id, before, created })
    }

    /// Puts the Bot back where it was, and deletes the computer the move made. The Bot goes first, so
    /// a computer another Bot joined meanwhile is seen as theirs and stays. Whether all of it worked.
    pub(super) fn put_back(self) -> bool {
        let back = match &self.before {
            Some(before) => self.computers.assign(self.bot_id, before).is_ok(),
            None => self.computers.unassign(self.bot_id).is_ok(),
        };
        let deleted = self.created.is_none_or(|created| self.computers.delete_created(&created).is_ok());
        back && deleted
    }
}
