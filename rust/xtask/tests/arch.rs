//! Rust-only: arch-check rules (master plan 2.1) on synthetic members and on this workspace.

use aiden_xtask::arch::{Dep, Member, check_layers, check_rune_rev, run};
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
