//! The desktop's fork-summary service (`fork-summary-service-main.ts`): the shared
//! [`ForkSummaryService`] over the window's chat store, Pi journals, model runtime and usage.
//!
//! A summary state change refreshes the chat list and the open transcript through the
//! background channel (`chats:fork-summary-changed`); the Remote actions use the same service
//! (`aiden_remote_server::fork_summary`).

use std::sync::Arc;

use aiden_chat_orchestration::fork_summary::{
    ForkSummaryOptions, ForkSummaryService, StoreForkSummaryDeps, initialize_fork_summaries,
};
use aiden_compaction::session_store::PiCompactionSessionStore;
use aiden_json::Value;

use crate::app::{AppEvent, LaunchEnv, Services, UiEvent};
use crate::turns::generation::PiRuntime;

/// Builds the desktop's fork-summary service on `runtime` (the background tokio runtime) and
/// settles the forks a previous run left summarizing (`initializeForkSummaries`).
///
/// `journals` is the profile's Pi journal store (the desktop's persistent sessions); `None`
/// summarizes the visible transcript only.
pub fn desktop_fork_summaries(
    services: &Services,
    env: &LaunchEnv,
    pi_runtime: &PiRuntime,
    journals: Option<Arc<PiCompactionSessionStore>>,
    runtime: tokio::runtime::Handle,
) -> ForkSummaryService {
    let process_started_at = env.clock.now_ms() as f64;
    let stores = services.stores.clone();
    let ui = services.ui.clone();
    let deps = StoreForkSummaryDeps {
        chats: services.chats.clone(),
        journals,
        models: Arc::new(services.providers.clone()),
        runtime: Arc::new(pi_runtime.clone()),
        usage: services.limits.usage_recorder(services.providers.clone()),
        skills_enabled: Arc::new(move || {
            aiden_skills::skills_enabled_from_settings(stores.settings.load().ok().as_ref())
        }),
        published: Arc::new(move |chat| {
            let Some(chat_id) = chat.get("id").and_then(Value::as_str) else { return };
            ui.send(UiEvent::App(AppEvent::RemoteChatChanged { chat_id: chat_id.to_owned(), stream_id: None }));
        }),
        report_failure: Arc::new(|line| {
            eprintln!("chat: {}", aiden_shared::redaction::redact_untrusted_error(line, 1_024))
        }),
        clock: env.clock.clone(),
    };
    let service = ForkSummaryService::new(ForkSummaryOptions {
        deps: Arc::new(deps),
        runtime,
        clock: env.clock.clone(),
        ids: env.ids.clone(),
    });
    initialize_fork_summaries(services.chats.clone(), &service, process_started_at);
    service
}
