//! Rust-only e2e (the TS flow is `renderer/components/browser-settings.tsx` `.browser-import` over
//! `BrowserService.command` `import_sources` / `import_cookies` and `importBrowserCookies`):
//! Browser settings → Import browser cookies… in the real app, against a Chrome profile under a
//! temporary home (never the person's browsers or Keychain) and the bundled CEF engine.

#![cfg(target_os = "macos")]

use std::collections::HashSet;

use crate::environment_devices_support::click_in_view;
use aiden_e2e::{AppHarness, Options};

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

static DISCOVERY: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Other browsers are looked for under a temporary home, for one test at a time.
struct Discovery {
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Discovery {
    fn at(home: &std::path::Path, running: &[&str]) -> Self {
        let turn = Self { _turn: DISCOVERY.lock().unwrap_or_else(|e| e.into_inner()) };
        turn.now_running(home, running);
        turn
    }

    fn now_running(&self, home: &std::path::Path, running: &[&str]) {
        let running: HashSet<String> = running.iter().map(|name| (*name).to_owned()).collect();
        aiden_desktop::browser_import::set_discovery_for_tests(Some((home.to_path_buf(), running)));
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        aiden_desktop::browser_import::set_discovery_for_tests(None);
    }
}

fn open_browser_settings(app: &mut AppHarness) {
    app.click_role("button", "Show Environment");
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let browser = app
        .within(&surface.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Browser"))
        .expect("Browser launcher");
    app.h.click_node(&browser);
    app.pump();
    app.click_role("button", "Choose browser profile");
    app.click_role("menuitem", "Browser settings…");
    app.wait_until("Browser settings", |a| a.role("dialog", "Browser settings").is_some());
    click_in_view(app, "browser-settings-import");
}

/// The key both apps encrypt with on this profile, from the harness's in-memory keyring.
fn safe_storage_key() -> [u8; 16] {
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_secrets::{KeyLookup, SafeStorageNames, system_keyring};
    let storage =
        aiden_desktop::providers::services::secure_storage("Aiden Agent", Platform::MacOs, &EnvSnapshot::empty());
    aiden_secrets::Cipher::encrypt_string(&storage, "first use").expect("the keyring gets its item");
    let KeyLookup::Found(password) =
        system_keyring(Platform::MacOs, None).find_password(&SafeStorageNames::new("Aiden Agent"))
    else {
        panic!("no Safe Storage item");
    };
    aiden_browser::import::derive_chromium_cookie_key(&password, 1003)
}

/// What Electron's `persist:aiden-browser-profile-…` session keeps for the default browser profile:
/// one cookie, encrypted (`enableCookieEncryption`) after the hash of its host.
fn electron_browser_profile(user_data: &std::path::Path) -> std::path::PathBuf {
    let partition = aiden_browser::core_helpers::browser_partition("default", false);
    let dir = user_data.join("Partitions").join(partition.strip_prefix("persist:").expect("persistent"));
    std::fs::create_dir_all(&dir).expect("partition dir");
    let host = "signed-in.example.test";
    let mut plain = <sha2::Sha256 as sha2::Digest>::digest(host.as_bytes()).to_vec();
    plain.extend_from_slice(b"still-here");
    let encrypted =
        aiden_secrets::safe_storage::encrypt_with_key(b"v10", &safe_storage_key(), &plain).expect("encrypt");
    let file = dir.join("Cookies");
    let db = rusqlite::Connection::open(&file).expect("cookie store");
    db.execute_batch(
        "CREATE TABLE meta(key TEXT, value TEXT); INSERT INTO meta VALUES('version','24');
         CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT,
           expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER, top_frame_site_key TEXT);",
    )
    .expect("schema");
    let expires = (11_644_473_600_i64 + 1_900_000_000) * 1_000_000;
    db.execute(
        "INSERT INTO cookies VALUES(?1, 'session', '', ?2, '/', ?3, 1, 1, 1, '')",
        rusqlite::params![host, encrypted, expires],
    )
    .expect("cookie");
    file
}

#[test]
fn sign_ins_of_electron_s_own_browser_can_be_imported_and_its_cookie_store_is_not_changed() {
    let home = tempfile::tempdir().expect("home");
    let _discovery = Discovery::at(home.path(), &[]);
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let store = electron_browser_profile(&app.paths().user_data);
    let before = std::fs::read(&store).expect("cookie store");
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    let installed = engine.clone();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
    open_browser_settings(&mut app);

    click_in_view(&mut app, "browser-import-sources-btn");
    app.wait_until("the Electron app as a source", |a| text_shown(a, "Previous Aiden — Default"));
    click_in_view(&mut app, "browser-import-cookies-btn");
    app.wait_until("the import summary", |a| text_shown(a, "Imported 1 cookies. 0 skipped."));

    use aiden_browser::engine::BrowserEngine as _;
    let cookies = engine.cookies_list(Some("https://signed-in.example.test/")).expect("cookies");
    let got: Vec<_> = cookies["cookies"].as_array().expect("cookie list").iter().map(|c| c["value"].as_str()).collect();
    assert_eq!(got, [Some("still-here")]);
    assert_eq!(std::fs::read(&store).expect("cookie store"), before, "Electron can still be opened again");
}

/// Chrome's `Default/Cookies` under `home`: a host-only cookie, a domain cookie and an expired
/// one, all unencrypted (so no key is asked for).
fn chrome_profile(home: &std::path::Path) {
    let dir = home.join("Library/Application Support/Google/Chrome/Default");
    std::fs::create_dir_all(&dir).expect("profile dir");
    // Chrome stores expiry as microseconds since 1601.
    let in_a_day = (11_644_473_600_i64 + 1_900_000_000) * 1_000_000;
    let long_ago = (11_644_473_600_i64 + 1_000_000_000) * 1_000_000;
    let sql = format!(
        "CREATE TABLE meta(key TEXT, value TEXT); INSERT INTO meta VALUES('version','24');
         CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT,
           expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER, top_frame_site_key TEXT);
         INSERT INTO cookies VALUES('import.example.test','session','host-only',x'','/',{in_a_day},1,1,1,'');
         INSERT INTO cookies VALUES('.import.example.test','pref','shared',x'','/',{in_a_day},1,0,0,'');
         INSERT INTO cookies VALUES('import.example.test','stale','old',x'','/',{long_ago},1,0,1,'');"
    );
    let status =
        std::process::Command::new("/usr/bin/sqlite3").arg(dir.join("Cookies")).arg(sql).status().expect("sqlite3");
    assert!(status.success());
}

fn text_shown(app: &AppHarness, needle: &str) -> bool {
    app.h.elements().iter().any(|e| !e.inert && e.text.as_deref().is_some_and(|t| t.contains(needle)))
}

#[test]
fn browser_settings_import_copies_another_browser_s_cookies_into_the_profile_after_it_quits() {
    let home = tempfile::tempdir().expect("home");
    chrome_profile(home.path());
    let discovery = Discovery::at(home.path(), &["Chrome"]);

    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    let installed = engine.clone();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
    open_browser_settings(&mut app);

    // Listing finds Chrome's profile but it is running: Import waits until it quits.
    click_in_view(&mut app, "browser-import-sources-btn");
    app.wait_until("the source list", |a| a.role("combobox", "Source browser profile").is_some());
    let source = app.role("combobox", "Source browser profile").expect("source select");
    assert!(
        app.h.elements().iter().any(|e| e.path.starts_with(&source.info.path)
            && e.text.as_deref() == Some("Chrome — Default (quit browser first)")),
        "the running source is marked"
    );
    assert!(text_shown(
        &app,
        "Copy cookies into Default. Your source browser stays unchanged. macOS may ask for Keychain access."
    ));
    assert!(text_shown(
        &app,
        "Quit the source browser, then click Import browser cookies again to refresh its status."
    ));
    assert!(app.role("button", "Import into Default").is_some(), "import button");
    assert!(app.is_disabled("button", "Import into Default"), "a running source cannot be imported");

    // The person quits Chrome and lists again.
    discovery.now_running(home.path(), &[]);
    click_in_view(&mut app, "browser-import-sources-btn");
    app.wait_until("the refreshed source", |a| {
        a.role("button", "Import into Default").is_some() && !a.is_disabled("button", "Import into Default")
    });
    assert!(!text_shown(&app, "Quit the source browser"));

    click_in_view(&mut app, "browser-import-cookies-btn");
    app.wait_until("the import summary", |a| {
        text_shown(a, "Imported 2 cookies. 1 skipped. Some expired, partitioned, or unsupported cookies were skipped.")
    });
    let status = app.h.by_key("browser-import-status").expect("status");
    assert_eq!(status.info.role, "status");

    use aiden_browser::engine::BrowserEngine as _;
    let cookies = engine.cookies_list(Some("https://import.example.test/")).expect("cookies");
    let mut got: Vec<(String, String, String)> = cookies["cookies"]
        .as_array()
        .expect("cookie list")
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap_or_default().to_owned(),
                c["value"].as_str().unwrap_or_default().to_owned(),
                c["domain"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("pref".to_owned(), "shared".to_owned(), ".import.example.test".to_owned()),
            ("session".to_owned(), "host-only".to_owned(), "import.example.test".to_owned()),
        ],
        "the domain cookie keeps its leading dot and the host-only one stays host-only"
    );
}
