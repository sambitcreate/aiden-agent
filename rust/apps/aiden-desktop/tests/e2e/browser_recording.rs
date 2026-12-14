//! Rust-only (Electron records through a hidden `MediaRecorder` window; TS has no e2e twin): the
//! agent's `browser_recording_start` / `browser_recording_stop` record a real page through the
//! bundled CEF engine (it encodes the tab's painted frames as H.264, `video/mp4;codecs=avc1.42E01E`,
//! service.ts's first choice) and the desktop saves the video as
//! `<userData>/browser/recordings/recording-<uuid>.mp4` (0600), as `stopRecording` in
//! `main/services/browser/service.ts` does.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, json};

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine`",
        path.display()
    );
    path
}

/// A loopback page whose red box keeps moving, so every frame differs.
fn spawn_page_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 2048];
            drop(stream.read(&mut buf));
            let body = "<!doctype html><title>Recording fixture</title><body style='margin:0'>\
                <div id='box' style='width:80px;height:80px;background:red'></div><script>let x = 0; \
                setInterval(() => { x = (x + 12) % 400; box.style.marginLeft = x + 'px'; }, 40);</script></body>";
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    port
}

fn tool(name: &str, tab_id: &str) -> ScriptedCall {
    let mut o = Object::new();
    o.insert("tabId", json!(tab_id));
    ScriptedCall { name: name.to_owned(), arguments: o }
}

fn page_title(app: &AppHarness, tab_id: &str) -> String {
    let value = app.h.state().services.browser.engine().interact(
        tab_id,
        "evaluate",
        serde_json::json!({ "expression": "document.title" }),
    );
    value.ok().and_then(|v| v.get("value").and_then(serde_json::Value::as_str).map(str::to_owned)).unwrap_or_default()
}

#[cfg(target_os = "macos")]
#[test]
fn the_agent_records_a_real_page_and_the_video_is_saved_in_browser_recordings() {
    use std::os::unix::fs::PermissionsExt;
    let port = spawn_page_server();
    let url = format!("http://127.0.0.1:{port}/");
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let ws = app.h.state().active_browser_workspace_id();
    let tab_id = app
        .h
        .state()
        .services
        .browser
        .create_tab(aiden_browser::engine::UserAction::explicit(), &ws, Some(&url), None, None, true)
        .expect("open the loopback page")
        .tab_id
        .expect("tab id");
    // Ask pins the page's document revision, so the agent acts on a page that has finished loading
    // (a load that commits after Ask is a navigation the approval refuses, as in TS).
    assert!(
        app.try_wait_until(30_000, &|a| page_title(a, &tab_id) == "Recording fixture"),
        "the real engine loads the loopback page"
    );

    let prompt = "Record the page.";
    let handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            // The `browser` gateway discloses the browser tools first (`browserDiscovery`).
            calls: vec![
                ScriptedCall { name: "browser".to_owned(), arguments: Object::new() },
                tool("browser_recording_start", &tab_id),
                tool("browser_recording_stop", &tab_id),
            ],
            final_text: "Recorded it.".to_owned(),
        })
        .expect("enqueue the recording scenario");
    app.send(prompt);
    app.wait_for_reply("Recorded it.");
    let state = handle.state();
    assert_eq!(state.error, None);
    assert_eq!(
        state.issued_tool_names,
        vec!["browser".to_owned(), "browser_recording_start".to_owned(), "browser_recording_stop".to_owned()]
    );
    let (_, started) = state.results.get(1).cloned().expect("start result");
    assert!(aiden_json::to_string(&started).contains(r#"\"recording\":true"#), "{started:?}");

    // The model hears the saved file: id, path, type, duration and size.
    let (_, stopped) = state.results.last().cloned().expect("stop result");
    let text = aiden_json::to_string(&stopped);
    let folder = app.paths().user_data.join("browser").join("recordings");
    let files: Vec<std::path::PathBuf> =
        std::fs::read_dir(&folder).expect("recordings folder").map(|e| e.expect("entry").path()).collect();
    assert_eq!(files.len(), 1, "one saved recording in {}", folder.display());
    let file = &files[0];
    let name = file.file_name().and_then(|n| n.to_str()).expect("file name");
    let id = name.strip_suffix(".mp4").expect("an MP4 recording");
    assert!(aiden_browser::recordings::is_browser_recording_id(id), "TS recording id form: {id}");
    assert!(text.contains(id), "the result names the recording: {text}");
    assert!(text.contains("video/mp4"), "{text}");
    let bytes = std::fs::read(file).expect("read recording");
    assert_eq!(&bytes[4..8], b"ftyp", "an MP4 (ftyp) file");
    assert!(bytes.len() > 200, "the video holds encoded frames ({} bytes)", bytes.len());
    assert_eq!(std::fs::metadata(file).expect("meta").permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&folder).expect("meta").permissions().mode() & 0o777, 0o700);
    // The stored file reads back through the playback path the recording card uses.
    let (mime, read) =
        aiden_browser::recordings::read_browser_recording(&app.paths().user_data, id).expect("readable recording");
    assert_eq!(mime, aiden_browser::recordings::BrowserRecordingMimeType::Mp4);
    assert_eq!(read, bytes);
    // The tab is no longer recording.
    let tab = app.h.state().services.browser.get_state(&ws).tabs.into_iter().find(|t| t.id == tab_id).expect("tab");
    assert!(!tab.recording);
}
