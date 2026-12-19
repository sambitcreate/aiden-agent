//! port-of: renderer/design/design-find.test.tsx

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, DesignPage, empty_design_canvas};
use aiden_feature_design_mode::panels::find::{
    DesignFindHooks, DesignFindState, FIND_ANNOUNCE_DEBOUNCE_MS, FIND_DIALOG_KEY, FIND_INPUT_KEY, FIND_LISTBOX_KEY,
    FIND_STATUS_KEY, design_find_view, find_option_key, frame_search_items, search_frames,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

use super::{motion, pal, subtree_by_role, subtree_texts, typo};

fn sample_doc() -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.pages = vec![
        DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
        DesignPage { id: "page-2".to_owned(), name: "Checkout".to_owned(), named_for: None },
    ];

    let mut pricing = DesignFrame::new("pricing", DesignFrameKind::App, "Pricing", "page-1");
    pricing.route = Some("/pricing".to_owned());
    pricing.app_root = Some(".".to_owned());
    pricing.viewport = Some(AppViewport { width: 1280, height: 800 });
    pricing.scale = Some(0.25);
    pricing.w = 200.0;
    pricing.h = 120.0;

    let mut plans = DesignFrame::new("plans", DesignFrameKind::Note, "Plans", "page-1");
    plans.x = 400.0;
    plans.w = 200.0;
    plans.h = 120.0;

    let mut hero = DesignFrame::new("hero", DesignFrameKind::Note, "Hero", "page-1");
    hero.x = 800.0;
    hero.w = 200.0;
    hero.h = 120.0;

    let mut cart = DesignFrame::new("cart", DesignFrameKind::Note, "Cart", "page-2");
    cart.w = 200.0;
    cart.h = 120.0;

    doc.frames = vec![pricing, plans, hero, cart];
    doc
}

struct FindHost {
    doc: DesignCanvas,
    page_id: String,
    find: DesignFindState,
    shown: Vec<String>,
    closed: u32,
}

impl FindHost {
    fn new(initially_open: bool) -> Self {
        let mut find = DesignFindState::default();
        find.open = initially_open;
        Self { doc: sample_doc(), page_id: "page-1".to_owned(), find, shown: Vec::new(), closed: 0 }
    }
}

fn view(host: &FindHost, _cx: &mut Cx<FindHost>) -> El {
    let p = pal();
    let t = typo();
    let m = motion();
    col().w_full().h_full().fill(p.background).child(design_find_view(
        host,
        DesignFindHooks {
            state: |h: &FindHost| &h.find,
            state_mut: |h: &mut FindHost| &mut h.find,
            doc: |h: &FindHost| &h.doc,
            page_id: |h: &FindHost| &h.page_id,
            on_show: |h: &mut FindHost, id: String, _tx: &mut Tx| h.shown.push(id),
            on_closed: |h: &mut FindHost, _tx: &mut Tx| h.closed += 1,
        },
        &m,
        &p,
        &t,
    ))
}

fn open_find() -> Harness<FindHost> {
    let mut h = Harness::mount(FindHost::new(true), view, (800.0, 600.0), false);
    h.update(|s, tx| s.find.select_all_and_focus(tx));
    assert!(h.by_role("dialog", "Find a frame").is_some());
    assert!(h.by_role("combobox", "Find a frame").is_some());
    assert_eq!(h.focused().as_deref(), Some(FIND_INPUT_KEY));
    h
}

fn active_text(h: &Harness<FindHost>) -> String {
    let items = frame_search_items(&h.state().doc, &h.state().page_id);
    let results = search_frames(&items, &h.state().find.query.text);
    let Some(opt_key) = h.state().find.active_option_key(results.len()) else {
        return String::new();
    };
    subtree_texts(h, &opt_key).join(" ")
}

/// ts: the popover is a labelled dialog holding a combobox and a listbox
#[test]
fn popover_is_labelled_dialog_holding_combobox_and_listbox() {
    let h = open_find();
    assert!(h.by_role("dialog", "Find a frame").is_some());
    assert!(h.by_role("combobox", "Find a frame").is_some());
    assert!(h.by_role("listbox", "Frames").is_some());
    let options = subtree_by_role(&h, FIND_LISTBOX_KEY, "option");
    assert_eq!(options.len(), 4);
}

/// ts: typing filters rows and announces the count after typing pauses
#[test]
fn typing_filters_rows_and_announces_count_after_pause() {
    let mut h = open_find();
    h.update(|s, _| {
        let doc = s.doc.clone();
        let pid = s.page_id.clone();
        s.find.set_query("pric", &doc, &pid);
    });
    let options = subtree_by_role(&h, FIND_LISTBOX_KEY, "option");
    assert_eq!(options.len(), 1);
    assert!(subtree_texts(&h, &find_option_key(0)).join("").starts_with("Pricing"));

    let status_before = h.by_key(FIND_STATUS_KEY).and_then(|n| n.info.text).unwrap_or_default();
    assert_eq!(status_before, "", "not yet: typing hasn't paused");

    h.update(|s, _| s.find.advance_ms(FIND_ANNOUNCE_DEBOUNCE_MS));
    let status_after = h.by_key(FIND_STATUS_KEY).and_then(|n| n.info.text).unwrap_or_default();
    assert_eq!(status_after, "1 result");

    h.update(|s, _| {
        let doc = s.doc.clone();
        let pid = s.page_id.clone();
        s.find.set_query("zzz", &doc, &pid);
    });
    assert_eq!(subtree_by_role(&h, FIND_LISTBOX_KEY, "option").len(), 0);
    assert!(subtree_texts(&h, FIND_DIALOG_KEY).iter().any(|t| t == "No frames match."));
}

/// ts: ↓, ↑, Home and End move the active row; Enter calls onShow with its frame
#[test]
fn arrow_home_end_move_active_row_and_enter_calls_on_show() {
    let mut h = open_find();
    assert!(active_text(&h).starts_with("Pricing"));

    h.press("ArrowDown");
    assert!(active_text(&h).starts_with("Plans"));

    h.press("End");
    assert!(active_text(&h).starts_with("Cart"));

    h.press("ArrowDown");
    assert!(active_text(&h).starts_with("Cart"), "stays on the last row");

    h.press("Home");
    assert!(active_text(&h).starts_with("Pricing"));

    h.press("ArrowUp");
    assert!(active_text(&h).starts_with("Pricing"), "stays on the first row");

    h.press("ArrowDown");
    h.press("ArrowDown");
    h.press("Enter");
    assert_eq!(h.state().shown, vec!["hero".to_owned()]);
    assert!(h.by_role("dialog", "Find a frame").is_none());
}

/// ts: a click on a row shows that frame
#[test]
fn click_on_row_shows_that_frame() {
    let mut h = open_find();
    let cart = subtree_by_role(&h, FIND_LISTBOX_KEY, "option")
        .into_iter()
        .find(|n| n.name().is_some_and(|nm| nm.starts_with("Cart")))
        .expect("Cart option");
    h.click_node(&cart);
    assert_eq!(h.state().shown, vec!["cart".to_owned()]);
}

/// ts: Esc closes and calls onClosed; focus doesn't stay in the closed popover
#[test]
fn esc_closes_calls_on_closed_and_releases_focus() {
    let mut h = open_find();
    h.press("Escape");
    assert!(h.by_role("dialog", "Find a frame").is_none());
    assert_eq!(h.state().closed, 1);
    assert_ne!(h.focused().as_deref(), Some(FIND_INPUT_KEY));
}

/// ts: a row for another page names that page
#[test]
fn row_for_another_page_names_that_page() {
    let h = open_find();
    let cart = subtree_by_role(&h, FIND_LISTBOX_KEY, "option")
        .into_iter()
        .find(|n| n.name().is_some_and(|nm| nm.starts_with("Cart")))
        .expect("Cart option");
    assert!(subtree_texts(&h, cart.key()).join(" ").contains("Checkout"));

    let plans = subtree_by_role(&h, FIND_LISTBOX_KEY, "option")
        .into_iter()
        .find(|n| n.name().is_some_and(|nm| nm.starts_with("Plans")))
        .expect("Plans option");
    assert!(!subtree_texts(&h, plans.key()).join(" ").contains("Page 1"));
}

/// ts: a new focus request while open focuses the field again and selects its text
#[test]
fn new_focus_request_while_open_focuses_field_and_selects_text() {
    let mut h = open_find();
    h.update(|s, _| {
        let doc = s.doc.clone();
        let pid = s.page_id.clone();
        s.find.set_query("hero", &doc, &pid);
        s.find.query.anchor = 4;
        s.find.query.focus = 4;
    });
    assert_eq!((h.state().find.query.anchor, h.state().find.query.focus), (4, 4));

    h.update(|s, tx| s.find.request_focus(tx));
    assert_eq!((h.state().find.query.anchor, h.state().find.query.focus), (0, 4));
    assert_eq!(h.focused().as_deref(), Some(FIND_INPUT_KEY));
}

/// ts: the Find button names its action and opens the popover
#[test]
fn find_button_names_action_and_opens_popover() {
    let mut h = Harness::mount(FindHost::new(false), view, (800.0, 600.0), false);
    assert!(h.by_role("dialog", "Find a frame").is_none());
    let btn = h.by_role("button", "Find a frame").expect("Find a frame button");
    h.click_node(&btn);
    assert!(h.by_role("dialog", "Find a frame").is_some());
}

/// ts: closing and opening again keeps the last search, selected, so typing replaces it (S300)
#[test]
fn closing_and_opening_again_keeps_last_search_selected() {
    let mut h = open_find();
    h.update(|s, _| {
        let doc = s.doc.clone();
        let pid = s.page_id.clone();
        s.find.set_query("hero", &doc, &pid);
    });
    h.press("Escape");
    assert!(h.by_role("dialog", "Find a frame").is_none());

    let btn = h.by_role("button", "Find a frame").expect("Find a frame button");
    h.click_node(&btn);
    assert!(h.by_role("dialog", "Find a frame").is_some());
    assert_eq!(h.focused().as_deref(), Some(FIND_INPUT_KEY));
    assert_eq!(h.state().find.query.text, "hero");
    assert_eq!((h.state().find.query.anchor, h.state().find.query.focus), (0, 4));
    let options = subtree_by_role(&h, FIND_LISTBOX_KEY, "option");
    assert_eq!(options.len(), 1);
    assert!(subtree_texts(&h, &find_option_key(0)).join("").starts_with("Hero"));
}
