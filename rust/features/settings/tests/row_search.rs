//! Searching Settings down to one row: the results under the page list, the keyboard, and the
//! light on the row a result opens.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::reveal::{self, RevealPhase};
use aiden_feature_settings::search::{HITS_KEY, NARROW_KEY, hit_key, search_index};
use aiden_feature_settings::shell::{CONTENT_KEY, EMPTY_KEY, PAGE_KEY, SEARCH_KEY, nav_key, search_option_key, shell};
use aiden_feature_settings::{SettingsHost, limits};
use aiden_rune_test::Harness;
use aiden_settings_core::{SETTINGS_SEARCH_LIMIT, SettingsCapabilities, SettingsPageId, SettingsSection};
use aiden_theme::AppearanceConfig;
use rune::{Cx, El, ElementInfo, Tx};

type H = Harness<FakeSettingsHost>;

fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
    let mut look = s.settings_look();
    look.m = aiden_ui::Motion::new(false);
    shell(s, &look)
}

fn reduced_view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
    let mut look = s.settings_look();
    look.m = aiden_ui::Motion::new(true);
    shell(s, &look)
}

/// Settings open at About, with the poll the desktop app runs.
fn mounted(view: fn(&FakeSettingsHost, &mut Cx<FakeSettingsHost>) -> El) -> H {
    let mut host = FakeSettingsHost::new(SettingsSection::About);
    host.capabilities = SettingsCapabilities::electron(true, true, true, true, true);
    host.appearance = Some(AppearanceConfig::default());
    let mut h = Harness::mount(host, view, (1280.0, 900.0), false);
    h.rt.poll = Some(|s: &mut FakeSettingsHost, _now: f64, tx: &mut Tx| reveal::poll(s, tx));
    h.settle();
    h
}

/// Lets `ms` pass for both the host's clock and the frame clock.
fn pass(h: &mut H, ms: i64) {
    h.update(|s, _| s.now += ms);
    h.advance(ms as f64);
    // The poll that ran on the way may have changed the view.
    h.advance(1.0);
}

fn input() -> String {
    format!("{SEARCH_KEY}-input")
}

fn search(h: &mut H, query: &str) {
    h.focus(&input());
    h.type_text(query);
    h.advance(1.0);
}

fn element(h: &H, key: &str) -> Option<ElementInfo> {
    h.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}

fn hit(h: &H, row_key: &str) -> String {
    hit_key(search_index(h.state()).get(row_key).unwrap_or_else(|| panic!("{row_key} isn't indexed")))
}

fn focus_is(h: &H, key: &str) -> bool {
    h.focused().is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
}

/// The light is on `row_key`, and that row is inside the content viewport.
fn assert_lit(h: &H, row_key: &str) {
    let wash = element(h, &reveal::wash_key(h.state())).expect("a light");
    let row = element(h, row_key).unwrap_or_else(|| panic!("{row_key} isn't on the page"));
    for (a, b) in wash.rect.iter().zip(row.rect) {
        assert!((a - b).abs() < 1.0, "light {:?} is not on the row {:?}", wash.rect, row.rect);
    }
    let content = element(h, CONTENT_KEY).unwrap().rect;
    assert!(
        row.rect[1] >= content[1] && row.rect[1] + row.rect[3] <= content[1] + content[3],
        "row {:?} is outside {content:?}",
        row.rect
    );
}

#[test]
fn a_result_opens_the_page_and_lights_the_row_until_it_fades() {
    let mut h = mounted(view);
    search(&mut h, "context usage");
    let hit = hit(&h, "appearance-context-usage-row");
    assert!(h.click(&hit));
    h.advance(1.0);
    assert_eq!(h.state().settings_ui().section, SettingsSection::Appearance);
    assert_lit(&h, "appearance-context-usage-row");
    let wash = reveal::wash_key(h.state());
    let lit = element(&h, &wash).unwrap();
    assert!((lit.opacity - 1.0).abs() < 0.01);
    assert!(lit.border_color.is_none(), "the light is a fill, never an outline");

    pass(&mut h, reveal::LIT_MS);
    assert!(matches!(h.state().settings_ui().reveal.phase(), RevealPhase::Fading { .. }));
    pass(&mut h, reveal::FADE_MS / 2);
    let mid = element(&h, &wash).unwrap().opacity;
    assert!(mid > 0.0 && mid < 1.0, "half way through the fade it is {mid}");
    pass(&mut h, reveal::FADE_MS / 2 + 50);
    assert!(h.state().settings_ui().reveal.is_idle());
    h.settle();
    assert!(element(&h, &wash).is_none());

    // The same row lights again.
    assert!(h.click(&hit));
    h.advance(1.0);
    assert!(!h.state().settings_ui().reveal.is_idle());
    // Opening another page puts the light out.
    h.focus(&input());
    h.press("Escape");
    h.settle();
    assert!(h.click(&nav_key(SettingsPageId::Models)));
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Providers);
    assert!(h.state().settings_ui().reveal.is_idle());
}

#[test]
fn reduce_motion_holds_the_light_still_then_removes_it() {
    let mut h = mounted(reduced_view);
    search(&mut h, "context usage");
    let hit = hit(&h, "appearance-context-usage-row");
    assert!(h.click(&hit));
    h.advance(1.0);
    assert_lit(&h, "appearance-context-usage-row");
    let wash = reveal::wash_key(h.state());
    pass(&mut h, reveal::LIT_MS);
    for _ in 0..3 {
        pass(&mut h, reveal::FADE_MS / 4);
        assert!((element(&h, &wash).unwrap().opacity - 1.0).abs() < 0.01, "a still light doesn't fade");
    }
    pass(&mut h, reveal::FADE_MS / 4 + 50);
    h.settle();
    assert!(element(&h, &wash).is_none());
}

#[test]
fn a_result_inside_a_closed_disclosure_opens_it() {
    let mut h = mounted(view);
    assert!(element(&h, "limits-budget-reserved-row").is_none());
    search(&mut h, "reserved tokens");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Limits);
    assert_eq!(h.state().settings_ui().limits.budgets_open, Some(true));
    assert!(element(&h, limits::BUDGETS_KEY).is_some());
    assert_lit(&h, "limits-budget-reserved-row");
}

/// Every card on these pages opens for a row inside it, also after someone closed it.
#[test]
fn a_result_inside_a_closed_card_opens_the_card() {
    for (query, row_key, section) in [
        ("show tool activity", "appearance-tool-activity-row", SettingsSection::Appearance),
        ("default chat mode", "quick-chat-default-mode-row", SettingsSection::Appearance),
        ("crash capture", "about-diagnostics-crash-capture", SettingsSection::About),
    ] {
        let mut h = mounted(view);
        h.update(|s, _| s.diagnostics_checking = true);
        assert!(h.by_key(row_key).is_none(), "{row_key} starts in a closed card");
        search(&mut h, query);
        let hit = hit(&h, row_key);
        assert!(h.click(&hit), "{query} finds {row_key}");
        // On the page already showing, the content glides to the row.
        for _ in 0..12 {
            h.advance(60.0);
        }
        assert_eq!(h.state().settings_ui().section, section);
        assert!(h.by_key(row_key).is_some(), "{row_key}'s card opened");
        assert_lit(&h, row_key);
    }
}

/// A row can move after it is lit: a page that finishes loading grows above it.
#[test]
fn the_light_follows_a_row_the_page_pushes_down() {
    let mut h = mounted(view);
    let row_key = "limits-usage-wait-row";
    let entry = search_index(h.state()).get(row_key).unwrap().clone();
    h.update(move |s, tx| reveal::reveal_row(s, &entry, tx));
    pass(&mut h, 200);
    assert_lit(&h, row_key);
    let top = |h: &H| element(h, row_key).unwrap().rect[1] - element(h, PAGE_KEY).unwrap().rect[1];
    let before = top(&h);
    let open = h.state().settings_ui().limits.budgets_open.unwrap_or(false);
    h.update(move |s, _| s.settings_ui_mut().limits.budgets_open = Some(!open));
    pass(&mut h, 200);
    assert!((top(&h) - before).abs() > 50.0, "the row never moved from {before}");
    h.advance(300.0);
    assert!(!h.state().settings_ui().reveal.is_idle());
    assert_lit(&h, row_key);
}

#[test]
fn arrows_walk_the_results_and_escape_returns_to_the_field() {
    let mut h = mounted(view);
    search(&mut h, "usage data");
    let index = search_index(h.state());
    let keys: Vec<String> = index.search("usage data").entries().map(hit_key).collect();
    assert!(keys.len() > 1, "{keys:?}");
    h.press("Down");
    h.advance(1.0);
    assert!(focus_is(&h, &keys[0]), "focus {:?}", h.focused());
    h.press("Down");
    h.advance(1.0);
    assert!(focus_is(&h, &keys[1]), "focus {:?}", h.focused());
    h.press("Up");
    h.advance(1.0);
    h.press("Up");
    h.advance(1.0);
    assert!(focus_is(&h, &input()), "focus {:?}", h.focused());

    // ↓ stops on the last result, and it is scrolled into view.
    for _ in 0..=keys.len() {
        h.press("Down");
        h.advance(1.0);
    }
    h.settle();
    let last = h.by_key(keys.last().unwrap()).unwrap();
    assert!(focus_is(&h, keys.last().unwrap()), "focus {:?}", h.focused());
    assert!(h.hittable(&last), "the focused result is out of view at {:?}", last.info.rect);

    h.press("Enter");
    h.advance(1.0);
    let opened = index.get(keys.last().unwrap().trim_start_matches("settings-hit-")).unwrap();
    assert_eq!(h.state().settings_ui().section, opened.section);
    assert!(!h.state().settings_ui().reveal.is_idle());

    h.press("Escape");
    h.settle();
    assert_eq!(h.state().settings_ui().search.text, "");
    assert!(focus_is(&h, &input()), "focus {:?}", h.focused());
    assert!(h.by_key(HITS_KEY).is_none());
}

#[test]
fn enter_opens_the_page_when_only_a_page_matches() {
    let mut h = mounted(view);
    // Words of the page's own description, in no row.
    search(&mut h, "command map");
    assert!(h.by_key(HITS_KEY).is_none());
    assert!(h.by_key(&search_option_key(SettingsPageId::Preferences, SettingsSection::Shortcut)).is_some());
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Shortcut);
    assert!(h.state().settings_ui().reveal.is_idle());
}

#[test]
fn a_shortcut_row_opens_even_when_the_pages_own_search_hid_it() {
    let mut h = mounted(view);
    h.update(|s, _| s.settings_ui_mut().shortcut_search = rune::TextEdit::new("zzq"));
    search(&mut h, "focus composer");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Shortcut);
    assert_lit(&h, "shortcut-composer.focus");
}

#[test]
fn broad_searches_are_capped_and_say_so() {
    let mut h = mounted(view);
    search(&mut h, "o");
    let shown = h.elements().iter().filter(|e| e.key.as_deref().is_some_and(|k| k.contains("settings-hit-"))).count();
    assert_eq!(shown, SETTINGS_SEARCH_LIMIT);
    assert!(h.by_key(NARROW_KEY).is_some());
    h.press("Escape");
    h.settle();
    search(&mut h, "usage data");
    assert!(h.by_key(NARROW_KEY).is_none());
}

#[test]
fn a_blank_search_and_an_unmatched_search_list_no_rows() {
    let mut h = mounted(view);
    assert!(h.by_key(HITS_KEY).is_none());
    search(&mut h, "   ");
    assert!(h.by_key(HITS_KEY).is_none());
    assert!(h.by_key(EMPTY_KEY).is_none());
    h.press("Escape");
    search(&mut h, "zzq-no-match");
    assert!(h.by_key(HITS_KEY).is_none());
    assert!(h.by_key(EMPTY_KEY).is_some());
    // A row can match where no page does.
    h.press("Escape");
    search(&mut h, "telemetry");
    assert!(h.by_key(HITS_KEY).is_some());
    assert!(h.by_key(EMPTY_KEY).is_none());
}

#[test]
fn results_are_named_for_assistive_technology_and_the_light_is_not() {
    fn walk<'a>(node: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
        out.push(node);
        for child in node.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
            walk(child, out);
        }
    }
    let mut h = mounted(view);
    search(&mut h, "context usage");
    let hit = hit(&h, "appearance-context-usage-row");
    assert!(h.click(&hit));
    h.advance(1.0);
    let tree = h.a11y();
    let mut nodes = Vec::new();
    walk(&tree, &mut nodes);
    let find = |key: &str| {
        nodes.iter().find(|n| n["key"].as_str().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
    };
    let named = |node: &serde_json::Value| node.to_string();
    let row = named(find(&hit).expect("the result is in the tree"));
    assert!(row.contains("Show context usage in composer"), "{row}");
    // UI-09 / M5: search results live inside the unified ARIA listbox as options.
    assert!(row.to_lowercase().contains("option"), "{row}");
    assert!(
        nodes.iter().any(|n| {
            n["children"].to_string().contains(&hit) && n.to_string().contains("Preferences / Appearance")
        })
    );
    assert!(find(&reveal::wash_key(h.state())).is_none(), "the light is decoration");
}
