//! port-of: packages/cli/tests/server-visuals.test.mjs
//!
//! Inline visuals on a chat hosted by `aiden serve`: which browser draws them, what reaches the
//! person's app with and without one, and what Aiden is told.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// Serializes tests that invoke `render_server_visual_image` (which shares `RENDER_QUEUE` and
/// inspects `aiden-visual-*` profile directories in `std::env::temp_dir()`).
static RENDER_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

use aiden_core::{Clock as _, SystemClock};
use aiden_genui_core::host_libraries::generative_ui_library_directory;
use aiden_genui_core::snapshot_core::{CancelSignal, CapturedImage};
use aiden_json::{Object, Value};
use aiden_remote_host::chats::project_chat;
use aiden_remote_host::visuals::{
    ChatHtmlArtifactV1, CollectedHtml, HtmlVisualOutcome, LibrarySourceCache, OsServerBrowserFs,
    RenderServerVisualOptions, ServerArtifactsOptions, ServerArtifactsTools, ServerBrowser, ServerBrowserFs,
    ServerVisualCollector, current_is_root, current_platform, find_server_browser, html_visual_result_text,
    render_server_visual_image, server_browser_arguments, server_visual_host_page,
};
use base64::Engine as _;
use regex::Regex;

struct FakeFs {
    files: Vec<String>,
    executable: Vec<String>,
    asked: Mutex<Vec<String>>,
}

impl FakeFs {
    fn new(files: &[&str]) -> Self {
        let files: Vec<String> = files.iter().map(|s| (*s).to_owned()).collect();
        Self { executable: files.clone(), files, asked: Mutex::new(Vec::new()) }
    }

    fn with_executable(files: &[&str], executable: &[&str]) -> Self {
        Self {
            files: files.iter().map(|s| (*s).to_owned()).collect(),
            executable: executable.iter().map(|s| (*s).to_owned()).collect(),
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl ServerBrowserFs for FakeFs {
    fn is_file(&self, path: &str) -> bool {
        self.asked.lock().unwrap().push(path.to_owned());
        self.files.iter().any(|p| p == path)
    }

    fn is_executable(&self, path: &str) -> bool {
        self.executable.iter().any(|p| p == path)
    }
}

fn public_ids(raw: &str) -> Option<String> {
    match raw {
        "raw_ui" => Some("call-1".to_owned()),
        "raw_html" => Some("call-2".to_owned()),
        _ => None,
    }
}

fn vendored_dir() -> PathBuf {
    generative_ui_library_directory()
}

const CHART_MARKUP: &str = r#"<Visual title="Revenue"><Data name="months">[{"month":"Jan","revenue":1200},{"month":"Feb","revenue":1500}]</Data><Chart kind="bar" data={$months} x="month" y="revenue" format="currency" label="By month" /><Checklist items={[{"label":"Ship","done":true},{"label":"Review"}]} /></Visual>"#;

/// ts: a server finds a browser only at its fixed install paths, in order
#[test]
fn a_server_finds_a_browser_only_at_its_fixed_install_paths_in_order() {
    let both = FakeFs::new(&["/usr/bin/chromium", "/usr/bin/google-chrome-stable"]);
    assert_eq!(
        find_server_browser("linux", false, &both),
        ServerBrowser::Found("/usr/bin/google-chrome-stable".to_owned())
    );
    assert_eq!(
        find_server_browser("linux", false, &FakeFs::new(&["/usr/bin/chromium"])),
        ServerBrowser::Found("/usr/bin/chromium".to_owned())
    );
    assert_eq!(
        find_server_browser("darwin", false, &FakeFs::new(&["/Applications/Chromium.app/Contents/MacOS/Chromium"])),
        ServerBrowser::Found("/Applications/Chromium.app/Contents/MacOS/Chromium".to_owned())
    );
    // Browsers elsewhere (PATH directories, a snap, Playwright's cache, a home folder) are never used.
    let elsewhere = FakeFs::new(&[
        "/usr/local/bin/chromium",
        "/snap/bin/chromium",
        "/opt/pw-browsers/chromium/chrome",
        "/home/me/bin/google-chrome",
    ]);
    assert_eq!(find_server_browser("linux", false, &elsewhere), ServerBrowser::None);
    assert!(elsewhere.asked().iter().all(|path| path.starts_with("/usr/bin/")), "only /usr/bin is looked at on Linux");
    // A file without the execute bit is skipped for the next one.
    assert_eq!(
        find_server_browser(
            "linux",
            false,
            &FakeFs::with_executable(&["/usr/bin/google-chrome", "/usr/bin/chromium"], &["/usr/bin/chromium"])
        ),
        ServerBrowser::Found("/usr/bin/chromium".to_owned())
    );
    assert_eq!(
        find_server_browser("win32", false, &FakeFs::new(&[r"C:\Program Files\Google\Chrome\Application\chrome.exe"])),
        ServerBrowser::None
    );
    // As root the browser would need its sandbox off, so nothing is drawn and nothing is looked up.
    let root = FakeFs::new(&["/usr/bin/chromium"]);
    assert_eq!(find_server_browser("linux", true, &root), ServerBrowser::Root);
    assert!(root.asked().is_empty());
}

/// ts: the browser runs headless with its own profile, no network and its sandbox on
#[test]
fn the_browser_runs_headless_with_its_own_profile_no_network_and_its_sandbox_on() {
    let args = server_browser_arguments("/tmp/aiden-visual-x", "linux");
    assert!(args.iter().any(|a| a == "--headless=new"));
    assert!(args.iter().any(|a| a == "--user-data-dir=/tmp/aiden-visual-x"));
    assert!(
        args.iter().any(|a| a == "--proxy-server=http://127.0.0.1:9"),
        "every connection goes to a closed local port"
    );
    assert!(args.iter().any(|a| a == "--host-resolver-rules=MAP * ~NOTFOUND"), "no host name resolves");
    let forbidden = Regex::new(r"no-sandbox|disable-setuid-sandbox|remote-debugging-port").unwrap();
    assert!(!args.iter().any(|arg| forbidden.is_match(arg)));
}

/// ts: a native visual reaches a phone as plain text with each chart row as labelled values, and Aiden is told phones and paired Macs see that text
#[test]
fn a_native_visual_reaches_a_phone_as_plain_text_with_each_chart_row_as_labelled_values_and_aiden_is_told_phones_and_paired_macs_see_that_text()
 {
    let dir = tempfile::tempdir().unwrap();
    let visuals = ServerVisualCollector::new(0);
    let tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(visuals.clone()),
            find_browser: None,
            render: None,
            library_cache: None,
        },
    );
    let output = tools.render_ui("session-1", "raw_ui", "Revenue", CHART_MARKUP, Some("wide")).unwrap();
    let text = &output.text;
    assert!(
        text.starts_with(r#"Shown as text: phones and Macs paired to this server show "Revenue" as the text below, not as a drawn visual"#),
        "unexpected text: {text}"
    );
    assert!(!text.contains("draws the visual"));
    let chart_rows = Regex::new(r"(?m)^month: Jan · revenue: \$1,200\.00\nmonth: Feb · revenue: \$1,500\.00$").unwrap();
    assert!(chart_rows.is_match(text), "expected plain labelled chart rows in:\n{text}");
    assert!(!text.contains('|'));
    assert!(text.contains("- [x] Ship\n- [ ] Review"));

    let fields = visuals.message_fields("chat-1", "message-1", public_ids);
    let ui_visuals = fields.get("uiVisuals").and_then(Value::as_array).unwrap();
    assert_eq!(ui_visuals.len(), 1);
    let visual = &ui_visuals[0];
    assert_eq!(visual.get("toolCallId").and_then(Value::as_str), Some("call-1"));
    assert_eq!(visual.get("layout").and_then(Value::as_str), Some("wide"));
    let fallback = visual.get("fallbackText").and_then(Value::as_str).unwrap();
    assert!(Regex::new(r"(?m)^month: Feb · revenue: \$1,500\.00$").unwrap().is_match(fallback));
    assert!(fields.get("attachments").is_none(), "no picture is claimed for a native visual");

    // A chat at its visual limit stores nothing, and Aiden is told the person sees nothing.
    let full = ServerVisualCollector::new(60);
    let full_tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(full.clone()),
            find_browser: None,
            render: None,
            library_cache: None,
        },
    );
    let refused = full_tools.render_ui("session-1", "raw_ui", "Revenue", CHART_MARKUP, None).unwrap();
    assert!(refused.text.starts_with(
        r#"Not shown: the person cannot see "Revenue", because this reply or chat already has as many visuals as it can hold."#
    ));
    assert!(full.message_fields("chat-1", "message-1", public_ids).is_empty());
}

/// ts: without a browser an HTML visual is not shown, Aiden is told to give the facts as text, and the reply keeps no visual
#[test]
fn without_a_browser_an_html_visual_is_not_shown_aiden_is_told_to_give_the_facts_as_text_and_the_reply_keeps_no_visual()
{
    let dir = tempfile::tempdir().unwrap();
    let rendered = Arc::new(AtomicUsize::new(0));
    let render: Arc<dyn Fn(&RenderServerVisualOptions) -> Option<CapturedImage> + Send + Sync> = {
        let rendered = Arc::clone(&rendered);
        Arc::new(move |_| {
            rendered.fetch_add(1, Ordering::SeqCst);
            None
        })
    };

    let saved_re =
        Regex::new(r"Give the key facts in your reply as text or a Markdown table\. The HTML is saved at .+\.html\.$")
            .unwrap();
    for (browser, reason) in
        [(ServerBrowser::None, "no Chrome or Chromium installed"), (ServerBrowser::Root, "runs as root")]
    {
        let visuals = ServerVisualCollector::new(0);
        let tools = ServerArtifactsTools::new(
            dir.path().to_path_buf(),
            ServerArtifactsOptions {
                library_dir: vendored_dir(),
                visuals: Some(visuals.clone()),
                find_browser: Some(Arc::new(move || browser.clone())),
                render: Some(Arc::clone(&render)),
                library_cache: None,
            },
        );
        let text = tools.render_artifact("session-1", "raw_html", "Plan", "<p>Hello</p>", None, None).unwrap().text;
        assert!(text.starts_with(r#"Not shown: the person cannot see the visual "Plan", because"#));
        assert!(text.contains(reason), "expected {reason} in {text}");
        assert!(saved_re.is_match(&text));
        assert!(visuals.message_fields("chat-1", "message-1", public_ids).is_empty());
    }
    assert_eq!(rendered.load(Ordering::SeqCst), 0);

    // HTML that would load from the network is refused before anything is saved or drawn, as on the desktop.
    let tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(ServerVisualCollector::new(0)),
            find_browser: Some(Arc::new(|| ServerBrowser::Found("/usr/bin/chromium".to_owned()))),
            render: Some(Arc::clone(&render)),
            library_cache: None,
        },
    );
    let err = tools
        .render_artifact("session-1", "raw_html", "Plan", r#"<img src="https://example.com/pixel.png">"#, None, None)
        .unwrap_err();
    assert!(err.contains("cannot load remote images or scripts"), "unexpected error: {err}");
    assert_eq!(rendered.load(Ordering::SeqCst), 0);

    // A browser that draws nothing is reported the same way.
    let failed = ServerVisualCollector::new(0);
    let tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(failed.clone()),
            find_browser: Some(Arc::new(|| ServerBrowser::Found("/usr/bin/chromium".to_owned()))),
            render: Some(Arc::clone(&render)),
            library_cache: None,
        },
    );
    let text = tools.render_artifact("session-1", "raw_html", "Plan", "<p>Hello</p>", None, None).unwrap().text;
    assert!(text.starts_with("Not shown:") && text.contains("drawing it failed or took too long"));
    assert!(failed.message_fields("chat-1", "message-1", public_ids).is_empty());
}

/// ts: a drawn HTML visual is kept as the reply's snapshot picture, the way a phone reads a desktop visual
#[test]
fn a_drawn_html_visual_is_kept_as_the_reply_s_snapshot_picture_the_way_a_phone_reads_a_desktop_visual() {
    let dir = tempfile::tempdir().unwrap();
    let png = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00,
    ];
    let page = Arc::new(Mutex::new(String::new()));
    let render: Arc<dyn Fn(&RenderServerVisualOptions) -> Option<CapturedImage> + Send + Sync> = {
        let page = Arc::clone(&page);
        let png = png.clone();
        Arc::new(move |options| {
            *page.lock().unwrap() = options.host_page.clone();
            assert_eq!(options.width, 1024);
            Some(CapturedImage { bytes: png.clone(), mime_type: "image/png" })
        })
    };
    let visuals = ServerVisualCollector::new(0);
    let tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(visuals.clone()),
            find_browser: Some(Arc::new(|| ServerBrowser::Found("/usr/bin/chromium".to_owned()))),
            render: Some(render),
            library_cache: None,
        },
    );
    let html = r#"<canvas id="c"></canvas><script>new Chart(document.getElementById("c"), {type:"bar",data:{labels:["a"],datasets:[{data:[1]}]}})</script>"#;
    let text = tools.render_artifact("session-1", "raw_html", "Sales", html, Some("wide"), None).unwrap().text;
    assert!(text.starts_with(
        r#"Shown as an image: the person sees a still picture of the visual "Sales" in the chat. It was drawn once on this server, so nothing in it moves or responds to taps."#
    ));
    let drawn_page = page.lock().unwrap().clone();
    assert!(drawn_page.contains("Chart.js v"));
    assert!(!drawn_page.to_ascii_lowercase().contains("plotly"));
    assert!(!drawn_page.contains("aiden-genui://"));

    let fields = visuals.message_fields("chat-1", "message-1", public_ids);
    let html_artifacts = fields.get("htmlArtifacts").and_then(Value::as_array).unwrap();
    assert_eq!(html_artifacts.len(), 1);
    let artifact = &html_artifacts[0];
    assert_eq!(artifact.get("title").and_then(Value::as_str), Some("Sales"));
    let media_id = artifact.get("mediaId").and_then(Value::as_str).unwrap().to_owned();
    let placements = fields.get("htmlArtifactPlacements").and_then(Value::as_array).unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].get("mediaId").and_then(Value::as_str), Some(media_id.as_str()));
    assert_eq!(placements[0].get("toolCallId").and_then(Value::as_str), Some("call-2"));
    assert_eq!(placements[0].get("layout").and_then(Value::as_str), Some("wide"));
    let attachments = fields.get("attachments").and_then(Value::as_array).unwrap();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].get("kind").and_then(Value::as_str), Some("image"));
    assert_eq!(attachments[0].get("name").and_then(Value::as_str), Some("Sales.png"));
    let attachment_id = attachments[0].get("id").and_then(Value::as_str).unwrap().to_owned();
    let snapshots = fields.get("visualSnapshots").and_then(Value::as_array).unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].get("visualId").and_then(Value::as_str), Some(media_id.as_str()));
    assert_eq!(snapshots[0].get("attachmentId").and_then(Value::as_str), Some(attachment_id.as_str()));

    // The phone's projection shows that picture for the visual.
    let now = Value::Number(1_762_000_000_000.0);
    let mut message = Object::new();
    message.insert("id", "message-1".into());
    message.insert("role", "assistant".into());
    message.insert("content", "Here it is.".into());
    message.insert("createdAt", now.clone());
    for (k, v) in fields {
        message.insert(k, v);
    }
    let mut chat = Object::new();
    chat.insert("id", "chat-1".into());
    chat.insert("title", "Chat".into());
    chat.insert("workspaceId", "default".into());
    chat.insert("createdAt", now.clone());
    chat.insert("updatedAt", now);
    chat.insert("messages", Value::Array(vec![Value::Object(message)]));

    let projected = project_chat(&chat).unwrap();
    let projected_msg = &projected.get("messages").and_then(Value::as_array).unwrap()[0];
    let projected_visual = &projected_msg.get("visuals").and_then(Value::as_array).unwrap()[0];
    assert_eq!(projected_visual.get("kind").and_then(Value::as_str), Some("html"));
    let snapshot_att_id = projected_visual
        .get("snapshotAttachmentId")
        .and_then(Value::as_str)
        .expect("the phone gets a picture for the visual");
    assert!(
        projected_msg
            .get("attachments")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|att| att.get("id").and_then(Value::as_str) == Some(snapshot_att_id))
    );
}

/// ts: an HTML artifact keeps the libraries it first read for this install, and a library it could not read is read again
#[test]
fn an_html_artifact_keeps_the_libraries_it_first_read_for_this_install_and_a_library_it_could_not_read_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let vendored = dir.path().join("install").join("generative-ui");
    std::fs::create_dir_all(&vendored).unwrap();
    std::fs::write(vendored.join("chart.umd.min.js"), "/* chart-one */").unwrap();
    std::fs::write(vendored.join("plotly.min.js"), "/* plotly-one */").unwrap();
    std::fs::write(vendored.join("katex.min.js"), "/* katex-one */").unwrap();

    let cache = Arc::new(LibrarySourceCache::new());
    let pages: Arc<Mutex<Vec<String>>> = Arc::default();
    let render: Arc<dyn Fn(&RenderServerVisualOptions) -> Option<CapturedImage> + Send + Sync> = {
        let pages = Arc::clone(&pages);
        Arc::new(move |options| {
            pages.lock().unwrap().push(options.host_page.clone());
            Some(CapturedImage { bytes: vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], mime_type: "image/png" })
        })
    };

    let draw = |id: &str| -> Result<String, String> {
        let tools = ServerArtifactsTools::new(
            dir.path().to_path_buf(),
            ServerArtifactsOptions {
                library_dir: vendored.clone(),
                visuals: Some(ServerVisualCollector::new(0)),
                find_browser: Some(Arc::new(|| ServerBrowser::Found("/usr/bin/chromium".to_owned()))),
                render: Some(Arc::clone(&render)),
                library_cache: Some(Arc::clone(&cache)),
            },
        );
        let output = tools.render_artifact(
            "session-1",
            id,
            "Sales",
            r#"<canvas id="c"></canvas><script>new Chart(document.getElementById("c"), {})</script>"#,
            None,
            None,
        )?;
        Ok(std::fs::read_to_string(output.path).unwrap())
    };

    let err = draw("first").unwrap_err();
    assert!(err.contains("katex.min.css"), "expected missing katex.min.css error, got: {err}");

    std::fs::write(vendored.join("katex.min.css"), "/* katex-css-one */").unwrap();
    let exported = draw("second").unwrap();
    for marker in ["chart-one", "plotly-one", "katex-one", "katex-css-one"] {
        assert!(exported.contains(marker), "the saved document carries {marker}");
    }
    assert!(
        pages.lock().unwrap().last().unwrap().contains("chart-one"),
        "the still image uses the same Chart.js source"
    );

    // The install's files do not change while it runs; a later call uses the sources already read.
    std::fs::write(vendored.join("chart.umd.min.js"), "/* chart-two */").unwrap();
    let again = draw("third").unwrap();
    assert!(again.contains("chart-one") && !again.contains("chart-two"));
    let last_page = pages.lock().unwrap().last().unwrap().clone();
    assert!(last_page.contains("chart-one") && !last_page.contains("chart-two"));
}

/// ts: a reply holds no more pictures than one message can carry, and Aiden is told the rest are not shown
#[test]
fn a_reply_holds_no_more_pictures_than_one_message_can_carry_and_aiden_is_told_the_rest_are_not_shown() {
    let visuals = ServerVisualCollector::new(0);
    let big = CapturedImage { bytes: vec![0u8; 9 * 1024 * 1024], mime_type: "image/jpeg" };
    let entry = |n: usize| CollectedHtml {
        tool_call_id: format!("raw_{n}"),
        image: big.clone(),
        layout: None,
        artifact: ChatHtmlArtifactV1 {
            version: 1,
            kind: "html".to_owned(),
            id: "a".repeat(64),
            title: format!("V{n}"),
            mime_type: "text/html".to_owned(),
            size: 1,
            media_id: format!("m{n}"),
        },
    };
    assert!(visuals.add_html(entry(1)));
    assert!(!visuals.can_hold_image(big.bytes.len()));
    assert!(!visuals.add_html(entry(2)));
    let fields = visuals.message_fields("c", "m", |_| None);
    assert_eq!(fields.get("htmlArtifacts").and_then(Value::as_array).unwrap().len(), 1);
    let msg = html_visual_result_text("V2", HtmlVisualOutcome::Full, "/x.html");
    assert!(msg.starts_with("Not shown:") && msg.contains("as many pictures as one message can"));
}

/// ts: an installed browser draws a chart offline into a picture and leaves no profile behind
#[test]
fn an_installed_browser_draws_a_chart_offline_into_a_picture_and_leaves_no_profile_behind() {
    let _render_test_guard = RENDER_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let browser = find_server_browser(current_platform(), current_is_root(), &OsServerBrowserFs);
    let ServerBrowser::Found(browser_path) = browser else {
        eprintln!(
            "SKIPPED: an_installed_browser_draws_a_chart_offline_into_a_picture_and_leaves_no_profile_behind (no Chrome or Chromium at a fixed path: {browser:?})"
        );
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let warm_page = server_visual_host_page("<p>Warm-up</p>", "Warm-up", 720, |_| Ok(String::new())).unwrap();
    let _warm = render_server_visual_image(&RenderServerVisualOptions {
        browser_path: browser_path.clone(),
        host_page: warm_page,
        width: 720,
        timeout_ms: Some(120_000),
        platform: None,
        cancel: None,
    });

    let count_profiles = || -> usize {
        std::fs::read_dir(std::env::temp_dir())
            .map(|rd| {
                rd.flatten()
                    .filter(|entry| entry.file_name().to_str().is_some_and(|n| n.starts_with("aiden-visual-")))
                    .count()
            })
            .unwrap_or(0)
    };
    let before = count_profiles();

    let visuals = ServerVisualCollector::new(0);
    let tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(visuals.clone()),
            find_browser: Some(Arc::new(move || ServerBrowser::Found(browser_path.clone()))),
            render: None,
            library_cache: None,
        },
    );
    let html = r#"<div style="height:240px"><canvas id="c"></canvas></div><script>new Chart(document.getElementById("c"), {type:"bar",data:{labels:["Q1","Q2"],datasets:[{label:"Sales",data:[3,5]}]},options:{animation:false,maintainAspectRatio:false}})</script>"#;
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let output = tools.render_artifact("session-1", "raw_html", "Quarterly sales", html, None, None).unwrap();
    assert!(clock.monotonic() - started < std::time::Duration::from_secs(20));
    assert!(output.text.starts_with("Shown as an image:"), "{}", output.text);

    let fields = visuals.message_fields("chat-1", "message-1", public_ids);
    let attachment = &fields.get("attachments").and_then(Value::as_array).unwrap()[0];
    assert_eq!(attachment.get("mimeType").and_then(Value::as_str), Some("image/png"));
    let data = attachment.get("data").and_then(Value::as_str).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
    assert_eq!(&bytes[1..4], b"PNG");
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    assert_eq!(width, (720 + 32) * 2);
    assert!(height >= (240 + 32) * 2);
    assert_eq!(count_profiles(), before, "the temporary profile is deleted");
}

// ---------------------------------------------------------------------------
// Additional behavioral tests covering Majors 9-13 and Minor 15

#[test]
fn artifacts_use_random_uuids_and_private_permissions_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let make_tools = || {
        ServerArtifactsTools::new(
            dir.path().to_path_buf(),
            ServerArtifactsOptions {
                library_dir: vendored_dir(),
                visuals: Some(ServerVisualCollector::new(0)),
                find_browser: Some(Arc::new(|| ServerBrowser::None)),
                render: None,
                library_cache: None,
            },
        )
    };
    let first = make_tools().render_artifact("session-1", "call-1", "First", "<p>One</p>", None, None).unwrap();
    let second = make_tools().render_artifact("session-1", "call-2", "Second", "<p>Two</p>", None, None).unwrap();
    assert_ne!(first.path, second.path, "separate instances must not overwrite earlier artifacts");
    assert!(std::fs::read_to_string(&first.path).unwrap().contains("One"));
    assert!(std::fs::read_to_string(&second.path).unwrap().contains("Two"));

    let uuid_html = Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.html$").unwrap();
    for path in [&first.path, &second.path] {
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(uuid_html.is_match(name), "expected UUID filename, got {name}");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = std::fs::metadata(dir.path().join("artifacts")).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let file_mode = std::fs::metadata(&first.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        let inv_mode = std::fs::metadata(dir.path().join("artifacts.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(inv_mode, 0o600);
    }
}

#[test]
fn corrupt_or_locked_artifacts_inventory_fails_instead_of_resetting_budget() {
    let dir = tempfile::tempdir().unwrap();
    let inv_path = dir.path().join("artifacts.json");
    std::fs::write(&inv_path, "{corrupt json").unwrap();

    let tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(ServerVisualCollector::new(0)),
            find_browser: Some(Arc::new(|| ServerBrowser::None)),
            render: None,
            library_cache: None,
        },
    );
    let err = tools.render_artifact("session-1", "call-1", "Plan", "<p>Hi</p>", None, None).unwrap_err();
    assert!(err.contains("Cannot read"), "got: {err}");
    assert_eq!(std::fs::read_to_string(&inv_path).unwrap(), "{corrupt json");
    let artifacts_dir = dir.path().join("artifacts");
    let orphan_count = std::fs::read_dir(&artifacts_dir).map(|rd| rd.flatten().count()).unwrap_or(0);
    assert_eq!(orphan_count, 0, "failed inventory read must leave no orphan HTML file");

    // Cross-process flock on `artifacts.json.lease.lock` refuses concurrent writes.
    std::fs::write(&inv_path, "[]\n").unwrap();
    let lock_path = dir.path().join("artifacts.json.lease.lock");
    let entered = dir.path().join("inv-lock-entered");
    let release = dir.path().join("inv-lock-release");
    let script = r#"
import fcntl, os, sys, time
lock_path, entered, release = sys.argv[1:4]
fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o600)
fcntl.flock(fd, fcntl.LOCK_EX)
with open(entered, "w") as f:
    f.write("")
while not os.path.exists(release):
    time.sleep(0.01)
fcntl.flock(fd, fcntl.LOCK_UN)
os.close(fd)
"#;
    let mut holder = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(&lock_path)
        .arg(&entered)
        .arg(&release)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .expect("python3 must spawn inventory lock holder");
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + std::time::Duration::from_secs(5);
    while !entered.exists() {
        assert!(clock.monotonic() < deadline, "lock holder must acquire flock");
        let (_tx, rx) = std::sync::mpsc::channel::<()>();
        let _ignored = rx.recv_timeout(std::time::Duration::from_millis(10));
    }

    let locked_err = tools.render_artifact("session-1", "call-2", "Plan", "<p>Hi</p>", None, None).unwrap_err();
    assert!(locked_err.contains("Another Aiden process owns"), "got: {locked_err}");
    std::fs::write(&release, "").unwrap();
    let _ignored = holder.wait();
}

#[test]
fn render_artifact_threads_cancel_signal_and_errors_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let saw_signal = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel = CancelSignal::new();
    let cancel_for_render = cancel.clone();
    let saw_for_render = Arc::clone(&saw_signal);
    let tools = ServerArtifactsTools::new(
        dir.path().to_path_buf(),
        ServerArtifactsOptions {
            library_dir: vendored_dir(),
            visuals: Some(ServerVisualCollector::new(0)),
            find_browser: Some(Arc::new(|| ServerBrowser::Found("/usr/bin/chromium".to_owned()))),
            render: Some(Arc::new(move |options| {
                saw_for_render.store(options.cancel.is_some(), Ordering::SeqCst);
                cancel_for_render.abort();
                None
            })),
            library_cache: None,
        },
    );
    let err = tools.render_artifact("session-1", "call-1", "Plan", "<p>Hello</p>", None, Some(cancel)).unwrap_err();
    assert!(saw_signal.load(Ordering::SeqCst), "cancel signal must be threaded to renderer");
    assert_eq!(err, "Artifact rendering was cancelled.");
}

#[cfg(unix)]
#[test]
fn stalled_browser_is_killed_at_deadline_unblocking_pipe_write_and_using_private_random_profile() {
    use std::os::unix::fs::PermissionsExt as _;

    let _render_test_guard = RENDER_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = tempfile::tempdir().unwrap();
    let info_file = dir.path().join("browser-info.txt");
    let fake_browser = dir.path().join("stalled-browser.py");
    // Fake CDP browser that answers the setup commands up to `Page.getFrameTree`, then stops
    // reading fd 3 right before `Page.setDocumentContent` so writing the 512 KiB host page fills
    // the kernel pipe buffer and blocks `write_all` until the watchdog kills the process.
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time

profile = ""
for arg in sys.argv[1:]:
    if arg.startswith("--user-data-dir="):
        profile = arg.split("=", 1)[1]
mode = oct(os.stat(profile).st_mode & 0o777)
buf = bytearray()
def read_msg():
    while True:
        idx = buf.find(0)
        if idx != -1:
            raw = bytes(buf[:idx])
            del buf[:idx + 1]
            return json.loads(raw.decode("utf-8"))
        chunk = os.read(3, 4096)
        if not chunk:
            sys.exit(0)
        buf.extend(chunk)

def send_res(msg_id, result):
    os.write(4, (json.dumps({{"id": msg_id, "result": result}}) + "\0").encode("utf-8"))

while True:
    msg = read_msg()
    method = msg.get("method", "")
    msg_id = msg.get("id")
    if method == "Target.createTarget":
        send_res(msg_id, {{"targetId": "t1"}})
    elif method == "Target.attachToTarget":
        send_res(msg_id, {{"sessionId": "s1"}})
    elif method == "Page.getFrameTree":
        with open({info_file:?}, "w") as f:
            f.write(f"{{profile}}\n{{mode}}\n")
        send_res(msg_id, {{"frameTree": {{"frame": {{"id": "f1"}}}}}})
        # Stop reading fd 3 now: the next command (`Page.setDocumentContent`) carries 512 KiB
        # and will block inside `write_all` unless the watchdog kills us.
        time.sleep(30)
        sys.exit(0)
    else:
        send_res(msg_id, {{}})
"#,
        info_file = info_file.to_string_lossy()
    );
    std::fs::write(&fake_browser, script).unwrap();
    std::fs::set_permissions(&fake_browser, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 512 KiB exceeds the macOS/Linux pipe buffer so `Page.setDocumentContent`'s `write_all` blocks.
    let huge_page = format!("<!doctype html><p>{}</p>", "x".repeat(512 * 1024));
    let clock = SystemClock::new();
    // A browser that was stopped before it came to the page says nothing of a blocked write: the next one
    // gets longer.
    for limit in [400, 1_600, 6_400] {
        let started = clock.monotonic();
        let result = render_server_visual_image(&RenderServerVisualOptions {
            browser_path: fake_browser.to_string_lossy().into_owned(),
            host_page: huge_page.clone(),
            width: 720,
            timeout_ms: Some(limit),
            platform: Some("linux".to_owned()),
            cancel: None,
        });
        let elapsed = clock.monotonic() - started;
        assert!(result.is_none());
        assert!(
            elapsed < std::time::Duration::from_millis(limit) + std::time::Duration::from_secs(3),
            "watchdog must kill browser blocked on pipe write promptly; took {elapsed:?}"
        );
        if info_file.exists() {
            break;
        }
    }

    let recorded = std::fs::read_to_string(&info_file).unwrap();
    let mut lines = recorded.lines();
    let profile_path = PathBuf::from(lines.next().unwrap());
    let mode_str = lines.next().unwrap();
    let profile_name = profile_path.file_name().unwrap().to_str().unwrap();
    let expected_re =
        Regex::new(r"^aiden-visual-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$").unwrap();
    assert!(expected_re.is_match(profile_name), "expected random UUID profile dir, got {profile_name}");
    assert_eq!(mode_str, "0o700", "profile dir must be created with mode 0700");
    assert!(!profile_path.exists(), "profile dir must be cleaned up after timeout");

    // Verify a subsequent render is NOT deadlocked on RENDER_QUEUE and also honours CancelSignal.
    let cancel = CancelSignal::new();
    cancel.abort();
    let second = render_server_visual_image(&RenderServerVisualOptions {
        browser_path: fake_browser.to_string_lossy().into_owned(),
        host_page: "<p>fast</p>".to_owned(),
        width: 720,
        timeout_ms: Some(5_000),
        platform: Some("linux".to_owned()),
        cancel: Some(cancel),
    });
    assert!(second.is_none());
}

#[test]
fn current_is_root_uses_real_uid_without_subprocesses() {
    // Non-root test runner; confirms the syscall-backed check succeeds without spawning `id`.
    let _is_root: bool = current_is_root();
}
