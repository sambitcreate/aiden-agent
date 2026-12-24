//! port-of: tests/e2e/settings-connectors.spec.ts
//!
//! Cases 1 & 2 port the v0.2 MCP stdio connector flow through Settings → Connectors: the custom
//! connector editor is filled and saved through the UI (`SettingsHost::mcp_save` →
//! `McpSettingsControls::save`). Deviation (aiden-chat-orchestration `mcp::controls`): the Rust
//! app has no separate native launch-review box; the editor that lists the command and arguments
//! is the review (`EditorShownLaunch`), so "shown once with the fake server path" is the editor
//! showing that path when Save is pressed, and nothing is left pending to hold up other saves.
//! The Rust stdio fixture serves one tool (`echo`) where the TS fake serves two.
//! Case 3 (`Composio metadata and Calendar read checks...`) drives the real Settings → Connectors
//! Composio drawer (`SettingsHost::mcp_inspect_composio_watch` → `DesktopBotRuntime::inspect_composio_watch`).

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::shell::nav_key;
use aiden_json::Value;
use aiden_settings_core::SettingsPageId;

fn fixture_bin() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "debug" || name == "release"))
        .expect("cargo profile dir");
    let candidate = profile_dir.join("aiden-mcp-stdio-fixture");
    if candidate.is_file() {
        return candidate;
    }
    let target_dir = profile_dir.parent().expect("target dir");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let status = Command::new("cargo")
        .arg("build")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("-p")
        .arg("aiden-mcp")
        .arg("--bin")
        .arg("aiden-mcp-stdio-fixture")
        .env("CARGO_TARGET_DIR", target_dir)
        .status()
        .expect("build aiden-mcp-stdio-fixture");
    assert!(status.success(), "cargo build aiden-mcp-stdio-fixture failed");
    assert!(candidate.is_file(), "expected fixture binary at {}", candidate.display());
    candidate
}

fn open_connectors(app: &mut AppHarness) {
    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.h.by_key(&nav_key(SettingsPageId::SkillsConnectors)).is_some());
    app.click_key(&nav_key(SettingsPageId::SkillsConnectors));
    app.wait_until("Connectors tab", |a| a.role("tab", "Connectors").is_some());
    app.click_role("tab", "Connectors");
    app.wait_until("Connectors panel", |a| a.role("tabpanel", "Connectors").is_some());
    app.pump();
}

/// The text shown inside the row labelled `label` (`getByLabel(label)` + `toContainText`).
fn text_within(app: &AppHarness, label: &str) -> String {
    let Some(node) = app.h.by_name(label) else { return String::new() };
    let prefix = format!("{}/", node.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Fills the Add custom connector editor with the stdio fixture and presses Save.
fn add_fixture_connector(app: &mut AppHarness, bin: &Path) {
    app.click_role("button", "Add custom connector");
    app.wait_until("Add custom connector dialog", |a| a.role("dialog", "Add custom connector").is_some());
    app.fill("mcp-editor-name", "E2E Tools");
    app.fill("mcp-editor-command", &bin.to_string_lossy());
    // The editor shows exactly the launch it will approve: the fixture path is on screen.
    assert!(app.role("textbox", "Command").is_some());
    assert!(app.has_text(&bin.to_string_lossy()), "the launch review shows the fixture command");
    app.click_role("button", "Save");
    app.wait_until("dialog to close", |a| a.role("dialog", "Add custom connector").is_none());
}

/// `mcpApi.testDraft` and `reconnect` are asynchronous in Electron, so a server that does not answer
/// never holds up the window.
// rust-only
#[test]
fn a_server_that_never_answers_does_not_freeze_the_window() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Connectors E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    open_connectors(&mut app);
    app.click_role("button", "Add custom connector");
    app.wait_until("Add custom connector dialog", |a| a.role("dialog", "Add custom connector").is_some());
    app.fill("mcp-editor-name", "Silent");
    app.fill("mcp-editor-command", "/bin/sh");
    // Says nothing for four seconds, then goes away.
    app.fill("mcp-editor-args", "-c\nsleep 4");

    app.click_role("button", "Test connection");
    assert!(app.is_disabled("button", "Connecting…"), "the press returns while the server says nothing");
    // The dialog still saves while the test runs.
    app.click_role("button", "Save");
    app.wait_until("dialog to close", |a| a.role("dialog", "Add custom connector").is_none());
    assert!(app.state().live_toasts().is_empty(), "the test is still running");
    app.wait_until("the test's result", |a| !a.state().live_toasts().is_empty());
    let toasts = app.state().live_toasts();
    assert!(toasts[0].starts_with("Connection failed: "), "{toasts:?}");
}

/// ts: adds a custom local connector and shows its live status and tools
#[test]
fn adds_a_custom_local_connector_and_shows_its_live_status_and_tools() {
    let bin = fixture_bin();
    let mut app = AppHarness::launch(Options::default().with_workspace("Connectors E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    open_connectors(&mut app);

    // Hosted Figma can't be set up; it points at Figma Desktop instead.
    assert!(app.button("Use Figma Desktop instead of Figma").is_some());
    assert!(app.button("Set Up Figma").is_none());

    add_fixture_connector(&mut app, &bin);

    // Approving that review approves the command it showed, and Aiden connects in the background.
    app.wait_until("E2E Tools tile to connect", |a| {
        a.starting_with("button", "E2E Tools")
            .and_then(|n| n.name().map(str::to_owned))
            .is_some_and(|n| n.contains("Connected"))
    });
    app.click_starting("button", "E2E Tools");
    app.wait_until("E2E Tools status on detail page", |a| text_within(a, "E2E Tools status").contains("Connected"));
    assert!(text_within(&app, "E2E Tools status").contains("1 tool"), "{}", text_within(&app, "E2E Tools status"));
    assert!(app.has_state("switch", "Enable E2E Tools", "checked"));

    // Leaving Settings via Back to app resets the open connector detail page so reopening Connectors
    // lands on the catalog overview rather than a stale detail view.
    app.click_button("Back to app");
    app.wait_until("left Settings", |a| a.role("tabpanel", "Connectors").is_none());
    open_connectors(&mut app);
    assert!(app.button("Add custom connector").is_some(), "reopening Connectors shows the overview");
    assert!(app.role("button", "Back to Connectors").is_none(), "stale detail page was cleared");
}

/// ts: an open launch review does not hold up changes to other connectors
#[test]
fn an_open_launch_review_does_not_hold_up_changes_to_other_connectors() {
    let bin = fixture_bin();
    let mut app = AppHarness::launch(Options::default().with_workspace("Connectors Review E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    // A remote connector saved earlier, switched off.
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(
                        "mcpServers",
                        Value::from(serde_json::json!([
                            { "id": "docs", "name": "Docs", "transport": "http", "url": "http://127.0.0.1:9/mcp", "enabled": false }
                        ])),
                    );
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("seed docs connector");

    let mut app = app.relaunch();
    open_connectors(&mut app);
    app.click_starting("button", "Docs");
    app.wait_until("Enable Docs switch", |a| a.role("switch", "Enable Docs").is_some());
    assert!(!app.has_state("switch", "Enable Docs", "checked"));
    app.click_role("button", "Back to Connectors");
    app.wait_until("Connectors overview", |a| a.button("Add custom connector").is_some());

    add_fixture_connector(&mut app, &bin);

    // Saving another connector still finishes.
    app.click_starting("button", "Docs");
    app.wait_until("Enable Docs switch again", |a| a.role("switch", "Enable Docs").is_some());
    app.click_role("switch", "Enable Docs");
    app.wait_until("Docs to be enabled", |a| {
        a.state().services.mcp.configured_servers().iter().any(|s| s.id == "docs" && s.enabled)
    });
    app.click_role("button", "Back to Connectors");

    app.wait_until("E2E Tools tile to connect", |a| {
        a.starting_with("button", "E2E Tools")
            .and_then(|n| n.name().map(str::to_owned))
            .is_some_and(|n| n.contains("Connected"))
    });
    app.click_starting("button", "Docs");
    app.wait_until("Enable Docs switch checked", |a| a.has_state("switch", "Enable Docs", "checked"));
}

/// The app with the real Composio preset saved.
fn composio_app(workspace: &str) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace(workspace));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    // Seed the real Composio preset server in portable config so Settings mounts it on relaunch.
    let preset = aiden_mcp::presets::get_mcp_preset("composio").expect("composio preset");
    let server = aiden_mcp::presets::server_from_preset(&preset, None, &aiden_mcp::presets::McpPresetHost::current())
        .expect("composio server");
    let server_val = Value::from(serde_json::json!({
        "id": server.id,
        "name": server.name,
        "presetId": server.preset_id,
        "transport": "http",
        "url": server.url,
        "enabled": true,
    }));
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", Value::Array(vec![server_val.clone()]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("seed composio server");

    let mut app = app.relaunch();
    app.resize((1280.0, 900.0));
    app
}

/// `mcp:inspectComposioWatch` is asynchronous in Electron too: Composio may take its time.
// rust-only
#[test]
fn a_slow_composio_check_does_not_freeze_the_window() {
    let mut app = composio_app("Composio Slow E2E");
    let (answer, answers) = std::sync::mpsc::channel::<String>();
    let answers = std::sync::Mutex::new(answers);
    app.state().services.bots.runtime.set_composio_watch_inspector(Some(std::sync::Arc::new(move |_calendar_read| {
        let answers = answers.lock().expect("answers");
        answers.recv_timeout(std::time::Duration::from_secs(20)).map_err(|error| error.to_string())
    })));
    open_connectors(&mut app);
    app.wait_until("Composio tile", |a| a.starting_with("button", "Composio").is_some());
    app.click_starting("button", "Composio");
    app.wait_until("Composio tools list", |a| a.role("list", "Composio tools").is_some());

    for (check, checking, found) in [
        ("Check watch support", "Checking watch support…", "Watch schemas inspected."),
        ("Check Calendar reads", "Checking Calendar reads…", "Calendar read check passed."),
    ] {
        app.click_role("button", check);
        assert!(app.is_disabled("button", checking), "the window shows the check while Composio takes its time");
        assert!(!app.has_text_containing(found));
        answer.send(found.to_owned()).expect("the check is waiting");
        app.wait_until(found, |a| a.has_text_containing(found) && a.button(check).is_some());
    }
}

/// ts: Composio metadata and Calendar read checks are separate explicit Settings actions with one allowance
#[test]
fn composio_metadata_and_calendar_read_checks_are_separate_explicit_settings_actions_with_one_allowance() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut app = composio_app("Composio Watch E2E");

    let checks = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let checks_cb = Arc::clone(&checks);
    let reads_cb = Arc::clone(&reads);
    app.state().services.bots.runtime.set_composio_watch_inspector(Some(Arc::new(move |calendar_read| {
        if calendar_read {
            reads_cb.fetch_add(1, Ordering::SeqCst);
            Ok("Calendar's exact-account read check passed.".to_owned())
        } else {
            checks_cb.fetch_add(1, Ordering::SeqCst);
            Ok("Composio’s watch schemas were inspected. This metadata check does not verify account routing."
                .to_owned())
        }
    })));

    open_connectors(&mut app);
    app.wait_until("Composio tile", |a| a.starting_with("button", "Composio").is_some());
    app.click_starting("button", "Composio");

    app.wait_until("Composio tools list", |a| a.role("list", "Composio tools").is_some());
    let tools_list = app.role("list", "Composio tools").expect("Composio tools list");
    let list_prefix = format!("{}/", tools_list.info.path);
    let switch_count =
        app.h.elements().into_iter().filter(|e| e.path.starts_with(&list_prefix) && e.role == "switch").count();
    assert_eq!(switch_count, 1, "Composio tools exposes one service allowance switch");
    assert_eq!(checks.load(Ordering::SeqCst), 0);
    assert_eq!(reads.load(Ordering::SeqCst), 0);

    app.click_role("button", "Check watch support");
    app.wait_until("metadata check status", |a| {
        a.has_text_containing("This metadata check does not verify account routing")
    });
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert!(
        app.has_text_containing("read your Calendar list and preview up to one day of events"),
        "Calendar read disclosure is visible"
    );

    app.click_role("button", "Check Calendar reads");
    app.wait_until("Calendar read check status", |a| {
        a.has_text_containing("Calendar's exact-account read check passed.")
    });
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(checks.load(Ordering::SeqCst), 1);

    // Narrow viewport check (600x900): Check Calendar reads remains inside viewport width.
    app.resize((600.0, 900.0));
    app.pump();
    let cal_btn = app.button("Check Calendar reads").expect("Check Calendar reads button at 600px");
    assert!(
        cal_btn.info.rect[0] + cal_btn.info.rect[2] <= 600.0 + 1.0,
        "Check Calendar reads button fits horizontally at 600px: rect={:?}",
        cal_btn.info.rect
    );
}
