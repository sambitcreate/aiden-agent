//! What the open Bot's side panel and cards read from, and ask of, the running Bot services.
//!
//! Every read and change goes through the same `bots:*` handlers or routine host the rest of the
//! app uses. A change is shown only after the service confirms it; a refusal is shown as one.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_bot_handlers::ipc::RendererDocumentOwner;
use aiden_bot_runtime::bot_session_service::BotSendInput;
use aiden_bots::scheduled_routines::{BotRoutine, BotRoutineDeleteInput, BotRoutineRunNowInput, BotRoutineUpdateInput};
use aiden_bots::types::{BotDefinition, BotUpdateInput};
use aiden_feature_bots::access_request_actions::user_facing_error_message;
use aiden_feature_bots_pages::browser_tab::{BotBrowserTabInfo, BrowserTabHold};
use aiden_feature_bots_pages::chat_pane::BotCard;
use aiden_feature_bots_pages::connector_watches::ConnectorSourceChoice;
use aiden_feature_bots_pages::health_section::{BotHealthCheckStatus, BotHealthReport, BotHealthStatus};
use aiden_feature_bots_pages::memory_page::BotMemoryEdit;
use aiden_feature_bots_pages::peers::BotPeerStopMutation;
use aiden_feature_bots_pages::routine_models::{
    BotRoutineModelCatalog, BotRoutineModelSave, BotRoutineModelSelection, BotRoutineModelSettings, BotRoutineRunRecord,
};
use aiden_feature_bots_pages::wake_ups::BotWakeUpRoutine;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::DesktopBots;
use aiden_feature_bots_pages::chat_places::{BotChatPlacesView, bot_chat_places_summary};

use super::live::BotUiOutcome;
use super::pending_changes::{Attempt, ChangeOutcome, ChangeSlot, NotSent, SentChange};
use super::routine_events::{DesktopBotEventRoutinesHost, host_for_profile};
use crate::app::{App, UiSender};

const ROUTINES_STARTING: &str = "Routines are still starting. Try again.";

/// One part of the panel with data of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotPanelPart {
    Health,
    Memory,
    OpenWork,
    PeerSettings,
    PeerCatalog,
    PeerExchanges,
    PeerExchange,
    EventRoutines,
    Routines,
    Watches,
    Learning,
    Browser,
    Computer,
    RoutineModelLoad,
    RoutineModelSave,
    WatchDiscover,
    WatchPreview,
    EventRoutineLink,
    OpenWorkEvidence,
    Handoff,
    ChatPlaces,
    StartedChats,
}

impl BotPanelPart {
    /// The parts a panel tab shows.
    pub fn of_tab(tab: &str) -> &'static [Self] {
        match tab {
            "settings" => &[Self::Health, Self::Browser, Self::Computer, Self::ChatPlaces],
            "browser" => &[Self::Browser],
            "computer" => &[Self::Computer],
            "memory" => &[Self::Memory],
            "learning" => &[Self::Learning],
            "open_work" => &[Self::OpenWork],
            "peers" => &[Self::PeerSettings, Self::PeerCatalog, Self::PeerExchanges],
            "activity" => &[Self::Routines, Self::Memory, Self::OpenWork, Self::Browser, Self::Computer],
            "routines" => &[Self::Routines, Self::EventRoutines, Self::Watches],
            "watches" => &[Self::Watches],
            _ => &[],
        }
    }
}

/// Parts of Bots' panels, each with the revision it is at now where its store tells.
type ChangedParts = HashMap<(String, BotPanelPart), Option<String>>;

/// The parts of Bots' panels that changed in their stores, whoever changed them, until the window
/// reads them again (`bots:changed`, `bots:memory:changed` and `bots:openWork:changed`).
#[derive(Clone, Default)]
pub struct PanelChanges {
    waiting: Arc<Mutex<ChangedParts>>,
    /// Bots whose settings or access were saved.
    settings: Arc<Mutex<HashSet<String>>>,
    ui: Arc<OnceLock<UiSender>>,
}

impl PanelChanges {
    /// The window to wake when something changed.
    pub(super) fn show_in(&self, ui: UiSender) {
        drop(self.ui.set(ui));
    }

    pub(super) fn add(&self, bot_id: &str, parts: &[BotPanelPart], revision: Option<&str>) {
        {
            let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            for part in parts {
                waiting.insert((bot_id.to_owned(), *part), revision.map(str::to_owned));
            }
        }
        if let Some(ui) = self.ui.get() {
            ui.wake();
        }
    }

    /// `bot_id`'s settings or access were saved, here, by the Bot or on a phone.
    pub(super) fn add_settings(&self, bot_id: &str) {
        self.settings.lock().unwrap_or_else(PoisonError::into_inner).insert(bot_id.to_owned());
        if let Some(ui) = self.ui.get() {
            ui.wake();
        }
    }

    pub(super) fn take_settings(&self) -> HashSet<String> {
        std::mem::take(&mut *self.settings.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn take(&self) -> ChangedParts {
        std::mem::take(&mut *self.waiting.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

pub(super) const UNCONFIRMED_ANSWER: &str = "That answer could not be confirmed.";

/// The status a card's answer settled on. A reply without one is not a success.
fn reply_status(reply: &Value) -> Result<String, String> {
    reply.get("status").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| UNCONFIRMED_ANSWER.to_owned())
}

/// The refusal inside an `{ ok: false, .. }` reply, if it is one.
fn refusal(reply: &Value) -> Option<String> {
    if reply.get("ok").and_then(Value::as_bool) != Some(false) {
        return None;
    }
    let message = reply.get("message").or_else(|| reply.get("error")).and_then(Value::as_str);
    if let Some(message) = message {
        return Some(message.to_owned());
    }
    match reply.get("code").and_then(Value::as_str) {
        Some("conflict") => Some(aiden_feature_bots_pages::learning_page::BOT_LEARNING_CONFLICT_MESSAGE.to_owned()),
        Some("blocked") => {
            Some("This can’t be saved because it looks like a password or an instruction to the Bot.".to_owned())
        }
        Some("entry_not_found") => Some("This memory changed since you opened it.".to_owned()),
        _ => Some("That change could not be saved. Refresh and try again.".to_owned()),
    }
}

const UNCONFIRMED_CHANGE: &str = "The response couldn’t be confirmed. Retry the same request to check its outcome.";

fn text_at<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
    value?.get(key)?.as_str()
}

/// Whether the computer took a Stop but hasn't said yet what became of the run.
fn stop_waits(reply: &Value) -> bool {
    let stop = reply.get("stop").or_else(|| reply.pointer("/exchange/lastStop"));
    matches!(text_at(stop, "state"), Some("requested" | "uncertain"))
}

/// What an answer says about the change it was sent for.
fn change_outcome(channel: &str, input: &Value, reply: &Result<Value, String>) -> ChangeOutcome {
    let Ok(reply) = reply else { return ChangeOutcome::Unknown };
    let watches = channel.starts_with("bots:connectorWatches:");
    if reply.get("ok").and_then(Value::as_bool) == Some(false) {
        let unknown = !watches && text_at(Some(reply), "code") == Some("unavailable");
        return if unknown { ChangeOutcome::Unknown } else { ChangeOutcome::Refused };
    }
    let accepted = match channel {
        "bots:openWork:mutate" => {
            let mutation = input.get("mutation");
            let stops = matches!(text_at(mutation, "action"), Some("stop" | "stop_and_dismiss"));
            text_at(Some(reply), "mutationId") == text_at(mutation, "mutationId")
                && (!stops || reply.get("stop").is_some_and(|stop| !stop.is_null()))
        }
        "bots:routineModels:save" => text_at(Some(reply), "mutationId") == text_at(Some(input), "mutationId"),
        "bots:peers:stop" => reply.pointer("/exchange/lastStop").is_some_and(|stop| !stop.is_null()),
        _ if watches => {
            let expected = if channel == "bots:connectorWatches:create" { "mutationId" } else { "id" };
            text_at(Some(reply), "id") == text_at(Some(input), expected) && text_at(Some(reply), "revision").is_some()
        }
        _ => reply.get("ok").and_then(Value::as_bool) == Some(true),
    };
    if accepted && !stop_waits(reply) { ChangeOutcome::Confirmed } else { ChangeOutcome::Unknown }
}

impl DesktopBots {
    async fn invoke_raw(&self, channel: &str, input: Value) -> Result<Value, String> {
        let reply = self
            .handlers
            .invoke(channel, RendererDocumentOwner::always_live(), aiden_json::Value::from(input))
            .await
            .map(|reply| Value::from(&reply))?;
        Ok(reply)
    }

    pub(super) async fn call(&self, channel: &str, input: Value) -> Result<Value, String> {
        let reply = self.invoke_raw(channel, input).await?;
        refusal(&reply).map_or(Ok(reply), Err)
    }

    async fn on_routines<T: Send + 'static>(
        &self,
        work: impl FnOnce(&DesktopBotEventRoutinesHost) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let host = host_for_profile(&self.runtime.profile_dir).ok_or(ROUTINES_STARTING)?;
        tokio::task::spawn_blocking(move || work(&host)).await.map_err(|error| error.to_string())?
    }

    async fn read_part(&self, bot_id: &str, part: BotPanelPart) -> Result<Value, String> {
        let of_bot = json!({ "botId": bot_id });
        match part {
            BotPanelPart::Health => self.call("bots:health:report", of_bot).await,
            BotPanelPart::Memory => self.call("bots:memory:get", json!(bot_id)).await,
            BotPanelPart::OpenWork => self.call("bots:openWork:snapshot", of_bot).await,
            BotPanelPart::PeerSettings => self.call("bots:peers:settings", of_bot).await,
            BotPanelPart::PeerCatalog => self.call("bots:peers:catalog", of_bot).await,
            BotPanelPart::PeerExchanges => self.call("bots:peers:exchanges", of_bot).await,
            BotPanelPart::EventRoutines => self.call("bots:eventRoutines:list", of_bot).await,
            BotPanelPart::Routines => {
                let id = bot_id.to_owned();
                self.on_routines(move |host| {
                    let (mut wake_ups, mut routines) = (Vec::new(), Vec::new());
                    for (order, routine) in host.routines().list(&id).into_iter().enumerate() {
                        let list = if routine.wake_up.is_some() { &mut wake_ups } else { &mut routines };
                        let mut row = json!(routine);
                        row["order"] = json!(order);
                        list.push(row);
                    }
                    Ok(json!({ "routines": routines, "wakeUps": wake_ups }))
                })
                .await
            }
            BotPanelPart::Watches => {
                let host = host_for_profile(&self.runtime.profile_dir).ok_or(ROUTINES_STARTING)?;
                let watches = host.connector_watches().list(bot_id).await.map_err(|error| error.message)?;
                serde_json::to_value(watches).map_err(|error| error.to_string())
            }
            BotPanelPart::Learning => self.call("bots:learning:get", of_bot).await,
            BotPanelPart::ChatPlaces => self.call("bots:chatPlaces", of_bot).await,
            BotPanelPart::StartedChats => self.call("bots:startedChats", of_bot).await,
            BotPanelPart::Browser => self.read_browser(bot_id).await,
            BotPanelPart::Computer => self.read_computer().await,
            BotPanelPart::RoutineModelLoad
            | BotPanelPart::RoutineModelSave
            | BotPanelPart::WatchDiscover
            | BotPanelPart::WatchPreview
            | BotPanelPart::EventRoutineLink
            | BotPanelPart::OpenWorkEvidence
            | BotPanelPart::PeerExchange
            | BotPanelPart::Handoff => Err("This panel part is read on demand.".to_owned()),
        }
    }

    async fn read_browser(&self, bot_id: &str) -> Result<Value, String> {
        let workspace = self.call("bots:browser:workspace", json!(bot_id)).await?;
        let Some(workspace_id) = workspace.get("workspaceId").and_then(Value::as_str) else {
            return Ok(json!({ "workspaceId": "", "tabs": [], "activeTabId": null }));
        };
        let state = self.runtime.browser.get_state(workspace_id);
        Ok(json!({
            "workspaceId": workspace_id,
            "tabs": state.tabs.iter().map(browser_tab_info).collect::<Vec<_>>(),
            "activeTabId": state.active_tab_id,
        }))
    }

    async fn read_computer(&self) -> Result<Value, String> {
        if !self.runtime.bot_computers.supported() {
            return Ok(json!({ "supported": false }));
        }
        match self.runtime.bot_computers.status_snapshot() {
            Some(Ok(status)) => Ok(json!({ "supported": true, "status": status })),
            Some(Err(error)) => Err(error),
            None => Ok(json!({ "supported": true, "status": null })),
        }
    }

    pub(super) async fn fresh_computer_status(self: &Arc<Self>) -> Result<Value, String> {
        if !self.runtime.bot_computers.supported() {
            return Ok(json!({ "supported": false }));
        }
        let status = self.runtime.bot_computers.host().status().await.map_err(|error| error.message)?;
        Ok(json!({ "supported": true, "status": status }))
    }

    /// The next place in the order the panel's reads and changes happened in.
    fn next_read(&self) -> u64 {
        self.panel_reads.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Shows what a part is now.
    pub(super) fn report_panel(&self, bot_id: String, part: BotPanelPart, result: Result<Value, String>) {
        self.live.report(BotUiOutcome::Panel { bot_id, part, asked: self.next_read(), result });
    }

    async fn report_part(self: &Arc<Self>, bot_id: &str, part: BotPanelPart) {
        let asked = self.next_read();
        let result = self.read_part(bot_id, part).await;
        self.live.report(BotUiOutcome::Panel { bot_id: bot_id.to_owned(), part, asked, result });
    }

    /// Reads `parts` for the open panel.
    pub fn load_panel_async(self: &Arc<Self>, bot_id: &str, parts: &[BotPanelPart]) {
        let (bot_id, parts) = (bot_id.to_owned(), parts.to_vec());
        self.run(|bots| async move {
            for part in parts {
                bots.report_part(&bot_id, part).await;
            }
        });
    }

    /// Makes a change through a `bots:*` handler, then reads `part` again either way.
    pub fn change_async(self: &Arc<Self>, bot_id: &str, channel: &'static str, input: Value, part: BotPanelPart) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.call(channel, input).await;
            bots.live.report(BotUiOutcome::Change { bot_id: bot_id.clone(), channel, result });
            bots.report_part(&bot_id, part).await;
        });
    }

    /// Sends a change that was saved first, settles it by the answer, then reads `part` again.
    pub fn send_saved_change_async(
        self: &Arc<Self>,
        bot_id: &str,
        channel: &'static str,
        input: Value,
        sent: SentChange,
        part: BotPanelPart,
    ) {
        if !self.can_run() {
            // Nothing was sent, so nothing waits.
            self.settle_change(&sent, ChangeOutcome::Refused);
        }
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.send_saved_change(channel, input, &sent).await;
            bots.live.report(BotUiOutcome::Change { bot_id: bot_id.clone(), channel, result });
            bots.report_part(&bot_id, part).await;
        });
    }

    async fn send_saved_change(&self, channel: &str, input: Value, sent: &SentChange) -> Result<Value, String> {
        let reply = self.invoke_raw(channel, input.clone()).await;
        let outcome = change_outcome(channel, &input, &reply);
        self.settle_change(sent, outcome);
        let reply = reply?;
        match refusal(&reply) {
            Some(error) if sent.is_retry() || outcome == ChangeOutcome::Unknown => {
                Err(format!("{error} The earlier outcome is still unconfirmed. Retry the same request."))
            }
            Some(error) => Err(error),
            None if outcome == ChangeOutcome::Unknown && !stop_waits(&reply) => Err(UNCONFIRMED_CHANGE.to_owned()),
            None => Ok(reply),
        }
    }

    fn settle_change(&self, sent: &SentChange, outcome: ChangeOutcome) {
        if let Err(error) = self.runtime.pending_changes.settle(sent, outcome) {
            eprintln!("aiden-desktop: a saved Bot change could not be settled: {error}");
        }
    }

    /// Answers a suggested routine (`bots:routineProposals:respond`).
    pub fn respond_proposal_async(
        self: &Arc<Self>,
        bot_id: &str,
        proposal_id: String,
        decision: String,
        reason: Option<String>,
    ) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let mut input = json!({ "botId": bot_id, "proposalId": proposal_id, "decision": decision });
            if let Some(reason) = &reason {
                input["reason"] = json!(reason);
            }
            let result = bots.call("bots:routineProposals:respond", input).await;
            bots.live.report(BotUiOutcome::Proposal { bot_id, proposal_id, decision, reason, result });
        });
    }

    /// Answers a plan the chat shows. Approving checks the Bot's access, rules and tools again, so the
    /// window does not wait for it.
    pub fn respond_plan_async(self: &Arc<Self>, bot_id: &str, plan_id: String, decision: String) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let input = json!({ "botId": bot_id, "planId": plan_id, "decision": decision });
            let result = bots.call("bots:plans:respond", input).await.and_then(|reply| {
                reply
                    .get("result")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| UNCONFIRMED_ANSWER.to_owned())
            });
            bots.live.report(BotUiOutcome::Plan { bot_id, plan_id, decision, result });
        });
    }

    /// Opens a hand-off card's target from the desktop window.
    pub fn open_handoff_async(self: &Arc<Self>, bot_id: &str, wait_id: &str) {
        let bot_id = bot_id.to_owned();
        let wait_id = wait_id.to_owned();
        self.run(|bots| async move {
            let input = json!({ "botId": bot_id, "waitId": wait_id });
            let result = match bots.call("bots:openHandoff", input).await {
                Ok(reply) => Ok(json!({
                    "waitId": wait_id,
                    "opened": reply.get("opened").and_then(Value::as_str).unwrap_or("none"),
                })),
                Err(error) => Ok(json!({ "waitId": wait_id, "opened": "none", "error": error })),
            };
            bots.report_panel(bot_id, BotPanelPart::Handoff, result);
        });
    }

    /// Reads a routine's saved model choice, catalog and recent runs into the dialog.
    pub fn load_routine_model_async(self: &Arc<Self>, bot_id: &str, routine_id: &str) {
        let bot_id = bot_id.to_owned();
        let routine_id = routine_id.to_owned();
        self.run(|bots| async move {
            let result = bots.read_routine_model(&bot_id, &routine_id).await;
            bots.report_panel(bot_id, BotPanelPart::RoutineModelLoad, result);
        });
    }

    async fn read_routine_model(&self, bot_id: &str, routine_id: &str) -> Result<Value, String> {
        let of_routine = json!({ "botId": bot_id, "routineId": routine_id });
        let settings = self.call("bots:routineModels:read", of_routine.clone()).await?;
        let catalog = self.call("bots:routineModels:catalog", of_routine.clone()).await?;
        let runs = self.call("bots:routineModels:runs", of_routine).await.unwrap_or_else(|_| json!([]));
        Ok(json!({ "settings": settings, "catalog": catalog, "runs": runs }))
    }

    /// Saves a routine model choice through `bots:routineModels:save`, then reloads the routine model.
    pub fn save_routine_model_async(
        self: &Arc<Self>,
        bot_id: &str,
        routine_id: &str,
        request: &BotRoutineModelSave,
        sent: SentChange,
    ) {
        if !self.can_run() {
            self.settle_change(&sent, ChangeOutcome::Refused);
        }
        let bot_id = bot_id.to_owned();
        let routine_id = routine_id.to_owned();
        let input = json!(request);
        self.run(|bots| async move {
            let result = bots.invoke_raw("bots:routineModels:save", input.clone()).await;
            let outcome = change_outcome("bots:routineModels:save", &input, &result);
            bots.settle_change(&sent, outcome);
            let ok = outcome == ChangeOutcome::Confirmed;
            bots.report_panel(bot_id.clone(), BotPanelPart::RoutineModelSave, result);
            if ok {
                let loaded = bots.read_routine_model(&bot_id, &routine_id).await;
                bots.report_panel(bot_id, BotPanelPart::RoutineModelLoad, loaded);
            }
        });
    }

    /// Discovers connector sources for a Bot's watch draft.
    pub fn watch_discover_async(self: &Arc<Self>, bot_id: &str) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.call("bots:connectorWatches:discoverSources", json!({ "botId": bot_id })).await;
            bots.report_panel(bot_id, BotPanelPart::WatchDiscover, result);
        });
    }

    /// Previews one watch check without saving a baseline or running the Bot.
    pub fn watch_test_async(self: &Arc<Self>, bot_id: &str, input: Value) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.call("bots:connectorWatches:testCheck", input).await;
            bots.report_panel(bot_id, BotPanelPart::WatchPreview, result);
        });
    }

    /// Reads the evidence behind one Open Work link and shows it.
    pub fn view_open_work_evidence_async(self: &Arc<Self>, bot_id: &str, item_id: &str, kind: &str) {
        let bot_id = bot_id.to_owned();
        let item_id = item_id.to_owned();
        let kind = kind.to_owned();
        self.run(|bots| async move {
            let input = json!({ "botId": bot_id, "id": item_id, "kind": kind });
            let result = bots.call("bots:openWork:evidence", input).await;
            bots.report_panel(bot_id, BotPanelPart::OpenWorkEvidence, result);
        });
    }

    /// Reads one exchange between two Bots into its dialog.
    pub fn view_peer_exchange_async(self: &Arc<Self>, bot_id: &str, exchange_id: &str) {
        let (bot_id, exchange_id) = (bot_id.to_owned(), exchange_id.to_owned());
        self.run(|bots| async move {
            let result = bots.read_peer_exchange(&bot_id, &exchange_id).await;
            bots.report_panel(bot_id, BotPanelPart::PeerExchange, result);
        });
    }

    async fn read_peer_exchange(&self, bot_id: &str, exchange_id: &str) -> Result<Value, String> {
        let input = json!({ "botId": bot_id, "exchangeId": exchange_id });
        let exchange = self.call("bots:peers:exchange", input).await?;
        Ok(json!({ "exchangeId": exchange_id, "exchange": exchange }))
    }

    /// Asks an exchange to stop, then shows what the host says became of it.
    ///
    /// `retry` sends one saved earlier again. Only a fresh read of the exchange can allow an old one.
    pub fn stop_peer_exchange_async(
        self: &Arc<Self>,
        bot_id: &str,
        request: BotPeerStopMutation,
        now_ms: i64,
        retry: bool,
    ) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let stopped = bots.stop_peer_exchange(&bot_id, &request, now_ms, retry).await;
            bots.live.report(BotUiOutcome::Stop { result: stopped });
            let result = bots.read_peer_exchange(&bot_id, &request.exchange_id).await;
            bots.report_panel(bot_id.clone(), BotPanelPart::PeerExchange, result);
            bots.report_part(&bot_id, BotPanelPart::PeerExchanges).await;
        });
    }

    async fn stop_peer_exchange(
        &self,
        bot_id: &str,
        request: &BotPeerStopMutation,
        now_ms: i64,
        retry: bool,
    ) -> Result<(), String> {
        let slot = ChangeSlot::PeerStop { exchange_id: request.exchange_id.clone() };
        let saved = &self.runtime.pending_changes;
        let mut attempt = if retry { Attempt::Again } else { Attempt::First };
        if retry {
            let fresh = self.read_peer_exchange(bot_id, &request.exchange_id).await?;
            let last = fresh.pointer("/exchange/lastStop");
            if text_at(last, "mutationId") == Some(request.mutation_id.as_str()) {
                if !matches!(text_at(last, "state"), Some("requested" | "uncertain")) {
                    // The computer already answered this Stop.
                    return saved.confirm(bot_id, &slot, &request.mutation_id).map(drop);
                }
                attempt = Attempt::AgainWhileHostWaits;
            }
        }
        let input = json!(request);
        let sent = match saved.record(bot_id, &slot, &request.mutation_id, &input, now_ms, attempt) {
            Ok(sent) => sent,
            Err(NotSent::Busy) => return Ok(()),
            Err(NotSent::Refused(error)) => return Err(error),
        };
        self.send_saved_change("bots:peers:stop", input, &sent).await.map(drop)
    }

    /// Rotates a webhook event routine's link and shows it.
    pub fn rotate_event_routine_link_async(self: &Arc<Self>, bot_id: &str, routine_id: &str) {
        let bot_id = bot_id.to_owned();
        let routine_id = routine_id.to_owned();
        self.run(|bots| async move {
            let input = json!({ "botId": bot_id, "id": routine_id });
            let result = bots.call("bots:eventRoutines:rotateLink", input).await;
            bots.report_panel(bot_id, BotPanelPart::EventRoutineLink, result);
        });
    }

    /// Reads the Bot computers status again.
    pub fn bot_computer_refresh_async(self: &Arc<Self>, bot_id: &str) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.fresh_computer_status().await;
            bots.report_panel(bot_id, BotPanelPart::Computer, result);
        });
    }

    /// Starts a Bot's computer (a viewer grant with `start: true`).
    pub fn start_computer_async(self: &Arc<Self>, bot_id: &str) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let computers = Arc::clone(&bots.runtime.bot_computers);
            let id = bot_id.clone();
            let granted = tokio::task::spawn_blocking(move || computers.viewer_grant(&id, true))
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map(drop));
            let result = match granted {
                Ok(()) => bots.fresh_computer_status().await,
                Err(error) => Err(error),
            };
            bots.report_panel(bot_id, BotPanelPart::Computer, result);
        });
    }

    /// Takes over or gives back the Bot's computer, then reads the status again.
    pub fn computer_control_async(self: &Arc<Self>, bot_id: &str, take_over: bool) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let computers = &bots.runtime.bot_computers;
            if take_over {
                computers.control.take_over(&bot_id, aiden_bot_computers::types::BotComputerTakeOverSource::Viewer);
            } else {
                computers.control.give_back(&bot_id);
            }
            let result = bots.fresh_computer_status().await;
            bots.report_panel(bot_id, BotPanelPart::Computer, result);
        });
    }

    /// Runs the Bot's health checks now.
    pub fn check_health_async(self: &Arc<Self>, bot_id: &str) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.call("bots:health:check", json!({ "botId": bot_id })).await;
            bots.report_panel(bot_id, BotPanelPart::Health, result);
        });
    }

    /// Pauses the Bot: its run, its chat replies and its computer stop first.
    pub fn pause_bot_async(self: &Arc<Self>, bot_id: &str) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let by = aiden_bots::pause_store::BotPauseOrigin::Mac;
            let result = bots.runtime.sessions.pause(&bot_id, by).await;
            bots.live.report(BotUiOutcome::Stop { result });
            bots.read_summary_async(&bot_id);
        });
    }

    pub fn answer_access_async(self: &Arc<Self>, bot_id: &str, wait_id: String, choice: String) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let input = json!({ "botId": bot_id, "waitId": wait_id, "choice": choice });
            let result = bots
                .call("bots:answerAccessRequest", input)
                .await
                .map(|reply| reply.get("answered").and_then(Value::as_bool) == Some(true));
            bots.live.report(BotUiOutcome::Access { bot_id, wait_id, result });
        });
    }

    pub fn act_on_issue_async(self: &Arc<Self>, bot_id: &str, issue_id: String, action: Value) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let input = json!({ "botId": bot_id, "issueId": issue_id, "action": action });
            let result = bots.call("bots:issues:act", input).await.map(|_| "done".to_owned());
            bots.live.report(BotUiOutcome::Card { bot_id, card: BotCard::Issue { issue_id }, result });
        });
    }

    /// Answers a card the chat shows. Cards whose service is not in this build are refused.
    pub fn answer_card_async(self: &Arc<Self>, bot_id: &str, card: BotCard, decision: String) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = match &card {
                BotCard::WakeUp { wake_up_id } => bots.cancel_wake_up(&bot_id, wake_up_id).await,
                BotCard::SkippedRoutine { routine_id } => bots.run_routine(&bot_id, routine_id, None).await,
                BotCard::RunningRoutine { routine_id } => {
                    bots.stop_routine(&bot_id, routine_id, "Aiden couldn’t stop that routine.").await
                }
                BotCard::Settings { change_id } => bots.answer_settings(&bot_id, change_id, &decision).await,
                BotCard::Skill { proposal_id } => {
                    let input = json!({
                        "botId": bot_id,
                        "proposalId": proposal_id,
                        "decision": decision.as_str(),
                    });
                    bots.call("bots:skillProposals:respond", input).await.and_then(|reply| reply_status(&reply))
                }
                BotCard::Lesson { lesson_id } => {
                    let input = json!({ "botId": bot_id, "lessonId": lesson_id, "decision": decision.as_str() });
                    bots.call("bots:lessons:respond", input).await.and_then(|reply| reply_status(&reply))
                }
                BotCard::Learned { lesson_id } => {
                    bots.learning_undo_in_chat(&bot_id, json!({ "kind": "lesson", "lessonId": lesson_id })).await
                }
                BotCard::MemoryTidy { change_id } => {
                    bots.learning_undo_in_chat(&bot_id, json!({ "kind": "change", "changeId": change_id })).await
                }
                // An issue's action goes out through `act_on_issue_async`.
                BotCard::Issue { .. } => Err(UNCONFIRMED_ANSWER.to_owned()),
            };
            bots.live.report(BotUiOutcome::Card { bot_id, card, result });
        });
    }

    async fn learning_undo_in_chat(&self, bot_id: &str, target: Value) -> Result<String, String> {
        let input = json!({ "botId": bot_id, "target": target });
        let reply = self.invoke_raw("bots:learning:undoInChat", input).await?;
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            let code = reply.get("code").and_then(Value::as_str);
            if code == Some("conflict") {
                return Err(aiden_feature_bots_pages::learning_page::BOT_LEARNING_CONFLICT_MESSAGE.to_owned());
            }
            return Err("Aiden couldn’t undo that.".to_owned());
        }
        Ok("undone".to_owned())
    }

    async fn cancel_wake_up(&self, bot_id: &str, id: &str) -> Result<String, String> {
        let (bot_id, id) = (bot_id.to_owned(), id.to_owned());
        self.on_routines(move |host| match host.wake_ups().cancel(&bot_id, &id)? {
            Ok(_) => Ok("cancelled".to_owned()),
            Err(refused) => Err(refused.message),
        })
        .await
    }

    /// Starts a routine now; with `expected_updated_at`, only if it is still that revision.
    pub(crate) async fn run_routine(
        &self,
        bot_id: &str,
        routine_id: &str,
        expected_updated_at: Option<i64>,
    ) -> Result<String, String> {
        let input =
            BotRoutineRunNowInput { bot_id: bot_id.to_owned(), routine_id: routine_id.to_owned(), expected_updated_at };
        self.on_routines(move |host| host.routines().run_now(input).map(|_| "run_now".to_owned())).await
    }

    /// Stops a routine from the routines panel, which names it when that fails.
    pub fn stop_routine_async(self: &Arc<Self>, bot_id: &str, routine_id: String, name: &str) {
        let (bot_id, fallback) = (bot_id.to_owned(), format!("Aiden couldn’t stop {name}."));
        self.run(|bots| async move {
            let result = bots.stop_routine(&bot_id, &routine_id, &fallback).await;
            bots.live.report(BotUiOutcome::Card { bot_id, card: BotCard::RunningRoutine { routine_id }, result });
        });
    }

    async fn stop_routine(&self, bot_id: &str, routine_id: &str, fallback: &str) -> Result<String, String> {
        let input = json!({ "botId": bot_id, "routineId": routine_id });
        let stopped = self.call("bots:routines:stop", input).await;
        stopped.map(|_| "stopped".to_owned()).map_err(|error| user_facing_error_message(&error, fallback))
    }

    async fn answer_settings(&self, bot_id: &str, change_id: &str, decision: &str) -> Result<String, String> {
        let decision = serde_json::from_value(json!(decision)).map_err(|_| "That answer could not be sent.")?;
        let changes = Arc::clone(&self.runtime.services.settings_changes);
        let (bot_id, change_id) = (bot_id.to_owned(), change_id.to_owned());
        let answered = tokio::task::spawn_blocking(move || changes.respond(&bot_id, &change_id, decision, None))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        let answered = serde_json::to_value(answered).map_err(|error| error.to_string())?;
        if let Some(refused) = refusal(&answered) {
            return Err(refused);
        }
        let status = answered.get("status").and_then(Value::as_str);
        status.map(str::to_owned).ok_or_else(|| UNCONFIRMED_ANSWER.to_owned())
    }

    /// Runs a routine the pause skipped.
    pub fn run_skipped_async(self: &Arc<Self>, bot_id: &str, routine_id: String) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.run_routine(&bot_id, &routine_id, None).await;
            let card = BotCard::SkippedRoutine { routine_id };
            bots.live.report(BotUiOutcome::Card { bot_id, card, result });
        });
    }

    /// Removes a memory the person deleted, then reads what is left.
    pub fn remove_memory_async(self: &Arc<Self>, bot_id: &str, edit: BotMemoryEdit) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let input = json!({ "botId": bot_id, "edit": edit });
            let result = match bots.invoke_raw("bots:memory:edit", input).await {
                // Already gone is what the person wanted.
                Ok(reply) if text_at(Some(&reply), "code") == Some("entry_not_found") => Ok(()),
                Ok(reply) => refusal(&reply).map_or(Ok(()), Err),
                Err(error) => Err(error),
            };
            let at = bots.next_read();
            bots.live.report(BotUiOutcome::MemoryRemoved { bot_id: bot_id.clone(), edit, at, result });
            bots.report_part(&bot_id, BotPanelPart::Memory).await;
        });
    }

    async fn update_routine_enabled(
        &self,
        bot_id: &str,
        id: String,
        updated_at: i64,
        enabled: bool,
    ) -> Result<BotRoutine, String> {
        let input = BotRoutineUpdateInput {
            bot_id: bot_id.to_owned(),
            id,
            expected_updated_at: updated_at,
            name: None,
            schedule: None,
            prompt: None,
            timezone: None,
            enabled: Some(enabled),
        };
        self.on_routines(move |host| host.routines().update(input)).await
    }

    /// Pauses or resumes a routine; an open Routines tab follows.
    pub(crate) async fn set_routine_enabled(
        self: &Arc<Self>,
        bot_id: &str,
        id: String,
        updated_at: i64,
        enabled: bool,
    ) -> Result<(), String> {
        let result = self.update_routine_enabled(bot_id, id, updated_at, enabled).await;
        self.report_part(bot_id, BotPanelPart::Routines).await;
        result.map(drop)
    }

    pub fn set_routine_enabled_async(self: &Arc<Self>, bot_id: &str, id: String, updated_at: i64, enabled: bool) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let saved = bots.update_routine_enabled(&bot_id, id.clone(), updated_at, enabled).await;
            let result = saved.and_then(|routine| serde_json::to_value(routine).map_err(|error| error.to_string()));
            let at = bots.next_read();
            bots.live.report(BotUiOutcome::RoutineToggled { bot_id: bot_id.clone(), id, at, result });
            bots.report_part(&bot_id, BotPanelPart::Routines).await;
        });
    }

    /// `fixRoutine`: asks the Bot, in its chat, to find out why a routine failed and repair it.
    pub fn fix_routine_async(self: &Arc<Self>, bot_id: &str, routine_id: String, request: BotSendInput, done: String) {
        let bot_id = bot_id.to_owned();
        self.run(|bots| async move {
            let result = bots.runtime.sessions.send(&bot_id, request).await.map(|_| done);
            bots.live.report(BotUiOutcome::FixRoutine { routine_id, result });
        });
    }

    pub fn delete_routine_async(self: &Arc<Self>, bot_id: &str, id: String, updated_at: i64) {
        let bot_id = bot_id.to_owned();
        let input =
            BotRoutineDeleteInput { bot_id: bot_id.clone(), id: id.clone(), expected_updated_at: Some(updated_at) };
        self.run(|bots| async move {
            let result = bots.on_routines(move |host| host.routines().delete_in_background(input)).await;
            let at = bots.next_read();
            bots.live.report(BotUiOutcome::RoutineDeleted { bot_id: bot_id.clone(), id, at, result });
            bots.report_part(&bot_id, BotPanelPart::Routines).await;
        });
    }

    /// Whether the Bot may wake itself up. Returns the saved choice.
    pub fn set_self_wake_ups(&self, bot_id: &str, enabled: bool) -> Result<bool, String> {
        let saved = self.update_bot(bot_id, |input| input.self_wake_ups = Some(enabled))?;
        Ok(saved.self_wake_ups != Some(false))
    }

    /// Changes some of a Bot's settings and keeps the rest. Returns the saved Bot.
    pub fn update_bot(&self, bot_id: &str, change: impl FnOnce(&mut BotUpdateInput)) -> Result<BotDefinition, String> {
        self.try_update_bot(bot_id, |input| {
            change(input);
            Ok(())
        })
    }

    /// [`Self::update_bot`] for a change that may refuse what is saved now. Nothing can be saved between
    /// what `change` sees and its own save: the revision it saw goes with it.
    pub fn try_update_bot(
        &self,
        bot_id: &str,
        change: impl FnOnce(&mut BotUpdateInput) -> Result<(), String>,
    ) -> Result<BotDefinition, String> {
        let bot = self.get_bot(bot_id)?.ok_or("This Bot no longer exists.")?;
        let mut input = unchanged(&bot)?;
        change(&mut input)?;
        let saved = self.runtime.app_service.update_bot(&input).map_err(|error| error.to_string())?;
        self.runtime.services.announce_settings_change(bot_id);
        Ok(saved)
    }
}

/// An update that keeps everything about `bot`.
fn unchanged(bot: &BotDefinition) -> Result<BotUpdateInput, String> {
    serde_json::from_value(json!({
        "id": bot.id,
        "expectedRevision": bot.revision,
        "name": bot.name,
        "description": bot.description,
        "instructions": bot.instructions,
        "avatar": serde_json::to_value(bot.avatar).map_err(|error| error.to_string())?,
    }))
    .map_err(|error| error.to_string())
}

fn read<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    serde_json::from_value(value.clone()).map_err(|_| "This Bot’s details could not be read.".to_owned())
}

fn read_list<T: DeserializeOwned>(value: Option<&Value>) -> Result<Vec<T>, String> {
    value.map_or_else(|| Ok(Vec::new()), read)
}

fn health_status(report: &BotHealthReport) -> BotHealthStatus {
    if report.results.iter().any(|result| result.status == BotHealthCheckStatus::NeedsYou) {
        BotHealthStatus::NeedsYou
    } else {
        BotHealthStatus::Ready
    }
}

/// Shows what a read of one part brought back.
pub(super) fn land(app: &mut App, part: BotPanelPart, result: Result<Value, String>) {
    if part == BotPanelPart::Health {
        app.bots_ui.health_checking = false;
    }
    let shown = result.and_then(|value| {
        super::ui::settle_from_host(app, part, &value);
        show(app, part, value)
    });
    if part == BotPanelPart::Routines {
        app.bots_ui.routines_load_error = shown.is_err();
    }
    super::side_panel::landed(app, part, shown.is_ok());
    if part == BotPanelPart::Computer && shown.is_ok() {
        super::side_panel::start_chosen_computer(app);
        super::computer_screen::drain_starts(app);
    }
    if let Err(error) = shown {
        match part {
            BotPanelPart::OpenWork => app.bots_ui.open_work_page.error = Some(error),
            BotPanelPart::PeerExchange => {
                if let Some(view) = &mut app.bots_ui.peer_exchange {
                    view.busy = false;
                    view.error = Some(error);
                }
            }
            BotPanelPart::PeerSettings | BotPanelPart::PeerCatalog | BotPanelPart::PeerExchanges => {
                app.bots_ui.peers_manager.error = Some(error)
            }
            BotPanelPart::Watches => app.bots_ui.connector_watches.error = Some(error),
            BotPanelPart::WatchDiscover | BotPanelPart::WatchPreview => {
                app.bots_ui.connector_watches.error = Some(error)
            }
            BotPanelPart::Computer => {
                app.bots_ui.computer_section.acting = false;
                if app.bots_ui.computer_tab.starting {
                    app.bots_ui.computer_tab.fail_start(error);
                } else {
                    app.bots_ui.computer_section.status_error = true;
                    super::computers::no_computers(app);
                }
            }
            BotPanelPart::RoutineModelLoad => {
                if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                    dialog.load_error = true;
                    dialog.busy = false;
                }
            }
            BotPanelPart::RoutineModelSave => {
                if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                    dialog.load_error = false;
                    dialog.busy = false;
                    dialog.error = Some(error);
                }
            }
            BotPanelPart::Routines | BotPanelPart::Handoff => {}
            BotPanelPart::ChatPlaces => {
                if let Some(dialog) = &mut app.bots_ui.chat_places {
                    dialog.view_error = true;
                }
            }
            BotPanelPart::StartedChats => {
                if let Some(dialog) = &mut app.bots_ui.chat_places {
                    dialog.started_error = true;
                }
            }
            BotPanelPart::OpenWorkEvidence => {
                app.bots_ui.open_work_page.error = Some(error);
            }
            _ => app.toast_error_now(&error, None),
        }
    }
    super::ui::show_waiting_changes(app);
}

fn show(app: &mut App, part: BotPanelPart, mut value: Value) -> Result<(), String> {
    match part {
        BotPanelPart::Health => {
            // Null until the first check.
            if !value.is_null() {
                let report: BotHealthReport = read(&value)?;
                let paused = app.bots_ui.chat_header.paused;
                app.bots_ui.health_status = Some(if paused { BotHealthStatus::Paused } else { health_status(&report) });
                app.bots_ui.health_report = Some(report);
            }
        }
        BotPanelPart::Memory => {
            if value.get("updatedAt").is_none_or(Value::is_null) {
                value["updatedAt"] = json!(0);
            }
            if value.get("readable").is_none() {
                value["readable"] = json!(true);
            }
            app.bots_ui.memory_page.view = read(&value)?;
        }
        BotPanelPart::OpenWork => {
            app.bots_ui.open_work_page.snapshot = read(&value)?;
            app.bots_ui.open_work_page.error = None;
            // Someone else changed the item being edited: ask before saving over it.
            if app.bots_ui.saving.is_none()
                && let Some(editor) = &mut app.bots_ui.open_work_page.editor
                && let Some(item) = editor
                    .editing_id
                    .as_ref()
                    .and_then(|id| app.bots_ui.open_work_page.snapshot.items.iter().find(|item| &item.id == id))
            {
                editor.conflict_item = (item.revision != editor.expected_revision).then(|| item.clone());
            }
        }
        BotPanelPart::PeerSettings => {
            super::ui::show_peer_settings(app, read(&value)?, false);
        }
        BotPanelPart::PeerExchanges => app.bots_ui.peer_exchanges = read_list(value.get("exchanges"))?,
        BotPanelPart::PeerExchange => {
            let id = value.get("exchangeId").and_then(Value::as_str).unwrap_or_default();
            // An answer for an exchange that was closed has nothing to show.
            if let Some(view) = app.bots_ui.peer_exchange.as_mut().filter(|view| view.exchange_id == id) {
                view.busy = false;
                let mut exchange = value.get("exchange").cloned().unwrap_or(Value::Null);
                if exchange.is_null() {
                    view.exchange = None;
                    view.error = Some("This exchange is no longer available.".to_owned());
                } else {
                    exchange["requestText"] = exchange.pointer("/request/text").cloned().unwrap_or_default();
                    view.exchange = Some(read(&exchange)?);
                }
            }
        }
        BotPanelPart::PeerCatalog => app.bots_ui.peers_manager.catalog = Some(read(&value)?),
        BotPanelPart::EventRoutines => app.bots_ui.event_routines = read(&value)?,
        BotPanelPart::Routines => {
            // One record this app can't read leaves the rest on screen.
            app.bots_ui.routines = read_list::<Value>(value.get("routines"))?
                .into_iter()
                .filter_map(|routine| serde_json::from_value(routine).ok())
                .collect();
            app.bots_ui.wake_ups = read_list::<BotWakeUpRoutine>(value.get("wakeUps"))?;
        }
        BotPanelPart::Watches => {
            app.bots_ui.connector_watches.supported = value.get("supported").and_then(Value::as_bool) == Some(true);
            app.bots_ui.connector_watches.unavailable_reason =
                value.get("unavailableReason").and_then(Value::as_str).map(str::to_owned);
            app.bots_ui.connector_watches.templates = read_list(value.get("templates"))?;
            app.bots_ui.connector_watches.watches = read_list(value.get("watches"))?;
            app.bots_ui.connector_watches.now_ms = Some(app.now());
            app.bots_ui.connector_watches.error = None;
            let saving = app.bots_ui.saving.is_some();
            let watches = &mut app.bots_ui.connector_watches;
            if !saving
                && let Some(draft) = &mut watches.draft
                && let Some(watch) =
                    draft.editing_id.as_ref().and_then(|id| watches.watches.iter().find(|watch| &watch.id == id))
            {
                draft.conflict_watch =
                    (draft.expected_revision.as_deref() != Some(watch.revision.as_str())).then(|| watch.clone());
            }
        }
        BotPanelPart::Learning => {
            app.bots_ui.learning_overview = read(&value)?;
        }
        BotPanelPart::Browser => {
            let workspace_id = value.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned();
            let tabs: Vec<BotBrowserTabInfo> = read_list(value.get("tabs"))?;
            let active = value.get("activeTabId").and_then(Value::as_str).map(str::to_owned);
            app.bots_ui.browser_tab.workspace_id = workspace_id.clone();
            app.bots_ui.browser_tab.on_browser_state(&workspace_id, tabs, active);
            super::side_panel::reveal_browser(app);
        }
        BotPanelPart::Computer => super::computers::land(app, &value)?,
        BotPanelPart::RoutineModelLoad => {
            let settings: Option<BotRoutineModelSettings> =
                value.get("settings").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value(v.clone()).ok());
            let catalog: Option<BotRoutineModelCatalog> =
                value.get("catalog").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value(v.clone()).ok());
            let runs: Vec<BotRoutineRunRecord> = value
                .get("runs")
                .and_then(Value::as_array)
                .map(|items| items.iter().cloned().filter_map(|item| serde_json::from_value(item).ok()).collect())
                .unwrap_or_default();
            if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                if let Some(settings) = settings {
                    dialog.settings = Some(settings.clone());
                    apply_routine_model_selection(dialog, &settings.selection);
                }
                if let Some(catalog) = catalog {
                    dialog.catalog = Some(catalog);
                }
                dialog.runs = runs;
                dialog.load_error = false;
                dialog.busy = false;
            }
        }
        BotPanelPart::RoutineModelSave => {
            if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                dialog.busy = false;
                if value.get("ok").and_then(Value::as_bool) == Some(true) {
                    if let Some(settings) = value
                        .get("settings")
                        .filter(|v| !v.is_null())
                        .and_then(|v| serde_json::from_value::<BotRoutineModelSettings>(v.clone()).ok())
                    {
                        dialog.settings = Some(settings.clone());
                        apply_routine_model_selection(dialog, &settings.selection);
                    }
                    dialog.error = None;
                    dialog.conflict = None;
                    dialog.message = Some("Routine model saved. Future runs use this choice.".to_owned());
                } else {
                    let code = value.get("code").and_then(Value::as_str).unwrap_or_default();
                    let error = value
                        .get("error")
                        .or_else(|| value.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("That model choice could not be saved.")
                        .to_owned();
                    if code == "conflict"
                        && let Some(conflict) = value
                            .get("settings")
                            .filter(|v| !v.is_null())
                            .and_then(|v| serde_json::from_value::<BotRoutineModelSettings>(v.clone()).ok())
                    {
                        dialog.conflict = Some(conflict);
                    }
                    dialog.error = Some(error);
                }
            }
        }
        BotPanelPart::WatchDiscover => {
            let choices: Vec<ConnectorSourceChoice> = read_list(value.get("choices"))?;
            app.bots_ui.connector_watches.discovered = choices;
            app.bots_ui.connector_watches.error = None;
            let reasons: Vec<String> = value
                .get("unavailableReasons")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            if !reasons.is_empty() {
                app.bots_ui.connector_watches.notice = Some(reasons.join(" "));
            }
        }
        BotPanelPart::WatchPreview => {
            app.bots_ui.connector_watches.preview = value
                .get("preview")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            app.bots_ui.connector_watches.preview_meta = value.get("result").and_then(Value::as_str).map(|result| {
                aiden_feature_bots_pages::connector_watches::BotConnectorWatchPreviewMeta {
                    item_count: value.get("itemCount").and_then(Value::as_u64).unwrap_or(0) as usize,
                    change_count: value.get("changeCount").and_then(Value::as_u64).unwrap_or(0) as usize,
                    result: result.to_owned(),
                }
            });
            app.bots_ui.connector_watches.error = None;
        }
        BotPanelPart::EventRoutineLink => {
            let link = value.get("link").and_then(Value::as_str).map(str::to_owned);
            app.bots_ui.event_routine_shown_link = Some(link);
        }
        BotPanelPart::OpenWorkEvidence => {
            if value.is_null() {
                app.bots_ui.open_work_page.error = Some("That evidence is no longer available.".to_owned());
            } else {
                app.bots_ui.open_work_page.evidence =
                    Some(aiden_feature_bots_pages::open_work_page::OpenWorkEvidenceView {
                        title: value.get("title").and_then(Value::as_str).unwrap_or("Evidence").to_owned(),
                        text: value.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    });
            }
        }
        BotPanelPart::ChatPlaces => {
            let view: BotChatPlacesView = read(&value)?;
            app.bots_ui.advanced.chat_places_summary = bot_chat_places_summary(Some(&view));
            if let Some(dialog) = &mut app.bots_ui.chat_places {
                dialog.view_error = false;
                dialog.view = Some(view.clone());
            }
            app.bots_ui.chat_places_view = Some(view);
        }
        BotPanelPart::StartedChats => {
            let started = read(&value)?;
            if let Some(dialog) = &mut app.bots_ui.chat_places {
                dialog.started_error = false;
                dialog.started = Some(started);
            }
        }
        BotPanelPart::Handoff => {
            let wait_id = value.get("waitId").and_then(Value::as_str).unwrap_or_default().to_owned();
            let opened = value.get("opened").and_then(Value::as_str).unwrap_or("none").to_owned();
            let error = value.get("error").and_then(Value::as_str).map(str::to_owned);
            app.bots_ui.chat_pane.on_handoff_open(&wait_id, &opened, error.as_deref());
            if error.is_none() && (opened == "browser" || opened == "computer") {
                super::side_panel::reveal(app, &opened);
            }
        }
    }
    Ok(())
}

fn apply_routine_model_selection(
    dialog: &mut aiden_feature_bots_pages::routine_models::BotRoutineModelDialogState,
    selection: &BotRoutineModelSelection,
) {
    match selection {
        BotRoutineModelSelection::Inherit => {
            dialog.mode_selected = false;
            dialog.primary = None;
            dialog.fallback_enabled = false;
            dialog.fallback = None;
        }
        BotRoutineModelSelection::Selected { primary, fallback } => {
            dialog.mode_selected = true;
            dialog.primary = Some(primary.clone());
            dialog.fallback_enabled = fallback.is_some();
            dialog.fallback = fallback.clone();
        }
    }
}

fn browser_tab_info(tab: &aiden_browser::types::BrowserTab) -> BotBrowserTabInfo {
    BotBrowserTabInfo {
        id: tab.id.clone(),
        workspace_id: tab.workspace_id.clone(),
        url: tab.url.clone(),
        title: tab.title.clone(),
        agent_controlling: tab.agent_controlling,
        held_for_person: tab.held_for_person.as_ref().map(|held| BrowserTabHold {
            reason: match held.reason {
                aiden_browser::types::BrowserHoldReason::SignIn => "sign_in",
                aiden_browser::types::BrowserHoldReason::Handoff => "handoff",
                aiden_browser::types::BrowserHoldReason::Takeover => "takeover",
            }
            .to_owned(),
        }),
        can_go_back: tab.can_go_back,
        can_go_forward: tab.can_go_forward,
        loading: tab.loading,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::app::{App, LaunchEnv};
    use aiden_bots::types::BotCreateInput;

    #[test]
    fn only_a_matching_answer_confirms_a_change() {
        let outcome = |channel: &str, input: &Value, reply: Value| change_outcome(channel, input, &Ok(reply));
        let watch = json!({ "id": "w-1", "mutationId": "m-1" });
        let run = "bots:connectorWatches:runNow";
        assert_eq!(outcome(run, &watch, json!({ "id": "w-1", "revision": "r" })), ChangeOutcome::Confirmed);
        assert_eq!(outcome(run, &watch, json!({ "id": "w-2", "revision": "r" })), ChangeOutcome::Unknown);
        assert_eq!(outcome(run, &watch, json!({ "ok": false, "code": "unavailable" })), ChangeOutcome::Refused);
        assert_eq!(change_outcome(run, &watch, &Err("lost".to_owned())), ChangeOutcome::Unknown);

        let peers = "bots:peers:mutate";
        assert_eq!(outcome(peers, &json!({}), json!({ "ok": false, "code": "unavailable" })), ChangeOutcome::Unknown);
        assert_eq!(outcome(peers, &json!({}), json!({ "ok": false, "code": "conflict" })), ChangeOutcome::Refused);

        let stop = json!({ "mutation": { "action": "stop_and_dismiss", "mutationId": "m-1" } });
        let stopped = |state: &str| json!({ "ok": true, "mutationId": "m-1", "stop": { "state": state } });
        assert_eq!(outcome("bots:openWork:mutate", &stop, stopped("requested")), ChangeOutcome::Unknown);
        assert_eq!(outcome("bots:openWork:mutate", &stop, stopped("stopped")), ChangeOutcome::Confirmed);
        assert_eq!(
            outcome("bots:openWork:mutate", &stop, json!({ "ok": true, "mutationId": "m-1" })),
            ChangeOutcome::Unknown
        );
    }

    fn test_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let paths = crate::launch::test_profile(dir.path());
        crate::launch::bootstrap(&paths).expect("bootstrap");
        let mut app = App::new(paths, env);
        let bot = app
            .services
            .bots
            .runtime
            .bot_store
            .create_with_id("bot-ui-test", &BotCreateInput::new("Planner", "Helps plan meals"))
            .expect("seed bot");
        app.bots_ui.open_bot(Some(&bot), &bot.id);
        app.bots_ui.panel_open = true;
        (dir, app)
    }

    #[test]
    fn learning_panel_reads_real_history_and_undo_and_remove_work() {
        let (_dir, mut app) = test_app();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        std::fs::create_dir_all(app.paths.user_data.join("bots").join("bot-ui-test")).expect("bot profile dir");
        runtime
            .memory
            .apply(
                "bot-ui-test",
                aiden_bots::memory::BotMemoryTarget::Memory,
                &[aiden_bots::memory::BotMemoryOperation::Add { content: "Likes green tea.".to_owned() }],
                &Default::default(),
            )
            .expect("memory add");
        let view = runtime.memory.view("bot-ui-test").expect("memory view");
        let entry_id = view.memory.entries[0].id.clone();
        let before = crate::bots::tools::memory_text_from_view(&view);
        let edited = rt
            .block_on(app.services.bots.call(
                "bots:memory:edit",
                json!({
                    "botId": "bot-ui-test",
                    "edit": { "kind": "replace", "target": "memory", "entryId": entry_id, "text": "Likes oolong tea." }
                }),
            ))
            .expect("memory edit");
        assert_eq!(edited.get("ok").and_then(Value::as_bool), Some(true));

        // A hand edit isn't learning; a tidy is.
        let after = crate::bots::tools::memory_text_from_view(&runtime.memory.view("bot-ui-test").expect("view"));
        runtime
            .services
            .record_learning_change(aiden_bots::learning::BotLearningChangeInput {
                bot_id: "bot-ui-test".to_owned(),
                kind: "memory_tidy".to_owned(),
                summary: "Tidied memory".to_owned(),
                target: aiden_bots::learning::BotLearningTarget::Memory,
                before: Some(before),
                after: Some(after),
                fingerprint_before: None,
            })
            .expect("record tidy");
        let learning =
            rt.block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Learning)).expect("learning get");
        assert!(learning.get("changes").and_then(Value::as_array).is_some_and(|changes| !changes.is_empty()));
        let change_id = learning["changes"][0]["id"].as_str().expect("change id").to_owned();
        land(&mut app, BotPanelPart::Learning, Ok(learning));
        assert!(!app.bots_ui.learning_overview.changes.is_empty());
        assert_eq!(app.bots_ui.learning_overview.changes[0].id, change_id);

        let added_lesson = runtime
            .services
            .lessons
            .add(
                "bot-ui-test",
                aiden_bots::lessons::BotLessonAddInput {
                    scope: aiden_bots::lessons::BotLessonScope::Bot,
                    cue: "Formatting".to_owned(),
                    lesson: "Keep answers short.".to_owned(),
                    component: "output_format".to_owned(),
                    evidence: vec!["run-1".to_owned()],
                    verdict: "helped".to_owned(),
                    source: "reflection".to_owned(),
                    status: aiden_bots::lessons::BotLessonStatus::Active,
                    retires: None,
                },
            )
            .expect("add lesson");
        let lesson_id = match added_lesson {
            aiden_bots::lessons::BotLessonAddOutcome::Added { lesson, .. } => lesson.id,
            other => panic!("expected added lesson, got {other:?}"),
        };
        let kept = |learning: &serde_json::Value| {
            learning["lessons"].as_array().is_some_and(|lessons| {
                lessons.iter().any(|lesson| lesson["lesson"].as_str() == Some("Keep answers short."))
            })
        };
        let learning = rt
            .block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Learning))
            .expect("learning with lesson");
        assert!(kept(&learning));
        let removed = rt
            .block_on(
                app.services.bots.call("bots:lessons:remove", json!({ "botId": "bot-ui-test", "lessonId": lesson_id })),
            )
            .expect("lesson remove");
        assert_eq!(removed.get("ok").and_then(Value::as_bool), Some(true));
        let learning = rt
            .block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Learning))
            .expect("learning after lesson");
        assert!(!kept(&learning));
        let undone = rt
            .block_on(
                app.services.bots.call("bots:learning:undo", json!({ "botId": "bot-ui-test", "changeId": change_id })),
            )
            .expect("learning undo");
        assert_eq!(undone.get("ok").and_then(Value::as_bool), Some(true));
        let restored = runtime.memory.view("bot-ui-test").expect("restored memory");
        assert_eq!(restored.memory.entries[0].text, "Likes green tea.");
    }

    #[test]
    fn panel_show_updates_browser_computer_watches_and_handoff_state() {
        let (_dir, mut app) = test_app();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        if app.services.bots.runtime.managed_workspace.resolve("bot-ui-test").is_err() {
            app.services.bots.runtime.managed_workspace.provision("bot-ui-test", None).expect("provision");
        }
        let browser =
            rt.block_on(app.services.bots.read_part("bot-ui-test", BotPanelPart::Browser)).expect("browser workspace");
        let workspace_id = browser["workspaceId"].as_str().expect("workspace id").to_owned();
        assert!(!workspace_id.is_empty());
        land(&mut app, BotPanelPart::Browser, Ok(browser));
        assert_eq!(app.bots_ui.browser_tab.workspace_id, workspace_id);

        let computers = json!({
            "supported": true,
            "status": {
                "setup": { "kind": "ready", "baseVersion": "13", "baseBuild": "20261123-2671", "updateAvailable": false },
                "settings": { "maxRunning": 2, "idleStopMinutes": 10, "defaultComputerMode": "shared" },
                "diskUsedBytes": 0,
                "vms": [],
                "computers": [],
                "requirements": {
                    "downloadBytes": 1,
                    "baseDiskBytes": 1,
                    "setupFreeBytes": 1,
                    "memoryPerComputerBytes": 1,
                    "baseVersion": "13",
                    "maxRunningLimit": 2
                }
            }
        });
        land(&mut app, BotPanelPart::Computer, Ok(computers));
        assert!(app.bots_ui.computer_section.status.is_some());
        assert!(!app.bots_ui.computer_section.status_error);

        let watches = json!({
            "supported": true,
            "templates": [{
                "id": "mail_messages",
                "kind": "email",
                "label": "New emails",
                "available": true
            }],
            "watches": [{
                "id": "w-1",
                "botId": "bot-ui-test",
                "name": "Receipts",
                "prompt": "File receipts",
                "condition": { "kind": "email", "unreadOnly": false },
                "everyMinutes": 30,
                "revision": "r1",
                "templateId": "mail_messages",
                "enabled": true,
                "state": "waiting"
            }]
        });
        land(&mut app, BotPanelPart::Watches, Ok(watches));
        assert!(app.bots_ui.connector_watches.supported);
        assert_eq!(app.bots_ui.connector_watches.templates.len(), 1);
        assert_eq!(app.bots_ui.connector_watches.watches.len(), 1);
        assert_eq!(app.bots_ui.connector_watches.watches[0].name, "Receipts");

        land(&mut app, BotPanelPart::Handoff, Ok(json!({ "waitId": "wait-1", "opened": "browser" })));
        assert!(app.bots_ui.panel_open);
        assert_eq!(app.bots_ui.panel_tab, "browser");
        assert!(!app.bots_ui.chat_pane.handoff_open_in_flight);
    }
}
