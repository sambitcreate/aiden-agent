//! port-of: main/handlers/bots-platform-contract.test.ts
//!
//! Verifies on the mounted desktop `App` (`App::new` + `App::start`) that on an unsupported host
//! platform (`Platform::Other` / `!capabilities.bots`), ordinary chat paths (onboarding, sending
//! messages, opening chats, switching workspaces, opening Settings) never activate Bot services,
//! and all Bot IPC channels and service entrypoints refuse with
//! `"Bot chats are not available on this platform."`.

use aiden_bot_handlers::bot_lazy_groups::BotStartupOutcome;
use aiden_bot_handlers::ipc::RendererDocumentOwner;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::json;
use aiden_shell::host::SidebarHost as _;

const UNSUPPORTED_BOT_ERROR: &str = "Bot chats are not available on this platform.";

/// ts: ordinary chat paths cannot activate Bot services on unsupported hosts
#[test]
fn ordinary_chat_paths_cannot_activate_bot_services_on_unsupported_hosts() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::Other)
            .with_workspace("Workspace Alpha")
            .with_workspace("Workspace Beta"),
    );

    // Host capabilities report Bots and Bot computers as unavailable.
    assert!(!app.state().services.bots.capabilities.bots, "Bots must be disabled on unsupported platforms");
    assert!(
        !app.state().services.bots.capabilities.bot_computers,
        "Bot computers must be disabled on unsupported platforms"
    );
    assert!(
        app.state().services.bots.handlers.computer_handlers.is_none(),
        "Bot computer handlers must not be mounted on unsupported platforms"
    );

    // Run real ordinary chat paths: onboarding, sending a message, starting a second chat,
    // switching chats, and visiting Settings.
    app.finish_lm_studio_onboarding();
    assert!(app.button("Bots").is_none(), "Bots nav must stay hidden on unsupported platforms");

    app.send("Hello from Workspace Alpha");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let first_chat_id = app.state().open_chat_id().expect("first chat id").to_owned();

    // Start a second ordinary chat and send a turn.
    app.click_button("New Agent");
    app.wait_until("new chat ready", |a| a.state().open_chat_id().is_none());
    app.send("Second ordinary turn");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let second_chat_id = app.state().open_chat_id().expect("second chat id").to_owned();
    assert_ne!(first_chat_id, second_chat_id);

    // Re-open the first chat through the app.
    app.h.update(|s, tx| s.open_chat(&first_chat_id, tx));
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some(first_chat_id.as_str()));

    // Open Settings and return to the app.
    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Back to app");
    app.wait_until("back in chat", |a| a.role("navigation", "Settings").is_none());

    // Bot service entrypoints remain inert / refuse activation on unsupported hosts.
    assert_eq!(app.state().services.bots.list_bots().expect("list_bots"), Vec::new());
    assert_eq!(app.state().services.bots.get_bot("bot-1").expect("get_bot"), None);
    assert_eq!(app.state().services.bots.create_first_bot().unwrap_err(), UNSUPPORTED_BOT_ERROR);
    assert_eq!(app.state().services.bots.delete_bot("bot-1").unwrap_err(), UNSUPPORTED_BOT_ERROR);

    // Startup reconciliation reports Unsupported and every Bot IPC channel refuses with the exact
    // platform error.
    let bots = app.state().services.bots.clone();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let (outcome, reconcile) = rt.block_on(bots.handlers.start_and_reconcile(&bots.runtime));
    assert_eq!(outcome, BotStartupOutcome::Unsupported);
    assert!(reconcile.is_ok());

    for channel in [
        "bots:getCanonicalPhoto",
        "bots:listApprovals",
        "bots:listRules",
        "bots:listPlans",
        "bots:listQuestions",
        "bots:listHandoffs",
        "bots:listFiles",
        "bots:listBubbles",
    ] {
        let Err(err) = rt.block_on(bots.handlers.invoke(channel, RendererDocumentOwner::always_live(), json!({})))
        else {
            panic!("{channel} must fail on unsupported platform");
        };
        assert_eq!(err, UNSUPPORTED_BOT_ERROR, "unexpected error for {channel}: {err}");
    }
}
