//! port-of: main/services/design-canvas/design-md/sections.test.ts

use std::collections::BTreeMap;

use aiden_design_canvas::design_md::sections::{DESIGN_MD_SECTION_ALIASES, canonical_section};
use aiden_design_canvas::design_md::yaml::{YamlValue, parse_yaml};

use super::common::repo_root;

/// ts: the alias table matches the installed linter's spec-config.yaml
#[test]
fn the_alias_table_matches_the_installed_linters_spec_config_yaml() {
    let spec_path = repo_root().join("node_modules/@google/design.md/dist/linter/spec-config.yaml");
    let raw = std::fs::read_to_string(&spec_path).expect("read spec-config.yaml");
    let parsed = parse_yaml(&raw).expect("parse spec-config.yaml");
    let sections = parsed.as_map().and_then(|m| m.get("sections")).and_then(YamlValue::as_seq).expect("sections list");

    let mut expected: BTreeMap<String, String> = BTreeMap::new();
    for section in sections {
        let map = section.as_map().expect("section map");
        let canonical = map.get("canonical").and_then(YamlValue::as_str).expect("canonical name");
        if let Some(aliases) = map.get("aliases").and_then(YamlValue::as_seq) {
            for alias in aliases {
                let alias_str = alias.as_str().expect("alias str");
                expected.insert(alias_str.to_owned(), canonical.to_owned());
            }
        }
    }
    assert!(!expected.is_empty(), "the linter declares aliases");

    let actual: BTreeMap<String, String> =
        DESIGN_MD_SECTION_ALIASES.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    assert_eq!(actual, expected);
    for (alias, canonical) in &expected {
        assert_eq!(canonical_section(alias), canonical.as_str());
    }
    assert_eq!(canonical_section("Colors"), "Colors");
    assert_eq!(canonical_section("Motion"), "Motion");
}
