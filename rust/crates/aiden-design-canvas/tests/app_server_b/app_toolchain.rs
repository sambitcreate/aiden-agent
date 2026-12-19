//! port-of: main/services/design-canvas/app-server/app-toolchain.test.ts

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_design_canvas::app_server_b::server_core::{PackageManagerInfo, PackageManagerSource};
use aiden_design_canvas::app_server_b::toolchain::{
    AppToolchain, AppToolchainDeps, DesignNodeResolution, DesignToolchainRuntime, ExecutableCache,
    ExecutableResolutionDeps, clear_app_toolchain_cache, default_app_toolchain_deps, resolve_app_toolchain,
    resolve_design_node, resolve_design_toolchain, resolve_executable,
};
use aiden_design_core::design_app::{PackageManagerName, ToolchainProblem, toolchain_problem_message};
use tempfile::TempDir;

fn fake_deps(
    executables: &[&str],
    path_env: Option<&str>,
    shell_answer: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    cache: Option<ExecutableCache>,
) -> (ExecutableResolutionDeps, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let execs: Vec<String> = executables.iter().map(|s| (*s).to_owned()).collect();
    let calls_exec = Arc::clone(&calls);
    let calls_shell = Arc::clone(&calls);
    let mut env = HashMap::new();
    env.insert("PATH".to_owned(), path_env.unwrap_or("/usr/bin").to_owned());
    env.insert("SHELL".to_owned(), "/bin/zsh".to_owned());
    let deps = ExecutableResolutionDeps {
        env,
        is_executable: Arc::new(move |file| {
            calls_exec.fetch_add(1, Ordering::SeqCst);
            execs.iter().any(|e| e == file)
        }),
        login_shell_lookup: Some(Arc::new(move |_| {
            calls_shell.fetch_add(1, Ordering::SeqCst);
            shell_answer.as_ref().and_then(|f| f())
        })),
        cache,
    };
    (deps, calls)
}

fn manager(name: Option<PackageManagerName>) -> PackageManagerInfo {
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

/// ts: with Node and pnpm found, the toolchain gives both paths
#[test]
fn with_node_and_pnpm_found_the_toolchain_gives_both_paths() {
    let (node, _) = fake_deps(&["/opt/node/bin/node"], Some("/usr/bin:/opt/node/bin"), None, None);
    let (mgr, _) = fake_deps(
        &["/Users/me/Library/pnpm/pnpm"],
        None,
        Some(Arc::new(|| Some("/Users/me/Library/pnpm/pnpm\n".to_owned()))),
        None,
    );
    let result =
        resolve_app_toolchain(&manager(Some(PackageManagerName::Pnpm)), &AppToolchainDeps { node, manager: mgr });
    assert_eq!(
        result,
        AppToolchain::Ok {
            node: "/opt/node/bin/node".to_owned(),
            manager_name: PackageManagerName::Pnpm,
            manager_path: "/Users/me/Library/pnpm/pnpm".to_owned(),
        }
    );
}

/// ts: npm next to the resolved Node wins over another npm on PATH
#[test]
fn npm_next_to_the_resolved_node_wins_over_another_npm_on_path() {
    let (node, _) = fake_deps(&["/a/bin/node"], None, Some(Arc::new(|| Some("/a/bin/node\n".to_owned()))), None);
    let (mgr, _) = fake_deps(&["/usr/bin/npm", "/a/bin/npm"], None, None, None);
    let result =
        resolve_app_toolchain(&manager(Some(PackageManagerName::Npm)), &AppToolchainDeps { node, manager: mgr });
    assert_eq!(
        result,
        AppToolchain::Ok {
            node: "/a/bin/node".to_owned(),
            manager_name: PackageManagerName::Npm,
            manager_path: "/a/bin/npm".to_owned(),
        }
    );

    let (node2, _) = fake_deps(&["/a/bin/node"], None, Some(Arc::new(|| Some("/a/bin/node\n".to_owned()))), None);
    let (mgr2, _) = fake_deps(&["/usr/bin/npm"], None, None, None);
    let fallback = resolve_app_toolchain(
        &manager(Some(PackageManagerName::Npm)),
        &AppToolchainDeps { node: node2, manager: mgr2 },
    );
    assert_eq!(
        fallback,
        AppToolchain::Ok {
            node: "/a/bin/node".to_owned(),
            manager_name: PackageManagerName::Npm,
            manager_path: "/usr/bin/npm".to_owned(),
        }
    );
}

/// ts: without a usable Node the problem is node-missing, even when the manager exists
#[test]
fn without_a_usable_node_the_problem_is_node_missing() {
    let (node, _) = fake_deps(&[], None, None, None);
    let (mgr, _) = fake_deps(&["/usr/bin/pnpm"], None, None, None);
    assert_eq!(
        resolve_app_toolchain(&manager(Some(PackageManagerName::Pnpm)), &AppToolchainDeps { node, manager: mgr }),
        AppToolchain::Err(ToolchainProblem::NodeMissing)
    );
}

/// ts: Node older than 22 is not usable
#[test]
fn node_older_than_22_is_not_usable() {
    let dir = TempDir::new().unwrap();
    let dir_path = dir.path().to_path_buf();
    let node_path = dir_path.join("node");
    let npm_path = dir_path.join("npm");
    fs::write(&node_path, "#!/bin/sh\nprintf '%s\\n' '{\"node\":\"20.19.0\",\"electron\":false}'\n").unwrap();
    fs::set_permissions(&node_path, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&npm_path, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&npm_path, fs::Permissions::from_mode(0o755)).unwrap();

    let mut env = HashMap::new();
    env.insert("PATH".to_owned(), dir_path.to_string_lossy().into_owned());
    let wrap_in_dir = |deps: ExecutableResolutionDeps, d: &Path| -> ExecutableResolutionDeps {
        let dir_owned = d.to_path_buf();
        let inner = deps.is_executable;
        ExecutableResolutionDeps {
            env: deps.env,
            is_executable: Arc::new(move |fp| Path::new(fp).parent() == Some(dir_owned.as_path()) && inner(fp)),
            login_shell_lookup: deps.login_shell_lookup,
            cache: deps.cache,
        }
    };

    let defaults1 = default_app_toolchain_deps(env.clone());
    let res1 = resolve_app_toolchain(
        &manager(Some(PackageManagerName::Npm)),
        &AppToolchainDeps {
            node: wrap_in_dir(defaults1.node, &dir_path),
            manager: wrap_in_dir(defaults1.manager, &dir_path),
        },
    );
    assert_eq!(res1, AppToolchain::Err(ToolchainProblem::NodeMissing));

    fs::write(&node_path, "#!/bin/sh\nprintf '%s\\n' '{\"node\":\"22.12.0\",\"electron\":false}'\n").unwrap();
    let defaults2 = default_app_toolchain_deps(env);
    let res2 = resolve_app_toolchain(
        &manager(Some(PackageManagerName::Npm)),
        &AppToolchainDeps {
            node: wrap_in_dir(defaults2.node, &dir_path),
            manager: wrap_in_dir(defaults2.manager, &dir_path),
        },
    );
    assert_eq!(
        res2,
        AppToolchain::Ok {
            node: node_path.to_string_lossy().into_owned(),
            manager_name: PackageManagerName::Npm,
            manager_path: npm_path.to_string_lossy().into_owned(),
        }
    );
}

/// ts: a project whose manager isn't installed gets manager-missing with that manager, and never falls back to npm
#[test]
fn missing_manager_gets_manager_missing_and_never_falls_back_to_npm() {
    let (node, _) = fake_deps(&["/opt/node/bin/node"], Some("/opt/node/bin"), None, None);
    let (mgr, _) = fake_deps(&["/opt/node/bin/npm", "/usr/bin/npm"], Some("/usr/bin:/opt/node/bin"), None, None);
    assert_eq!(
        resolve_app_toolchain(&manager(Some(PackageManagerName::Pnpm)), &AppToolchainDeps { node, manager: mgr }),
        AppToolchain::Err(ToolchainProblem::ManagerMissing { manager: PackageManagerName::Pnpm })
    );
}

/// ts: a conflict gives manager-conflict and a Deno project gives unsupported-manager, without looking a manager up
#[test]
fn conflict_gives_manager_conflict_and_deno_gives_unsupported_without_lookup() {
    let make_node = || fake_deps(&["/opt/node/bin/node"], Some("/opt/node/bin"), None, None).0;
    let (conflict_mgr, conflict_calls) = fake_deps(&["/usr/bin/npm", "/usr/bin/yarn"], None, None, None);
    let mut m1 = manager(None);
    m1.conflict = Some(vec![PackageManagerName::Npm, PackageManagerName::Yarn]);
    assert_eq!(
        resolve_app_toolchain(&m1, &AppToolchainDeps { node: make_node(), manager: conflict_mgr }),
        AppToolchain::Err(ToolchainProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Npm, PackageManagerName::Yarn],
            field: None,
        })
    );

    let (conflict_mgr2, conflict_calls2) = fake_deps(&["/usr/bin/npm", "/usr/bin/yarn"], None, None, None);
    let mut m2 = manager(None);
    m2.source = PackageManagerSource::PackageManager;
    m2.conflict = Some(vec![PackageManagerName::Npm, PackageManagerName::Pnpm]);
    m2.field = Some(PackageManagerName::Pnpm);
    assert_eq!(
        resolve_app_toolchain(&m2, &AppToolchainDeps { node: make_node(), manager: conflict_mgr2 }),
        AppToolchain::Err(ToolchainProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Npm, PackageManagerName::Pnpm],
            field: Some(PackageManagerName::Pnpm),
        })
    );

    let (deno_mgr, deno_calls) = fake_deps(&["/usr/bin/npm"], None, None, None);
    let mut m3 = manager(None);
    m3.source = PackageManagerSource::None;
    m3.unsupported = Some("deno".to_owned());
    assert_eq!(
        resolve_app_toolchain(&m3, &AppToolchainDeps { node: make_node(), manager: deno_mgr }),
        AppToolchain::Err(ToolchainProblem::UnsupportedManager { manager: "deno".to_owned() })
    );
    assert_eq!(conflict_calls.load(Ordering::SeqCst), 0);
    assert_eq!(conflict_calls2.load(Ordering::SeqCst), 0);
    assert_eq!(deno_calls.load(Ordering::SeqCst), 0);
}

/// ts: after Node is installed, the next resolve finds it without a restart
#[test]
fn after_node_is_installed_the_next_resolve_finds_it_without_a_restart() {
    let cache = ExecutableCache::new();
    let installed = Arc::new(AtomicBool::new(false));
    let inst_flag = Arc::clone(&installed);
    let (node, _) = fake_deps(
        &["/Users/me/.nvm/versions/node/v22.12.0/bin/node"],
        None,
        Some(Arc::new(move || {
            inst_flag.load(Ordering::SeqCst).then(|| "/Users/me/.nvm/versions/node/v22.12.0/bin/node\n".to_owned())
        })),
        Some(cache.clone()),
    );
    let (mgr, _) = fake_deps(&["/Users/me/.nvm/versions/node/v22.12.0/bin/npm"], None, None, Some(cache));
    let deps = AppToolchainDeps { node, manager: mgr };
    assert_eq!(
        resolve_app_toolchain(&manager(Some(PackageManagerName::Npm)), &deps),
        AppToolchain::Err(ToolchainProblem::NodeMissing)
    );
    installed.store(true, Ordering::SeqCst);
    assert_eq!(
        resolve_app_toolchain(&manager(Some(PackageManagerName::Npm)), &deps),
        AppToolchain::Ok {
            node: "/Users/me/.nvm/versions/node/v22.12.0/bin/node".to_owned(),
            manager_name: PackageManagerName::Npm,
            manager_path: "/Users/me/.nvm/versions/node/v22.12.0/bin/npm".to_owned(),
        }
    );
}

/// ts: each problem has a message that names what to install or fix
#[test]
fn each_problem_has_a_message_that_names_what_to_install_or_fix() {
    assert!(toolchain_problem_message(&ToolchainProblem::NodeMissing).contains("Node.js 22 or newer"));
    let missing = toolchain_problem_message(&ToolchainProblem::ManagerMissing { manager: PackageManagerName::Pnpm });
    assert!(missing.contains("uses pnpm"));
    assert!(missing.contains("Install pnpm"));

    let conflict = toolchain_problem_message(&ToolchainProblem::ManagerConflict {
        conflict: vec![PackageManagerName::Npm, PackageManagerName::Yarn],
        field: None,
    });
    assert!(conflict.contains("npm and yarn"));
    assert!(conflict.contains("packageManager"));
    assert!(conflict.contains("Delete the one you don't use"));

    assert_eq!(
        toolchain_problem_message(&ToolchainProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Bun, PackageManagerName::Npm, PackageManagerName::Yarn],
            field: None,
        }),
        "This app has lockfiles for bun, npm and yarn. Delete the ones you don't use, or set packageManager in package.json."
    );
    assert_eq!(
        toolchain_problem_message(&ToolchainProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Npm, PackageManagerName::Pnpm],
            field: Some(PackageManagerName::Pnpm),
        }),
        "packageManager says pnpm, but the lockfile is npm's. Delete the other lockfile or change packageManager."
    );
    assert_eq!(
        toolchain_problem_message(&ToolchainProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Npm, PackageManagerName::Pnpm, PackageManagerName::Yarn],
            field: Some(PackageManagerName::Pnpm),
        }),
        "packageManager says pnpm, but the lockfiles are npm's and yarn's. Delete the other lockfiles or change packageManager."
    );
    assert!(
        toolchain_problem_message(&ToolchainProblem::UnsupportedManager { manager: "deno".to_owned() })
            .contains("Deno")
    );
}

/// ts: the design resolvers keep a login-shell answer until clearAppToolchainCache
#[test]
fn the_design_resolvers_keep_a_login_shell_answer_until_clear_app_toolchain_cache() {
    clear_app_toolchain_cache();
    let dir = TempDir::new().unwrap();
    let pnpm = dir.path().join("pnpm");
    fs::write(&pnpm, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&pnpm, fs::Permissions::from_mode(0o755)).unwrap();
    let calls_file = dir.path().join("calls");
    let shell = dir.path().join("shell");
    fs::write(
        &shell,
        format!("#!/bin/sh\nprintf 'x' >> '{}'\nprintf '%s\\n' '{}'\n", calls_file.display(), pnpm.display()),
    )
    .unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();

    let mut env = HashMap::new();
    env.insert("PATH".to_owned(), dir.path().join("empty").to_string_lossy().into_owned());
    env.insert("SHELL".to_owned(), shell.to_string_lossy().into_owned());
    let deps = default_app_toolchain_deps(env);
    let pnpm_str = pnpm.to_string_lossy().into_owned();
    let shell_runs = || fs::read_to_string(&calls_file).map(|s| s.len()).unwrap_or(0);

    // Restrict `is_executable` to our temp dir so a host-installed pnpm in /opt/homebrew/bin can't shortcut the cache.
    let dir_owned = dir.path().to_path_buf();
    let inner = deps.manager.is_executable;
    let mgr = ExecutableResolutionDeps {
        env: deps.manager.env,
        is_executable: Arc::new(move |fp| Path::new(fp).parent() == Some(dir_owned.as_path()) && inner(fp)),
        login_shell_lookup: deps.manager.login_shell_lookup,
        cache: deps.manager.cache,
    };

    assert_eq!(resolve_executable("pnpm", &mgr).as_deref(), Some(pnpm_str.as_str()));
    assert_eq!(resolve_executable("pnpm", &mgr).as_deref(), Some(pnpm_str.as_str()));
    assert_eq!(shell_runs(), 1);
    clear_app_toolchain_cache();
    assert_eq!(resolve_executable("pnpm", &mgr).as_deref(), Some(pnpm_str.as_str()));
    assert_eq!(shell_runs(), 2);
}

/// ts: 3d: AIDEN_E2E_DESIGN_NODE_MISSING hides Node in an unpackaged build only, without looking anything up
#[test]
fn e2e_design_node_missing_hides_node_in_unpackaged_build_only() {
    let mut env = HashMap::new();
    env.insert("AIDEN_E2E_DESIGN_NODE_MISSING".to_owned(), "1".to_owned());
    let (node, node_calls) = fake_deps(&["/usr/bin/node", "/usr/bin/npm"], None, None, None);
    let (mgr, _) = fake_deps(&["/usr/bin/npm"], None, None, None);
    let deps = AppToolchainDeps { node, manager: mgr };

    assert_eq!(
        resolve_design_toolchain(
            &manager(Some(PackageManagerName::Npm)),
            &DesignToolchainRuntime { is_packaged: false, env: env.clone() },
            &deps,
        ),
        AppToolchain::Err(ToolchainProblem::NodeMissing)
    );
    assert_eq!(node_calls.load(Ordering::SeqCst), 0);

    assert!(matches!(
        resolve_design_toolchain(
            &manager(Some(PackageManagerName::Npm)),
            &DesignToolchainRuntime { is_packaged: true, env },
            &deps,
        ),
        AppToolchain::Ok { .. }
    ));

    let mut env_zero = HashMap::new();
    env_zero.insert("AIDEN_E2E_DESIGN_NODE_MISSING".to_owned(), "0".to_owned());
    assert!(matches!(
        resolve_design_toolchain(
            &manager(Some(PackageManagerName::Npm)),
            &DesignToolchainRuntime { is_packaged: false, env: env_zero },
            &deps,
        ),
        AppToolchain::Ok { .. }
    ));
}

/// ts: 6a (m-C): resolveDesignNode resolves standalone Node and version without requiring a package manager
#[test]
fn resolve_design_node_resolves_standalone_node_and_version_without_package_manager() {
    let (node, _) = fake_deps(&["/usr/bin/node"], None, None, None);
    let read_ver = |_: &str| Some("22.23.4".to_owned());
    assert_eq!(
        resolve_design_node(
            &DesignToolchainRuntime { is_packaged: false, env: HashMap::new() },
            Some(&node),
            Some(&read_ver),
        ),
        DesignNodeResolution::Ok { node: "/usr/bin/node".to_owned(), version: "22.23.4".to_owned() }
    );
    let mut env = HashMap::new();
    env.insert("AIDEN_E2E_DESIGN_NODE_MISSING".to_owned(), "1".to_owned());
    assert_eq!(
        resolve_design_node(&DesignToolchainRuntime { is_packaged: false, env }, Some(&node), Some(&read_ver),),
        DesignNodeResolution::NodeMissing
    );
}
