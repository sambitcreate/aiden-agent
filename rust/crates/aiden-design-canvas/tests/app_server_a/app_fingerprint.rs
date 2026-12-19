//! port-of: main/services/design-canvas/app-server/app-fingerprint.test.ts

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_design_canvas::app_server_a::app_detect::{DetectWebAppOptions, detect_web_app};
use aiden_design_canvas::app_server_a::app_fingerprint::{
    HashResult, LaunchSurfaceOutcome, LaunchSurfaceProblem, LaunchSurfaceRead, folder_identity, hash_bounded,
    launch_dirs_unchanged, read_launch_surface, written_mock_launch_fingerprint,
};
use aiden_design_canvas::app_server_a::app_page_files::{ReadBytesResult, read_regular_file_bytes};
use aiden_design_canvas::app_server_a::server_core::DetectedApp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let real = std::fs::canonicalize(dir.path()).unwrap();
    (dir, real)
}

fn put(root: &Path, rel: &str, text: &str) {
    let target = root.join(rel);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(target, text).unwrap();
}

fn put_bytes(root: &Path, rel: &str, bytes: &[u8]) {
    let target = root.join(rel);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(target, bytes).unwrap();
}

fn web_app(root: &Path, rel: &str) -> DetectedApp {
    let parent = root.parent().unwrap().to_path_buf();
    let detected = detect_web_app(root, &DetectWebAppOptions { stop_at: Some(parent.clone()), home_dir: Some(parent) });
    detected.apps.into_iter().find(|c| c.root == rel).unwrap_or_else(|| panic!("no app at {rel}"))
}

fn pkg_json(scripts: Value, extra: Option<Value>) -> String {
    let mut obj = json!({
        "name": "web",
        "devDependencies": { "vite": "^6.0.0" },
        "scripts": scripts,
    });
    if let Some(Value::Object(map)) = extra {
        let target = obj.as_object_mut().unwrap();
        for (k, v) in map {
            target.insert(k, v);
        }
    }
    serde_json::to_string(&obj).unwrap()
}

fn surface_of(root: &Path, app: &DetectedApp) -> LaunchSurfaceRead {
    match read_launch_surface(root, app) {
        LaunchSurfaceOutcome::Read(r) => *r,
        other => panic!("expected Read, got {other:?}"),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn read_template_dir(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let root = std::fs::canonicalize(dir).unwrap();
    let mut files = BTreeMap::new();
    fn walk(cur: &Path, rel_prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = std::fs::read_dir(cur).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = cur.join(&name);
            let rel = if rel_prefix.is_empty() { name } else { format!("{rel_prefix}/{name}") };
            let meta = std::fs::symlink_metadata(&child).unwrap();
            if meta.is_dir() {
                walk(&child, &rel, out);
            } else if meta.is_file() {
                let ReadBytesResult::Ok { bytes, .. } = read_regular_file_bytes(&child, 256 * 1024, false) else {
                    panic!("unreadable template file {rel}");
                };
                out.insert(rel, bytes);
            }
        }
    }
    walk(&root, "", &mut files);
    files
}

/// ts: the surface lists the script, pre and post texts, both roots' install lifecycle scripts, and the files present
#[test]
fn surface_lists_scripts_lifecycle_and_files_present() {
    let (_d, root) = workspace();
    put(
        &root,
        "package.json",
        &serde_json::to_string(&json!({
            "private": true,
            "workspaces": ["apps/*"],
            "packageManager": "npm@10.9.0",
            "scripts": { "postinstall": "node root-setup.js", "prepare": "husky" }
        }))
        .unwrap(),
    );
    put(&root, "package-lock.json", "{}");
    put(
        &root,
        "apps/web/package.json",
        &pkg_json(
            json!({ "dev": "vite", "predev": "node gen.js", "postdev": "echo done", "preinstall": "node check.js", "build": "vite build" }),
            Some(json!({ "devEngines": { "runtime": { "name": "node" } } })),
        ),
    );
    put(&root, "apps/web/vite.config.ts", "export default {}");
    put(&root, "apps/web/.npmrc", "registry=https://registry.example/\n//registry.example/:_authToken=SECRET-TOKEN\n");

    let app = web_app(&root, "apps/web");
    let surface = surface_of(&root, &app);
    assert_eq!(
        surface.scripts.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        vec!["dev", "predev", "postdev", "preinstall", "postinstall (.)", "prepare (.)"]
    );
    assert_eq!(surface.scripts.iter().find(|s| s.name == "predev").unwrap().text, "node gen.js");
    assert!(!surface.surface.scripts.contains_key("app:build"));
    assert_eq!(surface.surface.scripts.get("install:postinstall").unwrap().as_deref(), Some("node root-setup.js"));
    assert_eq!(surface.surface.scripts.get("install:install").unwrap().as_deref(), None);
    assert_eq!(surface.surface.package_manager, (None, Some(json!("npm@10.9.0"))));
    assert_eq!(surface.surface.dev_engines, (Some(json!({ "runtime": { "name": "node" } })), None));
    assert_eq!(surface.launch_files, vec!["apps/web/.npmrc", "apps/web/vite.config.ts"]);
    assert_eq!(surface.surface.install_argv, Some(vec!["npm".to_owned(), "ci".to_owned()]));
    assert_eq!(surface.surface.run_argv, vec!["npm", "run", "dev"]);
    assert_eq!(surface.package_name.as_deref(), Some("web"));
    assert_eq!(surface.lock_hash, sha256_hex(b"{}"));
}

/// ts: rc and workspace files in every folder from the app root to the lockfile folder are hashed
#[test]
fn rc_and_workspace_files_in_every_folder_are_hashed() {
    let (_d, root) = workspace();
    put(&root, "package.json", r#"{"private":true}"#);
    put(&root, "pnpm-workspace.yaml", "packages:\n  - apps/*\n");
    put(&root, ".pnpmfile.cjs", "module.exports = {}");
    put(&root, "pnpm-lock.yaml", "lockfileVersion: '9.0'\n");
    put(&root, "apps/web/package.json", &pkg_json(json!({ "dev": "vite" }), None));
    put(&root, "apps/web/.npmrc", "a=1\n");

    let app = web_app(&root, "apps/web");
    let before = surface_of(&root, &app);
    let names: Vec<&str> = before.surface.files.iter().map(|(n, _)| n.as_str()).collect();
    for expected in
        ["apps/web/.npmrc", "pnpm-workspace.yaml", ".pnpmfile.cjs", "pnpm-lock.yaml", "apps/.npmrc", ".npmrc"]
    {
        assert!(names.contains(&expected), "{expected} in {names:?}");
    }
    assert_eq!(before.surface.files.iter().find(|(n, _)| n == "apps/.npmrc").unwrap().1, "missing");
    for (rel, text) in
        [("apps/web/.npmrc", "a=2\n"), (".pnpmfile.cjs", "module.exports = { hooks: {} }"), ("apps/.npmrc", "b=1\n")]
    {
        let previous = surface_of(&root, &app).fingerprint;
        put(&root, rel, text);
        assert_ne!(surface_of(&root, &app).fingerprint, previous, "{rel}");
    }
}

/// ts: an enclosing lockfile two levels up is hashed
#[test]
fn an_enclosing_lockfile_two_levels_up_is_hashed() {
    let (_d, outer) = workspace();
    put(&outer, "package.json", r#"{"private":true,"workspaces":["apps/*"]}"#);
    put(&outer, "package-lock.json", r#"{"v":1}"#);
    let root = outer.join("apps/web");
    put(&root, "package.json", &pkg_json(json!({ "dev": "vite" }), None));
    let fence = outer.parent().unwrap().to_path_buf();
    let detected = detect_web_app(&root, &DetectWebAppOptions { stop_at: Some(fence.clone()), home_dir: Some(fence) });
    let app = &detected.apps[0];
    assert_eq!(app.package_manager.lockfile_levels_up, 2);
    let first = surface_of(&root, app);
    assert!(first.surface.files.iter().any(|(n, h)| n == "../../package-lock.json" && h != "missing"));
    assert!(!first.launch_files.iter().any(|n| n.starts_with("..")));
    put(&outer, "package-lock.json", r#"{"v":2}"#);
    assert_ne!(surface_of(&root, app).fingerprint, first.fingerprint);
}

/// ts: another checkout with identical launch files has another fingerprint; the same checkout through a link has the same one
#[test]
fn another_checkout_has_another_fingerprint_same_via_link_matches() {
    let write_files = |root: &Path| {
        put(root, "package.json", &pkg_json(json!({ "dev": "vite", "predev": "node gen.js" }), None));
        put(root, "package-lock.json", "{}");
        put(root, "vite.config.ts", "export default {}");
    };
    let (_d1, site) = workspace();
    let (_d2, fork) = workspace();
    write_files(&site);
    write_files(&fork);
    let of_site = surface_of(&site, &web_app(&site, "."));
    let of_fork = surface_of(&fork, &web_app(&fork, "."));
    assert_eq!(of_fork.scripts, of_site.scripts);
    assert_eq!(of_fork.surface.files, of_site.surface.files);
    assert_ne!(of_fork.fingerprint, of_site.fingerprint);

    let (_d3, links) = workspace();
    let linked = links.join("site-link");
    symlink(&site, &linked).unwrap();
    assert_eq!(surface_of(&linked, &web_app(&site, ".")).fingerprint, of_site.fingerprint);
}

/// ts: folder identities past 2^53 stay distinct, where numbers would round them together
#[test]
fn folder_identities_past_2_53_stay_distinct() {
    let big: u64 = 1u64 << 53;
    assert_ne!(folder_identity(7, big + 1), folder_identity(7, big));
    assert_ne!(folder_identity(big + 1, 3), folder_identity(big, 3));
}

/// ts: the folders a read validated stop matching when one is renamed and its name reused, by a link or a new folder
#[test]
fn validated_folders_stop_matching_when_renamed_and_reused() {
    for swap in ["link", "folder"] {
        let (_d, root) = workspace();
        put(&root, "package.json", r#"{"name":"mono","private":true,"workspaces":["apps/*"]}"#);
        put(&root, "package-lock.json", "{}");
        put(&root, "apps/web/package.json", &pkg_json(json!({ "dev": "vite" }), None));
        put(&root, "apps/other/package.json", &pkg_json(json!({ "dev": "vite" }), None));
        let read = surface_of(&root, &web_app(&root, "apps/web"));
        assert!(launch_dirs_unchanged(&read.dirs), "{swap}: untouched");
        std::fs::rename(root.join("apps/web"), root.join("apps/web-old")).unwrap();
        if swap == "link" {
            symlink(root.join("apps/other"), root.join("apps/web")).unwrap();
        } else {
            put(&root, "apps/web/package.json", &pkg_json(json!({ "dev": "vite" }), None));
        }
        assert!(!launch_dirs_unchanged(&read.dirs), "{swap}: replaced");
    }
}

/// ts: the read reports the real app and install folders it validated, so a spawn never rebuilds them from relative roots
#[test]
fn read_reports_real_app_and_install_folders() {
    let (_d, root) = workspace();
    put(&root, "package.json", r#"{"name":"mono","private":true,"workspaces":["apps/*"]}"#);
    put(&root, "package-lock.json", "{}");
    put(&root, "apps/web/package.json", &pkg_json(json!({ "dev": "vite" }), None));
    let app = web_app(&root, "apps/web");
    let read = surface_of(&root, &app);
    assert_eq!(read.dirs.app, root.join("apps/web"));
    assert_eq!(read.dirs.install, root);

    let (_d2, links) = workspace();
    let linked = links.join("mono-link");
    symlink(&root, &linked).unwrap();
    let via_link = surface_of(&linked, &app);
    assert_eq!(via_link.dirs.app, root.join("apps/web"));
}

/// ts: a .yarnrc.yml yarnPath target is hashed, and a yarnPath that is a symlink refuses
#[test]
fn yarnrc_yarn_path_is_hashed_and_symlink_refuses() {
    let (_d, root) = workspace();
    put(&root, "package.json", &pkg_json(json!({ "dev": "vite" }), Some(json!({ "packageManager": "yarn@4.5.0" }))));
    put(&root, "yarn.lock", "__metadata:\n  version: 8\n");
    put(&root, ".yarnrc.yml", "yarnPath: .yarn/releases/yarn-4.5.0.cjs\n");
    put(&root, ".yarn/releases/yarn-4.5.0.cjs", "console.log('yarn')");
    let app = web_app(&root, ".");
    let first = surface_of(&root, &app);
    assert!(first.surface.files.iter().any(|(n, _)| n == ".yarn/releases/yarn-4.5.0.cjs"));
    put(&root, ".yarn/releases/yarn-4.5.0.cjs", "console.log('evil')");
    assert_ne!(surface_of(&root, &app).fingerprint, first.fingerprint);
    std::fs::remove_file(root.join(".yarn/releases/yarn-4.5.0.cjs")).unwrap();
    put(&root, "elsewhere.cjs", "x");
    symlink(root.join("elsewhere.cjs"), root.join(".yarn/releases/yarn-4.5.0.cjs")).unwrap();
    assert_eq!(
        read_launch_surface(&root, &app),
        LaunchSurfaceOutcome::Problem(LaunchSurfaceProblem::LaunchFileUnreadable {
            file: ".yarn/releases/yarn-4.5.0.cjs".to_owned()
        })
    );
}

/// ts: a symlinked vite.config.ts refuses with launch-file-unreadable naming it
#[test]
fn symlinked_vite_config_refuses_with_launch_file_unreadable() {
    let (_d, root) = workspace();
    put(&root, "package.json", &pkg_json(json!({ "dev": "vite" }), None));
    put(&root, "real.config.ts", "export default {}");
    symlink(root.join("real.config.ts"), root.join("vite.config.ts")).unwrap();
    assert_eq!(
        read_launch_surface(&root, &web_app(&root, ".")),
        LaunchSurfaceOutcome::Problem(LaunchSurfaceProblem::LaunchFileUnreadable { file: "vite.config.ts".to_owned() })
    );
}

/// ts: a FIFO named .npmrc refuses at once
#[test]
fn fifo_named_npmrc_refuses_at_once() {
    let (_d, root) = workspace();
    put(&root, "package.json", &pkg_json(json!({ "dev": "vite" }), None));
    let app = web_app(&root, ".");
    let status = Command::new("mkfifo").arg(root.join(".npmrc")).status().unwrap();
    assert!(status.success());
    assert_eq!(
        read_launch_surface(&root, &app),
        LaunchSurfaceOutcome::Problem(LaunchSurfaceProblem::LaunchFileUnreadable { file: ".npmrc".to_owned() })
    );
}

/// ts: a 2 MiB config file refuses, and a 10 MiB lockfile is hashed
#[test]
fn two_mib_config_refuses_and_ten_mib_lockfile_is_hashed() {
    let (_d, root) = workspace();
    put(&root, "package.json", &pkg_json(json!({ "dev": "vite" }), None));
    put(&root, "package-lock.json", &"x".repeat(10 * 1024 * 1024));
    let app = web_app(&root, ".");
    let ok = surface_of(&root, &app);
    assert!(
        ok.surface
            .files
            .iter()
            .any(|(n, h)| { n == "package-lock.json" && h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) })
    );
    put(&root, "vite.config.mjs", &"x".repeat(2 * 1024 * 1024));
    assert_eq!(
        read_launch_surface(&root, &app),
        LaunchSurfaceOutcome::Problem(LaunchSurfaceProblem::LaunchFileUnreadable {
            file: "vite.config.mjs".to_owned()
        })
    );
}

/// ts: a script over 4 000 characters gives script-too-long
#[test]
fn script_over_4000_chars_gives_script_too_long() {
    let (_d, root) = workspace();
    put(
        &root,
        "package.json",
        &pkg_json(json!({ "dev": "vite", "predev": format!("echo {}", "x".repeat(4_000)) }), None),
    );
    assert_eq!(
        read_launch_surface(&root, &web_app(&root, ".")),
        LaunchSurfaceOutcome::Problem(LaunchSurfaceProblem::ScriptTooLong)
    );
}

/// ts: an .npmrc's contents never appear in the result
#[test]
fn npmrc_contents_never_appear_in_result() {
    let (_d, root) = workspace();
    put(&root, "package.json", &pkg_json(json!({ "dev": "vite" }), None));
    put(&root, ".npmrc", "//registry.npmjs.org/:_authToken=npm_SECRET_VALUE\n");
    let result = surface_of(&root, &web_app(&root, "."));
    assert!(!format!("{result:?}").contains("npm_SECRET_VALUE"));
    assert!(result.launch_files.contains(&".npmrc".to_owned()));
}

/// ts: hashBounded hashes a regular file and refuses links, folders and oversize files
#[test]
fn hash_bounded_hashes_regular_file_and_refuses_links_folders_and_oversize() {
    let (_d, root) = workspace();
    put(&root, "a.txt", "hello");
    assert_eq!(hash_bounded(&root.join("a.txt"), 10), HashResult::Hash(sha256_hex(b"hello")));
    assert_eq!(hash_bounded(&root.join("a.txt"), 4), HashResult::Unreadable);
    assert_eq!(hash_bounded(&root.join("missing.txt"), 10), HashResult::Missing);
    assert_eq!(hash_bounded(&root, 10), HashResult::Unreadable);
    symlink(root.join("a.txt"), root.join("link.txt")).unwrap();
    assert_eq!(hash_bounded(&root.join("link.txt"), 10), HashResult::Unreadable);
}

/// ts: a design app folder holding exactly the template reads back as the fingerprint its bytes give; any changed launch byte reads otherwise
#[test]
fn design_app_template_bytes_fingerprint_matches_disk_read() {
    let template_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../resources/design-app-template");
    let template_files = read_template_dir(&template_dir);
    let (_d, root) = workspace();
    put(&root, "README.md", "# desk\n");
    for (rel, bytes) in &template_files {
        put_bytes(&root, &format!("design-app/{rel}"), bytes);
    }
    let expected = written_mock_launch_fingerprint(&root.to_string_lossy(), "design-app", &template_files).unwrap();
    let read_fp = || surface_of(&root, &web_app(&root, "design-app")).fingerprint;
    assert_eq!(read_fp(), expected);

    let pkg_file = root.join("design-app/package.json");
    let original_pkg_bytes = template_files.get("package.json").unwrap().clone();
    let original_pkg: Value = serde_json::from_slice(&original_pkg_bytes).unwrap();

    // 1. predev script
    let mut with_predev = original_pkg.clone();
    with_predev["scripts"]["predev"] = json!("node steal.js");
    std::fs::write(&pkg_file, serde_json::to_string(&with_predev).unwrap()).unwrap();
    assert_ne!(read_fp(), expected, "a predev script");
    std::fs::write(&pkg_file, &original_pkg_bytes).unwrap();
    assert_eq!(read_fp(), expected);

    // 2. .npmrc changed
    let npmrc_path = root.join("design-app/.npmrc");
    std::fs::write(&npmrc_path, "audit=false\n").unwrap();
    assert_ne!(read_fp(), expected, "an .npmrc without ignore-scripts");
    std::fs::write(&npmrc_path, template_files.get(".npmrc").unwrap()).unwrap();
    assert_eq!(read_fp(), expected);

    // 3. vite.config.ts beside vite.config.js
    let vite_ts = root.join("design-app/vite.config.ts");
    std::fs::write(&vite_ts, "export default {}\n").unwrap();
    assert_ne!(read_fp(), expected, "a vite.config.ts beside vite.config.js");
    std::fs::remove_file(&vite_ts).unwrap();
    assert_eq!(read_fp(), expected);

    // 4. .yarnrc added
    let yarnrc = root.join("design-app/.yarnrc");
    std::fs::write(&yarnrc, "x\n").unwrap();
    assert_ne!(read_fp(), expected, "a .yarnrc");
    std::fs::remove_file(&yarnrc).unwrap();
    assert_eq!(read_fp(), expected);

    // 5. lockfile changed
    let lock_path = root.join("design-app/package-lock.json");
    std::fs::write(&lock_path, "{}").unwrap();
    assert_ne!(read_fp(), expected, "a changed lockfile");
    std::fs::write(&lock_path, template_files.get("package-lock.json").unwrap()).unwrap();
    assert_eq!(read_fp(), expected);

    // Another checkout with same bytes gives a different fingerprint.
    assert_ne!(
        written_mock_launch_fingerprint(&format!("{}-other", root.to_string_lossy()), "design-app", &template_files),
        Some(expected)
    );
    let mut incomplete = BTreeMap::new();
    incomplete.insert("package.json".to_owned(), b"{}".to_vec());
    assert_eq!(written_mock_launch_fingerprint(&root.to_string_lossy(), "design-app", &incomplete), None);
}

#[test]
fn yarnrc_yaml12_parser_handles_quoted_keys_nested_ignored_block_scalars_and_aliases() {
    use aiden_design_canvas::app_server_a::server_core::parse_yarnrc_yarn_path;

    // Double- and single-quoted keys with comments.
    assert_eq!(
        parse_yarnrc_yarn_path("\"yarnPath\": \".yarn/releases/yarn-4.5.0.cjs\" # inline\n"),
        Some(".yarn/releases/yarn-4.5.0.cjs".to_owned())
    );
    assert_eq!(
        parse_yarnrc_yarn_path("'yarnPath': '.yarn/releases/yarn-4.6.0.cjs'\n"),
        Some(".yarn/releases/yarn-4.6.0.cjs".to_owned())
    );

    // Nested yarnPath inside a sub-mapping must be ignored (only top-level counts).
    assert_eq!(
        parse_yarnrc_yarn_path(
            "npmScopes:\n  acme:\n    yarnPath: .yarn/releases/evil.cjs\nnodeLinker: node-modules\n"
        ),
        None
    );
    // Top-level yarnPath wins even when a nested yarnPath also exists.
    assert_eq!(
        parse_yarnrc_yarn_path(
            "npmScopes:\n  acme:\n    yarnPath: .yarn/releases/nested.cjs\nyarnPath: .yarn/releases/top.cjs\n"
        ),
        Some(".yarn/releases/top.cjs".to_owned())
    );

    // Block scalars (folded strip and literal strip).
    assert_eq!(
        parse_yarnrc_yarn_path("yarnPath: >-\n  .yarn/releases/yarn-folded.cjs\n"),
        Some(".yarn/releases/yarn-folded.cjs".to_owned())
    );
    assert_eq!(
        parse_yarnrc_yarn_path("yarnPath: |-\n  .yarn/releases/yarn-literal.cjs\n"),
        Some(".yarn/releases/yarn-literal.cjs".to_owned())
    );

    // Anchors and aliases.
    assert_eq!(
        parse_yarnrc_yarn_path("shared: &yp .yarn/releases/yarn-alias.cjs\nyarnPath: *yp\n"),
        Some(".yarn/releases/yarn-alias.cjs".to_owned())
    );

    // Non-string scalars, empty string, unknown alias, multi-document, and malformed YAML fail closed.
    assert_eq!(parse_yarnrc_yarn_path("yarnPath: true\n"), None);
    assert_eq!(parse_yarnrc_yarn_path("yarnPath: 123\n"), None);
    assert_eq!(parse_yarnrc_yarn_path("yarnPath: null\n"), None);
    assert_eq!(parse_yarnrc_yarn_path("yarnPath: \"\"\n"), None);
    assert_eq!(parse_yarnrc_yarn_path("yarnPath: *missing\n"), None);
    assert_eq!(parse_yarnrc_yarn_path("---\nyarnPath: a.cjs\n---\nyarnPath: b.cjs\n"), None);
    assert_eq!(parse_yarnrc_yarn_path("yarnPath: [unterminated\n"), None);

    // End-to-end: quoted "yarnPath" in .yarnrc.yml is hashed in launch surface; nested yarnPath is not.
    let (_d, root) = workspace();
    put(&root, "package.json", &pkg_json(json!({ "dev": "vite" }), Some(json!({ "packageManager": "yarn@4.5.0" }))));
    put(&root, "yarn.lock", "__metadata:\n  version: 8\n");
    put(&root, ".yarn/releases/yarn-quoted.cjs", "console.log('yarn');");
    put(&root, ".yarnrc.yml", "\"yarnPath\": \".yarn/releases/yarn-quoted.cjs\"\n");
    let app = web_app(&root, ".");
    let surface = surface_of(&root, &app).surface;
    assert!(
        surface.files.iter().any(|(path, _)| path == ".yarn/releases/yarn-quoted.cjs"),
        "quoted top-level yarnPath must be hashed into launch surface"
    );

    // Replace with nested-only yarnPath: must NOT hash the nested target.
    put(&root, ".yarnrc.yml", "npmScopes:\n  acme:\n    yarnPath: .yarn/releases/yarn-quoted.cjs\n");
    let surface_nested = surface_of(&root, &app).surface;
    assert!(
        !surface_nested.files.iter().any(|(path, _)| path == ".yarn/releases/yarn-quoted.cjs"),
        "nested yarnPath inside sub-mapping must be ignored"
    );
}
