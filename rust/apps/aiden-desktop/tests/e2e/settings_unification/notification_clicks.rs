//! A click on a banner brings Aiden's window forward and opens what the banner is about
//! (`requestAppPath`, `main/services/app-navigation.ts` at 949c8031c2). rust-only: main has unit
//! tests of each sender alone. The senders here are the running app's, over a banner service that
//! records; the clicks come on a thread of the system's, as the real ones do.

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffSource};
use aiden_bots::BotCreateInput;
use aiden_bots::delivery::{BotDeliveryClass, BotDeliveryInput, BotDeliveryOutcome};
use aiden_desktop::environment_ui::{EnvironmentTab, presented_environment_tab};
use aiden_desktop::notifications::{BannerClick, BannerPlace};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ToolScenario};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_feature_settings::remote_access::RemotePairingTransport;
use aiden_goals::GoalNotification;
use aiden_remote_host::pairing_requests::{PairingRequestNotificationContent, PairingRequestNotifierSystem};
use aiden_shell_core::route::Route;
use aiden_subagents::wire::SubagentRunSnapshotV2;

use crate::bots_starter::create_app_bot;
use crate::goal_loop_wiring::REVIEW_PROMPT;
use crate::remote_access_lifecycle::open_connection_request;
use crate::scheduled_storage_mcp::save_scheduled_task;

const ADA: &str = "bot-ada";
const BEN: &str = "bot-ben";

/// The system's banner service, without a screen.
#[derive(Default)]
struct Screen(Mutex<Vec<(PairingRequestNotificationContent, BannerClick)>>);

impl PairingRequestNotifierSystem for Screen {
    fn is_supported(&self) -> bool {
        true
    }

    fn notify(&self, content: &PairingRequestNotificationContent, click: BannerClick) -> Result<(), ()> {
        self.0.lock().expect("the screen").push((content.clone(), click));
        Ok(())
    }
}

fn launched_with(options: Options) -> (AppHarness, Arc<Screen>) {
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let screen = Arc::new(Screen::default());
    app.state().services.banners.set_backend(Arc::clone(&screen) as Arc<dyn PairingRequestNotifierSystem>);
    (app, screen)
}

fn launched() -> (AppHarness, Arc<Screen>) {
    launched_with(Options::default())
}

fn launched_with_bots() -> (AppHarness, Arc<Screen>) {
    let (mut app, screen) = launched();
    app.wait_until("the Bots are ready", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("the access notice");
    create_app_bot(&app, ADA, BotCreateInput::new("Ada", "You are Ada."));
    create_app_bot(&app, BEN, BotCreateInput::new("Ben", "You are Ben."));
    (app, screen)
}

/// Waits for the one banner on `screen`, closes Aiden's window on `left`, clicks the banner, and
/// waits until the window is back.
fn click_with_the_window_closed(app: &mut AppHarness, screen: &Screen, title: &str, left: Route) {
    app.wait_until("the banner", |_| !screen.0.lock().expect("the screen").is_empty());
    let (content, click) = screen.0.lock().expect("the screen").remove(0);
    assert_eq!(content.title, title);
    app.h.update(|s, _| {
        s.navigate(left);
        s.shell_cores.window.destroyed = true;
    });
    app.pump();
    std::thread::spawn(move || click()).join().expect("the click");
    app.wait_until("Aiden's window is back", |a| !a.state().shell_cores.window.destroyed);
    app.pump();
}

fn shows_bot(app: &AppHarness, bot_id: &str) -> bool {
    app.state().route().path().starts_with(&format!("/bots/{bot_id}"))
        && app.state().bots_ui.active_bot_id.as_deref() == Some(bot_id)
}

#[test]
fn a_finished_tasks_banner_opens_the_chat_of_its_run() {
    let (mut app, screen) = launched();
    let prompt = "Read the account for the payroll sync.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: Vec::new(),
            final_text: "Synced 14 rows.".to_owned(),
        })
        .expect("script the task's reply");
    let (id, _) = save_scheduled_task(&mut app, "Payroll sync", prompt);
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    click_with_the_window_closed(&mut app, &screen, "Payroll sync", Route::Home);
    app.wait_until("the run's chat", |a| a.has_text_containing("Synced 14 rows."));
    assert!(app.state().open_chat_id().is_some());
}

#[test]
fn a_settled_goals_banner_opens_its_chat() {
    let (mut app, screen) = launched();
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, r#"{"verdict": "done", "reason": "The notes exist."}"#, None)
        .expect("script the reviewer");
    app.send("/goal Write the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    app.provider.hold_completions();
    app.h.update(|s, _| s.navigate(Route::Home));
    app.pump();
    app.provider.release_completions();
    click_with_the_window_closed(&mut app, &screen, "Goal done", Route::Home);
    app.wait_until("the goal's chat", |a| a.state().open_chat_id() == Some(chat_id.as_str()));
}

#[test]
fn a_bots_banners_open_its_chat() {
    let (mut app, screen) = launched_with_bots();
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    runtime.services.set_window_focused(false);
    let ben = Route::NotFound { pathname: format!("/bots/{BEN}") };

    let sent = runtime.services.delivery_funnel.deliver(&BotDeliveryInput {
        bot_id: ADA.to_owned(),
        class: BotDeliveryClass::Digest,
        required_capability: None,
        dedupe_key: "digest".to_owned(),
        title: "Ada".to_owned(),
        body: "Drafted the summary.".to_owned(),
        status: "succeeded".to_owned(),
        routine_task: None,
        request_id: None,
        chat_id: None,
        quiet: None,
        publication: None,
    });
    assert_eq!(sent.expect("delivered"), BotDeliveryOutcome::Sent);
    click_with_the_window_closed(&mut app, &screen, "Ada", ben.clone());
    app.wait_until("the message's Bot", |a| shows_bot(a, ADA));

    runtime.services.set_window_focused(false);
    let handoffs = Arc::clone(&runtime.handoffs);
    let background = app.state().services.background.as_ref().expect("a background runtime").runtime.handle().clone();
    let waiting = background.spawn(async move {
        handoffs
            .request(BotHandoffRequest {
                bot_id: ADA.to_owned(),
                wait_id: "wait-code".to_owned(),
                tool_call_id: "call-code".to_owned(),
                kind: BotHandoffKind::Action,
                action: "approve the order".to_owned(),
                why: None,
                open: None,
                origin: None,
                target: None,
                source: BotHandoffSource::Tool,
                rule: None,
                browser_target: None,
                signal: None,
            })
            .await
    });
    click_with_the_window_closed(&mut app, &screen, "Ada", ben.clone());
    app.wait_until("the hand-off's Bot", |a| shows_bot(a, ADA));
    waiting.abort();

    // A Bot's reply that stopped waiting for a usage limit.
    let notice = GoalNotification { title: "Usage limit".to_owned(), body: "Ada stopped waiting.".to_owned() };
    app.state().goals.engine.show_notice(BannerPlace::Bot(ADA.to_owned()), notice);
    click_with_the_window_closed(&mut app, &screen, "Usage limit", ben);
    app.wait_until("the waiting Bot", |a| shows_bot(a, ADA));
}

#[test]
fn a_helpers_banner_opens_the_helper_in_its_chat() {
    let (mut app, screen) = launched();
    app.send("Say hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let helper: SubagentRunSnapshotV2 = serde_json::from_value(serde_json::json!({
        "version": 2, "runId": "run-bg-1", "groupId": "group-1", "generationId": "gen-1",
        "chatId": chat_id, "workspaceId": "ws-1", "childId": "child-1", "depth": 1,
        "execution": "background", "context": "fresh", "authorityRevision": 1,
        "role": "scout", "label": "Audit logs", "taskPreview": "Check the logs",
        "state": "needs_attention", "revision": 3, "startedAt": 1_000, "updatedAt": 2_000,
        "modelId": "model-1", "turns": 1, "tools": 0, "tokens": 0, "warnings": []
    }))
    .expect("a helper");
    let notifier = Arc::clone(&app.state().services.subagents.notifications);
    notifier.set_window_focused(false);
    assert!(notifier.notify(&helper));
    click_with_the_window_closed(&mut app, &screen, "Audit logs", Route::Home);
    app.wait_until("the helper's chat", |a| a.state().open_chat_id() == Some(chat_id.as_str()));
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(presented_environment_tab(app.state()), EnvironmentTab::Subagents);
}

#[test]
fn a_connection_requests_banner_brings_the_window_back_with_its_card() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, screen) =
        launched_with(Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"));
    let lan_port = {
        let services = &app.state().services;
        let runtime = &services.background.as_ref().expect("a background runtime").runtime;
        let _ = services.remote.set_enabled(runtime, true).expect("Remote Access on");
        services.remote.set_accept_pairing_requests(true).expect("requests are accepted");
        let _ = services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("Add device is open");
        services.remote.snapshot(Some(runtime)).status.lan_port
    };
    open_connection_request(lan_port, "First Mac");
    click_with_the_window_closed(&mut app, &screen, "Connection request", Route::Home);
    app.wait_until("the request's card", |a| a.has_text_containing("First Mac wants to control this"));
}
