//! Curated on-device speech catalog (`main/services/local-speech-catalog.ts`).
//! Every download is pinned by exact URL, byte size, and SHA-256; nothing is fetched automatically.

/// Pinned sherpa-onnx release base URL.
pub const SPEECH_MODEL_RELEASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
/// Pinned transcribe.cpp Hugging Face repository base URL.
pub const TRANSCRIBE_CPP_MODEL_REPOSITORY: &str = "https://huggingface.co/handy-computer";

/// Model IDs for transcribe.cpp GGUF models.
pub const PARAKEET_V3_METAL_ID: &str = "parakeet-v3-metal";
/// Streaming English Parakeet model id.
pub const PARAKEET_UNIFIED_EN_ID: &str = "parakeet-unified-en-0.6b";
/// Streaming multilingual Nemotron model id.
pub const NEMOTRON_STREAMING_ID: &str = "nemotron-3.5-asr-streaming-0.6b";

/// Engine family for a speech model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechModelFamily {
    /// sherpa-onnx NeMo transducer.
    NemoTransducer,
    /// sherpa-onnx NeMo Canary.
    NemoCanary,
    /// sherpa-onnx Whisper.
    Whisper,
    /// sherpa-onnx SenseVoice.
    SenseVoice,
    /// sherpa-onnx Moonshine v2.
    MoonshineV2,
    /// transcribe.cpp Parakeet/Nemotron GGUF.
    ParakeetGguf,
}

impl SpeechModelFamily {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NemoTransducer => "nemo-transducer",
            Self::NemoCanary => "nemo-canary",
            Self::Whisper => "whisper",
            Self::SenseVoice => "sense-voice",
            Self::MoonshineV2 => "moonshine-v2",
            Self::ParakeetGguf => "parakeet-gguf",
        }
    }

    /// Parse from wire string.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "nemo-transducer" => Some(Self::NemoTransducer),
            "nemo-canary" => Some(Self::NemoCanary),
            "whisper" => Some(Self::Whisper),
            "sense-voice" => Some(Self::SenseVoice),
            "moonshine-v2" => Some(Self::MoonshineV2),
            "parakeet-gguf" => Some(Self::ParakeetGguf),
            _ => None,
        }
    }
}

/// Download format for a catalog model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    /// `.tar.bz2` release archive.
    TarBz2,
    /// Single GGUF file.
    File,
}

/// Pinned download archive/file specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeechArchive {
    /// Fixed pinned URL.
    pub url: &'static str,
    /// Exact expected byte size.
    pub bytes: u64,
    /// Exact lowercase hex SHA-256 digest.
    pub sha256: &'static str,
    /// Archive or single file.
    pub format: ArchiveFormat,
}

/// Host platform + architecture pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeechModelHost {
    /// Node-style platform (`"darwin"`, `"linux"`, `"win32"`).
    pub platform: &'static str,
    /// Architecture (`"arm64"`, `"x64"`, `"ia32"`).
    pub arch: &'static str,
}

/// Model capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeechCapabilities {
    /// Whether the model auto-detects spoken language.
    pub auto_detect: bool,
    /// Whether a language hint can be supplied.
    pub language_hint: bool,
    /// Whether translation to English is supported.
    pub translate_to_english: bool,
    /// Maximum audio window in seconds (`None` for unwindowed).
    pub max_window_seconds: Option<u32>,
}

/// License attribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeechLicense {
    /// License display name.
    pub name: &'static str,
    /// License URL.
    pub url: &'static str,
    /// Optional attribution string.
    pub attribution: Option<&'static str>,
}

/// One curated on-device speech model specification.
#[derive(Clone, Copy, Debug)]
pub struct SpeechModelSpec {
    /// Unique path-safe id.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Short user description.
    pub description: &'static str,
    /// Runtime family.
    pub family: SpeechModelFamily,
    /// Pinned download archive.
    pub archive: SpeechArchive,
    /// Required files as `(role, relative_path)` pairs.
    pub files: &'static [(&'static str, &'static str)],
    /// Supported base language codes.
    pub languages: &'static [&'static str],
    /// Capability flags.
    pub capabilities: SpeechCapabilities,
    /// Relative accuracy score (0..=1).
    pub accuracy: f64,
    /// Relative speed score (0..=1).
    pub speed: f64,
    /// Whether this is a recommended model.
    pub recommended: bool,
    /// License metadata.
    pub license: SpeechLicense,
    /// Quantization label (default `"int8"`).
    pub quant: Option<&'static str>,
    /// Host restriction (`None` = portable everywhere).
    pub hosts: Option<&'static [SpeechModelHost]>,
    /// Supports live preview while speaking.
    pub live_preview: bool,
    /// True streaming model.
    pub streaming: bool,
    /// Engine-specific language code map (e.g. Nemotron locales).
    pub engine_languages: &'static [(&'static str, &'static str)],
}

/// Bundled Silero VAD asset metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundledVadSpec {
    /// File name under `resources/speech/`.
    pub file: &'static str,
    /// Exact byte size.
    pub bytes: u64,
    /// Exact lowercase hex SHA-256 digest.
    pub sha256: &'static str,
}

/// Bundled Silero VAD specification.
pub const SILERO_VAD: BundledVadSpec = BundledVadSpec {
    file: "silero_vad.onnx",
    bytes: 643_854,
    sha256: "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
};

const PARAKEET_V3_LANGUAGES: &[&str] = &[
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt", "mt", "pl", "pt", "ro",
    "ru", "sk", "sl", "es", "sv", "uk",
];

const WHISPER_LANGUAGES: &[&str] = &[
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it", "id", "hi", "fi",
    "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur", "hr", "bg", "lt", "la", "mi", "ml",
    "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn", "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs",
    "kk", "sq", "sw", "gl", "mr", "pa", "si", "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am",
    "yi", "lo", "uz", "fo", "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
    "ha", "ba", "jw", "su",
];

const NEMOTRON_LANGUAGES: &[&str] = &[
    "en", "es", "fr", "it", "pt", "nl", "de", "tr", "ru", "ar", "hi", "ja", "ko", "vi", "uk", "pl", "sv", "cs", "no",
    "da", "bg", "fi", "hr", "sk", "zh", "hu", "ro", "et",
];

const NEMOTRON_LOCALES: &[(&str, &str)] = &[
    ("en", "en-US"),
    ("es", "es-US"),
    ("fr", "fr-FR"),
    ("it", "it-IT"),
    ("pt", "pt-BR"),
    ("nl", "nl-NL"),
    ("de", "de-DE"),
    ("tr", "tr-TR"),
    ("ru", "ru-RU"),
    ("ar", "ar-AR"),
    ("hi", "hi-IN"),
    ("ja", "ja-JP"),
    ("ko", "ko-KR"),
    ("vi", "vi-VN"),
    ("uk", "uk-UA"),
    ("pl", "pl-PL"),
    ("sv", "sv-SE"),
    ("cs", "cs-CZ"),
    ("no", "nb-NO"),
    ("da", "da-DK"),
    ("bg", "bg-BG"),
    ("fi", "fi-FI"),
    ("hr", "hr-HR"),
    ("sk", "sk-SK"),
    ("zh", "zh-CN"),
    ("hu", "hu-HU"),
    ("ro", "ro-RO"),
    ("et", "et-EE"),
];

const TRANSDUCER_FILES: &[(&str, &str)] = &[
    ("encoder", "encoder.int8.onnx"),
    ("decoder", "decoder.int8.onnx"),
    ("joiner", "joiner.int8.onnx"),
    ("tokens", "tokens.txt"),
];

const NVIDIA_CC_BY: SpeechLicense = SpeechLicense {
    name: "CC-BY-4.0 (NVIDIA)",
    url: "https://creativecommons.org/licenses/by/4.0/",
    attribution: None,
};

const APPLE_SILICON_HOSTS: &[SpeechModelHost] = &[SpeechModelHost { platform: "darwin", arch: "arm64" }];
const TRANSCRIBE_CPP_HOSTS: &[SpeechModelHost] = &[
    SpeechModelHost { platform: "darwin", arch: "arm64" },
    SpeechModelHost { platform: "linux", arch: "x64" },
    SpeechModelHost { platform: "linux", arch: "arm64" },
];

/// Complete curated catalog of on-device speech models.
pub const SPEECH_MODELS: &[SpeechModelSpec] = &[
    SpeechModelSpec {
        id: PARAKEET_V3_METAL_ID,
        name: "Parakeet TDT 0.6B v3 · Metal",
        description: "Parakeet v3 on this Mac's GPU. About 2.5 times faster, and shows words as you speak.",
        family: SpeechModelFamily::ParakeetGguf,
        archive: SpeechArchive {
            url: "https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/resolve/85ac09ea12fc4b1112fa76810059364bc6adc9de/parakeet-tdt-0.6b-v3-Q8_0.gguf",
            bytes: 739_508_576,
            sha256: "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7",
            format: ArchiveFormat::File,
        },
        files: &[("model", "parakeet-tdt-0.6b-v3-Q8_0.gguf")],
        languages: PARAKEET_V3_LANGUAGES,
        capabilities: SpeechCapabilities {
            auto_detect: true,
            language_hint: false,
            translate_to_english: false,
            max_window_seconds: None,
        },
        accuracy: 0.9,
        speed: 0.95,
        recommended: true,
        license: NVIDIA_CC_BY,
        quant: Some("Q8_0"),
        hosts: Some(APPLE_SILICON_HOSTS),
        live_preview: true,
        streaming: false,
        engine_languages: &[],
    },
    SpeechModelSpec {
        id: "parakeet-v3",
        name: "Parakeet TDT 0.6B v3",
        description: "Fast and accurate across 25 European languages.",
        family: SpeechModelFamily::NemoTransducer,
        archive: SpeechArchive {
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
            bytes: 487_170_055,
            sha256: "5793d0fd397c5778d2cf2126994d58e9d56b1be7c04d13c7a15bb1b4eafb16bf",
            format: ArchiveFormat::TarBz2,
        },
        files: TRANSDUCER_FILES,
        languages: PARAKEET_V3_LANGUAGES,
        capabilities: SpeechCapabilities {
            auto_detect: true,
            language_hint: false,
            translate_to_english: false,
            max_window_seconds: None,
        },
        accuracy: 0.88,
        speed: 0.79,
        recommended: true,
        license: NVIDIA_CC_BY,
        quant: None,
        hosts: None,
        live_preview: false,
        streaming: false,
        engine_languages: &[],
    },
    SpeechModelSpec {
        id: PARAKEET_UNIFIED_EN_ID,
        name: "Parakeet Unified English 0.6B",
        description: "Streams your words as you speak, and finishes the moment you stop. English only.",
        family: SpeechModelFamily::ParakeetGguf,
        archive: SpeechArchive {
            url: "https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/7e948f21b7bdbac698d3318db9d350f1096f3b6c/parakeet-unified-en-0.6b-Q8_0.gguf",
            bytes: 731_357_568,
            sha256: "4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795",
            format: ArchiveFormat::File,
        },
        files: &[("model", "parakeet-unified-en-0.6b-Q8_0.gguf")],
        languages: &["en"],
        capabilities: SpeechCapabilities {
            auto_detect: false,
            language_hint: false,
            translate_to_english: false,
            max_window_seconds: None,
        },
        accuracy: 0.91,
        speed: 0.95,
        recommended: false,
        license: NVIDIA_CC_BY,
        quant: Some("Q8_0"),
        hosts: Some(TRANSCRIBE_CPP_HOSTS),
        live_preview: false,
        streaming: true,
        engine_languages: &[],
    },
    SpeechModelSpec {
        id: NEMOTRON_STREAMING_ID,
        name: "Nemotron 3.5 Streaming 0.6B",
        description: "Streams your words as you speak in 28 languages, and finishes the moment you stop.",
        family: SpeechModelFamily::ParakeetGguf,
        archive: SpeechArchive {
            url: "https://huggingface.co/handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf/resolve/6d44e540bc31b0de1dbe174a3cea87f53a7f22fb/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
            bytes: 751_094_240,
            sha256: "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c",
            format: ArchiveFormat::File,
        },
        files: &[("model", "nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf")],
        languages: NEMOTRON_LANGUAGES,
        capabilities: SpeechCapabilities {
            auto_detect: true,
            language_hint: true,
            translate_to_english: false,
            max_window_seconds: None,
        },
        accuracy: 0.85,
        speed: 0.9,
        recommended: false,
        license: SpeechLicense {
            name: "OpenMDW-1.1 (NVIDIA)",
            url: "https://openmdw.ai/license/1-1/",
            attribution: None,
        },
        quant: Some("Q8_0"),
        hosts: Some(TRANSCRIBE_CPP_HOSTS),
        live_preview: false,
        streaming: true,
        engine_languages: NEMOTRON_LOCALES,
    },
    SpeechModelSpec {
        id: "parakeet-v2",
        name: "Parakeet TDT 0.6B v2",
        description: "English only, and the most accurate model for English.",
        family: SpeechModelFamily::NemoTransducer,
        archive: SpeechArchive {
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2",
            bytes: 482_468_385,
            sha256: "157c157bc51155e03e37d2466522a3a737dd9c72bb25f36eb18912964161e1ad",
            format: ArchiveFormat::TarBz2,
        },
        files: TRANSDUCER_FILES,
        languages: &["en"],
        capabilities: SpeechCapabilities {
            auto_detect: false,
            language_hint: false,
            translate_to_english: false,
            max_window_seconds: None,
        },
        accuracy: 0.89,
        speed: 0.85,
        recommended: false,
        license: NVIDIA_CC_BY,
        quant: None,
        hosts: None,
        live_preview: false,
        streaming: false,
        engine_languages: &[],
    },
    SpeechModelSpec {
        id: "canary-180m-flash",
        name: "Canary 180M Flash",
        description: "Small and very fast. English, German, Spanish and French, with translation to English.",
        family: SpeechModelFamily::NemoCanary,
        archive: SpeechArchive {
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-canary-180m-flash-en-es-de-fr-int8.tar.bz2",
            bytes: 153_692_328,
            sha256: "7a38ed8b13f014ad632b09ff8d22e0c6f1359dd046af9235d281dfae841b9ab9",
            format: ArchiveFormat::TarBz2,
        },
        files: &[("encoder", "encoder.int8.onnx"), ("decoder", "decoder.int8.onnx"), ("tokens", "tokens.txt")],
        languages: &["en", "de", "es", "fr"],
        capabilities: SpeechCapabilities {
            auto_detect: false,
            language_hint: true,
            translate_to_english: true,
            max_window_seconds: None,
        },
        accuracy: 0.88,
        speed: 0.98,
        recommended: false,
        license: NVIDIA_CC_BY,
        quant: None,
        hosts: None,
        live_preview: false,
        streaming: false,
        engine_languages: &[],
    },
    SpeechModelSpec {
        id: "whisper-turbo",
        name: "Whisper Large v3 Turbo",
        description: "Broadest language coverage. Slower than the others.",
        family: SpeechModelFamily::Whisper,
        archive: SpeechArchive {
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-whisper-turbo.tar.bz2",
            bytes: 563_790_207,
            sha256: "b11acbbcd660b44a8e0df33724feb5aaa709cf65668f2823d59f656312544f22",
            format: ArchiveFormat::TarBz2,
        },
        files: &[
            ("encoder", "turbo-encoder.int8.onnx"),
            ("decoder", "turbo-decoder.int8.onnx"),
            ("tokens", "turbo-tokens.txt"),
        ],
        languages: WHISPER_LANGUAGES,
        capabilities: SpeechCapabilities {
            auto_detect: true,
            language_hint: true,
            translate_to_english: false,
            max_window_seconds: Some(30),
        },
        accuracy: 0.88,
        speed: 0.35,
        recommended: false,
        license: SpeechLicense {
            name: "MIT (OpenAI Whisper)",
            url: "https://github.com/openai/whisper/blob/main/LICENSE",
            attribution: None,
        },
        quant: None,
        hosts: None,
        live_preview: false,
        streaming: false,
        engine_languages: &[],
    },
    SpeechModelSpec {
        id: "sense-voice",
        name: "SenseVoice Small",
        description: "Fast Chinese, Cantonese, English, Japanese and Korean.",
        family: SpeechModelFamily::SenseVoice,
        archive: SpeechArchive {
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2",
            bytes: 163_002_883,
            sha256: "7d1efa2138a65b0b488df37f8b89e3d91a60676e416f515b952358d83dfd347e",
            format: ArchiveFormat::TarBz2,
        },
        files: &[("model", "model.int8.onnx"), ("tokens", "tokens.txt")],
        languages: &["zh", "yue", "en", "ja", "ko"],
        capabilities: SpeechCapabilities {
            auto_detect: true,
            language_hint: true,
            translate_to_english: false,
            max_window_seconds: Some(30),
        },
        accuracy: 0.81,
        speed: 0.98,
        recommended: false,
        license: SpeechLicense {
            name: "FunASR Model License 1.1",
            url: "https://github.com/modelscope/FunASR/blob/main/MODEL_LICENSE",
            attribution: Some("SenseVoice Small, Alibaba FunAudioLLM"),
        },
        quant: None,
        hosts: None,
        live_preview: false,
        streaming: false,
        engine_languages: &[],
    },
    SpeechModelSpec {
        id: "moonshine-base-en",
        name: "Moonshine Base",
        description: "Tiny English model for computers with little free memory.",
        family: SpeechModelFamily::MoonshineV2,
        archive: SpeechArchive {
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2",
            bytes: 111_266_225,
            sha256: "43232c1d13013d37317163baec3135bd771a186a4356f28c889bab453bb0e891",
            format: ArchiveFormat::TarBz2,
        },
        files: &[
            ("encoder", "encoder_model.ort"),
            ("mergedDecoder", "decoder_model_merged.ort"),
            ("tokens", "tokens.txt"),
        ],
        languages: &["en"],
        capabilities: SpeechCapabilities {
            auto_detect: false,
            language_hint: false,
            translate_to_english: false,
            max_window_seconds: Some(30),
        },
        accuracy: 0.8,
        speed: 0.99,
        recommended: false,
        license: SpeechLicense {
            name: "MIT (Moonshine English models)",
            url: "https://github.com/moonshine-ai/moonshine/blob/main/LICENSE",
            attribution: None,
        },
        quant: None,
        hosts: None,
        live_preview: false,
        streaming: false,
        engine_languages: &[],
    },
];

/// Look up a curated model by id.
#[must_use]
pub fn speech_model(id: &str) -> Option<&'static SpeechModelSpec> {
    SPEECH_MODELS.iter().find(|m| m.id == id)
}

/// Models any host can run (portable/CLI catalog).
#[must_use]
pub fn portable_speech_models() -> Vec<&'static SpeechModelSpec> {
    SPEECH_MODELS.iter().filter(|m| m.hosts.is_none()).collect()
}

/// Models offered by the desktop app on `host`, in catalog order.
#[must_use]
pub fn speech_models_for_host(host: SpeechModelHost) -> Vec<&'static SpeechModelSpec> {
    SPEECH_MODELS
        .iter()
        .filter(|m| {
            m.hosts.is_none_or(|hosts| hosts.iter().any(|h| h.platform == host.platform && h.arch == host.arch))
        })
        .collect()
}

/// The language code transcribe.cpp expects for `language` on this model.
#[must_use]
pub fn engine_language_code<'a>(spec: &SpeechModelSpec, language: &'a str) -> &'a str {
    spec.engine_languages.iter().find(|(k, _)| *k == language).map_or(language, |(_, v)| *v)
}

/// First recommended model id in `catalog`.
#[must_use]
pub fn recommended_speech_model_id(catalog: &[&SpeechModelSpec]) -> Option<&'static str> {
    catalog.iter().find(|m| m.recommended).map(|m| m.id)
}

/// Format byte size in decimal units (`"487 MB"`, `"1.7 GB"`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_size_label(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", (bytes as f64) / 1_000_000_000.0)
    } else {
        format!("{} MB", ((bytes as f64) / 1_000_000.0).round() as u64)
    }
}

fn language_display_name(code: &str) -> &str {
    match code {
        "en" => "English",
        "zh" => "Chinese",
        "yue" => "Cantonese",
        "ja" => "Japanese",
        "ko" => "Korean",
        "de" => "German",
        "es" => "Spanish",
        "fr" => "French",
        other => other,
    }
}

/// Human-readable language summary (`"English"`, `"25 languages"`, etc.).
#[must_use]
pub fn languages_label(languages: &[&str]) -> String {
    if languages.len() > 5 {
        return format!("{} languages", languages.len());
    }
    languages.iter().map(|c| language_display_name(c)).collect::<Vec<_>>().join(", ")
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

fn auto_language_choice(spec: &SpeechModelSpec) -> Option<&'static str> {
    if spec.capabilities.auto_detect {
        return None;
    }
    Some(if spec.languages.contains(&"en") { "en" } else { spec.languages.first().copied().unwrap_or("en") })
}

/// `effectiveLanguage` (`renderer/shared/voice-language.ts`): the language `spec` hears for
/// the saved `voiceLanguage` intent (`None` = detect), and the fallback shown when the intent
/// is not one the model knows.
#[must_use]
pub fn effective_language(spec: &SpeechModelSpec, intent: Option<&str>) -> (Option<String>, Option<String>) {
    let normalized = normalize_language_intent(intent).unwrap_or_else(|| "auto".to_owned());
    if normalized == "auto" {
        return (auto_language_choice(spec).map(str::to_owned), None);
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
    let chosen = auto_language_choice(spec);
    (chosen.map(str::to_owned), Some(chosen.unwrap_or("auto").to_owned()))
}
