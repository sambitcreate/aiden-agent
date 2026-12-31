//! Rust-only: the window goes on while the browser's engine is busy with a page. The engine is the
//! app's own client over a `/bin/sh` stand-in that holds its answers until the test lets them go;
//! the crate's `window_never_waits` covers the rest of what the window asks of it, and
//! `bot_side_panel/browser_steps.rs` a Bot's pages.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_e2e::{AppHarness, Options};

const ENGINE: &str = r#"#!/bin/sh
reply() { printf '{"id":%s,"result":%s}\n' "$id" "$1"; }
event() { printf '{"event":"%s","params":{"tabId":"%s",%s}}\n' "$1" "$tab" "$2"; }
hold() { : > "$0.$1.held"; while [ ! -e "$0.$1.go" ]; do sleep 0.02; done; }
page() {
  event nav "\"kind\":\"commit\",\"url\":\"http://127.0.0.1:9/$1\""
  event tab_update "\"url\":\"http://127.0.0.1:9/$1\",\"title\":\"$2\",\"canGoBack\":true,\"loading\":false"
  event nav '"kind":"finish"'
}
info='{"url":"http://127.0.0.1:9/slow","title":"","canGoBack":false,"canGoForward":false}'
while IFS= read -r line; do
  id=${line#*\"id\":}; id=${id%%,*}
  method=${line#*\"method\":\"}; method=${method%%\"*}
  tab=${line#*\"tabId\":\"}; tab=${tab%%\"*}
  case "$method" in
    create_page) hold create; reply "$info"
      case "$line" in */popup*) page popup 'Opened page' ;; *) page slow 'Slow page' ;; esac ;;
    # The page's script opens a window as the page loads again.
    reload) reply "$info"; page slow 'Slow page'; event popup '"url":"http://127.0.0.1:9/popup"' ;;
    go_back) hold back; reply "$info"; page before 'Page before' ;;
    *) reply '{}' ;;
  esac
done
"#;

pub struct Held(tempfile::TempDir);

impl Held {
    pub fn install(app: &mut AppHarness) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("engine dir");
        let bin = dir.path().join("engine");
        std::fs::write(&bin, ENGINE).expect("write the engine");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod the engine");
        let engine = Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(bin));
        app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
        Self(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().expect("engine dir").join(format!("engine.{name}"))
    }

    pub fn holds(&self, name: &str) -> bool {
        self.file(&format!("{name}.held")).exists()
    }

    pub fn let_go(&self, name: &str) {
        std::fs::write(self.file(&format!("{name}.go")), "").expect("let go");
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        ["create", "back"].iter().for_each(|name| self.let_go(name));
    }
}

/// `browserApi.command({ action: "create" })` leaves the renderer free while the page loads
/// (`main/ipc/handlers/browser.ts`), and so does Back.
#[test]
fn the_window_takes_other_clicks_while_a_page_opens_or_goes_back() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = Held::install(&mut app);
    if app.role("complementary", "Environment work surface").is_none() {
        app.click_role("button", "Show Environment");
    }

    app.fill(aiden_desktop::browser::LAUNCHER_URL_KEY, "http://127.0.0.1:9/slow");
    app.press("Enter");
    app.wait_until("the engine to hold the page", |_| engine.holds("create"));
    assert!(app.role("tab", "http://127.0.0.1:9/slow").is_some(), "the tab is there before its page");
    app.wait_until("the page's toolbar", |a| a.role("button", "Stop loading").is_some());

    app.click_button("New workspace tab");
    app.pump();
    assert!(app.role("textbox", "Open a URL").is_some(), "another click is handled meanwhile");
    app.click_role("tab", "http://127.0.0.1:9/slow");

    engine.let_go("create");
    app.wait_until("the page's title", |a| a.role("tab", "Slow page").is_some());
    app.wait_until("the loaded page's toolbar", |a| a.role("button", "Reload").is_some());

    app.click_role("button", "Back");
    app.wait_until("the engine to hold the step", |_| engine.holds("back"));
    app.click_button("New workspace tab");
    app.pump();
    assert!(app.role("textbox", "Open a URL").is_some(), "another click is handled meanwhile");
    app.click_role("tab", "Slow page");
    engine.let_go("back");
    app.wait_until("the page before", |a| a.role("tab", "Page before").is_some());
}
