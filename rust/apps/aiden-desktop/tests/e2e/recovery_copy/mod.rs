//! W3-4: faults say what went wrong, what is kept and what to do next; a chat on a paired
//! computer never flashes an empty frame while its messages load.
//!
//! The paired computer is a fake on `PeerTestFaults::override_transport`: it answers a chat's
//! messages when the test lets it, so the 120 ms hold runs on the fake clock.

mod across_launches;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use aiden_desktop::remote_chat::REMOTE_CHAT_RETRY_KEY;
use aiden_desktop::remote_chat::hold::{CONTENT_HOLD_MS, holding};
use aiden_desktop::updates_ui::{UPDATE_TOAST_KEY, UPDATE_TOAST_RETRY_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Value, json};
use aiden_peer::hosts::host_chat_adapter::Unsubscribe;
use aiden_peer::hosts::remote_host_adapter::PeerHostTransport;
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionFailure, PeerConnectionState, PeerFeedState, PeerHostStatus, PeerHostView,
    PeerOperationError, PeerOperationOutcome, PeerRunFrameMessage, PeerRunSubscription, PeerRunTarget,
    PeerSupervisorState,
};
use aiden_shell::focus_regions::AREA_HINT;
use aiden_shell::host::SidebarHost as _;
use aiden_shell_core::route::Route;

const HOST: &str = "host-studio";

/// Mac B, answering from memory.
#[derive(Default)]
struct FakeStudio {
    /// Chats whose messages it has sent; a read of any other chat waits.
    released: tokio::sync::watch::Sender<BTreeSet<String>>,
    /// Chats it fails to read, once.
    failing: Mutex<BTreeSet<String>>,
    reads: Mutex<Vec<String>>,
    statuses: Mutex<Vec<PeerHostStatus>>,
}

impl FakeStudio {
    fn release(&self, chat_id: &str) {
        self.released.send_modify(|chats| {
            chats.insert(chat_id.to_owned());
        });
    }
    fn withhold(&self, chat_id: &str) {
        self.released.send_modify(|chats| {
            chats.remove(chat_id);
        });
    }
    fn reads_of(&self, chat_id: &str) -> usize {
        self.reads.lock().unwrap().iter().filter(|id| *id == chat_id).count()
    }
}

fn refused(message: &str) -> PeerOperationOutcome {
    PeerOperationOutcome::err(PeerOperationError {
        code: "failed".to_owned(),
        message: message.to_owned(),
        status: None,
        remote_code: None,
        retryable: None,
        details: None,
        reconciled: None,
    })
}

#[async_trait::async_trait]
impl PeerHostTransport for FakeStudio {
    async fn call(&self, _: &str, operation: Value, _: bool) -> PeerOperationOutcome {
        let text = |key: &str| operation.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        if text("operation") != "messagesWindow" {
            return refused("Not in this test.");
        }
        let chat = text("resourceId");
        self.reads.lock().unwrap().push(chat.clone());
        let mut released = self.released.subscribe();
        drop(released.wait_for(|chats| chats.contains(&chat)).await);
        if self.failing.lock().unwrap().remove(&chat) {
            return refused("Studio couldn't read that chat.");
        }
        PeerOperationOutcome::ok(json!({
            "chatId": chat.as_str(),
            "revision": "r1",
            "hasOlder": false,
            "messages": [
                { "id": format!("{chat}-1"), "role": "user", "text": format!("Prompt of {chat}"), "createdAt": "2026-01-01T00:00:00.000Z" },
                { "id": format!("{chat}-2"), "role": "assistant", "text": format!("Answer of {chat}"), "createdAt": "2026-01-01T00:00:01.000Z" },
            ],
        }))
    }
    async fn run_subscribe(&self, _: &str, _: PeerRunTarget) -> Result<PeerRunSubscription, String> {
        Err("Not in this test.".to_owned())
    }
    async fn run_unsubscribe(&self, _: &str) -> Result<bool, String> {
        Ok(true)
    }
    fn on_run_frame(&self, _: Arc<dyn Fn(PeerRunFrameMessage) + Send + Sync>) -> Unsubscribe {
        Box::new(|| {})
    }
    async fn statuses(&self) -> Result<Vec<PeerHostStatus>, String> {
        Ok(self.statuses.lock().unwrap().clone())
    }
    fn on_host_state(&self, _: Arc<dyn Fn(PeerHostStatus) + Send + Sync>) -> Unsubscribe {
        Box::new(|| {})
    }
}

/// The app paired with Studio, whose connection is in `state`.
fn paired(state: PeerSupervisorState, failure: Option<PeerConnectionFailure>) -> (AppHarness, Arc<FakeStudio>) {
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_ANALYTICS", "0"));
    app.finish_lm_studio_onboarding();
    let studio = Arc::new(FakeStudio::default());
    set_connection(&mut app, &studio, 1, state, failure);
    {
        let mut faults = app.state().peers.faults.lock().unwrap();
        faults.override_hosts = Some(vec![PeerHostView {
            id: HOST.into(),
            name: "Studio".into(),
            enabled: true,
            state: PeerConnectionState::Connected,
            features: vec!["chat-messages-window-v1".into()],
            capabilities: vec!["chat:read".into(), "chat:write".into()],
            active_route_kind: None,
            routes: None,
            has_suppressed_routes: None,
        }]);
        faults.override_transport = Some(studio.clone());
    }
    app.h.update(|s, _| s.peers.refresh_sync());
    app.pump();
    (app, studio)
}

fn set_connection(
    app: &mut AppHarness,
    studio: &FakeStudio,
    generation: u64,
    state: PeerSupervisorState,
    failure: Option<PeerConnectionFailure>,
) {
    let feed =
        if matches!(state, PeerSupervisorState::Connected { .. }) { PeerFeedState::Live } else { PeerFeedState::Off };
    let statuses = vec![PeerHostStatus {
        host_id: HOST.into(),
        generation,
        state,
        feed,
        stale: false,
        last_synced_at: None,
        failure,
        last_event_loop_stall: None,
    }];
    *studio.statuses.lock().unwrap() = statuses.clone();
    app.state().peers.faults.lock().unwrap().override_statuses = Some(statuses);
    app.h.update(|s, _| s.peers.refresh_sync());
}

fn connected() -> PeerSupervisorState {
    PeerSupervisorState::Connected { since: 1 }
}

fn route_of(chat: &str) -> String {
    format!("/host/{HOST}/chat/{chat}")
}

/// Opens a chat the way its sidebar row does.
fn open(app: &mut AppHarness, chat: &str) {
    app.h.update(|s, tx| s.open_remote_chat(HOST, chat, tx));
}

fn at(app: &AppHarness) -> String {
    app.state().route().path()
}

/// Opens `chat` and waits for its messages.
fn show(app: &mut AppHarness, studio: &FakeStudio, chat: &str) {
    studio.release(chat);
    open(app, chat);
    app.wait_until("the chat shows", |a| at(a) == route_of(chat) && a.has_text(&format!("Answer of {chat}")));
}

/// Nothing on screen says a chat is empty or still loading.
fn assert_no_blank_frame(app: &AppHarness) {
    assert!(app.h.by_key("remote-chat-loading").is_none(), "a loading skeleton flashed");
    assert!(app.h.by_key("remote-chat-empty").is_none(), "an empty chat flashed");
}

/// Every description in the accessibility tree.
fn descriptions(app: &AppHarness) -> String {
    app.h.a11y().to_string()
}

// ---------------------------------------------------------------------------------------------
// Content-ready switching.

#[test]
fn a_cold_switch_keeps_the_outgoing_chat_painted_until_the_messages_are_here() {
    let (mut app, studio) = paired(connected(), None);
    show(&mut app, &studio, "one");

    open(&mut app, "two");
    app.pump();
    assert!(holding(app.state()));
    assert_eq!(at(&app), route_of("one"));
    assert!(app.has_text("Answer of one"));
    assert_no_blank_frame(&app);

    // The answer lands inside the hold: the next frames go from one full chat to the other.
    app.clock.advance(40);
    studio.release("two");
    for _ in 0..2_000 {
        app.pump();
        assert_no_blank_frame(&app);
        if at(&app) == route_of("two") {
            break;
        }
        assert!(app.has_text("Answer of one"));
        aiden_e2e::pause(std::time::Duration::from_millis(1));
    }
    assert!(app.has_text("Answer of two") && !app.has_text("Answer of one"));
    assert!(!holding(app.state()));
    assert_eq!(studio.reads_of("two"), 1, "the messages are read once");
}

#[test]
fn a_slow_chat_shows_its_loading_state_at_120_ms() {
    let (mut app, studio) = paired(connected(), None);
    show(&mut app, &studio, "one");
    open(&mut app, "slow");
    // Each pump is a 16 ms frame: one now, and one that lands on the hold's last millisecond.
    app.pump();
    app.clock.advance(CONTENT_HOLD_MS - 1 - 2 * 16);
    app.pump();
    assert_eq!(at(&app), route_of("one"));
    assert_no_blank_frame(&app);
    app.pump();
    assert_eq!(at(&app), route_of("slow"));
    assert!(app.role("status", "Loading conversation").is_some());
    assert!(!app.has_text("No messages yet"), "a chat that was not read is not called empty");
    studio.release("slow");
    app.wait_until("the slow chat's messages", |a| a.has_text("Answer of slow"));
}

#[test]
fn a_new_navigation_drops_the_held_chat_at_once() {
    let (mut app, studio) = paired(connected(), None);
    show(&mut app, &studio, "one");

    // Another chat: only the last one asked for ever shows.
    open(&mut app, "two");
    app.pump();
    open(&mut app, "three");
    app.pump();
    studio.release("two");
    aiden_e2e::pause(std::time::Duration::from_millis(30));
    app.pump();
    assert_eq!(at(&app), route_of("one"));
    studio.release("three");
    app.wait_until("the last chat asked for", |a| at(a) == route_of("three") && a.has_text("Answer of three"));

    // The chat already open, and a page of this Mac.
    for elsewhere in [route_of("three"), "/settings".to_owned()] {
        open(&mut app, "four");
        app.pump();
        assert!(holding(app.state()));
        app.h.update(|s, _| s.navigate(Route::parse(&elsewhere)));
        app.pump();
        assert!(!holding(app.state()), "{elsewhere}");
        app.advance_clock(CONTENT_HOLD_MS + 50);
        app.pump();
        assert!(!at(&app).contains("four"), "the dropped chat opened over {elsewhere}");
    }
}

#[test]
fn a_chat_seen_before_and_reduced_motion_switch_without_a_hold() {
    let (mut app, studio) = paired(connected(), None);
    show(&mut app, &studio, "one");
    show(&mut app, &studio, "two");

    // Back in memory: the first frame has the messages, before Studio answers.
    studio.withhold("one");
    open(&mut app, "one");
    app.pump();
    assert_eq!(at(&app), route_of("one"));
    assert!(app.has_text("Answer of one"));
    app.wait_until("Studio is asked for the newest messages again", |_| studio.reads_of("one") == 2);

    // Back opens the chat it returns to, from memory too.
    app.h.update(|s, _| s.traverse_history(-1));
    app.pump();
    assert_eq!(at(&app), route_of("two"));
    assert!(app.has_text("Answer of two") && !app.has_text("Answer of one"));

    app.h.rt.set_system_reduced_motion(true);
    app.h.update(|s, _| {
        s.appearance.reduce_motion = aiden_theme::ReduceMotionPref::On;
        s.apply_appearance();
        s.sync();
    });
    open(&mut app, "cold");
    app.pump();
    assert_eq!(at(&app), route_of("cold"), "reduced motion never waits");
}

/// A local chat is read before its route changes, so it needs no hold.
#[test]
fn a_local_chat_paints_its_messages_on_the_first_frame() {
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_ANALYTICS", "0"));
    app.finish_lm_studio_onboarding();
    app.send("The local prompt");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let local = app.state().route().clone();
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    // The prompt is also the chat's name in the sidebar; the reply shows only in the chat.
    assert!(!app.has_text(aiden_e2e::E2E_ASSISTANT_RESPONSE));
    app.h.update(|s, _| s.navigate(local));
    app.h.settle();
    assert!(app.has_text(aiden_e2e::E2E_ASSISTANT_RESPONSE));
}

// ---------------------------------------------------------------------------------------------
// Faults.

#[test]
fn an_unreachable_computer_says_why_and_what_is_kept_and_reconnects() {
    let (mut app, studio) = paired(connected(), None);
    show(&mut app, &studio, "one");
    let backoff = PeerSupervisorState::Backoff { attempt: 1, retry_at: 5_000 };
    set_connection(&mut app, &studio, 2, backoff, Some(PeerConnectionFailure::Refused));
    app.wait_until("the offline card", |a| a.role("status", "Studio · Offline").is_some());
    assert!(app.has_text_containing("The other computer refused the connection."));
    assert!(app.has_text("Showing the last-known transcript. It updates when Studio is back."));
    assert!(app.has_text("Answer of one"));
    app.click_button("Reconnect to Studio");

    // A chat this Mac never read: no claim of a transcript, and no "No messages yet".
    open(&mut app, "never-read");
    app.pump();
    assert_eq!(at(&app), route_of("never-read"), "nothing to wait for");
    assert!(!app.has_text_containing("last-known transcript"));
    assert!(app.has_text("This chat is kept on Studio. Its messages load here when Studio is back."));
    assert!(app.has_text("Messages haven’t loaded") && !app.has_text("No messages yet"));
}

#[test]
fn a_revoked_pairing_opens_connections_and_a_version_mismatch_does_not_ask_to_re_pair() {
    let (mut app, studio) = paired(connected(), None);
    show(&mut app, &studio, "one");
    set_connection(&mut app, &studio, 2, PeerSupervisorState::Blocked { reason: PeerBlockedReason::Protocol }, None);
    app.wait_until("the version card", |a| a.role("alert", "Studio · Update needed").is_some());
    assert!(app.has_text_containing("incompatible versions of Aiden"));
    assert!(app.button("Reconnect to Studio").is_some() && app.button("Open Connections").is_some());
    assert!(app.button("Open Connections to re-pair Studio").is_none());

    set_connection(&mut app, &studio, 3, PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth }, None);
    app.wait_until("the re-pair card", |a| a.role("alert", "Studio · Needs re-pairing").is_some());
    assert!(app.has_text_containing("Its access for this device was removed."));
    assert!(app.button("Reconnect to Studio").is_none());
    app.click_button("Open Connections to re-pair Studio");
    let section =
        aiden_settings_core::section::parse_settings_section(aiden_feature_peers::host_recovery::CONNECTIONS_SECTION);
    assert_eq!(section, Some(aiden_settings_core::SettingsSection::PeerHosts));
    assert_eq!(Some(app.state().settings_ui.section), section);
    assert!(at(&app).starts_with("/settings"));
}

#[test]
fn a_chat_that_fails_to_load_is_one_press_from_another_try() {
    let (mut app, studio) = paired(connected(), None);
    studio.failing.lock().unwrap().insert("one".to_owned());
    studio.release("one");
    open(&mut app, "one");
    app.wait_until("the load failure", |a| a.role("alert", "This chat could not be opened").is_some());
    assert!(app.has_text("Studio couldn't read that chat."));
    assert!(app.has_text("Nothing on Studio was changed."));
    app.click_key(REMOTE_CHAT_RETRY_KEY);
    app.wait_until("the second read", |a| a.has_text("Answer of one"));
    assert_eq!(studio.reads_of("one"), 2);
}

#[test]
fn an_interrupted_update_download_says_nothing_was_installed_and_does_not_claim_to_resume() {
    use aiden_updater::{AppUpdateErrorKind, UpdateToastStage, UpdateWatchPhase};
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_ANALYTICS", "0"));
    app.finish_lm_studio_onboarding();
    let current = app.state().env.version.clone();
    let show = |app: &mut AppHarness, error, version: Option<&str>| {
        app.h.update(|s, _| {
            s.settings_ui.update_watch.phase = UpdateWatchPhase::ShowingToast { ticket: 1 };
            s.settings_ui.update_watch.stage = UpdateToastStage::Error { version: version.map(str::to_owned), error };
        });
        app.h.settle();
        assert!(app.h.by_key(UPDATE_TOAST_KEY).is_some());
        app.h.by_key(UPDATE_TOAST_RETRY_KEY).and_then(|n| n.name().map(str::to_owned)).expect("a next step")
    };
    assert_eq!(show(&mut app, AppUpdateErrorKind::DownloadFailed, Some("9.9.9")), "Download again");
    assert!(app.has_text("Update download failed"));
    assert!(app.has_text_containing("The download of Aiden 9.9.9 was interrupted"));
    assert!(app.has_text(&format!("Nothing was installed. Aiden {current} keeps working.")));

    assert_eq!(show(&mut app, AppUpdateErrorKind::CheckFailed, None), "Try again");
    assert!(app.has_text(&format!("Nothing changed. Aiden {current} keeps working.")));
}

#[test]
fn a_stopped_browser_engine_is_named_and_offers_a_way_on() {
    use aiden_feature_browser::BrowserHost as _;
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_ANALYTICS", "0"));
    app.finish_lm_studio_onboarding();
    let raw = aiden_browser::engine::BrowserEngineError::ProcessCrashed("exited with signal: 9".to_owned()).to_string();
    app.h.update(|s, tx| s.open_environment_tab(aiden_desktop::environment_ui::EnvironmentTab::Browser, tx));
    app.pump();
    app.h.update(|s, _| s.browser_ui_mut().error = Some(raw.clone()));
    app.h.settle();
    assert!(app.role("alert", "The browser engine stopped").is_some());
    assert!(app.has_text("Your tabs, history and sign-ins are kept."));
    assert!(!app.has_text_containing("exited with signal"), "the raw message stays behind Copy details");
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.click_button("Copy details");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(raw.as_str()));
    app.click_button("Try again");
    app.pump();
    assert!(app.role("alert", "The browser engine stopped").is_none());
}

// ---------------------------------------------------------------------------------------------
// F6.

#[test]
fn each_area_says_how_to_leave_it_and_f6_visits_a_paired_computers_chat() {
    let (mut app, studio) = paired(connected(), None);
    // The sidebar, the conversation and the message box.
    assert_eq!(descriptions(&app).matches(AREA_HINT).count(), 3);

    show(&mut app, &studio, "one");
    assert_eq!(descriptions(&app).matches(AREA_HINT).count(), 3);
    app.h.focus("composer-input");
    let mut seen = Vec::new();
    for _ in 0..3 {
        app.h.rt.key(rune::KeyEvent { key: rune::Key::Function(6), mods: rune::Mods::default() });
        app.pump();
        seen.push(app.h.focused().unwrap_or_default());
    }
    assert!(seen.iter().any(|key| key.ends_with("conversation")), "{seen:?}");
    assert!(seen.last().is_some_and(|key| key.ends_with("composer-input")), "{seen:?}");
}

/// Settings → Connections redraws when a paired computer's connection moves, with nothing pressed
/// (`onHostState` in `peer-hosts-settings.tsx:62`).
#[test]
fn settings_follows_a_paired_computers_connection_while_it_is_open() {
    let (mut app, _studio) = paired(connected(), None);
    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Connections");
    app.wait_until("Control other devices tab", |a| a.role("tab", "Control other devices").is_some());
    app.click_role("tab", "Control other devices");
    app.wait_until("Studio is ready", |a| a.has_text("Ready"));

    if let Some(statuses) = app.state().peers.faults.lock().unwrap().override_statuses.as_mut() {
        statuses[0].state = PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth };
    }
    app.wait_until("Studio asks to pair again", |a| a.has_text("Re-pair needed"));
}
