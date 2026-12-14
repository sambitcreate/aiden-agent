//! port-of: tests/e2e/browser.spec.ts
//!
//! The two recording cases, through the bundled CEF engine (ephemeral profile). Electron's
//! MediaRecorder writes `video/mp4;codecs=avc1.42E01E`; CEF ships no H.264, so the engine encodes
//! the tab's painted frames with AVFoundation (`mp4_writer`, VideoToolbox H.264). TS decodes the
//! saved MP4 in the renderer's `<video>`; the desktop's player is AVFoundation, so here the same
//! bytes are decoded by AVFoundation (Rune's `ThumbnailRequest`, `AVAssetImageGenerator`), the
//! decoder the recording card's player and the phones use. TS's `command(record_start, fps: 10)`
//! is `BrowserService::set_recording_with_fps`, the service call behind `browser:command`.

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::{SidecarBrowserEngine, UserAction};
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::{ScriptedCall, ToolScenario};

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

fn launch() -> AppHarness {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app
}

fn ws(app: &AppHarness) -> String {
    app.h.state().active_browser_workspace_id()
}

/// `video.onloadeddata` → `{ videoWidth, videoHeight }`: AVFoundation decodes the first frame.
fn decoded_size(path: &std::path::Path) -> (u32, u32) {
    let thumbnails = rune::ThumbnailRequest::new(path.to_path_buf()).at(0.0).start();
    thumbnails.wait();
    let frame = thumbnails.frame(0).expect("a decoded frame");
    assert_eq!(frame.error(), None, "Recorded MP4 could not be decoded.");
    frame.size().expect("Recorded MP4 did not decode a video frame.")
}

/// ts: browser recording produces a real bounded MP4 that every client can play
#[test]
fn browser_recording_produces_a_real_bounded_mp4_that_every_client_can_play() {
    let app = launch();
    let service = Arc::clone(&app.h.state().services.browser);
    let workspace = ws(&app);
    let opened = service.create_tab(UserAction::explicit(), &workspace, None, None, None, true).expect("create");
    let tab_id = opened.state.active_tab_id.clone().expect("active tab");
    for _cycle in 0..3 {
        service.set_recording_with_fps(&workspace, &tab_id, true, Some(10)).expect("record_start");
        let recording = service.get_state(&workspace).tabs.iter().find(|t| t.id == tab_id).map(|t| t.recording);
        assert_eq!(recording, Some(true));
        let (_, stopped) = service.set_recording_with_fps(&workspace, &tab_id, false, None).expect("record_stop");
        let stopped = stopped.expect("record_stop returns the recording");
        // H.264 MP4 plays on the phones as well as here; WebM is only the fallback.
        assert_eq!(stopped.mime_type, "video/mp4");
        assert!(stopped.path.ends_with(".mp4"), "{}", stopped.path);
        let bytes = std::fs::read(&stopped.path).expect("read the recording");
        assert_eq!(std::str::from_utf8(&bytes[4..8]).expect("ascii"), "ftyp");
        assert_eq!(stopped.size_bytes, bytes.len() as u64);
        let (width, height) = decoded_size(std::path::Path::new(&stopped.path));
        assert!(width > 0);
        assert!(height > 0);
    }
    service.close_tab(&workspace, &tab_id).expect("close");
}

fn call(name: &str, args: aiden_json::Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: args.as_object().cloned().unwrap_or_default() }
}

/// `/^Browser recording, \d+:\d\d$/u`.
fn is_card_title(name: &str) -> bool {
    name.strip_prefix("Browser recording, ").and_then(|rest| rest.split_once(':')).is_some_and(|(m, s)| {
        !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()) && s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())
    })
}

/// `/\d+:\d\d · \d+(\.\d)? (KB|MB)/u`.
fn is_duration_and_size(text: &str) -> bool {
    let Some((duration, size)) = text.split_once(" · ") else { return false };
    let Some((amount, unit)) = size.split_once(' ') else { return false };
    let amount_ok = match amount.split_once('.') {
        Some((whole, tenth)) => {
            !whole.is_empty()
                && whole.bytes().all(|b| b.is_ascii_digit())
                && tenth.len() == 1
                && tenth.bytes().all(|b| b.is_ascii_digit())
        }
        None => !amount.is_empty() && amount.bytes().all(|b| b.is_ascii_digit()),
    };
    is_card_title(&format!("Browser recording, {duration}")) && amount_ok && matches!(unit, "KB" | "MB")
}

/// ts: an agent's browser recording shows in the chat and plays there
#[test]
fn an_agents_browser_recording_shows_in_the_chat_and_plays_there() {
    let mut app = launch();
    let folder = app.workspace_dir().join("recorded");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("index.html"), "<!doctype html><title>Recorded page</title><h1>Recorded</h1>")
        .expect("write the page");
    let prompt = "Record the recorded page for me.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", aiden_json::json!({})),
                call("browser_open", aiden_json::json!({ "path": "recorded/index.html", "reuseExistingTab": false })),
                call("browser_recording_start", aiden_json::json!({})),
                call("browser_recording_stop", aiden_json::json!({})),
            ],
            final_text: "Here is the recording.".to_owned(),
        })
        .expect("enqueue the recording scenario");
    app.send_with_button(prompt);
    app.wait_for_reply("Here is the recording.");
    assert_eq!(scenario.state().error, None);
    if app.button("Close environment panel").is_some() {
        app.click_button("Close environment panel");
    }

    app.wait_until("the recording card", |a| a.all("region").iter().any(|n| n.name().is_some_and(is_card_title)));
    let card = app.all("region").into_iter().find(|n| n.name().is_some_and(is_card_title)).expect("the card");
    let card_path = card.info.path.clone();
    let prefix = format!("{card_path}/");
    assert!(
        app.h
            .elements()
            .iter()
            .any(|e| e.path.starts_with(&prefix) && !e.inert && e.text.as_deref().is_some_and(is_duration_and_size)),
        "the card shows its duration and size"
    );
    // Playwright's click auto-waits until the target is visible, stable (the same box on two
    // frames) and receives events. Play is one-shot, so a click aimed at a box the transcript is
    // still laying out would miss it for good.
    let play_button = |a: &AppHarness| {
        a.within(&card_path, "button").into_iter().find(|n| n.name() == Some("Play")).filter(|n| a.hittable(n))
    };
    let last = std::cell::Cell::new(None);
    app.wait_until("the card's Play button to take clicks", |a| {
        let rect = play_button(a).map(|n| n.info.rect);
        let stable = rect.is_some() && rect == last.get();
        last.set(rect);
        stable
    });
    let play = play_button(&app).expect("the card's Play button");
    app.h.click_node(&play);
    app.pump();
    let card_name = card.name().expect("card name").to_owned();
    app.wait_until("the card's video", |a| !a.within(&card_path, "figure").is_empty());
    assert_eq!(app.within(&card_path, "figure")[0].name(), Some(card_name.as_str()));
    // The card hands the player this Mac's own MP4, and it decodes a frame.
    let src = app
        .h
        .state()
        .browser
        .recordings
        .get(&recording_id(&app))
        .and_then(|card| match &card.playback {
            aiden_feature_browser::recording::RecordingPlayback::Ready { src } => Some(src.clone()),
            _ => None,
        })
        .expect("the card is ready to play");
    assert!(src.ends_with(".mp4"), "{src}");
    let (width, _) = decoded_size(std::path::Path::new(&src));
    assert!(width > 0);
    snap_light_dark(&mut app, "browser-recording-card");
}

/// Light and dark snapshots of the app (scratch profile) when `AIDEN_SNAP_DIR` is set.
fn snap_light_dark(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    std::fs::create_dir_all(&dir).expect("snap dir");
    for (mode, suffix) in [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")] {
        app.h.update(move |s, _| {
            let mut cfg = s.appearance.clone();
            cfg.mode = mode;
            drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
        });
        app.advance_clock(600);
        app.pump();
        drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}-{suffix}.png"))));
    }
    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.mode = aiden_theme::AppearanceMode::Light;
        drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
    });
    app.pump();
}

/// The one saved recording's id (`recording-<uuid>`).
fn recording_id(app: &AppHarness) -> String {
    let folder = app.paths().user_data.join("browser").join("recordings");
    let mut ids: Vec<String> = std::fs::read_dir(&folder)
        .expect("recordings folder")
        .filter_map(|e| e.ok()?.path().file_stem()?.to_str().map(str::to_owned))
        .collect();
    assert_eq!(ids.len(), 1, "one saved recording");
    ids.remove(0)
}
