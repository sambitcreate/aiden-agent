//! Text-to-speech, Read Aloud, and voice provider resolution (v0.5).
#![forbid(unsafe_code)]

pub mod audio_store;
pub mod client;
pub mod credentials;
pub mod gemini_provider;
pub mod gemini_wire;
pub mod player;
pub mod recorder;
pub mod remote_tts;
pub mod service;
pub mod settings;
pub mod source;
pub mod speech_text;
pub mod voice_language;
pub mod voice_preferences;
pub mod voice_provider_resolution;

pub use audio_store::{StoredTtsAudio, TtsAudioReadResult, TtsAudioStore, TtsAudioStoreError};
pub use client::{ReadAloudController, ReadAloudState, TtsClientApi, TtsClientPlayer};
pub use credentials::{
    MAX_TTS_KEY_LENGTH, ManagedCredentialReader, StoredCredential, TTS_DEDICATED_SECRET_ID, TtsCredentialDeps,
    TtsCredentialResolution, read_saved_google_tts_key, resolve_tts_credential,
};
pub use gemini_provider::{GeminiTtsHttpOptions, GeminiTtsProvider};
pub use gemini_wire::{
    TTS_AUDIO_CHANNELS, TTS_AUDIO_SAMPLE_RATE, TtsInteractionBody, TtsSynthesisUsage, TtsSynthesisWireRequest,
    TtsSynthesizedAudio, TtsUnarySynthesisResult, TtsVoiceSummary, TtsWireAudioMime, TtsWireError, WavInfo,
    build_tts_interaction_body, classify_tts_provider_error, parse_unary_synthesis_response,
    tts_starter_prebuilt_voices, validate_wav_container,
};
pub use player::{
    AudioContextPort, AudioContextState, AudioSourcePort, DecodedAudioBuffer, TtsPlayer, WARM_BUFFER_SECONDS,
};
pub use recorder::{
    BlobConverter, CLOUD_CHUNK_CONCURRENCY, CLOUD_CHUNK_SAMPLE_RATE, ChunkRunOptions, LiveTranscriptSnapshot,
    LocalLiveSession, MICROPHONE_PERMISSION_OFF_MESSAGE, MonotonicClock, TranscribeError, TranscribeOptions,
    VoiceProviderChoice, VoiceRecorderController, VoiceRecorderHost, VoiceRecorderState, VoiceTranscriptionApi,
    encode_mono_pcm16_wav, float32_to_pcm16, microphone_capture_error_message, should_use_gemini_live_transcription,
    transcribe_blob, transcribe_cloud_chunks, transcribe_pcm16, transcription_budget_ms,
};
pub use remote_tts::{
    AidenRemoteTtsService, REMOTE_TTS_FEATURE, RemoteTtsAudioChunk, RemoteTtsAuthority, RemoteTtsError, RemoteTtsStatus,
};
pub use service::{
    OwnerRelease, SystemTtsClock, TTS_DEFAULT_PROVIDER_VOICE, TtsClock, TtsConfigPort, TtsOwner, TtsOwnerKind,
    TtsProviderPort, TtsService, TtsServiceDeps, TtsServiceStatus, TtsSettingsSnapshot, TtsStartError, TtsUsageRecord,
    TtsUsageReport, TtsUsageStatus, TtsUsageTokens, tts_usage_record,
};
pub use settings::{
    TTS_LIMITS, TTS_MODEL_IDS, TTS_PREVIEW_SENTENCE, TTS_SETTINGS_VERSION, TtsAudioRetention, TtsCredentialSource,
    TtsDeliveryPreferences, TtsDeliveryPreset, TtsErrorCode, TtsJobKind, TtsJobPhase, TtsJobSnapshot, TtsLimits,
    TtsModelId, TtsReadingPreferences, TtsSafeError, TtsSelectedVoice, TtsServiceEvent, TtsSettingsPatch,
    TtsSettingsV1, TtsSourceRef, TtsStartRequest, TtsStatusV1, TtsValidationError, TtsVoiceKind, default_tts_settings,
    is_tts_model_id, normalize_tts_settings, parse_tts_settings_patch, parse_tts_source_ref, parse_tts_start_request,
};
pub use source::{
    SOURCE_POLICY_VERSION, TtsLatestSourceProjection, TtsSourceDeps, TtsSourceError, TtsSourceIneligibilityReason,
    TtsStoredChat, TtsStoredMessage, compute_tts_source_revision, resolve_latest_tts_source, revalidate_tts_source,
};
pub use speech_text::{
    SPEECH_TEXT_POLICY_VERSION, SpeechPreparation, SpeechPreparationErrorKind, SpeechTextError, prepare_speech_text,
    segment_speech_text,
};
pub use voice_language::{
    EffectiveLanguage, LanguageCapableModel, VoiceTask, effective_language, effective_task, normalize_language_intent,
    normalize_language_intent_value,
};
// `renderer/shared/voice-provider.ts` has one home, the code dictation resolves through.
pub use aiden_voice::budget::effective_local_model_id;
pub use voice_preferences::{local_voice_preload_enabled, voice_trim_silence_enabled};
pub use voice_provider_resolution::{
    VoiceProviderResolverDeps, VoiceProviderSettings, default_gemini_usage_scope, is_gemini_usage_scope,
    resolve_voice_provider_with_deps,
};
