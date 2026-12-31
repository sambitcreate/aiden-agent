//! rust-only e2e: the connection a watch reads through is the one a Bot's access names
//! (`resolveBotRuntimeMcpConnectionIdentities`, `main/services/bot-capability-services-main.ts`).
//! Both are saved, and Electron compares them on the same profile.

use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
use aiden_bots::capability::shared::BotCustomSelection;
use aiden_bots::types::BotCreateInput;
use aiden_desktop::bots::execution_port::canonical_chat_id;
use aiden_desktop::bots::routine_events::OpenConnectors;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};

const FIXTURE: &str = "mcp-fixture";

/// The identity in the saved access of a new Bot that may use the connected fixture and nothing else.
fn granted(app: &AppHarness) -> String {
    let runtime = &app.state().services.bots.runtime;
    let catalog = runtime.capability_catalog_snapshot().expect("catalog").catalog;
    let provider = catalog.providers.iter().find(|provider| !provider.models.is_empty()).expect("a provider");
    let connection = catalog.connections.iter().find(|one| one.label == "Fixture").expect("the fixture is offered");
    let access = AppBotAccessUpdate {
        access_mode: "custom".to_owned(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: None,
        web_search_enabled: None,
        provider_id: None,
        model_id: None,
        vision_model: None,
        custom: Some(BotCustomSelection {
            provider_id: provider.id.clone(),
            model_id: provider.models[0].id.clone(),
            file_scope_ids: Vec::new(),
            shell_enabled: false,
            connection_ids: vec![connection.id.clone()],
            skill_ids: Vec::new(),
            other_capability_ids: Vec::new(),
        }),
    };
    let bot = CreateBotApplicationInput {
        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: Some("bot-fixture".to_owned()),
        bot: BotCreateInput::new("Fixture Bot", "Reads the fixture").description("Reads the fixture"),
        access: Some(access),
        grant_full_web_search: false,
        preset_id: None,
        source: None,
    };
    runtime.app_service.create_bot(bot).expect("create the Bot");
    let chat = canonical_chat_id(&runtime.app_service, "bot-fixture").expect("its chat");
    let admission = runtime.authority.admit(DESKTOP_AUDIENCE_ID, "bot-fixture", &chat).expect("the Bot may run");
    let named = admission.authority.connections.iter().find(|one| one.source_id == FIXTURE).expect("its connection");
    let fingerprint = named.connection_fingerprint.clone();
    admission.release();
    fingerprint
}

#[test]
fn a_watch_reads_through_the_connection_a_bots_access_names() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    crate::mcp_turn::add_fixture_server(&app, &[]);
    crate::mcp_turn::connect_as_a_save_does(&mut app, FIXTURE);
    let named = granted(&app);

    let open = OpenConnectors::of(app.state());
    let server = (open.configured_servers)().into_iter().find(|server| server.id == FIXTURE).expect("the fixture");
    let read = (open.with_client)(
        server,
        Default::default(),
        false,
        Box::new(|client| {
            let fingerprint = client.connection_fingerprint();
            Box::pin(async move { Ok(Box::new(fingerprint) as _) })
        }),
    );
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("rt");
    let seen = rt.block_on(read).expect("the open connector answers").downcast::<Option<String>>().expect("text");
    assert_eq!(*seen, Some(named));
}
