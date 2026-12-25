//! The Bot page's side of Bot computers: what the Computer section, the Computer tab and the chat's
//! cards know of them, and the work their buttons ask for (`use-bot-computers.ts`,
//! `bot-computer-section.tsx`, `bot-computers-main.ts`).

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use aiden_bot_computers::host::{BotComputerHostService, MigrationNoteWriter};
use aiden_bot_computers::shared::{BotComputerAssignTarget, BotComputersStatus};
use aiden_bot_computers::types::{BotComputerError, BotComputerStopReason};
use aiden_bots::memory::service::BotMemoryRuntime;
use aiden_bots::memory::store::{BotMemoryApplyOptions, BotMemoryOperation};
use aiden_bots::memory::types::BotMemoryTarget;
use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::computer_section::{BotComputerSectionAction, BotComputerWork, left_behind_notice};
use aiden_settings_core::section::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_ui::toast::ToastKind;
use async_trait::async_trait;
use serde::Deserialize as _;
use serde_json::{Value, json};

use super::DesktopBots;
use super::live::BotUiOutcome;
use super::panel::BotPanelPart;
use crate::app::App;

/// Puts the one-line "your computer is Linux now" note in a Bot's memory
/// (`botComputerMigrationNoteWriter`). A note memory refused is tried again on the next launch.
pub(super) struct MemoryMigrationNotes(pub(super) Arc<dyn BotMemoryRuntime>);

#[async_trait]
impl MigrationNoteWriter for MemoryMigrationNotes {
    async fn write(&self, bot_id: &str, note: &str) -> Result<(), String> {
        let (memory, bot_id) = (Arc::clone(&self.0), bot_id.to_owned());
        let operations = [BotMemoryOperation::Add { content: note.to_owned() }];
        let written = tokio::task::spawn_blocking(move || {
            let options = BotMemoryApplyOptions::default().add_only();
            memory.apply(&bot_id, BotMemoryTarget::Memory, &operations, &options)
        });
        let saved = written.await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
        if saved.ok {
            return Ok(());
        }
        let code = saved.code.map_or("unknown", |code| code.as_str());
        let error = saved.error.unwrap_or_default();
        Err(format!("Bot memory did not save the Linux migration note ({code}): {error}"))
    }
}

/// One change to the Bot's computer, asked for in the Computer section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BotComputerTask {
    Give,
    /// Move to another computer, saying which one of the Bot's own is `leaving` behind.
    Assign {
        target: BotComputerAssignTarget,
        leaving: Option<String>,
    },
    Stop,
    Reset,
    Remove,
}

impl BotComputerTask {
    async fn run(&self, host: &BotComputerHostService, bot_id: &str) -> Result<(), BotComputerError> {
        match self {
            Self::Give => host.give(bot_id).await.map(drop),
            Self::Assign { target, .. } => host.assign_computer(bot_id, target.clone()).await.map(drop),
            Self::Stop => host.stop(bot_id, BotComputerStopReason::Person).await,
            // The dialog said who else is using it.
            Self::Reset => host.reset(bot_id, true).await.map(drop),
            Self::Remove => host.delete_for_bot(bot_id).await,
        }
    }
}

impl DesktopBots {
    /// Does `task` through the Bot computers service, then reads the status again.
    pub(super) fn bot_computer_task_async(self: &Arc<Self>, bot_id: &str, task: BotComputerTask) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let host = bots.runtime.bot_computers.host();
            let left = match task.run(&host, &bot_id).await {
                Ok(()) => match task {
                    BotComputerTask::Assign { leaving, .. } => leaving,
                    _ => None,
                },
                Err(error) => {
                    bots.live.report(BotUiOutcome::Stop { result: Err(error.message) });
                    None
                }
            };
            let result = bots.fresh_computer_status().await.map(|mut status| {
                status["leftBehind"] = json!(left);
                status
            });
            bots.live.report(BotUiOutcome::Panel { bot_id, part: BotPanelPart::Computer, result });
        });
    }
}

/// What the Computer section's buttons do.
pub(super) fn section_actions() -> ActionCallback<App, BotComputerSectionAction> {
    Rc::new(section_action)
}

/// A button of the Computer section.
fn section_action(app: &mut App, action: BotComputerSectionAction) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    if let Some(work) = app.bots_ui.computer_section.apply(action) {
        let task = match work {
            BotComputerWork::OpenSettings => {
                app.navigate(Route::Settings { section: Some(SettingsSection::BotComputers.id().to_owned()) });
                None
            }
            BotComputerWork::Refresh => {
                app.services.bots.bot_computer_refresh_async(&bot_id);
                None
            }
            BotComputerWork::Give => Some(BotComputerTask::Give),
            BotComputerWork::Assign { target, leaving } => Some(BotComputerTask::Assign { target, leaving }),
            BotComputerWork::Stop => Some(BotComputerTask::Stop),
            BotComputerWork::Reset => Some(BotComputerTask::Reset),
            BotComputerWork::Remove => Some(BotComputerTask::Remove),
        };
        if let Some(task) = task {
            app.services.bots.bot_computer_task_async(&bot_id, task);
        }
    }
    app.sync();
}

/// Every Bot's name, to say who else uses a computer.
pub(crate) fn bot_names(app: &App) -> BTreeMap<String, String> {
    let bots = app.bots_ui.sidebar.bots_data.iter().flatten();
    bots.map(|bot| (bot.id.clone(), bot.name.clone())).collect()
}

/// Shows `status` wherever the Bot page speaks of its computer.
fn show(app: &mut App, status: BotComputersStatus) {
    let names = bot_names(app);
    let ui = &mut app.bots_ui;
    let computer = status.computers.iter().find(|computer| computer.bot_id == ui.computer_section.bot_id).cloned();
    ui.computer_tab.bot_names.clone_from(&names);
    ui.computer_section.bot_names.clone_from(&names);
    ui.computer_section.supported = true;
    ui.computer_section.status_error = false;
    ui.computer_section.status = Some(status.clone());
    ui.computer_tab.on_computer_status(computer);
    let cards = &mut ui.chat_pane.computers;
    cards.bot_names = names;
    cards.settled = true;
    cards.status = Some(status);
}

/// The panel's Computer part came back.
pub(super) fn land(app: &mut App, value: &Value) -> Result<(), String> {
    app.bots_ui.computer_section.acting = false;
    app.bots_ui.computer_tab.control_busy = false;
    if value.get("supported").and_then(Value::as_bool) == Some(false) {
        app.bots_ui.computer_section.supported = false;
        app.bots_ui.computer_section.status = None;
        no_computers(app);
        return Ok(());
    }
    match value.get("status").filter(|status| !status.is_null()) {
        Some(status) => {
            let status =
                BotComputersStatus::deserialize(status).map_err(|error| format!("Bot computers status: {error}"))?;
            show(app, status);
        }
        None => app.bots_ui.computer_section.status_error = false,
    }
    if let Some(left) = value.get("leftBehind").and_then(Value::as_str) {
        app.toast_now(ToastKind::Normal, &left_behind_notice(left), None);
    }
    Ok(())
}

/// Nothing can be read about computers, so the cards wait for nothing more.
pub(super) fn no_computers(app: &mut App) {
    app.bots_ui.chat_pane.computers.settled = true;
}

/// Shows the newest status when the service reports a change (`botComputers:changed`), and reads it
/// once when a card in the open chat needs it. Reading never starts a computer.
pub(crate) fn poll(app: &mut App, changed: bool, tx: &mut rune::Tx) -> bool {
    let status = poll_status(app, changed);
    super::computer_screen::poll(app, tx) | status
}

fn poll_status(app: &mut App, changed: bool) -> bool {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return false };
    if changed && app.bots_ui.computer_section.status.is_some() {
        if let Some(Ok(status)) = app.services.bot_computers.status_snapshot() {
            show(app, status);
        }
        return true;
    }
    let pane = &mut app.bots_ui.chat_pane;
    if pane.computers.settled || pane.computers.asked || !pane.needs_computers() {
        return false;
    }
    pane.computers.asked = true;
    app.services.bots.bot_computer_refresh_async(&bot_id);
    false
}
