//! port-of: renderer/components/settings/links-settings.test.tsx

use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_feature_browser::{LinksAnchorController, SettingsAnchor, links_settings};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, col};

fn kit(dark: bool) -> (Pal, Type) {
    let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance { dark, ..Default::default() });
    (Pal::new(&applied), Type::of(&applied))
}

struct LinksHarness {
    value: Option<BrowserLinkOpening>,
    embedded: bool,
    menu_open: bool,
    highlighted: Option<usize>,
    revision: u64,
    saved: Vec<BrowserLinkOpening>,
    fail_save: bool,
}

impl LinksHarness {
    fn new(value: Option<BrowserLinkOpening>, embedded: bool) -> Self {
        Self { value, embedded, menu_open: false, highlighted: None, revision: 0, saved: Vec::new(), fail_save: false }
    }

    fn receive_broadcast(&mut self, pref: BrowserLinkOpening) {
        self.revision += 1;
        self.value = Some(pref);
    }

    fn finish_initial_read(&mut self, read_rev: u64, pref: BrowserLinkOpening) {
        if read_rev == self.revision {
            self.value = Some(pref);
        }
    }
}

fn view(s: &LinksHarness, _cx: &mut rune::Cx<LinksHarness>) -> El {
    let (p, t) = kit(false);
    let (ctrl, overlay) = links_settings(
        s.value,
        s.embedded,
        true,
        s.menu_open,
        s.highlighted,
        |h: &mut LinksHarness| h.menu_open = !h.menu_open,
        |h: &mut LinksHarness, next, _| {
            h.menu_open = false;
            let prev = h.value;
            h.revision += 1;
            h.value = Some(next);
            if h.fail_save {
                h.value = prev;
            } else {
                h.saved.push(next);
            }
        },
        |h: &mut LinksHarness, idx| h.highlighted = idx,
        |h: &mut LinksHarness, _| h.menu_open = false,
        true,
        &p,
        &t,
    );
    let mut root = col().w_full().h_full().padding(16.0).child(ctrl);
    if let Some(ov) = overlay {
        root = root.child(ov);
    }
    root
}

fn all_text(h: &Harness<LinksHarness>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

/// ts: shows the saved preference and saves a new one
#[test]
fn shows_the_saved_preference_and_saves_a_new_one() {
    let mut h =
        Harness::mount(LinksHarness::new(Some(BrowserLinkOpening::External), false), view, (600.0, 400.0), false);
    let trigger = h.by_role("combobox", "Open links in").expect("Open links in combobox");
    assert!(all_text(&h).contains("System browser"));
    assert!(all_text(&h).to_ascii_lowercase().contains("local dev servers always open in aiden"));
    h.click_node(&trigger);
    let opt = h.by_role("menuitem", "Ask each time").expect("Ask each time");
    h.click_node(&opt);
    assert_eq!(h.state().saved, vec![BrowserLinkOpening::Ask]);
    assert!(all_text(&h).contains("Ask each time"));
}

/// ts: a link-preference broadcast updates the shown choice without a reload
#[test]
fn a_link_preference_broadcast_updates_the_shown_choice_without_a_reload() {
    let mut h = Harness::mount(LinksHarness::new(Some(BrowserLinkOpening::Ask), false), view, (600.0, 400.0), false);
    h.update(|s, _| s.receive_broadcast(BrowserLinkOpening::External));
    assert!(all_text(&h).contains("System browser"));
}

/// ts: a failed save restores the previous choice
#[test]
fn a_failed_save_restores_the_previous_choice() {
    let mut st = LinksHarness::new(Some(BrowserLinkOpening::Browser), false);
    st.fail_save = true;
    let mut h = Harness::mount(st, view, (600.0, 400.0), false);
    let trigger = h.by_role("combobox", "Open links in").unwrap();
    h.click_node(&trigger);
    let opt = h.by_role("menuitem", "System browser").unwrap();
    h.click_node(&opt);
    assert!(all_text(&h).contains("Aiden browser"));
}

/// ts: embedded chat link control follows a newer broadcast while its first read is pending
#[test]
fn embedded_chat_link_control_follows_a_newer_broadcast_while_its_first_read_is_pending() {
    let mut h = Harness::mount(LinksHarness::new(None, true), view, (600.0, 400.0), false);
    let read_rev = h.state().revision;
    assert!(h.by_role("combobox", "Open chat links in").is_some());
    h.update(|s, _| s.receive_broadcast(BrowserLinkOpening::External));
    h.update(|s, _| s.finish_initial_read(read_rev, BrowserLinkOpening::Ask));
    assert!(all_text(&h).contains("System browser"));
}

/// ts: opening the links section glides the row to the middle, or jumps there under Reduce Motion
#[test]
fn opening_the_links_section_glides_the_row_to_the_middle_or_jumps_there_under_reduce_motion() {
    let mut ctrl = LinksAnchorController::default();
    let anchor = SettingsAnchor { section: "links".to_owned(), request: 1 };
    let mut scroll_top = ctrl.sync(Some(&anchor), 0.0, 600.0, false);
    assert_eq!(scroll_top, 0.0);
    assert!(ctrl.is_gliding());
    let mut now = 0.0;
    for _ in 0..10 {
        if !ctrl.is_gliding() {
            break;
        }
        now += 60.0;
        scroll_top = ctrl.advance(now, scroll_top);
    }
    assert_eq!(scroll_top, 600.0);
    assert!(!ctrl.is_gliding());

    // Under Reduce Motion it jumps immediately with zero pending frames.
    let mut reduced_ctrl = LinksAnchorController::default();
    let jumped = reduced_ctrl.sync(Some(&anchor), 0.0, 600.0, true);
    assert_eq!(jumped, 600.0);
    assert!(!reduced_ctrl.is_gliding());
}

/// ts: leaving the links spot mid-glide stops the glide where it is
#[test]
fn leaving_the_links_spot_mid_glide_stops_the_glide_where_it_is() {
    let mut ctrl = LinksAnchorController::default();
    let anchor = SettingsAnchor { section: "links".to_owned(), request: 1 };
    let mut scroll_top = ctrl.sync(Some(&anchor), 0.0, 600.0, false);
    scroll_top = ctrl.advance(16.0, scroll_top);
    scroll_top = ctrl.advance(116.0, scroll_top);
    assert!(scroll_top > 0.0 && scroll_top < 600.0, "still on its way: {scroll_top}");

    scroll_top = ctrl.sync(None, scroll_top, 600.0, false);
    let left = scroll_top;
    scroll_top = ctrl.advance(176.0, scroll_top);
    scroll_top = ctrl.advance(676.0, scroll_top);
    assert_eq!(scroll_top, left);
    assert!(!ctrl.is_gliding());
}

/// ts: asking for the links section again scrolls back to the row
#[test]
fn asking_for_the_links_section_again_scrolls_back_to_the_row() {
    let mut ctrl = LinksAnchorController::default();
    let req1 = SettingsAnchor { section: "links".to_owned(), request: 1 };
    let req2 = SettingsAnchor { section: "links".to_owned(), request: 2 };
    let _ = ctrl.sync(Some(&req1), 0.0, 600.0, true);
    let _ = ctrl.sync(Some(&req1), 600.0, 600.0, true);
    assert_eq!(ctrl.scroll_invocations(), 1);
    let _ = ctrl.sync(Some(&req2), 0.0, 600.0, true);
    assert_eq!(ctrl.scroll_invocations(), 2);
}

/// ts: opening Appearance itself leaves the page at the top
#[test]
fn opening_appearance_itself_leaves_the_page_at_the_top() {
    let mut ctrl = LinksAnchorController::default();
    let scroll_top = ctrl.sync(None, 0.0, 600.0, false);
    assert_eq!(scroll_top, 0.0);
    assert_eq!(ctrl.scroll_invocations(), 0);
}
