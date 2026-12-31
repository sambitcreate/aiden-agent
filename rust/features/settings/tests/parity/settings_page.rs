//! port-of: renderer/components/settings/settings-page.test.tsx

use std::rc::Rc;

use aiden_core::Platform;
use aiden_feature_settings::Look;
use aiden_feature_settings::SelectSection;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shell::{PANEL_KEY, page_tabs};
use aiden_rune_test::Harness;
use aiden_settings_core::copy::settings_description;
use aiden_settings_core::section::{available_settings_pages, page_for};
use aiden_settings_core::{SettingsCapabilities, SettingsPage, SettingsSection};
use rune::{Cx, El, Tx, col, text};

use crate::{a11y_node, states, texts};

struct State {
    page: Option<SettingsPage>,
    section: SettingsSection,
    selected: Vec<SettingsSection>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let look = Look::fallback(false);
    let page = s.page.clone().unwrap_or_else(|| SettingsPage::from(page_for(s.section)));
    let select: SelectSection<State> = Rc::new(|s: &mut State, next, _tx: &mut Tx| {
        s.selected.push(next);
        s.section = next;
    });
    let body = text(format!("Content for {}", s.section.id())).key("content");
    col().w_full().padding(24.0).child(page_tabs(&page, s.section, body, select, &look))
}

fn mount(initial: SettingsSection) -> Harness<State> {
    Harness::mount(State { page: None, section: initial, selected: Vec::new() }, view, (900.0, 400.0), false)
}

/// The keys a node's `aria-controls` names.
fn controls(h: &Harness<State>, key: &str) -> Vec<String> {
    a11y_node(h, key)
        .and_then(|n| n.get("controls").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.rsplit('/').next().unwrap_or(s).to_owned()))
        .collect()
}

fn tab_names(h: &Harness<State>) -> Vec<String> {
    h.all_by_role("tab").iter().map(|n| n.name().unwrap_or_default().to_owned()).collect()
}

/// ts: a merged page names its tablist and links the selected tab to the panel
#[test]
fn a_merged_page_names_its_tablist_and_links_the_selected_tab_to_the_panel() {
    let h = mount(SettingsSection::PeerHosts);
    assert!(h.by_role("tablist", "Connections").is_some());
    assert_eq!(tab_names(&h), ["Control this device", "Control other devices", "Apps using Aiden"]);
    let tabs = h.all_by_role("tab");
    let selected: Vec<_> = tabs.iter().filter(|t| states(&h, t.key()).iter().any(|s| s == "selected")).collect();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].name(), Some("Control other devices"));
    let panel = h.by_role("tabpanel", "Control other devices").expect("panel named by its tab");
    assert!(panel.key().ends_with(PANEL_KEY));
    assert_eq!(controls(&h, selected[0].key()), [panel.key().rsplit('/').next().unwrap_or_default()]);
    // Only the selected panel exists, so no other tab may point at one.
    for tab in tabs.iter().filter(|t| t.key() != selected[0].key()) {
        assert!(controls(&h, tab.key()).is_empty());
    }
    assert!(texts(&h).iter().any(|t| t == "Content for peerHosts"));
}

/// ts: clicking a tab selects its section and shows only that panel
#[test]
fn clicking_a_tab_selects_its_section_and_shows_only_that_panel() {
    let mut h = mount(SettingsSection::Voice);
    let tab = h.by_role("tab", "Text to Speech").expect("tts tab");
    h.click_node(&tab);
    h.settle();
    assert_eq!(h.state().selected, [SettingsSection::Tts]);
    assert_eq!(h.all_by_role("tabpanel").len(), 1);
    assert!(texts(&h).iter().any(|t| t == "Content for tts"));
}

/// rust-only: a case main had until v0.75.0, "a merged page left with one tab on this host drops the strip and takes the tab's name"
#[test]
fn a_merged_page_left_with_one_tab_on_this_host_drops_the_strip_and_takes_the_tabs_name() {
    let mut caps = SettingsCapabilities::electron(true, false, false, true, true);
    caps.bots = Some(false);
    let page = available_settings_pages(&caps)
        .into_iter()
        .find(|p| p.id == page_for(SettingsSection::ComputerUse).id)
        .expect("Computer Use page");
    assert_eq!(page.title, "Computer Use");
    let h = Harness::mount(
        State { page: Some(page), section: SettingsSection::ComputerUse, selected: Vec::new() },
        view,
        (900.0, 400.0),
        false,
    );
    assert!(h.all_by_role("tablist").is_empty());
    assert!(texts(&h).iter().any(|t| t == "Content for computerUse"));
}

/// ts: a page with one tab shows its content with no tab strip
#[test]
fn a_page_with_one_tab_shows_its_content_with_no_tab_strip() {
    let h = mount(SettingsSection::Memory);
    assert!(h.all_by_role("tablist").is_empty());
    assert!(h.all_by_role("tabpanel").is_empty());
    assert!(texts(&h).iter().any(|t| t == "Content for memory"));
}

/// ts: a merged page left with one tab on this host drops the strip
#[test]
fn a_merged_page_left_with_only_bots_drops_the_strip() {
    let caps = SettingsCapabilities::electron(false, false, false, true, true);
    let page =
        available_settings_pages(&caps).into_iter().find(|p| p.id == page_for(SettingsSection::Bots).id).expect("Bots");
    assert_eq!(page.title, "Bots");
    let h = Harness::mount(
        State { page: Some(page), section: SettingsSection::Bots, selected: Vec::new() },
        view,
        (900.0, 400.0),
        false,
    );
    assert!(h.all_by_role("tablist").is_empty());
    assert!(texts(&h).iter().any(|t| t == "Content for bots"));
}

fn all_sections() -> SettingsCapabilities {
    let mut caps = SettingsCapabilities::electron(true, true, true, true, true);
    caps.gemini_live = Some(true);
    caps
}

fn shell(section: SettingsSection, caps: SettingsCapabilities) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(section);
    host.capabilities = caps;
    crate::mount_shell(host)
}

/// ts: every Settings destination mounts one page heading wired to the shared description catalog
#[test]
fn every_settings_destination_mounts_one_page_heading_wired_to_the_shared_description_catalog() {
    let caps = all_sections();
    for page in available_settings_pages(&caps) {
        for section in page.tabs.iter().copied() {
            let h = shell(section, caps);
            let mut h1 = Vec::new();
            // The scroll area's own "Settings" title is outside the page, as in `pageHeading()`.
            crate::settings_design::h1_names(&a11y_node(&h, "settings-page").expect("the page"), &mut h1);
            assert_eq!(h1, [page.title], "{section:?} renders one destination h1");
            let says = settings_description(section, Platform::MacOs);
            assert!(texts(&h).contains(&says), "{section:?} shows {says}");
        }
    }
}

/// ts: storage and Connections descriptions use the host noun in the rendered heading
#[test]
fn storage_and_connections_descriptions_use_the_host_noun_in_the_rendered_heading() {
    let h = shell(SettingsSection::Storage, all_sections());
    assert!(texts(&h).contains(&settings_description(SettingsSection::Storage, Platform::MacOs)));
    assert!(settings_description(SettingsSection::Storage, Platform::MacOs).contains("this Mac"));

    let mut host = FakeSettingsHost::new(SettingsSection::RemoteAccess);
    host.capabilities = SettingsCapabilities::electron(false, false, false, true, true);
    host.platform = Platform::Linux;
    let h = crate::mount_shell(host);
    let says = settings_description(SettingsSection::RemoteAccess, Platform::Linux);
    assert!(says.contains("this computer"));
    assert!(texts(&h).contains(&says));
}

/// ts: SettingsPage subpage slot hides parent heading and tabs, focuses subpage h1, resets scroll, and restores focus across stacked levels
/// main: SettingsPage subpage slot hides parent heading and tabs, focuses subpage h1, resets scroll,
/// and restores focus across stacked levels (settings-page.test.tsx:252)
#[test]
fn settings_page_subpage_slot_hides_parent_heading_and_tabs_focuses_subpage_h1_resets_scroll_and_restores_focus_across_stacked_levels()
 {
    use aiden_feature_settings::registry::PageRegistry;
    use aiden_feature_settings::shell::CONTENT_KEY;
    use aiden_settings_core::SettingsPageId;
    use aiden_ui::components::settings_subpage::{
        SettingsSubpage, SubpageBack, enter_settings_subpage, leave_settings_subpage,
    };

    thread_local! { static LEVEL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
    const HEADINGS: [&str; 2] = ["demo-heading-1", "demo-heading-2"];
    const OPENERS: [&str; 2] = ["open-level-1", "open-level-2"];

    fn opener(level: usize) -> El {
        let name = format!("Open level {}", level + 1);
        text(name.clone()).key(OPENERS[level]).role("button").label(name).focusable(true).on_press(
            move |_: &mut FakeSettingsHost, tx: &mut Tx| {
                LEVEL.set(level + 1);
                enter_settings_subpage(HEADINGS[level], tx);
            },
        )
    }

    fn demo(_: &FakeSettingsHost, _: SettingsSection, look: &Look) -> El {
        let level = LEVEL.get();
        if level == 0 {
            return col().w_full().child(opener(0)).child(col().h(1600.0));
        }
        let mut body = vec![col().h(1600.0).children((level == 1).then(|| opener(1)))];
        body.push(col().h(20.0));
        SettingsSubpage {
            key: format!("demo-level-{level}"),
            back: SubpageBack {
                key: "demo-back",
                label: if level == 1 { "Back to Overview" } else { "Back to Level 1" },
                name: None,
                on_press: Box::new(move |_: &mut FakeSettingsHost, tx: &mut Tx| {
                    LEVEL.set(level - 1);
                    leave_settings_subpage(OPENERS[level - 1], tx);
                }),
            },
            heading_key: HEADINGS[level - 1],
            title: if level == 1 { "Level 1 list" } else { "Level 2 detail" },
            description: "Drill-down level.",
            truncate: false,
            leading: None,
            meta: None,
            action: None,
            gap: 16.0,
        }
        .build(body, &look.m, &look.p, &look.t)
    }

    let h1 = |h: &Harness<FakeSettingsHost>| {
        let mut names = Vec::new();
        crate::settings_design::h1_names(&a11y_node(h, "settings-page").expect("the page"), &mut names);
        names
    };
    let focus_on = |h: &Harness<FakeSettingsHost>, key: &str| {
        let focused = h.focused();
        assert!(focused.as_deref().is_some_and(|k| k.ends_with(key)), "focus is on {focused:?}, not {key}");
    };
    let top = |h: &Harness<FakeSettingsHost>| h.by_key("settings-page").expect("the page").info.rect[1];

    let mut host = FakeSettingsHost::new(SettingsSection::Voice);
    host.capabilities = all_sections();
    let mut registry = PageRegistry::new();
    registry.register(SettingsPageId::VoiceSpeech, demo).register_subpage(SettingsSection::Voice, |_| LEVEL.get() > 0);
    host.registry = Some(registry);
    let mut h = crate::mount_shell(host);
    h.settle();
    let at_top = top(&h);
    assert_eq!(h1(&h), ["Voice & Speech"]);
    assert!(h.by_role("tablist", "Voice & Speech").is_some());

    // Each level has the only heading, no tabs, the focus, and starts at the top.
    for (level, title) in ["Level 1 list", "Level 2 detail"].into_iter().enumerate() {
        assert!(h.wheel(CONTENT_KEY, -40.0));
        h.settle();
        assert!(top(&h) < at_top - 10.0, "the content must scroll first");
        h.focus(OPENERS[level]);
        h.press(" ");
        h.settle();
        assert_eq!(h1(&h), [title]);
        assert!(h.by_role("tablist", "Voice & Speech").is_none());
        assert!((top(&h) - at_top).abs() < 1.0, "{title} opened at {}, top is {at_top}", top(&h));
        focus_on(&h, HEADINGS[level]);
    }

    // Back returns to the control that opened each level.
    assert!(h.click("demo-back"));
    h.settle();
    assert_eq!(h1(&h), ["Level 1 list"]);
    focus_on(&h, OPENERS[1]);
    assert!(h.click("demo-back"));
    h.settle();
    assert_eq!(h1(&h), ["Voice & Speech"]);
    assert!(h.by_role("tablist", "Voice & Speech").is_some());
    focus_on(&h, OPENERS[0]);
    LEVEL.set(0);
}
