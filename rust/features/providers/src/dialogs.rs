//! The page's dialogs: `ProviderKeyDialog`, `LocalProviderDialog`, Pi's built-in setup
//! (`BuiltinProviderEditor`'s API-key and sign-in paths), the custom endpoint `ProviderEditor`
//! and the remove confirmation, with the reply routing for each.

use aiden_provider_prefs::model_display::resolve_model_display;
use aiden_provider_prefs::types::{ModelInfo, Provider};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, alert_dialog, dialog, dialog_footer,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set, settings_disclosure};
use aiden_ui::components::text::callout;
use aiden_ui::dialog_enter::{DialogEnterTarget, should_submit_dialog_on_enter};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, row, text};

use crate::Look;
use crate::host::{
    BuiltinSetupUi, DiscoveredConnection, EditorUi, KeyDialogUi, LocalDialogUi, ProvidersHost, ProvidersLoad,
    ProvidersReply, ProvidersRequest, RemoveUi, RequestId, Runtime,
};

/// Element keys.
pub const KEY_DIALOG: &str = "provider-key-dialog";
pub const KEY_INPUT: &str = "provider-key-input";
pub const LOCAL_DIALOG: &str = "local-provider-dialog";
pub const BUILTIN_DIALOG: &str = "builtin-provider-dialog";
pub const BUILTIN_KEY_INPUT: &str = "builtin-provider-key";
const BUILTIN_MANUAL_CODE_INPUT: &str = "builtin-provider-manual-code";
const BUILTIN_OPEN_AUTH_URL: &str = "builtin-provider-open-auth-url";
pub const EDITOR_DIALOG: &str = "provider-editor";
pub const EDITOR_NAME: &str = "provider-editor-name";
pub const EDITOR_URL: &str = "provider-editor-url";
pub const EDITOR_KEY: &str = "provider-editor-key";
pub const EDITOR_AUTH: &str = "provider-editor-auth";
pub const REMOVE_DIALOG: &str = "provider-remove-dialog";
const KEY_DESCRIPTION: &str = "Your provider bills API usage. Aiden checks the key without sending a chat message and stores accepted keys encrypted on this device.";

fn open_state(opener: Option<String>) -> DialogState {
    let mut s = DialogState::new();
    s.open = true;
    s.opener = opener;
    s
}

fn provider_list<H: ProvidersHost>(s: &H) -> Vec<Provider> {
    match s.provider_list() {
        ProvidersLoad::Ready(l) => l.to_vec(),
        _ => Vec::new(),
    }
}

/// `savedConnection`: refetch, close the chooser and say so.
fn saved_connection<H: ProvidersHost>(s: &mut H, provider: &Provider) {
    s.refetch_providers();
    s.providers_ui_mut().chooser_open = false;
    s.toast_success(&format!("{} configured.", provider.label), None);
}

// --- Routing ---------------------------------------------------------------------------------

/// A built-in provider from the chooser (`chooseConnection`'s builtin route).
pub fn choose_builtin<H: ProvidersHost>(s: &mut H, provider: &Provider, method: Option<&str>, tx: &mut Tx) {
    choose_builtin_from(s, provider, method, None, tx);
}

/// [`choose_builtin`] remembering the control that chose this provider for focus return.
pub fn choose_builtin_from<H: ProvidersHost>(
    s: &mut H,
    provider: &Provider,
    method: Option<&str>,
    opener: Option<&str>,
    tx: &mut Tx,
) {
    if method == Some("api_key") && (provider.id == "openai" || provider.id == "anthropic") {
        let focus = s.providers_ui_mut().take_editor_focus(opener);
        s.providers_ui_mut().key_dialog = Some(KeyDialogUi {
            provider_id: provider.id.clone(),
            key: TextEdit::default().secure(),
            dialog: open_state(focus),
            ..KeyDialogUi::default()
        });
        tx.focus(KEY_INPUT, true);
        return;
    }
    if s.providers_ui().chooser_open {
        crate::gemini_access::open_connection_setup(s, provider, method, opener, tx);
    } else {
        // Onboarding shows the same chooser and asks for Google's access itself.
        open_builtin_setup_from(s, provider, method, opener, tx);
    }
}

/// `openBuiltinSetup`: Pi's setup for one built-in provider.
pub fn open_builtin_setup<H: ProvidersHost>(s: &mut H, provider: &Provider, method: Option<&str>, _tx: &mut Tx) {
    open_builtin_setup_from(s, provider, method, None, _tx);
}

/// [`open_builtin_setup`] remembering the control that opened it for focus return.
pub fn open_builtin_setup_from<H: ProvidersHost>(
    s: &mut H,
    provider: &Provider,
    method: Option<&str>,
    opener: Option<&str>,
    _tx: &mut Tx,
) {
    let methods = provider
        .auth_methods
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|m| m.get("type").and_then(|t| t.as_str()).map(str::to_owned)).collect::<Vec<_>>())
        .unwrap_or_default();
    let method = method.map(str::to_owned).or_else(|| methods.first().cloned()).unwrap_or_else(|| "api_key".into());
    let focus = s.providers_ui_mut().take_editor_focus(opener);
    s.providers_ui_mut().builtin = Some(BuiltinSetupUi {
        provider: provider.clone(),
        method,
        started: false,
        advanced_open: false,
        key: TextEdit::default().secure(),
        dialog: open_state(focus),
        ..BuiltinSetupUi::default()
    });
    if aiden_acp::shared::is_acp_harness_provider(&provider.id) {
        let _ = s.request(ProvidersRequest::HarnessStatus { provider_id: provider.id.clone() });
    }
}

/// `LocalProviderDialog` for a runtime. Opening checks nothing.
pub fn open_local<H: ProvidersHost>(s: &mut H, runtime: Runtime, _tx: &mut Tx) {
    let focus = s.providers_ui_mut().take_editor_focus(None);
    s.providers_ui_mut().local_dialog = Some(LocalDialogUi {
        runtime,
        draft: None,
        discover: None,
        save: None,
        error: None,
        advanced_open: false,
        dialog: open_state(focus),
    });
}

/// `addCustom("custom")`: the editor for a new endpoint.
pub fn open_custom_editor<H: ProvidersHost>(s: &mut H, opener: Option<&str>, tx: &mut Tx) {
    open_custom_editor_with(s, opener, false, tx);
}

/// `addCustom("custom")` from onboarding (`requireReady = true`).
pub fn open_custom_editor_requiring_ready<H: ProvidersHost>(s: &mut H, opener: Option<&str>, tx: &mut Tx) {
    open_custom_editor_with(s, opener, true, tx);
}

fn open_custom_editor_with<H: ProvidersHost>(s: &mut H, opener: Option<&str>, require_ready: bool, tx: &mut Tx) {
    let id = format!("custom:connection-{}", radix36(s.now_ms().max(0) as u64));
    let provider = Provider {
        id,
        kind: "openai".into(),
        label: "Custom Provider".into(),
        base_url: "http://localhost:8000/v1".into(),
        needs_key: false,
        deployment: Some("local".into()),
        is_preset: Some(false),
        has_key: false,
        ..Provider::default()
    };
    open_editor(s, provider, opener, tx);
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        e.require_ready = require_ready;
    }
}

fn custom_runtime_editor<H: ProvidersHost>(s: &mut H, runtime: Runtime, tx: &mut Tx) {
    let existing = provider_list(s).into_iter().find(|p| p.id == runtime.provider_id() && p.is_builtin != Some(true));
    let provider = existing.unwrap_or_else(|| {
        let (label, url) = match runtime {
            Runtime::LmStudio => ("LM Studio (local)", "http://localhost:1234/v1"),
            Runtime::Ollama => ("Ollama (local)", "http://localhost:11434/v1"),
        };
        Provider {
            id: runtime.provider_id().into(),
            kind: "openai".into(),
            label: label.into(),
            base_url: url.into(),
            deployment: Some("local".into()),
            is_preset: Some(false),
            ..Provider::default()
        }
    });
    open_editor(s, provider, None, tx);
}

fn radix36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The custom endpoint editor for `provider`; focus returns to `opener` when it closes.
pub fn open_editor<H: ProvidersHost>(s: &mut H, provider: Provider, opener: Option<&str>, tx: &mut Tx) {
    let discovered = DiscoveredConnection {
        base_url: provider.base_url.trim().to_owned(),
        use_key: provider.needs_key,
        api_key: String::new(),
    };
    let kind = if provider.kind.is_empty() { "openai".to_owned() } else { provider.kind.clone() };
    let deployment = provider.deployment.clone().unwrap_or_else(|| "local".to_owned());
    let llama_cpp_classifier_enabled =
        provider.llama_cpp_classifier_enabled == Some(true) && kind == "openai" && deployment == "local";
    let model_metadata = provider.model_metadata.clone().unwrap_or_default();
    let manual_models: Vec<String> = provider
        .models
        .iter()
        .filter(|id| model_metadata.get(*id).is_some_and(|m| m.manually_added == Some(true)))
        .cloned()
        .collect();
    let number_edits = crate::model_options::seed_number_edits(&model_metadata);
    let default_model = provider.default_model.clone().or_else(|| provider.models.first().cloned());
    // `provider-editor-focus.ts`: the opener captured by the path that opened this editor is the
    // one-shot return target; a later open replaces an earlier capture.
    let focus = s.providers_ui_mut().take_editor_focus(opener);
    let ui = EditorUi {
        name: TextEdit::new(provider.label.clone()),
        base_url: TextEdit::new(provider.base_url.clone()),
        api_key: TextEdit::default().secure(),
        use_key: provider.needs_key,
        kind,
        deployment,
        llama_cpp_classifier_enabled,
        default_model,
        manual_models,
        number_edits,
        models: provider.models.clone(),
        model_metadata,
        provider,
        discovered: Some(discovered),
        dialog: open_state(focus.clone()),
        return_focus: focus,
        ..EditorUi::default()
    };
    s.providers_ui_mut().editor = Some(ui);
    tx.focus(EDITOR_NAME, true);
    tx.select_all_text(EDITOR_NAME);
}

/// The remove confirmation for a custom provider.
pub fn open_remove<H: ProvidersHost>(s: &mut H, provider: Provider, tx: &mut Tx) {
    open_remove_at(s, provider, None, tx);
}

/// The remove confirmation for a custom provider; focus returns to `opener` when it closes.
pub fn open_remove_at<H: ProvidersHost>(s: &mut H, provider: Provider, opener: Option<&str>, _tx: &mut Tx) {
    let focus = s.providers_ui_mut().take_editor_focus(opener);
    s.providers_ui_mut().remove =
        Some(RemoveUi { provider, dialog: open_state(focus.clone()), return_focus: focus, ..RemoveUi::default() });
}

/// Closes the confirmation and gives focus back to the control that opened it.
fn close_remove<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    let focus = s.providers_ui_mut().remove.take().and_then(|r| r.return_focus);
    if let Some(key) = focus {
        tx.focus(key, true);
    }
}

// --- Actions ---------------------------------------------------------------------------------

fn validate_key<H: ProvidersHost>(s: &mut H) {
    let Some(d) = s.providers_ui().key_dialog.as_ref() else { return };
    if d.pending.is_some() {
        return;
    }
    let key = d.key.text.trim().to_owned();
    if key.is_empty() {
        return;
    }
    let provider_id = d.provider_id.clone();
    let id = s.request(ProvidersRequest::ValidateKey { provider_id, key });
    if let Some(d) = s.providers_ui_mut().key_dialog.as_mut() {
        d.pending = Some(id);
        d.error = None;
        d.dialog.busy = true;
    }
}

fn check_local<H: ProvidersHost>(s: &mut H) {
    let Some(d) = s.providers_ui().local_dialog.as_ref() else { return };
    if d.discover.is_some() || d.save.is_some() {
        return;
    }
    let draft = crate::local_provider_draft(d.runtime, &provider_list(s));
    let id = s.request(ProvidersRequest::Discover { draft: draft.clone(), api_key: None });
    if let Some(d) = s.providers_ui_mut().local_dialog.as_mut() {
        d.draft = Some(draft);
        d.discover = Some(id);
        d.error = None;
        d.dialog.busy = true;
    }
}

fn save_builtin<H: ProvidersHost>(s: &mut H) {
    let Some(d) = s.providers_ui().builtin.as_ref() else { return };
    let provider_id = d.provider.id.clone();
    if d.method != "api_key" && d.manual_code_prompt.is_some() {
        let pasted = d.manual_code.text.trim().to_owned();
        if pasted.is_empty() {
            return;
        }
        let _ = s.request(ProvidersRequest::RespondBuiltinAuth { provider_id, value: pasted });
        if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
            d.manual_code.text.clear();
            d.auth_status = Some("Continuing native provider setup…".to_owned());
        }
        return;
    }
    if d.pending.is_some() {
        return;
    }
    let request = if d.method == "api_key" {
        let key = d.key.text.trim().to_owned();
        if key.is_empty() {
            return;
        }
        ProvidersRequest::SetBuiltinKey { provider_id, key }
    } else {
        ProvidersRequest::StartBuiltinAuth { provider_id, method: d.method.clone() }
    };
    let id = s.request(request);
    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
        d.pending = Some(id);
        d.error = None;
        d.dialog.busy = true;
    }
}

fn close_builtin<H: ProvidersHost>(s: &mut H) {
    let cancel_provider = s
        .providers_ui()
        .builtin
        .as_ref()
        .filter(|d| d.pending.is_some() && d.method != "api_key")
        .map(|d| d.provider.id.clone());
    s.providers_ui_mut().builtin = None;
    if let Some(provider_id) = cancel_provider {
        let _ = s.request(ProvidersRequest::CancelBuiltinAuth { provider_id });
    }
}

/// Apply a live sign-in event pushed by the host (`BuiltinProviderEditor` `onEvent`/`onPrompt`).
pub fn deliver_builtin_auth_event<H: ProvidersHost>(s: &mut H, event: crate::host::BuiltinAuthUiEvent) {
    let Some(d) = s.providers_ui_mut().builtin.as_mut() else { return };
    match event {
        crate::host::BuiltinAuthUiEvent::Progress { provider_id, message } => {
            if d.provider.id == provider_id {
                d.auth_status = Some(message);
            }
        }
        crate::host::BuiltinAuthUiEvent::AuthUrl { provider_id, url, instructions } => {
            if d.provider.id == provider_id {
                d.auth_url = Some(url);
                d.auth_status = Some(instructions);
            }
        }
        crate::host::BuiltinAuthUiEvent::ManualCodePrompt { provider_id, message, placeholder } => {
            if d.provider.id == provider_id {
                d.manual_code_prompt = Some((message, placeholder));
            }
        }
        crate::host::BuiltinAuthUiEvent::Info { provider_id, message } => {
            if d.provider.id == provider_id {
                d.auth_status = Some(message);
            }
        }
    }
}

fn editor_draft(e: &EditorUi) -> Provider {
    let mut p = e.provider.clone();
    p.kind = if e.kind.is_empty() { p.kind } else { e.kind.clone() };
    p.deployment = Some(if e.deployment.is_empty() { "local".to_owned() } else { e.deployment.clone() });
    p.llama_cpp_classifier_enabled =
        (e.llama_cpp_classifier_enabled && p.kind == "openai" && p.deployment.as_deref() == Some("local"))
            .then_some(true);
    p.label = e.name.text.trim().to_owned();
    p.base_url = e.base_url.text.trim().to_owned();
    p.needs_key = e.use_key;
    p.models = e.models.clone();
    let mut metadata = e.model_metadata.clone();
    crate::model_options::sync_number_edits_into_metadata(e, &mut metadata);
    p.model_metadata = (!metadata.is_empty()).then_some(metadata);
    p.default_model = e
        .default_model
        .clone()
        .filter(|d| p.models.contains(d))
        .or_else(|| p.default_model.filter(|d| p.models.contains(d)))
        .or_else(|| p.models.first().cloned());
    p
}

fn editor_key(e: &EditorUi) -> Option<String> {
    (e.use_key && !e.api_key.text.trim().is_empty()).then(|| e.api_key.text.trim().to_owned())
}

fn discover_models<H: ProvidersHost>(s: &mut H) {
    let Some(e) = s.providers_ui().editor.as_ref() else { return };
    if e.discover.is_some() || e.save.is_some() {
        return;
    }
    let (draft, api_key) = (editor_draft(e), editor_key(e));
    let id = s.request(ProvidersRequest::Discover { draft, api_key });
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        e.discover = Some(id);
        e.notice = None;
        e.dialog.busy = true;
    }
}

fn save_editor<H: ProvidersHost>(s: &mut H) {
    let Some(e) = s.providers_ui().editor.as_ref() else { return };
    if e.discover.is_some() || e.save.is_some() {
        return;
    }
    if e.require_ready && e.models.is_empty() {
        let msg = "Discover models and choose an available default before continuing.";
        if let Some(e) = s.providers_ui_mut().editor.as_mut() {
            e.notice = Some((msg.to_owned(), true));
        }
        return;
    }
    if editor_stale(e) {
        if let Some(e) = s.providers_ui_mut().editor.as_mut() {
            e.stale = true;
            e.notice = Some((STALE_MESSAGE.to_owned(), true));
        }
        s.toast_error(STALE_MESSAGE, None);
        return;
    }
    let (provider, api_key) = (editor_draft(e), editor_key(e));
    let id = s.request(ProvidersRequest::Save { provider, api_key });
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        e.save = Some(id);
        e.dialog.busy = true;
    }
}

/// `markDiscoveryStale`: a connection setting changed, so a saved discovery is out of date.
const STALE_MESSAGE: &str = "Connection settings changed. Discover models again before saving.";

/// Whether the editor's connection no longer matches the one its models were discovered for.
fn editor_differs(e: &EditorUi) -> bool {
    e.discovered
        .as_ref()
        .is_some_and(|d| d.base_url != e.base_url.text.trim() || d.use_key != e.use_key || d.api_key != e.api_key.text)
}

fn editor_stale(e: &EditorUi) -> bool {
    e.stale || editor_differs(e)
}

pub(crate) fn editor_stale_public(e: &EditorUi) -> bool {
    editor_stale(e)
}

/// The connection a discovery just answered for.
fn discovered_connection(e: &EditorUi) -> DiscoveredConnection {
    DiscoveredConnection {
        base_url: e.base_url.text.trim().to_owned(),
        use_key: e.use_key,
        api_key: e.api_key.text.clone(),
    }
}

pub(crate) fn discovered_connection_public(e: &EditorUi) -> DiscoveredConnection {
    discovered_connection(e)
}

fn mark_editor_stale<H: ProvidersHost>(s: &mut H) {
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        e.stale = true;
        e.notice = Some((STALE_MESSAGE.to_owned(), true));
    }
}

/// `submitOnEnter` (`shouldSubmitDialogOnEnter`): Cmd/Ctrl+Return saves from anywhere in the editor
/// (plain Return from a text field reaches Save as the default button, see `editor_view`); Shift or
/// Option+Return never does, and nothing happens while a discovery or save runs.
fn editor_enter<H: ProvidersHost>(s: &mut H, ev: &rune::KeyEvent) -> bool {
    if !should_submit_dialog_on_enter(ev, false, DialogEnterTarget::Other) {
        return false;
    }
    let Some(e) = s.providers_ui().editor.as_ref() else { return false };
    if e.discover.is_some() || e.save.is_some() || e.dialog.busy {
        return false;
    }
    save_editor(s);
    true
}

fn close_editor<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    if let Some(e) = s.providers_ui_mut().editor.take() {
        tx.focus(e.return_focus.unwrap_or_else(|| crate::page::CONNECT_KEY.to_owned()), true);
    }
}

fn confirm_remove<H: ProvidersHost>(s: &mut H) {
    let Some(r) = s.providers_ui().remove.as_ref() else { return };
    if r.pending.is_some() {
        return;
    }
    let provider_id = r.provider.id.clone();
    let id = s.request(ProvidersRequest::Remove { provider_id });
    if let Some(r) = s.providers_ui_mut().remove.as_mut() {
        r.pending = Some(id);
        r.error = None;
        r.dialog.busy = true;
    }
}

// --- Replies ---------------------------------------------------------------------------------

/// Routes one reply.
pub fn deliver<H: ProvidersHost>(s: &mut H, id: RequestId, reply: ProvidersReply, tx: &mut Tx) {
    match reply {
        ProvidersReply::HarnessStatus(result) => return harness_done(s, result, tx),
        ProvidersReply::HarnessCancelled => return,
        ProvidersReply::FoundationModels(result) => return crate::foundation_models::done(s, id, result),
        reply @ (ProvidersReply::CodexStatus(_) | ProvidersReply::CodexLogout(_)) => {
            return crate::codex::done(s, id, reply, tx);
        }
        _ => {}
    }
    let ui = s.providers_ui();
    if ui.visibility.pending.as_ref().is_some_and(|(pending, _)| *pending == id) {
        if let ProvidersReply::Visibility(result) = reply {
            crate::model_visibility::done(s, result);
        }
        return;
    }
    if ui.editor.as_ref().is_some_and(|e| e.artwork == Some(id)) {
        if let ProvidersReply::Artwork(result) = reply {
            artwork_done(s, result);
        }
        return;
    }
    if ui.catalog_pending == Some(id) {
        return catalogs_done(s, reply);
    }
    if ui.key_dialog.as_ref().and_then(|d| d.pending) == Some(id) {
        return key_done(s, reply, tx);
    }
    if ui.local_dialog.as_ref().is_some_and(|d| d.discover == Some(id) || d.save == Some(id)) {
        return local_done(s, id, reply);
    }
    if ui.builtin.as_ref().and_then(|d| d.pending) == Some(id) {
        return builtin_done(s, reply);
    }
    if ui.editor.as_ref().is_some_and(|e| e.discover == Some(id) || e.save == Some(id)) {
        return editor_done(s, id, reply, tx);
    }
    if ui.remove.as_ref().and_then(|r| r.pending) == Some(id) {
        remove_done(s, reply);
    }
}

/// The icon file the person chose for the open editor's provider (`chooseArtwork`).
pub fn artwork_chosen<H: ProvidersHost>(s: &mut H, name: &str, bytes: &[u8]) {
    if s.providers_ui().editor.as_ref().is_none_or(|e| e.artwork.is_some()) {
        return;
    }
    if bytes.len() > 512 * 1024 {
        s.toast_error("Provider artwork must be 512 KB or smaller.", None);
        return;
    }
    let id = s.request(ProvidersRequest::NormalizeArtwork { name: name.to_owned(), bytes: bytes.to_vec() });
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        e.artwork = Some(id);
    }
}

fn artwork_done<H: ProvidersHost>(s: &mut H, result: Result<aiden_json::Value, String>) {
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        e.artwork = None;
        match result {
            Ok(artwork) => e.provider.artwork = Some(artwork),
            Err(error) => s.toast_error(&error, None),
        }
    }
}

fn harness_done<H: ProvidersHost>(s: &mut H, result: Result<aiden_acp::shared::AcpHarnessStatus, String>, tx: &mut Tx) {
    let Some(d) = s.providers_ui_mut().builtin.as_mut() else {
        return;
    };
    let was_acting = d.harness.acting;
    let label = d.provider.label.clone();
    let provider_id = d.provider.id.clone();
    d.harness.acting = false;
    match result {
        Ok(status) => {
            let installed = status.runtime.status == aiden_acp::shared::AcpHarnessRuntimeStatus::Installed;
            crate::harness_runtime::deliver_harness_status(s, status, tx);
            if was_acting && installed {
                s.toast_success(&format!("{label} is installed."), None);
            }
        }
        Err(err) => {
            if was_acting {
                let message = if err.is_empty() { format!("Couldn't update {label}.") } else { err };
                s.toast_error(&message, None);
            } else {
                let message = if err.is_empty() { "Aiden couldn't read the runtime status.".to_owned() } else { err };
                crate::harness_runtime::deliver_harness_load_error(s, &provider_id, message);
            }
        }
    }
}

fn catalogs_done<H: ProvidersHost>(s: &mut H, reply: ProvidersReply) {
    s.providers_ui_mut().catalog_pending = None;
    match reply {
        ProvidersReply::Catalogs(Ok(u)) => {
            s.refetch_providers();
            if u.inventory_ok && u.models_dev_ok {
                s.providers_ui_mut().catalog_outcome =
                    Some("Provider inventory and model details are up to date.".into());
                s.toast_success("Model catalogs updated.", None);
            } else {
                let outcome = format!(
                    "{}; {}.",
                    if u.inventory_ok { "Provider inventory updated" } else { "Provider inventory kept cached data" },
                    if u.models_dev_ok { "model details updated" } else { "model details kept cached data" }
                );
                s.providers_ui_mut().catalog_outcome = Some(outcome.clone());
                s.toast(&outcome, None);
            }
        }
        ProvidersReply::Catalogs(Err(e)) => {
            s.providers_ui_mut().catalog_outcome =
                Some("Catalog update failed; cached data is still available.".into());
            s.toast_error(if e.is_empty() { "Couldn't update model catalogs." } else { &e }, None);
        }
        _ => {}
    }
}

fn key_done<H: ProvidersHost>(s: &mut H, reply: ProvidersReply, tx: &mut Tx) {
    let (provider, catalog_warning) = match reply {
        ProvidersReply::Provider(Ok(provider)) => (provider, None),
        ProvidersReply::KeyStored { provider, catalog_warning } => (provider, catalog_warning),
        ProvidersReply::Provider(Err(e)) => {
            if let Some(d) = s.providers_ui_mut().key_dialog.as_mut() {
                d.pending = None;
                d.dialog.busy = false;
                d.error = Some(if e.is_empty() { "Couldn’t validate the API key.".into() } else { e });
                d.error_key = Some(d.key.text.clone());
            }
            return;
        }
        _ => return,
    };
    saved_connection(s, &provider);
    // `toast.warning(result.catalogWarning)`; `AppFeedback` has no warning tone.
    if let Some(warning) = catalog_warning.filter(|w| !w.is_empty()) {
        s.toast(&warning, None);
    }
    s.providers_ui_mut().key_dialog = None;
    tx.focus(crate::page::CONNECT_KEY, false);
}

fn local_done<H: ProvidersHost>(s: &mut H, id: RequestId, reply: ProvidersReply) {
    let Some(d) = s.providers_ui().local_dialog.clone() else { return };
    let fail = |s: &mut H, message: String| {
        if let Some(d) = s.providers_ui_mut().local_dialog.as_mut() {
            d.discover = None;
            d.save = None;
            d.dialog.busy = false;
            d.error = Some(message);
        }
    };
    match reply {
        ProvidersReply::Discovered(found) if d.discover == Some(id) => {
            let label = d.runtime.label();
            let found = match found {
                Ok(f) => f,
                Err(e) => {
                    return fail(
                        s,
                        format!("Couldn’t reach {label}. Check the server address and that the server is running. {e}"),
                    );
                }
            };
            let Some(draft) = d.draft.clone() else { return };
            match crate::local_save_draft(&draft, &found) {
                Ok(provider) => {
                    let id = s.request(ProvidersRequest::Save { provider, api_key: None });
                    if let Some(d) = s.providers_ui_mut().local_dialog.as_mut() {
                        d.discover = None;
                        d.save = Some(id);
                    }
                }
                Err(message) => fail(s, message),
            }
        }
        ProvidersReply::Provider(saved) if d.save == Some(id) => match saved {
            Ok(provider) => {
                s.providers_ui_mut().local_dialog = None;
                saved_connection(s, &provider);
            }
            Err(e) => fail(s, if e.is_empty() { "Couldn’t connect to the local server.".into() } else { e }),
        },
        _ => {}
    }
}

fn builtin_done<H: ProvidersHost>(s: &mut H, reply: ProvidersReply) {
    match reply {
        ProvidersReply::Provider(Ok(provider)) => {
            let allow_no_chat_model = s.providers_ui().builtin.as_ref().is_some_and(|d| d.allow_no_chat_model);
            let scope = s.providers_ui().builtin.as_ref().and_then(|d| d.gemini_scope.clone());
            if let Some(Err(error)) = scope.map(|scope| s.save_gemini_usage_scope(&scope)) {
                // The key is saved; the setup stays open so Save can try the access again.
                return builtin_done(s, ProvidersReply::Provider(Err(error)));
            }
            s.providers_ui_mut().builtin = None;
            s.refetch_providers();
            s.providers_ui_mut().chooser_open = false;
            if allow_no_chat_model
                || crate::available_chat_model(&provider, s.hidden_models(), s.gemini_usage_scope()).is_some()
            {
                s.toast_success(&format!("{} is configured.", provider.label), None);
            } else {
                s.toast_success(
                    &format!("{} is configured, but no usable chat model is available yet.", provider.label),
                    None,
                );
            }
        }
        ProvidersReply::Provider(Err(e)) => {
            if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                d.pending = None;
                d.dialog.busy = false;
                if d.method != "api_key" {
                    d.started = false;
                    d.auth_status = None;
                    d.auth_url = None;
                    d.manual_code_prompt = None;
                }
                d.error = Some(e);
            }
        }
        _ => {}
    }
}

fn editor_done<H: ProvidersHost>(s: &mut H, id: RequestId, reply: ProvidersReply, tx: &mut Tx) {
    match reply {
        ProvidersReply::Discovered(found) => {
            let Some(e) = s.providers_ui_mut().editor.as_mut() else { return };
            e.discover = None;
            e.dialog.busy = false;
            match found {
                Ok(f) if f.models.is_empty() => {
                    let message = "Endpoint reached, but no models were found. Load one in the server, then discover models again.";
                    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
                        e.models.clear();
                        e.model_metadata.clear();
                        e.stale = false;
                        e.discovered = Some(discovered_connection(e));
                        e.notice = Some((message.to_owned(), false));
                    }
                    s.toast(message, None);
                }
                Ok(f) => {
                    let n = f.models.len();
                    let notice = format!("{n} model{} found. Save to use them.", if n == 1 { "" } else { "s" });
                    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
                        let mut previous = e.model_metadata.clone();
                        crate::model_options::sync_number_edits_into_metadata(e, &mut previous);
                        let mut models: Vec<String> = Vec::new();
                        for id in f.models.iter().chain(&e.manual_models) {
                            if !models.contains(id) {
                                models.push(id.clone());
                            }
                        }
                        let mut discovered = std::collections::BTreeMap::new();
                        for id in &e.manual_models {
                            if let Some(entry) = previous.get(id) {
                                discovered.insert(id.clone(), entry.clone());
                            }
                        }
                        discovered.extend(f.model_metadata);
                        e.models = models;
                        e.model_metadata = crate::merge_discovered_model_metadata(discovered, &previous);
                        if e.default_model.as_ref().is_none_or(|d| !e.models.contains(d)) {
                            e.default_model = f.recommended_model.or_else(|| e.models.first().cloned());
                        }
                        e.stale = false;
                        e.discovered = Some(discovered_connection(e));
                        e.notice = Some((notice, false));
                    }
                    s.toast_success(
                        &format!(
                            "Endpoint reached — {n} model{} loaded. Save to use them.",
                            if n == 1 { "" } else { "s" }
                        ),
                        None,
                    );
                }
                Err(err) => {
                    let message = format!("Couldn't reach this endpoint: {err}");
                    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
                        e.notice = Some((message.clone(), true));
                    }
                    s.toast_error(&message, None);
                }
            }
        }
        ProvidersReply::Provider(saved) if s.providers_ui().editor.as_ref().and_then(|e| e.save) == Some(id) => {
            match saved {
                Ok(_) => {
                    let empty = s.providers_ui().editor.as_ref().is_some_and(|e| e.models.is_empty());
                    s.refetch_providers();
                    if empty {
                        s.toast("Saved without models. Discover models before sending a chat.", None);
                    }
                    close_editor(s, tx);
                }
                Err(err) => {
                    let message = format!("Couldn't save provider: {err}");
                    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
                        e.save = None;
                        e.dialog.busy = false;
                        e.notice = Some((message.clone(), true));
                    }
                    s.toast_error(&message, None);
                }
            }
        }
        _ => {}
    }
}

fn remove_done<H: ProvidersHost>(s: &mut H, reply: ProvidersReply) {
    match reply {
        ProvidersReply::Removed(Ok(())) => {
            s.providers_ui_mut().remove = None;
            s.refetch_providers();
        }
        ProvidersReply::Removed(Err(e)) => {
            if let Some(r) = s.providers_ui_mut().remove.as_mut() {
                r.pending = None;
                r.dialog.busy = false;
                r.error =
                    Some(if e.is_empty() { "Aiden could not remove this provider. Try again.".into() } else { e });
            }
        }
        _ => {}
    }
}

// --- Views -----------------------------------------------------------------------------------

fn alert(key: &str, message: &str, look: &Look) -> El {
    callout(message.to_owned(), None, Some(Tone::Red), &look.p, &look.t)
        .key(key.to_owned())
        .role("alert")
        .label(message.to_owned())
}

/// The key dialog's error while the key is the one it answered; typing clears it (`setError("")`).
fn key_error(d: &KeyDialogUi) -> Option<&String> {
    d.error.as_ref().filter(|_| d.error_key.as_ref().is_none_or(|k| *k == d.key.text))
}

fn key_dialog_view<H: ProvidersHost + 'static>(d: &KeyDialogUi, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let title = format!("Connect {}", if d.provider_id == "openai" { "OpenAI" } else { "Anthropic" });
    let busy = d.pending.is_some();
    let error = key_error(d);
    let key_input = input(
        KEY_INPUT,
        "Paste your API key",
        &d.key,
        |s: &mut H| &mut s.providers_ui_mut().key_dialog.get_or_insert_with(KeyDialogUi::default).key,
        "Paste your API key",
        (error.is_some(), busy),
        Focus {
            focused: d.key_focused,
            set: |s: &mut H, on| {
                if let Some(d) = s.providers_ui_mut().key_dialog.as_mut() {
                    d.key_focused = on;
                    // Leaving an edited key commits `setError("")`.
                    if !on && key_error(d).is_none() {
                        d.error = None;
                        d.error_key = None;
                    }
                }
            },
        },
        p,
        t,
    );
    let mut body = col().gap(12.0).child(field(
        "provider-key-field",
        "API key",
        None,
        key_input,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    ));
    if let Some(e) = error {
        body = body.child(alert("provider-key-error", e, look));
    }
    let footer = dialog_footer(
        DialogActions {
            key: KEY_DIALOG,
            cancel_label: None,
            confirm_label: Some(if busy { "Validating…" } else { "Validate key" }),
            confirm_hidden: false,
            confirm_disabled: d.key.text.trim().is_empty(),
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _| s.providers_ui_mut().key_dialog = None),
            on_confirm: Box::new(|s: &mut H, _| validate_key(s)),
        },
        &d.dialog,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: KEY_DIALOG,
            title: &title,
            description: Some(KEY_DESCRIPTION),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &d.dialog,
        body,
        Some(footer),
        |s: &mut H, _| s.providers_ui_mut().key_dialog = None,
        &look.m,
        p,
        t,
    )
}

fn local_dialog_view<H: ProvidersHost + 'static>(d: &LocalDialogUi, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let label = d.runtime.label();
    let busy = d.discover.is_some() || d.save.is_some();
    let mut body = col().gap(12.0);
    if let Some(e) = &d.error {
        body = body.child(alert("local-provider-error", e, look));
    }
    let runtime = d.runtime;
    let edit = Button::new("local-provider-edit", "Edit server address and options")
        .size(Size::Small)
        .disabled(busy)
        .on_press(move |s: &mut H, tx| {
            s.providers_ui_mut().local_dialog = None;
            custom_runtime_editor(s, runtime, tx);
        })
        .build(p, t);
    body = body.child(
        settings_disclosure(
            "local-provider-advanced",
            "Advanced",
            Some("Edit the server address and connection options"),
            None,
            d.advanced_open,
            el().px(16.0).py(12.0).child(edit),
            |s: &mut H| {
                if let Some(d) = s.providers_ui_mut().local_dialog.as_mut() {
                    d.advanced_open = !d.advanced_open;
                }
            },
            Chrome::Default,
            p,
            t,
        )
        .mb(0.0),
    );
    let mut state = d.dialog.clone();
    state.dismiss_disabled = busy;
    state.busy = busy;
    let footer = dialog_footer(
        DialogActions {
            key: LOCAL_DIALOG,
            cancel_label: None,
            confirm_label: Some(if busy { "Checking…" } else { "Check for models" }),
            confirm_hidden: false,
            confirm_disabled: busy,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _| s.providers_ui_mut().local_dialog = None),
            on_confirm: Box::new(|s: &mut H, _| check_local(s)),
        },
        &state,
        p,
        t,
    );
    let title = format!("Connect {label}");
    let description = format!("Start {label}, enable its server and load a chat model.");
    dialog(
        DialogFrame {
            key: LOCAL_DIALOG,
            title: &title,
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |s: &mut H, _| s.providers_ui_mut().local_dialog = None,
        &look.m,
        p,
        t,
    )
}

fn builtin_view<H: ProvidersHost + 'static>(
    host: &H,
    d: &BuiltinSetupUi,
    platform: aiden_core::Platform,
    viewport: (f32, f32),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let busy = d.pending.is_some();
    let key_method = d.method == "api_key";
    let is_harness = aiden_acp::shared::is_acp_harness_provider(&d.provider.id);
    let harness_status = d.harness.status.as_ref();
    let harness_ready = !is_harness
        || harness_status.is_some_and(|st| st.runtime.status == aiden_acp::shared::AcpHarnessRuntimeStatus::Installed);
    let sign_in_hint =
        if is_harness { aiden_acp::shared::harness_sign_in_hint(harness_status.map(|st| &st.runtime)) } else { None };
    let mut body = col().gap(16.0);
    if is_harness {
        body = body.child(crate::harness_runtime::harness_runtime_section::<H>(
            &d.provider.id,
            &d.provider.label,
            &d.harness,
            true,
            look,
        ));
    }
    if d.started && key_method {
        let key_input = input(
            BUILTIN_KEY_INPUT,
            "Paste your API key",
            &d.key,
            |s: &mut H| &mut s.providers_ui_mut().builtin.get_or_insert_with(BuiltinSetupUi::default).key,
            "Paste your API key",
            (d.error.is_some(), busy),
            Focus {
                focused: d.key_focused,
                set: |s: &mut H, on| {
                    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                        d.key_focused = on;
                    }
                },
            },
            p,
            t,
        );
        body = body.child(field(
            "builtin-provider-key-field",
            "API key",
            None,
            key_input,
            FieldLayout::Split,
            Chrome::Default,
            p,
            t,
        ));
    } else if !d.started {
        let hint = if key_method { "Your provider bills API usage." } else { "Choose how to connect this provider." };
        let auth_label = d
            .provider
            .auth_methods
            .as_ref()
            .and_then(|v| v.as_array())
            .and_then(|a| a.iter().find(|m| m.get("type").and_then(|t| t.as_str()) == Some(d.method.as_str())))
            .and_then(|m| m.get("label").and_then(|l| l.as_str()))
            .filter(|l| !l.is_empty());
        let method_label = auth_label.unwrap_or(if key_method { "API key" } else { "Continue" });
        let mut method_col = col().gap(8.0).child(text(hint).font(t.small).color(p.text2)).child(
            Button::new("builtin-provider-start", method_label)
                .variant(Variant::Muted)
                .disabled(busy || !harness_ready)
                .on_press(move |s: &mut H, tx| {
                    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                        d.started = true;
                        d.error = None;
                        d.auth_status = None;
                        d.auth_url = None;
                        d.manual_code_prompt = None;
                        if key_method {
                            tx.focus(BUILTIN_KEY_INPUT, false);
                        }
                    }
                    if !key_method {
                        save_builtin(s);
                    }
                })
                .build(p, t)
                .w_full(),
        );
        if let Some(hint_text) = sign_in_hint {
            method_col = method_col.child(text(hint_text).font(t.small).color(p.text3).wrap());
        }
        body = body.child(method_col);
    } else {
        if let Some((prompt_msg, placeholder)) = &d.manual_code_prompt {
            let manual_input = input(
                BUILTIN_MANUAL_CODE_INPUT,
                prompt_msg,
                &d.manual_code,
                |s: &mut H| &mut s.providers_ui_mut().builtin.get_or_insert_with(BuiltinSetupUi::default).manual_code,
                placeholder,
                (false, false),
                Focus {
                    focused: d.manual_code_focused,
                    set: |s: &mut H, on| {
                        if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                            d.manual_code_focused = on;
                        }
                    },
                },
                p,
                t,
            );
            body = body.child(field(
                "builtin-provider-manual-code-field",
                prompt_msg,
                None,
                manual_input,
                FieldLayout::Split,
                Chrome::Default,
                p,
                t,
            ));
        }
        if let Some(status_msg) = &d.auth_status {
            body = body.child(text(status_msg).font(t.small).color(p.text3).role("status").wrap());
        } else if busy {
            body = body.child(text("Starting native provider setup…").font(t.small).color(p.text2).role("status"));
        }
        if let Some(auth_url) = &d.auth_url {
            let url_to_open = auth_url.clone();
            body = body.child(
                Button::new(BUILTIN_OPEN_AUTH_URL, "Open sign-in page")
                    .variant(Variant::Filled)
                    .size(aiden_ui::components::button::Size::Small)
                    .on_press(move |s: &mut H, _| {
                        if let Err(err) = s.open_external(&url_to_open) {
                            s.toast_error(&err, None);
                        }
                    })
                    .build(p, t)
                    .press_on_return(),
            );
        }
    }
    if let Some(e) = &d.error {
        body = body.child(alert("builtin-provider-error", e, look));
    }
    let count = d.provider.models.len();
    let shareable = d.provider.is_builtin == Some(true)
        && d.provider.has_key
        && d.provider.credential_type.as_deref() == Some("api_key");
    let mut advanced = col().gap(12.0).px(16.0).py(12.0);
    if shareable {
        let checked = d.provider.connector_key_sharing == Some(true);
        let next = !checked;
        let provider_id = d.provider.id.clone();
        let label = format!("Let custom connectors use the {} key", d.provider.label);
        let mut sw = switch(
            &format!("provider-connector-key-sharing-{}", d.provider.id),
            &label,
            checked,
            move |s: &mut H| match s.set_connector_key_sharing(&provider_id, next) {
                Ok(value) => {
                    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                        d.provider.connector_key_sharing = Some(value);
                    }
                }
                Err(error) => s.toast_error(&error, None),
            },
            p,
        );
        if busy {
            sw = sw.disabled(true);
        }
        advanced = advanced.child(field(
            &format!("provider-connector-key-sharing-field-{}", d.provider.id),
            "Let custom connectors use this key",
            Some(
                "Off by default. Each custom connector still needs your approval in Settings → Connectors on this device.",
            ),
            sw,
            FieldLayout::Trailing,
            Chrome::Default,
            p,
            t,
        ));
    }
    advanced = advanced.children(crate::model_visibility::provider_model_visibility_section(
        host,
        &d.provider,
        None,
        shareable,
        look,
    ));
    body = body
        .child(
            settings_disclosure(
                "builtin-provider-advanced",
                "Advanced",
                Some("Key sharing and model visibility"),
                None,
                d.advanced_open,
                advanced,
                |s: &mut H| {
                    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                        d.advanced_open = !d.advanced_open;
                    }
                },
                Chrome::Default,
                p,
                t,
            )
            .mb(0.0),
        )
        .child(
            text(format!("{count} model{} currently available.", if count == 1 { " is" } else { "s are" }))
                .font(t.small)
                .color(p.text3),
        );
    let needs_confirm = if key_method { d.started } else { d.manual_code_prompt.is_some() };
    let confirm_disabled = if key_method { d.key.text.trim().is_empty() } else { d.manual_code.text.trim().is_empty() };
    let footer = dialog_footer(
        DialogActions {
            key: BUILTIN_DIALOG,
            cancel_label: None,
            confirm_label: Some(if key_method { "Save key" } else { "Continue" }),
            confirm_hidden: !needs_confirm,
            confirm_disabled,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _| close_builtin(s)),
            on_confirm: Box::new(|s: &mut H, _| save_builtin(s)),
        },
        &d.dialog,
        p,
        t,
    );
    let title = format!("Set up {}", d.provider.label);
    let description = if is_harness {
        let owner = match harness_status.and_then(|st| st.publisher.as_deref()).filter(|s| !s.is_empty()) {
            Some(pub_name) => format!("{pub_name}'s"),
            None => "its own".to_owned(),
        };
        let noun = crate::page::local_computer_noun(platform);
        format!(
            "{} runs {owner} agent on this {noun}. It follows each folder's permission setting: in Ask, its changes and commands wait for your approval.",
            d.provider.label
        )
    } else {
        "Pi owns this provider's endpoint, models, credentials, and request transport.".to_owned()
    };
    dialog(
        DialogFrame {
            key: BUILTIN_DIALOG,
            title: &title,
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &d.dialog,
        body,
        Some(footer),
        |s: &mut H, tx| {
            if !crate::harness_runtime::handle_harness_escape(s, tx) {
                close_builtin(s);
            }
        },
        &look.m,
        p,
        t,
    )
}

#[allow(clippy::too_many_arguments, reason = "one labelled editor field and its focus wiring")]
fn editor_input<H: ProvidersHost + 'static>(
    key: &'static str,
    label: &'static str,
    edit: &TextEdit,
    access: fn(&mut H) -> &mut TextEdit,
    placeholder: &str,
    description: Option<&str>,
    e: &EditorUi,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let entry = input(
        key,
        label,
        edit,
        access,
        placeholder,
        // TS disables the connection fields (not the Name) while a discovery runs.
        (false, e.save.is_some() || (key != EDITOR_NAME && e.discover.is_some())),
        Focus {
            focused: e.focused == Some(key),
            set: match key {
                EDITOR_NAME => |s: &mut H, on| set_editor_focus(s, EDITOR_NAME, on),
                EDITOR_URL => |s: &mut H, on| set_editor_focus(s, EDITOR_URL, on),
                _ => |s: &mut H, on| set_editor_focus(s, EDITOR_KEY, on),
            },
        },
        p,
        t,
    );
    field(&format!("{key}-field"), label, description, entry, FieldLayout::Split, Chrome::Default, p, t)
}

fn set_editor_focus<H: ProvidersHost>(s: &mut H, key: &'static str, on: bool) {
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        if on {
            e.focused = Some(key);
        } else if e.focused == Some(key) {
            e.focused = None;
        }
        // `markDiscoveryStale` runs on every connection edit in TS; leaving the edited field
        // commits the change, so typing the old value back no longer clears it.
        if !on && key != EDITOR_NAME && editor_differs(e) {
            e.stale = true;
        }
    }
}

fn editor_access(s: &mut impl ProvidersHost) -> &mut EditorUi {
    s.providers_ui_mut().editor.get_or_insert_with(EditorUi::default)
}

/// Default model: a visible chat model, or the saved one marked hidden.
fn default_model_field<H: ProvidersHost + 'static>(host: &H, e: &EditorUi, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let hidden =
        |model: &str| aiden_shared::model_visibility::is_model_hidden(host.hidden_models(), &e.provider.id, model);
    let name = |model: &str| {
        let name = e.model_metadata.get(model).and_then(|metadata| metadata.name.clone());
        let info = name.map(|name| ModelInfo { name: Some(name), ..ModelInfo::default() });
        resolve_model_display(model, info.as_ref()).label
    };
    let selected = e.default_model.as_deref().or_else(|| e.models.first().map(String::as_str)).unwrap_or_default();
    let label = if hidden(selected) { format!("{} · Hidden", name(selected)) } else { name(selected) };
    let trigger = aiden_ui::components::field::select_trigger(
        "provider-editor-default-model",
        "Default model",
        &label,
        e.default_model_open,
        (aiden_ui::components::field::SelectSize::Small, e.save.is_some()),
        |s: &mut H| {
            let e = editor_access(s);
            e.default_model_open = !e.default_model_open;
        },
        p,
        t,
    );
    let mut control = col().w_full().gap(6.0).child(trigger);
    if e.default_model_open {
        let mut options = col()
            .key("provider-editor-default-model-options")
            .role("listbox")
            .label("Default model")
            .padding(4.0)
            .max_h(288.0)
            .scroll(rune::ScrollSpec::default())
            .radius(aiden_theme::generated::RADII.popover)
            .fill(p.popover);
        for s in aiden_ui::Pal::shadows(p.elevation.popover) {
            options = options.box_shadow(s);
        }
        let offered = e.models.iter().filter(|model| !hidden(model) || model.as_str() == selected);
        for model in offered {
            let is_hidden = hidden(model);
            let label = if is_hidden { format!("{} · Hidden", name(model)) } else { name(model) };
            let value = model.clone();
            let mut option = row()
                .key(format!("provider-editor-default-model-{model}"))
                .role("option")
                .label(label.clone())
                .focus_selected(model.as_str() == selected)
                .disabled(is_hidden)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.menu)
                .child(text(label).font(t.regular).color(if is_hidden { p.text3 } else { p.text }));
            if !is_hidden {
                option = option.hover_fill(p.list_hover).on_press(move |s: &mut H| {
                    let e = editor_access(s);
                    e.default_model = Some(value.clone());
                    e.default_model_open = false;
                });
            }
            options = options.child(option);
        }
        control = control.child(options);
    }
    let images = if crate::model_options::model_images_enabled(e, selected) {
        "Images enabled for this connection · Change capabilities in Model options"
    } else {
        "Text only for this connection · Change capabilities in Model options"
    };
    control = control.child(text(images).font(t.small).color(p.text3).wrap());
    field(
        "provider-editor-default-model-field",
        "Default model",
        None,
        control,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    )
}

/// Provider icon: the current mark, choosing an image, and going back to the default.
fn artwork_field<H: ProvidersHost + 'static>(host: &H, e: &EditorUi, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let busy = e.artwork.is_some();
    let label = if busy {
        "Normalizing…"
    } else if e.provider.artwork.is_some() {
        "Replace"
    } else {
        "Choose image"
    };
    let mut controls =
        row().items_center().gap(12.0).child(crate::page::editor_artwork_tile(host, &e.provider, p)).child(
            Button::new("provider-editor-artwork", label)
                .variant(Variant::Muted)
                .size(Size::Small)
                .disabled(busy)
                .on_press(|s: &mut H, tx| s.choose_provider_artwork(tx))
                .build(p, t),
        );
    if e.provider.artwork.is_some() {
        controls = controls.child(
            Button::new("provider-editor-artwork-default", "Use default")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(busy)
                .on_press(|s: &mut H, _| editor_access(s).provider.artwork = None)
                .build(p, t),
        );
    }
    field(
        "provider-editor-artwork-field",
        "Provider icon",
        Some(
            "Choose a PNG or SVG up to 512 KB. Aiden normalizes it locally and shares only the bounded PNG with paired iOS devices.",
        ),
        controls,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    )
}

fn editor_view<H: ProvidersHost + 'static>(host: &H, e: &EditorUi, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let discovering = e.discover.is_some();
    let auth_label = if e.use_key { "API key" } else { "No authentication" };
    let auth = aiden_ui::components::field::select_trigger(
        EDITOR_AUTH,
        "Authentication",
        auth_label,
        e.auth_open,
        (aiden_ui::components::field::SelectSize::Small, e.save.is_some() || e.discover.is_some()),
        |s: &mut H| {
            let e = editor_access(s);
            e.auth_open = !e.auth_open;
        },
        p,
        t,
    );
    let mut auth_control = col().w_full().gap(6.0).child(auth);
    if e.auth_open {
        let mut options = col()
            .key("provider-editor-auth-options")
            .role("listbox")
            .label("Authentication")
            .padding(4.0)
            .radius(aiden_theme::generated::RADII.popover)
            .fill(p.popover);
        for s in aiden_ui::Pal::shadows(p.elevation.popover) {
            options = options.box_shadow(s);
        }
        for (value, label) in [(false, "No authentication"), (true, "API key")] {
            options = options.child(
                row()
                    .key(format!("provider-editor-auth-{}", if value { "api-key" } else { "none" }))
                    .role("option")
                    .label(label)
                    .focus_selected(e.use_key == value)
                    .px(8.0)
                    .py(6.0)
                    .radius(aiden_theme::generated::RADII.menu)
                    .hover_fill(p.list_hover)
                    .child(text(label).font(t.regular).color(p.text))
                    .on_press(move |s: &mut H| {
                        let e = editor_access(s);
                        e.use_key = value;
                        e.auth_open = false;
                        mark_editor_stale(s);
                    }),
            );
        }
        auth_control = auth_control.child(options);
    }
    let auth_desc = if e.use_key {
        "This endpoint requires an API key. It is encrypted on this device."
    } else {
        "No API key is requested or stored. Aiden sends no Authorization or API-key header."
    };
    let mut rows = vec![
        editor_input(EDITOR_NAME, "Name", &e.name, |s: &mut H| &mut editor_access(s).name, "", None, e, look),
        editor_input(
            EDITOR_URL,
            "Base URL",
            &e.base_url,
            |s: &mut H| &mut editor_access(s).base_url,
            "https://api.example.com/v1",
            Some("Base address of an OpenAI- or Anthropic-compatible API."),
            e,
            look,
        ),
        field(
            "provider-editor-auth-field",
            "Authentication",
            Some(auth_desc),
            auth_control,
            FieldLayout::Split,
            Chrome::Default,
            p,
            t,
        ),
    ];
    if e.use_key {
        rows.push(editor_input(
            EDITOR_KEY,
            "API key",
            &e.api_key,
            |s: &mut H| &mut editor_access(s).api_key,
            "Paste your API key",
            Some(if e.provider.has_key {
                "A key is saved. Enter it again to test a changed endpoint; it will not be sent to a different address."
            } else {
                "Stored encrypted on this device."
            }),
            e,
            look,
        ));
    }
    let mut discover_col = col().w_full().gap(8.0).items_start().child(
        Button::new("provider-editor-discover", if discovering { "Discovering…" } else { "Discover models" })
            .size(Size::Small)
            .disabled(discovering || e.save.is_some())
            .on_press(|s: &mut H, _| discover_models(s))
            .build(p, t),
    );
    let stale_notice = editor_stale(e).then(|| (STALE_MESSAGE.to_owned(), true));
    if let Some((notice, error)) = stale_notice.as_ref().or(e.notice.as_ref()) {
        let n = text(notice.clone())
            .key("provider-editor-notice")
            .font(t.small)
            .color(if *error { p.status(Tone::Red).ink } else { p.text2 })
            .wrap();
        discover_col = discover_col.child(if *error {
            n.role("alert")
        } else {
            n.role("status").live_region(rune::LiveRegion::Polite)
        });
    }
    rows.push(field(
        "provider-editor-discover-field",
        "Connection",
        None,
        discover_col,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    ));
    rows.push(if e.models.is_empty() {
        let key_too = if e.use_key { " and API key" } else { "" };
        let line = format!("No models loaded. Discover models after entering a valid endpoint{key_too}.");
        el().px(16.0).py(12.0).child(text(line).font(t.small).color(p.text3).wrap())
    } else {
        default_model_field(host, e, look)
    });
    let connection = field_set("provider-editor-connection", "Connection", None, rows, Chrome::Default, p, t);

    let kind_label = if e.kind == "anthropic" { "Anthropic-compatible" } else { "OpenAI-compatible" };
    let kind_trigger = aiden_ui::components::field::select_trigger(
        "provider-editor-kind",
        "API format",
        kind_label,
        e.kind_open,
        (aiden_ui::components::field::SelectSize::Small, discovering || e.save.is_some()),
        |s: &mut H| {
            let e = editor_access(s);
            e.kind_open = !e.kind_open;
            if e.kind_open {
                e.deployment_open = false;
            }
        },
        p,
        t,
    );
    let mut kind_control = col().w_full().gap(6.0).child(kind_trigger);
    if e.kind_open {
        let mut options = col()
            .key("provider-editor-kind-options")
            .role("listbox")
            .label("API format")
            .padding(4.0)
            .radius(aiden_theme::generated::RADII.popover)
            .fill(p.popover);
        for s in aiden_ui::Pal::shadows(p.elevation.popover) {
            options = options.box_shadow(s);
        }
        for (value, label) in [("openai", "OpenAI-compatible"), ("anthropic", "Anthropic-compatible")] {
            options = options.child(
                row()
                    .key(format!("provider-editor-kind-{value}"))
                    .role("option")
                    .label(label)
                    .focus_selected(e.kind == value)
                    .px(8.0)
                    .py(6.0)
                    .radius(aiden_theme::generated::RADII.menu)
                    .hover_fill(p.list_hover)
                    .child(text(label).font(t.regular).color(p.text))
                    .on_press(move |s: &mut H| {
                        let e = editor_access(s);
                        e.kind = value.to_owned();
                        e.kind_open = false;
                        if value != "openai" {
                            e.llama_cpp_classifier_enabled = false;
                        }
                        mark_editor_stale(s);
                    }),
            );
        }
        kind_control = kind_control.child(options);
    }

    let deployment_label = if e.deployment == "hosted" { "Hosted" } else { "Local" };
    let deployment_trigger = aiden_ui::components::field::select_trigger(
        "provider-editor-deployment",
        "Deployment",
        deployment_label,
        e.deployment_open,
        (aiden_ui::components::field::SelectSize::Small, discovering || e.save.is_some()),
        |s: &mut H| {
            let e = editor_access(s);
            e.deployment_open = !e.deployment_open;
            if e.deployment_open {
                e.kind_open = false;
            }
        },
        p,
        t,
    );
    let mut deployment_control = col().w_full().gap(6.0).child(deployment_trigger);
    if e.deployment_open {
        let mut options = col()
            .key("provider-editor-deployment-options")
            .role("listbox")
            .label("Deployment")
            .padding(4.0)
            .radius(aiden_theme::generated::RADII.popover)
            .fill(p.popover);
        for s in aiden_ui::Pal::shadows(p.elevation.popover) {
            options = options.box_shadow(s);
        }
        for (value, label) in [("local", "Local"), ("hosted", "Hosted")] {
            options = options.child(
                row()
                    .key(format!("provider-editor-deployment-{value}"))
                    .role("option")
                    .label(label)
                    .focus_selected(e.deployment == value)
                    .px(8.0)
                    .py(6.0)
                    .radius(aiden_theme::generated::RADII.menu)
                    .hover_fill(p.list_hover)
                    .child(text(label).font(t.regular).color(p.text))
                    .on_press(move |s: &mut H| {
                        let e = editor_access(s);
                        e.deployment = value.to_owned();
                        e.deployment_open = false;
                        if value != "local" {
                            e.llama_cpp_classifier_enabled = false;
                        }
                    }),
            );
        }
        deployment_control = deployment_control.child(options);
    }
    let deployment_desc = if e.deployment == "hosted" {
        "Hosted cloud APIs skip local model-loading status and may track usage cost when available."
    } else {
        "Aiden shows model-loading status and treats usage as on-device when this device (or a marked private host) serves the model."
    };

    let model_options_btn = Button::new("provider-editor-model-options-toggle", "Model options")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .on_press(|s: &mut H, _| {
            let e = editor_access(s);
            e.more_options_open = !e.more_options_open;
        })
        .build(p, t)
        .expanded(e.more_options_open);

    let mut advanced_body = col()
        .w_full()
        .min_w(0.0)
        .child(field(
            "provider-editor-kind-field",
            "API format",
            None,
            kind_control,
            FieldLayout::Split,
            Chrome::Default,
            p,
            t,
        ))
        .child(field(
            "provider-editor-deployment-field",
            "Deployment",
            Some(deployment_desc),
            deployment_control,
            FieldLayout::Split,
            Chrome::Default,
            p,
            t,
        ))
        .child(artwork_field(host, e, look))
        .child(el().px(16.0).py(12.0).child(model_options_btn));
    if e.more_options_open {
        let listed =
            Provider { models: e.models.clone(), model_metadata: Some(e.model_metadata.clone()), ..e.provider.clone() };
        advanced_body = advanced_body.child(crate::model_options::model_options_section::<H>(e, look)).children(
            crate::model_visibility::provider_model_visibility(host, &listed, None, look)
                .map(|section| el().w_full().px(16.0).pb(16.0).child(section)),
        );
    }

    let advanced = settings_disclosure(
        "provider-editor-advanced",
        "Advanced",
        Some("Connection settings and model options"),
        None,
        e.advanced_open,
        advanced_body,
        |s: &mut H| {
            let e = editor_access(s);
            e.advanced_open = !e.advanced_open;
        },
        Chrome::Default,
        p,
        t,
    )
    .mb(0.0);
    let body = col().child(connection).child(advanced).on_key(|s: &mut H, ev, _| editor_enter(s, ev));
    // `dialog_footer`'s buttons, with Save as the window's default button while one of the
    // editor's text fields has focus: `submitOnEnter` submits from a single-line input only, and
    // Return on a focused button stays that button's.
    let confirm_disabled =
        e.name.text.trim().is_empty() || e.base_url.text.trim().is_empty() || e.discover.is_some() || e.dialog.busy;
    let mut save = Button::new(format!("{EDITOR_DIALOG}-confirm"), "Save")
        .variant(Variant::Accent)
        .disabled(confirm_disabled)
        .on_press(|s: &mut H, _| save_editor(s))
        .build(p, t);
    if e.focused.is_some() && !confirm_disabled {
        save = save.default_button();
    }
    let footer = row()
        .gap(8.0)
        .child(
            Button::new(format!("{EDITOR_DIALOG}-cancel"), "Cancel")
                .variant(Variant::Filled)
                .disabled(e.dialog.dismiss_blocked())
                .on_press(close_editor::<H>)
                .build(p, t),
        )
        .child(save);
    let title = format!("Configure {}", e.provider.label);
    dialog(
        DialogFrame {
            key: EDITOR_DIALOG,
            title: &title,
            description: Some("Set the connection details and models for this custom endpoint."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        &e.dialog,
        body,
        Some(footer),
        close_editor::<H>,
        &look.m,
        p,
        t,
    )
}

fn remove_view<H: ProvidersHost + 'static>(r: &RemoveUi, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let busy = r.pending.is_some();
    let desc = format!("“{}” and its saved key will be removed.", r.provider.label);
    let body = r.error.as_ref().map(|e| {
        text(e.clone()).key("provider-remove-error").role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap()
    });
    let mut state = r.dialog.clone();
    state.busy = busy;
    let footer = dialog_footer(
        DialogActions {
            key: REMOVE_DIALOG,
            cancel_label: None,
            confirm_label: Some(if busy { "Removing…" } else { "Remove" }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(close_remove::<H>),
            on_confirm: Box::new(|s: &mut H, _| confirm_remove(s)),
        },
        &state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: REMOVE_DIALOG,
            title: "Remove this provider?",
            description: Some(&desc),
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        footer,
        close_remove::<H>,
        &look.m,
        p,
        t,
    )
}

/// Every open dialog, in stacking order.
pub fn overlays<H: ProvidersHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let ui = host.providers_ui();
    let viewport = host.viewport();
    let mut out = Vec::new();
    if let Some(d) = &ui.key_dialog {
        out.push(key_dialog_view::<H>(d, viewport, look));
    }
    if let Some(d) = &ui.local_dialog {
        out.push(local_dialog_view::<H>(d, viewport, look));
    }
    out.extend(crate::gemini_access::view(host, look));
    if let Some(d) = &ui.builtin {
        out.push(builtin_view::<H>(host, d, host.platform(), viewport, look));
    }
    if let Some(e) = &ui.editor {
        out.push(editor_view::<H>(host, e, viewport, look));
    }
    if let Some(r) = &ui.remove {
        out.push(remove_view::<H>(r, viewport, look));
    }
    out.extend(crate::codex::confirm_view::<H>(ui, viewport, look));
    out
}
