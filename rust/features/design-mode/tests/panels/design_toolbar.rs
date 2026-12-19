//! port-of: renderer/design/design-toolbar.test.tsx

use aiden_design_canvas::app_server_b::app_tool::{
    DesignComponentCardEntry, DesignComponentDiscovery, DesignComponentFileEntry,
};
use aiden_design_core::design_app::{DesignAppCandidate, DesignAppsSnapshot, DesignAppsTarget, FrameworkId};
use aiden_design_core::schema::empty_design_canvas;
use aiden_feature_design_mode::panels::component_card_picker::{
    ComponentCardApp, ComponentCardsLoadAnswer, ComponentCardsPlaceAnswer, PICKER_DIALOG_KEY,
};
use aiden_feature_design_mode::panels::toolbar::{
    DesignToolbarHooks, DesignToolbarState, TOOLBAR_ADD_KEY, TOOLBAR_ADD_MENU_KEY, TOOLBAR_COMPONENT_CARDS_ITEM_KEY,
    design_toolbar_view,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

use super::{key_states, motion, pal, subtree_texts, typo};

fn snapshot_with_candidate(framework: FrameworkId, label: &str) -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::Single,
        apps: vec![],
        candidates: vec![DesignAppCandidate {
            app_root: ".".to_owned(),
            framework: Some(framework),
            framework_label: label.to_owned(),
            script: Some("dev".to_owned()),
            name: None,
            mock: None,
        }],
        chosen: vec![],
    }
}

fn default_load_answer() -> ComponentCardsLoadAnswer {
    ComponentCardsLoadAnswer::Loaded {
        apps: vec![ComponentCardApp { app_root: ".".to_owned(), label: "Vite · workspace root".to_owned() }],
        discovery: DesignComponentDiscovery::Ok {
            app_root: ".".to_owned(),
            framework: Some(FrameworkId::Vite),
            setup_file: None,
            setup_error: None,
            files: vec![DesignComponentFileEntry {
                file: "src/Button.canvas.tsx".to_owned(),
                title: "Button".to_owned(),
                cards: vec![DesignComponentCardEntry {
                    export_name: "Primary".to_owned(),
                    title: None,
                    width: None,
                    height: None,
                }],
                problem: None,
            }],
            truncated: false,
        },
    }
}

struct ToolbarHost {
    toolbar: DesignToolbarState,
}

impl ToolbarHost {
    fn new(design_live: bool, snapshot: DesignAppsSnapshot) -> Self {
        let mut toolbar = DesignToolbarState::new(empty_design_canvas(), "chat-toolbar-test", design_live);
        toolbar.snapshot = Some(snapshot);
        Self { toolbar }
    }
}

fn view(host: &ToolbarHost, _cx: &mut Cx<ToolbarHost>) -> El {
    let p = pal();
    let t = typo();
    let m = motion();
    col().w_full().h_full().fill(p.background).child(design_toolbar_view(
        host,
        DesignToolbarHooks {
            state: |h: &ToolbarHost| &h.toolbar,
            state_mut: |h: &mut ToolbarHost| &mut h.toolbar,
            on_add: |_, _| {},
            on_open_component_picker: |h: &mut ToolbarHost, _tx: &mut Tx| {
                let seq = h.toolbar.picker.open_and_begin_load(Some(TOOLBAR_ADD_KEY));
                h.toolbar.picker.finish_load(seq, default_load_answer());
            },
            on_place_component_card: |h: &mut ToolbarHost, _req, _tx: &mut Tx| {
                let _ = h.toolbar.picker.apply_place_answer(ComponentCardsPlaceAnswer::Placed {
                    placed: vec!["c1".to_owned()],
                    already: vec![],
                    page_id: "page-1".to_owned(),
                    truncated: false,
                });
            },
            on_switch_component_app: |_, _, _| {},
            on_ask_aiden_components: |_, _, _| {},
            on_inspect: None,
            on_tool: None,
            on_route_picker: None,
        },
        (800.0, 600.0),
        &m,
        &p,
        &t,
    ))
}

fn open_add_menu(h: &mut Harness<ToolbarHost>) {
    let Some(add) = h.by_role("button", "Add") else {
        panic!("Add button missing");
    };
    h.click_node(&add);
    assert!(h.by_role("menu", "Add").is_some());
}

/// ts: 6a (S398): Add ▸ Component cards… is hidden when designLive is false
#[test]
fn add_component_cards_is_hidden_when_design_live_is_false() {
    let mut h = Harness::mount(
        ToolbarHost::new(false, snapshot_with_candidate(FrameworkId::Vite, "Vite")),
        view,
        (800.0, 600.0),
        false,
    );
    open_add_menu(&mut h);
    let menu_text = subtree_texts(&h, TOOLBAR_ADD_MENU_KEY).join(" ");
    assert!(!menu_text.contains("Component cards…"));
}

/// ts: 6a/6b (n6): when workspace has no Vite or Next.js React app, Component cards… is focusable aria-disabled with reason sublabel
#[test]
fn no_vite_or_next_app_renders_focusable_disabled_component_cards_with_reason() {
    let mut h = Harness::mount(
        ToolbarHost::new(true, snapshot_with_candidate(FrameworkId::Gatsby, "Gatsby")),
        view,
        (800.0, 600.0),
        false,
    );
    open_add_menu(&mut h);
    let item = h.by_key(TOOLBAR_COMPONENT_CARDS_ITEM_KEY).expect("Component cards menuitem");
    assert_eq!(item.info.role, "menuitem");
    assert!(key_states(&h, TOOLBAR_COMPONENT_CARDS_ITEM_KEY).contains(&"disabled".to_owned()));
    let text = subtree_texts(&h, TOOLBAR_COMPONENT_CARDS_ITEM_KEY).join(" ");
    assert!(text.contains("No Vite or Next.js React app in this workspace"));

    // Keyboard-focusable despite disabled state, and clicking does NOT open picker.
    h.focus(TOOLBAR_COMPONENT_CARDS_ITEM_KEY);
    h.click_node(&item);
    assert!(h.by_role("dialog", "Add component cards").is_none());
}

/// ts: 6b: when workspace has a Next.js app, selecting Add ▸ Component cards… opens ComponentCardPicker
#[test]
fn next_js_app_opens_component_card_picker() {
    let mut h = Harness::mount(
        ToolbarHost::new(true, snapshot_with_candidate(FrameworkId::Next, "Next.js")),
        view,
        (800.0, 600.0),
        false,
    );
    open_add_menu(&mut h);
    assert!(!key_states(&h, TOOLBAR_COMPONENT_CARDS_ITEM_KEY).contains(&"disabled".to_owned()));
    let item = h.by_key(TOOLBAR_COMPONENT_CARDS_ITEM_KEY).expect("Component cards menuitem");
    h.click_node(&item);
    assert!(h.by_role("dialog", "Add component cards").is_some());
    assert!(h.by_key(PICKER_DIALOG_KEY).is_some());
}

/// ts: 6a (S398): when workspace has a Vite app, selecting Add ▸ Component cards… opens ComponentCardPicker
#[test]
fn vite_app_opens_component_card_picker() {
    let mut h = Harness::mount(
        ToolbarHost::new(true, snapshot_with_candidate(FrameworkId::Vite, "Vite")),
        view,
        (800.0, 600.0),
        false,
    );
    open_add_menu(&mut h);
    assert!(!key_states(&h, TOOLBAR_COMPONENT_CARDS_ITEM_KEY).contains(&"disabled".to_owned()));
    let item = h.by_key(TOOLBAR_COMPONENT_CARDS_ITEM_KEY).expect("Component cards menuitem");
    h.click_node(&item);
    assert!(h.by_role("dialog", "Add component cards").is_some());
}

/// ts: UI m1-R2: cancelling ComponentCardPicker returns focus to Add (+) even when an unrelated launch consent card is pending
#[test]
fn cancelling_component_card_picker_returns_focus_to_add_button() {
    let mut host = ToolbarHost::new(true, snapshot_with_candidate(FrameworkId::Vite, "Vite"));
    host.toolbar.show_unrelated_launch_consent = true;
    let mut h = Harness::mount(host, view, (800.0, 600.0), false);

    assert!(h.by_role("button", "Launch Not now").is_some());
    open_add_menu(&mut h);
    let item = h.by_key(TOOLBAR_COMPONENT_CARDS_ITEM_KEY).expect("Component cards menuitem");
    h.click_node(&item);
    assert!(h.by_role("dialog", "Add component cards").is_some());

    let cancel = h.by_role("button", "Cancel").expect("Cancel button");
    h.click_node(&cancel);
    assert!(h.by_role("dialog", "Add component cards").is_none());
    assert_eq!(
        h.focused().as_deref(),
        Some(TOOLBAR_ADD_KEY),
        "Cancel must return focus to Add trigger, not Launch Not now"
    );
}
