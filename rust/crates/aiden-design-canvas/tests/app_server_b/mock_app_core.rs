//! port-of: main/services/design-canvas/app-server/mock-app-core.test.ts

use std::collections::HashMap;

use aiden_design_canvas::app_server_b::canvas_config::{CanvasConfig, CanvasConfigApp, CanvasConfigInspection};
use aiden_design_canvas::app_server_b::mock_app_core::{
    DesignMockKind, DesignMockOffer, MOCK_FOLDERS, MockConfigFile, MockConfigInput, MockFolderState, exposed_globals,
    guess_ui_root, is_mock_package, mock_config, mock_folder_covered, mock_offer,
};
use aiden_design_canvas::app_server_b::routes_core::scan_ts_tokens;
use aiden_design_canvas::app_server_b::server_core::{
    AppKind, AppReason, DesktopShell, DetectedApp, PackageManagerInfo, PackageManagerSource, WebAppDetection,
    WorkspacePatterns,
};
use aiden_design_core::design_app::{FrameworkId, MockRefusal, PackageManagerName};
use indexmap::IndexMap;
use serde_json::{Value, json};

fn make_app(root: &str, kind: AppKind, reason: AppReason) -> DetectedApp {
    DetectedApp {
        root: root.to_owned(),
        name: None,
        kind,
        reason,
        desktop_shell: None,
        framework: None,
        script: None,
        scripts: Vec::new(),
        uses_react: false,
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
        install_root: root.to_owned(),
        installed: false,
        mock: None,
    }
}

fn free_folders() -> HashMap<String, MockFolderState> {
    MOCK_FOLDERS.iter().map(|&f| (f.to_owned(), MockFolderState::Missing)).collect()
}

fn electron_react() -> DetectedApp {
    let mut a = make_app(".", AppKind::ReactNonweb, AppReason::Desktop);
    a.desktop_shell = Some(DesktopShell::Electron);
    a.uses_react = true;
    a
}

fn tauri_react() -> DetectedApp {
    let mut a = make_app(".", AppKind::ReactNonweb, AppReason::Desktop);
    a.desktop_shell = Some(DesktopShell::Tauri);
    a.uses_react = true;
    a
}

fn expo_app() -> DetectedApp {
    let mut a = make_app("apps/mobile", AppKind::ReactNonweb, AppReason::ReactNative);
    a.uses_react = true;
    a
}

fn electron_vue() -> DetectedApp {
    let mut a = make_app(".", AppKind::None, AppReason::Desktop);
    a.desktop_shell = Some(DesktopShell::Electron);
    a
}

fn web_app() -> DetectedApp {
    let mut a = make_app("apps/web", AppKind::Web, AppReason::Ok);
    a.framework = Some(FrameworkId::Vite);
    a.script = Some("dev".to_owned());
    a
}

fn mock_web_app() -> DetectedApp {
    let mut a = make_app("design-app", AppKind::Web, AppReason::Ok);
    a.framework = Some(FrameworkId::Vite);
    a.script = Some("dev".to_owned());
    a.mock = Some(true);
    a
}

fn ok_config(apps: Vec<CanvasConfigApp>) -> CanvasConfigInspection {
    CanvasConfigInspection::Ok { config: CanvasConfig { version: 1, apps }, raw: aiden_json::Object::new() }
}

fn cfg_app(root: &str, script: Option<&str>, url: Option<&str>) -> CanvasConfigApp {
    CanvasConfigApp {
        root: root.to_owned(),
        script: script.map(str::to_owned),
        design_md: None,
        url: url.map(str::to_owned),
        url_refused: None,
        routes: None,
        params: None,
    }
}

/// ts: mockOffer follows S103's table
#[test]
fn mock_offer_follows_s103s_table() {
    let free = free_folders();
    let empty_pat = WorkspacePatterns::default();
    let run = |apps: Vec<DetectedApp>| {
        mock_offer(&WebAppDetection { apps, truncated: false }, None, &free, &empty_pat, "write")
    };

    assert_eq!(
        run(vec![electron_react()]),
        DesignMockOffer::ReactNonweb {
            folder: "design-app".to_owned(),
            source: ".".to_owned(),
            shell: Some(DesktopShell::Electron),
            react_native: false,
        }
    );
    assert_eq!(
        run(vec![tauri_react()]),
        DesignMockOffer::ReactNonweb {
            folder: "design-app".to_owned(),
            source: ".".to_owned(),
            shell: Some(DesktopShell::Tauri),
            react_native: false,
        }
    );
    assert_eq!(
        run(vec![expo_app()]),
        DesignMockOffer::ReactNonweb {
            folder: "design-app".to_owned(),
            source: "apps/mobile".to_owned(),
            shell: None,
            react_native: true,
        }
    );
    assert_eq!(run(vec![electron_vue()]), DesignMockOffer::Starter { folder: "design-app".to_owned() });
    assert_eq!(run(vec![]), DesignMockOffer::Starter { folder: "design-app".to_owned() });
    assert_eq!(
        run(vec![make_app(".", AppKind::None, AppReason::NoWebFramework)]),
        DesignMockOffer::Starter { folder: "design-app".to_owned() }
    );
    assert_eq!(
        run(vec![make_app(".", AppKind::None, AppReason::NoPackageJson)]),
        DesignMockOffer::Starter { folder: "design-app".to_owned() }
    );

    for (reason, why) in [
        (AppReason::WorkspaceRunner, MockRefusal::WorkspaceRunner),
        (AppReason::UnknownFramework, MockRefusal::UnknownFramework),
        (AppReason::NoDevScript, MockRefusal::NoDevScript),
        (AppReason::InvalidPackageJson, MockRefusal::InvalidPackageJson),
    ] {
        let blocker = make_app("packages/x", AppKind::None, reason);
        assert_eq!(run(vec![electron_react(), blocker]), DesignMockOffer::Refused { why, folder: None });
    }

    assert_eq!(
        run(vec![electron_react(), web_app()]),
        DesignMockOffer::Refused { why: MockRefusal::HasWebApp, folder: None }
    );
    let cfg_script = ok_config(vec![cfg_app("apps/site", Some("dev"), None)]);
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            Some(&cfg_script),
            &free,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::Refused { why: MockRefusal::HasWebApp, folder: None }
    );
    let cfg_url = ok_config(vec![cfg_app("apps/site", None, Some("http://127.0.0.1:3000"))]);
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            Some(&cfg_url),
            &free,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::Refused { why: MockRefusal::HasWebApp, folder: None }
    );
    let cfg_self = ok_config(vec![cfg_app("design-app", Some("dev"), None)]);
    assert!(matches!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            Some(&cfg_self),
            &free,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::ReactNonweb { .. }
    ));

    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: true },
            None,
            &free,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::Refused { why: MockRefusal::Truncated, folder: None }
    );
    let unsup = CanvasConfigInspection::UnsupportedVersion { raw: aiden_json::Object::new() };
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            Some(&unsup),
            &free,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::Refused { why: MockRefusal::UnsupportedConfig, folder: None }
    );
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            None,
            &free,
            &empty_pat,
            "read-only"
        ),
        DesignMockOffer::Refused { why: MockRefusal::ReadOnly, folder: None }
    );
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            None,
            &free,
            &empty_pat,
            "none"
        ),
        DesignMockOffer::Refused { why: MockRefusal::ReadOnly, folder: None }
    );
}

/// ts: the folder is design-app, else the next free one; a mock app is reused; design/ never
#[test]
fn the_folder_is_design_app_else_next_free_and_reused_never_design() {
    let empty_pat = WorkspacePatterns::default();
    let states = |entries: &[(&str, MockFolderState)]| -> HashMap<String, MockFolderState> {
        let mut m = free_folders();
        for &(k, v) in entries {
            m.insert(k.to_owned(), v);
        }
        m
    };

    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            None,
            &states(&[("design-app", MockFolderState::Taken)]),
            &empty_pat,
            "write",
        ),
        DesignMockOffer::ReactNonweb {
            folder: "design-app-2".to_owned(),
            source: ".".to_owned(),
            shell: Some(DesktopShell::Electron),
            react_native: false,
        }
    );
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![], truncated: false },
            None,
            &states(&[("design-app", MockFolderState::Taken), ("design-app-2", MockFolderState::Taken)]),
            &empty_pat,
            "write",
        ),
        DesignMockOffer::Starter { folder: "design-app-3".to_owned() }
    );
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react(), mock_web_app()], truncated: false },
            None,
            &states(&[("design-app", MockFolderState::Mock)]),
            &empty_pat,
            "write",
        ),
        DesignMockOffer::Existing { folder: "design-app".to_owned() }
    );
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![], truncated: false },
            None,
            &states(&[("design-app", MockFolderState::Taken), ("design-app-4", MockFolderState::Mock)]),
            &empty_pat,
            "write",
        ),
        DesignMockOffer::Existing { folder: "design-app-4".to_owned() }
    );
    let all_taken: HashMap<String, MockFolderState> =
        MOCK_FOLDERS.iter().map(|&f| (f.to_owned(), MockFolderState::Taken)).collect();
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            None,
            &all_taken,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::Refused { why: MockRefusal::NoFreeFolder, folder: None }
    );
    assert_eq!(MOCK_FOLDERS.len(), 9);
    assert!(!MOCK_FOLDERS.contains(&"design"));
    let partial: HashMap<String, MockFolderState> =
        [("design-app".to_owned(), MockFolderState::Taken)].into_iter().collect();
    assert_eq!(
        mock_offer(&WebAppDetection { apps: vec![], truncated: false }, None, &partial, &empty_pat, "write"),
        DesignMockOffer::Refused { why: MockRefusal::NoFreeFolder, folder: None }
    );
}

/// ts: a workspace pattern covering the folder refuses
#[test]
fn a_workspace_pattern_covering_the_folder_refuses() {
    let free = free_folders();
    for include in [
        vec!["*"],
        vec!["design-*"],
        vec!["design-app"],
        vec!["**"],
        vec!["**/*"],
        vec!["{apps,design-app}"],
        vec!["*/deep/**/x"],
    ] {
        let patterns =
            WorkspacePatterns { include: include.iter().map(|s| (*s).to_owned()).collect(), exclude: Vec::new() };
        assert!(mock_folder_covered("design-app", &patterns), "{include:?}");
        assert_eq!(
            mock_offer(
                &WebAppDetection { apps: vec![electron_react()], truncated: false },
                None,
                &free,
                &patterns,
                "write"
            ),
            DesignMockOffer::Refused { why: MockRefusal::InWorkspaces, folder: Some("design-app".to_owned()) }
        );
    }
    assert!(!mock_folder_covered(
        "design-app",
        &WorkspacePatterns { include: vec!["packages/*".to_owned()], exclude: vec![] }
    ));
    let excluded = WorkspacePatterns { include: vec!["*".to_owned()], exclude: vec!["design-app".to_owned()] };
    assert!(!mock_folder_covered("design-app", &excluded));
    assert!(mock_folder_covered("design-app-2", &excluded));
    assert!(matches!(
        mock_offer(
            &WebAppDetection { apps: vec![electron_react()], truncated: false },
            None,
            &free,
            &excluded,
            "write"
        ),
        DesignMockOffer::ReactNonweb { .. }
    ));
}

/// ts: real web apps come before an existing mock
#[test]
fn real_web_apps_come_before_an_existing_mock() {
    let mut folders = free_folders();
    folders.insert("design-app".to_owned(), MockFolderState::Mock);
    let empty_pat = WorkspacePatterns::default();
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![web_app(), mock_web_app()], truncated: false },
            None,
            &folders,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::Refused { why: MockRefusal::HasWebApp, folder: None }
    );
    assert_eq!(
        mock_offer(
            &WebAppDetection { apps: vec![mock_web_app()], truncated: false },
            None,
            &folders,
            &empty_pat,
            "write"
        ),
        DesignMockOffer::Existing { folder: "design-app".to_owned() }
    );
}

/// ts: isMockPackage needs aiden.designApp exactly 1
#[test]
fn is_mock_package_needs_aiden_design_app_exactly_1() {
    let obj = |v: Value| match v {
        Value::Object(m) => m,
        _ => panic!("expected object"),
    };
    assert!(is_mock_package(Some(&obj(json!({ "aiden": { "designApp": 1 } })))));
    for aiden in [
        json!({ "designApp": "1" }),
        json!({ "designApp": 2 }),
        json!({ "designApp": true }),
        json!({}),
        json!([1]),
        Value::Null,
        json!(1),
    ] {
        assert!(!is_mock_package(Some(&obj(json!({ "aiden": aiden })))));
    }
    assert!(!is_mock_package(Some(&obj(json!({})))));
    assert!(!is_mock_package(None));
}

/// ts: guessUiRoot takes the first folder with JSX
#[test]
fn guess_ui_root_takes_the_first_folder_with_jsx() {
    let jsx = |folders: &[&str]| -> HashMap<String, bool> { folders.iter().map(|&f| (f.to_owned(), true)).collect() };
    assert_eq!(guess_ui_root(".", &jsx(&["src", "src/renderer"])).as_deref(), Some("src/renderer"));
    assert_eq!(guess_ui_root(".", &jsx(&["src", "renderer"])).as_deref(), Some("renderer"));
    assert_eq!(guess_ui_root(".", &jsx(&["src"])).as_deref(), Some("src"));
    assert_eq!(guess_ui_root("apps/desktop", &jsx(&["apps/desktop/src/ui"])).as_deref(), Some("apps/desktop/src/ui"));
    let mixed: HashMap<String, bool> =
        [("src/renderer".to_owned(), false), ("src".to_owned(), true)].into_iter().collect();
    assert_eq!(guess_ui_root(".", &mixed).as_deref(), Some("src"));
    assert_eq!(guess_ui_root(".", &jsx(&[])), None);
}

/// ts: guessUiRoot skips folders an alias couldn't name
#[test]
fn guess_ui_root_skips_folders_an_alias_couldnt_name() {
    let one = |k: &str| -> HashMap<String, bool> { [(k.to_owned(), true)].into_iter().collect() };
    assert_eq!(guess_ui_root(".ssh", &one(".ssh/src")), None);
    assert_eq!(guess_ui_root("node_modules/pkg", &one("node_modules/pkg/src")), None);
    assert_eq!(guess_ui_root("packages/.hidden", &one("packages/.hidden/src/renderer")), None);
    assert_eq!(guess_ui_root("secrets", &one("secrets/src")), None);
}

/// ts: exposedGlobals reads exposeInMainWorld's first string argument
#[test]
fn exposed_globals_reads_expose_in_main_worlds_first_string_argument() {
    let tokens = |text: &str| scan_ts_tokens(text, None, false).unwrap();
    assert_eq!(
        exposed_globals(&tokens(
            "import { contextBridge } from \"electron\";\ncontextBridge.exposeInMainWorld(\"api\", { ping: () => 1 });\nexposeInMainWorld('electron', handlers);"
        )),
        vec!["api", "electron"]
    );
    assert!(exposed_globals(&tokens("contextBridge.exposeInMainWorld(name, {});")).is_empty());
    assert!(exposed_globals(&tokens("contextBridge.exposeInMainWorld(`api`, {});")).is_empty());
    assert!(
        exposed_globals(&tokens("// contextBridge.exposeInMainWorld(\"api\", {});\n/* exposeInMainWorld(\"b\", x) */"))
            .is_empty()
    );
    assert!(exposed_globals(&tokens("foo.exposeInMainWorldX(\"api\", {});")).is_empty());
    assert!(exposed_globals(&tokens("contextBridge.exposeInMainWorld(\"not an id\", {});")).is_empty());
    assert_eq!(
        exposed_globals(&tokens("a.exposeInMainWorld(\"api\", 1); b.exposeInMainWorld(\"api\", 2);")),
        vec!["api"]
    );
    let many =
        (0..30).map(|i| format!("contextBridge.exposeInMainWorld(\"g{i}\", {{}});")).collect::<Vec<_>>().join("\n");
    assert_eq!(exposed_globals(&tokens(&many)).len(), 20);
}

/// ts: mockConfig writes the alias, the shell's stubs and the globals
#[test]
fn mock_config_writes_the_alias_the_shells_stubs_and_the_globals() {
    let globals = vec!["api".to_owned()];
    let mut expected_aliases = IndexMap::new();
    expected_aliases.insert("@app".to_owned(), "src/renderer".to_owned());
    let mut expected_stubs = IndexMap::new();
    expected_stubs.insert("electron".to_owned(), "src/stubs/electron.ts".to_owned());
    expected_stubs.insert("@electron/remote".to_owned(), "src/stubs/electron.ts".to_owned());
    assert_eq!(
        mock_config(MockConfigInput {
            kind: DesignMockKind::ReactNonweb,
            source: Some("."),
            ui_root: Some("src/renderer"),
            shell: Some(DesktopShell::Electron),
            globals: &globals,
        }),
        MockConfigFile {
            version: 1,
            kind: DesignMockKind::ReactNonweb,
            source: Some(".".to_owned()),
            aliases: expected_aliases,
            stubs: expected_stubs,
            globals: vec!["api".to_owned()],
        }
    );

    let tauri = mock_config(MockConfigInput {
        kind: DesignMockKind::ReactNonweb,
        source: Some("apps/desk"),
        ui_root: Some("apps/desk/src"),
        shell: Some(DesktopShell::Tauri),
        globals: &[],
    });
    assert_eq!(tauri.stubs.get("@tauri-apps/api").map(String::as_str), Some("src/stubs/tauri.ts"));
    assert_eq!(tauri.stubs.len(), 1);

    let native = mock_config(MockConfigInput {
        kind: DesignMockKind::ReactNonweb,
        source: Some("apps/mobile"),
        ui_root: Some("apps/mobile/src"),
        shell: None,
        globals: &[],
    });
    assert!(native.stubs.is_empty());
    assert_eq!(native.aliases.get("@app").map(String::as_str), Some("apps/mobile/src"));

    let starter = mock_config(MockConfigInput {
        kind: DesignMockKind::Starter,
        source: None,
        ui_root: None,
        shell: None,
        globals: &[],
    });
    assert_eq!(
        starter,
        MockConfigFile {
            version: 1,
            kind: DesignMockKind::Starter,
            source: None,
            aliases: IndexMap::new(),
            stubs: IndexMap::new(),
            globals: Vec::new(),
        }
    );
}
