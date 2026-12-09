//! Voice Input settings (`renderer/components/settings/voice-settings.tsx`)
//! and full Settings → Voice & Speech page composition.

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::controls::{ChoiceCard, radio_cards};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::components::text::BadgeColor;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use aiden_voice::budget::{VoiceSetupReason, settings_setup_message};
use aiden_voice::local_speech::catalog::{SpeechModelSpec, speech_model};
use aiden_voice::transcription::{GEMINI_VOICE_MODELS, OPENAI_VOICE_MODELS};
use rune::{El, col, row, text};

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

/// `normalizeLanguageIntent`: `"auto"`, or a lowercase `ll[-region]` code.
fn normalize_language_intent(value: Option<&str>) -> Option<String> {
    let lower = value?.trim().to_lowercase();
    if lower == "auto" {
        return Some(lower);
    }
    let (base, region) = lower.split_once('-').map_or((lower.as_str(), None), |(b, r)| (b, Some(r)));
    let base_ok = (2..=3).contains(&base.len()) && base.chars().all(|c| c.is_ascii_lowercase());
    let region_ok = region
        .is_none_or(|r| (2..=8).contains(&r.len()) && r.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    (base_ok && region_ok).then_some(lower)
}

fn auto_choice(spec: &SpeechModelSpec) -> Option<&'static str> {
    if spec.capabilities.auto_detect {
        return None;
    }
    Some(if spec.languages.contains(&"en") { "en" } else { spec.languages.first().copied().unwrap_or("en") })
}

/// `effectiveLanguage`: (language the model hears, fallback when the intent isn't one it can).
fn effective_language(spec: &SpeechModelSpec, intent: &str) -> (Option<String>, Option<String>) {
    let normalized = normalize_language_intent(Some(intent)).unwrap_or_else(|| AUTO_LANGUAGE.to_owned());
    if normalized == AUTO_LANGUAGE {
        return (auto_choice(spec).map(str::to_owned), None);
    }
    let base = normalized.split('-').next().unwrap_or_default().to_owned();
    let alias = match base.as_str() {
        "nb" => Some("no"),
        "fil" => Some("tl"),
        "iw" => Some("he"),
        "in" => Some("id"),
        _ => None,
    };
    for candidate in [Some(normalized.as_str()), Some(base.as_str()), alias].into_iter().flatten() {
        if spec.languages.contains(&candidate) {
            return (Some(candidate.to_owned()), None);
        }
    }
    let chosen = auto_choice(spec);
    (chosen.map(str::to_owned), Some(chosen.unwrap_or(AUTO_LANGUAGE).to_owned()))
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
    /// The last failed save (`toast.error`), shown as an alert row.
    pub error: Option<String>,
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
            error: None,
        }
    }
}

const TRANSCRIPTION_ONLY: &str = "transcription_only";
const MODELS_AND_TRANSCRIPTION: &str = "models_and_transcription";

/// `savePreference` failure copy, by preference.
pub const PROVIDER_SAVE_FAILED: &str = "Aiden couldn’t change where your voice is processed.";
/// See [`PROVIDER_SAVE_FAILED`].
pub const LANGUAGE_SAVE_FAILED: &str = "Aiden couldn’t change the voice language.";
/// See [`PROVIDER_SAVE_FAILED`].
pub const TRANSLATE_SAVE_FAILED: &str = "Aiden couldn’t change translation to English.";
/// See [`PROVIDER_SAVE_FAILED`].
pub const MODEL_SAVE_FAILED: &str = "Aiden couldn’t change the transcription model.";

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

    /// Record a failed save (`toast.error(failure)`).
    pub fn fail_save(&mut self, failure: &str) {
        self.error = Some(failure.to_owned());
    }

    /// Record a failed provider save.
    pub fn fail_provider_save(&mut self) {
        self.fail_save(PROVIDER_SAVE_FAILED);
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
    let trigger =
        select_trigger(format!("{key}-trigger").as_str(), label, value, open, (SelectSize::Small, false), toggle, p, t);
    let mut ctrl = col().gap(4.0).child(trigger);
    if open {
        let mut menu = col().key(format!("{key}-menu")).role("listbox").label(label.to_owned()).gap(2.0);
        for (value, text_label, selected) in options {
            let cb = choose.clone();
            menu = menu.child(
                Button::new(format!("{key}-opt-{value}"), text_label)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| cb(s, &value))
                    .build(p, t)
                    .role("option")
                    .checked(selected),
            );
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
    if let Some(err) = &state.error {
        rows.push(
            col()
                .px(16.0)
                .py(8.0)
                .child(text(err.clone()).key("voice-error").role("alert").font(t.small).color(p.status(Tone::Red).ink)),
        );
    }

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
            st.error = None;
            if choice == VoiceProviderChoice::Gemini {
                // `openGeminiSetup`: the disclosure first; nothing is saved yet.
                st.gemini_scope = default_gemini_usage_scope(saved_scope.as_deref(), google_has_key);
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
                            st.gemini_scope = default_gemini_usage_scope(saved_scope.as_deref(), google_has_key);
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
            language_display_name(&effective_language(spec, AUTO_LANGUAGE).0.unwrap_or_else(|| "en".to_owned()))
        ),
    };
    let language_caption = active.filter(|_| language != AUTO_LANGUAGE).and_then(|spec| {
        let (_, fallback) = effective_language(spec, &language);
        fallback.map(|f| {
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
            st.error = None;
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
        let source = effective_language(spec, &language).0;
        let applies = source.as_deref().is_some_and(|l| l != "en");
        let cb = on_action.clone();
        let checked = state.translate_to_english;
        let mut toggle = switch(
            "switch-translate-english",
            "Translate to English",
            checked,
            move |s: &mut S| {
                access(s).error = None;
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
                    st.error = None;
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

    let mut page = col().child(field_set("voice-input-settings", "Use your voice", None, rows, Chrome::Settings, p, t));
    if state.gemini_disclosure_open {
        page = page.child(gemini_voice_setup_dialog(state, access, on_action, p, t));
    }
    page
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

/// `defaultGeminiUsageScope`: the saved scope, else transcription only.
fn default_gemini_usage_scope(saved: Option<&str>, _has_key: bool) -> String {
    match saved {
        Some(MODELS_AND_TRANSCRIPTION) => MODELS_AND_TRANSCRIPTION.to_owned(),
        _ => TRANSCRIPTION_ONLY.to_owned(),
    }
}

/// `GeminiVoiceSetupDialog` (activating voice): access choice, privacy, key status.
fn gemini_voice_setup_dialog<S: 'static>(
    state: &VoiceInputSettingsState,
    access: impl Fn(&mut S) -> &mut VoiceInputSettingsState + Copy + 'static,
    on_action: impl Fn(&mut S, VoiceInputAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let has_key = state.google_has_key;
    let cards = [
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
    let scope_group = radio_cards(
        "gemini-access",
        "Gemini access",
        &cards,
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
    let item = |lead: &str, rest: String| {
        row()
            .gap(4.0)
            .child(text(lead.to_owned()).font(t.small_strong).color(p.text))
            .child(text(rest).font(t.small).color(p.text2).wrap().grow(1.0))
    };
    let privacy = col()
        .key("gemini-privacy")
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.well)
        .padding(12.0)
        .gap(8.0)
        .child(text("Privacy & device access").role("heading").font(t.small_strong).color(p.text))
        .child(item("Cloud audio.", "Aiden streams your recording to Google. If Live transcription fails, Aiden uploads the saved recording only after you approve a retry that may incur another Gemini charge.".to_owned()))
        .child(item("API key.", "Stored encrypted on this device and used for Gemini voice plus any existing chat already pinned to Google.".to_owned()))
        .child(item("System permissions.", format!("Microphone is required to record. {permissions}")));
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
    let cb_confirm = on_action;
    let footer = row()
        .justify_end()
        .gap(8.0)
        .child(
            Button::new("gemini-disclosure-cancel", "Cancel")
                .variant(Variant::Transparent)
                .on_press(move |s: &mut S, _tx| access(s).gemini_disclosure_open = false)
                .build(p, t),
        )
        .child(
            Button::new("gemini-disclosure-confirm", if has_key { "Use Gemini" } else { "Continue to API key" })
                .variant(Variant::Accent)
                .on_press(move |s: &mut S, _tx| {
                    let st = access(s);
                    let scope = st.gemini_scope.clone();
                    // `confirmGeminiSetup`: with a key the dialog stays until the save lands.
                    if has_key {
                        cb_confirm(s, VoiceInputAction::ConfirmGeminiVoiceSetup { scope });
                    } else {
                        st.gemini_disclosure_open = false;
                        cb_confirm(s, VoiceInputAction::StartGoogleApiKeySetup { scope });
                    }
                })
                .build(p, t),
        );
    col()
        .key("gemini-disclosure-dialog")
        .role("dialog")
        .label("Use Google Gemini for voice?")
        .radius(aiden_theme::generated::RADII.dialog)
        .fill(p.popover)
        .px(24.0)
        .py(20.0)
        .child(text("Use Google Gemini for voice?").role("heading").font(t.heading2).color(p.text))
        .child(
            text(
                "Choose exactly where Gemini appears, then review what leaves this device. You can change this later.",
            )
            .font(t.regular)
            .color(p.text2)
            .mt(6.0)
            .wrap(),
        )
        .child(body.mt(16.0))
        .child(footer.mt(20.0))
}
