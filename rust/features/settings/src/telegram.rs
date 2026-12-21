//! Settings → Connections → Telegram (`renderer/components/settings/telegram-settings.tsx`):
//! the bot token, the workspace and model Telegram turns use, Connect and Disconnect, pairing,
//! and the advanced per-profile controls. The saved token is never returned to this page.

use std::rc::Rc;

use aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS;
use aiden_shared::js;
use aiden_shared::model_visibility::is_model_hidden;
use aiden_telegram::service_core::TelegramDiagnosticEvent;
use aiden_telegram::types::{TelegramActivityLevel, TelegramRenderingMode, TelegramVoiceMode};
use aiden_telegram::workspace_options::{
    TELEGRAM_ASSISTANT_ONLY_VALUE, TelegramWorkspaceOption, telegram_workspace_options,
};
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::field::{Focus, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem,
    alert_dialog, dialog, dialog_footer, menu,
};
use aiden_ui::components::settings::{Chrome, FieldLayout};
use aiden_ui::components::text::{BadgeColor, badge, callout};
use aiden_ui::pal::Tone;
use aiden_ui::typo::weight;
use rune::{El, Span, TextEdit, Tx, col, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{field_responsive, settings_group};

/// Pairing status poll interval while waiting for `/start` or bot identity (`2000 ms`).
pub const TELEGRAM_PAIRING_POLL_MS: u64 = 2_000;

/// Element keys for Settings → Connections → Telegram.
pub const PAGE_KEY: &str = "telegram-settings-page";
pub const HOW_TO_CONNECT_KEY: &str = "telegram-how-to-connect";
pub const TOKEN_INPUT_KEY: &str = "telegram-token-input";
/// The token field's one button: Save, Replace or Remove.
pub const TOKEN_ACTION_KEY: &str = "telegram-token-action";
pub const WORKSPACE_SELECT_KEY: &str = "telegram-workspace";
pub const PROVIDER_SELECT_KEY: &str = "telegram-provider";
pub const MODEL_SELECT_KEY: &str = "telegram-model";
pub const CONNECT_KEY: &str = "telegram-connect";
pub const DISCONNECT_KEY: &str = "telegram-disconnect";
pub const CONNECT_DIALOG_KEY: &str = "telegram-connect-dialog";
pub const CONNECT_CONFIRM_KEY: &str = "telegram-connect-dialog-confirm";
pub const CONNECT_CANCEL_KEY: &str = "telegram-connect-dialog-cancel";
pub const RESET_PAIRING_KEY: &str = "telegram-reset-pairing";
pub const RESET_PAIRING_DIALOG_KEY: &str = "telegram-reset-pairing-dialog";
pub const RESET_PAIRING_CONFIRM_KEY: &str = "telegram-reset-pairing-dialog-confirm";
pub const RESET_PAIRING_CANCEL_KEY: &str = "telegram-reset-pairing-dialog-cancel";
pub const ADVANCED_TOGGLE_KEY: &str = "telegram-advanced-toggle";
pub const PROFILE_SELECT_KEY: &str = "telegram-profile";
pub const PROFILE_INPUT_KEY: &str = "telegram-profile-input";
pub const PROFILE_CREATE_KEY: &str = "telegram-profile-create";
pub const DELETE_PROFILE_KEY: &str = "telegram-delete-profile";
pub const DELETE_PROFILE_DIALOG_KEY: &str = "telegram-delete-profile-dialog";
pub const DELETE_PROFILE_CONFIRM_KEY: &str = "telegram-delete-profile-dialog-confirm";
pub const DELETE_PROFILE_CANCEL_KEY: &str = "telegram-delete-profile-dialog-cancel";
pub const THINKING_SELECT_KEY: &str = "telegram-thinking";
pub const DRAFT_PREVIEWS_SWITCH_KEY: &str = "telegram-draft-previews-switch";
pub const RENDERING_SELECT_KEY: &str = "telegram-rendering";
pub const VOICE_SELECT_KEY: &str = "telegram-voice";
pub const THREADED_MODE_SWITCH_KEY: &str = "telegram-threaded-mode-switch";
pub const ACTIVITY_SELECT_KEY: &str = "telegram-activity";

const DEFAULT_PROFILE: &str = "default";

/// Profile summary inside [`TelegramSettingsStatus`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramProfileSummary {
    pub name: String,
    pub has_token: bool,
    /// `status.status === "polling"`.
    pub polling: bool,
    pub queued_count: usize,
}

/// Snapshot returned by `telegram:get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramSettingsStatus {
    pub enabled: bool,
    pub has_token: bool,
    pub polling: bool,
    pub bot_username: Option<String>,
    pub allowed_user_id: Option<i64>,
    pub last_error: Option<String>,
    pub queued_count: usize,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub workspace_id: Option<String>,
    pub thinking_level: Option<String>,
    pub draft_previews: bool,
    pub activity: TelegramActivityLevel,
    pub rendering: TelegramRenderingMode,
    pub voice_mode: TelegramVoiceMode,
    pub threaded_mode: bool,
    pub active_profile: String,
    pub profiles: Vec<TelegramProfileSummary>,
    /// Oldest first; already redacted by the service.
    pub recent_diagnostics: Vec<TelegramDiagnosticEvent>,
}

impl Default for TelegramSettingsStatus {
    fn default() -> Self {
        Self {
            enabled: false,
            has_token: false,
            polling: false,
            bot_username: None,
            allowed_user_id: None,
            last_error: None,
            queued_count: 0,
            provider_id: None,
            model: None,
            workspace_id: None,
            thinking_level: None,
            draft_previews: false,
            activity: TelegramActivityLevel::Quiet,
            rendering: TelegramRenderingMode::Rich,
            voice_mode: TelegramVoiceMode::Hidden,
            threaded_mode: false,
            active_profile: DEFAULT_PROFILE.to_owned(),
            profiles: Vec::new(),
            recent_diagnostics: Vec::new(),
        }
    }
}

impl TelegramSettingsStatus {
    /// Every `telegram:setExperience` field at its current value; a control changes one of them.
    fn experience(&self) -> TelegramExperience {
        TelegramExperience {
            thinking_level: self.thinking_level.clone().unwrap_or_else(|| "medium".to_owned()),
            draft_previews: self.draft_previews,
            activity: self.activity,
            rendering: self.rendering,
            voice_mode: self.voice_mode,
            threaded_mode: self.threaded_mode,
        }
    }
}

/// `telegramStatusPollInterval`: poll only while the bridge is enabled, polling,
/// and still waiting for either a paired owner or bot username.
pub fn telegram_status_poll_interval(status: Option<&TelegramSettingsStatus>) -> Option<u64> {
    let status = status?;
    if !status.enabled || !status.polling {
        return None;
    }
    if status.allowed_user_id.is_none() || status.bot_username.as_deref().is_none_or(str::is_empty) {
        Some(TELEGRAM_PAIRING_POLL_MS)
    } else {
        None
    }
}

/// A provider as `providers:list` reports it, with the fields this page reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelegramProviderView {
    pub id: String,
    pub label: String,
    pub default_model: Option<String>,
    pub models: Vec<String>,
    pub has_key: bool,
    pub needs_key: bool,
}

/// The whole `telegram:setExperience` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramExperience {
    pub thinking_level: String,
    pub draft_previews: bool,
    pub activity: TelegramActivityLevel,
    pub rendering: TelegramRenderingMode,
    pub voice_mode: TelegramVoiceMode,
    pub threaded_mode: bool,
}

/// One change this page asks the Telegram service for.
#[derive(Clone, PartialEq, Eq)]
pub enum TelegramAction {
    /// `telegram:setKey`; an empty token removes the saved one.
    SetKey(String),
    /// `telegram:setEnabled`.
    SetEnabled(bool),
    /// `telegram:resetPairing`.
    ResetPairing,
    /// `telegram:selectProfile`.
    SelectProfile(String),
    /// `telegram:createProfile`.
    CreateProfile(String),
    /// `telegram:deleteProfile`.
    DeleteProfile(String),
    /// `telegram:setProvider`.
    SetProvider { provider_id: String, model: String },
    /// `telegram:setWorkspace`; `None` is assistant-only mode.
    SetWorkspace(Option<String>),
    /// `telegram:setExperience`.
    SetExperience(TelegramExperience),
}

impl std::fmt::Debug for TelegramAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SetKey(token) if token.is_empty() => f.write_str("SetKey(remove)"),
            // The token never reaches a log or a panic message.
            Self::SetKey(_) => f.write_str("SetKey([redacted])"),
            Self::SetEnabled(on) => f.debug_tuple("SetEnabled").field(on).finish(),
            Self::ResetPairing => f.write_str("ResetPairing"),
            Self::SelectProfile(name) => f.debug_tuple("SelectProfile").field(name).finish(),
            Self::CreateProfile(name) => f.debug_tuple("CreateProfile").field(name).finish(),
            Self::DeleteProfile(name) => f.debug_tuple("DeleteProfile").field(name).finish(),
            Self::SetProvider { provider_id, model } => {
                f.debug_struct("SetProvider").field("provider_id", provider_id).field("model", model).finish()
            }
            Self::SetWorkspace(id) => f.debug_tuple("SetWorkspace").field(id).finish(),
            Self::SetExperience(experience) => f.debug_tuple("SetExperience").field(experience).finish(),
        }
    }
}

/// The page's dropdowns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelegramSelect {
    Workspace,
    Provider,
    Model,
    Profile,
    Thinking,
    Rendering,
    Voice,
    Activity,
}

impl TelegramSelect {
    /// The trigger's element key.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Workspace => WORKSPACE_SELECT_KEY,
            Self::Provider => PROVIDER_SELECT_KEY,
            Self::Model => MODEL_SELECT_KEY,
            Self::Profile => PROFILE_SELECT_KEY,
            Self::Thinking => THINKING_SELECT_KEY,
            Self::Rendering => RENDERING_SELECT_KEY,
            Self::Voice => VOICE_SELECT_KEY,
            Self::Activity => ACTIVITY_SELECT_KEY,
        }
    }

    /// The trigger's `aria-label`.
    const fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Telegram workspace",
            Self::Provider => "Telegram provider",
            Self::Model => "Telegram model",
            Self::Profile => "Telegram bot profile",
            Self::Thinking => "Telegram thinking level",
            Self::Rendering => "Telegram assistant rendering",
            Self::Voice => "Telegram voice reply policy",
            Self::Activity => "Telegram technical activity",
        }
    }
}

/// Transient UI state for Settings → Connections → Telegram.
#[derive(Debug, Clone)]
pub struct TelegramSettingsUi {
    /// The token being typed: `type="password"`, so it is masked, kept out of accessibility and
    /// `Debug`, and zeroized on drop.
    pub token_input: TextEdit,
    pub token_focused: bool,
    pub profile_input: TextEdit,
    pub profile_focused: bool,
    /// "How to connect", as `(has_token it was set under, open)`. The steps remount when a token
    /// is saved or removed, so a choice made under the other state no longer counts.
    pub how_to_connect: Option<(bool, bool)>,
    pub advanced_open: bool,
    pub open_select: Option<TelegramSelect>,
    pub select_highlight: Option<usize>,
    pub connecting: bool,
    pub disconnecting: bool,
    pub connection_error: Option<String>,
    pub connection_review: DialogState,
    pub confirm_reset_pairing: DialogState,
    pub confirm_delete_profile: DialogState,
}

impl Default for TelegramSettingsUi {
    fn default() -> Self {
        Self {
            token_input: TextEdit::default().secure(),
            token_focused: false,
            profile_input: TextEdit::default(),
            profile_focused: false,
            how_to_connect: None,
            advanced_open: false,
            open_select: None,
            select_highlight: None,
            connecting: false,
            disconnecting: false,
            connection_error: None,
            connection_review: DialogState::default(),
            confirm_reset_pairing: DialogState::default(),
            confirm_delete_profile: DialogState::default(),
        }
    }
}

/// Leaving the page unmounts it: drafts, dialogs and errors go with it.
pub fn leave(host: &mut dyn SettingsHost) {
    let ui = host.settings_ui_mut();
    ui.telegram.connection_review.close(&mut ui.layers);
    ui.telegram.confirm_reset_pairing.close(&mut ui.layers);
    ui.telegram.confirm_delete_profile.close(&mut ui.layers);
    ui.telegram = TelegramSettingsUi::default();
}

// ---- Actions ----

fn status(host: &dyn SettingsHost) -> TelegramSettingsStatus {
    host.telegram_status().unwrap_or_default()
}

/// Starts `action`, and finishes it here when the host answered at once. Returns the element
/// that should take focus, if any.
fn run<H: SettingsHost + ?Sized>(host: &mut H, action: &TelegramAction) -> Option<&'static str> {
    let result = host.telegram_run(action)?;
    settle(host, action, result)
}

/// The end of an action: what the page shows for its result. A host that runs `action` in the
/// background calls this once it finishes, and focuses the returned key if there is one.
pub fn settle<H: SettingsHost + ?Sized>(
    host: &mut H,
    action: &TelegramAction,
    result: Result<(), String>,
) -> Option<&'static str> {
    // A failed call can still have changed the bridge, so these re-read it either way.
    let rereads_on_failure = !matches!(
        action,
        TelegramAction::CreateProfile(_) | TelegramAction::SetWorkspace(_) | TelegramAction::SetExperience(_)
    );
    let succeeded = result.is_ok();
    if succeeded || rereads_on_failure {
        host.telegram_refresh();
    }
    let ui = host.settings_ui_mut();
    let page = &mut ui.telegram;
    match action {
        TelegramAction::SetEnabled(true) => page.connecting = false,
        TelegramAction::SetEnabled(false) => page.disconnecting = false,
        TelegramAction::ResetPairing => page.confirm_reset_pairing.busy = false,
        _ => {}
    }
    if let Err(message) = result {
        if *action == TelegramAction::SetEnabled(true) {
            page.connection_error = Some(message.clone());
        }
        host.toast_error(&message, None);
        return None;
    }
    let mut focus = None;
    let notice = match action {
        TelegramAction::SetKey(token) => {
            page.token_input = TextEdit::default().secure();
            if token.is_empty() {
                "Telegram bot token removed and bridge disabled.".to_owned()
            } else {
                "Telegram bot token saved.".to_owned()
            }
        }
        TelegramAction::SetEnabled(true) => {
            page.connection_review.close(&mut ui.layers);
            focus = Some(CONNECT_KEY);
            "Telegram enabled. Check its connection status below.".to_owned()
        }
        TelegramAction::SetEnabled(false) => "Telegram turned off.".to_owned(),
        TelegramAction::ResetPairing => {
            page.confirm_reset_pairing.close(&mut ui.layers);
            // The Reset pairing button leaves with the owner, so land on Disconnect.
            focus = Some(DISCONNECT_KEY);
            "Pairing reset. The next person to message your bot becomes its owner.".to_owned()
        }
        TelegramAction::SelectProfile(_) => {
            page.token_input = TextEdit::default().secure();
            return None;
        }
        TelegramAction::CreateProfile(name) => {
            page.profile_input = TextEdit::default();
            format!("Telegram profile {name} created.")
        }
        TelegramAction::DeleteProfile(name) => format!("Telegram profile {name} deleted."),
        TelegramAction::SetProvider { .. } => "Telegram provider saved.".to_owned(),
        TelegramAction::SetWorkspace(None) => "Telegram workspace scope cleared.".to_owned(),
        TelegramAction::SetWorkspace(Some(_)) => "Telegram workspace scope saved.".to_owned(),
        TelegramAction::SetExperience(_) => return None,
    };
    host.toast_success(&notice, None);
    focus
}

/// [`run`] from a handler: applies the focus move at once.
fn run_tx(host: &mut dyn SettingsHost, action: &TelegramAction, tx: &mut Tx) {
    if let Some(key) = run(host, action) {
        tx.return_focus(key, tx.focus_visible());
    }
}

fn save_key(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let token = js::trim(&host.settings_ui().telegram.token_input.text).to_owned();
    run_tx(host, &TelegramAction::SetKey(token), tx);
}

fn open_connection_review(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.telegram.connection_error = None;
    ui.telegram.connection_review.open(&mut ui.layers, Some(CONNECT_KEY));
}

fn close_connection_review(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.telegram.connection_review.close(&mut ui.layers);
    tx.return_focus(CONNECT_KEY, tx.focus_visible());
}

fn connect(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let page = &mut host.settings_ui_mut().telegram;
    if page.connecting {
        return;
    }
    page.connecting = true;
    page.connection_error = None;
    run_tx(host, &TelegramAction::SetEnabled(true), tx);
}

fn disconnect(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let page = &mut host.settings_ui_mut().telegram;
    if page.disconnecting {
        return;
    }
    page.disconnecting = true;
    page.connection_error = None;
    run_tx(host, &TelegramAction::SetEnabled(false), tx);
}

fn open_reset_pairing(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.telegram.confirm_reset_pairing.open(&mut ui.layers, Some(RESET_PAIRING_KEY));
}

fn cancel_reset_pairing(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.telegram.confirm_reset_pairing.close(&mut ui.layers);
    tx.return_focus(RESET_PAIRING_KEY, tx.focus_visible());
}

/// `keepOpenOnConfirm`: the dialog stays, busy, until the owner is gone.
fn confirm_reset_pairing(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let dialog = &mut host.settings_ui_mut().telegram.confirm_reset_pairing;
    if dialog.busy {
        return;
    }
    dialog.busy = true;
    run_tx(host, &TelegramAction::ResetPairing, tx);
}

fn open_delete_profile(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.telegram.confirm_delete_profile.open(&mut ui.layers, Some(DELETE_PROFILE_KEY));
}

fn cancel_delete_profile(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.telegram.confirm_delete_profile.close(&mut ui.layers);
    tx.return_focus(DELETE_PROFILE_KEY, tx.focus_visible());
}

fn confirm_delete_profile(host: &mut dyn SettingsHost, tx: &mut Tx) {
    cancel_delete_profile(host, tx);
    let profile = status(host).active_profile;
    if profile != DEFAULT_PROFILE {
        run_tx(host, &TelegramAction::DeleteProfile(profile), tx);
    }
}

fn create_profile(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let name = js::trim(&host.settings_ui().telegram.profile_input.text).to_lowercase();
    if !name.is_empty() {
        run_tx(host, &TelegramAction::CreateProfile(name), tx);
    }
}

// ---- Model choice ----

/// `modelId` is hidden in Provider Settings.
fn hidden(rules: Option<&aiden_json::Value>, provider_id: &str, model: &str) -> bool {
    is_model_hidden(rules.and_then(|raw| raw.get("hiddenModelsByProvider")), provider_id, model)
}

/// What the Provider field offers for the saved provider and model.
struct ModelChoice {
    /// Providers with at least one model and a key (or that need none).
    usable: Vec<TelegramProviderView>,
    /// Usable providers with a visible model, and the saved one whatever it shows.
    selectable: Vec<TelegramProviderView>,
    selected: Option<TelegramProviderView>,
    visible_models: Vec<String>,
    /// The saved model, when Provider Settings hides it.
    current_hidden: Option<String>,
    /// The model the next turn uses; empty when there is none to choose.
    selected_model: String,
}

/// `provider.defaultModel` when it is visible, else the first visible model.
fn preferred_model(provider: &TelegramProviderView, visible: &[String]) -> Option<String> {
    provider
        .default_model
        .as_ref()
        .filter(|model| !model.is_empty() && visible.contains(model))
        .or_else(|| visible.first())
        .cloned()
}

impl ModelChoice {
    fn read(host: &dyn SettingsHost, status: &TelegramSettingsStatus) -> Self {
        let rules = host.settings_raw();
        let visible = |provider: &TelegramProviderView| -> Vec<String> {
            provider.models.iter().filter(|model| !hidden(rules.as_ref(), &provider.id, model)).cloned().collect()
        };
        let provider_id = status.provider_id.as_deref().unwrap_or_default();
        let usable: Vec<TelegramProviderView> = host
            .telegram_providers()
            .into_iter()
            .filter(|p| {
                !p.models.is_empty()
                    && (p.has_key || !p.needs_key)
                    && !aiden_limits::spending::is_acp_harness_provider(&p.id)
            })
            .collect();
        let selectable = usable.iter().filter(|p| !visible(p).is_empty() || p.id == provider_id).cloned().collect();
        let selected = usable.iter().find(|p| p.id == provider_id).cloned();
        let visible_models = selected.as_ref().map(visible).unwrap_or_default();
        let saved = status.model.clone().filter(|model| !model.is_empty());
        let current_hidden = selected
            .as_ref()
            .and_then(|provider| saved.clone().filter(|model| hidden(rules.as_ref(), &provider.id, model)));
        let selected_model = saved
            .or_else(|| selected.as_ref().and_then(|provider| preferred_model(provider, &visible_models)))
            .unwrap_or_default();
        Self { usable, selectable, selected, visible_models, current_hidden, selected_model }
    }
}

// ---- Dropdowns ----

/// A dropdown's current value, what its trigger shows, and its options.
struct SelectView {
    value: String,
    shown: String,
    options: Vec<MenuItem>,
}

impl SelectView {
    /// A dropdown over fixed `(value, label)` options.
    fn fixed(value: &str, options: &[(&str, &str)]) -> Self {
        let shown = options.iter().find(|(id, _)| *id == value).map_or(value, |(_, label)| *label);
        Self {
            value: value.to_owned(),
            shown: shown.to_owned(),
            options: options.iter().map(|(id, label)| MenuItem::new(id, label)).collect(),
        }
    }
}

const RENDERING_OPTIONS: [(&str, &str); 2] = [("rich", "Native Rich Markdown"), ("html", "Legacy HTML")];
const VOICE_OPTIONS: [(&str, &str); 3] =
    [("hidden", "Hidden / explicit only"), ("mirror", "Mirror voice input"), ("always", "Always")];
const ACTIVITY_OPTIONS: [(&str, &str); 4] =
    [("quiet", "Quiet"), ("thinking", "Thinking"), ("tools", "Tools"), ("verbose", "Thinking and tools")];

const fn rendering_value(rendering: TelegramRenderingMode) -> &'static str {
    match rendering {
        TelegramRenderingMode::Rich => "rich",
        TelegramRenderingMode::Html => "html",
    }
}

const fn voice_value(voice: TelegramVoiceMode) -> &'static str {
    match voice {
        TelegramVoiceMode::Hidden => "hidden",
        TelegramVoiceMode::Mirror => "mirror",
        TelegramVoiceMode::Always => "always",
    }
}

const fn activity_value(activity: TelegramActivityLevel) -> &'static str {
    match activity {
        TelegramActivityLevel::Quiet => "quiet",
        TelegramActivityLevel::Thinking => "thinking",
        TelegramActivityLevel::Tools => "tools",
        TelegramActivityLevel::Verbose => "verbose",
    }
}

fn workspace_options(host: &dyn SettingsHost, status: &TelegramSettingsStatus) -> Vec<TelegramWorkspaceOption> {
    telegram_workspace_options(&host.telegram_workspaces(), status.workspace_id.as_deref())
}

fn select_view(host: &dyn SettingsHost, which: TelegramSelect, status: &TelegramSettingsStatus) -> SelectView {
    match which {
        TelegramSelect::Workspace => {
            let options = workspace_options(host, status);
            let value = status.workspace_id.clone().unwrap_or_else(|| TELEGRAM_ASSISTANT_ONLY_VALUE.to_owned());
            let shown = options
                .iter()
                .find(|o| o.value == value)
                .map_or_else(|| "Assistant-only mode".to_owned(), |o| o.label.clone());
            let options = options.iter().map(|o| MenuItem::new(&o.value, &o.label).disabled(o.unavailable)).collect();
            SelectView { value, shown, options }
        }
        TelegramSelect::Provider => {
            let choice = ModelChoice::read(host, status);
            SelectView {
                value: status.provider_id.clone().unwrap_or_default(),
                shown: choice.selected.map_or_else(|| "Choose a provider…".to_owned(), |p| p.label),
                options: choice.selectable.iter().map(|p| MenuItem::new(&p.id, &p.label)).collect(),
            }
        }
        TelegramSelect::Model => {
            let choice = ModelChoice::read(host, status);
            let shown = match &choice.current_hidden {
                Some(model) => format!("{model} · Hidden"),
                None if choice.selected_model.is_empty() => "Choose a model…".to_owned(),
                None => choice.selected_model.clone(),
            };
            SelectView {
                value: choice.selected_model,
                shown,
                options: choice.visible_models.iter().map(|model| MenuItem::new(model, model)).collect(),
            }
        }
        TelegramSelect::Profile => {
            let label = |p: &TelegramProfileSummary| {
                if p.polling { format!("{} · connected", p.name) } else { p.name.clone() }
            };
            let value = status.active_profile.clone();
            SelectView {
                shown: status.profiles.iter().find(|p| p.name == value).map_or_else(|| value.clone(), label),
                options: status.profiles.iter().map(|p| MenuItem::new(&p.name, &label(p))).collect(),
                value,
            }
        }
        TelegramSelect::Thinking => {
            let levels = GENERATION_THINKING_LEVELS.map(|level| (level, level));
            SelectView::fixed(&status.experience().thinking_level, &levels)
        }
        TelegramSelect::Rendering => SelectView::fixed(rendering_value(status.rendering), &RENDERING_OPTIONS),
        TelegramSelect::Voice => SelectView::fixed(voice_value(status.voice_mode), &VOICE_OPTIONS),
        TelegramSelect::Activity => SelectView::fixed(activity_value(status.activity), &ACTIVITY_OPTIONS),
    }
}

/// A different option was picked.
fn choose(host: &mut dyn SettingsHost, which: TelegramSelect, id: &str) -> Option<TelegramAction> {
    let status = status(host);
    if select_view(host, which, &status).value == id {
        return None;
    }
    let experience = status.experience();
    Some(match which {
        TelegramSelect::Workspace => {
            TelegramAction::SetWorkspace((id != TELEGRAM_ASSISTANT_ONLY_VALUE).then(|| id.to_owned()))
        }
        TelegramSelect::Provider => {
            let rules = host.settings_raw();
            let provider = ModelChoice::read(host, &status).usable.into_iter().find(|p| p.id == id)?;
            let visible: Vec<String> =
                provider.models.iter().filter(|model| !hidden(rules.as_ref(), id, model)).cloned().collect();
            TelegramAction::SetProvider { provider_id: id.to_owned(), model: preferred_model(&provider, &visible)? }
        }
        TelegramSelect::Model => {
            TelegramAction::SetProvider { provider_id: status.provider_id.unwrap_or_default(), model: id.to_owned() }
        }
        TelegramSelect::Profile => TelegramAction::SelectProfile(id.to_owned()),
        TelegramSelect::Thinking => {
            TelegramAction::SetExperience(TelegramExperience { thinking_level: id.to_owned(), ..experience })
        }
        TelegramSelect::Rendering => {
            let rendering = match id {
                "html" => TelegramRenderingMode::Html,
                _ => TelegramRenderingMode::Rich,
            };
            TelegramAction::SetExperience(TelegramExperience { rendering, ..experience })
        }
        TelegramSelect::Voice => {
            let voice_mode = match id {
                "mirror" => TelegramVoiceMode::Mirror,
                "always" => TelegramVoiceMode::Always,
                _ => TelegramVoiceMode::Hidden,
            };
            TelegramAction::SetExperience(TelegramExperience { voice_mode, ..experience })
        }
        TelegramSelect::Activity => {
            let activity = match id {
                "thinking" => TelegramActivityLevel::Thinking,
                "tools" => TelegramActivityLevel::Tools,
                "verbose" => TelegramActivityLevel::Verbose,
                _ => TelegramActivityLevel::Quiet,
            };
            TelegramAction::SetExperience(TelegramExperience { activity, ..experience })
        }
    })
}

fn close_select(host: &mut dyn SettingsHost) {
    let page = &mut host.settings_ui_mut().telegram;
    page.open_select = None;
    page.select_highlight = None;
}

fn select<H: SettingsHost + 'static>(
    host: &H,
    which: TelegramSelect,
    status: &TelegramSettingsStatus,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = &host.settings_ui().telegram;
    let open = page.open_select == Some(which);
    let view = select_view(host, which, status);
    let trigger = select_trigger(
        which.key(),
        which.label(),
        &view.shown,
        open,
        (SelectSize::Small, false),
        move |s: &mut H| {
            let page = &mut s.settings_ui_mut().telegram;
            page.open_select = (page.open_select != Some(which)).then_some(which);
            page.select_highlight = None;
        },
        p,
        t,
    )
    .w_full()
    .min_w(0.0);
    let control = row().w_full().min_w(0.0).child(trigger);
    if !open {
        return control;
    }
    let entries: Vec<MenuEntry> = view
        .options
        .into_iter()
        .map(|item| {
            let checked = item.id == view.value;
            MenuEntry::Radio { item, checked }
        })
        .collect();
    control.child(menu(
        &format!("{}-menu", which.key()),
        which.key(),
        &entries,
        page.select_highlight,
        MenuHandlers {
            select: Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
                close_select(s);
                tx.return_focus(which.key(), tx.focus_visible());
                if let Some(action) = choose(s, which, id) {
                    run_tx(s, &action, tx);
                }
            }),
            highlight: Rc::new(|s: &mut H, row: Option<usize>| {
                s.settings_ui_mut().telegram.select_highlight = row;
            }),
            dismiss: Box::new(|s: &mut H, _tx: &mut Tx| close_select(s)),
        },
        &look.m,
        p,
        t,
    ))
}

// ---- Page ----

fn note(copy: impl Into<String>, look: &Look) -> El {
    text(copy.into()).font(look.t.small).color(look.p.text2).wrap()
}

/// A setup step. `**bold**` and `` `code` `` mark what the page emphasizes.
fn step(number: usize, copy: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut plain = String::new();
    let mut spans = Vec::new();
    let mut rest = copy;
    while let Some(at) = rest.find(['*', '`']) {
        let mark = if rest[at..].starts_with('*') { "**" } else { "`" };
        plain.push_str(&rest[..at]);
        let inner = &rest[at + mark.len()..];
        let end = inner.find(mark).unwrap_or(inner.len());
        let start = plain.len();
        plain.push_str(&inner[..end]);
        let span = Span::new(start, plain.len());
        spans.push(if mark == "**" { span.weight(weight::SEMIBOLD) } else { Span { mono: true, ..span } });
        rest = inner.get(end + mark.len()..).unwrap_or_default();
    }
    plain.push_str(rest);
    row()
        .role("listitem")
        .gap(6.0)
        .child(text(format!("{number}.")).font(t.small).color(p.text2).w(18.0).justify_end())
        .child(rune::rich(plain, spans).font(t.small).color(p.text2).wrap().grow(1.0).min_w(0.0))
}

const CONNECT_STEPS: [&str; 6] = [
    "Open Telegram and message **@BotFather**.",
    "Send `/newbot` and follow the prompts to create a bot.",
    "Copy the bot token and paste it above, then Save.",
    "If you want workspace topics, enable Threaded Mode for the bot in **@BotFather**.",
    "Choose a provider under Review model and access (or set one up in Settings → Providers).",
    "Choose Connect under Connect and pair your account, review access, then send `/start` to your bot from Telegram to pair.",
];

/// `Disclosure`: a transparent button with a chevron that turns down while open.
fn disclosure<H: SettingsHost + 'static>(
    key: &str,
    title: &str,
    open: bool,
    toggle: fn(&mut H, &mut Tx),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let chevron = icon(&aiden_icons::lucide::CHEVRON_RIGHT, 14.0).color(p.text).a11y_hidden().icon_rotation(if open {
        std::f32::consts::FRAC_PI_2
    } else {
        0.0
    });
    row().child(
        Button::new(key, title)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(look.m.reduced)
            .expanded(open)
            .content(
                row().items_center().gap(6.0).child(chevron).child(text(title.to_owned()).font(t.button).color(p.text)),
            )
            .on_press(toggle)
            .build(p, t),
    )
}

fn how_to_connect_open(page: &TelegramSettingsUi, has_token: bool) -> bool {
    match page.how_to_connect {
        Some((under, open)) if under == has_token => open,
        _ => !has_token,
    }
}

fn token_section<H: SettingsHost + 'static>(
    host: &H,
    loaded: bool,
    status: &TelegramSettingsStatus,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = &host.settings_ui().telegram;
    let typed = !js::trim(&page.token_input.text).is_empty();
    let token = input(
        TOKEN_INPUT_KEY,
        "Bot token",
        &page.token_input,
        |h: &mut H| &mut h.settings_ui_mut().telegram.token_input,
        if status.has_token { "••••••••••••" } else { "Paste your bot token from @BotFather" },
        (false, false),
        Focus { focused: page.token_focused, set: |h: &mut H, on| h.settings_ui_mut().telegram.token_focused = on },
        p,
        t,
    );
    let action = Button::new(
        TOKEN_ACTION_KEY,
        match (typed, status.has_token) {
            (true, true) => "Replace",
            (true, false) => "Save",
            (false, _) => "Remove",
        },
    )
    .variant(if !typed && status.has_token { Variant::Destructive } else { Variant::Filled })
    .size(Size::Small)
    .reduced(look.m.reduced)
    .disabled(!typed && !status.has_token)
    .on_press(|host: &mut H, tx: &mut Tx| save_key(host, tx))
    .build(p, t);
    let control = row().w_full().min_w(0.0).items_center().gap(8.0).child(token.grow(1.0).min_w(0.0)).child(action);
    let mut rows = vec![field_responsive(
        "telegram-token-field",
        "Bot token",
        Some(if status.has_token {
            "A token is saved. Enter a new value to replace it."
        } else {
            "Create a bot via @BotFather in Telegram, then paste the token here. Stored encrypted on this device."
        }),
        control,
        FieldLayout::Split,
        crate::host::is_narrow_content(host),
        look,
    )];
    if loaded {
        let open = how_to_connect_open(page, status.has_token);
        let mut steps = col()
            .key("telegram-how-to-connect-field")
            .w_full()
            .min_h(64.0)
            .px(SETTINGS.row_inset)
            .py(12.0)
            .gap(4.0)
            .justify_center()
            .child(disclosure(
                HOW_TO_CONNECT_KEY,
                "How to connect",
                open,
                |h: &mut H, _tx| {
                    let has_token = self::status(h).has_token;
                    let page = &mut h.settings_ui_mut().telegram;
                    page.how_to_connect = Some((has_token, !how_to_connect_open(page, has_token)));
                },
                look,
            ));
        if open {
            let items = CONNECT_STEPS.iter().enumerate().map(|(i, copy)| step(i + 1, copy, look));
            steps = steps.child(col().role("list").pl(4.0).py(8.0).gap(4.0).children(items));
        }
        rows.push(steps);
    }
    settings_group("telegram-token-group", "1. Connect Telegram", None, rows, look)
}

fn access_section<H: SettingsHost + 'static>(host: &H, status: &TelegramSettingsStatus, look: &Look) -> El {
    let narrow = crate::host::is_narrow_content(host);
    let mut workspace = col().w_full().min_w(0.0).child(select(host, TelegramSelect::Workspace, status, look));
    let has_folder = workspace_options(host, status)
        .iter()
        .any(|option| option.value != TELEGRAM_ASSISTANT_ONLY_VALUE && !option.unavailable);
    if !has_folder {
        workspace = workspace
            .child(note("Add a folder workspace from the sidebar to enable project automation.", look).mt(4.0));
    }

    let choice = ModelChoice::read(host, status);
    let mut provider = col().w_full().min_w(0.0).gap(8.0);
    if choice.usable.is_empty() {
        provider = provider.child(note(
            "Configure at least one provider in Settings → Providers, then return here to select it for Telegram.",
            look,
        ));
    } else {
        provider = provider.child(select(host, TelegramSelect::Provider, status, look));
        let models = choice.visible_models.len();
        if models > 1 || (models == 1 && choice.current_hidden.is_some()) {
            provider = provider.child(select(host, TelegramSelect::Model, status, look));
        } else if let Some(model) = choice.current_hidden.filter(|_| models == 0) {
            provider = provider.child(note(
                format!("{model} is hidden. Show a model in Provider Settings before changing this bot's model."),
                look,
            ));
        }
    }
    let rows = vec![
        field_responsive(
            "telegram-workspace-field",
            "Workspace",
            Some(
                "Project automation runs only in this folder. Assistant-only mode cannot access project files or tools.",
            ),
            workspace,
            FieldLayout::Split,
            narrow,
            look,
        ),
        field_responsive(
            "telegram-provider-field",
            "Provider",
            Some(if choice.usable.is_empty() {
                "No providers configured. Go to Settings → Providers to add one."
            } else {
                "The AI provider and model used for Telegram turns."
            }),
            provider,
            FieldLayout::Split,
            narrow,
            look,
        ),
    ];
    settings_group("telegram-access-group", "2. Review model and access", None, rows, look)
}

fn connection_section<H: SettingsHost + 'static>(host: &H, status: &TelegramSettingsStatus, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = &host.settings_ui().telegram;
    let narrow = crate::host::is_narrow_content(host);
    let small = |key: &str, label: &str, variant: Variant| {
        Button::<H>::new(key, label).variant(variant).size(Size::Small).reduced(look.m.reduced)
    };
    let mut rows = Vec::new();
    if status.has_token {
        let (state, color) = if status.last_error.is_some() {
            ("Needs attention", BadgeColor::Warning)
        } else if !status.polling {
            ("Disconnected", BadgeColor::Gray)
        } else if status.allowed_user_id.is_some() {
            ("Connected", BadgeColor::Green)
        } else {
            ("Pair your Telegram account", BadgeColor::Blue)
        };
        let mut controls = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .child(
                small(CONNECT_KEY, "Connect", Variant::Filled)
                    .disabled(status.polling || page.connecting || page.disconnecting)
                    .on_press(|host: &mut H, tx: &mut Tx| open_connection_review(host, tx))
                    .build(p, t),
            )
            .child(
                small(DISCONNECT_KEY, "Disconnect", Variant::Muted)
                    .disabled(!status.enabled || page.disconnecting)
                    .on_press(|host: &mut H, tx: &mut Tx| disconnect(host, tx))
                    .build(p, t),
            )
            .child(badge(state, color, false, p, t));
        if status.queued_count > 0 {
            controls = controls.child(note(format!("{} queued", status.queued_count), look));
        }
        rows.push(field_responsive(
            "telegram-connection-field",
            "Connection",
            Some(
                "Keep Aiden running on this device. After connecting, send /start to your bot from your own Telegram account.",
            ),
            controls,
            FieldLayout::Split,
            narrow,
            look,
        ));
    } else {
        rows.push(
            col()
                .key("telegram-token-needed")
                .padding(16.0)
                .child(note("Save your bot token in section 1 to connect.", look)),
        );
    }
    if let Some(owner) = status.allowed_user_id {
        let control =
            row().w_full().min_w(0.0).items_center().gap(12.0).child(note(format!("User ID: {owner}"), look)).child(
                small(RESET_PAIRING_KEY, "Reset pairing", Variant::Muted)
                    .on_press(|host: &mut H, tx: &mut Tx| open_reset_pairing(host, tx))
                    .build(p, t),
            );
        rows.push(field_responsive(
            "telegram-paired-owner-field",
            "Paired owner",
            Some("The Telegram account currently authorized to control Aiden."),
            control,
            FieldLayout::Split,
            narrow,
            look,
        ));
    }
    if let Some(error) = &status.last_error {
        rows.push(field_responsive(
            "telegram-last-error-field",
            "Last error",
            None,
            note(error, look).color(p.status(Tone::Red).ink).w_full(),
            FieldLayout::Split,
            narrow,
            look,
        ));
    }
    let warning = p.status(Tone::Warning);
    rows.push(field_responsive(
        "telegram-security-field",
        "Security notice",
        Some(
            "Telegram turns run with full unattended authority — no approval prompts. Only the paired owner can trigger turns. Disconnect to stop immediately.",
        ),
        col().w_full().min_w(0.0).radius(RADII.card).fill(warning.surface).padding(12.0).child(
            note(
                "This is the same trust boundary as scheduled tasks: the paired owner can run mutating tools silently from their phone. Keep the bot private.",
                look,
            )
            .color(warning.ink),
        ),
        FieldLayout::Split,
        narrow,
        look,
    ));
    settings_group("telegram-connection-group", "3. Connect and pair your account", None, rows, look)
}

/// A switch that saves one changed `telegram:setExperience` field with the rest unchanged.
fn experience_switch<H: SettingsHost + 'static>(
    key: &str,
    label: &str,
    on: bool,
    flip: fn(&mut TelegramExperience),
    look: &Look,
) -> El {
    controls::switch(
        key,
        label,
        on,
        move |h: &mut H| {
            let mut experience = status(h).experience();
            flip(&mut experience);
            run(h, &TelegramAction::SetExperience(experience));
        },
        &look.p,
    )
}

fn advanced_section<H: SettingsHost + 'static>(host: &H, status: &TelegramSettingsStatus, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = &host.settings_ui().telegram;
    let narrow = crate::host::is_narrow_content(host);
    let choice = |key: &str, label: &str, description: &str, which: TelegramSelect| {
        let control = select(host, which, status, look);
        field_responsive(key, label, Some(description), control, FieldLayout::Split, narrow, look)
    };
    let toggle = |key: &str, label: &str, description: &str, control: El| {
        field_responsive(key, label, Some(description), control, FieldLayout::Trailing, narrow, look)
    };

    let mut profile_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(col().grow(1.0).min_w(0.0).child(select(host, TelegramSelect::Profile, status, look)));
    if status.active_profile != DEFAULT_PROFILE {
        profile_row = profile_row.child(
            Button::new(DELETE_PROFILE_KEY, "Delete")
                .variant(Variant::Destructive)
                .size(Size::Small)
                .reduced(look.m.reduced)
                .on_press(|host: &mut H, tx: &mut Tx| open_delete_profile(host, tx))
                .build(p, t),
        );
    }
    let name = input(
        PROFILE_INPUT_KEY,
        "New Telegram profile name",
        &page.profile_input,
        |h: &mut H| &mut h.settings_ui_mut().telegram.profile_input,
        "New profile name",
        (false, false),
        Focus { focused: page.profile_focused, set: |h: &mut H, on| h.settings_ui_mut().telegram.profile_focused = on },
        p,
        t,
    );
    let add = Button::new(PROFILE_CREATE_KEY, "Add profile")
        .variant(Variant::Muted)
        .size(Size::Small)
        .reduced(look.m.reduced)
        .disabled(js::trim(&page.profile_input.text).is_empty())
        .on_press(|host: &mut H, tx: &mut Tx| create_profile(host, tx))
        .build(p, t);
    let profile = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(profile_row)
        .child(row().w_full().min_w(0.0).items_center().gap(8.0).child(name.grow(1.0).min_w(0.0)).child(add));

    let mut rows = vec![
        field_responsive(
            "telegram-profile-field",
            "Bot profile",
            Some("Keep separate Telegram bots and their access settings in separate profiles."),
            profile,
            FieldLayout::Split,
            narrow,
            look,
        ),
        choice(
            "telegram-thinking-field",
            "Thinking level",
            "Reasoning effort for Telegram turns. The selected model safely normalizes unsupported levels.",
            TelegramSelect::Thinking,
        ),
        toggle(
            "telegram-draft-previews-field",
            "Live answer drafts",
            "Stream structurally complete Telegram-native Rich Drafts while Aiden answers; the persisted final reply completes the preview lifecycle.",
            experience_switch::<H>(
                DRAFT_PREVIEWS_SWITCH_KEY,
                "Live answer drafts",
                status.draft_previews,
                |experience| experience.draft_previews = !experience.draft_previews,
                look,
            ),
        ),
        choice(
            "telegram-rendering-field",
            "Assistant rendering",
            "Native Rich Markdown preserves Telegram formatting; HTML remains a compatibility fallback.",
            TelegramSelect::Rendering,
        ),
        choice(
            "telegram-voice-field",
            "Voice replies",
            "Hidden sends voice only when explicitly requested. Mirror follows voice input; Always replaces automatic text replies with voice when synthesis succeeds and falls back to text on failure.",
            TelegramSelect::Voice,
        ),
        toggle(
            "telegram-threaded-mode-field",
            "Private-chat threads",
            "Create one Telegram topic per configured Aiden workspace and route each topic only to that workspace. Enable Threaded Mode for the bot in @BotFather first.",
            experience_switch::<H>(
                THREADED_MODE_SWITCH_KEY,
                "Private-chat threads",
                status.threaded_mode,
                |experience| experience.threaded_mode = !experience.threaded_mode,
                look,
            ),
        ),
        choice(
            "telegram-activity-field",
            "Technical activity",
            "Choose whether Telegram shows provider reasoning, completed tool activity, both, or neither.",
            TelegramSelect::Activity,
        ),
    ];
    if !status.recent_diagnostics.is_empty() {
        let events = status
            .recent_diagnostics
            .iter()
            .rev()
            .take(5)
            .map(|event| note(format!("[{}] {}", event.level, event.message), look));
        rows.push(field_responsive(
            "telegram-diagnostics-field",
            "Recent diagnostics",
            Some("Redacted, process-local transport and recovery events for this profile."),
            col().w_full().min_w(0.0).gap(4.0).children(events),
            FieldLayout::Split,
            narrow,
            look,
        ));
    }
    settings_group("telegram-options-group", "", None, rows, look).mt(8.0).mb(0.0)
}

/// Settings → Connections → Telegram page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let read = host.telegram_status();
    let loaded = read.is_some();
    let status = read.unwrap_or_default();
    let page = &host.settings_ui().telegram;
    let mut content = col()
        .key(PAGE_KEY)
        .w_full()
        .child(token_section(host, loaded, &status, look))
        .child(access_section(host, &status, look))
        .child(connection_section(host, &status, look));
    if let Some(error) = &page.connection_error {
        content = content.child(callout(error.clone(), None, Some(Tone::Red), p, t).mb(28.0));
    }
    let mut advanced = col().w_full().mb(28.0).gap(4.0).child(disclosure(
        ADVANCED_TOGGLE_KEY,
        "Advanced Telegram settings",
        page.advanced_open,
        |h: &mut H, _tx| {
            let page = &mut h.settings_ui_mut().telegram;
            page.advanced_open = !page.advanced_open;
        },
        look,
    ));
    if page.advanced_open {
        advanced = advanced.child(advanced_section(host, &status, look));
    }
    content.child(advanced)
}

// ---- Dialogs ----

/// The page's dialogs, drawn over the whole Settings window.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> Vec<El> {
    if host.settings_ui().section != aiden_settings_core::SettingsSection::Telegram {
        return Vec::new();
    }
    let page = &host.settings_ui().telegram;
    let mut open = Vec::new();
    if page.connection_review.open {
        open.push(connection_review(host, look, viewport));
    }
    if page.confirm_delete_profile.open {
        let name = status(host).active_profile;
        open.push(confirmation(
            DELETE_PROFILE_DIALOG_KEY,
            &format!("Delete Telegram profile “{name}”?"),
            "The profile token and owner binding will be removed. The default profile is unaffected.",
            "Delete profile",
            &page.confirm_delete_profile,
            (
                |host: &mut H, tx: &mut Tx| cancel_delete_profile(host, tx),
                |host: &mut H, tx: &mut Tx| confirm_delete_profile(host, tx),
            ),
            look,
            viewport,
        ));
    }
    if page.confirm_reset_pairing.open {
        open.push(confirmation(
            RESET_PAIRING_DIALOG_KEY,
            "Reset Telegram pairing?",
            "The next person to message your bot becomes its owner and can run tasks without approval. Turn Telegram off first if others can reach your bot.",
            "Reset pairing",
            &page.confirm_reset_pairing,
            (|host: &mut H, tx: &mut Tx| cancel_reset_pairing(host, tx), |host: &mut H, tx: &mut Tx| confirm_reset_pairing(host, tx)),
            look,
            viewport,
        ));
    }
    open
}

fn connection_review<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = &host.settings_ui().telegram;
    let status = status(host);
    let choice = ModelChoice::read(host, &status);
    let provider = choice.selected.map_or_else(|| "Not configured".to_owned(), |provider| provider.label);
    let model = if choice.selected_model.is_empty() {
        "Choose a model before chatting".to_owned()
    } else {
        choice.selected_model
    };
    let workspace = workspace_options(host, &status)
        .into_iter()
        .find(|option| status.workspace_id.as_deref() == Some(option.value.as_str()))
        .map_or_else(|| "Assistant-only — no project files or tools".to_owned(), |option| option.label);
    let fact = |key: &str, label: &str, value: String| {
        let value = text(value).font(t.regular).color(p.text).wrap();
        aiden_ui::components::settings::field(key, label, None, value, FieldLayout::Split, Chrome::Default, p, t)
    };
    let mut body = col()
        .w_full()
        .child(note(
            "Messages go through Telegram and your selected AI service. Workspace tasks run unattended: they can edit files and run commands without asking. Only the paired owner can trigger them.",
            look,
        ))
        .child(fact("telegram-review-profile", "Profile", status.active_profile.clone()))
        .child(fact("telegram-review-model", "Model", format!("{provider} · {model}")))
        .child(fact("telegram-review-workspace", "Workspace", workspace));
    if let Some(error) = &page.connection_error {
        body = body.child(callout(error.clone(), None, Some(Tone::Red), p, t));
    }
    let mut state = page.connection_review.clone();
    state.busy = page.connecting;
    let footer = dialog_footer(
        DialogActions {
            key: CONNECT_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Enable and connect"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_connection_review(host, tx)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| connect(host, tx)),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: CONNECT_DIALOG_KEY,
            title: "Connect Telegram?",
            description: Some(
                "Aiden will connect this bot and keep checking for messages while the app is running. Send /start from your own account to pair it. Keep the bot private.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |host: &mut H, tx: &mut Tx| close_connection_review(host, tx),
        &look.m,
        p,
        t,
    )
}

type Press<H> = fn(&mut H, &mut Tx);

#[allow(clippy::too_many_arguments, reason = "mirrors the React AlertDialog props")]
fn confirmation<H: SettingsHost + 'static>(
    key: &str,
    title: &str,
    description: &str,
    confirm: &str,
    state: &DialogState,
    (on_cancel, on_confirm): (Press<H>, Press<H>),
    look: &Look,
    viewport: (f32, f32),
) -> El {
    let (p, t) = (&look.p, &look.t);
    let footer = dialog_footer(
        DialogActions {
            key,
            cancel_label: None,
            confirm_label: Some(confirm),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(on_cancel),
            on_confirm: Box::new(on_confirm),
        },
        state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame { key, title, description: Some(description), layer: DialogLayer::Modal, viewport },
        state,
        None,
        footer,
        on_cancel,
        &look.m,
        p,
        t,
    )
}
