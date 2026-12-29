//! What a Bot's chat says when a connector the Bot may use is slow, away, turned off or signed out.
//! Main: `strict` in mcp-tool-discovery-core.ts:155, `registry.refresh()` in bot-extension.ts, and the
//! 10 s limit of bot-mcp-inventory.ts.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use aiden_bots::scheduled_routines::{
    BotRoutineCreateInput, BotRoutineDeleteInput, BotRoutineRunNowInput, BotRoutineSchedule,
};
use aiden_desktop::bots::routine_events::{DesktopBotEventRoutinesHost, host_for_profile};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::json;
use aiden_mcp::server::{McpServer, McpTransport};

use super::outside_content::{ask, call, create_bot, launch, open};
use crate::bot_access_requests::create_custom_bot_with;
use crate::mcp_oauth_sign_in::fake_oauth_server::{FakeOAuthServer, FakeOAuthServerOptions};
use crate::mcp_oauth_sign_in::{HeldRefresh, saved_refresh_token, sign_in};
use crate::mcp_turn::{ShellConnector, connect_as_a_save_does, save_servers};

const BOT: &str = "bot-linked";
const LEFT_OUT: &str = "Fixture was left out of this reply: ";
const UNAVAILABLE: &str = "MCP server \"Fixture\" is unavailable: ";
/// Starts at once when it is ready, and needs 12 seconds otherwise: more than the 10 a start gets.
const SLOW_START: &str = r#"[ -e "$ready" ] || sleep 12"#;

fn echo(app: &mut AppHarness, prompt: &str) {
    let answers = ask(app, prompt, vec![call("fixture__echo", json!({ "text": "with the connector" }))]);
    assert!(answers[0].1.contains("with the connector"), "{answers:?}");
}

/// The tools each request that carries `prompt` offered.
pub(super) fn offered(app: &AppHarness, prompt: &str) -> Vec<String> {
    let requests = app.provider.requests();
    let bodies = requests.iter().map(|request| aiden_json::to_string(&request.body));
    bodies
        .filter(|body| body.contains(prompt))
        .filter_map(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
        .flat_map(|body| body["tools"].as_array().cloned().unwrap_or_default())
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
        .collect()
}

fn send(app: &mut AppHarness, prompt: &str) {
    app.fill("bcp-composer", prompt);
    app.press("Enter");
}

/// A start that takes too long is given up after 10 seconds, so its reason takes longer than most waits.
fn wait_for_start(app: &mut AppHarness, what: &str, shown: &str) {
    let arrived = app.try_wait_until(30_000, &|a| a.has_text_containing(shown));
    let pane = &app.state().bots_ui.chat_pane;
    assert!(arrived, "{what}: {:?} {:?} {}", pane.pending_sends, pane.error, app.h.tree());
}

pub(super) fn never_ask(app: &AppHarness) {
    let mut patch = aiden_json::Object::new();
    patch.insert("approvalMode", "never".into());
    app.state().services.stores.patch_settings(patch).expect("the approval mode");
}

/// rust-only: a Bot whose connector went away doesn't answer without its tools: the turn fails with
/// the connector's name, and Retry works as soon as it is back
#[test]
fn a_connector_that_went_away_fails_the_turn_with_its_name() {
    let mut app = launch(Options::default().empty());
    never_ask(&app);
    let connector = ShellConnector::add_that_needs_to_be_ready(&app);
    connector.set_ready(true);
    connect_as_a_save_does(&mut app, &connector.server.id);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    echo(&mut app, "Echo the first line.");

    connector.set_ready(false);
    app.state().services.mcp.disconnect(&connector.server.id);
    let prompt = "Echo the second line.";
    send(&mut app, prompt);
    app.wait_until("the failed turn", |a| a.has_text_containing(UNAVAILABLE) && a.button("Retry").is_some());
    assert!(offered(&app, prompt).is_empty(), "the model was not asked");
    super::snap(&mut app, "bot-connector-failed-turn");

    connector.set_ready(true);
    let scenario = aiden_e2e::ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![call("fixture__echo", json!({ "text": "again" }))],
        final_text: "Echoed at last.".to_owned(),
    };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.click_button("Retry");
    app.wait_until("the reply", |a| a.has_text_containing("Echoed at last."));
    assert_eq!(scenario.state().error, None);
}

/// rust-only: a Bot with full access answers without a connector that needs 12 seconds to start, says so
/// in the turn, and has its tools for the next message. Main drops it without a word
/// (bot-mcp-inventory.ts, `deadlineMs`)
#[test]
fn a_bot_with_full_access_says_which_slow_connector_it_answered_without() {
    let app = launch(Options::default().empty());
    never_ask(&app);
    let connector = ShellConnector::add(&app, SLOW_START);
    create_bot(&app, BOT);
    let mut app = app.relaunch();
    open(&mut app, BOT);
    let prompt = "Which lines are there?";
    send(&mut app, prompt);
    wait_for_start(&mut app, "the reply", E2E_ASSISTANT_RESPONSE);
    assert!(app.has_text_containing(LEFT_OUT), "{}", app.h.tree());
    assert!(!offered(&app, prompt).iter().any(|tool| tool == "fixture__echo"));
    super::snap(&mut app, "bot-connector-left-out");

    connector.set_ready(true);
    app.wait_until("the connector to connect", |a| a.state().services.mcp.has_existing_connector("mcp-fixture"));
    echo(&mut app, "Echo the next line.");
    assert_eq!(app.h.tree().to_string().matches(LEFT_OUT).count(), 1, "only the first reply went without it");
}

/// rust-only: a Bot with chosen access never works without a connector it was given: a message sent while
/// it needs 12 seconds to start is refused with its name and stays in the composer
#[test]
fn a_bot_with_chosen_access_names_the_connector_it_waits_for() {
    let mut app = launch(Options::default().empty());
    never_ask(&app);
    let connector = ShellConnector::add(&app, SLOW_START);
    connector.set_ready(true);
    connect_as_a_save_does(&mut app, &connector.server.id);
    let bot = create_custom_bot_with(&mut app, BOT, &["Fixture"]);
    connector.set_ready(false);
    let mut app = app.relaunch();
    app.h.update(|s, _| s.open_bot_route(&bot));
    app.wait_until("the Bot's chat opens", |a| a.state().bots_ui.chat_pane.bot_found);
    let prompt = "Echo the first line.";
    send(&mut app, prompt);
    wait_for_start(&mut app, "the reason", UNAVAILABLE);
    assert!(offered(&app, prompt).is_empty(), "the model was not asked");
    app.wait_until("the words come back", |a| a.has_text_containing(prompt));

    connector.set_ready(true);
    // A start that is still going on is shared, so the first try may still end with it.
    let answered = (0..3).any(|_| {
        send(&mut app, prompt);
        app.try_wait_until(12_000, &|a| {
            a.has_text_containing(E2E_ASSISTANT_RESPONSE)
                || (a.state().bots_ui.chat_pane.pending_sends.is_empty() && a.state().bots_ui.chat_pane.error.is_some())
        });
        app.has_text_containing(E2E_ASSISTANT_RESPONSE)
    });
    assert!(answered, "{:?} {}", app.state().bots_ui.chat_pane.error, app.h.tree());
    assert!(offered(&app, prompt).iter().any(|tool| tool == "fixture__echo"));
}

/// rust-only: a reply that Aiden's end cut off is resumed only with the connector its Bot was given. While
/// that one is away, Resume says so and stays; what the Bot may do has not changed, so there is nothing to
/// review in its settings. Main refuses it the same way (`registry.refresh()` in `resume`,
/// bot-session-service.ts:1733)
#[test]
fn resuming_a_cut_off_reply_names_the_connector_that_is_away() {
    let mut app = launch(Options::default().empty());
    never_ask(&app);
    let connector = ShellConnector::add_that_needs_to_be_ready(&app);
    connector.set_ready(true);
    connect_as_a_save_does(&mut app, &connector.server.id);
    let bot = create_custom_bot_with(&mut app, BOT, &["Fixture"]);
    app.h.update(|s, _| s.open_bot_route(&bot));
    app.wait_until("the Bot's chat opens", |a| a.state().bots_ui.chat_pane.bot_found);
    let prompt = "Write the long report.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("scripted reply");
    send(&mut app, prompt);
    reply.push("The first section");
    app.wait_until("the reply to begin", |a| a.has_text_containing("The first section"));

    connector.set_ready(false);
    let mut app = app.relaunch_after_crash(|_| {});
    let asked = offered(&app, prompt).len();
    app.h.update(|s, _| s.open_bot_route(&bot));
    app.wait_until("the cut-off reply", |a| a.button("Resume").is_some());
    app.click_button("Resume");
    app.wait_until("Aiden asks about the charge", |a| a.h.by_key("bcp-cost-confirm").is_some());
    app.click_key("bcp-cost-confirm");
    wait_for_start(&mut app, "the reason", UNAVAILABLE);
    app.wait_until("Resume to stay", |a| a.button("Resume").is_some());
    assert!(app.button("Open Settings").is_none(), "{}", app.h.tree());
    assert_eq!(offered(&app, prompt).len(), asked, "the model was not asked");
    super::snap(&mut app, "bot-connector-resume");

    connector.set_ready(true);
    // The refused Resume was not used up: the same one goes through now.
    app.click_button("Resume");
    app.wait_until("the reply", |a| a.has_text_containing(E2E_ASSISTANT_RESPONSE));
    assert!(offered(&app, prompt)[asked..].iter().any(|tool| tool == "fixture__echo"));
}

/// rust-only: a connector whose tools the person switched off, every one, has answered: the reply says
/// nothing of it, and it is not started again
#[test]
fn a_connector_with_every_tool_switched_off_is_not_missed() {
    let mut app = launch(Options::default().empty());
    let connector = ShellConnector::add(&app, "true");
    save_servers(&app, &[McpServer { hidden_tools: vec!["echo".to_owned()], ..connector.server.clone() }]);
    connect_as_a_save_does(&mut app, &connector.server.id);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let starts = connector.starts();
    for prompt in ["What is new?", "And now?"] {
        ask(&mut app, prompt, Vec::new());
        assert!(!offered(&app, prompt).iter().any(|tool| tool == "fixture__echo"));
    }
    assert!(!app.has_text_containing(LEFT_OUT), "{}", app.h.tree());
    assert_eq!(connector.starts(), starts);
}

/// rust-only: a connector that sends a list Aiden can't use has answered in time, so the reply gives that
/// reason, and it is not started again
#[test]
fn a_connector_with_an_unusable_list_of_tools_is_left_out_for_that() {
    let mut app = launch(Options::default().empty());
    let tools = r#"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"f","version":"1"}}' ;;
    *'"tools/list"'*) result='{"tools":[{"name":"bad name!","inputSchema":{"type":"object"}}]}' ;;
    *) result='{}' ;;
  esac
  if [ -n "$id" ]; then printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"; fi
done
exit"#;
    let connector = ShellConnector::add(&app, tools);
    connect_as_a_save_does(&mut app, &connector.server.id);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let starts = connector.starts();
    ask(&mut app, "What is new?", Vec::new());
    let reason = format!("{LEFT_OUT}{}", aiden_bots::mcp_inventory::UNUSABLE_TOOL_LIST);
    assert!(app.has_text_containing(&reason), "{}", app.h.tree());
    ask(&mut app, "And now?", Vec::new());
    assert_eq!(connector.starts(), starts);
}

/// rust-only: a connector the person turned off is not started for the Bot that was given it; the message
/// is refused as main refuses it (`BotCapabilityBindingDriftError`, bot-capability-bindings.ts:141)
#[test]
fn a_connector_that_was_turned_off_is_not_started_for_a_bot() {
    let mut app = launch(Options::default().empty());
    let connector = ShellConnector::add_that_needs_to_be_ready(&app);
    connector.set_ready(true);
    connect_as_a_save_does(&mut app, &connector.server.id);
    let bot = create_custom_bot_with(&mut app, BOT, &["Fixture"]);
    save_servers(&app, &[McpServer { enabled: false, ..connector.server.clone() }]);
    app.state().services.mcp.disconnect(&connector.server.id);
    let starts = connector.starts();
    app.h.update(|s, _| s.open_bot_route(&bot));
    app.wait_until("the Bot's chat opens", |a| a.state().bots_ui.chat_pane.bot_found);
    send(&mut app, "Echo the first line.");
    wait_for_start(&mut app, "the reason", "Some selected Bot access changed or is unavailable.");
    assert_eq!(connector.starts(), starts, "it stays off");
}

/// rust-only: the reply says that a connector needs a new sign-in, in the words Settings uses
#[test]
fn a_reply_without_a_signed_out_connector_says_so() {
    let mut app = launch(Options::default().empty());
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the connector");
    let url = format!("http://{}/mcp", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            drop(stream.read(&mut [0; 4096]));
            drop(write!(stream, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
        }
    });
    let server = McpServer {
        id: "mcp-fixture".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Http,
        url: Some(url),
        enabled: true,
        ..McpServer::default()
    };
    save_servers(&app, &[server]);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    ask(&mut app, "What is new?", Vec::new());
    let said = app.h.tree().to_string();
    let (_, reason) = said.split_once(LEFT_OUT).unwrap_or_else(|| panic!("no word of it: {said}"));
    assert!(reason.starts_with("MCP server requires authorization."), "{}", &reason[..reason.len().min(300)]);
}

/// Presses Stop once the connector was started, and waits for its process to go.
fn stop_while_it_waits(app: &mut AppHarness, connector: &ShellConnector, starts: usize) {
    app.wait_until("the connector to be started", |_| connector.starts() > starts);
    app.wait_until("Stop", |a| a.button("Stop generating").is_some());
    app.click_button("Stop generating");
    app.wait_until("the wait to end", |a| a.button("Stop generating").is_none());
    connector.wait_for_the_start_to_end(app);
}

/// rust-only: Stop ends a Bot's wait for a connector that never answers at once, and the start of the
/// connector with it; the words come back. Main passes no signal there (bot-tool-sources-main.ts:460)
#[test]
fn stop_ends_the_wait_for_a_silent_connector() {
    let mut app = launch(Options::default().empty());
    never_ask(&app);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    // Nobody but the Bot asks it: Aiden's own first look at it would go on after the Stop.
    let connector = ShellConnector::add_silent(&app);
    let prompt = "Echo the first line.";
    send(&mut app, prompt);
    stop_while_it_waits(&mut app, &connector, 0);
    assert!(offered(&app, prompt).is_empty(), "the model was not asked");
    let pane = &app.state().bots_ui.chat_pane;
    assert_eq!((pane.draft.as_str(), pane.error.as_deref()), (prompt, None), "the words are back, and nothing failed");

    connector.set_ready(true);
    echo(&mut app, "Echo the second line.");
}

/// rust-only: Stop while the connector's sign-in is renewed ends the wait, not the renewal: the
/// authorization server took the old refresh token already. Main drops the new one
/// (mcp-oauth-provider-core.ts:282)
#[test]
fn stop_keeps_the_sign_in_that_is_renewed_meanwhile() {
    let fake = FakeOAuthServer::start(FakeOAuthServerOptions::default());
    let mut app = launch(Options::default().empty());
    never_ask(&app);
    create_bot(&app, BOT);
    let server = sign_in(&mut app, &fake);
    open(&mut app, BOT);
    let held = HeldRefresh::next(&fake);
    app.state().services.mcp.disconnect(&server.id);
    send(&mut app, "What is new?");
    let new_token = held.new_token();
    app.wait_until("Stop", |a| a.button("Stop generating").is_some());
    app.click_button("Stop generating");
    app.wait_until("the wait to end", |a| a.button("Stop generating").is_none());
    assert_ne!(saved_refresh_token(&app), new_token, "the answer is held");
    held.answer.send(()).expect("the answer");
    app.wait_until("the new sign-in", |a| saved_refresh_token(a) == new_token);
}

/// rust-only: Stop ends the wait for a silent connector of a Bot with chosen access too
#[test]
fn stop_ends_the_wait_for_a_silent_connector_that_was_chosen() {
    let mut app = launch(Options::default().empty());
    never_ask(&app);
    let connector = ShellConnector::add_silent(&app);
    connector.set_ready(true);
    connect_as_a_save_does(&mut app, &connector.server.id);
    let bot = create_custom_bot_with(&mut app, BOT, &["Fixture"]);
    connector.set_ready(false);
    app.state().services.mcp.disconnect(&connector.server.id);
    app.h.update(|s, _| s.open_bot_route(&bot));
    app.wait_until("the Bot's chat opens", |a| a.state().bots_ui.chat_pane.bot_found);
    let starts = connector.starts();
    send(&mut app, "Echo the first line.");
    stop_while_it_waits(&mut app, &connector, starts);
    let pane = &app.state().bots_ui.chat_pane;
    assert_eq!((pane.draft.as_str(), pane.error.as_deref()), ("Echo the first line.", None));
}

/// rust-only: the same while the reply is already under way
#[test]
fn stop_ends_a_reply_that_waits_for_a_silent_connector() {
    let mut app = launch(Options::default().empty());
    never_ask(&app);
    let connector = ShellConnector::add_silent(&app);
    connector.set_ready(true);
    connect_as_a_save_does(&mut app, &connector.server.id);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    echo(&mut app, "Echo the first line.");
    connector.set_ready(false);
    app.state().services.mcp.disconnect(&connector.server.id);
    let (prompt, starts) = ("Echo the second line.", connector.starts());
    send(&mut app, prompt);
    app.wait_until("the reply to begin", |a| a.state().bots_ui.chat_pane.is_running());
    stop_while_it_waits(&mut app, &connector, starts);
    assert!(!app.state().bots_ui.chat_pane.is_running());
    assert!(!app.has_text_containing("couldn’t finish a reply"), "{}", app.h.tree());
    assert!(offered(&app, prompt).is_empty(), "the model was not asked");
    connector.set_ready(true);
    echo(&mut app, "Echo the third line.");
}

/// Creates a daily routine of `bot` and runs it now. Returns its id.
fn run_routine(host: &DesktopBotEventRoutinesHost, bot: &str, prompt: &str) -> String {
    let routine = host
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: bot.to_owned(),
            name: "Digest".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: prompt.to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create the routine");
    let run =
        BotRoutineRunNowInput { bot_id: bot.to_owned(), routine_id: routine.id.clone(), expected_updated_at: None };
    let _ = host.routines().run_now(run).expect("run it now");
    routine.id
}

/// rust-only: deleting a routine whose run waits for a connector that never answers ends the run and the
/// start of the connector at once. Main ends the run but goes on with the send (`abortable`,
/// scheduled-bot-routines.ts:500-513)
#[test]
fn deleting_a_routine_ends_its_wait_for_a_silent_connector() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    // Nobody but the routine asks it.
    let connector = ShellConnector::add_silent(&app);
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let prompt = "Write the digest.";
    let id = run_routine(&host, BOT, prompt);
    app.wait_until("the connector to be started", |_| connector.starts() > 0);
    let delete = BotRoutineDeleteInput { bot_id: BOT.to_owned(), id, expected_updated_at: None };
    host.routines().delete(delete).expect("delete it");
    connector.wait_for_the_start_to_end(&mut app);
    assert!(offered(&app, prompt).is_empty(), "the model was not asked");
}

/// rust-only: a routine of a Bot with chosen access fails with the name of the connector that is away, and
/// the model is not asked
#[test]
fn a_routine_without_its_connector_fails_with_its_name() {
    let mut app = launch(Options::default().empty());
    let connector = ShellConnector::add_that_needs_to_be_ready(&app);
    connector.set_ready(true);
    connect_as_a_save_does(&mut app, &connector.server.id);
    let bot = create_custom_bot_with(&mut app, BOT, &["Fixture"]);
    connector.set_ready(false);
    app.state().services.mcp.disconnect(&connector.server.id);
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let prompt = "Write the digest.";
    let starts = connector.starts();
    let id = run_routine(&host, &bot, prompt);
    let runs = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    app.wait_until("the failed run", |_| !runs.runs(&id).is_empty());
    let run = runs.runs(&id).remove(0);
    assert!(run.error.as_deref().is_some_and(|error| error.contains(UNAVAILABLE)), "{run:?}");
    assert_eq!(connector.starts(), starts + 1, "it was asked once");
    assert!(offered(&app, prompt).is_empty(), "the model was not asked");
}
