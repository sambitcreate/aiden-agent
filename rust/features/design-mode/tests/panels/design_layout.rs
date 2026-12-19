//! port-of: renderer/design/design-layout.test.tsx

use aiden_feature_design_mode::panels::canvas_region::DESIGN_CANVAS_EMPTY_COPY;
use aiden_feature_design_mode::panels::layout::{
    DESIGN_CHAT_WIDTH_STORAGE_KEY, DesignEntrySource, DesignLayoutHooks, DesignLayoutMode, DesignLayoutState,
    ENVIRONMENT_WIDTH_STORAGE_KEY, LAYOUT_CANVAS_KEY, LAYOUT_CHAT_BODY_KEY, LAYOUT_DIVIDER_KEY,
    SAVED_WORKBENCH_STORAGE_KEY, SIDEBAR_COLLAPSED_STORAGE_KEY, design_chat_max_width, design_layout_view,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Key, KeyEvent, Mods, col};

use super::{key_states, pal, typo};

struct LayoutHost {
    layout: DesignLayoutState,
}

impl LayoutHost {
    fn new(chat_id: &str) -> Self {
        let mut layout = DesignLayoutState::default();
        layout.active_chat_id = chat_id.to_owned();
        Self { layout }
    }
}

fn view(host: &LayoutHost, _cx: &mut Cx<LayoutHost>) -> El {
    let p = pal();
    let t = typo();
    col().w_full().h_full().fill(p.background).child(design_layout_view(
        host,
        DesignLayoutHooks { state: |h: &LayoutHost| &h.layout, state_mut: |h: &mut LayoutHost| &mut h.layout },
        &p,
        &t,
    ))
}

fn mount_layout(mut host: LayoutHost) -> Harness<LayoutHost> {
    host.layout.hydrate_from_storage();
    let w = host.layout.container_width;
    Harness::mount(host, view, (w, 800.0), false)
}

fn press_design_shortcut(h: &mut Harness<LayoutHost>) -> bool {
    let ev = KeyEvent {
        key: Key::Text("L".to_owned()),
        mods: Mods { cmd: true, shift: true, ctrl: false, alt: false, logo: false },
    };
    let mut taken = false;
    h.update(|s, _| {
        taken = s.layout.handle_global_shortcut(&ev);
    });
    taken
}

fn press_expand_shortcut(h: &mut Harness<LayoutHost>) -> bool {
    let ev = KeyEvent {
        key: Key::Text("|".to_owned()),
        mods: Mods { cmd: true, shift: true, ctrl: false, alt: false, logo: false },
    };
    let mut taken = false;
    h.update(|s, _| {
        taken = s.layout.handle_global_shortcut(&ev);
    });
    taken
}

fn is_key_inert(h: &Harness<LayoutHost>, key: &str) -> bool {
    h.elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .is_some_and(|e| e.inert)
}

/// ts: a design chat on a wide window splits into a 420 px chat column and the canvas
#[test]
fn wide_window_splits_into_420px_chat_and_canvas() {
    let h = mount_layout(LayoutHost::new("design-chat"));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Split);
    let resolved = h.state().layout.resolved_layout();
    assert_eq!(resolved.chat_width, 420.0);
    assert_eq!(resolved.canvas_width, 980.0);
    assert!(!h.state().layout.panel.tools_open);
    assert_eq!(h.all_by_role("region").iter().filter(|n| n.name() == Some("Design canvas")).count(), 1);
    assert!(h.by_label(DESIGN_CANVAS_EMPTY_COPY).is_some());
    assert_eq!(h.state().layout.panel.dock_right_inset, 980.0);
    assert!(h.by_role("radiogroup", "Design mode view").is_none());
    assert_eq!(h.state().layout.widen_calls, 0);
}

/// ts: the split holds down to 680 px of content, with the canvas at least 320 px
#[test]
fn split_holds_down_to_680px_with_canvas_at_least_320px() {
    let mut host = LayoutHost::new("design-chat");
    host.layout.container_width = 700.0;
    host.layout.storage.insert(DESIGN_CHAT_WIDTH_STORAGE_KEY.to_owned(), "560".to_owned());
    let h = mount_layout(host);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Split);
    let resolved = h.state().layout.resolved_layout();
    assert_eq!(resolved.chat_width, 380.0);
    assert_eq!(resolved.canvas_width, 320.0);
    assert!(h.by_role("separator", "Resize chat").is_some());
    assert_eq!(design_chat_max_width(700.0), 380.0);
}

/// ts: leaving design mode puts back the panel's tab, width and open state
#[test]
fn leaving_design_mode_restores_panel_tab_width_and_open_state() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.storage.insert(ENVIRONMENT_WIDTH_STORAGE_KEY.to_owned(), "700".to_owned());
    let mut h = mount_layout(host);
    h.update(|s, _| s.layout.show_tools("terminal"));
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "terminal"));
    assert!(!h.state().layout.storage.contains_key(SIDEBAR_COLLAPSED_STORAGE_KEY));

    h.update(|s, _| s.layout.set_design_mode("plain-chat", true, DesignEntrySource::External));
    assert!(!h.state().layout.panel.tools_open);
    assert!(h.by_key(LAYOUT_CANVAS_KEY).is_some());

    h.update(|s, _| s.layout.set_design_mode("plain-chat", false, DesignEntrySource::External));
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "terminal"));
    assert_eq!(h.state().layout.storage.get(ENVIRONMENT_WIDTH_STORAGE_KEY).map(String::as_str), Some("700"));
    assert!(h.by_key(LAYOUT_CANVAS_KEY).is_none());
}

/// ts: entering closes Quick View as well, and leaving opens it again
#[test]
fn entering_closes_quick_view_and_leaving_reopens_it() {
    let mut h = mount_layout(LayoutHost::new("plain-chat"));
    h.update(|s, _| s.layout.show_quick_view());
    assert!(h.state().layout.panel.quick_view_open);
    h.update(|s, _| s.layout.set_design_mode("plain-chat", true, DesignEntrySource::External));
    assert!(!h.state().layout.panel.quick_view_open);
    h.update(|s, _| s.layout.set_design_mode("plain-chat", false, DesignEntrySource::External));
    assert!(h.state().layout.panel.quick_view_open);
}

/// ts: a snapshot left from an earlier session is replaced when the panel is open at entry
#[test]
fn snapshot_from_earlier_session_replaced_when_panel_open_at_entry() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.storage.insert(ENVIRONMENT_WIDTH_STORAGE_KEY.to_owned(), "700".to_owned());
    host.layout.storage.insert(
        SAVED_WORKBENCH_STORAGE_KEY.to_owned(),
        r#"{"version":1,"tab":"files","toolsOpen":false,"quickViewOpen":false,"width":500}"#.to_owned(),
    );
    let mut h = mount_layout(host);
    h.update(|s, _| s.layout.show_tools("terminal"));
    h.update(|s, _| s.layout.set_design_mode("plain-chat", true, DesignEntrySource::External));
    assert!(!h.state().layout.panel.tools_open);
    h.update(|s, _| s.layout.set_design_mode("plain-chat", false, DesignEntrySource::External));
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "terminal"));
    assert_eq!(h.state().layout.storage.get(ENVIRONMENT_WIDTH_STORAGE_KEY).map(String::as_str), Some("700"));
}

/// ts: after a reload mid-design, leaving restores what the person had before entry
#[test]
fn after_reload_mid_design_leaving_restores_previous_workbench() {
    let mut host = LayoutHost::new("design-chat");
    host.layout.storage.insert(
        SAVED_WORKBENCH_STORAGE_KEY.to_owned(),
        r#"{"version":1,"tab":"terminal","toolsOpen":true,"quickViewOpen":false,"width":700}"#.to_owned(),
    );
    let mut h = mount_layout(host);
    assert!(!h.state().layout.panel.tools_open);
    h.update(|s, _| s.layout.set_design_mode("design-chat", false, DesignEntrySource::External));
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "terminal"));
    assert_eq!(h.state().layout.storage.get(ENVIRONMENT_WIDTH_STORAGE_KEY).map(String::as_str), Some("700"));
}

/// ts: a sidebar the person had collapsed stays collapsed after design mode
#[test]
fn sidebar_person_collapsed_stays_collapsed_after_design_mode() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.storage.insert(SIDEBAR_COLLAPSED_STORAGE_KEY.to_owned(), "1".to_owned());
    let mut h = mount_layout(host);
    h.update(|s, _| s.layout.set_design_mode("plain-chat", true, DesignEntrySource::External));
    h.update(|s, _| s.layout.set_design_mode("plain-chat", false, DesignEntrySource::External));
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));
}

/// ts: switching from a design chat to a normal chat never shows the canvas for the normal chat
#[test]
fn switching_from_design_chat_to_normal_chat_never_shows_canvas() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.storage.insert(ENVIRONMENT_WIDTH_STORAGE_KEY.to_owned(), "700".to_owned());
    let mut h = mount_layout(host);
    h.update(|s, _| s.layout.show_tools("terminal"));

    h.update(|s, _| s.layout.switch_chat("design-chat"));
    assert!(h.by_key(LAYOUT_CANVAS_KEY).is_some());
    assert!(!h.state().layout.panel.tools_open);

    h.update(|s, _| s.layout.switch_chat("plain-chat"));
    assert!(h.by_key(LAYOUT_CANVAS_KEY).is_none());
    assert!(
        !h.state().layout.observed_canvas_chats.contains(&"plain-chat".to_owned()),
        "normal chat never mounted a canvas"
    );
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "terminal"));

    h.update(|s, _| s.layout.switch_chat("design-chat"));
    assert!(h.by_key(LAYOUT_CANVAS_KEY).is_some());
    assert!(!h.state().layout.panel.tools_open);
}

/// ts: below 680 px the layout stacks: one pane at a time behind the Chat | Canvas switch
#[test]
fn below_680px_layout_stacks_behind_chat_canvas_switch() {
    let mut host = LayoutHost::new("design-chat");
    host.layout.container_width = 600.0;
    let mut h = mount_layout(host);

    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Stacked);
    assert!(h.by_role("separator", "Resize chat").is_none());
    assert!(h.by_role("radiogroup", "Design mode view").is_some());
    assert!(key_states(&h, "design-pane-switch-chat").contains(&"checked".to_owned()));
    assert!(is_key_inert(&h, LAYOUT_CANVAS_KEY), "hidden canvas is inert");
    assert!(!is_key_inert(&h, LAYOUT_CHAT_BODY_KEY));
    assert_eq!(h.state().layout.panel.dock_right_inset, 0.0);

    let canvas_radio = h.by_role("radio", "Canvas").expect("Canvas radio");
    h.click_node(&canvas_radio);
    assert!(!is_key_inert(&h, LAYOUT_CANVAS_KEY), "canvas shows");
    assert!(is_key_inert(&h, LAYOUT_CHAT_BODY_KEY), "chat body is inert");
    assert!(h.by_role("radiogroup", "Design mode view").is_some());
    assert_eq!(h.state().layout.panel.dock_right_inset, 600.0 - 128.0);

    // Each chat keeps its own choice for the session.
    h.update(|s, _| s.layout.switch_chat("second-design-chat"));
    assert!(key_states(&h, "design-pane-switch-chat").contains(&"checked".to_owned()));
    h.update(|s, _| s.layout.switch_chat("design-chat"));
    assert!(key_states(&h, "design-pane-switch-canvas").contains(&"checked".to_owned()));
}

/// ts: the wider-window banner shows only when main says widening can work
#[test]
fn wider_window_banner_shows_only_when_can_widen() {
    let mut host = LayoutHost::new("design-chat");
    host.layout.container_width = 600.0;
    host.layout.can_widen = false;
    let h = mount_layout(host);
    assert!(h.by_label("Design mode needs a wider window").is_none());

    let mut host2 = LayoutHost::new("design-chat");
    host2.layout.container_width = 600.0;
    host2.layout.can_widen = true;
    let mut h2 = mount_layout(host2);
    assert!(h2.by_label("Design mode needs a wider window").is_some());
    assert_eq!(h2.state().layout.widen_calls, 0);
    let dismiss = h2.by_role("button", "Dismiss").expect("Dismiss");
    h2.click_node(&dismiss);
    assert!(h2.by_label("Design mode needs a wider window").is_none());
}

/// ts: Widen window keeps or hides the banner by what main reports
#[test]
fn widen_window_updates_banner_by_main_report() {
    let mut host1 = LayoutHost::new("design-chat");
    host1.layout.container_width = 600.0;
    host1.layout.can_widen = true;
    host1.layout.widen_result = false;
    let mut h1 = mount_layout(host1);
    let btn1 = h1.by_role("button", "Widen window").expect("Widen window");
    h1.click_node(&btn1);
    assert!(h1.by_label("Design mode needs a wider window").is_none());
    assert_eq!(h1.state().layout.widen_calls, 1);

    let mut host2 = LayoutHost::new("design-chat");
    host2.layout.container_width = 600.0;
    host2.layout.can_widen = true;
    host2.layout.widen_result = true;
    let mut h2 = mount_layout(host2);
    let btn2 = h2.by_role("button", "Widen window").expect("Widen window");
    h2.click_node(&btn2);
    assert!(h2.by_label("Design mode needs a wider window").is_none());
    assert_eq!(h2.state().layout.widen_calls, 1);
}

/// ts: design mode that the person did not just turn on never collapses the sidebar or widens
#[test]
fn external_design_mode_never_collapses_sidebar_or_widens() {
    let mut host = LayoutHost::new("design-chat");
    host.layout.container_width = 600.0;
    let mut h = mount_layout(host);
    h.update(|s, _| s.layout.switch_chat("second-design-chat"));
    h.update(|s, _| s.layout.switch_chat("plain-chat"));
    h.update(|s, _| s.layout.set_design_mode("plain-chat", true, DesignEntrySource::External));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Stacked);
    assert!(!h.state().layout.storage.contains_key(SIDEBAR_COLLAPSED_STORAGE_KEY));
    assert_eq!(h.state().layout.widen_calls, 0);
}

/// ts: the person's own entry collapses the sidebar when that is enough for the split
#[test]
fn persons_own_entry_collapses_sidebar_when_enough_for_split() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.container_width = 600.0;
    host.layout.window_width = 860.0;
    let mut h = mount_layout(host);

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));
    assert_eq!(h.state().layout.widen_calls, 0);

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));
}

/// ts: the person's own entry leaves the sidebar open when only the closing panel makes the content look narrow
#[test]
fn persons_own_entry_leaves_sidebar_open_when_closing_panel_frees_room() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.container_width = 400.0;
    host.layout.window_width = 1024.0;
    let mut h = mount_layout(host);
    h.update(|s, _| s.layout.show_tools("terminal"));

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_ne!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert!(!h.state().layout.storage.contains_key(SIDEBAR_COLLAPSED_STORAGE_KEY));
    assert_eq!(h.state().layout.widen_calls, 0);
}

/// ts: the person's own entry widens the window when the sidebar is already collapsed
#[test]
fn persons_own_entry_widens_when_sidebar_already_collapsed() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.container_width = 600.0;
    host.layout.window_width = 600.0;
    host.layout.storage.insert(SIDEBAR_COLLAPSED_STORAGE_KEY.to_owned(), "1".to_owned());
    let mut h = mount_layout(host);

    assert!(press_design_shortcut(&mut h));
    assert_eq!(h.state().layout.widen_calls, 1);
}

/// ts: after a widen, the sidebar design mode collapsed reopens once it fits again
#[test]
fn after_widen_collapsed_sidebar_reopens_once_it_fits() {
    let mut host = LayoutHost::new("plain-chat");
    host.layout.container_width = 600.0;
    host.layout.window_width = 860.0;
    host.layout.can_widen = true;
    let mut h = mount_layout(host);

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));
    assert!(h.by_label("Design mode needs a wider window").is_some());

    let widen = h.by_role("button", "Widen window").expect("Widen window");
    h.click_node(&widen);
    assert!(h.by_label("Design mode needs a wider window").is_none());

    h.update(|s, _| {
        s.layout.notify_resize(1300.0);
        s.layout.advance_ms(200.0);
    });
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));
}

/// ts: dragging the divider saves the design chat width and leaves the panel width alone
#[test]
fn dragging_divider_saves_design_chat_width_and_leaves_panel_width() {
    let mut host = LayoutHost::new("design-chat");
    host.layout.storage.insert(ENVIRONMENT_WIDTH_STORAGE_KEY.to_owned(), "700".to_owned());
    let mut h = mount_layout(host);
    assert!(h.by_role("separator", "Resize chat").is_some());

    h.update(|s, _| {
        s.layout.divider_pointer_down(420.0);
        s.layout.divider_pointer_move(470.0);
    });
    assert_eq!(h.state().layout.resolved_layout().chat_width, 470.0);
    assert!(!h.state().layout.storage.contains_key(DESIGN_CHAT_WIDTH_STORAGE_KEY));

    h.update(|s, _| s.layout.divider_pointer_up(900.0));
    assert_eq!(h.state().layout.storage.get(DESIGN_CHAT_WIDTH_STORAGE_KEY).map(String::as_str), Some("560"));
    assert_eq!(h.state().layout.resolved_layout().chat_width, 560.0);
    assert_eq!(h.state().layout.storage.get(ENVIRONMENT_WIDTH_STORAGE_KEY).map(String::as_str), Some("700"));
}

/// ts: the divider resizes from the keyboard and saves each width
#[test]
fn divider_resizes_from_keyboard_and_saves_each_width() {
    let mut h = mount_layout(LayoutHost::new("design-chat"));
    h.focus(LAYOUT_DIVIDER_KEY);

    let check = |h: &mut Harness<LayoutHost>, chord: &str, expected: &str| {
        h.press(chord);
        assert_eq!(h.state().layout.resolved_layout().chat_width.round().to_string(), expected);
        assert_eq!(h.state().layout.storage.get(DESIGN_CHAT_WIDTH_STORAGE_KEY).map(String::as_str), Some(expected));
    };

    check(&mut h, "ArrowRight", "436");
    check(&mut h, "shift+ArrowRight", "476");
    check(&mut h, "ArrowLeft", "460");
    check(&mut h, "End", "560");
    check(&mut h, "ArrowRight", "560");
    check(&mut h, "Home", "360");
    check(&mut h, "shift+ArrowLeft", "360");
}

/// ts: ⌘⇧L turns design mode on and off for the open chat and saves each change
#[test]
fn cmd_shift_l_toggles_design_mode_and_saves_changes() {
    let mut h = mount_layout(LayoutHost::new("plain-chat"));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert!(press_design_shortcut(&mut h));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Split);
    assert!(press_design_shortcut(&mut h));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert_eq!(
        h.state().layout.saved_design_modes,
        vec![("plain-chat".to_owned(), true), ("plain-chat".to_owned(), false)]
    );
}

/// ts: ⌘⇧L is left alone while the flag is off or the chat is a Bot's
#[test]
fn cmd_shift_l_left_alone_when_flag_off_or_bot_chat() {
    for (chat_id, flag) in [("plain-chat", false), ("bot-chat", true)] {
        let mut host = LayoutHost::new(chat_id);
        host.layout.design_mode_capability = flag;
        let mut h = mount_layout(host);
        assert!(!press_design_shortcut(&mut h), "{chat_id}, flag={flag}");
        assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
        assert!(h.state().layout.saved_design_modes.is_empty());
    }
}

/// ts: Expand collapses the sidebar so the chat and canvas fill the window, and Minimize brings it back
#[test]
fn expand_collapses_sidebar_and_minimize_brings_it_back() {
    let mut h = mount_layout(LayoutHost::new("design-chat"));
    let expand = h.by_role("button", "Expand canvas").expect("Expand canvas");
    assert!(!key_states(&h, expand.key()).contains(&"checked".to_owned()));
    h.click_node(&expand);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Split);
    assert_eq!(h.state().layout.widen_calls, 0);

    let minimize = h.by_role("button", "Minimize canvas").expect("Minimize canvas");
    h.click_node(&minimize);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));
    assert!(h.by_role("button", "Expand canvas").is_some());
}

/// ts: design mode left expanded starts expanded on the person's next entry and gives the sidebar back on exit
#[test]
fn design_mode_left_expanded_starts_expanded_next_entry_and_restores_on_exit() {
    let mut h = mount_layout(LayoutHost::new("design-chat"));
    let expand = h.by_role("button", "Expand canvas").expect("Expand canvas");
    h.click_node(&expand);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));
    let minimize = h.by_role("button", "Minimize canvas").expect("Minimize canvas");
    h.click_node(&minimize);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));

    // Leave and re-enter: Minimize is remembered, so sidebar stays open.
    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Split);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));
}

/// ts: a sidebar the person hid by hand after undoing Expand stays hidden when design mode turns off
#[test]
fn sidebar_hid_by_hand_after_undoing_expand_stays_hidden_on_exit() {
    let mut h = mount_layout(LayoutHost::new("design-chat"));
    let expand = h.by_role("button", "Expand canvas").expect("Expand canvas");
    h.click_node(&expand);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));

    h.update(|s, _| s.layout.set_sidebar_collapsed_by_user(false));
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));
    h.update(|s, _| s.layout.set_sidebar_collapsed_by_user(true));
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert_eq!(h.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));
}

/// ts: a narrow window, where the sidebar slides over the canvas, offers no Expand
#[test]
fn narrow_window_with_overlaid_sidebar_offers_no_expand() {
    let mut host = LayoutHost::new("design-chat");
    host.layout.container_width = 600.0;
    host.layout.window_width = 600.0;
    let mut h = mount_layout(host);

    let canvas_radio = h.by_role("radio", "Canvas").expect("Canvas radio");
    h.click_node(&canvas_radio);
    assert!(h.by_role("region", "Design canvas").is_some());
    assert!(h.by_role("button", "Show side panel").is_some());
    assert!(h.by_role("button", "Expand canvas").is_none());
    assert!(h.by_role("button", "Minimize canvas").is_none());
    assert!(!press_expand_shortcut(&mut h));
}

/// ts: ⌘⇧\ expands and minimizes in design mode and is left alone outside it
#[test]
fn cmd_shift_backslash_expands_and_minimizes_in_design_mode_only() {
    let mut h_plain = mount_layout(LayoutHost::new("plain-chat"));
    assert!(!press_expand_shortcut(&mut h_plain));
    assert!(!h_plain.state().layout.storage.contains_key(SIDEBAR_COLLAPSED_STORAGE_KEY));

    let mut h_design = mount_layout(LayoutHost::new("design-chat"));
    assert!(h_design.by_role("button", "Expand canvas").is_some());
    assert!(press_expand_shortcut(&mut h_design));
    assert_eq!(h_design.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("1"));
    assert!(press_expand_shortcut(&mut h_design));
    assert_eq!(h_design.state().layout.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str), Some("0"));
}

/// ts: visiting a normal chat while in design mode keeps each chat's own Environment tab on exit
#[test]
fn visiting_normal_chat_while_in_design_mode_keeps_per_chat_environment_tab() {
    let mut h = mount_layout(LayoutHost::new("plain-chat"));
    h.update(|s, _| s.layout.show_tools("files"));
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "files"));

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Split);
    assert!(!h.state().layout.panel.tools_open);

    h.update(|s, _| s.layout.switch_chat("second-plain-chat"));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "new-tab"));

    h.update(|s, _| s.layout.switch_chat("plain-chat"));
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Split);
    assert!(!h.state().layout.panel.tools_open);

    let toggle = h.by_role("button", "Design mode").expect("Design mode");
    h.click_node(&toggle);
    assert_eq!(h.state().layout.layout_mode(), DesignLayoutMode::Off);
    assert_eq!((h.state().layout.panel.tools_open, h.state().layout.panel.tab.as_str()), (true, "files"));
}
