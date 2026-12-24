//! The Voice & Speech page's dialogs, drawn over the window rather than in the page: Gemini setup
//! (`renderer/components/settings/gemini-voice-setup-dialog.tsx`), "Delete this model?"
//! (`model-manager-view.tsx`), and Dictation history with its two confirmations
//! (`dictation-history-settings.tsx`).

use aiden_icons::lucide::{AUDIO_LINES, KEY_ROUND, MIC_VOCAL, SHIELD_CHECK};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards_with_icons};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, alert_dialog, dialog, dialog_footer,
};
use aiden_ui::components::text::BadgeColor;
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use aiden_voice::history::DictationHistoryRetention;
use rune::{El, Tx, col, icon, row, text};

use crate::history::{
    DictationHistoryAction, DictationHistoryState, dictation_history_list, dictation_history_summary,
};
use crate::local_voice::{LocalVoiceAction, LocalVoiceSettingsState};
use crate::voice_settings::{MODELS_AND_TRANSCRIPTION, TRANSCRIPTION_ONLY, VoiceInputAction, VoiceInputSettingsState};
use crate::{VoiceSpeechPageAction, VoiceSpeechPageState};

const GEMINI_KEY: &str = "gemini-disclosure";
const DELETE_KEY: &str = "model-delete";

/// The page's open dialogs, for the window's overlay layer.
pub fn voice_speech_dialogs<S: 'static>(
    state: &VoiceSpeechPageState,
    access: impl Fn(&mut S) -> &mut VoiceSpeechPageState + Copy + 'static,
    on_action: impl Fn(&mut S, VoiceSpeechPageAction) + Clone + 'static,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let (on_voice, on_history) = (on_action.clone(), on_action.clone());
    let gemini = gemini_setup_dialog(
        &state.voice_input,
        move |s: &mut S| &mut access(s).voice_input,
        move |s, a| on_voice(s, VoiceSpeechPageAction::VoiceInput(a)),
        viewport,
        m,
        p,
        t,
    );
    let delete = delete_model_dialog(
        &state.local_voice,
        move |s: &mut S| &mut access(s).local_voice,
        move |s, a| on_action(s, VoiceSpeechPageAction::LocalVoice(a)),
        viewport,
        m,
        p,
        t,
    );
    let history = dictation_history_dialogs(
        &state.history,
        move |s: &mut S| &mut access(s).history,
        on_history,
        viewport,
        m,
        p,
        t,
    );
    gemini.into_iter().chain(delete).chain(history).collect()
}

/// `DictationHistorySheet` and the History group's confirmations: “Turn off dictation history?”,
/// and “Clear dictation history?” over the list.
pub fn dictation_history_dialogs<S: 'static>(
    state: &DictationHistoryState,
    access: impl Fn(&mut S) -> &mut DictationHistoryState + Copy + 'static,
    on_action: impl Fn(&mut S, VoiceSpeechPageAction) + Clone + 'static,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let alert =
        |key: &str, title: &str, description: &str, footer: El, busy: bool, close: fn(&mut DictationHistoryState)| {
            let frame = AlertFrame { key, title, description: Some(description), layer: DialogLayer::Modal, viewport };
            let dialog = open_busy(busy);
            alert_dialog(frame, &dialog, None, footer, move |s: &mut S, _tx: &mut Tx| close(access(s)), m, p, t)
        };
    let mut open = Vec::new();
    if state.confirm_off {
        let turn_off = on_action.clone();
        let footer = dialog_footer(
            DialogActions {
                key: "history-off",
                cancel_label: None,
                confirm_label: Some("Turn off and delete"),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: true,
                on_cancel: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).confirm_off = false),
                on_confirm: Box::new(move |s: &mut S, _tx: &mut Tx| {
                    let history = access(s);
                    history.confirm_off = false;
                    history.saving = true;
                    turn_off(s, VoiceSpeechPageAction::HistoryRetention(DictationHistoryRetention::Off));
                }),
            },
            &open_state(),
            p,
            t,
        );
        open.push(alert(
            "history-off-dialog",
            "Turn off dictation history?",
            "Every saved dictation and recording on this device is deleted, starred ones included, and new dictations aren’t saved.",
            footer,
            false,
            |history| history.confirm_off = false,
        ));
    }
    if state.history_open {
        open.push(history_sheet(state, access, on_action.clone(), viewport, m, p, t));
    }
    if state.confirm_clear {
        let footer = dialog_footer(
            DialogActions {
                key: "history-clear",
                cancel_label: None,
                confirm_label: Some("Clear all"),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: true,
                on_cancel: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).confirm_clear = false),
                // `keepOpenOnConfirm`: the host closes it once everything is deleted.
                on_confirm: Box::new(move |s: &mut S, _tx: &mut Tx| {
                    let history = access(s);
                    history.clearing = true;
                    history.playing_id = None;
                    on_action(s, VoiceSpeechPageAction::HistoryItem(DictationHistoryAction::ClearAll));
                }),
            },
            &open_busy(state.clearing),
            p,
            t,
        );
        open.push(alert(
            "history-clear-dialog",
            "Clear dictation history?",
            "Every saved dictation and recording on this device is deleted, starred ones included.",
            footer,
            state.clearing,
            |history| history.confirm_clear = false,
        ));
    }
    open
}

fn history_sheet<S: 'static>(
    state: &DictationHistoryState,
    access: impl Fn(&mut S) -> &mut DictationHistoryState + Copy + 'static,
    on_action: impl Fn(&mut S, VoiceSpeechPageAction) + Clone + 'static,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let (close, dismiss) = (on_action.clone(), on_action.clone());
    let mut body = col().w_full();
    if let Some(items) = state.items.as_deref().filter(|items| !items.is_empty()) {
        // `mb-1 flex items-center justify-between gap-3 pl-3`: the summary, then "Clear all…".
        body = body.child(
            row()
                .key("history-summary-row")
                .items_center()
                .justify_between()
                .gap(12.0)
                .pl(12.0)
                .mb(4.0)
                .child(text(dictation_history_summary(items)).key("history-summary").font(t.small).color(p.text2))
                .child(
                    Button::new("history-clear-all", "Clear all…")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| access(s).confirm_clear = true)
                        .build(p, t),
                ),
        );
    }
    body = body.child(dictation_history_list(
        state,
        move |s: &mut S, action| on_action(s, VoiceSpeechPageAction::HistoryItem(action)),
        p,
        t,
    ));
    let dialog_state = open_state();
    let footer = dialog_footer(
        DialogActions {
            key: "history",
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, _tx: &mut Tx| close(s, VoiceSpeechPageAction::HistoryOpen(false))),
            on_confirm: Box::new(|_s: &mut S, _tx: &mut Tx| {}),
        },
        &dialog_state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: "dictation-history-sheet",
            title: "Dictation history",
            description: Some(
                "Saved only on this device. Retry transcribes a recording again with your current voice settings and copies the text.",
            ),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        &dialog_state,
        body,
        Some(footer),
        move |s: &mut S, _tx: &mut Tx| dismiss(s, VoiceSpeechPageAction::HistoryOpen(false)),
        m,
        p,
        t,
    )
}

fn open_state() -> DialogState {
    let mut state = DialogState::new();
    state.open = true;
    state
}

fn open_busy(busy: bool) -> DialogState {
    let mut state = open_state();
    state.busy = busy;
    state
}

/// The model manager's "Delete this model?".
pub fn delete_model_dialog<S: 'static>(
    local: &LocalVoiceSettingsState,
    access: impl Fn(&mut S) -> &mut LocalVoiceSettingsState + Copy + 'static,
    on_action: impl Fn(&mut S, LocalVoiceAction) + 'static,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let id = local.confirm_delete.clone()?;
    let name = &local.models.iter().find(|model| model.id == id)?.name;
    let state = open_state();
    let footer = dialog_footer(
        DialogActions {
            key: DELETE_KEY,
            cancel_label: None,
            confirm_label: Some("Delete"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).confirm_delete = None),
            on_confirm: Box::new(move |s: &mut S, _tx: &mut Tx| {
                access(s).confirm_delete = None;
                on_action(s, LocalVoiceAction::DeleteModel(id.clone()));
            }),
        },
        &state,
        p,
        t,
    );
    Some(alert_dialog(
        AlertFrame {
            key: DELETE_KEY,
            title: "Delete this model?",
            description: Some(&format!("“{name}” will be removed from this device. You can download it again later.")),
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        None,
        footer,
        move |s: &mut S, _tx: &mut Tx| access(s).confirm_delete = None,
        m,
        p,
        t,
    ))
}

/// `GeminiVoiceSetupDialog` (activating voice): access choice, privacy, key status.
pub fn gemini_setup_dialog<S: 'static>(
    state: &VoiceInputSettingsState,
    access: impl Fn(&mut S) -> &mut VoiceInputSettingsState + Copy + 'static,
    on_action: impl Fn(&mut S, VoiceInputAction) + Clone + 'static,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !state.gemini_disclosure_open {
        return None;
    }
    let has_key = state.google_has_key;
    let [transcription, models] = [
        ChoiceCard {
            value: TRANSCRIPTION_ONLY.to_owned(),
            title: "Transcription only".to_owned(),
            description: "Use Gemini for Voice and Dictation. Google models stay out of new model pickers; existing chats keep their pinned model.".to_owned(),
            badge: Some(("Recommended".to_owned(), BadgeColor::Blue)),
        },
        ChoiceCard {
            value: MODELS_AND_TRANSCRIPTION.to_owned(),
            title: "Models + transcription".to_owned(),
            description: "Use Gemini for voice and add Google chat models throughout Aiden.".to_owned(),
            badge: None,
        },
    ];
    let scope_group = radio_cards_with_icons(
        "gemini-access",
        "Gemini access",
        &[(transcription, &MIC_VOCAL), (models, &AUDIO_LINES)],
        &state.gemini_scope,
        move |s: &mut S, v: &str| access(s).gemini_scope = v.to_owned(),
        p,
        t,
    );
    let permissions = if state.accessibility_paste {
        "Accessibility is optional and used only to paste into another app; without it Aiden copies the transcript. Gemini does not need Screen Recording."
    } else if state.linux_paste {
        "Aiden pastes into another app with a keystroke tool such as xdotool or ydotool, and copies the transcript when none works."
    } else {
        "Aiden copies the transcript to the clipboard so you can paste it into another app."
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
    let privacy = col()
        .key("gemini-privacy")
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.well)
        .padding(12.0)
        .gap(8.0)
        .child(text("Privacy & device access").role("heading").font(t.small_strong).color(p.text))
        .child(item(&MIC_VOCAL, "Cloud audio.", "Aiden streams your recording to Google. If Live transcription fails, Aiden uploads the saved recording only after you approve a retry that may incur another Gemini charge.".to_owned()))
        .child(item(&KEY_ROUND, "API key.", "Stored encrypted on this device and used for Gemini voice plus any existing chat already pinned to Google.".to_owned()))
        .child(item(&SHIELD_CHECK, "System permissions.", format!("Microphone is required to record. {permissions}")));
    let cb_manage = on_action.clone();
    let mut key_row = row().items_center().justify_between().gap(12.0).child(
        text(if has_key { "A Google API key is configured." } else { "A Google API key is required next." })
            .font(t.small)
            .color(if has_key { p.text2 } else { p.text3 }),
    );
    if has_key {
        key_row = key_row.child(
            Button::new("gemini-update-key", "Update API key")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| {
                    let st = access(s);
                    st.gemini_disclosure_open = false;
                    let scope = st.gemini_scope.clone();
                    cb_manage(s, VoiceInputAction::StartGoogleApiKeySetup { scope });
                })
                .build(p, t),
        );
    }
    let mut body = col().gap(16.0).child(scope_group).child(privacy).child(key_row);
    if let Some(err) = &state.gemini_error {
        body = body.child(text(err.clone()).role("alert").font(t.small).color(p.status(Tone::Red).ink));
    }
    let dialog_state = open_state();
    let footer = dialog_footer(
        DialogActions {
            key: GEMINI_KEY,
            cancel_label: None,
            confirm_label: Some(if has_key { "Use Gemini" } else { "Continue to API key" }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).gemini_disclosure_open = false),
            on_confirm: Box::new(move |s: &mut S, _tx: &mut Tx| {
                let st = access(s);
                let scope = st.gemini_scope.clone();
                // `confirmGeminiSetup`: with a key the dialog stays until the save lands.
                let action = if has_key {
                    VoiceInputAction::ConfirmGeminiVoiceSetup { scope }
                } else {
                    st.gemini_disclosure_open = false;
                    VoiceInputAction::StartGoogleApiKeySetup { scope }
                };
                on_action(s, action);
            }),
        },
        &dialog_state,
        p,
        t,
    );
    Some(dialog(
        DialogFrame {
            key: GEMINI_KEY,
            title: "Use Google Gemini for voice?",
            description: Some(
                "Choose exactly where Gemini appears, then review what leaves this device. You can change this later.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &dialog_state,
        body,
        Some(footer),
        move |s: &mut S, _tx: &mut Tx| access(s).gemini_disclosure_open = false,
        m,
        p,
        t,
    ))
}
