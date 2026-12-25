//! What the chat's cards say about a Linux computer more than one Bot uses: the hand-off card
//! (`renderer/components/bots/handoff-card.tsx`) and a settings change that waits for the person
//! (`renderer/components/bots/settings-change-cards.tsx`).

use std::collections::BTreeMap;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SHARED_DEFAULT_NAME, BOT_COMPUTER_SHARED_ID, BotComputerAssignTarget, BotComputerKind,
    BotComputerVmStatus, BotComputersStatus,
};
use aiden_bots::settings_changes::{BotSettingsField, bot_settings_computer_line, parse_bot_settings_computer};
use serde_json::Value;

/// Bot names by id.
pub type BotNames = BTreeMap<String, String>;

fn others_on(vm: &BotComputerVmStatus, bot_id: &str, names: &BotNames) -> Vec<String> {
    let others = vm.assigned_bot_ids.iter().filter(|id| *id != bot_id);
    others.map(|id| names.get(id).cloned().unwrap_or_else(|| "another Bot".to_owned())).collect()
}

/// A computer this Bot shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedBotComputer {
    /// The computer's name.
    pub name: String,
    /// The other Bots on it.
    pub other_bot_names: Vec<String>,
}

impl SharedBotComputer {
    /// The computer `bot_id` is on, when other Bots use it or may.
    pub fn of(status: &BotComputersStatus, bot_id: &str, names: &BotNames) -> Option<Self> {
        let assigned = status.computers.iter().find(|computer| computer.bot_id == bot_id)?;
        let vm = status.vms.iter().find(|vm| vm.id == assigned.computer_id);
        let other_bot_names = vm.map(|vm| others_on(vm, bot_id, names)).unwrap_or_default();
        let shared =
            assigned.shared || vm.is_some_and(|vm| vm.kind == BotComputerKind::Shared) || !other_bot_names.is_empty();
        shared.then(|| Self {
            name: vm.map_or_else(|| assigned.computer_name.clone(), |vm| vm.name.clone()),
            other_bot_names,
        })
    }

    /// Who else sees what the person does on it.
    pub fn disclosure(&self) -> String {
        let name = &self.name;
        match self.other_bot_names.as_slice() {
            [] => {
                format!("Shared computer: other Bots assigned to {name} share its Linux desktop and Chromium sign-ins.")
            }
            [other] => {
                format!("Shared computer: {other} also uses {name} and shares its Linux desktop and Chromium sign-ins.")
            }
            others => format!(
                "Shared computer: {} also use {name} and share its Linux desktop and Chromium sign-ins.",
                others.join(", ")
            ),
        }
    }
}

/// Where a hand-off on the Bot's computer opens.
pub fn opens_on_computer(bot_name: &str, shared: Option<&SharedBotComputer>, sign_in: bool) -> String {
    let place = shared.map_or_else(|| format!("{bot_name}’s own computer"), |computer| computer.name.clone());
    let secret = if sign_in { ", and never sees your password" } else { "" };
    format!("Opens on {place}, with you in control. {bot_name} waits until you answer{secret}.")
}

/// The computers a held change can name: what the app knows of them so far.
#[derive(Debug, Clone, Copy)]
pub enum KnownComputers<'a> {
    /// Still being read.
    Loading,
    /// The computers there are; none where they can't be read.
    Known(&'a [BotComputerVmStatus]),
}

/// A held change's lines as the card shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldChangeLines {
    /// The changed settings, but not the instructions, which show in full below.
    pub lines: Vec<String>,
    /// Who else uses the computer the Bot would join.
    pub shared_warning: Option<String>,
    /// Which computer it is isn't known yet, so it can't be approved yet.
    pub waiting: bool,
}

/// The computer in a line written before entries held it as a value.
fn target_from_line(line: &str) -> Option<BotComputerAssignTarget> {
    let named = line.strip_prefix("Computer: ")?.trim();
    if named.is_empty() || named == "None" {
        return None;
    }
    if named == BOT_COMPUTER_SHARED_DEFAULT_NAME || named == BOT_COMPUTER_SHARED_ID {
        return Some(BotComputerAssignTarget::Shared);
    }
    if named == "New dedicated computer" {
        return Some(BotComputerAssignTarget::New { name: None });
    }
    let new_name = named.strip_prefix("New dedicated computer (").and_then(|rest| rest.strip_suffix(')'));
    Some(match new_name {
        Some(name) => BotComputerAssignTarget::New { name: Some(name.to_owned()) },
        None => BotComputerAssignTarget::Existing { computer_id: named.to_owned() },
    })
}

fn shared_warning(name: &str) -> String {
    format!("Bots on {name} share one Linux desktop, user (aiden-bot), and Chromium sign-ins.")
}

/// Reads a held change's `lines`, and names the computer it asks for as the person knows it.
pub fn held_change_lines(
    change: &Value,
    bot_id: &str,
    computers: KnownComputers<'_>,
    names: &BotNames,
) -> HeldChangeLines {
    let strings = |key: &str| {
        let items = change.get(key).and_then(Value::as_array).into_iter().flatten();
        items.filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()
    };
    let mut lines = strings("lines");
    lines.retain(|line| line != "Instructions");
    let asks = strings("fields").iter().any(|field| field == BotSettingsField::Computer.as_str());
    let target = change
        .get("computer")
        .and_then(|value| parse_bot_settings_computer(value).ok())
        .or_else(|| asks.then(|| lines.iter().find_map(|line| target_from_line(line))).flatten());
    let Some(target) = target else {
        return HeldChangeLines { lines, shared_warning: None, waiting: false };
    };
    let id = match &target {
        BotComputerAssignTarget::Shared => Some(BOT_COMPUTER_SHARED_ID),
        BotComputerAssignTarget::Existing { computer_id } => Some(computer_id.as_str()),
        BotComputerAssignTarget::New { .. } => None,
    };
    let known = match (id, computers) {
        (Some(_), KnownComputers::Loading) => {
            // The raw id would mean nothing to the person.
            lines.retain(|line| !line.starts_with("Computer: "));
            return HeldChangeLines { lines, shared_warning: None, waiting: true };
        }
        (None, KnownComputers::Loading) => &[][..],
        (_, KnownComputers::Known(vms)) => vms,
    };
    // Only by id: a Bot can name a computer like another one's id.
    let vm = known.iter().find(|vm| Some(vm.id.as_str()) == id);
    let others = vm.map(|vm| others_on(vm, bot_id, names)).unwrap_or_default();
    let shown = vm.map(|vm| {
        if others.is_empty() { vm.name.clone() } else { format!("{} (already used by {})", vm.name, others.join(", ")) }
    });
    let line = bot_settings_computer_line(Some(&target), &|_| shown.clone());
    let warning = match vm {
        Some(vm) => (vm.kind == BotComputerKind::Shared || !others.is_empty()).then(|| shared_warning(&vm.name)),
        None => (target == BotComputerAssignTarget::Shared).then(|| shared_warning(BOT_COMPUTER_SHARED_DEFAULT_NAME)),
    };
    for shown in lines.iter_mut().filter(|line| line.starts_with("Computer: ")) {
        shown.clone_from(&line);
    }
    HeldChangeLines { lines, shared_warning: warning, waiting: false }
}

/// Why a change that asks for more than the Bot has waits (`heldReasonText`'s `widens`).
pub fn widens_reason(bot_name: &str, fields: &[String]) -> String {
    let has = |field: BotSettingsField| fields.iter().any(|name| name == field.as_str());
    let reaches_out = has(BotSettingsField::DailyCheckIns)
        || has(BotSettingsField::Notifications)
        || has(BotSettingsField::Schedules);
    match (has(BotSettingsField::Computer), reaches_out) {
        (true, false) => format!("{bot_name} asked to change its Linux computer."),
        (true, true) => {
            format!("{bot_name} asked to change its Linux computer and reach out to you more on its own.")
        }
        (false, _) => format!("{bot_name} asked to reach out to you more on its own."),
    }
}

/// The held card's title, from the change's `fields`.
pub fn held_title(fields: &[String]) -> &'static str {
    let fields: Vec<BotSettingsField> = fields.iter().filter_map(|name| BotSettingsField::parse(name)).collect();
    aiden_bots::settings_changes::bot_settings_held_title(&fields)
}

/// What the chat's cards know of the Bot computers.
#[derive(Debug, Clone, Default)]
pub struct BotPaneComputers {
    /// The last status read.
    pub status: Option<BotComputersStatus>,
    /// The first read came back, or this machine has no Bot computers.
    pub settled: bool,
    /// The host was asked for the first read.
    pub asked: bool,
    /// Every Bot's name.
    pub bot_names: BotNames,
}

impl BotPaneComputers {
    /// The computers a held change can name.
    pub fn known(&self) -> KnownComputers<'_> {
        match &self.status {
            Some(status) => KnownComputers::Known(&status.vms),
            None if self.settled => KnownComputers::Known(&[]),
            None => KnownComputers::Loading,
        }
    }

    /// The computer `bot_id` shares with other Bots.
    pub fn shared(&self, bot_id: &str) -> Option<SharedBotComputer> {
        SharedBotComputer::of(self.status.as_ref()?, bot_id, &self.bot_names)
    }
}

/// A held change asks for a computer, so its card needs to know which ones there are.
pub fn names_a_computer(change: &Value) -> bool {
    let fields = change.get("fields").and_then(Value::as_array).into_iter().flatten();
    change.get("mode").and_then(Value::as_str) == Some("held")
        && fields.filter_map(Value::as_str).any(|field| field == BotSettingsField::Computer.as_str())
}
