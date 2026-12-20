//! `cargo xtask test --profile <p> [-p <crate>...]` (master plan 7.1).
//!
//! Uses `cargo nextest run --profile <p>` when cargo-nextest is installed. Otherwise runs
//! `cargo test` once per selected test binary (same selection as `.config/nextest.toml`: by
//! binary name, never by test name) and writes the JUnit report nextest would have written, at
//! `<target>/nextest/<profile>/junit.xml`.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::junit::{self, Case, Outcome};
use crate::paths::Repo;

/// Test profiles (`.config/nextest.toml`).
pub const PROFILES: [&str; 5] = ["default", "ci", "e2e", "golden", "manual"];

/// Binaries that only their own profile runs.
pub const DEDICATED_BINARIES: [&str; 3] = ["e2e", "golden", "manual"];

/// One package's targets, from `cargo metadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// Package name.
    pub name: String,
    /// Has a lib target.
    pub lib: bool,
    /// Integration test target names.
    pub tests: Vec<String>,
}

/// Which `cargo test` target selections a profile runs for a package.
pub fn selection(profile: &str, package: &Package) -> Vec<Vec<String>> {
    let mut runs = Vec::new();
    match profile {
        "e2e" | "golden" | "manual" => {
            if package.tests.iter().any(|t| t == profile) {
                runs.push(vec!["--test".to_owned(), profile.to_owned()]);
            }
        }
        _ => {
            if package.lib {
                runs.push(vec!["--lib".to_owned()]);
            }
            for test in package.tests.iter().filter(|t| !DEDICATED_BINARIES.contains(&t.as_str())) {
                runs.push(vec!["--test".to_owned(), test.clone()]);
            }
        }
    }
    runs
}

/// Extra libtest arguments for a profile in the `cargo test` fallback.
///
/// Mirrors `.config/nextest.toml` `test-group = "serial"` overrides: both `golden` and `manual`
/// (opt-in timing/perf suites) run single-threaded so parallel tests do not skew timings or shared
/// snapshots.
pub fn libtest_args(profile: &str) -> Vec<&'static str> {
    if matches!(profile, "golden" | "manual") { vec!["--test-threads=1"] } else { Vec::new() }
}

/// The suite name nextest gives a binary: `<crate>` for the lib, `<crate>::<test>` otherwise.
pub fn suite_name(package: &str, args: &[String]) -> String {
    match args {
        [flag, name] if flag == "--test" => format!("{package}::{name}"),
        _ => package.to_owned(),
    }
}

/// Workspace packages and the target directory, from `cargo metadata`.
pub fn metadata(repo: &Repo) -> Result<(Vec<Package>, PathBuf), String> {
    let output = Command::new("cargo")
        .current_dir(repo.rust())
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err("cargo metadata failed".to_owned());
    }
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let target = value
        .get("target_directory")
        .and_then(|t| t.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.rust().join("target"));
    let mut packages = Vec::new();
    for package in value.get("packages").and_then(|p| p.as_array()).into_iter().flatten() {
        let name = package.get("name").and_then(|n| n.as_str()).unwrap_or_default().to_owned();
        let mut lib = false;
        let mut tests = Vec::new();
        for target in package.get("targets").and_then(|t| t.as_array()).into_iter().flatten() {
            let kinds: Vec<&str> = target
                .get("kind")
                .and_then(|k| k.as_array())
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str())
                .collect();
            let target_name = target.get("name").and_then(|n| n.as_str()).unwrap_or_default();
            if kinds.iter().any(|k| matches!(*k, "lib" | "rlib" | "proc-macro")) {
                lib = true;
            }
            if kinds.contains(&"test") {
                tests.push(target_name.to_owned());
            }
        }
        packages.push(Package { name, lib, tests });
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((packages, target))
}

/// Whether `cargo nextest` is installed.
pub fn nextest_available() -> bool {
    Command::new("cargo")
        .args(["nextest", "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Run the profile. Returns whether every test passed.
pub fn run(repo: &Repo, profile: &str, crates: &[String], force_fallback: bool) -> Result<bool, String> {
    if !PROFILES.contains(&profile) {
        return Err(format!("unknown profile `{profile}` (expected one of {})", PROFILES.join(", ")));
    }
    if !force_fallback && nextest_available() {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(repo.rust()).args(["nextest", "run", "--locked", "--profile", profile, "--no-tests=pass"]);
        if crates.is_empty() {
            cmd.args(["--workspace", "--exclude", "aiden-browser-engine"]);
        }
        for c in crates {
            cmd.args(["-p", c]);
        }
        let status = cmd.status().map_err(|e| format!("cargo nextest: {e}"))?;
        return Ok(status.success());
    }
    let (packages, target) = metadata(repo)?;
    let selected: Vec<&Package> = if crates.is_empty() {
        packages.iter().filter(|p| p.name != "aiden-browser-engine").collect()
    } else {
        let mut out = Vec::new();
        for c in crates {
            out.push(packages.iter().find(|p| &p.name == c).ok_or_else(|| format!("no workspace package `{c}`"))?);
        }
        out
    };
    let mut cases: Vec<Case> = Vec::new();
    let mut ok = true;
    for package in selected {
        for args in selection(profile, package) {
            let mut cmd = Command::new("cargo");
            cmd.current_dir(repo.rust()).args(["test", "--locked", "-p", &package.name]).args(&args).arg("--");
            cmd.args(libtest_args(profile));
            let output = cmd.stderr(Stdio::inherit()).output().map_err(|e| format!("cargo test: {e}"))?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            print!("{stdout}");
            let suite = suite_name(&package.name, &args);
            let parsed = junit::from_libtest(&suite, &stdout);
            if !output.status.success() {
                ok = false;
                if !parsed.iter().any(|c| c.outcome == Outcome::Failed) {
                    cases.push(Case {
                        suite: suite.clone(),
                        name: "<build or harness failure>".to_owned(),
                        outcome: Outcome::Failed,
                    });
                }
            }
            cases.extend(parsed);
        }
    }
    let dir = target.join("nextest").join(profile);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join("junit.xml");
    std::fs::write(&path, junit::write(&cases)).map_err(|e| format!("{}: {e}", path.display()))?;
    let passed = cases.iter().filter(|c| c.outcome == Outcome::Passed).count();
    let failed = cases.iter().filter(|c| c.outcome == Outcome::Failed).count();
    let skipped = cases.len() - passed - failed;
    println!(
        "xtask test ({profile}, cargo test fallback): {passed} passed, {failed} failed, {skipped} skipped; JUnit at {}",
        path.display()
    );
    Ok(ok)
}
