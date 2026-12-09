//! port-of: main/services/local-speech-catalog.test.ts

use std::collections::HashSet;
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use aiden_voice::local_speech::catalog::{
    ArchiveFormat, SILERO_VAD, SPEECH_MODELS, SpeechModelFamily, SpeechModelHost, engine_language_code,
    format_size_label, languages_label, portable_speech_models, recommended_speech_model_id, speech_model,
    speech_models_for_host,
};

/// ts: Apple silicon Macs are recommended the Metal Parakeet v3; every other host the sherpa one
#[test]
fn apple_silicon_macs_recommended_metal_parakeet_v3_every_other_host_sherpa() {
    assert_eq!(
        recommended_speech_model_id(&speech_models_for_host(SpeechModelHost { platform: "darwin", arch: "arm64" })),
        Some("parakeet-v3-metal")
    );
    assert_eq!(
        recommended_speech_model_id(&speech_models_for_host(SpeechModelHost { platform: "darwin", arch: "x64" })),
        Some("parakeet-v3")
    );
    assert_eq!(
        recommended_speech_model_id(&speech_models_for_host(SpeechModelHost { platform: "linux", arch: "x64" })),
        Some("parakeet-v3")
    );
    assert_eq!(
        recommended_speech_model_id(&speech_models_for_host(SpeechModelHost { platform: "linux", arch: "arm64" })),
        Some("parakeet-v3")
    );
    assert_eq!(recommended_speech_model_id(&portable_speech_models()), Some("parakeet-v3"));
}

/// ts: host-limited models are offered on their hosts only, and never to the portable (CLI) catalog
#[test]
fn host_limited_models_offered_on_their_hosts_only_and_never_to_portable_catalog() {
    let ids = |models: &[&aiden_voice::local_speech::catalog::SpeechModelSpec]| -> Vec<&str> {
        models.iter().map(|m| m.id).collect()
    };
    let streaming = ["parakeet-unified-en-0.6b", "nemotron-3.5-asr-streaming-0.6b"];
    assert!(
        ids(&speech_models_for_host(SpeechModelHost { platform: "darwin", arch: "arm64" }))
            .contains(&"parakeet-v3-metal")
    );
    for host in [
        SpeechModelHost { platform: "darwin", arch: "x64" },
        SpeechModelHost { platform: "linux", arch: "arm64" },
        SpeechModelHost { platform: "linux", arch: "x64" },
    ] {
        assert!(!ids(&speech_models_for_host(host)).contains(&"parakeet-v3-metal"));
    }
    for host in [
        SpeechModelHost { platform: "darwin", arch: "arm64" },
        SpeechModelHost { platform: "linux", arch: "x64" },
        SpeechModelHost { platform: "linux", arch: "arm64" },
    ] {
        let host_ids = ids(&speech_models_for_host(host));
        for id in streaming {
            assert!(host_ids.contains(&id), "{id} on {host:?}");
        }
    }
    for host in [
        SpeechModelHost { platform: "darwin", arch: "x64" },
        SpeechModelHost { platform: "win32", arch: "x64" },
        SpeechModelHost { platform: "linux", arch: "ia32" },
    ] {
        let host_ids = ids(&speech_models_for_host(host));
        for id in streaming {
            assert!(!host_ids.contains(&id), "{id} on {host:?}");
        }
    }
    assert!(portable_speech_models().iter().all(|m| m.family != SpeechModelFamily::ParakeetGguf && !m.streaming));
    for m in speech_models_for_host(SpeechModelHost { platform: "linux", arch: "x64" }) {
        assert!(!format!("{} {}", m.name, m.description).contains("Metal"), "{}", m.id);
    }
}

/// ts: streaming models are pinned to their upstream files, and Nemotron hears its locales through Aiden's language codes
#[test]
fn streaming_models_pinned_to_upstream_files_and_nemotron_locales() {
    let unified = speech_model("parakeet-unified-en-0.6b").unwrap();
    assert_eq!(unified.archive.bytes, 731_357_568);
    assert_eq!(unified.archive.sha256, "4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795");
    assert!(unified.archive.url.contains("/resolve/7e948f21b7bdbac698d3318db9d350f1096f3b6c/"));
    let nemotron = speech_model("nemotron-3.5-asr-streaming-0.6b").unwrap();
    assert_eq!(nemotron.archive.bytes, 751_094_240);
    assert_eq!(nemotron.archive.sha256, "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c");
    assert!(nemotron.archive.url.contains("/resolve/6d44e540bc31b0de1dbe174a3cea87f53a7f22fb/"));
    assert!(unified.streaming && nemotron.streaming && !speech_model("parakeet-v3-metal").unwrap().streaming);

    for &lang in nemotron.languages {
        assert!((2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase()));
        let locale = engine_language_code(nemotron, lang);
        assert_eq!(locale.len(), 5, "{lang} -> {locale}");
        assert_eq!(locale.as_bytes()[2], b'-');
    }
    assert_eq!(engine_language_code(nemotron, "en"), "en-US");
    assert_eq!(engine_language_code(nemotron, "no"), "nb-NO");
    assert_eq!(engine_language_code(unified, "en"), "en");
}

/// ts: ids are unique, path-safe and resolvable
#[test]
fn ids_are_unique_path_safe_and_resolvable() {
    let ids: Vec<_> = SPEECH_MODELS.iter().map(|m| m.id).collect();
    let unique: HashSet<_> = ids.iter().copied().collect();
    assert_eq!(unique.len(), ids.len());
    for id in ids {
        assert!(!id.is_empty() && id.len() <= 64);
        assert!(id.bytes().next().unwrap().is_ascii_lowercase() || id.bytes().next().unwrap().is_ascii_digit());
        assert!(id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'));
        assert!(!id.contains(".."));
        assert_eq!(speech_model(id).unwrap().id, id);
    }
    assert!(speech_model("nope").is_none());
}

/// ts: downloads are pinned to a fixed source with real digests and sizes
#[test]
fn downloads_are_pinned_to_fixed_source_with_real_digests_and_sizes() {
    for m in SPEECH_MODELS {
        if m.archive.format == ArchiveFormat::File {
            assert!(m.archive.url.starts_with("https://huggingface.co/handy-computer/"), "{}", m.id);
            assert!(m.archive.url.ends_with(".gguf"), "{}", m.id);
            let file = m.archive.url.rsplit('/').next().unwrap();
            let file_vals: Vec<_> = m.files.iter().map(|(_, v)| *v).collect();
            assert_eq!(file_vals, vec![file], "{}", m.id);
        } else {
            assert!(
                m.archive.url.starts_with("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/"),
                "{}",
                m.id
            );
        }
        assert_eq!(m.archive.sha256.len(), 64, "{}", m.id);
        assert!(m.archive.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{}", m.id);
        assert!(m.archive.bytes > 1_000_000, "{}", m.id);
    }
}

/// ts: capability claims are internally consistent
#[test]
fn capability_claims_are_internally_consistent() {
    for m in SPEECH_MODELS {
        if m.capabilities.translate_to_english {
            assert!(m.languages.iter().any(|&l| l != "en"), "{}", m.id);
        }
        if !m.capabilities.auto_detect && !m.capabilities.language_hint {
            assert_eq!(m.languages.len(), 1, "{}", m.id);
        }
        assert!(m.accuracy > 0.0 && m.accuracy <= 1.0 && m.speed > 0.0 && m.speed <= 1.0, "{}", m.id);
    }
}

/// ts: size labels are derived from bytes in decimal units
#[test]
fn size_labels_are_derived_from_bytes_in_decimal_units() {
    assert_eq!(format_size_label(487_170_055), "487 MB");
    assert_eq!(format_size_label(153_692_328), "154 MB");
    assert_eq!(format_size_label(1_699_791_751), "1.7 GB");
}

/// ts: language labels read naturally
#[test]
fn language_labels_read_naturally() {
    assert_eq!(languages_label(&["en"]), "English");
    assert_eq!(languages_label(&["zh", "yue", "en", "ja", "ko"]), "Chinese, Cantonese, English, Japanese, Korean");
    let twenty_five: Vec<String> = (0..25).map(|i| format!("l{i}")).collect();
    let refs: Vec<&str> = twenty_five.iter().map(String::as_str).collect();
    assert_eq!(languages_label(&refs), "25 languages");
}

/// ts: the bundled Silero VAD matches its pinned digest
#[test]
fn bundled_silero_vad_matches_pinned_digest() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let file = manifest_dir.join("../../../resources/speech").join(SILERO_VAD.file);
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(bytes.len() as u64, SILERO_VAD.bytes);
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(digest, SILERO_VAD.sha256);
}
