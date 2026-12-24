//! rust-only (main/index.ts:2110 `continueApplicationQuit`, 1750 `requestApplicationQuit`): Restart to
//! update asks what every quit asks, and a restart that is called off installs nothing later.

use aiden_desktop::environment_ui::{FILE_EDITOR_KEY, FILE_REFRESH_KEY};
use aiden_e2e::E2E_ASSISTANT_RESPONSE;
use aiden_shell::host::TopBarToolTab;
use aiden_shell::top_bar::tool_button_key;

use super::*;

const CLOSE_DIALOG: &str = "images-close-dialog";

/// The app with a downloaded update and its toast open. The feed is on the loopback.
fn with_an_update_ready() -> (AppHarness, tempfile::TempDir) {
    with_an_update_for(launched())
}

pub(super) fn with_an_update_for(mut app: AppHarness) -> (AppHarness, tempfile::TempDir) {
    let fixture = tempfile::tempdir().expect("tempdir");
    let mut archive = vec![0x42u8; 4 * 1024];
    archive[..4].copy_from_slice(b"PK\x05\x06");
    let feed = fixture.path().join("feed");
    std::fs::create_dir_all(&feed).expect("feed folder");
    std::fs::write(feed.join("Aiden-Agent-9.9.9-arm64-mac.zip"), &archive).expect("archive");
    let yaml = aiden_updater::feed::prepare_mac_update_feed(&feed, "arm64", "9.9.9", false).expect("feed");
    let yaml = std::fs::read(yaml).expect("read the feed");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request = String::new();
            reader.read_line(&mut request).ok();
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|read| read > 2) {
                header.clear();
            }
            let head = if request.contains("latest-mac.yml") {
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}", yaml.len())
            } else {
                let (last, total) = (archive.len() - 1, archive.len());
                format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{last}/{total}\r\nContent-Length: {total}"
                )
            };
            let body = if request.contains("latest-mac.yml") { &yaml } else { &archive };
            stream.write_all(format!("{head}\r\nConnection: close\r\n\r\n").as_bytes()).ok();
            stream.write_all(body).ok();
        }
    });

    let bundle = fixture.path().join("Aiden Agent.app/Contents");
    let executable_path = bundle.join("MacOS/aiden-desktop");
    std::fs::create_dir_all(bundle.join("MacOS")).expect("bundle");
    std::fs::create_dir_all(bundle.join("Resources")).expect("bundle");
    std::fs::write(&executable_path, b"bin").expect("executable");
    std::fs::write(bundle.join("Resources/app-update.yml"), format!("provider: generic\nurl: {base}\n")).expect("yml");
    let probe = DesktopRuntimeProbe {
        platform: Platform::MacOs,
        arch: "arm64".into(),
        executable_path,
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
    let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
    let updater =
        build_loopback_updater_from_probe(&app.paths().clone(), &env, app.state().services.ui.clone(), &probe);
    app.h.update(|s, _| {
        s.services.updater = updater;
        start_manual_check(s);
    });
    app.wait_until("the downloaded update", |a| a.h.by_key(UPDATE_TOAST_RESTART_KEY).is_some());
    (app, fixture)
}

fn nothing_is_armed(app: &AppHarness) -> bool {
    !update_quit_requested(app.state())
        && !post_exit_update_armed(app.state())
        && !app.state().services.quit.is_committed()
}

#[test]
fn restart_asks_about_an_unsaved_file_and_works_again_after_no() {
    let (mut app, _fixture) = with_an_update_ready();
    std::fs::write(app.workspace_dir().join("notes.txt"), "remember the milk").expect("notes");
    app.send("Hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.click_key(&tool_button_key(TopBarToolTab::Files));
    app.click_key(FILE_REFRESH_KEY);
    app.click_button("notes.txt");
    app.fill(FILE_EDITOR_KEY, "remember the bread");

    app.click_key(UPDATE_TOAST_RESTART_KEY);
    app.wait_until("the question", |a| a.role("alertdialog", "Discard unsaved edits?").is_some());
    assert!(!app.state().services.quit.is_committed(), "Aiden does not quit over the edit");
    app.click_key(&format!("{CLOSE_DIALOG}-cancel"));
    app.wait_until("the question to close", |a| a.h.by_key(CLOSE_DIALOG).is_none());
    assert!(nothing_is_armed(&app), "a later quit does not restart into the update");
    assert_eq!(app.state().environment_ui.file_editor.text, "remember the bread", "the edit is still there");

    app.wait_until("Restart to work again", |a| !a.is_disabled("button", "Restart now"));
    app.click_key(UPDATE_TOAST_RESTART_KEY);
    app.wait_until("the question again", |a| a.h.by_key(CLOSE_DIALOG).is_some());
    app.click_key(&format!("{CLOSE_DIALOG}-confirm"));
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
    assert!(post_exit_update_armed(app.state()), "the update installs once Aiden is gone");
}

/// `prepareComputerUseForQuit` failed: Aiden stays open, and its Restart button is not left dead.
#[cfg(target_os = "macos")]
#[test]
fn restart_works_again_after_a_quit_that_could_not_be_saved() {
    let (mut app, _fixture) = with_an_update_ready();
    let settings = app.paths().user_data.join("settings.json");
    // Finder's "Locked": the file still reads, but nothing can take its place.
    let locked = |flag: &str| {
        let status = std::process::Command::new("/usr/bin/chflags").arg(flag).arg(&settings).status();
        assert!(status.expect("run chflags").success(), "chflags {flag}");
    };
    app.h.update(|s, _| {
        let on = s.services.stores.settings.mutate(|document| {
            let settings = document.as_object_mut().and_then(|root| root.get_mut("settings")?.as_object_mut());
            settings.expect("saved settings").insert("computerUseEnabled", Value::Bool(true));
            Ok(())
        });
        on.expect("Computer Use on");
    });
    locked("uchg");
    app.h.update(|s, _| assert!(s.services.computer_use.set_enabled(false).is_err(), "the switch is not saved"));
    app.click_key(UPDATE_TOAST_RESTART_KEY);
    app.wait_until("the reason", |a| {
        a.has_text("Aiden is still open because Computer Use settings could not be saved.")
    });
    locked("nouchg");
    assert!(nothing_is_armed(&app));

    app.click_key(UPDATE_TOAST_RESTART_KEY);
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
    assert!(post_exit_update_armed(app.state()));
}
