//! port-of: main/services/browser/grab-source-map.test.ts

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_browser::grab_source_map::{DecodedSourcePosition, ParsedStackFrame};
use aiden_browser::grab_source_map::{
    LocalGrabSourceMapResolver, ParsedSourceMapV3, RawGrabSourceHint, SourceMapFetchOptions, SourceMapTransport,
    allowed_local_source_map_file_path, decode_source_map_mappings, is_allowed_source_map_url,
    lookup_original_position, normalize_bundler_source_path, parse_debug_stack_frames,
};
use aiden_shared::browser_element_grab::GrabbedElementSourceLocation;
use base64::Engine as _;

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

fn stack(debug_stack: &str) -> RawGrabSourceHint {
    RawGrabSourceHint { debug_stack: Some(debug_stack.to_owned()), ..RawGrabSourceHint::default() }
}

fn loc(file_path: &str, line: u64, column: u64, symbolicated: bool) -> GrabbedElementSourceLocation {
    GrabbedElementSourceLocation {
        file_path: file_path.to_owned(),
        line: Some(line),
        column: Some(column),
        symbolicated: Some(symbolicated),
    }
}

type FetchFn = dyn Fn(&str) -> (u16, String) + Send + Sync;
type ReadFn = dyn Fn(&Path) -> Vec<u8> + Send + Sync;

/// The TS `{ fetchImpl, readFileImpl, realpathImpl }` deps. Unset deps fall back to the real fs (never network).
#[derive(Clone, Default)]
struct Deps {
    fetch: Option<Arc<FetchFn>>,
    read_file: Option<Arc<ReadFn>>,
    identity_realpath: bool,
    fetched_urls: Arc<Mutex<Vec<String>>>,
    fetch_options: Arc<Mutex<Vec<SourceMapFetchOptions>>>,
}

impl SourceMapTransport for Deps {
    fn fetch_text(&self, url: &str, options: &SourceMapFetchOptions) -> Option<String> {
        self.fetched_urls.lock().unwrap().push(url.to_owned());
        self.fetch_options.lock().unwrap().push(*options);
        let fetch = self.fetch.as_ref().expect("this resolver has no fetchImpl");
        let (status, body) = fetch(url);
        // readBoundedResponseText: `!response.ok` → null.
        (200..300).contains(&status).then_some(body)
    }
    fn read_file(&self, path: &Path) -> Option<Vec<u8>> {
        match &self.read_file {
            Some(read) => Some(read(path)),
            None => std::fs::read(path).ok(),
        }
    }
    fn realpath(&self, path: &Path) -> Option<PathBuf> {
        if self.identity_realpath { Some(path.to_path_buf()) } else { std::fs::canonicalize(path).ok() }
    }
}

fn make_resolver(deps: &Deps) -> LocalGrabSourceMapResolver {
    LocalGrabSourceMapResolver::new(Arc::new(deps.clone()))
}

fn fetched(deps: &Deps) -> Vec<String> {
    deps.fetched_urls.lock().unwrap().clone()
}

/// ts: decodeSourceMapMappings and lookupOriginalPosition decode standard Source Map v3 VLQ segments
#[test]
fn decode_source_map_mappings_and_lookup_original_position_decode_standard_source_map_v3_vlq_segments() {
    // Line 1: genCol=0 -> src=0, origLine=10 (U = +10), origCol=4 (I = +4)
    // Line 2: genCol=2 (E) -> src=0 (A), origLine=12 (E = +2), origCol=8 (I = +4); genCol=10 (Q = +8) -> src=1 (C), origLine=0 (Z = -12), origCol=0 (R = -8)
    let indexed = decode_source_map_mappings(&ParsedSourceMapV3 {
        version: 3,
        source_root: Some("webpack-internal:///(app-pages-browser)/./".to_owned()),
        sources: vec!["src/components/Hero.tsx".to_owned(), "src/components/Button.tsx".to_owned()],
        mappings: "AAUI;EAEI,QCZR".to_owned(),
    });

    assert_eq!(
        lookup_original_position(&indexed, 1, 1),
        Some(DecodedSourcePosition {
            source: "webpack-internal:///(app-pages-browser)/./src/components/Hero.tsx".to_owned(),
            line: 11,
            column: 5,
        })
    );
    assert_eq!(
        lookup_original_position(&indexed, 2, 5),
        Some(DecodedSourcePosition {
            source: "webpack-internal:///(app-pages-browser)/./src/components/Hero.tsx".to_owned(),
            line: 13,
            column: 9,
        })
    );
    assert_eq!(
        lookup_original_position(&indexed, 2, 12),
        Some(DecodedSourcePosition {
            source: "webpack-internal:///(app-pages-browser)/./src/components/Button.tsx".to_owned(),
            line: 1,
            column: 1,
        })
    );
    assert_eq!(lookup_original_position(&indexed, 99, 1), None);
}

/// ts: isAllowedSourceMapUrl strictly permits loopback and file URLs while rejecting remote/LAN/credentialed hosts
#[test]
fn is_allowed_source_map_url_strictly_permits_loopback_and_file_urls_while_rejecting_remote_lan_credentialed_hosts() {
    assert!(is_allowed_source_map_url("http://localhost:3000/app.js.map"));
    assert!(is_allowed_source_map_url("https://127.0.0.1:8443/chunk.js"));
    assert!(is_allowed_source_map_url("http://[::1]:5173/src/main.tsx"));
    assert!(is_allowed_source_map_url("file:///Users/dev/app/dist/bundle.js"));

    assert!(!is_allowed_source_map_url("https://example.com/app.js.map"));
    assert!(!is_allowed_source_map_url("http://192.168.1.50:3000/app.js"));
    assert!(!is_allowed_source_map_url("https://127.0.0.1.evil.test/app.js"));
    assert!(!is_allowed_source_map_url("http://user:pass@localhost:3000/app.js"));
    assert!(!is_allowed_source_map_url("javascript:alert(1)"));
}

/// ts: normalizeBundlerSourcePath strips Webpack, Turbopack, Vite, RSC, and file:// prefixes and relativizes inside workspace
#[test]
fn normalize_bundler_source_path_strips_webpack_turbopack_vite_rsc_and_file_prefixes_and_relativizes_inside_workspace()
{
    let root = Some(Path::new("/Users/dev/project"));
    assert_eq!(
        normalize_bundler_source_path("webpack-internal:///(app-pages-browser)/./src/Hero.tsx?v=12", root),
        "src/Hero.tsx"
    );
    assert_eq!(normalize_bundler_source_path("turbopack:///[project]/app/page.tsx", root), "app/page.tsx");
    assert_eq!(
        normalize_bundler_source_path("rsc://React/Server/webpack-internal:///(rsc)/./app/layout.tsx", root),
        "app/layout.tsx"
    );
    assert_eq!(
        normalize_bundler_source_path("http://localhost:5173/@fs/Users/dev/project/src/Button.tsx?t=999", root),
        "src/Button.tsx"
    );
    assert_eq!(normalize_bundler_source_path("file:///Users/dev/project/src/Card.tsx", root), "src/Card.tsx");
    // Path outside workspace stays clean without escaping with ..
    assert_eq!(normalize_bundler_source_path("/tmp/external/Widget.tsx", root), "/tmp/external/Widget.tsx");
}

/// ts: LocalGrabSourceMapResolver symbolicates React 19 _debugStack via loopback inline/external source maps and never fetches remote URLs
#[test]
fn local_grab_source_map_resolver_symbolicates_react_19_debug_stack_via_loopback_inline_external_source_maps_and_never_fetches_remote_urls()
 {
    let source_map_json = serde_json::json!({
        "version": 3,
        "sources": ["turbopack:///[project]/src/components/LandingHeroClient.tsx"],
        "mappings": "AAUI",
    })
    .to_string();
    let inline_data = format!("data:application/json;base64,{}", b64(&source_map_json));
    let deps = Deps {
        fetch: Some(Arc::new(move |url: &str| {
            if url == "http://localhost:3000/chunks/hero.js" {
                (200, format!("console.log(1);\n//# sourceMappingURL={inline_data}\n"))
            } else {
                (404, "Not Found".to_owned())
            }
        })),
        ..Deps::default()
    };
    let resolver = make_resolver(&deps);

    let debug_stack = [
        "Error: react-stack-top-frame",
        "    at jsxDEV (http://localhost:3000/node_modules/react_jsx-dev-runtime.js:12:3)",
        "    at LandingHeroClient (http://localhost:3000/chunks/hero.js:1:1)",
    ]
    .join("\n");
    let page = Some("http://localhost:3000/dashboard");
    let root = Some(Path::new("/Users/dev/app"));
    let resolved = resolver.resolve_source_hint(Some(&stack(&debug_stack)), root, page);
    assert_eq!(resolved, Some(loc("src/components/LandingHeroClient.tsx", 11, 5, true)));
    assert_eq!(fetched(&deps), ["http://localhost:3000/chunks/hero.js"]);
    assert_eq!(deps.fetch_options.lock().unwrap()[0].redirect, "error");

    // Second call hits LRU cache without re-fetching.
    let cached = resolver.resolve_source_hint(Some(&stack(&debug_stack)), root, page);
    assert_eq!(cached, resolved);
    assert_eq!(fetched(&deps).len(), 1);

    // Remote URL must NEVER be fetched; gracefully returns un-symbolicated fallback.
    let remote_stack = "Error\n    at Widget (https://cdn.example.com/bundle.js:10:5)";
    let remote = resolver.resolve_source_hint(Some(&stack(remote_stack)), None, page);
    assert_eq!(fetched(&deps).len(), 1);
    assert_eq!(remote, Some(loc("https://cdn.example.com/bundle.js", 10, 5, false)));

    // A forged stack naming another loopback port (or the same port over another scheme) is never fetched.
    for forged in
        ["http://localhost:5173/admin.js", "https://localhost:3000/chunk.js", "http://127.0.0.1:3000/chunk.js"]
    {
        let cross_origin =
            resolver.resolve_source_hint(Some(&stack(&format!("Error\n    at Probe ({forged}:1:1)"))), root, page);
        assert_eq!(cross_origin.and_then(|r| r.symbolicated), Some(false));
    }
    assert_eq!(fetched(&deps), ["http://localhost:3000/chunks/hero.js"]);

    // Without an authoritative page URL nothing local is fetched at all.
    let unbound_urls = deps.fetched_urls.clone();
    let unbound_deps = Deps {
        fetch: Some(Arc::new(|_url: &str| (404, String::new()))),
        fetched_urls: unbound_urls,
        ..Deps::default()
    };
    let unbound = make_resolver(&unbound_deps).resolve_source_hint(Some(&stack(&debug_stack)), root, None);
    assert_eq!(unbound.and_then(|r| r.symbolicated), Some(false));
    assert_eq!(fetched(&deps), ["http://localhost:3000/chunks/hero.js"]);
}

/// ts: LocalGrabSourceMapResolver reads an inline source map longer than a few kilobytes from the bundle's last pragma line
#[test]
fn local_grab_source_map_resolver_reads_an_inline_source_map_longer_than_a_few_kilobytes_from_the_bundles_last_pragma_line()
 {
    let source_map_json = serde_json::json!({
        "version": 3,
        "sources": ["src/components/BigWidget.tsx"],
        // Embedded sources push the base64 pragma line well past 4 KB.
        "sourcesContent": ["export function BigWidget() {}\n".repeat(600)],
        "mappings": "AAUI",
    })
    .to_string();
    let inline_data = format!("data:application/json;base64,{}", b64(&source_map_json));
    assert!(inline_data.len() > 16_384);
    let decoy_json = serde_json::json!({ "version": 3, "sources": ["src/Decoy.tsx"], "mappings": "AAAA" }).to_string();
    let decoy = format!("data:application/json;base64,{}", b64(&decoy_json));
    let bundle = [
        format!("const note = \"//# sourceMappingURL={decoy}\";"),
        "console.log(note);".to_owned(),
        format!("//# sourceMappingURL={inline_data}"),
        String::new(),
    ]
    .join("\n");
    let deps = Deps {
        fetch: Some(Arc::new(move |url: &str| {
            if url == "http://localhost:3000/chunks/big.js" {
                (200, bundle.clone())
            } else {
                (404, "Not Found".to_owned())
            }
        })),
        ..Deps::default()
    };
    let resolved = make_resolver(&deps).resolve_source_hint(
        Some(&stack("Error\n    at BigWidget (http://localhost:3000/chunks/big.js:1:1)")),
        Some(Path::new("/Users/dev/app")),
        Some("http://localhost:3000/"),
    );
    assert_eq!(resolved, Some(loc("src/components/BigWidget.tsx", 11, 5, true)));
}

/// ts: parseDebugStackFrames skips react-dom and node_modules frames
#[test]
fn parse_debug_stack_frames_skips_react_dom_and_node_modules_frames() {
    let stack = [
        "Error",
        "    at renderWithHooks (http://localhost:3000/node_modules/react-dom.js:100:5)",
        "    at MyCard (http://localhost:3000/src/MyCard.tsx:24:11)",
    ]
    .join("\n");
    assert_eq!(
        parse_debug_stack_frames(&stack),
        vec![ParsedStackFrame { url: "http://localhost:3000/src/MyCard.tsx".to_owned(), line: 24, column: 11 }]
    );
}

/// ts: LocalGrabSourceMapResolver restricts file:// reads to script/map extensions inside workspaceRoot
#[test]
fn local_grab_source_map_resolver_restricts_file_reads_to_script_map_extensions_inside_workspace_root() {
    let read_paths: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let source_map_json =
        serde_json::json!({ "version": 3, "sources": ["src/Widget.tsx"], "mappings": "AAUI" }).to_string();
    let reads = read_paths.clone();
    let deps = Deps {
        read_file: Some(Arc::new(move |file_path: &Path| {
            reads.lock().unwrap().push(file_path.to_path_buf());
            if file_path.to_string_lossy().ends_with(".map") {
                source_map_json.clone().into_bytes()
            } else {
                b"//# sourceMappingURL=bundle.js.map\n".to_vec()
            }
        })),
        identity_realpath: true,
        ..Deps::default()
    };
    let resolver = make_resolver(&deps);
    let page = Some("file:///Users/dev/app/index.html");
    let root = Some(Path::new("/Users/dev/app"));
    let reads = || read_paths.lock().unwrap().clone();

    // Non-script/map file extension is rejected before reading disk.
    assert_eq!(allowed_local_source_map_file_path("file:///etc/passwd", root), None);
    resolver.resolve_source_hint(Some(&stack("Error\n    at Evil (file:///etc/passwd:1:1)")), root, page);
    assert_eq!(reads(), Vec::<PathBuf>::new());

    // Out-of-workspace script is rejected before reading disk.
    assert_eq!(allowed_local_source_map_file_path("file:///Users/other/secret.js", root), None);
    assert_eq!(allowed_local_source_map_file_path("file:///Users/dev/app/../other/secret.js", root), None);
    resolver.resolve_source_hint(Some(&stack("Error\n    at Evil (file:///Users/other/secret.js:1:1)")), root, page);
    assert_eq!(reads(), Vec::<PathBuf>::new());

    // With no workspace root nothing bounds the read, so it is refused.
    assert_eq!(allowed_local_source_map_file_path("file:///Users/dev/app/dist/bundle.js", None), None);
    resolver.resolve_source_hint(
        Some(&stack("Error\n    at Widget (file:///Users/dev/app/dist/bundle.js:1:1)")),
        None,
        page,
    );
    assert_eq!(reads(), Vec::<PathBuf>::new());

    // A loopback page cannot reach workspace files through a forged file:// frame.
    resolver.resolve_source_hint(
        Some(&stack("Error\n    at Widget (file:///Users/dev/app/dist/bundle.js:1:1)")),
        root,
        Some("http://localhost:3000/"),
    );
    assert_eq!(reads(), Vec::<PathBuf>::new());

    // In-workspace .js + .map succeeds.
    let resolved = resolver.resolve_source_hint(
        Some(&stack("Error\n    at Widget (file:///Users/dev/app/dist/bundle.js:1:1)")),
        root,
        page,
    );
    assert_eq!(resolved, Some(loc("src/Widget.tsx", 11, 5, true)));
    assert_eq!(reads().len(), 2);
}

/// ts: LocalGrabSourceMapResolver refuses an in-workspace symlink that points outside the workspace
#[test]
fn local_grab_source_map_resolver_refuses_an_in_workspace_symlink_that_points_outside_the_workspace() {
    let base_dir = tempfile::Builder::new().prefix("aiden-grab-map-").tempdir().unwrap();
    let base = base_dir.path();
    let workspace = base.join("app");
    let outside = base.join("outside");
    std::fs::create_dir_all(workspace.join("dist")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let source_map_json =
        serde_json::json!({ "version": 3, "sources": ["src/Secret.tsx"], "mappings": "AAUI" }).to_string();
    std::fs::write(outside.join("bundle.js"), "//# sourceMappingURL=bundle.js.map\n").unwrap();
    std::fs::write(outside.join("bundle.js.map"), source_map_json).unwrap();
    std::fs::write(workspace.join("dist").join("own.js"), "//# sourceMappingURL=own.js.map\n").unwrap();
    std::fs::write(
        workspace.join("dist").join("own.js.map"),
        serde_json::json!({ "version": 3, "sources": ["src/Own.tsx"], "mappings": "AAUI" }).to_string(),
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.join("bundle.js"), workspace.join("dist").join("linked.js")).unwrap();
    std::os::unix::fs::symlink(outside.join("bundle.js.map"), workspace.join("dist").join("linked.js.map")).unwrap();

    // `new LocalGrabSourceMapResolver()`: the real readFile/realpath (no fetch is reached for file:// frames).
    let resolver = LocalGrabSourceMapResolver::default();
    let page_url = url::Url::from_file_path(workspace.join("index.html")).unwrap().to_string();
    let linked_url = url::Url::from_file_path(workspace.join("dist").join("linked.js")).unwrap().to_string();
    let escaped = resolver.resolve_source_hint(
        Some(&stack(&format!("Error\n    at Leak ({linked_url}:1:1)"))),
        Some(&workspace),
        Some(&page_url),
    );
    assert_eq!(escaped.and_then(|r| r.symbolicated), Some(false));

    let own_url = url::Url::from_file_path(workspace.join("dist").join("own.js")).unwrap().to_string();
    let own = resolver.resolve_source_hint(
        Some(&stack(&format!("Error\n    at Own ({own_url}:1:1)"))),
        Some(&workspace),
        Some(&page_url),
    );
    assert_eq!(own, Some(loc("src/Own.tsx", 11, 5, true)));
}
