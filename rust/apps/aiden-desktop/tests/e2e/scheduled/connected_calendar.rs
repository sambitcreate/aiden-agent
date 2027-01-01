//! rust-only e2e: a task that runs when a Google Calendar has a new event ahead
//! (`main/services/scheduled-task-connector-main.ts`), set up in the editor. Only Composio itself is
//! stood in for: no address outside this test is asked for anything.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_composio::service_tool::COMPOSIO_SERVICE_SERVER_ID;
use aiden_desktop::bots::routine_events::OpenConnectors;
use aiden_desktop::schedule_runtime::stand_in_for_composio;
use aiden_mcp::server::{McpServer, McpTransport};

use super::*;
use crate::bot_connector_watches::MockCalendarClient;

const TO_NEXT_CHECK: u64 = 15 * 60_000 + 1_000;

/// What the stand-in for Composio does, and how often it was reached.
#[derive(Default)]
struct Composio {
    /// Events beyond the one the calendar starts with.
    added: AtomicUsize,
    signed_out: AtomicBool,
    reached: AtomicUsize,
}

fn stand_in(app: &AppHarness, server: &McpServer) -> Arc<Composio> {
    let composio = Arc::new(Composio::default());
    let (configured, behind) = (server.clone(), Arc::clone(&composio));
    // The events stand still while the app's clock moves on: they start 45 minutes from now.
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(aiden_core::FakeClock::new(app.state().now() + 30 * MINUTE));
    let open = OpenConnectors {
        configured_servers: Arc::new(move || vec![configured.clone()]),
        existing_connector: {
            let composio = Arc::clone(&composio);
            Arc::new(move |_| !composio.signed_out.load(Ordering::SeqCst))
        },
        with_client: Arc::new(move |_, _, _, action| {
            behind.reached.fetch_add(1, Ordering::SeqCst);
            action(Arc::new(MockCalendarClient {
                fingerprint: "b".repeat(64),
                clock: Arc::clone(&clock),
                added: behind.added.load(Ordering::SeqCst),
            }))
        }),
    };
    stand_in_for_composio(app.state(), open);
    composio
}

/// What Aiden keeps of the task's checks.
fn watch(app: &AppHarness, id: &str) -> Option<Value> {
    let book = std::fs::read_to_string(app.paths().user_data.join("scheduled-task-triggers.json")).ok()?;
    let mut book: Value = serde_json::from_str(&book).ok()?;
    Some(book["tasks"][id]["watch"].take())
}

/// What the task remembers of its calendar.
fn remembered(app: &AppHarness, id: &str) -> Option<Value> {
    watch(app, id).map(|mut watch| watch["connectorBaseline"].take()).filter(Value::is_object)
}

fn events(baseline: &Value) -> usize {
    baseline["items"].as_array().map_or(0, Vec::len)
}

/// Main says why a Mail connector gave no source, in its own words (connector-discovery.ts,
/// `BotConnectorWatchError`); only what the connector itself sent stays hidden.
#[cfg(target_os = "macos")]
#[test]
fn find_sources_says_why_mail_gave_none() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let server = McpServer {
        id: "imcp".to_owned(),
        name: "iMCP".to_owned(),
        preset_id: Some("imcp".to_owned()),
        transport: McpTransport::Stdio,
        command: Some("/nonexistent/imcp-server".to_owned()),
        enabled: true,
        ..Default::default()
    };
    crate::mcp_turn::save_servers(&app, std::slice::from_ref(&server));
    open_scheduled(&mut app);
    new_task(&mut app, "Receipts", "File what came in.");
    choose(&mut app, "When the task runs", "When a connected app has news");
    app.click_button("Find sources");
    app.wait_until("the reason", |a| a.has_text_containing("The Mail connector isn't connected now."));
}

#[test]
fn a_task_watches_a_google_calendar_from_find_sources_to_the_run_a_new_event_starts() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let server = McpServer {
        id: COMPOSIO_SERVICE_SERVER_ID.to_owned(),
        name: "Composio".to_owned(),
        preset_id: Some("composio".to_owned()),
        transport: McpTransport::Http,
        url: Some("http://127.0.0.1:1/composio".to_owned()),
        enabled: true,
        ..Default::default()
    };
    crate::mcp_turn::save_servers(&app, std::slice::from_ref(&server));

    open_scheduled(&mut app);
    new_task(&mut app, "Meeting prep", "Prepare me for what was added.");
    choose(&mut app, "When the task runs", "When a connected app has news");
    choose(&mut app, "What the task watches", "Upcoming calendar events");
    // The app's own reader trusts only the connector its preset made.
    app.click_button("Find sources");
    app.wait_until("why there are none", |a| a.has_text("Restore the trusted Composio preset."));

    let composio = stand_in(&app, &server);
    app.click_button("Find sources");
    app.wait_until("the calendars", |a| a.role("combobox", "Connected source").is_some());
    assert!(!app.has_text_containing("aren't available on this computer"));
    app.click_role("combobox", "Connected source");
    let calendar = app
        .all("option")
        .into_iter()
        .find_map(|node| node.name().filter(|name| name.contains("Team events")).map(str::to_owned))
        .expect("the calendar is offered");
    app.click_role("option", &calendar);
    scheduled_snap(&mut app, "scheduled-editor-calendar-source");
    save(&mut app, "Create task");
    let id = stored(&app, "Meeting prep").expect("the saved task")["id"].as_str().expect("its id").to_owned();

    // The first check only remembers what is already ahead.
    app.wait_until("the first check", |a| remembered(a, &id).is_some());
    let first = remembered(&app, &id).expect("its history");
    assert_eq!((events(&first), &first["version"]), (1, &json!(1)), "{first}");
    assert!(recorded_runs(&app, &id).is_empty(), "nothing is new yet");

    composio.added.store(1, Ordering::SeqCst);
    app.clock.advance(TO_NEXT_CHECK);
    app.wait_until("the run the new event starts", |a| {
        recorded_runs(a, &id).iter().any(|run| run_field(run, "result") == Some("success"))
    });
    let told = |app: &AppHarness, words: &str| {
        app.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(words))
    };
    assert!(told(&app, "entered: Added 1") && !told(&app, "Team planning"), "only what is new is told");
    assert_eq!(remembered(&app, &id).as_ref().map(events), Some(2));

    // A connection that is no longer open is never reopened by a check.
    composio.signed_out.store(true, Ordering::SeqCst);
    let reached = composio.reached.load(Ordering::SeqCst);
    app.clock.advance(TO_NEXT_CHECK);
    let failed = json!("Connect Composio in the foreground first. Calendar watches never reconnect it.");
    app.wait_until("the failed check", |a| watch(a, &id).is_some_and(|watch| watch["lastError"] == failed));
    assert_eq!(composio.reached.load(Ordering::SeqCst), reached);
    assert_eq!(recorded_runs(&app, &id).len(), 1);
}
