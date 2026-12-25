//! rust-only: the desktop's keep-awake controller behind Settings → Scheduled tasks → "Keep this
//! computer awake while Aiden works" (TS `main/services/keep-awake/keep-awake-main.ts`): a real
//! reason holds one blocker, the switch releases it at once, and a paired phone reads and changes
//! the same hold through `GET|PATCH /server/keep-awake` (Remote contract revision 71).
//!
//! The blocker is the e2e recorder (`AIDEN_E2E_KEEP_AWAKE_LOG`), never a real sleep block; idle
//! time and the power source are fixed by their own e2e variables so the test never depends on
//! the runner. Loopback only; never the real Keychain.

use std::process::Command;

use aiden_bots::proactive::BotRoutineDirectCreateInput;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::keep_awake::KEEP_AWAKE_LOG_FILE;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_github::follow_through::wake_up_time::WakeUpWhen;
use aiden_json::{Object, Value};

const API: &str = "/api/aiden/v1";
const KEEP_AWAKE: &str = "Keep this computer awake while Aiden works";

/// One request; returns the HTTP status and the body.
fn request(url: &str, method: &str, headers: &[(String, String)], body: Option<&str>) -> (u16, String) {
    let mut command = Command::new("curl");
    command.args(["-s", "-k", "--max-time", "30", "-X", method, "-w", "\n%{http_code}"]);
    for (name, value) in headers {
        command.arg("-H").arg(format!("{name}: {value}"));
    }
    if let Some(body) = body {
        command.args(["--data-binary", body]);
    }
    command.arg(url);
    let output = command.output().expect("curl runs");
    assert!(output.status.success(), "curl {method} {url} failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').expect("curl writes the status last");
    (status.trim().parse().expect("numeric status"), body.to_owned())
}

fn authenticated(credential: &str) -> Vec<(String, String)> {
    vec![
        ("authorization".to_owned(), format!("Bearer {credential}")),
        ("aiden-protocol-version".to_owned(), "1".to_owned()),
    ]
}

fn get(port: u32, path: &str, credential: &str) -> (u16, Value) {
    let (status, body) =
        request(&format!("https://127.0.0.1:{port}{API}{path}"), "GET", &authenticated(credential), None);
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
}

fn patch(port: u32, path: &str, credential: &str, revision: &str, body: &Value) -> (u16, Value) {
    let mut headers = authenticated(credential);
    headers.push(("content-type".to_owned(), "application/json".to_owned()));
    headers.push(("if-match".to_owned(), revision.to_owned()));
    let (status, text) =
        request(&format!("https://127.0.0.1:{port}{API}{path}"), "PATCH", &headers, Some(&aiden_json::to_string(body)));
    (status, aiden_json::parse(text.trim()).unwrap_or(Value::Null))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The recorder's lines, read from the profile the app launched with.
fn log_lines(app: &AppHarness) -> Vec<String> {
    let path = app.paths().user_data.join(KEEP_AWAKE_LOG_FILE);
    std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn holds(app: &AppHarness) -> usize {
    log_lines(app).iter().filter(|line| line.starts_with("start ")).count()
}

fn releases(app: &AppHarness) -> usize {
    log_lines(app).iter().filter(|line| line.starts_with("stop ")).count()
}

fn saved_keep_awake(app: &AppHarness) -> Option<Value> {
    read_json(&app.paths().user_data.join("settings.json"))
        .get("settings")
        .and_then(|s| s.get("keepAwakeWhileWorking"))
        .cloned()
}

/// The desktop with the recorder and a fixed idle/power reading, onboarded.
fn launched() -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1")
            .with_env("AIDEN_E2E_KEEP_AWAKE_LOG", "1")
            .with_env("AIDEN_E2E_KEEP_AWAKE_IDLE_SECONDS", "0")
            .with_env("AIDEN_E2E_KEEP_AWAKE_ON_BATTERY", "0"),
    );
    app.finish_lm_studio_onboarding();
    app
}

/// Remote Access on (loopback only) and a phone paired through a real pairing window.
fn pair(app: &mut AppHarness) -> (u32, String) {
    let mut port = 0u32;
    let mut secret = String::new();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        port = enabled.status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload.get("bootstrap").map(|bootstrap| text(bootstrap, "secret").to_owned()).unwrap_or_default();
    });
    let mut exchange = Object::new();
    exchange.insert("secret", secret.as_str().into());
    exchange.insert("deviceName", "Test phone".into());
    exchange.insert("deviceType", "iphone".into());
    exchange.insert("clientVersion", "1.0".into());
    let (status, paired) = request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    (port, text(&paired, "credential").to_owned())
}

fn open_scheduled_settings(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::ScheduledTasks);
    app.wait_until("the keep-awake switch", |app| app.role("switch", KEEP_AWAKE).is_some());
}

/// Offscreen screenshot for review when `AIDEN_SNAP_DIR` is set; a no-op otherwise.
fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.settle();
        drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
    }
}

/// A chat with a check-back due in half an hour: one reason holds, on AC power only.
fn due_check_back(app: &mut AppHarness) {
    app.send("Plan the deploy");
    app.wait_for_reply("Plan the deploy");
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the chat");
    let set =
        app.state().services.github.check_backs.set(&chat_id, WakeUpWhen::InMinutes(30), "Look at the deploy.", None);
    assert!(matches!(set, aiden_github::follow_through::check_backs::CheckBackOutcome::Ok(_)), "{set:?}");
    app.h.update(|state, _| state.sync());
    app.pump();
}

// the Settings switch holds and releases the blocker around real work
#[test]
fn the_settings_switch_holds_and_releases_the_power_save_blocker() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = launched();
    due_check_back(&mut app);

    // One check-back due within the hour holds the computer awake (AC power).
    app.wait_until("the blocker holds for the due check-back", |app| holds(app) == 1);
    assert_eq!(releases(&app), 0, "{:?}", log_lines(&app));
    open_scheduled_settings(&mut app);
    assert!(app.has_state("switch", KEEP_AWAKE, "checked"), "on by default");
    app.wait_until("the live line names the check-back", |app| {
        app.has_text_containing("Keeping awake: 1 check-back due soon")
    });
    // The row sits below Background execution; scroll it into the shot.
    app.h.update(|_, tx| tx.scroll_to_y("settings-content", 430.0));
    snap(&mut app, "scheduled-tasks-keep-awake-live");

    // Off releases at once, even mid-hold, and saves only `false`.
    app.click_role("switch", KEEP_AWAKE);
    app.wait_until("the switch off releases the hold", |app| releases(app) == 1);
    assert_eq!(saved_keep_awake(&app), Some(Value::Bool(false)));
    assert!(app.has_text_containing("Off: this computer sleeps as usual"));

    // On holds again.
    app.click_role("switch", KEEP_AWAKE);
    app.wait_until("the switch on holds again", |app| holds(app) == 2);
    assert_eq!(saved_keep_awake(&app), None);
    app.wait_until("the live line is back", |app| app.has_text_containing("Keeping awake: 1 check-back due soon"));

    // The paired phone reads the same hold (revision 71) and turns it off.
    let (port, credential) = pair(&mut app);
    let (status, read) = get(port, "/server/keep-awake", &credential);
    assert_eq!(status, 200, "keep-awake read: {read:?}");
    assert_eq!(read.get("supported").and_then(Value::as_bool), Some(true));
    assert_eq!(read.get("enabled").and_then(Value::as_bool), Some(true), "{read:?}");
    assert_eq!(read.get("active").and_then(Value::as_bool), Some(true), "the check-back holds: {read:?}");
    let revision = text(&read, "revision").to_owned();
    assert!(!revision.is_empty());

    let (status, off) = patch(
        port,
        "/server/keep-awake",
        &credential,
        &revision,
        &aiden_json::json!({"enabled": false, "confirmedForeground": true}),
    );
    assert_eq!(status, 200, "keep-awake off: {off:?}");
    assert_eq!(off.get("enabled").and_then(Value::as_bool), Some(false), "{off:?}");
    assert_eq!(off.get("active").and_then(Value::as_bool), Some(false), "{off:?}");
    app.wait_until("the phone's off releases the hold", |app| releases(app) == 2);
    app.wait_until("the window's switch follows the phone", |app| !app.has_state("switch", KEEP_AWAKE, "checked"));

    let off_revision = text(&off, "revision").to_owned();
    let (status, on) = patch(
        port,
        "/server/keep-awake",
        &credential,
        &off_revision,
        &aiden_json::json!({"enabled": true, "confirmedForeground": true}),
    );
    assert_eq!(status, 200, "keep-awake on: {on:?}");
    assert_eq!(on.get("active").and_then(Value::as_bool), Some(true), "{on:?}");
    app.wait_until("the phone's on holds again", |app| holds(app) == 3);
    app.wait_until("the window's switch follows the phone back on", |app| {
        app.has_state("switch", KEEP_AWAKE, "checked")
    });

    // A stale revision is refused, as for the settings view (the pre-on `off` revision).
    let (status, stale) = patch(
        port,
        "/server/keep-awake",
        &credential,
        &off_revision,
        &aiden_json::json!({"enabled": false, "confirmedForeground": true}),
    );
    assert_eq!(status, 409, "the pre-on revision is stale: {stale:?}");
}

/// rust-only: a Bot's routine due within the hour holds once the person opts in, a pause or a switched
/// off scheduler lets go, and each is seen without reopening the window (keep-awake-main.ts:54-91)
#[test]
fn a_bot_routine_due_soon_holds_once_the_person_opts_in() {
    let mut app = launched();
    // Startup refuses a Bot without saved access, so this one is added once it is over.
    app.state().services.bots.runtime.app_service.initialize().expect("Bots start");
    let bot = app
        .state()
        .services
        .bots
        .runtime
        .bot_store
        .create_with_id("bot-brief", &aiden_bots::types::BotCreateInput::new("Brief", "Reads the news."));
    let bot = bot.expect("the Bot").id;
    let host = host_for_profile(&app.paths().user_data).expect("the routine host");
    let due = (app.state().env.clock.now_ms() + 30 * 60_000).div_euclid(1_000);
    let due = aiden_schedule::tz::to_local_datetime(&aiden_schedule::system_timezone(), due).expect("local time");
    let schedule = serde_json::json!({ "kind": "daily", "time": format!("{:02}:{:02}", due.hour(), due.minute()) });
    let input = BotRoutineDirectCreateInput {
        name: "Morning brief".to_owned(),
        prompt: "Brief me.".to_owned(),
        schedule: aiden_schedule::bot_routine::parse_bot_routine_schedule(&schedule).expect("a schedule"),
    };
    let routine = host.routines().create_direct(&bot, input).expect("the person's routine");
    let holding = |app: &AppHarness| app.state().keep_awake.status().counts.values().any(|count| *count > 0);
    let set = |app: &mut AppHarness, key: &str, value: bool| {
        let mut patch = Object::new();
        patch.insert(key, Value::Bool(value));
        app.h.update(|state, _| {
            state.services.stores.patch_settings(patch).expect("settings saved");
            state.sync();
        });
        app.pump();
    };
    set(&mut app, "chatCheckBacks", true);
    assert!(!holding(&app), "off by default");

    set(&mut app, "keepAwakeForBotRoutines", true);
    app.wait_until("the opted-in routine holds", |app| holds(app) == 1 && holding(app));
    set(&mut app, "scheduledTasksEnabled", false);
    app.wait_until("no scheduler, no reason", |app| !holding(app));
    set(&mut app, "scheduledTasksEnabled", true);
    app.wait_until("the routine holds again", holding);

    // Pausing writes only the store; nothing tells the window.
    host.routines().pause(&bot, &routine.id).expect("the routine is paused");
    app.wait_until("the paused routine no longer holds", |app| !holding(app));
}
