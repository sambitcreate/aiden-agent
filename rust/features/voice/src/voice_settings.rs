//! Voice Input settings (`renderer/components/settings/voice-settings.tsx`)
//! and full Settings → Voice & Speech page composition.

use aiden_icons::lucide;
use aiden_tts::{VoiceTask, effective_language, effective_task, normalize_language_intent};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::{Pal, Type};
use aiden_voice::budget::{VoiceSetupReason, settings_setup_message};
use aiden_voice::local_speech::catalog::{SpeechModelSpec, speech_model};
use aiden_voice::transcription::{GEMINI_VOICE_MODELS, OPENAI_VOICE_MODELS};
use rune::{El, col, icon, row, text};

/// `CLOUD_LANGUAGES`: languages offered for cloud transcription; both providers detect others.
pub const CLOUD_LANGUAGES: [&str; 17] =
    ["en", "es", "fr", "de", "it", "pt", "nl", "ja", "ko", "zh", "hi", "ar", "ru", "pl", "tr", "uk", "sv"];

/// The English name `Intl.DisplayNames(["en"], { type: "language" })` gives a code.
#[must_use]
pub fn language_display_name(code: &str) -> String {
    let base = code.split('-').next().unwrap_or(code);
    let name = match base {
        "en" => "English",
        "de" => "German",
        "es" => "Spanish",
        "fr" => "French",
        "it" => "Italian",
        "pt" => "Portuguese",
        "nl" => "Dutch",
        "ja" => "Japanese",
        "zh" => "Chinese",
        "ko" => "Korean",
        "uk" => "Ukrainian",
        "ru" => "Russian",
        "hi" => "Hindi",
        "ar" => "Arabic",
        "tr" => "Turkish",
        "yue" => "Cantonese",
        "pl" => "Polish",
        "sv" => "Swedish",
        "da" => "Danish",
        "fi" => "Finnish",
        "no" | "nb" => "Norwegian",
        "cs" => "Czech",
        "ro" => "Romanian",
        "hu" => "Hungarian",
        "bg" => "Bulgarian",
        "hr" => "Croatian",
        "sk" => "Slovak",
        "sl" => "Slovenian",
        "et" => "Estonian",
        "lt" => "Lithuanian",
        "lv" => "Latvian",
        "el" => "Greek",
        "mt" => "Maltese",
        "he" | "iw" => "Hebrew",
        "id" | "in" => "Indonesian",
        "vi" => "Vietnamese",
        "th" => "Thai",
        "ms" => "Malay",
        "tl" | "fil" => "Filipino",
        "fa" => "Persian",
        "ca" => "Catalan",
        "gl" => "Galician",
        "eu" => "Basque",
        "cy" => "Welsh",
        "ga" => "Irish",
        "is" => "Icelandic",
        "sr" => "Serbian",
        "mk" => "Macedonian",
        "bs" => "Bosnian",
        "be" => "Belarusian",
        "kk" => "Kazakh",
        "ka" => "Georgian",
        "hy" => "Armenian",
        "az" => "Azerbaijani",
        "ur" => "Urdu",
        "bn" => "Bangla",
        "ta" => "Tamil",
        "te" => "Telugu",
        "mr" => "Marathi",
        "sw" => "Swahili",
        "af" => "Afrikaans",
        _ => return code.to_owned(),
    };
    name.to_owned()
}

const AUTO_LANGUAGE: &str = "auto";

/// Configured voice provider preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoiceProviderChoice {
    /// Automatic (local-first, then cloud).
    #[default]
    Auto,
    /// On-device local speech.
    Local,
    /// OpenAI cloud transcription.
    OpenAi,
    /// Google Gemini cloud transcription.
    Gemini,
}

/// Resolved voice provider outcome shown in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedVoiceProvider {
    /// Ready to transcribe.
    Ready {
        /// Active provider (`"local"`, `"openai"`, `"gemini"`).
        provider: String,
        /// Active local model id (when `provider == "local"`).
        model_id: Option<String>,
        /// Whether chosen automatically.
        automatic: bool,
    },
    /// Needs setup before dictating.
    NeedsSetup {
        /// Reason code (`"no-provider"`, `"no-local-model"`, `"no-openai-key"`, `"no-gemini-key"`).
        reason: String,
    },
}

/// Mutation emitted by [`voice_input_settings_view`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceInputAction {
    /// Save `voiceProvider` (`Auto` saves `null`). A cloud provider also saves its default
    /// `voiceModel` (`resolveCloudVoiceModel(provider, undefined)`).
    SetProvider(VoiceProviderChoice),
    /// Save `voiceModel` for the cloud provider.
    SetCloudModel(String),
    /// Save `voiceLanguage` (`"auto"` for Automatic).
    SetLanguage(String),
    /// Save `voiceTranslateToEnglish`.
    SetTranslateToEnglish(bool),
    /// `settings:setGeminiVoiceSetup(scope, model)` after the disclosure, with a Google key.
    ConfirmGeminiVoiceSetup {
        /// `"transcription_only"` or `"models_and_transcription"`.
        scope: String,
    },
    /// The disclosure confirmed without a Google key (or Update API key): Google's own key
    /// setup, then the voice setup with `scope` once it is saved.
    StartGoogleApiKeySetup {
        /// The access the user chose in the disclosure.
        scope: String,
    },
}

/// State for the Voice Input settings section.
#[derive(Clone, Debug)]
pub struct VoiceInputSettingsState {
    /// The explicit `voiceProvider` (`Auto` when unset).
    pub voice_provider: VoiceProviderChoice,
    /// `voice:resolveProvider`: what dictation uses now.
    pub resolution: ResolvedVoiceProvider,
    /// The saved `localVoiceModel`.
    pub local_voice_model: Option<String>,
    /// Installed on-device model ids, catalog order.
    pub installed_local_models: Vec<String>,
    /// The saved `voiceModel` (resolved into the provider's catalog on display).
    pub voice_model: Option<String>,
    /// The saved `voiceLanguage` intent.
    pub voice_language: Option<String>,
    /// `voiceTranslateToEnglish`.
    pub translate_to_english: bool,
    /// The saved `geminiUsageScope`.
    pub gemini_usage_scope: Option<String>,
    /// Whether the Google provider has a key.
    pub google_has_key: bool,
    /// macOS host (`localComputerNoun`: Mac, else computer).
    pub is_macos: bool,
    /// `accessibilityPaste` / `linuxPaste` capabilities, for the privacy copy.
    pub accessibility_paste: bool,
    /// See [`Self::accessibility_paste`].
    pub linux_paste: bool,
    /// Provider dropdown open.
    pub provider_open: bool,
    /// Cloud model dropdown open.
    pub cloud_model_open: bool,
    /// Language dropdown open.
    pub language_open: bool,
    /// `GeminiVoiceSetupDialog` open.
    pub gemini_disclosure_open: bool,
    /// The access chosen in the disclosure.
    pub gemini_scope: String,
    /// The disclosure's error line.
    pub gemini_error: Option<String>,
}

impl Default for VoiceInputSettingsState {
    fn default() -> Self {
        Self {
            voice_provider: VoiceProviderChoice::Auto,
            resolution: ResolvedVoiceProvider::NeedsSetup { reason: "no-provider".to_string() },
            local_voice_model: None,
            installed_local_models: Vec::new(),
            voice_model: None,
            voice_language: None,
            translate_to_english: false,
            gemini_usage_scope: None,
            google_has_key: false,
            is_macos: cfg!(target_os = "macos"),
            accessibility_paste: cfg!(target_os = "macos"),
            linux_paste: false,
            provider_open: false,
            cloud_model_open: false,
            language_open: false,
            gemini_disclosure_open: false,
            gemini_scope: TRANSCRIPTION_ONLY.to_owned(),
            gemini_error: None,
        }
    }
}

pub(crate) const TRANSCRIPTION_ONLY: &str = "transcription_only";
pub(crate) const MODELS_AND_TRANSCRIPTION: &str = "models_and_transcription";

/// The failed-save copy of `action` (`savePreference`), or `None` when it saves no setting.
#[must_use]
pub fn save_failure(action: &VoiceInputAction) -> Option<&'static str> {
    match action {
        VoiceInputAction::SetProvider(_) => Some("Aiden couldn’t change where your voice is processed."),
        VoiceInputAction::SetCloudModel(_) => Some("Aiden couldn’t change the transcription model."),
        VoiceInputAction::SetLanguage(_) => Some("Aiden couldn’t change the voice language."),
        VoiceInputAction::SetTranslateToEnglish(_) => Some("Aiden couldn’t change translation to English."),
        VoiceInputAction::ConfirmGeminiVoiceSetup { .. } | VoiceInputAction::StartGoogleApiKeySetup { .. } => None,
    }
}

impl VoiceInputSettingsState {
    /// What dictation uses now: the explicit choice, else the automatic answer.
    #[must_use]
    pub fn provider(&self) -> Option<&str> {
        match self.voice_provider {
            VoiceProviderChoice::Local => Some("local"),
            VoiceProviderChoice::OpenAi => Some("openai"),
            VoiceProviderChoice::Gemini => Some("gemini"),
            VoiceProviderChoice::Auto => match &self.resolution {
                ResolvedVoiceProvider::Ready { provider, .. } => Some(provider.as_str()),
                ResolvedVoiceProvider::NeedsSetup { .. } => None,
            },
        }
    }

    /// The installed on-device model dictation uses now (`activeLocal`).
    #[must_use]
    pub fn active_local_model(&self) -> Option<&'static SpeechModelSpec> {
        if self.provider() != Some("local") {
            return None;
        }
        let id = match &self.resolution {
            ResolvedVoiceProvider::Ready { provider, model_id: Some(id), .. } if provider == "local" => {
                Some(id.as_str())
            }
            _ => aiden_voice::budget::effective_local_model_id(
                self.local_voice_model.as_deref(),
                &self.installed_local_models,
            ),
        }?;
        self.installed_local_models.iter().any(|m| m == id).then(|| speech_model(id)).flatten()
    }

    /// The language intent (`"auto"` when unset or invalid).
    #[must_use]
    pub fn language(&self) -> String {
        normalize_language_intent(self.voice_language.as_deref()).unwrap_or_else(|| AUTO_LANGUAGE.to_owned())
    }

    /// The Language options: Automatic, then the active model's languages (else the cloud
    /// list), then the saved choice when neither offers it.
    #[must_use]
    pub fn language_options(&self) -> Vec<(String, String)> {
        let language = self.language();
        let mut codes: Vec<String> = match self.active_local_model() {
            Some(spec) => spec.languages.iter().map(|c| (*c).to_owned()).collect(),
            None => CLOUD_LANGUAGES.iter().map(|c| (*c).to_owned()).collect(),
        };
        if language != AUTO_LANGUAGE && !codes.contains(&language) {
            codes.push(language);
        }
        let mut out = vec![(AUTO_LANGUAGE.to_owned(), "Automatic".to_owned())];
        out.extend(codes.into_iter().map(|c| {
            let name = language_display_name(&c);
            (c, name)
        }));
        out
    }

    fn automatic_caption(&self) -> Option<String> {
        if self.voice_provider != VoiceProviderChoice::Auto {
            return None;
        }
        Some(match &self.resolution {
            ResolvedVoiceProvider::NeedsSetup { reason } => {
                let reason = match reason.as_str() {
                    "no-local-model" => VoiceSetupReason::NoLocalModel,
                    "local-engine-unavailable" => VoiceSetupReason::LocalEngineUnavailable,
                    _ => VoiceSetupReason::NoProvider,
                };
                settings_setup_message(reason).to_owned()
            }
            ResolvedVoiceProvider::Ready { provider, model_id, .. } => {
                let label = match provider.as_str() {
                    "local" => {
                        let id = model_id.as_deref().unwrap_or_default();
                        format!("On-device ({})", speech_model(id).map_or(id, |m| m.name))
                    }
                    "openai" => "OpenAI".to_owned(),
                    _ => "Gemini".to_owned(),
                };
                format!("Automatic — using {label}")
            }
        })
    }
}

fn provider_option_label(choice: VoiceProviderChoice, is_macos: bool) -> &'static str {
    match choice {
        VoiceProviderChoice::Auto => "Automatic",
        VoiceProviderChoice::Local => {
            if is_macos {
                "On this Mac · Private"
            } else {
                "On this computer · Private"
            }
        }
        VoiceProviderChoice::OpenAi => "Online · OpenAI",
        VoiceProviderChoice::Gemini => "Online · Google Gemini",
    }
}

/// `cloudVoiceModelLabel`: the name people see; an unknown id reads as itself.
#[must_use]
pub fn cloud_voice_model_label(model: &str) -> &str {
    match model {
        "whisper-1" => "Whisper",
        "gpt-4o-transcribe" => "GPT-4o Transcribe",
        "gpt-4o-mini-transcribe" => "GPT-4o mini Transcribe",
        "gemini-3.5-transcribe-live" => "Gemini 3.5 Transcribe Live",
        "gemini-3.5-transcribe" => "Gemini 3.5 Transcribe",
        other => other,
    }
}

fn cloud_voice_models(provider: &str) -> &'static [&'static str] {
    if provider == "gemini" { &GEMINI_VOICE_MODELS } else { &OPENAI_VOICE_MODELS }
}

/// A `Select` row's control: trigger plus its open listbox.
#[allow(clippy::too_many_arguments)]
fn select_control<S: 'static>(
    key: &str,
    label: &str,
    value: &str,
    open: bool,
    toggle: impl Fn(&mut S) + 'static,
    options: Vec<(String, String, bool)>,
    choose: impl Fn(&mut S, &str) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let trigger_key = format!("{key}-trigger");
    let trigger = select_trigger(&trigger_key, label, value, open, (SelectSize::Small, false), toggle, p, t);
    let mut ctrl = col().gap(4.0).child(trigger);
    if open {
        let mut menu = crate::with_shadows(
            col()
                .key(format!("{key}-menu"))
                .role("listbox")
                .label(label.to_owned())
                .gap(2.0)
                .padding(4.0)
                .min_w(180.0)
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .anchored(trigger_key, rune::Side::Bottom, rune::Align::End, 4.0)
                .raise(),
            p.elevation.popover,
        );
        for (value, text_label, selected) in options {
            let cb = choose.clone();
            let mut opt = row()
                .key(format!("{key}-opt-{value}"))
                .role("option")
                .label(text_label.clone())
                .checked(selected)
                .focusable(true)
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut S| cb(s, &value))
                .child(text(text_label).font(t.small).color(p.text));
            if selected {
                opt = opt.child(icon(&lucide::CHECK, 14.0).color(p.accent).a11y_hidden());
            }
            menu = menu.child(opt);
        }
        ctrl = ctrl.child(menu);
    }
    ctrl
}

fn caption(s: String, p: &Pal, t: &Type) -> El {
    text(s).font(t.small).color(p.text3).mt(8.0).wrap()
}

/// Render the Voice Input settings (`VoiceInputSettings`): the "Use your voice" rows and the
/// Gemini disclosure.
#[allow(clippy::too_many_lines)]
pub fn voice_input_settings_view<S: 'static>(
    state: &VoiceInputSettingsState,
    access: impl Fn(&mut S) -> &mut VoiceInputSettingsState + Copy + 'static,
    on_action: impl Fn(&mut S, VoiceInputAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut rows = Vec::new();
    let provider = state.provider().map(str::to_owned);
    let is_cloud = matches!(provider.as_deref(), Some("openai" | "gemini"));

    // Where should your voice be processed?
    let provider_desc = match state.voice_provider {
        VoiceProviderChoice::Auto => {
            "Uses a downloaded on-device model when there is one, otherwise a cloud provider you have set up."
                .to_owned()
        }
        VoiceProviderChoice::Local => "Transcribes on this device after an on-device model is downloaded.".to_owned(),
        VoiceProviderChoice::OpenAi => "Sends recordings to OpenAI for transcription.".to_owned(),
        VoiceProviderChoice::Gemini => "Sends recordings to Google for transcription.".to_owned(),
    };
    let choices = [
        VoiceProviderChoice::Auto,
        VoiceProviderChoice::Local,
        VoiceProviderChoice::OpenAi,
        VoiceProviderChoice::Gemini,
    ];
    let current = state.voice_provider;
    let cb_provider = on_action.clone();
    let google_has_key = state.google_has_key;
    let saved_scope = state.gemini_usage_scope.clone();
    let mut provider_ctrl = col().w_full().child(select_control(
        "voice-provider",
        "Voice provider",
        provider_option_label(state.voice_provider, state.is_macos),
        state.provider_open,
        move |s: &mut S| {
            let st = access(s);
            st.provider_open = !st.provider_open;
            st.language_open = false;
            st.cloud_model_open = false;
        },
        choices
            .iter()
            .map(|c| (choice_value(*c).to_owned(), provider_option_label(*c, state.is_macos).to_owned(), *c == current))
            .collect(),
        move |s: &mut S, value: &str| {
            let choice = choice_from_value(value);
            let st = access(s);
            st.provider_open = false;
            if choice == VoiceProviderChoice::Gemini {
                // `openGeminiSetup`: the disclosure first; nothing is saved yet.
                st.gemini_scope =
                    aiden_tts::default_gemini_usage_scope(saved_scope.as_deref(), google_has_key).to_owned();
                st.gemini_error = None;
                st.gemini_disclosure_open = true;
                return;
            }
            cb_provider(s, VoiceInputAction::SetProvider(choice));
        },
        p,
        t,
    ));
    if let Some(c) = state.automatic_caption() {
        provider_ctrl = provider_ctrl.child(caption(c, p, t).key("voice-automatic-caption"));
    }
    if provider.as_deref() == Some("gemini") {
        let scope_label = if state.gemini_usage_scope.as_deref() == Some(TRANSCRIPTION_ONLY) {
            "Transcription only"
        } else {
            "Models + transcription"
        };
        let saved_scope = state.gemini_usage_scope.clone();
        provider_ctrl = provider_ctrl.child(
            row()
                .mt(8.0)
                .items_center()
                .gap(8.0)
                .child(
                    Button::new("gemini-privacy-access", "Privacy & access")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| {
                            let st = access(s);
                            st.gemini_scope =
                                aiden_tts::default_gemini_usage_scope(saved_scope.as_deref(), google_has_key)
                                    .to_owned();
                            st.gemini_error = None;
                            st.gemini_disclosure_open = true;
                        })
                        .build(p, t),
                )
                .child(text(scope_label).font(t.small).color(p.text3)),
        );
    }
    rows.push(field(
        "voice-provider-field",
        "Where should your voice be processed?",
        Some(&provider_desc),
        provider_ctrl,
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    ));

    // Language.
    let active = state.active_local_model();
    let language = state.language();
    let language_desc = match active {
        None => "The language you speak. Automatic lets the provider detect it.".to_owned(),
        Some(spec) if spec.capabilities.auto_detect => {
            format!("The language you speak. Automatic lets {} decide.", spec.name)
        }
        Some(spec) => format!(
            "{} can't detect the language, so Automatic uses {}. Choose the language you speak.",
            spec.name,
            language_display_name(&effective_language(&spec.into(), None).language.unwrap_or_else(|| "en".to_owned()))
        ),
    };
    let language_caption = active.filter(|_| language != AUTO_LANGUAGE).and_then(|spec| {
        effective_language(&spec.into(), Some(&language)).fallback.map(|f| {
            let using = if f == AUTO_LANGUAGE { "automatic detection".to_owned() } else { language_display_name(&f) };
            format!("{} doesn't support {}. Using {using}.", spec.name, language_display_name(&language))
        })
    });
    let current_label = state
        .language_options()
        .into_iter()
        .find(|(c, _)| *c == language)
        .map_or_else(|| "Automatic".to_owned(), |(_, l)| l);
    let cb_language = on_action.clone();
    let mut language_ctrl = col().w_full().child(select_control(
        "voice-language",
        "Language",
        &current_label,
        state.language_open,
        move |s: &mut S| {
            let st = access(s);
            st.language_open = !st.language_open;
            st.provider_open = false;
            st.cloud_model_open = false;
        },
        state
            .language_options()
            .into_iter()
            .map(|(c, l)| {
                let selected = c == language;
                (c, l, selected)
            })
            .collect(),
        move |s: &mut S, value: &str| {
            let st = access(s);
            st.language_open = false;
            cb_language(s, VoiceInputAction::SetLanguage(value.to_owned()));
        },
        p,
        t,
    ));
    if let Some(c) = language_caption {
        language_ctrl = language_ctrl.child(caption(c, p, t).key("voice-language-caption"));
    }
    rows.push(field(
        "voice-language-field",
        "Language",
        Some(&language_desc),
        language_ctrl,
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    ));

    // Translate to English: only a model that can translate; on only from a known
    // non-English source (`effectiveTask`).
    if let Some(spec) = active.filter(|s| s.capabilities.translate_to_english) {
        let source = effective_language(&spec.into(), Some(&language)).language;
        let applies = effective_task(&spec.into(), true, source.as_deref()) == VoiceTask::Translate;
        let cb = on_action.clone();
        let checked = state.translate_to_english;
        let mut toggle = switch(
            "switch-translate-english",
            "Translate to English",
            checked,
            move |s: &mut S| {
                cb(s, VoiceInputAction::SetTranslateToEnglish(!checked));
            },
            p,
        );
        if !applies {
            toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        }
        rows.push(field(
            "voice-translate-field",
            "Translate to English",
            Some(if applies {
                "Writes what you say in other languages as English text."
            } else {
                "Choose a language other than English to translate."
            }),
            toggle,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    // Model (cloud).
    if is_cloud {
        let cloud = provider.clone().unwrap_or_default();
        let model = aiden_voice::transcription::resolve_cloud_voice_model(&cloud, state.voice_model.as_deref());
        let cb_model = on_action.clone();
        rows.push(field(
            "voice-cloud-model-field",
            "Model",
            Some("Used for microphone input and the dictation shortcut."),
            select_control(
                "voice-cloud-model",
                "Model",
                cloud_voice_model_label(&model),
                state.cloud_model_open,
                move |s: &mut S| {
                    let st = access(s);
                    st.cloud_model_open = !st.cloud_model_open;
                    st.provider_open = false;
                    st.language_open = false;
                },
                cloud_voice_models(&cloud)
                    .iter()
                    .map(|m| ((*m).to_owned(), cloud_voice_model_label(m).to_owned(), *m == model))
                    .collect(),
                move |s: &mut S, value: &str| {
                    let st = access(s);
                    st.cloud_model_open = false;
                    cb_model(s, VoiceInputAction::SetCloudModel(value.to_owned()));
                },
                p,
                t,
            ),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    field_set("voice-input-settings", "Use your voice", None, rows, Chrome::Settings, p, t)
}

fn choice_value(choice: VoiceProviderChoice) -> &'static str {
    match choice {
        VoiceProviderChoice::Auto => "automatic",
        VoiceProviderChoice::Local => "local",
        VoiceProviderChoice::OpenAi => "openai",
        VoiceProviderChoice::Gemini => "gemini",
    }
}

fn choice_from_value(value: &str) -> VoiceProviderChoice {
    match value {
        "local" => VoiceProviderChoice::Local,
        "openai" => VoiceProviderChoice::OpenAi,
        "gemini" => VoiceProviderChoice::Gemini,
        _ => VoiceProviderChoice::Auto,
    }
}
