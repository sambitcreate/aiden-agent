//! The desktop's chat title service (`chat-title-service-main.ts`): the shared
//! [`ChatTitleService`] over the window's chat store, the turns' model runtime and usage.
//!
//! A first turn starts it (`startGenerationAndMaybeTitle`, the window's and a paired phone's);
//! the request runs on the service's own thread and a replaced seed title reaches the window
//! as [`AppEvent::ChatTitleChanged`] (`chats:metadataUpdated`).

use std::sync::Arc;
use std::time::Duration;

use aiden_chat_orchestration::title::{ChatTitleService, ChatTitleServiceDeps, TITLE_TIMEOUT_MS};
use aiden_json::Value;
use aiden_shared::provider_failure::provider_error_log_label;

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
/// the chat's turns resolve) and the shared Apple Foundation Models connection: an `automatic`
/// title comes from this Mac when it is ready, else from the chat's model.
pub fn desktop_chat_titles(services: &Services, env: &LaunchEnv, pi_runtime: &PiRuntime) -> ChatTitleService {
    let stores = services.stores.clone();
    let runtime = pi_runtime.clone();
    let ui = services.ui.clone();
    let clock = env.clock.clone();
    let supported = services.foundation_models.supported();
    ChatTitleService::new(ChatTitleServiceDeps {
        chat_store: services.chats.clone(),
        title_provider_id: Arc::new(move || {
            let document = stores.settings.load().ok()?;
            let settings = document.get("settings").unwrap_or(&document);
            settings.get("chatTitleProviderId").and_then(Value::as_str).map(str::to_owned)
        }),
        foundation_models: services.foundation_models.connection(),
        apple_foundation_models: Arc::new(move || supported),
        resolve_model_runtime: Arc::new(move |provider_id, model, _chat_id| runtime.title_runtime(provider_id, model)),
        usage: services.limits.usage_recorder(services.providers.clone()),
        broadcast_metadata_updated: Arc::new(move |update| {
            ui.send(UiEvent::App(AppEvent::ChatTitleChanged { chat_id: update.chat_id.clone() }));
        }),
        log_warn: Arc::new(|message, chat_id, error| {
            eprintln!("chat: {message} ({chat_id}): {}", provider_error_log_label(error));
        }),
        now_ms: Arc::new(move || clock.now_ms() as f64),
        timeout: Duration::from_millis(TITLE_TIMEOUT_MS),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use aiden_chat_orchestration::foundation_models::{
        Availability, FoundationModelsError, HelperRequest, HelperResult, HostSystem, RunHelperRequest,
    };
    use aiden_chat_orchestration::title::CHAT_TITLE_SYSTEM_PROMPT;
    use aiden_chats::NewChat;
    use aiden_fake_provider::FakeProvider;
    use aiden_feature_providers::{FoundationModelsState, ProvidersHost, ProvidersReply, ProvidersRequest};
    use aiden_json::Object;

    use super::*;
    use crate::app::App;
    use crate::foundation_models::{DesktopFoundationModels, check_status};

    const PROMPT: &str = "Plan the balcony watering";
    const MAC_TITLE: &str = "Balcony watering plan";

    /// What the fake helper was asked, in order.
    type Asked = Arc<Mutex<Vec<&'static str>>>;

    fn helper(asked: &Asked, state: Availability) -> Arc<RunHelperRequest> {
        let asked = Arc::clone(asked);
        Arc::new(move |request, _, _| {
            let (name, result) = match request {
                HelperRequest::Availability => ("status", HelperResult { state: Some(state), title: None }),
                HelperRequest::GenerateTitle(_) => {
                    ("title", HelperResult { state: None, title: Some(MAC_TITLE.to_owned()) })
                }
            };
            asked.lock().unwrap().push(name);
            Ok(Ok(result))
        })
    }

    fn host(platform: &str) -> HostSystem {
        HostSystem { platform: platform.to_owned(), arch: "arm64".to_owned(), system_version: "26.0".to_owned() }
    }

    fn app_on(platform: &str, provider: &FakeProvider, runner: Arc<RunHelperRequest>) -> (App, tempfile::TempDir) {
        crate::turns::tests::test_app_prepared(provider, |app| {
            let connection = DesktopFoundationModels::with_runner(&app.env, host(platform), runner);
            app.services.foundation_models = Arc::new(connection);
        })
    }

    /// The next answered status check, as the Providers page gets it.
    fn next_status(app: &App) -> (u64, ProvidersReply) {
        loop {
            let event = app.services.events.recv_timeout(Duration::from_secs(10)).expect("a status answer");
            if let UiEvent::Providers(crate::providers::Event::Request { id, reply }) = event
                && matches!(*reply, ProvidersReply::FoundationModels(_))
            {
                return (id, *reply);
            }
        }
    }

    fn shown_state(reply: ProvidersReply) -> Option<FoundationModelsState> {
        let ProvidersReply::FoundationModels(result) = reply else { panic!("not a status: {reply:?}") };
        result.expect("a status").map(|status| status.state)
    }

    /// Sends a first turn and returns the chat's title once the title service is done.
    fn title_after_first_turn(app: &mut App, chat_id: &str) -> String {
        app.services
            .chats
            .create(NewChat {
                id: Some(chat_id.to_owned()),
                workspace_id: Some("default".to_owned()),
                provider_id: Some("fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        app.start_turn_with(chat_id, PROMPT, Vec::new()).expect("the first turn starts");
        // The title is asked for once the turn has begun, before the window hears of it.
        loop {
            let event = app.services.events.recv_timeout(Duration::from_secs(10)).expect("the turn begins");
            if matches!(event, UiEvent::Turns(crate::turns::Event::Started { .. })) {
                break;
            }
        }
        app.services.titles.get().expect("a title service").wait_for_first_turn(chat_id);
        let chat = app.services.chats.get(chat_id).unwrap().expect("the chat");
        chat.get("title").and_then(Value::as_str).unwrap_or_default().to_owned()
    }

    fn title_requests(provider: &FakeProvider) -> usize {
        let quotes_title_prompt = |body: &Value| aiden_json::to_string(body).contains(CHAT_TITLE_SYSTEM_PROMPT);
        provider.requests().iter().filter(|r| quotes_title_prompt(&r.body)).count()
    }

    #[test]
    fn an_automatic_title_is_written_on_this_mac_and_never_sent_to_the_model() {
        let provider = FakeProvider::start().expect("fake provider");
        let asked = Asked::default();
        let (mut app, _dir) = app_on("darwin", &provider, helper(&asked, Availability::Ready));
        assert_eq!(title_after_first_turn(&mut app, "chat-mac-title"), MAC_TITLE);
        assert_eq!(title_requests(&provider), 0);
    }

    #[test]
    fn an_automatic_title_comes_from_the_chat_model_while_this_mac_is_not_ready() {
        let provider = FakeProvider::start().expect("fake provider");
        provider.answer_tool_free_completions(PROMPT, "Model title", Some(1)).expect("script the title");
        let asked = Asked::default();
        let (mut app, _dir) = app_on("darwin", &provider, helper(&asked, Availability::AppleIntelligenceDisabled));
        assert_eq!(title_after_first_turn(&mut app, "chat-model-title"), "Model title");
        assert!(!asked.lock().unwrap().contains(&"title"), "the helper is never asked to write it");
    }

    #[test]
    fn an_on_device_only_title_that_fails_keeps_the_seed_and_never_uses_the_model() {
        let provider = FakeProvider::start().expect("fake provider");
        let runner: Arc<RunHelperRequest> =
            Arc::new(|_, _, _| Err(FoundationModelsError::new("helper_missing", "no helper")));
        let (mut app, _dir) = app_on("darwin", &provider, runner);
        let mut patch = Object::new();
        patch.insert("chatTitleProviderId", Value::from("apple-foundation-models"));
        app.services.stores.patch_settings(patch).unwrap();
        let title = title_after_first_turn(&mut app, "chat-on-device-only");
        assert!(title.contains("balcony"), "the first message still names the chat: {title}");
        assert_eq!(title_requests(&provider), 0);
    }

    #[test]
    fn starting_warms_the_status_once_and_only_refresh_asks_again() {
        let provider = FakeProvider::start().expect("fake provider");
        let asked = Asked::default();
        let (mut app, _dir) = app_on("darwin", &provider, helper(&asked, Availability::Ready));
        assert!(app.apple_foundation_models_supported());
        assert_eq!(shown_state(next_status(&app).1), Some(FoundationModelsState::Ready));
        assert_eq!(asked.lock().unwrap().len(), 1);

        // Activation and opening Providers read the kept answer.
        check_status(&mut app);
        assert_eq!(shown_state(next_status(&app).1), Some(FoundationModelsState::Ready));
        assert_eq!(asked.lock().unwrap().len(), 1);

        let refresh = app.request(ProvidersRequest::FoundationModelsStatus { force: true });
        let (id, reply) = next_status(&app);
        assert_eq!((id, shown_state(reply)), (refresh, Some(FoundationModelsState::Ready)));
        assert_eq!(*asked.lock().unwrap(), ["status", "status"]);
    }

    #[test]
    fn a_host_without_the_capability_never_asks_the_helper() {
        let provider = FakeProvider::start().expect("fake provider");
        provider.answer_tool_free_completions(PROMPT, "Model title", Some(1)).expect("script the title");
        let asked = Asked::default();
        let (mut app, _dir) = app_on("linux", &provider, helper(&asked, Availability::Ready));
        assert!(!app.apple_foundation_models_supported());
        app.request(ProvidersRequest::FoundationModelsStatus { force: true });
        assert_eq!(shown_state(next_status(&app).1), None);
        assert_eq!(title_after_first_turn(&mut app, "chat-linux-title"), "Model title");
        assert!(asked.lock().unwrap().is_empty());
        assert!(crate::foundation_models::apple_rename_state(&app).is_none());
    }

    #[test]
    fn model_preparing_rechecks_automatically_after_five_seconds_until_ready() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let provider = FakeProvider::start().expect("fake provider");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let runner: Arc<RunHelperRequest> = Arc::new(move |request, _, _| match request {
            HelperRequest::Availability => {
                let n = calls_ref.fetch_add(1, Ordering::SeqCst);
                let state = if n == 0 { Availability::ModelPreparing } else { Availability::Ready };
                Ok(Ok(HelperResult { state: Some(state), title: None }))
            }
            HelperRequest::GenerateTitle(_) => Ok(Ok(HelperResult { state: None, title: Some(MAC_TITLE.to_owned()) })),
        });
        let clock = Arc::new(aiden_core::FakeClock::new(1_767_225_600_000));
        let clock_ref = Arc::clone(&clock);
        let (mut app, _dir) = crate::turns::tests::test_app_prepared(&provider, |app| {
            app.env.clock = Arc::clone(&clock_ref) as Arc<dyn aiden_core::Clock>;
            let connection = DesktopFoundationModels::with_runner(&app.env, host("darwin"), runner);
            app.services.foundation_models = Arc::new(connection);
        });
        let (id, reply) = next_status(&app);
        let mut tx = rune::Tx::default();
        crate::providers::apply_event(
            &mut app,
            crate::providers::Event::Request { id, reply: Box::new(reply) },
            &mut tx,
        );
        assert_eq!(
            app.providers_ui.foundation_models.as_ref().map(|s| s.state),
            Some(FoundationModelsState::ModelPreparing)
        );
        assert!(app.foundation_models_ui.recheck_at_ms.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Before 5 s: tick does not trigger a re-check.
        clock.advance(4_999);
        assert!(!crate::foundation_models::tick(&mut app, &mut tx));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // At 5 s: tick triggers a non-forced re-check; TTL expired, helper answers Ready.
        clock.advance(1);
        assert!(crate::foundation_models::tick(&mut app, &mut tx));
        let (id, reply) = next_status(&app);
        crate::providers::apply_event(
            &mut app,
            crate::providers::Event::Request { id, reply: Box::new(reply) },
            &mut tx,
        );
        assert_eq!(app.providers_ui.foundation_models.as_ref().map(|s| s.state), Some(FoundationModelsState::Ready));
        assert!(app.foundation_models_ui.recheck_at_ms.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn rename_with_apple_renames_chat_reports_toasts_and_rechecks_on_error() {
        let provider = FakeProvider::start().expect("fake provider");
        let fail_next = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fail_flag = Arc::clone(&fail_next);
        let runner: Arc<RunHelperRequest> = Arc::new(move |request, _, _| match request {
            HelperRequest::Availability => Ok(Ok(HelperResult { state: Some(Availability::Ready), title: None })),
            HelperRequest::GenerateTitle(_) => {
                if fail_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    Err(FoundationModelsError::new("helper_failed", "Helper crashed."))
                } else {
                    Ok(Ok(HelperResult { state: None, title: Some(MAC_TITLE.to_owned()) }))
                }
            }
        });
        let (mut app, _dir) = app_on("darwin", &provider, runner);
        // Before status answers: Checking…
        let initial = crate::foundation_models::apple_rename_state(&app).expect("shown on macOS");
        assert!(!initial.ready && initial.checking);

        let (id, reply) = next_status(&app);
        let mut tx = rune::Tx::default();
        crate::providers::apply_event(
            &mut app,
            crate::providers::Event::Request { id, reply: Box::new(reply) },
            &mut tx,
        );
        let ready = crate::foundation_models::apple_rename_state(&app).expect("ready on macOS");
        assert!(ready.ready && !ready.checking && ready.renaming_chat_id.is_none());

        // Create a chat with a user message and rename it via the desktop sidebar path.
        app.services
            .chats
            .create(NewChat {
                id: Some("chat-apple-rename".to_owned()),
                title: Some("Old title".to_owned()),
                workspace_id: Some("default".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        app.services
            .chats
            .append_message(
                "chat-apple-rename",
                &aiden_json::json!({ "role": "user", "content": PROMPT, "timestamp": 1 }),
                aiden_chats::AppendMeta::default(),
            )
            .unwrap();

        let run_rename = |app: &mut App| {
            crate::foundation_models::rename_chat_with_apple(app, "chat-apple-rename");
            assert_eq!(app.foundation_models_ui.renaming_chat_id.as_deref(), Some("chat-apple-rename"));
            loop {
                let ev = app.services.events.recv_timeout(Duration::from_secs(10)).expect("rename event");
                if let UiEvent::App(AppEvent::AppleRenameFinished { chat_id, result }) = ev {
                    crate::foundation_models::finish_apple_rename(app, &chat_id, result);
                    break;
                }
            }
            assert!(app.foundation_models_ui.renaming_chat_id.is_none());
        };

        // First rename: changed -> success toast and title saved.
        run_rename(&mut app);
        let chat = app.services.chats.get("chat-apple-rename").unwrap().expect("chat");
        assert_eq!(chat.get("title").and_then(Value::as_str), Some(MAC_TITLE));
        assert!(
            app.live_toasts().iter().any(|t| t == &format!("Renamed to “{MAC_TITLE}”.")),
            "expected Renamed toast: {:?}",
            app.live_toasts()
        );

        // Second rename with same title: unchanged -> info toast.
        run_rename(&mut app);
        assert!(
            app.live_toasts().iter().any(|t| t == &format!("“{MAC_TITLE}” already fits this chat.")),
            "expected already-fits toast: {:?}",
            app.live_toasts()
        );

        // Failure: error toast and triggers status re-check.
        fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
        run_rename(&mut app);
        assert!(
            app.live_toasts().iter().any(|t| t.contains("Helper crashed.")),
            "expected error toast: {:?}",
            app.live_toasts()
        );
        assert!(app.foundation_models_ui.checking, "failure invalidates and re-checks AFM status");
    }
}
