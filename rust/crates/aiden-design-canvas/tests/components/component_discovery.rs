//! port-of: main/services/design-canvas/components/component-discovery.test.ts

use std::collections::HashMap;
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_canvas::components::common::{BoardPackageManagerInfo, DetectedBoardApp};
use aiden_design_canvas::components::component_discovery::{
    CanvasFileProblem, ComponentDiscoveryOutput, ComponentDiscoveryResult, ComponentDiscoveryService,
    DesignComponentDiscovery, SetupError, SetupScope, discover_components, discover_workspace_components_with,
    owning_app_root_for_path, resolve_discovered_setup_path,
};
use aiden_design_core::design_app::FrameworkId;

/// ts: discovers *.canvas.{tsx,jsx}, skips excluded/hidden/symlink dirs, and flags unreadable/oversized files
#[test]
fn discovers_canvas_files_skips_excluded_hidden_symlink_dirs_and_flags_unreadable_oversized() {
    let ws_tmp = tempfile::tempdir().unwrap();
    let out_tmp = tempfile::tempdir().unwrap();
    let ws = ws_tmp.path();
    let outside = out_tmp.path();

    std::fs::create_dir_all(ws.join("src").join("ui")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules").join("pkg")).unwrap();
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::create_dir_all(ws.join(".aiden").join("canvas")).unwrap();
    std::fs::create_dir_all(ws.join("dist")).unwrap();

    std::fs::write(
        ws.join("src").join("ui").join("Button.canvas.tsx"),
        "export const meta = { title: \"Buttons\", width: 320, height: 180 };\nexport function Primary() { return <button>Don't</button>; }\nexport const Secondary = () => <button>Two</button>;\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("src").join("Badge.canvas.jsx"),
        "export function Default() { return <span>Badge</span>; }\n",
    )
    .unwrap();
    std::fs::write(ws.join("src").join("Broken.canvas.tsx"), "export function Unclosed() { const s = \"oops; }")
        .unwrap();
    std::fs::write(
        ws.join("src").join("Huge.canvas.tsx"),
        format!("export function Big() {{ return <div>{}</div>; }}\n", "x".repeat(260 * 1024)),
    )
    .unwrap();

    // Excluded locations
    std::fs::write(
        ws.join("node_modules").join("pkg").join("Skip.canvas.tsx"),
        "export function Skip() { return <div />; }\n",
    )
    .unwrap();
    std::fs::write(ws.join(".git").join("Skip.canvas.tsx"), "export function Skip() { return <div />; }\n").unwrap();
    std::fs::write(ws.join("dist").join("Skip.canvas.tsx"), "export function Skip() { return <div />; }\n").unwrap();

    // Symlink escape
    std::fs::write(outside.join("Secret.canvas.tsx"), "export function Secret() { return <div />; }\n").unwrap();
    symlink(outside.join("Secret.canvas.tsx"), ws.join("src").join("Link.canvas.tsx")).unwrap();
    symlink(outside, ws.join("src").join("link-dir")).unwrap();

    // Valid setup file
    std::fs::write(
        ws.join(".aiden").join("canvas").join("setup.tsx"),
        "export default function Setup({ children }: any) { return children; }\n",
    )
    .unwrap();

    let ComponentDiscoveryOutput::Ok(result) = discover_components(ws, ".") else {
        panic!("expected ok");
    };
    assert_eq!(result.setup_file.as_deref(), Some(".aiden/canvas/setup.tsx"));
    assert!(!result.truncated);

    let by_file: HashMap<&str, _> = result.files.iter().map(|f| (f.file.as_str(), f)).collect();
    let mut keys: Vec<&str> = by_file.keys().copied().collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["src/Badge.canvas.jsx", "src/Broken.canvas.tsx", "src/Huge.canvas.tsx", "src/ui/Button.canvas.tsx"]
    );
    assert_eq!(by_file["src/ui/Button.canvas.tsx"].title, "Buttons");
    let btn_exports: Vec<&str> =
        by_file["src/ui/Button.canvas.tsx"].cards.iter().map(|c| c.export_name.as_str()).collect();
    assert_eq!(btn_exports, vec!["Primary", "Secondary"]);
    assert_eq!(by_file["src/Broken.canvas.tsx"].problem, Some(CanvasFileProblem::Unreadable));
    assert!(by_file["src/Broken.canvas.tsx"].cards.is_empty());
    assert_eq!(by_file["src/Huge.canvas.tsx"].problem, Some(CanvasFileProblem::Unreadable));
}

/// ts: workspace-root setup fallback succeeds only when react realpath matches, else returns board-setup-duplicate-react (S409)
#[test]
fn workspace_root_setup_fallback_succeeds_only_when_react_realpath_matches() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    std::fs::create_dir_all(ws.join("apps").join("web").join("src")).unwrap();
    std::fs::create_dir_all(ws.join(".aiden").join("canvas")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules").join("react")).unwrap();
    std::fs::write(
        ws.join("node_modules").join("react").join("package.json"),
        serde_json::json!({ "name": "react", "version": "19.2.7" }).to_string(),
    )
    .unwrap();
    std::fs::write(
        ws.join(".aiden").join("canvas").join("setup.tsx"),
        "export default function Setup({ children }: any) { return children; }\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("apps").join("web").join("src").join("Card.canvas.tsx"),
        "export function One() { return <div />; }\n",
    )
    .unwrap();

    // Shared hoisted react -> accepted
    let ComponentDiscoveryOutput::Ok(shared) = discover_components(ws, "apps/web") else {
        panic!("expected ok");
    };
    assert_eq!(shared.setup_file.as_deref(), Some(".aiden/canvas/setup.tsx"));
    assert_eq!(shared.setup_scope, Some(SetupScope::Workspace));
    assert_eq!(shared.setup_error, None);

    // Separate react inside apps/web/node_modules -> refused with board-setup-duplicate-react
    std::fs::create_dir_all(ws.join("apps").join("web").join("node_modules").join("react")).unwrap();
    std::fs::write(
        ws.join("apps").join("web").join("node_modules").join("react").join("package.json"),
        serde_json::json!({ "name": "react", "version": "18.3.1" }).to_string(),
    )
    .unwrap();
    let ComponentDiscoveryOutput::Ok(dup) = discover_components(ws, "apps/web") else {
        panic!("expected ok");
    };
    assert_eq!(dup.setup_file, None);
    assert_eq!(dup.setup_error, Some(SetupError::BoardSetupDuplicateReact));
}

/// ts: refuses symlinked or oversized setup.tsx
#[test]
fn refuses_symlinked_or_oversized_setup_tsx() {
    let ws_tmp = tempfile::tempdir().unwrap();
    let out_tmp = tempfile::tempdir().unwrap();
    let ws = ws_tmp.path();
    let outside = out_tmp.path();

    std::fs::create_dir_all(ws.join(".aiden").join("canvas")).unwrap();
    std::fs::write(outside.join("setup.tsx"), "export default function S({ children }: any) { return children; }\n")
        .unwrap();
    symlink(outside.join("setup.tsx"), ws.join(".aiden").join("canvas").join("setup.tsx")).unwrap();

    let ComponentDiscoveryOutput::Ok(link_res) = discover_components(ws, ".") else {
        panic!("expected ok");
    };
    assert_eq!(link_res.setup_file, None);

    std::fs::remove_file(ws.join(".aiden").join("canvas").join("setup.tsx")).unwrap();
    std::fs::write(ws.join(".aiden").join("canvas").join("setup.tsx"), "x".repeat(520 * 1024)).unwrap();
    let ComponentDiscoveryOutput::Ok(big_res) = discover_components(ws, ".") else {
        panic!("expected ok");
    };
    assert_eq!(big_res.setup_file, None);
}

/// ts: enforces file cap (100) and caches for 5s with injectable clock and explicit invalidation (n1)
#[test]
fn enforces_file_cap_and_caches_for_5s_with_injectable_clock_and_explicit_invalidation() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src").join("A.canvas.tsx"), "export function One() { return <div />; }\n").unwrap();

    let now = Arc::new(AtomicU64::new(10_000));
    let clock = Arc::clone(&now);
    let discovery = ComponentDiscoveryService::with_clock(move || clock.load(Ordering::SeqCst));

    let ComponentDiscoveryOutput::Ok(r1) = discovery.discover(ws, ".", false) else {
        panic!("expected ok");
    };
    assert_eq!(r1.files.len(), 1);

    // Add a second file within 5s -> cached result still shows 1
    std::fs::write(ws.join("src").join("B.canvas.tsx"), "export function Two() { return <div />; }\n").unwrap();
    now.fetch_add(4_999, Ordering::SeqCst);
    let ComponentDiscoveryOutput::Ok(r2) = discovery.discover(ws, ".", false) else {
        panic!("expected ok");
    };
    assert_eq!(r2.files.len(), 1, "within 5s cache window");

    // Advance past 5s -> fresh walk sees 2
    now.fetch_add(2, Ordering::SeqCst);
    let ComponentDiscoveryOutput::Ok(r3) = discovery.discover(ws, ".", false) else {
        panic!("expected ok");
    };
    assert_eq!(r3.files.len(), 2, "expired after 5s");

    // Explicit invalidation sees third file immediately without advancing clock
    std::fs::write(ws.join("src").join("C.canvas.tsx"), "export function Three() { return <div />; }\n").unwrap();
    discovery.invalidate(ws, Some("."));
    let ComponentDiscoveryOutput::Ok(r4) = discovery.discover(ws, ".", false) else {
        panic!("expected ok");
    };
    assert_eq!(r4.files.len(), 3);

    // Also verify 100-file cap explicitly
    let cap_tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(cap_tmp.path().join("src")).unwrap();
    for i in 0..105 {
        std::fs::write(
            cap_tmp.path().join("src").join(format!("C{i:03}.canvas.tsx")),
            "export function One() { return <div />; }\n",
        )
        .unwrap();
    }
    let ComponentDiscoveryOutput::Ok(capped) = discover_components(cap_tmp.path(), ".") else {
        panic!("expected ok");
    };
    assert_eq!(capped.files.len(), 100);
    assert!(capped.truncated);
}

/// ts: Main M4, M7, m9 & 6b: resolveDiscoveredSetupPath honors setupScope; Next.js React app is supported while Gatsby is not-supported; monorepo owningAppRootForPath picks second app
#[test]
fn resolve_discovered_setup_path_next_supported_gatsby_not_supported_and_owning_app_root() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    assert_eq!(
        resolve_discovered_setup_path(ws, "apps/web", Some(".aiden/canvas/setup.tsx"), Some(SetupScope::Workspace)),
        Some(ws.join(".aiden").join("canvas").join("setup.tsx"))
    );
    assert_eq!(
        resolve_discovered_setup_path(ws, "apps/web", Some(".aiden/canvas/setup.tsx"), Some(SetupScope::App)),
        Some(ws.join("apps").join("web").join(".aiden").join("canvas").join("setup.tsx"))
    );

    let next_app = DetectedBoardApp {
        root: ".".to_owned(),
        install_root: ".".to_owned(),
        framework: Some(FrameworkId::Next),
        script: Some("dev".to_owned()),
        scripts: vec!["dev".to_owned()],
        uses_react: true,
        installed: true,
        mock: false,
        package_manager: BoardPackageManagerInfo::default(),
    };

    let mut next_discover_called = false;
    let next_res = discover_workspace_components_with(
        ws,
        None,
        |_| vec![next_app.clone()],
        |_, _| {
            next_discover_called = true;
            ComponentDiscoveryOutput::Ok(ComponentDiscoveryResult {
                app_root: ".".to_owned(),
                files: Vec::new(),
                setup_file: None,
                setup_scope: None,
                setup_error: None,
                truncated: false,
            })
        },
        None,
    );
    assert!(matches!(next_res, DesignComponentDiscovery::Ok { framework: Some(FrameworkId::Next), .. }));
    assert!(next_discover_called, "Next.js app is eligible for bundled-vite component discovery");

    let mut gatsby_app = next_app;
    gatsby_app.framework = Some(FrameworkId::Gatsby);
    let mut gatsby_discover_called = false;
    let gatsby_res = discover_workspace_components_with(
        ws,
        None,
        |_| vec![gatsby_app],
        |_, _| {
            gatsby_discover_called = true;
            ComponentDiscoveryOutput::Ok(ComponentDiscoveryResult {
                app_root: ".".to_owned(),
                files: Vec::new(),
                setup_file: None,
                setup_scope: None,
                setup_error: None,
                truncated: false,
            })
        },
        None,
    );
    assert!(matches!(gatsby_res, DesignComponentDiscovery::NotSupported { .. }));
    assert!(!gatsby_discover_called, "Gatsby app must be rejected before scanning files");

    let apps = ["apps/web", "apps/admin", "."];
    assert_eq!(owning_app_root_for_path(&apps, "apps/admin/src/Badge.canvas.tsx"), Some("apps/admin"));
    assert_eq!(owning_app_root_for_path(&apps, "apps/web/src/Btn.canvas.tsx"), Some("apps/web"));
    assert_eq!(owning_app_root_for_path(&apps, "src/Root.canvas.tsx"), Some("."));
}

#[test]
fn c10_c11_c12_locale_sort_lossy_utf8_and_handle_bound_swap_checks() {
    use aiden_design_canvas::app_server_a::route_fs::{
        HandleRead, RealRouteFs, RouteDirEntry, RouteFs, RouteFsError, RouteLstatInfo,
    };
    use aiden_design_canvas::components::component_discovery::discover_components_with_fs;
    use std::path::{Path, PathBuf};

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::create_dir_all(ws.join("src")).unwrap();

    // C11: invalid UTF-8 bytes in a comment must be decoded lossily (not rejected as unreadable).
    let mut bad_utf8 = b"// comment with invalid byte: ".to_vec();
    bad_utf8.push(0xFF);
    bad_utf8.extend_from_slice(b"\nexport function Lossy() { return <div />; }\n");
    std::fs::write(ws.join("src").join("a-one.canvas.tsx"), bad_utf8).unwrap();
    std::fs::write(ws.join("src").join("A-two.canvas.tsx"), "export function UpperA() { return <div />; }\n").unwrap();
    std::fs::write(ws.join("src").join("b-three.canvas.tsx"), "export function LowerB() { return <div />; }\n")
        .unwrap();

    let ComponentDiscoveryOutput::Ok(res) = discover_components(ws, ".") else {
        panic!("expected ok");
    };
    // C10: JS localeCompare order puts "src/a-one.canvas.tsx" before "src/A-two.canvas.tsx" before "src/b-three.canvas.tsx"
    // (whereas ASCII byte sort puts 'A' before 'a').
    let file_names: Vec<&str> = res.files.iter().map(|f| f.file.as_str()).collect();
    assert_eq!(file_names, vec!["src/a-one.canvas.tsx", "src/A-two.canvas.tsx", "src/b-three.canvas.tsx"]);
    assert_eq!(res.files[0].problem, None, "lossy UTF-8 canvas file must be readable");
    assert_eq!(res.files[0].cards[0].export_name, "Lossy");

    // C12: mismatched (dev, ino) from handle-bound read_file simulates a mid-read file swap and must be refused.
    struct SwappingReadFs;
    impl RouteFs for SwappingReadFs {
        fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError> {
            RealRouteFs.readdir(dir)
        }
        fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError> {
            RealRouteFs.lstat(target)
        }
        fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError> {
            RealRouteFs.realpath(target)
        }
        fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>> {
            let mut h = RealRouteFs.read_file(file, cap)?;
            // Simulate swapped inode on the opened handle!
            h.ino = h.ino.wrapping_add(1);
            Some(h)
        }
    }
    let ComponentDiscoveryOutput::Ok(swapped) = discover_components_with_fs(ws, ".", &SwappingReadFs) else {
        panic!("expected ok");
    };
    assert!(
        swapped.files.iter().all(|f| f.problem == Some(CanvasFileProblem::Unreadable)),
        "handle-bound inode mismatch must mark swapped files unreadable"
    );

    // C12: mismatched (dev, ino) from handle-bound list_opened simulates a mid-walk dir swap and must skip the dir.
    struct SwappingDirFs;
    impl RouteFs for SwappingDirFs {
        fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError> {
            RealRouteFs.readdir(dir)
        }
        fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError> {
            RealRouteFs.lstat(target)
        }
        fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError> {
            RealRouteFs.realpath(target)
        }
        fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>> {
            RealRouteFs.read_file(file, cap)
        }
        fn list_opened(&self, dir: &Path) -> Option<Option<HandleRead<Vec<RouteDirEntry>>>> {
            let info = RealRouteFs.lstat(dir).ok()?;
            let entries = RealRouteFs.readdir(dir).ok()?;
            Some(Some(HandleRead { value: entries, dev: info.dev, ino: info.ino.wrapping_add(1) }))
        }
    }
    let ComponentDiscoveryOutput::Ok(dir_swapped) = discover_components_with_fs(ws, ".", &SwappingDirFs) else {
        panic!("expected ok");
    };
    assert!(dir_swapped.files.is_empty(), "swapped directory handle must be skipped cleanly");
}
