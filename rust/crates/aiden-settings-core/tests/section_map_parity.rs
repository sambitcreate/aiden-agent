//! Parity check of the canonical `origin/main` 4-group / 12-page Settings map
//! (PRs #1140, #1142, #1137) against the fixture extracted directly from
//! `origin/main:renderer/shared/settings-section.ts`.
//!
//! Note: this branch's `renderer/` tree is still on the pre-merge v0.72 snapshot while Rust tracks
//! `origin/main`'s Settings IA (`UI-08`). Comparing against the extracted JSON fixture catches any
//! title, group, tab, anchor, or keyword drift until `origin/main` is merged.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

use std::collections::HashSet;

use aiden_json::Value;
use aiden_settings_core::section::{
    SETTINGS_DESTINATIONS, SETTINGS_GROUPS, SETTINGS_PAGES, SETTINGS_SECTIONS, SettingsPageId, SettingsSection,
};

const MAIN_FIXTURE: &str = include_str!("fixtures/origin-main-settings-sections.json");

fn fixture() -> Value {
    aiden_json::parse(MAIN_FIXTURE).expect("valid origin/main settings-section fixture")
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array().expect("json array").iter().map(|e| e.as_str().expect("string").to_owned()).collect()
}

fn field_str<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("missing string field {key}"))
}

#[test]
fn sections_and_destinations_are_unique_and_complete() {
    let mut ids = HashSet::new();
    for section in SETTINGS_SECTIONS {
        assert!(ids.insert(section.id()), "duplicate section id {}", section.id());
        assert!(SETTINGS_DESTINATIONS.iter().any(|d| d.id == section), "missing destination for {section:?}");
    }
    assert_eq!(SETTINGS_DESTINATIONS.len(), SETTINGS_SECTIONS.len());
}

#[test]
fn groups_and_pages_match_origin_main_fixture() {
    let fx = fixture();
    let expected_groups = str_list(fx.get("SETTINGS_GROUPS").expect("SETTINGS_GROUPS"));
    let actual_groups: Vec<String> = SETTINGS_GROUPS.iter().map(|g| g.title().to_owned()).collect();
    assert_eq!(actual_groups, expected_groups, "SETTINGS_GROUPS drifted from origin/main");

    let expected_pages = fx.get("SETTINGS_PAGES").and_then(Value::as_array).expect("SETTINGS_PAGES array");
    assert_eq!(SETTINGS_PAGES.len(), expected_pages.len(), "page count drifted from origin/main");
    for (actual, expected) in SETTINGS_PAGES.iter().zip(expected_pages.iter()) {
        assert_eq!(actual.id.id(), field_str(expected, "id"), "page id order drifted");
        assert_eq!(actual.title, field_str(expected, "title"), "page {} title drifted", actual.id.id());
        assert_eq!(actual.group.title(), field_str(expected, "group"), "page {} group drifted", actual.id.id());

        let actual_tabs: Vec<&str> = actual.tabs.iter().map(|s| s.id()).collect();
        let expected_tabs = str_list(expected.get("tabs").expect("tabs"));
        assert_eq!(actual_tabs, expected_tabs, "page {} tabs drifted from origin/main", actual.id.id());

        let actual_anchors: Vec<&str> = actual.anchors.iter().map(|s| s.id()).collect();
        let expected_anchors: Vec<String> = expected.get("anchors").map(str_list).unwrap_or_default();
        assert_eq!(actual_anchors, expected_anchors, "page {} anchors drifted", actual.id.id());

        let expected_pairs: Vec<(String, String)> = expected
            .get("anchorTab")
            .and_then(Value::as_object)
            .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect())
            .unwrap_or_default();
        let actual_pairs: Vec<(String, String)> =
            actual.anchor_tabs.iter().map(|(a, t)| (a.id().to_owned(), t.id().to_owned())).collect();
        assert_eq!(actual_pairs, expected_pairs, "page {} anchor_tabs drifted", actual.id.id());
    }
}

#[test]
fn destinations_titles_labels_and_keywords_match_origin_main_fixture() {
    let fx = fixture();
    let expected_sections = str_list(fx.get("SETTINGS_SECTIONS").expect("SETTINGS_SECTIONS"));
    let actual_sections: Vec<&str> = SETTINGS_SECTIONS.iter().map(|s| s.id()).collect();
    assert_eq!(actual_sections, expected_sections, "SETTINGS_SECTIONS drifted from origin/main");

    let expected_dests =
        fx.get("SETTINGS_DESTINATIONS").and_then(Value::as_array).expect("SETTINGS_DESTINATIONS array");
    for expected in expected_dests {
        let id = field_str(expected, "id");
        let actual = SETTINGS_DESTINATIONS
            .iter()
            .find(|d| d.id.id() == id)
            .unwrap_or_else(|| panic!("missing destination {id}"));
        assert_eq!(actual.title, field_str(expected, "title"), "destination {id} title drifted");
        assert_eq!(
            actual.tab_label,
            expected.get("tabLabel").and_then(Value::as_str),
            "destination {id} tabLabel drifted"
        );
        assert_eq!(
            actual.palette_title,
            expected.get("paletteTitle").and_then(Value::as_str),
            "destination {id} paletteTitle drifted"
        );
        let expected_kw = str_list(expected.get("keywords").expect("keywords"));
        let actual_kw: Vec<String> = actual.keywords.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(actual_kw, expected_kw, "destination {id} keywords drifted from origin/main");
    }
}

#[test]
fn every_section_belongs_to_one_page_and_anchor_tabs_are_valid() {
    for section in SETTINGS_SECTIONS {
        let homes = SETTINGS_PAGES.iter().filter(|p| p.tabs.contains(&section) || p.anchors.contains(&section)).count();
        assert_eq!(homes, 1, "{section:?} appears on {homes} pages");
    }
    for page in SETTINGS_PAGES {
        assert!(!page.tabs.is_empty(), "page {:?} has no tabs", page.id);
        for &(anchor, tab) in page.anchor_tabs {
            assert!(page.anchors.contains(&anchor), "{anchor:?} is not an anchor on {:?}", page.id);
            assert!(page.tabs.contains(&tab), "{tab:?} is not a tab on {:?}", page.id);
        }
    }
    let devices_bots = SETTINGS_PAGES.iter().find(|p| p.id == SettingsPageId::DevicesBots).unwrap();
    assert_eq!(devices_bots.anchor_tabs, &[(SettingsSection::BotBubbles, SettingsSection::Bots)]);
}
