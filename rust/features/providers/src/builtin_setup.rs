//! Pi's own setup of a built-in provider (`BuiltinProviderEditor`): the choice of method, the API
//! key, and a sign-in's questions, links and progress.

use aiden_provider_prefs::helpers::asks_more_than_a_key;
use aiden_provider_prefs::types::Provider;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, field_error_key, input};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, SubmitOnEnter, dialog_footer_explained, dialog_submitting,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, settings_disclosure};
use rune::{El, TextEdit, Tx, col, row, text};

use crate::Look;
use crate::dialogs::{alert, open_state};
use crate::host::{
    BuiltinAuthPrompt, BuiltinAuthQuestion, BuiltinAuthUiEvent, BuiltinSetupUi, ProvidersHost, ProvidersReply,
    ProvidersRequest,
};

/// Element keys.
pub const BUILTIN_DIALOG: &str = "builtin-provider-dialog";
pub const BUILTIN_KEY_INPUT: &str = "builtin-provider-key";
/// The answer to a sign-in's question.
pub const BUILTIN_AUTH_ANSWER: &str = "builtin-provider-auth-answer";
const BUILTIN_OPEN_AUTH_URL: &str = "builtin-provider-open-auth-url";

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
    let chosen_method = method.map(str::to_owned);
    let method = chosen_method
        .clone()
        .or_else(|| interactive_methods(provider, None).into_iter().next().map(|(id, _)| id))
        .unwrap_or_else(|| "api_key".into());
    let focus = s.providers_ui_mut().take_editor_focus(opener);
    s.providers_ui_mut().builtin = Some(BuiltinSetupUi {
        provider: provider.clone(),
        method,
        chosen_method,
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

/// `interactiveMethods`: how `provider` can be set up here, as `(type, label)`.
fn interactive_methods(provider: &Provider, chosen: Option<&str>) -> Vec<(String, String)> {
    let Some(methods) = provider.auth_methods.as_ref().and_then(|methods| methods.as_array()) else {
        // A record without the list still takes a key.
        let method = chosen.unwrap_or("api_key");
        return vec![(method.to_owned(), if method == "api_key" { "API key" } else { "Continue" }.to_owned())];
    };
    methods
        .iter()
        .filter(|method| method.get("canLogin").and_then(|can| can.as_bool()) != Some(false))
        .filter_map(|method| {
            let id = method.get("type").and_then(|id| id.as_str())?;
            let label = method.get("label").and_then(|label| label.as_str()).filter(|label| !label.is_empty());
            Some((id.to_owned(), label.unwrap_or(if id == "api_key" { "API key" } else { "Continue" }).to_owned()))
        })
        .filter(|(id, _)| chosen.is_none_or(|chosen| chosen == id))
        .collect()
}

const CONTINUING: &str = "Continuing native provider setup…";

impl BuiltinSetupUi {
    /// Whether the key is typed right here. A provider that needs more than a key asks for it with the
    /// questions of a sign-in.
    fn types_key(&self) -> bool {
        self.method == "api_key" && !asks_more_than_a_key(&self.provider.id)
    }
}

/// `respond`: answers the sign-in's question with `value`.
fn respond<H: ProvidersHost>(s: &mut H, value: String) {
    let Some(d) = s.providers_ui_mut().builtin.as_mut() else { return };
    if d.auth_prompt.take().is_none() {
        return;
    }
    let provider_id = d.provider.id.clone();
    d.auth_answer = TextEdit::default();
    d.auth_status = Some(CONTINUING.to_owned());
    // The app puts the question back when the answer did not reach the sign-in.
    let _ = s.request(ProvidersRequest::RespondBuiltinAuth { provider_id, value });
}

fn save_builtin<H: ProvidersHost>(s: &mut H) {
    let Some(d) = s.providers_ui().builtin.as_ref() else { return };
    let provider_id = d.provider.id.clone();
    if let Some(prompt) = &d.auth_prompt {
        let answer = d.auth_answer.text.trim().to_owned();
        if prompt.accepts(&answer) {
            respond(s, answer);
        }
        return;
    }
    if d.pending.is_some() {
        return;
    }
    let key_method = d.types_key();
    let request = if key_method {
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
        // A sign-in waits for the person, so the dialog stays usable.
        d.dialog.busy = key_method;
    }
}

fn close_builtin<H: ProvidersHost>(s: &mut H) {
    let cancel_provider = s
        .providers_ui()
        .builtin
        .as_ref()
        .filter(|d| d.pending.is_some() && !d.types_key())
        .map(|d| d.provider.id.clone());
    s.providers_ui_mut().builtin = None;
    if let Some(provider_id) = cancel_provider {
        let _ = s.request(ProvidersRequest::CancelBuiltinAuth { provider_id });
    }
}

/// Applies a live sign-in event pushed by the host (`BuiltinProviderEditor` `onEvent`/`onPrompt`).
pub fn deliver_builtin_auth_event<H: ProvidersHost>(s: &mut H, event: BuiltinAuthUiEvent, tx: &mut Tx) {
    let Some(d) = s.providers_ui_mut().builtin.as_mut().filter(|d| d.provider.id == event.provider_id()) else {
        return;
    };
    match event {
        BuiltinAuthUiEvent::Progress { message, .. } | BuiltinAuthUiEvent::Info { message, .. } => {
            d.auth_status = Some(message);
        }
        BuiltinAuthUiEvent::AuthUrl { url, instructions, .. } => {
            d.auth_url = Some(url);
            d.auth_status = Some(instructions);
        }
        BuiltinAuthUiEvent::Prompt { prompt, .. } => {
            // A pasted redirect is a fallback for an open sign-in page; keep its link.
            if prompt.question != BuiltinAuthQuestion::ManualCode {
                d.auth_url = None;
            }
            // What to have ready for the questions of a set-up with a key stays beside them.
            if d.method != "api_key" || d.auth_status.as_deref() == Some(CONTINUING) {
                d.auth_status = None;
            }
            d.auth_answer = prompt.answer_edit();
            let focus = if matches!(prompt.question, BuiltinAuthQuestion::Select(_)) {
                auth_option_key(0)
            } else {
                BUILTIN_AUTH_ANSWER.to_owned()
            };
            d.auth_prompt = Some(prompt);
            tx.focus(focus, true);
        }
    }
}

/// Nothing is under way any more: back to the choice of method.
fn reset_auth(d: &mut BuiltinSetupUi) {
    d.pending = None;
    d.dialog.busy = false;
    d.auth_status = None;
    d.auth_url = None;
    d.auth_prompt = None;
    d.auth_answer = TextEdit::default();
    if !d.types_key() {
        d.started = false;
    }
}

pub(crate) fn builtin_done<H: ProvidersHost>(s: &mut H, reply: ProvidersReply) {
    let (provider, warning) = match reply {
        ProvidersReply::Provider(Ok(provider)) => (provider, None),
        ProvidersReply::KeyStored { provider, catalog_warning } => (provider, catalog_warning),
        ProvidersReply::Provider(Err(error)) => {
            if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                reset_auth(d);
                d.error = Some(error);
            }
            return;
        }
        _ => return,
    };
    let Some((allow_no_chat_model, scope)) =
        s.providers_ui().builtin.as_ref().map(|d| (d.allow_no_chat_model, d.gemini_scope.clone()))
    else {
        return;
    };
    if let Some(Err(error)) = scope.map(|scope| s.save_gemini_usage_scope(&scope)) {
        // The key is saved; the setup stays open so Save can try the access again.
        return builtin_done(s, ProvidersReply::Provider(Err(error)));
    }
    s.refetch_providers();
    if !provider.has_key || (!allow_no_chat_model && provider.models.is_empty()) {
        if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
            reset_auth(d);
            d.started = false;
            d.auth_status =
                Some(format!("{} is configured, but no usable chat model is available yet.", provider.label));
        }
        return;
    }
    let ui = s.providers_ui_mut();
    ui.builtin = None;
    ui.chooser_open = false;
    match warning.filter(|warning| !warning.is_empty()) {
        // `toast.warning`; `AppFeedback` has no warning tone.
        Some(warning) => s.toast(&warning, None),
        None => s.toast_success(&format!("{} is configured.", provider.label), None),
    }
}

fn auth_option_key(index: usize) -> String {
    format!("builtin-provider-auth-option-{index}")
}

/// The sign-in's question: its choices, or a field for the answer.
fn auth_question<H: ProvidersHost + 'static>(d: &BuiltinSetupUi, prompt: &BuiltinAuthPrompt, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    if let BuiltinAuthQuestion::Select(options) = &prompt.question {
        let mut choices = col()
            .role("group")
            .label(prompt.message.clone())
            .w_full()
            .gap(8.0)
            .child(text(prompt.message.clone()).font(t.small).color(p.text2).wrap());
        for (index, option) in options.iter().enumerate() {
            let id = option.id.clone();
            choices = choices.child(
                crate::codex::choice(auth_option_key(index), option, look)
                    .w_full()
                    .on_press(move |s: &mut H| respond(s, id.clone())),
            );
        }
        return choices;
    }
    let entry = input(
        BUILTIN_AUTH_ANSWER,
        &prompt.message,
        &d.auth_answer,
        |s: &mut H| &mut s.providers_ui_mut().builtin.get_or_insert_with(BuiltinSetupUi::default).auth_answer,
        prompt.placeholder.as_deref().unwrap_or_default(),
        (false, false),
        Focus {
            focused: d.auth_answer_focused,
            set: |s: &mut H, on| {
                if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                    d.auth_answer_focused = on;
                }
            },
        },
        p,
        t,
    );
    field("builtin-provider-auth-field", &prompt.message, None, entry, FieldLayout::Split, Chrome::Default, p, t)
}

/// The ways to set the provider up (`interactiveMethods`), with what each one means.
fn method_choices<H: ProvidersHost + 'static>(d: &BuiltinSetupUi, harness_ready: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let methods = interactive_methods(&d.provider, d.chosen_method.as_deref());
    if methods.is_empty() {
        return text(
            "This provider uses credentials Aiden discovers from your system or environment; there is no endpoint or manual credential configuration.",
        )
        .font(t.small)
        .color(p.text2)
        .wrap();
    }
    let hint = match d.chosen_method.as_deref() {
        Some("oauth") if d.provider.id == "openai" => {
            "OpenAI sign-in shares a random installation identifier with OpenAI. Your chats and workspace details are excluded."
        }
        Some("api_key") => "Your provider bills API usage.",
        _ => "Choose how to connect this provider.",
    };
    let mut choices = col().gap(8.0).child(text(hint).font(t.small).color(p.text2).wrap());
    for (index, (method, label)) in methods.into_iter().enumerate() {
        let key =
            if index == 0 { "builtin-provider-start".to_owned() } else { format!("builtin-provider-start-{method}") };
        choices = choices.child(
            Button::new(key, label)
                .variant(Variant::Muted)
                .disabled(d.pending.is_some() || !harness_ready)
                .on_press(move |s: &mut H, tx| start(s, &method, tx))
                .build(p, t)
                .w_full(),
        );
    }
    choices
}

/// `start`: the key field, or the provider's sign-in.
fn start<H: ProvidersHost>(s: &mut H, method: &str, tx: &mut Tx) {
    let Some(d) = s.providers_ui_mut().builtin.as_mut() else { return };
    reset_auth(d);
    method.clone_into(&mut d.method);
    d.started = true;
    d.error = None;
    if d.types_key() {
        tx.focus(BUILTIN_KEY_INPUT, false);
    } else {
        save_builtin(s);
    }
}

pub(crate) fn builtin_view<H: ProvidersHost + 'static>(
    host: &H,
    d: &BuiltinSetupUi,
    platform: aiden_core::Platform,
    viewport: (f32, f32),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let busy = d.pending.is_some();
    let key_method = d.types_key();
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
    if key_method && d.started {
        let key_input = input(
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
    } else if let Some(prompt) = &d.auth_prompt {
        body = body.child(auth_question::<H>(d, prompt, look));
    } else if !d.started {
        let mut choices = method_choices::<H>(d, harness_ready, look);
        if let Some(hint_text) = sign_in_hint {
            choices = choices.child(text(hint_text).font(t.small).color(p.text3).wrap());
        }
        body = body.child(choices);
    }
    let starting = d.started && !key_method && d.auth_prompt.is_none();
    let status = d.auth_status.as_deref().or_else(|| starting.then_some("Starting native provider setup…"));
    if let Some(status) = status {
        body = body.child(text(status.to_owned()).font(t.small).color(p.text3).role("status").wrap());
    }
    if let Some(auth_url) = &d.auth_url {
        let url_to_open = auth_url.clone();
        body = body.child(
            row().child(
                Button::new(BUILTIN_OPEN_AUTH_URL, "Open sign-in page")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .trailing_icon(&aiden_icons::lucide::EXTERNAL_LINK)
                    .on_press(move |s: &mut H, _| {
                        if let Err(err) = s.open_external(&url_to_open) {
                            s.toast_error(&err, None);
                        }
                    })
                    .build(p, t)
                    .press_on_return(),
            ),
        );
    }
    if let Some(e) = &d.error {
        body = body.child(alert(&field_error_key(BUILTIN_KEY_INPUT), e, look));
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
                "Off by default. Each custom connector still needs your approval in Settings → Skills & Connectors → Connectors on this device.",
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
    let answerable = d.auth_prompt.as_ref().filter(|prompt| !matches!(prompt.question, BuiltinAuthQuestion::Select(_)));
    let needs_confirm = (key_method && d.started) || answerable.is_some();
    let confirm_disabled = match answerable {
        Some(prompt) => !prompt.accepts(d.auth_answer.text.trim()),
        None => d.key.text.trim().is_empty(),
    };
    let asks_key = key_method && answerable.is_none_or(|prompt| prompt.question == BuiltinAuthQuestion::Secret);
    let blocked =
        confirm_disabled.then_some(if asks_key { "Enter an API key to save." } else { "Enter a value to continue." });
    let footer = dialog_footer_explained(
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
        blocked,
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
    let submit = SubmitOnEnter::new(|s: &mut H, _: &mut Tx| save_builtin(s));
    dialog_submitting(
        (needs_confirm && !confirm_disabled && !d.dialog.busy).then_some(submit),
        None,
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
