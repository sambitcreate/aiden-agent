//! port-of: renderer/components/settings/skills-settings.test.tsx

use aiden_feature_settings::fake::{FakeSettingsHost, FakeToast};
use aiden_feature_settings::skills::{
    ConfiguredSkillView, DiscoveredSkillView, SKILLS_DISCOVERED_SEARCH_KEY, SKILLS_PAGE_KEY,
};
use aiden_rune_test::Harness;
use aiden_settings_core::{SectionSet, SettingsCapabilities, SettingsSection};

use crate::{has_text, mount_shell, states};

fn discovered_skill(index: usize, description: Option<&str>) -> DiscoveredSkillView {
    DiscoveredSkillView {
        invocation_id: format!("sk1_{index:a>43}"),
        name: format!("skill-{index}"),
        description: description.map_or_else(|| format!("Helps with task {index}."), str::to_owned),
        source: "workspace".to_owned(),
        available: true,
        unavailable_reason: None,
    }
}

fn own_skill() -> ConfiguredSkillView {
    ConfiguredSkillView {
        id: "skill-own".to_owned(),
        name: "Reviewer".to_owned(),
        description: "Reviews code.".to_owned(),
        instructions: "Review it.".to_owned(),
        enabled: true,
    }
}

fn mount(configure: impl FnOnce(&mut FakeSettingsHost)) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Skills);
    host.capabilities =
        SettingsCapabilities { ported: SectionSet::of(&[SettingsSection::Skills]), ..SettingsCapabilities::v0_1() };
    configure(&mut host);
    mount_shell(host)
}

fn switch_key(h: &Harness<FakeSettingsHost>, name: &str) -> String {
    h.by_role("switch", name).unwrap_or_else(|| panic!("switch {name}")).key().to_owned()
}

fn checked(h: &Harness<FakeSettingsHost>, name: &str) -> bool {
    states(h, &switch_key(h, name)).iter().any(|s| s == "checked")
}

fn disabled(h: &Harness<FakeSettingsHost>, name: &str) -> bool {
    states(h, &switch_key(h, name)).iter().any(|s| s == "disabled")
}

fn error_toasts(h: &Harness<FakeSettingsHost>) -> Vec<String> {
    h.state()
        .toasts
        .iter()
        .filter_map(|t| if let FakeToast::Error(title) = t { Some(title.clone()) } else { None })
        .collect()
}

/// ts: turning skills off saves the setting, says so and locks each skill's switch
#[test]
fn turning_skills_off_saves_the_setting_says_so_and_locks_each_skill_s_switch() {
    let mut h = mount(|host| host.skills = vec![own_skill()]);
    assert!(checked(&h, "Use skills globally"));
    assert!(!disabled(&h, "Enable Reviewer"));

    let key = switch_key(&h, "Use skills globally");
    assert!(h.click(&key));

    assert!(has_text(&h, "Skills are off."));
    assert!(disabled(&h, "Enable Reviewer"));
    assert_eq!(h.state().settings_saves, vec![aiden_json::json!({ "skillsEnabled": false })]);
}

/// ts: a failed save leaves skills on
#[test]
fn a_failed_save_leaves_skills_on() {
    let mut h = mount(|host| host.fail_settings_save = true);
    assert!(!disabled(&h, "Use skills globally"));
    let key = switch_key(&h, "Use skills globally");
    assert!(h.click(&key));
    assert!(!disabled(&h, "Use skills globally"));
    assert!(checked(&h, "Use skills globally"));
    assert!(!has_text(&h, "Skills are off."));
    // UI-10 / M4: failed settings save surfaces an inline alert with Retry + Dismiss (no duplicate toast).
    assert!(error_toasts(&h).is_empty());
    assert!(!h.all_by_role("alert").is_empty());
    assert!(has_text(&h, "disk full"));
    assert!(h.by_role("button", "Retry").is_some());
    assert!(h.by_role("button", "Dismiss").is_some());
}

/// ts: a skill switch that fails to save says why and stays as it was
#[test]
fn a_skill_switch_that_fails_to_save_says_why_and_stays_as_it_was() {
    let mut h = mount(|host| {
        host.skills = vec![own_skill()];
        host.fail_skill_save = Some("Couldn’t write the skill file.".to_owned());
    });
    assert!(!disabled(&h, "Enable Reviewer"));
    let key = switch_key(&h, "Enable Reviewer");
    assert!(h.click(&key));
    assert_eq!(error_toasts(&h), ["Couldn’t write the skill file."]);
    assert!(checked(&h, "Enable Reviewer"));
}

/// ts: each skill's delete button names its skill
#[test]
fn each_skill_s_delete_button_names_its_skill() {
    let h = mount(|host| {
        host.skills = vec![
            own_skill(),
            ConfiguredSkillView { id: "skill-two".to_owned(), name: "Writer".to_owned(), ..own_skill() },
        ];
    });
    assert!(h.by_role("button", "Delete Reviewer").is_some());
    assert!(h.by_role("button", "Delete Writer").is_some());
}

/// ts: eight discovered skills list without a search field
#[test]
fn eight_discovered_skills_list_without_a_search_field() {
    let h = mount(|host| host.discovered = (1..=8).map(|i| discovered_skill(i, None)).collect());
    assert!(has_text(&h, "skill-8"));
    // The Settings shell's own search sits outside the page; the TS test renders the page alone.
    assert!(h.all_by_role("searchbox").iter().all(|n| !n.key().contains(SKILLS_PAGE_KEY)));
    assert!(h.by_role("searchbox", "Search discovered skills").is_none());
}

/// ts: past eight discovered skills, search narrows by name and by description
#[test]
fn past_eight_discovered_skills_search_narrows_by_name_and_by_description() {
    let mut h = mount(|host| {
        host.discovered = (1..=8)
            .map(|i| discovered_skill(i, None))
            .chain([discovered_skill(9, Some("Drafts release notes."))])
            .collect();
    });
    let search = h.by_role("searchbox", "Search discovered skills").expect("Search discovered skills");
    assert!(search.key().ends_with(&format!("{SKILLS_DISCOVERED_SEARCH_KEY}-input")));
    let search_key = search.key().to_owned();

    let search_for = |h: &mut Harness<FakeSettingsHost>, query: &str| {
        h.update(|s, _| s.ui.skills.discovered_query = rune::TextEdit::new(""));
        assert!(h.click(&search_key));
        h.type_text(query);
    };

    search_for(&mut h, "skill-3");
    assert!(!has_text(&h, "skill-1"), "skill-1 is filtered out");
    assert!(has_text(&h, "skill-3"));

    search_for(&mut h, "release notes");
    assert!(has_text(&h, "skill-9"));
    assert!(!has_text(&h, "skill-3"));

    search_for(&mut h, "no such skill");
    assert!(has_text(&h, "No skills match “no such skill”."));
    assert!(!has_text(&h, "skill-9"));
}

/// The untitled configured-skills and global groups draw no empty heading (`FieldSet` without a
/// title), and the editor returns focus to the button that opened it.
#[test]
fn untitled_skill_groups_have_no_empty_heading_and_the_editor_returns_focus_to_its_opener() {
    let mut h = mount(|host| host.skills = vec![own_skill()]);
    let empty_headings = h.all_by_role("heading").into_iter().filter(|n| n.name().is_none_or(str::is_empty)).count();
    assert_eq!(empty_headings, 0, "no empty group heading");

    let edit = h.by_role("button", "Edit").expect("Edit").key().to_owned();
    assert!(h.click(&edit));
    assert!(h.by_role("dialog", "Edit Reviewer").is_some());
    assert_eq!(h.focused_node().and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Name"));
    let cancel = h.by_role("button", "Cancel").expect("Cancel").key().to_owned();
    assert!(h.click(&cancel));
    h.settle();
    assert!(h.by_role("dialog", "Edit Reviewer").is_none());
    assert_eq!(h.focused(), Some(edit));
}
