//! port-of: main/services/browser/import.test.ts

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use aes::Aes128;
use aiden_browser::import::{
    BrowserImportSource, ImportEngine, browser_cookie_scope, browser_import_sources, decrypt_browser_cookie,
    firefox_cookie_expiry, firefox_cookie_same_site, parse_safari_cookies, read_browser_cookie_database,
    running_browsers_in,
};
use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use sha2::{Digest, Sha256};

/// ts: cookie import preserves host-only domains and rejects widened or invalid scope
#[test]
fn cookie_import_preserves_host_only_domains_and_rejects_widened_or_invalid_scope() {
    // `{ url, path }` with no `domain` key: a host-only cookie stays host-only.
    assert_eq!(
        browser_cookie_scope("example.com", "/login", true),
        Ok(("https://example.com/login".to_owned(), None, "/login".to_owned()))
    );
    assert_eq!(browser_cookie_scope(".example.com", "/", true).unwrap().1.as_deref(), Some(".example.com"));
    for value in ["", "example.com/evil", "user@example.com", "example.com:80", "a b"] {
        assert!(browser_cookie_scope(value, "/", true).is_err(), "{value:?}");
    }
}

/// ts: Chromium domain-bound decryption rejects swapped domains and unsupported ciphertext
#[test]
fn chromium_domain_bound_decryption_rejects_swapped_domains_and_unsupported_ciphertext() {
    let key = [7u8; 16];
    let domain = ".example.com";
    let mut plaintext = Sha256::digest(domain.as_bytes()).to_vec();
    plaintext.extend_from_slice(b"secret");
    let cipher = cbc::Encryptor::<Aes128>::new_from_slices(&key, &[32u8; 16]).unwrap();
    let mut encrypted = b"v10".to_vec();
    encrypted.extend_from_slice(&cipher.encrypt_padded_vec::<Pkcs7>(&plaintext));
    assert_eq!(decrypt_browser_cookie(&encrypted, &key, domain, 24).as_deref(), Some("secret"));
    assert_eq!(decrypt_browser_cookie(&encrypted, &key, ".other.com", 24), None);
    assert_eq!(decrypt_browser_cookie(b"v20invalid", &key, domain, 24), None);
}

/// ts: Firefox expiry/schema and SameSite preserve the source cookie policy
#[test]
fn firefox_expiry_schema_and_same_site_preserve_the_source_cookie_policy() {
    assert_eq!(firefox_cookie_expiry(2_000_000_000, 15), Some(2_000_000_000));
    assert_eq!(firefox_cookie_expiry(2_000_000_000_000, 16), Some(2_000_000_000));
    assert_eq!(firefox_cookie_expiry(0, 16), None);
    assert_eq!(firefox_cookie_same_site(None, None), "unspecified");
    assert_eq!(firefox_cookie_same_site(Some(1), Some(0)), "unspecified");
    assert_eq!(firefox_cookie_same_site(Some(0), None), "no_restriction");
    assert_eq!(firefox_cookie_same_site(Some(2), None), "strict");
}

/// ts: Firefox SQLite backup includes current WAL and excludes private/container identities
#[test]
fn firefox_sqlite_backup_includes_current_wal_and_excludes_private_container_identities() {
    let folder = tempfile::Builder::new().prefix("aiden-browser-cookie-test-").tempdir().unwrap();
    let file = folder.path().join("cookies.sqlite");
    // The writer stays open for the whole read, so the rows live only in the WAL.
    let database = rusqlite::Connection::open(&file).unwrap();
    database
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA user_version=16; CREATE TABLE moz_cookies(host TEXT,name TEXT,value TEXT,path TEXT,expiry INTEGER,isSecure INTEGER,isHttpOnly INTEGER,sameSite INTEGER,originAttributes TEXT)",
        )
        .unwrap();
    let mut insert = database.prepare("INSERT INTO moz_cookies VALUES(?,?,?,?,?,?,?,?,?)").unwrap();
    insert
        .execute(rusqlite::params!["example.com", "session", "live-wal", "/", 2_000_000_000_000_i64, 1, 1, 1, ""])
        .unwrap();
    insert
        .execute(rusqlite::params![
            "example.com",
            "session",
            "container",
            "/",
            2_000_000_000_000_i64,
            1,
            1,
            1,
            "^userContextId=1"
        ])
        .unwrap();
    let (cookies, _skipped) = read_browser_cookie_database(
        &BrowserImportSource {
            id: "test".to_owned(),
            browser: "Firefox".to_owned(),
            profile: "test".to_owned(),
            path: file.to_string_lossy().into_owned(),
            running: false,
            engine: ImportEngine::Firefox,
        },
        None,
    )
    .unwrap();
    assert_eq!(cookies.len(), 1);
    assert_eq!(cookies[0].value, "live-wal");
    assert_eq!(cookies[0].expiration_date, Some(2_000_000_000.0));
    assert_eq!(cookies[0].domain, None);
    drop(insert);
    drop(database);
}

/// ts: Safari parser rejects truncated pages and forged page/record offsets
#[test]
fn safari_parser_rejects_truncated_pages_and_forged_page_record_offsets() {
    assert!(parse_safari_cookies(b"cook").is_err());
    let mut header = vec![0u8; 12];
    header[..4].copy_from_slice(b"cook");
    header[4..8].copy_from_slice(&1u32.to_be_bytes());
    header[8..12].copy_from_slice(&1000u32.to_be_bytes());
    assert!(parse_safari_cookies(&header).is_err());
    let mut empty = vec![0u8; 8];
    empty[..4].copy_from_slice(b"cook");
    assert_eq!(parse_safari_cookies(&empty), Ok(vec![]));
}

/// `withBrowserProfiles`: a temp home with `custom config` (XDG) and `chrome config` roots.
struct Profiles {
    _dir: tempfile::TempDir,
    home: PathBuf,
    xdg: PathBuf,
    chrome: PathBuf,
}

impl Profiles {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("aiden-browser-discovery-").tempdir().unwrap();
        let home = dir.path().to_path_buf();
        Self { xdg: home.join("custom config"), chrome: home.join("chrome config"), home, _dir: dir }
    }

    fn add_profile(&self, root: &Path, browser: &str) -> String {
        self.add_profile_in(root, browser, "Default")
    }

    fn add_profile_in(&self, root: &Path, browser: &str, folder: &str) -> String {
        let file = root.join(browser).join(folder).join("Network").join("Cookies");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // Discovery must only stat cookie databases, never parse credentials or values.
        std::fs::write(&file, "not a cookie database").unwrap();
        file.to_string_lossy().into_owned()
    }
}

fn env(pairs: &[(&str, &Path)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.to_string_lossy().into_owned())).collect()
}

fn paths(sources: &[BrowserImportSource]) -> Vec<String> {
    sources.iter().map(|s| s.path.clone()).collect()
}

/// `noRunningBrowsers`.
fn no_running_browsers() -> HashSet<String> {
    HashSet::new()
}

/// ts: Linux browser discovery uses XDG config profiles instead of stale default profiles
#[test]
fn linux_browser_discovery_uses_xdg_config_profiles_instead_of_stale_default_profiles() {
    let p = Profiles::new();
    let chrome = p.add_profile_in(&p.xdg, "google-chrome", "Profile 2");
    let brave = p.add_profile(&p.xdg, "BraveSoftware/Brave-Browser");
    std::fs::write(
        p.xdg.join("google-chrome").join("Local State"),
        serde_json::json!({ "profile": { "info_cache": { "Profile 2": { "name": "Work" } } } }).to_string(),
    )
    .unwrap();
    p.add_profile(&p.home.join(".config"), "google-chrome");
    let env = env(&[("XDG_CONFIG_HOME", &p.xdg)]);
    let running = HashSet::from(["Chrome".to_owned()]);
    let sources = browser_import_sources("linux", &p.home, &env, &running);
    assert_eq!(paths(&sources), [chrome, brave]);
    assert_eq!(sources[0].profile, "Work");
    assert!(sources[0].running);
    assert!(!sources[1].running);
    assert_eq!(browser_import_sources("linux", &p.home, &env, &running), sources);
}

/// ts: Linux Chrome config override takes precedence without relocating other browsers
#[test]
fn linux_chrome_config_override_takes_precedence_without_relocating_other_browsers() {
    let p = Profiles::new();
    let expected_chrome = p.add_profile(&p.chrome, "google-chrome");
    let expected_brave = p.add_profile(&p.xdg, "BraveSoftware/Brave-Browser");
    p.add_profile(&p.xdg, "google-chrome");
    p.add_profile(&p.chrome, "BraveSoftware/Brave-Browser");
    let sources = browser_import_sources(
        "linux",
        &p.home,
        &env(&[("XDG_CONFIG_HOME", &p.xdg), ("CHROME_CONFIG_HOME", &p.chrome)]),
        &no_running_browsers(),
    );
    assert_eq!(paths(&sources), [expected_chrome, expected_brave]);
}

/// ts: Linux browser config defaults ignore empty or relative environment overrides
#[test]
fn linux_browser_config_defaults_ignore_empty_or_relative_environment_overrides() {
    let p = Profiles::new();
    let fallback = p.add_profile(&p.home.join(".config"), "google-chrome");
    let configured = p.add_profile(&p.xdg, "google-chrome");
    let envs: [HashMap<String, String>; 3] = [
        HashMap::new(),
        HashMap::from([
            ("XDG_CONFIG_HOME".to_owned(), String::new()),
            ("CHROME_CONFIG_HOME".to_owned(), String::new()),
        ]),
        HashMap::from([
            ("XDG_CONFIG_HOME".to_owned(), "relative-config".to_owned()),
            ("CHROME_CONFIG_HOME".to_owned(), "relative-chrome".to_owned()),
        ]),
    ];
    for env in envs {
        let sources = browser_import_sources("linux", &p.home, &env, &no_running_browsers());
        assert_eq!(paths(&sources), std::slice::from_ref(&fallback));
    }
    let mut env = env(&[("XDG_CONFIG_HOME", &p.xdg)]);
    env.insert("CHROME_CONFIG_HOME".to_owned(), "relative-chrome".to_owned());
    let sources = browser_import_sources("linux", &p.home, &env, &no_running_browsers());
    assert_eq!(paths(&sources), [configured]);
}

/// ts: Linux browser discovery does not substitute old profiles when configured root is absent
#[test]
fn linux_browser_discovery_does_not_substitute_old_profiles_when_configured_root_is_absent() {
    let p = Profiles::new();
    p.add_profile(&p.home.join(".config"), "google-chrome");
    assert_eq!(
        browser_import_sources("linux", &p.home, &env(&[("XDG_CONFIG_HOME", &p.xdg)]), &no_running_browsers()),
        vec![]
    );
}

/// ts: macOS browser discovery keeps Application Support regardless of Linux overrides
#[test]
fn macos_browser_discovery_keeps_application_support_regardless_of_linux_overrides() {
    let p = Profiles::new();
    let expected = p.add_profile(&p.home.join("Library/Application Support"), "Google/Chrome");
    p.add_profile(&p.xdg, "google-chrome");
    p.add_profile(&p.chrome, "google-chrome");
    let sources = browser_import_sources(
        "darwin",
        &p.home,
        &env(&[("XDG_CONFIG_HOME", &p.xdg), ("CHROME_CONFIG_HOME", &p.chrome)]),
        &no_running_browsers(),
    );
    assert_eq!(paths(&sources), [expected]);
}

/// rust-only (a main v0.74 title): Linux discovers upstream Chromium alongside Chrome and tracks Chromium running state
#[test]
fn linux_discovers_upstream_chromium_alongside_chrome_and_tracks_chromium_running_state() {
    let p = Profiles::new();
    let chrome = p.add_profile(&p.chrome, "google-chrome");
    let chromium = p.add_profile(&p.xdg, "chromium");
    p.add_profile(&p.chrome, "chromium");
    let running = running_browsers_in("/usr/lib/chromium/chromium\n/usr/bin/bash\n");
    let sources = browser_import_sources(
        "linux",
        &p.home,
        &env(&[("XDG_CONFIG_HOME", &p.xdg), ("CHROME_CONFIG_HOME", &p.chrome)]),
        &running,
    );
    let found: Vec<_> = sources.into_iter().map(|source| (source.browser, source.path, source.running)).collect();
    assert_eq!(found, [("Chrome".to_owned(), chrome, false), ("Chromium".to_owned(), chromium, true)]);
}

/// rust-only (a main v0.74 title): Linux default ~/.config/chromium and macOS Chromium profiles are discovered
#[test]
fn linux_default_config_chromium_and_macos_chromium_profiles_are_discovered() {
    let p = Profiles::new();
    let on_linux = p.add_profile(&p.home.join(".config"), "chromium");
    let on_a_mac = p.add_profile(&p.home.join("Library/Application Support"), "Chromium");
    for (platform, expected) in [("linux", on_linux), ("darwin", on_a_mac)] {
        let sources = browser_import_sources(platform, &p.home, &HashMap::new(), &no_running_browsers());
        let found: Vec<_> = sources.into_iter().map(|source| (source.browser, source.path)).collect();
        assert_eq!(found, [("Chromium".to_owned(), expected)]);
    }
}
