//! `cargo xtask`: parity ledger, arch-check, test runner and ci (master plan 7.3).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use aiden_xtask::parity::{self, CheckOptions, Context, Severity};
use aiden_xtask::paths::Repo;
use aiden_xtask::{arch, ledger, runner, seed};

/// The milestone `ci` gates on (master plan 8.1).
const GATE_MILESTONE: &str = "v0.1";

/// Gate errors `ci` prints before pointing at `parity check --milestone`.
const GATE_SUMMARY_LINES: usize = 50;

const USAGE: &str = "usage: cargo xtask <command>

  parity seed [--force]                 build the ledger once from the TS tree and the plan
  parity sync                           add new TS test files, mark deleted ones ts-removed
  parity check [--strict] [--milestone <m>] [--json]
  parity verify --junit <path>...       every ported /// ts: test ran and passed
  parity report [--json|--markdown]
  parity titles [<ts path>]             the TS titles the checker reads (debug aid)
  parity fixtures <shard>               run rust/tools/ts-fixtures/<shard>/*.mjs (dev only)
  test --profile <p> [-p <crate>]... [--fallback]
  arch-check
  ci                                    every check above, then the v0.1 milestone gate (fails until met)

Global: --root <repo> runs against another checkout (tests use fixture trees).";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut repo = Repo::from_build();
    if let Some(i) = args.iter().position(|a| a == "--root") {
        if i + 1 >= args.len() {
            eprintln!("--root needs a path");
            return ExitCode::from(2);
        }
        repo = Repo::at(args[i + 1].clone());
        args.drain(i..=i + 1);
    }
    let result = match args.first().map(String::as_str) {
        Some("parity") => parity_cmd(&repo, &args[1..]),
        Some("test") => test_cmd(&repo, &args[1..]),
        Some("arch-check") => arch_check(&repo),
        Some("ci") => ci(&repo),
        _ => {
            eprintln!("{USAGE}");
            Err(2)
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn values(args: &[String], name: &str) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == name).map(|w| w[1].clone()).collect()
}

fn fail(message: impl std::fmt::Display) -> u8 {
    eprintln!("error: {message}");
    1
}

fn parity_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    match args.first().map(String::as_str) {
        Some("seed") => {
            if repo.parity().join("tests.json").exists() && !flag(args, "--force") {
                return Err(fail(
                    "rust/parity/tests.json exists; the ledger is hand-maintained (pass --force to reseed)",
                ));
            }
            let ledger = seed::seed(repo).map_err(fail)?;
            ledger.save(repo).map_err(fail)?;
            let count: usize = ledger.shards.values().map(Vec::len).sum();
            println!("seeded {count} entries in {} shards", ledger.shards.len());
            Ok(())
        }
        Some("sync") => {
            let (added, removed) = parity::sync(repo).map_err(fail)?;
            println!("sync: {added} added, {removed} marked ts-removed");
            Ok(())
        }
        Some("check") => {
            let ctx = Context::load(repo).map_err(fail)?;
            let options = CheckOptions { strict: flag(args, "--strict"), milestone: value(args, "--milestone") };
            if let Some(m) = &options.milestone
                && !ledger::MILESTONES.contains(&m.as_str())
            {
                return Err(fail(format!("unknown milestone `{m}`")));
            }
            let problems = parity::check(&ctx, &options);
            let errors = problems.iter().filter(|p| p.severity == Severity::Error).count();
            let warnings = problems.len() - errors;
            if flag(args, "--json") {
                let list: Vec<_> = problems
                    .iter()
                    .map(|p| serde_json::json!({"severity": if p.severity == Severity::Error {"error"} else {"warning"}, "path": p.path, "rule": p.rule, "detail": p.detail}))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
            } else {
                for p in &problems {
                    println!("{p}");
                }
                let report = parity::report(&ctx);
                let cases: usize = report.rows.iter().map(|r| r.cases).sum();
                let ported_cases: usize = report.rows.iter().map(|r| r.ported_cases).sum();
                println!(
                    "parity check: {} entries in {} shards, {errors} errors, {warnings} warnings; by status: {}; TS cases ported: {ported_cases}/{cases}",
                    report.entries,
                    ctx.ledger.shards.len(),
                    report.by_status.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")
                );
            }
            if errors > 0 { Err(1) } else { Ok(()) }
        }
        Some("verify") => {
            let paths = values(args, "--junit");
            if paths.is_empty() {
                return Err(fail("verify needs --junit <path> (repeatable)"));
            }
            let ctx = Context::load(repo).map_err(fail)?;
            let mut xml = String::new();
            for path in &paths {
                xml.push_str(&parity::read_junit(&PathBuf::from(path)).map_err(fail)?);
                xml.push('\n');
            }
            let problems = parity::verify(&ctx, &xml);
            for p in &problems {
                println!("{p}");
            }
            println!("parity verify: {} problems", problems.len());
            if problems.is_empty() { Ok(()) } else { Err(1) }
        }
        Some("report") => {
            let ctx = Context::load(repo).map_err(fail)?;
            let report = parity::report(&ctx);
            if flag(args, "--json") {
                println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            } else {
                print!("{}", parity::render_report(&report, flag(args, "--markdown")));
            }
            Ok(())
        }
        Some("titles") => {
            // Debug aid: the TS titles the checker sees, for one file or counts for all.
            let tracked = parity::discover_ts(repo).map_err(fail)?;
            let files: Vec<String> = match args.get(1) {
                Some(path) => vec![path.clone()],
                None => tracked.into_iter().collect(),
            };
            for file in &files {
                let source = std::fs::read_to_string(repo.root.join(file)).map_err(|e| fail(format!("{file}: {e}")))?;
                let titles = aiden_xtask::ts_titles::ts_titles(&source);
                if files.len() == 1 {
                    for t in &titles {
                        println!("{}", t.text());
                    }
                } else {
                    println!("{}\t{file}", titles.len());
                }
            }
            Ok(())
        }
        Some("fixtures") => {
            let shard = args.get(1).ok_or_else(|| fail("fixtures needs a shard name"))?;
            fixtures(repo, shard)
        }
        _ => {
            eprintln!("{USAGE}");
            Err(2)
        }
    }
}

fn fixtures(repo: &Repo, shard: &str) -> Result<(), u8> {
    let dir = repo.rust().join("tools/ts-fixtures").join(shard);
    let mut scripts: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| fail(format!("{}: {e}", dir.display())))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "mjs"))
        .collect();
    scripts.sort();
    for script in scripts {
        println!("node --import tsx {}", repo.relative(&script));
        let status = Command::new("node")
            .current_dir(&repo.root)
            .args(["--import", "tsx"])
            .arg(&script)
            .status()
            .map_err(|e| fail(format!("node: {e}")))?;
        if !status.success() {
            return Err(fail(format!("{} failed", repo.relative(&script))));
        }
    }
    Ok(())
}

fn test_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    let profile = value(args, "--profile").unwrap_or_else(|| "default".to_owned());
    let crates: Vec<String> =
        args.windows(2).filter(|w| w[0] == "-p" || w[0] == "--package").map(|w| w[1].clone()).collect();
    match runner::run(repo, &profile, &crates, flag(args, "--fallback")) {
        Ok(true) => Ok(()),
        Ok(false) => Err(1),
        Err(e) => Err(fail(e)),
    }
}

fn arch_check(repo: &Repo) -> Result<(), u8> {
    let errors = arch::run(repo).map_err(fail)?;
    for e in &errors {
        println!("error: {e}");
    }
    println!("arch-check: {} problems", errors.len());
    if errors.is_empty() { Ok(()) } else { Err(1) }
}

fn cargo(repo: &Repo, args: &[&str]) -> Result<(), u8> {
    println!("+ cargo {}", args.join(" "));
    let status =
        Command::new("cargo").current_dir(repo.rust()).args(args).status().map_err(|e| fail(format!("cargo: {e}")))?;
    if status.success() { Ok(()) } else { Err(1) }
}

fn ci(repo: &Repo) -> Result<(), u8> {
    cargo(repo, &["fmt", "--all", "--check"])?;
    cargo(repo, &["clippy", "--workspace", "--all-targets", "--locked", "--", "-D", "warnings"])?;
    arch_check(repo)?;
    parity_cmd(repo, &["check".to_owned()])?;
    test_cmd(repo, &["--profile".to_owned(), "ci".to_owned()])?;
    // E2E specs are ported `/// ts:` tests too, so `verify` reads both reports. They render
    // offscreen through the Rune harness and never open a window.
    test_cmd(repo, &["--profile".to_owned(), "e2e".to_owned()])?;
    let (_, target) = runner::metadata(repo).map_err(fail)?;
    let mut verify = vec!["verify".to_owned()];
    for profile in ["ci", "e2e"] {
        verify.push("--junit".to_owned());
        verify.push(target.join(format!("nextest/{profile}/junit.xml")).to_string_lossy().into_owned());
    }
    parity_cmd(repo, &verify)?;
    if cfg!(target_os = "macos") {
        test_cmd(repo, &["--profile".to_owned(), "golden".to_owned()])?;
    }
    // The milestone gate (master plan 8.1 item 7) runs last and fails `ci` until v0.1 is met:
    // every v0.1 entry ported or not-applicable and no case excluded to v0.1 itself. No flag
    // bypasses it.
    let ctx = Context::load(repo).map_err(fail)?;
    match parity::milestone_gate(&ctx, GATE_MILESTONE) {
        Ok(()) => {
            println!("milestone gate {GATE_MILESTONE}: met");
            Ok(())
        }
        Err(errors) => {
            eprint!("{}", parity::gate_summary(GATE_MILESTONE, &errors, GATE_SUMMARY_LINES));
            Err(1)
        }
    }
}
