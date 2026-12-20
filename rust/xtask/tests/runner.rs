//! Rust-only: `xtask test` binary selection and the JUnit report of the `cargo test` fallback.

use aiden_xtask::junit::{self, Case, Outcome};
use aiden_xtask::runner::{Package, libtest_args, selection, suite_name};

fn package(lib: bool, tests: &[&str]) -> Package {
    Package { name: "aiden-x".to_owned(), lib, tests: tests.iter().map(|t| (*t).to_owned()).collect() }
}

fn args(runs: Vec<Vec<String>>) -> Vec<String> {
    runs.into_iter().map(|r| r.join(" ")).collect()
}

#[test]
fn default_and_ci_run_lib_and_every_binary_but_the_dedicated_ones() {
    let p = package(true, &["parity", "e2e", "golden", "manual", "smoke"]);
    for profile in ["default", "ci"] {
        assert_eq!(args(selection(profile, &p)), ["--lib", "--test parity", "--test smoke"]);
    }
    assert_eq!(args(selection("ci", &package(false, &["parity"]))), ["--test parity"]);
}

#[test]
fn dedicated_profiles_select_only_their_binary() {
    let p = package(true, &["parity", "e2e", "golden"]);
    assert_eq!(args(selection("e2e", &p)), ["--test e2e"]);
    assert_eq!(args(selection("golden", &p)), ["--test golden"]);
    assert!(selection("manual", &p).is_empty());

    let with_manual = package(true, &["parity", "manual"]);
    assert_eq!(args(selection("manual", &with_manual)), ["--test manual"]);
    assert_eq!(args(selection("ci", &with_manual)), ["--lib", "--test parity"]);
    assert_eq!(args(selection("default", &with_manual)), ["--lib", "--test parity"]);
}

#[test]
fn golden_and_manual_profiles_serialize_libtest_execution() {
    assert_eq!(libtest_args("golden"), ["--test-threads=1"]);
    assert_eq!(libtest_args("manual"), ["--test-threads=1"]);
    for profile in ["default", "ci", "e2e"] {
        assert!(libtest_args(profile).is_empty(), "{profile} should stay parallel");
    }
}

#[test]
fn suites_are_named_like_nextest_binary_ids() {
    assert_eq!(suite_name("aiden-json", &["--lib".to_owned()]), "aiden-json");
    assert_eq!(suite_name("aiden-json", &["--test".to_owned(), "parity".to_owned()]), "aiden-json::parity");
}

#[test]
fn libtest_lines_become_junit_cases() {
    let output = "\nrunning 4 tests\ntest guards::a ... ok\ntest guards::b ... FAILED\ntest guards::c ... ignored, slow\ntest guards::d - should panic ... ok\n\ntest result: FAILED. 2 passed; 1 failed; 1 ignored\n";
    let cases = junit::from_libtest("aiden-json::parity", output);
    let outcomes: Vec<_> = cases.iter().map(|c| (c.name.as_str(), c.outcome)).collect();
    assert_eq!(
        outcomes,
        [
            ("guards::a", Outcome::Passed),
            ("guards::b", Outcome::Failed),
            ("guards::c", Outcome::Skipped),
            ("guards::d - should panic", Outcome::Passed)
        ]
    );
}

#[test]
fn junit_round_trips_and_escapes_names() {
    let cases = vec![
        Case { suite: "a::parity".into(), name: "m::<odd> & \"name\"".into(), outcome: Outcome::Passed },
        Case { suite: "a::parity".into(), name: "m::failed".into(), outcome: Outcome::Failed },
        Case { suite: "b".into(), name: "m::skipped".into(), outcome: Outcome::Skipped },
    ];
    let xml = junit::write(&cases);
    assert!(xml.contains("&lt;odd&gt; &amp; &quot;name&quot;"));
    assert_eq!(junit::parse(&xml), cases);
}
