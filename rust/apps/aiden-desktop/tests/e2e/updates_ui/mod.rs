//! Deterministic E2E tests for the W3-3 persistent update progress toast -> titlebar pill
//! lifecycle and post-upgrade *What's New* dialog.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use aiden_core::{EnvSnapshot, Platform};
use aiden_desktop::launch::launch_env;
use aiden_desktop::updates_ui::{
    PULSE_DURATION_MS, UPDATE_TOAST_DISMISS_KEY, UPDATE_TOAST_KEY, UPDATE_TOAST_LATER_KEY, UPDATE_TOAST_PROGRESS_KEY,
    UPDATE_TOAST_RESTART_KEY, build_loopback_updater_from_probe, maybe_open_whats_new_for_version,
    post_exit_update_armed, start_manual_check, update_quit_requested,
};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::update_banner::BANNER_KEY as SIDEBAR_UPDATE_BANNER_KEY;
use aiden_feature_settings::whats_new_dialog::{DIALOG_KEY as WHATS_NEW_DIALOG_KEY, DISMISS_BUTTON_KEY};
use aiden_json::Value;
use aiden_shell::top_bar::UPDATE_PILL_KEY;
use aiden_updater::{
    AppUpdateSnapshot, DesktopRuntimeProbe, LAST_SEEN_WHATS_NEW_VERSION_KEY, UpdateToastStage, UpdateWatchPhase,
};

mod restart_asks;
mod terminals;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

#[test]
fn manual_check_toast_progress_collapse_to_pill_expand_ready_restart_and_dedup() {
    let mut app = launched();

    // Build a real packaged-mode loopback updater backed by a gated local HTTP server.
    let fixture_dir = tempfile::tempdir().expect("tempdir");
    let total_bytes = 512 * 1024;
    let mut zip_bytes = vec![0x42u8; total_bytes];
    zip_bytes[..4].copy_from_slice(b"PK\x05\x06");
    let feed_dir = fixture_dir.path().join("feed-assets");
    std::fs::create_dir_all(&feed_dir).expect("mkdir feed");
    std::fs::write(feed_dir.join("Aiden-Agent-9.9.9-arm64-mac.zip"), &zip_bytes).expect("write zip");
    let feed_path = aiden_updater::feed::prepare_mac_update_feed(&feed_dir, "arm64", "9.9.9", false)
        .expect("prepare latest-mac.yml");
    let feed_yaml = std::fs::read_to_string(&feed_path).expect("read latest-mac.yml");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let base = format!("http://127.0.0.1:{port}");

    let (feed_seen_tx, feed_seen_rx) = mpsc::channel::<()>();
    let (release_feed_tx, release_feed_rx) = mpsc::channel::<()>();
    let (half_sent_tx, half_sent_rx) = mpsc::channel::<()>();
    let (release_rest_tx, release_rest_rx) = mpsc::channel::<()>();
    let feed_requests = Arc::new(AtomicUsize::new(0));
    let feed_requests_srv = Arc::clone(&feed_requests);
    let body_for_server = zip_bytes.clone();

    let server = std::thread::spawn(move || {
        // Expect 3 HTTP requests: latest-mac.yml (200), chunk 1 (206 0..half), chunk 2 (206 half..total).
        let mut asset_chunk = 0usize;
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else { break };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut req_line = String::new();
            drop(reader.read_line(&mut req_line));
            loop {
                let mut hdr = String::new();
                if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr == "\r\n" || hdr == "\n" {
                    break;
                }
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
            if path == "/latest-mac.yml" {
                feed_requests_srv.fetch_add(1, Ordering::SeqCst);
                let _sent = feed_seen_tx.send(());
                let _released = release_feed_rx.recv_timeout(Duration::from_secs(5));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    feed_yaml.len(),
                    feed_yaml
                );
                drop(stream.write_all(resp.as_bytes()));
                drop(stream.flush());
            } else if path == "/Aiden-Agent-9.9.9-arm64-mac.zip" {
                let total = body_for_server.len();
                let half = total / 2;
                if asset_chunk == 0 {
                    asset_chunk = 1;
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/{total}\r\nContent-Length: {half}\r\nConnection: close\r\n\r\n",
                        half - 1
                    );
                    drop(stream.write_all(resp.as_bytes()));
                    drop(stream.write_all(&body_for_server[..half]));
                    drop(stream.flush());
                    let _sent = half_sent_tx.send(());
                } else {
                    let _released = release_rest_rx.recv_timeout(Duration::from_secs(5));
                    let rest = &body_for_server[half..];
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {half}-{}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        total - 1,
                        rest.len()
                    );
                    drop(stream.write_all(resp.as_bytes()));
                    drop(stream.write_all(rest));
                    drop(stream.flush());
                }
            }
        }
    });

    let app_dir = fixture_dir.path().join("Aiden Agent.app");
    let exe = app_dir.join("Contents/MacOS/aiden-desktop");
    let resources = app_dir.join("Contents/Resources");
    std::fs::create_dir_all(exe.parent().expect("parent")).expect("mkdir macos");
    std::fs::create_dir_all(&resources).expect("mkdir resources");
    std::fs::write(&exe, b"bin").expect("write exe");
    std::fs::write(resources.join("app-update.yml"), format!("provider: generic\nurl: {base}\n"))
        .expect("write app-update.yml");

    let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
    let probe = DesktopRuntimeProbe {
        platform: Platform::MacOs,
        arch: "arm64".into(),
        executable_path: exe,
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: None,
        app_dir: None,
        mount_info: None,
        uid: Some(501),
        #[cfg(unix)]
        linux_tools: None,
        #[cfg(unix)]
        dpkg_info_dir: None,
        #[cfg(unix)]
        system_uid: None,
    };

    let paths = app.paths().clone();
    let ui_sender = app.state().services.ui.clone();
    let updater = build_loopback_updater_from_probe(&paths, &env, ui_sender, &probe);
    app.h.update(|s, _| {
        s.services.updater = updater;
        s.sync();
    });
    app.pump();
    assert!(app.state().update_capabilities().app_updates);

    // 1. Trigger manual Check for Updates -> single persistent toast opens in Checking stage.
    app.h.update(|s, _| start_manual_check(s));
    app.pump();
    assert!(feed_seen_rx.recv_timeout(Duration::from_secs(3)).is_ok(), "loopback feed request must arrive");
    assert!(app.h.by_key(UPDATE_TOAST_KEY).is_some(), "persistent update progress toast must render");
    assert!(app.h.by_key(UPDATE_PILL_KEY).is_none(), "titlebar pill stays hidden while toast is open");
    assert_eq!(app.state().settings_ui.update_watch.phase, UpdateWatchPhase::ShowingToast { ticket: 1 });
    assert_eq!(app.state().settings_ui.update_watch.stage, UpdateToastStage::Checking);

    // 2. Repeat manual Check for Updates -> pulses existing toast, no duplicate toast or HTTP check.
    app.h.update(|s, _| start_manual_check(s));
    app.pump();
    assert_eq!(app.state().settings_ui.update_watch.phase, UpdateWatchPhase::ShowingToast { ticket: 1 });
    assert_eq!(app.state().settings_ui.update_watch.pulse_count, 1);
    assert!(app.state().settings_ui.update_watch.last_pulsed_ms.is_some());
    assert_eq!(feed_requests.load(Ordering::SeqCst), 1, "repeat click must not start a duplicate HTTP check");
    // Advancing clock past PULSE_DURATION_MS clears the pulse highlight via updates_ui::poll.
    app.advance_clock(PULSE_DURATION_MS as u64);
    assert!(
        app.state().settings_ui.update_watch.last_pulsed_ms.is_none(),
        "pulse highlight must clear back to p.popover after PULSE_DURATION_MS"
    );

    // 3. Release feed -> download streams first 50% -> toast shows MB progress + 3 pt bar.
    release_feed_tx.send(()).expect("release feed");
    assert!(half_sent_rx.recv_timeout(Duration::from_secs(3)).is_ok(), "first download chunk must be written");
    assert!(
        app.try_wait_until(3_000, &|a| {
            matches!(
                a.state().settings_ui.update_watch.stage,
                UpdateToastStage::Downloading { percent: Some(p), .. } if p >= 40.0
            )
        }),
        "watch must observe downloading progress"
    );
    assert!(app.h.by_key(UPDATE_TOAST_KEY).is_some());
    assert!(app.h.by_key(UPDATE_TOAST_PROGRESS_KEY).is_some(), "3 pt progress bar must render while downloading");
    assert!(
        app.role("progressbar", aiden_feature_settings::update_banner::copy::PROGRESS_LABEL).is_some(),
        "3 pt progress bar must expose accessible label"
    );

    // 4. Dismiss toast during download -> collapses into compact live titlebar pill ("Updating 50%").
    app.click_key(UPDATE_TOAST_DISMISS_KEY);
    assert!(app.h.by_key(UPDATE_TOAST_KEY).is_none(), "toast collapses when dismissed mid-download");
    assert!(app.h.by_key(UPDATE_PILL_KEY).is_some(), "compact titlebar pill must render when dismissed mid-download");
    let pill_label = app.state().settings_ui.update_watch.pill_label().expect("titlebar pill label while collapsed");
    assert!(pill_label.starts_with("Updating "), "expected live percent pill, got {pill_label:?}");
    assert!(rune::memo::region_warnings().is_empty(), "top bar pill must keep 0 region_warnings");

    // 5. Clicking the titlebar pill re-expands the persistent toast.
    app.click_key(UPDATE_PILL_KEY);
    assert!(app.h.by_key(UPDATE_TOAST_KEY).is_some(), "clicking pill must re-expand toast");
    assert!(app.h.by_key(UPDATE_PILL_KEY).is_none(), "pill hides once toast re-expands");

    // 6. Release remaining bytes -> settles to Ready with Restart now / Later + sidebar banner intact.
    release_rest_tx.send(()).expect("release rest");
    assert!(
        app.try_wait_until(3_000, &|a| {
            matches!(a.state().update_snapshot(), AppUpdateSnapshot::Ready { .. })
                && matches!(a.state().settings_ui.update_watch.stage, UpdateToastStage::Ready { .. })
        }),
        "updater and watch must reach Ready state"
    );
    assert!(app.h.by_key(UPDATE_TOAST_RESTART_KEY).is_some(), "Ready toast must offer Restart now");
    assert!(app.h.by_key(UPDATE_TOAST_LATER_KEY).is_some(), "Ready toast must offer Later");
    // Owner Q2: existing sidebar UpdateReadyBanner remains mounted and working.
    assert!(
        app.h.by_key(SIDEBAR_UPDATE_BANNER_KEY).is_some(),
        "existing sidebar UpdateReadyBanner must remain working"
    );

    // 7. Git-busy guard disables restart cleanly; clearing it lets Restart now arm post-exit handoff.
    app.h.update(|s, _| {
        s.environment_ui.git_busy = true;
        s.sync();
    });
    app.pump();
    assert!(app.is_disabled("button", "Restart now"), "git_busy must disable Restart now button");
    app.h.update(|s, _| aiden_desktop::updates_ui::restart_from_toast(s));
    app.pump();
    assert!(!update_quit_requested(app.state()), "git_busy must block restart");

    app.h.update(|s, _| {
        s.environment_ui.git_busy = false;
        s.sync();
    });
    app.pump();
    assert!(!app.is_disabled("button", "Restart now"), "clearing git_busy must re-enable Restart now");
    app.click_key(UPDATE_TOAST_RESTART_KEY);
    assert!(
        app.try_wait_until(3_000, &|a| update_quit_requested(a.state())),
        "clicking Restart now must arm protected post-exit update handoff and request quit"
    );
    assert!(post_exit_update_armed(app.state()), "post-exit update handoff must be armed");

    app.h.update(|s, _| s.services.updater.dispose());
    server.join().expect("server thread");
}

#[test]
fn source_build_manual_check_is_unavailable_with_zero_network() {
    let mut app = launched();
    assert!(!app.state().update_capabilities().app_updates, "source/dev test harness has updates disabled");

    app.h.update(|s, _| start_manual_check(s));
    app.pump();
    assert!(app.h.by_key(UPDATE_TOAST_KEY).is_some(), "manual check on source build shows Unavailable status in toast");
    assert_eq!(app.state().settings_ui.update_watch.stage, UpdateToastStage::Unavailable);
    assert!(app.h.by_key(UPDATE_PILL_KEY).is_none());

    // Dismissing terminal Unavailable closes completely to Idle (no pill).
    app.click_key(UPDATE_TOAST_DISMISS_KEY);
    assert!(app.h.by_key(UPDATE_TOAST_KEY).is_none());
    assert!(app.h.by_key(UPDATE_PILL_KEY).is_none());
    assert_eq!(app.state().settings_ui.update_watch.phase, UpdateWatchPhase::Idle);
}

#[test]
fn whats_new_dialog_shows_once_per_version_bump_and_skips_dev_and_onboarding() {
    let mut app = launched();

    // Completing onboarding on a fresh profile does not pop What's New and automatically seeds
    // lastSeenWhatsNewVersion with the installed version.
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_none());
    let seeded_after_onboarding = aiden_desktop::ui_state::load(app.state())
        .get(LAST_SEEN_WHATS_NEW_VERSION_KEY)
        .and_then(Value::as_str)
        .map(str::to_owned);
    assert_eq!(
        seeded_after_onboarding.as_deref(),
        Some(app.state().env.version.as_str()),
        "completing onboarding on a fresh profile must seed lastSeenWhatsNewVersion automatically"
    );

    // Clear saved key to test a fresh non-onboarding launch on 0.71.0 -> NO manual seeding:
    // launch on 0.71.0 stays silent AND seeds "0.71.0", so upgrading to 0.72.0 opens What's New.
    app.h.update(|s, _| {
        aiden_desktop::ui_state::remove(s, LAST_SEEN_WHATS_NEW_VERSION_KEY);
        maybe_open_whats_new_for_version(s, "0.71.0");
    });
    app.pump();
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_none(), "fresh install on 0.71.0 must not open What's New");
    let baseline = aiden_desktop::ui_state::load(app.state())
        .get(LAST_SEEN_WHATS_NEW_VERSION_KEY)
        .and_then(Value::as_str)
        .map(str::to_owned);
    assert_eq!(baseline.as_deref(), Some("0.71.0"), "fresh stable launch must seed baseline version");

    // Subsequent launch after upgrading to 0.72.0 opens What's New with ZERO manual seeding.
    app.h.update(|s, _| maybe_open_whats_new_for_version(s, "0.72.0"));
    app.pump();
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_some(), "version bump must open What's New modal");
    assert!(app.h.by_key(DISMISS_BUTTON_KEY).is_some(), "What's New modal must render primary dismiss button");

    // Pressing Escape dismisses and persists lastSeenWhatsNewVersion = "0.72.0".
    app.press("Escape");
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_none(), "Escape must dismiss What's New modal");
    let persisted = aiden_desktop::ui_state::load(app.state())
        .get(LAST_SEEN_WHATS_NEW_VERSION_KEY)
        .and_then(Value::as_str)
        .map(str::to_owned);
    assert_eq!(persisted.as_deref(), Some("0.72.0"), "dismiss must persist lastSeenWhatsNewVersion");

    // Second launch on 0.72.0 does NOT reopen (show-once).
    app.h.update(|s, _| maybe_open_whats_new_for_version(s, "0.72.0"));
    app.pump();
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_none(), "What's New must not show twice for the same version");

    // Enter key also dismisses and persists.
    app.h.update(|s, _| {
        aiden_desktop::ui_state::remove(s, LAST_SEEN_WHATS_NEW_VERSION_KEY);
        maybe_open_whats_new_for_version(s, "0.71.0");
        maybe_open_whats_new_for_version(s, "0.72.0");
    });
    app.pump();
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_some());
    app.press("Enter");
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_none(), "Enter must dismiss What's New modal");

    // Skipped on dev / prerelease versions (neither opens nor seeds).
    app.h.update(|s, _| {
        aiden_desktop::ui_state::remove(s, LAST_SEEN_WHATS_NEW_VERSION_KEY);
        maybe_open_whats_new_for_version(s, "0.0.0");
        maybe_open_whats_new_for_version(s, "0.72.0-beta.1");
        maybe_open_whats_new_for_version(s, "0.72.0-dev");
    });
    app.pump();
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_none(), "dev and prerelease versions must skip What's New");
    assert!(
        aiden_desktop::ui_state::load(app.state()).get(LAST_SEEN_WHATS_NEW_VERSION_KEY).is_none(),
        "dev and prerelease versions must not seed lastSeenWhatsNewVersion"
    );

    // Skipped while first-run onboarding is open (neither opens nor seeds).
    app.h.update(|s, _| {
        s.onboarding_ui.open = true;
        maybe_open_whats_new_for_version(s, "0.72.0");
    });
    app.pump();
    assert!(app.h.by_key(WHATS_NEW_DIALOG_KEY).is_none(), "first-run onboarding must skip What's New");
    assert!(
        aiden_desktop::ui_state::load(app.state()).get(LAST_SEEN_WHATS_NEW_VERSION_KEY).is_none(),
        "onboarding launch must not seed lastSeenWhatsNewVersion while open"
    );
}
