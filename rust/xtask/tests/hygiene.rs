//! Behavioral tests for `cargo xtask hygiene` down-only ratchets and source scans.

use std::path::Path;

use aiden_xtask::hygiene::{
    HygieneReport, check_desktop_ceilings, check_file_size, check_folder_shape, check_net_trust, check_private_strings,
    check_spawn_lock, count_app_effective_fields, run,
};
use aiden_xtask::paths::Repo;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap_or_else(|e| panic!("mkdir {rel}: {e}"));
    }
    std::fs::write(&p, text).unwrap_or_else(|e| panic!("write {rel}: {e}"));
}

fn lines_of(n: usize) -> String {
    (0..n).map(|i| format!("// line {i}\n")).collect()
}

#[test]
fn file_size_enforces_limit_growth_warning_and_stale_entries() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repo::at(dir.path());

    // New 1,600-line file fails; 900-line file warns only.
    write(dir.path(), "rust/crates/demo/src/big.rs", &lines_of(1600));
    write(dir.path(), "rust/crates/demo/src/med.rs", &lines_of(900));
    let mut report = HygieneReport::default();
    check_file_size(&repo, &mut report).unwrap();
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].contains("rust/crates/demo/src/big.rs"));
    assert_eq!(report.warnings.len(), 1, "{report:?}");
    assert!(report.warnings[0].contains("rust/crates/demo/src/med.rs"));

    // Baselining big.rs at 1600 passes.
    write(dir.path(), "rust/xtask/baselines/file-size-exceptions.txt", "rust/crates/demo/src/big.rs 1600\n");
    let mut report = HygieneReport::default();
    check_file_size(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");

    // Growing by even 1 line fails.
    write(dir.path(), "rust/crates/demo/src/big.rs", &lines_of(1601));
    let mut report = HygieneReport::default();
    check_file_size(&repo, &mut report).unwrap();
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].contains("grew to 1601"));

    // Shrinking to 1,550 passes with a lowerable warning.
    write(dir.path(), "rust/crates/demo/src/big.rs", &lines_of(1550));
    let mut report = HygieneReport::default();
    check_file_size(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.warnings.iter().any(|w| w.contains("can be lowered from 1600 to 1550")), "{report:?}");

    // Dropping <= 1,500 makes the baseline stale (hard error).
    write(dir.path(), "rust/crates/demo/src/big.rs", &lines_of(1400));
    let mut report = HygieneReport::default();
    check_file_size(&repo, &mut report).unwrap();
    assert!(report.errors.iter().any(|e| e.contains("stale baseline entry")), "{report:?}");
}

#[test]
fn folder_shape_enforces_breadth_and_prefix_families() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repo::at(dir.path());

    // Anchored family: foo.rs + foo_a.rs + foo_b.rs (3 members).
    // Unanchored family: bar_a.rs + bar_b.rs + bar_c.rs (3 members).
    // Non-family: baz_a.rs + baz_b.rs (only 2 unanchored).
    for name in ["mod.rs", "foo.rs", "foo_a.rs", "foo_b.rs", "bar_a.rs", "bar_b.rs", "bar_c.rs", "baz_a.rs", "baz_b.rs"]
    {
        write(dir.path(), &format!("rust/crates/demo/src/{name}"), "pub fn x() {}\n");
    }
    let mut report = HygieneReport::default();
    check_folder_shape(&repo, &mut report).unwrap();
    assert_eq!(report.errors.len(), 2, "{report:?}");
    assert!(report.errors.iter().any(|e| e.contains("`foo_*`")));
    assert!(report.errors.iter().any(|e| e.contains("`bar_*`")));

    // Baseline both families at 3 -> passes.
    write(
        dir.path(),
        "rust/xtask/baselines/folder-shape-exceptions.txt",
        "family rust/crates/demo/src bar 3\nfamily rust/crates/demo/src foo 3\n",
    );
    let mut report = HygieneReport::default();
    check_folder_shape(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");

    // Growing `foo` family to 4 fails.
    write(dir.path(), "rust/crates/demo/src/foo_c.rs", "pub fn x() {}\n");
    let mut report = HygieneReport::default();
    check_folder_shape(&repo, &mut report).unwrap();
    assert!(report.errors.iter().any(|e| e.contains("`foo_*`") && e.contains("grew to 4")), "{report:?}");

    // Dir breadth > 60 fails unless baselined; 41..=60 warns only.
    for i in 0..45 {
        write(dir.path(), &format!("rust/crates/wide/src/f{i}.rs"), "pub fn f() {}\n");
    }
    let mut report = HygieneReport::default();
    check_folder_shape(&repo, &mut report).unwrap();
    assert!(report.warnings.iter().any(|w| w.contains("rust/crates/wide/src") && w.contains("45 .rs")), "{report:?}");

    for i in 45..61 {
        write(dir.path(), &format!("rust/crates/wide/src/f{i}.rs"), "pub fn f() {}\n");
    }
    let mut report = HygieneReport::default();
    check_folder_shape(&repo, &mut report).unwrap();
    assert!(report.errors.iter().any(|e| e.contains("rust/crates/wide/src") && e.contains("61 .rs")), "{report:?}");
}

#[test]
fn desktop_ceilings_checks_root_rs_and_expands_cluster_wrappers() {
    let app_rs = r#"
        pub struct DomainService {
            pub inner_a: u32,
            pub inner_b: u32,
        }

        pub struct InlineReactiveCluster {
            pub alpha: rune::Tracked<bool>,
            pub beta: rune::Tracked<usize>,
        }

        pub struct App {
            pub direct_one: usize,
            /// doc comment with : colon
            #[cfg(target_os = "macos")]
            pub(crate) map: std::collections::HashMap<String, (u32, u32)>,
            pub service: DomainService,
            pub inline_cluster: InlineReactiveCluster,
            pub shell_cluster: crate::shell::app_state::ShellCluster,
            pub boxed_cluster: Box<crate::shell::app_state::BoxedCluster>,
            pub nested_wrapped: Option<Box<Tracked<crate::shell::app_state::ShellCluster>>>,
        }
        #[cfg(test)]
        mod tests {
            // Must be ignored and never overwrite the real `struct App` count.
            struct App {
                pub only_one: usize,
            }
        }
    "#;
    let app_state_rs = r#"
        pub struct NestedLeaf {
            pub x: u8,
            pub y: u8,
        }
        pub struct ShellCluster {
            pub one: bool,
            pub nested: NestedLeaf,
        }
        pub struct BoxedCluster {
            pub p: u32,
            pub q: u32,
            pub r: u32,
        }
    "#;
    // direct_one(1) + map(1) + service(1, not a cluster) + inline_cluster(2)
    // + shell_cluster(1 + 2) + boxed_cluster(3) + nested_wrapped(1 + 2) = 14.
    let count = count_app_effective_fields(app_rs, &[app_state_rs]).unwrap();
    assert_eq!(count, 14);

    let dir = tempfile::tempdir().unwrap();
    let repo = Repo::at(dir.path());
    write(dir.path(), "rust/apps/aiden-desktop/src/app.rs", app_rs);
    write(dir.path(), "rust/apps/aiden-desktop/src/lib.rs", "pub mod app;\n");
    write(dir.path(), "rust/apps/aiden-desktop/src/shell/app_state.rs", app_state_rs);
    write(dir.path(), "rust/xtask/baselines/desktop-ceilings.txt", "desktop_root_rs 2\napp_effective_fields 14\n");

    let mut report = HygieneReport::default();
    check_desktop_ceilings(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");

    // Adding a 3rd root `.rs` file breaches `desktop_root_rs`.
    write(dir.path(), "rust/apps/aiden-desktop/src/extra.rs", "pub fn extra() {}\n");
    let mut report = HygieneReport::default();
    check_desktop_ceilings(&repo, &mut report).unwrap();
    assert!(report.errors.iter().any(|e| e.contains("3 root .rs files")), "{report:?}");
}

#[test]
fn private_strings_blocks_tailnet_cgnat_and_personal_home_paths() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repo::at(dir.path());

    let bad_home = ["/", "Users", "/foo/project"].concat();
    let bad_win = ["C:\\", "Users", "\\foo\\project"].concat();
    let bad_win_lower = ["c:\\", "users", "\\foo\\project"].concat();
    let bad_ts = ["my-mac", ".tail1234", ".ts.net"].concat();
    let bad_cgnat = ["100", ".64.1.2"].concat();

    let clean = r#"
        pub const OK_TS: &str = "studio.example.ts.net";
        pub const OK_BARE_EXAMPLE: &str = "example.ts.net";
        pub const OK_SUFFIX: &str = ".ts.net";
        pub const OK_MAGIC_DNS: &str = "100.100.100.200";
        pub const OK_CIDR_DOC: &str = "100.64.0.0/10";
        pub const OK_NON_CGNAT_LO: &str = "100.63.0.1";
        pub const OK_NON_CGNAT_HI: &str = "100.128.0.1";
        pub const OK_HOME: &str = "/Users/me/project";
    "#;
    write(dir.path(), "rust/crates/demo/src/clean.rs", clean);
    let mut report = HygieneReport::default();
    check_private_strings(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");

    let leaky = format!(
        "const A: &str = \"{bad_home}\";\nconst B: &str = \"{bad_win}\";\nconst B2: &str = \"{bad_win_lower}\";\nconst C: &str = \"{bad_ts}\";\nconst D: &str = \"{bad_cgnat}\";\n"
    );
    write(dir.path(), "rust/crates/demo/src/leaky.rs", &leaky);
    let mut report = HygieneReport::default();
    check_private_strings(&repo, &mut report).unwrap();
    assert_eq!(report.errors.len(), 5, "{report:?}");
    // Diagnostics must never echo the matched private literal.
    assert!(report.errors.iter().all(|e| !e.contains("tail1234") && !e.contains("100.64.1.2")), "{report:?}");

    // Down-only baseline accepts seeded counts and blocks growth.
    write(
        dir.path(),
        "rust/xtask/baselines/private-strings-exceptions.txt",
        "rust/crates/demo/src/leaky.rs cgnat 1\nrust/crates/demo/src/leaky.rs home-path 3\nrust/crates/demo/src/leaky.rs tailnet 1\n",
    );
    let mut report = HygieneReport::default();
    check_private_strings(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");

    write(dir.path(), "rust/crates/demo/src/leaky.rs", &format!("{leaky}const E: &str = \"{bad_cgnat}\";\n"));
    let mut report = HygieneReport::default();
    check_private_strings(&repo, &mut report).unwrap();
    assert!(report.errors.iter().any(|e| e.contains("2 cgnat hits")), "{report:?}");
}

#[test]
fn net_trust_enforces_aiden_net_trust_and_ignores_comments_strings_and_tests() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repo::at(dir.path());

    // Inside `aiden-net-trust`, direct builder calls are allowed.
    write(
        dir.path(),
        "rust/crates/aiden-net-trust/src/lib.rs",
        "pub fn mk() { let _ = ureq::Agent::config_builder(); }\n",
    );
    // Clean crate with comments, strings, and #[cfg(test)] using ureq directly passes.
    write(
        dir.path(),
        "rust/crates/demo/src/ok.rs",
        r#"
        // ureq::Agent::config_builder()
        pub const DOC: &str = "ureq::Agent::new_with_defaults()";
        pub fn prod() {
            let _ = aiden_net_trust::agent_config();
            let _ = rustls::ClientConfig::builder_with_provider(aiden_net_trust::ring_provider().into());
        }
        #[cfg(test)]
        mod tests {
            fn helper() { let _ = ureq::Agent::config_builder(); }
        }
        "#,
    );
    let mut report = HygieneReport::default();
    check_net_trust(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");

    // Direct production bypasses fail.
    write(
        dir.path(),
        "rust/crates/demo/src/bad.rs",
        "pub fn a() { let _ = ureq::Agent::config_builder(); let _ = ureq::get(\"https://x\"); let _ = rustls::ClientConfig::builder(); }\n",
    );
    let mut report = HygieneReport::default();
    check_net_trust(&repo, &mut report).unwrap();
    assert_eq!(report.errors.len(), 3, "{report:?}");

    // Baselining at 3 passes; removing bypasses makes baseline stale.
    write(dir.path(), "rust/xtask/baselines/net-trust-exceptions.txt", "rust/crates/demo/src/bad.rs 3\n");
    let mut report = HygieneReport::default();
    check_net_trust(&repo, &mut report).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");

    write(dir.path(), "rust/crates/demo/src/bad.rs", "pub fn a() { let _ = aiden_net_trust::agent_config(); }\n");
    let mut report = HygieneReport::default();
    check_net_trust(&repo, &mut report).unwrap();
    assert!(report.errors.iter().any(|e| e.contains("stale baseline entry")), "{report:?}");
}

#[test]
fn spawn_lock_refuses_starts_and_listeners_outside_it() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repo::at(dir.path());
    let check = || {
        let mut report = HygieneReport::default();
        check_spawn_lock(&repo, &mut report).unwrap();
        report.errors
    };

    // Locked calls, calls of the same name on other things, comments, strings and tests pass.
    write(
        dir.path(),
        "rust/crates/demo/src/ok.rs",
        r#"
        // Command::new("ls").output()
        use std::process::Command;
        pub fn prod(client: Client, thread: std::thread::Builder) {
            let _ = Command::new("ls").arg("Command::new(1).spawn()").output_locked();
            let _ = with_spawn_lock(|| {
                let mut command = Command::new("ls");
                command.spawn()
            });
            let (a, b) = with_spawn_lock(UnixStream::pair).unwrap();
            let status = client.get("https://x").status();
            let _ = thread.spawn(move || status);
            let _ = self.spawn();
        }
        #[cfg(test)]
        mod tests {
            fn helper() { let _ = std::net::TcpListener::bind("127.0.0.1:0"); }
        }
        "#,
    );
    write(
        dir.path(),
        "rust/crates/aiden-testkit/src/lib.rs",
        "pub fn t() { let _ = Command::new(\"git\").output(); }\n",
    );
    assert_eq!(check(), Vec::<String>::new());

    let starts = [
        r#"let _ = std::process::Command::new("ls").arg("-l").output();"#,
        "let _ = Command::new(\"ls\")\n    .args([1, 2])\n    .stdin(Stdio::null())\n    .status();",
        r#"let mut ls = Command::new("ls"); let _ = ls.status();"#,
        "fn run(ls: &mut Command) { drop(ls.output()); }",
        "fn git(dir: &Path) -> Command { make(dir) }\nfn g() { let mut ls = git(dir); drop(ls.output()); }",
        "fn git(dir: &Path) -> std::io::Result<Command> { make(dir) }\nfn g() { drop(git(dir)?.arg(1).status()); }",
        "let mut ls = tokio::process::Command::from(program); let _ = ls.output().await;",
        r#"let mut ls =
            crate::programs::list(dir); drop(ls.output());"#,
        "let child = build(program)?.spawn()?;",
        r#"let _ = tokio::net::TcpListener::bind("127.0.0.1:0").await;"#,
        "let _ = UnixListener::bind(&path);",
        "let _ = UnixStream::pair();",
        "let _ = std::io::pipe();",
        r#"drop(with_spawn_lock(|| ())); let _ = Command::new("ls").spawn();"#,
    ];
    // A function of another file that returns a command.
    let programs = "pub fn list(dir: &Path) -> Option<std::process::Command> { make(dir) }\n";
    write(dir.path(), "rust/crates/demo/src/programs.rs", programs);
    for start in starts {
        write(
            dir.path(),
            "rust/crates/demo/src/bad.rs",
            &format!("use std::process::Command;\nfn f() {{\n{start}\n}}\n"),
        );
        let errors = check();
        assert_eq!(errors.len(), 1, "{start}: {errors:?}");
        assert!(errors[0].starts_with("spawn-lock: rust/crates/demo/src/bad.rs:"), "{errors:?}");
    }

    // The baseline only goes down: more hits, fewer hits and no hits all fail until it is right.
    let baseline = |count: usize| {
        let line = format!("rust/crates/demo/src/bad.rs {count}\n");
        write(dir.path(), "rust/xtask/baselines/spawn-lock-exceptions.txt", &line);
    };
    baseline(1);
    assert_eq!(check(), Vec::<String>::new());
    baseline(2);
    assert!(check()[0].contains("lower its baseline from 2"), "{:?}", check());
    baseline(1);
    let two = r#"fn f() { drop(Command::new("a").spawn()); drop(Command::new("b").spawn()); }"#;
    write(dir.path(), "rust/crates/demo/src/bad.rs", two);
    assert!(check()[0].contains("has 2 start(s)"), "{:?}", check());
    write(dir.path(), "rust/crates/demo/src/bad.rs", "fn f() {}\n");
    assert!(check()[0].contains("stale baseline entry"), "{:?}", check());
}

#[test]
fn this_workspace_passes_hygiene() {
    let report = run(&Repo::from_build()).unwrap();
    assert_eq!(report.errors, Vec::<String>::new());
}
