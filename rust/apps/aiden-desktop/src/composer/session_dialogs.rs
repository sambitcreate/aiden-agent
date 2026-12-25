//! The dialogs two of the composer's commands open (`composer.tsx`): `/session` shows what is
//! stored about the chat, and `/logout` signs a built-in provider out on this computer.

use aiden_json::{Object, Value};
use aiden_kernel::{Feature, KernelBuilder, KernelError, OverlayRegistration, Slot};
use aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, alert_dialog_small_description,
    dialog, dialog_footer,
};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, row, text};

use crate::app::{App, AppEvent, ToastKind, UiEvent};
use crate::kernel_features::{self, DIALOG_LAYER, slots};

/// The Session details dialog.
pub const SESSION_DETAILS_KEY: &str = "session-details";
/// The provider list of `/logout`.
pub const SIGN_OUT_LIST_KEY: &str = "sign-out-provider";
/// The question before a provider is signed out.
pub const SIGN_OUT_CONFIRM_KEY: &str = "confirm-provider-sign-out";
/// What the composer says while a provider is being signed out.
pub const SIGNING_OUT_STATUS: &str = "Signing out…";
/// Why `/logout` has nothing to do.
pub const NOTHING_TO_SIGN_OUT: &str = "There is no authenticated provider to sign out.";
/// `authenticatedProviders` lists no more than this.
const MAX_PROVIDERS: usize = 100;

/// One fact about the chat: its name and value.
type Detail = (&'static str, String);

/// The chat's facts, read when the dialog opened.
static SESSION: Slot<Option<Vec<Detail>>> = Slot::new();
/// The sign-out list is open.
static SIGN_OUT_LIST: Slot<Option<()>> = Slot::new();
/// The provider the question is about.
static SIGN_OUT: Slot<Option<SignOut>> = Slot::new();

/// A sign-out waiting for its answer, or under way.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SignOut {
    id: String,
    label: String,
    busy: bool,
}

/// The dialogs' state and overlays.
pub struct SessionDialogs;

impl Feature<App> for SessionDialogs {
    fn id(&self) -> &'static str {
        "session-dialogs"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&SESSION)?;
        builder.register_slot(&SIGN_OUT_LIST)?;
        builder.register_slot(&SIGN_OUT)?;
        for key in [SESSION_DETAILS_KEY, SIGN_OUT_LIST_KEY, SIGN_OUT_CONFIRM_KEY] {
            // Each dialog element hears its own Escape.
            builder.register_overlay(OverlayRegistration::new(key, DIALOG_LAYER).ignore_escape())?;
        }
        Ok(())
    }
}

/// Whether one of them is open (`modal_open`).
pub(crate) fn is_open(s: &App) -> bool {
    [SESSION_DETAILS_KEY, SIGN_OUT_LIST_KEY, SIGN_OUT_CONFIRM_KEY].iter().any(|key| s.kernel.overlays.is_open(key))
}

/// The open dialog, if any.
pub(crate) fn dialogs(s: &App) -> impl Iterator<Item = El> {
    [session_details(s), sign_out_list(s), sign_out_question(s)].into_iter().flatten()
}

fn shown() -> DialogState {
    let mut state = DialogState::new();
    state.open = true;
    state
}

/// The composer opened these, and gets the focus back.
fn back_to_composer(s: &mut App, tx: &mut Tx) {
    tx.return_focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    s.sync();
}

fn plain_dialog(
    s: &App,
    (key, title, description): (&'static str, &str, &str),
    body: El,
    close: fn(&mut App, &mut Tx),
) -> El {
    let (p, t, m) = crate::hosts::kit(s);
    let state = shown();
    let footer = dialog_footer(
        DialogActions::<App> {
            key,
            cancel_label: None,
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(close),
            on_confirm: Box::new(|_, _| {}),
        },
        &state,
        &p,
        &t,
    );
    let frame = DialogFrame {
        key,
        title,
        description: Some(description),
        size: DialogSize::Default,
        layer: DialogLayer::Modal,
        viewport: s.viewport(),
    };
    dialog(frame, &state, body, Some(footer), close, &m, &p, &t)
}

// -------------------------------------------------------------------------------------------------
// Session details.

/// `/session`: false when no saved chat is open.
pub(crate) fn open_session_details(s: &mut App, tx: &mut Tx) -> bool {
    let Some(chat_id) = s.open_chat_id().map(str::to_owned) else { return false };
    let Ok(Some(chat)) = s.services.chats.get_meta(&chat_id) else { return false };
    let details = details_of(s, &chat);
    kernel_features::open(s, SESSION_DETAILS_KEY, &SESSION, details);
    tx.focus_when_shown(format!("{SESSION_DETAILS_KEY}-cancel"), tx.focus_visible());
    s.sync();
    true
}

/// The rows of the dialog, from the chat's index row and the messages on screen: the chat's file is
/// not read here. Times are this computer's.
fn details_of(s: &App, chat: &Object) -> Vec<Detail> {
    let field = |name: &str| chat.get(name).and_then(Value::as_str).filter(|value| !value.is_empty());
    let messages = &s.transcript.messages;
    let attachments: usize = messages.iter().filter_map(|m| m.attachments.as_ref()).map(Vec::len).sum();
    let workspace = field("workspaceId");
    let workspace = workspace
        .and_then(|id| s.workspace_by_id(id))
        .map(|w| w.name.clone())
        .or_else(|| workspace.map(str::to_owned))
        .unwrap_or_else(|| "Default".to_owned());
    let time_zone = aiden_schedule::system_timezone();
    let time = |name: &str| {
        let at = chat.get(name).and_then(Value::as_f64).unwrap_or_default();
        aiden_schedule::tz::format_local_datetime(at as i64, &time_zone)
    };
    let stored = |name: &str| field(name).unwrap_or("Not stored").to_owned();
    vec![
        ("Title", field("title").unwrap_or_default().to_owned()),
        ("Workspace", workspace),
        ("Provider", stored("providerId")),
        ("Model", stored("model")),
        ("Messages", messages.len().to_string()),
        ("Attachments", attachments.to_string()),
        ("Created", time("createdAt")),
        ("Last updated", time("updatedAt")),
    ]
}

fn session_details(s: &App) -> Option<El> {
    let details = slots(s).get(&SESSION)?.as_ref()?;
    let (p, t, _) = crate::hosts::kit(s);
    // `grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)] gap-x-4 gap-y-2`.
    let rows = details.iter().map(|(name, value)| {
        row()
            .key(format!("{SESSION_DETAILS_KEY}-{}", name.to_lowercase().replace(' ', "-")))
            .role("listitem")
            .label(format!("{name}: {value}"))
            .w_full()
            .items_start()
            .gap(16.0)
            .child(col().w(0.0).grow(1.0).min_w(0.0).child(text(*name).font(t.small).color(p.text3)))
            .child(col().w(0.0).grow(1.4).min_w(0.0).child(text(value.as_str()).font(t.small).color(p.text).wrap()))
    });
    let body = col().role("list").label("Session details").w_full().gap(8.0).children(rows);
    let words = (SESSION_DETAILS_KEY, "Session details", "Stored Aiden chat information");
    Some(plain_dialog(s, words, body, close_session_details))
}

fn close_session_details(s: &mut App, tx: &mut Tx) {
    drop(kernel_features::close(s, SESSION_DETAILS_KEY, &SESSION));
    back_to_composer(s, tx);
}

// -------------------------------------------------------------------------------------------------
// Signing a provider out.

/// A provider Aiden holds a credential for (`authenticatedProviders`): its id, its name and what
/// the credential is.
fn signed_in(s: &App) -> impl Iterator<Item = (&str, &str, &'static str)> {
    let own = |id: &str| id == OPENAI_CODEX_PROVIDER_ID;
    s.providers
        .list
        .iter()
        .filter(move |p| p.can_logout == Some(true) && (p.is_builtin == Some(true) || own(&p.id)))
        .take(MAX_PROVIDERS)
        .map(move |p| {
            let kind = if own(&p.id) { "OpenAI Codex OAuth" } else { "Aiden-managed Pi credential" };
            (p.id.as_str(), p.label.as_str(), kind)
        })
}

/// Whether `/logout` has a provider to offer.
pub(crate) fn can_sign_out(s: &App) -> bool {
    signed_in(s).next().is_some()
}

/// `/logout`.
pub(crate) fn open_sign_out(s: &mut App, tx: &mut Tx) {
    kernel_features::open(s, SIGN_OUT_LIST_KEY, &SIGN_OUT_LIST, ());
    let first = signed_in(s).next().map(|(id, ..)| format!("sign-out-{id}"));
    tx.focus_when_shown(first.unwrap_or_else(|| format!("{SIGN_OUT_LIST_KEY}-cancel")), tx.focus_visible());
    s.sync();
}

fn sign_out_list(s: &App) -> Option<El> {
    slots(s).get(&SIGN_OUT_LIST)?.as_ref()?;
    let (p, t, _) = crate::hosts::kit(s);
    let rows: Vec<El> = signed_in(s).map(|provider| provider_row(provider, &p, &t)).collect();
    let body = if rows.is_empty() {
        text(NOTHING_TO_SIGN_OUT).font(t.small).color(p.text2).wrap()
    } else {
        col().w_full().gap(4.0).children(rows)
    };
    let words = (SIGN_OUT_LIST_KEY, "Sign out of a provider", "Choose an authenticated provider on this device.");
    Some(plain_dialog(s, words, body, close_sign_out_list))
}

fn provider_row((id, label, kind): (&str, &str, &str), p: &Pal, t: &Type) -> El {
    let provider = SignOut { id: id.to_owned(), label: label.to_owned(), busy: false };
    // `size-4 text-secondary`.
    let mark = aiden_feature_providers::page::provider_mark(id, label, 16.0, &Pal { text: p.text2, ..*p });
    Button::<App>::new(format!("sign-out-{id}"), label)
        .variant(Variant::Transparent)
        .aria_label(format!("{label}, {kind}"))
        .content(
            row().w_full().items_center().gap(8.0).child(mark).child(
                col()
                    .min_w(0.0)
                    .items_start()
                    .child(text(label).font(t.small_strong).color(p.text).truncate())
                    .child(text(kind).font(t.small).color(p.text3).truncate()),
            ),
        )
        .on_press(move |s: &mut App, tx| {
            kernel_features::close(s, SIGN_OUT_LIST_KEY, &SIGN_OUT_LIST);
            kernel_features::open(s, SIGN_OUT_CONFIRM_KEY, &SIGN_OUT, provider.clone());
            tx.focus_when_shown(format!("{SIGN_OUT_CONFIRM_KEY}-cancel"), tx.focus_visible());
        })
        .build(p, t)
        .w_full()
        .min_h(44.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
}

fn close_sign_out_list(s: &mut App, tx: &mut Tx) {
    kernel_features::close(s, SIGN_OUT_LIST_KEY, &SIGN_OUT_LIST);
    back_to_composer(s, tx);
}

fn sign_out_question(s: &App) -> Option<El> {
    let SignOut { label, busy, .. } = slots(s).get(&SIGN_OUT)?.as_ref()?;
    let (p, t, m) = crate::hosts::kit(s);
    let mut state = shown();
    state.busy = *busy;
    let footer = dialog_footer(
        DialogActions::<App> {
            key: SIGN_OUT_CONFIRM_KEY,
            cancel_label: None,
            confirm_label: Some("Sign out"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(cancel_sign_out),
            on_confirm: Box::new(|s, _| sign_out(s)),
        },
        &state,
        &p,
        &t,
    );
    let title = format!("Sign out of {label}?");
    let description = format!(
        "This removes Aiden's encrypted {label} credential from this device. Existing chats remain. If no system \
         credential is available, those models cannot run until you sign in again."
    );
    let frame = AlertFrame {
        key: SIGN_OUT_CONFIRM_KEY,
        title: &title,
        description: Some(&description),
        layer: DialogLayer::Modal,
        viewport: s.viewport(),
    };
    Some(alert_dialog_small_description(frame, &state, None, footer, cancel_sign_out, &m, &p, &t))
}

fn cancel_sign_out(s: &mut App, tx: &mut Tx) {
    if !signing_out(s) {
        drop(kernel_features::close(s, SIGN_OUT_CONFIRM_KEY, &SIGN_OUT));
        back_to_composer(s, tx);
    }
}

/// Whether a provider is being signed out now.
pub(crate) fn signing_out(s: &App) -> bool {
    slots(s).peek(&SIGN_OUT).is_some_and(|open| open.as_ref().is_some_and(|sign_out| sign_out.busy))
}

/// `logoutSelectedProvider`: the credential store is encrypted and on disk, so a worker removes the
/// credential and answers with [`AppEvent::ProviderSignedOut`].
fn sign_out(s: &mut App) {
    let Some(Some(open)) = s.kernel.slots.get_mut(&SIGN_OUT) else { return };
    if std::mem::replace(&mut open.busy, true) {
        return;
    }
    let provider_id = open.id.clone();
    let services = s.services.provider_services.clone();
    let config = s.services.config.clone();
    let ui = s.services.ui.clone();
    std::thread::spawn(move || {
        let result = crate::providers::sign_out::sign_out(&services, &config, &provider_id);
        ui.send(UiEvent::App(AppEvent::ProviderSignedOut { provider_id, result }));
    });
    s.sync();
}

/// The sign-out ended. `Ok(true)` when the provider still works with a key from the environment.
pub(crate) fn signed_out(s: &mut App, provider_id: &str, result: Result<bool, String>, tx: &mut Tx) {
    let open = slots(s).peek(&SIGN_OUT).cloned().flatten().filter(|sign_out| sign_out.id == provider_id);
    let label = open.map_or_else(|| provider_id.to_owned(), |sign_out| sign_out.label);
    match result {
        Ok(still_works) => {
            drop(kernel_features::close(s, SIGN_OUT_CONFIRM_KEY, &SIGN_OUT));
            if let Some(auth) = s.services.mcp.provider_auth() {
                // The connector opt-in belongs to the removed key. Failing to clear it undoes nothing.
                auth.set_sharing(provider_id, false).ok();
            }
            s.reload_providers();
            s.save_selection();
            let words = if still_works {
                format!("Removed Aiden's saved {label} credential. Another system credential is still available.")
            } else {
                format!("Signed out of {label} on this device.")
            };
            s.toast_now(ToastKind::Success, &words, None);
            back_to_composer(s, tx);
        }
        Err(error) => {
            // The question stays open to try again.
            if let Some(Some(open)) = s.kernel.slots.get_mut(&SIGN_OUT) {
                open.busy = false;
            }
            let words = if error.is_empty() { "Provider sign-out did not complete. Try again." } else { &error };
            s.toast_error_now(words, None);
            s.sync();
        }
    }
}
