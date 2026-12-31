//! Step 2 (`Connect your AI`) inline provider selector and Google Gemini access dialog
//! extracted from [`crate::view`] to keep both files concise and within hygiene limits.

use aiden_provider_prefs::pi_provider_display::resolve_provider_icon_slug;
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::copy::local_computer_noun;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards};
use aiden_ui::components::field::{Focus, input, input_submitting};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::text::BadgeColor;
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use rune::{El, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{OnboardingHost, ProvidersState};
use crate::machine::{self, Step};
use crate::provider::{
    OnboardingProviderChoice, TAILSCALE_PLACEHOLDER_URL, can_configure_onboarding_builtin_provider,
    interactive_auth_methods, is_antigravity_provider, is_onboarding_builtin_provider_ready, make_onboarding_provider,
    onboarding_builtin_provider_setup_label,
};
use crate::view::{
    CHATGPT_SIGN_IN_KEY, CHECK_SERVER_BUTTON_KEY, GOOGLE_ACCESS_DIALOG_KEY, GOOGLE_REPAIR_KEY, GOOGLE_SCOPE_ERROR_KEY,
    GOOGLE_SCOPE_KEY, HOSTED_API_KEY_INPUT_KEY, INLINE_AUTH_INPUT_KEY, INLINE_AUTH_SUBMIT_KEY, MORE_PROVIDERS_KEY,
    OTHER_KEY, PROVIDER_SEARCH_KEY, SERVER_URL_INPUT_KEY, TTS_PRIVACY_KEY, VALIDATE_KEY_BUTTON_KEY, copy, step_heading,
};

fn provider_search_access<H: OnboardingHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.onboarding_ui_mut().provider_search
}

fn set_provider_search_focus<H: OnboardingHost>(host: &mut H, on: bool) {
    host.onboarding_ui_mut().provider_search_focused = on;
}

fn hosted_api_key_access<H: OnboardingHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.onboarding_ui_mut().api_key
}

fn set_hosted_api_key_focus<H: OnboardingHost>(host: &mut H, on: bool) {
    host.onboarding_ui_mut().api_key_focused = on;
}

fn submit_hosted_api_key<H: OnboardingHost>(host: &mut H, _tx: &mut Tx) {
    if let Some(choice @ (OnboardingProviderChoice::Anthropic | OnboardingProviderChoice::OpenAiKey)) =
        host.onboarding_ui().provider_choice
    {
        machine::validate_hosted_api_key(host, choice, true);
    }
}

fn server_url_access<H: OnboardingHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.onboarding_ui_mut().base_url
}

fn set_server_url_focus<H: OnboardingHost>(host: &mut H, on: bool) {
    host.onboarding_ui_mut().base_url_focused = on;
}

fn submit_server_url<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    if host.onboarding_ui().provider_choice.is_some_and(OnboardingProviderChoice::is_endpoint) {
        machine::next(host, tx);
    }
}

fn inline_auth_input_access<H: OnboardingHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.onboarding_ui_mut().inline_auth.get_or_insert_with(crate::host::InlineBuiltinAuth::default).input
}

fn set_inline_auth_input_focus<H: OnboardingHost>(host: &mut H, on: bool) {
    if let Some(auth) = host.onboarding_ui_mut().inline_auth.as_mut() {
        auth.input_focused = on;
    }
}

fn submit_inline_auth_input<H: OnboardingHost>(host: &mut H, _tx: &mut Tx) {
    machine::submit_inline_auth_input(host);
}

fn toggle_privacy<H: OnboardingHost>(host: &mut H) {
    let ui = host.onboarding_ui_mut();
    ui.privacy_open = !ui.privacy_open;
}

/// A provider's logo at `size`, or its initial when Aiden has no logo for it (`ProviderIcon`).
fn provider_glyph(provider_id: &str, label: &str, size: f32, p: &aiden_ui::Pal) -> El {
    resolve_provider_icon_slug(provider_id, None)
        .and_then(|slug| aiden_ui::components::marks::provider_icon(slug, size, p))
        .unwrap_or_else(|| {
            let initial: String = label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            text(initial).font(rune::TextStyle::new(11.0, 600.0)).color(p.text)
        })
}

/// The 28 pt raised tile a choice card draws its glyph on.
fn mark_box(glyph: El, p: &aiden_ui::Pal) -> El {
    let tile = el().size(28.0, 28.0).radius(RADII.menu).fill(p.popover).items_center().justify_center().a11y_hidden();
    p.apply_shadows(tile, p.elevation.control).child(glyph)
}

/// A choice card and, while it is chosen, the panel under it.
struct ChoiceCardParts {
    card: El,
    body: Option<El>,
}

/// `grid grid-cols-2 grid-flow-row-dense gap-2 max-[560px]:grid-cols-1`: cards fill the columns in
/// order and an open card's panel takes the whole row below it.
fn choice_grid(cards: Vec<ChoiceCardParts>, viewport_w: f32) -> El {
    let columns = if viewport_w <= 560.0 { 1 } else { 2 };
    let mut grid = col().w_full().gap(8.0);
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let mut line = row().w_full().equal_columns(columns).gap(8.0);
        let mut panel = None;
        for part in cards.by_ref().take(columns) {
            line = line.child(part.card);
            panel = panel.or(part.body);
        }
        grid = grid.child(line).children(panel);
    }
    grid
}

/// A group of choice cards under its heading.
fn choice_group(heading: &str, grid: El, look: &Look) -> El {
    let title = text(heading.to_owned()).role("heading").level(3).font(look.t.small_strong).color(look.p.text3).px(4.0);
    col().w_full().gap(6.0).child(title).child(grid)
}

/// Chooses `choice`, or takes the choice back when it is chosen already.
fn toggle_choice<H: OnboardingHost>(choice: OnboardingProviderChoice) -> impl Fn(&mut H, &mut Tx) {
    move |s: &mut H, tx: &mut Tx| {
        let next = (s.onboarding_ui().provider_choice != Some(choice)).then_some(choice);
        machine::select_provider_choice(s, next, tx);
    }
}

#[allow(clippy::too_many_arguments, reason = "mirrors ProviderChoiceCard props directly")]
fn provider_choice_card<H: OnboardingHost + 'static>(
    key: String,
    icon_provider_id: Option<&str>,
    title: &str,
    description: &str,
    selected: bool,
    ready: bool,
    disabled: bool,
    on_press: impl Fn(&mut H, &mut Tx) + 'static,
    expanded_body: Option<El>,
    look: &Look,
) -> ChoiceCardParts {
    let (p, t) = (&look.p, &look.t);
    let aria = format!("{title} {description}");
    let glyph = match icon_provider_id {
        Some(id) => provider_glyph(id, title, 16.0, p),
        None => icon(&aiden_icons::lucide::NETWORK, 16.0).color(p.text),
    };
    let mut header_row = row()
        .key(key)
        .role("button")
        .label(aria)
        .checked(selected)
        .focusable(!disabled)
        .focus_default(p)
        .min_w(0.0)
        .items_center()
        .gap(10.0)
        .button_shape()
        .fill(if selected { p.control } else { p.well })
        .hover_fill(p.control)
        .px(12.0)
        .py(8.0)
        .child(mark_box(glyph, p))
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(text(title.to_owned()).font(t.small_strong).color(p.text).truncate())
                .child(text(description.to_owned()).font(t.small).color(p.text2).truncate()),
        );
    let check = |size: f32| icon(&aiden_icons::lucide::CHECK, size).a11y_hidden();
    header_row = header_row.child(if ready && !selected {
        let green = p.status(Tone::Green);
        el().size(20.0, 20.0)
            .circle()
            .fill(green.surface)
            .items_center()
            .justify_center()
            .child(check(12.0).color(green.ink))
    } else {
        // The check keeps its place while the card is not chosen.
        check(16.0).color(p.accent_text).opacity(if selected { 1.0 } else { 0.0 })
    });
    if disabled {
        header_row = header_row.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    } else {
        header_row = header_row.on_press(on_press);
    }

    let body = expanded_body
        .filter(|_| selected)
        .map(|body| col().w_full().radius(RADII.card).fill(p.well).padding(12.0).child(body));
    ChoiceCardParts { card: header_row, body }
}

fn green_status_banner(message: String, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let green = p.status(Tone::Green);
    row()
        .role("status")
        .w_full()
        .items_center()
        .gap(8.0)
        .radius(RADII.control)
        .fill(green.surface)
        .px(12.0)
        .py(8.0)
        .child(icon(&aiden_icons::lucide::CHECK, 14.0).color(green.ink).a11y_hidden())
        .child(text(message).font(t.small).color(green.ink).wrap())
}

fn render_hosted_key_controls<H: OnboardingHost + 'static>(
    host: &H,
    choice: OnboardingProviderChoice,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let verified = machine::active_validated_hosted(ui, choice);
    let key_empty = ui.api_key.text.trim().is_empty();
    let key_input = input_submitting(
        HOSTED_API_KEY_INPUT_KEY,
        copy::API_KEY_LABEL,
        &ui.api_key,
        hosted_api_key_access::<H>,
        copy::API_KEY_PLACEHOLDER,
        (machine::active_provider_error(ui).is_some(), ui.saving),
        Focus { focused: ui.api_key_focused, set: set_hosted_api_key_focus::<H> },
        Some(submit_hosted_api_key::<H>),
        p,
        t,
    )
    .grow(1.0)
    .min_w(0.0);
    let validate_label = if ui.discovering { copy::VALIDATING } else { copy::VALIDATE_KEY };
    let validate_btn = Button::new(VALIDATE_KEY_BUTTON_KEY, validate_label)
        .variant(Variant::Muted)
        .size(Size::Small)
        .disabled(ui.saving || key_empty)
        .on_press(move |s: &mut H, _tx: &mut Tx| machine::validate_hosted_api_key(s, choice, false))
        .build(p, t);
    let mut body =
        col().w_full().gap(8.0).child(row().w_full().items_center().gap(8.0).child(key_input).child(validate_btn));
    if let Some(validated) = verified {
        let count = validated.provider.models.len();
        let plural = if count == 1 { "" } else { "s" };
        body = body.child(green_status_banner(format!("Key verified — {count} model{plural} available."), p, t));
    }
    body
}

fn render_endpoint_controls<H: OnboardingHost + 'static>(
    host: &H,
    choice: OnboardingProviderChoice,
    providers: &[Provider],
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let (aria_label, placeholder) = if choice == OnboardingProviderChoice::Tailscale {
        (copy::TAILSCALE_URL_LABEL, TAILSCALE_PLACEHOLDER_URL.to_owned())
    } else {
        let draft_url =
            make_onboarding_provider(choice, "", providers).map(|d| d.base_url).unwrap_or_else(|| match choice {
                OnboardingProviderChoice::Ollama => "http://127.0.0.1:11434/v1".to_owned(),
                _ => "http://127.0.0.1:1234/v1".to_owned(),
            });
        (copy::SERVER_URL_LABEL, draft_url)
    };
    let url_input = input_submitting(
        SERVER_URL_INPUT_KEY,
        aria_label,
        &ui.base_url,
        server_url_access::<H>,
        &placeholder,
        (machine::active_provider_error(ui).is_some(), ui.saving || ui.checking_server),
        Focus { focused: ui.base_url_focused, set: set_server_url_focus::<H> },
        Some(submit_server_url::<H>),
        p,
        t,
    )
    .grow(1.0)
    .min_w(0.0);
    let check_disabled = ui.saving
        || ui.checking_server
        || (choice == OnboardingProviderChoice::Tailscale && ui.base_url.text.trim().is_empty());
    let check_label = if ui.checking_server { copy::CHECKING_SERVER } else { copy::CHECK_SERVER };
    let check_btn = Button::new(CHECK_SERVER_BUTTON_KEY, check_label)
        .variant(Variant::Muted)
        .size(Size::Small)
        .disabled(check_disabled)
        .on_press(move |s: &mut H, _tx: &mut Tx| machine::check_endpoint_server(s, choice))
        .build(p, t);
    let mut body =
        col().w_full().gap(8.0).child(row().w_full().items_center().gap(8.0).child(url_input).child(check_btn));
    if let Some(found) = machine::active_local_server_models(ui, choice) {
        let plural = if found.count == 1 { "" } else { "s" };
        body =
            body.child(green_status_banner(format!("Server reachable — {} model{plural} found.", found.count), p, t));
    }
    body
}

/// The choices of a sign-in's question.
fn inline_auth_choices<H: OnboardingHost + 'static>(
    options: &[crate::host::InlineAuthOption],
    message: &str,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut choices = col()
        .role("group")
        .label(message.to_owned())
        .w_full()
        .gap(8.0)
        .child(text(message.to_owned()).font(t.small).color(p.text2).wrap());
    for (index, option) in options.iter().enumerate() {
        let id = option.id.clone();
        choices = choices.child(
            Button::new(crate::view::inline_auth_option_key(index), option.label.clone())
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |s: &mut H, _tx: &mut Tx| machine::respond_inline_auth(s, &id))
                .build(p, t)
                .w_full(),
        );
        if let Some(description) = &option.description {
            choices = choices.child(text(description.clone()).font(t.small).color(p.text3).wrap());
        }
    }
    choices
}

fn render_active_inline_auth<H: OnboardingHost + 'static>(
    auth: &crate::host::InlineBuiltinAuth,
    ui: &crate::host::OnboardingUi,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut body = col().w_full().gap(8.0);
    if let (Some(prompt_msg), crate::host::InlineAuthQuestion::Select(options)) = (&auth.prompt_message, &auth.question)
    {
        body = body.child(inline_auth_choices::<H>(options, prompt_msg, look));
    } else if let Some(prompt_msg) = &auth.prompt_message {
        let placeholder = auth.prompt_placeholder.as_deref().unwrap_or_default();
        let field_label = if auth.types_key() { copy::API_KEY_LABEL } else { prompt_msg.as_str() };
        let auth_input = input_submitting(
            INLINE_AUTH_INPUT_KEY,
            field_label,
            &auth.input,
            inline_auth_input_access::<H>,
            placeholder,
            (machine::active_provider_error(ui).is_some(), auth.responding || ui.saving),
            Focus { focused: auth.input_focused, set: set_inline_auth_input_focus::<H> },
            Some(submit_inline_auth_input::<H>),
            p,
            t,
        )
        .w_full();
        let submit_label = if auth.responding { copy::SUBMITTING } else { copy::SUBMIT };
        let can_submit = !ui.saving && auth.can_submit();
        body = body.child(text(prompt_msg.clone()).font(t.small_strong).color(p.text).wrap()).child(auth_input).child(
            row()
                .w_full()
                .justify_end()
                .gap(6.0)
                .child(
                    Button::new("onboarding-inline-auth-cancel", "Cancel")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(auth.responding)
                        .on_press(|s: &mut H, _tx: &mut Tx| machine::cancel_active_inline_auth(s))
                        .build(p, t),
                )
                .child(
                    Button::new(INLINE_AUTH_SUBMIT_KEY, submit_label)
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(!can_submit)
                        .on_press(|s: &mut H, _tx: &mut Tx| machine::submit_inline_auth_input(s))
                        .build(p, t),
                ),
        );
    }
    if let Some(msg) = &auth.progress_message {
        body = body.child(text(msg.clone()).role("status").font(t.small).color(p.text2).wrap());
    }
    if let Some(url) = &auth.auth_url {
        let link = url.clone();
        body = body.child(
            row().items_center().gap(8.0).child(
                Button::new("onboarding-inline-auth-open-url", copy::OPEN_SIGN_IN_PAGE)
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .trailing_icon(&aiden_icons::lucide::EXTERNAL_LINK)
                    .on_press(move |s: &mut H, _tx: &mut Tx| {
                        if let Err(err) = s.open_external_url(&link) {
                            s.toast_error(&err, None);
                        }
                    })
                    .build(p, t),
            ),
        );
    }
    let answering =
        auth.prompt_message.is_some() && !matches!(auth.question, crate::host::InlineAuthQuestion::Select(_));
    if !auth.types_key() && !answering {
        body = body.child(
            row().justify_end().child(
                Button::new("onboarding-inline-auth-cancel", "Cancel")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|s: &mut H, _tx: &mut Tx| machine::cancel_active_inline_auth(s))
                    .build(p, t),
            ),
        );
    }
    body
}

/// What an OpenAI sign-in shares, beside the button that starts it (`OnboardingOpenAiLogin`). It stays
/// while a sign-in runs; the button waits while one starts, while the step saves, and as long as OpenAI
/// has no account to sign in to.
fn openai_sign_in_row<H: OnboardingHost + 'static>(
    openai: Option<&Provider>,
    ui: &crate::host::OnboardingUi,
    viewport_w: f32,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let method = openai
        .and_then(|openai| interactive_auth_methods(openai).into_iter().find(|method| method.method_type == "oauth"));
    let starting = ui.inline_auth.as_ref().is_some_and(|auth| auth.provider_id == "openai" && auth.starting);
    let blocked = ui.saving || starting || method.is_none();
    let words = text(copy::OPENAI_SIGN_IN_DISCLOSURE).font(t.small).color(p.text2).wrap();
    let button = Button::new(CHATGPT_SIGN_IN_KEY, copy::OPENAI_SIGN_IN)
        .variant(Variant::Filled)
        .size(Size::Small)
        .disabled(blocked)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            if let Some(method) = &method {
                machine::start_builtin_auth(s, "openai", &method.method_type, &method.label, tx);
            }
        })
        .build(p, t);
    // `max-[520px]:flex-col`
    if viewport_w <= 520.0 {
        col().w_full().items_start().gap(12.0).child(words.w_full()).child(button)
    } else {
        row().w_full().items_center().gap(12.0).child(words.min_w(0.0).grow(1.0)).child(button)
    }
}

fn inline_builtin_auth_body<H: OnboardingHost + 'static>(host: &H, provider: &Provider, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let gemini_scope = host.onboarding_gemini_usage_scope();
    let avail = host.available_chat_model(provider);
    let is_ready = is_onboarding_builtin_provider_ready(provider, avail.as_deref(), gemini_scope.as_deref());
    let needs_google = machine::needs_google_chat_access(host, provider);
    let active_auth = ui.inline_auth.as_ref().filter(|a| a.provider_id == provider.id);
    let methods = interactive_auth_methods(provider);
    let is_ag = is_antigravity_provider(provider);
    let harness_ready = !is_ag || host.onboarding_harness_ready(&provider.id);

    let mut body = col().key(format!("onboarding-inline-auth-{}", provider.id)).w_full().gap(8.0);

    if is_ag && let Some(section) = host.onboarding_harness_runtime_section(&provider.id, &provider.label, look) {
        body = body.child(section);
    }

    if is_ready && active_auth.is_none() {
        let count = provider.models.len();
        let plural = if count == 1 { "" } else { "s" };
        body = body.child(green_status_banner(format!("Connected — {count} model{plural} available."), p, t));
    }

    if needs_google && active_auth.is_none() {
        let google = provider.clone();
        body = body.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .radius(RADII.control)
                .fill(p.popover)
                .px(12.0)
                .py(10.0)
                .child(
                    text("Your saved Google key is limited to voice transcription. Allow Gemini chat models to use it here.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new(GOOGLE_REPAIR_KEY, "Review chat access")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(ui.saving)
                        .on_press(move |s: &mut H, tx: &mut Tx| machine::repair_connection(s, &google, tx))
                        .build(p, t),
                ),
        );
    }

    if let Some(auth) = active_auth {
        body = body.child(render_active_inline_auth::<H>(auth, ui, look));
    } else if !methods.is_empty() {
        if !is_ready && !needs_google {
            body = body.child(
                text(format!(
                    "Choose how you want to connect {}. Credentials stay encrypted on this computer.",
                    provider.label
                ))
                .font(t.small)
                .color(p.text2)
                .wrap(),
            );
        }
        let mut method_row = row().w_full().flex_wrap().gap(8.0);
        for method in methods {
            let pid = provider.id.clone();
            let mtype = method.method_type.clone();
            let mlabel = method.label.clone();
            let key = format!("onboarding-builtin-method-{}-{}", provider.id, method.method_type);
            method_row = method_row.child(
                Button::new(key, method.label)
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .disabled(ui.saving || !harness_ready)
                    .on_press(move |s: &mut H, tx: &mut Tx| {
                        machine::start_builtin_auth(s, &pid, &mtype, &mlabel, tx);
                    })
                    .build(p, t),
            );
        }
        body = body.child(method_row);
        if is_ag && let Some(hint) = host.onboarding_harness_sign_in_hint(&provider.id) {
            body = body.child(text(hint).key("onboarding-harness-sign-in-hint").font(t.small).color(p.text3).wrap());
        }
    } else if !is_ready {
        body = body.child(
            text(format!(
                "{} uses credentials from your local environment. Set them up and reopen Providers in Settings anytime.",
                provider.label
            ))
            .font(t.small)
            .color(p.text2)
            .wrap(),
        );
    }

    body
}

pub(crate) fn provider_step<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let computer = local_computer_noun(host.platform());
    let gemini_scope = host.onboarding_gemini_usage_scope();
    let viewport_w = host.viewport().0;
    let privacy_chevron =
        if ui.privacy_open { &aiden_icons::lucide::CHEVRON_UP } else { &aiden_icons::lucide::CHEVRON_DOWN };

    let mut header = row()
        .w_full()
        .items_start()
        .justify_between()
        .gap(8.0)
        .child(step_heading(Step::Provider, copy::PROVIDER_TITLE, Some(copy::PROVIDER_BODY), look))
        .child(
            Button::new(OTHER_KEY, copy::OTHER)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .content(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(text(copy::OTHER).font(t.button).color(p.text2).nowrap())
                        .child(icon(privacy_chevron, 14.0).color(p.text3).a11y_hidden()),
                )
                .expanded(ui.privacy_open)
                .on_press(|s: &mut H, _tx: &mut Tx| toggle_privacy(s))
                .build(p, t),
        );

    let mut step = col().key("onboarding-step-provider").w_full().min_w(0.0).gap(12.0);
    if ui.privacy_open {
        header = col().w_full().gap(8.0).child(header).child(
            col()
                .key("onboarding-privacy-notes")
                .w_full()
                .radius(RADII.card)
                .fill(p.well)
                .px(14.0)
                .py(10.0)
                .gap(6.0)
                .child(
                    text(copy::tts_privacy(computer)).key(TTS_PRIVACY_KEY).font(t.small.lh(20.0)).color(p.text2).wrap(),
                )
                .child(text(copy::PROMPT_CACHE).font(t.small.lh(20.0)).color(p.text2).wrap())
                .child(text(copy::IMAGE_KEYS).font(t.small.lh(20.0)).color(p.text2).wrap()),
        );
    }
    step = step.child(header);

    match host.onboarding_providers() {
        ProvidersState::Loading => {
            step = step.child(text("Loading provider catalog…").role("status").font(t.small).color(p.text2));
        }
        ProvidersState::Failed => {
            step = step.child(
                row()
                    .role("alert")
                    .items_center()
                    .gap(8.0)
                    .child(text(copy::PROVIDERS_LOAD_FAILED).font(t.small).color(p.text))
                    .child(
                        Button::new("onboarding-providers-retry", copy::TRY_AGAIN)
                            .size(Size::Small)
                            .on_press(|s: &mut H, _tx: &mut Tx| s.reload_providers())
                            .build(p, t),
                    ),
            );
        }
        ProvidersState::Ready(providers) => {
            // Saved connections row (`data-onboarding-saved-connections`).
            let saved: Vec<&Provider> = providers
                .iter()
                .filter(|pr| {
                    if pr.id == "openai-codex" {
                        // Offered only while no OpenAI connection can chat (`showCodexQuickPick`).
                        return host.available_chat_model(pr).is_some()
                            && !providers
                                .iter()
                                .any(|other| other.id == "openai" && host.available_chat_model(other).is_some());
                    }
                    if pr.is_builtin == Some(true) {
                        return pr.has_key || pr.can_logout == Some(true);
                    }
                    if matches!(pr.id.as_str(), "custom:lmstudio" | "custom:ollama")
                        && pr.models.is_empty()
                        && !pr.needs_key
                    {
                        return false;
                    }
                    true
                })
                .collect();
            if !saved.is_empty() {
                let mut saved_row =
                    row().key("onboarding-saved-connections").w_full().flex_wrap().items_center().gap(6.0).child(
                        text(copy::SAVED_CONNECTIONS)
                            .role("heading")
                            .level(3)
                            .font(t.small_strong)
                            .color(p.text3)
                            .mr(4.0),
                    );
                for provider in saved {
                    let chosen = provider.clone();
                    let ready = host.available_chat_model(provider).is_some();
                    let review_google = !ready && machine::needs_google_chat_access(host, provider);
                    let (key, name, note) = if ready {
                        (format!("onboarding-use-{}", provider.id), copy::use_connection(&provider.label), "")
                    } else {
                        (
                            format!("onboarding-repair-{}", provider.id),
                            copy::repair_connection(review_google, &provider.label),
                            if review_google { " · Review" } else { " · Finish" },
                        )
                    };
                    let shown = format!("{}{note}", provider.label);
                    let content = row()
                        .items_center()
                        .gap(6.0)
                        .child(provider_glyph(&provider.id, &provider.label, 14.0, p).a11y_hidden())
                        .child(text(shown.clone()).font(t.button).color(p.text).nowrap());
                    saved_row = saved_row.child(
                        Button::new(key, shown)
                            .aria_label(name)
                            .variant(Variant::Filled)
                            .size(Size::Medium)
                            .padding(10.0)
                            .content(content)
                            .disabled(ui.saving)
                            .on_press(move |s: &mut H, tx: &mut Tx| {
                                if ready {
                                    machine::use_connection(s, &chosen, tx);
                                } else {
                                    machine::repair_connection(s, &chosen, tx);
                                }
                            })
                            .build(p, t),
                    );
                }
                step = step.child(saved_row);
            }

            let antigravity_provider = providers.iter().find(|pr| is_antigravity_provider(pr));
            let openai_builtin = providers.iter().find(|pr| pr.id == "openai" && pr.is_builtin == Some(true));

            // Group 1 — Sign in (ChatGPT + Google Antigravity)
            let chatgpt_selected = ui.provider_choice == Some(OnboardingProviderChoice::OpenAiSignIn);
            let chatgpt_connection = machine::chatgpt_ready_provider(host);
            let chatgpt_ready = chatgpt_connection.is_some();
            let chatgpt_body = chatgpt_selected.then(|| {
                let mut inner = col().w_full().gap(10.0);
                if let Some((_, model)) = &chatgpt_connection {
                    inner = inner.child(green_status_banner(format!("Connected and ready ({model})."), p, t));
                }
                inner = inner.child(openai_sign_in_row::<H>(openai_builtin, ui, viewport_w, look));
                if let Some(auth) = ui.inline_auth.as_ref().filter(|a| a.provider_id == "openai") {
                    inner = inner.child(render_active_inline_auth::<H>(auth, ui, look));
                }
                if let Some(codex_card) = host.onboarding_codex_card() {
                    inner = inner.child(codex_card(host, look));
                }
                inner
            });

            let mut sign_in = vec![provider_choice_card(
                "onboarding-choice-chatgpt".to_owned(),
                Some("openai-codex"),
                "ChatGPT",
                "Sign in with OpenAI or Codex",
                chatgpt_selected,
                chatgpt_ready,
                ui.saving,
                toggle_choice::<H>(OnboardingProviderChoice::OpenAiSignIn),
                chatgpt_body,
                look,
            )];

            if let Some(ag) = antigravity_provider {
                let ag_id = ag.id.clone();
                let ag_selected = ui.builtin_choice_id.as_deref() == Some(ag.id.as_str());
                let ag_avail = host.available_chat_model(ag);
                let ag_ready = is_onboarding_builtin_provider_ready(ag, ag_avail.as_deref(), gemini_scope.as_deref());
                let ag_can_config =
                    can_configure_onboarding_builtin_provider(ag, ag_avail.as_deref(), gemini_scope.as_deref());
                let ag_desc = onboarding_builtin_provider_setup_label(ag, ag_avail.as_deref(), gemini_scope.as_deref());
                let ag_body = ag_selected.then(|| inline_builtin_auth_body(host, ag, look));
                sign_in.push(provider_choice_card(
                    format!("onboarding-choice-{}", ag.id),
                    Some(&ag.id),
                    &ag.label,
                    ag_desc,
                    ag_selected,
                    ag_ready,
                    ui.saving || !ag_can_config,
                    move |s: &mut H, tx: &mut Tx| {
                        if s.onboarding_ui().builtin_choice_id.as_deref() == Some(ag_id.as_str()) {
                            machine::select_provider_choice(s, None, tx);
                        } else {
                            machine::select_builtin_provider(s, &ag_id);
                        }
                    },
                    ag_body,
                    look,
                ));
            }

            step = step.child(choice_group(copy::SIGN_IN_GROUP, choice_grid(sign_in, viewport_w), look));

            // Group 2 — API keys
            let anthropic_selected = ui.provider_choice == Some(OnboardingProviderChoice::Anthropic);
            let anthropic_ready = machine::active_validated_hosted(ui, OnboardingProviderChoice::Anthropic).is_some();
            let openai_key_selected = ui.provider_choice == Some(OnboardingProviderChoice::OpenAiKey);
            let openai_key_ready = machine::active_validated_hosted(ui, OnboardingProviderChoice::OpenAiKey).is_some();

            let mut api_keys = vec![
                provider_choice_card(
                    "onboarding-choice-anthropic".to_owned(),
                    Some("anthropic"),
                    "Anthropic API key",
                    "Use Claude with your API key",
                    anthropic_selected,
                    anthropic_ready,
                    ui.saving,
                    toggle_choice::<H>(OnboardingProviderChoice::Anthropic),
                    anthropic_selected
                        .then(|| render_hosted_key_controls(host, OnboardingProviderChoice::Anthropic, look)),
                    look,
                ),
                provider_choice_card(
                    "onboarding-choice-openai-key".to_owned(),
                    Some("openai"),
                    "OpenAI API key",
                    "Use GPT models with your API key",
                    openai_key_selected,
                    openai_key_ready,
                    ui.saving,
                    toggle_choice::<H>(OnboardingProviderChoice::OpenAiKey),
                    openai_key_selected
                        .then(|| render_hosted_key_controls(host, OnboardingProviderChoice::OpenAiKey, look)),
                    look,
                ),
            ];
            for featured_id in ["google", "openrouter"] {
                if let Some(pr) = providers.iter().find(|p| p.id == featured_id && p.is_builtin == Some(true)) {
                    let pid = pr.id.clone();
                    let selected = ui.builtin_choice_id.as_deref() == Some(pr.id.as_str());
                    let avail = host.available_chat_model(pr);
                    let ready = is_onboarding_builtin_provider_ready(pr, avail.as_deref(), gemini_scope.as_deref());
                    let can_config =
                        can_configure_onboarding_builtin_provider(pr, avail.as_deref(), gemini_scope.as_deref())
                            || machine::needs_google_chat_access(host, pr);
                    let desc = onboarding_builtin_provider_setup_label(pr, avail.as_deref(), gemini_scope.as_deref());
                    let body = selected.then(|| inline_builtin_auth_body(host, pr, look));
                    api_keys.push(provider_choice_card(
                        format!("onboarding-choice-{featured_id}"),
                        Some(&pr.id),
                        &pr.label,
                        desc,
                        selected,
                        ready,
                        ui.saving || !can_config,
                        move |s: &mut H, tx: &mut Tx| {
                            if s.onboarding_ui().builtin_choice_id.as_deref() == Some(pid.as_str()) {
                                machine::select_provider_choice(s, None, tx);
                            } else {
                                machine::select_builtin_provider(s, &pid);
                            }
                        },
                        body,
                        look,
                    ));
                }
            }
            step = step.child(choice_group(copy::API_KEYS_GROUP, choice_grid(api_keys, viewport_w), look));

            // Group 3 — Local & private models
            let lm_selected = ui.provider_choice == Some(OnboardingProviderChoice::LmStudio);
            let lm_ready = machine::active_local_server_models(ui, OnboardingProviderChoice::LmStudio).is_some();
            let ollama_selected = ui.provider_choice == Some(OnboardingProviderChoice::Ollama);
            let ollama_ready = machine::active_local_server_models(ui, OnboardingProviderChoice::Ollama).is_some();

            let local = vec![
                provider_choice_card(
                    "onboarding-choice-lmstudio".to_owned(),
                    Some("custom:lmstudio"),
                    "LM Studio",
                    "Use models running in LM Studio",
                    lm_selected,
                    lm_ready,
                    ui.saving,
                    toggle_choice::<H>(OnboardingProviderChoice::LmStudio),
                    lm_selected
                        .then(|| render_endpoint_controls(host, OnboardingProviderChoice::LmStudio, &providers, look)),
                    look,
                ),
                provider_choice_card(
                    "onboarding-choice-ollama".to_owned(),
                    Some("custom:ollama"),
                    "Ollama",
                    "Use models running in Ollama",
                    ollama_selected,
                    ollama_ready,
                    ui.saving,
                    toggle_choice::<H>(OnboardingProviderChoice::Ollama),
                    ollama_selected
                        .then(|| render_endpoint_controls(host, OnboardingProviderChoice::Ollama, &providers, look)),
                    look,
                ),
            ];
            step = step.child(choice_group(copy::LOCAL_GROUP, choice_grid(local, viewport_w), look));

            // Group 4 — More providers & custom endpoints
            let more_description = ui
                .builtin_choice_id
                .as_deref()
                .filter(|id| !matches!(*id, "openai" | "anthropic" | "google" | "openrouter"))
                .and_then(|id| providers.iter().find(|pr| pr.id == id && !is_antigravity_provider(pr)))
                .map_or_else(|| copy::MORE_PROVIDERS_DESC.to_owned(), |pr| format!("{} selected", pr.label));
            let more_trigger = row()
                .key(MORE_PROVIDERS_KEY)
                .role("button")
                .label(format!("{} {}", copy::MORE_PROVIDERS, more_description))
                .expanded(ui.more_providers_open)
                .focusable(!ui.saving)
                .focus_default(p)
                .w_full()
                .items_center()
                .gap(10.0)
                .button_shape()
                .fill(p.well)
                .hover_fill(p.control)
                .px(12.0)
                .py(8.0)
                .on_press(|s: &mut H| s.onboarding_ui_mut().more_providers_open ^= true)
                .child(mark_box(icon(&aiden_icons::lucide::BLOCKS, 16.0).color(p.text2), p))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .child(text(copy::MORE_PROVIDERS).font(t.small_strong).color(p.text).truncate())
                        .child(text(more_description).font(t.small).color(p.text2).truncate()),
                )
                .child(
                    icon(
                        if ui.more_providers_open {
                            &aiden_icons::lucide::CHEVRON_UP
                        } else {
                            &aiden_icons::lucide::CHEVRON_DOWN
                        },
                        16.0,
                    )
                    .color(p.text3)
                    .a11y_hidden(),
                );
            let mut more_section = col().w_full().gap(8.0).child(more_trigger);
            if ui.more_providers_open {
                let q = ui.provider_search.text.trim().to_lowercase();
                let matches_q = |terms: &[&str]| q.is_empty() || terms.iter().any(|t| t.to_lowercase().contains(&q));
                let search = input(
                    PROVIDER_SEARCH_KEY,
                    copy::SEARCH_PROVIDERS,
                    &ui.provider_search,
                    provider_search_access::<H>,
                    copy::SEARCH_PROVIDERS_PLACEHOLDER,
                    (false, ui.saving),
                    Focus { focused: ui.provider_search_focused, set: set_provider_search_focus::<H> },
                    p,
                    t,
                );
                let mut more = Vec::new();
                if matches_q(&["Tailscale custom model", "tailscale", "private"]) {
                    let ts_selected = ui.provider_choice == Some(OnboardingProviderChoice::Tailscale);
                    let ts_ready =
                        machine::active_local_server_models(ui, OnboardingProviderChoice::Tailscale).is_some();
                    more.push(provider_choice_card(
                        "onboarding-choice-tailscale".to_owned(),
                        Some("tailscale"),
                        "Tailscale custom model",
                        "Connect a private model server over your tailnet.",
                        ts_selected,
                        ts_ready,
                        ui.saving,
                        toggle_choice::<H>(OnboardingProviderChoice::Tailscale),
                        ts_selected.then(|| {
                            render_endpoint_controls(host, OnboardingProviderChoice::Tailscale, &providers, look)
                        }),
                        look,
                    ));
                }
                if matches_q(&["Other Custom Provider", "custom", "endpoint"]) {
                    let custom_selected = ui.provider_choice == Some(OnboardingProviderChoice::Custom);
                    let custom_ready =
                        ui.saved_custom_provider.as_ref().is_some_and(|pr| host.available_chat_model(pr).is_some());
                    let custom_body = custom_selected.then(|| {
                        let existing = ui.saved_custom_provider.clone();
                        let mut inner = col().w_full().gap(8.0);
                        if let Some(saved) = &ui.saved_custom_provider {
                            let count = saved.models.len();
                            let plural = if count == 1 { "" } else { "s" };
                            inner = inner.child(green_status_banner(
                                format!("{} connected — {count} model{plural} available.", saved.label),
                                p,
                                t,
                            ));
                        }
                        let label = if ui.saved_custom_provider.is_some() { "Edit…" } else { "Configure…" };
                        inner = inner.child(
                            row().child(
                                Button::new("onboarding-custom-configure", label)
                                    .variant(Variant::Muted)
                                    .size(Size::Small)
                                    .disabled(ui.saving)
                                    .on_press(move |s: &mut H, tx: &mut Tx| {
                                        s.open_onboarding_custom_provider(existing.clone(), tx);
                                    })
                                    .build(p, t),
                            ),
                        );
                        inner
                    });
                    more.push(provider_choice_card(
                        "onboarding-choice-custom".to_owned(),
                        None,
                        "Other Custom Provider",
                        "Connect any OpenAI- or Anthropic-compatible endpoint.",
                        custom_selected,
                        custom_ready,
                        ui.saving,
                        |s: &mut H, tx: &mut Tx| {
                            machine::select_provider_choice(s, Some(OnboardingProviderChoice::Custom), tx);
                            let existing = s.onboarding_ui().saved_custom_provider.clone();
                            s.open_onboarding_custom_provider(existing, tx);
                        },
                        custom_body,
                        look,
                    ));
                }
                let ag_id = antigravity_provider.map(|pr| pr.id.as_str());
                for pr in providers.iter().filter(|pr| {
                    if pr.is_builtin != Some(true) || matches!(pr.id.as_str(), "openai" | "openai-codex" | "anthropic")
                    {
                        return false;
                    }
                    if q.is_empty()
                        && (matches!(pr.id.as_str(), "google" | "openrouter") || ag_id == Some(pr.id.as_str()))
                    {
                        return false;
                    }
                    matches_q(&[&pr.label, &pr.id])
                }) {
                    let pid = pr.id.clone();
                    let selected = ui.builtin_choice_id.as_deref() == Some(pr.id.as_str());
                    let avail = host.available_chat_model(pr);
                    let ready = is_onboarding_builtin_provider_ready(pr, avail.as_deref(), gemini_scope.as_deref());
                    let can_config =
                        can_configure_onboarding_builtin_provider(pr, avail.as_deref(), gemini_scope.as_deref())
                            || machine::needs_google_chat_access(host, pr);
                    let desc = onboarding_builtin_provider_setup_label(pr, avail.as_deref(), gemini_scope.as_deref());
                    let body = selected.then(|| inline_builtin_auth_body(host, pr, look));
                    more.push(provider_choice_card(
                        format!("onboarding-choice-more-{}", pr.id),
                        Some(&pr.id),
                        &pr.label,
                        desc,
                        selected,
                        ready,
                        ui.saving || !can_config,
                        move |s: &mut H, tx: &mut Tx| {
                            if s.onboarding_ui().builtin_choice_id.as_deref() == Some(pid.as_str()) {
                                machine::select_provider_choice(s, None, tx);
                            } else {
                                machine::select_builtin_provider(s, &pid);
                            }
                        },
                        body,
                        look,
                    ));
                }
                more_section = more_section.child(search).child(choice_grid(more, viewport_w));
            }
            step = step.child(more_section);
        }
    }

    if let Some(error) = machine::active_provider_error(ui) {
        step = step.child(
            col()
                .role("alert")
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .px(14.0)
                .py(10.0)
                .child(text(error.to_owned()).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }
    step
}

fn close_google_access<H: OnboardingHost>(s: &mut H, tx: &mut Tx) {
    if s.onboarding_ui().saving {
        return;
    }
    s.onboarding_ui_mut().google_scope_dialog = None;
    let ring = tx.by_keys();
    // Allowing chat goes on to the last step, whose heading has the focus already.
    if machine::step(s) == Step::Provider {
        tx.focus(GOOGLE_REPAIR_KEY, ring);
    }
}

pub(crate) fn google_access_dialog<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let scope = ui.google_scope_dialog.as_deref().unwrap_or(machine::TRANSCRIPTION_ONLY);
    let has_key = match host.onboarding_providers() {
        ProvidersState::Ready(list) => list.iter().any(|pr| pr.id == "google" && pr.has_key),
        _ => false,
    };
    let cards = [
        ChoiceCard {
            value: machine::TRANSCRIPTION_ONLY.to_owned(),
            title: "Transcription only".to_owned(),
            description: copy::GOOGLE_TRANSCRIPTION_BODY.to_owned(),
            badge: Some(("Recommended".to_owned(), BadgeColor::Blue)),
        },
        ChoiceCard {
            value: machine::MODELS_AND_TRANSCRIPTION.to_owned(),
            title: "Models + transcription".to_owned(),
            description: copy::GOOGLE_MODELS_BODY.to_owned(),
            badge: None,
        },
    ];
    let mut body = col().gap(16.0).child(radio_cards(
        GOOGLE_SCOPE_KEY,
        "Gemini access",
        &cards,
        scope,
        |s: &mut H, value: &str| s.onboarding_ui_mut().google_scope_dialog = Some(value.to_owned()),
        p,
        t,
    ));
    if has_key
        && scope == machine::MODELS_AND_TRANSCRIPTION
        && let Some(visibility) = host.google_model_visibility()
    {
        body = body.child(visibility(host, look));
    }
    let item = |glyph: &'static rune::Icon, lead: &'static str, rest: String| {
        row().items_start().gap(8.0).child(icon(glyph, 14.0).color(p.text2).mt(2.0).a11y_hidden()).child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(text(lead).font(t.small_strong).color(p.text))
                .child(text(rest).font(t.small).color(p.text2).wrap()),
        )
    };
    let paste = match host.platform() {
        aiden_core::Platform::MacOs => copy::GOOGLE_PASTE_MAC,
        aiden_core::Platform::Linux => copy::GOOGLE_PASTE_LINUX,
        aiden_core::Platform::Other => copy::GOOGLE_PASTE_OTHER,
    };
    body = body
        .child(
            col()
                .role("region")
                .label(copy::GOOGLE_PRIVACY)
                .radius(RADII.card)
                .fill(p.well)
                .padding(12.0)
                .gap(8.0)
                .child(text(copy::GOOGLE_PRIVACY).role("heading").level(3).font(t.small_strong).color(p.text))
                .child(item(&aiden_icons::lucide::MIC_VOCAL, "Cloud audio.", copy::GOOGLE_CLOUD_AUDIO.to_owned()))
                .child(item(&aiden_icons::lucide::KEY_ROUND, "API key.", copy::GOOGLE_API_KEY.to_owned()))
                .child(item(
                    &aiden_icons::lucide::SHIELD_CHECK,
                    "System permissions.",
                    format!("Microphone is required to record. {paste}"),
                )),
        )
        .child(
            text(if has_key { "A Google API key is configured." } else { "A Google API key is required next." })
                .live_region(rune::LiveRegion::Polite)
                .font(t.small)
                .color(if has_key { p.text2 } else { p.text3 }),
        );
    if let Some(error) = &ui.provider_error {
        body = body.child(
            text(error.clone())
                .key(GOOGLE_SCOPE_ERROR_KEY)
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .wrap(),
        );
    }
    let mut state = DialogState::new();
    state.open = true;
    state.busy = ui.saving;
    state.opener = Some(GOOGLE_REPAIR_KEY.to_owned());
    let footer = dialog_footer(
        DialogActions::<H> {
            key: GOOGLE_ACCESS_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if has_key { "Save Gemini access" } else { "Continue to API key" }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(close_google_access::<H>),
            on_confirm: Box::new(|s: &mut H, tx: &mut Tx| {
                machine::save_google_scope(s, tx);
                if s.onboarding_ui().google_scope_dialog.is_none() {
                    close_google_access(s, tx);
                }
            }),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: GOOGLE_ACCESS_DIALOG_KEY,
            title: "Set up Google Gemini access?",
            description: Some(copy::GOOGLE_ACCESS_BODY),
            size: DialogSize::Default,
            layer: DialogLayer::Onboarding,
            viewport: host.viewport(),
        },
        &state,
        body,
        Some(footer),
        close_google_access::<H>,
        &look.m,
        p,
        t,
    )
}
