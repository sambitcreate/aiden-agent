//! The desktop's Live voice relay for paired phones (Remote revision 72), port of
//! `main/services/aiden-remote-live-voice-main.ts`.
//!
//! The computer's own Google API key, approved Live model and chosen voice are used; nothing here
//! reaches the network until a phone starts a call.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_json::Object;

use crate::aiden_live_settings::aiden_live_preferences;
use crate::gemini_live::feature_flag::{experimental_gemini_live_model, gemini_live_screen_enabled};
use crate::gemini_live::owned_sdk_connector::{OwnedGoogleGenAiConnectorOptions, create_owned_google_genai_connector};
use crate::gemini_live::protocol::{
    GeminiLiveConnector, GeminiLiveProtocol, GeminiLiveProtocolOptions, LiveConnectError,
};
use crate::gemini_live::service::{LiveStartFailure, safe_gemini_live_start_error};
use crate::live_session_bus::BoxFuture;
use crate::remote_live_voice::{
    AidenRemoteLiveVoiceCredential, AidenRemoteLiveVoiceOptions, AidenRemoteLiveVoiceProtocolInput,
    AidenRemoteLiveVoiceProtocolPort, AidenRemoteLiveVoiceService, AidenRemoteLiveVoiceUnavailableReason,
};

/// The fixed text a phone sees when a call cannot start; never the provider's own words.
pub fn live_voice_start_failure_message(reason: &str) -> &'static str {
    match reason {
        "google_live_authentication_failed" => {
            "Google rejected the API key on your computer. Replace it in Aiden's Settings."
        }
        "google_live_quota_exceeded" => "Google Live quota is used up for the API key on your computer.",
        "google_live_model_unavailable" => "Google Live is unavailable for the API key or region on your computer.",
        "google_live_service_unavailable" => "Google Live is temporarily unavailable. Try again shortly.",
        "google_live_network_failed" => "Your computer could not reach Google Live. Check its network and try again.",
        _ => "The Live call could not start.",
    }
}

/// The saved Google credential as the relay reads it: `(type, key)`, `None` when there is none,
/// `Err` when the store could not be read.
pub type SavedGoogleCredential = Result<Option<(String, Option<String>)>, String>;

fn relay_credential(saved: SavedGoogleCredential) -> AidenRemoteLiveVoiceCredential {
    use AidenRemoteLiveVoiceUnavailableReason as Reason;
    match saved {
        Err(_) => AidenRemoteLiveVoiceCredential::Reason(Reason::Unavailable),
        Ok(None) => AidenRemoteLiveVoiceCredential::Reason(Reason::MissingGoogleCredential),
        Ok(Some((kind, _))) if kind != "api_key" => {
            AidenRemoteLiveVoiceCredential::Reason(Reason::GoogleOauthUnsupported)
        }
        Ok(Some((_, key))) => match key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
            Some(key) => AidenRemoteLiveVoiceCredential::ApiKey(key.to_owned()),
            None => AidenRemoteLiveVoiceCredential::Reason(Reason::GoogleApiKeyInvalid),
        },
    }
}

/// What the desktop supplies.
#[derive(Clone)]
pub struct DesktopLiveVoiceDeps {
    /// The process environment, for the Live and screen kill switches.
    pub environment: HashMap<String, String>,
    /// The saved settings; `None` when they can't be read.
    pub settings: Arc<dyn Fn() -> BoxFuture<Option<Object>> + Send + Sync>,
    /// Reads the saved Google credential.
    pub credential: Arc<dyn Fn() -> BoxFuture<SavedGoogleCredential> + Send + Sync>,
    /// Opens the provider socket for a key; `None` uses Google.
    pub connector: Option<Arc<dyn Fn(String) -> GeminiLiveConnector + Send + Sync>>,
}

struct ProviderCall(GeminiLiveProtocol);

impl AidenRemoteLiveVoiceProtocolPort for ProviderCall {
    fn start(&self) -> BoxFuture<Result<(), String>> {
        let protocol = self.0.clone();
        Box::pin(async move {
            protocol.start(&[]).await.map_err(|error| {
                safe_gemini_live_start_error(match error {
                    LiveConnectError::Protocol(failure) => LiveStartFailure::Protocol(failure),
                    LiveConnectError::Connection(error) => LiveStartFailure::Connection(error),
                    LiveConnectError::Other(detail) => LiveStartFailure::Other(detail),
                })
                .reason
            })
        })
    }

    fn send_audio(&self, pcm: &[u8]) -> Result<(), String> {
        self.0.send_audio(pcm)
    }

    fn send_jpeg(&self, jpeg: &[u8]) {
        // A still is best effort: the next one replaces it.
        drop(self.0.send_jpeg(jpeg));
    }

    fn stop(&self, reason: &str) {
        self.0.stop(Some(reason));
    }
}

fn google_connector(api_key: String) -> GeminiLiveConnector {
    create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
        api_key,
        api_version: String::new(),
        base_url: String::new(),
    })
}

/// `None` when this build has no approved Live model, so the `/live` routes stay unwired.
///
/// The host keeps the service: it calls `recheck_availability` after Aiden Live is turned off or
/// the key changes, `revoke_device` on unpair and `close` when the Remote server stops.
pub fn create_desktop_live_voice_service(deps: DesktopLiveVoiceDeps) -> Option<AidenRemoteLiveVoiceService> {
    let model = experimental_gemini_live_model(&deps.environment)?;
    let camera = gemini_live_screen_enabled(&deps.environment);
    let DesktopLiveVoiceDeps { settings, credential, connector, .. } = deps;
    let connector = connector.unwrap_or_else(|| Arc::new(google_connector));
    let voice_settings = Arc::clone(&settings);
    let mut options = AidenRemoteLiveVoiceOptions::new(
        move || {
            let settings = settings();
            // Unreadable settings can't show that Live is on.
            Box::pin(async move {
                settings.await.is_some_and(|settings| {
                    settings.get("aidenLiveEnabled").and_then(aiden_json::Value::as_bool) != Some(false)
                })
            })
        },
        move || {
            let saved = credential();
            Box::pin(async move { relay_credential(saved.await) })
        },
        move |input: AidenRemoteLiveVoiceProtocolInput| {
            let settings = voice_settings();
            let connector = connector(input.api_key);
            Box::pin(async move {
                // A settings read failure keeps the provider's default voice.
                let voice = settings.await.map(|settings| aiden_live_preferences(Some(&settings)).voice);
                let protocol = GeminiLiveProtocol::new(GeminiLiveProtocolOptions {
                    clock: None,
                    connect_timeout_ms: None,
                    connector,
                    idle_timeout_ms: None,
                    model: model.to_owned(),
                    on_event: input.on_event,
                    signal: Some(input.signal),
                    tools: None,
                    instructions: Vec::new(),
                    voice,
                })
                .map_err(|_| "live_start_failed".to_owned())?;
                Ok(Arc::new(ProviderCall(protocol)) as Arc<dyn AidenRemoteLiveVoiceProtocolPort>)
            })
        },
    );
    // Camera stills share Live's visual-input kill switch with screen sharing.
    options.camera = Some(Arc::new(move || camera));
    options.describe_start_error = Some(Arc::new(|reason| live_voice_start_failure_message(&reason).to_owned()));
    Some(AidenRemoteLiveVoiceService::new(options))
}
