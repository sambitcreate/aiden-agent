//! port-of: renderer/components/settings/settings-design.test.tsx

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shell::nav_icon;
use aiden_settings_core::{SETTINGS_PAGES, SectionSet, SettingsCapabilities, SettingsSection};

use crate::{a11y_node, mount_shell};

/// The level-1 headings' names in the a11y tree.
pub fn h1_names(v: &serde_json::Value, out: &mut Vec<String>) {
    let role = v.get("role").and_then(serde_json::Value::as_str).unwrap_or_default();
    let level = v.get("level").and_then(serde_json::Value::as_u64);
    if role == "heading" && level == Some(1) {
        out.push(v.get("name").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned());
    }
    for c in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
        h1_names(c, out);
    }
}

/// ts: every settings destination uses the shared page and grouped row system
#[test]
fn every_settings_destination_uses_the_shared_page_and_grouped_row_system() {
    // Behavioural form of the source grep: every page the port draws sits in the shared
    // settings page with one page heading, and no page repeats its title as a group card.
    for (section, title) in [
        (SettingsSection::Appearance, "Preferences"),
        (SettingsSection::Shortcut, "Preferences"),
        (SettingsSection::Approvals, "Approvals"),
        (SettingsSection::About, "About"),
    ] {
        let h = mount_shell(FakeSettingsHost::new(section));
        let page = a11y_node(&h, "settings-page").expect("the shared settings page");
        // The scroll area's own "Settings" toolbar title (`ScrollArea title`) is chrome above
        // the page; the TS test renders the page components without the shell, so the page
        // subtree is the like-for-like comparison.
        let mut h1 = Vec::new();
        h1_names(&page, &mut h1);
        assert_eq!(h1, [title], "{title} has one page heading");
        let mut headings = Vec::new();
        fn heading_names(v: &serde_json::Value, out: &mut Vec<String>) {
            if v.get("role").and_then(serde_json::Value::as_str) == Some("heading") {
                out.push(v.get("name").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned());
            }
            for c in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
                heading_names(c, out);
            }
        }
        heading_names(&page, &mut headings);
        assert_eq!(
            headings.iter().filter(|name| *name == title).count(),
            1,
            "{title} is not repeated as a group title"
        );
    }
}

/// ts: Memory uses an SD-card silhouette and settings/onboarding use no brain icons
#[test]
fn memory_uses_an_sd_card_silhouette_and_settings_onboarding_use_no_brain_icons() {
    let memory = SETTINGS_PAGES.iter().find(|p| p.id == aiden_settings_core::SettingsPageId::Memory).expect("memory");
    assert_eq!(nav_icon(memory.id).name, aiden_icons::MEMORY_CARD.name);
    for page in SETTINGS_PAGES {
        assert!(!nav_icon(page.id).name.contains("brain"), "{:?} uses no brain icon", page.id);
    }
}

/// ts: Connectors, Providers, and Skills settings render their title inside the shared settings page heading
#[test]
fn connectors_providers_and_skills_settings_render_their_title_inside_the_shared_settings_page_heading() {
    for (section, expected_title) in [
        (SettingsSection::Mcp, "Skills & Connectors"),
        (SettingsSection::Providers, "Providers"),
        (SettingsSection::Skills, "Skills & Connectors"),
    ] {
        let mut host = FakeSettingsHost::new(section);
        host.capabilities = SettingsCapabilities {
            ported: SectionSet::of(&[SettingsSection::Mcp, SettingsSection::Providers, SettingsSection::Skills]),
            ..SettingsCapabilities::v0_1()
        };
        let h = mount_shell(host);
        // Every level-1 heading the whole page draws (`document.querySelectorAll("h1")`), not
        // only the ones inside the heading: a second page title anywhere fails.
        let page = a11y_node(&h, "settings-page").expect("the shared settings page");
        let mut page_h1 = Vec::new();
        h1_names(&page, &mut page_h1);
        assert_eq!(page_h1, [expected_title], "{expected_title} is the page's only h1");
        let heading = a11y_node(&h, "settings-page-heading")
            .unwrap_or_else(|| panic!("{expected_title} page title sits in the shared heading"));
        let mut h1 = Vec::new();
        h1_names(&heading, &mut h1);
        assert_eq!(h1, [expected_title], "{expected_title} heading renders its title in settings-page-heading");
    }
}

/// rust-only: settingsDescriptions names the host computer from the requested noun and platform default
#[test]
fn settings_descriptions_name_the_host_computer() {
    use aiden_core::Platform;
    use aiden_settings_core::copy::settings_description;
    for section in [SettingsSection::RemoteAccess, SettingsSection::Storage] {
        assert!(settings_description(section, Platform::MacOs).contains("this Mac"), "{section:?}");
        assert!(settings_description(section, Platform::Linux).contains("this computer"), "{section:?}");
    }
    for section in [SettingsSection::Providers, SettingsSection::Websearch] {
        assert_eq!(settings_description(section, Platform::MacOs), settings_description(section, Platform::Linux));
    }
}
