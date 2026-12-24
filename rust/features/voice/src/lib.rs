//! Rune UI for Voice & Speech settings, dictation shortcut/dictionary/vocabulary/history/local voice
//! settings, composer dictation control, and 280×56 floating dictation pill.

#![forbid(unsafe_code)]

pub mod composer_dictation;
pub mod dialogs;
pub mod dictionary;
pub mod history;
pub mod local_voice;
pub mod pill;
pub mod shortcut;
pub mod tts_settings;
pub mod vocabulary;
pub mod voice_settings;

use aiden_ui::components::settings::{Chrome, DisclosureOpenState, settings_disclosure};
use aiden_ui::{Motion, Pal, Type};
use rune::{El, col};

pub(crate) fn with_shadows(mut e: El, layers: &[aiden_theme::ShadowSpec]) -> El {
    for s in layers {
        e = e.box_shadow(aiden_ui::pal::to_shadow(s));
    }
    e
}

use crate::dictionary::{DictationDictionaryState, dictation_dictionary_view};
use crate::history::{
    DictationHistoryAction, DictationHistoryState, dictation_history_controls, dictation_history_sheet,
};
use crate::local_voice::{LocalVoiceAction, LocalVoiceBanners, LocalVoiceSettingsState, local_voice_settings_view};
use crate::shortcut::{
    DictationShortcutBanners, DictationShortcutPatch, DictationShortcutState, dictation_shortcut_view,
};
use crate::tts_settings::{TtsSettingsAction, TtsSettingsState};
use crate::vocabulary::{DictationVocabularyState, dictation_vocabulary_view};
use crate::voice_settings::{VoiceInputAction, VoiceInputSettingsState, voice_input_settings_view};

/// Combined state for the Settings → Voice & Speech page.
#[derive(Clone, Debug, Default)]
pub struct VoiceSpeechPageState {
    /// Voice provider, cloud model, language, translate, Gemini disclosure.
    pub voice_input: VoiceInputSettingsState,
    /// On-device local speech models, trim silence, preload, idle unload.
    pub local_voice: LocalVoiceSettingsState,
    /// Dictation shortcut behavior, switches, Linux paste.
    pub shortcut: DictationShortcutState,
    /// Dictation history controls & list.
    pub history: DictationHistoryState,
    /// Custom dictionary replacements.
    pub dictionary: DictationDictionaryState,
    /// Custom vocabulary bias words.
    pub vocabulary: DictationVocabularyState,
    /// Text to Speech (Read aloud) settings.
    pub tts: TtsSettingsState,
    /// Disclosure fold for "Vocabulary" (`#1136`).
    pub vocabulary_fold: DisclosureOpenState,
}

/// Unified mutation emitted by the Settings → Voice & Speech page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceSpeechPageAction {
    /// Voice input provider/model/language/translate change.
    VoiceInput(VoiceInputAction),
    /// On-device local voice model/memory/download change.
    LocalVoice(LocalVoiceAction),
    /// Dictation shortcut / switch / Linux paste change.
    Shortcut(DictationShortcutPatch),
    /// Dictation history retention changed.
    HistoryRetention(aiden_voice::history::DictationHistoryRetention),
    /// Dictation history audio retention changed.
    HistoryAudio(aiden_voice::history::DictationHistoryAudioPolicy),
    /// Dictation history entry action.
    HistoryItem(DictationHistoryAction),
    /// Custom dictionary updated.
    DictionaryChanged(Vec<aiden_voice::dictionary::DictationDictionaryEntry>),
    /// Custom vocabulary updated.
    VocabularyChanged(Vec<String>),
    /// Text to Speech (Read aloud) settings action.
    Tts(TtsSettingsAction),
}

/// The page's save banners, drawn by the host from its settings saves (`SettingsSaveBanner`).
#[derive(Default)]
pub struct VoiceSaveBanners {
    /// Over "Use your voice".
    pub voice_input: Option<El>,
    /// The On-device engine section's.
    pub local_voice: LocalVoiceBanners,
    /// The Dictation shortcut section's.
    pub shortcut: DictationShortcutBanners,
    /// Over Custom words, inside the Vocabulary fold.
    pub vocabulary: Option<El>,
    /// Over Replacements, inside the Vocabulary fold.
    pub dictionary: Option<El>,
    /// Over History.
    pub history: Option<El>,
}

/// `<div className="px-4 pt-3">` around a banner inside a card.
fn inset_banner(banner: Option<El>) -> Option<El> {
    banner.map(|banner| col().px(16.0).pt(12.0).child(banner))
}

/// Render the complete Settings → Voice & Speech page (Voice Input, On-device
/// voice, Dictation shortcut & switches, History, Dictionary, Vocabulary).
pub fn voice_speech_page_view<S: 'static>(
    state: &VoiceSpeechPageState,
    access: impl Fn(&mut S) -> &mut VoiceSpeechPageState + Copy + 'static,
    on_action: impl Fn(&mut S, VoiceSpeechPageAction) + Clone + 'static,
    banners: VoiceSaveBanners,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let cb_vi = on_action.clone();
    let cb_lv = on_action.clone();
    let cb_sc = on_action.clone();
    let cb_hr = on_action.clone();
    let cb_ha = on_action.clone();
    let cb_hi = on_action.clone();
    let cb_dict = on_action.clone();
    let cb_vocab = on_action;

    let mut page =
        col().key("voice-speech-page").w_full().children(banners.voice_input).child(voice_input_settings_view(
            &state.voice_input,
            move |s: &mut S| &mut access(s).voice_input,
            move |s, a| cb_vi(s, VoiceSpeechPageAction::VoiceInput(a)),
            p,
            t,
        ));
    // `explicit === "local" || explicit === undefined ? <LocalVoiceSettings /> : null`
    if matches!(
        state.voice_input.voice_provider,
        crate::voice_settings::VoiceProviderChoice::Auto | crate::voice_settings::VoiceProviderChoice::Local
    ) {
        page = page.child(local_voice_settings_view(
            &state.local_voice,
            move |s: &mut S| &mut access(s).local_voice,
            move |s, a| cb_lv(s, VoiceSpeechPageAction::LocalVoice(a)),
            banners.local_voice,
            m,
            p,
            t,
        ));
    }
    page = page.child(dictation_shortcut_view(
        &state.shortcut,
        move |s: &mut S| &mut access(s).shortcut,
        move |s, patch| cb_sc(s, VoiceSpeechPageAction::Shortcut(patch)),
        banners.shortcut,
        p,
        t,
    ));
    // `<SettingsDisclosure title="Vocabulary" summary={...}>` (#1136)
    let word_count = state.vocabulary.terms.len();
    let replacement_count = state.dictionary.entries.len();
    let vocab_summary = format!(
        "{word_count} {} · {replacement_count} {}",
        if word_count == 1 { "custom word" } else { "custom words" },
        if replacement_count == 1 { "replacement" } else { "replacements" },
    );
    let vocab_open = state.vocabulary_fold.is_open(false, false);
    let vocab_body = col()
        .w_full()
        .children(inset_banner(banners.vocabulary))
        .child(dictation_vocabulary_view(
            &state.vocabulary,
            move |s: &mut S| &mut access(s).vocabulary,
            move |s, terms| cb_vocab(s, VoiceSpeechPageAction::VocabularyChanged(terms)),
            m,
            p,
            t,
        ))
        .children(inset_banner(banners.dictionary))
        .child(dictation_dictionary_view(
            &state.dictionary,
            move |s: &mut S| &mut access(s).dictionary,
            move |s, entries| cb_dict(s, VoiceSpeechPageAction::DictionaryChanged(entries)),
            p,
            t,
        ));
    page = page.child(settings_disclosure(
        "dictation-vocabulary-group",
        "Vocabulary",
        Some(&vocab_summary),
        None,
        vocab_open,
        vocab_body,
        move |s: &mut S| {
            access(s).vocabulary_fold.toggle(false, false);
        },
        Chrome::Settings,
        p,
        t,
    ));
    page = page.children(banners.history).child(dictation_history_controls(
        &state.history,
        move |s: &mut S| &mut access(s).history,
        move |s, r| cb_hr(s, VoiceSpeechPageAction::HistoryRetention(r)),
        move |s, a| cb_ha(s, VoiceSpeechPageAction::HistoryAudio(a)),
        |_s| {},
        p,
        t,
    ));
    if state.history.history_open {
        page = page.child(dictation_history_sheet(
            &state.history,
            move |s: &mut S| &mut access(s).history,
            move |s, a| cb_hi(s, VoiceSpeechPageAction::HistoryItem(a)),
            p,
            t,
        ));
    }

    page
}
