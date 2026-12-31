//! `cargo xtask`: parity ledger, arch-check, test runner and ci (master plan 7.3).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use aiden_xtask::model_catalog_check::{
    LiveCatalog, ProviderCatalogCheck, check_provider_catalog, format_catalog_report,
};
use aiden_xtask::model_snapshot::validate_models_dev_snapshot;
use aiden_xtask::parity::{self, CheckOptions, Context, Severity};
use aiden_xtask::paths::Repo;
use aiden_xtask::update_model_capabilities::{
    UpdateOptions, UreqFetch, default_destination, update_model_capabilities,
};
use aiden_xtask::{aiden_rules, arch, hygiene, ledger, new_feature, packaging, runner, seed};

/// The milestone `ci` gates on (master plan 8.1).
const GATE_MILESTONE: &str = "v0.7";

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
  hygiene [--warnings|--verbose]        down-only ratchets (file-size, folder-shape, ceilings, private-strings, net-trust)
  new-feature <id>                      scaffold features/<id> and add it to the workspace manifest
  aiden-rules [--staged]                the AGENTS.md/DESIGN.md source rules (TS/CSS + Rune UI)
  catalog [check|update] [--destination <path>]
                                        validate resources/model-capabilities.json (offline), or
                                        `update`: refresh it from models.dev (manual only)
  model-catalog-check --live <path> --bundled <path> --pi <version>
                                        compare the pinned Pi catalog's model ids with a saved
                                        live list (offline; never fetches)
  build-browser-engine [--release]      build and bundle the CEF 156.4.0 Aiden Browser Engine sidecar
  package macos|linux|audit ...         stage, sign/notarize, and package macOS/Linux releases (offline; no downloads)
  ci                                    fmt, hygiene, clippy, arch-check, aiden-rules, catalog check, parity
                                        check, tests, then the GATE_MILESTONE gate (v0.7; fails until met)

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
        Some("hygiene") => hygiene_cmd(&repo, &args[1..]),
        Some("new-feature") => new_feature_cmd(&repo, &args[1..]),
        Some("aiden-rules") => aiden_rules_cmd(&repo, &args[1..]),
        Some("catalog") => catalog_cmd(&repo, &args[1..]),
        Some("model-catalog-check") => model_catalog_check_cmd(&args[1..]),
        Some("build-browser-engine") => build_browser_engine_cmd(&repo, &args[1..]),
        Some("package") => package_cmd(&repo, &args[1..]),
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

fn aiden_rules_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    let staged = flag(args, "--staged");
    if let Some(unknown) = args.iter().find(|arg| arg.as_str() != "--staged") {
        return Err(fail(format!("aiden-rules: unknown argument {unknown}\n{USAGE}")));
    }
    let result = if staged { aiden_rules::check_staged(repo) } else { aiden_rules::check_repo(repo) }
        .map_err(|error| fail(format!("aiden-rules: {error}")))?;
    for problem in &result.problems {
        println!("{}:{} {} {}", problem.file, problem.line, problem.rule, problem.message);
    }
    for notice in &result.notices {
        println!("notice: {}:{} {} {}", notice.file, notice.line, notice.rule, notice.message);
    }
    println!("Held only by scripts/check-aiden-rules.mjs: {}.", aiden_rules::react_rules().join(", "));
    if result.problems.is_empty() {
        let scope = if staged { " for staged changes" } else { "" };
        println!(
            "Aiden design rules pass{scope} ({} allowlist entries, {} inline allowances).",
            result.allowlist_count, result.allowances
        );
        Ok(())
    } else {
        let has_rune = result.problems.iter().any(|p| {
            aiden_rules::rune_rules::RUNE_RULES.contains(&p.rule)
                || p.file == aiden_rules::rune_rules::RUNE_BASELINE_PATH
        });
        let has_ts = result.problems.iter().any(|p| {
            !aiden_rules::rune_rules::RUNE_RULES.contains(&p.rule)
                && p.file != aiden_rules::rune_rules::RUNE_BASELINE_PATH
        });
        let hint = match (has_ts, has_rune) {
            (false, true) => format!(
                "Fix them, tighten/update {}, or add an inline `// <rule>: ok [reason]` comment.",
                aiden_rules::rune_rules::RUNE_BASELINE_PATH
            ),
            (true, true) => format!(
                "Fix them, update {} (Rune UI), or add an entry with a reason to {} (see docs/design-guide.md \"Enforced rules\").",
                aiden_rules::rune_rules::RUNE_BASELINE_PATH,
                aiden_rules::ALLOWLIST_PATH
            ),
            _ => format!(
                "Fix them, or add an entry with a reason to {} (see docs/design-guide.md \"Enforced rules\").",
                aiden_rules::ALLOWLIST_PATH
            ),
        };
        println!("\n{} problem(s). {hint}", result.problems.len());
        Err(1)
    }
}

/// `catalog [check]` only reads the checked-in snapshot (what `ci` runs); `catalog update` is the
/// one path that contacts models.dev, and only when a person types it (AGENTS.md: manual-only).
fn catalog_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    let (mode, rest) = match args.first().map(String::as_str) {
        None => ("check", args),
        Some(mode @ ("check" | "update")) => (mode, &args[1..]),
        Some(other) => return Err(fail(format!("catalog: unknown subcommand {other}\n{USAGE}"))),
    };
    match rest {
        [] => {}
        [flag, _] if flag == "--destination" => {}
        _ => return Err(fail(format!("catalog: unexpected arguments {}\n{USAGE}", rest.join(" ")))),
    }
    let path = value(rest, "--destination").map(PathBuf::from).unwrap_or_else(|| default_destination(&repo.root));
    if mode == "update" {
        let options = UpdateOptions::new(std::sync::Arc::new(UreqFetch), path);
        update_model_capabilities(&options).map_err(|error| fail(format!("catalog update: {error}")))?;
        return Ok(());
    }
    let text = std::fs::read_to_string(&path).map_err(|error| fail(format!("catalog: {}: {error}", path.display())))?;
    let payload: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| fail(format!("catalog: {}: {error}", path.display())))?;
    validate_models_dev_snapshot(&payload).map_err(|error| fail(format!("catalog: {}: {error}", path.display())))?;
    let providers = payload.as_object().map_or(0, serde_json::Map::len);
    let models: usize = payload
        .as_object()
        .into_iter()
        .flat_map(serde_json::Map::values)
        .filter_map(|provider| provider.get("models"))
        .filter_map(serde_json::Value::as_object)
        .map(serde_json::Map::len)
        .sum();
    println!("model catalog: {providers} providers, {models} models");
    Ok(())
}

fn model_catalog_check_cmd(args: &[String]) -> Result<(), u8> {
    // The bundled side is the pinned Pi catalog (`{provider: {models: {id: ...}}}`), not the
    // models.dev snapshot, and the Pi version is the pin; neither has a safe default here.
    let live_path =
        value(args, "--live").ok_or_else(|| fail(format!("model-catalog-check needs --live <path>\n{USAGE}")))?;
    let bundled_path = value(args, "--bundled")
        .map(PathBuf::from)
        .ok_or_else(|| fail(format!("model-catalog-check needs --bundled <path>\n{USAGE}")))?;
    let pi_version =
        value(args, "--pi").ok_or_else(|| fail(format!("model-catalog-check needs --pi <version>\n{USAGE}")))?;
    let read = |path: &std::path::Path| -> Result<serde_json::Value, u8> {
        let text = std::fs::read_to_string(path).map_err(|error| fail(format!("{}: {error}", path.display())))?;
        serde_json::from_str(&text).map_err(|error| fail(format!("{}: {error}", path.display())))
    };
    let bundled = read(&bundled_path)?;
    let live = read(std::path::Path::new(&live_path))?;
    let live_by_provider = live.as_object().ok_or_else(|| fail("--live must be an object keyed by provider id"))?;
    let mut checks: Vec<ProviderCatalogCheck> = Vec::new();
    for (provider_id, provider) in bundled.as_object().into_iter().flatten() {
        let bundled_ids: Vec<String> = provider
            .get("models")
            .and_then(serde_json::Value::as_object)
            .map(|models| models.keys().cloned().collect())
            .unwrap_or_default();
        let catalog = match live_by_provider.get(provider_id) {
            Some(serde_json::Value::Array(ids)) => {
                LiveCatalog::Models(ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect())
            }
            Some(serde_json::Value::Object(entry)) => {
                if let Some(version) = entry.get("needs-pi").and_then(serde_json::Value::as_str) {
                    LiveCatalog::NeedsPi(version.to_owned())
                } else if let Some(message) = entry.get("error").and_then(serde_json::Value::as_str) {
                    LiveCatalog::Error(message.to_owned())
                } else {
                    LiveCatalog::None
                }
            }
            _ => LiveCatalog::None,
        };
        checks.push(check_provider_catalog(provider_id, &bundled_ids, &catalog));
    }
    let report = format_catalog_report(&checks, &pi_version);
    print!("{}", report.markdown);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

fn arch_check(repo: &Repo) -> Result<(), u8> {
    let errors = arch::run(repo).map_err(fail)?;
    for e in &errors {
        println!("error: {e}");
    }
    println!("arch-check: {} problems", errors.len());
    if errors.is_empty() { Ok(()) } else { Err(1) }
}

fn new_feature_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    let [id] = args else { return Err(fail(format!("new-feature takes one id\n{USAGE}"))) };
    let scaffold = new_feature::run(repo, id).map_err(fail)?;
    for file in &scaffold.files {
        println!("wrote {file}");
    }
    println!("next:");
    for step in &scaffold.next {
        println!("  {step}");
    }
    Ok(())
}

fn hygiene_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    let show_all_warnings = flag(args, "--warnings") || flag(args, "--verbose");
    if let Some(unknown) = args.iter().find(|arg| !matches!(arg.as_str(), "--warnings" | "--verbose")) {
        return Err(fail(format!("hygiene: unknown argument {unknown}\n{USAGE}")));
    }
    let report = hygiene::run(repo).map_err(fail)?;
    for e in &report.errors {
        println!("error: {e}");
    }
    if show_all_warnings {
        for w in &report.warnings {
            println!("warning: {w}");
        }
    } else {
        for w in report.warnings.iter().filter(|w| w.contains("can be lowered")) {
            println!("warning: {w}");
        }
    }
    println!("hygiene: {} errors, {} warnings", report.errors.len(), report.warnings.len());
    if report.errors.is_empty() { Ok(()) } else { Err(1) }
}

fn cargo(repo: &Repo, args: &[&str]) -> Result<(), u8> {
    println!("+ cargo {}", args.join(" "));
    let status =
        Command::new("cargo").current_dir(repo.rust()).args(args).status().map_err(|e| fail(format!("cargo: {e}")))?;
    if status.success() { Ok(()) } else { Err(1) }
}

fn build_browser_engine_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    let script = repo.rust().join("apps/aiden-browser-engine/scripts/bundle-macos.sh");
    let mut cmd = Command::new("bash");
    cmd.current_dir(repo.rust()).arg(&script);
    if flag(args, "--release") {
        cmd.env("AIDEN_BROWSER_ENGINE_PROFILE", "release");
    }
    let status = cmd.status().map_err(|e| fail(format!("build-browser-engine: {e}")))?;
    if status.success() { Ok(()) } else { Err(1) }
}

fn package_cmd(repo: &Repo, args: &[String]) -> Result<(), u8> {
    match args.first().map(String::as_str) {
        Some("macos") => {
            let rest = &args[1..];
            let version = value(rest, "--version").ok_or_else(|| fail("package macos needs --version <x.y.z>"))?;
            let arch = value(rest, "--arch").unwrap_or_else(|| "arm64".to_owned());
            let binary_path = value(rest, "--binary")
                .map(PathBuf::from)
                .unwrap_or_else(|| repo.rust().join("target/release/aiden-desktop"));
            let output_dir =
                value(rest, "--output").map(PathBuf::from).unwrap_or_else(|| repo.root.join("release/rust-macos"));
            let distribution = flag(rest, "--distribution");
            let speech_packages_dir = value(rest, "--speech-packages-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| repo.root.join("node_modules"));
            let require_browser_engine = flag(rest, "--require-browser-engine")
                || (distribution && !flag(rest, "--allow-missing-browser-engine"));
            let notarization_env = collect_notarization_cli_env(rest)?;
            let config = packaging::macos::MacPackageConfig {
                version,
                arch,
                binary_path,
                repo_root: repo.root.clone(),
                output_dir,
                enable_auto_updates: flag(rest, "--enable-auto-updates"),
                distribution,
                speech_packages_dir,
                browser_engine: value(rest, "--browser-engine").map(PathBuf::from),
                require_browser_engine,
                allow_missing_vendor_apps: flag(rest, "--allow-missing-vendor-apps"),
                trial: flag(rest, "--trial"),
                verify_binary_format: !flag(rest, "--skip-binary-format-check"),
                verify_binary_version: true,
                host_platform: std::env::consts::OS.to_owned(),
                vendor_pins: packaging::signing::VendorPins::production(),
                signing_identity: value(rest, "--sign-identity"),
                notarization_env,
                create_archives: flag(rest, "--archives"),
            };
            let out =
                packaging::macos::package_macos_release(&config, &packaging::SystemCommandRunner).map_err(fail)?;
            println!("packaged macOS bundle: {}", out.app_bundle.display());
            for part in &out.missing_vendor_apps {
                println!("  left out, not on this Mac: {part}");
            }
            if let Some(zip) = out.zip_path {
                println!("  zip: {}", zip.display());
            }
            if let Some(dmg) = out.dmg_path {
                println!("  dmg: {}", dmg.display());
            }
            if let Some(feed) = out.update_feed {
                println!("  feed: {}", feed.display());
            }
            if let Some(sums) = out.sha256sums {
                println!("  sha256sums: {}", sums.display());
            }
            Ok(())
        }
        Some("linux") => {
            let rest = &args[1..];
            let version = value(rest, "--version").ok_or_else(|| fail("package linux needs --version <x.y.z>"))?;
            let arch = value(rest, "--arch").unwrap_or_else(|| "x64".to_owned());
            let binary_path = value(rest, "--binary")
                .map(PathBuf::from)
                .unwrap_or_else(|| repo.rust().join("target/release/aiden-desktop"));
            let output_dir =
                value(rest, "--output").map(PathBuf::from).unwrap_or_else(|| repo.root.join("release/rust-linux"));
            let requested = values(rest, "--format");
            let formats = if requested.is_empty() {
                vec![
                    packaging::linux::LinuxPackageFormat::AppImage,
                    packaging::linux::LinuxPackageFormat::Deb,
                    packaging::linux::LinuxPackageFormat::Rpm,
                ]
            } else {
                let mut parsed = Vec::new();
                for name in requested {
                    match name.as_str() {
                        "appimage" => parsed.push(packaging::linux::LinuxPackageFormat::AppImage),
                        "deb" => parsed.push(packaging::linux::LinuxPackageFormat::Deb),
                        "rpm" => parsed.push(packaging::linux::LinuxPackageFormat::Rpm),
                        other => return Err(fail(format!("unknown Linux package format: {other}"))),
                    }
                }
                parsed
            };
            let speech_packages_dir = value(rest, "--speech-packages-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| repo.root.join("node_modules"));
            let config = packaging::linux::LinuxPackageConfig {
                version,
                arch,
                formats,
                binary_path,
                repo_root: repo.root.clone(),
                output_dir,
                enable_auto_updates: flag(rest, "--enable-auto-updates"),
                distribution: flag(rest, "--distribution"),
                speech_packages_dir,
                verify_binary_format: !flag(rest, "--skip-binary-format-check"),
                verify_binary_version: true,
                build_packages: flag(rest, "--build-packages"),
                appimagetool: value(rest, "--appimagetool").map(PathBuf::from),
                dpkg_deb: value(rest, "--dpkg-deb")
                    .map(PathBuf::from)
                    .unwrap_or_else(packaging::linux::LinuxPackageConfig::default_dpkg_deb),
                rpmbuild: value(rest, "--rpmbuild")
                    .map(PathBuf::from)
                    .unwrap_or_else(packaging::linux::LinuxPackageConfig::default_rpmbuild),
            };
            let out =
                packaging::linux::package_linux_release(&config, &packaging::SystemCommandRunner).map_err(fail)?;
            println!("staged {} Linux format(s)", out.staged_dirs.len());
            for (fmt, path) in &out.packages {
                println!("  {}: {}", fmt.package_type_str(), path.display());
            }
            if let Some(feed) = out.update_feed {
                println!("  feed: {}", feed.display());
            }
            if let Some(sums) = out.sha256sums {
                println!("  sha256sums: {}", sums.display());
            }
            Ok(())
        }
        Some("audit") => {
            let rest = &args[1..];
            let dir = value(rest, "--dir").ok_or_else(|| fail("package audit needs --dir <bundle-path>"))?;
            let is_linux = flag(rest, "--linux");
            let distribution = flag(rest, "--distribution");
            let bundle = PathBuf::from(&dir);
            let audited = if is_linux {
                packaging::audit_staged_tree_with_options(&bundle, true, distribution)
            } else {
                let pins = packaging::signing::VendorPins::production();
                packaging::audit_macos_bundle_with_vendors(&bundle, distribution, &pins)
                    .and_then(|()| packaging::links::audit_macos_bundle_links(&bundle))
            };
            match audited {
                Ok(()) => {
                    println!("package audit passed: {dir}");
                    Ok(())
                }
                Err(problems) => {
                    for p in &problems {
                        eprintln!("error: {p}");
                    }
                    Err(1)
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            Err(2)
        }
    }
}

fn collect_notarization_cli_env(args: &[String]) -> Result<Option<std::collections::BTreeMap<String, String>>, u8> {
    let mut map = std::collections::BTreeMap::new();
    if let Some(profile) = value(args, "--notarize-keychain-profile") {
        map.insert("APPLE_KEYCHAIN_PROFILE".to_owned(), profile);
    }
    if let Some(keychain) = value(args, "--notarize-keychain") {
        map.insert("APPLE_KEYCHAIN".to_owned(), keychain);
    }
    if let Some(key) = value(args, "--notarize-api-key") {
        map.insert("APPLE_API_KEY".to_owned(), key);
    }
    if let Some(key_id) = value(args, "--notarize-api-key-id") {
        map.insert("APPLE_API_KEY_ID".to_owned(), key_id);
    }
    if let Some(issuer) = value(args, "--notarize-api-issuer") {
        map.insert("APPLE_API_ISSUER".to_owned(), issuer);
    }
    if let Some(apple_id) = value(args, "--notarize-apple-id") {
        map.insert("APPLE_ID".to_owned(), apple_id);
    }
    if let Some(pw_file) = value(args, "--notarize-password-file") {
        let pw = std::fs::read_to_string(&pw_file)
            .map_err(|e| fail(format!("read --notarize-password-file {pw_file}: {e}")))?;
        map.insert("APPLE_APP_SPECIFIC_PASSWORD".to_owned(), pw.trim().to_owned());
    }
    if let Some(team) = value(args, "--notarize-team-id") {
        map.insert("APPLE_TEAM_ID".to_owned(), team);
    }
    Ok(if map.is_empty() { None } else { Some(map) })
}

fn ci(repo: &Repo) -> Result<(), u8> {
    cargo(repo, &["fmt", "--all", "--check"])?;
    println!("+ xtask hygiene");
    hygiene_cmd(repo, &[])?;
    cargo(
        repo,
        &[
            "clippy",
            "--workspace",
            "--exclude",
            "aiden-browser-engine",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    arch_check(repo)?;
    // The TS-tree source rules and the packaged models.dev snapshot (read from disk; no network).
    println!("+ xtask aiden-rules");
    aiden_rules_cmd(repo, &[])?;
    println!("+ xtask catalog check");
    catalog_cmd(repo, &["check".to_owned()])?;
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
