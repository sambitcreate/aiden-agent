//! Rust-only (no TS e2e twin): the variables the shipped app gets. Electron reads `process.env`
//! wherever it likes; here the launch captures named variables once (`launch::env_names`), so a
//! name that some module looks up and nobody listed is silently never set.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use aiden_desktop::launch::env_names;
use aiden_e2e::env_names::TEST_ENV_NAMES;
use aiden_e2e::{AppHarness, Options};

/// Looked up under a name that is no variable of the launch, and why.
const NOT_FROM_THE_LAUNCH: &[(&str, &[&str])] = &[
    // Read from the process by the code that needs them.
    ("aiden-github captures its own", &["GH_CONFIG_DIR", "GH_HOST"]),
    ("the browser import and the engine capture their own", &["APPDATA", "CHROME_CONFIG_HOME", "AIDEN_BROWSER_ENGINE"]),
    ("Linux dictation takes the whole environment", &["YDOTOOL_SOCKET"]),
    (
        "Bot computers capture their own, and build Lume's",
        &["AIDEN_BOT_COMPUTERS_RECORD_RFB", "LUME_TELEMETRY_ENABLED", "LUME_UPDATE_CHECK"],
    ),
    (
        "design mode takes the whole environment",
        &[
            "USERPROFILE",
            "AIDEN_E2E_DESIGN_APP_GRACE_MS",
            "AIDEN_E2E_DESIGN_APP_NODE_MODULES",
            "AIDEN_E2E_DESIGN_BOARD_NODE_MODULES",
            "AIDEN_E2E_DESIGN_NODE_MISSING",
        ],
    ),
    // Nothing for the shipped app.
    ("markers of test runners", &["AIDEN_TEST_MODE", "PLAYWRIGHT_TEST", "VITEST"]),
    ("Electron's development server; the Rust app has no renderer", &["AIDEN_RENDERER_URL"]),
    (
        "the Live acceptance recorder, which no app starts",
        &["AIDEN_GEMINI_LIVE_ACCEPTANCE_EVIDENCE_PATH", "AIDEN_GEMINI_LIVE_REAL_ACCEPTANCE"],
    ),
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
    let constants = constants(&sources);
    let captured = env_names::all();
    let excused: BTreeSet<&str> = NOT_FROM_THE_LAUNCH.iter().flat_map(|(_, names)| names.iter().copied()).collect();
    let mut seen = BTreeSet::new();
    let mut lost = Vec::new();
    for (path, text) in &sources {
        for name in looked_up(text, &constants) {
            seen.insert(name);
            if !captured.contains(name) && !excused.contains(name) && !TEST_ENV_NAMES.contains(&name) {
                lost.push(format!("{name} in {}", path.display()));
            }
        }
    }
    assert!(lost.is_empty(), "looked up, but never captured by the launch (launch::env_names):\n{}", lost.join("\n"));
    // The search itself still finds what it is for, by literal and by constant.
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
