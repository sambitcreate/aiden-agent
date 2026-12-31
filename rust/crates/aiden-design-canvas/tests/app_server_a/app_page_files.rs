//! port-of: main/services/design-canvas/app-server/app-page-files.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::app_server_a::app_page_files::{
    AbsentCheck, ConfinedTarget, CreateRace, PageFileFs, PageFsError, ReadBytesFailure, ReadBytesResult,
    RealPageFileFs, RewriteConfinedOptions, RewriteHandle, RewriteOpenRefusal, RewriteRace, RewriteWrite,
    RewriteWriteFailure, TargetRefusalReason, WriteConfinedResult, check_absent, confined_target, create_page_file,
    read_regular_file_bytes, rewrite_confined_file, route_files, write_confined_file,
};
use aiden_design_canvas::app_server_a::app_page_files_core::{AppPageRefusal, OwnerFile, OwnerLookup, owner_of};
use aiden_design_canvas::app_server_a::app_routes_core::{RouteApp, RouteConvention};
use aiden_design_canvas::app_server_a::route_fs::{
    HandleRead, RealRouteFs, RouteDirEntry, RouteFs, RouteFsError, RouteLstatInfo, read_route_file,
};
use aiden_design_core::design_app::FrameworkId;
use tempfile::TempDir;

const CAP: usize = 512 * 1024;

struct Workspace {
    _dir: TempDir,
    root: PathBuf,
}

impl Workspace {
    fn new(files: &[(&str, &[u8])]) -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for (rel, bytes) in files {
            let target = root.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&target, bytes).unwrap();
        }
        Self { _dir: dir, root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

struct SpyRouteFs {
    paths: Mutex<Vec<PathBuf>>,
}

impl SpyRouteFs {
    fn new() -> Self {
        Self { paths: Mutex::new(Vec::new()) }
    }
}

impl RouteFs for SpyRouteFs {
    fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError> {
        self.paths.lock().unwrap().push(dir.to_path_buf());
        RealRouteFs.readdir(dir)
    }

    fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError> {
        RealRouteFs.lstat(target)
    }

    fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError> {
        RealRouteFs.realpath(target)
    }

    fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>> {
        self.paths.lock().unwrap().push(file.to_path_buf());
        read_route_file(file, cap)
    }
}

fn plain(files: &std::collections::HashMap<String, Vec<OwnerFile>>) -> BTreeMap<String, Vec<OwnerFile>> {
    files.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn exists(target: &Path) -> bool {
    fs::symlink_metadata(target).is_ok()
}

fn case_insensitive(dir: &Path) -> bool {
    let probe = dir.join("Case-Probe");
    fs::create_dir(&probe).unwrap();
    let hit = exists(&dir.join("case-probe"));
    fs::remove_dir(&probe).unwrap();
    hit
}

fn entries_under(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, cur: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(cur).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            out.push(rel);
            if entry.file_type().unwrap().is_dir() {
                walk(base, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn opened(root: &Path, rel: &str, options: RewriteConfinedOptions<'_>) -> RewriteHandle {
    rewrite_confined_file(root, rel, CAP, options).unwrap_or_else(|err| panic!("expected {rel} to open, got {err:?}"))
}

/// ts: routeFiles maps patterns to files without following links
#[test]
fn route_files_maps_patterns_without_following_links() {
    let outside = Workspace::new(&[("secret.tsx", b""), ("inner/leak.tsx", b"")]);
    let root = Workspace::new(&[
        ("apps/web/src/routes/__root.tsx", b""),
        ("apps/web/src/routes/index.tsx", b""),
        ("apps/web/src/routes/pricing.tsx", b""),
        ("apps/web/src/routes/blog.$slug.tsx", b""),
        ("apps/web/src/routes/-components/Card.tsx", b""),
        ("apps/other/src/routes/other.tsx", b""),
    ]);
    symlink(outside.path().join("secret.tsx"), root.path().join("apps/web/src/routes/linked.tsx")).unwrap();
    symlink(outside.path().join("inner"), root.path().join("apps/web/src/routes/out")).unwrap();

    let spy = SpyRouteFs::new();
    let walk = route_files(&spy, root.path(), "apps/web", FrameworkId::TanstackRouter).unwrap();
    let mut expected = BTreeMap::new();
    expected.insert(
        "/".to_owned(),
        vec![OwnerFile { app_rel_path: "src/routes/index.tsx".to_owned(), convention: RouteConvention::Tanstack }],
    );
    expected.insert(
        "/blog/[slug]".to_owned(),
        vec![OwnerFile { app_rel_path: "src/routes/blog.$slug.tsx".to_owned(), convention: RouteConvention::Tanstack }],
    );
    expected.insert(
        "/pricing".to_owned(),
        vec![OwnerFile { app_rel_path: "src/routes/pricing.tsx".to_owned(), convention: RouteConvention::Tanstack }],
    );
    assert_eq!(plain(&walk.files), expected);
    assert!(walk.layouts.is_empty());
    assert!(!walk.truncated);
    assert!(!walk.config_router);

    let recorded = spy.paths.lock().unwrap();
    assert!(!recorded.is_empty());
    let app_root = root.path().join("apps/web");
    for entry in recorded.iter() {
        assert!(entry.starts_with(&app_root), "read outside the app root: {}", entry.display());
    }

    symlink(root.path().join("apps/web"), root.path().join("apps/alias")).unwrap();
    assert!(route_files(&RealRouteFs, root.path(), "apps/alias", FrameworkId::TanstackRouter).is_none());
}

/// ts: routeFiles: Next's two routers, and siblings from the walk
#[test]
fn route_files_next_two_routers_and_siblings() {
    let root = Workspace::new(&[
        ("app/page.tsx", b""),
        ("app/layout.tsx", b""),
        ("app/pricing/page.tsx", b""),
        ("app/pricing/layout.tsx", b""),
        ("app/pricing/PriceCard.tsx", b""),
        ("pages/about.tsx", b""),
        ("pages/about/index.tsx", b""),
    ]);
    let walk = route_files(&RealRouteFs, root.path(), ".", FrameworkId::Next).unwrap();
    assert_eq!(
        owner_of("/pricing", &walk.view()),
        OwnerLookup::Owner(OwnerFile {
            app_rel_path: "app/pricing/page.tsx".to_owned(),
            convention: RouteConvention::NextApp,
        })
    );
    assert_eq!(owner_of("/about", &walk.view()), OwnerLookup::Refused(AppPageRefusal::SeveralFiles));
    let mut pricing_sibs = walk.siblings("app/pricing/page.tsx");
    pricing_sibs.sort();
    assert_eq!(pricing_sibs, vec!["PriceCard.tsx", "layout.tsx", "page.tsx"]);
    let mut root_sibs = walk.siblings("app/page.tsx");
    root_sibs.sort();
    assert_eq!(root_sibs, vec!["layout.tsx", "page.tsx"]);
}

/// ts: React Router: flatRoutes() walks files; a literal routes.ts is a config router
#[test]
fn react_router_flat_vs_config_router() {
    let flat = Workspace::new(&[
        ("app/routes.ts", b"import { flatRoutes } from \"@react-router/fs-routes\";\nexport default flatRoutes() satisfies RouteConfig;\n"),
        ("app/routes/_index.tsx", b""),
        ("app/routes/pricing.tsx", b""),
    ]);
    let walked = route_files(&RealRouteFs, flat.path(), ".", FrameworkId::ReactRouter).unwrap();
    assert!(!walked.config_router);
    let mut expected = BTreeMap::new();
    expected.insert(
        "/".to_owned(),
        vec![OwnerFile {
            app_rel_path: "app/routes/_index.tsx".to_owned(),
            convention: RouteConvention::ReactRouterFlat,
        }],
    );
    expected.insert(
        "/pricing".to_owned(),
        vec![OwnerFile {
            app_rel_path: "app/routes/pricing.tsx".to_owned(),
            convention: RouteConvention::ReactRouterFlat,
        }],
    );
    assert_eq!(plain(&walked.files), expected);

    let literal = Workspace::new(&[
        ("app/routes.ts", b"export default [index(\"routes/home.tsx\"), route(\"pricing\", \"routes/pricing.tsx\")] satisfies RouteConfig;\n"),
        ("app/routes/pricing.tsx", b""),
    ]);
    let config = route_files(&RealRouteFs, literal.path(), ".", FrameworkId::ReactRouter).unwrap();
    assert!(config.config_router);
    assert!(config.files.is_empty());

    for routes in [
        "export default [prefix(\"admin\", [...(await flatRoutes())])] satisfies RouteConfig;\n",
        "export default [route(\"pricing\", \"routes/alt.tsx\"), ...(await flatRoutes())] satisfies RouteConfig;\n",
        "export default [layout(\"routes/shell.tsx\", [...(await flatRoutes())])] satisfies RouteConfig;\n",
    ] {
        let mixed = Workspace::new(&[("app/routes.ts", routes.as_bytes()), ("app/routes/pricing.tsx", b"")]);
        let walked_mixed = route_files(&RealRouteFs, mixed.path(), ".", FrameworkId::ReactRouter).unwrap();
        assert!((walked_mixed.config_router, walked_mixed.files.len()) == (true, 0), "{routes}");
    }

    let spread = Workspace::new(&[
        ("app/routes.ts", b"export default [...(await flatRoutes())] satisfies RouteConfig;\n"),
        ("app/routes/pricing.tsx", b""),
    ]);
    assert!(!route_files(&RealRouteFs, spread.path(), ".", FrameworkId::ReactRouter).unwrap().config_router);

    let code = Workspace::new(&[("app/routes.ts", b"export default makeRoutes();\n"), ("app/routes/pricing.tsx", b"")]);
    assert!(route_files(&RealRouteFs, code.path(), ".", FrameworkId::ReactRouter).unwrap().config_router);

    let outside = Workspace::new(&[("routes.ts", b"export default flatRoutes();\n")]);
    let linked = Workspace::new(&[("app/routes/pricing.tsx", b"")]);
    symlink(outside.path().join("routes.ts"), linked.path().join("app/routes.ts")).unwrap();
    assert!(route_files(&RealRouteFs, linked.path(), ".", FrameworkId::ReactRouter).unwrap().config_router);

    let missing = Workspace::new(&[("app/routes/pricing.tsx", b"")]);
    assert!(
        route_files(&RealRouteFs, missing.path(), ".", FrameworkId::ReactRouter)
            .unwrap()
            .files
            .contains_key("/pricing")
    );
    assert!(route_files(&RealRouteFs, missing.path(), ".", FrameworkId::Vite).unwrap().config_router);
    assert!(route_files(&RealRouteFs, missing.path(), ".", None::<FrameworkId>).unwrap().config_router);
}

/// ts: a TanStack layout file is listed as a layout
#[test]
fn tanstack_layout_file_listed_as_layout() {
    let root = Workspace::new(&[
        ("src/routes/blog.tsx", b""),
        ("src/routes/blog.$slug.tsx", b""),
        ("src/routes/posts.tsx", b""),
        ("src/routes/posts.index.tsx", b""),
        ("src/routes/_auth.tsx", b""),
        ("src/routes/_auth.login.tsx", b""),
    ]);
    let walk = route_files(&RealRouteFs, root.path(), ".", FrameworkId::TanstackStart).unwrap();
    let mut layouts: Vec<String> = walk.layouts.iter().cloned().collect();
    layouts.sort();
    assert_eq!(layouts, vec!["/blog", "/posts"]);
    let mut expected = BTreeMap::new();
    expected.insert(
        "/blog/[slug]".to_owned(),
        vec![OwnerFile { app_rel_path: "src/routes/blog.$slug.tsx".to_owned(), convention: RouteConvention::Tanstack }],
    );
    expected.insert(
        "/login".to_owned(),
        vec![OwnerFile {
            app_rel_path: "src/routes/_auth.login.tsx".to_owned(),
            convention: RouteConvention::Tanstack,
        }],
    );
    expected.insert(
        "/posts".to_owned(),
        vec![OwnerFile {
            app_rel_path: "src/routes/posts.index.tsx".to_owned(),
            convention: RouteConvention::Tanstack,
        }],
    );
    assert_eq!(plain(&walk.files), expected);
    assert_eq!(owner_of("/blog", &walk.view()), OwnerLookup::Refused(AppPageRefusal::Layout));
    assert_eq!(
        owner_of("/posts", &walk.view()),
        OwnerLookup::Owner(OwnerFile {
            app_rel_path: "src/routes/posts.index.tsx".to_owned(),
            convention: RouteConvention::Tanstack,
        })
    );
}

/// ts: a capped walk is truncated
#[test]
fn capped_walk_is_truncated() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    for index in 0..2100 {
        let p = root.join(format!("app/p{index}/page.tsx"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "").unwrap();
    }
    let walk = route_files(&RealRouteFs, &root, ".", FrameworkId::Next).unwrap();
    assert!(walk.truncated);
}

/// ts: readRegularFileBytes returns raw bytes and mode, and tells too-large from not-regular
#[test]
fn read_regular_file_bytes_raw_and_errors() {
    let raw = vec![0xffu8, 0x00, 0xc3, 0x28, 0x0a, 0xe2, 0x82];
    let big = vec![0x61u8; 600 * 1024];
    let root = Workspace::new(&[("raw.bin", &raw), ("big.tsx", &big), ("real/page.tsx", b"x")]);
    fs::set_permissions(root.path().join("raw.bin"), fs::Permissions::from_mode(0o640)).unwrap();

    assert_eq!(
        read_regular_file_bytes(&root.path().join("raw.bin"), CAP, false),
        ReadBytesResult::Ok { bytes: raw, mode: 0o640 }
    );
    assert_eq!(
        read_regular_file_bytes(&root.path().join("big.tsx"), CAP, false),
        ReadBytesResult::Err(ReadBytesFailure::TooLarge)
    );

    symlink(root.path().join("raw.bin"), root.path().join("link.bin")).unwrap();
    assert_eq!(
        read_regular_file_bytes(&root.path().join("link.bin"), CAP, false),
        ReadBytesResult::Err(ReadBytesFailure::NotRegular)
    );

    symlink(root.path().join("real"), root.path().join("linked-folder")).unwrap();
    assert_eq!(
        read_regular_file_bytes(&root.path().join("linked-folder/page.tsx"), CAP, false),
        ReadBytesResult::Err(ReadBytesFailure::NotRegular)
    );
    assert_eq!(
        read_regular_file_bytes(&root.path().join("real"), CAP, false),
        ReadBytesResult::Err(ReadBytesFailure::NotRegular)
    );
    assert_eq!(
        read_regular_file_bytes(&root.path().join("absent.tsx"), CAP, false),
        ReadBytesResult::Err(ReadBytesFailure::Missing)
    );

    let pipe = root.path().join("pipe");
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    assert_eq!(read_regular_file_bytes(&pipe, CAP, false), ReadBytesResult::Err(ReadBytesFailure::NotRegular));
}

/// ts: confinedTarget refuses a link anywhere on the path and creates one folder at most
#[test]
fn confined_target_refuses_links_and_creates_at_most_one_folder() {
    let outside = Workspace::new(&[]);
    let root = Workspace::new(&[("app/pricing/page.tsx", b"pricing"), ("real/page.tsx", b"")]);
    symlink(outside.path(), root.path().join("app/pricing-v2")).unwrap();

    assert_eq!(
        confined_target(root.path(), "app/pricing-v2/page.tsx", true, &RealPageFileFs),
        ConfinedTarget::Err(TargetRefusalReason::Link)
    );
    assert_eq!(
        write_confined_file(root.path(), "app/pricing-v2/page.tsx", b"copy", 0o644, true, &RealPageFileFs),
        WriteConfinedResult::Err { reason: TargetRefusalReason::Link, empty: None }
    );
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);

    symlink(root.path().join("real"), root.path().join("linked")).unwrap();
    assert_eq!(
        confined_target(root.path(), "linked/page.tsx", false, &RealPageFileFs),
        ConfinedTarget::Err(TargetRefusalReason::Link)
    );

    symlink(root.path().join("app/pricing/page.tsx"), root.path().join("app/pricing/alias.tsx")).unwrap();
    assert_eq!(
        confined_target(root.path(), "app/pricing/alias.tsx", false, &RealPageFileFs),
        ConfinedTarget::Err(TargetRefusalReason::Link)
    );

    assert_eq!(
        confined_target(root.path(), "app/pricing/page.tsx", false, &RealPageFileFs),
        ConfinedTarget::Ok { absolute: root.path().join("app/pricing/page.tsx"), created_folder: None }
    );
    assert_eq!(
        confined_target(root.path(), "app/pricing-v3/page.tsx", true, &RealPageFileFs),
        ConfinedTarget::Ok {
            absolute: root.path().join("app/pricing-v3/page.tsx"),
            created_folder: Some(root.path().join("app/pricing-v3")),
        }
    );
    assert!(fs::symlink_metadata(root.path().join("app/pricing-v3")).unwrap().is_dir());

    assert!(matches!(
        confined_target(root.path(), "app/pricing-v4/page.tsx", false, &RealPageFileFs),
        ConfinedTarget::Err(_)
    ));
    assert!(!exists(&root.path().join("app/pricing-v4")));

    assert!(matches!(
        confined_target(root.path(), "app/missing/deeper/page.tsx", true, &RealPageFileFs),
        ConfinedTarget::Err(_)
    ));
    assert!(!exists(&root.path().join("app/missing")));

    for bad in ["../x.tsx", "/etc/x.tsx", "app/../../x.tsx", "app//x.tsx", "app\\x.tsx", ""] {
        assert_eq!(
            confined_target(root.path(), bad, true, &RealPageFileFs),
            ConfinedTarget::Err(TargetRefusalReason::Outside),
            "{bad:?}"
        );
    }
}

struct FailingWriteFs {
    code: &'static str,
}

impl PageFileFs for FailingWriteFs {
    fn write_file(&self, _file: &Path, _bytes: &[u8], _mode: u32) -> Result<(), PageFsError> {
        Err(PageFsError::with_code(self.code))
    }
}

/// ts: writeConfinedFile writes wx, never over a file, and removes nothing when the write fails
#[test]
fn write_confined_file_wx_and_cleanup() {
    let root = Workspace::new(&[("app/pricing/page.tsx", b"pricing")]);
    assert_eq!(
        write_confined_file(root.path(), "app/pricing-v2/page.tsx", &[0xff, 0x01], 0o600, true, &RealPageFileFs),
        WriteConfinedResult::Ok {
            absolute: root.path().join("app/pricing-v2/page.tsx"),
            created_folder: Some(root.path().join("app/pricing-v2")),
        }
    );
    assert_eq!(fs::read(root.path().join("app/pricing-v2/page.tsx")).unwrap(), vec![0xff, 0x01]);
    assert_eq!(fs::symlink_metadata(root.path().join("app/pricing-v2/page.tsx")).unwrap().mode() & 0o777, 0o600);

    assert_eq!(
        write_confined_file(root.path(), "app/pricing/page.tsx", b"over", 0o644, false, &RealPageFileFs),
        WriteConfinedResult::Err { reason: TargetRefusalReason::Exists, empty: None }
    );
    assert_eq!(fs::read_to_string(root.path().join("app/pricing/page.tsx")).unwrap(), "pricing");

    assert_eq!(
        write_confined_file(
            root.path(),
            "app/pricing-v3/page.tsx",
            b"x",
            0o644,
            true,
            &FailingWriteFs { code: "EEXIST" }
        ),
        WriteConfinedResult::Err { reason: TargetRefusalReason::Exists, empty: None }
    );
    assert_eq!(fs::read_dir(root.path().join("app/pricing-v3")).unwrap().count(), 0);

    assert_eq!(
        write_confined_file(root.path(), "app/pricing-v4/page.tsx", b"x", 0o644, true, &FailingWriteFs { code: "EIO" }),
        WriteConfinedResult::Err { reason: TargetRefusalReason::Io, empty: None }
    );
    assert_eq!(fs::read_dir(root.path().join("app/pricing-v4")).unwrap().count(), 0);
}

/// ts: a new page's folder already taken under another case, or by a file, is a taken slot
#[test]
fn folder_taken_under_another_case_or_by_file() {
    let root = Workspace::new(&[("app/Pricing-v2/page.tsx", b"theirs"), ("app/pricing-v3", b"a file, not a folder")]);
    let copy = write_confined_file(root.path(), "app/pricing-v2/page.tsx", b"copy", 0o644, true, &RealPageFileFs);
    if case_insensitive(root.path()) {
        assert_eq!(copy, WriteConfinedResult::Err { reason: TargetRefusalReason::Exists, empty: None });
    } else {
        assert!(matches!(copy, WriteConfinedResult::Ok { .. }));
        assert_eq!(fs::read_to_string(root.path().join("app/pricing-v2/page.tsx")).unwrap(), "copy");
    }
    assert_eq!(fs::read_to_string(root.path().join("app/Pricing-v2/page.tsx")).unwrap(), "theirs");
    assert_eq!(
        write_confined_file(root.path(), "app/pricing-v3/page.tsx", b"copy", 0o644, true, &RealPageFileFs),
        WriteConfinedResult::Err { reason: TargetRefusalReason::Exists, empty: None }
    );
    assert_eq!(
        write_confined_file(root.path(), "app/pricing-v3/deeper/page.tsx", b"copy", 0o644, true, &RealPageFileFs),
        WriteConfinedResult::Err { reason: TargetRefusalReason::Io, empty: None }
    );
}

struct SwappedWriteFs {
    root: PathBuf,
    outside: PathBuf,
}

impl PageFileFs for SwappedWriteFs {
    fn write_file(&self, file: &Path, bytes: &[u8], mode: u32) -> Result<(), PageFsError> {
        let app = self.root.join("app");
        let aside = self.root.join("app-aside");
        fs::rename(&app, &aside).unwrap();
        symlink(&self.outside, &app).unwrap();
        let res = create_page_file(file, bytes, mode, None);
        fs::remove_file(&app).unwrap();
        fs::rename(&aside, &app).unwrap();
        res
    }
}

/// ts: confinement: a folder above a new page linked out while the page is created gets none of its bytes
#[test]
fn confinement_linked_out_during_create_gets_no_bytes() {
    let outside = Workspace::new(&[("routes/keep.tsx", b"")]);
    let root = Workspace::new(&[("app/routes/home.tsx", b"")]);
    let fs_swap = SwappedWriteFs { root: root.path().to_path_buf(), outside: outside.path().to_path_buf() };
    let written = write_confined_file(root.path(), "app/routes/pricing-v2.tsx", b"the copy", 0o644, false, &fs_swap);
    assert_eq!(written, WriteConfinedResult::Err { reason: TargetRefusalReason::Link, empty: None });
    assert_eq!(fs::read(outside.path().join("routes/pricing-v2.tsx")).unwrap_or_default().len(), 0);
    assert!(!exists(&root.path().join("app/routes/pricing-v2.tsx")));
}

struct RacingCreateFs {
    root: PathBuf,
    outside: PathBuf,
    linked: Arc<AtomicBool>,
    put_back_after_create: bool,
}

impl RacingCreateFs {
    fn restore(&self) {
        if self.linked.swap(false, Ordering::AcqRel) {
            fs::remove_file(self.root.join("app")).unwrap();
            fs::rename(self.root.join("app-aside"), self.root.join("app")).unwrap();
        }
    }
}

impl PageFileFs for RacingCreateFs {
    fn write_file(&self, file: &Path, bytes: &[u8], mode: u32) -> Result<(), PageFsError> {
        let before = || {
            fs::rename(self.root.join("app"), self.root.join("app-aside")).unwrap();
            symlink(&self.outside, self.root.join("app")).unwrap();
            self.linked.store(true, Ordering::Release);
        };
        let after = || self.restore();
        let race = CreateRace {
            before_create: Some(&before),
            after_create: if self.put_back_after_create { Some(&after) } else { None },
        };
        create_page_file(file, bytes, mode, Some(&race))
    }
}

/// ts: confinement: a folder above a new page linked out from the folder's check until ${putBack} leaves nothing outside
#[test]
fn confinement_linked_out_between_check_and_create_leaves_nothing_outside() {
    for put_back in ["after the create", "at the end"] {
        let outside = Workspace::new(&[("routes/keep.tsx", b"")]);
        let root = Workspace::new(&[("app/routes/home.tsx", b"")]);
        let linked = Arc::new(AtomicBool::new(false));
        let racing = RacingCreateFs {
            root: root.path().to_path_buf(),
            outside: outside.path().to_path_buf(),
            linked,
            put_back_after_create: put_back == "after the create",
        };
        let written = write_confined_file(root.path(), "app/routes/pricing-v2.tsx", b"the copy", 0o644, false, &racing);
        racing.restore();

        assert_eq!(entries_under(outside.path()), vec!["routes", "routes/keep.tsx"], "{put_back}");
        assert_eq!(fs::read_to_string(outside.path().join("routes/keep.tsx")).unwrap(), "");
        assert_eq!(fs::read_to_string(root.path().join("app/routes/home.tsx")).unwrap(), "");
        match written {
            WriteConfinedResult::Ok { .. } => {
                assert_eq!(put_back, "after the create");
                assert_eq!(fs::read_to_string(root.path().join("app/routes/pricing-v2.tsx")).unwrap(), "the copy");
            }
            WriteConfinedResult::Err { reason, empty: Some(empty) } => {
                assert_eq!(reason, TargetRefusalReason::Link);
                assert_eq!(empty, "app/routes/pricing-v2.tsx");
                assert_eq!(fs::symlink_metadata(root.path().join("app/routes/pricing-v2.tsx")).unwrap().len(), 0);
            }
            WriteConfinedResult::Err { reason, empty: None } => {
                assert_eq!(reason, TargetRefusalReason::Link);
                let mut entries: Vec<String> = fs::read_dir(root.path().join("app/routes"))
                    .unwrap()
                    .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                entries.sort();
                assert_eq!(entries, vec!["home.tsx"]);
            }
        }
    }
}

/// ts: 3d: a mock app's pages walk by TanStack's flat rule, and Trash finds the single owner of /settings
#[test]
fn mock_app_walks_by_tanstack_flat_rule() {
    let root = Workspace::new(&[
        ("design-app/src/routes/index.tsx", b""),
        ("design-app/src/routes/settings.tsx", b""),
        ("design-app/src/routes/settings-v2.tsx", b""),
        ("design-app/src/routes/billing.index.tsx", b""),
        ("design-app/src/App.tsx", b""),
    ]);
    assert!(route_files(&RealRouteFs, root.path(), "design-app", FrameworkId::Vite).unwrap().config_router);
    let walk = route_files(
        &RealRouteFs,
        root.path(),
        "design-app",
        RouteApp { framework: Some(FrameworkId::Vite), mock: true },
    )
    .unwrap();
    assert!(!walk.config_router);
    let mut expected = BTreeMap::new();
    expected.insert(
        "/".to_owned(),
        vec![OwnerFile { app_rel_path: "src/routes/index.tsx".to_owned(), convention: RouteConvention::Tanstack }],
    );
    expected.insert(
        "/billing".to_owned(),
        vec![OwnerFile {
            app_rel_path: "src/routes/billing.index.tsx".to_owned(),
            convention: RouteConvention::Tanstack,
        }],
    );
    expected.insert(
        "/settings".to_owned(),
        vec![OwnerFile { app_rel_path: "src/routes/settings.tsx".to_owned(), convention: RouteConvention::Tanstack }],
    );
    expected.insert(
        "/settings-v2".to_owned(),
        vec![OwnerFile {
            app_rel_path: "src/routes/settings-v2.tsx".to_owned(),
            convention: RouteConvention::Tanstack,
        }],
    );
    assert_eq!(plain(&walk.files), expected);
    assert_eq!(
        owner_of("/settings", &walk.view()),
        OwnerLookup::Owner(OwnerFile {
            app_rel_path: "src/routes/settings.tsx".to_owned(),
            convention: RouteConvention::Tanstack
        })
    );
}

/// ts: before is the file's bytes from the descriptor, and write puts new bytes in place: same inode, same mode, the new length
#[test]
fn rewrite_before_and_in_place_preserves_inode_and_mode() {
    let root = Workspace::new(&[("src/routes/pricing.tsx", b"export default function Pricing() { return 1 }\n")]);
    let file = root.path().join("src/routes/pricing.tsx");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let inode = fs::symlink_metadata(&file).unwrap().ino();
    let mut handle = opened(root.path(), "src/routes/pricing.tsx", RewriteConfinedOptions::default());
    assert_eq!(handle.before, b"export default function Pricing() { return 1 }\n");
    assert_eq!(handle.mode, 0o640);
    assert_eq!(handle.write(b"v2's code\n").unwrap(), RewriteWrite::Ok);
    handle.close();

    let after = fs::symlink_metadata(&file).unwrap();
    assert_eq!(after.ino(), inode);
    assert_eq!(after.mode() & 0o777, 0o640);
    assert_eq!(after.len(), b"v2's code\n".len() as u64);
}

/// ts: a shorter write leaves no old tail, and a longer one no truncation
#[test]
fn rewrite_shorter_leaves_no_tail_longer_no_truncation() {
    let long = "a".repeat(5000);
    let root = Workspace::new(&[("a.tsx", long.as_bytes()), ("b.tsx", b"short")]);
    let mut shorter = opened(root.path(), "a.tsx", RewriteConfinedOptions::default());
    assert_eq!(shorter.write(b"bb").unwrap(), RewriteWrite::Ok);
    shorter.close();
    assert_eq!(fs::read_to_string(root.path().join("a.tsx")).unwrap(), "bb");

    let mut longer = opened(root.path(), "b.tsx", RewriteConfinedOptions::default());
    assert_eq!(longer.write(long.as_bytes()).unwrap(), RewriteWrite::Ok);
    longer.close();
    assert_eq!(fs::read_to_string(root.path().join("b.tsx")).unwrap(), long);
}

/// ts: a link at the file, or at a folder above it, is link and nothing is written
#[test]
fn rewrite_refuses_link_at_file_or_folder() {
    let outside = Workspace::new(&[("secret.tsx", b"outside"), ("routes/pricing.tsx", b"outside page")]);
    let root = Workspace::new(&[("src/routes/home.tsx", b"home")]);
    symlink(outside.path().join("secret.tsx"), root.path().join("src/routes/pricing.tsx")).unwrap();
    symlink(outside.path().join("routes"), root.path().join("src/linked")).unwrap();

    assert_eq!(
        rewrite_confined_file(root.path(), "src/routes/pricing.tsx", CAP, RewriteConfinedOptions::default()).err(),
        Some(RewriteOpenRefusal::Link)
    );
    assert_eq!(
        rewrite_confined_file(root.path(), "src/linked/pricing.tsx", CAP, RewriteConfinedOptions::default()).err(),
        Some(RewriteOpenRefusal::Link)
    );
    assert_eq!(fs::read_to_string(outside.path().join("secret.tsx")).unwrap(), "outside");
    assert_eq!(fs::read_to_string(outside.path().join("routes/pricing.tsx")).unwrap(), "outside page");
}

struct SwapOnRealpathFs {
    root: PathBuf,
    outside: PathBuf,
    swapped: AtomicBool,
}

impl PageFileFs for SwapOnRealpathFs {
    fn realpath(&self, target: &Path) -> Result<PathBuf, PageFsError> {
        let real = fs::canonicalize(target).map_err(|e| PageFsError::from_io(&e))?;
        if target == self.root.join("app/routes") && !self.swapped.swap(true, Ordering::AcqRel) {
            fs::rename(self.root.join("app"), self.root.join("app-aside")).unwrap();
            symlink(&self.outside, self.root.join("app")).unwrap();
        }
        Ok(real)
    }
}

/// ts: a folder above swapped for a link after the confinement check is link at the open, and the outside file keeps its bytes
#[test]
fn rewrite_folder_swapped_after_confinement_check_is_link() {
    let outside = Workspace::new(&[("routes/pricing.tsx", b"outside page")]);
    let root = Workspace::new(&[("app/routes/pricing.tsx", b"inside page")]);
    let racing = SwapOnRealpathFs {
        root: root.path().to_path_buf(),
        outside: outside.path().to_path_buf(),
        swapped: AtomicBool::new(false),
    };
    let result = rewrite_confined_file(
        root.path(),
        "app/routes/pricing.tsx",
        CAP,
        RewriteConfinedOptions { fs: Some(&racing), ..Default::default() },
    );
    assert!(racing.swapped.load(Ordering::Acquire));
    assert_eq!(result.err(), Some(RewriteOpenRefusal::Link));
    assert_eq!(fs::read_to_string(outside.path().join("routes/pricing.tsx")).unwrap(), "outside page");
    assert_eq!(fs::read_to_string(root.path().join("app-aside/routes/pricing.tsx")).unwrap(), "inside page");
}

/// ts: a hard-linked file (nlink 2) is not-regular and neither path changes
#[test]
fn rewrite_hard_linked_file_is_not_regular() {
    let outside = Workspace::new(&[]);
    let root = Workspace::new(&[("src/routes/pricing.tsx", b"shared")]);
    fs::hard_link(root.path().join("src/routes/pricing.tsx"), outside.path().join("elsewhere.tsx")).unwrap();
    assert_eq!(
        rewrite_confined_file(root.path(), "src/routes/pricing.tsx", CAP, RewriteConfinedOptions::default()).err(),
        Some(RewriteOpenRefusal::NotRegular)
    );
    assert_eq!(fs::read_to_string(root.path().join("src/routes/pricing.tsx")).unwrap(), "shared");
    assert_eq!(fs::read_to_string(outside.path().join("elsewhere.tsx")).unwrap(), "shared");
}

/// ts: a folder, a FIFO and a missing file are not-regular, not-regular and missing
#[test]
fn rewrite_folder_fifo_missing_refusals() {
    let root = Workspace::new(&[("src/routes/page/inner.tsx", b"")]);
    assert_eq!(
        rewrite_confined_file(root.path(), "src/routes/page", CAP, RewriteConfinedOptions::default()).err(),
        Some(RewriteOpenRefusal::NotRegular)
    );
    let pipe = root.path().join("src/routes/pipe.tsx");
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    assert_eq!(
        rewrite_confined_file(root.path(), "src/routes/pipe.tsx", CAP, RewriteConfinedOptions::default()).err(),
        Some(RewriteOpenRefusal::NotRegular)
    );
    assert_eq!(
        rewrite_confined_file(root.path(), "src/routes/absent.tsx", CAP, RewriteConfinedOptions::default()).err(),
        Some(RewriteOpenRefusal::Missing)
    );
}

/// ts: a file over the cap is too-large
#[test]
fn rewrite_file_over_cap_is_too_large() {
    let big = vec![0x61u8; 64];
    let root = Workspace::new(&[("big.tsx", &big)]);
    assert_eq!(
        rewrite_confined_file(root.path(), "big.tsx", 63, RewriteConfinedOptions::default()).err(),
        Some(RewriteOpenRefusal::TooLarge)
    );
    let mut fits = rewrite_confined_file(root.path(), "big.tsx", 64, RewriteConfinedOptions::default()).unwrap();
    fits.close();
}

/// ts: on Linux, the held folder renamed away and replaced by another folder between open and write fails, and the new folder's file is untouched
#[test]
fn rewrite_linux_held_folder_renamed_and_replaced() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let root = Workspace::new(&[("src/routes/pricing.tsx", b"held")]);
    let root_path = root.path().to_path_buf();
    let mut handle = opened(
        root.path(),
        "src/routes/pricing.tsx",
        RewriteConfinedOptions {
            race: Some(RewriteRace {
                after_open: None,
                before_write: Some(Box::new(move || {
                    fs::rename(root_path.join("src/routes"), root_path.join("src/routes-aside")).unwrap();
                    fs::create_dir(root_path.join("src/routes")).unwrap();
                    fs::write(root_path.join("src/routes/pricing.tsx"), "theirs").unwrap();
                })),
            }),
            ..Default::default()
        },
    );
    let written = handle.write(b"adopted").unwrap();
    handle.close();
    assert!(matches!(written, RewriteWrite::Err { touched: false, .. }));
    assert_eq!(fs::read_to_string(root.path().join("src/routes/pricing.tsx")).unwrap(), "theirs");
    assert_eq!(fs::read_to_string(root.path().join("src/routes-aside/pricing.tsx")).unwrap(), "held");
}

/// ts: a file renamed away between open and write answers touched: false, and neither the moved file nor a new one at its path changes
#[test]
fn rewrite_file_renamed_between_open_and_write() {
    let root = Workspace::new(&[("src/routes/pricing.tsx", b"held")]);
    let root_path = root.path().to_path_buf();
    let mut handle = opened(
        root.path(),
        "src/routes/pricing.tsx",
        RewriteConfinedOptions {
            race: Some(RewriteRace {
                after_open: None,
                before_write: Some(Box::new(move || {
                    fs::rename(root_path.join("src/routes/pricing.tsx"), root_path.join("src/routes/pricing.old.tsx"))
                        .unwrap();
                    fs::write(root_path.join("src/routes/pricing.tsx"), "theirs").unwrap();
                })),
            }),
            ..Default::default()
        },
    );
    let written = handle.write(b"adopted").unwrap();
    handle.close();
    assert!(matches!(written, RewriteWrite::Err { touched: false, .. }));
    assert_eq!(fs::read_to_string(root.path().join("src/routes/pricing.tsx")).unwrap(), "theirs");
    assert_eq!(fs::read_to_string(root.path().join("src/routes/pricing.old.tsx")).unwrap(), "held");
}

/// ts: a folder renamed away and linked back between open and write answers touched: false, and the file isn't changed
#[test]
fn rewrite_folder_renamed_and_linked_back() {
    let root = Workspace::new(&[("src/routes/pricing.tsx", b"held")]);
    let root_path = root.path().to_path_buf();
    let mut handle = opened(
        root.path(),
        "src/routes/pricing.tsx",
        RewriteConfinedOptions {
            race: Some(RewriteRace {
                after_open: None,
                before_write: Some(Box::new(move || {
                    fs::rename(root_path.join("src/routes"), root_path.join("src/routes-aside")).unwrap();
                    symlink("routes-aside", root_path.join("src/routes")).unwrap();
                })),
            }),
            ..Default::default()
        },
    );
    let written = handle.write(b"adopted").unwrap();
    handle.close();
    assert!(matches!(written, RewriteWrite::Err { touched: false, .. }));
    assert_eq!(fs::read_to_string(root.path().join("src/routes-aside/pricing.tsx")).unwrap(), "held");
}

/// rust-only: a case main had until v0.75.0, "on macOS, a folder that can't be searched between open and write answers io, not link, with touched: false"
#[test]
fn rewrite_macos_unsearchable_folder_answers_io() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let root = Workspace::new(&[("src/routes/pricing.tsx", b"held")]);
    if fs::metadata(root.path()).unwrap().uid() == 0 {
        return;
    }
    let routes = root.path().join("src/routes");
    let routes_clone = routes.clone();
    let mut handle = opened(
        root.path(),
        "src/routes/pricing.tsx",
        RewriteConfinedOptions {
            race: Some(RewriteRace {
                after_open: None,
                before_write: Some(Box::new(move || {
                    fs::set_permissions(&routes_clone, fs::Permissions::from_mode(0o600)).unwrap();
                })),
            }),
            ..Default::default()
        },
    );
    let res = handle.write(b"adopted").unwrap();
    handle.close();
    fs::set_permissions(&routes, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(res, RewriteWrite::Err { reason: RewriteWriteFailure::Io, touched: false });
    assert_eq!(fs::read_to_string(routes.join("pricing.tsx")).unwrap(), "held");
}

/// ts: a platform other than darwin and linux is unavailable
#[test]
fn rewrite_unsupported_platform_is_unavailable() {
    let root = Workspace::new(&[("a.tsx", b"a")]);
    for platform in ["win32", "freebsd"] {
        assert_eq!(
            rewrite_confined_file(
                root.path(),
                "a.tsx",
                CAP,
                RewriteConfinedOptions { platform: Some(platform), ..Default::default() },
            )
            .err(),
            Some(RewriteOpenRefusal::Unavailable)
        );
    }
    assert_eq!(fs::read_to_string(root.path().join("a.tsx")).unwrap(), "a");
}

/// ts: close after write leaves the bytes; close without write leaves the file as it was
#[test]
fn rewrite_close_after_or_without_write() {
    let root = Workspace::new(&[("a.tsx", b"first"), ("b.tsx", b"untouched")]);
    let mut a = opened(root.path(), "a.tsx", RewriteConfinedOptions::default());
    assert_eq!(a.write(b"second").unwrap(), RewriteWrite::Ok);
    a.close();
    let mut b = opened(root.path(), "b.tsx", RewriteConfinedOptions::default());
    b.close();
    assert_eq!(fs::read_to_string(root.path().join("a.tsx")).unwrap(), "second");
    assert_eq!(fs::read_to_string(root.path().join("b.tsx")).unwrap(), "untouched");
}

/// ts: a hard link made between open and write answers touched: false and the file is unchanged
#[test]
fn rewrite_hard_link_made_between_open_and_write() {
    let outside = Workspace::new(&[]);
    let root = Workspace::new(&[("a.tsx", b"original")]);
    let src = root.path().join("a.tsx");
    let dst = outside.path().join("a-link.tsx");
    let mut handle = opened(
        root.path(),
        "a.tsx",
        RewriteConfinedOptions {
            race: Some(RewriteRace {
                after_open: None,
                before_write: Some(Box::new(move || {
                    fs::hard_link(&src, &dst).unwrap();
                })),
            }),
            ..Default::default()
        },
    );
    let res = handle.write(b"adopted").unwrap();
    handle.close();
    assert_eq!(res, RewriteWrite::Err { reason: RewriteWriteFailure::NotRegular, touched: false });
    assert_eq!(fs::read_to_string(root.path().join("a.tsx")).unwrap(), "original");
    assert_eq!(fs::read_to_string(outside.path().join("a-link.tsx")).unwrap(), "original");
}

/// ts: a short write is completed by the positional loop: handleWrite making every call write half still ends with the full new bytes
#[test]
fn rewrite_short_write_completed_by_positional_loop() {
    let root = Workspace::new(&[("a.tsx", "x".repeat(300).as_bytes())]);
    let calls: Arc<Mutex<Vec<(usize, usize, u64)>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut handle = opened(
        root.path(),
        "a.tsx",
        RewriteConfinedOptions {
            handle_write: Some(Box::new(move |file, buf, offset, len, pos| {
                calls_ref.lock().unwrap().push((offset, len, pos));
                let half = (len / 2).max(1);
                file.write_at(&buf[offset..offset + half], pos)
            })),
            ..Default::default()
        },
    );
    let next = "0123456789".repeat(10);
    assert_eq!(handle.write(next.as_bytes()).unwrap(), RewriteWrite::Ok);
    handle.close();
    let recorded = calls.lock().unwrap();
    assert!(recorded.len() > 1);
    assert!(recorded.iter().all(|(offset, _, pos)| *offset as u64 == *pos));
    assert_eq!(fs::read(root.path().join("a.tsx")).unwrap(), next.as_bytes());
}

/// ts: a write that throws after its first call answers touched: true; a second write of before through the same handle restores the old bytes
#[test]
fn rewrite_error_after_first_call_touched_true_and_restore_works() {
    let old = "old bytes, longer than the new ones";
    let root = Workspace::new(&[("a.tsx", old.as_bytes())]);
    let mut calls = 0usize;
    let mut handle = opened(
        root.path(),
        "a.tsx",
        RewriteConfinedOptions {
            handle_write: Some(Box::new(move |file, buf, offset, len, pos| {
                calls += 1;
                if calls == 2 {
                    return Err(std::io::Error::other("disk full"));
                }
                let take = if calls == 1 { len.min(3) } else { len };
                file.write_at(&buf[offset..offset + take], pos)
            })),
            ..Default::default()
        },
    );
    assert_eq!(
        handle.write(b"new code").unwrap(),
        RewriteWrite::Err { reason: RewriteWriteFailure::Io, touched: true }
    );
    assert_ne!(fs::read_to_string(root.path().join("a.tsx")).unwrap(), old);
    let before = handle.before.clone();
    assert_eq!(handle.write(&before).unwrap(), RewriteWrite::Ok);
    handle.close();
    assert_eq!(fs::read_to_string(root.path().join("a.tsx")).unwrap(), old);
}

/// ts: a third write, or a write after close, throws; close twice is fine
#[test]
fn rewrite_third_write_or_write_after_close_fails() {
    let root = Workspace::new(&[("a.tsx", b"a"), ("b.tsx", b"b")]);
    let mut a = opened(root.path(), "a.tsx", RewriteConfinedOptions::default());
    assert_eq!(a.write(b"1").unwrap(), RewriteWrite::Ok);
    assert_eq!(a.write(b"2").unwrap(), RewriteWrite::Ok);
    assert!(a.write(b"3").is_err());
    a.close();
    a.close();
    assert_eq!(fs::read_to_string(root.path().join("a.tsx")).unwrap(), "2");

    let mut b = opened(root.path(), "b.tsx", RewriteConfinedOptions::default());
    b.close();
    assert!(b.write(b"late").is_err());
    assert_eq!(fs::read_to_string(root.path().join("b.tsx")).unwrap(), "b");
}

/// ts: readRegularFileBytes: with singleLink, a hard-linked file is not-regular; without it, it reads as today
#[test]
fn read_regular_file_bytes_single_link_option() {
    let root = Workspace::new(&[("a.tsx", b"shared"), ("b.tsx", b"alone")]);
    fs::hard_link(root.path().join("a.tsx"), root.path().join("a-too.tsx")).unwrap();
    assert_eq!(
        read_regular_file_bytes(&root.path().join("a.tsx"), CAP, true),
        ReadBytesResult::Err(ReadBytesFailure::NotRegular)
    );
    match read_regular_file_bytes(&root.path().join("a.tsx"), CAP, false) {
        ReadBytesResult::Ok { bytes, .. } => assert_eq!(bytes, b"shared"),
        other => panic!("expected Ok, got {other:?}"),
    }
    match read_regular_file_bytes(&root.path().join("b.tsx"), CAP, true) {
        ReadBytesResult::Ok { bytes, .. } => assert_eq!(bytes, b"alone"),
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: checkAbsent: a missing file is absent; a missing last folder is absent and isn't made
#[test]
fn check_absent_missing_file_or_last_folder() {
    let root = Workspace::new(&[("src/routes/home.tsx", b""), ("app/page.tsx", b"")]);
    assert_eq!(check_absent(root.path(), "src/routes/pricing-v2.tsx", &RealPageFileFs), AbsentCheck::Absent);
    assert_eq!(check_absent(root.path(), "app/pricing-v2/page.tsx", &RealPageFileFs), AbsentCheck::Absent);
    assert!(!exists(&root.path().join("app/pricing-v2")));
}

/// ts: checkAbsent: a missing folder above it is io
#[test]
fn check_absent_missing_ancestor_is_io() {
    let root = Workspace::new(&[("app/page.tsx", b"")]);
    assert_eq!(check_absent(root.path(), "app/missing/pricing-v2/page.tsx", &RealPageFileFs), AbsentCheck::Io);
    assert!(!exists(&root.path().join("app/missing")));
}

/// ts: checkAbsent: a file at the path is exists, and so is a non-folder where the last folder should be
#[test]
fn check_absent_file_or_non_folder_is_exists() {
    let root = Workspace::new(&[("src/routes/pricing-v2.tsx", b"back"), ("app/pricing-v2", b"a file")]);
    assert_eq!(check_absent(root.path(), "src/routes/pricing-v2.tsx", &RealPageFileFs), AbsentCheck::Exists);
    assert_eq!(check_absent(root.path(), "app/pricing-v2/page.tsx", &RealPageFileFs), AbsentCheck::Exists);
    fs::create_dir(root.path().join("src/routes/folder-v2.tsx")).unwrap();
    assert_eq!(check_absent(root.path(), "src/routes/folder-v2.tsx", &RealPageFileFs), AbsentCheck::Exists);
}

/// ts: checkAbsent: a link at the last folder, at the file, or above is io
#[test]
fn check_absent_links_and_invalid_paths_are_io() {
    let outside = Workspace::new(&[("page.tsx", b"outside")]);
    let root = Workspace::new(&[("app/page.tsx", b""), ("src/routes/home.tsx", b"")]);
    symlink(outside.path(), root.path().join("app/pricing-v2")).unwrap();
    assert_eq!(check_absent(root.path(), "app/pricing-v2/page.tsx", &RealPageFileFs), AbsentCheck::Io);
    assert_eq!(check_absent(root.path(), "app/pricing-v2/other.tsx", &RealPageFileFs), AbsentCheck::Io);

    symlink(outside.path().join("page.tsx"), root.path().join("src/routes/pricing-v2.tsx")).unwrap();
    assert_eq!(check_absent(root.path(), "src/routes/pricing-v2.tsx", &RealPageFileFs), AbsentCheck::Io);

    symlink(root.path().join("src"), root.path().join("alias")).unwrap();
    assert_eq!(check_absent(root.path(), "alias/routes/pricing-v3.tsx", &RealPageFileFs), AbsentCheck::Io);

    for bad in ["../x.tsx", "/etc/x.tsx", "app//x.tsx", ""] {
        assert_eq!(check_absent(root.path(), bad, &RealPageFileFs), AbsentCheck::Io, "{bad:?}");
    }
}

/// rust-only: a case main had until v0.75.0, "checkAbsent: on a case-insensitive volume, Pricing-v2/ for pricing-v2/page.tsx is exists, and so is Pricing-v3.tsx for pricing-v3.tsx"
#[test]
fn check_absent_case_insensitive_volume() {
    let root = Workspace::new(&[("app/Pricing-v2/other.tsx", b"theirs"), ("src/routes/Pricing-v3.tsx", b"theirs")]);
    if !case_insensitive(root.path()) {
        return;
    }
    assert_eq!(check_absent(root.path(), "app/pricing-v2/page.tsx", &RealPageFileFs), AbsentCheck::Exists);
    assert_eq!(check_absent(root.path(), "src/routes/pricing-v3.tsx", &RealPageFileFs), AbsentCheck::Exists);
}
