//! port-of: main/services/design-canvas/app-server/app-server-core.test.ts

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use aiden_design_canvas::app_server_b::server_core::{
    AppKind, AppReason, DesignTarget, DesktopShell, DetectedApp, ManagerCommand, PackageClassification, PackageJson,
    PackageManagerInfo, PackageManagerSignals, PackageManagerSource, ParsedPackageManager, WebAppDetection,
    WorkspacePatterns, YarnFlavour, YarnFlavourHints, classify_package, decide_package_manager, design_target,
    detect_framework, install_command, installed_marker_managers, lockfile_managers, matches_workspace_pattern,
    parse_package_json, parse_package_manager_field, run_script_command, safe_script_names, workspace_patterns,
};
use aiden_design_core::design_app::{FrameworkId, PackageManagerName};
use serde_json::{Map, Value, json};

fn empty_signals() -> PackageManagerSignals {
    PackageManagerSignals {
        field: None,
        lockfiles: HashMap::new(),
        installed_markers: HashSet::new(),
        pnpm_workspace_file: false,
        deno_marker: false,
        yarn_flavour_hints: YarnFlavourHints::default(),
        levels_up: 0,
    }
}

fn lockfiles(names: &[&str]) -> HashMap<PackageManagerName, String> {
    let owned: Vec<String> = names.iter().map(|s| (*s).to_owned()).collect();
    lockfile_managers(&owned)
}

fn markers(names: &[&str]) -> HashSet<PackageManagerName> {
    let owned: Vec<String> = names.iter().map(|s| (*s).to_owned()).collect();
    installed_marker_managers(&owned)
}

fn parse_pm_field(s: &str) -> Option<ParsedPackageManager> {
    parse_package_manager_field(Some(&json!(s)))
}

fn run_cmd(info: &PackageManagerInfo, script: &str, extra: &[&str]) -> Result<ManagerCommand, String> {
    let extra_owned: Vec<String> = extra.iter().map(|s| (*s).to_owned()).collect();
    run_script_command(info, script, &extra_owned)
}

fn fw_dev_deps(fw: FrameworkId) -> Value {
    match fw {
        FrameworkId::Vite => json!({ "vite": "^6.0.0" }),
        FrameworkId::Next => json!({ "next": "15.0.0" }),
        FrameworkId::CreateReactApp => json!({ "react-scripts": "5.0.1" }),
        FrameworkId::Gatsby => json!({ "gatsby": "^5.0.0" }),
        FrameworkId::Angular => json!({ "@angular/build": "^19.0.0" }),
        FrameworkId::Nuxt => json!({ "nuxt": "^3.14.0" }),
        FrameworkId::TanstackStart => json!({ "@tanstack/react-start": "^1.120.0" }),
        FrameworkId::Remix3 => json!({ "remix": "^3.3.0" }),
        FrameworkId::ReactRouter => json!({ "@react-router/dev": "^7.0.0" }),
        FrameworkId::Remix => json!({ "@remix-run/dev": "^2.15.0" }),
        FrameworkId::Astro => json!({ "astro": "^5.0.0" }),
        FrameworkId::TanstackRouter => json!({ "@tanstack/router-plugin": "^1.0.0" }),
    }
}

fn obj(v: Value) -> PackageJson {
    match v {
        Value::Object(m) => m,
        _ => panic!("expected object"),
    }
}

fn pkg(deps: Option<Value>, dev_deps: Option<Value>, peer_deps: Option<Value>, scripts: Option<Value>) -> PackageJson {
    let mut m = Map::new();
    m.insert("name".to_owned(), json!("app"));
    if let Some(d) = deps {
        m.insert("dependencies".to_owned(), d);
    }
    if let Some(d) = dev_deps {
        m.insert("devDependencies".to_owned(), d);
    }
    if let Some(d) = peer_deps {
        m.insert("peerDependencies".to_owned(), d);
    }
    if let Some(s) = scripts {
        m.insert("scripts".to_owned(), s);
    }
    m
}

fn pm_info(name: Option<PackageManagerName>) -> PackageManagerInfo {
    PackageManagerInfo {
        name,
        source: PackageManagerSource::Lockfile,
        lockfile: None,
        lockfile_levels_up: 0,
        conflict: None,
        field: None,
        unsupported: None,
        yarn: None,
    }
}

/// ts: each framework is found from dependencies or devDependencies, and peerDependencies are ignored
#[test]
fn each_framework_is_found_from_deps_or_dev_deps_and_peer_deps_ignored() {
    let rows = [
        ("next", "15.0.0", FrameworkId::Next),
        ("@react-router/dev", "^7.0.0", FrameworkId::ReactRouter),
        ("@remix-run/dev", "^2.15.0", FrameworkId::Remix),
        ("remix", "^3.3.0", FrameworkId::Remix3),
        ("@tanstack/react-start", "^1.120.0", FrameworkId::TanstackStart),
        ("@tanstack/start", "^1.120.0", FrameworkId::TanstackStart),
        ("nuxt", "^3.14.0", FrameworkId::Nuxt),
        ("@angular/build", "^19.0.0", FrameworkId::Angular),
        ("@angular-devkit/build-angular", "^17.0.0", FrameworkId::Angular),
        ("astro", "^5.0.0", FrameworkId::Astro),
        ("gatsby", "^5.0.0", FrameworkId::Gatsby),
        ("react-scripts", "5.0.1", FrameworkId::CreateReactApp),
        ("@tanstack/router-plugin", "^1.0.0", FrameworkId::TanstackRouter),
        ("vite", "^6.0.0", FrameworkId::Vite),
    ];
    for (name, range, fw) in rows {
        let map = json!({ name: range });
        assert_eq!(detect_framework(&pkg(Some(map.clone()), None, None, None)), Some(fw), "{name} deps");
        assert_eq!(detect_framework(&pkg(None, Some(map.clone()), None, None)), Some(fw), "{name} devDeps");
        assert_eq!(detect_framework(&pkg(None, None, Some(map), None)), None, "{name} peerDeps");
    }
}

/// ts: a framework app that also lists vite is that framework, not vite
#[test]
fn a_framework_app_that_also_lists_vite_is_that_framework_not_vite() {
    for (name, fw) in [
        ("@react-router/dev", FrameworkId::ReactRouter),
        ("@remix-run/dev", FrameworkId::Remix),
        ("@tanstack/react-start", FrameworkId::TanstackStart),
        ("@tanstack/router-plugin", FrameworkId::TanstackRouter),
    ] {
        assert_eq!(
            detect_framework(&pkg(
                Some(json!({ "react": "^19.0.0" })),
                Some(json!({ "vite": "^6.0.0", name: "^1.0.0" })),
                None,
                None
            )),
            Some(fw)
        );
    }
    assert_eq!(
        detect_framework(&pkg(Some(json!({ "next": "15.0.0" })), Some(json!({ "vite": "^6.0.0" })), None, None)),
        Some(FrameworkId::Next)
    );
}

/// ts: @react-router/dev wins over @remix-run/dev
#[test]
fn react_router_dev_wins_over_remix_run_dev() {
    assert_eq!(
        detect_framework(&pkg(
            None,
            Some(json!({ "@remix-run/dev": "^2.15.0", "@react-router/dev": "^7.0.0" })),
            None,
            None
        )),
        Some(FrameworkId::ReactRouter)
    );
}

/// ts: react-router without @react-router/dev counts as the app's bundler
#[test]
fn react_router_without_dev_counts_as_apps_bundler() {
    assert_eq!(
        detect_framework(&pkg(
            Some(json!({ "react-router": "^7.0.0" })),
            Some(json!({ "vite": "^6.0.0" })),
            None,
            None
        )),
        Some(FrameworkId::Vite)
    );
    assert_eq!(detect_framework(&pkg(Some(json!({ "react-router": "^7.0.0" })), None, None, None)), None);
}

/// ts: remix 3 is its own framework and older remix is ignored
#[test]
fn remix_3_is_its_own_framework_and_older_remix_is_ignored() {
    for range in ["^3.0.0", "3.x", "~3.0.0", ">=3", "3.3.0", "^4.0.0"] {
        assert_eq!(
            detect_framework(&pkg(Some(json!({ "remix": range })), None, None, None)),
            Some(FrameworkId::Remix3),
            "{range}"
        );
    }
    for range in ["^1.19.3", "2.17.0", "latest", "workspace:^"] {
        assert_eq!(detect_framework(&pkg(Some(json!({ "remix": range })), None, None, None)), None, "{range}");
    }
}

/// ts: the dev script is dev, then start, then serve, when none runs the framework's dev command
#[test]
fn dev_script_is_dev_then_start_then_serve_when_none_runs_framework_dev_command() {
    let vite = fw_dev_deps(FrameworkId::Vite);
    let scripts =
        json!({ "serve": "node serve.js", "start": "node start.js", "dev": "node dev.js", "build": "node build.js" });
    assert_eq!(
        classify_package(Some(&pkg(None, Some(vite.clone()), None, Some(scripts))), false, false).script.as_deref(),
        Some("dev")
    );
    assert_eq!(
        classify_package(
            Some(&pkg(
                None,
                Some(vite.clone()),
                None,
                Some(json!({ "serve": "node serve.js", "start": "node start.js" }))
            )),
            false,
            false
        )
        .script
        .as_deref(),
        Some("start")
    );
    assert_eq!(
        classify_package(
            Some(&pkg(
                None,
                Some(vite.clone()),
                None,
                Some(json!({ "serve": "node serve.js", "build": "node build.js" }))
            )),
            false,
            false
        )
        .script
        .as_deref(),
        Some("serve")
    );
    let build_only =
        classify_package(Some(&pkg(None, Some(vite), None, Some(json!({ "build": "node build.js" })))), false, false);
    assert_eq!(build_only.script, None);
    assert_eq!(build_only.reason, AppReason::NoDevScript);
}

/// ts: a script running the framework's dev command wins over an earlier one
#[test]
fn script_running_framework_dev_command_wins_over_earlier_one() {
    let cases = [
        (json!({ "dev": "vite build --watch", "start": "vite" }), FrameworkId::Vite, "start"),
        (json!({ "dev": "next dev || next start" }), FrameworkId::Next, "dev"),
        (json!({ "dev": "tsc -w & vite" }), FrameworkId::Vite, "dev"),
        (json!({ "dev": "node tools/check.js", "start": "react-scripts start" }), FrameworkId::CreateReactApp, "start"),
        (json!({ "dev": "node tools/check.js", "start": "gatsby develop" }), FrameworkId::Gatsby, "start"),
        (json!({ "start": "node tools/check.js", "dev": "ng serve" }), FrameworkId::Angular, "dev"),
        (json!({ "start": "node tools/check.js", "dev": "nuxt dev" }), FrameworkId::Nuxt, "dev"),
        (json!({ "start": "node tools/check.js", "dev": "vinxi dev" }), FrameworkId::TanstackStart, "dev"),
        (
            json!({
                "start": "NODE_ENV=production node --import remix/node-tsx server.ts",
                "dev": "NODE_ENV=development node --watch --import remix/node-tsx server.ts"
            }),
            FrameworkId::Remix3,
            "dev",
        ),
    ];
    for (scripts, fw, expected) in cases {
        let res = classify_package(Some(&pkg(None, Some(fw_dev_deps(fw)), None, Some(scripts))), false, false);
        assert_eq!(res.script.as_deref(), Some(expected), "{fw:?}");
    }
}

/// ts: builds, production runs, Storybook and workspace runners are passed over
#[test]
fn builds_production_runs_storybook_and_workspace_runners_are_passed_over() {
    let skipped = [
        (json!({ "start": "next start" }), false),
        (json!({ "start": "next build && next start" }), false),
        (json!({ "serve": "serve -s build" }), false),
        (json!({ "start": "NODE_ENV=production node server.js" }), false),
        (json!({ "dev": "tsup --watch" }), false),
        (json!({ "dev": "rollup -c -w" }), false),
        (json!({ "dev": "storybook dev -p 6006" }), false),
        (json!({ "dev": "turbo dev" }), true),
        (json!({ "dev": "nx serve web" }), true),
        (json!({ "dev": "pnpm -r dev" }), true),
        (json!({ "dev": "pnpm --filter web dev" }), true),
        (json!({ "dev": "npm run dev --workspaces" }), true),
        (json!({ "dev": "yarn workspaces foreach run dev" }), true),
        (json!({ "dev": "lerna run dev" }), true),
        (json!({ "dev": "npm run dev -w apps/web" }), true),
        (json!({ "dev": "npm run dev --workspace web" }), true),
        (json!({ "dev": "npm run dev --workspace=web" }), true),
        (json!({ "dev": "yarn workspace web dev" }), true),
        (json!({ "dev": "npm --prefix apps/web run dev" }), true),
        (json!({ "dev": "pnpm -C apps/web dev" }), true),
        (json!({ "dev": "pnpm --dir apps/web dev" }), true),
        (json!({ "dev": "concurrently \"npm:dev:*\"" }), true),
        (json!({ "dev": "npm-run-all --parallel dev:*" }), true),
        (json!({ "dev": "run-p dev:*" }), true),
    ];
    for (scripts, runner) in skipped {
        let res = classify_package(Some(&pkg(None, None, None, Some(scripts.clone()))), false, false);
        assert_eq!(res.script, None, "{scripts}");
        assert_eq!(res.reason == AppReason::WorkspaceRunner, runner, "{scripts}");
    }
    for dev in ["tsc -w", "nodemon -w src server.js"] {
        let res = classify_package(Some(&pkg(None, None, None, Some(json!({ "dev": dev })))), false, false);
        assert_ne!(res.reason, AppReason::WorkspaceRunner, "{dev}");
    }
    assert_eq!(
        classify_package(
            Some(&pkg(Some(json!({ "react": "^19.0.0" })), None, None, Some(json!({ "dev": "tsc -w" })))),
            false,
            false
        )
        .reason,
        AppReason::NoWebFramework
    );
    assert_eq!(
        classify_package(Some(&pkg(None, None, None, Some(json!({ "dev": "tscx serve" })))), false, false)
            .script
            .as_deref(),
        Some("dev")
    );
}

/// ts: unsafe script names and non-string scripts are never picked or listed
#[test]
fn unsafe_script_names_and_non_string_scripts_are_never_picked_or_listed() {
    let long = "d".repeat(101);
    let scripts = json!({ "-c": "vite", "dev\nx": "vite", long: "vite", "dev": 42, "start": null, "ok": "vite" });
    let p = pkg(None, Some(fw_dev_deps(FrameworkId::Vite)), None, Some(scripts));
    assert_eq!(safe_script_names(&p), vec!["ok"]);
    let res = classify_package(Some(&p), false, false);
    assert_eq!(res.script, None);
    assert_eq!(res.reason, AppReason::NoDevScript);
    let mut many = Map::new();
    for i in 0..60 {
        many.insert(format!("s{i}"), json!("x"));
    }
    assert_eq!(safe_script_names(&pkg(None, None, None, Some(Value::Object(many)))).len(), 50);
}

/// ts: scripts that are missing or an array count as no scripts
#[test]
fn scripts_that_are_missing_or_array_count_as_no_scripts() {
    for scripts in [None, Some(json!(["dev"])), Some(json!("vite")), Some(json!(42))] {
        let p = pkg(None, Some(json!({ "vite": "^6.0.0" })), None, scripts);
        assert!(safe_script_names(&p).is_empty());
        let res = classify_package(Some(&p), false, false);
        assert_eq!(res.script, None);
        assert_eq!(res.reason, AppReason::NoDevScript);
    }
}

/// ts: an Electron app with React is react-nonweb desktop, even with vite and a dev script
#[test]
fn electron_app_with_react_is_react_nonweb_desktop() {
    let aiden = pkg(
        Some(json!({ "react": "^19.0.0", "react-dom": "^19.0.0" })),
        Some(json!({ "electron": "43.0.0", "vite": "^6.0.0" })),
        None,
        Some(json!({ "dev": "vite" })),
    );
    assert_eq!(
        classify_package(Some(&aiden), false, false),
        PackageClassification {
            kind: AppKind::ReactNonweb,
            reason: AppReason::Desktop,
            desktop_shell: Some(DesktopShell::Electron),
            framework: Some(FrameworkId::Vite),
            script: Some("dev".to_owned()),
            uses_react: true,
        }
    );
}

/// ts: a Tauri app with React is react-nonweb desktop
#[test]
fn tauri_app_with_react_is_react_nonweb_desktop() {
    let cli = classify_package(
        Some(&pkg(
            Some(json!({ "react": "^19.0.0" })),
            Some(json!({ "@tauri-apps/cli": "^2.0.0", "vite": "^6.0.0" })),
            None,
            Some(json!({ "dev": "vite" })),
        )),
        false,
        false,
    );
    assert_eq!(cli.kind, AppKind::ReactNonweb);
    assert_eq!(cli.reason, AppReason::Desktop);
    assert_eq!(cli.desktop_shell, Some(DesktopShell::Tauri));
    let api = classify_package(
        Some(&pkg(Some(json!({ "react": "^19.0.0", "@tauri-apps/api": "^2.0.0" })), None, None, None)),
        false,
        false,
    );
    assert_eq!(api.reason, AppReason::Desktop);
    assert_eq!(api.desktop_shell, Some(DesktopShell::Tauri));
}

/// ts: a desktop app without React is none
#[test]
fn desktop_app_without_react_is_none() {
    let res = classify_package(
        Some(&pkg(None, Some(json!({ "electron": "43.0.0", "vite": "^6.0.0" })), None, Some(json!({ "dev": "vite" })))),
        false,
        false,
    );
    assert_eq!(res.kind, AppKind::None);
    assert_eq!(res.reason, AppReason::Desktop);
    assert_eq!(res.desktop_shell, Some(DesktopShell::Electron));
}

/// ts: a turbo root is workspace-runner, not no-dev-script
#[test]
fn turbo_root_is_workspace_runner_not_no_dev_script() {
    let res = classify_package(
        Some(&pkg(
            None,
            Some(json!({ "turbo": "^2.0.0" })),
            None,
            Some(json!({ "dev": "turbo dev", "build": "turbo build" })),
        )),
        false,
        false,
    );
    assert_eq!(res.kind, AppKind::None);
    assert_eq!(res.reason, AppReason::WorkspaceRunner);
}

/// ts: an Nx root with vite and react but no runnable script is workspace-runner
#[test]
fn nx_root_with_vite_and_react_but_no_runnable_script_is_workspace_runner() {
    let val = pkg(
        Some(json!({ "react": "^19.0.0" })),
        Some(json!({ "vite": "^6.0.0", "nx": "^20.0.0" })),
        None,
        Some(json!({})),
    );
    assert_eq!(classify_package(Some(&val), true, false).reason, AppReason::WorkspaceRunner);
    assert_eq!(classify_package(Some(&val), false, false).reason, AppReason::NoDevScript);
}

/// ts: an Expo app is react-nonweb react-native
#[test]
fn expo_app_is_react_nonweb_react_native() {
    let res = classify_package(
        Some(&pkg(
            Some(json!({ "expo": "~52.0.0", "react": "18.3.1", "react-native": "0.76.0" })),
            None,
            None,
            Some(json!({ "start": "expo start" })),
        )),
        false,
        false,
    );
    assert_eq!(res.kind, AppKind::ReactNonweb);
    assert_eq!(res.reason, AppReason::ReactNative);
}

/// ts: a vite app with no scripts at all is none no-dev-script
#[test]
fn vite_app_with_no_scripts_is_none_no_dev_script() {
    let res = classify_package(Some(&pkg(None, Some(json!({ "vite": "^6.0.0" })), None, None)), false, false);
    assert_eq!(res.kind, AppKind::None);
    assert_eq!(res.reason, AppReason::NoDevScript);
    assert_eq!(res.framework, Some(FrameworkId::Vite));
}

/// ts: a Storybook-only React repo is react-nonweb, not no-dev-script
#[test]
fn storybook_only_react_repo_is_react_nonweb() {
    let res = classify_package(
        Some(&pkg(
            Some(json!({ "react": "^19.0.0" })),
            Some(json!({ "vite": "^6.0.0", "@storybook/react-vite": "^8.0.0" })),
            None,
            Some(json!({ "storybook": "storybook dev -p 6006", "build-storybook": "storybook build" })),
        )),
        false,
        false,
    );
    assert_eq!(res.kind, AppKind::ReactNonweb);
    assert_eq!(res.reason, AppReason::NoWebFramework);
}

/// ts: a React library whose dev only builds is react-nonweb, not no-dev-script
#[test]
fn react_library_whose_dev_only_builds_is_react_nonweb() {
    let res = classify_package(
        Some(&pkg(
            None,
            Some(json!({ "react": "^19.0.0", "vite": "^6.0.0" })),
            Some(json!({ "react": "^19.0.0" })),
            Some(json!({ "dev": "vite build --watch" })),
        )),
        false,
        false,
    );
    assert_eq!(res.kind, AppKind::ReactNonweb);
    assert_eq!(res.reason, AppReason::NoWebFramework);
}

/// ts: a custom webpack app is none unknown-framework
#[test]
fn custom_webpack_app_is_none_unknown_framework() {
    let res = classify_package(
        Some(&pkg(
            Some(json!({ "react": "^19.0.0" })),
            Some(json!({ "webpack": "^5.0.0" })),
            None,
            Some(json!({ "dev": "webpack serve" })),
        )),
        false,
        false,
    );
    assert_eq!(res.kind, AppKind::None);
    assert_eq!(res.reason, AppReason::UnknownFramework);
    assert_eq!(res.script.as_deref(), Some("dev"));
}

/// ts: a React package with no framework and no scripts is react-nonweb no-web-framework
#[test]
fn react_package_with_no_framework_and_no_scripts_is_react_nonweb() {
    assert_eq!(
        classify_package(Some(&pkg(Some(json!({ "react": "^19.0.0" })), None, None, None)), false, false),
        PackageClassification {
            kind: AppKind::ReactNonweb,
            reason: AppReason::NoWebFramework,
            desktop_shell: None,
            framework: None,
            script: None,
            uses_react: true,
        }
    );
    assert_eq!(
        classify_package(Some(&pkg(Some(json!({ "lodash": "^4.0.0" })), None, None, None)), false, false),
        PackageClassification {
            kind: AppKind::None,
            reason: AppReason::NoWebFramework,
            desktop_shell: None,
            framework: None,
            script: None,
            uses_react: false,
        }
    );
}

/// ts: a vite Vue app is web and does not use React
#[test]
fn vite_vue_app_is_web_and_does_not_use_react() {
    assert_eq!(
        classify_package(
            Some(&pkg(
                Some(json!({ "vue": "^3.5.0" })),
                Some(json!({ "vite": "^6.0.0" })),
                None,
                Some(json!({ "dev": "vite", "build": "vite build" }))
            )),
            false,
            false
        ),
        PackageClassification {
            kind: AppKind::Web,
            reason: AppReason::Ok,
            desktop_shell: None,
            framework: Some(FrameworkId::Vite),
            script: Some("dev".to_owned()),
            uses_react: false,
        }
    );
}

/// ts: an Angular app is web, and a Nuxt app is web
#[test]
fn angular_app_is_web_and_nuxt_app_is_web() {
    let angular = classify_package(
        Some(&pkg(
            Some(json!({ "@angular/core": "^19.0.0" })),
            Some(json!({ "@angular/build": "^19.0.0" })),
            None,
            Some(json!({ "start": "ng serve" })),
        )),
        false,
        false,
    );
    assert_eq!(angular.kind, AppKind::Web);
    assert_eq!(angular.framework, Some(FrameworkId::Angular));
    assert_eq!(angular.script.as_deref(), Some("start"));
    let nuxt = classify_package(
        Some(&pkg(Some(json!({ "nuxt": "^3.14.0" })), None, None, Some(json!({ "dev": "nuxt dev" })))),
        false,
        false,
    );
    assert_eq!(nuxt.kind, AppKind::Web);
    assert_eq!(nuxt.framework, Some(FrameworkId::Nuxt));
}

/// ts: an unreadable package.json is none invalid-package-json
#[test]
fn unreadable_package_json_is_none_invalid_package_json() {
    assert_eq!(
        classify_package(None, false, false),
        PackageClassification {
            kind: AppKind::None,
            reason: AppReason::InvalidPackageJson,
            desktop_shell: None,
            framework: None,
            script: None,
            uses_react: false,
        }
    );
}

/// ts: parsePackageJson strips a BOM and returns null for arrays, strings and broken JSON
#[test]
fn parse_package_json_strips_bom_and_rejects_non_objects() {
    assert_eq!(parse_package_json("\u{feff}{\"name\":\"web\"}"), Some(obj(json!({ "name": "web" }))));
    for text in ["[]", "\"vite\"", "null", "42", "{", ""] {
        assert_eq!(parse_package_json(text), None, "{text}");
    }
}

/// ts: each lockfile name maps to its manager, and two files of one manager are not a conflict
#[test]
fn each_lockfile_name_maps_to_its_manager_and_two_of_one_not_conflict() {
    assert_eq!(
        lockfiles(&["pnpm-lock.yaml"]).into_iter().collect::<Vec<_>>(),
        vec![(PackageManagerName::Pnpm, "pnpm-lock.yaml".to_owned())]
    );
    assert_eq!(
        lockfiles(&["yarn.lock"]).into_iter().collect::<Vec<_>>(),
        vec![(PackageManagerName::Yarn, "yarn.lock".to_owned())]
    );
    assert_eq!(
        lockfiles(&["bun.lockb"]).into_iter().collect::<Vec<_>>(),
        vec![(PackageManagerName::Bun, "bun.lockb".to_owned())]
    );
    assert_eq!(
        lockfiles(&["package-lock.json"]).into_iter().collect::<Vec<_>>(),
        vec![(PackageManagerName::Npm, "package-lock.json".to_owned())]
    );
    assert_eq!(
        lockfiles(&["npm-shrinkwrap.json"]).into_iter().collect::<Vec<_>>(),
        vec![(PackageManagerName::Npm, "npm-shrinkwrap.json".to_owned())]
    );
    assert!(lockfiles(&["README.md", "deno.lock", "package.json"]).is_empty());
    for files in [["bun.lock", "bun.lockb"], ["package-lock.json", "npm-shrinkwrap.json"]] {
        let info = decide_package_manager(&PackageManagerSignals { lockfiles: lockfiles(&files), ..empty_signals() });
        assert!(info.name.is_some());
        assert_eq!(info.conflict, None);
    }
}

/// ts: the packageManager field decides when there's no lockfile or only its own
#[test]
fn package_manager_field_decides_when_no_lockfile_or_only_its_own() {
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            field: parse_pm_field("pnpm@9.15.0+sha512.abc"),
            ..empty_signals()
        }),
        PackageManagerInfo {
            name: Some(PackageManagerName::Pnpm),
            source: PackageManagerSource::PackageManager,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            field: parse_pm_field("pnpm@9.15.0+sha512.abc"),
            lockfiles: lockfiles(&["pnpm-lock.yaml"]),
            ..empty_signals()
        }),
        PackageManagerInfo {
            name: Some(PackageManagerName::Pnpm),
            source: PackageManagerSource::PackageManager,
            lockfile: Some("pnpm-lock.yaml".to_owned()),
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
}

/// ts: a packageManager field that disagrees with the lockfile is a conflict naming both
#[test]
fn package_manager_field_disagreeing_with_lockfile_is_conflict() {
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            field: parse_pm_field("pnpm@9.15.0"),
            lockfiles: lockfiles(&["package-lock.json"]),
            ..empty_signals()
        }),
        PackageManagerInfo {
            name: None,
            source: PackageManagerSource::PackageManager,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: Some(vec![PackageManagerName::Npm, PackageManagerName::Pnpm]),
            field: Some(PackageManagerName::Pnpm),
            unsupported: None,
            yarn: None,
        }
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            lockfiles: lockfiles(&["yarn.lock", "package-lock.json"]),
            ..empty_signals()
        })
        .field,
        None
    );
}

/// ts: an unknown or malformed packageManager field is ignored
#[test]
fn unknown_or_malformed_package_manager_field_is_ignored() {
    assert_eq!(parse_pm_field("deno@2"), None);
    assert_eq!(parse_package_manager_field(Some(&json!(42))), None);
    assert_eq!(parse_pm_field(""), None);
    assert_eq!(parse_pm_field("pnpm"), Some(ParsedPackageManager { name: PackageManagerName::Pnpm, major: None }));
    assert_eq!(
        parse_pm_field("yarn@4.5.0"),
        Some(ParsedPackageManager { name: PackageManagerName::Yarn, major: Some(4) })
    );
    for malformed in [
        "pnpm@junk",
        "pnpm@",
        "yarn!",
        "npm@11.x",
        "bun 1.2.0",
        "pnpmx",
        "pnpm@9.0.0 extra",
        "pnpm@9.0.0-alpha..1",
        "pnpm@9.0.0-",
        "pnpm@9.0.0-.alpha",
        "pnpm@9.0.0-alpha.",
        "pnpm@9.0.0-01",
        "npm@11.0.0+",
        "npm@11.0.0+sha512..ab",
        "npm@11.0.0+sha512-ab==x",
        "pnpm@09.0.0",
        "pnpm@9",
        "pnpm@9.0",
    ] {
        assert_eq!(parse_pm_field(malformed), None, "{malformed}");
    }
    assert_eq!(
        parse_pm_field("npm@11.11.0+sha512.3f1c0e9a8b"),
        Some(ParsedPackageManager { name: PackageManagerName::Npm, major: Some(11) })
    );
    assert_eq!(
        parse_pm_field("pnpm@10.0.0-rc.1"),
        Some(ParsedPackageManager { name: PackageManagerName::Pnpm, major: Some(10) })
    );
    assert_eq!(
        parse_pm_field("yarn@4.0.0-rc.0.x-1+sha224.9f"),
        Some(ParsedPackageManager { name: PackageManagerName::Yarn, major: Some(4) })
    );
    assert_eq!(
        parse_pm_field("pnpm@10.5.2+sha512-82gRxKrh/eY5U+nNorkTF/cw=="),
        Some(ParsedPackageManager { name: PackageManagerName::Pnpm, major: Some(10) })
    );
    assert_eq!(
        parse_pm_field("yarn@4.6.0+sha224.953c8233f7a92884eee2de69a1b92d1f2ec1655e66d08071ba9a02fa"),
        Some(ParsedPackageManager { name: PackageManagerName::Yarn, major: Some(4) })
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            field: parse_pm_field("pnpm@9.0.0-alpha..1"),
            ..empty_signals()
        })
        .name,
        Some(PackageManagerName::Npm)
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals { field: parse_pm_field("pnpm@junk"), ..empty_signals() }).name,
        Some(PackageManagerName::Npm)
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            field: parse_pm_field("deno@2"),
            lockfiles: lockfiles(&["yarn.lock"]),
            ..empty_signals()
        })
        .name,
        Some(PackageManagerName::Yarn)
    );
}

/// ts: this repository's own Corepack-pinned packageManager is a declaration
#[test]
fn this_repositorys_own_corepack_pinned_package_manager_is_a_declaration() {
    let root_pkg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../package.json");
    let raw: Value = serde_json::from_str(&fs::read_to_string(root_pkg).unwrap()).unwrap();
    let field = raw.get("packageManager").and_then(Value::as_str).unwrap();
    assert!(field.contains("+sha512-"));
    assert_eq!(parse_pm_field(field).map(|f| f.name), Some(PackageManagerName::Npm));
}

/// ts: one manager's lockfile decides the manager
#[test]
fn one_managers_lockfile_decides_the_manager() {
    assert_eq!(
        decide_package_manager(&PackageManagerSignals { lockfiles: lockfiles(&["bun.lock"]), ..empty_signals() }),
        PackageManagerInfo {
            name: Some(PackageManagerName::Bun),
            source: PackageManagerSource::Lockfile,
            lockfile: Some("bun.lock".to_owned()),
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
}

/// ts: lockfiles of two managers give no manager and list the conflict
#[test]
fn lockfiles_of_two_managers_give_no_manager_and_list_conflict() {
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            lockfiles: lockfiles(&["yarn.lock", "package-lock.json"]),
            ..empty_signals()
        }),
        PackageManagerInfo {
            name: None,
            source: PackageManagerSource::Lockfile,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: Some(vec![PackageManagerName::Npm, PackageManagerName::Yarn]),
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
}

/// ts: a conflict with exactly one manager's install marker picks it and keeps the conflict
#[test]
fn conflict_with_one_install_marker_picks_it_and_keeps_conflict() {
    let files = ["package-lock.json", "yarn.lock"];
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            lockfiles: lockfiles(&files),
            installed_markers: markers(&[".yarn-integrity"]),
            yarn_flavour_hints: YarnFlavourHints {
                lock_head: Some("# yarn lockfile v1\n".to_owned()),
                ..Default::default()
            },
            ..empty_signals()
        }),
        PackageManagerInfo {
            name: Some(PackageManagerName::Yarn),
            source: PackageManagerSource::Installed,
            lockfile: Some("yarn.lock".to_owned()),
            lockfile_levels_up: 0,
            conflict: Some(vec![PackageManagerName::Npm, PackageManagerName::Yarn]),
            field: None,
            unsupported: None,
            yarn: Some(YarnFlavour::Classic),
        }
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            lockfiles: lockfiles(&files),
            installed_markers: markers(&[".package-lock.json", ".yarn-integrity"]),
            ..empty_signals()
        })
        .name,
        None
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            lockfiles: lockfiles(&files),
            installed_markers: markers(&[".modules.yaml"]),
            ..empty_signals()
        })
        .name,
        None
    );
}

/// ts: pnpm-workspace.yaml without a lockfile means pnpm
#[test]
fn pnpm_workspace_yaml_without_lockfile_means_pnpm() {
    assert_eq!(
        decide_package_manager(&PackageManagerSignals { pnpm_workspace_file: true, ..empty_signals() }),
        PackageManagerInfo {
            name: Some(PackageManagerName::Pnpm),
            source: PackageManagerSource::WorkspaceFile,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
}

/// ts: a Deno project without an npm-family lockfile has no manager and is marked unsupported
#[test]
fn deno_project_without_npm_lockfile_is_unsupported() {
    assert_eq!(
        decide_package_manager(&PackageManagerSignals { deno_marker: true, ..empty_signals() }),
        PackageManagerInfo {
            name: None,
            source: PackageManagerSource::None,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: Some("deno".to_owned()),
            yarn: None,
        }
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            deno_marker: true,
            lockfiles: lockfiles(&["package-lock.json"]),
            ..empty_signals()
        })
        .name,
        Some(PackageManagerName::Npm)
    );
}

/// ts: no signal means npm with source none and lockfileLevelsUp 0
#[test]
fn no_signal_means_npm_with_source_none_and_levels_up_0() {
    assert_eq!(
        decide_package_manager(&empty_signals()),
        PackageManagerInfo {
            name: Some(PackageManagerName::Npm),
            source: PackageManagerSource::None,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
}

/// ts: an enclosing signal sets source enclosing and lockfileLevelsUp
#[test]
fn enclosing_signal_sets_source_enclosing_and_levels_up() {
    assert_eq!(
        decide_package_manager(&PackageManagerSignals {
            lockfiles: lockfiles(&["pnpm-lock.yaml"]),
            levels_up: 2,
            ..empty_signals()
        }),
        PackageManagerInfo {
            name: Some(PackageManagerName::Pnpm),
            source: PackageManagerSource::Enclosing,
            lockfile: Some("pnpm-lock.yaml".to_owned()),
            lockfile_levels_up: 2,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
    assert_eq!(
        decide_package_manager(&PackageManagerSignals { pnpm_workspace_file: true, levels_up: 1, ..empty_signals() }),
        PackageManagerInfo {
            name: Some(PackageManagerName::Pnpm),
            source: PackageManagerSource::Enclosing,
            lockfile: None,
            lockfile_levels_up: 1,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        }
    );
}

/// ts: the yarn flavour follows the field's major version, then .yarnrc.yml, .pnp.cjs or a non-v1 yarn.lock head
#[test]
fn yarn_flavour_follows_field_major_then_yarnrc_pnp_or_lock_head() {
    let flavour = |field: Option<&str>, yarnrc: bool, pnp: bool, lock_head: Option<&str>| {
        decide_package_manager(&PackageManagerSignals {
            field: field.and_then(parse_pm_field),
            lockfiles: lockfiles(&["yarn.lock"]),
            yarn_flavour_hints: YarnFlavourHints { yarnrc, pnp, lock_head: lock_head.map(str::to_owned) },
            ..empty_signals()
        })
        .yarn
    };
    assert_eq!(flavour(Some("yarn@1.22.22"), true, false, None), Some(YarnFlavour::Classic));
    assert_eq!(flavour(Some("yarn@4.5.0"), false, false, None), Some(YarnFlavour::Berry));
    assert_eq!(flavour(None, true, false, None), Some(YarnFlavour::Berry));
    assert_eq!(flavour(None, false, true, None), Some(YarnFlavour::Berry));
    assert_eq!(
        flavour(
            None,
            false,
            false,
            Some("# This file is generated by running \"yarn install\"\n\n__metadata:\n  version: 8\n")
        ),
        Some(YarnFlavour::Berry)
    );
    assert_eq!(
        flavour(None, false, false, Some("# THIS IS AN AUTOGENERATED FILE.\n# yarn lockfile v1\n")),
        Some(YarnFlavour::Classic)
    );
    assert_eq!(flavour(None, false, false, Some("")), Some(YarnFlavour::Classic));
    assert_eq!(
        decide_package_manager(&PackageManagerSignals { lockfiles: lockfiles(&["pnpm-lock.yaml"]), ..empty_signals() })
            .yarn,
        None
    );
}

/// ts: installCommand gives the frozen install with a lockfile and a plain install without one
#[test]
fn install_command_gives_frozen_with_lockfile_and_plain_without() {
    let mut c1 = pm_info(Some(PackageManagerName::Npm));
    c1.lockfile = Some("package-lock.json".to_owned());
    let mut c2 = pm_info(Some(PackageManagerName::Npm));
    c2.lockfile = Some("npm-shrinkwrap.json".to_owned());
    let mut c3 = pm_info(Some(PackageManagerName::Npm));
    c3.source = PackageManagerSource::None;
    let mut c4 = pm_info(Some(PackageManagerName::Pnpm));
    c4.lockfile = Some("pnpm-lock.yaml".to_owned());
    let mut c5 = pm_info(Some(PackageManagerName::Pnpm));
    c5.source = PackageManagerSource::PackageManager;
    let mut c6 = pm_info(Some(PackageManagerName::Pnpm));
    c6.source = PackageManagerSource::WorkspaceFile;
    let mut c7 = pm_info(Some(PackageManagerName::Yarn));
    c7.lockfile = Some("yarn.lock".to_owned());
    c7.yarn = Some(YarnFlavour::Classic);
    let mut c8 = pm_info(Some(PackageManagerName::Yarn));
    c8.lockfile = Some("yarn.lock".to_owned());
    c8.yarn = Some(YarnFlavour::Berry);
    let mut c9 = pm_info(Some(PackageManagerName::Yarn));
    c9.source = PackageManagerSource::PackageManager;
    c9.yarn = Some(YarnFlavour::Berry);
    let mut c10 = pm_info(Some(PackageManagerName::Bun));
    c10.lockfile = Some("bun.lock".to_owned());
    let mut c11 = pm_info(Some(PackageManagerName::Bun));
    c11.source = PackageManagerSource::PackageManager;
    let mut c12 = pm_info(Some(PackageManagerName::Pnpm));
    c12.source = PackageManagerSource::Enclosing;
    c12.lockfile = Some("pnpm-lock.yaml".to_owned());
    c12.lockfile_levels_up = 2;

    let rows: Vec<(PackageManagerInfo, PackageManagerName, Vec<&str>)> = vec![
        (c1, PackageManagerName::Npm, vec!["ci"]),
        (c2, PackageManagerName::Npm, vec!["ci"]),
        (c3, PackageManagerName::Npm, vec!["install"]),
        (c4, PackageManagerName::Pnpm, vec!["install", "--frozen-lockfile"]),
        (c5, PackageManagerName::Pnpm, vec!["install"]),
        (c6, PackageManagerName::Pnpm, vec!["install"]),
        (c7, PackageManagerName::Yarn, vec!["install", "--frozen-lockfile"]),
        (c8, PackageManagerName::Yarn, vec!["install", "--immutable"]),
        (c9, PackageManagerName::Yarn, vec!["install"]),
        (c10, PackageManagerName::Bun, vec!["install", "--frozen-lockfile"]),
        (c11, PackageManagerName::Bun, vec!["install"]),
        (c12, PackageManagerName::Pnpm, vec!["install", "--frozen-lockfile"]),
    ];
    for (input, command, args) in rows {
        assert_eq!(
            install_command(&input).unwrap(),
            ManagerCommand { command, args: args.into_iter().map(str::to_owned).collect() }
        );
    }
    let mut conflict = pm_info(None);
    conflict.conflict = Some(vec![PackageManagerName::Npm, PackageManagerName::Yarn]);
    assert!(install_command(&conflict).is_err());
}

/// ts: runScriptCommand passes extra arguments the way each manager expects
#[test]
fn run_script_command_passes_extra_arguments_per_manager() {
    let extra = ["--port", "5173"];
    assert_eq!(
        run_cmd(&pm_info(Some(PackageManagerName::Npm)), "dev", &extra).unwrap(),
        ManagerCommand {
            command: PackageManagerName::Npm,
            args: vec!["run".into(), "dev".into(), "--".into(), "--port".into(), "5173".into()]
        }
    );
    assert_eq!(
        run_cmd(&pm_info(Some(PackageManagerName::Pnpm)), "dev", &extra).unwrap(),
        ManagerCommand {
            command: PackageManagerName::Pnpm,
            args: vec!["run".into(), "dev".into(), "--port".into(), "5173".into()]
        }
    );
    let mut yc = pm_info(Some(PackageManagerName::Yarn));
    yc.yarn = Some(YarnFlavour::Classic);
    assert_eq!(
        run_cmd(&yc, "dev", &extra).unwrap(),
        ManagerCommand {
            command: PackageManagerName::Yarn,
            args: vec!["run".into(), "dev".into(), "--port".into(), "5173".into()]
        }
    );
    let mut yb = pm_info(Some(PackageManagerName::Yarn));
    yb.yarn = Some(YarnFlavour::Berry);
    assert_eq!(
        run_cmd(&yb, "dev", &extra).unwrap(),
        ManagerCommand {
            command: PackageManagerName::Yarn,
            args: vec!["run".into(), "dev".into(), "--port".into(), "5173".into()]
        }
    );
    assert_eq!(
        run_cmd(&pm_info(Some(PackageManagerName::Bun)), "dev", &extra).unwrap(),
        ManagerCommand {
            command: PackageManagerName::Bun,
            args: vec!["run".into(), "dev".into(), "--port".into(), "5173".into()]
        }
    );
    assert_eq!(
        run_cmd(&pm_info(Some(PackageManagerName::Npm)), "start", &[]).unwrap(),
        ManagerCommand { command: PackageManagerName::Npm, args: vec!["run".into(), "start".into()] }
    );
}

/// ts: runScriptCommand refuses an unsafe name, a null manager, or an extra argument with a control character
#[test]
fn run_script_command_refuses_unsafe_name_null_manager_or_control_char() {
    assert!(run_cmd(&pm_info(Some(PackageManagerName::Npm)), "--prefix", &[]).is_err());
    assert!(run_cmd(&pm_info(Some(PackageManagerName::Npm)), "dev\nrm", &[]).is_err());
    assert!(run_cmd(&pm_info(Some(PackageManagerName::Npm)), "", &[]).is_err());
    let mut deno = pm_info(None);
    deno.unsupported = Some("deno".to_owned());
    assert!(run_cmd(&deno, "dev", &[]).is_err());
    assert!(run_cmd(&pm_info(Some(PackageManagerName::Pnpm)), "dev", &["--port", "5173\n"]).is_err());
}

/// ts: workspacePatterns reads package.json workspaces in both shapes and pnpm-workspace.yaml packages, splits out ! patterns, and drops absolute and .. patterns
#[test]
fn workspace_patterns_reads_both_shapes_and_splits_excludes_and_drops_unsafe() {
    assert_eq!(
        workspace_patterns(
            Some(&obj(
                json!({ "workspaces": ["apps/*", "./packages/*", "!packages/legacy", "/etc", "../outside", "apps/../..", 42] })
            )),
            None
        ),
        WorkspacePatterns {
            include: vec!["apps/*".into(), "packages/*".into()],
            exclude: vec!["packages/legacy".into()]
        }
    );
    assert_eq!(
        workspace_patterns(Some(&obj(json!({ "workspaces": { "packages": ["apps/*"], "nohoist": ["**/x"] } }))), None),
        WorkspacePatterns { include: vec!["apps/*".into()], exclude: vec![] }
    );
    let pnpm1 = vec!["apps/*".to_owned(), "packages/**".to_owned(), "!**/test/**".to_owned()];
    assert_eq!(
        workspace_patterns(None, Some(&pnpm1)),
        WorkspacePatterns { include: vec!["apps/*".into(), "packages/**".into()], exclude: vec!["**/test/**".into()] }
    );
    let pnpm2 = vec!["apps/*".to_owned(), "tools/web".to_owned()];
    assert_eq!(
        workspace_patterns(Some(&obj(json!({ "workspaces": ["apps/*"] }))), Some(&pnpm2)),
        WorkspacePatterns { include: vec!["apps/*".into(), "tools/web".into()], exclude: vec![] }
    );
    assert_eq!(
        workspace_patterns(Some(&obj(json!({ "workspaces": "apps/*" }))), None),
        WorkspacePatterns { include: vec![], exclude: vec![] }
    );
}

/// ts: matchesWorkspacePattern handles exact paths, one-level stars, a star inside a segment and ** as one level, and ignores braces
#[test]
fn matches_workspace_pattern_handles_exact_stars_and_ignores_braces() {
    for (rel, pat) in [
        ("web", "web"),
        ("apps/web", "apps/web"),
        ("apps/group/web", "apps/group/web"),
        ("apps/web", "apps/*"),
        ("apps/group/web", "apps/group/*"),
        ("apps/admin-app", "apps/*-app"),
        ("packages/ui", "packages/**"),
    ] {
        assert!(matches_workspace_pattern(rel, pat), "{rel} ~ {pat}");
    }
    for (rel, pat) in [
        ("apps/group/web", "apps/*"),
        ("apps/admin", "apps/*-app"),
        ("apps/web", "apps/{web,docs}"),
        ("a/b/c/d", "a/b/c/d"),
        ("apps/web", "*/web"),
        ("apps", "apps/*"),
    ] {
        assert!(!matches_workspace_pattern(rel, pat), "{rel} !~ {pat}");
    }
}

/// ts: designTarget gives single, choose, react-nonweb or none
#[test]
fn design_target_gives_single_choose_react_nonweb_or_none() {
    let detected = |root: &str, kind: AppKind, reason: AppReason| DetectedApp {
        root: root.to_owned(),
        name: None,
        kind,
        reason,
        desktop_shell: None,
        framework: None,
        script: None,
        scripts: vec![],
        uses_react: kind == AppKind::ReactNonweb,
        package_manager: PackageManagerInfo {
            name: Some(PackageManagerName::Npm),
            source: PackageManagerSource::None,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        },
        install_root: ".".to_owned(),
        installed: false,
        mock: None,
    };
    let web = detected("apps/web", AppKind::Web, AppReason::Ok);
    let docs = detected("apps/docs", AppKind::Web, AppReason::Ok);
    let ui = detected("packages/ui", AppKind::ReactNonweb, AppReason::NoWebFramework);
    let root = detected(".", AppKind::None, AppReason::WorkspaceRunner);
    let custom = detected("tools/server", AppKind::None, AppReason::UnknownFramework);

    assert_eq!(
        design_target(&WebAppDetection { apps: vec![root.clone(), web.clone(), ui.clone()], truncated: false }),
        DesignTarget::Single(web.clone())
    );
    assert_eq!(
        design_target(&WebAppDetection {
            apps: vec![root.clone(), docs.clone(), web.clone(), ui.clone()],
            truncated: false
        }),
        DesignTarget::Choose(vec![docs, web.clone()])
    );
    assert_eq!(
        design_target(&WebAppDetection { apps: vec![root.clone(), ui.clone()], truncated: false }),
        DesignTarget::ReactNonweb(vec![ui])
    );
    assert_eq!(
        design_target(&WebAppDetection { apps: vec![root.clone(), custom.clone()], truncated: false }),
        DesignTarget::None(vec![root, custom])
    );
    assert_eq!(design_target(&WebAppDetection { apps: vec![], truncated: false }), DesignTarget::None(vec![]));
    let mut conflicted = web;
    conflicted.package_manager = PackageManagerInfo {
        name: None,
        source: PackageManagerSource::Lockfile,
        lockfile: None,
        lockfile_levels_up: 0,
        conflict: Some(vec![PackageManagerName::Npm, PackageManagerName::Yarn]),
        field: None,
        unsupported: None,
        yarn: None,
    };
    assert_eq!(
        design_target(&WebAppDetection { apps: vec![conflicted.clone()], truncated: false }),
        DesignTarget::Single(conflicted)
    );
}

/// ts: a workspace root counts as web only when its script runs the framework's own dev command
#[test]
fn workspace_root_counts_as_web_only_when_script_runs_framework_dev_command() {
    let root_pkg = |dev: &str| {
        pkg(Some(json!({ "react": "^19.0.0" })), Some(json!({ "vite": "^6.0.0" })), None, Some(json!({ "dev": dev })))
    };
    assert_eq!(classify_package(Some(&root_pkg("vite")), false, true).kind, AppKind::Web);
    let handed = classify_package(Some(&root_pkg("node scripts/dev.js")), false, true);
    assert_eq!((handed.kind, handed.reason), (AppKind::None, AppReason::WorkspaceRunner));
    assert_eq!(classify_package(Some(&root_pkg("node scripts/dev.js")), false, false).kind, AppKind::Web);
}

/// ts: a framework app whose only scripts are production runs is no-dev-script, not React mocks
#[test]
fn framework_app_with_only_production_runs_is_no_dev_script_not_react_mocks() {
    for scripts in
        [json!({ "start": "next start" }), json!({ "start": "next build && next start", "build": "next build" })]
    {
        let res = classify_package(
            Some(&pkg(Some(json!({ "next": "15.0.0", "react": "^19.0.0" })), None, None, Some(scripts))),
            false,
            false,
        );
        assert_eq!((res.kind, res.reason), (AppKind::None, AppReason::NoDevScript));
    }
    let library = classify_package(
        Some(&pkg(
            None,
            Some(json!({ "react": "^19.0.0", "vite": "^6.0.0" })),
            None,
            Some(json!({ "dev": "vite build --watch" })),
        )),
        false,
        false,
    );
    assert_eq!(library.reason, AppReason::NoWebFramework);
    let stories = classify_package(
        Some(&pkg(
            None,
            Some(json!({ "react": "^19.0.0", "vite": "^6.0.0", "storybook": "^8.0.0" })),
            None,
            Some(json!({ "start": "vite preview" })),
        )),
        false,
        false,
    );
    assert_eq!(stories.reason, AppReason::NoWebFramework);
}
