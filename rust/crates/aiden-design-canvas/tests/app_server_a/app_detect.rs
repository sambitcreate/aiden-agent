//! port-of: main/services/design-canvas/app-server/app-detect.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use aiden_design_canvas::app_server_a::app_detect::{
    DetectWebAppOptions, ReadBoundedOptions, detect_web_app, read_bounded,
};
use aiden_design_canvas::app_server_a::server_core::{
    AppKind, AppReason, DesignTarget, DesktopShell, DetectedApp, ManagerCommand, PackageManagerInfo,
    PackageManagerSource, WebAppDetection, YarnFlavour, design_target, install_command,
};
use aiden_design_core::design_app::{FrameworkId, PackageManagerName};
use serde_json::{Value, json};
use tempfile::TempDir;

enum TreeEntry {
    Text(String),
    Json(Value),
    Symlink(String),
    Dir,
}

fn text(s: impl Into<String>) -> TreeEntry {
    TreeEntry::Text(s.into())
}

fn j(v: Value) -> TreeEntry {
    TreeEntry::Json(v)
}

fn link(target: impl AsRef<Path>) -> TreeEntry {
    TreeEntry::Symlink(target.as_ref().to_string_lossy().into_owned())
}

fn write_tree(base: &Path, entries: &[(&str, TreeEntry)]) {
    for (rel, entry) in entries {
        let target = base.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        match entry {
            TreeEntry::Text(s) => fs::write(&target, s).unwrap(),
            TreeEntry::Json(v) => fs::write(&target, serde_json::to_string(v).unwrap()).unwrap(),
            TreeEntry::Symlink(to) => symlink(to, &target).unwrap(),
            TreeEntry::Dir => fs::create_dir_all(&target).unwrap(),
        }
    }
}

fn detect(base: &Path, rel: &str) -> WebAppDetection {
    detect_web_app(
        &base.join(rel),
        &DetectWebAppOptions { stop_at: Some(base.to_path_buf()), home_dir: Some(base.to_path_buf()) },
    )
}

fn app<'a>(detection: &'a WebAppDetection, root: &str) -> &'a DetectedApp {
    detection.apps.iter().find(|c| c.root == root).unwrap_or_else(|| {
        let roots: Vec<&str> = detection.apps.iter().map(|c| c.root.as_str()).collect();
        panic!("no app at {root}; found {}", roots.join(", "));
    })
}

fn vite_react(name: &str) -> Value {
    json!({
        "name": name,
        "dependencies": { "react": "^19.0.0", "react-dom": "^19.0.0" },
        "devDependencies": { "vite": "^6.0.0" },
        "scripts": { "dev": "vite", "build": "vite build" },
    })
}

fn mock_package() -> Value {
    json!({
        "name": "design-app",
        "private": true,
        "type": "module",
        "aiden": { "designApp": 1 },
        "scripts": { "dev": "vite" },
        "dependencies": { "react": "19.2.7", "react-dom": "19.2.7" },
        "devDependencies": { "vite": "8.3.5", "@vitejs/plugin-react": "6.0.3" },
    })
}

fn electron_app() -> Value {
    json!({
        "name": "desk",
        "dependencies": { "react": "^19.0.0", "electron": "^43.0.0" },
        "scripts": { "start": "electron ." },
    })
}

fn pm_none() -> PackageManagerInfo {
    PackageManagerInfo {
        name: Some(PackageManagerName::Npm),
        source: PackageManagerSource::None,
        lockfile: None,
        lockfile_levels_up: 0,
        field: None,
        yarn: None,
        conflict: None,
        unsupported: None,
    }
}

// ---- basic shapes ----

/// ts: a single Vite React app at the root is the one web app and counts as installed
#[test]
fn single_vite_react_app_at_root() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(vite_react("web"))),
            ("ws/package-lock.json", text("{}")),
            ("ws/node_modules", TreeEntry::Dir),
        ],
    );
    let detection = detect(base, "ws");
    assert_eq!(
        detection,
        WebAppDetection {
            apps: vec![DetectedApp {
                root: ".".to_owned(),
                name: Some("web".to_owned()),
                kind: AppKind::Web,
                reason: AppReason::Ok,
                desktop_shell: None,
                framework: Some(FrameworkId::Vite),
                script: Some("dev".to_owned()),
                scripts: vec!["dev".to_owned(), "build".to_owned()],
                uses_react: true,
                package_manager: PackageManagerInfo {
                    name: Some(PackageManagerName::Npm),
                    source: PackageManagerSource::Lockfile,
                    lockfile: Some("package-lock.json".to_owned()),
                    lockfile_levels_up: 0,
                    field: None,
                    yarn: None,
                    conflict: None,
                    unsupported: None,
                },
                install_root: ".".to_owned(),
                installed: true,
                mock: None,
            }],
            truncated: false,
        }
    );
    assert_eq!(design_target(&detection), DesignTarget::Single(detection.apps[0].clone()));
}

/// ts: the design-live-app fixture shape counts as installed through a symlinked node_modules
#[test]
fn symlinked_node_modules_counts_as_installed() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("shared/node_modules/vite/package.json", j(json!({"name": "vite"}))),
            ("ws/package.json", j(vite_react("web"))),
        ],
    );
    symlink(base.join("shared/node_modules"), base.join("ws/node_modules")).unwrap();
    let detection = detect(base, "ws");
    let web = app(&detection, ".");
    assert_eq!(web.kind, AppKind::Web);
    assert_eq!(web.package_manager, pm_none());
    assert!(web.installed);
}

/// ts: a dangling node_modules symlink is not installed and does not throw
#[test]
fn dangling_node_modules_symlink_is_not_installed() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(base, &[("ws/package.json", j(vite_react("web"))), ("ws/node_modules", link(base.join("gone")))]);
    assert!(!app(&detect(base, "ws"), ".").installed);
}

/// ts: an Electron app shaped like Aiden is react-nonweb, and packages without React are none
#[test]
fn electron_app_is_react_nonweb() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            (
                "ws/package.json",
                j(json!({
                    "name": "aiden-agent",
                    "dependencies": { "react": "^19.0.0", "react-dom": "^19.0.0" },
                    "devDependencies": { "electron": "43.0.0", "vite": "^6.0.0" },
                    "scripts": { "dev": "vite" },
                })),
            ),
            ("ws/packages/cli/package.json", j(json!({ "name": "cli", "dependencies": { "yaml": "2.9.0" } }))),
        ],
    );
    let detection = detect(base, "ws");
    assert_eq!(app(&detection, ".").kind, AppKind::ReactNonweb);
    assert_eq!(app(&detection, ".").desktop_shell, Some(DesktopShell::Electron));
    assert_eq!(app(&detection, "packages/cli").kind, AppKind::None);
    assert_eq!(design_target(&detection), DesignTarget::ReactNonweb(vec![app(&detection, ".").clone()]));
}

/// ts: a folder with no package.json anywhere gives no apps and target none
#[test]
fn folder_with_no_package_json() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(base, &[("ws/README.md", text("hi")), ("ws/apps/notes/README.md", text("hi"))]);
    let detection = detect(base, "ws");
    assert_eq!(detection, WebAppDetection { apps: vec![], truncated: false });
    assert_eq!(design_target(&detection), DesignTarget::None(vec![]));
}

/// ts: a Deno-only folder with no package.json is listed, with Deno as its unsupported manager
#[test]
fn deno_only_folder_is_listed() {
    let dir1 = TempDir::new().unwrap();
    write_tree(
        dir1.path(),
        &[("ws/deno.json", j(json!({ "tasks": { "dev": "deno run -A main.ts" } }))), ("ws/main.ts", text(""))],
    );
    let detection = detect(dir1.path(), "ws");
    let deno = app(&detection, ".");
    assert_eq!(deno.kind, AppKind::None);
    assert_eq!(deno.reason, AppReason::NoPackageJson);
    assert_eq!(deno.package_manager.name, None);
    assert_eq!(deno.package_manager.unsupported.as_deref(), Some("deno"));

    let dir2 = TempDir::new().unwrap();
    write_tree(dir2.path(), &[("ws/deno.lock", text("{}"))]);
    assert_eq!(app(&detect(dir2.path(), "ws"), ".").package_manager.unsupported.as_deref(), Some("deno"));
}

/// ts: a missing root folder gives no apps instead of throwing
#[test]
fn missing_root_folder_gives_no_apps() {
    let dir = TempDir::new().unwrap();
    assert_eq!(detect(dir.path(), "missing"), WebAppDetection { apps: vec![], truncated: false });
}

// ---- workspaces and install roots ----

/// ts: a pnpm monorepo lists apps/web, apps/docs and packages/ui, with the root's manager and install root
#[test]
fn pnpm_monorepo_lists_workspace_members() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true }))),
            ("ws/pnpm-workspace.yaml", text("packages:\n  - 'apps/*'\n  - 'packages/*'\n")),
            ("ws/pnpm-lock.yaml", text("lockfileVersion: '9.0'\n")),
            ("ws/node_modules/.modules.yaml", text("")),
            (
                "ws/apps/web/package.json",
                j(
                    json!({ "name": "web", "dependencies": { "next": "15.0.0", "react": "^19.0.0" }, "scripts": { "dev": "next dev" } }),
                ),
            ),
            (
                "ws/apps/docs/package.json",
                j(json!({ "name": "docs", "dependencies": { "astro": "^5.0.0" }, "scripts": { "dev": "astro dev" } })),
            ),
            (
                "ws/packages/ui/package.json",
                j(
                    json!({ "name": "ui", "peerDependencies": { "react": "^19.0.0" }, "devDependencies": { "react": "^19.0.0" } }),
                ),
            ),
        ],
    );
    let detection = detect(base, "ws");
    let roots: Vec<&str> = detection.apps.iter().map(|c| c.root.as_str()).collect();
    assert_eq!(roots, vec![".", "apps/docs", "apps/web", "packages/ui"]);
    for candidate in &detection.apps {
        assert_eq!(candidate.install_root, ".", "{}", candidate.root);
        assert_eq!(candidate.package_manager.name, Some(PackageManagerName::Pnpm), "{}", candidate.root);
        assert!(candidate.installed, "{}", candidate.root);
    }
    assert_eq!(app(&detection, "apps/web").framework, Some(FrameworkId::Next));
    assert_eq!(app(&detection, "apps/docs").framework, Some(FrameworkId::Astro));
    assert_eq!(app(&detection, "packages/ui").kind, AppKind::ReactNonweb);
    assert_eq!(
        design_target(&detection),
        DesignTarget::Choose(vec![app(&detection, "apps/docs").clone(), app(&detection, "apps/web").clone()])
    );
}

/// ts: npm workspaces hoist: a member without node_modules is installed when the root has it
#[test]
fn npm_workspaces_hoist() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["apps/*"] }))),
            ("ws/package-lock.json", text("{}")),
            ("ws/node_modules", TreeEntry::Dir),
            ("ws/apps/web/package.json", j(vite_react("web"))),
        ],
    );
    let detection = detect(base, "ws");
    let web = app(&detection, "apps/web");
    assert_eq!(web.install_root, ".");
    assert!(web.installed);
    assert_eq!(web.package_manager.lockfile.as_deref(), Some("package-lock.json"));
}

/// ts: an excluded workspace pattern drops that folder
#[test]
fn excluded_workspace_pattern_drops_folder() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            (
                "ws/package.json",
                j(json!({ "name": "mono", "private": true, "workspaces": ["packages/*", "!packages/legacy"] })),
            ),
            ("ws/packages/site/package.json", j(vite_react("site"))),
            ("ws/packages/legacy/package.json", j(vite_react("legacy"))),
        ],
    );
    let roots: Vec<String> = detect(base, "ws").apps.into_iter().map(|c| c.root).collect();
    assert_eq!(roots, vec![".", "packages/site"]);
}

/// ts: a turbo monorepo root is workspace-runner and its apps are found
#[test]
fn turbo_monorepo_root_is_workspace_runner() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            (
                "ws/package.json",
                j(json!({
                    "name": "mono",
                    "private": true,
                    "workspaces": ["apps/*"],
                    "devDependencies": { "turbo": "^2.0.0" },
                    "scripts": { "dev": "turbo dev" },
                })),
            ),
            ("ws/turbo.json", j(json!({}))),
            ("ws/apps/web/package.json", j(vite_react("web"))),
        ],
    );
    let detection = detect(base, "ws");
    assert_eq!(app(&detection, ".").reason, AppReason::WorkspaceRunner);
    assert_eq!(app(&detection, "apps/web").kind, AppKind::Web);
    assert!(matches!(design_target(&detection), DesignTarget::Single(_)));
}

/// ts: an Nx integrated repo with no member package.json gives one workspace-runner root and target none
#[test]
fn nx_integrated_repo_no_member_package_json() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            (
                "ws/package.json",
                j(json!({
                    "name": "nx-repo",
                    "dependencies": { "react": "^19.0.0" },
                    "devDependencies": { "nx": "^20.0.0", "vite": "^6.0.0" },
                    "scripts": {},
                })),
            ),
            ("ws/nx.json", j(json!({}))),
            ("ws/apps/web/project.json", j(json!({}))),
        ],
    );
    let detection = detect(base, "ws");
    let summary: Vec<(&str, AppKind, AppReason)> =
        detection.apps.iter().map(|c| (c.root.as_str(), c.kind, c.reason)).collect();
    assert_eq!(summary, vec![(".", AppKind::None, AppReason::WorkspaceRunner)]);
    assert_eq!(design_target(&detection), DesignTarget::None(detection.apps));
}

/// ts: a standalone frontend folder with its own lockfile is its own install root
#[test]
fn standalone_frontend_folder_with_own_lockfile() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/pyproject.toml", text("[project]\n")),
            ("ws/frontend/package.json", j(vite_react("frontend"))),
            ("ws/frontend/yarn.lock", text("# yarn lockfile v1\n")),
        ],
    );
    let detection = detect(base, "ws");
    assert_eq!(detection.apps.len(), 1);
    let frontend = app(&detection, "frontend");
    assert_eq!(frontend.install_root, "frontend");
    assert_eq!(
        frontend.package_manager,
        PackageManagerInfo {
            name: Some(PackageManagerName::Yarn),
            source: PackageManagerSource::Lockfile,
            lockfile: Some("yarn.lock".to_owned()),
            lockfile_levels_up: 0,
            field: None,
            yarn: Some(YarnFlavour::Classic),
            conflict: None,
            unsupported: None,
        }
    );
}

// ---- lockfiles and conflicts ----

/// ts: conflicting lockfiles leave the app web with no manager
#[test]
fn conflicting_lockfiles_leave_app_web_with_no_manager() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[("ws/package.json", j(vite_react("web"))), ("ws/package-lock.json", text("{}")), ("ws/yarn.lock", text(""))],
    );
    let detection = detect(base, "ws");
    let web = app(&detection, ".");
    assert_eq!(web.kind, AppKind::Web);
    assert_eq!(web.package_manager.name, None);
    assert_eq!(web.package_manager.conflict, Some(vec![PackageManagerName::Npm, PackageManagerName::Yarn]));
    assert!(matches!(design_target(&detection), DesignTarget::Single(_)));
}

/// ts: a conflict is settled by the one manager that installed node_modules
#[test]
fn conflict_settled_by_installed_node_modules() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(vite_react("web"))),
            ("ws/package-lock.json", text("{}")),
            ("ws/yarn.lock", text("")),
            ("ws/node_modules/.package-lock.json", text("{}")),
        ],
    );
    let detection = detect(base, "ws");
    let pm = &app(&detection, ".").package_manager;
    assert_eq!(pm.name, Some(PackageManagerName::Npm));
    assert_eq!(pm.source, PackageManagerSource::Installed);
    assert_eq!(pm.conflict, Some(vec![PackageManagerName::Npm, PackageManagerName::Yarn]));
}

/// ts: a yarn.lock without the v1 header is berry
#[test]
fn yarn_lock_without_v1_header_is_berry() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    let lock = format!(
        "# This file is generated by running \"yarn install\" inside your project.\n\n__metadata:\n  version: 8\n{}",
        "x".repeat(2048)
    );
    write_tree(base, &[("ws/package.json", j(vite_react("web"))), ("ws/yarn.lock", text(lock))]);
    assert_eq!(app(&detect(base, "ws"), ".").package_manager.yarn, Some(YarnFlavour::Berry));
}

/// ts: a Yarn PnP install counts as installed
#[test]
fn yarn_pnp_install_counts_as_installed() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(vite_react("web"))),
            ("ws/.yarnrc.yml", text("")),
            ("ws/yarn.lock", text("")),
            ("ws/.pnp.cjs", text("")),
        ],
    );
    let detection = detect(base, "ws");
    let web = app(&detection, ".");
    assert_eq!(web.package_manager.yarn, Some(YarnFlavour::Berry));
    assert!(web.installed);
}

// ---- the enclosing walk ----

/// ts: a workspace opened inside a pnpm monorepo takes the enclosing lockfile
#[test]
fn workspace_inside_pnpm_monorepo_takes_enclosing_lockfile() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("repo/pnpm-lock.yaml", text("")),
            ("repo/pnpm-workspace.yaml", text("packages:\n  - 'apps/*'\n")),
            ("repo/.git", TreeEntry::Dir),
            ("repo/apps/web/package.json", j(vite_react("web"))),
        ],
    );
    let detection = detect(base, "repo/apps/web");
    let web = app(&detection, ".");
    assert_eq!(
        web.package_manager,
        PackageManagerInfo {
            name: Some(PackageManagerName::Pnpm),
            source: PackageManagerSource::Enclosing,
            lockfile: Some("pnpm-lock.yaml".to_owned()),
            lockfile_levels_up: 2,
            field: None,
            yarn: None,
            conflict: None,
            unsupported: None,
        }
    );
    assert_eq!(web.install_root, ".");
    assert!(!web.installed);
}

/// ts: an enclosing pnpm-workspace.yaml alone means pnpm
#[test]
fn enclosing_pnpm_workspace_yaml_alone_means_pnpm() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("repo/pnpm-workspace.yaml", text("packages: ['apps/*']\n")),
            ("repo/apps/web/package.json", j(vite_react("web"))),
        ],
    );
    let detection = detect(base, "repo/apps/web");
    assert_eq!(
        app(&detection, ".").package_manager,
        PackageManagerInfo {
            name: Some(PackageManagerName::Pnpm),
            source: PackageManagerSource::Enclosing,
            lockfile: None,
            lockfile_levels_up: 2,
            field: None,
            yarn: None,
            conflict: None,
            unsupported: None,
        }
    );
}

/// ts: a symlinked node_modules at the enclosing root counts as installed
#[test]
fn symlinked_node_modules_at_enclosing_root_counts_as_installed() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("store/node_modules", TreeEntry::Dir),
            ("repo/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["apps/*"] }))),
            ("repo/package-lock.json", text("{}")),
            ("repo/apps/web/package.json", j(vite_react("web"))),
        ],
    );
    symlink(base.join("store/node_modules"), base.join("repo/node_modules")).unwrap();
    let detection = detect(base, "repo/apps/web");
    let web = app(&detection, ".");
    assert_eq!(web.package_manager.source, PackageManagerSource::Enclosing);
    assert!(web.installed);
}

/// ts: the walk stops at a .git folder and never reads above it
#[test]
fn walk_stops_at_git_folder() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("outer/pnpm-lock.yaml", text("")),
            ("outer/pnpm-workspace.yaml", text("packages:\n  - 'repo/apps/*'\n")),
            ("outer/repo/.git", TreeEntry::Dir),
            ("outer/repo/apps/web/package.json", j(vite_react("web"))),
        ],
    );
    assert_eq!(app(&detect(base, "outer/repo/apps/web"), ".").package_manager, pm_none());
}

/// ts: the walk never runs when the workspace root holds .git
#[test]
fn walk_never_runs_when_root_holds_git() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("outer/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["ws"] }))),
            ("outer/package-lock.json", text("{}")),
            ("outer/ws/.git", text("gitdir: elsewhere\n")),
            ("outer/ws/package.json", j(vite_react("web"))),
        ],
    );
    assert_eq!(app(&detect(base, "outer/ws"), ".").package_manager, pm_none());
}

/// ts: the walk never reads stopAt or home, compared after realpath
#[test]
fn walk_never_reads_stop_at_or_home_after_realpath() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("real/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["ws"] }))),
            ("real/package-lock.json", text("{}")),
            ("real/ws/package.json", j(vite_react("web"))),
        ],
    );
    symlink(base.join("real"), base.join("alias")).unwrap();
    let root = base.join("real/ws");
    let via_stop_at = detect_web_app(
        &root,
        &DetectWebAppOptions { stop_at: Some(base.join("alias")), home_dir: Some(base.to_path_buf()) },
    );
    assert_eq!(app(&via_stop_at, ".").package_manager, pm_none());
    let via_home = detect_web_app(
        &root,
        &DetectWebAppOptions { stop_at: Some(base.to_path_buf()), home_dir: Some(base.join("alias")) },
    );
    assert_eq!(app(&via_home, ".").package_manager, pm_none());
    let open = detect_web_app(
        &root,
        &DetectWebAppOptions { stop_at: Some(base.to_path_buf()), home_dir: Some(base.to_path_buf()) },
    );
    assert_eq!(app(&open, ".").package_manager.source, PackageManagerSource::Enclosing);
}

/// ts: an enclosing lockfile counts only when the workspace is one of that repo's members
#[test]
fn enclosing_lockfile_counts_only_for_workspace_members() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    let next_app = json!({
        "name": "next-app",
        "dependencies": { "next": "15.0.0", "react": "^19.0.0" },
        "scripts": { "dev": "next dev" },
    });
    write_tree(
        base,
        &[
            ("lib/.git", TreeEntry::Dir),
            ("lib/package.json", j(json!({ "name": "lib" }))),
            ("lib/package-lock.json", text("{}")),
            ("lib/examples/next-app/package.json", j(next_app.clone())),
            ("mono/.git", TreeEntry::Dir),
            ("mono/package.json", j(json!({ "name": "mono", "private": true }))),
            ("mono/pnpm-workspace.yaml", text("packages:\n  - 'packages/*'\n")),
            ("mono/pnpm-lock.yaml", text("")),
            ("mono/examples/next-app/package.json", j(next_app.clone())),
            ("stray/package-lock.json", text("{}")),
            ("stray/proj/package.json", j(vite_react("web"))),
            ("npm-mono/package.json", j(json!({ "name": "npm-mono", "private": true, "workspaces": ["examples/*"] }))),
            ("npm-mono/package-lock.json", text("{}")),
            ("npm-mono/examples/next-app/package.json", j(next_app)),
        ],
    );
    for rel in ["lib/examples/next-app", "mono/examples/next-app", "stray/proj"] {
        let detection = detect(base, rel);
        let pm = &app(&detection, ".").package_manager;
        assert_eq!(*pm, pm_none(), "{rel}");
        assert_eq!(
            install_command(pm),
            Ok(ManagerCommand { command: PackageManagerName::Npm, args: vec!["install".to_owned()] }),
            "{rel}"
        );
    }
    let detection = detect(base, "npm-mono/examples/next-app");
    let member = &app(&detection, ".").package_manager;
    assert_eq!(
        *member,
        PackageManagerInfo {
            name: Some(PackageManagerName::Npm),
            source: PackageManagerSource::Enclosing,
            lockfile: Some("package-lock.json".to_owned()),
            lockfile_levels_up: 2,
            field: None,
            yarn: None,
            conflict: None,
            unsupported: None,
        }
    );
    assert_eq!(
        install_command(member),
        Ok(ManagerCommand { command: PackageManagerName::Npm, args: vec!["ci".to_owned()] })
    );
}

/// ts: a workspace root whose script hands off to a member leaves that member the one web app
#[test]
fn workspace_root_handoff_leaves_member_as_single_web_app() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    let member = json!({
        "name": "web",
        "dependencies": { "react": "^19.0.0" },
        "devDependencies": { "vite": "^6.0.0" },
        "scripts": { "dev": "vite" },
    });
    let roots = [
        ("npm", json!({ "dev": "npm run dev -w apps/web" })),
        ("yarn", json!({ "dev": "yarn workspace web dev" })),
        ("concurrently", json!({ "dev": "concurrently \"npm:dev:*\"", "dev:web": "npm --prefix apps/web run dev" })),
        ("script", json!({ "dev": "node scripts/dev.js" })),
    ];
    for (name, scripts) in roots {
        let root_pkg_path = format!("{name}/package.json");
        let lock_path = format!("{name}/package-lock.json");
        let web_pkg_path = format!("{name}/apps/web/package.json");
        write_tree(
            base,
            &[
                (
                    &root_pkg_path,
                    j(json!({
                        "name": name,
                        "private": true,
                        "workspaces": ["apps/*"],
                        "devDependencies": { "vite": "^6.0.0" },
                        "scripts": scripts,
                    })),
                ),
                (&lock_path, text("{}")),
                (&web_pkg_path, j(member.clone())),
            ],
        );
        let detection = detect(base, name);
        assert_eq!(app(&detection, ".").reason, AppReason::WorkspaceRunner, "{name}");
        assert_eq!(design_target(&detection), DesignTarget::Single(app(&detection, "apps/web").clone()), "{name}");
    }
}

// ---- bounded and hostile reads ----

/// ts: a broken package.json is reported, not thrown
#[test]
fn broken_package_json_is_reported() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    let huge = serde_json::to_string(&json!({ "name": "huge", "description": "x".repeat(600 * 1024) })).unwrap();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true }))),
            ("ws/apps/broken/package.json", text("{ not json")),
            ("ws/apps/huge/package.json", text(huge)),
        ],
    );
    let detection = detect(base, "ws");
    assert_eq!(app(&detection, "apps/broken").reason, AppReason::InvalidPackageJson);
    assert_eq!(app(&detection, "apps/huge").reason, AppReason::InvalidPackageJson);
}

/// ts: a FIFO named package.json is unreadable and the read returns at once
#[test]
fn fifo_named_package_json_is_unreadable() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    fs::create_dir_all(base.join("ws")).unwrap();
    let fifo = base.join("ws/package.json");
    let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(status.success());
    assert_eq!(read_bounded(&fifo, 1024, ReadBoundedOptions::default()), None);
    assert_eq!(app(&detect(base, "ws"), ".").reason, AppReason::InvalidPackageJson);
}

/// ts: a symlinked package.json is unreadable, not followed
#[test]
fn symlinked_package_json_is_unreadable() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("elsewhere/package.json", j(vite_react("web"))),
            ("ws/package.json", link(base.join("elsewhere/package.json"))),
        ],
    );
    assert_eq!(app(&detect(base, "ws"), ".").reason, AppReason::InvalidPackageJson);
}

/// ts: readBounded reads a file up to its cap and refuses anything longer
#[test]
fn read_bounded_respects_cap() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(base, &[("a.txt", text("12345"))]);
    assert_eq!(read_bounded(&base.join("a.txt"), 5, ReadBoundedOptions::default()).as_deref(), Some("12345"));
    assert_eq!(read_bounded(&base.join("a.txt"), 4, ReadBoundedOptions::default()), None);
    assert_eq!(read_bounded(&base.join("missing.txt"), 4, ReadBoundedOptions::default()), None);
    assert_eq!(read_bounded(base, 4, ReadBoundedOptions::default()), None);
}

/// ts: symlinked candidate folders, node_modules and dot folders are never scanned
#[test]
fn symlinked_candidate_folders_node_modules_and_dot_folders_never_scanned() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            (
                "other/package.json",
                j(json!({ "name": "linked", "dependencies": { "next": "15.0.0" }, "scripts": { "dev": "next dev" } })),
            ),
            (
                "ws/package.json",
                j(
                    json!({ "name": "mono", "private": true, "workspaces": ["apps/*", "packages/*", "packages/node_modules/*"] }),
                ),
            ),
            ("ws/apps/.cache/package.json", j(vite_react("cache"))),
            ("ws/packages/node_modules/x/package.json", j(vite_react("x"))),
            ("ws/web", link(base.join("other"))),
        ],
    );
    symlink(base.join("other"), base.join("ws/apps/linked")).unwrap();
    let roots: Vec<String> = detect(base, "ws").apps.into_iter().map(|c| c.root).collect();
    assert_eq!(roots, vec!["."]);
}

/// ts: a packages folder that is a symlink to / is never listed
#[test]
fn packages_folder_symlink_to_root_never_listed() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["packages/*", "apps/*"] }))),
            ("ws/apps", link("/")),
        ],
    );
    symlink("/", base.join("ws/packages")).unwrap();
    let roots: Vec<String> = detect(base, "ws").apps.into_iter().map(|c| c.root).collect();
    assert_eq!(roots, vec!["."]);
}

/// ts: the scan stops at 100 candidates and says so
#[test]
fn scan_stops_at_100_candidates() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(base, &[("ws/package.json", j(json!({ "name": "mono", "private": true })))]);
    for i in 0..120 {
        let rel = format!("ws/packages/p{i:03}/package.json");
        let target = base.join(rel);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, serde_json::to_string(&json!({ "name": format!("p{i}") })).unwrap()).unwrap();
    }
    let detection = detect(base, "ws");
    assert!(detection.truncated);
    assert_eq!(detection.apps.len(), 100);
    assert_eq!(detection.apps[0].root, ".");
    assert_eq!(detection.apps[1].root, "packages/p000");
}

/// ts: results hold only relative paths
#[test]
fn results_hold_only_relative_paths() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("repo/pnpm-lock.yaml", text("")),
            ("repo/apps/ws/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["apps/*"] }))),
            ("repo/apps/ws/apps/web/package.json", j(vite_react("web"))),
            ("repo/apps/ws/frontend/package.json", j(vite_react("frontend"))),
            ("repo/apps/ws/frontend/package-lock.json", text("{}")),
        ],
    );
    let detection = detect(base, "repo/apps/ws");
    assert!(detection.apps.len() >= 3);
    for candidate in &detection.apps {
        for value in [
            candidate.root.as_str(),
            candidate.install_root.as_str(),
            candidate.package_manager.lockfile.as_deref().unwrap_or("x"),
        ] {
            assert!(!Path::new(value).is_absolute() && !value.split('/').any(|s| s == ".."), "{value}");
        }
    }
    let serialized = serde_json::to_string(&detection).unwrap();
    assert!(!serialized.contains(&base.to_string_lossy().into_owned()));
}

// ---- edge shapes ----

/// ts: a Storybook-only repo, scripts as an array and a null dev script never give no-dev-script
#[test]
fn storybook_array_scripts_and_null_dev_script() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true }))),
            (
                "ws/packages/stories/package.json",
                j(json!({
                    "dependencies": { "react": "^19.0.0" },
                    "devDependencies": { "vite": "^6.0.0", "@storybook/react-vite": "^8.0.0" },
                    "scripts": { "storybook": "storybook dev -p 6006", "build-storybook": "storybook build" },
                })),
            ),
            (
                "ws/packages/array/package.json",
                j(json!({ "dependencies": { "react": "^19.0.0" }, "scripts": ["dev", "vite"] })),
            ),
            (
                "ws/packages/nulldev/package.json",
                j(json!({ "devDependencies": { "vite": "^6.0.0" }, "scripts": { "dev": null, "start": "vite" } })),
            ),
        ],
    );
    let detection = detect(base, "ws");
    let rows: Vec<(&str, AppKind, AppReason)> = ["packages/stories", "packages/array", "packages/nulldev"]
        .into_iter()
        .map(|root| {
            let a = app(&detection, root);
            (root, a.kind, a.reason)
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("packages/stories", AppKind::ReactNonweb, AppReason::NoWebFramework),
            ("packages/array", AppKind::ReactNonweb, AppReason::NoWebFramework),
            ("packages/nulldev", AppKind::Web, AppReason::Ok),
        ]
    );
}

// ---- 3d: design apps (S104, S108) ----

/// ts: a design-app folder is a candidate, and the marker makes it a mock
#[test]
fn design_app_folder_and_marker() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(electron_app())),
            ("ws/design-app/package.json", j(mock_package())),
            ("ws/design-app/package-lock.json", text("{}")),
        ],
    );
    let detection = detect(base, "ws");
    let mock = app(&detection, "design-app");
    assert_eq!(mock.kind, AppKind::Web);
    assert_eq!(mock.framework, Some(FrameworkId::Vite));
    assert_eq!(mock.script.as_deref(), Some("dev"));
    assert_eq!(mock.mock, Some(true));
    assert_eq!(mock.install_root, "design-app");

    let mut non_mock = mock_package();
    non_mock["aiden"] = json!({ "designApp": "1" });
    write_tree(base, &[("ws/design-app/package.json", j(non_mock))]);
    assert_eq!(app(&detect(base, "ws"), "design-app").mock, None);
}

/// ts: design-app-3 is found too, design is not
#[test]
fn design_app_3_found_design_not() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(electron_app())),
            ("ws/design-app-3/package.json", j(mock_package())),
            ("ws/design/package.json", j(vite_react("design"))),
        ],
    );
    let roots: Vec<String> = detect(base, "ws").apps.into_iter().map(|c| c.root).collect();
    assert!(roots.contains(&"design-app-3".to_owned()));
    assert!(!roots.contains(&"design".to_owned()));
}

/// ts: an Electron root with a mock app gives the mock as the single web target
#[test]
fn electron_root_with_mock_gives_mock_as_single_web_target() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(base, &[("ws/package.json", j(electron_app())), ("ws/design-app/package.json", j(mock_package()))]);
    let target = design_target(&detect(base, "ws"));
    match target {
        DesignTarget::Single(app) => assert_eq!(app.root, "design-app"),
        other => panic!("expected Single target, got {other:?}"),
    }
}

/// ts: a linked design-app is skipped
#[test]
fn linked_design_app_is_skipped() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(base, &[("elsewhere/package.json", j(mock_package())), ("ws/package.json", j(electron_app()))]);
    symlink(base.join("elsewhere"), base.join("ws/design-app")).unwrap();
    let roots: Vec<String> = detect(base, "ws").apps.into_iter().map(|c| c.root).collect();
    assert_eq!(roots, vec!["."]);
}

/// ts: workspaces ["*", "!design-app"] still finds the mock, as its own install root
#[test]
fn excluded_design_app_in_workspaces_still_found_as_own_install_root() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["*", "!design-app"] }))),
            ("ws/package-lock.json", text("{}")),
            ("ws/design-app/package.json", j(mock_package())),
            ("ws/tools/package.json", j(json!({ "name": "tools" }))),
        ],
    );
    let detection = detect(base, "ws");
    let mock = app(&detection, "design-app");
    assert_eq!(mock.kind, AppKind::Web);
    assert_eq!(mock.mock, Some(true));
    assert_eq!(mock.install_root, "design-app", "not a workspace member, so not installed from the root");
    assert_eq!(app(&detection, "tools").install_root, ".", "an ordinary member still installs at the root");
}

/// ts: an excluded pattern still drops a fixed-container folder
#[test]
fn excluded_pattern_drops_fixed_container_folder() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true, "workspaces": ["apps/*", "!apps/old"] }))),
            ("ws/apps/web/package.json", j(vite_react("web"))),
            ("ws/apps/old/package.json", j(vite_react("old"))),
        ],
    );
    let roots: Vec<String> = detect(base, "ws").apps.into_iter().map(|c| c.root).collect();
    assert_eq!(roots, vec![".", "apps/web"]);
}

#[test]
fn pnpm_workspace_yaml12_parser_handles_quoted_keys_multiline_flow_block_scalars_and_nested_ignored() {
    use aiden_design_canvas::app_server_a::server_core::parse_pnpm_workspace_packages;

    // Multi-line flow list with quoted key and comments (YAML 1.2 indented continuation).
    assert_eq!(
        parse_pnpm_workspace_packages("'packages': [\n  \"apps/*\", # web apps\n  'packages/*'\n  ]\n"),
        Some(vec!["apps/*".to_owned(), "packages/*".to_owned()])
    );
    assert_eq!(
        parse_pnpm_workspace_packages("packages: [ \"apps/*\", \"packages/*\" ]\n"),
        Some(vec!["apps/*".to_owned(), "packages/*".to_owned()])
    );
    assert_eq!(
        parse_pnpm_workspace_packages("\"packages\":\n  - >-\n    apps/*\n  - |-\n    packages/*\n"),
        Some(vec!["apps/*".to_owned(), "packages/*".to_owned()])
    );

    // Nested `packages` key inside a sub-mapping must be ignored.
    assert_eq!(parse_pnpm_workspace_packages("catalog:\n  packages:\n    - apps/*\n"), None);

    // Anchors and aliases.
    assert_eq!(
        parse_pnpm_workspace_packages("shared: &pkgs\n  - apps/*\n  - '!apps/legacy'\npackages: *pkgs\n"),
        Some(vec!["apps/*".to_owned(), "!apps/legacy".to_owned()])
    );

    // Non-string entries in flow list are filtered out; invalid YAML fails closed.
    assert_eq!(
        parse_pnpm_workspace_packages("packages: [123, true, null, \"apps/*\"]\n"),
        Some(vec!["apps/*".to_owned()])
    );
    assert_eq!(parse_pnpm_workspace_packages("packages: *undefined_anchor\n"), None);
    assert_eq!(parse_pnpm_workspace_packages("packages: [\"apps/*\"\n"), None);

    // End-to-end detect_web_app with multi-line flow list in pnpm-workspace.yaml.
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    write_tree(
        base,
        &[
            ("ws/package.json", j(json!({ "name": "mono", "private": true }))),
            ("ws/pnpm-workspace.yaml", text("'packages': [\n  \"ui/*\",\n  \"!ui/old\"\n  ]\n")),
            ("ws/ui/web/package.json", j(vite_react("web"))),
            ("ws/ui/old/package.json", j(vite_react("old"))),
        ],
    );
    let roots: Vec<String> = detect(base, "ws").apps.into_iter().map(|c| c.root).collect();
    assert_eq!(roots, vec![".", "ui/web"]);
}
