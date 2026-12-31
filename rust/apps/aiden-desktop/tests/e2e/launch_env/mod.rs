//! Rust-only (no TS e2e twin): the variables the shipped app gets. Electron reads `process.env`
//! wherever it likes; here the launch captures named variables once (`launch::env_names`), so a
//! name that some module looks up and nobody listed is silently never set.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use aiden_desktop::launch::env_names;
use aiden_e2e::env_names::TEST_ENV_NAMES;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

/// Looked up under a name that is no variable of the launch, and why.
const NOT_FROM_THE_LAUNCH: &[(&str, &[&str])] = &[
    // Read from the process by the code that needs them.
    ("aiden-github captures its own", &["GH_CONFIG_DIR", "GH_HOST"]),
    (
        "the browser import and the engine capture their own",
        &["CHROME_CONFIG_HOME", "LOCALAPPDATA", "AIDEN_BROWSER_ENGINE"],
    ),
    ("Linux dictation takes the whole environment", &["YDOTOOL_SOCKET"]),
    (
        "Bot computers capture their own, and build Lume's",
        &["AIDEN_BOT_COMPUTERS_RECORD_RFB", "LUME_TELEMETRY_ENABLED", "LUME_UPDATE_CHECK"],
    ),
    (
        "design mode takes the whole environment",
        &[
            "AIDEN_E2E_DESIGN_APP_GRACE_MS",
            "AIDEN_E2E_DESIGN_APP_NODE_MODULES",
            "AIDEN_E2E_DESIGN_BOARD_NODE_MODULES",
            "AIDEN_E2E_DESIGN_NODE_MISSING",
        ],
    ),
    // Nothing for the shipped app.
    ("Electron's development server; the Rust app has no renderer", &["AIDEN_RENDERER_URL"]),
    (
        "the Live acceptance recorder, which no app starts",
        &["AIDEN_GEMINI_LIVE_ACCEPTANCE_EVIDENCE_PATH", "AIDEN_GEMINI_LIVE_REAL_ACCEPTANCE"],
    ),
    ("markers of test runners", &["AIDEN_TEST_MODE", "PLAYWRIGHT_TEST", "VITEST"]),
    // No variables at all.
    ("Tailscale's JSON", &["HTTPS", "OS", "TCP"]),
    ("glTF attributes", &["NORMAL", "POSITION", "TEXCOORD_0"]),
    ("a time zone", &["UTC"]),
    ("tools of a connector", &["COMPOSIO_GET_TOOL_SCHEMAS", "COMPOSIO_MULTI_EXECUTE_TOOL", "COMPOSIO_SEARCH_TOOLS"]),
];

/// Functions that take a variable's name as their last argument.
const LOOKUPS: &[&str] = &[
    "contains_key",
    "env",
    "env_str",
    "env_text",
    "environment",
    "flag",
    "flag_off",
    "flag_on",
    "flag_value",
    "get",
    "get_var",
    "lookup",
    "non_empty",
    "not_zero",
    "var",
];

/// Crates that are no part of the app: fakes and test harnesses.
const TEST_CRATES: &[&str] = &["aiden-acp-fake-agent", "aiden-e2e", "aiden-rune-test"];

fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(name.as_str(), "tests" | "bin") {
                rust_files(&path, found);
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            found.push(path);
        }
    }
}

/// The app's own sources and its crates', without their unit tests.
fn production_sources() -> Vec<(PathBuf, String)> {
    let rust = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    rust_files(&rust.join("apps/aiden-desktop/src"), &mut files);
    for entry in std::fs::read_dir(rust.join("crates")).unwrap().flatten() {
        let source = entry.path().join("src");
        if source.is_dir() && !TEST_CRATES.contains(&entry.file_name().to_string_lossy().as_ref()) {
            rust_files(&source, &mut files);
        }
    }
    files
        .into_iter()
        .map(|path| {
            let mut text = std::fs::read_to_string(&path).unwrap();
            text.truncate(text.find("\n#[cfg(test)]\nmod ").unwrap_or(text.len()));
            (path, text)
        })
        .collect()
}

fn is_variable_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
    (name.len() > 1 && name.chars().all(plain) && name.contains(|c: char| c.is_ascii_uppercase()))
        || name.ends_with("_proxy")
}

/// `const NAME: &str = "VALUE"` of all `sources`, and `NAME = "VALUE";` as `switches!` of
/// `aiden-subagents` takes it: the values that look like variables, by name.
fn constants(sources: &[(PathBuf, String)]) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut found = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (_, text) in sources {
        for declared in text.split("const ").skip(1) {
            let Some((name, rest)) = declared.split_once(':') else { continue };
            let rest = rest.trim_start().trim_start_matches("&'static str").trim_start_matches("&str");
            let Some(value) = rest.trim_start().strip_prefix('=').and_then(|v| v.trim_start().strip_prefix('"')) else {
                continue;
            };
            if let Some((value, _)) = value.split_once('"').filter(|(value, _)| is_variable_name(value)) {
                found.entry(name.trim()).or_default().insert(value);
            }
        }
        for line in text.lines() {
            if let Some((name, value)) = line.trim().split_once(" = \"")
                && let Some(value) = value.strip_suffix("\";").filter(|value| is_variable_name(value))
                && is_variable_name(name)
            {
                found.entry(name).or_default().insert(value);
            }
        }
    }
    found
}

/// `const NAMES: [&str; N] = ["ONE", "TWO"]` (or a slice) of all `sources`: the variables, by name.
fn lists(sources: &[(PathBuf, String)]) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut found = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (_, text) in sources {
        for declared in text.split("const ").skip(1) {
            let Some((name, rest)) = declared.split_once(": ") else { continue };
            let strings = ["[&str", "&[&str", "[&'static str", "&[&'static str"].iter().any(|t| rest.starts_with(t));
            let Some((_, values)) = rest.split_once('=').filter(|_| strings) else { continue };
            let values = values.trim_start().trim_start_matches('&').strip_prefix('[').and_then(|v| v.split_once("];"));
            let Some((values, _)) = values else { continue };
            let named = values.split('"').skip(1).step_by(2).filter(|value| is_variable_name(value));
            found.entry(name).or_default().extend(named);
        }
    }
    found
}

/// Every variable of a list that `text` looks up one by one: `for name in NAMES { env(name) }` and
/// `NAMES.iter().any(|name| env(name))`.
fn looked_up_in_turn<'a>(text: &'a str, lists: &BTreeMap<&str, BTreeSet<&'a str>>) -> BTreeSet<&'a str> {
    // How far the lookup may be from the list.
    const NEAR: usize = 300;
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = BTreeSet::new();
    for (list, names) in lists {
        for (at, _) in text.match_indices(list) {
            let rest = &text[at + list.len()..];
            if text[..at].ends_with(is_word) || rest.starts_with(is_word) || rest.starts_with(':') {
                continue;
            }
            let before = text[..at].trim_end_matches(|c: char| is_word(c) || matches!(c, ':' | '&'));
            let near: String = rest.chars().take(NEAR).collect();
            let one = match before.strip_suffix(" in ").and_then(|line| line.rsplit_once("for ")) {
                Some((_, one)) => one,
                None => near.split('|').nth(1).unwrap_or_default(),
            };
            let one = one.trim_start_matches(['&', '*']);
            let looks_up = |function: &str| {
                [format!("{function}({one})"), format!("{function}(*{one})")].iter().any(|call| near.contains(call))
            };
            if !one.is_empty() && one.chars().all(is_word) && LOOKUPS.iter().any(|function| looks_up(function)) {
                found.extend(names.iter().copied());
            }
        }
    }
    found
}

/// Every variable name that `text` passes to one of [`LOOKUPS`], as a literal or a constant.
fn looked_up<'a>(text: &'a str, constants: &BTreeMap<&str, BTreeSet<&'a str>>) -> BTreeSet<&'a str> {
    let mut found = BTreeSet::new();
    for (open, _) in text.match_indices('(') {
        let function = text[..open].rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default();
        if !LOOKUPS.contains(&function) {
            continue;
        }
        let Some(close) = text[open + 1..].find(['(', ')']) else { continue };
        let arguments = text[open + 1..open + 1 + close].trim().trim_end_matches(',');
        let last = arguments.rsplit(',').next().unwrap_or_default().trim().trim_start_matches(['&', '*']);
        if let Some(literal) = last.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
            found.extend(Some(literal).filter(|name| is_variable_name(name)));
        } else if let Some(values) = last.rsplit("::").next().and_then(|name| constants.get(name)) {
            found.extend(values.iter().copied());
        }
    }
    found
}

/// rust-only: a module that looks up a variable nobody captures is told so here
#[test]
fn every_variable_the_code_looks_up_reaches_the_shipped_app() {
    let sources = production_sources();
    let (constants, lists) = (constants(&sources), lists(&sources));
    let captured = env_names::all();
    let excused: BTreeSet<&str> = NOT_FROM_THE_LAUNCH.iter().flat_map(|(_, names)| names.iter().copied()).collect();
    let mut seen = BTreeSet::new();
    let mut lost = Vec::new();
    for (path, text) in &sources {
        for name in looked_up(text, &constants).union(&looked_up_in_turn(text, &lists)).copied() {
            seen.insert(name);
            if !captured.contains(name) && !excused.contains(name) && !TEST_ENV_NAMES.contains(&name) {
                lost.push(format!("{name} in {}", path.display()));
            }
        }
    }
    assert!(lost.is_empty(), "looked up, but never captured by the launch (launch::env_names):\n{}", lost.join("\n"));
    // The search itself still finds what it is for: by literal, by constant and one by one.
    let in_turn: BTreeSet<&str> = sources.iter().flat_map(|(_, text)| looked_up_in_turn(text, &lists)).collect();
    assert!(in_turn.contains("SWAYSOCK"), "a list looked up one by one: {in_turn:?}");
    for name in ["DO_NOT_TRACK", "AIDEN_SUBAGENT_CHILD_WRITE_ENABLED", "HOME"] {
        assert!(seen.contains(name), "{name} is looked up");
    }
    let stale: Vec<&str> = excused.iter().filter(|name| !seen.contains(*name)).copied().collect();
    assert_eq!(stale, Vec::<&str>::new(), "excused, but nobody looks it up any more");
    let both: Vec<&str> =
        TEST_ENV_NAMES.iter().chain(&excused).filter(|name| captured.contains(*name)).copied().collect();
    assert_eq!(both, Vec::<&str>::new(), "only tests may set it, but the shipped app takes it");
}

/// rust-only: "off", "no" and "false" turn design mode off like "0", and "true" turns Create Images on
/// (`flagOff` and `flagOn`, `main/services/studio/feature-flags.ts`)
#[test]
fn the_studio_switches_take_every_word_the_electron_app_takes() {
    let app = AppHarness::launch(
        Options::default().with_env("AIDEN_DESIGN_MODE", " Off ").with_env("AIDEN_EXPERIMENTAL_CREATE_IMAGES", "true"),
    );
    assert!(!app.state().design_mode_enabled());
    assert!(app.state().create_images_enabled());
}

/// What a program started for the person gets: all of their variables, and none of Aiden's own
/// credentials (`agentShellCommandEnvironment`, main/services/agent-command-environment.ts:6). A
/// hook gets a name beyond the basic ones only when it asks for it (`envAllow`).
#[test]
fn every_program_the_app_starts_gets_the_persons_environment() {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = tempfile::tempdir().expect("a folder");
    let report = |name: &str| {
        let file = bin.path().join(name);
        // Cargo sets the last one for this process: nothing may pass that on by default.
        let values = "${SSH_AUTH_SOCK-none} ${GH_TOKEN-none} ${AIDEN_TEST_THEIR_TOKEN-none} ${CARGO_PKG_NAME-none} \
                      ${PAGER-none}";
        (file.clone(), format!("echo \"{values}\" > '{0}.part' && mv '{0}.part' '{0}'", file.display()))
    };
    // Aiden's Git, by way of one that says what it was given.
    let (git_file, git) = report("git-env");
    std::fs::write(bin.path().join("git"), format!("#!/bin/sh\n{git}\nexec /usr/bin/git \"$@\"\n")).expect("git");
    std::fs::set_permissions(bin.path().join("git"), std::fs::Permissions::from_mode(0o755)).expect("git runs");

    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("full")
            .with_executable(crate::terminal::hosting::app_executable())
            .with_person_env("PATH", &format!("{}:/usr/bin:/bin", bin.path().display()))
            .with_person_env("SSH_AUTH_SOCK", "/private/tmp/agent.sock")
            .with_person_env("GH_TOKEN", "their-own")
            .with_person_env("PAGER", "less")
            .with_person_env("AIDEN_TEST_THEIR_TOKEN", "never"),
    );
    app.finish_lm_studio_onboarding();

    let (hook_file, hook) = report("hook-env");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let allow = ["SSH_AUTH_SOCK", "GH_TOKEN", "AIDEN_TEST_THEIR_TOKEN", "PAGER"];
    let saved = rt.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "PreToolUse".to_owned(),
        matcher: Some("Bash".to_owned()),
        handler: Some(serde_json::json!({ "type": "command", "command": hook, "envAllow": allow })),
        name: Some("Say what you see".to_owned()),
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(matches!(saved, aiden_hooks::HookResult::Ok(_)), "the owner's hook saves");

    let (command_file, command) = report("command-env");
    let (job_file, job) = report("job-env");
    let call = |name: &str, fields: &[(&str, &str)]| {
        let mut arguments = Object::new();
        for (key, value) in fields {
            arguments.insert(*key, Value::from(*value));
        }
        ScriptedCall { name: name.to_owned(), arguments }
    };
    let calls = vec![
        call("run_command", &[("command", &command), ("description", "Look around")]),
        call("background_job", &[("action", "start"), ("command", &job), ("description", "Look around")]),
    ];
    let scenario = ToolScenario { prompt: "Look around".to_owned(), calls, final_text: "I looked around.".to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("enqueue the calls");
    app.send("Look around");
    app.wait_until("the turn finishes", |a| a.has_text_containing("I looked around."));

    crate::terminal::hosting::open_terminal(&mut app);
    let (terminal_file, terminal) = report("terminal-env");
    crate::terminal::hosting::run(&mut app, &format!("{terminal}; echo $((40+2))-done"), "42-done");
    // The folder is no repository, so Git only has to have run.
    drop(aiden_desktop::workspace_folder::shared_git_service(app.state()).branch_exists(app.workspace_dir(), "main"));

    // Only what the agent runs is told that nobody pages through its output.
    let files =
        [(command_file, "cat"), (job_file, "cat"), (hook_file, "less"), (terminal_file, "less"), (git_file, "less")];
    app.wait_until("all of them", |_| files.iter().all(|(file, _)| file.exists()));
    for (file, pager) in files {
        let got = std::fs::read_to_string(&file).expect("what it was given");
        assert_eq!(got.trim(), format!("/private/tmp/agent.sock their-own none none {pager}"), "{}", file.display());
    }
    // The app reads its own names only.
    assert_eq!(app.state().env.env_snapshot.get("SSH_AUTH_SOCK"), None);
}

/// rust-only: what `main` starts the app with. Cargo sets this for every test, and it is on none of
/// the app's lists.
#[test]
fn the_shipped_app_hands_its_whole_environment_to_the_programs_it_starts() {
    let own = aiden_core::EnvSnapshot::capture(env_names::all());
    let platform = aiden_core::Platform::current();
    let launch = aiden_desktop::launch::process_launch_env(&own, platform, (800.0, 600.0));
    let programs = launch.program_env();
    assert!(programs.get("CARGO_PKG_NAME").is_some());
    assert_eq!(launch.env_snapshot.get("CARGO_PKG_NAME"), None);
}
