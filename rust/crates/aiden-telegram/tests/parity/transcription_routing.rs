//! port-of: main/services/transcription-routing.test.ts

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use aiden_telegram::inbound::{TranscribeInput, TranscribeRouter, TranscribeRouterDeps};
use aiden_voice::budget::{VoiceProviderResolution, VoiceSetupReason};
use aiden_voice::transcription::with_resolved_cloud_provider;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

/// Voice providers that answer in their own words and say who was asked.
struct Providers {
    resolution: VoiceProviderResolution,
    calls: Mutex<Vec<&'static str>>,
    decoded: Mutex<Vec<(Vec<u8>, String)>>,
}

impl Providers {
    fn new(resolution: VoiceProviderResolution) -> Arc<Self> {
        Arc::new(Self { resolution, calls: Mutex::default(), decoded: Mutex::default() })
    }

    fn asked(&self, who: &'static str) {
        self.calls.lock().expect("calls").push(who);
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().expect("calls").clone()
    }

    async fn transcribe(self: &Arc<Self>, audio_base64: &str, mime_type: &str) -> Result<String, String> {
        let router = TranscribeRouter::new(Arc::clone(self) as Arc<dyn TranscribeRouterDeps>);
        let input = TranscribeInput {
            audio_base64: audio_base64.to_owned(),
            mime_type: mime_type.to_owned(),
            model: None,
            cancel: None,
        };
        router.transcribe(input).await
    }
}

#[async_trait]
impl TranscribeRouterDeps for Providers {
    async fn resolve(&self) -> Result<VoiceProviderResolution, String> {
        Ok(self.resolution.clone())
    }

    async fn local_ogg_opus(
        &self,
        bytes: Vec<u8>,
        model_id: &str,
        _cancel: Option<CancellationToken>,
    ) -> Result<String, String> {
        self.asked("local");
        self.decoded.lock().expect("decoded").push((bytes, model_id.to_owned()));
        Ok("on-device words".to_owned())
    }

    async fn openai(&self, _input: TranscribeInput) -> Result<String, String> {
        self.asked("openai");
        Ok("openai words".to_owned())
    }

    async fn gemini(&self, _input: TranscribeInput) -> Result<String, String> {
        self.asked("gemini");
        Ok("gemini words".to_owned())
    }
}

/// `OggS`.
const VOICE_NOTE: &str = "T2dnUw==";

fn local(automatic: bool) -> VoiceProviderResolution {
    VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".to_owned(), automatic }
}

fn cloud(provider: &'static str) -> VoiceProviderResolution {
    VoiceProviderResolution::ReadyCloud { provider, automatic: true }
}

/// ts: a local resolution sends Ogg/Opus bytes on-device and never calls the cloud
#[tokio::test]
async fn a_local_resolution_sends_ogg_opus_bytes_on_device_and_never_calls_the_cloud() {
    let providers = Providers::new(local(true));
    assert_eq!(providers.transcribe(VOICE_NOTE, "audio/ogg").await.as_deref(), Ok("on-device words"));
    assert_eq!(providers.transcribe(VOICE_NOTE, "audio/opus").await.as_deref(), Ok("on-device words"));
    assert_eq!(providers.calls(), ["local", "local"]);
    let decoded = providers.decoded.lock().expect("decoded");
    assert_eq!(decoded[0], (vec![79, 103, 103, 83], "parakeet-v3".to_owned()));
}

/// ts: a local resolution refuses audio it cannot decode
#[tokio::test]
async fn a_local_resolution_refuses_audio_it_cannot_decode() {
    let providers = Providers::new(local(false));
    let refused = providers.transcribe("AA==", "audio/mpeg").await;
    assert_eq!(refused, Err("This audio format needs a cloud voice provider.".to_owned()));
    assert!(providers.calls().is_empty());
}

/// ts: needs-setup surfaces the setup message
#[tokio::test]
async fn needs_setup_surfaces_the_setup_message() {
    let providers = Providers::new(VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoProvider });
    let refused = providers.transcribe(VOICE_NOTE, "audio/ogg").await;
    assert_eq!(refused, Err("Set up a voice provider in Settings → Voice & Speech.".to_owned()));
    assert!(providers.calls().is_empty());
}

/// ts: cloud resolutions keep their providers for every audio type
#[tokio::test]
async fn cloud_resolutions_keep_their_providers_for_every_audio_type() {
    let openai = Providers::new(cloud("openai"));
    assert_eq!(openai.transcribe("AA==", "audio/mpeg").await.as_deref(), Ok("openai words"));
    let gemini = Providers::new(cloud("gemini"));
    assert_eq!(gemini.transcribe(VOICE_NOTE, "audio/ogg").await.as_deref(), Ok("gemini words"));
    assert_eq!((openai.calls(), gemini.calls()), (vec!["openai"], vec!["gemini"]));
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
