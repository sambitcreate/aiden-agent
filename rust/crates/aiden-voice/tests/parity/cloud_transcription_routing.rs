//! port-of: main/services/transcription-routing.test.ts

use std::cell::RefCell;

use aiden_voice::budget::{VoiceProviderResolution, VoiceSetupReason};
use aiden_voice::transcription::with_resolved_cloud_provider;

fn local(automatic: bool) -> VoiceProviderResolution {
    VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".to_owned(), automatic }
}

fn cloud(provider: &'static str) -> VoiceProviderResolution {
    VoiceProviderResolution::ReadyCloud { provider, automatic: true }
}

/// Uploads for `requested` while voice resolves to `resolution` now; the result and what ran.
fn recorded(resolution: VoiceProviderResolution, requested: &str) -> (Result<String, String>, Vec<&'static str>) {
    let calls = RefCell::new(Vec::new());
    let outcome = with_resolved_cloud_provider(
        requested,
        || {
            calls.borrow_mut().push("resolve");
            resolution
        },
        |provider| {
            calls.borrow_mut().push(provider);
            Ok(format!("{provider} words"))
        },
    );
    (outcome, calls.into_inner())
}

/// ts: recorded cloud audio runs only for the provider main resolves now
#[test]
fn recorded_cloud_audio_runs_only_for_the_provider_main_resolves_now() {
    for provider in ["gemini", "openai"] {
        assert_eq!(recorded(cloud(provider), provider), (Ok(format!("{provider} words")), vec!["resolve", provider]));
    }
}

/// ts: a stale or forged cloud provider is refused before any upload
#[test]
fn a_stale_or_forged_cloud_provider_is_refused_before_any_upload() {
    for (resolution, requested) in [
        // A chat-only Google key does not resolve to Gemini voice.
        (cloud("openai"), "gemini"),
        (local(false), "openai"),
        (VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoProvider }, "gemini"),
    ] {
        let refused = recorded(resolution, requested);
        assert_eq!(refused, (Err("Voice settings changed. Try again.".to_owned()), vec!["resolve"]));
    }
}
