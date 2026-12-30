//! Every text of ours that sends someone to a Settings place names it as `settings_path_label`
//! does (#1194), so a page that is renamed or moved cannot leave an old path behind.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

use std::path::{Path, PathBuf};

use aiden_settings_core::section::{SETTINGS_SECTIONS, settings_path_label};

/// How our sources write the arrow between "Settings" and the page.
const ARROWS: [&str; 5] = [" → ", " \\u{2192} ", " > ", " › ", " -> "];

fn files_under(dir: &Path, wanted: &impl Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_under(&path, wanted, out);
        } else if wanted(&path) {
            out.push(path);
        }
    }
}

/// The text of a Rust file without its comment lines, strings broken over lines with `\` joined.
fn texts_of_source(source: &str) -> String {
    let code: Vec<&str> = source.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
    let mut joined = String::with_capacity(source.len());
    for line in code {
        if joined.ends_with('\\') {
            joined.pop();
            joined.push_str(line.trim_start());
        } else {
            joined.push('\n');
            joined.push_str(line);
        }
    }
    joined
}

/// The Settings paths in `text` that `settings_path_label` gives for no section.
fn wrong_paths(text: &str, labels: &[String]) -> Vec<String> {
    let mut wrong = Vec::new();
    for (at, name) in text.match_indices("Settings") {
        let rest = &text[at + name.len()..];
        let Some(arrow) = ARROWS.iter().find(|arrow| rest.starts_with(**arrow)) else { continue };
        // Paths of macOS, and the placeholder in the function's own example.
        if text[..at].ends_with("System ") {
            continue;
        }
        let path = format!("Settings → {}", rest[arrow.len()..].replace("\\u{2192}", "→"));
        let known = labels.iter().any(|label| {
            path.strip_prefix(label.as_str()).is_some_and(|after| !after.starts_with(char::is_alphanumeric))
        });
        // An arrow of another shape is wrong even before the right name.
        if !known || !arrow.contains(['→', '\\']) {
            wrong.push(path.chars().take(70).collect());
        }
    }
    wrong
}

#[test]
fn every_text_names_a_settings_place_by_its_label() {
    let labels: Vec<String> = SETTINGS_SECTIONS.iter().map(|section| settings_path_label(*section, &[])).collect();
    let rust = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for group in ["apps", "crates", "features"] {
        for package in std::fs::read_dir(rust.join(group)).unwrap() {
            for part in ["src", "resources"] {
                let dir = package.as_ref().unwrap().path().join(part);
                if dir.is_dir() {
                    let read =
                        |path: &Path| path.extension().is_some_and(|ext| ext == "rs" || ext == "json" || ext == "md");
                    files_under(&dir, &read, &mut files);
                }
            }
        }
    }
    let (mut named, mut wrong) = (0, Vec::new());
    for file in &files {
        let source = std::fs::read_to_string(file).unwrap();
        let text = if file.extension().is_some_and(|ext| ext == "rs") { texts_of_source(&source) } else { source };
        named += text.matches("Settings → ").count();
        let name = file.strip_prefix(&rust).unwrap().display().to_string();
        wrong.extend(wrong_paths(&text, &labels).into_iter().map(|path| format!("{name}: {path}")));
    }
    assert!(named > 150, "only {named} paths found: the sources were not read");
    assert!(wrong.is_empty(), "{} wrong Settings paths:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn an_old_or_unfinished_path_is_found() {
    let labels: Vec<String> = SETTINGS_SECTIONS.iter().map(|section| settings_path_label(*section, &[])).collect();
    let wrong = |source: &str| wrong_paths(&texts_of_source(source), &labels);
    for right in [
        r#""Add one in Settings → Models & Providers → Providers.""#,
        r#""Open Settings → Storage & About → About → Diagnostics and choose Reveal""#,
        r#""Open System Settings → Privacy & Security""#,
        "// Settings → Providers",
        "fn read(s: Settings) -> Settings {",
    ] {
        assert!(wrong(right).is_empty(), "{right}");
    }
    for old in [
        r#""Add one in Settings → Providers.""#,
        r#""Open Settings → Models & Providers.""#,
        "\"Add one in Settings → \\\n        Connectors.\"",
        r#""Connect it in Settings \u{2192} Connectors""#,
        r#""See Settings > Models & Providers > Providers""#,
    ] {
        assert_eq!(wrong(old).len(), 1, "{old}");
    }
}
