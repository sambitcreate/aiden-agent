//! Browser cookie import discovery and parsing (`main/services/browser/import.ts`):
//! Chrome/Edge/Brave/Vivaldi/Opera/Arc/Helium, Firefox, and Safari.
//!
//! Privacy rule: `browser_import_sources` only discovers known local paths and never reads
//! cookie values or credentials; decryption/reading happens exclusively on explicit Import.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use aes::Aes128;
use aiden_core::spawn_lock::SpawnLocked as _;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use sha2::{Digest, Sha256};

mod electron;

pub use electron::{PREVIOUS_AIDEN, electron_browser_source};

/// One discovered external browser profile source (`BrowserImportSource`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserImportSource {
    /// Opaque deterministic source id.
    pub id: String,
    /// Browser display name (`"Chrome"`, `"Firefox"`, `"Safari"`, ...).
    pub browser: String,
    /// Profile display name.
    pub profile: String,
    /// Cookie store path on disk.
    pub path: String,
    /// Whether this browser is currently running.
    pub running: bool,
    /// Engine family (`chromium`, `firefox`, `safari`).
    #[serde(skip)]
    pub engine: ImportEngine,
}

/// External browser cookie storage format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportEngine {
    /// Chromium SQLite `cookies` DB with AES-128-CBC v10/v11 encryption.
    #[default]
    Chromium,
    /// Firefox SQLite `moz_cookies` DB.
    Firefox,
    /// Safari `Cookies.binarycookies` binary format.
    Safari,
}

/// Decoded cookie ready to inject into the browser engine (`CookiesSetDetails`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedCookie {
    /// Target URL (`https://host/path`).
    pub url: String,
    /// Domain (only set for leading-dot domain cookies; omitted for host-only cookies).
    pub domain: Option<String>,
    /// Cookie path.
    pub path: String,
    /// Cookie name.
    pub name: String,
    /// Cookie value.
    pub value: String,
    /// Secure flag.
    pub secure: bool,
    /// HttpOnly flag.
    pub http_only: bool,
    /// SameSite (`"no_restriction" | "lax" | "strict" | "unspecified"`).
    pub same_site: String,
    /// Optional expiration UNIX timestamp in seconds.
    pub expiration_date: Option<f64>,
}

/// Result of importing cookies (`BrowserImportResult`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserImportResult {
    /// Count of cookies imported.
    pub imported: usize,
    /// Count of cookies skipped (expired, partitioned, invalid).
    pub skipped: usize,
    /// User-visible warnings.
    pub warnings: Vec<String>,
}

struct ChromiumDef {
    id: &'static str,
    name: &'static str,
    mac: &'static [&'static str],
    linux: &'static [&'static str],
    /// macOS Keychain service and account of the browser's Safe Storage key.
    service: &'static str,
    account: &'static str,
    /// Linux Secret Service `application` attribute.
    application: &'static str,
}

const CHROMIUM_DEFS: &[ChromiumDef] = &[
    ChromiumDef {
        id: "chrome",
        name: "Chrome",
        mac: &["Google", "Chrome"],
        linux: &["google-chrome"],
        service: "Chrome Safe Storage",
        account: "Chrome",
        application: "chrome",
    },
    ChromiumDef {
        id: "chromium",
        name: "Chromium",
        mac: &["Chromium"],
        linux: &["chromium"],
        service: "Chromium Safe Storage",
        account: "Chromium",
        application: "chromium",
    },
    ChromiumDef {
        id: "edge",
        name: "Microsoft Edge",
        mac: &["Microsoft Edge"],
        linux: &["microsoft-edge"],
        service: "Microsoft Edge Safe Storage",
        account: "Microsoft Edge",
        application: "msedge",
    },
    ChromiumDef {
        id: "brave",
        name: "Brave",
        mac: &["BraveSoftware", "Brave-Browser"],
        linux: &["BraveSoftware", "Brave-Browser"],
        service: "Brave Safe Storage",
        account: "Brave",
        application: "brave",
    },
    ChromiumDef {
        id: "vivaldi",
        name: "Vivaldi",
        mac: &["Vivaldi"],
        linux: &["vivaldi"],
        service: "Vivaldi Safe Storage",
        account: "Vivaldi",
        application: "vivaldi",
    },
    ChromiumDef {
        id: "opera",
        name: "Opera",
        mac: &["com.operasoftware.Opera"],
        linux: &["opera"],
        service: "Opera Safe Storage",
        account: "Opera",
        application: "opera",
    },
    ChromiumDef {
        id: "arc",
        name: "Arc",
        mac: &["Arc", "User Data"],
        linux: &[],
        service: "Arc Safe Storage",
        account: "Arc",
        application: "",
    },
    ChromiumDef {
        id: "helium",
        name: "Helium",
        mac: &["net.imput.helium"],
        linux: &["net.imput.helium"],
        service: "Helium Storage Key",
        account: "Helium",
        application: "chromium",
    },
];

fn source_id(browser: &str, file: &Path) -> String {
    let digest = Sha256::digest(file.to_string_lossy().as_bytes());
    let hex: String = digest.iter().take(10).map(|b| format!("{b:02x}")).collect();
    format!("{browser}-{hex}")
}

/// Discover installed browser cookie stores without reading any credentials or cookie values
/// (`browserImportSources`).
pub fn browser_import_sources(
    platform: &str,
    home: &Path,
    env: &HashMap<String, String>,
    running_browsers: &HashSet<String>,
) -> Vec<BrowserImportSource> {
    let mut registry: indexmap::IndexMap<String, BrowserImportSource> = indexmap::IndexMap::new();
    let mut register = |browser: &str, profile: String, path: PathBuf, engine: ImportEngine| {
        let id = source_id(browser, &path);
        registry.insert(
            id.clone(),
            BrowserImportSource {
                id,
                browser: browser.to_owned(),
                profile,
                path: path.to_string_lossy().into_owned(),
                running: running_browsers.contains(browser),
                engine,
            },
        );
    };

    let config_home = env
        .get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let chrome_config_home = env
        .get("CHROME_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| config_home.clone());

    if platform == "darwin" || platform == "linux" {
        for def in CHROMIUM_DEFS {
            let parts = if platform == "darwin" { def.mac } else { def.linux };
            if parts.is_empty() {
                continue;
            }
            let mut root = if platform == "darwin" {
                home.join("Library/Application Support")
            } else if def.id == "chrome" {
                chrome_config_home.clone()
            } else {
                config_home.clone()
            };
            for part in parts {
                root = root.join(part);
            }
            // `Object.keys(info_cache)` order: the Local State insertion order.
            let info_cache: indexmap::IndexMap<String, Option<String>> =
                std::fs::read_to_string(root.join("Local State"))
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .and_then(|v| v.pointer("/profile/info_cache")?.as_object().cloned())
                    .map(|m| {
                        m.into_iter()
                            .map(|(k, v)| {
                                let name = v.get("name").and_then(|n| n.as_str()).map(str::to_owned);
                                (k, name)
                            })
                            .collect()
                    })
                    .unwrap_or_default();

            let mut folders: indexmap::IndexSet<String> = indexmap::IndexSet::new();
            folders.insert("Default".to_owned());
            for k in info_cache.keys() {
                folders.insert(k.clone());
            }
            if let Ok(entries) = std::fs::read_dir(&root) {
                for entry in entries.flatten() {
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if let Some(rest) = name.strip_prefix("Profile ")
                            && !rest.is_empty()
                            && rest.chars().all(|c| c.is_ascii_digit())
                        {
                            folders.insert(name);
                        }
                    }
                }
            }
            folders.insert(String::new());

            for folder in folders {
                if folder.contains('/') || folder.contains('\\') || folder == ".." {
                    continue;
                }
                let base = if folder.is_empty() { root.clone() } else { root.join(&folder) };
                for file in [base.join("Network").join("Cookies"), base.join("Cookies")] {
                    if file.is_file() {
                        let prof_name = info_cache.get(&folder).cloned().flatten().unwrap_or_else(|| folder.clone());
                        register(def.name, prof_name, file, ImportEngine::Chromium);
                        break;
                    }
                }
            }
        }
    }

    let firefox_root = match platform {
        "darwin" => home.join("Library/Application Support/Firefox"),
        "win32" => env.get("APPDATA").map(PathBuf::from).unwrap_or_else(|| home.to_path_buf()).join("Mozilla/Firefox"),
        _ => home.join(".mozilla/firefox"),
    };
    if let Ok(ini) = std::fs::read_to_string(firefox_root.join("profiles.ini")) {
        let mut sections: Vec<HashMap<String, String>> = Vec::new();
        let mut current: Option<HashMap<String, String>> = None;
        for line in ini.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                if let Some(sec) = current.take() {
                    sections.push(sec);
                }
                current = Some(HashMap::new());
            } else if let Some((k, v)) = trimmed.split_once('=')
                && !k.is_empty()
                && let Some(sec) = current.as_mut()
            {
                sec.insert(k.to_owned(), v.to_owned());
            }
        }
        if let Some(sec) = current {
            sections.push(sec);
        }
        for sec in sections {
            let Some(rel_path) = sec.get("Path") else { continue };
            let folder = if sec.get("IsRelative").map(String::as_str) == Some("0") {
                PathBuf::from(rel_path)
            } else {
                firefox_root.join(rel_path)
            };
            let file = folder.join("cookies.sqlite");
            if file.is_file() {
                let name = sec
                    .get("Name")
                    .cloned()
                    .or_else(|| folder.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "Default".to_owned());
                register("Firefox", name, file, ImportEngine::Firefox);
            }
        }
    }

    if platform == "darwin" {
        let container = home.join("Library/Containers/com.apple.Safari/Data/Library");
        for file in
            [container.join("Cookies/Cookies.binarycookies"), home.join("Library/Cookies/Cookies.binarycookies")]
        {
            if file.is_file() {
                register("Safari", "Default".to_owned(), file, ImportEngine::Safari);
                break;
            }
        }
    }

    registry.into_values().collect()
}

/// Build cookie scope (`url`, `path`, optional `domain`) enforcing host-only vs domain cookies
/// (`browserCookieScope`).
pub fn browser_cookie_scope(
    domain: &str,
    cookie_path: &str,
    secure: bool,
) -> Result<(String, Option<String>, String), String> {
    if domain.is_empty() || domain.chars().any(|c| c.is_whitespace() || matches!(c, '/' | ':' | '?' | '#' | '@' | '\\'))
    {
        return Err("Invalid cookie domain.".to_owned());
    }
    let host = domain.strip_prefix('.').unwrap_or(domain);
    let pathname = if cookie_path.starts_with('/') { cookie_path.to_owned() } else { "/".to_owned() };
    let url = format!("{}://{host}{pathname}", if secure { "https" } else { "http" });
    let out_domain = domain.starts_with('.').then(|| domain.to_owned());
    Ok((url, out_domain, pathname))
}

/// Derive the 16-byte Chromium Safe Storage AES-128-CBC cookie key via PBKDF2-HMAC-SHA1
/// (`saltysalt`, 1003 iterations on macOS, 1 iteration on Linux).
pub fn derive_chromium_cookie_key(password: &[u8], iterations: u32) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", iterations.max(1), &mut key);
    key
}

/// Decrypt a Chromium `v10`/`v11` AES-128-CBC cookie payload, verifying the v24+ SHA-256 domain
/// hash prefix (`decryptBrowserCookie`).
pub fn decrypt_browser_cookie(payload: &[u8], key: &[u8], domain: &str, version: i64) -> Option<String> {
    if payload.len() < 3 || (payload[0..3] != *b"v10" && payload[0..3] != *b"v11") || key.len() != 16 {
        return None;
    }
    let iv = [b' '; 16];
    let dec = cbc::Decryptor::<Aes128>::new_from_slices(key, &iv).ok()?;
    let mut buf = payload[3..].to_vec();
    let plain = dec.decrypt_padded::<Pkcs7>(&mut buf).ok()?;
    let slice = if version >= 24 {
        let hash = Sha256::digest(domain.as_bytes());
        if plain.len() < 32 || plain[..32] != hash[..] {
            return None;
        }
        &plain[32..]
    } else {
        plain
    };
    String::from_utf8(slice.to_vec()).ok()
}

/// Convert Firefox cookie expiry across schema v16 millisecond transition (`firefoxCookieExpiry`).
pub fn firefox_cookie_expiry(expiry: i64, version: i64) -> Option<i64> {
    if expiry <= 0 {
        return None;
    }
    Some(if version >= 16 { expiry / 1000 } else { expiry })
}

/// Map Firefox `sameSite` and `rawSameSite` integers to Chromium strings (`firefoxCookieSameSite`).
pub fn firefox_cookie_same_site(value: Option<i64>, raw_value: Option<i64>) -> &'static str {
    let Some(v) = value else {
        return "unspecified";
    };
    if v == 1 && raw_value == Some(0) {
        return "unspecified";
    }
    match v {
        0 => "no_restriction",
        1 => "lax",
        2 => "strict",
        _ => "unspecified",
    }
}

/// Parse Safari `Cookies.binarycookies` binary format with strict bounds/overlap validation
/// (`parseSafariCookies`).
pub fn parse_safari_cookies(buffer: &[u8]) -> Result<Vec<ImportedCookie>, String> {
    let invalid = || "Safari's cookie file is malformed.".to_owned();
    if buffer.len() < 8 || &buffer[0..4] != b"cook" {
        return Err(invalid());
    }
    let count = u32::from_be_bytes(buffer[4..8].try_into().map_err(|_| invalid())?) as usize;
    if count > 10_000 || 8 + count * 4 > buffer.len() {
        return Err(invalid());
    }
    let mut cookies = Vec::new();
    let mut start = 8 + count * 4;
    for i in 0..count {
        let size = u32::from_be_bytes(buffer[8 + i * 4..12 + i * 4].try_into().map_err(|_| invalid())?) as usize;
        if size < 12 || start + size > buffer.len() {
            return Err(invalid());
        }
        let page = &buffer[start..start + size];
        start += size;
        let records = u32::from_le_bytes(page[4..8].try_into().map_err(|_| invalid())?) as usize;
        let table_end = 12 + records * 4;
        if table_end > page.len() {
            return Err(invalid());
        }
        let mut accepted: Vec<(usize, usize)> = Vec::new();
        for j in 0..records {
            let offset = u32::from_le_bytes(page[8 + j * 4..12 + j * 4].try_into().map_err(|_| invalid())?) as usize;
            if offset < table_end || offset + 56 > page.len() {
                return Err(invalid());
            }
            let record_size = u32::from_le_bytes(page[offset..offset + 4].try_into().map_err(|_| invalid())?) as usize;
            let end = offset.checked_add(record_size).ok_or_else(invalid)?;
            if record_size < 56 || end > page.len() || accepted.iter().any(|&(a, b)| offset < b && end > a) {
                return Err(invalid());
            }
            accepted.push((offset, end));
            let record = &page[offset..end];
            let read_cstr = |pos: usize| -> Result<String, String> {
                let field = u32::from_le_bytes(record[pos..pos + 4].try_into().map_err(|_| invalid())?) as usize;
                if field < 56 || field >= record.len() {
                    return Err(invalid());
                }
                let nul = record[field..].iter().position(|&b| b == 0).ok_or_else(invalid)?;
                String::from_utf8(record[field..field + nul].to_vec()).map_err(|_| invalid())
            };
            let domain = read_cstr(16)?;
            let name = read_cstr(20)?;
            let cookie_path = read_cstr(24)?;
            let value = read_cstr(28)?;
            let flags = u32::from_le_bytes(record[8..12].try_into().map_err(|_| invalid())?);
            let expires = f64::from_le_bytes(record[40..48].try_into().map_err(|_| invalid())?);
            if domain.is_empty() || name.is_empty() {
                continue;
            }
            if !expires.is_finite() {
                return Err(invalid());
            }
            let secure = (flags & 1) != 0;
            let (url, out_domain, out_path) = browser_cookie_scope(&domain, &cookie_path, secure)?;
            cookies.push(ImportedCookie {
                url,
                domain: out_domain,
                path: out_path,
                name,
                value,
                secure,
                http_only: (flags & 4) != 0,
                same_site: "lax".to_owned(),
                expiration_date: (expires > 0.0).then(|| expires.floor() + 978_307_200.0),
            });
        }
    }
    let trailer = buffer.len() - start;
    let valid_trailer = trailer == 0
        || trailer == 8
        || (trailer >= 12
            && u32::from_be_bytes(buffer[start + 8..start + 12].try_into().map_err(|_| invalid())?) as usize + 12
                == trailer);
    if !valid_trailer {
        return Err(invalid());
    }
    Ok(cookies)
}

/// Read cookies from a Firefox or Chromium SQLite cookie database via SQLite online backup
/// (`readBrowserCookieDatabase`, reading consistent WAL transactions).
pub fn read_browser_cookie_database(
    source: &BrowserImportSource,
    chromium_key: Option<&[u8]>,
) -> Result<(Vec<ImportedCookie>, usize), String> {
    read_browser_cookie_database_with(source, "", &mut || Ok(chromium_key.map(<[u8]>::to_vec)))
}

/// [`read_browser_cookie_database`] as `importBrowserCookies` runs it: `chromium_key` is asked
/// only when a row holds an encrypted value that needs it (on Linux only `v11` payloads; `v10`
/// uses Chromium's built-in `peanuts` key), so the Keychain is never reached for nothing.
pub fn read_browser_cookie_database_with(
    source: &BrowserImportSource,
    platform: &str,
    chromium_key: &mut dyn FnMut() -> Result<Option<Vec<u8>>, String>,
) -> Result<(Vec<ImportedCookie>, usize), String> {
    let temp_dir = std::env::temp_dir().join(format!("aiden-browser-import-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&temp_dir).map_err(|e| e.to_string())?;
    let target = temp_dir.join("cookies.sqlite");
    let res = (|| -> Result<(Vec<ImportedCookie>, usize), String> {
        {
            let src_conn =
                rusqlite::Connection::open_with_flags(&source.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .map_err(|e| e.to_string())?;
            let escaped = target.to_string_lossy().replace('\'', "''");
            src_conn.execute(&format!("VACUUM INTO '{escaped}'"), []).map_err(|e| e.to_string())?;
        }
        let db = rusqlite::Connection::open_with_flags(&target, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
        let mut cookies = Vec::new();
        let mut skipped = 0usize;

        if source.engine == ImportEngine::Firefox {
            let mut stmt = db.prepare("PRAGMA table_info(moz_cookies)").map_err(|e| e.to_string())?;
            let columns: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect();
            let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap_or(0);
            if !columns.iter().any(|c| c == "originAttributes") {
                return Err("Firefox's cookie schema is unsupported.".to_owned());
            }
            let has_raw = columns.iter().any(|c| c == "rawSameSite");
            let sql = format!(
                "SELECT host,name,value,path,expiry,isSecure,isHttpOnly,sameSite,{} FROM moz_cookies WHERE originAttributes = '' LIMIT 50000",
                if has_raw { "rawSameSite" } else { "null AS rawSameSite" }
            );
            let mut q = db.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = q
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4).unwrap_or(0),
                        row.get::<_, i64>(5).unwrap_or(0),
                        row.get::<_, i64>(6).unwrap_or(0),
                        row.get::<_, Option<i64>>(7).unwrap_or(None),
                        row.get::<_, Option<i64>>(8).unwrap_or(None),
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                let (host, name, value, path, expiry_raw, is_sec, is_http, ss, raw_ss) = row;
                let secure = is_sec == 1;
                match browser_cookie_scope(&host, &path, secure) {
                    Ok((url, domain, out_path)) => {
                        let expiry = firefox_cookie_expiry(expiry_raw, version);
                        let same_site =
                            firefox_cookie_same_site(ss, if (10..=14).contains(&version) { raw_ss } else { None });
                        cookies.push(ImportedCookie {
                            url,
                            domain,
                            path: out_path,
                            name,
                            value,
                            secure,
                            http_only: is_http == 1,
                            same_site: same_site.to_owned(),
                            expiration_date: expiry.map(|e| e as f64),
                        });
                    }
                    Err(_) => skipped += 1,
                }
            }
        } else {
            let version: i64 = db
                .query_row("SELECT value FROM meta WHERE key='version'", [], |row| {
                    let s: String = row.get(0)?;
                    Ok(s.parse::<i64>().unwrap_or(0))
                })
                .unwrap_or(0);
            let mut stmt = db.prepare("PRAGMA table_info(cookies)").map_err(|e| e.to_string())?;
            let columns: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect();
            let has_top = columns.iter().any(|c| c == "top_frame_site_key");
            let sql = format!(
                "SELECT host_key,name,value,encrypted_value,path,CAST(expires_utc/1000000 AS REAL),is_secure,is_httponly,samesite,{} FROM cookies LIMIT 50000",
                if has_top { "top_frame_site_key" } else { "'' AS top_frame_site_key" }
            );
            let mut q = db.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = q
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2).unwrap_or_default(),
                        row.get::<_, Vec<u8>>(3).unwrap_or_default(),
                        row.get::<_, String>(4)?,
                        row.get::<_, f64>(5).unwrap_or(0.0),
                        row.get::<_, i64>(6).unwrap_or(0),
                        row.get::<_, i64>(7).unwrap_or(0),
                        row.get::<_, i64>(8).unwrap_or(-1),
                        row.get::<_, String>(9).unwrap_or_default(),
                    ))
                })
                .map_err(|e| e.to_string())?;
            let rows: Vec<_> = rows.flatten().collect();
            let linux = platform == "linux";
            let needs_key = rows.iter().any(|row| !row.3.is_empty() && (!linux || row.3.starts_with(b"v11")));
            let key = if needs_key { chromium_key()? } else { None };
            let legacy_linux_key = linux.then(|| derive_chromium_cookie_key(b"peanuts", 1));
            for row in rows {
                let (domain, name, plain_val, enc_val, path, exp_sec, is_sec, is_http, ss, top_key) = row;
                if !top_key.is_empty() {
                    skipped += 1;
                    continue;
                }
                let row_key = match legacy_linux_key.as_ref() {
                    Some(legacy) if enc_val.starts_with(b"v10") => Some(legacy.as_slice()),
                    _ => key.as_deref(),
                };
                let value = if !enc_val.is_empty() {
                    match row_key.and_then(|k| decrypt_browser_cookie(&enc_val, k, &domain, version)) {
                        Some(v) => v,
                        None => {
                            skipped += 1;
                            continue;
                        }
                    }
                } else {
                    plain_val
                };
                let secure = is_sec == 1;
                let expiry = exp_sec - 11_644_473_600.0;
                match browser_cookie_scope(&domain, &path, secure) {
                    Ok((url, out_domain, out_path)) => {
                        let same_site = match ss {
                            0 => "no_restriction",
                            1 => "lax",
                            2 => "strict",
                            _ => "unspecified",
                        };
                        cookies.push(ImportedCookie {
                            url,
                            domain: out_domain,
                            path: out_path,
                            name,
                            value,
                            secure,
                            http_only: is_http == 1,
                            same_site: same_site.to_owned(),
                            expiration_date: (expiry > 0.0).then_some(expiry),
                        });
                    }
                    Err(_) => skipped += 1,
                }
            }
        }
        Ok((cookies, skipped))
    })();
    drop(std::fs::remove_dir_all(&temp_dir));
    res
}

/// The Chromium definition a discovered source came from, by its browser display name.
fn chromium_def(browser: &str) -> Option<&'static ChromiumDef> {
    CHROMIUM_DEFS.iter().find(|def| def.name == browser)
}

/// The browser's cookie encryption key from the system credential store (`encryptionKey`):
/// the macOS Keychain's Safe Storage password (`/usr/bin/security`, which may ask the person),
/// or the Linux Secret Service (`secret-tool`). Reached only by the explicit Import action.
pub fn chromium_encryption_key(source: &BrowserImportSource, platform: &str) -> Result<Vec<u8>, String> {
    let def = chromium_def(&source.browser);
    let output = |program: &str, args: &[&str]| -> Option<String> {
        let out =
            std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output_locked().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let strip = |s: &str| s.strip_suffix('\n').map(|s| s.strip_suffix('\r').unwrap_or(s)).unwrap_or(s).to_owned();
    if platform == "darwin" {
        let password = def.and_then(|def| {
            output("/usr/bin/security", &["find-generic-password", "-s", def.service, "-a", def.account, "-w"])
        });
        return password.map(|p| derive_chromium_cookie_key(strip(&p).as_bytes(), 1003).to_vec()).ok_or_else(|| {
            format!(
                "Allow Aiden to read {}'s Safe Storage key in the macOS Keychain, then try importing again.",
                source.browser
            )
        });
    }
    let password = def
        .and_then(|def| output("secret-tool", &["lookup", "application", def.application]))
        .filter(|p| !p.trim().is_empty());
    password.map(|p| derive_chromium_cookie_key(strip(&p).as_bytes(), 1).to_vec()).ok_or_else(|| {
        let noun = if platform == "darwin" { "Mac" } else { "computer" };
        format!("{}'s cookie key is unavailable from this {noun}'s credential store.", source.browser)
    })
}

/// Browsers running now (`runningBrowsers`), from the process list: a running browser holds its
/// cookie store open, so Import asks the person to quit it first.
pub fn running_browsers(platform: &str) -> HashSet<String> {
    let (program, args): (&str, &[&str]) =
        if platform == "win32" { ("tasklist", &["/fo", "csv", "/nh"]) } else { ("/bin/ps", &["-axo", "comm="]) };
    let stdout = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output_locked()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    running_browsers_in(&stdout)
}

/// [`running_browsers`] over a process list's output, one command per line.
pub fn running_browsers_in(process_list: &str) -> HashSet<String> {
    const ALIASES: &[(&str, &[&str])] = &[
        ("Chrome", &["Google Chrome", "chrome", "google-chrome"]),
        ("Chromium", &["Chromium", "chromium", "chromium-browser"]),
        ("Microsoft Edge", &["Microsoft Edge", "msedge"]),
        ("Brave", &["Brave Browser", "brave", "brave-browser"]),
        ("Vivaldi", &["Vivaldi", "vivaldi-bin"]),
        ("Opera", &["Opera", "opera"]),
        ("Arc", &["Arc"]),
        ("Helium", &["Helium", "helium"]),
        ("Safari", &["Safari"]),
        ("Firefox", &["firefox", "Firefox"]),
    ];
    let names: Vec<String> = process_list
        .lines()
        .map(|line| {
            let line = line.trim();
            line.rsplit(['/', '\\']).next().unwrap_or(line).to_lowercase()
        })
        .collect();
    ALIASES
        .iter()
        .filter(|(_, executables)| {
            executables.iter().any(|executable| {
                let executable = executable.to_lowercase();
                names.iter().any(|name| *name == executable || name.starts_with(&format!("\"{executable}.exe\"")))
            })
        })
        .map(|(browser, _)| (*browser).to_owned())
        .collect()
}

/// One imported cookie as the engine's `cookies_set` takes it (Electron `CookiesSetDetails`):
/// its URL, its domain only when the source had a domain cookie (empty keeps it host-only).
pub fn imported_cookie_wire(cookie: &ImportedCookie) -> serde_json::Value {
    let mut wire = serde_json::json!({
        "url": cookie.url,
        "domain": cookie.domain.clone().unwrap_or_default(),
        "path": cookie.path,
        "name": cookie.name,
        "value": cookie.value,
        "secure": cookie.secure,
        "httpOnly": cookie.http_only,
        "sameSite": cookie.same_site,
    });
    if let Some(expires) = cookie.expiration_date {
        wire["expires"] = serde_json::json!(expires);
    }
    wire
}

/// `importBrowserCookies`: resolve the opaque `source_id` against freshly discovered `sources`
/// (a renderer-supplied path never reaches file IO), refuse a running browser, read its cookie
/// store (asking `chromium_key` only when needed), drop expired cookies and hand the rest to
/// `set`, which returns how many the target profile accepted.
pub fn import_browser_cookies(
    source_id: &str,
    sources: &[BrowserImportSource],
    platform: &str,
    now_secs: f64,
    chromium_key: &mut dyn FnMut(&BrowserImportSource) -> Result<Vec<u8>, String>,
    set: &mut dyn FnMut(&[ImportedCookie]) -> Result<usize, String>,
) -> Result<BrowserImportResult, String> {
    let Some(source) = sources.iter().find(|source| source.id == source_id) else {
        return Err("The selected browser profile is no longer available.".to_owned());
    };
    if source.running {
        return Err(format!("Quit {} before importing its cookies, then try again.", source.browser));
    }
    let (cookies, mut skipped) = if source.engine == ImportEngine::Safari {
        let buffer = std::fs::read(&source.path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                "Safari cookie access requires Full Disk Access for Aiden in System Settings. Grant it and retry importing."
                    .to_owned()
            } else {
                e.to_string()
            }
        })?;
        (parse_safari_cookies(&buffer)?, 0)
    } else {
        read_browser_cookie_database_with(source, platform, &mut || chromium_key(source).map(Some))?
    };
    let (fresh, expired): (Vec<_>, Vec<_>) =
        cookies.into_iter().partition(|c| c.expiration_date.is_none_or(|e| e == 0.0 || e >= now_secs));
    skipped += expired.len();
    let accepted = if fresh.is_empty() { 0 } else { set(&fresh)?.min(fresh.len()) };
    skipped += fresh.len() - accepted;
    Ok(BrowserImportResult {
        imported: accepted,
        skipped,
        warnings: if skipped > 0 {
            vec!["Some expired, partitioned, or unsupported cookies were skipped.".to_owned()]
        } else {
            Vec::new()
        },
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]
mod import_flow_tests {
    use super::*;

    /// A Chromium `Cookies` database with `rows` of `(host_key, name, value, encrypted_value,
    /// expires_utc_seconds_since_1601)`.
    fn chromium_store(dir: &Path, rows: &[(&str, &str, &str, &[u8], f64)]) -> BrowserImportSource {
        let path = dir.join("Cookies");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE meta(key TEXT, value TEXT); INSERT INTO meta VALUES('version','24');
             CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT,
               expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER, top_frame_site_key TEXT);",
        )
        .unwrap();
        for (host, name, value, encrypted, expires) in rows {
            db.execute(
                "INSERT INTO cookies VALUES(?1, ?2, ?3, ?4, '/', ?5, 1, 1, 1, '')",
                rusqlite::params![host, name, value, encrypted, (*expires * 1_000_000.0) as i64],
            )
            .unwrap();
        }
        BrowserImportSource {
            id: "chrome-1".to_owned(),
            browser: "Chrome".to_owned(),
            profile: "Default".to_owned(),
            path: path.to_string_lossy().into_owned(),
            running: false,
            engine: ImportEngine::Chromium,
        }
    }

    const EPOCH_1601: f64 = 11_644_473_600.0;

    #[test]
    fn plain_cookies_import_without_asking_for_the_key_and_expired_or_refused_ones_count_as_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_800_000_000.0;
        let source = chromium_store(
            dir.path(),
            &[
                ("example.test", "session", "a", b"", EPOCH_1601 + now + 3600.0),
                (".example.test", "pref", "b", b"", EPOCH_1601 + now + 3600.0),
                ("example.test", "old", "c", b"", EPOCH_1601 + now - 3600.0),
            ],
        );
        let mut asked = 0;
        let mut sent = Vec::new();
        let result = import_browser_cookies(
            "chrome-1",
            std::slice::from_ref(&source),
            "darwin",
            now,
            &mut |_| {
                asked += 1;
                Err("no key".to_owned())
            },
            &mut |cookies| {
                sent = cookies.iter().map(imported_cookie_wire).collect();
                Ok(cookies.len() - 1)
            },
        )
        .unwrap();
        assert_eq!(asked, 0, "no encrypted row, so the Keychain is never reached");
        assert_eq!(
            result,
            BrowserImportResult {
                imported: 1,
                skipped: 2,
                warnings: vec!["Some expired, partitioned, or unsupported cookies were skipped.".to_owned()],
            }
        );
        let names: Vec<&str> = sent.iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["session", "pref"]);
        assert_eq!(sent[0]["domain"], "", "a host-only cookie stays host-only");
        assert_eq!(sent[0]["url"], "https://example.test/");
        assert_eq!(sent[1]["domain"], ".example.test");
        assert_eq!(sent[0]["sameSite"], "lax");
        assert_eq!(sent[0]["httpOnly"], true);
    }

    #[test]
    fn an_encrypted_store_asks_for_the_key_once_and_a_refused_key_fails_the_import() {
        let dir = tempfile::tempdir().unwrap();
        let source = chromium_store(dir.path(), &[("example.test", "s", "", b"v10garbage-ciphertext", 0.0)]);
        let mut asked = 0;
        let error = import_browser_cookies(
            "chrome-1",
            std::slice::from_ref(&source),
            "darwin",
            1.0,
            &mut |_| {
                asked += 1;
                Err("Allow Aiden to read Chrome's Safe Storage key in the macOS Keychain, then try importing again."
                    .to_owned())
            },
            &mut |_| panic!("nothing is set when the key is refused"),
        )
        .unwrap_err();
        assert_eq!(asked, 1);
        assert!(error.contains("Safe Storage key"), "{error}");

        let result = import_browser_cookies(
            "chrome-1",
            std::slice::from_ref(&source),
            "darwin",
            1.0,
            &mut |_| Ok(derive_chromium_cookie_key(b"wrong", 1003).to_vec()),
            &mut |_| panic!("an undecryptable cookie is not set"),
        )
        .unwrap();
        assert_eq!((result.imported, result.skipped), (0, 1));
    }

    #[test]
    fn a_running_or_vanished_source_is_refused_before_any_file_is_read() {
        let mut source = BrowserImportSource {
            id: "firefox-1".to_owned(),
            browser: "Firefox".to_owned(),
            profile: "default".to_owned(),
            path: "/nonexistent/cookies.sqlite".to_owned(),
            running: true,
            engine: ImportEngine::Firefox,
        };
        let mut never = |_: &BrowserImportSource| -> Result<Vec<u8>, String> { panic!("no key") };
        let mut set = |_: &[ImportedCookie]| -> Result<usize, String> { panic!("no set") };
        assert_eq!(
            import_browser_cookies("firefox-1", std::slice::from_ref(&source), "darwin", 1.0, &mut never, &mut set),
            Err("Quit Firefox before importing its cookies, then try again.".to_owned())
        );
        source.running = false;
        assert_eq!(
            import_browser_cookies("other", std::slice::from_ref(&source), "darwin", 1.0, &mut never, &mut set),
            Err("The selected browser profile is no longer available.".to_owned())
        );
    }

    #[test]
    fn running_browsers_match_process_names_by_basename_case_insensitively() {
        let running = running_browsers_in(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n/usr/lib/firefox/firefox\nzsh\n",
        );
        assert_eq!(running, HashSet::from(["Chrome".to_owned(), "Firefox".to_owned()]));
        assert!(running_browsers_in("\"msedge.exe\",\"1234\"\n").contains("Microsoft Edge"));
    }
}
