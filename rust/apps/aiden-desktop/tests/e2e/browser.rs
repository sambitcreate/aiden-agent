//! port-of: tests/e2e/browser.spec.ts
//!
//! The link-opening cases of the browser spec, through the real app. TS injects an `<a>` into the
//! renderer DOM; Rune has no DOM to inject into, so the link arrives in an assistant reply, which
//! goes through the same link opener (`transcript_ui.link_opener` → `open_link_in_browser`).
//! The first case uses an in-process engine that never touches the network (the TS link is
//! `https://example.com/`); the loopback case uses the real bundled CEF engine against a page
//! served by the test. Rune shapes the hyphenated "Ask-flow" between bidi isolates; name queries
//! ignore those invisible marks (`aiden_rune_test` `spoken_is`), so the TS name is used as is.

use aiden_e2e::{AppHarness, Options, ToolScenario};

/// A browser engine that records every page it is asked for and never opens a socket.
#[derive(Default)]
struct OfflineEngine {
    opened: std::sync::Mutex<Vec<String>>,
    /// The next `clear_profile_data` fails with this message (TS replaces the `browser:command`
    /// handler so the next `profile_delete` throws it).
    fail_next_clear: std::sync::Mutex<Option<String>>,
    /// Every profile whose cookies or cache were cleared.
    cleared: std::sync::Mutex<Vec<(String, aiden_browser::engine::BrowsingData)>>,
}

impl OfflineEngine {
    fn page(url: &str) -> aiden_browser::engine::EnginePageInfo {
        aiden_browser::engine::EnginePageInfo {
            url: if url.is_empty() { "about:blank".to_owned() } else { url.to_owned() },
            title: url.to_owned(),
            can_go_back: false,
            can_go_forward: false,
        }
    }
}

impl aiden_browser::engine::BrowserEngine for OfflineEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: aiden_browser::engine::UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        url: Option<&str>,
    ) -> Result<aiden_browser::engine::EnginePageInfo, aiden_browser::engine::BrowserEngineError> {
        let url = url.unwrap_or("about:blank");
        self.opened.lock().unwrap_or_else(|e| e.into_inner()).push(url.to_owned());
        Ok(Self::page(url))
    }
    fn navigate(
        &self,
        _tab_id: &str,
        url: &str,
    ) -> Result<aiden_browser::engine::EnginePageInfo, aiden_browser::engine::BrowserEngineError> {
        self.opened.lock().unwrap_or_else(|e| e.into_inner()).push(url.to_owned());
        Ok(Self::page(url))
    }
    fn reload(
        &self,
        _tab_id: &str,
        _ignore_cache: bool,
    ) -> Result<aiden_browser::engine::EnginePageInfo, aiden_browser::engine::BrowserEngineError> {
        Ok(Self::page("about:blank"))
    }
    fn go_back(
        &self,
        _tab_id: &str,
    ) -> Result<aiden_browser::engine::EnginePageInfo, aiden_browser::engine::BrowserEngineError> {
        Ok(Self::page("about:blank"))
    }
    fn go_forward(
        &self,
        _tab_id: &str,
    ) -> Result<aiden_browser::engine::EnginePageInfo, aiden_browser::engine::BrowserEngineError> {
        Ok(Self::page("about:blank"))
    }
    fn close_page(&self, _tab_id: &str) -> Result<(), aiden_browser::engine::BrowserEngineError> {
        Ok(())
    }
    fn snapshot(
        &self,
        _tab_id: &str,
        tab: &aiden_browser::types::BrowserTab,
        _include_image: bool,
    ) -> Result<aiden_browser::types::BrowserSnapshot, aiden_browser::engine::BrowserEngineError> {
        Ok(aiden_browser::types::BrowserSnapshot {
            tab: tab.clone(),
            text: tab.title.clone(),
            elements: Vec::new(),
            image: None,
            image_note: None,
            diagnostics: Vec::new(),
            accessibility_tree: None,
            console_entries: None,
            network_entries: None,
            action_timeline: None,
        })
    }
    fn interact(
        &self,
        _tab_id: &str,
        _action: &str,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, aiden_browser::engine::BrowserEngineError> {
        Ok(serde_json::json!({}))
    }
    fn capture_html_snapshot(
        &self,
        _req: &aiden_browser::engine::HtmlSnapshotRequest,
        _signal: &aiden_genui_core::snapshot_core::CancelSignal,
    ) -> Result<aiden_browser::engine::HtmlSnapshotOutput, aiden_browser::engine::BrowserEngineError> {
        Err(aiden_browser::engine::BrowserEngineError::SidecarUnavailable("offline test engine".to_owned()))
    }
    fn clear_browsing_data(
        &self,
        profile_id: &str,
        data: aiden_browser::engine::BrowsingData,
    ) -> Result<(), aiden_browser::engine::BrowserEngineError> {
        self.clear_profile_data(profile_id)?;
        self.cleared.lock().unwrap_or_else(|e| e.into_inner()).push((profile_id.to_owned(), data));
        Ok(())
    }
    fn clear_profile_data(&self, _profile_id: &str) -> Result<(), aiden_browser::engine::BrowserEngineError> {
        match self.fail_next_clear.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(message) => Err(aiden_browser::engine::BrowserEngineError::CommandFailed(message)),
            None => Ok(()),
        }
    }
}

fn tab_count(app: &AppHarness) -> usize {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.len()
}

fn link_opening(app: &AppHarness) -> aiden_browser::link_routing::BrowserLinkOpening {
    app.h.state().services.browser.defaults().link_opening
}

/// Sends a prompt whose scripted reply is one markdown link, and waits for the link.
fn reply_with_link(app: &mut AppHarness, prompt: &str, name: &str, url: &str) {
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![],
            final_text: format!("Here is [{name}]({url})."),
        })
        .expect("enqueue link reply");
    app.send(prompt);
    app.wait_until("the fixture link", |a| a.role("link", name).is_some());
    assert_eq!(scenario.state().error, None);
    // Let the reply's arrival scroll and layout settle so the click lands on the link's final spot.
    app.advance_clock(1000);
}

fn click_link(app: &mut AppHarness, name: &str) {
    let link = app.role("link", name).expect("fixture link");
    app.h.click_node(&link);
    app.pump();
}

/// ts: first link click asks, remembers Aiden, then reuses the tab
#[test]
fn first_link_click_asks_remembers_aiden_then_reuses_the_tab() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(OfflineEngine::default());
    let installed = engine.clone();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
    app.h.state().services.browser.update_defaults(|d| {
        d.link_opening = aiden_browser::link_routing::BrowserLinkOpening::Ask;
    });
    let before = tab_count(&app);
    reply_with_link(
        &mut app,
        "Link scenario: share the ask-flow link.",
        "Ask-flow fixture link",
        "https://example.com/",
    );

    click_link(&mut app, "Ask-flow fixture link");
    app.wait_until("link prompt", |a| a.role("dialog", "Open this link?").is_some());
    assert!(app.has_state("checkbox", "Remember my choice", "checked"), "remember is on by default");
    app.click_role("button", "Open in Aiden browser");
    app.wait_until("the link opens in a new tab", |a| tab_count(a) == before + 1);

    // Preference is now remembered as "browser"; the same URL reuses the tab with no second prompt.
    click_link(&mut app, "Ask-flow fixture link");
    assert!(app.all("dialog").is_empty(), "no second prompt");
    assert_eq!(tab_count(&app), before + 1);
    assert_eq!(link_opening(&app), aiden_browser::link_routing::BrowserLinkOpening::Browser);
    assert!(app.opener.requests().is_empty(), "nothing went to the system browser");
    assert_eq!(engine.opened.lock().unwrap_or_else(|e| e.into_inner()).as_slice(), ["https://example.com/"]);

    let relaunched = app.relaunch();
    assert_eq!(link_opening(&relaunched), aiden_browser::link_routing::BrowserLinkOpening::Browser);
}

#[cfg(target_os = "macos")]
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

/// A loopback page titled "Loopback fixture"; every request gets the same document.
#[cfg(target_os = "macos")]
fn spawn_page_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 2048];
            drop(stream.read(&mut buf));
            let body = "<!doctype html><title>Loopback fixture</title><h1>Loopback</h1>";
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

/// ts: loopback links open in Aiden with no prompt even when the preference is external
#[cfg(target_os = "macos")]
#[test]
fn loopback_links_open_in_aiden_with_no_prompt_even_when_the_preference_is_external() {
    let port = spawn_page_server();
    let url = format!("http://127.0.0.1:{port}/");
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app.h.state().services.browser.update_defaults(|d| {
        d.link_opening = aiden_browser::link_routing::BrowserLinkOpening::External;
    });
    let before = tab_count(&app);
    reply_with_link(&mut app, "Link scenario: share the loopback link.", "Loopback fixture link", &url);

    click_link(&mut app, "Loopback fixture link");
    assert!(app.all("dialog").is_empty(), "no prompt for a loopback link");
    app.wait_until("the loopback page opens in Aiden", |a| tab_count(a) == before + 1);
    assert!(app.opener.requests().is_empty(), "nothing went to the system browser");
}

/// ts: deleting a browser profile asks first, and a failure shows inside Browser settings
#[test]
fn deleting_a_browser_profile_asks_first_and_a_failure_shows_inside_browser_settings() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(OfflineEngine::default());
    let installed = engine.clone();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
    app.click_role("button", "Show Environment");
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let browser = app
        .within(&surface.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Browser"))
        .expect("Browser launcher");
    app.h.click_node(&browser);
    app.pump();
    app.h.state().services.browser.create_profile("Work").expect("profile_create");
    let has_work =
        |a: &AppHarness| a.h.state().services.browser.get_state("default").profiles.iter().any(|p| p.name == "Work");
    app.wait_until("Work profile", has_work);

    *engine.fail_next_clear.lock().unwrap_or_else(|e| e.into_inner()) =
        Some("The Work profile is still in use.".to_owned());

    app.click_role("button", "Choose browser profile");
    app.click_role("menuitem", "Browser settings…");
    app.wait_until("Browser settings", |a| a.role("dialog", "Browser settings").is_some());
    app.click_role("combobox", "Manage profile");
    app.click_role("option", "Work");
    let confirm = |a: &AppHarness| a.role("alertdialog", "Delete the Work profile?");

    app.click_role("button", "Delete Work profile");
    app.wait_until("delete confirmation", |a| confirm(a).is_some());
    let dialog = confirm(&app).expect("confirmation");
    let cancel =
        app.within(&dialog.info.path, "button").into_iter().find(|n| n.name() == Some("Cancel")).expect("Cancel");
    app.h.click_node(&cancel);
    app.wait_until("confirmation hidden", |a| confirm(a).is_none());
    assert!(has_work(&app));

    app.click_role("button", "Delete Work profile");
    app.wait_until("delete confirmation", |a| confirm(a).is_some());
    app.click_role("button", "Delete profile");
    app.wait_until("the settings alert", |a| {
        a.role("dialog", "Browser settings").is_some_and(|d| !a.within(&d.info.path, "alert").is_empty())
    });
    let settings = app.role("dialog", "Browser settings").expect("settings stay open");
    let alert = app.within(&settings.info.path, "alert").into_iter().next().expect("settings alert");
    let prefix = format!("{}/", alert.info.path);
    let alert_text = app
        .h
        .elements()
        .into_iter()
        .filter(|n| n.path == alert.info.path || n.path.starts_with(&prefix))
        .filter_map(|n| n.text)
        .collect::<Vec<_>>()
        .join(" ");
    assert!(alert_text.contains("The Work profile is still in use."), "alert text: {alert_text}");
    assert!(has_work(&app));

    app.click_role("button", "Delete Work profile");
    app.wait_until("delete confirmation", |a| confirm(a).is_some());
    app.click_role("button", "Delete profile");
    app.wait_until("Work profile deleted", |a| !has_work(a) && confirm(a).is_none());
}

/// The browser menu names the page's profile and clears that profile only (`browser-panel.tsx`
/// "Profile: …", Clear cookies, Clear cache); a failure shows in the panel.
#[test]
fn the_browser_menu_clears_the_pages_own_profile() {
    use aiden_browser::engine::{BrowsingData, UserAction};
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(OfflineEngine::default());
    let installed = engine.clone();
    app.h.update(move |s, tx| {
        s.services.browser.set_engine_for_tests(installed);
        s.reveal_browser_surface(tx);
    });
    let cleared = || engine.cleared.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let choose = |app: &mut AppHarness, item: &str| {
        app.click_role("button", "Browser menu");
        app.click_role("menuitem", item);
        app.pump();
    };

    // Without a page: the default profile.
    app.click_role("button", "Browser menu");
    app.wait_until("the profile", |a| a.has_text("Profile: Default"));
    app.press("Escape");
    choose(&mut app, "Clear cookies");
    app.wait_until("the cookies to go", |_| !cleared().is_empty());
    assert_eq!(cleared(), [("default".to_owned(), BrowsingData::Sites)]);

    app.h.update(|s, tx| {
        s.services.browser.create_profile("Work").expect("profile_create");
        let ws = s.active_browser_workspace_id();
        let work =
            s.services.browser.get_state(&ws).profiles.iter().find(|p| p.name == "Work").expect("Work").id.clone();
        let opened = s
            .services
            .browser
            .create_tab(UserAction::explicit(), &ws, Some("https://example.com/"), Some(&work), None, true)
            .expect("open a page");
        s.accept_browser_snapshot(opened.state);
        s.reveal_browser_surface(tx);
    });
    app.click_role("button", "Browser menu");
    app.wait_until("the page's profile", |a| a.has_text("Profile: Work"));
    app.press("Escape");
    choose(&mut app, "Clear cache");
    app.wait_until("the cache to go", |_| cleared().len() == 2);
    let last = cleared().pop().expect("cleared");
    assert!(last.0.starts_with("profile-") && last.1 == BrowsingData::Cache, "{last:?}");

    *engine.fail_next_clear.lock().unwrap_or_else(|e| e.into_inner()) = Some("The profile is busy.".to_owned());
    choose(&mut app, "Clear cookies");
    app.wait_until("the failure", |a| a.has_text_containing("The profile is busy."));
    assert_eq!(cleared().len(), 2);
}
