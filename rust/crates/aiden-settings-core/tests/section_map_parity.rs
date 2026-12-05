//! Rust-only: the Settings map tables equal `renderer/shared/settings-section.ts` (sections,
//! destinations with titles, tab labels and keywords, and pages with groups, tabs and anchors),
//! read from the TS source so a change on either side fails here.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

use aiden_settings_core::section::{SETTINGS_DESTINATIONS, SETTINGS_GROUPS, SETTINGS_PAGES, SETTINGS_SECTIONS};

const TS: &str = "renderer/shared/settings-section.ts";

/// Every double-quoted string in `text`, in order.
fn strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let end = after.find('"').unwrap();
        out.push(after[..end].to_owned());
        rest = &after[end + 1..];
    }
    out
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let from = text.find(start).unwrap() + start.len();
    let to = text[from..].find(end).unwrap() + from;
    &text[from..to]
}

fn field(chunk: &str, name: &str) -> Option<String> {
    let at = chunk.find(&format!("{name}: \""))?;
    strings(&chunk[at..]).into_iter().next()
}

fn list(chunk: &str, name: &str) -> Vec<String> {
    let Some(at) = chunk.find(&format!("{name}: [")) else { return Vec::new() };
    strings(between(&chunk[at..], "[", "]"))
}

#[test]
fn sections_match_typescript() {
    let ts = aiden_testkit::repo_file(TS);
    let ids: Vec<&str> = SETTINGS_SECTIONS.iter().map(|s| s.id()).collect();
    assert_eq!(strings(between(&ts, "SETTINGS_SECTIONS = [", "] as const")), ids);
}

#[test]
fn destinations_match_typescript() {
    let ts = aiden_testkit::repo_file(TS);
    let block = between(&ts, "}> = [", "\n];");
    let chunks: Vec<&str> = block.split("id: \"").skip(1).collect();
    assert_eq!(chunks.len(), SETTINGS_DESTINATIONS.len());
    for (chunk, rust) in chunks.iter().zip(SETTINGS_DESTINATIONS) {
        let chunk = format!("id: \"{chunk}");
        assert_eq!(field(&chunk, "id").as_deref(), Some(rust.id.id()));
        assert_eq!(field(&chunk, "title").as_deref(), Some(rust.title), "{:?}", rust.id);
        assert_eq!(field(&chunk, "tabLabel").as_deref(), rust.tab_label, "{:?}", rust.id);
        assert_eq!(list(&chunk, "keywords"), rust.keywords, "{:?}", rust.id);
    }
}

#[test]
fn groups_and_pages_match_typescript() {
    let ts = aiden_testkit::repo_file(TS);
    let groups: Vec<&str> = SETTINGS_GROUPS.iter().map(|g| g.title()).collect();
    assert_eq!(strings(between(&ts, "SETTINGS_GROUPS: readonly SettingsGroup[] = [", "];")), groups);
    let block = between(&ts, "SETTINGS_PAGES: readonly SettingsPageEntry[] = [", "\n];");
    let rows: Vec<&str> = block.lines().filter(|l| l.contains("{ id: ")).collect();
    assert_eq!(rows.len(), SETTINGS_PAGES.len());
    for (row, page) in rows.iter().zip(SETTINGS_PAGES) {
        assert_eq!(field(row, "id").as_deref(), Some(page.id.id()));
        assert_eq!(field(row, "title").as_deref(), Some(page.title));
        assert_eq!(field(row, "group").as_deref(), Some(page.group.title()));
        let tabs: Vec<&str> = page.tabs.iter().map(|s| s.id()).collect();
        assert_eq!(list(row, "tabs"), tabs, "{}", page.title);
        let anchors: Vec<&str> = page.anchors.iter().map(|s| s.id()).collect();
        assert_eq!(list(row, "anchors"), anchors, "{}", page.title);
    }
}
