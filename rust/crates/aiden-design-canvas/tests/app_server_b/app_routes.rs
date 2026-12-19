//! port-of: main/services/design-canvas/app-server/app-routes.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_design_canvas::app_server_b::app_routes::{
    HandleRead, RealRouteFs, RouteDirEntry, RouteError, RouteFs, RouteFsError, RouteLstatInfo, discover_routes,
    read_route_file, route_for_written_file,
};
use aiden_design_canvas::app_server_b::routes_core::RouteApp;
use aiden_design_core::design_app::FrameworkId;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn workspace(files: &[(&str, &str)]) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    for &(rel, text) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, text).unwrap();
    }
    (dir, root)
}

struct SpyFs {
    paths: Mutex<Vec<PathBuf>>,
}

impl SpyFs {
    fn new() -> Self {
        Self { paths: Mutex::new(Vec::new()) }
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.paths.lock().unwrap().clone()
    }
}

impl RouteFs for SpyFs {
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

fn list_opened_dir(dir: &Path) -> Option<HandleRead<Vec<RouteDirEntry>>> {
    if let Some(res) = RealRouteFs.list_opened(dir) {
        return res;
    }
    let info = RealRouteFs.lstat(dir).ok()?;
    if info.is_symlink || !info.is_dir {
        return None;
    }
    let entries = RealRouteFs.readdir(dir).ok()?;
    Some(HandleRead { value: entries, dev: info.dev, ino: info.ino })
}

fn assert_all_under(paths: &[PathBuf], root: &Path) {
    for recorded in paths {
        assert!(recorded == root || recorded.starts_with(root), "read outside the app root: {}", recorded.display());
    }
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// ts: a Next app lists both app/ and src/pages/ routes
#[test]
fn a_next_app_lists_both_app_and_src_pages_routes() {
    let (_d, root) = workspace(&[
        ("app/page.tsx", ""),
        ("app/pricing/page.tsx", ""),
        ("app/pricing/PriceCard.tsx", ""),
        ("app/layout.tsx", ""),
        ("src/pages/about.tsx", ""),
        ("src/pages/_app.tsx", ""),
    ]);
    let found = discover_routes(&root, ".", FrameworkId::Next.into(), None, None).unwrap().unwrap();
    assert_eq!(sorted(found.patterns), vec!["/", "/about", "/pricing"]);
    assert!(!found.truncated);
}

/// ts: TanStack: routeTree.gen.ts wins over a stray route file; without it the folder is walked
#[test]
fn tanstack_route_tree_wins_over_stray_file_without_it_folder_is_walked() {
    let tree =
        "export interface FileRoutesByFullPath {\n  '/': typeof IndexRoute\n  '/pricing': typeof PricingRoute\n}\n";
    let (_d1, root) =
        workspace(&[("src/routeTree.gen.ts", tree), ("src/routes/old.tsx", ""), ("src/routes/index.tsx", "")]);
    assert_eq!(
        discover_routes(&root, ".", FrameworkId::TanstackRouter.into(), None, None).unwrap().unwrap().patterns,
        vec!["/", "/pricing"]
    );
    let (_d2, walked) = workspace(&[
        ("src/routes/__root.tsx", ""),
        ("src/routes/index.tsx", ""),
        ("src/routes/posts.tsx", ""),
        ("src/routes/posts.index.tsx", ""),
        ("src/routes/posts.$postId.tsx", ""),
        ("src/routes/-components/x.tsx", ""),
    ]);
    assert_eq!(
        sorted(discover_routes(&walked, ".", FrameworkId::TanstackStart.into(), None, None).unwrap().unwrap().patterns),
        vec!["/", "/posts", "/posts/[postId]"]
    );
}

/// ts: React Router: a literal routes.ts wins, flatRoutes() walks, other code is null
#[test]
fn react_router_literal_routes_ts_wins_flat_routes_walks_other_is_null() {
    let (_d1, literal) = workspace(&[
        (
            "app/routes.ts",
            "export default [index(\"routes/home.tsx\"), route(\"about\", \"routes/about.tsx\")] satisfies RouteConfig;",
        ),
        ("app/routes/ignored.tsx", ""),
    ]);
    assert_eq!(
        discover_routes(&literal, ".", FrameworkId::ReactRouter.into(), None, None).unwrap().unwrap().patterns,
        vec!["/", "/about"]
    );
    let (_d2, flat) = workspace(&[
        ("app/routes.ts", "export default flatRoutes() satisfies RouteConfig;"),
        ("app/routes/_index.tsx", ""),
        ("app/routes/concerts.$city.tsx", ""),
    ]);
    assert_eq!(
        sorted(discover_routes(&flat, ".", FrameworkId::ReactRouter.into(), None, None).unwrap().unwrap().patterns),
        vec!["/", "/concerts/[city]"]
    );
    let (_d3, code) = workspace(&[
        ("app/routes.ts", "export default pages.map((page) => route(page, page));"),
        ("app/routes/_index.tsx", ""),
    ]);
    assert!(discover_routes(&code, ".", FrameworkId::ReactRouter.into(), None, None).unwrap().is_none());
    let (_d4, remix) = workspace(&[("app/routes/_index.tsx", ""), ("app/routes/about.tsx", "")]);
    assert_eq!(
        sorted(discover_routes(&remix, ".", FrameworkId::Remix.into(), None, None).unwrap().unwrap().patterns),
        vec!["/", "/about"]
    );
}

/// ts: an app root reads only its own folder
#[test]
fn an_app_root_reads_only_its_own_folder() {
    let (_d, root) =
        workspace(&[("apps/web/app/page.tsx", ""), ("apps/web/app/a/page.tsx", ""), ("app/outside/page.tsx", "")]);
    let spy = SpyFs::new();
    let found = discover_routes(&root, "apps/web", FrameworkId::Next.into(), None, Some(&spy)).unwrap().unwrap();
    assert_eq!(sorted(found.patterns), vec!["/", "/a"]);
    let paths = spy.paths();
    assert!(!paths.is_empty());
    assert_all_under(&paths, &root.join("apps/web"));
}

/// ts: no convention, or an app root that isn't a plain folder, is null
#[test]
fn no_convention_or_non_plain_folder_app_root_is_null() {
    let (_d, root) = workspace(&[("src/main.tsx", ""), ("file.txt", "")]);
    assert!(discover_routes(&root, ".", FrameworkId::Vite.into(), None, None).unwrap().is_none());
    assert!(discover_routes(&root, ".", RouteApp::default(), None, None).unwrap().is_none());
    assert!(discover_routes(&root, "missing", FrameworkId::Next.into(), None, None).unwrap().is_none());
    assert!(discover_routes(&root, "file.txt", FrameworkId::Next.into(), None, None).unwrap().is_none());
    assert!(discover_routes(&root, "../x", FrameworkId::Next.into(), None, None).unwrap().is_none());
}

/// ts: confinement: a linked app root or parent is never followed
#[test]
fn confinement_linked_app_root_or_parent_is_never_followed() {
    let (_do, outside) = workspace(&[("app/secret/page.tsx", "")]);
    let (_dr, root) = workspace(&[("real/app/page.tsx", ""), ("apps/.keep", "")]);
    symlink(&outside, root.join("apps/out")).unwrap();
    symlink(root.join("real"), root.join("apps/in")).unwrap();
    symlink(root.join("real"), root.join("linked")).unwrap();
    for app_root in ["apps/out", "apps/in", "linked"] {
        let spy = SpyFs::new();
        assert!(discover_routes(&root, app_root, FrameworkId::Next.into(), None, Some(&spy)).unwrap().is_none());
        assert!(spy.paths().is_empty(), "{app_root} read nothing");
    }
    let (_dp, parent) = workspace(&[("elsewhere/web/app/page.tsx", "")]);
    symlink(parent.join("elsewhere"), parent.join("apps")).unwrap();
    assert!(discover_routes(&parent, "apps/web", FrameworkId::Next.into(), None, None).unwrap().is_none());
}

/// ts: confinement: a linked convention folder gives no routes, the others still read
#[test]
fn confinement_linked_convention_folder_gives_no_routes_others_still_read() {
    let (_do, outside) = workspace(&[("secret.tsx", ""), ("index.tsx", "")]);
    let (_dr, root) = workspace(&[("src/routes/index.tsx", ""), ("inside/about.tsx", "")]);
    symlink(&outside, root.join("src/routes/out")).unwrap();
    let spy = SpyFs::new();
    assert_eq!(
        discover_routes(&root, ".", FrameworkId::TanstackRouter.into(), None, Some(&spy)).unwrap().unwrap().patterns,
        vec!["/"]
    );
    assert_all_under(&spy.paths(), &root);

    let (_dl, linked_routes) = workspace(&[("inside/about.tsx", ""), ("src/.keep", "")]);
    symlink(linked_routes.join("inside"), linked_routes.join("src/routes")).unwrap();
    let empty = discover_routes(&linked_routes, ".", FrameworkId::TanstackRouter.into(), None, None).unwrap().unwrap();
    assert!(empty.patterns.is_empty());
    assert!(!empty.truncated);

    let (_dn, next) = workspace(&[("app/page.tsx", ""), ("app/x/page.tsx", "")]);
    assert_eq!(
        sorted(discover_routes(&next, ".", FrameworkId::Next.into(), None, None).unwrap().unwrap().patterns),
        vec!["/", "/x"]
    );
    let (_dpf, pages_file) = workspace(&[("app/page.tsx", ""), ("pages", "not a folder")]);
    assert_eq!(
        discover_routes(&pages_file, ".", FrameworkId::Next.into(), None, None).unwrap().unwrap().patterns,
        vec!["/"]
    );
    let (_dla, linked_app) = workspace(&[("real/page.tsx", ""), ("pages/about.tsx", "")]);
    symlink(linked_app.join("real"), linked_app.join("app")).unwrap();
    assert_eq!(
        discover_routes(&linked_app, ".", FrameworkId::Next.into(), None, None).unwrap().unwrap().patterns,
        vec!["/about"]
    );
}

/// ts: confinement: linked parsed files and linked route files are never read
#[test]
fn confinement_linked_parsed_files_and_linked_route_files_are_never_read() {
    let tree = "export interface FileRoutesByFullPath {\n  '/from-link': typeof X\n}\n";
    let (_dr, root) =
        workspace(&[("real-tree.ts", tree), ("src/routes/index.tsx", ""), ("src/routes/pricing.tsx", "")]);
    symlink(root.join("real-tree.ts"), root.join("src/routeTree.gen.ts")).unwrap();
    symlink(root.join("src/routes/pricing.tsx"), root.join("src/routes/about.tsx")).unwrap();
    assert_eq!(
        sorted(discover_routes(&root, ".", FrameworkId::TanstackRouter.into(), None, None).unwrap().unwrap().patterns),
        vec!["/", "/pricing"]
    );

    let (_drr, rr) =
        workspace(&[("real-routes.ts", "export default [index(\"a.tsx\")];"), ("app/routes/_index.tsx", "")]);
    symlink(rr.join("real-routes.ts"), rr.join("app/routes.ts")).unwrap();
    assert!(discover_routes(&rr, ".", FrameworkId::ReactRouter.into(), None, None).unwrap().is_none());
}

/// ts: confinement: a folder swapped for a link after it was checked or queued is never listed
#[test]
fn confinement_folder_swapped_for_link_after_checked_or_queued_is_never_listed() {
    let (_do, outside) = workspace(&[("admin/page.tsx", ""), ("page.tsx", "")]);

    // 1. Subfolder queued from parent's listing becomes a link before its turn.
    let (_dq, queued) = workspace(&[("app/page.tsx", ""), ("app/blog/page.tsx", "")]);
    let blog = queued.join("app/blog");
    struct AfterParentFs {
        app_dir: PathBuf,
        blog: PathBuf,
        outside: PathBuf,
        listed: Mutex<Vec<PathBuf>>,
    }
    impl RouteFs for AfterParentFs {
        fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError> {
            self.listed.lock().unwrap().push(dir.to_path_buf());
            let entries = RealRouteFs.readdir(dir)?;
            if dir == self.app_dir {
                fs::remove_dir_all(&self.blog).unwrap();
                symlink(&self.outside, &self.blog).unwrap();
            }
            Ok(entries)
        }
        fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError> {
            RealRouteFs.lstat(target)
        }
        fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError> {
            RealRouteFs.realpath(target)
        }
        fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>> {
            read_route_file(file, cap)
        }
    }
    let fs1 = AfterParentFs {
        app_dir: queued.join("app"),
        blog: blog.clone(),
        outside: outside.clone(),
        listed: Mutex::new(Vec::new()),
    };
    assert_eq!(
        discover_routes(&queued, ".", FrameworkId::Next.into(), None, Some(&fs1)).unwrap().unwrap().patterns,
        vec!["/"]
    );
    assert!(!fs1.listed.lock().unwrap().contains(&blog));

    // 2. Convention folder becomes a link right after it was checked.
    let (_dc, checked) = workspace(&[("app/page.tsx", ""), ("app/x/page.tsx", "")]);
    let app = checked.join("app");
    struct AfterCheckFs {
        app: PathBuf,
        outside: PathBuf,
        swapped: AtomicBool,
    }
    impl RouteFs for AfterCheckFs {
        fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError> {
            RealRouteFs.readdir(dir)
        }
        fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError> {
            let info = RealRouteFs.lstat(target)?;
            if target == self.app && !self.swapped.swap(true, Ordering::SeqCst) {
                fs::remove_dir_all(&self.app).unwrap();
                symlink(&self.outside, &self.app).unwrap();
            }
            Ok(info)
        }
        fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError> {
            RealRouteFs.realpath(target)
        }
        fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>> {
            read_route_file(file, cap)
        }
    }
    let fs2 = AfterCheckFs { app, outside, swapped: AtomicBool::new(false) };
    let found = discover_routes(&checked, ".", FrameworkId::Next.into(), None, Some(&fs2)).unwrap();
    assert!(fs2.swapped.load(Ordering::SeqCst));
    assert!(found.map(|d| d.patterns).unwrap_or_default().is_empty());

    // 3. Parsed file's folder becomes a link while the file is read.
    let tree = "export interface FileRoutesByFullPath {\n  '/from-outside': typeof X\n}\n";
    let (_de, elsewhere) = workspace(&[("routeTree.gen.ts", tree)]);
    let (_dt, tanstack) = workspace(&[
        ("src/routeTree.gen.ts", "export interface FileRoutesByFullPath {\n  '/': typeof X\n}\n"),
        ("src/routes/index.tsx", ""),
    ]);
    struct DuringReadFs {
        src: PathBuf,
        elsewhere: PathBuf,
    }
    impl RouteFs for DuringReadFs {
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
            fs::remove_dir_all(&self.src).unwrap();
            symlink(&self.elsewhere, &self.src).unwrap();
            read_route_file(file, cap)
        }
    }
    let fs3 = DuringReadFs { src: tanstack.join("src"), elsewhere };
    let read = discover_routes(&tanstack, ".", FrameworkId::TanstackRouter.into(), None, Some(&fs3)).unwrap();
    assert!(!read.is_some_and(|d| d.patterns.contains(&"/from-outside".to_owned())));
}

/// ts: confinement: a parsed file's folder linked out only while the file is read, then put back, gives none of the outside text
#[test]
fn confinement_parsed_file_folder_linked_out_during_read_and_restored_rejects_outside_text() {
    let tree = "export interface FileRoutesByFullPath {\n  '/from-outside': typeof X\n}\n";
    let (_de, elsewhere) = workspace(&[("routeTree.gen.ts", tree)]);
    let (_da, app) = workspace(&[
        ("src/routeTree.gen.ts", "export interface FileRoutesByFullPath {\n  '/': typeof X\n}\n"),
        ("src/routes/index.tsx", ""),
    ]);
    struct RestoredAfterReadFs {
        src: PathBuf,
        aside: PathBuf,
        elsewhere: PathBuf,
        swaps: AtomicUsize,
    }
    impl RouteFs for RestoredAfterReadFs {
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
            fs::rename(&self.src, &self.aside).unwrap();
            symlink(&self.elsewhere, &self.src).unwrap();
            let res = read_route_file(file, cap);
            fs::remove_file(&self.src).unwrap();
            fs::rename(&self.aside, &self.src).unwrap();
            self.swaps.fetch_add(1, Ordering::SeqCst);
            res
        }
    }
    let fs_hook = RestoredAfterReadFs {
        src: app.join("src"),
        aside: app.join("src-aside"),
        elsewhere,
        swaps: AtomicUsize::new(0),
    };
    let read = discover_routes(&app, ".", FrameworkId::TanstackRouter.into(), None, Some(&fs_hook)).unwrap();
    assert_eq!(fs_hook.swaps.load(Ordering::SeqCst), 1);
    assert!(!read.is_some_and(|d| d.patterns.contains(&"/from-outside".to_owned())));
}

/// ts: confinement (Linux): a folder whose parent is linked out only while it is listed, then put back, lists none of the outside names
#[test]
fn confinement_linux_folder_parent_linked_out_during_list_and_restored_lists_no_outside_names() {
    let (_do, outside) = workspace(&[("blog/admin/page.tsx", "")]);
    let (_da, app) = workspace(&[("app/page.tsx", ""), ("app/blog/page.tsx", "")]);
    let blog = app.join("app/blog");
    let parent = app.join("app");
    let aside = app.join("app-aside");

    struct RestoredAfterListFs {
        blog: PathBuf,
        parent: PathBuf,
        aside: PathBuf,
        outside: PathBuf,
        swaps: AtomicUsize,
    }
    impl RouteFs for RestoredAfterListFs {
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
            read_route_file(file, cap)
        }
        fn list_opened(&self, dir: &Path) -> Option<Option<HandleRead<Vec<RouteDirEntry>>>> {
            if dir != self.blog {
                return Some(list_opened_dir(dir));
            }
            fs::rename(&self.parent, &self.aside).unwrap();
            symlink(&self.outside, &self.parent).unwrap();
            let res = list_opened_dir(dir);
            fs::remove_file(&self.parent).unwrap();
            fs::rename(&self.aside, &self.parent).unwrap();
            self.swaps.fetch_add(1, Ordering::SeqCst);
            Some(res)
        }
    }

    let fs_hook = RestoredAfterListFs { blog, parent, aside, outside, swaps: AtomicUsize::new(0) };
    let found = discover_routes(&app, ".", FrameworkId::Next.into(), None, Some(&fs_hook)).unwrap();
    assert_eq!(fs_hook.swaps.load(Ordering::SeqCst), 1);
    assert!(!found.is_some_and(|d| d.patterns.contains(&"/blog/admin".to_owned())));
}

/// ts: a directory link loop is skipped and the walk ends
#[test]
fn a_directory_link_loop_is_skipped_and_the_walk_ends() {
    let (_d, root) = workspace(&[("src/routes/index.tsx", ""), ("src/routes/a/b.tsx", "")]);
    symlink(root.join("src/routes"), root.join("src/routes/a/loop")).unwrap();
    assert_eq!(
        sorted(discover_routes(&root, ".", FrameworkId::TanstackRouter.into(), None, None).unwrap().unwrap().patterns),
        vec!["/", "/a/b"]
    );
}

/// ts: caps: a big tree is truncated quickly; node_modules and hidden folders are never listed
#[test]
fn caps_big_tree_is_truncated_quickly_and_node_modules_and_hidden_are_skipped() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    for index in 0..2100 {
        let p = root.join(format!("app/p{index}/page.tsx"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "").unwrap();
    }
    let nm = root.join("node_modules/x/app/page.tsx");
    fs::create_dir_all(nm.parent().unwrap()).unwrap();
    fs::write(nm, "").unwrap();

    let found = discover_routes(&root, ".", FrameworkId::Next.into(), None, None).unwrap().unwrap();
    assert!(found.truncated);
    assert!(found.patterns.len() <= 500);

    let (_dh, hidden) =
        workspace(&[("app/page.tsx", ""), ("app/.next/server/app/x/page.js", ""), ("app/node_modules/y/page.tsx", "")]);
    let spy = SpyFs::new();
    assert_eq!(
        discover_routes(&hidden, ".", FrameworkId::Next.into(), None, Some(&spy)).unwrap().unwrap().patterns,
        vec!["/"]
    );
    assert!(!spy.paths().iter().any(|p| {
        let s = p.to_string_lossy();
        s.contains(".next") || s.contains("node_modules")
    }));
}

/// ts: an aborted signal rejects with AbortError
#[test]
fn an_aborted_signal_rejects_with_abort_error() {
    let (_d, root) = workspace(&[("app/page.tsx", "")]);
    let signal = CancellationToken::new();
    signal.cancel();
    assert!(matches!(
        discover_routes(&root, ".", FrameworkId::Next.into(), Some(&signal), None),
        Err(RouteError::AbortError)
    ));
}

/// ts: routeForWrittenFile maps a written path under its root without reading disk
#[test]
fn route_for_written_file_maps_a_written_path_without_reading_disk() {
    assert_eq!(
        route_for_written_file("apps/web", FrameworkId::Next.into(), "apps/web/app/pricing/page.tsx").as_deref(),
        Some("/pricing")
    );
    assert_eq!(route_for_written_file("apps/web", FrameworkId::Next.into(), "apps/web/app/pricing/Card.tsx"), None);
    assert_eq!(route_for_written_file("apps/web", FrameworkId::Next.into(), "docs/app/page.tsx"), None);
    assert_eq!(route_for_written_file("apps/web", FrameworkId::Next.into(), "apps/webby/app/page.tsx"), None);
    assert_eq!(
        route_for_written_file(".", FrameworkId::TanstackRouter.into(), "src/routes/about.tsx").as_deref(),
        Some("/about")
    );
    assert_eq!(route_for_written_file(".", FrameworkId::Vite.into(), "src/routes/about.tsx"), None);
}

/// ts: a mock app's routes come from src/routes with the flat rule
#[test]
fn a_mock_apps_routes_come_from_src_routes_with_the_flat_rule() {
    let fixture = repo_root().join("tests/fixtures/design-mock-routes");
    let workspace_root = fixture.parent().unwrap();
    let app_root = fixture.file_name().unwrap().to_string_lossy().into_owned();
    let mock_app = RouteApp { framework: Some(FrameworkId::Vite), mock: true };
    let plain_vite = RouteApp { framework: Some(FrameworkId::Vite), mock: false };
    let found = discover_routes(workspace_root, &app_root, mock_app, None, None).unwrap().unwrap();
    assert_eq!(sorted(found.patterns), vec!["/", "/billing", "/settings", "/settings-v2"]);
    assert!(discover_routes(workspace_root, &app_root, plain_vite, None, None).unwrap().is_none());
    assert_eq!(
        route_for_written_file("design-app", mock_app, "design-app/src/routes/pricing.tsx").as_deref(),
        Some("/pricing")
    );
    assert_eq!(route_for_written_file("design-app", plain_vite, "design-app/src/routes/pricing.tsx"), None);
}
