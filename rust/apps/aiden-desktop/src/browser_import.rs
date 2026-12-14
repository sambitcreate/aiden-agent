//! Browser settings' Import browser cookies (`renderer/components/browser-settings.tsx`
//! `.browser-import` + `BrowserService.command` `import_sources` / `import_cookies`).
//!
//! Listing reads only known paths and the process list. Import reads the chosen store, asks the
//! system credential store for a Chromium key only when an encrypted cookie needs it (macOS may
//! show its Keychain prompt), and sets the cookies in the managed profile through the engine.
//! Both run off the UI thread; `tick` delivers the result, as the awaited `operate()` does.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, mpsc};

use aiden_browser::import::{
    BrowserImportResult, BrowserImportSource, browser_import_sources, chromium_encryption_key, import_browser_cookies,
    imported_cookie_wire, running_browsers,
};
use rune::Tx;

use crate::app::App;

/// `isBotBrowserProfileId` (`main/services/browser/bot-profile.ts`).
const BOT_BROWSER_PROFILE_PREFIX: &str = "bot:";

enum Done {
    Sources(Vec<BrowserImportSource>),
    Imported(Result<BrowserImportResult, String>),
}

thread_local! {
    static PENDING: RefCell<Option<mpsc::Receiver<Done>>> = const { RefCell::new(None) };
}

/// `process.platform`.
fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// A home folder and running browsers that discovery uses instead of the real ones (e2e only:
/// the person's own browsers and Keychain are never read by a test).
type DiscoveryOverride = (std::path::PathBuf, HashSet<String>);

static DISCOVERY_FOR_TESTS: Mutex<Option<DiscoveryOverride>> = Mutex::new(None);

/// Points discovery at `home` with `running` browsers (`None` restores the real ones). For tests.
pub fn set_discovery_for_tests(discovery: Option<DiscoveryOverride>) {
    *DISCOVERY_FOR_TESTS.lock().unwrap_or_else(|e| e.into_inner()) = discovery;
}

/// `browserImportSources()` with the real home, environment and process list.
fn discover() -> Vec<BrowserImportSource> {
    if let Some((home, running)) = DISCOVERY_FOR_TESTS.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return browser_import_sources(platform(), &home, &HashMap::new(), &running);
    }
    // NOTE O-browser12: the environment through `EnvSnapshot` (clippy disallows direct reads),
    // only the variables `browser_import_sources` consults.
    const NAMES: [&str; 5] = ["HOME", "XDG_CONFIG_HOME", "CHROME_CONFIG_HOME", "APPDATA", "LOCALAPPDATA"];
    let snapshot = aiden_core::EnvSnapshot::capture(NAMES);
    let home = snapshot.get("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    let env: HashMap<String, String> =
        NAMES.iter().filter_map(|name| Some(((*name).to_owned(), snapshot.get(name)?.to_owned()))).collect();
    browser_import_sources(platform(), &home, &env, &running_browsers(platform()))
}

fn spawn(job: impl FnOnce() -> Done + Send + 'static) {
    let (done, rx) = mpsc::channel();
    PENDING.with(|p| *p.borrow_mut() = Some(rx));
    std::thread::spawn(move || drop(done.send(job())));
}

/// `operate({ action: "import_sources" })`: lists the profiles of other browsers.
pub fn sources(app: &mut App, tx: &mut Tx) {
    app.browser.ui.settings_busy = true;
    spawn(|| Done::Sources(discover()));
    tx.wake_after(std::time::Duration::from_millis(16));
}

/// `operate({ action: "import_cookies", sourceId, profileId })`.
pub fn import(app: &mut App, source_id: String, profile_id: String, tx: &mut Tx) {
    // The person's cookies never move into a Bot's browser.
    if profile_id.starts_with(BOT_BROWSER_PROFILE_PREFIX) && profile_id.len() > BOT_BROWSER_PROFILE_PREFIX.len() {
        app.browser.ui.settings_busy = false;
        app.browser.ui.error =
            Some("A Bot's browser keeps its own sign-ins. Sign in from its Browser view instead.".to_owned());
        return;
    }
    app.browser.ui.settings_busy = true;
    let engine = app.services.browser.engine();
    let now_secs = app.now() as f64 / 1000.0;
    spawn(move || {
        // Refresh known sources and resolve the opaque id: a UI-supplied path never reaches file IO.
        let sources = discover();
        Done::Imported(import_browser_cookies(
            &source_id,
            &sources,
            platform(),
            now_secs,
            &mut |source| {
                if DISCOVERY_FOR_TESTS.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                    return Err("Tests never read the system credential store.".to_owned());
                }
                chromium_encryption_key(source, platform())
            },
            &mut |cookies| {
                engine
                    .import_cookies(&profile_id, cookies.iter().map(imported_cookie_wire).collect())
                    .map_err(|e| e.to_string())
            },
        ))
    });
    tx.wake_after(std::time::Duration::from_millis(16));
}

/// Delivers a finished listing or import; keeps polling while one runs.
pub fn tick(app: &mut App, tx: &mut Tx) -> bool {
    let Some(result) = PENDING.with(|p| {
        let mut pending = p.borrow_mut();
        let received = pending.as_ref()?.try_recv();
        match received {
            Ok(done) => {
                *pending = None;
                Some(Some(done))
            }
            Err(mpsc::TryRecvError::Empty) => Some(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                *pending = None;
                None
            }
        }
    }) else {
        return false;
    };
    let Some(done) = result else {
        tx.wake_after(std::time::Duration::from_millis(50));
        return false;
    };
    let ui = &mut app.browser.ui;
    ui.settings_busy = false;
    match done {
        Done::Sources(sources) => {
            ui.error = None;
            ui.import.source_id = sources.first().map(|s| s.id.clone()).unwrap_or_default();
            ui.import.sources = Some(sources);
        }
        Done::Imported(Ok(result)) => {
            ui.error = None;
            let warnings =
                if result.warnings.is_empty() { String::new() } else { format!(" {}", result.warnings.join(" ")) };
            ui.import.message = format!("Imported {} cookies. {} skipped.{warnings}", result.imported, result.skipped);
        }
        Done::Imported(Err(error)) => ui.error = Some(error),
    }
    true
}
