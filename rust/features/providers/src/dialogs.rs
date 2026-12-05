//! The page's dialogs: `ProviderKeyDialog`, `LocalProviderDialog`, Pi's built-in setup
//! (`BuiltinProviderEditor`'s API-key and sign-in paths), the custom endpoint `ProviderEditor`
//! and the remove confirmation, with the reply routing for each.

use aiden_provider_prefs::types::Provider;
use aiden_ui::components::button::{Button, Size};
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, alert_dialog, dialog, dialog_footer,
};
use aiden_ui::components::settings::{Chrome, settings_disclosure};
use aiden_ui::components::text::callout;
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, row, text};

use crate::Look;
use crate::host::{
    BuiltinSetupUi, EditorUi, KeyDialogUi, LocalDialogUi, ProvidersHost, ProvidersLoad, ProvidersReply,
    ProvidersRequest, RemoveUi, RequestId, Runtime,
};

/// Element keys.
pub const KEY_DIALOG: &str = "provider-key-dialog";
pub const KEY_INPUT: &str = "provider-key-input";
pub const LOCAL_DIALOG: &str = "local-provider-dialog";
pub const BUILTIN_DIALOG: &str = "builtin-provider-dialog";
pub const BUILTIN_KEY_INPUT: &str = "builtin-provider-key";
pub const EDITOR_DIALOG: &str = "provider-editor";
pub const EDITOR_NAME: &str = "provider-editor-name";
pub const EDITOR_URL: &str = "provider-editor-url";
pub const EDITOR_KEY: &str = "provider-editor-key";
pub const EDITOR_AUTH: &str = "provider-editor-auth";
pub const REMOVE_DIALOG: &str = "provider-remove-dialog";
const KEY_DESCRIPTION: &str = "Your provider bills API usage. Aiden checks the key without sending a chat message and stores accepted keys encrypted on this device.";

fn open_state() -> DialogState {
    let mut s = DialogState::new();
    s.open = true;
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
    if method == Some("api_key") && (provider.id == "openai" || provider.id == "anthropic") {
        s.providers_ui_mut().key_dialog = Some(KeyDialogUi {
            provider_id: provider.id.clone(),
            key: TextEdit::default().secure(),
            dialog: open_state(),
            ..KeyDialogUi::default()
        });
        tx.focus(KEY_INPUT, true);
        return;
    }
    open_builtin_setup(s, provider, method, tx);
}

/// `openBuiltinSetup`: Pi's setup for one built-in provider.
pub fn open_builtin_setup<H: ProvidersHost>(s: &mut H, provider: &Provider, method: Option<&str>, tx: &mut Tx) {
    let methods = provider
        .auth_methods
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|m| m.get("type").and_then(|t| t.as_str()).map(str::to_owned)).collect::<Vec<_>>())
        .unwrap_or_default();
    let method = method.map(str::to_owned).or_else(|| methods.first().cloned()).unwrap_or_else(|| "api_key".into());
    let key_first = method == "api_key";
    s.providers_ui_mut().builtin = Some(BuiltinSetupUi {
        provider: provider.clone(),
        method,
        key: TextEdit::default().secure(),
        dialog: open_state(),
        ..BuiltinSetupUi::default()
    });
    if key_first {
        tx.focus(BUILTIN_KEY_INPUT, true);
    }
}

/// `LocalProviderDialog` for a runtime. Opening checks nothing.
pub fn open_local<H: ProvidersHost>(s: &mut H, runtime: Runtime, _tx: &mut Tx) {
    s.providers_ui_mut().local_dialog = Some(LocalDialogUi {
        runtime,
        draft: None,
        discover: None,
        save: None,
        error: None,
        advanced_open: false,
        dialog: open_state(),
    });
}

/// `addCustom("custom")`: the editor for a new endpoint.
pub fn open_custom_editor<H: ProvidersHost>(s: &mut H, opener: Option<&str>, tx: &mut Tx) {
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
    let ui = EditorUi {
        name: TextEdit::new(provider.label.clone()),
        base_url: TextEdit::new(provider.base_url.clone()),
        api_key: TextEdit::default().secure(),
        use_key: provider.needs_key,
        models: provider.models.clone(),
        model_metadata: provider.model_metadata.clone().unwrap_or_default(),
        provider,
        dialog: open_state(),
        return_focus: opener.map(str::to_owned),
        ..EditorUi::default()
    };
    s.providers_ui_mut().editor = Some(ui);
    tx.focus(EDITOR_NAME, true);
}

/// The remove confirmation for a custom provider.
pub fn open_remove<H: ProvidersHost>(s: &mut H, provider: Provider, _tx: &mut Tx) {
    s.providers_ui_mut().remove = Some(RemoveUi { provider, dialog: open_state(), ..RemoveUi::default() });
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
    if d.pending.is_some() {
        return;
    }
    let provider_id = d.provider.id.clone();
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

fn editor_draft(e: &EditorUi) -> Provider {
    let mut p = e.provider.clone();
    p.label = e.name.text.trim().to_owned();
    p.base_url = e.base_url.text.trim().to_owned();
    p.needs_key = e.use_key;
    p.models = e.models.clone();
    p.model_metadata = (!e.model_metadata.is_empty()).then(|| e.model_metadata.clone());
    if p.default_model.as_ref().is_none_or(|d| !p.models.contains(d)) {
        p.default_model = p.models.first().cloned();
    }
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
    }
}

fn save_editor<H: ProvidersHost>(s: &mut H) {
    let Some(e) = s.providers_ui().editor.as_ref() else { return };
    if e.discover.is_some() || e.save.is_some() {
        return;
    }
    if e.stale {
        if let Some(e) = s.providers_ui_mut().editor.as_mut() {
            e.notice = Some(("Connection settings changed. Discover models again before saving.".into(), true));
        }
        return;
    }
    let (provider, api_key) = (editor_draft(e), editor_key(e));
    let id = s.request(ProvidersRequest::Save { provider, api_key });
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        e.save = Some(id);
        e.dialog.busy = true;
    }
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
    let ui = s.providers_ui();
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
    match reply {
        ProvidersReply::Provider(Ok(provider)) => {
            s.providers_ui_mut().key_dialog = None;
            saved_connection(s, &provider);
            tx.focus(crate::page::CONNECT_KEY, false);
        }
        ProvidersReply::Provider(Err(e)) => {
            if let Some(d) = s.providers_ui_mut().key_dialog.as_mut() {
                d.pending = None;
                d.dialog.busy = false;
                d.error = Some(if e.is_empty() { "Couldn’t validate the API key.".into() } else { e });
            }
        }
        _ => {}
    }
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
            s.providers_ui_mut().builtin = None;
            s.refetch_providers();
            s.providers_ui_mut().chooser_open = false;
            if crate::available_chat_model(&provider, s.hidden_models(), s.gemini_usage_scope()).is_some() {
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
            match found {
                Ok(f) if f.models.is_empty() => {
                    e.notice = Some(("Endpoint reached, but no models were found. Load one in the server, then discover models again.".into(), true));
                }
                Ok(f) => {
                    let n = f.models.len();
                    e.models = f.models;
                    e.model_metadata = crate::merge_discovered_model_metadata(f.model_metadata, &e.model_metadata);
                    e.stale = false;
                    e.notice =
                        Some((format!("{n} model{} found. Save to use them.", if n == 1 { "" } else { "s" }), false));
                }
                Err(err) => e.notice = Some((format!("Couldn't reach this endpoint: {err}"), true)),
            }
        }
        ProvidersReply::Provider(saved) if s.providers_ui().editor.as_ref().and_then(|e| e.save) == Some(id) => {
            match saved {
                Ok(_) => {
                    s.refetch_providers();
                    close_editor(s, tx);
                }
                Err(err) => {
                    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
                        e.save = None;
                        e.dialog.busy = false;
                        e.notice = Some((format!("Couldn't save provider: {err}"), true));
                    }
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

fn key_dialog_view<H: ProvidersHost + 'static>(d: &KeyDialogUi, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let title = format!("Connect {}", if d.provider_id == "openai" { "OpenAI" } else { "Anthropic" });
    let busy = d.pending.is_some();
    let mut body =
        col().gap(12.0).child(col().gap(6.0).child(text("API key").font(t.strong_plain).color(p.text)).child(input(
            KEY_INPUT,
            "API key",
            &d.key,
            |s: &mut H| &mut s.providers_ui_mut().key_dialog.get_or_insert_with(KeyDialogUi::default).key,
            "Paste your API key",
            (d.error.is_some(), busy),
            Focus {
                focused: d.key_focused,
                set: |s: &mut H, on| {
                    if let Some(d) = s.providers_ui_mut().key_dialog.as_mut() {
                        d.key_focused = on;
                    }
                },
            },
            p,
            t,
        )));
    if let Some(e) = &d.error {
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

fn builtin_view<H: ProvidersHost + 'static>(d: &BuiltinSetupUi, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let busy = d.pending.is_some();
    let key_method = d.method == "api_key";
    let mut body = col().gap(12.0);
    if key_method {
        body = body.child(text("Your provider bills API usage.").font(t.small).color(p.text2)).child(
            col().gap(6.0).child(text("API key").font(t.strong_plain).color(p.text)).child(input(
                BUILTIN_KEY_INPUT,
                "API key",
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
            )),
        );
    } else if busy {
        body = body.child(text("Starting native provider setup…").font(t.small).color(p.text2).role("status"));
    }
    if let Some(e) = &d.error {
        body = body.child(alert("builtin-provider-error", e, look));
    }
    let footer = dialog_footer(
        DialogActions {
            key: BUILTIN_DIALOG,
            cancel_label: None,
            confirm_label: Some(if key_method { "Save key" } else { "Continue" }),
            confirm_hidden: false,
            confirm_disabled: key_method && d.key.text.trim().is_empty(),
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _| s.providers_ui_mut().builtin = None),
            on_confirm: Box::new(|s: &mut H, _| save_builtin(s)),
        },
        &d.dialog,
        p,
        t,
    );
    let title = format!("Set up {}", d.provider.label);
    dialog(
        DialogFrame {
            key: BUILTIN_DIALOG,
            title: &title,
            description: Some("Pi owns this provider's endpoint, models, credentials, and request transport."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &d.dialog,
        body,
        Some(footer),
        |s: &mut H, _| s.providers_ui_mut().builtin = None,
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
    let field = input(
        key,
        label,
        edit,
        access,
        placeholder,
        (false, e.save.is_some()),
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
    )
    .on_input_change(|s: &mut H, _| {
        if let Some(e) = s.providers_ui_mut().editor.as_mut() {
            e.stale = !e.models.is_empty();
        }
    });
    let mut c = col().gap(6.0).child(text(label).font(t.strong_plain).color(p.text)).child(field);
    if let Some(d) = description {
        c = c.child(text(d.to_owned()).font(t.small).color(p.text2).wrap());
    }
    c
}

fn set_editor_focus<H: ProvidersHost>(s: &mut H, key: &'static str, on: bool) {
    if let Some(e) = s.providers_ui_mut().editor.as_mut() {
        if on {
            e.focused = Some(key);
        } else if e.focused == Some(key) {
            e.focused = None;
        }
    }
}

fn editor_access(s: &mut impl ProvidersHost) -> &mut EditorUi {
    s.providers_ui_mut().editor.get_or_insert_with(EditorUi::default)
}

fn editor_view<H: ProvidersHost + 'static>(e: &EditorUi, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let discovering = e.discover.is_some();
    let auth_label = if e.use_key { "API key" } else { "No authentication" };
    let auth = aiden_ui::components::field::select_trigger(
        EDITOR_AUTH,
        "Authentication",
        auth_label,
        e.auth_open,
        (aiden_ui::components::field::SelectSize::Default, false),
        |s: &mut H| {
            let e = editor_access(s);
            e.auth_open = !e.auth_open;
        },
        p,
        t,
    );
    let mut auth_col = col().gap(6.0).child(text("Authentication").font(t.strong_plain).color(p.text)).child(auth);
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
                    }),
            );
        }
        auth_col = auth_col.child(options);
    }
    auth_col = auth_col.child(
        text(if e.use_key {
            "Send an API key with each request."
        } else {
            "The server accepts requests without a key."
        })
        .font(t.small)
        .color(p.text2),
    );
    let mut connection = col()
        .key("provider-editor-connection")
        .role("group")
        .label("Connection")
        .gap(16.0)
        .child(text("Connection").font(t.settings_group).color(p.text))
        .child(editor_input(EDITOR_NAME, "Name", &e.name, |s: &mut H| &mut editor_access(s).name, "", None, e, look))
        .child(editor_input(
            EDITOR_URL,
            "Base URL",
            &e.base_url,
            |s: &mut H| &mut editor_access(s).base_url,
            "https://api.example.com/v1",
            Some("Base address of an OpenAI- or Anthropic-compatible API."),
            e,
            look,
        ))
        .child(auth_col);
    if e.use_key {
        connection = connection.child(editor_input(
            EDITOR_KEY,
            "API key",
            &e.api_key,
            |s: &mut H| &mut editor_access(s).api_key,
            "Paste your API key",
            None,
            e,
            look,
        ));
    }
    let models_line = if e.models.is_empty() {
        format!(
            "No models loaded. Discover models after entering a valid endpoint{}.",
            if e.use_key { " and API key" } else { "" }
        )
    } else {
        e.models.join(", ")
    };
    connection = connection.child(
        row()
            .items_center()
            .gap(12.0)
            .child(
                Button::new("provider-editor-discover", if discovering { "Discovering…" } else { "Discover models" })
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::REFRESH_CW)
                    .disabled(discovering)
                    .on_press(|s: &mut H, _| discover_models(s))
                    .build(p, t),
            )
            .child(text(models_line).font(t.small).color(p.text2).grow(1.0).min_w(0.0).wrap()),
    );
    if let Some((notice, error)) = &e.notice {
        let n = text(notice.clone())
            .key("provider-editor-notice")
            .font(t.small)
            .color(if *error { p.status(Tone::Red).ink } else { p.text2 })
            .wrap();
        connection = connection.child(if *error {
            n.role("alert")
        } else {
            n.role("status").live_region(rune::LiveRegion::Polite)
        });
    }
    let footer = dialog_footer(
        DialogActions {
            key: EDITOR_DIALOG,
            cancel_label: None,
            confirm_label: Some("Save"),
            confirm_hidden: false,
            confirm_disabled: e.name.text.trim().is_empty() || e.base_url.text.trim().is_empty(),
            confirm_destructive: false,
            on_cancel: Box::new(close_editor::<H>),
            on_confirm: Box::new(|s: &mut H, _| save_editor(s)),
        },
        &e.dialog,
        p,
        t,
    );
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
        connection,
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
    let mut body = col().child(
        text(format!("“{}” and its saved key will be removed.", r.provider.label))
            .font(t.regular)
            .color(p.text2)
            .wrap(),
    );
    if let Some(e) = &r.error {
        body = body.child(
            text(e.clone())
                .key("provider-remove-error")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .mt(8.0)
                .wrap(),
        );
    }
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
            on_cancel: Box::new(|s: &mut H, _| s.providers_ui_mut().remove = None),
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
            description: None,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        Some(body),
        footer,
        |s: &mut H, _| s.providers_ui_mut().remove = None,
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
    if let Some(d) = &ui.builtin {
        out.push(builtin_view::<H>(d, viewport, look));
    }
    if let Some(e) = &ui.editor {
        out.push(editor_view::<H>(e, viewport, look));
    }
    if let Some(r) = &ui.remove {
        out.push(remove_view::<H>(r, viewport, look));
    }
    out
}
