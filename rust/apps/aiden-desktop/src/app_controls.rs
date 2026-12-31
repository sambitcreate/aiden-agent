//! App-control tools (`aiden_help`, `aiden_get_state`, `aiden_show_controls`, `aiden_set_preference`,
//! `aiden_open`) and the settings cards of a reply (`tests/e2e/app-controls.spec.ts`).

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use aiden_config::PortableConfigStores;
use aiden_core::{Clock, Platform};
use aiden_feature_design_mode::panels::tweaks_panel::whole_hex;
use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::{Object, Value, json};
use aiden_protocol::ChatMessage;
use aiden_settings_service::app_controls::{AppControlOperation, turns_a_capability_on};
use aiden_settings_service::app_controls_service::{
    AppControlContext, AppControlHost, AppControlReceipt, AppControlRow, AppControlSnapshot, AppControlState,
    AppControlsService, CommitNote, ModelProvider, NewChatModels, ReceiptStatus, StoredAppOperation,
    new_chat_model_choices, operations_to_value, parse_operations,
};
use aiden_settings_service::app_tools::{AidenAppTools, AppToolChat, AppToolTurn, aiden_app_tool_declarations};
use aiden_settings_service::appearance::check_appearance_control;
use aiden_shared::app_controls::parse_app_control_panels;
use aiden_theme::generated::RADII;
use aiden_tools::seam::{ExecutionMode, ReplayPolicy, ToolError, ToolResult, ToolSpec};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{SelectSize, input_with, select_trigger};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::components::{DISABLED_OPACITY, controls};
use aiden_ui::{Pal, Type};
use rune::{El, Key, TextEdit, col, el, row, text};

use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::hosts::kit;

mod old_cards;
mod shown;

pub use old_cards::move_old_cards;
pub use shown::{ReplyCards, ShownCards};

pub use aiden_settings_service::app_tools::AIDEN_APP_TOOL_NAMES;

pub fn is_app_control_tool(name: &str) -> bool {
    AIDEN_APP_TOOL_NAMES.contains(&name)
}

/// A card of the open chat's saved replies.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
    chat_id: String,
    id: String,
    topic: String,
    /// The workspace the chat belonged to when the card was shown.
    workspace_id: Option<String>,
    /// What the card says when its settings cannot be read.
    fallback: String,
}

impl Card {
    /// The cards `message` shows in `chat_id`.
    fn of(chat_id: &str, message: &ChatMessage) -> Vec<Self> {
        let panels = parse_app_control_panels(message.extra.get("appPanels")).unwrap_or_default();
        let card = |panel: &Value| {
            let text = |key: &str| panel.get(key).and_then(Value::as_str).map(str::to_owned);
            Some(Self {
                chat_id: chat_id.to_owned(),
                id: text("id")?,
                topic: text("topic")?,
                workspace_id: text("workspaceId"),
                fallback: text("fallback")?,
            })
        };
        panels.iter().filter_map(card).collect()
    }

    fn key(&self) -> CardKey {
        (self.chat_id.clone(), self.id.clone())
    }
}

/// A chat and one of its cards.
type CardKey = (String, String);

/// A change a card asked for.
#[derive(Clone, Debug)]
struct CardChange {
    card: Card,
    label: String,
    scope: String,
    /// `AppControlOperation`.
    operation: Value,
}

#[derive(Debug, Default)]
pub struct AppControlsUi {
    /// The service behind the cards and the agent's tools, opened when first needed.
    service: OnceCell<Arc<DesktopAppControls>>,
    /// Per-card status text (`"Saved."`).
    status: HashMap<CardKey, String>,
    /// The card and row whose choices are open.
    open_select: Option<(CardKey, String)>,
    /// The color being typed on a card.
    color_draft: ColorDraft,
    /// A change waiting for "Apply change".
    confirmation: Option<CardChange>,
    confirmation_dialog: DialogState,
    /// The change being saved, with its control: what works in a workspace stops before its memory
    /// changes, and that happens away from the window.
    saving: Option<(CardKey, String)>,
    /// Changes that were not confirmed ("Check change").
    retry: HashMap<CardKey, CardChange>,
    /// Raised when a card should read its settings again.
    pub generation: u64,
    snapshots: RefCell<HashMap<CardKey, ReadSnapshot>>,
    /// The App Proposal cards beside them.
    pub proposals: crate::app_proposals::AppProposalsUi,
}

/// The [`AppControlsUi::generation`] a card read its settings at and the workspace its chat was in,
/// and what it read.
type ReadSnapshot = ((u64, Option<String>), Result<AppControlSnapshot, String>);

const GONE: &str = "This control panel is unavailable.";

/// `appControlRevision(state, control)` over the runtime projection of a settings document
/// (the shared `aiden_settings_service::app_controls` implementation the settings lease checks).
pub fn app_control_revision(settings_doc: &Value, control: &str, workspace_id: Option<&str>) -> String {
    let empty = Object::new();
    let settings =
        settings_doc.get("settings").and_then(Value::as_object).or_else(|| settings_doc.as_object()).unwrap_or(&empty);
    let state = aiden_settings_service::runtime_settings_from(settings);
    let workspace = workspace_id.map(|id| {
        let mut workspace = Object::new();
        workspace.insert("id", Value::from(id));
        workspace
    });
    aiden_settings_service::app_controls::app_control_revision(&state, workspace.as_ref(), control)
}

/// `app-control-operations.json`: every change written down before it runs.
const OPERATIONS_FILE: &str = "app-control-operations.json";

/// What [`AppControlsService`] reads and writes through in the app (`app-controls-main.ts`).
pub struct DesktopAppControlHost {
    stores: Arc<PortableConfigStores>,
    config: aiden_settings_service::ConfigStore,
    workspaces: Arc<aiden_remote_host::workspace_service::WorkspaceService>,
    providers: crate::providers::services::ProviderServices,
    operations: DataStore<Value>,
    rollout: aiden_web::search::rollout::WebSearchRolloutPolicy,
    /// Settings → Appearance has an edit it has not saved yet (`appearancePreview.pending`).
    appearance_pending: AtomicBool,
    /// `capabilities.dockIcon`: only a Mac has one.
    dock_icon: bool,
    clock: Arc<dyn Clock>,
    ui: UiSender,
    /// Tells paired phones to read their settings cards again.
    phones: Arc<aiden_remote_host::progress_events::ChatProgressEvents>,
}

impl DesktopAppControlHost {
    fn settings(&self) -> Result<Object, String> {
        let document = self.stores.settings.load().map_err(|error| error.to_string())?;
        let empty = Object::new();
        Ok(aiden_settings_service::runtime_settings_from(
            document.get("settings").and_then(Value::as_object).unwrap_or(&empty),
        ))
    }

    fn workspace(&self, workspace_id: &str) -> Result<Option<Object>, String> {
        let document = self.stores.local.load().map_err(|error| error.to_string())?;
        let workspaces = document.get("workspaces").and_then(Value::as_array).into_iter().flatten();
        Ok(workspaces
            .filter_map(Value::as_object)
            .find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(workspace_id))
            .cloned())
    }

    fn new_chat_models(&self, settings: &Object) -> Result<NewChatModels, String> {
        let providers = crate::providers::load_providers(&self.stores, &|p| self.providers.has_stored_key(p))?;
        let providers: Vec<ModelProvider> = providers
            .into_iter()
            .map(|provider| {
                let metadata = provider.model_metadata.unwrap_or_default();
                let kind = |model: &str| metadata.get(model)?.model_type.clone();
                ModelProvider {
                    models: provider.models.iter().map(|model| (model.clone(), kind(model))).collect(),
                    id: provider.id,
                    label: provider.label,
                    has_key: provider.has_key,
                    needs_key: provider.needs_key,
                }
            })
            .collect();
        Ok(new_chat_model_choices(&providers, settings))
    }

    fn commit_workspace_memory(
        &self,
        operation: &AppControlOperation,
        context: &AppControlContext<'_>,
    ) -> Result<(), String> {
        let settings = self.settings()?;
        let revision = |settings: &Object, workspace: &Object| {
            aiden_settings_service::app_controls::app_control_revision(settings, Some(workspace), &operation.control)
        };
        let before_save = |workspace: Option<&Object>| -> Result<(), String> {
            context.authorize.map_or(Ok(()), |authorize| authorize())?;
            let current = self.settings()?;
            let same = workspace.is_some_and(|workspace| revision(&current, workspace) == operation.expected_revision);
            let remote_allowed = !context.remote || current.get("remoteAppControlsEnabled") == Some(&Value::Bool(true));
            let enabled = aiden_settings_service::app_controls::app_control_policy(&current) != "disabled";
            if same && remote_allowed && enabled && (context.is_current)() {
                Ok(())
            } else {
                Err("Workspace control authority changed. Refresh this control.".to_owned())
            }
        };
        let assert_current = |workspace: &Object| -> Result<(), String> {
            if (context.is_current)() && revision(&settings, workspace) == operation.expected_revision {
                Ok(())
            } else {
                Err("Workspace settings changed. Refresh this control.".to_owned())
            }
        };
        let options = aiden_remote_host::workspace_service::MutationOptions {
            assert_current: Some(&assert_current),
            before_save: Some(&before_save),
        };
        let id = context.workspace_id.ok_or("Select an existing workspace first.")?;
        self.workspaces.update(id, &json!({ "memoryEnabled": operation.value.clone() }), options).map(|_| ())
    }
}

impl AppControlHost for DesktopAppControlHost {
    fn read(&self, workspace_id: Option<&str>) -> Result<AppControlState, String> {
        let settings = self.settings()?;
        let new_chat_models = Some(self.new_chat_models(&settings)?);
        let workspace = workspace_id.map_or(Ok(None), |id| self.workspace(id))?;
        Ok(AppControlState { settings, workspace, new_chat_models, dock_icon: self.dock_icon })
    }

    fn commit(
        &self,
        operation: &AppControlOperation,
        context: &AppControlContext<'_>,
    ) -> Result<Option<CommitNote>, String> {
        if operation.control == "memory.workspace" {
            self.commit_workspace_memory(operation, context)?;
        } else {
            let input = json!({
                "control": operation.control.as_str(),
                "value": operation.value.clone(),
                "expectedRevision": operation.expected_revision.as_str(),
                "operationId": operation.operation_id.as_str(),
            });
            self.config
                .update_app_control(&input, context.is_current, context.remote, context.authorize)
                .map_err(|error| error.to_string())?;
        }
        self.ui.send(UiEvent::App(AppEvent::AppControlChanged {
            control: operation.control.clone(),
            value: operation.value.clone(),
        }));
        let previewing =
            operation.control.starts_with("appearance.") && self.appearance_pending.load(Ordering::Relaxed);
        Ok(previewing.then(|| CommitNote {
            effective: "after_preview".to_owned(),
            warning: Some(
                "Saved. An Appearance preview is still active; this preference applies when that preview ends."
                    .to_owned(),
            ),
        }))
    }

    fn load_operations(&self) -> Result<Vec<StoredAppOperation>, String> {
        let stored = self.operations.load().map_err(|error| error.to_string())?;
        Ok(parse_operations(&stored).unwrap_or_default())
    }

    fn save_operations(&self, operations: &[StoredAppOperation]) -> Result<(), String> {
        self.operations.save(operations_to_value(operations), &|| true).map_err(|error| error.to_string())
    }

    fn changed(&self) {
        // The window's own cards read the change with its copy of the settings (`commit`).
        self.phones.app_controls_changed();
    }

    // What is refused here is not written down, so it leaves no change that may or may not have run.
    // Settings → Appearance saves its whole edited look shortly after each change, so a change made
    // now would be overwritten by that save.
    fn admit(&self, operation: &AppControlOperation) -> Result<(), String> {
        if operation.control.starts_with("appearance.") {
            if self.appearance_pending.load(Ordering::Relaxed) {
                return Err(
                    "Settings → Preferences → Appearance has changes that are still being saved. Try again in a moment, or change it there."
                        .to_owned(),
                );
            }
            check_appearance_control(&self.settings()?, &operation.control, &operation.value)?;
        }
        if operation.control == "webSearch.enabled" {
            aiden_web::search::rollout::assert_web_search_rollout_mutation_allowed(
                aiden_web::search::rollout::WebSearchRolloutMutation::SetEnabled,
                None,
                self.rollout,
            )?;
        }
        Ok(())
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }
}

/// `appControlsService`: one for the app, shared by its cards and every chat's tools.
pub struct DesktopAppControls {
    pub(crate) service: AppControlsService<DesktopAppControlHost>,
    ids: Arc<dyn aiden_core::IdSource>,
    target: String,
    /// The cards each chat's running turn has shown.
    shown: shown::ShownPanels,
}

impl std::fmt::Debug for DesktopAppControls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopAppControls").finish_non_exhaustive()
    }
}

impl DesktopAppControls {
    fn open(app: &App) -> Self {
        let operations = DataStore::at(
            OPERATIONS_FILE,
            Value::Array(Vec::new()),
            app.paths.user_data.clone(),
            DataStoreOptions {
                max_bytes: Some(1_024 * 1_024),
                file_mode: Some(0o600),
                normalize: Some(Arc::new(|value: &Value| {
                    if parse_operations(value).is_some() { value.clone() } else { Value::Array(Vec::new()) }
                })),
                is_safe: Some(Arc::new(|value: &Value| parse_operations(value).is_some())),
                preserve_corrupt_file: true,
                reload_before_write: true,
                reject_corrupt_write: true,
                reject_unsafe_write: true,
                reject_external_changes: true,
                ..DataStoreOptions::default()
            },
        );
        let stores = Arc::clone(&app.services.stores);
        let host = DesktopAppControlHost {
            config: aiden_settings_service::ConfigStore::new_shared(
                Arc::clone(&stores),
                Arc::new(aiden_settings_service::NoSecrets),
            ),
            stores,
            workspaces: Arc::clone(&app.workspace_changes.service),
            providers: app.services.provider_services.clone(),
            operations,
            rollout: app.services.web_tools.rollout(),
            appearance_pending: AtomicBool::new(false),
            dock_icon: app.env.platform == Platform::MacOs,
            clock: Arc::clone(&app.env.clock),
            ui: app.services.ui.clone(),
            phones: Arc::clone(&app.services.progress_events),
        };
        let platform = if app.env.platform == Platform::MacOs { "darwin" } else { "linux" };
        Self {
            service: AppControlsService::new(host),
            ids: Arc::clone(&app.env.ids),
            target: aiden_shared::bots::computer_noun::this_computer_label(Some(platform)),
            shown: shown::ShownPanels::default(),
        }
    }
}

/// What a chat's turn gives its settings tools.
pub struct AppToolTurnContext {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    /// Someone at this computer's own window asked; a paired device did otherwise.
    pub on_this_computer: bool,
    pub workspace_permission: Option<String>,
    /// The ids of the provider and model the turn runs on; `None` when the tools only describe a prompt
    /// and no turn runs.
    pub model: Option<(String, String)>,
    /// The turn's other tools, as `aiden_get_state` reports them.
    pub available_tools: Vec<String>,
}

/// One turn's side of the tools: its cards and its window.
struct TurnChat {
    controls: Arc<DesktopAppControls>,
    turn: AppToolTurnContext,
    ui: UiSender,
    shown: shown::TurnPanels,
}

/// One call, which can be stopped.
struct CallChat<'a> {
    chat: &'a TurnChat,
    stopped: &'a dyn Fn() -> bool,
}

impl AppToolChat for CallChat<'_> {
    fn present(&self, panel: aiden_settings_service::app_tools::AppControlPanel) -> Result<(), String> {
        self.chat.shown.show(panel.to_value())
    }

    fn open(&self, destination: &str) -> Result<Value, String> {
        let (reply, opened) = std::sync::mpsc::channel();
        self.chat
            .ui
            .send(UiEvent::App(AppEvent::AppControlOpen { destination: destination.to_owned(), reply: Some(reply) }));
        // The window answers once it has gone there, or says what keeps it.
        let mut left = Duration::from_millis(aiden_shell_core::app_navigation::NAVIGATION_TIMEOUT_MS);
        let step = Duration::from_millis(50);
        let status = loop {
            match opened.recv_timeout(step) {
                Ok(status) => break status,
                Err(RecvTimeoutError::Timeout) if left > step && !(self.stopped)() => left -= step,
                Err(_) => break "unavailable",
            }
        };
        Ok(json!({ "status": status, "destination": destination }))
    }

    fn runtime(&self) -> Option<Value> {
        let turn = &self.chat.turn;
        let mut runtime = Object::new();
        runtime.insert("interaction", "attended-workspace".into());
        if let Some(permission) = &turn.workspace_permission {
            runtime.insert("workspacePermission", permission.as_str().into());
        }
        if let Some((provider, model)) = &turn.model {
            runtime.insert("providerId", provider.as_str().into());
            runtime.insert("modelId", model.as_str().into());
        }
        let tools: Vec<Value> = turn.available_tools.iter().map(|name| Value::from(name.as_str())).collect();
        runtime.insert("availableTools", Value::from(tools));
        Some(Value::Object(runtime))
    }
}

/// Builds the five Aiden settings [`ToolSpec`]s for a chat turn (`createAidenAppTools`).
pub fn build_app_control_tools(
    controls: &Arc<DesktopAppControls>,
    turn: AppToolTurnContext,
    ui: UiSender,
) -> Vec<Arc<ToolSpec>> {
    let shown =
        if turn.model.is_some() { controls.shown.begin_turn(&turn.chat_id) } else { shown::TurnPanels::default() };
    let chat = Arc::new(TurnChat { controls: Arc::clone(controls), turn, ui, shown });
    aiden_app_tool_declarations()
        .into_iter()
        .map(|declaration| {
            let chat = Arc::clone(&chat);
            let mut spec = ToolSpec::new(
                declaration.name,
                Arc::new(move |call, signal| {
                    let stopped = || signal.is_some_and(aiden_approvals::coordinator::AbortSignal::aborted);
                    let turn = &chat.turn;
                    let tools = AidenAppTools {
                        service: &chat.controls.service,
                        context: AppControlContext {
                            actor: &format!("agent:{}", turn.chat_id),
                            workspace_id: turn.workspace_id.as_deref(),
                            target: if turn.on_this_computer { &chat.controls.target } else { "Paired computer" },
                            human_gesture: false,
                            allowed_controls: None,
                            remote: false,
                            is_current: &|| !stopped(),
                            authorize: None,
                        },
                        turn: AppToolTurn { live_state: turn.on_this_computer, can_open: turn.on_this_computer },
                        chat: &CallChat { chat: &chat, stopped: &stopped },
                        ids: &*chat.controls.ids,
                    };
                    let result = tools.execute(declaration.name, &call.arguments).map_err(ToolError::new)?;
                    Ok(ToolResult::text(aiden_json::to_string(&result)))
                }),
            );
            spec.label = declaration.label.to_owned();
            spec.description = declaration.description.to_owned();
            spec.parameters = declaration.parameters;
            spec.execution_mode =
                Some(if declaration.replay_safe { ExecutionMode::Parallel } else { ExecutionMode::Sequential });
            if declaration.replay_safe {
                spec.replay = Some(ReplayPolicy::Safe);
            }
            Arc::new(spec)
        })
        .collect()
}

impl App {
    /// Applies a live `AppControlChanged` event on the UI thread without interrupting any turn. The
    /// saved look comes back whole with the settings, so every Appearance control shows at once.
    pub fn apply_app_control_change(&mut self, control: &str, value: &Value) {
        self.app_controls.generation += 1;
        self.reload_settings();
        match control {
            "models.newChat" => {
                if let Some(raw) = value.as_str()
                    && let Some((provider_id, model)) = raw.split_once("::")
                {
                    crate::ui_state::persist(self, "aiden-agent.model", model);
                    crate::ui_state::persist(self, "aiden-agent.provider", provider_id);
                }
            }
            "memory.workspace" => self.reload_workspaces(),
            "skills.enabled" => {
                if let Some(skills) = &self.services.skills {
                    skills.invalidate(None);
                }
            }
            _ => {}
        }
        self.sync();
    }

    /// The settings changed: open cards read them again, here and on paired phones.
    pub fn app_controls_changed(&mut self) {
        self.app_controls.generation += 1;
        self.services.progress_events.app_controls_changed();
    }

    /// The app's one settings-in-chat service.
    pub fn app_controls_service(&self) -> Arc<DesktopAppControls> {
        Arc::clone(self.app_controls.service.get_or_init(|| Arc::new(DesktopAppControls::open(self))))
    }

    /// The window shows `chat` now: what was open on another chat's cards closes with it.
    pub(crate) fn cards_follow_chat(&mut self, chat: Option<String>) {
        if self.app_controls.confirmation.as_ref().is_some_and(|change| Some(&change.card.chat_id) != chat.as_ref()) {
            drop(self.close_card_confirmation());
        }
        self.app_controls.open_select.take_if(|((shown, _), _)| Some(&*shown) != chat.as_ref());
        self.app_controls.proposals.follow_chat(chat);
    }

    /// The chat was deleted, and its cards with it.
    pub(crate) fn forget_chat_cards(&mut self, chat_id: &str) {
        if self.app_controls.confirmation.as_ref().is_some_and(|change| change.card.chat_id == chat_id) {
            drop(self.close_card_confirmation());
        }
        let ui = &mut self.app_controls;
        ui.open_select.take_if(|((shown, _), _)| shown == chat_id);
        ui.status.retain(|(chat, _), _| chat != chat_id);
        ui.retry.retain(|(chat, _), _| chat != chat_id);
        ui.snapshots.get_mut().retain(|(chat, _), _| chat != chat_id);
        ui.proposals.forget_chat(chat_id);
        drop(self.shown_cards().take(chat_id));
    }

    /// The workspace the card's chat is in now, as the sidebar lists it.
    fn listed_workspace(&self, card: &Card) -> Option<&str> {
        let chat = self.sidebar.chats.iter().find(|chat| chat.id == card.chat_id && !chat.draft)?;
        Some(&chat.workspace_id)
    }

    /// What a card without settings says. A chat that moved leaves its cards with the workspace they
    /// were shown for.
    fn unavailable_card(&self, card: &Card) -> String {
        let left = card.workspace_id.as_deref().filter(|id| self.listed_workspace(card).is_some_and(|now| now != *id));
        match left.and_then(|id| self.workspaces.iter().find(|workspace| workspace.id == id)) {
            Some(workspace) => format!(
                "These settings are for “{}”, which this chat has left. Ask Aiden to show them again.",
                workspace.name
            ),
            None => "Current settings are unavailable. Refresh when the computer is connected.".to_owned(),
        }
    }

    fn card_snapshot(&self, card: &Card) -> Result<AppControlSnapshot, String> {
        let read_at = (self.app_controls.generation, self.listed_workspace(card).map(str::to_owned));
        if let Some((known, snapshot)) = self.app_controls.snapshots.borrow().get(&card.key())
            && *known == read_at
        {
            return snapshot.clone();
        }
        let controls = self.app_controls_service();
        let snapshot = card_chat_unchanged(&self.services.chats, card)
            .and_then(|()| controls.service.snapshot(&card.topic, &card_context(&controls, card)));
        self.app_controls.snapshots.borrow_mut().insert(card.key(), (read_at, snapshot.clone()));
        snapshot
    }

    /// `change`: a click on a card. Turning a capability on, and everything under Ask, asks first; a
    /// look can be changed back, so it does not.
    fn change_card_control(&mut self, card: &Card, control: &str, value: Value) {
        if self.app_controls.saving.is_some() {
            return;
        }
        let Ok(snapshot) = self.card_snapshot(card) else { return };
        let Some(row) = snapshot.rows.iter().find(|row| row.id == control) else { return };
        if row.value == value || row.disabled_reason.is_some() {
            return;
        }
        let change = CardChange {
            card: card.clone(),
            label: row.label.to_owned(),
            scope: row.scope.clone(),
            operation: json!({
                "control": control,
                "value": value.clone(),
                "expectedRevision": row.revision.as_str(),
                "operationId": self.env.ids.uuid(),
            }),
        };
        if snapshot.policy == "ask" || turns_a_capability_on(control, &value) {
            self.app_controls.confirmation = Some(change);
            self.app_controls.confirmation_dialog = DialogState::new();
            self.app_controls.confirmation_dialog.open(&mut self.shell.layers, None);
        } else {
            self.apply_card_change(change);
        }
    }

    /// A click's change, if the open chat still shows its card (`handlers/app-controls.ts`).
    fn card_change(
        &self,
        change: &CardChange,
    ) -> Result<impl FnOnce() -> Result<AppControlReceipt, String> + Send + 'static, String> {
        let card = &change.card;
        let shown = self.transcript.chat_id == card.chat_id
            && self.transcript.messages.iter().any(|message| Card::of(&card.chat_id, message).contains(card));
        if !shown {
            return Err(GONE.to_owned());
        }
        let (controls, chats) = (self.app_controls_service(), Arc::clone(&self.services.chats));
        let pending = self.settings_ui.appearance.pending_save.is_some();
        controls.service.host().appearance_pending.store(pending, Ordering::Relaxed);
        let change = change.clone();
        Ok(move || run_card_change(&controls, &chats, &change))
    }

    /// `apply`: the same operation may be checked again; it never runs twice.
    fn apply_card_change(&mut self, change: CardChange) {
        let control = change.operation.get("control").and_then(Value::as_str).unwrap_or_default().to_owned();
        let run = match self.card_change(&change) {
            Ok(run) => run,
            Err(error) => return self.card_change_answered(change, Err(error)),
        };
        if control != "memory.workspace" {
            let result = run();
            return self.card_change_answered(change, result);
        }
        let key = change.card.key();
        let landed = change.clone();
        match self.run_apart(run, move |s, result| s.card_change_answered(landed, result)) {
            Ok(()) => {
                self.app_controls.status.remove(&key);
                self.app_controls.saving = Some((key, control));
                self.sync();
            }
            Err(error) => self.card_change_answered(change, Err(error)),
        }
    }

    fn card_change_answered(&mut self, change: CardChange, result: Result<AppControlReceipt, String>) {
        let key = change.card.key();
        self.app_controls.saving = None;
        if result.as_ref().is_ok_and(|receipt| receipt.status == ReceiptStatus::Applied) {
            let field = |key: &str| change.operation.get(key).cloned().unwrap_or(Value::Null);
            self.apply_app_control_change(field("control").as_str().unwrap_or_default(), &field("value"));
        }
        let (message, settled) = card_message(result);
        if settled {
            self.app_controls.retry.remove(&key);
        } else {
            self.app_controls.retry.insert(key.clone(), change);
        }
        self.app_controls.status.insert(key, message);
        self.app_controls.generation += 1;
        self.sync();
    }

    fn close_card_confirmation(&mut self) -> Option<CardChange> {
        self.app_controls.confirmation_dialog.close(&mut self.shell.layers);
        self.app_controls.confirmation.take()
    }
}

/// Saves a click's change if the chat still has the card's workspace.
fn run_card_change(
    controls: &DesktopAppControls,
    chats: &aiden_chats::ChatStore,
    change: &CardChange,
) -> Result<AppControlReceipt, String> {
    let card = &change.card;
    card_chat_unchanged(chats, card)?;
    let context = card_context(controls, card);
    let offered = controls.service.snapshot(&card.topic, &context)?;
    let offered: Vec<&str> = offered.rows.iter().map(|row| row.id).collect();
    let authorize = || {
        card_chat_unchanged(chats, card)
            .map_err(|_| "This panel's chat target changed. Ask for fresh controls.".to_owned())
    };
    let context = AppControlContext { allowed_controls: Some(&offered), authorize: Some(&authorize), ..context };
    controls.service.apply(&change.operation, &context)
}

/// The card's chat is there, is no Bot's, and is still in the workspace the card was shown for.
fn card_chat_unchanged(chats: &aiden_chats::ChatStore, card: &Card) -> Result<(), String> {
    let chat = chats.get_meta(&card.chat_id).map_err(|error| error.to_string())?;
    let text = |key: &str| chat.as_ref()?.get(key)?.as_str().map(str::to_owned);
    if chat.is_some() && text("botId").is_none() && text("workspaceId") == card.workspace_id {
        Ok(())
    } else {
        Err(GONE.to_owned())
    }
}

/// A click on `card`.
fn card_context<'a>(controls: &'a DesktopAppControls, card: &'a Card) -> AppControlContext<'a> {
    AppControlContext {
        actor: "desktop",
        workspace_id: card.workspace_id.as_deref(),
        target: &controls.target,
        human_gesture: true,
        allowed_controls: None,
        remote: false,
        is_current: &|| true,
        authorize: None,
    }
}

/// What a card says after a change, and whether the change is settled.
fn card_message(result: Result<AppControlReceipt, String>) -> (String, bool) {
    match result {
        Ok(receipt) if receipt.status == ReceiptStatus::OutcomeUnknown => (
            "This change could not be confirmed. Refresh its current value; checking the change will not repeat it."
                .to_owned(),
            false,
        ),
        Ok(receipt) => {
            let saved = if receipt.effective == "now" { "Saved." } else { "Saved. Applies to subsequent agent work." };
            (receipt.warning.unwrap_or_else(|| saved.to_owned()), true)
        }
        Err(error) => (error, false),
    }
}

/// Changes a row to a value.
pub type ChangeRow<S> = Rc<dyn Fn(&mut S, &str, Value)>;
/// Acts on a row.
pub type ActOnRow<S> = Rc<dyn Fn(&mut S, &str)>;

/// The color being typed on a card. A field shows the saved color until someone types in it, and
/// saves once they are done, not at every key.
#[derive(Default)]
pub struct ColorDraft(Option<TypedColor>);

struct TypedColor {
    /// The key of its field.
    field: String,
    /// The saved color when the typing began; another one since then takes the draft's place.
    saved: String,
    edit: TextEdit,
}

impl std::fmt::Debug for ColorDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ColorDraft").field(&self.0.as_ref().map(|draft| &draft.field)).finish()
    }
}

impl ColorDraft {
    fn typed(&self, field: &str, saved: &str) -> Option<&TextEdit> {
        self.0.as_ref().filter(|draft| draft.field == field && draft.saved == saved).map(|draft| &draft.edit)
    }

    fn start(&mut self, field: &str, saved: &str) -> &mut TextEdit {
        self.0.take_if(|draft| draft.field != field || draft.saved != saved);
        let new = || TypedColor { field: field.to_owned(), saved: saved.to_owned(), edit: TextEdit::new(saved) };
        &mut self.0.get_or_insert_with(new).edit
    }

    /// The new color typed in `field`, which shows the saved one again.
    fn finish(&mut self, field: &str) -> Option<String> {
        let draft = self.0.take_if(|draft| draft.field == field)?;
        whole_hex(&draft.edit.text).filter(|color| *color != draft.saved)
    }
}

/// What the rows of a card show beside their settings.
pub struct AppControlsShown<'a> {
    /// The row whose choices are open.
    pub open_select: Option<&'a str>,
    /// The row being saved; no other can change meanwhile.
    pub saving: Option<&'a str>,
    /// The color being typed.
    pub draft: &'a ColorDraft,
}

/// What the rows of a card do.
pub struct AppControlsHandlers<S> {
    /// A row's id and its new value.
    pub change: ChangeRow<S>,
    /// Opens or closes a row's choices.
    pub toggle_select: ActOnRow<S>,
    /// Where the color being typed is kept.
    pub color_draft: fn(&mut S) -> &mut ColorDraft,
}

impl<S> Clone for AppControlsHandlers<S> {
    fn clone(&self) -> Self {
        Self {
            change: Rc::clone(&self.change),
            toggle_select: Rc::clone(&self.toggle_select),
            color_draft: self.color_draft,
        }
    }
}

/// `ColorControl`: a field for the color as `#rrggbb`, and the color itself.
fn color_control<S: 'static>(
    key: &str,
    name: &str,
    item: &AppControlRow,
    rows: &AppControlsShown<'_>,
    handlers: &AppControlsHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let saved = item.value.as_str().unwrap_or_default().to_owned();
    let draft = rows.draft.typed(key, &saved);
    let shown = draft.map_or(saved.as_str(), |edit| edit.text.as_str());
    let color = whole_hex(shown).and_then(|hex| rune::hex(&hex)).unwrap_or(p.control);
    let (id, access) = (item.id, handlers.color_draft);
    let done = {
        let (change, key) = (Rc::clone(&handlers.change), key.to_owned());
        Rc::new(move |s: &mut S| {
            if let Some(color) = access(s).finish(&key) {
                change(s, id, color.into());
            }
        })
    };
    let (edit_key, focus_key, put_back_key) = (key.to_owned(), key.to_owned(), key.to_owned());
    let (edit_from, focus_from) = (saved.clone(), saved.clone());
    let left = Rc::clone(&done);
    let field = input_with(
        key,
        name,
        None,
        draft.unwrap_or(&TextEdit::new(saved.as_str())),
        "",
        draft.is_some(),
        item.disabled_reason.is_some() || rows.saving.is_some(),
        move |s: &mut S| access(s).start(&edit_key, &edit_from),
        move |s: &mut S, on, _| {
            if on {
                access(s).start(&focus_key, &focus_from);
            } else {
                left(s);
            }
        },
        move |s: &mut S, event, _| {
            match event.key {
                Key::Enter => done(s),
                Key::Escape => drop(access(s).finish(&put_back_key)),
                _ => return false,
            }
            true
        },
        p,
        t,
    );
    row()
        .items_center()
        .gap(8.0)
        .child(el().w(104.0).child(field))
        .child(el().key(format!("{key}-color")).size(36.0, 28.0).radius(RADII.button).fill(color).a11y_hidden())
}

/// `AppControlsView`: one row per preference. `key` tells two cards' rows apart.
pub fn app_controls_view<S: 'static>(
    key: &str,
    snapshot: &AppControlSnapshot,
    shown: &AppControlsShown<'_>,
    handlers: &AppControlsHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut rows = col().key(format!("{key}-rows")).w_full();
    for (index, item) in snapshot.rows.iter().enumerate() {
        if index > 0 {
            rows = rows.child(el().w_full().h(1.0).fill(p.separator));
        }
        let row_key = format!("{key}-{}", item.id);
        let mut words = col()
            .grow(1.0)
            .min_w(0.0)
            .child(text(item.label).font(t.small_strong).color(p.text))
            .child(text(item.description).font(t.mini).color(p.text2))
            .child(text(item.scope.clone()).font(t.mini).color(p.text3));
        if let Some(reason) = item.disabled_reason {
            words = words.child(text(reason).font(t.mini).color(p.text2));
        }
        let name = format!("{} \u{2014} {}", item.label, item.scope);
        let disabled = item.disabled_reason.is_some() || shown.saving.is_some();
        let id = item.id;
        let open = shown.open_select == Some(id) && !disabled;
        let (toggle, change) = (Rc::clone(&handlers.toggle_select), Rc::clone(&handlers.change));
        let control = if item.color {
            color_control(&row_key, &name, item, shown, handlers, p, t)
        } else if let Some(options) = &item.options {
            let current = item.value.as_str().unwrap_or_default();
            let shown = options.iter().find(|option| option.value == current).map_or("", |option| &option.label);
            let width = if item.id == "models.newChat" { 240.0 } else { 144.0 };
            let trigger = select_trigger(
                &row_key,
                &name,
                shown,
                open,
                (SelectSize::Small, disabled),
                move |s: &mut S| toggle(s, id),
                p,
                t,
            );
            el().max_w(width).child(trigger)
        } else {
            let on = item.value == Value::Bool(true);
            if disabled {
                // Rune still runs a disabled element's press handler, so it gets none.
                controls::switch(&row_key, &name, on, |_: &mut S| {}, p).opacity(DISABLED_OPACITY).disabled(true)
            } else {
                controls::switch(&row_key, &name, on, move |s: &mut S| change(s, id, (!on).into()), p)
            }
        };
        rows =
            rows.child(row().w_full().items_center().justify_between().gap(16.0).py(12.0).child(words).child(control));
        if let Some(options) = item.options.as_ref().filter(|_| open) {
            let mut list = col()
                .key(format!("{row_key}-options"))
                .role("listbox")
                .label(item.label)
                .w_full()
                .max_h(288.0)
                .scroll(rune::ScrollSpec::default())
                .gap(2.0)
                .padding(4.0)
                .radius(RADII.menu)
                .fill(p.popover);
            for option in options {
                let change = Rc::clone(&handlers.change);
                let value = option.value.clone();
                list = list.child(
                    row()
                        .key(format!("{row_key}-option-{}", option.value))
                        .role("option")
                        .label(option.label.clone())
                        .focus_selected(item.value.as_str() == Some(option.value.as_str()))
                        .px(8.0)
                        .py(6.0)
                        .radius(RADII.control)
                        .hover_fill(p.control)
                        .on_press(move |s: &mut S| change(s, id, Value::from(value.as_str())))
                        .child(text(option.label.clone()).font(t.small).color(p.text).truncate()),
                );
            }
            rows = rows.child(list);
        }
    }
    rows
}

/// `AppControlsPanel`: one card.
fn app_control_card(s: &App, panel: &Card, p: &Pal, t: &Type) -> El {
    let snapshot = s.card_snapshot(panel).ok();
    let this = panel.key();
    let key = format!("app-control-card-{}", panel.id);
    let title = snapshot.as_ref().map_or("Aiden settings", |snapshot| snapshot.title);
    let target = snapshot.as_ref().map_or("Current settings", |snapshot| &snapshot.target);
    let mut heading = row().w_full().items_center().gap(8.0);
    if panel.topic == "memory" {
        heading = heading.child(rune::icon(&aiden_icons::MEMORY_CARD, 16.0).color(p.text));
    }
    heading = heading
        .child(text(title).role("heading").font(t.small_strong).color(p.text))
        .child(el().grow(1.0))
        .child(text(target.to_owned()).font(t.mini).color(p.text2));
    let mut card = col()
        .key(key.clone())
        .role("region")
        .label(format!("{} controls", panel.topic))
        .w_full()
        .my(8.0)
        .radius(RADII.card)
        .fill(p.well)
        .px(16.0)
        .pt(16.0)
        .pb(12.0)
        .child(heading);
    let failed = snapshot.is_none();
    let saving = s.app_controls.saving.as_ref().filter(|(card, _)| *card == this);
    if let Some(snapshot) = &snapshot {
        let (changed, toggled) = (panel.clone(), this.clone());
        let handlers = AppControlsHandlers {
            change: Rc::new(move |s: &mut App, control: &str, value| {
                s.app_controls.open_select = None;
                s.change_card_control(&changed, control, value);
            }),
            toggle_select: Rc::new(move |s: &mut App, control: &str| {
                let this = (toggled.clone(), control.to_owned());
                s.app_controls.open_select = (s.app_controls.open_select.as_ref() != Some(&this)).then_some(this);
            }),
            color_draft: |s: &mut App| &mut s.app_controls.color_draft,
        };
        let open = s.app_controls.open_select.as_ref().filter(|(card, _)| *card == this);
        let shown = AppControlsShown {
            open_select: open.map(|(_, control)| control.as_str()),
            saving: saving.map(|(_, control)| control.as_str()),
            draft: &s.app_controls.color_draft,
        };
        card = card.child(app_controls_view(&key, snapshot, &shown, &handlers, p, t));
    } else {
        card = card.child(el().py(12.0).child(text(panel.fallback.clone()).font(t.small).color(p.text2).wrap()));
    }
    let status = match s.app_controls.status.get(&this) {
        Some(status) => status.clone(),
        None if saving.is_some() => "Saving…".to_owned(),
        None if failed => s.unavailable_card(panel),
        None => String::new(),
    };
    let mut foot = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text(status).role("status").font(t.mini).color(p.text2).wrap().grow(1.0).min_w(0.0));
    if let Some(change) = s.app_controls.retry.get(&this).filter(|_| saving.is_none()).cloned() {
        foot = foot.child(
            Button::<App>::new(format!("{key}-check"), "Check change")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |s: &mut App, _| s.apply_card_change(change.clone()))
                .build(p, t),
        );
    }
    foot = foot.child(
        Button::<App>::new(format!("{key}-refresh"), "Refresh")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(saving.is_some())
            .on_press(|s: &mut App, _| s.app_controls.generation += 1)
            .build(p, t),
    );
    card.child(foot)
}

/// The settings cards a saved reply of the open chat shows (`message.appPanels`).
pub fn message_cards(s: &App, message: &ChatMessage) -> Vec<El> {
    // Another computer's settings are not this one's.
    if !message.extra.contains_key("appPanels") || crate::remote_chat::active(s) {
        return Vec::new();
    }
    let (p, t, _) = kit(s);
    Card::of(&s.transcript.chat_id, message).iter().map(|card| app_control_card(s, card, &p, &t)).collect()
}

/// The question a card asks over the window.
pub fn app_controls_overlays(s: &App) -> Vec<El> {
    if let Some(controls) = s.app_controls.service.get() {
        // The agent's tools run off the window's thread and need to know (`admit`).
        let pending = s.settings_ui.appearance.pending_save.is_some();
        controls.service.host().appearance_pending.store(pending, Ordering::Relaxed);
    }
    let mut overlays = Vec::new();
    if let Some(change) = &s.app_controls.confirmation {
        let (p, t, m) = kit(s);
        let title = format!("Change {}?", change.label);
        let description = format!("This changes {}. Existing permissions and setup still apply.", change.scope);
        let footer = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::<App>::new("app-control-confirm-cancel", "Cancel")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(|s: &mut App, _| drop(s.close_card_confirmation()))
                    .build(&p, &t),
            )
            .child(
                Button::<App>::new("app-control-confirm-apply", "Apply change")
                    .size(Size::Small)
                    .on_press(|s: &mut App, _| {
                        if let Some(change) = s.close_card_confirmation() {
                            s.apply_card_change(change);
                        }
                    })
                    .build(&p, &t),
            );
        overlays.push(dialog(
            DialogFrame {
                key: "app-control-confirmation",
                title: &title,
                description: Some(&description),
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport: s.viewport(),
            },
            &s.app_controls.confirmation_dialog,
            col(),
            Some(footer),
            |s: &mut App, _| drop(s.close_card_confirmation()),
            &m,
            &p,
            &t,
        ));
    }
    overlays
}

#[cfg(test)]
mod tests {
    use aiden_chats::{AppendMeta, NewChat};
    use tempfile::TempDir;

    use super::{AppControlContext, AppControlState, Card, CardChange, DialogState, Object, Value, json};
    use crate::app::App;
    use crate::app_proposals::tests::test_app;
    use aiden_settings_service::app_controls_service::authorize_operation;

    /// What the agent hears when it asks for `control` under the settings in `document`.
    fn agent_operation_gate(document: &Value, control: &str, value: &Value) -> Result<(), String> {
        let settings = document.get("settings").and_then(Value::as_object).cloned().unwrap_or_else(Object::new);
        let settings = aiden_settings_service::runtime_settings_from(&settings);
        let state = AppControlState { settings, ..AppControlState::default() };
        let operation = aiden_settings_service::app_controls::AppControlOperation {
            control: control.to_owned(),
            value: value.clone(),
            expected_revision: "revision".to_owned(),
            operation_id: "operation".to_owned(),
        };
        let context = AppControlContext {
            actor: "agent:chat",
            workspace_id: None,
            target: "This Mac",
            human_gesture: false,
            allowed_controls: None,
            remote: false,
            is_current: &|| true,
            authorize: None,
        };
        authorize_operation(&state, &operation, &context)
    }

    const FOREGROUND: &str = "Show this control for an explicit foreground confirmation.";

    #[test]
    fn agent_changes_follow_the_controls_in_chat_policy() {
        let safe = json!({ "settings": { "appControlPolicy": "safe" } });
        assert_eq!(agent_operation_gate(&safe, "skills.enabled", &Value::Bool(false)), Ok(()));
        assert_eq!(agent_operation_gate(&safe, "appearance.mode", &json!("dark")), Ok(()));
        // Safe controls never let the agent turn a feature on or change Workspace memory.
        assert_eq!(agent_operation_gate(&safe, "webSearch.enabled", &Value::Bool(true)), Err(FOREGROUND.to_owned()));
        assert_eq!(agent_operation_gate(&safe, "memory.workspace", &Value::Bool(false)), Err(FOREGROUND.to_owned()));

        let ask = json!({ "settings": { "appControlPolicy": "ask" } });
        assert_eq!(agent_operation_gate(&ask, "skills.enabled", &Value::Bool(false)), Err(FOREGROUND.to_owned()));

        let disabled = json!({ "settings": { "appControlPolicy": "disabled" } });
        assert_eq!(
            agent_operation_gate(&disabled, "appearance.mode", &json!("dark")),
            Err("This control is not authorized.".to_owned())
        );
        // An unset policy is Safe controls unless the legacy assistant permission denied it.
        assert_eq!(agent_operation_gate(&json!({ "settings": {} }), "skills.enabled", &Value::Bool(false)), Ok(()));
        let legacy = json!({ "settings": { "assistant": { "settingsPermission": "none" } } });
        assert!(agent_operation_gate(&legacy, "skills.enabled", &Value::Bool(false)).is_err());
    }

    /// main asks only before a capability is turned on, or under Ask.
    #[test]
    fn a_look_changes_without_a_question() {
        let custom = json!({ "settings": {
            "appControlPolicy": "safe",
            "appearance": { "light": { "preset": "moss" }, "dark": { "preset": "aiden" } }
        } });
        assert_eq!(agent_operation_gate(&custom, "appearance.theme", &json!("moss")), Ok(()));
        assert_eq!(agent_operation_gate(&custom, "appearance.pointerCursors", &json!(true)), Ok(()));
    }

    /// Opens a chat whose reply shows the settings of `topic`.
    fn open_chat_with_card(s: &mut App, topic: &str) -> (String, Card) {
        let chat = s.services.chats.create(NewChat { workspace_id: Some("default".into()), ..Default::default() });
        let chat_id = chat.unwrap().get("id").and_then(Value::as_str).unwrap().to_owned();
        let panel =
            json!({ "version": 1, "id": "panel", "topic": topic, "workspaceId": "default", "fallback": "Settings" });
        let reply = json!({ "role": "assistant", "content": "", "appPanels": [panel] });
        s.services.chats.append_message(&chat_id, &reply, AppendMeta::default()).unwrap();
        s.reload_chats();
        s.transcript.chat_id.clone_from(&chat_id);
        s.reload_transcript();
        let card = Card::of(&chat_id, s.transcript.messages.last().unwrap()).remove(0);
        (chat_id, card)
    }

    fn status(s: &App, card: &Card) -> String {
        s.app_controls.status.get(&card.key()).cloned().unwrap_or_default()
    }

    fn operations(s: &App) -> String {
        std::fs::read_to_string(s.paths.user_data.join(super::OPERATIONS_FILE)).unwrap_or_default()
    }

    #[test]
    fn a_click_counts_only_while_the_chat_shows_the_card_in_its_workspace() {
        let temp = TempDir::new().unwrap();
        let mut s = test_app(&temp);
        let (chat_id, card) = open_chat_with_card(&mut s, "skills");
        s.change_card_control(&card, "skills.enabled", false.into());
        assert_eq!(status(&s, &card), "Saved. Applies to subsequent agent work.");

        // A change that was waiting while the reply went away, or while the chat moved.
        let row = s.card_snapshot(&card).unwrap().rows.remove(0);
        let change = |operation: &str| CardChange {
            card: card.clone(),
            label: String::new(),
            scope: String::new(),
            operation: json!({
                "control": "skills.enabled", "value": true, "expectedRevision": row.revision.as_str(),
                "operationId": operation,
            }),
        };
        let messages = std::mem::take(&mut s.transcript.messages);
        assert_eq!(s.card_change(&change("one")).map(drop).unwrap_err(), super::GONE);
        s.transcript.messages = messages;
        s.services.chats.move_to_workspace(&chat_id, "elsewhere").unwrap();
        assert_eq!(s.card_change(&change("two")).map(drop).unwrap_err(), super::GONE);
        s.reload_chats();
        assert_eq!(s.card_snapshot(&card).map(|_| ()).unwrap_err(), super::GONE, "the card asks again after a move");
    }

    #[test]
    fn a_color_the_theme_refuses_is_not_written_down() {
        let temp = TempDir::new().unwrap();
        let mut s = test_app(&temp);
        let (_, card) = open_chat_with_card(&mut s, "appearance");
        let rows = s.card_snapshot(&card).unwrap().rows;
        let background = rows.iter().find(|row| row.id == "appearance.light.background").expect("the background");
        let background = background.value.clone();
        s.change_card_control(&card, "appearance.light.foreground", background);
        assert!(status(&s, &card).to_lowercase().contains("contrast"), "{}", status(&s, &card));
        assert!(!operations(&s).contains("foreground"), "{}", operations(&s));
    }

    #[test]
    fn a_deleted_chat_takes_everything_of_its_cards_with_it() {
        let temp = TempDir::new().unwrap();
        let mut s = test_app(&temp);
        let (chat_id, card) = open_chat_with_card(&mut s, "skills");
        s.change_card_control(&card, "skills.enabled", false.into());
        let row = s.card_snapshot(&card).unwrap().rows.remove(0);
        let change =
            CardChange { card: card.clone(), label: row.label.to_owned(), scope: row.scope, operation: json!({}) };
        s.app_controls.retry.insert(card.key(), change.clone());
        s.app_controls.open_select = Some((card.key(), "skills.enabled".to_owned()));
        s.app_controls.confirmation = Some(change);
        s.app_controls.confirmation_dialog = DialogState::new();
        s.app_controls.confirmation_dialog.open(&mut s.shell.layers, None);
        s.app_controls_service().shown.begin_turn(&chat_id).show(json!({ "id": "late" })).unwrap();

        // What a paired phone's delete runs too.
        s.after_chat_removed(&chat_id, None);
        let ui = &s.app_controls;
        assert!(ui.status.is_empty() && ui.retry.is_empty() && ui.snapshots.borrow().is_empty());
        assert!(ui.open_select.is_none() && ui.confirmation.is_none() && ui.confirmation_dialog.layer().is_none());
        assert!(s.shown_cards().take(&chat_id).is_empty());
    }

    #[test]
    fn a_reply_has_room_for_four_cards_and_the_next_turn_starts_with_none() {
        let temp = TempDir::new().unwrap();
        let s = test_app(&temp);
        let controls = s.app_controls_service();
        let turn = controls.shown.begin_turn("chat");
        for card in 0..4 {
            turn.show(json!({ "id": card })).unwrap();
        }
        assert_eq!(turn.show(json!({ "id": 4 })).unwrap_err(), "This response already has four settings panels.");
        controls.shown.begin_turn("chat").show(json!({ "id": "next" })).unwrap();
        // An abandoned turn's late call reaches nobody.
        drop(turn);
        let mut reply = json!({ "role": "assistant" });
        s.shown_cards().take("chat").attach(&mut reply);
        assert_eq!(reply.get("appPanels"), Some(&json!([{ "id": "next" }])));
    }
}
