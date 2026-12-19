//! port-of: main/services/design-canvas/app-server/app-launch-core.test.ts

use std::collections::{BTreeMap, BTreeSet};

use aiden_design_canvas::app_server_a::app_launch_core::{
    HasAddress, InstallDecision, InstallRecordLike, LaunchPlan, LaunchPlanOptions, LaunchSurface, NeedsInstallInput,
    exposed_sockets, install_only_added_lockfile, is_address_in_use, last_lines, launch_fingerprint,
    launch_fingerprint_input, launch_plan, missing_module_hint, needs_install, provider_key_names, ready_port,
    runs_framework_cli,
};
use aiden_design_canvas::app_server_a::app_records::InstallRecordState;
use aiden_design_canvas::app_server_a::server_core::{
    AppKind, AppReason, DetectedApp, PackageManagerInfo, PackageManagerSource,
};
use aiden_design_core::design_app::{FrameworkId, PackageManagerName};
use serde_json::json;

fn app(framework: Option<FrameworkId>, manager: PackageManagerName, script: &str) -> DetectedApp {
    DetectedApp {
        root: ".".to_owned(),
        name: None,
        kind: AppKind::Web,
        reason: AppReason::Ok,
        desktop_shell: None,
        framework,
        script: Some(script.to_owned()),
        scripts: vec![script.to_owned()],
        uses_react: true,
        package_manager: PackageManagerInfo {
            name: Some(manager),
            source: PackageManagerSource::Lockfile,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: None,
            yarn: None,
        },
        install_root: ".".to_owned(),
        installed: true,
        mock: None,
    }
}

fn env_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn plan(detected: &DetectedApp, script_text: &str, env: Option<BTreeMap<String, String>>) -> LaunchPlan {
    let mut scripts = BTreeMap::new();
    scripts.insert(detected.script.clone().unwrap(), script_text.to_owned());
    let env = env.unwrap_or_else(|| env_of(&[("PATH", "/usr/bin")]));
    launch_plan(
        detected,
        &scripts,
        5173,
        &env,
        &LaunchPlanOptions {
            bin_dirs: vec!["/opt/node/bin".to_owned(), "/opt/pm/bin".to_owned()],
            provider_keys: BTreeSet::new(),
            platform: Some("linux".to_owned()),
        },
    )
    .unwrap()
}

/// ts: a Vite script gets --host 127.0.0.1 --port --strictPort, after -- for npm and bare for pnpm
#[test]
fn vite_script_gets_host_port_strict_port() {
    let npm = plan(&app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"), "vite", None);
    assert_eq!(npm.extra_args, vec!["--host", "127.0.0.1", "--port", "5173", "--strictPort"]);
    assert_eq!(npm.run.args, vec!["run", "dev", "--", "--host", "127.0.0.1", "--port", "5173", "--strictPort"]);
    let pnpm = plan(&app(Some(FrameworkId::Vite), PackageManagerName::Pnpm, "dev"), "vite dev", None);
    assert_eq!(pnpm.run.args, vec!["run", "dev", "--host", "127.0.0.1", "--port", "5173", "--strictPort"]);
    assert_eq!(pnpm.env.get("HOST"), None);
    assert_eq!(pnpm.env.get("PORT"), None);
    for fw in [FrameworkId::TanstackRouter, FrameworkId::TanstackStart] {
        assert_eq!(
            plan(&app(Some(fw), PackageManagerName::Npm, "dev"), "vite", None).extra_args,
            vec!["--host", "127.0.0.1", "--port", "5173", "--strictPort"]
        );
    }
}

/// ts: react-router dev and remix vite:dev get --strictPort; astro, nuxt, angular and vinxi do not
#[test]
fn react_router_and_remix_vite_get_strict_port_others_do_not() {
    assert_eq!(
        plan(&app(Some(FrameworkId::ReactRouter), PackageManagerName::Npm, "dev"), "react-router dev", None).extra_args,
        vec!["--host", "127.0.0.1", "--port", "5173", "--strictPort"]
    );
    assert_eq!(
        plan(&app(Some(FrameworkId::Remix), PackageManagerName::Npm, "dev"), "remix vite:dev", None).extra_args,
        vec!["--host", "127.0.0.1", "--port", "5173", "--strictPort"]
    );
    for (fw, script) in [
        (FrameworkId::Astro, "astro dev"),
        (FrameworkId::Nuxt, "nuxt dev"),
        (FrameworkId::Nuxt, "nuxi dev"),
        (FrameworkId::Angular, "ng serve"),
        (FrameworkId::TanstackStart, "vinxi dev"),
    ] {
        assert_eq!(
            plan(&app(Some(fw), PackageManagerName::Npm, "dev"), script, None).extra_args,
            vec!["--host", "127.0.0.1", "--port", "5173"],
            "{script}"
        );
    }
}

/// ts: Next gets --hostname and PORT; Gatsby gets -H and -p
#[test]
fn next_gets_hostname_and_port_gatsby_gets_h_and_p() {
    let next = plan(&app(Some(FrameworkId::Next), PackageManagerName::Npm, "dev"), "next dev --turbopack", None);
    assert_eq!(next.extra_args, vec!["--hostname", "127.0.0.1", "--port", "5173"]);
    assert_eq!(next.env.get("PORT").map(String::as_str), Some("5173"));
    assert_eq!(next.env.get("HOST"), None);
    let gatsby = plan(&app(Some(FrameworkId::Gatsby), PackageManagerName::Npm, "dev"), "gatsby develop", None);
    assert_eq!(gatsby.extra_args, vec!["-H", "127.0.0.1", "-p", "5173"]);
}

/// ts: classic remix dev, CRA and Remix 3 get HOST and PORT only
#[test]
fn classic_remix_cra_and_remix3_get_host_and_port_only() {
    for (fw, script) in [
        (FrameworkId::Remix, "remix dev"),
        (FrameworkId::CreateReactApp, "react-scripts start"),
        (FrameworkId::Remix3, "node --watch --import remix/node-tsx server.ts"),
    ] {
        let result = plan(&app(Some(fw), PackageManagerName::Npm, "dev"), script, None);
        assert!(result.extra_args.is_empty(), "{script}");
        assert_eq!(result.env.get("HOST").map(String::as_str), Some("127.0.0.1"), "{script}");
        assert_eq!(result.env.get("PORT").map(String::as_str), Some("5173"), "{script}");
    }
}

/// ts: a custom server script gets HOST and PORT and no flags
#[test]
fn a_custom_server_script_gets_host_and_port_and_no_flags() {
    let result = plan(&app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"), "node server.mjs", None);
    assert_eq!(runs_framework_cli("node server.mjs", Some(FrameworkId::Vite)), None);
    assert!(result.extra_args.is_empty());
    assert_eq!(result.run.args, vec!["run", "dev"]);
    assert_eq!(result.env.get("HOST").map(String::as_str), Some("127.0.0.1"));
    assert_eq!(result.env.get("PORT").map(String::as_str), Some("5173"));
}

/// ts: a script that sets its own port keeps it and gets only the host
#[test]
fn a_script_that_sets_its_own_port_keeps_it_and_gets_only_the_host() {
    assert_eq!(
        plan(&app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"), "vite --port 3000", None).extra_args,
        vec!["--host", "127.0.0.1"]
    );
    assert_eq!(
        plan(&app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"), "vite --port=3000", None).extra_args,
        vec!["--host", "127.0.0.1"]
    );
    assert_eq!(
        plan(&app(Some(FrameworkId::Gatsby), PackageManagerName::Npm, "dev"), "gatsby develop -p 8001", None)
            .extra_args,
        vec!["-H", "127.0.0.1"]
    );
    assert_eq!(
        plan(&app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"), "vite --strictPort", None).extra_args,
        vec!["--host", "127.0.0.1"]
    );
}

/// ts: a script with its own --host gets no host flag
#[test]
fn a_script_with_its_own_host_gets_no_host_flag() {
    assert_eq!(
        plan(&app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"), "vite --host", None).extra_args,
        vec!["--port", "5173", "--strictPort"]
    );
    assert_eq!(
        plan(&app(Some(FrameworkId::Next), PackageManagerName::Npm, "dev"), "next dev -H 0.0.0.0", None).extra_args,
        vec!["--port", "5173"]
    );
    assert_eq!(
        plan(&app(Some(FrameworkId::Next), PackageManagerName::Npm, "dev"), "next dev --hostname=0.0.0.0", None)
            .extra_args,
        vec!["--port", "5173"]
    );
}

/// ts: the environment scrub
#[test]
fn the_environment_scrub() {
    let env = env_of(&[
        ("NODE_ENV", "production"),
        ("ELECTRON_RUN_AS_NODE", "1"),
        ("ELECTRON_NO_ATTACH_CONSOLE", "1"),
        ("AIDEN_ANALYTICS", "0"),
        ("AIDEN_FOO", "1"),
        ("npm_lifecycle_event", "x"),
        ("npm_package_name", "aiden"),
        ("NPM_CONFIG_REGISTRY", "https://registry.example"),
        ("npm_config_cache", "/tmp/cache"),
        ("INIT_CWD", "/x"),
        ("OPENAI_API_KEY", "k"),
        ("ANTHROPIC_API_KEY", "k"),
        ("NPM_TOKEN", "t"),
        ("GH_TOKEN", "g"),
        ("PATH", ":/usr/bin::"),
    ]);
    let keys = provider_key_names(&env, &["openai", "anthropic", "nobody"], |provider, src| {
        let candidates: &[&str] = match provider {
            "openai" => &["OPENAI_API_KEY"],
            "anthropic" => &["ANTHROPIC_API_KEY", "ANTHROPIC_OAUTH_TOKEN"],
            _ => return None,
        };
        Some(candidates.iter().filter(|k| src.contains_key(**k)).map(|s| (*s).to_owned()).collect())
    });
    assert_eq!(keys.iter().cloned().collect::<Vec<_>>(), vec!["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]);
    let mut scripts = BTreeMap::new();
    scripts.insert("dev".to_owned(), "vite".to_owned());
    let result = launch_plan(
        &app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"),
        &scripts,
        5173,
        &env,
        &LaunchPlanOptions {
            bin_dirs: vec!["/opt/node/bin".to_owned()],
            provider_keys: keys,
            platform: Some("linux".to_owned()),
        },
    )
    .unwrap();
    for name in [
        "NODE_ENV",
        "ELECTRON_RUN_AS_NODE",
        "ELECTRON_NO_ATTACH_CONSOLE",
        "AIDEN_ANALYTICS",
        "AIDEN_FOO",
        "npm_lifecycle_event",
        "npm_package_name",
        "NPM_CONFIG_REGISTRY",
        "npm_config_cache",
        "INIT_CWD",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
    ] {
        assert!(!result.env.contains_key(name), "{name}");
    }
    assert_eq!(result.env.get("NPM_TOKEN").map(String::as_str), Some("t"));
    assert_eq!(result.env.get("GH_TOKEN").map(String::as_str), Some("g"));
    assert_eq!(result.env.get("PATH").map(String::as_str), Some("/opt/node/bin:/usr/bin"));
    assert_eq!(result.env.get("BROWSER").map(String::as_str), Some("none"));
    assert_eq!(result.env.get("FORCE_COLOR").map(String::as_str), Some("0"));
    assert_eq!(result.env.get("COREPACK_ENABLE_DOWNLOAD_PROMPT").map(String::as_str), Some("0"));
    assert_eq!(env.get("NODE_ENV").map(String::as_str), Some("production"));
}

/// ts: the Bedrock bearer token is scrubbed even when pi-ai's key list doesn't name it
#[test]
fn bedrock_bearer_token_is_scrubbed_even_when_unlisted() {
    let env = env_of(&[("AWS_BEARER_TOKEN_BEDROCK", "secret"), ("AWS_PROFILE", "dev"), ("PATH", "/usr/bin")]);
    let keys = provider_key_names(&env, &["amazon-bedrock"], |_, _| Some(Vec::new()));
    let mut scripts = BTreeMap::new();
    scripts.insert("dev".to_owned(), "vite".to_owned());
    let result = launch_plan(
        &app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"),
        &scripts,
        5173,
        &env,
        &LaunchPlanOptions { bin_dirs: Vec::new(), provider_keys: keys, platform: Some("linux".to_owned()) },
    )
    .unwrap();
    assert_eq!(result.env.get("AWS_BEARER_TOKEN_BEDROCK"), None);
    assert_eq!(result.env.get("AWS_PROFILE").map(String::as_str), Some("dev"));
    assert!(
        !provider_key_names(&env_of(&[("PATH", "/usr/bin")]), &[], |_, _| Some(Vec::new()))
            .contains("AWS_BEARER_TOKEN_BEDROCK")
    );
}

/// ts: telemetry variables are set unless the person set them
#[test]
fn telemetry_variables_are_set_unless_the_person_set_them() {
    let result = plan(
        &app(Some(FrameworkId::Next), PackageManagerName::Npm, "dev"),
        "next dev",
        Some(env_of(&[("PATH", "/usr/bin"), ("NEXT_TELEMETRY_DISABLED", "0")])),
    );
    assert_eq!(result.env.get("NEXT_TELEMETRY_DISABLED").map(String::as_str), Some("0"));
    for (name, value) in [
        ("ASTRO_TELEMETRY_DISABLED", "1"),
        ("NUXT_TELEMETRY_DISABLED", "1"),
        ("GATSBY_TELEMETRY_DISABLED", "1"),
        ("NG_CLI_ANALYTICS", "false"),
        ("DO_NOT_TRACK", "1"),
    ] {
        assert_eq!(result.env.get(name).map(String::as_str), Some(value), "{name}");
    }
    assert_eq!(
        plan(&app(Some(FrameworkId::Next), PackageManagerName::Npm, "dev"), "next dev", None)
            .env
            .get("NEXT_TELEMETRY_DISABLED")
            .map(String::as_str),
        Some("1")
    );
}

/// ts: the bin folders of Node and the manager come first on PATH
#[test]
fn the_bin_folders_of_node_and_the_manager_come_first_on_path() {
    let result = plan(
        &app(Some(FrameworkId::Vite), PackageManagerName::Npm, "dev"),
        "vite",
        Some(env_of(&[("PATH", "/usr/bin:/bin")])),
    );
    let parts: Vec<&str> = result.env.get("PATH").unwrap().split(':').collect();
    assert_eq!(parts, vec!["/opt/node/bin", "/opt/pm/bin", "/usr/bin", "/bin"]);
}

/// ts: readiness: a printed port that the job owns wins
#[test]
fn readiness_printed_port_that_job_owns_wins() {
    assert_eq!(ready_port(&[5173, 5174], &[5174], 5173), Some(5174));
}

/// ts: readiness: a printed port the job doesn't own is ignored
#[test]
fn readiness_printed_port_job_does_not_own_is_ignored() {
    assert_eq!(ready_port(&[5173], &[3000], 5173), Some(5173));
    assert_eq!(ready_port(&[], &[3000], 3000), None);
}

/// ts: readiness: with no printed URL, the planned port or the only owned port is ready
#[test]
fn readiness_no_printed_url_planned_or_only_owned_port() {
    assert_eq!(ready_port(&[4000, 5173], &[], 5173), Some(5173));
    assert_eq!(ready_port(&[4000], &[], 5173), Some(4000));
}

/// ts: readiness: two owned ports and no match is not ready yet
#[test]
fn readiness_two_owned_ports_and_no_match_is_not_ready_yet() {
    assert_eq!(ready_port(&[4000, 4001], &[], 5173), None);
}

/// ts: readiness: 9229 and 24678 never count
#[test]
fn readiness_9229_and_24678_never_count() {
    assert_eq!(ready_port(&[9229, 24678], &[9229], 9229), None);
    assert_eq!(ready_port(&[9229, 24678, 4000], &[], 5173), Some(4000));
}

/// ts: readiness: nothing owned is never ready
#[test]
fn readiness_nothing_owned_is_never_ready() {
    assert_eq!(ready_port(&[], &[], 5173), None);
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TestSocket {
    pid: u32,
    address: &'static str,
    port: u16,
}

impl HasAddress for TestSocket {
    fn address(&self) -> &str {
        self.address
    }
}

/// ts: exposure: wildcard and LAN sockets are exposed; loopback ones are not
#[test]
fn exposure_wildcard_and_lan_sockets_are_exposed_loopback_are_not() {
    let sockets = vec![
        TestSocket { pid: 1, address: "127.0.0.1", port: 1 },
        TestSocket { pid: 1, address: "127.0.0.2", port: 2 },
        TestSocket { pid: 1, address: "::1", port: 3 },
        TestSocket { pid: 1, address: "::ffff:127.0.0.1", port: 4 },
        TestSocket { pid: 2, address: "*", port: 5 },
        TestSocket { pid: 2, address: "0.0.0.0", port: 6 },
        TestSocket { pid: 2, address: "::", port: 7 },
        TestSocket { pid: 2, address: "192.168.1.10", port: 8 },
    ];
    let exposed_ports: Vec<u16> = exposed_sockets(&sockets).into_iter().map(|s| s.port).collect();
    assert_eq!(exposed_ports, vec![5, 6, 7, 8]);
    assert!(exposed_sockets(&sockets[..4]).is_empty());
}

fn install_check(
    installed: bool,
    levels_up: usize,
    record: Option<&InstallRecordLike>,
    forced: bool,
) -> InstallDecision {
    needs_install(&NeedsInstallInput {
        installed,
        lockfile_levels_up: levels_up,
        record,
        lock_hash: "L1",
        manager: PackageManagerName::Npm,
        forced,
    })
}

/// ts: install decision, row by row
#[test]
fn install_decision_row_by_row() {
    assert_eq!(install_check(false, 0, None, false), InstallDecision::Install);
    let started = InstallRecordLike {
        state: InstallRecordState::Started,
        manager: PackageManagerName::Npm,
        lock_hash: "L1".to_owned(),
    };
    assert_eq!(install_check(true, 0, Some(&started), false), InstallDecision::Install);
    let old_lock = InstallRecordLike {
        state: InstallRecordState::Done,
        manager: PackageManagerName::Npm,
        lock_hash: "L0".to_owned(),
    };
    assert_eq!(install_check(true, 0, Some(&old_lock), false), InstallDecision::Install);
    let other_pm = InstallRecordLike {
        state: InstallRecordState::Done,
        manager: PackageManagerName::Pnpm,
        lock_hash: "L1".to_owned(),
    };
    assert_eq!(install_check(true, 0, Some(&other_pm), false), InstallDecision::Install);
    let current = InstallRecordLike {
        state: InstallRecordState::Done,
        manager: PackageManagerName::Npm,
        lock_hash: "L1".to_owned(),
    };
    assert_eq!(install_check(true, 0, Some(&current), true), InstallDecision::Install);
    assert_eq!(install_check(true, 0, Some(&current), false), InstallDecision::Skip);
}

/// ts: node_modules present and no record is skip
#[test]
fn node_modules_present_and_no_record_is_skip() {
    assert_eq!(install_check(true, 0, None, false), InstallDecision::Skip);
}

/// ts: lockfileLevelsUp 1 with node_modules is skip, without it is outside-workspace, and a forced install is always outside-workspace
#[test]
fn lockfile_levels_up_behaviour() {
    assert_eq!(install_check(true, 1, None, false), InstallDecision::Skip);
    assert_eq!(install_check(true, 1, None, true), InstallDecision::OutsideWorkspace);
    assert_eq!(install_check(false, 2, None, false), InstallDecision::OutsideWorkspace);
    assert_eq!(install_check(false, 1, None, true), InstallDecision::OutsideWorkspace);
}

fn base_surface() -> LaunchSurface {
    let mut scripts = BTreeMap::new();
    scripts.insert("app:dev".to_owned(), Some("vite".to_owned()));
    scripts.insert("app:predev".to_owned(), None);
    scripts.insert("app:postdev".to_owned(), None);
    scripts.insert("install:postinstall".to_owned(), Some("node setup.js".to_owned()));
    LaunchSurface {
        checkout: "/Users/person/site".to_owned(),
        app_root: "apps/web".to_owned(),
        install_root: ".".to_owned(),
        lockfile_levels_up: 0,
        manager: Some(PackageManagerName::Pnpm),
        yarn: None,
        script: "dev".to_owned(),
        scripts,
        package_manager: (None, Some(json!("pnpm@9.15.0"))),
        dev_engines: (None, Some(json!({ "runtime": { "name": "node" } }))),
        install_argv: Some(vec!["pnpm".to_owned(), "install".to_owned(), "--frozen-lockfile".to_owned()]),
        run_argv: vec!["pnpm".to_owned(), "run".to_owned(), "dev".to_owned()],
        files: vec![
            ("pnpm-lock.yaml".to_owned(), "aa".to_owned()),
            ("apps/web/.npmrc".to_owned(), "bb".to_owned()),
            ("apps/web/vite.config.ts".to_owned(), "cc".to_owned()),
        ],
    }
}

/// ts: the fingerprint changes when any listed script text, packageManager, devEngines, rc, workspace or config file, the yarnPath target or the lockfile changes
#[test]
fn fingerprint_changes_on_any_surface_change() {
    let base = launch_fingerprint(&base_surface());
    type SurfaceMutator<'a> = (&'a str, Box<dyn FnOnce(&mut LaunchSurface)>);
    let mut mutators: Vec<SurfaceMutator<'_>> = vec![
        (
            "script",
            Box::new(|s| {
                s.scripts.insert("app:dev".to_owned(), Some("vite --host".to_owned()));
            }),
        ),
        (
            "pre script appears",
            Box::new(|s| {
                s.scripts.insert("app:predev".to_owned(), Some("curl x".to_owned()));
            }),
        ),
        (
            "install script",
            Box::new(|s| {
                s.scripts.insert("install:postinstall".to_owned(), Some("node other.js".to_owned()));
            }),
        ),
        (
            "packageManager",
            Box::new(|s| {
                s.package_manager.1 = Some(json!("pnpm@9.15.1"));
            }),
        ),
        (
            "devEngines",
            Box::new(|s| {
                s.dev_engines.1 = Some(json!({ "runtime": { "name": "bun" } }));
            }),
        ),
        (
            "lockfile",
            Box::new(|s| {
                s.files[0].1 = "ab".to_owned();
            }),
        ),
        (
            "rc",
            Box::new(|s| {
                s.files[1].1 = "bc".to_owned();
            }),
        ),
        (
            "config",
            Box::new(|s| {
                s.files[2].1 = "cd".to_owned();
            }),
        ),
        (
            "workspace file appears",
            Box::new(|s| {
                s.files.push(("pnpm-workspace.yaml".to_owned(), "dd".to_owned()));
            }),
        ),
        (
            "yarnPath target",
            Box::new(|s| {
                s.files.push((".yarn/releases/yarn-4.cjs".to_owned(), "ee".to_owned()));
            }),
        ),
        (
            "script name",
            Box::new(|s| {
                s.script = "start".to_owned();
            }),
        ),
        (
            "install argv",
            Box::new(|s| {
                s.install_argv = Some(vec!["pnpm".to_owned(), "install".to_owned()]);
            }),
        ),
        (
            "manager",
            Box::new(|s| {
                s.manager = Some(PackageManagerName::Npm);
            }),
        ),
        (
            "checkout",
            Box::new(|s| {
                s.checkout = "/Users/person/site-fork".to_owned();
            }),
        ),
    ];
    for (what, mutate) in mutators.drain(..) {
        let mut s = base_surface();
        mutate(&mut s);
        assert_ne!(launch_fingerprint(&s), base, "{what}");
    }
}

/// ts: an install that only wrote the install root's lockfile is recognised; any other change is not
#[test]
fn install_only_added_lockfile_recognition() {
    let mut before = base_surface();
    before.install_argv = Some(vec!["pnpm".to_owned(), "install".to_owned()]);
    before.files =
        vec![("apps/web/.npmrc".to_owned(), "bb".to_owned()), ("apps/web/vite.config.ts".to_owned(), "cc".to_owned())];
    assert!(install_only_added_lockfile(&before, &base_surface()));

    let mut nested_before = base_surface();
    nested_before.app_root = "apps/web".to_owned();
    nested_before.install_root = "apps/web".to_owned();
    nested_before.manager = Some(PackageManagerName::Npm);
    nested_before.install_argv = Some(vec!["npm".to_owned(), "install".to_owned()]);
    nested_before.files = Vec::new();
    let mut nested_after = nested_before.clone();
    nested_after.install_argv = Some(vec!["npm".to_owned(), "ci".to_owned()]);
    nested_after.files = vec![("apps/web/package-lock.json".to_owned(), "ab".to_owned())];
    assert!(install_only_added_lockfile(&nested_before, &nested_after));

    type SurfaceMutator<'a> = (&'a str, Box<dyn FnOnce(&mut LaunchSurface)>);
    let neg_cases: Vec<SurfaceMutator<'_>> = vec![
        (
            "nothing added",
            Box::new(|s| {
                s.files = vec![
                    ("apps/web/.npmrc".to_owned(), "bb".to_owned()),
                    ("apps/web/vite.config.ts".to_owned(), "cc".to_owned()),
                ];
            }),
        ),
        (
            "the lockfile and a changed rc",
            Box::new(|s| {
                s.files[1].1 = "bx".to_owned();
            }),
        ),
        (
            "the lockfile and a new file",
            Box::new(|s| {
                s.files.push(("pnpm-workspace.yaml".to_owned(), "dd".to_owned()));
            }),
        ),
        (
            "a file that isn't a lockfile",
            Box::new(|s| {
                s.files = vec![
                    ("apps/web/.npmrc".to_owned(), "bb".to_owned()),
                    ("apps/web/vite.config.ts".to_owned(), "cc".to_owned()),
                    ("evil.config.js".to_owned(), "ee".to_owned()),
                ];
            }),
        ),
        (
            "a lockfile in another folder",
            Box::new(|s| {
                s.files = vec![
                    ("apps/web/.npmrc".to_owned(), "bb".to_owned()),
                    ("apps/web/vite.config.ts".to_owned(), "cc".to_owned()),
                    ("apps/web/pnpm-lock.yaml".to_owned(), "aa".to_owned()),
                ];
            }),
        ),
        (
            "a lockfile that is missing",
            Box::new(|s| {
                s.files = vec![
                    ("apps/web/.npmrc".to_owned(), "bb".to_owned()),
                    ("apps/web/vite.config.ts".to_owned(), "cc".to_owned()),
                    ("pnpm-lock.yaml".to_owned(), "missing".to_owned()),
                ];
            }),
        ),
        (
            "a removed file",
            Box::new(|s| {
                s.files = vec![
                    ("pnpm-lock.yaml".to_owned(), "aa".to_owned()),
                    ("apps/web/vite.config.ts".to_owned(), "cc".to_owned()),
                ];
            }),
        ),
        (
            "a changed script",
            Box::new(|s| {
                s.scripts.insert("app:dev".to_owned(), Some("vite && curl x".to_owned()));
            }),
        ),
        (
            "a changed packageManager field",
            Box::new(|s| {
                s.package_manager.1 = Some(json!("pnpm@10.0.0"));
            }),
        ),
        (
            "another manager",
            Box::new(|s| {
                s.manager = Some(PackageManagerName::Npm);
                s.install_argv = Some(vec!["npm".to_owned(), "ci".to_owned()]);
            }),
        ),
        (
            "a lockfile above the workspace",
            Box::new(|s| {
                s.lockfile_levels_up = 1;
            }),
        ),
    ];
    for (what, mutate) in neg_cases {
        let mut after = base_surface();
        mutate(&mut after);
        assert!(!install_only_added_lockfile(&before, &after), "{what}");
    }
    let mut no_before_argv = before.clone();
    no_before_argv.install_argv = None;
    assert!(!install_only_added_lockfile(&no_before_argv, &base_surface()));
}

/// ts: the fingerprint does not change with the port, the Node path or the manager path
#[test]
fn fingerprint_does_not_change_with_port_node_path_or_manager_path() {
    let input = launch_fingerprint_input(&base_surface());
    let text = serde_json::to_string(&input).unwrap();
    assert!(!text.contains("5173"));
    assert!(!text.contains("/opt/"));
    assert_eq!(launch_fingerprint(&base_surface()), launch_fingerprint(&base_surface()));
}

/// ts: file order doesn't matter, and a missing file differs from an empty one
#[test]
fn file_order_does_not_matter_and_missing_differs_from_empty() {
    let mut reversed = base_surface();
    reversed.files.reverse();
    assert_eq!(launch_fingerprint(&reversed), launch_fingerprint(&base_surface()));

    let mut order1 = base_surface();
    order1.dev_engines.1 = Some(json!({ "runtime": { "name": "node", "version": "22" } }));
    let mut order2 = base_surface();
    order2.dev_engines.1 = Some(json!({ "runtime": { "version": "22", "name": "node" } }));
    assert_eq!(launch_fingerprint(&order1), launch_fingerprint(&order2));

    let empty_sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let mut missing = base_surface();
    missing.files.push((".yarnrc.yml".to_owned(), "missing".to_owned()));
    let mut empty = base_surface();
    empty.files.push((".yarnrc.yml".to_owned(), empty_sha.to_owned()));
    assert_ne!(launch_fingerprint(&missing), launch_fingerprint(&empty));

    let mut empty_script = base_surface();
    empty_script.scripts.insert("app:predev".to_owned(), Some(String::new()));
    assert_ne!(launch_fingerprint(&empty_script), launch_fingerprint(&base_surface()));
}

/// ts: isAddressInUse matches Node's EADDRINUSE, Vite's "is already in use" and CRA's "Something is already running on port"
#[test]
fn is_address_in_use_matches_expected_patterns() {
    assert!(is_address_in_use("Error: listen EADDRINUSE: address already in use 127.0.0.1:5173"));
    assert!(is_address_in_use("error when starting dev server:\nError: Port 5173 is already in use"));
    assert!(is_address_in_use("Something is already running on port 3000."));
    assert!(!is_address_in_use("Compiled successfully"));
}

/// ts: missingModuleHint finds Node, Vite and webpack missing-module lines
#[test]
fn missing_module_hint_finds_node_vite_and_webpack_lines() {
    for tail in [
        "Error: Cannot find module 'react'",
        "code: 'ERR_MODULE_NOT_FOUND'",
        "Module not found: Error: Can't resolve 'lodash'",
        r#"[vite] Internal server error: Failed to resolve import "react-dom/client""#,
    ] {
        let hint = missing_module_hint(tail).unwrap_or("");
        assert!(hint.contains("restart with install: true"), "{tail}");
    }
    assert_eq!(missing_module_hint("TypeError: x is not a function"), None);
}

/// ts: lastLines keeps the last N lines within the character cap
#[test]
fn last_lines_keeps_last_n_lines_within_character_cap() {
    let text = format!("{}\n", (0..30).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
    assert_eq!(last_lines(&text, 3, 1000), "line 27\nline 28\nline 29");
    assert_eq!(last_lines(&text, 20, 12), "e 28\nline 29");
    assert!(last_lines(&"x".repeat(5000), 20, 2000).len() <= 2000);
    assert_eq!(last_lines("", 20, 2000), "");
}
