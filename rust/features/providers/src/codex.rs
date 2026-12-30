//! The ChatGPT / Codex card in Settings → Providers
//! (`renderer/components/settings/codex-provider-settings.tsx`): whether a sign-in is stored, the
//! sign-in itself step by step, and signing out.
//!
//! The app owns the sign-in and its state; [`show_auth`] hands the card a plain copy to draw.
//! Nothing here contacts OpenAI from a render.

use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{self, Button, Size, Variant};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::overlay::{AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog, dialog_footer};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use rune::{El, LiveRegion, TextEdit, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{ProvidersHost, ProvidersReply, ProvidersRequest, ProvidersUi, RequestId};

/// The provider's id.
pub const CODEX_PROVIDER_ID: &str = "openai-codex";
/// Element keys.
pub const CARD_KEY: &str = "codex-card";
pub const SIGN_IN_KEY: &str = "codex-sign-in";
pub const SIGN_OUT_KEY: &str = "codex-sign-out";
pub const RETRY_STATUS_KEY: &str = "codex-retry-status";
pub const TRY_AGAIN_KEY: &str = "codex-try-again";
pub const CANCEL_KEY: &str = "codex-cancel-sign-in";
pub const OPEN_PAGE_KEY: &str = "codex-open-page";
pub const DEVICE_CODE_KEY: &str = "codex-device-code";
pub const COPY_CODE_KEY: &str = "codex-copy-code";
pub const PROMPT_KEY: &str = "codex-prompt";
pub const CONTINUE_KEY: &str = "codex-continue";
pub const SIGN_OUT_DIALOG: &str = "codex-sign-out-dialog";

const LABEL: &str = "ChatGPT / Codex";
/// How long `CopyButton` shows its outcome.
const COPY_FEEDBACK_MS: i64 = 2_000;

/// The key of the `index`th choice of a select step.
pub fn option_key(index: usize) -> String {
    format!("codex-option-{index}")
}

/// `providers:auth:status` (`CodexProviderSnapshot`) without its models.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodexStatus {
    /// A ChatGPT credential is stored.
    pub configured: bool,
    /// The stored credential was rejected or could not refresh.
    pub needs_attention: bool,
}

/// `CodexAuthPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexPhase {
    Starting,
    Waiting,
    Responding,
    Cancelling,
    CancelFailed,
    Finishing,
}

/// One choice of a select step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexChoice {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

/// What a step asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexQuestion {
    Text,
    Secret,
    Select(Vec<CodexChoice>),
}

/// `ProviderAuthPrompt`, as the card asks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexPrompt {
    pub question: CodexQuestion,
    pub message: String,
    pub placeholder: Option<String>,
}

/// `CodexAuthActionableEvent`: a page to open or a code to enter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexAction {
    /// `failure` is the text shown when the browser did not open.
    SignInPage {
        url: String,
        failure: Option<String>,
    },
    DeviceCode {
        user_code: String,
        url: String,
        expires_in_minutes: Option<u64>,
    },
}

/// `CodexAuthView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexStep {
    pub phase: CodexPhase,
    pub message: String,
    pub prompt: Option<CodexPrompt>,
    pub action: Option<CodexAction>,
}

/// `CodexAuthViewState` without the draft, which the card keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexAuthUi {
    pub step: Option<CodexStep>,
    pub auth_failure: Option<String>,
    pub prompt_failure: Option<String>,
    /// Changes whenever the draft must be cleared (`promptGeneration`).
    pub generation: u64,
}

/// What the card keeps.
#[derive(Debug, Clone, Default)]
pub struct CodexCardUi {
    /// The last answer (`status.data`).
    pub status: Option<CodexStatus>,
    /// The last check failed (`status.isError`).
    pub status_failed: bool,
    /// The newest check under way (`status.isFetching`).
    pub checking: Option<RequestId>,
    /// The person pressed Retry for that check.
    retrying: bool,
    /// `statusRetryNotice`: (message, it is an error).
    pub notice: Option<(String, bool)>,
    /// Chosen in the connection chooser (`showCodex`).
    pub chosen: bool,
    /// The sign-in, as the app last showed it.
    pub auth: CodexAuthUi,
    /// The answer being typed.
    pub draft: TextEdit,
    draft_focused: bool,
    /// The sign-out under way (`signingOut`).
    pub signing_out: Option<RequestId>,
    /// The sign-out confirmation, while it is open.
    pub confirm: Option<DialogState>,
    /// The code last copied, whether that worked, and when.
    copied: Option<(String, bool, i64)>,
}

impl CodexCardUi {
    /// `hasCodex || showCodex || codex.isError`, and while a sign-in is under way.
    pub fn visible(&self) -> bool {
        self.has_connection() || self.chosen || self.status_failed || self.auth.step.is_some()
    }

    /// `hasCodex`.
    pub fn has_connection(&self) -> bool {
        self.status.is_some_and(|status| status.configured || status.needs_attention)
    }

    fn busy(&self) -> bool {
        self.auth.step.is_some() || self.signing_out.is_some()
    }
}

// --- Actions ---------------------------------------------------------------------------------

/// `codex.refetch()`: reads the stored sign-in. A newer check replaces one under way.
pub fn refresh_status<H: ProvidersHost>(s: &mut H) {
    let id = s.request(ProvidersRequest::CodexStatus);
    s.providers_ui_mut().codex.checking = Some(id);
}

/// `retryProviderStatus`.
fn retry_status<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    let ui = &s.providers_ui().codex;
    if ui.busy() || ui.checking.is_some() {
        return;
    }
    refresh_status(s);
    let ui = &mut s.providers_ui_mut().codex;
    ui.retrying = true;
    ui.notice = Some(("Checking ChatGPT sign-in status…".to_owned(), false));
    tx.blur();
}

/// The chooser's `codex` route: show the card and close the chooser.
pub fn choose<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    let ui = s.providers_ui_mut();
    ui.codex.chosen = true;
    ui.chooser_open = false;
    if ui.codex.status.is_none() && ui.codex.checking.is_none() {
        refresh_status(s);
    }
    tx.focus(CARD_KEY, true);
}

/// `beginSignIn`: one sign-in at a time.
fn sign_in<H: ProvidersHost>(s: &mut H) {
    let ui = &mut s.providers_ui_mut().codex;
    if ui.busy() {
        return;
    }
    ui.notice = None;
    ui.auth.auth_failure = None;
    // The app answers with `show_auth`.
    let _ = s.request(ProvidersRequest::StartBuiltinAuth {
        provider_id: CODEX_PROVIDER_ID.to_owned(),
        method: "oauth".to_owned(),
    });
}

/// `respond`: only while the step waits for an answer.
fn respond<H: ProvidersHost>(s: &mut H, value: String) {
    let waiting = s
        .providers_ui()
        .codex
        .auth
        .step
        .as_ref()
        .is_some_and(|step| step.phase == CodexPhase::Waiting && step.prompt.is_some());
    if waiting {
        let _ = s.request(ProvidersRequest::RespondBuiltinAuth { provider_id: CODEX_PROVIDER_ID.to_owned(), value });
    }
}

fn submit_draft<H: ProvidersHost>(s: &mut H) {
    let value = s.providers_ui().codex.draft.text.clone();
    if !value.is_empty() {
        respond(s, value);
    }
}

/// `cancelSignIn`.
fn cancel<H: ProvidersHost>(s: &mut H) {
    let _ = s.request(ProvidersRequest::CancelBuiltinAuth { provider_id: CODEX_PROVIDER_ID.to_owned() });
}

fn ask_sign_out<H: ProvidersHost>(s: &mut H) {
    let ui = &mut s.providers_ui_mut().codex;
    if ui.busy() {
        return;
    }
    let mut state = DialogState::new();
    state.open = true;
    state.opener = Some(SIGN_OUT_KEY.to_owned());
    ui.confirm = Some(state);
}

fn close_confirm<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    if s.providers_ui_mut().codex.confirm.take().is_some() {
        tx.focus(SIGN_OUT_KEY, true);
    }
}

/// `signOut`.
fn sign_out<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    if s.providers_ui().codex.busy() {
        return;
    }
    let id = s.request(ProvidersRequest::CodexLogout);
    let ui = &mut s.providers_ui_mut().codex;
    ui.signing_out = Some(id);
    ui.confirm = None;
    ui.notice = None;
    tx.focus(CARD_KEY, true);
}

// --- Answers ---------------------------------------------------------------------------------

/// The app's answer to [`ProvidersRequest::CodexStatus`] or [`ProvidersRequest::CodexLogout`].
pub(crate) fn done<H: ProvidersHost>(s: &mut H, id: RequestId, reply: ProvidersReply, tx: &mut Tx) {
    match reply {
        ProvidersReply::CodexStatus(result) => status_done(s, id, result),
        ProvidersReply::CodexLogout(result) => sign_out_done(s, id, result, tx),
        _ => {}
    }
}

fn status_done<H: ProvidersHost>(s: &mut H, id: RequestId, result: Result<CodexStatus, String>) {
    let ui = &mut s.providers_ui_mut().codex;
    if ui.checking != Some(id) {
        return;
    }
    ui.checking = None;
    let retrying = std::mem::take(&mut ui.retrying);
    ui.status_failed = result.is_err();
    if let Ok(status) = result {
        ui.status = Some(status);
    }
    if retrying {
        ui.notice = Some(if ui.status_failed {
            ("ChatGPT sign-in status could not be refreshed. Try again.".to_owned(), true)
        } else {
            ("ChatGPT sign-in status refreshed.".to_owned(), false)
        });
    }
}

fn sign_out_done<H: ProvidersHost>(s: &mut H, id: RequestId, result: Result<(), String>, tx: &mut Tx) {
    let ui = &mut s.providers_ui_mut().codex;
    if ui.signing_out != Some(id) {
        return;
    }
    ui.signing_out = None;
    match result {
        Ok(()) => {
            ui.auth.auth_failure = None;
            s.toast_success("Signed out of ChatGPT on this device.", None);
        }
        Err(_) => s.toast_error("ChatGPT sign-out did not complete. Try again.", None),
    }
    // Either way the stored sign-in is what counts now.
    refresh_status(s);
    s.refetch_providers();
    tx.focus(CARD_KEY, true);
}

/// Draws the sign-in's next state and moves focus to what the person does next.
pub fn show_auth<H: ProvidersHost>(s: &mut H, auth: CodexAuthUi, tx: &mut Tx) {
    let ui = &mut s.providers_ui_mut().codex;
    // A refused answer is typed again from nothing.
    let refused = auth.prompt_failure.is_some() && ui.auth.prompt_failure != auth.prompt_failure;
    if refused || ui.auth.generation != auth.generation {
        let secret = matches!(
            auth.step.as_ref().and_then(|step| step.prompt.as_ref()),
            Some(CodexPrompt { question: CodexQuestion::Secret, .. })
        );
        ui.draft = if secret { TextEdit::default().secure() } else { TextEdit::default() };
        ui.draft_focused = false;
    }
    let changed = ui.auth.step != auth.step;
    let ended = ui.auth.step.is_some() && auth.step.is_none();
    ui.auth = auth;
    if ended {
        tx.focus(CARD_KEY, true);
        return;
    }
    let Some(step) = ui.auth.step.as_ref().filter(|_| changed) else { return };
    match (step.phase, &step.prompt, &step.action) {
        (CodexPhase::Responding | CodexPhase::CancelFailed, _, _) => tx.focus(CANCEL_KEY, true),
        (_, Some(CodexPrompt { question: CodexQuestion::Select(_), .. }), _) => tx.focus(option_key(0), true),
        (_, Some(_), _) => tx.focus(PROMPT_KEY, true),
        (_, None, Some(CodexAction::DeviceCode { .. })) => tx.focus(DEVICE_CODE_KEY, true),
        (_, None, Some(CodexAction::SignInPage { .. })) => tx.focus(OPEN_PAGE_KEY, true),
        _ => {}
    }
}

// --- View ------------------------------------------------------------------------------------

/// `formatExpiry`, from whole minutes.
fn expiry(minutes: Option<u64>) -> Option<String> {
    let minutes = minutes.filter(|minutes| *minutes > 0)?;
    Some(format!("Expires in about {minutes} minute{}.", if minutes == 1 { "" } else { "s" }))
}

/// `statusBadge`.
fn state_badge(ui: &CodexCardUi) -> (&'static str, BadgeColor) {
    let status = ui.status.unwrap_or_default();
    if ui.signing_out.is_some() {
        ("Signing out", BadgeColor::Gray)
    } else if ui.checking.is_some() {
        ("Checking", BadgeColor::Gray)
    } else if ui.status_failed || status.needs_attention {
        ("Needs attention", BadgeColor::Red)
    } else if status.configured {
        ("Configured", BadgeColor::Green)
    } else {
        ("Sign in needed", BadgeColor::Gray)
    }
}

fn detail(ui: &CodexCardUi) -> &'static str {
    let status = ui.status.unwrap_or_default();
    if ui.signing_out.is_some() {
        "Aiden is removing the encrypted ChatGPT credential from this device."
    } else if ui.checking.is_some() {
        "Aiden is checking the ChatGPT credential stored on this device."
    } else if ui.status_failed {
        "Aiden couldn't read the stored sign-in. Retry, sign in again, or clear it."
    } else if status.needs_attention {
        "The stored ChatGPT sign-in was rejected or could not refresh. Sign in again to repair it."
    } else if status.configured {
        "A ChatGPT credential is stored. Aiden verifies and refreshes it when a Codex request starts."
    } else {
        "Sign in with ChatGPT to make Codex models available in the model picker."
    }
}

/// A line only assistive technology reads.
fn announcement(key: &str, message: &str, error: bool) -> El {
    el().key(key.to_owned())
        .role(if error { "alert" } else { "status" })
        .live_region(if error { LiveRegion::Assertive } else { LiveRegion::Polite })
        .label(message.to_owned())
        .w(0.0)
        .h(0.0)
}

fn open_page<H: ProvidersHost + 'static>(label: &str, url: &str, look: &Look) -> El {
    let url = url.to_owned();
    Button::new(OPEN_PAGE_KEY, label)
        .size(Size::Small)
        .trailing_icon(&aiden_icons::lucide::EXTERNAL_LINK)
        .as_link()
        .on_press(move |s: &mut H, _| {
            if let Err(error) = s.open_external(&url) {
                s.toast_error(&error, None);
            }
        })
        .build(&look.p, &look.t)
}

fn action_view<H: ProvidersHost + 'static>(host: &H, action: &CodexAction, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    match action {
        CodexAction::SignInPage { url, failure } => {
            row().flex_wrap().items_center().gap(8.0).child(open_page::<H>("Open sign-in page", url, look)).child(
                text(failure.clone().unwrap_or_else(|| "A browser window should already be open.".to_owned()))
                    .font(t.small)
                    .color(p.text3)
                    .wrap(),
            )
        }
        CodexAction::DeviceCode { user_code, url, expires_in_minutes } => {
            let now = host.now_ms();
            let copied = host
                .providers_ui()
                .codex
                .copied
                .as_ref()
                .filter(|(code, _, at)| code == user_code && now - at < COPY_FEEDBACK_MS)
                .map(|(_, ok, _)| *ok);
            let (glyph, outcome) = match copied {
                Some(true) => (&aiden_icons::lucide::CHECK, "Copied to clipboard."),
                Some(false) => (&aiden_icons::lucide::CIRCLE_ALERT, "Copy failed. Try again."),
                None => (&aiden_icons::lucide::COPY, ""),
            };
            let code = user_code.clone();
            let copy = Button::new(COPY_CODE_KEY, "Copy device code")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(glyph)
                .icon_only()
                .on_press(move |_: &mut H, tx| {
                    let copied = code.clone();
                    tx.copy_then(code.clone(), move |s: &mut H, result, tx: &mut Tx| {
                        let now = s.now_ms();
                        s.providers_ui_mut().codex.copied = Some((copied, result.is_ok(), now));
                        tx.wake_after(std::time::Duration::from_millis(COPY_FEEDBACK_MS.unsigned_abs()));
                    });
                })
                .build(p, t);
            let mut links =
                row().flex_wrap().items_center().gap(8.0).child(open_page::<H>("Open verification page", url, look));
            if let Some(expiry) = expiry(*expires_in_minutes) {
                links = links.child(text(expiry).font(t.small).color(p.text3));
            }
            col()
                .key(DEVICE_CODE_KEY)
                .role("group")
                .label(format!("Temporary OpenAI device code {user_code}"))
                .focusable(true)
                .tab_index(-1)
                .focus_fill(p.list_selection)
                .gap(8.0)
                .px(12.0)
                .py(10.0)
                .radius(RADII.control)
                .fill(p.popover)
                .child(text("Temporary OpenAI device code").font(t.small).color(p.text3))
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(
                            text(user_code.clone())
                                .font(t.heading2)
                                .color(p.text)
                                .selectable(true)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(copy)
                        .child(announcement("codex-copy-announcement", outcome, false)),
                )
                .child(links)
        }
    }
}

/// One choice of a sign-in's question. The caller sizes it and answers its press.
pub(crate) fn choice(key: String, option: &CodexChoice, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let hover = button::look(p, Variant::Filled, false).hover;
    let choice = col()
        .key(key)
        .role("button")
        .label(option.label.clone())
        .focusable(true)
        .px(12.0)
        .py(8.0)
        .button_shape()
        .fill(p.popover)
        .hover_fill(hover)
        .focus_fill(p.list_selection)
        .focus_ring(2.0, 2.0, p.focus_ring)
        .child(text(option.label.clone()).font(t.small_strong).color(p.text).wrap());
    match &option.description {
        Some(description) => choice.child(text(description.clone()).font(t.small).color(p.text3).mt(2.0).wrap()),
        None => choice,
    }
}

fn choices<H: ProvidersHost + 'static>(options: &[CodexChoice], label: &str, look: &Look) -> El {
    let mut group = row().role("group").label(label.to_owned()).w_full().gap(8.0);
    for (index, option) in options.iter().enumerate() {
        let id = option.id.clone();
        group = group.child(
            choice(option_key(index), option, look)
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .on_press(move |s: &mut H| respond(s, id.clone())),
        );
    }
    group
}

fn answer_form<H: ProvidersHost + 'static>(ui: &CodexCardUi, prompt: &CodexPrompt, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let entry = input_submitting(
        PROMPT_KEY,
        &prompt.message,
        &ui.draft,
        |s: &mut H| &mut s.providers_ui_mut().codex.draft,
        prompt.placeholder.as_deref().unwrap_or_default(),
        (ui.auth.prompt_failure.is_some(), false),
        Focus { focused: ui.draft_focused, set: |s: &mut H, on| s.providers_ui_mut().codex.draft_focused = on },
        Some(|s: &mut H, _| submit_draft(s)),
        p,
        t,
    );
    row().w_full().items_center().gap(8.0).child(el().grow(1.0).w(0.0).min_w(0.0).child(entry)).child(
        Button::new(CONTINUE_KEY, "Continue")
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(ui.draft.text.is_empty())
            .on_press(|s: &mut H, _| submit_draft(s))
            .build(p, t),
    )
}

/// The sign-in under the card's heading, while one is open or the last one failed.
fn auth_view<H: ProvidersHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.providers_ui().codex;
    if ui.auth.step.is_none() && ui.auth.auth_failure.is_none() {
        return None;
    }
    let failure = |key: &str, message: &str| {
        text(message.to_owned()).key(key.to_owned()).font(t.small).color(p.status(Tone::Red).ink).wrap()
    };
    let mut body = col().key("codex-auth").w_full().gap(12.0).px(14.0).py(12.0);
    if let Some(step) = &ui.auth.step {
        // Answers and actions are only offered while the step waits for them.
        let prompt = step.prompt.as_ref().filter(|_| step.phase == CodexPhase::Waiting);
        let waits = step.phase == CodexPhase::Waiting && (prompt.is_some() || step.action.is_some());
        let cancel_failed = step.phase == CodexPhase::CancelFailed;
        let glyph = if cancel_failed {
            &aiden_icons::lucide::REFRESH_CW
        } else if waits {
            &aiden_icons::lucide::MESSAGE_SQUARE
        } else {
            &aiden_icons::lucide::LOADER_CIRCLE
        };
        let mut line = text(step.message.clone()).key("codex-auth-message").font(t.small).color(p.text2).wrap();
        if !waits && !cancel_failed {
            line = line.role("status").live_region(LiveRegion::Polite);
        }
        body = body.child(
            row()
                .items_center()
                .gap(8.0)
                .child(icon(glyph, 16.0).color(p.text2).a11y_hidden())
                .child(el().grow(1.0).w(0.0).min_w(0.0).child(line)),
        );
        if let Some(action) = &step.action {
            body = body.child(action_view(host, action, look));
        }
        if let Some(prompt) = prompt {
            body = body.child(match &prompt.question {
                CodexQuestion::Select(options) => choices::<H>(options, &step.message, look),
                CodexQuestion::Text | CodexQuestion::Secret => answer_form::<H>(ui, prompt, look),
            });
        }
        if let Some(message) = &ui.auth.prompt_failure {
            body = body.child(failure("codex-prompt-failure", message).live_region(LiveRegion::Polite));
        }
        if let Some(message) = &ui.auth.auth_failure {
            body = body.child(failure("codex-auth-failure", message));
        }
        let settled = matches!(step.phase, CodexPhase::Starting | CodexPhase::Cancelling | CodexPhase::Finishing);
        body = body.child(
            row().child(
                Button::new(CANCEL_KEY, if cancel_failed { "Retry cancel" } else { "Cancel sign-in" })
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(settled)
                    .on_press(|s: &mut H, _| cancel(s))
                    .build(p, t),
            ),
        );
    } else if let Some(message) = &ui.auth.auth_failure {
        body =
            body.child(failure("codex-auth-failure", message).role("alert").live_region(LiveRegion::Assertive)).child(
                row().child(
                    Button::new(TRY_AGAIN_KEY, "Try again")
                        .size(Size::Small)
                        .on_press(|s: &mut H, _| sign_in(s))
                        .build(p, t),
                ),
            );
    }
    Some(body)
}

/// `CodexProviderSettings`. The page puts it on a settings card.
pub fn card<H: ProvidersHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.providers_ui().codex;
    let status = ui.status.unwrap_or_default();
    let (checking, blocked) = (ui.checking.is_some(), ui.busy() || ui.checking.is_some());
    let (label, color) = state_badge(ui);
    let copy = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .child(
            row()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(text(LABEL).font(t.strong).color(p.text))
                .child(badge("Built in", BadgeColor::Blue, false, p, t))
                .child(badge(label, color, false, p, t)),
        )
        .child(
            text("Use your ChatGPT account for Codex models. Your sign-in is saved securely on this device.")
                .font(t.small)
                .color(p.text2)
                .mt(4.0)
                .wrap(),
        )
        .child(
            text(detail(ui))
                .key("codex-detail")
                .role("status")
                .live_region(LiveRegion::Polite)
                .font(t.small)
                .color(p.text3)
                .mt(4.0)
                .wrap(),
        );
    let mut actions = row().items_center().gap(8.0);
    if ui.status_failed {
        actions = actions.child(
            Button::new(RETRY_STATUS_KEY, "Retry ChatGPT status")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::REFRESH_CW)
                .icon_only()
                .disabled(blocked)
                .on_press(|s: &mut H, tx| retry_status(s, tx))
                .build(p, t),
        );
    }
    actions = actions.child(
        Button::new(SIGN_IN_KEY, if status.configured { "Sign in again" } else { "Sign in" })
            .variant(if status.configured { Variant::Filled } else { Variant::Accent })
            .size(Size::Small)
            .icon(&aiden_icons::lucide::LOG_IN)
            .disabled(blocked)
            .on_press(|s: &mut H, _| sign_in(s))
            .build(p, t),
    );
    if status.configured || ui.status_failed {
        actions = actions.child(
            Button::new(SIGN_OUT_KEY, if ui.status_failed { "Clear sign-in" } else { "Sign out" })
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(blocked)
                .on_press(|s: &mut H, _| ask_sign_out(s))
                .build(p, t),
        );
    }
    let mut heading = row()
        .w_full()
        .flex_wrap()
        .items_start()
        .gap(12.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .child(
            el().mt(2.0)
                .size(32.0, 32.0)
                .radius(RADII.control)
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(crate::page::provider_mark(CODEX_PROVIDER_ID, LABEL, 16.0, p)),
        )
        .child(copy)
        .child(actions);
    if let Some((message, error)) = &ui.notice {
        heading = heading.child(announcement("codex-status-notice", message, *error));
    }
    if ui.signing_out.is_some() {
        heading = heading.child(announcement("codex-signing-out", "Signing out of ChatGPT…", false));
    }
    let mut card = col()
        .key(CARD_KEY)
        .role("group")
        .label(LABEL)
        .busy(checking || ui.signing_out.is_some())
        .focusable(true)
        .tab_index(-1)
        .focus_fill(p.list_selection)
        .w_full()
        .child(heading);
    if let Some(auth) = auth_view(host, look) {
        card = card.child(el().w_full().h(1.0).fill(p.separator)).child(auth);
    }
    card
}

/// The sign-out confirmation, while it is open.
pub(crate) fn confirm_view<H: ProvidersHost + 'static>(
    ui: &ProvidersUi,
    viewport: (f32, f32),
    look: &Look,
) -> Option<El> {
    let codex = &ui.codex;
    let state = codex.confirm.as_ref()?;
    let (title, confirm) = if codex.status_failed {
        ("Clear ChatGPT sign-in?", "Clear sign-in")
    } else {
        ("Sign out of ChatGPT?", "Sign out")
    };
    Some(sign_out_dialog::<H>(state, title, confirm, viewport, look))
}

fn sign_out_dialog<H: ProvidersHost + 'static>(
    state: &DialogState,
    title: &str,
    confirm: &str,
    viewport: (f32, f32),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let footer = dialog_footer(
        DialogActions {
            key: SIGN_OUT_DIALOG,
            cancel_label: None,
            confirm_label: Some(confirm),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(close_confirm::<H>),
            on_confirm: Box::new(|s: &mut H, tx| sign_out(s, tx)),
        },
        state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: SIGN_OUT_DIALOG,
            title,
            description: Some(
                "Aiden will remove the encrypted ChatGPT credential stored on this device. \
                 You can sign in again at any time.",
            ),
            layer: DialogLayer::Modal,
            viewport,
        },
        state,
        None,
        footer,
        close_confirm::<H>,
        &look.m,
        p,
        t,
    )
}
