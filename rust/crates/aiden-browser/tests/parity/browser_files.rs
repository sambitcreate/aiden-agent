//! port-of: main/services/browser/files.test.ts
//!
//! Every case drives the real `BrowserFileService` loopback listeners with a raw HTTP/1.1 client
//! (TS `node:http` `request`), so paths, methods and headers reach the server byte for byte.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

use aiden_browser::bot_workspaces::{forget_bot_browser_workspace, register_bot_browser_workspace};
use aiden_browser::files::{
    BROWSER_PREVIEW_AUTH_HEADER, BeforeReadHook, BrowserFileLifecycleEvent, BrowserFileReservation, BrowserFileService,
    BrowserFileServiceOptions, BrowserFileWorkspace, DiscoveryReadHook, PreparedBrowserFile,
    browser_preview_request_headers,
};
use aiden_browser::tools::BrowserAbortSignal;
use url::Url;

/// The Bot case registers the shared workspace id process-wide; the other cases read it.
static BOT_REGISTRY: RwLock<()> = RwLock::new(());

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap()
}

struct Fixture {
    _dir: tempfile::TempDir,
    folder: PathBuf,
    root: PathBuf,
    service: Arc<BrowserFileService>,
    workspace: Arc<Mutex<Option<BrowserFileWorkspace>>>,
    rt: tokio::runtime::Runtime,
}

fn fixture() -> Fixture {
    fixture_with(None, None)
}

fn fixture_with(before_read: Option<BeforeReadHook>, before_discovery_read: Option<DiscoveryReadHook>) -> Fixture {
    let dir = tempfile::Builder::new().prefix("aiden-browser-files-").tempdir().unwrap();
    let folder = dir.path().to_path_buf();
    let root = folder.join("workspace");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::create_dir(root.join("assets")).unwrap();
    std::fs::write(
        root.join("docs").join("index.html"),
        r#"<!doctype html><link href="style.css" rel="stylesheet"><script src="/assets/app.js"></script><p>Preview</p>"#,
    )
    .unwrap();
    std::fs::write(root.join("docs").join("style.css"), r#"body{background:url("/assets/icon.svg")}"#).unwrap();
    std::fs::write(root.join("assets").join("app.js"), "globalThis.ready = true;").unwrap();
    std::fs::write(root.join("assets").join("icon.svg"), r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).unwrap();
    std::fs::write(root.join("report.pdf"), "%PDF-1.7\nfixture document").unwrap();
    let workspace = Arc::new(Mutex::new(Some(BrowserFileWorkspace {
        id: "workspace".to_owned(),
        folder_path: Some(root.clone()),
        permission: "full".to_owned(),
    })));
    let lookup = Arc::clone(&workspace);
    let service = BrowserFileService::new(BrowserFileServiceOptions {
        get_workspace: Arc::new(move |id| if id == "workspace" { lookup.lock().unwrap().clone() } else { None }),
        before_read,
        before_discovery_read,
        on_lifecycle: None,
    });
    Fixture { _dir: dir, folder, root, service, workspace, rt: runtime() }
}

impl Fixture {
    /// `(await service.open(...)).url`; the reservation is left held, as TS leaves it.
    fn open(&self, path: &str, assets: Option<&[&str]>) -> Result<String, String> {
        self.reserve(path, None, assets, None).map(|r| r.url.clone())
    }

    fn reserve(
        &self,
        path: &str,
        prepared: Option<&PreparedBrowserFile>,
        assets: Option<&[&str]>,
        signal: Option<&BrowserAbortSignal>,
    ) -> Result<BrowserFileReservation, String> {
        let assets: Option<Vec<String>> = assets.map(|a| a.iter().map(|s| (*s).to_owned()).collect());
        self.rt.block_on(self.service.open("workspace", path, prepared, assets.as_deref(), signal))
    }

    fn prepare(&self, path: &str, assets: Option<&[&str]>) -> Result<PreparedBrowserFile, String> {
        let assets: Option<Vec<String>> = assets.map(|a| a.iter().map(|s| (*s).to_owned()).collect());
        self.service.prepare("workspace", path, assets.as_deref(), None)
    }

    fn set_workspace(&self, value: Option<BrowserFileWorkspace>) {
        *self.workspace.lock().unwrap() = value;
    }

    fn write(&self, relative: &str, contents: &str) {
        std::fs::write(self.root.join(relative), contents).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.service.shutdown();
    }
}

fn full(root: &Path) -> BrowserFileWorkspace {
    BrowserFileWorkspace {
        id: "workspace".to_owned(),
        folder_path: Some(root.to_path_buf()),
        permission: "full".to_owned(),
    }
}

#[derive(Debug)]
struct Raw {
    status: u16,
    body: String,
    headers: HashMap<String, String>,
}

#[derive(Default)]
struct RawOptions<'a> {
    path: Option<&'a str>,
    method: Option<&'a str>,
    headers: Vec<(String, String)>,
}

/// `raw(url, { path, method, headers })`: one HTTP/1.1 request; `Err` when the listener refuses or
/// drops the connection before a response (TS `assert.rejects(raw(...))`).
fn raw_with(url: &str, options: RawOptions<'_>) -> Result<Raw, String> {
    let parsed = Url::parse(url).unwrap();
    let host = format!("{}:{}", parsed.host_str().unwrap(), parsed.port().unwrap());
    let path = options.path.map(str::to_owned).unwrap_or_else(|| match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_owned(),
    });
    let mut stream = std::net::TcpStream::connect(&host).map_err(|e| e.to_string())?;
    // macOS refuses socket options on a connection the listener already dropped (EINVAL).
    stream.set_read_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
    let mut request = format!("{} {path} HTTP/1.1\r\n", options.method.unwrap_or("GET"));
    if !options.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        request.push_str(&format!("Host: {host}\r\n"));
    }
    for (k, v) in &options.headers {
        request.push_str(&format!("{k}: {v}\r\n"));
    }
    request.push_str("Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or_else(|| "socket hang up".to_owned())?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "socket hang up".to_owned())?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    Ok(Raw { status, body: body.to_owned(), headers })
}

fn raw(url: &str) -> Result<Raw, String> {
    raw_with(url, RawOptions::default())
}

fn raw_h(url: &str, headers: &[(String, String)]) -> Raw {
    raw_with(url, RawOptions { headers: headers.to_vec(), ..RawOptions::default() }).unwrap()
}

fn token_of(url: &str) -> String {
    Url::parse(url).unwrap().query_pairs().find(|(k, _)| k == "__aiden_preview").map(|(_, v)| v.into_owned()).unwrap()
}

fn authorization(url: &str) -> Vec<(String, String)> {
    vec![(BROWSER_PREVIEW_AUTH_HEADER.to_owned(), token_of(url))]
}

fn with(mut headers: Vec<(String, String)>, extra: &[(&str, &str)]) -> Vec<(String, String)> {
    headers.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    headers
}

fn join(url: &str, reference: &str) -> String {
    Url::parse(url).unwrap().join(reference).unwrap().as_str().to_owned()
}

fn origin(url: &str) -> String {
    Url::parse(url).unwrap().origin().ascii_serialization()
}

fn set(values: &[String]) -> BTreeSet<String> {
    values.iter().cloned().collect()
}

fn set_of(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|s| (*s).to_owned()).collect()
}

fn rejects<T: std::fmt::Debug>(result: Result<T, String>, pattern: &str) {
    let error = result.expect_err(pattern);
    assert!(error.contains(pattern), "{error:?} does not match /{pattern}/");
}

/// `entered()` / `await gate` for a synchronous seam.
#[derive(Clone, Default)]
struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    fn wait(&self) {
        let (lock, cvar) = &*self.0;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cvar.wait(open).unwrap();
        }
    }
    fn open(&self) {
        let (lock, cvar) = &*self.0;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}

/// `entered()` / `await gate` for the asynchronous `beforeRead` seam.
fn async_gate() -> (tokio::sync::watch::Sender<bool>, BeforeReadHook, mpsc::Receiver<()>) {
    let (open_tx, open_rx) = tokio::sync::watch::channel(false);
    let (entered_tx, entered_rx) = mpsc::channel();
    let entered_tx = Mutex::new(entered_tx);
    let hook: BeforeReadHook = Arc::new(move || {
        entered_tx.lock().unwrap().send(()).ok();
        let mut open = open_rx.clone();
        Box::pin(async move {
            drop(open.wait_for(|v| *v).await);
        })
    });
    (open_tx, hook, entered_rx)
}

/// ts: user discovery grants a bounded static workspace resource graph while agent preparation stays explicit
#[test]
fn user_discovery_grants_a_bounded_static_workspace_resource_graph_while_agent_preparation_stays_explicit() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    f.write(
        "assets/app.js",
        "import './module.js';export * from './reexport.js';import('./chunk.js');fetch('/assets/private.svg');",
    );
    for name in ["module.js", "reexport.js", "chunk.js"] {
        f.write(&format!("assets/{name}"), "export const ready=true;");
    }
    f.write("assets/private.svg", "private");
    let (discovered, warnings) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
    assert!(!discovered.requires_approval);
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(
        set(&discovered.asset_paths),
        set_of(&[
            "style.css",
            "../assets/app.js",
            "../assets/icon.svg",
            "../assets/module.js",
            "../assets/reexport.js",
            "../assets/chunk.js"
        ])
    );
    let assets: Vec<&str> = discovered.asset_paths.iter().map(String::as_str).collect();
    let opened = f.reserve("docs/index.html", Some(&discovered), Some(&assets), None).unwrap();
    for asset in ["/docs/style.css", "/assets/app.js", "/assets/icon.svg", "/assets/module.js", "/assets/chunk.js"] {
        assert_eq!(raw_h(&join(&opened.url, asset), &authorization(&opened.url)).status, 200, "{asset}");
    }
    assert_eq!(raw_h(&join(&opened.url, "/assets/private.svg"), &authorization(&opened.url)).status, 404);
    let agent = f.service.prepare("workspace", "docs/index.html", None, None).unwrap();
    assert_eq!(agent.asset_paths, Vec::<String>::new());
    let strict = f.reserve("docs/index.html", Some(&agent), None, None).unwrap();
    assert_ne!(origin(&strict.url), origin(&opened.url));
    assert_eq!(raw_h(&join(&strict.url, "/docs/style.css"), &authorization(&strict.url)).status, 404);
    let wider = f.open("docs/index.html", Some(&["../assets/private.svg"])).unwrap();
    assert_ne!(origin(&wider), origin(&opened.url));
    assert_eq!(raw_h(&join(&opened.url, "/assets/private.svg"), &authorization(&opened.url)).status, 404);
}

/// ts: document bases and relative CSS/module dependencies use browser URL resolution
#[test]
fn document_bases_and_relative_css_module_dependencies_use_browser_url_resolution() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    std::fs::create_dir(f.root.join("assets").join("nested")).unwrap();
    f.write(
        "docs/index.html",
        r#"<base href="/assets/"><link rel="stylesheet" href="nested/main.css"><script type="module">import "./nested/main.js"</script>"#,
    );
    f.write("assets/nested/main.css", r#"@import "../extra.css";body{background:url(../icon.svg)}"#);
    f.write("assets/extra.css", "body{color:red}");
    f.write("assets/nested/main.js", r#"export * from "../app.js""#);
    let (local, _) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
    assert_eq!(
        set(&local.asset_paths),
        set_of(&[
            "../assets/nested/main.css",
            "../assets/nested/main.js",
            "../assets/extra.css",
            "../assets/icon.svg",
            "../assets/app.js"
        ])
    );
    f.write(
        "docs/index.html",
        r#"<base href="https://example.invalid/"><link rel="stylesheet" href="style.css"><script type="module">import "./app.js"</script>"#,
    );
    let (remote, _) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
    assert_eq!(remote.asset_paths, Vec::<String>::new());
}

/// ts: discovery skips missing, secret, outside symlink and document references without preventing the entry opening
#[test]
fn discovery_skips_missing_secret_outside_symlink_and_document_references_without_preventing_the_entry_opening() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    std::fs::write(f.folder.join("outside.css"), "outside").unwrap();
    std::os::unix::fs::symlink(f.folder.join("outside.css"), f.root.join("docs").join("escape.css")).unwrap();
    f.write("docs/.hidden.css", "hidden");
    f.write("docs/other.html", "other");
    std::os::unix::fs::symlink("other.html", f.root.join("docs").join("disguised.css")).unwrap();
    std::os::unix::fs::symlink("../report.pdf", f.root.join("docs").join("disguised.svg")).unwrap();
    f.write(
        "docs/index.html",
        r#"<link rel="stylesheet" href="missing.css"><link rel="stylesheet" href="escape.css"><link rel="stylesheet" href=".hidden.css"><link rel="stylesheet" href="disguised.css"><img src="disguised.svg"><img src="other.html"><iframe src="other.html"></iframe><a href="other.html">Other</a>"#,
    );
    let (prepared, warnings) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
    assert_eq!(prepared.asset_paths, Vec::<String>::new());
    assert!(warnings.len() >= 3, "{warnings:?}");
    let opened = f.reserve("docs/index.html", Some(&prepared), None, None).unwrap();
    assert_eq!(raw(&opened.url).unwrap().status, 200);
}

/// ts: absolute URL spellings cannot impersonate the synthetic local resolution origin
#[test]
fn absolute_url_spellings_cannot_impersonate_the_synthetic_local_resolution_origin() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let external = [
        "http://aiden-preview.invalid/assets/app.js",
        "//aiden-preview.invalid/assets/app.js",
        "\\\\aiden-preview.invalid/assets/app.js",
        "/\\aiden-preview.invalid/assets/app.js",
        "h\nttp://aiden-preview.invalid/assets/app.js",
        "&#1;http://aiden-preview.invalid/assets/app.js",
    ];
    f.write("docs/index.html", &external.iter().map(|u| format!(r#"<script src="{u}"></script>"#)).collect::<String>());
    assert_eq!(
        f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap().0.asset_paths,
        Vec::<String>::new()
    );
    for base in ["http://aiden-preview.invalid/", "//aiden-preview.invalid/", "\\\\aiden-preview.invalid/"] {
        f.write("docs/index.html", &format!(r#"<base href="{base}"><script src="assets/app.js"></script>"#));
        assert_eq!(
            f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap().0.asset_paths,
            Vec::<String>::new(),
            "{base}"
        );
    }
}

/// ts: cycles are deduplicated and discovery file, source-byte and depth limits preserve a usable entry
#[test]
fn cycles_are_deduplicated_and_discovery_file_source_byte_and_depth_limits_preserve_a_usable_entry() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    f.write(
        "docs/index.html",
        &format!(
            r#"<link rel="stylesheet" href="cycle.css">{}"#,
            (0..80).map(|i| format!(r#"<img src="asset-{i}.svg">"#)).collect::<String>()
        ),
    );
    f.write("docs/cycle.css", r#"@import "cycle.css";"#);
    for i in 0..80 {
        f.write(&format!("docs/asset-{i}.svg"), "<svg/>");
    }
    let (many, warnings) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
    assert_eq!(many.display_paths.len(), 64);
    assert!(warnings.iter().any(|w| w.contains("limit")), "{warnings:?}");
    f.write("docs/index.html", r#"<link rel="stylesheet" href="deep-0.css">"#);
    for i in 0..12 {
        f.write(&format!("docs/deep-{i}.css"), &format!(r#"@import "deep-{}.css";"#, i + 1));
    }
    let (deep, warnings) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
    assert_eq!(deep.display_paths.len(), 9);
    assert!(warnings.iter().any(|w| w.contains("depth")), "{warnings:?}");
    f.write("docs/index.html", r#"<link rel="stylesheet" href="huge.css">"#);
    f.write("docs/huge.css", &format!("/*{}*/body{{background:url(hidden.svg)}}", "x".repeat(1024 * 1024)));
    let (huge, warnings) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
    assert_eq!(huge.asset_paths, vec!["huge.css".to_owned()]);
    assert!(warnings.iter().any(|w| w.contains("source size")), "{warnings:?}");
}

/// ts: discovered source contents are pinned and reopening edited sources creates a distinct immutable origin
#[test]
fn discovered_source_contents_are_pinned_and_reopening_edited_sources_creates_a_distinct_immutable_origin() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let open_discovered = || {
        let (prepared, _) = f.service.prepare_user_preview("workspace", "docs/index.html", None).unwrap();
        let assets: Vec<&str> = prepared.asset_paths.iter().map(String::as_str).collect();
        f.reserve("docs/index.html", Some(&prepared), Some(&assets), None).unwrap().url.clone()
    };
    let original = open_discovered();
    f.write("docs/style.css", "body{color:red}");
    assert_eq!(raw_h(&join(&original, "/docs/style.css"), &authorization(&original)).status, 409);
    let edited = open_discovered();
    assert_ne!(origin(&edited), origin(&original));
    assert_eq!(raw_h(&join(&edited, "/docs/style.css"), &authorization(&edited)).body, "body{color:red}");
    assert_eq!(raw_h(&join(&original, "/docs/style.css"), &authorization(&original)).status, 409);
    // An editor may save identical bytes with a new modification time.
    let asset_path = f.root.join("docs").join("style.css");
    let modified = std::fs::metadata(&asset_path).unwrap().modified().unwrap();
    std::fs::File::options()
        .write(true)
        .open(&asset_path)
        .unwrap()
        .set_modified(modified + Duration::from_millis(2000))
        .unwrap();
    let reopened = open_discovered();
    assert_ne!(origin(&reopened), origin(&edited));
    assert_eq!(raw_h(&join(&reopened, "/docs/style.css"), &authorization(&reopened)).body, "body{color:red}");
}

/// ts: in-place source edits, inode replacement and cancellation during discovery cannot publish a widened grant
#[test]
fn in_place_source_edits_inode_replacement_and_cancellation_during_discovery_cannot_publish_a_widened_grant() {
    let _bots = BOT_REGISTRY.read().unwrap();
    type Mutate = Box<dyn Fn(&Path) + Send>;
    let mutate: Arc<Mutex<Option<Mutate>>> = Arc::default();
    let hook_mutate = Arc::clone(&mutate);
    let f = fixture_with(
        None,
        Some(Arc::new(move |path: &Path| {
            if let Some(m) = &*hook_mutate.lock().unwrap() {
                m(path);
            }
        })),
    );
    let entry = f.root.join("docs").join("index.html");
    {
        let entry = entry.clone();
        *mutate.lock().unwrap() = Some(Box::new(move |path: &Path| {
            if path.to_string_lossy().ends_with("style.css") {
                std::fs::write(&entry, r#"<script src="/assets/private.js"></script>"#).unwrap();
            }
        }));
    }
    rejects(f.service.prepare_user_preview("workspace", "docs/index.html", None), "source changed");
    std::fs::write(&entry, r#"<link rel="stylesheet" href="style.css">"#).unwrap();
    {
        let entry = entry.clone();
        *mutate.lock().unwrap() = Some(Box::new(move |path: &Path| {
            if path == entry {
                std::fs::rename(&entry, format!("{}.old", entry.display())).unwrap();
                std::fs::write(&entry, r#"<script src="/assets/private.js"></script>"#).unwrap();
            }
        }));
    }
    rejects(f.service.prepare_user_preview("workspace", "docs/index.html", None), "changed");
    let controller = BrowserAbortSignal::new();
    {
        let controller = controller.clone();
        *mutate.lock().unwrap() = Some(Box::new(move |_: &Path| controller.abort("cancelled discovery")));
    }
    rejects(f.service.prepare_user_preview("workspace", "docs/index.html", Some(&controller)), "cancelled discovery");
}

/// ts: serves HTML unchanged with explicitly declared relative and root-relative assets
#[test]
fn serves_html_unchanged_with_explicitly_declared_relative_and_root_relative_assets() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let url = f.open("docs/index.html", Some(&["style.css", "../assets/app.js", "../assets/icon.svg"])).unwrap();
    assert!(f.service.is_preview_url(&url));
    assert!(f.service.is_preview_url(&join(&url, "/report.pdf")));
    assert!(!f.service.is_preview_url("http://127.0.0.1:1/report.pdf"));
    assert!(!f.service.is_preview_url("invalid"));
    let initial = raw(&url).unwrap();
    assert_eq!(initial.status, 200);
    assert_eq!(initial.body, std::fs::read_to_string(f.root.join("docs/index.html")).unwrap());
    assert!(initial.headers["content-type"].contains("text/html"));
    let headers = with(authorization(&url), &[("Sec-Fetch-Site", "same-origin")]);
    assert_eq!(raw_h(&join(&url, "style.css"), &headers).body, r#"body{background:url("/assets/icon.svg")}"#);
    assert_eq!(raw_h(&join(&url, "/assets/app.js"), &headers).body, "globalThis.ready = true;");
    assert!(raw_h(&join(&url, "/assets/icon.svg"), &headers).body.contains("<svg"));
    assert_eq!(initial.headers.get("cache-control").map(String::as_str), Some("no-store"));
    assert_eq!(initial.headers.get("referrer-policy").map(String::as_str), Some("no-referrer"));
    assert_eq!(initial.headers.get("access-control-allow-origin"), None);
    assert_eq!(initial.headers.get("set-cookie"), None);
    assert_eq!(initial.headers.get("cross-origin-resource-policy").map(String::as_str), Some("same-origin"));
    f.service.close_for_workspace("workspace");
    assert!(f.service.is_preview_url(&join(&url, "/report.pdf")));
}

/// ts: workspace previews implicitly authorize only the entry and declared assets, never siblings
#[test]
fn workspace_previews_implicitly_authorize_only_the_entry_and_declared_assets_never_siblings() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    f.write("payroll.js", "confidential payroll data");
    f.write("docs/other.html", "private sibling document");
    let prepared = f.prepare("docs/index.html", Some(&["style.css"])).unwrap();
    assert!(!prepared.requires_approval);
    let reservation = f.reserve("docs/index.html", Some(&prepared), Some(&["style.css"]), None).unwrap();
    let headers = with(authorization(&reservation.url), &[("Sec-Fetch-Site", "same-origin")]);
    assert_eq!(raw_h(&join(&reservation.url, "style.css"), &headers).status, 200);
    for route in ["/payroll.js", "/docs/other.html", "/report.pdf", "/assets/app.js", "/assets/icon.svg"] {
        let result = raw_h(&join(&reservation.url, route), &headers);
        assert_eq!(result.status, 404, "{route}");
        assert!(!result.body.contains("confidential payroll") && !result.body.contains("private sibling"));
    }
    reservation.release();
    f.set_workspace(Some(BrowserFileWorkspace { permission: "ask".to_owned(), ..full(&f.root) }));
    let ask = f.prepare("docs/index.html", Some(&["style.css"])).unwrap();
    assert!(!ask.requires_approval);
    let ask_reservation = f.reserve("docs/index.html", Some(&ask), Some(&["style.css"]), None).unwrap();
    assert_eq!(raw(&ask_reservation.url).unwrap().status, 200);
    ask_reservation.release();
}

/// ts: a second workspace document or expanded asset grant cannot widen an earlier origin
#[test]
fn a_second_workspace_document_or_expanded_asset_grant_cannot_widen_an_earlier_origin() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    f.write("docs/second.html", "second document");
    let first = f.open("docs/index.html", Some(&["style.css"])).unwrap();
    let first_headers = authorization(&first);
    let second = f.open("docs/second.html", Some(&["../assets/app.js"])).unwrap();
    let second_headers = authorization(&second);
    assert_ne!(origin(&first), origin(&second));
    assert_eq!(raw_h(&join(&second, "/assets/app.js"), &second_headers).status, 200);
    assert_eq!(raw_h(&join(&first, "/docs/second.html"), &first_headers).status, 404);
    assert_eq!(raw_h(&join(&first, "/assets/app.js"), &first_headers).status, 404);
    assert_eq!(raw_h(&join(&second, "/docs/index.html"), &second_headers).status, 404);
    let expanded = f.open("docs/index.html", Some(&["style.css", "../assets/app.js"])).unwrap();
    assert_ne!(origin(&first), origin(&expanded));
    assert_eq!(raw_h(&join(&first, "/assets/app.js"), &first_headers).status, 404);
    let repeated = f.open("docs/index.html", Some(&["style.css"])).unwrap();
    assert_eq!(origin(&repeated), origin(&first));
}

/// ts: an outside asset added to a workspace document requires exact approval
#[test]
fn an_outside_asset_added_to_a_workspace_document_requires_exact_approval() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let outside_asset = f.folder.join("outside.css");
    std::fs::write(&outside_asset, "p{color:blue}").unwrap();
    let outside = outside_asset.to_string_lossy().into_owned();
    let prepared = f.prepare("docs/index.html", Some(&[outside.as_str()])).unwrap();
    assert!(prepared.requires_approval);
    rejects(f.reserve("docs/index.html", Some(&prepared), Some(&[outside.as_str()]), None), "needs approval");
    f.service.approve(&prepared).unwrap();
    let opened = f.reserve("docs/index.html", Some(&prepared), Some(&[outside.as_str()]), None).unwrap();
    let headers = authorization(&opened.url);
    assert_eq!(raw_h(&join(&opened.url, "../../outside.css"), &headers).body, "p{color:blue}");
    assert_eq!(raw_h(&join(&opened.url, "/workspace/assets/app.js"), &headers).status, 404);
    opened.release();
}

/// ts: workspace entry and asset identities stay pinned after preparation
#[test]
fn workspace_entry_and_asset_identities_stay_pinned_after_preparation() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let prepared = f.prepare("docs/index.html", Some(&["style.css"])).unwrap();
    let opened = f.reserve("docs/index.html", Some(&prepared), Some(&["style.css"]), None).unwrap();
    let headers = authorization(&opened.url);
    let asset = f.root.join("docs/style.css");
    std::fs::rename(&asset, f.root.join("docs/style.css.original")).unwrap();
    std::fs::write(&asset, "replacement must not be served").unwrap();
    let denied = raw_h(&join(&opened.url, "style.css"), &headers);
    assert_eq!(denied.status, 409);
    assert!(!denied.body.contains("replacement must not be served"));
    let entry = f.root.join("docs/index.html");
    std::fs::rename(&entry, f.root.join("docs/index.html.original")).unwrap();
    std::fs::write(&entry, "replacement entry must not be served").unwrap();
    rejects(f.reserve("docs/index.html", Some(&prepared), Some(&["style.css"]), None), "identity changed");
    opened.release();
}

/// ts: PDF supports bounded byte ranges and HEAD without exposing other file types
#[test]
fn pdf_supports_bounded_byte_ranges_and_head_without_exposing_other_file_types() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let url = f.open(&f.root.join("report.pdf").to_string_lossy(), None).unwrap();
    let range = |value: &str| raw_h(&url, &[("Range".to_owned(), value.to_owned())]);
    let first = range("bytes=0-7");
    assert_eq!(first.status, 206);
    assert_eq!(first.body, "%PDF-1.7");
    assert_eq!(first.headers["content-type"], "application/pdf");
    assert!(first.headers["content-range"].starts_with("bytes 0-7/"));
    let head = raw_with(&url, RawOptions { method: Some("HEAD"), ..RawOptions::default() }).unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(head.body, "");
    assert_eq!(
        head.headers["content-length"].parse::<u64>().unwrap(),
        std::fs::metadata(f.root.join("report.pdf")).unwrap().len()
    );
    assert_eq!(range("bytes=99999-").status, 416);
    assert_eq!(range("bytes=0-1,3-4").status, 416);
    assert_eq!(range("bytes=-8").body, "document");
}

/// ts: rejects missing/tampered capabilities, hostile hosts, cross-origin fetches and writes
#[test]
fn rejects_missing_tampered_capabilities_hostile_hosts_cross_origin_fetches_and_writes() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let url = f.open("docs/index.html", None).unwrap();
    let headers = authorization(&url);
    let mut plain = Url::parse(&url).unwrap();
    plain.set_query(None);
    let plain = plain.as_str().to_owned();
    assert_eq!(raw(&plain).unwrap().status, 403);
    assert_eq!(raw_h(&plain, &[("Cookie".to_owned(), format!("aiden_preview_old={}", token_of(&url)))]).status, 403);
    assert_eq!(raw_h(&format!("{plain}?__aiden_preview=wrong"), &headers).status, 403);
    assert_eq!(raw_h(&url, &[("Host".to_owned(), "evil.example".to_owned())]).status, 403);
    assert_eq!(raw_h(&url, &[("Origin".to_owned(), "https://evil.example".to_owned())]).status, 403);
    assert_eq!(raw_h(&plain, &with(headers.clone(), &[("Sec-Fetch-Site", "cross-site")])).status, 403);
    assert_eq!(raw_h(&plain, &with(headers, &[("Sec-Fetch-Site", "same-site")])).status, 403);
    assert_eq!(raw_with(&url, RawOptions { method: Some("POST"), ..RawOptions::default() }).unwrap().status, 405);
    assert_eq!(raw_with(&url, RawOptions { method: Some("OPTIONS"), ..RawOptions::default() }).unwrap().status, 405);
}

/// ts: native request authorization requires an active exact grant and the committed frame origin
#[test]
fn native_request_authorization_requires_an_active_exact_grant_and_the_committed_frame_origin() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let opened = f.reserve("docs/index.html", None, Some(&["style.css"]), None).unwrap();
    let parsed_origin = origin(&opened.url);
    let token = token_of(&opened.url);
    let asset = join(&opened.url, "style.css");
    assert_eq!(f.service.authorization_for_request("workspace", &asset, &parsed_origin), Some(token.clone()));
    let app_js = join(&opened.url, "/assets/app.js");
    for (workspace, target, initiator) in [
        ("another-workspace", asset.as_str(), parsed_origin.as_str()),
        ("workspace", app_js.as_str(), parsed_origin.as_str()),
        ("workspace", asset.as_str(), "https://attacker.example"),
        ("workspace", asset.as_str(), "http://127.0.0.1:1"),
        ("workspace", asset.as_str(), "null"),
        ("workspace", asset.as_str(), ""),
        ("workspace", "http://127.0.0.1:1/collect", parsed_origin.as_str()),
    ] {
        assert_eq!(
            f.service.authorization_for_request(workspace, target, initiator),
            None,
            "{workspace} {target} {initiator}"
        );
    }
    assert_eq!(
        f.service.redact_text(&format!("{BROWSER_PREVIEW_AUTH_HEADER}: {token}")),
        format!("{BROWSER_PREVIEW_AUTH_HEADER}: [private-preview]")
    );
    opened.release();
    assert_eq!(f.service.authorization_for_request("workspace", &asset, &parsed_origin), None);
}

/// ts: every outbound request strips supplied internal authorization and legacy preview cookies
#[test]
fn every_outbound_request_strips_supplied_internal_authorization_and_legacy_preview_cookies() {
    let supplied: BTreeMap<String, String> = [
        (BROWSER_PREVIEW_AUTH_HEADER.to_owned(), "old-preview-token".to_owned()),
        (BROWSER_PREVIEW_AUTH_HEADER.to_lowercase(), "spoofed-preview-token".to_owned()),
        (
            "Cookie".to_owned(),
            "site_session=keep; aiden_preview_old=secret; aiden_preview_other=other; preference=light".to_owned(),
        ),
        ("Authorization".to_owned(), "Bearer ordinary-site-auth".to_owned()),
    ]
    .into_iter()
    .collect();
    let snapshot = supplied.clone();
    let public_headers = browser_preview_request_headers(&supplied, None);
    let expected: BTreeMap<String, String> = [
        ("Cookie".to_owned(), "site_session=keep; preference=light".to_owned()),
        ("Authorization".to_owned(), "Bearer ordinary-site-auth".to_owned()),
    ]
    .into_iter()
    .collect();
    assert_eq!(public_headers, expected);
    let preview_headers = browser_preview_request_headers(&supplied, Some("current-exact-grant"));
    assert_eq!(preview_headers.get(BROWSER_PREVIEW_AUTH_HEADER).map(String::as_str), Some("current-exact-grant"));
    assert_eq!(
        browser_preview_request_headers(&preview_headers, None),
        public_headers,
        "redirects and unowned requests lose the grant"
    );
    let cookie_only: BTreeMap<String, String> =
        [("cookie".to_owned(), "aiden_preview_old=secret".to_owned())].into_iter().collect();
    assert_eq!(browser_preview_request_headers(&cookie_only, None), BTreeMap::new());
    assert_eq!(supplied.get(BROWSER_PREVIEW_AUTH_HEADER).map(String::as_str), Some("old-preview-token"));
    assert_eq!(supplied, snapshot);
}

/// ts: blocks traversal, dotfiles, directories, secrets and unsupported assets
#[test]
fn blocks_traversal_dotfiles_directories_secrets_and_unsupported_assets() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    std::fs::write(f.folder.join("outside.html"), "outside").unwrap();
    f.write(".env", "secret");
    f.write("credentials.js", "secret");
    f.write("data.json", "{}");
    let url = f.open("docs/index.html", None).unwrap();
    let headers = authorization(&url);
    for request_path in [
        "/../outside.html",
        "/%2e%2e/outside.html",
        "/docs/%2e%2e/%2e%2e/outside.html",
        "/docs%2f../outside.html",
        "/.env",
        "/%2eenv",
        "/credentials.js",
        "/data.json",
        "/",
        "/docs/",
        "/docs\\index.html",
        "/docs/%00.html",
    ] {
        let result =
            raw_with(&url, RawOptions { path: Some(request_path), headers: headers.clone(), ..RawOptions::default() });
        assert_eq!(result.unwrap().status, 404, "{request_path}");
    }
    assert!(f.open("../outside.html", None).is_err());
    assert!(f.open(".env", None).is_err());
    assert!(f.open("assets/app.js", None).is_err());
}

/// ts: blocks external and disguised symlinks but permits assets linked inside the approved root
#[test]
fn blocks_external_and_disguised_symlinks_but_permits_assets_linked_inside_the_approved_root() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    std::fs::write(f.folder.join("outside.html"), "outside").unwrap();
    f.write(".secret.html", "secret");
    std::os::unix::fs::symlink(f.folder.join("outside.html"), f.root.join("escaped.html")).unwrap();
    std::os::unix::fs::symlink(f.root.join(".secret.html"), f.root.join("disguised.html")).unwrap();
    std::os::unix::fs::symlink(f.root.join("docs").join("index.html"), f.root.join("linked.html")).unwrap();
    assert!(f.open("escaped.html", None).is_err());
    assert!(f.open("disguised.html", None).is_err());
    assert_eq!(raw(&f.open("linked.html", None).unwrap()).unwrap().status, 200);
}

/// ts: rechecks workspace permissions/removal and does not resurrect a revoked capability
#[test]
fn rechecks_workspace_permissions_removal_and_does_not_resurrect_a_revoked_capability() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let url = f.open("docs/index.html", None).unwrap();
    f.set_workspace(Some(BrowserFileWorkspace { permission: "none".to_owned(), ..full(&f.root) }));
    assert_eq!(raw(&url).unwrap().status, 403);
    f.set_workspace(Some(full(&f.root)));
    assert!(raw(&url).is_err());
    let reopened = f.open("docs/index.html", None).unwrap();
    assert_ne!(reopened, url);
    assert_eq!(raw(&reopened).unwrap().status, 200);
    f.set_workspace(None);
    assert_eq!(raw(&reopened).unwrap().status, 403);
}

/// ts: external documents need authentic exact-file approval and expose only declared assets
#[test]
fn external_documents_need_authentic_exact_file_approval_and_expose_only_declared_assets() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let entry = f.folder.join("sample.html");
    std::fs::write(&entry, r#"<link rel="stylesheet" href="sample.css"><p>Temporary preview</p>"#).unwrap();
    std::fs::write(f.folder.join("sample.css"), "p{color:red}").unwrap();
    std::fs::write(f.folder.join("unapproved.js"), "privateContent").unwrap();
    let entry_path = entry.to_string_lossy().into_owned();
    let prepared = f.prepare(&entry_path, Some(&["sample.css"])).unwrap();
    assert!(prepared.requires_approval);
    rejects(f.reserve(&entry_path, Some(&prepared), Some(&["sample.css"]), None), "needs approval");
    rejects(f.service.approve(&prepared.clone()), "not authentic");
    f.service.approve(&prepared).unwrap();
    rejects(f.reserve(&entry_path, Some(&prepared), Some(&[]), None), "exact request");
    let reservation = f.reserve(&entry_path, Some(&prepared), Some(&["sample.css"]), None).unwrap();
    let initial = raw(&reservation.url).unwrap();
    assert_eq!(initial.status, 200);
    let headers = authorization(&reservation.url);
    assert_eq!(raw_h(&join(&reservation.url, "sample.css"), &headers).body, "p{color:red}");
    assert_eq!(raw_h(&join(&reservation.url, "unapproved.js"), &headers).status, 404);
    f.service.commit_consumer("workspace", "tab-one", &reservation.url);
    reservation.release();
    f.service.release_consumer("tab-one");
    assert!(raw(&reservation.url).is_err());
    assert!(std::fs::read_to_string(&entry).unwrap().contains("Temporary preview"));
}

/// ts: approved file identity is pinned across approval and symlink replacement
#[test]
fn approved_file_identity_is_pinned_across_approval_and_symlink_replacement() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let entry = f.folder.join("sample.html");
    let entry_path = entry.to_string_lossy().into_owned();
    std::fs::write(&entry, "original").unwrap();
    let prepared = f.prepare(&entry_path, None).unwrap();
    f.service.approve(&prepared).unwrap();
    std::fs::rename(&entry, f.folder.join("sample.html.original")).unwrap();
    std::fs::write(&entry, "replacement must not leak").unwrap();
    rejects(f.reserve(&entry_path, Some(&prepared), None, None), "identity changed");
    let next = f.prepare(&entry_path, None).unwrap();
    f.service.approve(&next).unwrap();
    let opened = f.reserve(&entry_path, Some(&next), None, None).unwrap();
    std::fs::remove_file(&entry).unwrap();
    std::os::unix::fs::symlink(f.root.join("docs/index.html"), &entry).unwrap();
    let denied = raw(&opened.url).unwrap();
    assert_ne!(denied.status, 200);
    assert!(!denied.body.contains("replacement must not leak") && !denied.body.contains("Preview"));
    opened.release();
}

/// ts: multiple tabs and pending navigation retain a preview until its final consumer leaves
#[test]
fn multiple_tabs_and_pending_navigation_retain_a_preview_until_its_final_consumer_leaves() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let first = f.reserve("docs/index.html", None, None, None).unwrap();
    f.service.commit_consumer("workspace", "tab-one", &first.url);
    first.release();
    let second = f.service.reserve_url("workspace", &first.url, None).unwrap().unwrap();
    f.service.release_consumer("tab-one");
    assert_eq!(raw(&second.url).unwrap().status, 200);
    f.service.commit_consumer("workspace", "tab-two", &second.url);
    second.release();
    assert_eq!(raw(&second.url).unwrap().status, 200);
    f.service.commit_consumer("workspace", "tab-two", "https://example.com/");
    assert!(raw(&second.url).is_err());
    rejects(f.service.reserve_url("workspace", &second.url, None), "expired");
}

/// ts: a preview origin's port is Aiden's own until its last consumer leaves
#[test]
fn a_preview_origin_s_port_is_aiden_s_own_until_its_last_consumer_leaves() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let preview = f.reserve("docs/index.html", None, None, None).unwrap();
    let port = Url::parse(&preview.url).unwrap().port().unwrap();
    f.service.commit_consumer("workspace", "tab-one", &preview.url);
    preview.release();
    assert!(aiden_mcp_oauth::loopback::aiden_loopback_ports().has(port));
    f.service.commit_consumer("workspace", "tab-one", "https://example.com/");
    assert!(raw(&preview.url).is_err());
    assert!(!aiden_mcp_oauth::loopback::aiden_loopback_ports().has(port));
}

/// ts: a queued acquisition reserves its shared listener before asynchronous revalidation
#[test]
fn a_queued_acquisition_reserves_its_shared_listener_before_asynchronous_revalidation() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let pause = Arc::new(Mutex::new(false));
    let gate = Gate::default();
    let (entered_tx, entered) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(entered_tx);
    let root = f.root.clone();
    let service = {
        let pause = Arc::clone(&pause);
        let gate = gate.clone();
        BrowserFileService::new(BrowserFileServiceOptions {
            get_workspace: Arc::new(move |_| {
                if *pause.lock().unwrap() {
                    entered_tx.lock().unwrap().send(()).ok();
                    gate.wait();
                }
                Some(full(&root))
            }),
            before_read: None,
            before_discovery_read: None,
            on_lifecycle: None,
        })
    };
    let prepared = Arc::new(service.prepare("workspace", "docs/index.html", None, None).unwrap());
    let first = f.rt.block_on(service.open("workspace", "docs/index.html", Some(&prepared), None, None)).unwrap();
    service.commit_consumer("workspace", "first", &first.url);
    first.release();
    *pause.lock().unwrap() = true;
    let reopening = {
        let service = Arc::clone(&service);
        let prepared = Arc::clone(&prepared);
        f.rt.spawn(async move { service.open("workspace", "docs/index.html", Some(&prepared), None, None).await })
    };
    entered.recv_timeout(Duration::from_secs(20)).unwrap();
    service.release_consumer("first");
    *pause.lock().unwrap() = false;
    gate.open();
    let next = f.rt.block_on(reopening).unwrap().unwrap();
    assert_eq!(origin(&next.url), origin(&first.url));
    assert_eq!(raw(&next.url).unwrap().status, 200);
    next.release();
    assert!(raw(&next.url).is_err());
    gate.open();
    service.shutdown();
}

/// ts: cancelled reservations release listeners and cannot close a reopened origin
#[test]
fn cancelled_reservations_release_listeners_and_cannot_close_a_reopened_origin() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let controller = BrowserAbortSignal::new();
    let first = f.reserve("docs/index.html", None, None, Some(&controller)).unwrap();
    controller.abort("generation cancelled");
    assert!(raw(&first.url).is_err());
    let second = f.reserve("docs/index.html", None, None, None).unwrap();
    first.release();
    assert_ne!(origin(&first.url), origin(&second.url));
    assert_eq!(raw(&second.url).unwrap().status, 200);
    second.release();
    assert!(raw(&second.url).is_err());
    rejects(f.reserve("docs/index.html", None, None, Some(&controller)), "generation cancelled");
}

/// ts: known capabilities are scrubbed from bare and encoded text after closure
#[test]
fn known_capabilities_are_scrubbed_from_bare_and_encoded_text_after_closure() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let reservation = f.reserve("docs/index.html", None, None, None).unwrap();
    let token = token_of(&reservation.url);
    assert_eq!(f.service.redact_text(&format!("token: {token}")), "token: [private-preview]");
    let encoded: String = url::form_urlencoded::byte_serialize(reservation.url.as_bytes()).collect();
    assert!(!f.service.redact_text(&encoded).contains(&token));
    assert_eq!(f.service.redact_text("Ordinary page text"), "Ordinary page text");
    reservation.release();
    assert_eq!(f.service.redact_text(&token), "[private-preview]");
}

/// ts: cancellation during filesystem authority lookup creates no listener
#[test]
fn cancellation_during_filesystem_authority_lookup_creates_no_listener() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let gate = Gate::default();
    let (entered_tx, entered) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(entered_tx);
    let events: Arc<Mutex<Vec<BrowserFileLifecycleEvent>>> = Arc::default();
    let root = f.root.clone();
    let service = {
        let gate = gate.clone();
        let events = Arc::clone(&events);
        BrowserFileService::new(BrowserFileServiceOptions {
            get_workspace: Arc::new(move |_| {
                entered_tx.lock().unwrap().send(()).ok();
                gate.wait();
                Some(full(&root))
            }),
            before_read: None,
            before_discovery_read: None,
            on_lifecycle: Some(Arc::new(move |event| events.lock().unwrap().push(event))),
        })
    };
    let controller = BrowserAbortSignal::new();
    let opening = {
        let service = Arc::clone(&service);
        let controller = controller.clone();
        f.rt.spawn(async move { service.open("workspace", "docs/index.html", None, None, Some(&controller)).await })
    };
    entered.recv_timeout(Duration::from_secs(20)).unwrap();
    controller.abort("cancelled during lookup");
    gate.open();
    rejects(f.rt.block_on(opening).unwrap(), "cancelled during lookup");
    assert_eq!(*events.lock().unwrap(), Vec::new());
    service.shutdown();
}

/// ts: an admitted reader drains after the final tab closes while new readers are refused
#[test]
fn an_admitted_reader_drains_after_the_final_tab_closes_while_new_readers_are_refused() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let (resume, hook, reading) = async_gate();
    let f = fixture_with(Some(hook), None);
    let reservation = f.reserve("docs/index.html", None, None, None).unwrap();
    f.service.commit_consumer("workspace", "tab", &reservation.url);
    reservation.release();
    let url = reservation.url.clone();
    let response = std::thread::spawn(move || raw(&url));
    reading.recv_timeout(Duration::from_secs(20)).unwrap();
    f.service.release_consumer("tab");
    assert!(raw(&reservation.url).is_err());
    resume.send_replace(true);
    assert_eq!(response.join().unwrap().unwrap().status, 200);
    assert!(raw(&reservation.url).is_err());
}

/// ts: workspace revocation invalidates approved preparations and immediately closes live readers
#[test]
fn workspace_revocation_invalidates_approved_preparations_and_immediately_closes_live_readers() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let (resume, hook, reading) = async_gate();
    let f = fixture_with(Some(hook), None);
    let prepared = f.prepare("docs/index.html", None).unwrap();
    let reservation = f.reserve("docs/index.html", Some(&prepared), None, None).unwrap();
    let url = reservation.url.clone();
    let response = std::thread::spawn(move || raw(&url).is_err());
    reading.recv_timeout(Duration::from_secs(20)).unwrap();
    f.service.close_for_workspace("workspace");
    assert!(response.join().unwrap());
    rejects(f.service.approve(&prepared), "closed");
    rejects(f.reserve("docs/index.html", Some(&prepared), None, None), "closed");
    resume.send_replace(true);
}

/// ts: workspace directory replacement invalidates old previews even at the same pathname
#[test]
fn workspace_directory_replacement_invalidates_old_previews_even_at_the_same_pathname() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let url = f.open("docs/index.html", None).unwrap();
    std::fs::rename(&f.root, f.folder.join("workspace-old")).unwrap();
    std::fs::create_dir_all(f.root.join("docs")).unwrap();
    std::fs::write(f.root.join("docs/index.html"), "replacement must not leak").unwrap();
    let denied = raw(&url).unwrap();
    assert_eq!(denied.status, 403);
    assert!(!denied.body.contains("replacement must not leak"));
}

/// ts: a symlink swap after descriptor opening cannot disclose replacement content
#[test]
fn a_symlink_swap_after_descriptor_opening_cannot_disclose_replacement_content() {
    let _bots = BOT_REGISTRY.read().unwrap();
    type Swap = Option<Box<dyn FnOnce() + Send>>;
    let swap: Arc<Mutex<Swap>> = Arc::default();
    let hook_swap = Arc::clone(&swap);
    let hook: BeforeReadHook = Arc::new(move || {
        let action = hook_swap.lock().unwrap().take();
        Box::pin(async move {
            if let Some(action) = action {
                action();
            }
        })
    });
    let f = fixture_with(Some(hook), None);
    let url = f.open("docs/index.html", None).unwrap();
    std::fs::write(f.folder.join("outside.html"), "outside must not leak").unwrap();
    {
        let (folder, root) = (f.folder.clone(), f.root.clone());
        *swap.lock().unwrap() = Some(Box::new(move || {
            std::fs::remove_file(root.join("docs/index.html")).unwrap();
            std::os::unix::fs::symlink(folder.join("outside.html"), root.join("docs/index.html")).unwrap();
        }));
    }
    let denied = raw(&url).unwrap();
    assert_eq!(denied.status, 404);
    assert!(!denied.body.contains("outside must not leak") && !denied.body.contains("Preview"));
}

/// ts: rejects oversized assets using file metadata before reading bytes
#[test]
fn rejects_oversized_assets_using_file_metadata_before_reading_bytes() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    let file = std::fs::File::create(f.root.join("large.pdf")).unwrap();
    file.set_len(32 * 1024 * 1024 + 1).unwrap();
    drop(file);
    rejects(f.open("large.pdf", None), "32 MB");
}

/// ts: literal URL punctuation in filenames is encoded and each workspace closure revokes its listener
#[test]
fn literal_url_punctuation_in_filenames_is_encoded_and_each_workspace_closure_revokes_its_listener() {
    let _bots = BOT_REGISTRY.read().unwrap();
    let f = fixture();
    f.write("report ?#%.html", "literal filename");
    let url = f.open("report ?#%.html", None).unwrap();
    assert_eq!(raw(&url).unwrap().body, "literal filename");
    let repeated = f.open("docs/index.html", None).unwrap();
    assert_ne!(origin(&repeated), origin(&url));
    f.service.close_for_workspace("workspace");
    assert!(raw(&url).is_err());
    let fresh = f.open("docs/index.html", None).unwrap();
    assert_ne!(origin(&fresh), origin(&url));
    f.service.shutdown();
    rejects(f.open("docs/index.html", None), "closed");
}

/// ts: a Bot's managed workspace never previews local files, even with a folder
#[test]
fn a_bot_s_managed_workspace_never_previews_local_files_even_with_a_folder() {
    let _bots = BOT_REGISTRY.write().unwrap();
    let preview = fixture();
    // The same folder previews while it is the person's workspace.
    assert!(preview.open("docs/index.html", None).unwrap().starts_with("http://127.0.0.1:"));
    register_bot_browser_workspace("workspace", "bot:files").unwrap();
    let refused = preview.open("docs/index.html", None);
    forget_bot_browser_workspace("bot:files");
    rejects(refused, "A Bot's browser can't open local files");
}
