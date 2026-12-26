//! Closing the app closes the files, sockets, event queues and threads it opened.
//!
//! macOS refuses to start any process once a descriptor number passes `OPEN_MAX` (10,240), so an
//! app that leaves descriptors behind when it closes breaks a long run of this binary with "Bad
//! file descriptor". The check runs in a child process of its own: descriptors belong to the
//! whole process, and the other tests here open theirs at the same time.

mod helpers_at_quit;
mod limit;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use aiden_core::Platform;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, Stopwatch, pause};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{FakeDeviceBackend, IOS_NAME, TestPortsGuard, click_in_view, pointer_click};

const CHILD_MARKER: &str = ".aiden-open-files-child";

/// Rounds before the first count: what is set up once per process is set up by then.
const WARM_UP: usize = 2;
/// Rounds that must not add a descriptor or a thread.
const ROUNDS: usize = 12;

/// Descriptors and threads this process holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    descriptors: usize,
    threads: usize,
}

fn held() -> Held {
    Held { descriptors: std::fs::read_dir("/dev/fd").expect("the descriptor folder").count(), threads: threads() }
}

/// Runs a helper to its end. It starts through the app's own start lock: a helper of the app that starts
/// at the same moment could otherwise inherit the pipe and keep it open.
fn output_of(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut command = std::process::Command::new(program);
    command.args(args);
    finish(command)
}

fn finish(mut command: std::process::Command) -> std::io::Result<std::process::Output> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    aiden_core::spawn_lock::spawn(&mut command)?.wait_with_output()
}

/// `ps -M` prints one line per thread under a heading.
#[cfg(target_os = "macos")]
fn threads() -> usize {
    let output = output_of("ps", &["-M", "-p", &std::process::id().to_string()])
        .expect("ps starts: a process past OPEN_MAX descriptors cannot start one");
    String::from_utf8_lossy(&output.stdout).lines().count().saturating_sub(1)
}

#[cfg(not(target_os = "macos"))]
fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, Iterator::count)
}

/// Waits until a closed app's threads have ended and nothing is held above `limit`, then counts.
fn settled(limit: Held) -> Held {
    let watch = Stopwatch::start();
    loop {
        let now = held();
        if (now.descriptors <= limit.descriptors && now.threads <= limit.threads)
            || watch.passed(Duration::from_secs(15))
        {
            return now;
        }
        pause(Duration::from_millis(50));
    }
}

/// Every descriptor by kind and file name (`lsof`'s `TYPE NAME`), to say in a failure what leaked.
fn open_files() -> BTreeMap<String, usize> {
    let mut files = BTreeMap::new();
    let Ok(output) = output_of("lsof", &["-n", "-P", "-w", "-p", &std::process::id().to_string()]) else {
        return files;
    };
    for line in String::from_utf8_lossy(&output.stdout).lines().skip(1) {
        let mut columns = line.split_whitespace();
        // Only numbered descriptors (`12u`): `cwd` and mapped `txt` files are not descriptors.
        if !columns.nth(3).is_some_and(|fd| fd.starts_with(|c: char| c.is_ascii_digit())) {
            continue;
        }
        let kind = columns.next().unwrap_or_default();
        let name = columns.next_back().unwrap_or_default().rsplit('/').next().unwrap_or_default();
        let name = if name.starts_with("0x") || name.contains("->") { "" } else { name };
        *files.entry(format!("{kind} {name}").trim_end().to_owned()).or_insert(0) += 1;
    }
    files
}

fn growth(before: &BTreeMap<String, usize>) -> String {
    open_files()
        .into_iter()
        .filter_map(|(name, now)| {
            let was = before.get(&name).copied().unwrap_or(0);
            (now > was).then(|| format!("{name}: {was} -> {now}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One use of the app that opens each of its databases and listeners: an answered message, a Bot
/// that replied (its own session file), the scheduled tasks and their run history, Remote Access serving
/// phones, a running search for other computers, and an iPhone simulator's live screen whose input
/// socket the hub drops once. The last three stay on loopback.
fn use_app() -> AppHarness {
    let hub = FakeDeviceBackend::new();
    let _ports = TestPortsGuard::install(hub.clone());
    let options = Options::default()
        .with_platform(Platform::MacOs)
        .with_workspace("files")
        .with_env("AIDEN_EXPERIMENTAL_DEVICES", "1")
        .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app.send("hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    watch_a_simulator(&mut app, &hub);

    app.click_button("Scheduled");
    app.wait_until("the Scheduled page", |a| host_for_profile(&a.paths().user_data).is_some());
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", "Create");
    app.wait_until("New bot menuitem", |a| a.role("menuitem", "New bot").is_some());
    app.click_role("menuitem", "New bot");
    app.wait_until("New bot dialog", |a| a.role("dialog", "New bot").is_some());
    let name = app.role("textbox", "Name your Bot").and_then(|n| n.info.key.clone()).expect("name textbox");
    app.fill(&name, "Files");
    app.press("Enter");
    app.wait_until("the Bot introduced itself", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        pane.bot_found && !pane.entries().is_empty() && !pane.is_running()
    });

    let runs = app.state().services.bots.runtime.schedule_store.runs("no-such-task");
    assert!(runs.is_empty());

    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        assert!(enabled.status.running);
        state.peers.refresh_discovery();
        assert!(state.peers.discovery.running());
    });
    app
}

/// Opens the simulator's viewer and touches it, after which the fake hub drops the input socket and
/// the viewer connects a second one.
fn watch_a_simulator(app: &mut AppHarness, hub: &FakeDeviceBackend) {
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("the environment panel", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    app.click_key("env-launch-devices");
    app.wait_until("the devices panel", |a| a.h.by_key("environment-devices-panel").is_some());
    click_in_view(app, "devices-enable-consent");
    let open = format!("Open {IOS_NAME}");
    app.wait_until("the simulator row", |a| a.role("button", &open).is_some());
    app.click_role("button", &open);
    app.wait_until("the live frame", |a| a.state().devices.ui.frame.is_some() && hub.hub_input_opens() >= 1);
    pointer_click(app, "devices-viewer-screen");
    app.wait_until("the second input socket", |_| hub.hub_input_opens() >= 2);
}

fn run_child(test: &str) {
    let dir = tempfile::tempdir().expect("marker dir");
    std::fs::write(dir.path().join(CHILD_MARKER), "").expect("write child marker");
    let mut command = std::process::Command::new(std::env::current_exe().expect("current_exe"));
    command.args(["--exact", test, "--nocapture"]).current_dir(dir.path());
    let output = finish(command).expect("spawn the child");
    let log = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{test} failed:\n{log}");
    assert_eq!(std::fs::read_to_string(dir.path().join("finished")).unwrap_or_default(), "yes", "{test}:\n{log}");
}

/// Looks this computer's own name up, as a running search does for each computer it finds. The first
/// lookup opens three descriptors that macOS keeps for the whole process (a socket to its name service
/// and one to sort the addresses, and the network policy), and in a round it depends on what the search
/// happens to find in time.
#[cfg(target_os = "macos")]
fn look_up_a_name() {
    use aiden_peer::lan_addresses::{LookupOptions, system_lookup};
    let output = output_of("scutil", &["--get", "LocalHostName"]).expect("this computer's name");
    let name = format!("{}.local", String::from_utf8_lossy(&output.stdout).trim());
    drop(system_lookup()(&name, LookupOptions { all: true, family: None }));
}

#[cfg(not(target_os = "macos"))]
fn look_up_a_name() {}

/// Uses and closes the app `round` by `round`, and expects each close to give back what it took.
fn assert_closing_leaves_nothing(round: impl Fn()) {
    for _ in 0..WARM_UP {
        round();
    }
    look_up_a_name();
    // Long enough for the warm-up's own threads to end; `settled` waits for the later ones.
    pause(Duration::from_secs(3));
    let before = held();
    let files = open_files();
    let after: Vec<Held> = (0..ROUNDS)
        .map(|_| {
            round();
            settled(before)
        })
        .collect();
    let last = after.last().copied().expect("rounds ran");
    assert!(
        last.descriptors <= before.descriptors,
        "closing the app left descriptors open: {before:?}, then {after:?}\n{}",
        growth(&files)
    );
    assert!(last.threads <= before.threads, "closing the app left threads running: {before:?}, then {after:?}");
    std::fs::write("finished", "yes").expect("report to the parent");
}

#[test]
fn closing_the_app_gives_back_its_descriptors_and_threads() {
    run_child("open_files::closed_apps_child");
}

#[test]
fn closed_apps_child() {
    if Path::new(CHILD_MARKER).exists() {
        assert_closing_leaves_nothing(|| drop(use_app()));
    }
}

/// `relaunch_after_crash` opens a second app over the profile of one that never quit.
#[test]
fn a_relaunch_after_a_crash_gives_back_the_crashed_apps_descriptors_and_threads() {
    run_child("open_files::crashed_apps_child");
}

#[test]
fn crashed_apps_child() {
    if Path::new(CHILD_MARKER).exists() {
        assert_closing_leaves_nothing(|| drop(use_app().relaunch_after_crash(|_| {})));
    }
}
