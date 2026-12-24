//! `GeminiVoiceSetupDialog` with `activatesVoice={false}`: Settings → Providers asks where Gemini
//! may appear, and says what leaves the device, before it changes Google's key or its access.

use aiden_core::Platform;
use aiden_icons::lucide::{AUDIO_LINES, KEY_ROUND, MIC_VOCAL, SHIELD_CHECK};
use aiden_provider_prefs::types::Provider;
use aiden_shared::gemini_usage_scope::{MODELS_AND_TRANSCRIPTION, TRANSCRIPTION_ONLY};
use aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards_with_icons};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::text::BadgeColor;
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, icon, row, text};

use crate::Look;
use crate::host::{ProvidersHost, ProvidersLoad};

/// Element keys.
pub const GEMINI_ACCESS_DIALOG: &str = "gemini-access-dialog";
/// The access choice.
pub const GEMINI_ACCESS_SCOPE: &str = "gemini-access";
/// "Update API key".
pub const GEMINI_ACCESS_KEY: &str = "gemini-access-update-key";

/// The open dialog (`geminiDialogOpen`, `geminiScope`, `geminiError`).
#[derive(Debug, Clone, Default)]
pub struct GeminiAccessUi {
    pub scope: String,
    pub error: Option<String>,
    pub dialog: DialogState,
}

fn google<H: ProvidersHost>(s: &H) -> Option<Provider> {
    match s.provider_list() {
        ProvidersLoad::Ready(list) => list.iter().find(|p| p.id == GOOGLE_PROVIDER_ID).cloned(),
        _ => None,
    }
}

/// `openBuiltinSetup`: Google asks for its access first, every other provider opens its setup.
pub fn open_connection_setup<H: ProvidersHost>(
    s: &mut H,
    provider: &Provider,
    method: Option<&str>,
    opener: Option<&str>,
    tx: &mut Tx,
) {
    if provider.id != GOOGLE_PROVIDER_ID {
        crate::dialogs::open_builtin_setup_from(s, provider, method, opener, tx);
        return;
    }
    // `defaultGeminiUsageScope`: a key saved before scopes existed keeps its chat models.
    let fallback = if provider.has_key { MODELS_AND_TRANSCRIPTION } else { TRANSCRIPTION_ONLY };
    let scope = s.gemini_usage_scope().unwrap_or(fallback).to_owned();
    let mut dialog = DialogState::new();
    dialog.open = true;
    dialog.opener = s.providers_ui_mut().take_editor_focus(opener);
    s.providers_ui_mut().gemini_access = Some(GeminiAccessUi { scope, error: None, dialog });
}

/// Google's key editor for the chosen access, which is saved with the key (`saveGeminiSetup`).
fn open_key_setup<H: ProvidersHost>(s: &mut H, provider: &Provider, tx: &mut Tx) {
    let Some(access) = s.providers_ui_mut().gemini_access.take() else { return };
    crate::dialogs::open_builtin_setup_from(s, provider, None, access.dialog.opener.as_deref(), tx);
    if let Some(setup) = s.providers_ui_mut().builtin.as_mut() {
        // `requireChatModel={settingUp.id !== GOOGLE_PROVIDER_ID}`.
        setup.allow_no_chat_model = true;
        setup.gemini_scope = Some(access.scope);
    }
}

/// `confirmGeminiSetup`.
fn confirm<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    let Some(scope) = s.providers_ui().gemini_access.as_ref().map(|access| access.scope.clone()) else { return };
    let error = match google(s) {
        None => "Google provider details are not available yet. Refresh and try again.".to_owned(),
        Some(provider) if !provider.has_key => return open_key_setup(s, &provider, tx),
        Some(_) => match s.save_gemini_usage_scope(&scope) {
            Ok(()) => {
                s.refetch_providers();
                close(s, tx);
                s.toast_success("Gemini access updated.", None);
                return;
            }
            Err(error) if error.is_empty() => "Couldn't update Gemini access.".to_owned(),
            Err(error) => error,
        },
    };
    if let Some(access) = s.providers_ui_mut().gemini_access.as_mut() {
        access.error = Some(error);
    }
}

fn close<H: ProvidersHost>(s: &mut H, tx: &mut Tx) {
    if let Some(opener) = s.providers_ui_mut().gemini_access.take().and_then(|access| access.dialog.opener) {
        let ring = tx.by_keys();
        tx.focus(opener.as_str(), ring);
    }
}

/// The dialog, while it is open.
pub(crate) fn view<H: ProvidersHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let access = host.providers_ui().gemini_access.as_ref()?;
    let provider = google(host);
    let has_key = provider.as_ref().is_some_and(|provider| provider.has_key);
    let [transcription, models] = [
        ChoiceCard {
            value: TRANSCRIPTION_ONLY.to_owned(),
            title: "Transcription only".to_owned(),
            description: "Allow Gemini transcription without changing your current Voice provider. Google models stay out of new model pickers.".to_owned(),
            badge: Some(("Recommended".to_owned(), BadgeColor::Blue)),
        },
        ChoiceCard {
            value: MODELS_AND_TRANSCRIPTION.to_owned(),
            title: "Models + transcription".to_owned(),
            description: "Allow Gemini transcription and add Google chat models without changing your current Voice provider.".to_owned(),
            badge: None,
        },
    ];
    let select = |s: &mut H, scope: &str| {
        if let Some(access) = s.providers_ui_mut().gemini_access.as_mut() {
            access.scope = scope.to_owned();
        }
    };
    let mut body = col().gap(16.0).child(radio_cards_with_icons(
        GEMINI_ACCESS_SCOPE,
        "Gemini access",
        &[(transcription, &MIC_VOCAL), (models, &AUDIO_LINES)],
        &access.scope,
        select,
        p,
        t,
    ));
    if has_key
        && access.scope == MODELS_AND_TRANSCRIPTION
        && let Some(models) = provider
            .as_ref()
            .and_then(|provider| crate::model_visibility::provider_model_visibility(host, provider, Some(false), look))
    {
        body = body.child(models);
    }
    body = body.child(privacy(host.platform(), look));
    let mut key_row = row().items_center().justify_between().gap(12.0).child(
        text(if has_key { "A Google API key is configured." } else { "A Google API key is required next." })
            .live_region(rune::LiveRegion::Polite)
            .font(t.small)
            .color(if has_key { p.text2 } else { p.text3 }),
    );
    if has_key {
        key_row = key_row.child(
            Button::new(GEMINI_ACCESS_KEY, "Update API key")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(|s: &mut H, tx| {
                    if let Some(provider) = google(s) {
                        open_key_setup(s, &provider, tx);
                    }
                })
                .build(p, t),
        );
    }
    body = body.child(key_row);
    if let Some(error) = &access.error {
        body = body.child(text(error.clone()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    }
    let footer = dialog_footer(
        DialogActions {
            key: GEMINI_ACCESS_DIALOG,
            cancel_label: None,
            confirm_label: Some(if has_key { "Save Gemini access" } else { "Continue to API key" }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(close::<H>),
            on_confirm: Box::new(confirm::<H>),
        },
        &access.dialog,
        p,
        t,
    );
    Some(dialog(
        DialogFrame {
            key: GEMINI_ACCESS_DIALOG,
            title: "Set up Google Gemini access?",
            description: Some(
                "Choose exactly where Gemini appears, then review what leaves this device. You can change this later.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: host.viewport(),
        },
        &access.dialog,
        body,
        Some(footer),
        close::<H>,
        &look.m,
        p,
        t,
    ))
}

fn privacy(platform: Platform, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let paste = match platform {
        Platform::MacOs => {
            "Accessibility is optional and used only to paste into another app; without it Aiden copies the transcript. Gemini does not need Screen Recording."
        }
        Platform::Linux => {
            "Aiden pastes into another app with a keystroke tool such as xdotool or ydotool, and copies the transcript when none works."
        }
        Platform::Other => "Aiden copies the transcript to the clipboard so you can paste it into another app.",
    };
    let item = |glyph: &'static rune::Icon, lead: &'static str, rest: String| {
        row().items_start().gap(8.0).child(icon(glyph, 14.0).color(p.text2).mt(2.0).a11y_hidden()).child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(text(lead).font(t.small_strong).color(p.text))
                .child(text(rest).font(t.small).color(p.text2).wrap()),
        )
    };
    col()
        .role("region")
        .label("Privacy & device access")
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.well)
        .padding(12.0)
        .gap(8.0)
        .child(text("Privacy & device access").role("heading").level(3).font(t.small_strong).color(p.text))
        .child(item(&MIC_VOCAL, "Cloud audio.", "Aiden streams your recording to Google. If Live transcription fails, Aiden uploads the saved recording only after you approve a retry that may incur another Gemini charge.".to_owned()))
        .child(item(&KEY_ROUND, "API key.", "Stored encrypted on this device and used for Gemini voice plus any existing chat already pinned to Google.".to_owned()))
        .child(item(&SHIELD_CHECK, "System permissions.", format!("Microphone is required to record. {paste}")))
}
