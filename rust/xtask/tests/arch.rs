//! Rust-only: arch-check rules (master plan 2.1) on synthetic members and on this workspace.

use aiden_xtask::arch::{
    Dep, Member, RESPONSE_READER_ALLOWLIST, check_feature_allowlist_entries, check_layers, check_metadata,
    check_rune_rev, check_sources, check_transitive_layers, run,
};
use aiden_xtask::paths::Repo;

fn member(name: &str, dir: &str, deps: &[(&str, &str)]) -> Member {
    Member {
        name: name.to_owned(),
        dir: dir.to_owned(),
        deps: deps.iter().map(|(n, k)| Dep { name: (*n).to_owned(), kind: (*k).to_owned() }).collect(),
    }
}

fn workspace() -> Vec<Member> {
    vec![
        member("aiden-core", "crates/aiden-core", &[]),
        member("aiden-testkit", "crates/aiden-testkit", &[("aiden-core", "normal")]),
        member("aiden-icons", "crates/aiden-icons", &[("rune", "normal")]),
        member("aiden-ui", "crates/aiden-ui", &[("rune", "normal"), ("aiden-icons", "normal")]),
        member("aiden-shell", "crates/aiden-shell", &[("rune", "normal"), ("aiden-ui", "normal")]),
        member(
            "aiden-feature-a",
            "features/a",
            &[("rune", "normal"), ("aiden-ui", "normal"), ("aiden-testkit", "dev")],
        ),
        member("aiden-feature-b", "features/b", &[("rune", "normal"), ("aiden-core", "normal")]),
        member("aiden-desktop", "apps/aiden-desktop", &[("aiden-feature-a", "normal"), ("aiden-feature-b", "normal")]),
        member("aiden-e2e", "crates/aiden-e2e", &[("aiden-desktop", "normal"), ("aiden-testkit", "normal")]),
    ]
}

#[test]
fn a_layered_workspace_passes() {
    assert_eq!(check_layers(&workspace()), Vec::<String>::new());
}

#[test]
fn each_layer_rule_is_enforced() {
    let cases: [(&str, &str, &str, &str); 6] = [
        ("aiden-core", "rune", "normal", "headless crate depends on Rune"),
        ("aiden-core", "aiden-ui", "normal", "headless crates never depend on Rune or feature crates"),
        ("aiden-feature-b", "aiden-feature-a", "normal", "features never depend on another feature"),
        ("aiden-icons", "aiden-ui", "normal", "breaks the foundation order"),
        ("aiden-core", "aiden-testkit", "normal", "dev-only crate outside [dev-dependencies]"),
        ("aiden-ui", "aiden-desktop", "normal", "only apps and dev crates depend on apps"),
    ];
    for (from, to, kind, message) in cases {
        let mut members = workspace();
        let m = members.iter_mut().find(|m| m.name == from).unwrap();
        m.deps.push(Dep { name: to.to_owned(), kind: kind.to_owned() });
        let errors = check_layers(&members);
        assert!(errors.iter().any(|e| e.contains(message)), "{from} -> {to}: {errors:?}");
    }
}

#[test]
fn one_rune_rev_in_the_lockfile() {
    let one = "source = \"git+https://github.com/x/rune?rev=abc#abc\"\nsource = \"git+https://github.com/x/rune?rev=abc#abc\"\n";
    assert!(check_rune_rev(one).is_empty());
    let two = format!("{one}source = \"git+https://github.com/x/rune?rev=def#def\"\n");
    assert_eq!(check_rune_rev(&two).len(), 1);
}

#[test]
fn this_workspace_passes_arch_check() {
    assert_eq!(run(&Repo::from_build()).unwrap(), Vec::<String>::new());
}

type DepSpec<'a> = (&'a str, Option<&'a str>);
type WsPkg<'a> = (&'a str, &'a str, &'a [DepSpec<'a>]);
type ExtPkg<'a> = (&'a str, &'a [DepSpec<'a>]);

fn synthetic_metadata(ws_pkgs: &[WsPkg<'_>], ext_pkgs: &[ExtPkg<'_>]) -> serde_json::Value {
    let mut packages = Vec::new();
    let mut workspace_members = Vec::new();
    let mut nodes = Vec::new();

    for &(name, dir, deps) in ws_pkgs {
        let id = format!("ws:{name}");
        workspace_members.push(serde_json::Value::String(id.clone()));
        let manifest_deps: Vec<_> =
            deps.iter().map(|(dep_name, kind)| serde_json::json!({ "name": dep_name, "kind": kind })).collect();
        packages.push(serde_json::json!({
            "id": id,
            "name": name,
            "manifest_path": format!("/repo/rust/{dir}/Cargo.toml"),
            "dependencies": manifest_deps,
        }));
        let node_deps: Vec<_> = deps
            .iter()
            .map(|(dep_name, kind)| {
                let target_id = if ws_pkgs.iter().any(|(n, _, _)| n == dep_name) {
                    format!("ws:{dep_name}")
                } else {
                    format!("ext:{dep_name}")
                };
                serde_json::json!({
                    "name": dep_name.replace('-', "_"),
                    "pkg": target_id,
                    "dep_kinds": [{ "kind": kind, "target": serde_json::Value::Null }],
                })
            })
            .collect();
        nodes.push(serde_json::json!({ "id": id, "deps": node_deps }));
    }

    for &(name, deps) in ext_pkgs {
        let id = format!("ext:{name}");
        packages.push(serde_json::json!({
            "id": id,
            "name": name,
            "manifest_path": format!("/cargo/{name}/Cargo.toml"),
            "dependencies": [],
        }));
        let node_deps: Vec<_> = deps
            .iter()
            .map(|(dep_name, kind)| {
                let target_id = if ws_pkgs.iter().any(|(n, _, _)| n == dep_name) {
                    format!("ws:{dep_name}")
                } else {
                    format!("ext:{dep_name}")
                };
                serde_json::json!({
                    "name": dep_name.replace('-', "_"),
                    "pkg": target_id,
                    "dep_kinds": [{ "kind": kind, "target": serde_json::Value::Null }],
                })
            })
            .collect();
        nodes.push(serde_json::json!({ "id": id, "deps": node_deps }));
    }

    serde_json::json!({
        "workspace_root": "/repo/rust",
        "workspace_members": workspace_members,
        "packages": packages,
        "resolve": { "nodes": nodes },
    })
}

#[test]
fn transitive_layer_violations_and_cycles_are_caught() {
    let rust_dir = std::path::Path::new("/repo/rust");

    // 1. Headless crate transitively pulls in Rune via an external crate.
    let meta = synthetic_metadata(
        &[("aiden-core", "crates/aiden-core", &[("helper-ext", None)])],
        &[("helper-ext", &[("rune-core", None)]), ("rune-core", &[])],
    );
    let errs = check_metadata(rust_dir, &meta);
    assert!(
        errs.iter()
            .any(|e| e.contains("aiden-core -> helper-ext -> rune-core") && e.contains("transitively depends on Rune")),
        "{errs:?}"
    );

    // 2. Feature transitively depends on another Feature via a helper crate.
    let meta = synthetic_metadata(
        &[
            ("aiden-feature-a", "features/a", &[("aiden-mid", None)]),
            ("aiden-mid", "crates/aiden-mid", &[("aiden-feature-b", None)]),
            ("aiden-feature-b", "features/b", &[]),
        ],
        &[],
    );
    let errs = check_transitive_layers(rust_dir, &meta);
    assert!(
        errs.iter().any(|e| e.contains("aiden-feature-a -> aiden-mid -> aiden-feature-b")
            && e.contains("features never transitively depend on another feature")),
        "{errs:?}"
    );

    // 3. Dev-only crate reachable transitively via normal dep.
    let meta = synthetic_metadata(
        &[
            ("aiden-core", "crates/aiden-core", &[("aiden-mid", None)]),
            ("aiden-mid", "crates/aiden-mid", &[("aiden-testkit", None)]),
            ("aiden-testkit", "crates/aiden-testkit", &[]),
        ],
        &[],
    );
    let errs = check_transitive_layers(rust_dir, &meta);
    assert!(
        errs.iter().any(|e| e.contains("aiden-core -> aiden-mid -> aiden-testkit") && e.contains("dev-only crate")),
        "{errs:?}"
    );

    // 4. Workspace cycle detection.
    let meta = synthetic_metadata(
        &[("aiden-a", "crates/aiden-a", &[("aiden-b", None)]), ("aiden-b", "crates/aiden-b", &[("aiden-a", None)])],
        &[],
    );
    let errs = check_transitive_layers(rust_dir, &meta);
    assert!(errs.iter().any(|e| e.contains("dependency cycle:")), "{errs:?}");
}

#[test]
fn dev_edges_and_e2e_harness_do_not_trigger_transitive_false_positives() {
    let rust_dir = std::path::Path::new("/repo/rust");
    let meta = synthetic_metadata(
        &[
            ("aiden-core", "crates/aiden-core", &[("aiden-testkit", Some("dev"))]),
            ("aiden-testkit", "crates/aiden-testkit", &[("aiden-ui", None)]),
            ("aiden-ui", "crates/aiden-ui", &[("rune", None)]),
            ("aiden-feature-a", "features/a", &[("aiden-ui", None), ("rune", None)]),
            ("aiden-desktop", "apps/aiden-desktop", &[("aiden-feature-a", None)]),
            ("aiden-e2e", "crates/aiden-e2e", &[("aiden-desktop", None), ("aiden-testkit", None)]),
        ],
        &[("rune", &[])],
    );
    assert_eq!(check_metadata(rust_dir, &meta), Vec::<String>::new());
}

#[test]
fn feature_forbid_unsafe_code_is_enforced_with_down_only_allowlist() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repo::at(dir.path());
    let write = |rel: &str, body: &str| {
        let p = dir.path().join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap_or_else(|e| panic!("mkdir {rel}: {e}"));
        }
        std::fs::write(&p, body).unwrap_or_else(|e| panic!("write {rel}: {e}"));
    };

    // Unlisted feature without `#![forbid(unsafe_code)]` fails.
    write("rust/features/new-feat/src/lib.rs", "pub fn ok() {}\n");
    // Allowlisted feature without `#![forbid(unsafe_code)]` passes.
    write("rust/features/devices/src/lib.rs", "pub fn ok() {}\n");
    let members = vec![
        member("aiden-feature-new", "features/new-feat", &[]),
        member("aiden-feature-devices", "features/devices", &[]),
    ];
    let errs = check_sources(&repo, &members);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("features/new-feat/src/lib.rs") && errs[0].contains("forbid(unsafe_code)"));

    // Adding `#![forbid(unsafe_code)]` to new-feat makes it pass; adding it to allowlisted
    // `features/devices` triggers the down-only stale allowlist prompt.
    write("rust/features/new-feat/src/lib.rs", "#![forbid(unsafe_code)]\npub fn ok() {}\n");
    write("rust/features/devices/src/lib.rs", "#![forbid(unsafe_code)]\npub fn ok() {}\n");
    let errs = check_sources(&repo, &members);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("FEATURE_UNSAFE_ALLOWLIST"));

    // Deleted/missing allowlisted feature crates are reported as stale.
    let stale = check_feature_allowlist_entries(&members);
    assert!(stale.iter().any(|e| e.contains("features/subagents")), "{stale:?}");
    assert!(stale.iter().any(|e| e.contains("features/terminal")), "{stale:?}");
}

/// The clippy rule on raw response readers has no exception outside the reviewed list, and the list
/// names no file that stopped needing it.
#[test]
fn response_reader_exceptions_are_listed_and_still_needed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = Repo::at(tmp.path());
    let dir = repo.rust().join("crates/aiden-web/src");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let marker = ["#[allow(clippy::", "disallowed_methods, reason = \"x\")]\nfn read() {}\n"].concat();
    std::fs::write(dir.join("transport.rs"), &marker).expect("listed file");
    std::fs::write(dir.join("other.rs"), &marker).expect("unlisted file");
    let errs = check_sources(&repo, &[member("aiden-web", "crates/aiden-web", &[])]);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("crates/aiden-web/src/other.rs"), "{errs:?}");

    let real = Repo::from_build();
    for file in RESPONSE_READER_ALLOWLIST {
        let text = std::fs::read_to_string(real.root.join(file)).unwrap_or_default();
        assert!(text.contains(&["allow(clippy::", "disallowed_methods"].concat()), "stale entry {file}");
    }
}
