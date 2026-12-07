//! The desktop's chat title service (`chat-title-service-main.ts`): the shared
//! [`ChatTitleService`] over the window's chat store, the turns' model runtime and usage.
//!
//! A first turn starts it (`startGenerationAndMaybeTitle`, the window's and a paired phone's);
//! the request runs on the service's own thread and a replaced seed title reaches the window
//! as [`AppEvent::ChatTitleChanged`] (`chats:metadataUpdated`).

use std::sync::Arc;
use std::time::Duration;

use aiden_chat_orchestration::title::{
    ChatTitleService, ChatTitleServiceDeps, TITLE_TIMEOUT_MS, UnavailableFoundationModels,
};
use aiden_json::Value;

use crate::app::{AppEvent, LaunchEnv, Services, UiEvent};
use crate::turns::generation::PiRuntime;

/// Tests only: `1` starts no title service, so first turns keep their seed titles. The launch
/// never reads it from the process environment (`launch::ENV_NAMES`); only a test harness's
/// [`LaunchEnv::env_snapshot`] can carry it.
pub const DISABLE_CHAT_TITLES_ENV: &str = "AIDEN_E2E_DISABLE_CHAT_TITLES";

/// Whether this launch runs the title service (see [`DISABLE_CHAT_TITLES_ENV`]).
pub fn chat_titles_enabled(env: &LaunchEnv) -> bool {
    env.env_snapshot.get(DISABLE_CHAT_TITLES_ENV) != Some("1")
}

/// Builds the desktop's title service on `pi_runtime` (the provider transport, keys and headers
/// the chat's turns resolve). The Apple Foundation Models route is hidden (plan D27), so an
/// `automatic` title comes from the chat's model and `apple-foundation-models` keeps the seed.
pub fn desktop_chat_titles(services: &Services, env: &LaunchEnv, pi_runtime: &PiRuntime) -> ChatTitleService {
    let stores = services.stores.clone();
    let runtime = pi_runtime.clone();
    let ui = services.ui.clone();
    let clock = env.clock.clone();
    ChatTitleService::new(ChatTitleServiceDeps {
        chat_store: services.chats.clone(),
        title_provider_id: Arc::new(move || {
            let settings = stores.settings.load().ok()?;
            settings.get("chatTitleProviderId").and_then(Value::as_str).map(str::to_owned)
        }),
        foundation_models: Arc::new(UnavailableFoundationModels),
        apple_foundation_models: Arc::new(|| false),
        resolve_model_runtime: Arc::new(move |provider_id, model, _chat_id| runtime.title_runtime(provider_id, model)),
        usage: services.limits.usage_recorder(services.providers.clone()),
        broadcast_metadata_updated: Arc::new(move |update| {
            ui.send(UiEvent::App(AppEvent::ChatTitleChanged { chat_id: update.chat_id.clone() }));
        }),
        log_warn: Arc::new(|message, chat_id, error| eprintln!("chat: {message} ({chat_id}): {error}")),
        now_ms: Arc::new(move || clock.now_ms() as f64),
        timeout: Duration::from_millis(TITLE_TIMEOUT_MS),
    })
}
