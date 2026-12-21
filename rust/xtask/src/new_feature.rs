//! `cargo xtask new-feature <id>`: a `features/<id>` crate in the workspace's shape (an
//! object-safe host trait, state and steps over `&mut dyn XHost`, a view that is generic only at
//! the Rune callback edge, a harness test) and its two lines in the workspace manifest.

use std::fs;
use std::path::PathBuf;

use crate::paths::Repo;

/// What was written, repo-relative, and what is left to do by hand.
#[derive(Debug)]
pub struct Scaffold {
    /// Files created or changed.
    pub files: Vec<String>,
    /// Next steps to print.
    pub next: Vec<String>,
}

/// Lowercase words joined by single hyphens, starting with a letter.
fn check_id(id: &str) -> Result<(), String> {
    let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if id.starts_with(|c: char| c.is_ascii_lowercase()) && id.split('-').all(word) {
        return Ok(());
    }
    Err(format!("new-feature: `{id}` is not a feature id (lowercase words joined by hyphens, like `bot-bubbles`)"))
}

fn pascal(id: &str) -> String {
    id.split('-')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(chars).collect::<String>()
        })
        .collect()
}

/// `text` with `line` at the end of every run of lines that `is_sibling` accepts.
fn append_to_runs(text: &str, line: &str, is_sibling: impl Fn(&str) -> bool) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 2 * line.len());
    let mut found = false;
    let mut lines = text.lines().peekable();
    while let Some(current) = lines.next() {
        out.push_str(current);
        out.push('\n');
        if is_sibling(current) && !lines.peek().is_some_and(|next| is_sibling(next)) {
            out.push_str(line);
            out.push('\n');
            found = true;
        }
    }
    found.then_some(out)
}

/// The workspace manifest with the crate in `members`, `default-members` and the dependency table.
fn with_member(manifest: &str, id: &str) -> Result<String, String> {
    append_to_runs(manifest, &format!("    \"features/{id}\","), |l| l.trim_start().starts_with("\"features/"))
        .and_then(|text| {
            let line = format!("aiden-feature-{id} = {{ path = \"features/{id}\" }}");
            append_to_runs(&text, &line, |l| l.starts_with("aiden-feature-"))
        })
        .ok_or_else(|| "new-feature: rust/Cargo.toml lists no features to add this one after".to_owned())
}

/// Writes the crate and adds it to `rust/Cargo.toml`. Nothing is written when the id is
/// malformed or already taken.
///
/// # Errors
/// A malformed or taken id, a manifest without a feature list, or a failed write.
pub fn run(repo: &Repo, id: &str) -> Result<Scaffold, String> {
    check_id(id)?;
    let dir = repo.rust().join("features").join(id);
    let manifest_path = repo.rust().join("Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let taken = manifest.lines().any(|l| l.starts_with(&format!("aiden-feature-{id} ")));
    if taken || dir.exists() {
        return Err(format!("new-feature: features/{id} already exists"));
    }
    let manifest = with_member(&manifest, id)?;

    let (name, snake) = (pascal(id), id.replace('-', "_"));
    let fill = |template: &str| {
        template
            .replace("{id}", id)
            .replace("{Name}", &name)
            .replace("{snake}", &snake)
            .replace("{SNAKE}", &snake.to_ascii_uppercase())
    };
    let files: [(PathBuf, String); 4] = [
        (dir.join("Cargo.toml"), fill(CARGO_TOML)),
        (dir.join("src/lib.rs"), fill(LIB_RS)),
        (dir.join("tests/view.rs"), fill(VIEW_TEST_RS)),
        (manifest_path, manifest),
    ];
    let mut written = Vec::new();
    for (path, text) in files {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(repo.relative(&path));
    }
    Ok(Scaffold {
        files: written,
        next: vec![
            format!("cargo check -p aiden-feature-{id}   (adds it to Cargo.lock)"),
            format!("add aiden-feature-{id}.workspace = true to apps/aiden-desktop/Cargo.toml"),
            format!(
                "implement {name}Host for App under apps/aiden-desktop/src/hosts/, keep its {name}State in a \
                 kernel slot and add its Feature to kernel_features::FEATURES (no new App field)"
            ),
        ],
    })
}

const CARGO_TOML: &str = r#"[package]
name = "aiden-feature-{id}"
version.workspace = true
edition.workspace = true
license.workspace = true
publish.workspace = true
description = "{Name} Rune UI feature."

[dependencies]
rune.workspace = true
aiden-kernel.workspace = true

[dev-dependencies]
aiden-core.workspace = true
aiden-rune-test.workspace = true

[lints]
workspace = true
"#;

const LIB_RS: &str = r#"//! {Name} Rune UI feature (`aiden-feature-{id}`).
//!
//! State and steps take `&mut dyn {Name}Host`, so they compile once, here. Only [`view`] is
//! generic over the host, because Rune types its callbacks by the app state; each callback is
//! one line that hands the host to a step.

#![forbid(unsafe_code)]

use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use rune::{Cx, El, Tx, col, text};

/// The feature's root element.
pub const {SNAKE}_KEY: &str = "{id}";

/// The feature's state. The app keeps it in a kernel slot.
#[derive(Debug, Default)]
pub struct {Name}State {
    /// Times it was activated.
    pub activations: u32,
}

/// What the feature needs from the app. Keep it object safe.
pub trait {Name}Host: AppEnv + AppFeedback + AppOverlays {
    /// The feature's state.
    fn state(&self) -> &{Name}State;
    /// The feature's state, to change it.
    fn state_mut(&mut self) -> &mut {Name}State;
}

/// The person activated it.
pub fn activate(host: &mut dyn {Name}Host, _tx: &mut Tx) {
    host.state_mut().activations += 1;
}

/// The label for the current state.
#[must_use]
pub fn label(host: &dyn {Name}Host) -> String {
    format!("Activated {} times", host.state().activations)
}

/// The feature's view.
pub fn view<H: {Name}Host + 'static>(host: &H, _cx: &Cx<H>) -> El {
    col()
        .key({SNAKE}_KEY)
        .role("button")
        .label(label(host))
        .on_press_tx(|host: &mut H, tx: &mut Tx| activate(host, tx))
        .child(text(label(host)))
}
"#;

const VIEW_TEST_RS: &str = r#"//! {Name}: the view over a fake host.

use aiden_core::Platform;
use aiden_feature_{snake}::{{SNAKE}_KEY, {Name}Host, {Name}State, view};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_rune_test::Harness;

#[derive(Default)]
struct FakeHost {
    state: {Name}State,
}

impl AppEnv for FakeHost {
    fn now_ms(&self) -> i64 {
        0
    }
    fn platform(&self) -> Platform {
        Platform::MacOs
    }
}
impl AppFeedback for FakeHost {}
impl AppOverlays for FakeHost {}
impl {Name}Host for FakeHost {
    fn state(&self) -> &{Name}State {
        &self.state
    }
    fn state_mut(&mut self) -> &mut {Name}State {
        &mut self.state
    }
}

#[test]
fn pressing_it_activates_it() {
    let mut h = Harness::mount(FakeHost::default(), |host, cx| view(host, cx), (320.0, 200.0), false);
    assert!(h.click({SNAKE}_KEY));
    assert_eq!(h.state().state.activations, 1);
    assert!(h.by_role("button", "Activated 1 times").is_some());
}
"#;
