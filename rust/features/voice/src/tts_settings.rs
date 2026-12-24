//! Text to Speech (Read aloud) settings (`renderer/components/settings/tts-settings.tsx`).

use aiden_icons::lucide;
use aiden_tts::{
    TTS_LIMITS, TtsCredentialSource, TtsDeliveryPreferences, TtsDeliveryPreset, TtsModelId, TtsReadingPreferences,
    TtsSelectedVoice, TtsSettingsPatch, TtsSettingsV1, TtsVoiceKind, TtsVoiceSummary,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{MIN_FIELD_W, SelectSize, select_trigger};
use aiden_ui::components::overlay::info_hint;
use aiden_ui::components::settings::{
    Chrome, DisclosureOpenState, FieldLayout, field, field_set, field_with, settings_disclosure,
};
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, TextEdit, col, icon, row, text, text_input};

/// Settings snapshot projected from main (`TtsSettingsSnapshot`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TtsSettingsSnapshotView {
    pub settings: TtsSettingsV1,
    pub settings_revision: String,
    pub credential_ready: bool,
    pub credential_source_label: String,
}

/// The `Select` whose listbox is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TtsSelect {
    CredentialSource,
    Model,
    Voice,
    DeliveryStyle,
}

/// `DEFAULT_VOICE`: the option that clears the chosen voice.
const DEFAULT_VOICE: &str = "__default__";

/// State for the Settings → Voice & Speech → Text to Speech section.
#[derive(Clone, Debug)]
pub struct TtsSettingsState {
    pub snapshot: Option<TtsSettingsSnapshotView>,
    pub load_error: bool,
    pub voices: Vec<TtsVoiceSummary>,
    pub saving: bool,
    pub dedicated_key: TextEdit,
    pub dedicated_key_focused: bool,
    pub delivery_note: TextEdit,
    pub delivery_note_focused: bool,
    pub preview_active: bool,
    pub preview_error: Option<String>,
    pub open_select: Option<TtsSelect>,
    /// `localComputerNoun(platform)`: "Mac" on macOS, "computer" elsewhere.
    pub computer_noun: &'static str,
    /// Disclosure fold for "Delivery & code reading" when Read aloud is on (`#1136`).
    pub delivery_fold: DisclosureOpenState,
    /// Disclosure fold for "Voice and model options" when Read aloud is off (`#1136`).
    pub disabled_options_fold: DisclosureOpenState,
    /// The key of the open `InfoHint`.
    pub open_hint: aiden_ui::info_hint::OpenHint,
}

impl Default for TtsSettingsState {
    fn default() -> Self {
        Self {
            snapshot: None,
            load_error: false,
            voices: Vec::new(),
            saving: false,
            // `type="password"`: the key is never shown.
            dedicated_key: TextEdit::default().secure(),
            dedicated_key_focused: false,
            delivery_note: TextEdit::default(),
            delivery_note_focused: false,
            preview_active: false,
            preview_error: None,
            open_select: None,
            computer_noun: "computer",
            delivery_fold: DisclosureOpenState::default(),
            disabled_options_fold: DisclosureOpenState::default(),
            open_hint: aiden_ui::info_hint::OpenHint::default(),
        }
    }
}

impl TtsSettingsState {
    /// Commit delivery note on blur only when it changed from the saved settings.
    pub fn commit_delivery_note_on_blur(&self) -> Option<TtsSettingsPatch> {
        let snap = self.snapshot.as_ref()?;
        let bounded: String = self.delivery_note.text.chars().take(TTS_LIMITS.delivery_note_max_chars).collect();
        if bounded == snap.settings.delivery.note {
            return None;
        }
        Some(TtsSettingsPatch {
            delivery: Some(TtsDeliveryPreferences { preset: snap.settings.delivery.preset, note: bounded }),
            ..TtsSettingsPatch::default()
        })
    }

    /// Update the draft delivery note, clamping to `TTS_LIMITS.delivery_note_max_chars`.
    pub fn set_delivery_note(&mut self, value: &str) {
        value.clone_into(&mut self.delivery_note.text);
        self.bound_delivery_note();
    }

    /// The field's `maxLength`, keeping the caret inside the text that is left.
    fn bound_delivery_note(&mut self) {
        let note = &mut self.delivery_note;
        if let Some((end, _)) = note.text.char_indices().nth(TTS_LIMITS.delivery_note_max_chars) {
            note.text.truncate(end);
            note.set_caret(end);
        }
    }
}

/// Actions emitted by `tts_settings_view`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TtsSettingsAction {
    Retry,
    Patch(TtsSettingsPatch),
    SaveDedicatedKey(String),
    ClearDedicatedKey,
    Preview,
    StopPreview,
    ClearCache,
}

/// Stop any audible preview before wiping the session cache, then report the outcome.
pub fn clear_generated_audio(
    mut stop_preview: impl FnMut(),
    mut clear_cache: impl FnMut() -> Result<(), String>,
    mut notify: impl FnMut(&str),
) {
    stop_preview();
    match clear_cache() {
        Ok(()) => notify("Generated audio cleared."),
        Err(_) => notify("Could not clear generated audio."),
    }
}

/// `TTS_MODEL_IDS`, in order.
const MODELS: [TtsModelId; 2] = [TtsModelId::Gemini38FlashTts, TtsModelId::Gemini38FlashLiteTts];

/// `PRESET_LABELS`, in order.
const PRESETS: [(&str, TtsDeliveryPreset); 3] = [
    ("neutral", TtsDeliveryPreset::Neutral),
    ("conversational", TtsDeliveryPreset::Conversational),
    ("calm", TtsDeliveryPreset::Calm),
];

fn model_label(model: TtsModelId) -> &'static str {
    match model {
        TtsModelId::Gemini38FlashTts => "Gemini 3.8 Flash TTS",
        TtsModelId::Gemini38FlashLiteTts => "Gemini 3.8 Flash-Lite TTS",
    }
}

fn preset_label(preset: TtsDeliveryPreset) -> &'static str {
    match preset {
        TtsDeliveryPreset::Neutral => "Neutral",
        TtsDeliveryPreset::Conversational => "Conversational",
        TtsDeliveryPreset::Calm => "Calm",
    }
}

/// A `Select` row's control: the trigger plus its open listbox.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn tts_select<S: 'static>(
    which: TtsSelect,
    key: &str,
    label: &str,
    value: &str,
    width: f32,
    (open, disabled): (bool, bool),
    access: impl Fn(&mut S) -> &mut TtsSettingsState + Copy + 'static,
    options: Vec<(String, String, bool)>,
    choose: impl Fn(&mut S, &str) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let open = open && !disabled;
    let trigger = select_trigger(
        key,
        label,
        value,
        open,
        (SelectSize::Small, disabled),
        move |s: &mut S| {
            let state = access(s);
            state.open_select = if state.open_select == Some(which) { None } else { Some(which) };
        },
        p,
        t,
    )
    .w(width);
    let mut control = col().gap(4.0).child(trigger);
    if open {
        let mut menu = crate::with_shadows(
            col()
                .key(format!("{key}-menu"))
                .role("listbox")
                .label(label.to_owned())
                .gap(2.0)
                .padding(4.0)
                .min_w(width.max(180.0))
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .anchored(key.to_owned(), rune::Side::Bottom, rune::Align::End, 4.0)
                .raise(),
            p.elevation.popover,
        );
        for (option, option_label, selected) in options {
            let choose = choose.clone();
            let mut opt = row()
                .key(format!("{key}-opt-{option}"))
                .role("option")
                .label(option_label.clone())
                .checked(selected)
                .focusable(true)
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut S| {
                    access(s).open_select = None;
                    if !selected {
                        choose(s, &option);
                    }
                })
                .child(text(option_label).font(t.small).color(p.text));
            if selected {
                opt = opt.child(icon(&lucide::CHECK, 14.0).color(p.accent).a11y_hidden());
            }
            menu = menu.child(opt);
        }
        control = control.child(menu);
    }
    control
}

fn input_shell(key: &str, input: El, focused: bool, p: &Pal) -> El {
    let fill = if focused { p.control } else { p.input };
    row()
        .key(format!("{key}-shell"))
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(aiden_theme::generated::RADII.control)
        .border(1.0, p.border_field)
        .hover_border(aiden_ui::components::field::hover_border(p))
        .fill(fill)
        .focus_within_flat()
        .child(input)
}

/// Stateless Text to Speech settings surface (`TtsSettingsView`).
pub fn tts_settings_view<S: 'static>(
    state: &TtsSettingsState,
    access: impl Fn(&mut S) -> &mut TtsSettingsState + Copy + 'static,
    on_action: impl Fn(&mut S, TtsSettingsAction) + Clone + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(snapshot) = &state.snapshot else {
        if !state.load_error {
            return col()
                .key("tts-settings-loading")
                .w_full()
                .py(12.0)
                .label("Loading Text to Speech settings")
                .child(text("Loading Text to Speech settings").font(t.small).color(p.text3));
        }
        let cb_retry = on_action;
        return row()
            .key("tts-settings-load-error")
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .px(12.0)
            .py(12.0)
            .radius(aiden_theme::generated::RADII.control)
            .fill(p.status(Tone::Red).surface)
            .role("alert")
            .child(text("Text to Speech settings could not be loaded.").font(t.small).color(p.status(Tone::Red).ink))
            .child(
                Button::new("tts-retry", "Try again")
                    .size(Size::Small)
                    .variant(Variant::Muted)
                    .on_press(move |s: &mut S, _tx| {
                        cb_retry(s, TtsSettingsAction::Retry);
                    })
                    .build(p, t),
            );
    };

    let settings = &snapshot.settings;
    let saving = state.saving;

    // --- Group 1: Setup ---
    let mut setup_rows: Vec<El> = Vec::new();

    // Read aloud switch
    let cb_enabled = on_action.clone();
    let enabled_now = settings.enabled;
    let mut enabled_toggle = switch(
        "tts-enabled-switch",
        "Read aloud",
        enabled_now,
        move |s: &mut S| {
            if access(s).saving {
                return;
            }
            cb_enabled(
                s,
                TtsSettingsAction::Patch(TtsSettingsPatch {
                    enabled: Some(!enabled_now),
                    ..TtsSettingsPatch::default()
                }),
            );
        },
        p,
    );
    if saving {
        enabled_toggle = enabled_toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    setup_rows.push(field(
        "tts-field-enabled",
        "Read aloud",
        Some("Only the selected response is sent to Google when you press the speaker."),
        enabled_toggle,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    // Google API key source combobox (in Setup when enabled or credential not ready; else in disabled fold)
    let cb_cred_src = on_action.clone();
    let source = settings.credential_source;
    let cred_label = |source| match source {
        TtsCredentialSource::SavedGoogle => "Use saved Google key",
        TtsCredentialSource::Dedicated => "Dedicated key",
    };
    let api_key_source_row = field(
        "tts-field-credential-source",
        "Google API key",
        Some("Reuse your saved Google provider key, or save a dedicated key used only for speech."),
        tts_select(
            TtsSelect::CredentialSource,
            "tts-credential-source",
            "Google API key source",
            cred_label(source),
            224.0,
            (state.open_select == Some(TtsSelect::CredentialSource), saving),
            access,
            [("saved-google", TtsCredentialSource::SavedGoogle), ("dedicated", TtsCredentialSource::Dedicated)]
                .into_iter()
                .map(|(value, option)| (value.to_owned(), cred_label(option).to_owned(), option == source))
                .collect(),
            move |s: &mut S, value: &str| {
                let credential_source = match value {
                    "dedicated" => TtsCredentialSource::Dedicated,
                    _ => TtsCredentialSource::SavedGoogle,
                };
                cb_cred_src(
                    s,
                    TtsSettingsAction::Patch(TtsSettingsPatch {
                        credential_source: Some(credential_source),
                        ..TtsSettingsPatch::default()
                    }),
                );
            },
            p,
            t,
        ),
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    );
    let mut deferred_api_key_row: Option<El> = None;
    if settings.enabled || !snapshot.credential_ready {
        setup_rows.push(api_key_source_row);
    } else {
        deferred_api_key_row = Some(api_key_source_row);
    }

    // Dedicated key row (only when credentialSource == "dedicated")
    if settings.credential_source == TtsCredentialSource::Dedicated {
        let cb_save_key = on_action.clone();
        let cb_clear_key = on_action.clone();
        let can_save = !saving && !state.dedicated_key.text.trim().is_empty();
        let key_input = text_input(&state.dedicated_key, t.regular)
            .key("tts-dedicated-key-input")
            .label("Dedicated Google API key")
            .single_line()
            .placeholder("Paste a Google API key", p.text3)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .disabled(saving)
            .no_focus_ring()
            .on_focus_change(move |s: &mut S, on: bool, _tx: &mut rune::Tx| {
                access(s).dedicated_key_focused = on;
            })
            .on_edit(move |s: &mut S| &mut access(s).dedicated_key);

        setup_rows.push(field(
            "tts-field-dedicated-key",
            "Dedicated key",
            Some(&format!(
                "Stored encrypted on this {}. The value is never read back into settings.",
                state.computer_noun
            )),
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    input_shell("tts-dedicated-key", key_input.min_w(MIN_FIELD_W), state.dedicated_key_focused, p)
                        .grow(1.0),
                )
                .child(
                    Button::new("tts-save-dedicated-key", "Save key")
                        .size(Size::Small)
                        .variant(Variant::Muted)
                        .disabled(!can_save)
                        .on_press(move |s: &mut S, _tx| {
                            let key = access(s).dedicated_key.text.trim().to_owned();
                            if !key.is_empty() {
                                // The host clears the draft once the key is stored.
                                cb_save_key(s, TtsSettingsAction::SaveDedicatedKey(key));
                            }
                        })
                        .build(p, t),
                )
                .child(
                    Button::new("tts-clear-dedicated-key", "Remove")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(saving)
                        .on_press(move |s: &mut S, _tx| {
                            cb_clear_key(s, TtsSettingsAction::ClearDedicatedKey);
                        })
                        .build(p, t),
                ),
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        ));
    }

    // Status
    let status_text = if snapshot.credential_ready {
        format!("Connected · {}", snapshot.credential_source_label)
    } else {
        "Needs setup".to_owned()
    };
    setup_rows.push(field(
        "tts-field-status",
        "Status",
        Some("Credentials stay encrypted; only readiness is shown."),
        text(status_text).key("tts-status-text").font(t.regular).color(if snapshot.credential_ready {
            p.text2
        } else {
            p.text3
        }),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    // Speech model (in Setup when enabled; folded into Voice and model options when disabled)
    let cb_model = on_action.clone();
    let model_now = settings.model;
    let model_hint = info_hint(
        "tts-model-hint",
        "speech model",
        "Flash is quality-oriented for natural speech. Flash-Lite is faster and lower cost for everyday reading.",
        &state.open_hint,
        move |s: &mut S| &mut access(s).open_hint,
        m,
        p,
        t,
    );
    let speech_model_row = field_with(
        "tts-field-model",
        "Speech model",
        Some(model_hint),
        Some("Choose between higher quality and lower cost."),
        tts_select(
            TtsSelect::Model,
            "tts-model-select",
            "Speech model",
            model_label(model_now),
            224.0,
            (state.open_select == Some(TtsSelect::Model), saving),
            access,
            MODELS.iter().map(|m| (m.as_str().to_owned(), model_label(*m).to_owned(), *m == model_now)).collect(),
            move |s: &mut S, value: &str| {
                if let Some(model) = MODELS.iter().copied().find(|m| m.as_str() == value) {
                    cb_model(
                        s,
                        TtsSettingsAction::Patch(TtsSettingsPatch {
                            model: Some(model),
                            ..TtsSettingsPatch::default()
                        }),
                    );
                }
            },
            p,
            t,
        ),
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    );
    let mut deferred_model_row: Option<El> = None;
    if settings.enabled {
        setup_rows.push(speech_model_row);
    } else {
        deferred_model_row = Some(speech_model_row);
    }

    // --- Group 2: Voice and delivery (primary) + Delivery & code reading (fold) ---
    let mut primary_voice_rows: Vec<El> = Vec::new();
    let mut delivery_code_rows: Vec<El> = Vec::new();

    let current_voice_label = match &settings.selected_voice {
        Some(sel) => state
            .voices
            .iter()
            .find(|v| v.provider_voice_id == sel.local_voice_id)
            .map(|v| v.name.clone())
            .unwrap_or_else(|| sel.local_voice_id.clone()),
        None => "Default (Kore)".to_owned(),
    };
    let cb_voice = on_action.clone();
    let chosen_voice = settings.selected_voice.as_ref().map(|v| v.local_voice_id.clone());
    let voice_options: Vec<(String, String, bool)> =
        std::iter::once((DEFAULT_VOICE.to_owned(), "Default (Kore)".to_owned(), chosen_voice.is_none()))
            .chain(state.voices.iter().map(|v| {
                (v.provider_voice_id.clone(), v.name.clone(), chosen_voice.as_deref() == Some(&v.provider_voice_id))
            }))
            .collect();
    let preview_disabled = !state.preview_active && (saving || !settings.enabled || !snapshot.credential_ready);
    let preview_label = if state.preview_active { "Stop preview" } else { "Preview sample" };
    let preview_active = state.preview_active;
    let cb_preview = on_action.clone();

    let mut voice_control = col().gap(8.0).child(
        row()
            .items_center()
            .gap(8.0)
            .child(tts_select(
                TtsSelect::Voice,
                "tts-voice-select",
                "Read aloud voice",
                &current_voice_label,
                176.0,
                (state.open_select == Some(TtsSelect::Voice), saving),
                access,
                voice_options,
                move |s: &mut S, value: &str| {
                    let selected = (value != DEFAULT_VOICE)
                        .then(|| TtsSelectedVoice { kind: TtsVoiceKind::Prebuilt, local_voice_id: value.to_owned() });
                    cb_voice(
                        s,
                        TtsSettingsAction::Patch(TtsSettingsPatch {
                            selected_voice: Some(selected),
                            ..TtsSettingsPatch::default()
                        }),
                    );
                },
                p,
                t,
            ))
            .child(
                Button::new("tts-preview-button", preview_label)
                    .size(Size::Small)
                    .variant(Variant::Muted)
                    .disabled(preview_disabled)
                    .on_press(move |s: &mut S, _tx| {
                        if preview_active {
                            cb_preview(s, TtsSettingsAction::StopPreview);
                        } else {
                            cb_preview(s, TtsSettingsAction::Preview);
                        }
                    })
                    .build(p, t),
            ),
    );
    if let Some(err_msg) = &state.preview_error {
        voice_control = voice_control.child(
            text(err_msg.clone()).key("tts-preview-error").font(t.small).color(p.status(Tone::Red).ink).role("alert"),
        );
    }
    primary_voice_rows.push(field(
        "tts-field-voice",
        "Voice",
        Some("Prebuilt Gemini voices. Selecting a voice does not speak."),
        voice_control,
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    ));

    // Delivery style
    let cb_preset = on_action.clone();
    let cur_note = settings.delivery.note.clone();
    let preset_now = settings.delivery.preset;
    primary_voice_rows.push(field(
        "tts-field-delivery-style",
        "Delivery style",
        Some("A short preset applied as the speech style instruction."),
        tts_select(
            TtsSelect::DeliveryStyle,
            "tts-delivery-style-select",
            "Delivery style",
            preset_label(preset_now),
            176.0,
            (state.open_select == Some(TtsSelect::DeliveryStyle), saving),
            access,
            PRESETS.iter().map(|(v, o)| ((*v).to_owned(), preset_label(*o).to_owned(), *o == preset_now)).collect(),
            move |s: &mut S, value: &str| {
                if let Some((_, preset)) = PRESETS.iter().find(|(v, _)| *v == value) {
                    cb_preset(
                        s,
                        TtsSettingsAction::Patch(TtsSettingsPatch {
                            delivery: Some(TtsDeliveryPreferences { preset: *preset, note: cur_note.clone() }),
                            ..TtsSettingsPatch::default()
                        }),
                    );
                }
            },
            p,
            t,
        ),
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    ));

    // Optional delivery note
    let cb_note_blur = on_action.clone();
    let note_input = text_input(&state.delivery_note, t.regular)
        .key("tts-delivery-note-input")
        .label("Optional delivery note")
        .single_line()
        .placeholder("e.g. slightly slower pace", p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .disabled(saving)
        .no_focus_ring()
        .on_focus_change(move |s: &mut S, on: bool, _tx: &mut rune::Tx| {
            let st = access(s);
            st.delivery_note_focused = on;
            if !on && let Some(patch) = st.commit_delivery_note_on_blur() {
                cb_note_blur(s, TtsSettingsAction::Patch(patch));
            }
        })
        .on_edit(move |s: &mut S| {
            let st = access(s);
            st.bound_delivery_note();
            &mut st.delivery_note
        });
    delivery_code_rows.push(field(
        "tts-field-delivery-note",
        "Optional delivery note",
        Some("Up to 240 characters, applied only as a delivery instruction."),
        input_shell("tts-delivery-note", note_input, state.delivery_note_focused, p),
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    ));

    // Read inline code switch
    let cb_inline = on_action.clone();
    let reading_now = settings.reading;
    let mut inline_toggle = switch(
        "tts-inline-code-switch",
        "Read inline code",
        reading_now.inline_code,
        move |s: &mut S| {
            if access(s).saving {
                return;
            }
            cb_inline(
                s,
                TtsSettingsAction::Patch(TtsSettingsPatch {
                    reading: Some(TtsReadingPreferences {
                        inline_code: !reading_now.inline_code,
                        fenced_code: reading_now.fenced_code,
                    }),
                    ..TtsSettingsPatch::default()
                }),
            );
        },
        p,
    );
    if saving {
        inline_toggle = inline_toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    delivery_code_rows.push(field(
        "tts-field-inline-code",
        "Read inline code",
        Some("Speak short inline names, commands, and flags literally."),
        inline_toggle,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    // Read fenced code blocks switch
    let cb_fenced = on_action.clone();
    let mut fenced_toggle = switch(
        "tts-fenced-code-switch",
        "Read fenced code blocks",
        reading_now.fenced_code,
        move |s: &mut S| {
            if access(s).saving {
                return;
            }
            cb_fenced(
                s,
                TtsSettingsAction::Patch(TtsSettingsPatch {
                    reading: Some(TtsReadingPreferences {
                        inline_code: reading_now.inline_code,
                        fenced_code: !reading_now.fenced_code,
                    }),
                    ..TtsSettingsPatch::default()
                }),
            );
        },
        p,
    );
    if saving {
        fenced_toggle = fenced_toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    delivery_code_rows.push(field(
        "tts-field-fenced-code",
        "Read fenced code blocks",
        Some("Off by default; skipped blocks are announced next to the speaker action."),
        fenced_toggle,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    // --- Group 3: Privacy and storage ---
    let mut privacy_rows: Vec<El> = Vec::new();

    privacy_rows.push(field(
        "tts-field-cloud-processing",
        "Cloud processing",
        Some("Applies to responses from every provider, including local models."),
        col()
            .key("tts-cloud-processing-callout")
            .px(12.0)
            .py(12.0)
            .radius(aiden_theme::generated::RADII.control)
            .fill(p.control)
            .child(
                text("Read aloud sends the selected response text to Google. This also applies to responses generated by local models. Usage may be billed to your Google account.")
                    .font(t.small)
                    .color(p.text2),
            ),
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    ));

    let cb_clear_cache = on_action;
    privacy_rows.push(field(
        "tts-field-audio-retention",
        "Audio retention",
        Some("Generated speech is kept in a bounded session cache and never enters chats or exports."),
        Button::new("tts-clear-cache-button", "Clear generated audio")
            .size(Size::Small)
            .variant(Variant::Muted)
            .disabled(saving)
            .on_press(move |s: &mut S, _tx| {
                cb_clear_cache(s, TtsSettingsAction::ClearCache);
            })
            .build(p, t),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    let has_delivery_note = !state.delivery_note.text.trim().is_empty();
    let delivery_summary = format!(
        "{} · Inline code {} · Code blocks {}",
        if has_delivery_note { "Custom note" } else { "No note" },
        if reading_now.inline_code { "on" } else { "off" },
        if reading_now.fenced_code { "on" } else { "off" },
    );
    let disabled_options_summary = format!(
        "{} · {} · {} · {}",
        match settings.credential_source {
            TtsCredentialSource::SavedGoogle => "Saved Google key",
            TtsCredentialSource::Dedicated => "Dedicated key",
        },
        model_label(model_now),
        current_voice_label,
        preset_label(preset_now)
    );

    let mut root = col().key("tts-settings-root").w_full().child(field_set(
        "tts-group-setup",
        "Setup",
        None,
        setup_rows,
        Chrome::Settings,
        p,
        t,
    ));
    if settings.enabled {
        let delivery_open = state.delivery_fold.is_open(false, false);
        root = root
            .child(field_set(
                "tts-group-voice-delivery",
                "Voice and delivery",
                None,
                primary_voice_rows,
                Chrome::Settings,
                p,
                t,
            ))
            .child(settings_disclosure(
                "tts-delivery-code-fold",
                "Delivery & code reading",
                Some(&delivery_summary),
                None,
                delivery_open,
                col().w_full().children(delivery_code_rows),
                move |s: &mut S| {
                    access(s).delivery_fold.toggle(false, false);
                },
                Chrome::Settings,
                p,
                t,
            ));
    } else {
        let default_open = state.preview_active;
        let disabled_open = state.disabled_options_fold.is_open(default_open, false);
        let mut folded_body = col().w_full();
        if let Some(row_el) = deferred_api_key_row {
            folded_body = folded_body.child(row_el);
        }
        if let Some(row_el) = deferred_model_row {
            folded_body = folded_body.child(row_el);
        }
        folded_body = folded_body.children(primary_voice_rows).children(delivery_code_rows);
        root = root.child(settings_disclosure(
            "tts-disabled-options-fold",
            "Voice and model options",
            Some(&disabled_options_summary),
            None,
            disabled_open,
            folded_body,
            move |s: &mut S| {
                access(s).disabled_options_fold.toggle(default_open, false);
            },
            Chrome::Settings,
            p,
            t,
        ));
    }
    if let Some(err_msg) = &state.preview_error {
        root = root.child(
            col().px(16.0).mb(28.0).child(
                text(err_msg.clone())
                    .key("tts-preview-error-banner")
                    .font(t.small)
                    .color(p.status(Tone::Red).ink)
                    .role("alert"),
            ),
        );
    }
    root.child(field_set(
        "tts-group-privacy-storage",
        "Privacy and storage",
        None,
        privacy_rows,
        Chrome::Settings,
        p,
        t,
    ))
}
