//! port-of: main/services/voice-provider-resolution.test.ts

use aiden_tts::{VoiceProviderResolverDeps, VoiceProviderSettings, resolve_voice_provider_with_deps};
use aiden_voice::budget::{VoiceProviderResolution, VoiceSetupReason};
use pretty_assertions::assert_eq;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Harness {
    settings: VoiceProviderSettings,
    installed: Result<Vec<String>, String>,
    engine_fn: Box<dyn Fn(&str) -> Result<bool, String>>,
    openai: Result<bool, String>,
    google: Result<bool, String>,
    probes: AtomicUsize,
}

impl Harness {
    fn new() -> Self {
        Self {
            settings: VoiceProviderSettings::default(),
            installed: Ok(Vec::new()),
            engine_fn: Box::new(|_| Ok(true)),
            openai: Ok(false),
            google: Ok(false),
            probes: AtomicUsize::new(0),
        }
    }

    fn resolve(&self) -> VoiceProviderResolution {
        resolve_voice_provider_with_deps(self)
    }

    fn probes(&self) -> usize {
        self.probes.load(Ordering::SeqCst)
    }
}

impl VoiceProviderResolverDeps for Harness {
    fn settings(&self) -> VoiceProviderSettings {
        self.settings.clone()
    }
    fn installed_models(&self) -> Result<Vec<String>, String> {
        self.installed.clone()
    }
    fn engine_ready(&self, model_id: &str) -> Result<bool, String> {
        self.probes.fetch_add(1, Ordering::SeqCst);
        (self.engine_fn)(model_id)
    }
    fn has_openai_key(&self) -> Result<bool, String> {
        self.openai.clone()
    }
    fn has_google_key(&self) -> Result<bool, String> {
        self.google.clone()
    }
}

/// ts: a Google key without a Gemini usage scope is not voice consent
#[test]
fn a_google_key_without_a_gemini_usage_scope_is_not_voice_consent() {
    let mut chat_only = Harness::new();
    chat_only.google = Ok(true);
    assert_eq!(chat_only.resolve(), VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoProvider });

    let mut consented = Harness::new();
    consented.google = Ok(true);
    consented.settings.gemini_usage_scope = Some("transcription_only".into());
    assert_eq!(consented.resolve(), VoiceProviderResolution::ReadyCloud { provider: "gemini", automatic: true });
}

/// ts: the engine is probed only when an installed model could be used
#[test]
fn the_engine_is_probed_only_when_an_installed_model_could_be_used() {
    let mut none = Harness::new();
    none.openai = Ok(true);
    assert!(matches!(none.resolve(), VoiceProviderResolution::ReadyCloud { provider: "openai", .. }));
    assert_eq!(none.probes(), 0);

    let mut explicit_cloud = Harness::new();
    explicit_cloud.installed = Ok(vec!["parakeet-v3".into()]);
    explicit_cloud.settings.voice_provider = Some("openai".into());
    assert_eq!(explicit_cloud.resolve(), VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: false });
    assert_eq!(explicit_cloud.probes(), 0);

    let mut automatic = Harness::new();
    automatic.installed = Ok(vec!["parakeet-v3".into()]);
    assert_eq!(
        automatic.resolve(),
        VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".into(), automatic: true }
    );
    assert_eq!(automatic.probes(), 1);
}

/// ts: failing lookups resolve as absent instead of throwing
#[test]
fn failing_lookups_resolve_as_absent_instead_of_throwing() {
    let mut h = Harness::new();
    h.settings.local_voice_model = Some(String::new());
    h.installed = Err("disk".into());
    h.engine_fn = Box::new(|_| Err("fork".into()));
    h.openai = Err("keychain".into());
    h.google = Ok(false);
    assert_eq!(h.resolve(), VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoProvider });
}

/// ts: Parakeet on Metal failing to load falls back to an installed sherpa model, unless it was chosen
#[test]
fn parakeet_on_metal_failing_to_load_falls_back_to_an_installed_sherpa_model_unless_it_was_chosen() {
    let installed = vec!["parakeet-v3-metal".into(), "parakeet-v3".into()];

    let mut automatic = Harness::new();
    automatic.installed = Ok(installed.clone());
    automatic.engine_fn = Box::new(|id| Ok(id != "parakeet-v3-metal"));
    automatic.openai = Ok(true);
    assert_eq!(
        automatic.resolve(),
        VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".into(), automatic: true }
    );

    let mut chosen = Harness::new();
    chosen.installed = Ok(installed.clone());
    chosen.engine_fn = Box::new(|id| Ok(id != "parakeet-v3-metal"));
    chosen.openai = Ok(true);
    chosen.settings.local_voice_model = Some("parakeet-v3-metal".into());
    assert_eq!(chosen.resolve(), VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: true });

    let mut explicit_local = Harness::new();
    explicit_local.installed = Ok(installed);
    explicit_local.engine_fn = Box::new(|id| Ok(id != "parakeet-v3-metal"));
    explicit_local.settings.voice_provider = Some("local".into());
    explicit_local.settings.local_voice_model = Some("parakeet-v3-metal".into());
    assert_eq!(
        explicit_local.resolve(),
        VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::LocalEngineUnavailable }
    );

    let mut only_metal = Harness::new();
    only_metal.installed = Ok(vec!["parakeet-v3-metal".into()]);
    only_metal.engine_fn = Box::new(|id| Ok(id != "parakeet-v3-metal"));
    only_metal.openai = Ok(true);
    assert_eq!(only_metal.resolve(), VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: true });
}
