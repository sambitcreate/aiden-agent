//! port-of: tests/e2e/inline-visuals.spec.ts
//!
//! Case 1 runs end to end against the real desktop app (`AppHarness`): `render_ui` and
//! `render_artifact` go through the real Pi runtime, and the test checks inline rendering, the
//! interactive Tabs, the follow-up confirmation, the HTML visual's live sandboxed guest page (an
//! offline tab of the real bundled CEF engine, injected with `SidecarBrowserEngine::with_binary`
//! since the e2e harness turns engine discovery off), both offscreen PNG snapshots (the HTML one
//! through the same engine's `--html-snapshot` worker), and the restored native visual after a
//! relaunch. The last-margin case also runs on the real engine.
//!
//! Deviations (docs/plans/rust-rune-port/transcript.md §5.3): the wide-breakout geometry and the
//! design-mode tail are v0.6 (design mode). The runaway case and the request-contract case use a stub sidecar process (below) so
//! they can count and inspect the one-shot workers.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use base64::Engine as _;

const MARKUP: &str = r#"<Visual title="Plan options" state={{plan: "team"}}>
  <Tabs bind="plan" label="Plan" options={[{value:"solo",label:"Solo"},{value:"team",label:"Team"}]} />
  <If test={$plan == "solo"}><Stat label="Price" value={12} format="currency" /></If>
  <If test={$plan == "team"}><Stat label="Price" value={60} format="currency" /></If>
  <Button variant="accent" action={sendPrompt("Start the " + $plan + " plan")}>Choose plan</Button>
</Visual>"#;

const HTML: &str = r#"<div style="padding:12px"><h2 style="margin:0">Weekly total</h2><p>1,460 users</p></div>"#;

/// An image's bytes: inline in older chats, otherwise from its file beside the chats.
fn stored_image_data(root: &std::path::Path, attachment: &Value) -> Vec<u8> {
    if let Some(data) = attachment.get("data").and_then(Value::as_str) {
        return base64::engine::general_purpose::STANDARD.decode(data).expect("base64 image data");
    }
    let sha = attachment.get("sha256").and_then(Value::as_str).expect("image sha256");
    std::fs::read(root.join("chats").join("images").join(&sha[..2]).join(sha)).expect("stored image file")
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n", "valid PNG header");
    (
        u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
    )
}

fn latest_assistant(app: &AppHarness) -> Option<Value> {
    let index_path = app.paths().user_data.join("chats").join("index.json");
    let metas = aiden_e2e::read_optional_json(&index_path)?;
    let arr = metas.as_array()?;
    for meta in arr {
        if meta.get("botId").is_some() || meta.get("workspaceId").and_then(Value::as_str) == Some("assistant") {
            continue;
        }
        let Some(id) = meta.get("id").and_then(Value::as_str) else { continue };
        let chat_path = app.paths().user_data.join("chats").join(format!("{id}.json"));
        let Some(chat) = aiden_e2e::read_optional_json(&chat_path) else { continue };
        let Some(msgs) = chat.get("messages").and_then(Value::as_array) else { continue };
        if let Some(assistant) = msgs.iter().rev().find(|m| {
            m.get("role").and_then(Value::as_str) == Some("assistant")
                && (m.get("uiVisuals").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                    || m.get("htmlArtifacts").and_then(Value::as_array).is_some_and(|a| !a.is_empty()))
        }) {
            return Some(assistant.clone());
        }
    }
    None
}

/// ts: a reply draws native and HTML visuals inline, and both get snapshots for phones
#[test]
fn a_reply_draws_native_and_html_visuals_inline_and_both_get_snapshots_for_phones() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));

    let prompt = "Inline visuals scenario: show my plan options and weekly total.";
    let mut ui_args = Object::new();
    ui_args.insert("title", json!("Plan options"));
    ui_args.insert("markup", json!(MARKUP));
    let mut html_args = Object::new();
    html_args.insert("title", json!("Weekly total"));
    html_args.insert("layout", json!("wide"));
    html_args.insert("html", json!(HTML));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                ScriptedCall { name: "render_ui".to_owned(), arguments: ui_args },
                ScriptedCall { name: "render_artifact".to_owned(), arguments: html_args },
            ],
            final_text: "Here are your plan options and weekly total.".to_owned(),
        })
        .expect("enqueue inline visuals scenario");

    app.send(prompt);
    app.wait_for_reply("Here are your plan options and weekly total.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["render_ui".to_owned(), "render_artifact".to_owned()]);
    // A visual's local state changed while it is still streaming resets when the reply settles,
    // so wait for generation to finish before interacting with it.
    app.wait_until("Stop generating hidden", |a| a.button("Stop generating").is_none());

    // The native visual draws with Aiden's components and works without the model.
    app.wait_until("Plan options figure visible", |a| a.role("figure", "Plan options").is_some());
    app.wait_until("team price $60.00", |a| a.has_text("$60.00"));
    app.click_role("tab", "Solo");
    app.wait_until("solo price $12.00", |a| a.has_text("$12.00"));
    assert!(!app.has_text("$60.00"), "the Team branch is gone once Solo is chosen");
    // A follow-up waits for the user's confirmation.
    let requests_before = app.provider.requests().len();
    app.click_button("Choose plan");
    app.wait_until("follow-up group", |a| a.role("group", "Follow-up suggested by Plan options").is_some());
    assert!(app.has_text_containing("Start the solo plan"), "the follow-up quotes the evaluated prompt");
    assert_eq!(app.provider.requests().len(), requests_before, "an unconfirmed follow-up never reaches the model");

    // The HTML visual renders in its sandboxed frame: the guest page (`iframe[title]`) is on
    // screen, painted by its offline engine tab, and its bridge reported the content height.
    app.wait_until("Weekly total figure", |a| a.role("figure", "Weekly total").is_some());
    app.wait_until("the Weekly total guest page", |a| a.role("document", "Weekly total").is_some());
    let media = {
        let mut found = None;
        app.h.update(|s, _| {
            found = s
                .transcript_ui
                .html_frames
                .frames
                .iter()
                .find(|(_, f)| f.title == "Weekly total")
                .map(|(m, _)| m.clone());
        });
        found.expect("a mounted Weekly total frame")
    };
    app.wait_until("the guest tab paints", |a| {
        let state = a.h.state();
        state.html_guests.tab_id(&media).is_some_and(|tab| state.services.browser.latest_frame(tab).is_some())
    });
    app.wait_until("the guest bridge reports its height", |a| {
        a.h.state().transcript_ui.html_frames.frames.get(&media).is_some_and(|f| {
            f.settled_artifact_id.as_deref() == Some(f.artifact_id.as_str()) && (f.height - 160.0).abs() > 0.5
        })
    });
    let guest = app.role("document", "Weekly total").expect("guest page");
    assert!(guest.info.rect[2] > 0.0 && guest.info.rect[3] > 0.0, "the guest page is visible");

    // Both visuals get snapshot images, stored as reserved attachments: the native one drawn by
    // Rune offscreen, the HTML one by the real browser engine's one-shot `--html-snapshot` worker.
    let watch = aiden_e2e::Stopwatch::start();
    let snapshot_count = |a: &AppHarness| {
        latest_assistant(a).and_then(|m| m.get("visualSnapshots").and_then(Value::as_array).map(Vec::len))
    };
    while !watch.passed(std::time::Duration::from_secs(30)) && snapshot_count(&app) != Some(2) {
        app.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(50));
    }
    assert_eq!(snapshot_count(&app), Some(2), "both visuals get snapshots");
    let message = latest_assistant(&app).expect("persisted assistant message with visuals");
    let snaps = message.get("visualSnapshots").and_then(Value::as_array).expect("visualSnapshots");
    let attachments = message.get("attachments").and_then(Value::as_array).expect("attachments");
    for snap in snaps {
        let att_id = snap.get("attachmentId").and_then(Value::as_str).expect("attachmentId");
        let att = attachments
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(att_id))
            .expect("snapshot attachment");
        assert_eq!(att.get("kind").and_then(Value::as_str), Some("image"));
        assert_eq!(att.get("mimeType").and_then(Value::as_str), Some("image/png"));
        let (w, h) = png_size(&stored_image_data(&app.paths().user_data, att));
        assert!(w >= 720, "snapshot width {w} >= 720");
        assert!(h > 64, "snapshot height {h} > 64");
    }
    // The desktop never shows the snapshot as a second image.
    assert!(app.role("img", "Plan options").is_none(), "no snapshot image in the transcript");
    assert!(
        !app.h
            .elements()
            .iter()
            .any(|e| e.role == "img" && e.label.as_deref().is_some_and(|l| l.contains("Plan options"))),
        "no image named after the visual"
    );

    // Move these real visuals into older history and relaunch.
    let user_data = app.paths().user_data.clone();
    // The later history is newer than anything the app wrote, on the app's own (fake) clock.
    let mut later_at = 0.0;
    app.h.update(|s, _| later_at = aiden_core::Clock::now_ms(&*s.env.clock) as f64 + 60_000.0);
    let mut reopened = app.relaunch_with(|_| {
        let metas = aiden_e2e::read_optional_json(&user_data.join("chats").join("index.json")).expect("chat index");
        let meta = metas
            .as_array()
            .expect("index array")
            .iter()
            .find(|m| m.get("botId").is_none() && m.get("workspaceId").and_then(Value::as_str) != Some("assistant"))
            .expect("the chat")
            .clone();
        let file = user_data.join("chats").join(format!("{}.json", meta.get("id").and_then(Value::as_str).unwrap()));
        let mut chat = aiden_e2e::read_optional_json(&file).expect("chat file");
        let now = later_at;
        if let Some(Value::Array(messages)) = chat.as_object_mut().and_then(|o| o.get_mut("messages")) {
            for i in 0..64 {
                let mut m = Object::new();
                m.insert("id", json!(format!("later-{i}")));
                m.insert("role", json!(if i % 2 == 1 { "assistant" } else { "user" }));
                m.insert("content", json!(format!("Later history {i}.")));
                m.insert("createdAt", json!(now + f64::from(i)));
                messages.push(Value::Object(m));
            }
        }
        std::fs::write(&file, aiden_json::to_string(&chat)).expect("write chat");
    });
    reopened.resize((1800.0, 1100.0));
    reopened.wait_until("the reopened chat shows its newest history", |a| a.has_text("Later history 63."));
    // `scrollIntoViewIfNeeded`: scroll the older history up until the restored visuals draw.
    for _ in 0..80 {
        if reopened.role("figure", "Plan options").is_some() && reopened.role("figure", "Weekly total").is_some() {
            break;
        }
        reopened.h.wheel(aiden_feature_transcript::list::SCROLL_KEY, 600.0);
        reopened.pump();
    }
    reopened.wait_until("restored Plan options", |a| a.role("figure", "Plan options").is_some());
    reopened.wait_until("restored Weekly total", |a| a.role("figure", "Weekly total").is_some());
    // Bring the restored native visual's tabs clear of the top bar and the composer.
    for _ in 0..40 {
        let Some(tab) = reopened.role("tab", "Team") else { break };
        let top = tab.info.rect[1];
        let height = 1100.0; // the window was resized to 1800×1100 above
        if reopened.hittable(&tab) && top > 160.0 && top < height - 260.0 {
            break;
        }
        reopened.h.wheel(aiden_feature_transcript::list::SCROLL_KEY, if top <= 160.0 { 200.0 } else { -200.0 });
        reopened.pump();
    }
    reopened.click_role("tab", "Team");
    reopened.wait_until("restored team price $60.00", |a| a.has_text("$60.00"));
}

// ---------------------------------------------------------------------------
// HTML visual snapshots through the browser sidecar protocol (v0.4)
//
// The stub-sidecar tests stand a tiny `/bin/sh` process in for the engine binary and drive the
// REAL production path: `visual_snapshots::capture_html` builds the offline guest document,
// `SidecarBrowserEngine::capture_html_snapshot` spawns the one-shot `--html-snapshot` worker,
// enforces the 6 s timeout and kills a hung worker. The stub lets them inspect each request and
// prove each worker pid is gone; the layout case below runs on the real bundled engine.
// ---------------------------------------------------------------------------

/// A stand-in for `aiden-browser-sidecar --html-snapshot`: logs each request line and its pid,
/// hangs forever (until killed) on a guest that spins in `while (true)`, and otherwise answers
/// with a fixed PNG of `width`x`height`.
struct StubSidecar {
    dir: tempfile::TempDir,
}

impl StubSidecar {
    fn new(width: u32, height: u32) -> Self {
        Self::starting(width, height, "")
    }

    /// The shell commands `start` run before the worker says its browser is up.
    fn starting(width: u32, height: u32, start: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("stub sidecar dir");
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba([0x0b, 0x7d, 0xe5, 0xff]));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).expect("encode png");
        let response = json!({
            "pngBase64": base64::engine::general_purpose::STANDARD.encode(&png),
            "width": width,
            "height": height,
        });
        std::fs::write(dir.path().join("response.json"), format!("{}\n", aiden_json::to_string(&response)))
            .expect("write response");
        let d = dir.path().display();
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = \"--html-snapshot\" ] || exit 2\necho $$ >> '{d}/pids.log'\nIFS= read -r line\nprintf '%s\\n' \"$line\" >> '{d}/requests.log'\n{start}\necho '{{\"browserUp\":true}}'\ncase \"$line\" in\n  *'while (true)'*) exec sleep 60 ;;\nesac\ncat '{d}/response.json'\n"
        );
        let bin = dir.path().join("aiden-browser-sidecar");
        std::fs::write(&bin, script).expect("write stub");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod stub");
        Self { dir }
    }

    fn engine(&self) -> std::sync::Arc<aiden_browser::engine::SidecarBrowserEngine> {
        std::sync::Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(
            self.dir.path().join("aiden-browser-sidecar"),
        ))
    }

    fn requests(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.dir.path().join("requests.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).expect("request json"))
            .collect()
    }

    fn pids(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("pids.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for StubSidecar {
    fn drop(&mut self) {
        // Ensure no runaway stub worker outlives a panicked test.
        for pid in self.pids() {
            if !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) {
                drop(
                    std::process::Command::new("/bin/kill")
                        .args(["-KILL", &pid])
                        .stderr(std::process::Stdio::null())
                        .status(),
                );
            }
        }
    }
}

pub(crate) fn process_alive(pid: &str) -> bool {
    let alive = std::process::Command::new("/bin/kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !alive {
        return false;
    }
    // `/bin/kill -0` still succeeds on an unreaped zombie (`Z`), which is already dead.
    let output = std::process::Command::new("/bin/ps").args(["-o", "stat=", "-p", pid]).output();
    match output {
        Ok(out) => {
            let stat = String::from_utf8_lossy(&out.stdout);
            let trimmed = stat.trim();
            !trimmed.is_empty() && !trimmed.starts_with('Z')
        }
        Err(_) => true,
    }
}

fn snapshot_of_html(app: &AppHarness, title: &str) -> Option<Value> {
    let msg = latest_assistant(app)?;
    let artifact =
        msg.get("htmlArtifacts")?.as_array()?.iter().find(|a| a.get("title").and_then(Value::as_str) == Some(title))?;
    let media_id = artifact.get("mediaId").and_then(Value::as_str)?;
    let snap = msg
        .get("visualSnapshots")?
        .as_array()?
        .iter()
        .find(|s| s.get("visualId").and_then(Value::as_str) == Some(media_id))?;
    let att_id = snap.get("attachmentId").and_then(Value::as_str)?;
    msg.get("attachments")?.as_array()?.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(att_id)).cloned()
}

fn render_artifact(title: &str, html: &str, wide: bool) -> ScriptedCall {
    let mut o = Object::new();
    o.insert("title", json!(title));
    o.insert("html", json!(html));
    if wide {
        o.insert("layout", json!("wide"));
    }
    ScriptedCall { name: "render_artifact".to_owned(), arguments: o }
}

/// Rust-only (the layout half is the real-engine case "snapshots run guest HTML offline and keep
/// everything down to its last margin" below): the sidecar receives a self-contained
/// guest document — CSP meta, a referenced host library inlined, no `aiden-genui://` loads — at
/// the 720 px column (1024 px wide) inside 16 px padding with the 6 s budget and 2 s of
/// grace, and its PNG is stored as the visual's reserved snapshot attachment.
#[test]
fn html_visual_snapshots_hand_the_sidecar_an_offline_guest_document_and_store_its_png() {
    let stub = StubSidecar::new(752, 412);
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine = stub.engine();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));

    let prompt = "Snapshot contract scenario: draw two visuals.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                render_artifact(
                    "Libraries",
                    r#"<div id="probe" style="height:100px"></div><script>if (typeof Chart === "function") document.getElementById("probe").style.height = "400px";</script>"#,
                    false,
                ),
                render_artifact("Weekly total", HTML, true),
            ],
            final_text: "Both visuals are drawn.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send(prompt);
    app.wait_for_reply("Both visuals are drawn.");
    assert_eq!(scenario.state().error, None);
    app.wait_until("both snapshots stored", |a| {
        snapshot_of_html(a, "Libraries").is_some() && snapshot_of_html(a, "Weekly total").is_some()
    });

    let requests = stub.requests();
    assert_eq!(requests.len(), 2, "one one-shot worker per visual");
    for request in &requests {
        let guest = request["guestHtml"].as_str().expect("guestHtml");
        assert!(guest.contains("Content-Security-Policy"), "guest document carries its CSP");
        assert!(!guest.contains("aiden-genui://"), "host libraries are inlined, never fetched");
        assert_eq!(request["padding"], 16);
        // The app ends a drawing after 6 s; the worker's own limit is 2 s later, for when the app is gone.
        assert_eq!(request["timeoutMs"], 6_000 + 2_000);
    }
    let libraries = requests.iter().find(|r| r["guestHtml"].as_str().is_some_and(|g| g.contains("probe"))).unwrap();
    assert_eq!(libraries["columnWidth"], 720);
    assert!(
        libraries["guestHtml"].as_str().unwrap().len() > 20_000,
        "the referenced Chart host library is inlined into the guest document"
    );
    let weekly = requests.iter().find(|r| r["guestHtml"].as_str().is_some_and(|g| g.contains("1,460 users"))).unwrap();
    assert_eq!(weekly["columnWidth"], 1024);

    let att = snapshot_of_html(&app, "Weekly total").expect("Weekly total snapshot");
    assert_eq!(att.get("kind").and_then(Value::as_str), Some("image"));
    assert_eq!(png_size(&stored_image_data(&app.paths().user_data, &att)), (752, 412));

    // The transcript never pretends a guest page is loading: the frame shows React's preview error
    // (the guest page starts off the main thread, so its failure lands on a later frame).
    assert!(app.role("figure", "Weekly total").is_some());
    app.wait_until("the HTML frame states why no page is drawn", |a| {
        a.has_text_containing("Could not load this visualization.")
    });
}

/// The engine bundle `cargo xtask build-browser-engine` leaves in `rust/target`, which the desktop's
/// production `SidecarBrowserEngine::discover` finds from a dev build.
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

#[cfg(target_os = "macos")]
struct RecordingServer {
    port: u16,
    hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "macos")]
impl Drop for RecordingServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        drop(std::net::TcpStream::connect(("127.0.0.1", self.port)));
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
    }
}

#[cfg(target_os = "macos")]
/// A loopback HTTP server that records every request path and answers `<p>leaked</p>`.
fn spawn_recording_server() -> RecordingServer {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = std::sync::Arc::clone(&hits);
    let stopping = std::sync::Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            if stopping.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            let Ok(mut stream) = stream else { break };
            drop(stream.set_read_timeout(Some(std::time::Duration::from_secs(2))));
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("").to_owned();
            seen.lock().expect("hits").push(path);
            let body = "<p>leaked</p>";
            drop(
                stream.write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                        .as_bytes(),
                ),
            );
            drop(stream.flush());
            drop(stream.shutdown(std::net::Shutdown::Write));
        }
    });
    RecordingServer { port, hits, stop, handle: Some(handle) }
}

/// ts: snapshots run guest HTML offline and keep everything down to its last margin
#[cfg(target_os = "macos")]
#[test]
fn snapshots_run_guest_html_offline_and_keep_everything_down_to_its_last_margin() {
    let server = spawn_recording_server();
    let port = server.port;
    let hits = std::sync::Arc::clone(&server.hits);
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let prompt = "Snapshot containment scenario: draw two visuals.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                // A visual that tries to send chat data away by navigating its own frame.
                render_artifact(
                    "Leaky",
                    &format!(r#"<p>hello</p><script>location.href = "http://127.0.0.1:{port}/leak?d=secret";</script>"#),
                    false,
                ),
                render_artifact(
                    "Tall margin",
                    r#"<div style="height:300px;background:#0b7de5"></div><p style="margin:0 0 48px">End of visual</p>"#,
                    false,
                ),
                // Grows only when the host chart library loaded inside the snapshot.
                render_artifact(
                    "Libraries",
                    r#"<div id="probe" style="height:100px;background:#0b7de5"></div><script>if (typeof Chart === "function") document.getElementById("probe").style.height = "400px";</script>"#,
                    false,
                ),
            ],
            final_text: "Both visuals are drawn.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send(prompt);
    app.wait_for_reply("Both visuals are drawn.");
    assert_eq!(scenario.state().error, None);

    // The queue captures in order, so a later snapshot means the first ran.
    let watch = aiden_e2e::Stopwatch::start();
    while !watch.passed(std::time::Duration::from_secs(45)) && snapshot_of_html(&app, "Libraries").is_none() {
        app.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(50));
    }
    assert!(snapshot_of_html(&app, "Libraries").is_some(), "the Libraries snapshot is stored");
    assert_eq!(*hits.lock().expect("hits"), Vec::<String>::new());

    // Charts in a snapshot need the host libraries; the probe grows to 400px only if they loaded.
    let (lw, lh) = png_size(&stored_image_data(&app.paths().user_data, &snapshot_of_html(&app, "Libraries").unwrap()));
    assert!(f64::from(lh) * 752.0 / f64::from(lw) >= 420.0, "libraries css height {lh}*752/{lw}");

    // Column width 720 plus 16px padding on each side, at the display's scale.
    let (w, h) = png_size(&stored_image_data(&app.paths().user_data, &snapshot_of_html(&app, "Tall margin").unwrap()));
    let css_height = f64::from(h) * 752.0 / f64::from(w);
    // 16 + 300 + one line of text + the 48px bottom margin + 16.
    assert!(css_height >= 395.0, "tall margin css height {css_height}");
}

const SPINS_AFTER_REPORT: &str = r#"<p>busy</p><script>setTimeout(() => { while (true) {} }, 50);</script>"#;
const SPINS_BEFORE_REPORT: &str = r#"<script>while (true) {}</script>"#;

/// ts: a runaway visual is abandoned at the snapshot timeout and the next visual still gets its snapshot
#[test]
fn a_runaway_visual_is_abandoned_at_the_snapshot_timeout_and_the_next_visual_still_gets_its_snapshot() {
    let stub = StubSidecar::new(1056, 120);
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine = stub.engine();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));

    let prompt = "Runaway snapshot scenario: draw three visuals.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                render_artifact("Spins after report", SPINS_AFTER_REPORT, false),
                render_artifact("Spins before report", SPINS_BEFORE_REPORT, false),
                render_artifact("Weekly total", HTML, true),
            ],
            final_text: "All three visuals are drawn.".to_owned(),
        })
        .expect("enqueue runaway scenario");

    app.send(prompt);
    app.wait_for_reply("All three visuals are drawn.");
    assert_eq!(scenario.state().error, None);
    assert_eq!(
        scenario.state().issued_tool_names,
        vec!["render_artifact".to_owned(), "render_artifact".to_owned(), "render_artifact".to_owned()]
    );
    app.wait_until("Stop generating hidden", |a| a.button("Stop generating").is_none());

    // Each runaway capture is cut off by the 6 s timeout; the healthy visual after them must still capture.
    let watch = aiden_e2e::Stopwatch::start();
    let mut weekly = None;
    while !watch.passed(std::time::Duration::from_secs(30)) {
        app.pump();
        if let Some(att) = snapshot_of_html(&app, "Weekly total") {
            weekly = Some(att);
            break;
        }
        aiden_e2e::pause(std::time::Duration::from_millis(50));
    }
    let att = weekly.expect("Weekly total snapshot must succeed after runaway visuals time out");
    assert_eq!(att.get("kind").and_then(Value::as_str), Some("image"));
    let (w, h) = png_size(&stored_image_data(&app.paths().user_data, &att));
    assert!(w >= 720, "width={w}");
    assert!(h > 64, "height={h}");

    // The abandoned captures leave nothing running: every hung worker was killed at the timeout
    // (the TS case checks that no extra capture window survives).
    let pids = stub.pids();
    assert_eq!(pids.len(), 3, "one worker per visual");
    for pid in &pids {
        assert!(!process_alive(pid), "snapshot worker {pid} must not outlive its capture");
    }
}

/// Rust-only: each visual starts a browser of its own, and what that takes is not the visual's time.
#[test]
fn a_browser_that_is_slow_to_start_does_not_cost_the_visual_its_snapshot() {
    let stub = StubSidecar::starting(752, 412, "sleep 7");
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine = stub.engine();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    draw_weekly_total(&mut app);

    let watch = aiden_e2e::Stopwatch::start();
    while !watch.passed(std::time::Duration::from_secs(30)) && snapshot_of_html(&app, "Weekly total").is_none() {
        app.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(50));
    }
    assert!(snapshot_of_html(&app, "Weekly total").is_some(), "the snapshot is stored");
}

/// `disposeVisualSnapshots()` on quit.
#[test]
fn quitting_ends_the_browser_that_draws_a_snapshot() {
    let stub = StubSidecar::starting(752, 412, "exec sleep 60");
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine = stub.engine();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    draw_weekly_total(&mut app);
    app.wait_until("the snapshot's browser", |_| !stub.requests().is_empty());

    drop(app);
    for pid in stub.pids() {
        assert!(!process_alive(&pid), "snapshot worker {pid} must not outlive the app");
    }
}

fn draw_weekly_total(app: &mut AppHarness) {
    let prompt = "Snapshot start scenario: draw a visual.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![render_artifact("Weekly total", HTML, false)],
            final_text: "The visual is drawn.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send(prompt);
    app.wait_for_reply("The visual is drawn.");
}

fn kept_artifact_titles(app: &AppHarness, ws_id: &str) -> Vec<String> {
    let mut titles: Vec<String> = app
        .state()
        .services
        .artifacts
        .list_sync(ws_id)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| entry.artifact.visual.title)
        .collect();
    if titles.is_empty() {
        for candidate in [
            app.paths().user_data.join(format!("{ws_id}.json")),
            app.paths().user_data.join("workspace-artifacts").join(format!("{ws_id}.json")),
        ] {
            if let Some(doc) = aiden_e2e::read_optional_json(&candidate)
                && let Some(artifacts) = doc.get("artifacts").and_then(Value::as_array)
            {
                for artifact in artifacts {
                    if let Some(title) = artifact.get("visual").and_then(|v| v.get("title")).and_then(Value::as_str) {
                        titles.push(title.to_owned());
                    }
                }
            }
        }
    }
    titles
}

fn menu_item_labels(app: &AppHarness, menu_label: &str) -> Vec<String> {
    let Some(menu) = app.role("menu", menu_label) else {
        return Vec::new();
    };
    app.within(&menu.info.path, "menuitem").into_iter().filter_map(|item| item.name().map(str::to_owned)).collect()
}

fn design_canvas_groups_named(app: &AppHarness, name: &str) -> Vec<aiden_rune_test::Node> {
    let Some(canvas) = app.role("region", "Design canvas") else {
        return Vec::new();
    };
    app.within(&canvas.info.path, "group").into_iter().filter(|g| g.name() == Some(name)).collect()
}

/// ts: a visual's Actions menu keeps a native visual in Artifacts and sends an HTML visual to the canvas
#[test]
fn a_visuals_actions_menu_keeps_a_native_visual_in_artifacts_and_sends_an_html_visual_to_the_canvas() {
    let run = std::thread::Builder::new()
        .name("inline-visuals-actions-menu-e2e".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(run_visuals_actions_menu_e2e)
        .expect("spawn e2e thread");
    if let Err(panic) = run.join() {
        std::panic::resume_unwind(panic);
    }
}

fn run_visuals_actions_menu_e2e() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_env("AIDEN_ANALYTICS", "0"));
    app.resize((1440.0, 900.0));
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();

    let prompt = "Visual actions scenario: show my plan options and weekly total.";
    let mut ui_args = Object::new();
    ui_args.insert("title", json!("Plan options"));
    ui_args.insert("markup", json!(MARKUP));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                ScriptedCall { name: "render_ui".to_owned(), arguments: ui_args },
                render_artifact("Weekly total", HTML, false),
            ],
            final_text: "Here are your plan options and weekly total.".to_owned(),
        })
        .expect("enqueue visual actions scenario");

    app.send(prompt);
    app.wait_for_reply("Here are your plan options and weekly total.");
    assert_eq!(scenario.state().error, None);
    app.wait_until("Stop generating hidden", |a| a.button("Stop generating").is_none());
    app.wait_for_toasts_to_clear();

    // A native visual's menu copies it as text or keeps it in Artifacts; it cannot go on the canvas.
    app.wait_until("Plan options figure and actions trigger", |a| {
        a.role("figure", "Plan options").is_some() && a.button("Actions for Plan options").is_some()
    });
    app.click_button("Actions for Plan options");
    app.pump();
    app.wait_until("native visual Actions menu open", |a| a.role("menu", "Actions for Plan options").is_some());
    assert_eq!(
        menu_item_labels(&app, "Actions for Plan options"),
        vec!["Copy as text".to_owned(), "Keep in Artifacts".to_owned()]
    );
    app.click_role("menuitem", "Keep in Artifacts");
    app.pump();
    app.wait_until("Kept in Artifacts status visible", |a| a.has_text("Kept in Artifacts."));

    // The page is saved in the chat's workspace, and the Artifacts tab opens on it.
    let ws_id = app.state().composer_snap.active_workspace_id.clone().expect("active workspace");
    app.wait_until("Plan options persisted in workspace artifacts", |a| {
        kept_artifact_titles(a, &ws_id) == vec!["Plan options".to_owned()]
    });
    app.wait_until("Artifacts tab displays Plan options figure", |a| {
        let Some(panel) = a.role("tabpanel", "Artifacts") else {
            return false;
        };
        a.within(&panel.info.path, "figure").iter().any(|f| f.name() == Some("Plan options"))
    });
    app.wait_for_toasts_to_clear();

    // An HTML visual's menu exports it or sends it to the canvas, which turns design mode on.
    assert!(!app.state().is_open_chat_design_mode_on(), "design mode starts off before Send to canvas");
    app.wait_until("Weekly total actions button", |a| a.button("Actions for Weekly total").is_some());
    app.click_button("Actions for Weekly total");
    app.pump();
    app.wait_until("HTML visual Actions menu open", |a| a.role("menu", "Actions for Weekly total").is_some());
    assert_eq!(
        menu_item_labels(&app, "Actions for Weekly total"),
        vec!["Export\u{2026}".to_owned(), "Send to canvas".to_owned()]
    );
    app.click_role("menuitem", "Send to canvas");
    app.pump();
    app.wait_until("Sent to the canvas status visible", |a| a.has_text("Sent to the canvas."));
    app.wait_until("Design mode turns on and canvas shows Weekly total frame", |a| {
        a.state().is_open_chat_design_mode_on() && design_canvas_groups_named(a, "Weekly total").len() == 1
    });
    app.wait_for_toasts_to_clear();

    // Sending it again leaves the one frame and says so.
    app.click_button("Actions for Weekly total");
    app.pump();
    app.wait_until("HTML visual Actions menu reopens", |a| a.role("menu", "Actions for Weekly total").is_some());
    app.click_role("menuitem", "Send to canvas");
    app.pump();
    app.wait_until("Already on canvas status visible", |a| a.has_text("That visual is already on the canvas."));
    assert_eq!(design_canvas_groups_named(&app, "Weekly total").len(), 1);
}
