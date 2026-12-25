//! port-of: main/services/design-canvas/components/board-runtime.test.ts

use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use aiden_core::EnvSnapshot;
use aiden_design_canvas::components::board_runtime::{
    BoardAppSupport, BoardRuntimeDeps, BoardRuntimeEnv, BoardRuntimeReady, BoardRuntimeResult, DesignNodeResolution,
    ViteFamilySupport, check_node_satisfies_vite_engines, is_vite_family_app, resolve_board_app_support,
    resolve_board_runner_path, resolve_board_runtime,
};
use aiden_design_canvas::components::board_runtime_install::{
    BundledNpmRunInput, BundledNpmRunResult, BundledRuntimeInstallResult, BundledRuntimeReadyResult,
    InstallBundledBoardRuntimeInput, PruneBundledRuntimesInput, bundled_runtime_dir, bundled_runtime_root,
    cancel_all_runtime_installs, default_run_bundled_npm_ci, e2e_design_board_node_modules,
    install_bundled_board_runtime, is_bundled_runtime_ready, is_pid_dead, prune_bundled_board_runtimes,
    read_bundled_runner_spec,
};
use aiden_design_canvas::components::common::{
    BoardPackageManagerInfo, BoardPackageManagerSource, CancellationToken, DetectedBoardApp, epoch_ms,
};
use aiden_design_core::design_app::{DesignAppProblem, FrameworkId, PackageManagerName};
use tokio::sync::oneshot;

fn capture_env() -> BTreeMap<String, String> {
    EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn repo_runner_dir() -> PathBuf {
    repo_root().join("resources").join("design-board-runner")
}

fn repo_node_modules() -> PathBuf {
    repo_root().join("node_modules")
}

fn app_stub() -> DetectedBoardApp {
    DetectedBoardApp {
        root: ".".to_owned(),
        install_root: ".".to_owned(),
        framework: Some(FrameworkId::Vite),
        script: Some("dev".to_owned()),
        scripts: vec!["dev".to_owned()],
        uses_react: true,
        installed: true,
        mock: false,
        package_manager: BoardPackageManagerInfo::default(),
    }
}

/// ts: isViteFamilyApp requires Vite-family framework + vite.config.* (or mock: true) + usesReact (M4, m-A)
#[test]
fn is_vite_family_app_requires_vite_family_framework_and_vite_config_and_uses_react() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    for fw in [
        FrameworkId::Remix,
        FrameworkId::TanstackStart,
        FrameworkId::Remix3,
        FrameworkId::Next,
        FrameworkId::CreateReactApp,
        FrameworkId::Gatsby,
    ] {
        let mut app = app_stub();
        app.framework = Some(fw);
        assert_eq!(is_vite_family_app(ws, &app), ViteFamilySupport::NotSupported);
    }

    let mut non_react = app_stub();
    non_react.uses_react = false;
    assert_eq!(is_vite_family_app(ws, &non_react), ViteFamilySupport::NotReact);

    let mut mock_app = app_stub();
    mock_app.mock = true;
    assert_eq!(is_vite_family_app(ws, &mock_app), ViteFamilySupport::Ok);

    std::fs::write(ws.join("vite.config.ts"), "export default {};\n").unwrap();
    for fw in [
        FrameworkId::Vite,
        FrameworkId::TanstackRouter,
        FrameworkId::ReactRouter,
        FrameworkId::Remix,
        FrameworkId::TanstackStart,
    ] {
        let mut app = app_stub();
        app.framework = Some(fw);
        assert_eq!(is_vite_family_app(ws, &app), ViteFamilySupport::Ok, "{fw:?}");
    }
    let mut next_app = app_stub();
    next_app.framework = Some(FrameworkId::Next);
    assert_eq!(is_vite_family_app(ws, &next_app), ViteFamilySupport::NotSupported);
    let mut remix3_app = app_stub();
    remix3_app.framework = Some(FrameworkId::Remix3);
    assert_eq!(is_vite_family_app(ws, &remix3_app), ViteFamilySupport::NotSupported);
}

/// ts: resolves vite & react upward stopping at workspaceReal; accepts symlinked node_modules inside workspace; refuses hoisted above workspace (M-B, S407)
#[test]
fn resolves_vite_and_react_upward_stopping_at_workspace_real_accepts_symlinked_node_modules() {
    let parent_tmp = tempfile::tempdir().unwrap();
    let ext_tmp = tempfile::tempdir().unwrap();
    let parent = parent_tmp.path();
    let external = ext_tmp.path();

    let make_pkgs = |nm_dir: &Path, vite_ver: &str, react_ver: &str, engines_node: &str| {
        std::fs::create_dir_all(nm_dir.join("vite").join("dist").join("node")).unwrap();
        std::fs::create_dir_all(nm_dir.join("react")).unwrap();
        std::fs::write(
            nm_dir.join("vite").join("package.json"),
            serde_json::json!({
                "name": "vite",
                "version": vite_ver,
                "main": "dist/node/index.js",
                "engines": { "node": engines_node }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(nm_dir.join("vite").join("dist").join("node").join("index.js"), "export {};\n").unwrap();
        std::fs::write(
            nm_dir.join("react").join("package.json"),
            serde_json::json!({ "name": "react", "version": react_ver }).to_string(),
        )
        .unwrap();
    };

    make_pkgs(&parent.join("node_modules"), "8.3.5", "19.2.7", "^20.19.0 || >=22.12.0");
    let ws = parent.join("apps").join("web");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("vite.config.ts"), "export default {};\n").unwrap();

    let node_deps = BoardRuntimeDeps {
        resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
            node: PathBuf::from("/usr/local/bin/node"),
            version: "22.23.4".to_owned(),
        })),
        ..BoardRuntimeDeps::default()
    };

    let above_res = resolve_board_runtime(&ws, &app_stub(), &node_deps);
    assert_eq!(
        above_res,
        BoardRuntimeResult::Err(DesignAppProblem::NotInstalled { hint: Some("open-repo-root".to_owned()) })
    );

    make_pkgs(&external.join("nm"), "8.3.5", "19.2.7", "^20.19.0 || >=22.12.0");
    symlink(external.join("nm"), ws.join("node_modules")).unwrap();
    let link_res = resolve_board_runtime(&ws, &app_stub(), &node_deps);
    let BoardRuntimeResult::Ok(BoardRuntimeReady::AppVite { vite_major, react_major, node, .. }) = link_res else {
        panic!("expected AppVite ok, got {link_res:?}");
    };
    assert_eq!(vite_major, 8);
    assert_eq!(react_major, 19);
    assert_eq!(node, PathBuf::from("/usr/local/bin/node"));
}

/// ts: enforces Vite 5-8, React >= 18, and Node engines.node without requiring a package manager (M4, M10, m-C)
#[test]
fn enforces_vite_5_8_react_18_and_node_engines_without_package_manager() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::write(ws.join("vite.config.ts"), "export default {};\n").unwrap();
    std::fs::create_dir_all(ws.join("node_modules").join("vite").join("dist").join("node")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules").join("react")).unwrap();
    std::fs::write(ws.join("node_modules").join("vite").join("dist").join("node").join("index.js"), "export {};\n")
        .unwrap();

    let write_vers = |vite_ver: &str, react_ver: &str, engines_node: &str| {
        std::fs::write(
            ws.join("node_modules").join("vite").join("package.json"),
            serde_json::json!({
                "name": "vite",
                "version": vite_ver,
                "main": "dist/node/index.js",
                "engines": { "node": engines_node }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            ws.join("node_modules").join("react").join("package.json"),
            serde_json::json!({ "name": "react", "version": react_ver }).to_string(),
        )
        .unwrap();
    };

    let ok_node = BoardRuntimeDeps {
        resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
            node: PathBuf::from("/bin/node"),
            version: "22.23.4".to_owned(),
        })),
        ..BoardRuntimeDeps::default()
    };
    let mut pnpm_app = app_stub();
    pnpm_app.package_manager = BoardPackageManagerInfo {
        name: None,
        source: BoardPackageManagerSource::None,
        lockfile: None,
        lockfile_levels_up: 0,
        conflict: Some(vec![PackageManagerName::Npm, PackageManagerName::Pnpm]),
        field: None,
        unsupported: None,
    };

    write_vers("4.5.3", "19.2.7", "^20.19.0 || >=22.12.0");
    assert_eq!(
        resolve_board_runtime(ws, &pnpm_app, &ok_node),
        BoardRuntimeResult::Err(DesignAppProblem::BoardViteUnsupported { found: Some("4.5.3".to_owned()) })
    );

    write_vers("9.0.0", "19.2.7", "^20.19.0 || >=22.12.0");
    assert_eq!(
        resolve_board_runtime(ws, &pnpm_app, &ok_node),
        BoardRuntimeResult::Err(DesignAppProblem::BoardViteUnsupported { found: Some("9.0.0".to_owned()) })
    );

    write_vers("8.3.5", "17.0.2", "^20.19.0 || >=22.12.0");
    assert_eq!(
        resolve_board_runtime(ws, &pnpm_app, &ok_node),
        BoardRuntimeResult::Err(DesignAppProblem::BoardReactUnsupported { found: Some("17.0.2".to_owned()) })
    );

    write_vers("8.3.5", "19.2.7", "^20.19.0 || >=22.12.0");
    let old_node = BoardRuntimeDeps {
        resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
            node: PathBuf::from("/bin/node"),
            version: "22.10.0".to_owned(),
        })),
        ..BoardRuntimeDeps::default()
    };
    assert_eq!(
        resolve_board_runtime(ws, &pnpm_app, &old_node),
        BoardRuntimeResult::Err(DesignAppProblem::NodeTooOld {
            required: "^20.19.0 || >=22.12.0".to_owned(),
            found: "22.10.0".to_owned(),
        })
    );

    let no_node = BoardRuntimeDeps {
        resolve_node: Some(Arc::new(|| DesignNodeResolution::NodeMissing)),
        ..BoardRuntimeDeps::default()
    };
    assert_eq!(resolve_board_runtime(ws, &pnpm_app, &no_node), BoardRuntimeResult::Err(DesignAppProblem::NodeMissing));

    for v in ["5.4.19", "6.3.5", "7.0.6", "8.3.5"] {
        write_vers(v, "18.3.1", "^20.19.0 || >=22.12.0");
        assert!(matches!(resolve_board_runtime(ws, &pnpm_app, &ok_node), BoardRuntimeResult::Ok(_)), "{v}");
    }

    assert!(check_node_satisfies_vite_engines("22.12.0", Some("^20.19.0 || >=22.12.0")));
    assert!(!check_node_satisfies_vite_engines("22.11.9", Some("^20.19.0 || >=22.12.0")));
    assert!(check_node_satisfies_vite_engines("22.0.0", Some("^18.0.0 || >=20.0.0")));
}

/// ts: resolveBoardRunnerPath picks app.asar.unpacked when packaged and build/main when unpackaged
#[test]
fn resolve_board_runner_path_picks_asar_unpacked_when_packaged_and_build_main_when_unpackaged() {
    assert_eq!(
        resolve_board_runner_path(true, Path::new("/Applications/Aiden.app/Contents/Resources"), Path::new("/ignored")),
        PathBuf::from(
            "/Applications/Aiden.app/Contents/Resources/app.asar.unpacked/build/main/design-board-runner.mjs"
        )
    );
    assert_eq!(
        resolve_board_runner_path(false, Path::new("/ignored"), Path::new("/repo")),
        PathBuf::from("/repo/build/main/design-board-runner.mjs")
    );
}

/// ts: Main m1: AIDEN_E2E_DESIGN_NODE_MISSING is honored unpackaged and ignored when isPackaged: true
#[test]
fn e2e_design_node_missing_honored_unpackaged_and_ignored_when_packaged() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::write(ws.join("vite.config.ts"), "export default {};\n").unwrap();
    std::fs::create_dir_all(ws.join("node_modules").join("vite").join("dist").join("node")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules").join("react")).unwrap();
    std::fs::write(
        ws.join("node_modules").join("vite").join("package.json"),
        serde_json::json!({
            "name": "vite",
            "version": "8.3.5",
            "main": "dist/node/index.js",
            "engines": { "node": ">=20.0.0" }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(ws.join("node_modules").join("vite").join("dist").join("node").join("index.js"), "export {};\n")
        .unwrap();
    std::fs::write(
        ws.join("node_modules").join("react").join("package.json"),
        serde_json::json!({ "name": "react", "version": "19.2.7" }).to_string(),
    )
    .unwrap();

    let mut env_with_hook: BTreeMap<String, String> = capture_env();
    env_with_hook.insert("AIDEN_E2E_DESIGN_NODE_MISSING".to_owned(), "1".to_owned());

    let unpackaged = resolve_board_runtime(
        ws,
        &app_stub(),
        &BoardRuntimeDeps {
            runtime: Some(BoardRuntimeEnv {
                is_packaged: false,
                env: env_with_hook.clone(),
                ..BoardRuntimeEnv::default()
            }),
            ..BoardRuntimeDeps::default()
        },
    );
    assert_eq!(unpackaged, BoardRuntimeResult::Err(DesignAppProblem::NodeMissing));

    let packaged = resolve_board_runtime(
        ws,
        &app_stub(),
        &BoardRuntimeDeps {
            runtime: Some(BoardRuntimeEnv { is_packaged: true, env: env_with_hook, ..BoardRuntimeEnv::default() }),
            ..BoardRuntimeDeps::default()
        },
    );
    assert!(matches!(packaged, BoardRuntimeResult::Ok(_)), "packaged build must ignore AIDEN_E2E_DESIGN_NODE_MISSING");
}

/// ts: 6b resolveBoardAppSupport & resolveBoardRuntime support Next.js with confined react/react-dom, lockfile engines.node, and npm checks
#[test]
fn resolve_board_app_support_and_runtime_support_next_js_with_confined_react_and_npm_checks() {
    let root_tmp = tempfile::tempdir().unwrap();
    let ws = root_tmp.path().join("ws");
    let user_data = root_tmp.path().join("userData");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&user_data).unwrap();

    let mut next_app = app_stub();
    next_app.framework = Some(FrameworkId::Next);
    assert_eq!(resolve_board_app_support(&ws, &next_app), BoardAppSupport::BundledVite);

    for fw in [FrameworkId::CreateReactApp, FrameworkId::Gatsby, FrameworkId::Remix3] {
        let mut a = app_stub();
        a.framework = Some(fw);
        assert_eq!(resolve_board_app_support(&ws, &a), BoardAppSupport::NotSupported);
    }
    let mut next_no_react = next_app.clone();
    next_no_react.uses_react = false;
    assert_eq!(resolve_board_app_support(&ws, &next_no_react), BoardAppSupport::NotReact);

    let missing = resolve_board_runtime(
        &ws,
        &next_app,
        &BoardRuntimeDeps {
            user_data_dir: Some(user_data.clone()),
            runner_dir: Some(repo_runner_dir()),
            resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
                node: PathBuf::from("/usr/local/bin/node"),
                version: "22.23.4".to_owned(),
            })),
            ..BoardRuntimeDeps::default()
        },
    );
    assert_eq!(missing, BoardRuntimeResult::Err(DesignAppProblem::NotInstalled { hint: None }));

    std::fs::create_dir_all(ws.join("node_modules").join("react")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules").join("react-dom")).unwrap();
    std::fs::write(
        ws.join("node_modules").join("react").join("package.json"),
        serde_json::json!({ "name": "react", "version": "17.0.2" }).to_string(),
    )
    .unwrap();
    std::fs::write(
        ws.join("node_modules").join("react-dom").join("package.json"),
        serde_json::json!({ "name": "react-dom", "version": "17.0.2" }).to_string(),
    )
    .unwrap();
    let old_react = resolve_board_runtime(
        &ws,
        &next_app,
        &BoardRuntimeDeps {
            user_data_dir: Some(user_data.clone()),
            runner_dir: Some(repo_runner_dir()),
            resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
                node: PathBuf::from("/usr/local/bin/node"),
                version: "22.23.4".to_owned(),
            })),
            ..BoardRuntimeDeps::default()
        },
    );
    assert_eq!(
        old_react,
        BoardRuntimeResult::Err(DesignAppProblem::BoardReactUnsupported { found: Some("17.0.2".to_owned()) })
    );

    std::fs::write(
        ws.join("node_modules").join("react").join("package.json"),
        serde_json::json!({ "name": "react", "version": "19.0.0" }).to_string(),
    )
    .unwrap();
    std::fs::write(
        ws.join("node_modules").join("react-dom").join("package.json"),
        serde_json::json!({ "name": "react-dom", "version": "19.0.0" }).to_string(),
    )
    .unwrap();
    let old_node = resolve_board_runtime(
        &ws,
        &next_app,
        &BoardRuntimeDeps {
            user_data_dir: Some(user_data.clone()),
            runner_dir: Some(repo_runner_dir()),
            resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
                node: PathBuf::from("/usr/local/bin/node"),
                version: "22.10.0".to_owned(),
            })),
            ..BoardRuntimeDeps::default()
        },
    );
    assert!(matches!(old_node, BoardRuntimeResult::Err(DesignAppProblem::NodeTooOld { .. })));

    let no_npm = resolve_board_runtime(
        &ws,
        &next_app,
        &BoardRuntimeDeps {
            user_data_dir: Some(user_data.clone()),
            runner_dir: Some(repo_runner_dir()),
            runtime: Some(BoardRuntimeEnv { is_packaged: false, env: BTreeMap::new(), ..BoardRuntimeEnv::default() }),
            resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
                node: PathBuf::from("/usr/local/bin/node"),
                version: "22.23.4".to_owned(),
            })),
            resolve_npm: Some(Arc::new(|_| None)),
        },
    );
    assert_eq!(no_npm, BoardRuntimeResult::Err(DesignAppProblem::ManagerMissing { manager: PackageManagerName::Npm }));

    let ready = resolve_board_runtime(
        &ws,
        &next_app,
        &BoardRuntimeDeps {
            user_data_dir: Some(user_data),
            runner_dir: Some(repo_runner_dir()),
            runtime: Some(BoardRuntimeEnv { is_packaged: false, env: BTreeMap::new(), ..BoardRuntimeEnv::default() }),
            resolve_node: Some(Arc::new(|| DesignNodeResolution::Ok {
                node: PathBuf::from("/usr/local/bin/node"),
                version: "22.23.4".to_owned(),
            })),
            resolve_npm: Some(Arc::new(|_| Some(PathBuf::from("/usr/local/bin/npm")))),
        },
    );
    let BoardRuntimeResult::Ok(BoardRuntimeReady::BundledVite { needs_install, npm, spec, .. }) = ready else {
        panic!("expected bundled-vite ready result, got {ready:?}");
    };
    assert!(needs_install);
    assert_eq!(npm, Some(PathBuf::from("/usr/local/bin/npm")));
    assert_eq!(spec.vite_version, "8.3.5");
}

/// ts: 6b M3 & m10: e2eDesignBoardNodeModules ignored when packaged; isBundledRuntimeReady rejects symlinked node_modules, e2e stamps, and version mismatch when packaged
#[tokio::test]
async fn e2e_node_modules_ignored_packaged_and_ready_rejects_symlinks_e2e_stamps_and_version_mismatch() {
    let root_tmp = tempfile::tempdir().unwrap();
    let spec = read_bundled_runner_spec(&repo_runner_dir()).unwrap();
    assert_eq!(spec.vite_version, "8.3.5");
    assert_eq!(spec.plugin_react_version, "6.0.3");
    assert!(spec.engines_node.as_deref().is_some_and(|s| s.contains("22.12.0")));

    let repo_nm = repo_node_modules();
    let mut env = BTreeMap::new();
    env.insert("AIDEN_E2E_DESIGN_BOARD_NODE_MODULES".to_owned(), repo_nm.to_string_lossy().into_owned());
    assert_eq!(e2e_design_board_node_modules(true, &env), None);
    assert_eq!(e2e_design_board_node_modules(false, &env), Some(repo_nm.clone()));

    let user_data = root_tmp.path().join("userData");
    let e2e_res = install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: user_data.clone(),
        spec: spec.clone(),
        is_packaged: false,
        npm: None,
        env: BTreeMap::new(),
        e2e_node_modules: Some(repo_nm),
        signal: None,
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: None,
        await_prune_for_test: false,
        on_settled_for_test: None,
    })
    .await;
    let BundledRuntimeInstallResult::Ok { runtime_dir, .. } = e2e_res else {
        panic!("expected e2e install ok, got {e2e_res:?}");
    };
    assert_eq!(runtime_dir, bundled_runtime_dir(&user_data, &spec.lock_hash, true));
    assert!(matches!(is_bundled_runtime_ready(&runtime_dir, &spec, false), BundledRuntimeReadyResult::Ready(_)));
    assert_eq!(
        is_bundled_runtime_ready(&runtime_dir, &spec, true),
        BundledRuntimeReadyResult::NotReady,
        "packaged build must refuse e2e stamp & symlinked node_modules"
    );

    let real_rt = bundled_runtime_dir(&user_data, &spec.lock_hash, false);
    std::fs::create_dir_all(real_rt.join("node_modules").join("vite").join("dist").join("node")).unwrap();
    std::fs::create_dir_all(real_rt.join("node_modules").join("@vitejs").join("plugin-react").join("dist")).unwrap();
    std::fs::write(
        real_rt.join("node_modules").join("vite").join("dist").join("node").join("index.js"),
        "export {};\n",
    )
    .unwrap();
    std::fs::write(
        real_rt.join("node_modules").join("@vitejs").join("plugin-react").join("dist").join("index.js"),
        "export default () => [];\n",
    )
    .unwrap();
    std::fs::write(
        real_rt.join("node_modules").join("vite").join("package.json"),
        serde_json::json!({ "name": "vite", "version": spec.vite_version, "main": "dist/node/index.js" }).to_string(),
    )
    .unwrap();
    std::fs::write(
        real_rt.join("node_modules").join("@vitejs").join("plugin-react").join("package.json"),
        serde_json::json!({
            "name": "@vitejs/plugin-react",
            "version": spec.plugin_react_version,
            "main": "dist/index.js"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        real_rt.join(".aiden-runtime-complete.json"),
        serde_json::json!({ "version": 1, "lockHash": spec.lock_hash, "source": "npm" }).to_string(),
    )
    .unwrap();
    assert!(matches!(is_bundled_runtime_ready(&real_rt, &spec, true), BundledRuntimeReadyResult::Ready(_)));

    std::fs::write(
        real_rt.join("node_modules").join("vite").join("package.json"),
        serde_json::json!({ "name": "vite", "version": "7.0.0", "main": "dist/node/index.js" }).to_string(),
    )
    .unwrap();
    assert_eq!(is_bundled_runtime_ready(&real_rt, &spec, true), BundledRuntimeReadyResult::NotReady);
}

/// ts: 6b M4 & m-r2-3: shared install isolates waiter abort, kills child when all waiters abort, and starts fresh after failure
#[tokio::test]
async fn shared_install_isolates_waiter_abort_kills_when_all_abort_and_retries_fresh_after_failure() {
    let root_tmp = tempfile::tempdir().unwrap();
    let spec = read_bundled_runner_spec(&repo_runner_dir()).unwrap();

    let materialize_fake = |cwd: &Path, vite_ver: &str, plugin_ver: &str| {
        std::fs::create_dir_all(cwd.join("node_modules").join("vite").join("dist").join("node")).unwrap();
        std::fs::create_dir_all(cwd.join("node_modules").join("@vitejs").join("plugin-react").join("dist")).unwrap();
        std::fs::write(
            cwd.join("node_modules").join("vite").join("dist").join("node").join("index.js"),
            "export {};\n",
        )
        .unwrap();
        std::fs::write(
            cwd.join("node_modules").join("@vitejs").join("plugin-react").join("dist").join("index.js"),
            "export default () => [];\n",
        )
        .unwrap();
        std::fs::write(
            cwd.join("node_modules").join("vite").join("package.json"),
            serde_json::json!({ "name": "vite", "version": vite_ver, "main": "dist/node/index.js" }).to_string(),
        )
        .unwrap();
        std::fs::write(
            cwd.join("node_modules").join("@vitejs").join("plugin-react").join("package.json"),
            serde_json::json!({ "name": "@vitejs/plugin-react", "version": plugin_ver, "main": "dist/index.js" })
                .to_string(),
        )
        .unwrap();
    };

    let ud1 = root_tmp.path().join("ud1");
    let runner_calls = Arc::new(AtomicUsize::new(0));
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let release_rx = Arc::new(Mutex::new(Some(release_rx)));
    let (entered_tx, entered_rx) = oneshot::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));

    let c1 = CancellationToken::new();
    let c2 = CancellationToken::new();
    let rc = Arc::clone(&runner_calls);
    let rrx = Arc::clone(&release_rx);
    let etx = Arc::clone(&entered_tx);
    let vite_ver = spec.vite_version.clone();
    let plugin_ver = spec.plugin_react_version.clone();
    let mock_runner = Arc::new(move |run: BundledNpmRunInput| {
        let rc = Arc::clone(&rc);
        let rrx = Arc::clone(&rrx);
        let etx = Arc::clone(&etx);
        let vite_ver = vite_ver.clone();
        let plugin_ver = plugin_ver.clone();
        Box::pin(async move {
            rc.fetch_add(1, Ordering::SeqCst);
            if let Some(tx) = etx.lock().unwrap().take() {
                let _ignored = tx.send(());
            }
            let rx = rrx.lock().unwrap().take();
            if let Some(rx) = rx {
                let _ignored = rx.await;
            }
            if run.signal.is_cancelled() {
                return BundledNpmRunResult::Interrupted;
            }
            materialize_fake(&run.cwd, &vite_ver, &plugin_ver);
            BundledNpmRunResult::Ok
        }) as std::pin::Pin<Box<dyn std::future::Future<Output = BundledNpmRunResult> + Send>>
    });

    let p1 = tokio::spawn(install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud1.clone(),
        spec: spec.clone(),
        is_packaged: true,
        npm: Some(PathBuf::from("/usr/local/bin/npm")),
        env: BTreeMap::new(),
        e2e_node_modules: None,
        signal: Some(c1.clone()),
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: Some(mock_runner.clone()),
        await_prune_for_test: false,
        on_settled_for_test: None,
    }));
    let p2 = tokio::spawn(install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud1,
        spec: spec.clone(),
        is_packaged: true,
        npm: Some(PathBuf::from("/usr/local/bin/npm")),
        env: BTreeMap::new(),
        e2e_node_modules: None,
        signal: Some(c2),
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: Some(mock_runner),
        await_prune_for_test: false,
        on_settled_for_test: None,
    }));

    let _ignored = entered_rx.await;
    c1.cancel();
    assert_eq!(p1.await.unwrap(), BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted));
    let _ignored = release_tx.send(());
    assert!(
        matches!(p2.await.unwrap(), BundledRuntimeInstallResult::Ok { .. }),
        "second waiter still succeeds after first waiter aborts"
    );
    assert_eq!(runner_calls.load(Ordering::SeqCst), 1, "both waiters shared a single install run");

    // All waiters abort -> underlying install aborted and tempDir cleaned up deterministically
    let ud2 = root_tmp.path().join("ud2");
    let aborted_observed = Arc::new(AtomicBool::new(false));
    let (started2_tx, started2_rx) = oneshot::channel::<()>();
    let started2_tx = Arc::new(Mutex::new(Some(started2_tx)));
    let attempt2_temp_dir: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let (settled2_tx, settled2_rx) = oneshot::channel::<()>();
    let settled2_tx = Arc::new(Mutex::new(Some(settled2_tx)));
    let c_all = CancellationToken::new();

    let obs = Arc::clone(&aborted_observed);
    let st2 = Arc::clone(&started2_tx);
    let td2 = Arc::clone(&attempt2_temp_dir);
    let set2 = Arc::clone(&settled2_tx);
    let p_all = tokio::spawn(install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud2,
        spec: spec.clone(),
        is_packaged: true,
        npm: Some(PathBuf::from("/usr/local/bin/npm")),
        env: BTreeMap::new(),
        e2e_node_modules: None,
        signal: Some(c_all.clone()),
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: Some(Arc::new(move |run| {
            let obs = Arc::clone(&obs);
            let st2 = Arc::clone(&st2);
            let td2 = Arc::clone(&td2);
            Box::pin(async move {
                *td2.lock().unwrap() = Some(run.cwd.clone());
                if let Some(tx) = st2.lock().unwrap().take() {
                    let _ignored = tx.send(());
                }
                run.signal.cancelled().await;
                obs.store(true, Ordering::SeqCst);
                BundledNpmRunResult::Interrupted
            })
        })),
        await_prune_for_test: false,
        on_settled_for_test: Some(Arc::new(move || {
            if let Some(tx) = set2.lock().unwrap().take() {
                let _ignored = tx.send(());
            }
        })),
    }));

    let _ignored = started2_rx.await;
    c_all.cancel();
    assert_eq!(p_all.await.unwrap(), BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted));
    let _ignored = settled2_rx.await;
    assert!(aborted_observed.load(Ordering::SeqCst), "underlying install aborted when last waiter left");
    let td = attempt2_temp_dir.lock().unwrap().clone().unwrap();
    assert!(!td.exists(), "aborted temp dir cleaned up deterministically");

    // Retry after failure launches a fresh install
    let ud3 = root_tmp.path().join("ud3");
    let call_count = Arc::new(AtomicUsize::new(0));
    let cc1 = Arc::clone(&call_count);
    let first_fail = install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud3.clone(),
        spec: spec.clone(),
        is_packaged: true,
        npm: Some(PathBuf::from("/usr/local/bin/npm")),
        env: BTreeMap::new(),
        e2e_node_modules: None,
        signal: None,
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: Some(Arc::new(move |_| {
            let cc1 = Arc::clone(&cc1);
            Box::pin(async move {
                cc1.fetch_add(1, Ordering::SeqCst);
                BundledNpmRunResult::InstallFailed { exit_code: Some(1), tail: "transient error".to_owned() }
            })
        })),
        await_prune_for_test: false,
        on_settled_for_test: None,
    })
    .await;
    assert!(matches!(first_fail, BundledRuntimeInstallResult::Err(_)));

    let cc2 = Arc::clone(&call_count);
    let vite_ver2 = spec.vite_version.clone();
    let plugin_ver2 = spec.plugin_react_version.clone();
    let second_pass = install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud3,
        spec,
        is_packaged: true,
        npm: Some(PathBuf::from("/usr/local/bin/npm")),
        env: BTreeMap::new(),
        e2e_node_modules: None,
        signal: None,
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: Some(Arc::new(move |run| {
            let cc2 = Arc::clone(&cc2);
            let vite_ver2 = vite_ver2.clone();
            let plugin_ver2 = plugin_ver2.clone();
            Box::pin(async move {
                cc2.fetch_add(1, Ordering::SeqCst);
                materialize_fake(&run.cwd, &vite_ver2, &plugin_ver2);
                BundledNpmRunResult::Ok
            })
        })),
        await_prune_for_test: false,
        on_settled_for_test: None,
    })
    .await;
    assert!(matches!(second_pass, BundledRuntimeInstallResult::Ok { .. }));
    assert_eq!(call_count.load(Ordering::SeqCst), 2, "retry after failure launches a fresh install");

    cancel_all_runtime_installs();
}

/// ts: 6b M5, n-r2-2, n-r2-4: safe no-follow pruning preserves symlink sentinels, inUseHashes, live-PID tmp, fresh unstamped dirs; refuses symlinked root
#[tokio::test]
async fn safe_no_follow_pruning_preserves_sentinels_in_use_live_pid_and_refuses_symlinked_root() {
    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let spec = read_bundled_runner_spec(&repo_runner_dir()).unwrap();
    let repo_nm = repo_node_modules();

    // Symlinked runtimeRoot refused
    let ud_symlink = root.join("ud-symlink");
    let outside_target = root.join("outside-target");
    std::fs::create_dir_all(&ud_symlink).unwrap();
    std::fs::create_dir_all(&outside_target).unwrap();
    symlink(&outside_target, bundled_runtime_root(&ud_symlink)).unwrap();
    let sym_res = install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud_symlink,
        spec: spec.clone(),
        is_packaged: false,
        npm: None,
        env: BTreeMap::new(),
        e2e_node_modules: Some(repo_nm.clone()),
        signal: None,
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: None,
        await_prune_for_test: false,
        on_settled_for_test: None,
    })
    .await;
    assert!(matches!(sym_res, BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed { .. })));

    // Pruning test setup
    let ud_prune = root.join("ud-prune");
    let rt_root = bundled_runtime_root(&ud_prune);
    let sentinel_dir = root.join("sentinel-node-modules");
    let sentinel_file = sentinel_dir.join("keep-me.txt");
    std::fs::create_dir_all(&sentinel_dir).unwrap();
    std::fs::write(&sentinel_file, "DO_NOT_DELETE\n").unwrap();
    std::fs::create_dir_all(&rt_root).unwrap();

    let old_hash = "1111111111111111";
    let in_use_hash = "2222222222222222";
    let old_e2e_dir = rt_root.join(format!("{old_hash}-e2e"));
    let in_use_dir = rt_root.join(in_use_hash);
    let dead_tmp_dir = rt_root.join(format!(".tmp-{old_hash}-999999-11111111-2222-3333-4444-555555555555"));
    let live_tmp_dir =
        rt_root.join(format!(".tmp-{old_hash}-{}-11111111-2222-3333-4444-666666666666", std::process::id()));
    let old_stale_dir = rt_root.join(".tmp-stale-11111111-2222-3333-4444-777777777777");
    let old_prune_dir = rt_root.join(".tmp-prune-11111111-2222-3333-4444-888888888888");
    let custom_keep = rt_root.join("unrelated-user-folder");

    std::fs::create_dir_all(&old_e2e_dir).unwrap();
    symlink(&sentinel_dir, old_e2e_dir.join("node_modules")).unwrap();
    std::fs::create_dir_all(&in_use_dir).unwrap();
    std::fs::create_dir_all(&dead_tmp_dir).unwrap();
    std::fs::create_dir_all(&live_tmp_dir).unwrap();
    std::fs::create_dir_all(&old_stale_dir).unwrap();
    std::fs::create_dir_all(&old_prune_dir).unwrap();
    std::fs::create_dir_all(&custom_keep).unwrap();

    let two_hours_ago = UNIX_EPOCH + Duration::from_millis(epoch_ms().saturating_sub(2 * 3600 * 1000));
    for d in [&dead_tmp_dir, &live_tmp_dir, &old_stale_dir, &old_prune_dir] {
        std::fs::File::open(d).unwrap().set_modified(two_hours_ago).unwrap();
    }

    let in_use = in_use_hash.to_owned();
    let installed = install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud_prune.clone(),
        spec: spec.clone(),
        is_packaged: false,
        npm: None,
        env: BTreeMap::new(),
        e2e_node_modules: Some(repo_nm.clone()),
        signal: None,
        get_in_use_hashes: Some(Arc::new(move || HashSet::from([in_use.clone()]))),
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: None,
        await_prune_for_test: true,
        on_settled_for_test: None,
    })
    .await;
    assert!(matches!(installed, BundledRuntimeInstallResult::Ok { .. }));

    assert!(!old_e2e_dir.exists(), "superseded old runtime dir pruned");
    assert!(sentinel_file.exists(), "sentinel file behind symlinked node_modules MUST survive intact");
    assert!(in_use_dir.exists(), "inUseHash runtime dir preserved");
    assert!(!dead_tmp_dir.exists(), "old dead-PID .tmp-* pruned");
    assert!(live_tmp_dir.exists(), "live-PID .tmp-* preserved");
    assert!(!old_stale_dir.exists(), "old .tmp-stale-* pruned (n-r2-2)");
    assert!(!old_prune_dir.exists(), "old .tmp-prune-* pruned (n-r2-2)");
    assert!(custom_keep.exists(), "unmatched folder name never touched");

    // Fresh unstamped finalDir must not be clobbered
    let ud_fresh = root.join("ud-fresh");
    let fresh_final = bundled_runtime_dir(&ud_fresh, &spec.lock_hash, true);
    std::fs::create_dir_all(&fresh_final).unwrap();
    std::fs::write(fresh_final.join("in-progress.txt"), "busy").unwrap();
    let collision = install_bundled_board_runtime(InstallBundledBoardRuntimeInput {
        user_data_dir: ud_fresh.clone(),
        spec: spec.clone(),
        is_packaged: false,
        npm: None,
        env: BTreeMap::new(),
        e2e_node_modules: Some(repo_nm),
        signal: None,
        get_in_use_hashes: None,
        now: None,
        timeout_ms: None,
        stale_tmp_age_ms: None,
        run_npm_ci: None,
        await_prune_for_test: false,
        on_settled_for_test: None,
    })
    .await;
    assert!(matches!(collision, BundledRuntimeInstallResult::Err(_)), "fresh unstamped finalDir must not be clobbered");
    assert!(fresh_final.join("in-progress.txt").exists());
    let remaining: Vec<String> = std::fs::read_dir(bundled_runtime_root(&ud_fresh))
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    assert!(!remaining.iter().any(|n| n.starts_with(".tmp-")));

    // Top-level symlinked hash dir must not be followed
    symlink(&sentinel_dir, rt_root.join("3333333333333333")).unwrap();
    prune_bundled_board_runtimes(PruneBundledRuntimesInput {
        user_data_dir: &ud_prune,
        keep_dir_name: &format!("{}-e2e", spec.lock_hash),
        get_in_use_hashes: None,
        now: None,
        stale_tmp_age_ms: None,
        is_pid_dead_fn: None,
    });
    assert!(sentinel_file.exists());
}

/// ts: 6b (m3): defaultRunBundledNpmCi kills detached process group on abort, maps timeout, and captures exitCode + output tail
#[tokio::test]
async fn default_run_bundled_npm_ci_kills_detached_process_group_maps_timeout_and_captures_exit_code_and_tail() {
    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();

    let wait_for_file = |file: PathBuf| async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&file) {
                let trimmed = text.trim().to_owned();
                if trimmed.contains(' ') {
                    return trimmed;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("Timed out waiting for {}", file.display());
    };

    let wait_until_dead = |pid: u32| async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if is_pid_dead(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(is_pid_dead(pid), "expected PID {pid} to be terminated");
    };

    // 1) Abort kills detached parent + background grandchild process group and returns Interrupted.
    let pid_file = root.join("pids.txt");
    let hang_npm = root.join("fake-npm-hang.sh");
    std::fs::write(
        &hang_npm,
        format!(
            "#!/bin/sh\nsleep 60 &\nchild=$!\nprintf \"%s %s\\n\" \"$$\" \"$child\" > \"{}\"\nwait \"$child\"\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hang_npm, std::fs::Permissions::from_mode(0o755)).unwrap();

    let ac = CancellationToken::new();
    let run_abort = tokio::spawn(default_run_bundled_npm_ci(BundledNpmRunInput {
        npm: hang_npm,
        cwd: root.to_path_buf(),
        env: capture_env(),
        signal: ac.clone(),
        timeout_ms: 30_000,
    }));

    let pids_str = wait_for_file(pid_file).await;
    let parts: Vec<u32> = pids_str.split_whitespace().map(|s| s.parse::<u32>().unwrap()).collect();
    let (parent_pid, child_pid) = (parts[0], parts[1]);
    assert!(parent_pid > 0 && child_pid > 0);
    assert!(!is_pid_dead(child_pid), "grandchild running before abort");
    ac.cancel();
    assert_eq!(run_abort.await.unwrap(), BundledNpmRunResult::Interrupted);
    wait_until_dead(parent_pid).await;
    wait_until_dead(child_pid).await;

    // 2) Short timeout yields InstallTimeout and terminates the process group.
    let pid_file_timeout = root.join("pids-timeout.txt");
    let slow_npm = root.join("fake-npm-slow.sh");
    std::fs::write(
        &slow_npm,
        format!(
            "#!/bin/sh\nsleep 60 &\nchild=$!\nprintf \"%s %s\\n\" \"$$\" \"$child\" > \"{}\"\nwait \"$child\"\n",
            pid_file_timeout.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&slow_npm, std::fs::Permissions::from_mode(0o755)).unwrap();
    let timeout_res = default_run_bundled_npm_ci(BundledNpmRunInput {
        npm: slow_npm,
        cwd: root.to_path_buf(),
        env: capture_env(),
        signal: CancellationToken::new(),
        timeout_ms: 150,
    })
    .await;
    assert_eq!(timeout_res, BundledNpmRunResult::InstallTimeout);
    if let Ok(text) = std::fs::read_to_string(&pid_file_timeout) {
        for p in text.split_whitespace().filter_map(|s| s.parse::<u32>().ok()) {
            if p > 0 {
                wait_until_dead(p).await;
            }
        }
    }

    // 3) Non-zero exit returns InstallFailed with exact exit_code and bounded output tail.
    let fail_npm = root.join("fake-npm-fail.sh");
    std::fs::write(&fail_npm, "#!/bin/sh\necho oops-from-fake-npm >&2\nexit 3\n").unwrap();
    std::fs::set_permissions(&fail_npm, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fail_res = default_run_bundled_npm_ci(BundledNpmRunInput {
        npm: fail_npm,
        cwd: root.to_path_buf(),
        env: capture_env(),
        signal: CancellationToken::new(),
        timeout_ms: 10_000,
    })
    .await;
    let BundledNpmRunResult::InstallFailed { exit_code, tail } = fail_res else {
        panic!("expected InstallFailed, got {fail_res:?}");
    };
    assert_eq!(exit_code, Some(3));
    assert!(tail.contains("oops-from-fake-npm"), "tail was: {tail}");
}

#[test]
fn c9_prune_handles_non_ascii_tmp_dir_without_panicking() {
    let tmp = tempfile::tempdir().unwrap();
    let rt_root = bundled_runtime_root(tmp.path());
    let non_ascii = rt_root.join(".tmp-😀😀😀😀😀-123-11111111-2222-3333-4444-555555555555");
    std::fs::create_dir_all(&non_ascii).unwrap();

    prune_bundled_board_runtimes(PruneBundledRuntimesInput {
        user_data_dir: tmp.path(),
        keep_dir_name: "0123456789abcdef",
        get_in_use_hashes: None,
        now: None,
        stale_tmp_age_ms: Some(0),
        is_pid_dead_fn: None,
    });
    assert!(non_ascii.exists(), "malformed non-ASCII .tmp-* folder must not panic or be deleted");
}

#[tokio::test]
async fn c8_sigterm_ignoring_grandchild_killed_by_delayed_sigkill_and_failed_install_bounds_pipe_drain() {
    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();

    // 1) Leader exits immediately on SIGTERM while grandchild traps SIGTERM; delayed SIGKILL kills grandchild.
    let pid_file = root.join("gc-pid.txt");
    let script_sigterm = root.join("fake-npm-trap-gc.sh");
    std::fs::write(
        &script_sigterm,
        format!(
            "#!/bin/sh\n/bin/sh -c 'trap \"\" TERM; sleep 60' &\ngc=$!\nprintf \"%s\\n\" \"$gc\" > \"{}\"\ntrap 'exit 0' TERM\nwhile [ -e \"$0\" ]; do sleep 1; done\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script_sigterm, std::fs::Permissions::from_mode(0o755)).unwrap();

    let ac = CancellationToken::new();
    let run_task = tokio::spawn(default_run_bundled_npm_ci(BundledNpmRunInput {
        npm: script_sigterm,
        cwd: root.to_path_buf(),
        env: capture_env(),
        signal: ac.clone(),
        timeout_ms: 30_000,
    }));

    let gc_pid: u32 = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(p) = text.trim().parse::<u32>()
            {
                break p;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for grandchild pid");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    assert!(!is_pid_dead(gc_pid), "grandchild should be running before abort");
    ac.cancel();
    assert_eq!(run_task.await.unwrap(), BundledNpmRunResult::Interrupted);

    // Grandchild ignores SIGTERM, so delayed SIGKILL (2s grace) must still kill it even though leader exited early!
    let kill_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < kill_deadline {
        if is_pid_dead(gc_pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(is_pid_dead(gc_pid), "delayed SIGKILL must terminate SIGTERM-ignoring grandchild {gc_pid}");

    // 2) Failed install with grandchild holding stdout open must NOT hang past bounded drain timeout.
    let hold_pid_file = root.join("hold-pid.txt");
    let script_hold = root.join("fake-npm-hold-pipe.sh");
    std::fs::write(
        &script_hold,
        format!(
            "#!/bin/sh\nsleep 15 &\nprintf \"%s\\n\" \"$!\" > \"{}\"\necho fail-fast-msg >&2\nexit 7\n",
            hold_pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script_hold, std::fs::Permissions::from_mode(0o755)).unwrap();

    let started = tokio::time::Instant::now();
    let res = default_run_bundled_npm_ci(BundledNpmRunInput {
        npm: script_hold,
        cwd: root.to_path_buf(),
        env: capture_env(),
        signal: CancellationToken::new(),
        timeout_ms: 30_000,
    })
    .await;
    let elapsed = started.elapsed();
    if let Ok(text) = std::fs::read_to_string(&hold_pid_file)
        && let Ok(p) = text.trim().parse::<i32>()
        && let Some(pid) = rustix::process::Pid::from_raw(p)
    {
        let _ignored = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    assert!(elapsed < Duration::from_secs(4), "failed install hung waiting on grandchild pipe: {elapsed:?}");
    let BundledNpmRunResult::InstallFailed { exit_code, tail } = res else {
        panic!("expected InstallFailed, got {res:?}");
    };
    assert_eq!(exit_code, Some(7));
    assert!(tail.contains("fail-fast-msg"), "tail was: {tail}");
}

#[test]
fn c4_and_c1_default_runner_materializes_0600_and_resolve_design_node_uses_shared_toolchain() {
    use aiden_design_canvas::components::board_runner::DESIGN_BOARD_RUNNER_MJS;
    use aiden_design_canvas::components::board_runtime::{default_board_runner_path, resolve_design_node};

    let tmp = tempfile::tempdir().unwrap();
    let runner_path = default_board_runner_path(tmp.path()).unwrap();
    let mode = std::fs::metadata(&runner_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(std::fs::read_to_string(&runner_path).unwrap(), DESIGN_BOARD_RUNNER_MJS);

    // Even with empty PATH, shared toolchain resolver (fallback dirs / login shell) resolves standalone Node >= 22.
    let mut env: BTreeMap<String, String> = capture_env();
    env.insert("PATH".to_owned(), String::new());
    let res = resolve_design_node(true, &env);
    assert!(matches!(res, DesignNodeResolution::Ok { .. }), "expected Node via shared toolchain resolver, got {res:?}");
}
