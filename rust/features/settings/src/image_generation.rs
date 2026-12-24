//! Settings → Image Generation (`renderer/components/settings/image-generation-settings.tsx`):
//! dedicated provider keys, the default image model, and the per-model inventory.
//!
//! Keys only go in; the state that comes back never holds them. Every action replaces the local
//! state with the one the host returns. Actions run independently: each one locks only its own
//! controls (one provider's key or fetch, one model row), never the whole page. Nothing is
//! fetched from a provider until the person presses Fetch latest.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_icons::{Logo, image_model_logo, lucide, provider_logo};
use aiden_image_generation::catalog::infer_image_model_maker;
use aiden_image_generation::types::{
    FalReferenceField, IMAGE_GENERATION_PROVIDER_IDS, ImageGenerationActionResult,
    ImageGenerationAddCustomModelRequest, ImageGenerationModelView, ImageGenerationProviderId,
    ImageGenerationProviderView, ImageGenerationSetModelEnabledRequest, ImageGenerationState, ImageKeySource,
    ImageModelOrigin, ImageModelRef, REPLICATE_REFERENCE_FIELDS,
};
use aiden_shared::js;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, ListSearch, SelectSize, input_submitting, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem,
    alert_dialog, dialog, dialog_footer, info_hint_content, info_hint_trigger, menu,
};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge, badge_icon, callout};
use aiden_ui::pal::Tone;
use rune::{El, Key, TextEdit, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{SettingsHost, computer_noun};
use crate::widgets::{field, settings_group};

/// Element keys.
pub const PAGE_KEY: &str = "image-generation-settings-page";
pub const RETRY_KEY: &str = "image-generation-retry";
pub const KEYS_HINT_KEY: &str = "image-generation-keys-hint";
pub const SETUP_DIALOG_KEY: &str = "image-generation-setup-dialog";
pub const KEY_INPUT_KEY: &str = "image-generation-key-input";
pub const KEY_SAVE_KEY: &str = "image-generation-key-save";
pub const KEY_CANCEL_KEY: &str = "image-generation-key-cancel";
pub const KEY_REPLACE_KEY: &str = "image-generation-key-replace";
pub const KEY_REMOVE_KEY: &str = "image-generation-key-remove";
pub const FETCH_KEY: &str = "image-generation-fetch";
pub const FETCH_HINT_KEY: &str = "image-generation-fetch-hint";
pub const REMOVE_DIALOG_KEY: &str = "image-generation-remove-key-dialog";
pub const DEFAULT_MODEL_KEY: &str = "image-generation-default-model";
pub const SEARCH_KEY: &str = "image-generation-search";
/// The search's text field.
pub const SEARCH_INPUT_KEY: &str = "image-generation-search-input";
pub const FILTER_KEY: &str = "image-generation-filter";
pub const BULK_KEY: &str = "image-generation-bulk";
pub const LIST_KEY: &str = "image-generation-models";
pub const SHOW_MORE_KEY: &str = "image-generation-show-more";
pub const ADD_MODEL_KEY: &str = "image-generation-add-model";
pub const ADD_DIALOG_KEY: &str = "image-generation-add-dialog";
pub const ADD_PROVIDER_KEY: &str = "image-generation-add-provider";
pub const ADD_ID_KEY: &str = "image-generation-add-id";
pub const ADD_NAME_KEY: &str = "image-generation-add-name";
pub const ADD_ENDPOINT_KEY: &str = "image-generation-add-endpoint";
pub const ADD_REFERENCE_KEY: &str = "image-generation-add-reference";
pub const ADD_TAKES_REFERENCES_KEY: &str = "image-generation-add-takes-references";

/// Rows drawn before "Show more"; fetched catalogs can hold hundreds (`MODEL_ROW_PAGE`).
pub const MODEL_ROW_PAGE: usize = 200;
const AUTOMATIC: &str = "__automatic__";
const NO_REFERENCE_FIELD: &str = "__none__";
/// What a rejected save says when the host gave no reason.
const SAVE_FAILED: &str = "Aiden couldn’t save that change.";

/// The Set up / Manage button of a provider.
pub fn setup_key(provider: ImageGenerationProviderId) -> String {
    format!("image-generation-setup-{}", provider.as_str())
}

/// The provider filter button (`None`: All).
pub fn filter_key(provider: Option<ImageGenerationProviderId>) -> String {
    format!("{FILTER_KEY}-{}", provider.map_or("all", ImageGenerationProviderId::as_str))
}

/// The on/off switch of a model.
pub fn switch_key(model: &ImageGenerationModelView) -> String {
    format!("image-generation-use-{}", model_key(model.provider, &model.id))
}

/// The Remove button of a model the person added.
pub fn remove_key(model: &ImageGenerationModelView) -> String {
    format!("image-generation-remove-{}", model_key(model.provider, &model.id))
}

fn model_key(provider: ImageGenerationProviderId, id: &str) -> String {
    format!("{}::{id}", provider.as_str())
}

fn parse_model_key(value: &str) -> Option<ImageModelRef> {
    let (provider, id) = value.split_once("::")?;
    let provider = ImageGenerationProviderId::parse(provider)?;
    (!id.is_empty()).then(|| ImageModelRef { provider, id: id.to_owned() })
}

/// One call the page asks of the host (the `imageGeneration:*` channels).
#[derive(Clone, PartialEq, Eq)]
pub enum ImageGenerationRequest {
    /// `imageGeneration:state`.
    State,
    /// `imageGeneration:setKey`.
    SetKey {
        /// Whose key.
        provider: ImageGenerationProviderId,
        /// The key as typed, trimmed.
        key: String,
    },
    /// `imageGeneration:removeKey`.
    RemoveKey(ImageGenerationProviderId),
    /// `imageGeneration:fetchModels`: the page's only network call, and only on a press.
    FetchModels(ImageGenerationProviderId),
    /// `imageGeneration:setModelEnabled`.
    SetModelEnabled(ImageGenerationSetModelEnabledRequest),
    /// `imageGeneration:setModelsEnabled`.
    SetModelsEnabled(Vec<ImageGenerationSetModelEnabledRequest>),
    /// `imageGeneration:setDefaultModel`.
    SetDefaultModel(Option<ImageModelRef>),
    /// `imageGeneration:addCustomModel`.
    AddCustomModel(ImageGenerationAddCustomModelRequest),
    /// `imageGeneration:removeCustomModel`.
    RemoveCustomModel(ImageModelRef),
}

impl std::fmt::Debug for ImageGenerationRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::State => f.write_str("State"),
            // Never the key.
            Self::SetKey { provider, .. } => {
                f.debug_struct("SetKey").field("provider", provider).finish_non_exhaustive()
            }
            Self::RemoveKey(provider) => f.debug_tuple("RemoveKey").field(provider).finish(),
            Self::FetchModels(provider) => f.debug_tuple("FetchModels").field(provider).finish(),
            Self::SetModelEnabled(change) => f.debug_tuple("SetModelEnabled").field(change).finish(),
            Self::SetModelsEnabled(changes) => f.debug_tuple("SetModelsEnabled").field(changes).finish(),
            Self::SetDefaultModel(model) => f.debug_tuple("SetDefaultModel").field(model).finish(),
            Self::AddCustomModel(request) => f.debug_tuple("AddCustomModel").field(request).finish(),
            Self::RemoveCustomModel(model) => f.debug_tuple("RemoveCustomModel").field(model).finish(),
        }
    }
}

/// What a running request is for, and so which controls it locks.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Task {
    Load,
    Key(ImageGenerationProviderId, KeyChange),
    Fetch(ImageGenerationProviderId),
    Model(String),
    Remove(String),
    Bulk(String),
    Default,
    /// Adding the named model.
    Add(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum KeyChange {
    Save,
    Remove,
}

/// A task's lock: two tasks with the same lock never overlap.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Lock {
    Key(ImageGenerationProviderId),
    Fetch(ImageGenerationProviderId),
    Model(String),
    Remove(String),
    Bulk,
    Default,
    Add,
}

impl Task {
    fn lock(&self) -> Option<Lock> {
        Some(match self {
            Self::Load => return None,
            Self::Key(provider, _) => Lock::Key(*provider),
            Self::Fetch(provider) => Lock::Fetch(*provider),
            Self::Model(key) => Lock::Model(key.clone()),
            Self::Remove(key) => Lock::Remove(key.clone()),
            Self::Bulk(_) => Lock::Bulk,
            Self::Default => Lock::Default,
            Self::Add(_) => Lock::Add,
        })
    }
}

/// An inline result line.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Notice {
    error: bool,
    message: String,
}

/// The page's open `Select` or menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenMenu {
    DefaultModel,
    Bulk,
    AddProvider,
    AddReference,
}

/// The Add model by ID form.
#[derive(Clone, Debug, PartialEq)]
struct AddModelUi {
    dialog: DialogState,
    provider: ImageGenerationProviderId,
    id: TextEdit,
    id_focused: bool,
    name: TextEdit,
    name_focused: bool,
    endpoint: TextEdit,
    endpoint_focused: bool,
    takes_references: bool,
    reference_field: String,
    /// A refusal, and the ID it refused: editing the ID clears it.
    error: Option<(String, String)>,
}

impl AddModelUi {
    fn shown_error(&self) -> Option<&str> {
        self.error.as_ref().filter(|(id, _)| *id == self.id.text).map(|(_, message)| message.as_str())
    }
}

impl Default for AddModelUi {
    fn default() -> Self {
        Self {
            dialog: DialogState::new(),
            provider: ImageGenerationProviderId::Openrouter,
            id: TextEdit::new(""),
            id_focused: false,
            name: TextEdit::new(""),
            name_focused: false,
            endpoint: TextEdit::new(""),
            endpoint_focused: false,
            takes_references: false,
            reference_field: NO_REFERENCE_FIELD.to_owned(),
            error: None,
        }
    }
}

/// The page's local state.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageGenerationSettingsUi {
    state: Option<ImageGenerationState>,
    load_error: bool,
    /// The page is mounted: its first read was asked for.
    mounted: bool,
    last_id: u64,
    running: BTreeMap<u64, Task>,
    /// Actions ran at the same time, so a fresh read settles them once they end.
    overlapped: bool,
    key_notices: BTreeMap<ImageGenerationProviderId, Notice>,
    fetch_notices: BTreeMap<ImageGenerationProviderId, Notice>,
    setup: DialogState,
    setup_provider: ImageGenerationProviderId,
    replacing: bool,
    key_draft: TextEdit,
    key_focused: bool,
    confirm_remove: DialogState,
    add: AddModelUi,
    hint_open: bool,
    open_menu: Option<OpenMenu>,
    highlight: Option<usize>,
    query: TextEdit,
    query_focused: bool,
    filter: Option<ImageGenerationProviderId>,
    show_off: bool,
    /// Rows drawn, for the listing it was grown in: another listing starts at the first page.
    limit: (Listing, usize),
    /// What the last bulk action did to the listing it ran on.
    bulk_message: Option<(Listing, String)>,
}

/// What the list shows: its search terms, provider and whether fetched models that are off show.
type Listing = (Vec<String>, Option<ImageGenerationProviderId>, bool);

impl Default for ImageGenerationSettingsUi {
    fn default() -> Self {
        Self {
            state: None,
            load_error: false,
            mounted: false,
            last_id: 0,
            running: BTreeMap::new(),
            overlapped: false,
            key_notices: BTreeMap::new(),
            fetch_notices: BTreeMap::new(),
            setup: DialogState::new(),
            setup_provider: ImageGenerationProviderId::Openrouter,
            replacing: false,
            key_draft: TextEdit::default().secure(),
            key_focused: false,
            confirm_remove: DialogState::new(),
            add: AddModelUi::default(),
            hint_open: false,
            open_menu: None,
            highlight: None,
            query: TextEdit::new(""),
            query_focused: false,
            filter: None,
            show_off: false,
            limit: (Listing::default(), MODEL_ROW_PAGE),
            bulk_message: None,
        }
    }
}

impl ImageGenerationSettingsUi {
    fn locks(&self) -> BTreeSet<Lock> {
        self.running.values().filter_map(Task::lock).collect()
    }

    fn locked(&self, lock: &Lock) -> bool {
        self.running.values().any(|task| task.lock().as_ref() == Some(lock))
    }

    fn terms(&self) -> Vec<String> {
        self.query.text.to_lowercase().split_whitespace().map(str::to_owned).collect()
    }

    /// The models the list covers, including ones past the current page, and how many fetched
    /// models stay out of it because they are off.
    fn listed_models(&self) -> (Vec<&ImageGenerationModelView>, usize) {
        let terms = self.terms();
        let reveal_off = self.show_off || !terms.is_empty();
        let hidden = |m: &ImageGenerationModelView| m.origin == ImageModelOrigin::Fetched && !m.enabled;
        let in_filter: Vec<&ImageGenerationModelView> = self
            .state
            .iter()
            .flat_map(|state| &state.models)
            .filter(|model| self.filter.is_none_or(|provider| model.provider == provider))
            .collect();
        let hidden_count = if reveal_off { 0 } else { in_filter.iter().filter(|m| hidden(m)).count() };
        let listed = in_filter.into_iter().filter(|m| (reveal_off || !hidden(m)) && matches_query(m, &terms)).collect();
        (listed, hidden_count)
    }

    fn connected(&self) -> BTreeSet<ImageGenerationProviderId> {
        self.state.iter().flat_map(|s| &s.providers).filter(|p| p.key.connected).map(|p| p.id).collect()
    }

    fn listing(&self) -> Listing {
        (self.terms(), self.filter, self.show_off)
    }

    /// How many rows the current listing draws.
    fn row_limit(&self) -> usize {
        if self.limit.0 == self.listing() { self.limit.1 } else { MODEL_ROW_PAGE }
    }
}

fn ui(host: &dyn SettingsHost) -> &ImageGenerationSettingsUi {
    &host.settings_ui().image_generation
}

fn ui_mut(host: &mut dyn SettingsHost) -> &mut ImageGenerationSettingsUi {
    &mut host.settings_ui_mut().image_generation
}

// ---- Requests ----

/// Sends `request` unless its own controls are already busy.
fn run(host: &mut dyn SettingsHost, task: Task, request: ImageGenerationRequest) -> bool {
    let page = ui_mut(host);
    if let Some(lock) = task.lock() {
        let locks = page.locks();
        if locks.contains(&lock) {
            return false;
        }
        page.overlapped |= !locks.is_empty();
    }
    page.last_id += 1;
    let id = page.last_id;
    page.running.insert(id, task);
    host.image_generation_request(id, request);
    true
}

fn load(host: &mut dyn SettingsHost) {
    run(host, Task::Load, ImageGenerationRequest::State);
}

/// The page appeared: its first read. Does nothing while it stays open, so a host may call it
/// on every frame that shows the page.
pub fn mount(host: &mut dyn SettingsHost) -> bool {
    if ui(host).mounted {
        return false;
    }
    ui_mut(host).mounted = true;
    load(host);
    true
}

/// The page left: its dialogs close and a typed key is dropped. A running request still lands.
pub fn leave(host: &mut dyn SettingsHost) {
    let settings = host.settings_ui_mut();
    let page = &mut settings.image_generation;
    page.setup.close(&mut settings.layers);
    page.confirm_remove.close(&mut settings.layers);
    page.add.dialog.close(&mut settings.layers);
    *page = ImageGenerationSettingsUi {
        last_id: page.last_id,
        running: std::mem::take(&mut page.running),
        overlapped: page.overlapped,
        ..ImageGenerationSettingsUi::default()
    };
}

fn counted(count: usize) -> String {
    format!("{count} {}", if count == 1 { "model" } else { "models" })
}

/// The host's answer to request `id`. `Err` is a call that failed outright; a refusal the
/// person can act on is an [`ImageGenerationActionResult::Err`].
pub fn deliver(host: &mut dyn SettingsHost, id: u64, result: Result<ImageGenerationActionResult, String>, tx: &mut Tx) {
    let Some(task) = ui_mut(host).running.remove(&id) else { return };
    if task == Task::Load {
        let page = ui_mut(host);
        match result {
            Ok(ImageGenerationActionResult::Ok { state }) => {
                page.state = Some(state);
                page.load_error = false;
            }
            _ => page.load_error = true,
        }
        return;
    }
    let outcome = match result {
        Ok(ImageGenerationActionResult::Ok { state }) => {
            ui_mut(host).state = Some(state);
            Ok(())
        }
        Ok(ImageGenerationActionResult::Err { message, .. }) => Err(message),
        Err(message) => {
            load(host);
            Err(if message.is_empty() { SAVE_FAILED.to_owned() } else { message })
        }
    };
    settle(host, task, outcome, tx);
    // Overlapping actions can end out of order, so the last state to arrive may be older than
    // another; settle on a fresh read once idle.
    let page = ui_mut(host);
    if page.overlapped && page.locks().is_empty() {
        page.overlapped = false;
        load(host);
    }
}

fn settle(host: &mut dyn SettingsHost, task: Task, outcome: Result<(), String>, tx: &mut Tx) {
    let error = |message: String| Notice { error: true, message };
    match (task, outcome) {
        (Task::Key(provider, change), Ok(())) => {
            let page = ui_mut(host);
            let shown = page.setup.open && page.setup_provider == provider;
            if shown {
                page.key_draft = TextEdit::default().secure();
                page.replacing = false;
                // The focused control is replaced by the key's new state.
                tx.focus(if change == KeyChange::Save { KEY_REPLACE_KEY } else { KEY_INPUT_KEY }, false);
            }
            let done = if change == KeyChange::Save { "saved" } else { "removed" };
            host.toast_success(&format!("{} image key {done}.", provider.display_name()), None);
        }
        (Task::Key(provider, _), Err(message)) => {
            ui_mut(host).key_notices.insert(provider, error(message));
        }
        (Task::Fetch(provider), Ok(())) => {
            let page = ui_mut(host);
            let entry = page.state.iter().flat_map(|s| &s.providers).find(|p| p.id == provider);
            let count = entry.map_or(0, |p| p.fetched_count);
            let message = format!("Fetched {}. New ones start off.", counted(count));
            page.fetch_notices.insert(provider, Notice { error: false, message });
        }
        (Task::Fetch(provider), Err(message)) => {
            ui_mut(host).fetch_notices.insert(provider, error(message));
        }
        (Task::Bulk(done), Ok(())) => {
            let page = ui_mut(host);
            page.bulk_message = Some((page.listing(), done));
        }
        (Task::Add(name), Ok(())) => {
            host.toast_success(&format!("Added {name}."), None);
            close_add(host, tx);
        }
        (Task::Add(_), Err(message)) => {
            let add = &mut ui_mut(host).add;
            if add.dialog.open {
                add.error = Some((add.id.text.clone(), message));
                tx.focus(ADD_ID_KEY, false);
            }
        }
        (Task::Model(_) | Task::Remove(_) | Task::Default | Task::Bulk(_), Err(message)) => {
            host.toast_error(&message, None);
        }
        (Task::Load | Task::Model(_) | Task::Remove(_) | Task::Default, _) => {}
    }
}

// ---- Keys ----

fn open_setup(host: &mut dyn SettingsHost, provider: ImageGenerationProviderId) {
    let settings = host.settings_ui_mut();
    let page = &mut settings.image_generation;
    page.setup_provider = provider;
    page.replacing = false;
    page.key_draft = TextEdit::default().secure();
    page.setup.open(&mut settings.layers, Some(&setup_key(provider)));
}

fn close_setup(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    let page = &mut settings.image_generation;
    page.setup.close(&mut settings.layers);
    page.key_draft = TextEdit::default().secure();
    tx.return_focus(setup_key(page.setup_provider), tx.focus_visible());
}

fn save_key(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let page = ui_mut(host);
    let provider = page.setup_provider;
    let key = js::trim(&page.key_draft.text).to_owned();
    if key.is_empty() || page.locked(&Lock::Key(provider)) {
        return;
    }
    page.key_notices.remove(&provider);
    run(host, Task::Key(provider, KeyChange::Save), ImageGenerationRequest::SetKey { provider, key });
}

fn ask_remove_key(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.image_generation.confirm_remove.open(&mut settings.layers, Some(KEY_REMOVE_KEY));
}

fn cancel_remove_key(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.image_generation.confirm_remove.close(&mut settings.layers);
    tx.return_focus(KEY_REMOVE_KEY, tx.focus_visible());
}

fn confirm_remove_key(host: &mut dyn SettingsHost, tx: &mut Tx) {
    cancel_remove_key(host, tx);
    let page = ui_mut(host);
    let provider = page.setup_provider;
    page.key_notices.remove(&provider);
    run(host, Task::Key(provider, KeyChange::Remove), ImageGenerationRequest::RemoveKey(provider));
}

fn fetch_models(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let page = ui_mut(host);
    let provider = page.setup_provider;
    if page.locked(&Lock::Fetch(provider)) {
        return;
    }
    page.fetch_notices.remove(&provider);
    run(host, Task::Fetch(provider), ImageGenerationRequest::FetchModels(provider));
}

// ---- Models ----

fn matches_query(model: &ImageGenerationModelView, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let maker = model.maker.as_deref().unwrap_or_default();
    let haystack = format!("{} {} {maker} {}", model.name, model.id, model.provider.display_name()).to_lowercase();
    terms.iter().all(|term| haystack.contains(term.as_str()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BulkAction {
    On,
    Off,
    Keyed,
}

const BULK_ACTIONS: [(BulkAction, &str, &str); 3] = [
    (BulkAction::On, "on", "Turn on all listed"),
    (BulkAction::Off, "off", "Turn off all listed"),
    (BulkAction::Keyed, "keyed", "Only providers with a key"),
];

/// The choices a bulk action would change among `models`; unchanged models are left out.
fn bulk_changes(
    action: BulkAction,
    models: &[&ImageGenerationModelView],
    connected: &BTreeSet<ImageGenerationProviderId>,
) -> Vec<ImageGenerationSetModelEnabledRequest> {
    models
        .iter()
        .filter_map(|model| {
            let enabled = match action {
                BulkAction::On => true,
                BulkAction::Off => false,
                BulkAction::Keyed => connected.contains(&model.provider),
            };
            (model.enabled != enabled).then(|| ImageGenerationSetModelEnabledRequest {
                provider: model.provider,
                id: model.id.clone(),
                enabled,
            })
        })
        .collect()
}

fn bulk_result(changes: &[ImageGenerationSetModelEnabledRequest]) -> String {
    let on = changes.iter().filter(|change| change.enabled).count();
    match (on, changes.len() - on) {
        (0, off) => format!("Turned off {}.", counted(off)),
        (on, 0) => format!("Turned on {}.", counted(on)),
        (on, off) => format!("Turned on {} and turned off {}.", counted(on), counted(off)),
    }
}

fn run_bulk(host: &mut dyn SettingsHost, id: &str) {
    let Some((action, ..)) = BULK_ACTIONS.into_iter().find(|(_, value, _)| *value == id) else { return };
    let page = ui_mut(host);
    let changes = bulk_changes(action, &page.listed_models().0, &page.connected());
    if changes.is_empty() {
        return;
    }
    page.bulk_message = None;
    run(host, Task::Bulk(bulk_result(&changes)), ImageGenerationRequest::SetModelsEnabled(changes));
}

// ---- Add model by ID ----

fn open_add(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    let page = &mut settings.image_generation;
    // A second visit starts from an empty form.
    page.add = AddModelUi::default();
    page.add.dialog.open(&mut settings.layers, Some(ADD_MODEL_KEY));
}

fn close_add(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    let page = &mut settings.image_generation;
    if !page.add.dialog.open {
        return;
    }
    page.add.dialog.close(&mut settings.layers);
    page.open_menu = None;
    tx.return_focus(ADD_MODEL_KEY, tx.focus_visible());
}

fn change_add_provider(host: &mut dyn SettingsHost, provider: ImageGenerationProviderId) {
    let add = &mut ui_mut(host).add;
    if add.provider == provider {
        return;
    }
    add.provider = provider;
    add.takes_references = false;
    add.reference_field = NO_REFERENCE_FIELD.to_owned();
    add.endpoint = TextEdit::new("");
    add.error = None;
}

/// Whether the form offers the input that carries reference images: fal asks only once there is
/// an edit endpoint to send them to.
fn reference_field_applies(add: &AddModelUi) -> bool {
    match add.provider {
        ImageGenerationProviderId::Openrouter => false,
        ImageGenerationProviderId::Replicate => true,
        ImageGenerationProviderId::Fal => !js::trim(&add.endpoint.text).is_empty(),
    }
}

fn add_model(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let page = ui_mut(host);
    if page.locked(&Lock::Add) {
        return;
    }
    let add = &mut page.add;
    let filled = |edit: &TextEdit| Some(js::trim(&edit.text).to_owned()).filter(|value| !value.is_empty());
    let Some(id) = filled(&add.id) else { return };
    add.error = None;
    let mut request = ImageGenerationAddCustomModelRequest::new(add.provider, id);
    request.name = filled(&add.name);
    if add.provider == ImageGenerationProviderId::Openrouter && add.takes_references {
        request.accepts_reference_images = Some(true);
    }
    if add.provider == ImageGenerationProviderId::Fal {
        request.edit_endpoint = filled(&add.endpoint);
    }
    if reference_field_applies(add) && add.reference_field != NO_REFERENCE_FIELD {
        request.reference_field = Some(add.reference_field.clone());
    }
    let name = request.name.clone().unwrap_or_else(|| request.id.clone());
    run(host, Task::Add(name), ImageGenerationRequest::AddCustomModel(request));
}

// ---- View ----

/// Makers whose chat-provider mark image models reuse (`IMAGE_LOGO_URLS`).
const SHARED_MARKS: [&str; 7] = ["deepseek", "google", "minimax", "nvidia", "openai", "openrouter", "xai"];

fn mark(slug: &str) -> Option<&'static Logo> {
    image_model_logo(slug).or_else(|| provider_logo(slug).filter(|_| SHARED_MARKS.contains(&slug)))
}

/// `ImageModelLogo`'s mark; a stated maker wins over a guess from the id.
fn model_mark(model: &ImageGenerationModelView) -> Option<&'static Logo> {
    let inferred = || infer_image_model_maker(model.provider.as_str(), &model.id);
    mark(model.maker.as_deref().or_else(inferred)?)
}

/// A mark on its tile, or `label`'s initial without one (`MarkInitial`).
fn mark_tile(logo: Option<&'static Logo>, label: &str, (tile, size): (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let glyph = match logo {
        Some(logo) => icon(&logo.icon, size).color(p.text2),
        None => text(label.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
            .font(t.mini)
            .color(p.text2),
    };
    el().size(tile, tile)
        .items_center()
        .justify_center()
        .radius(RADII.control)
        .fill(p.control)
        .child(glyph)
        .a11y_hidden()
}

/// `formatRelativeTime` of a past time.
fn time_ago(at: i64, now: i64) -> String {
    let elapsed = (now - at).max(0) as f64;
    let (count, unit) = if elapsed < 90_000.0 {
        (elapsed / 1_000.0, "second")
    } else if elapsed < 90.0 * 60_000.0 {
        (elapsed / 60_000.0, "minute")
    } else if elapsed < 36.0 * 3_600_000.0 {
        (elapsed / 3_600_000.0, "hour")
    } else {
        (elapsed / 86_400_000.0, "day")
    };
    match (count.round() as i64, unit) {
        (0, _) => "now".to_owned(),
        (1, "day") => "yesterday".to_owned(),
        (1, unit) => format!("1 {unit} ago"),
        (count, unit) => format!("{count} {unit}s ago"),
    }
}

/// A button on this page: small, in the page's motion.
fn small<H: 'static>(key: impl Into<String>, label: &str, variant: Variant, look: &Look) -> Button<H> {
    Button::new(key, label).size(Size::Small).variant(variant).reduced(look.m.reduced)
}

fn note(copy: impl Into<String>, ink: rune::Color, look: &Look) -> El {
    text(copy.into()).font(look.t.small).color(ink).wrap()
}

fn notice_line(notice: Option<&Notice>, look: &Look) -> Option<El> {
    let notice = notice?;
    let (ink, role) = if notice.error { (look.p.status(Tone::Red).ink, "alert") } else { (look.p.text2, "status") };
    Some(note(notice.message.clone(), ink, look).role(role).label(notice.message.clone()))
}

fn provider_subtitle(state: &ImageGenerationState, provider: &ImageGenerationProviderView, now: i64) -> String {
    let models = state.models.iter().filter(|model| model.provider == provider.id);
    let (total, on) = models.fold((0, 0), |(total, on), model| (total + 1, on + usize::from(model.enabled)));
    let counts = format!("{} · {on} on", counted(total));
    match provider.fetched_at {
        Some(at) => format!("{counts} · fetched {}", time_ago(at, now)),
        None => counts,
    }
}

/// `ProviderSetupRow`.
fn provider_row<H: SettingsHost + 'static>(
    state: &ImageGenerationState,
    provider: &ImageGenerationProviderView,
    now: i64,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let (action, status) = match (provider.key.connected, provider.key.source) {
        (false, _) => ("Set up", "Not connected"),
        (true, Some(ImageKeySource::Env)) => ("Manage", "Connected via environment"),
        (true, _) => ("Manage", "Connected"),
    };
    let badge = if provider.key.connected {
        badge_icon(status, Some(&lucide::CHECK), BadgeColor::Green, false, p, t)
    } else {
        badge(status, BadgeColor::Gray, false, p, t)
    };
    let id = provider.id;
    row()
        .key(format!("image-generation-provider-{}", id.as_str()))
        .w_full()
        .items_center()
        .gap(12.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .child(mark_tile(mark(id.as_str()), &provider.name, (32.0, 18.0), look))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .min_w(0.0)
                        .items_center()
                        .gap(8.0)
                        .child(text(provider.name.clone()).font(t.strong).color(p.text).truncate().min_w(0.0))
                        .child(badge),
                )
                .child(text(provider_subtitle(state, provider, now)).font(t.small).color(p.text3).truncate().mt(2.0)),
        )
        .child(
            small(setup_key(id), action, Variant::Filled, look)
                .aria_label(format!("{action} {}", provider.name))
                .on_press(move |h: &mut H, _| open_setup(h, id))
                .build(p, t),
        )
}

/// A `Select` (or the bulk menu) open under its trigger.
fn open_menu<H: SettingsHost + 'static>(
    host: &H,
    which: OpenMenu,
    trigger: &'static str,
    entries: &[MenuEntry],
    select: impl Fn(&mut H, &str) + 'static,
    look: &Look,
) -> Option<El> {
    let page = ui(host);
    if page.open_menu != Some(which) {
        return None;
    }
    Some(menu(
        &format!("{trigger}-menu"),
        trigger,
        entries,
        page.highlight,
        MenuHandlers {
            select: Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                let page = ui_mut(h);
                page.open_menu = None;
                page.highlight = None;
                tx.return_focus(trigger, tx.focus_visible());
                select(h, id);
            }),
            highlight: Rc::new(|h: &mut H, row| ui_mut(h).highlight = row),
            dismiss: Box::new(|h: &mut H, _: &mut Tx| ui_mut(h).open_menu = None),
        },
        &look.m,
        &look.p,
        &look.t,
    ))
}

fn toggle_menu(host: &mut dyn SettingsHost, which: OpenMenu) {
    let page = ui_mut(host);
    page.open_menu = (page.open_menu != Some(which)).then_some(which);
    page.highlight = None;
}

fn default_model_group<H: SettingsHost + 'static>(host: &H, state: &ImageGenerationState, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let connected = ui(host).connected();
    let available = |model: &ImageGenerationModelView| model.enabled && connected.contains(&model.provider);
    let current = state.default_model.as_ref();
    let model = current.and_then(|r| state.models.iter().find(|m| m.provider == r.provider && m.id == r.id));
    let unavailable = current.is_some() && !model.is_some_and(available);
    let value = current.map_or_else(|| AUTOMATIC.to_owned(), |r| model_key(r.provider, &r.id));
    let shown = match (current, model) {
        (_, Some(model)) => format!("{} · {}", model.name, model.provider.display_name()),
        (Some(current), None) => format!("{} (unavailable)", current.id),
        (None, None) => "Automatic".to_owned(),
    };
    let mut entries =
        vec![MenuEntry::Option { item: MenuItem::new(AUTOMATIC, "Automatic"), checked: current.is_none() }];
    if let Some(current) = current.filter(|_| unavailable) {
        let name = model.map_or(current.id.as_str(), |m| m.name.as_str());
        let item = MenuItem::new(&value, &format!("{name} (unavailable)")).disabled(true);
        entries.push(MenuEntry::Option { item, checked: true });
    }
    for model in state.models.iter().filter(|m| available(m)) {
        let key = model_key(model.provider, &model.id);
        let checked = key == value;
        let mut item = MenuItem::new(&key, &model.name).detail(model.provider.display_name());
        if let Some(logo) = model_mark(model) {
            item = item.icon(&logo.icon);
        }
        entries.push(MenuEntry::Option { item, checked });
    }
    let trigger = select_trigger(
        DEFAULT_MODEL_KEY,
        "Default image model",
        &shown,
        ui(host).open_menu == Some(OpenMenu::DefaultModel),
        (SelectSize::Small, ui(host).locked(&Lock::Default)),
        |h: &mut H| toggle_menu(h, OpenMenu::DefaultModel),
        p,
        t,
    );
    let picked = value.clone();
    let choose = move |h: &mut H, id: &str| {
        if id != picked {
            let model = if id == AUTOMATIC { None } else { parse_model_key(id) };
            run(h, Task::Default, ImageGenerationRequest::SetDefaultModel(model));
        }
    };
    let control = row().w_full().min_w(0.0).child(trigger.w_full().min_w(0.0)).children(open_menu(
        host,
        OpenMenu::DefaultModel,
        DEFAULT_MODEL_KEY,
        &entries,
        choose,
        look,
    ));
    let description = if unavailable {
        "This model is off or its provider has no key, so Aiden picks automatically for now."
    } else {
        "Chats use it unless you ask for another model, and new Generate Image steps in Create Images start with it. Automatic picks the first available one."
    };
    let row = field(
        "image-generation-default-field",
        "Default image model",
        Some(description),
        control,
        FieldLayout::Split,
        look,
    );
    settings_group("image-generation-default-group", "Default model", None, vec![row], look)
}

/// A control that is busy: dimmed, unfocusable and unpressable.
fn when_idle(control: El, busy: bool) -> El {
    if busy { control.opacity(aiden_ui::components::DISABLED_OPACITY).focusable(false).disabled(true) } else { control }
}

fn model_row<H: SettingsHost + 'static>(model: &ImageGenerationModelView, busy: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut detail = format!("· {}", model.provider.display_name());
    match model.origin {
        ImageModelOrigin::Curated => {}
        ImageModelOrigin::Fetched => detail.push_str(" · From Fetch latest"),
        ImageModelOrigin::Custom => detail.push_str(" · Added by you"),
    }
    let mono = rune::TextStyle { family: t.code.family, ..t.small };
    let mut facts = row()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .mt(2.0)
        .child(text(model.id.clone()).font(mono).color(p.text2).wrap().min_w(0.0))
        .child(text(detail).font(t.small).color(p.text2));
    if model.accepts_reference_images {
        facts = facts.child(badge("Reference images", BadgeColor::Gray, false, p, t));
    }
    let mut controls = row().items_center().justify_end().gap(4.0);
    if model.origin == ImageModelOrigin::Custom {
        let reference = ImageModelRef { provider: model.provider, id: model.id.clone() };
        controls = controls.child(
            small(remove_key(model), "", Variant::Transparent, look)
                .aria_label(format!("Remove {}", model.name))
                .icon(&lucide::TRASH_2)
                .icon_only()
                .disabled(busy)
                .on_press(move |h: &mut H, _| {
                    let task = Task::Remove(model_key(reference.provider, &reference.id));
                    run(h, task, ImageGenerationRequest::RemoveCustomModel(reference.clone()));
                })
                .build(p, t),
        );
    }
    let change = ImageGenerationSetModelEnabledRequest {
        provider: model.provider,
        id: model.id.clone(),
        enabled: !model.enabled,
    };
    let toggle = switch(
        &switch_key(model),
        &format!("Use {}", model.name),
        model.enabled,
        move |h: &mut H| {
            let task = Task::Model(model_key(change.provider, &change.id));
            run(h, task, ImageGenerationRequest::SetModelEnabled(change.clone()));
        },
        p,
    );
    row()
        .key(format!("image-generation-model-{}", model_key(model.provider, &model.id)))
        .role("listitem")
        .label(model.name.clone())
        .w_full()
        .items_center()
        .min_h(64.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .gap(SETTINGS.row_gap)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .min_w(0.0)
                        .items_center()
                        .gap(8.0)
                        .child(mark_tile(model_mark(model), &model.name, (28.0, 16.0), look))
                        .child(text(model.name.clone()).font(t.strong_plain).color(p.text).truncate().min_w(0.0)),
                )
                .child(facts),
        )
        .child(controls.child(when_idle(toggle, busy)))
}

fn models_group<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = ui(host);
    let (listed, hidden) = page.listed_models();
    let search = ListSearch {
        key: SEARCH_KEY,
        noun: "image models",
        placeholder: Some("Search image models"),
        aria_label: None,
        edit: &page.query,
        access: |h: &mut H| &mut ui_mut(h).query,
        full_width: true,
        clearable: true,
        clear_label: None,
        focus: Focus { focused: page.query_focused, set: |h: &mut H, on| ui_mut(h).query_focused = on },
    }
    .build(p, t);
    // Escape inside the field clears a search before it does anything else.
    let search = col().w_full().child(search).on_key_preview(|h: &mut H, event: &rune::KeyEvent, _: &mut Tx| {
        let clears = event.key == Key::Escape && !ui(h).query.text.is_empty();
        if clears {
            ui_mut(h).query.clear();
        }
        clears
    });
    let mut filters = row().flex_wrap().gap(6.0).role("group").label("Filter models by provider");
    for provider in std::iter::once(None).chain(IMAGE_GENERATION_PROVIDER_IDS.map(Some)) {
        let on = page.filter == provider;
        let label = provider.map_or("All", ImageGenerationProviderId::display_name);
        let button = small(filter_key(provider), label, if on { Variant::Muted } else { Variant::Transparent }, look)
            .pressed(on)
            .tint(if on { p.text } else { p.text2 })
            .on_press(move |h: &mut H, _| ui_mut(h).filter = provider)
            .build(p, t);
        filters = filters.child(if on { button.fill(p.list_selection) } else { button });
    }
    let connected = page.connected();
    let entries: Vec<MenuEntry> = BULK_ACTIONS
        .into_iter()
        .map(|(action, id, label)| {
            let count = bulk_changes(action, &listed, &connected).len();
            MenuEntry::item(MenuItem::new(id, label).detail(count.to_string()).disabled(count == 0))
        })
        .collect();
    let bulk_busy = page.locked(&Lock::Bulk);
    let mut bulk = small(BULK_KEY, "Bulk", Variant::Filled, look)
        .aria_label("Bulk actions for listed models")
        .trailing_icon(&lucide::CHEVRON_DOWN)
        .expanded(page.open_menu == Some(OpenMenu::Bulk))
        .disabled(bulk_busy || listed.is_empty())
        .on_press(|h: &mut H, _| toggle_menu(h, OpenMenu::Bulk));
    if bulk_busy {
        bulk = bulk.icon(&lucide::LOADER_CIRCLE);
    }
    let bulk = row().child(bulk.build(p, t)).children(open_menu(
        host,
        OpenMenu::Bulk,
        BULK_KEY,
        &entries,
        |h: &mut H, id: &str| run_bulk(h, id),
        look,
    ));
    let mut tools = col()
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .child(search)
        .child(row().w_full().flex_wrap().items_center().justify_between().gap(8.0).child(filters).child(bulk));
    if let Some((_, message)) = page.bulk_message.as_ref().filter(|(listing, _)| *listing == page.listing()) {
        tools = tools.child(note(message.clone(), p.text2, look).role("status").label(message.clone()));
    }
    let shown = listed.len().min(page.row_limit());
    let mut list = col().key(LIST_KEY).role("list").label("Image models").w_full();
    for model in &listed[..shown] {
        let key = model_key(model.provider, &model.id);
        let busy = page.locked(&Lock::Model(key.clone())) || page.locked(&Lock::Remove(key));
        list = list.child(model_row::<H>(model, busy, look));
    }
    let mut body = col().w_full().child(tools).child(list);
    if listed.is_empty() {
        let query = js::trim(&page.query.text);
        let copy = if query.is_empty() {
            "No image models here yet.".to_owned()
        } else {
            format!("No image models match “{query}”.")
        };
        body = body.child(note(copy.clone(), p.text2, look).role("status").label(copy).px(16.0).pb(16.0));
    }
    let more = listed.len() > shown;
    if more || hidden > 0 {
        let (copy, label) = if more {
            (format!("Showing {shown} of {}.", listed.len()), "Show more")
        } else {
            let are = if hidden == 1 { "is" } else { "are" };
            (format!("{hidden} more from Fetch latest {are} off. Search to find them."), "Show all")
        };
        body = body.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(16.0)
                .pb(16.0)
                .child(note(copy, p.text2, look))
                .child(
                    small(SHOW_MORE_KEY, label, Variant::Muted, look)
                        .on_press(move |h: &mut H, _| {
                            let page = ui_mut(h);
                            if more {
                                page.limit = (page.listing(), page.row_limit() + MODEL_ROW_PAGE);
                            } else {
                                page.show_off = true;
                            }
                        })
                        .build(p, t),
                ),
        );
    }
    let add = small(ADD_MODEL_KEY, "Add model by ID…", Variant::Muted, look)
        .icon(&lucide::PLUS)
        .on_press(|host: &mut H, tx: &mut Tx| open_add(host, tx))
        .build(p, t);
    settings_group(
        "image-generation-models-group",
        "Models",
        Some(row().grow(1.0).justify_end().child(add)),
        vec![body],
        look,
    )
}

/// Settings → Image Generation.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = ui(host);
    let root = col().key(PAGE_KEY).w_full();
    let Some(state) = &page.state else {
        if !page.load_error {
            return root.child(skeleton("Loading Image Generation settings", look));
        }
        return root.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .mb(28.0)
                .role("alert")
                .child(callout("Image Generation settings could not be loaded.", None, Some(Tone::Red), p, t).grow(1.0))
                .child(
                    small(RETRY_KEY, "Try again", Variant::Muted, look).on_press(|h: &mut H, _| load(h)).build(p, t),
                ),
        );
    };
    let now = host.now_ms();
    let hint = info_hint_trigger(KEYS_HINT_KEY, "separate image keys", page.hint_open, p).on_press(|h: &mut H| {
        let page = ui_mut(h);
        page.hint_open = !page.hint_open;
    });
    let rows = state.providers.iter().map(|provider| provider_row::<H>(state, provider, now, look)).collect();
    let mut root = root
        .child(settings_group("image-generation-providers-group", "Providers", Some(hint), rows, look))
        .child(default_model_group(host, state, look))
        .child(models_group(host, look));
    if page.hint_open {
        root = root.child(info_hint_content(
            "image-generation-keys-hint-tip",
            KEYS_HINT_KEY,
            "Images use their own keys, stored encrypted on this device. Chat keys never make images, and image keys never run chats.",
            &look.m,
            p,
            t,
        ));
    }
    root
}

/// `BotPageSkeleton` with the page's three providers and two fields.
fn skeleton(label: &str, look: &Look) -> El {
    let p = &look.p;
    let bar = |w: f32, h: f32| el().size(w, h).radius(RADII.pill).fill(p.control);
    let mut root = col().role("status").label(label.to_owned()).w_full().gap(16.0);
    for rows in [3, 2] {
        let mut card = col().w_full().radius(RADII.card).fill(p.well).padding(12.0).gap(8.0);
        for _ in 0..rows {
            card = card.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .min_h(40.0)
                    .child(col().grow(1.0).gap(6.0).child(bar(128.0, 12.0)).child(bar(224.0, 10.0)))
                    .child(el().size(96.0, 28.0).radius(RADII.control).fill(p.control)),
            );
        }
        root = root.child(col().w_full().gap(8.0).child(bar(112.0, 14.0)).child(card));
    }
    root
}

/// The page's dialogs, drawn over the whole window.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> Vec<El> {
    let page = ui(host);
    let Some(state) = &page.state else { return Vec::new() };
    let mut open = Vec::new();
    if let Some(provider) = state.providers.iter().find(|p| page.setup.open && p.id == page.setup_provider) {
        open.push(setup_dialog(host, provider, look, viewport));
        if page.confirm_remove.open {
            open.push(remove_dialog(host, provider, look, viewport));
        }
    }
    if page.add.dialog.open {
        open.push(add_dialog(host, look, viewport));
    }
    open
}

fn key_section<H: SettingsHost + 'static>(host: &H, provider: &ImageGenerationProviderView, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = ui(host);
    let name = &provider.name;
    let saving = page.locked(&Lock::Key(provider.id));
    let notice = page.key_notices.get(&provider.id);
    let mut section =
        col().w_full().gap(8.0).child(text("API key").role("heading").level(3).font(t.small_strong).color(p.text));
    if provider.key.source == Some(ImageKeySource::Stored) && !page.replacing {
        let controls = row()
            .items_center()
            .gap(4.0)
            .child(
                small(KEY_REPLACE_KEY, "Replace", Variant::Muted, look)
                    .aria_label(format!("Replace {name} key"))
                    .icon(&lucide::KEY_ROUND)
                    .disabled(saving)
                    .on_press(|h: &mut H, tx| {
                        ui_mut(h).replacing = true;
                        tx.focus(KEY_INPUT_KEY, false);
                    })
                    .build(p, t),
            )
            .child(
                small(KEY_REMOVE_KEY, "Remove", Variant::Transparent, look)
                    .aria_label(format!("Remove {name} key"))
                    .disabled(saving)
                    .on_press(|host: &mut H, tx: &mut Tx| ask_remove_key(host, tx))
                    .build(p, t),
            );
        section = section.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(badge_icon("Key saved", Some(&lucide::CHECK), BadgeColor::Green, false, p, t))
                .child(controls),
        );
        return section.children(notice_line(notice, look));
    }
    if provider.key.source == Some(ImageKeySource::Env) {
        section = section.child(note(
            "Using a key from your environment. A key you save here is used instead.",
            p.text2,
            look,
        ));
    }
    let key = input_submitting(
        KEY_INPUT_KEY,
        &format!("{name} image API key"),
        &page.key_draft,
        |h: &mut H| &mut ui_mut(h).key_draft,
        &format!("Paste a {name} API key"),
        (notice.is_some_and(|notice| notice.error), saving),
        Focus { focused: page.key_focused, set: |h: &mut H, on| ui_mut(h).key_focused = on },
        Some(|host: &mut H, tx: &mut Tx| save_key(host, tx)),
        p,
        t,
    );
    let mut save = Button::new(KEY_SAVE_KEY, "Save key")
        .reduced(look.m.reduced)
        .disabled(saving || js::trim(&page.key_draft.text).is_empty())
        .on_press(|host: &mut H, tx: &mut Tx| save_key(host, tx));
    if saving {
        save = save.icon(&lucide::LOADER_CIRCLE);
    }
    let mut form =
        row().w_full().flex_wrap().items_center().gap(8.0).child(key.grow(1.0).min_w(0.0)).child(save.build(p, t));
    if page.replacing {
        form = form.child(
            Button::new(KEY_CANCEL_KEY, "Cancel")
                .variant(Variant::Transparent)
                .reduced(look.m.reduced)
                .disabled(saving)
                .on_press(|h: &mut H, tx| {
                    let page = ui_mut(h);
                    page.key_draft = TextEdit::default().secure();
                    page.replacing = false;
                    tx.focus(KEY_REPLACE_KEY, tx.focus_visible());
                })
                .build(p, t),
        );
    }
    section.child(form).children(notice_line(notice, look))
}

/// Set up / Manage for one provider: its key and its model list.
fn setup_dialog<H: SettingsHost + 'static>(
    host: &H,
    provider: &ImageGenerationProviderView,
    look: &Look,
    viewport: (f32, f32),
) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = ui(host);
    let name = &provider.name;
    let fetching = page.locked(&Lock::Fetch(provider.id));
    let blocked = provider.fetch_requires_key && !provider.key.connected;
    let fetched = match provider.fetched_at {
        Some(at) => format!("Last fetched {} · {}", time_ago(at, host.now_ms()), counted(provider.fetched_count)),
        None => "Using the built-in list. Fetch latest to see newer models.".to_owned(),
    };
    let mut fetch = small(FETCH_KEY, if fetching { "Fetching…" } else { "Fetch latest models" }, Variant::Filled, look)
        .aria_label(format!("Fetch latest {name} models"))
        .icon(if fetching { &lucide::LOADER_CIRCLE } else { &lucide::REFRESH_CW })
        .disabled(fetching || blocked)
        .on_press(|host: &mut H, tx: &mut Tx| fetch_models(host, tx))
        .build(p, t);
    let mut models =
        col().w_full().gap(8.0).child(text("Model list").role("heading").level(3).font(t.small_strong).color(p.text));
    let hint = format!("Add a {name} key to fetch its model list. {name} requires one for its catalog.");
    if blocked {
        fetch = fetch.described_by(FETCH_HINT_KEY);
    }
    models = models.child(
        row()
            .w_full()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(note(fetched, p.text3, look).min_w(0.0))
            .child(fetch),
    );
    if blocked {
        models = models.child(note(hint, p.text2, look).key(FETCH_HINT_KEY));
    }
    models = models.children(notice_line(page.fetch_notices.get(&provider.id), look));
    let footer = dialog_footer(
        DialogActions {
            key: SETUP_DIALOG_KEY,
            cancel_label: None,
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_setup(host, tx)),
            on_confirm: Box::new(|_: &mut H, _: &mut Tx| {}),
        },
        &page.setup,
        p,
        t,
    );
    let description = format!(
        "Image keys are encrypted on this {} and used only for image generation, never for chat.",
        computer_noun(host)
    );
    dialog(
        DialogFrame {
            key: SETUP_DIALOG_KEY,
            title: name,
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &page.setup,
        col().w_full().gap(20.0).child(key_section(host, provider, look)).child(models),
        Some(footer),
        |host: &mut H, tx: &mut Tx| close_setup(host, tx),
        &look.m,
        p,
        t,
    )
}

fn remove_dialog<H: SettingsHost + 'static>(
    host: &H,
    provider: &ImageGenerationProviderView,
    look: &Look,
    viewport: (f32, f32),
) -> El {
    let (p, t) = (&look.p, &look.t);
    let state = &ui(host).confirm_remove;
    let name = &provider.name;
    let footer = dialog_footer(
        DialogActions {
            key: REMOVE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Remove key"),
            confirm_hidden: false,
            confirm_disabled: ui(host).locked(&Lock::Key(provider.id)),
            confirm_destructive: true,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| cancel_remove_key(host, tx)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| confirm_remove_key(host, tx)),
        },
        state,
        p,
        t,
    );
    let description = format!(
        "Aiden deletes the encrypted key from this {}. Image generation through {name} stops until you add a key again. Your chat providers aren’t affected.",
        computer_noun(host)
    );
    alert_dialog(
        AlertFrame {
            key: REMOVE_DIALOG_KEY,
            title: &format!("Remove the {name} image key?"),
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport,
        },
        state,
        None,
        footer,
        |host: &mut H, tx: &mut Tx| cancel_remove_key(host, tx),
        &look.m,
        p,
        t,
    )
}

fn labelled(label: &str, control: El, look: &Look) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(text(label.to_owned()).font(look.t.small).color(look.p.text2))
        .child(control)
}

fn add_dialog<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = ui(host);
    let add = &page.add;
    let busy = page.locked(&Lock::Add);
    let provider = add.provider;
    let entry = |label: &str, value: &str, checked| MenuEntry::Option { item: MenuItem::new(value, label), checked };
    let select = |which: OpenMenu, key: &'static str, label: &str, shown: &str| {
        let open = page.open_menu == Some(which);
        let toggle = move |h: &mut H| toggle_menu(h, which);
        select_trigger(key, label, shown, open, (SelectSize::Default, busy), toggle, p, t).w_full().min_w(0.0)
    };
    let providers: Vec<MenuEntry> =
        IMAGE_GENERATION_PROVIDER_IDS.iter().map(|id| entry(id.display_name(), id.as_str(), *id == provider)).collect();
    let choose_provider = |h: &mut H, id: &str| {
        if let Some(provider) = ImageGenerationProviderId::parse(id) {
            change_add_provider(h, provider);
        }
    };
    let provider_select = row()
        .w_full()
        .child(select(OpenMenu::AddProvider, ADD_PROVIDER_KEY, "Provider for the new model", provider.display_name()))
        .children(open_menu(host, OpenMenu::AddProvider, ADD_PROVIDER_KEY, &providers, choose_provider, look));
    let example = match provider {
        ImageGenerationProviderId::Openrouter => "vendor/model",
        ImageGenerationProviderId::Replicate => "owner/model",
        ImageGenerationProviderId::Fal => "fal-ai/endpoint",
    };
    let id = input_submitting(
        ADD_ID_KEY,
        "Model ID",
        &add.id,
        |h: &mut H| &mut ui_mut(h).add.id,
        example,
        (add.shown_error().is_some(), busy),
        Focus { focused: add.id_focused, set: |h: &mut H, on| ui_mut(h).add.id_focused = on },
        Some(|host: &mut H, tx: &mut Tx| add_model(host, tx)),
        p,
        t,
    );
    let name = input_submitting(
        ADD_NAME_KEY,
        "Name (optional)",
        &add.name,
        |h: &mut H| &mut ui_mut(h).add.name,
        "",
        (false, busy),
        Focus { focused: add.name_focused, set: |h: &mut H, on| ui_mut(h).add.name_focused = on },
        Some(|host: &mut H, tx: &mut Tx| add_model(host, tx)),
        p,
        t,
    );
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(labelled("Provider", provider_select, look))
        .child(labelled("Model ID", id.w_full(), look))
        .child(labelled("Name (optional)", name.w_full(), look));
    if provider == ImageGenerationProviderId::Fal {
        let endpoint = input_submitting(
            ADD_ENDPOINT_KEY,
            "Edit endpoint (optional)",
            &add.endpoint,
            |h: &mut H| &mut ui_mut(h).add.endpoint,
            "fal-ai/endpoint/edit",
            (false, busy),
            Focus { focused: add.endpoint_focused, set: |h: &mut H, on| ui_mut(h).add.endpoint_focused = on },
            Some(|host: &mut H, tx: &mut Tx| add_model(host, tx)),
            p,
            t,
        );
        body = body.child(labelled("Edit endpoint (optional)", endpoint.w_full(), look));
    }
    if reference_field_applies(add) {
        let fal = provider == ImageGenerationProviderId::Fal;
        let none = if fal { "Default (image_urls)" } else { "None" };
        let fields: Vec<&str> = if fal {
            [FalReferenceField::ImageUrls, FalReferenceField::ImageUrl].map(FalReferenceField::as_str).to_vec()
        } else {
            REPLICATE_REFERENCE_FIELDS.iter().map(|field| field.as_str()).collect()
        };
        let value = add.reference_field.as_str();
        let entries: Vec<MenuEntry> = std::iter::once(entry(none, NO_REFERENCE_FIELD, value == NO_REFERENCE_FIELD))
            .chain(fields.into_iter().map(|field| entry(field, field, field == value)))
            .collect();
        let shown = if value == NO_REFERENCE_FIELD { none } else { value };
        let choose = |h: &mut H, id: &str| ui_mut(h).add.reference_field = id.to_owned();
        let control = row()
            .w_full()
            .child(select(OpenMenu::AddReference, ADD_REFERENCE_KEY, "Reference image input", shown))
            .children(open_menu(host, OpenMenu::AddReference, ADD_REFERENCE_KEY, &entries, choose, look));
        body = body.child(labelled("Reference image input (optional)", control, look));
    }
    if provider == ImageGenerationProviderId::Openrouter {
        let toggle = switch(
            ADD_TAKES_REFERENCES_KEY,
            "Takes reference images",
            add.takes_references,
            |h: &mut H| {
                let add = &mut ui_mut(h).add;
                add.takes_references = !add.takes_references;
            },
            p,
        );
        body = body.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(note("Takes reference images", p.text2, look))
                .child(when_idle(toggle, busy)),
        );
    }
    if let Some(error) = add.shown_error() {
        body = body.child(note(error, p.status(Tone::Red).ink, look).role("alert").label(error.to_owned()));
    }
    let mut state = add.dialog.clone();
    state.busy = busy;
    let footer = dialog_footer(
        DialogActions {
            key: ADD_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Add model"),
            confirm_hidden: false,
            confirm_disabled: js::trim(&add.id.text).is_empty(),
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_add(host, tx)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| add_model(host, tx)),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: ADD_DIALOG_KEY,
            title: "Add model by ID",
            description: Some(
                "Add a model the lists don’t include yet. Aiden checks the ID format here; the provider checks the rest when you generate.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |host: &mut H, tx: &mut Tx| close_add(host, tx),
        &look.m,
        p,
        t,
    )
}
