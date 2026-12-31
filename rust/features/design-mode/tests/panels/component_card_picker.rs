//! port-of: renderer/design/component-card-picker.test.tsx

use std::rc::Rc;

use aiden_design_canvas::app_server_b::app_tool::{
    DesignComponentCardEntry, DesignComponentDiscovery, DesignComponentFileEntry,
};
use aiden_design_core::design_app::FrameworkId;
use aiden_feature_design_mode::panels::component_card_picker::{
    ComponentCardApp, ComponentCardPickerHooks, ComponentCardPickerState, ComponentCardPlaceRequest,
    ComponentCardPlacerRequest, ComponentCardsLoadAnswer, ComponentCardsPlaceAnswer, ComponentCardsPlaceError,
    PICKER_APP_SELECT_KEY, PICKER_ASK_AIDEN_KEY, PICKER_CONFIRM_KEY, PICKER_DIALOG_KEY, PICKER_FILTER_KEY,
    PICKER_LISTBOX_KEY, PlacerViewSize, component_card_picker_view, component_card_placer, picker_app_option_key,
    picker_option_key, picker_unreadable_key,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

use super::{is_inside_subtree, key_states, motion, pal, subtree_by_role, subtree_texts, typo};

fn ok_discovery(
    app_root: &str,
    files: Vec<DesignComponentFileEntry>,
    setup_file: Option<&str>,
) -> DesignComponentDiscovery {
    DesignComponentDiscovery::Ok {
        app_root: app_root.to_owned(),
        framework: Some(FrameworkId::Vite),
        setup_file: setup_file.map(str::to_owned),
        setup_error: None,
        files,
        truncated: false,
    }
}

fn default_files() -> Vec<DesignComponentFileEntry> {
    vec![
        DesignComponentFileEntry {
            file: "src/components/Button.canvas.tsx".to_owned(),
            title: "Button".to_owned(),
            cards: vec![
                DesignComponentCardEntry {
                    export_name: "Primary".to_owned(),
                    title: Some("Primary CTA".to_owned()),
                    width: None,
                    height: None,
                },
                DesignComponentCardEntry { export_name: "Disabled".to_owned(), title: None, width: None, height: None },
            ],
            problem: None,
        },
        DesignComponentFileEntry {
            file: "src/components/Broken.canvas.tsx".to_owned(),
            title: "Broken".to_owned(),
            cards: vec![],
            problem: Some("unreadable".to_owned()),
        },
    ]
}

struct PickerHost {
    picker: ComponentCardPickerState,
    placed: Vec<ComponentCardPlaceRequest>,
    closed: u32,
    asked: Vec<String>,
    switched_roots: Vec<(u64, String)>,
    place_answer: ComponentCardsPlaceAnswer,
}

impl PickerHost {
    fn new() -> Self {
        Self {
            picker: ComponentCardPickerState::default(),
            placed: Vec::new(),
            closed: 0,
            asked: Vec::new(),
            switched_roots: Vec::new(),
            place_answer: ComponentCardsPlaceAnswer::Placed {
                placed: vec!["f1".to_owned()],
                already: vec![],
                page_id: "page-1".to_owned(),
                truncated: false,
            },
        }
    }
}

fn view(host: &PickerHost, _cx: &mut Cx<PickerHost>) -> El {
    let p = pal();
    let t = typo();
    let m = motion();
    col().w_full().h_full().fill(p.background).child(component_card_picker_view(
        host,
        ComponentCardPickerHooks {
            state: Rc::new(|h: &PickerHost| &h.picker),
            state_mut: Rc::new(|h: &mut PickerHost| &mut h.picker),
            on_close: Rc::new(|h: &mut PickerHost, _tx: &mut Tx| {
                h.picker.close();
                h.closed += 1;
            }),
            on_place: Rc::new(|h: &mut PickerHost, req: ComponentCardPlaceRequest, _tx: &mut Tx| {
                h.placed.push(req);
                let ans = h.place_answer.clone();
                if h.picker.apply_place_answer(ans) {
                    h.closed += 1;
                }
            }),
            on_switch_app: Rc::new(|h: &mut PickerHost, root: String, _tx: &mut Tx| {
                let seq = h.picker.switch_app(root.clone());
                h.switched_roots.push((seq, root));
            }),
            on_ask_aiden: Rc::new(|h: &mut PickerHost, root: String, _tx: &mut Tx| {
                h.asked.push(root);
            }),
        },
        (800.0, 600.0),
        &m,
        &p,
        &t,
    ))
}

/// ts: ComponentCardPicker lists file-all & single exports, ranks with MatchText, shows unreadable row and setupFile
#[test]
fn lists_file_all_and_single_exports_ranks_with_match_text_shows_unreadable_and_setup_file() {
    let mut host = PickerHost::new();
    let seq = host.picker.open_and_begin_load(None);
    host.picker.finish_load(
        seq,
        ComponentCardsLoadAnswer::Loaded {
            apps: vec![ComponentCardApp { app_root: ".".to_owned(), label: "Vite · workspace root".to_owned() }],
            discovery: ok_discovery(".", default_files(), Some(".aiden/canvas/setup.tsx")),
        },
    );

    let mut h = Harness::mount(host, view, (800.0, 600.0), false);
    assert!(h.by_role("listbox", "Component cards").is_some());
    let options = subtree_by_role(&h, PICKER_LISTBOX_KEY, "option");
    assert_eq!(options.len(), 3, "Add all 2 cards + Primary CTA + Disabled");

    let opt0_text = subtree_texts(&h, &picker_option_key(0)).join(" ");
    assert!(opt0_text.contains("Add all 2 cards · Button"), "got {opt0_text}");
    assert!(opt0_text.contains("src/components/Button.canvas.tsx"), "got {opt0_text}");

    let opt1_text = subtree_texts(&h, &picker_option_key(1)).join(" ");
    assert!(opt1_text.contains("Primary CTA"), "got {opt1_text}");

    let opt2_text = subtree_texts(&h, &picker_option_key(2)).join(" ");
    assert!(opt2_text.contains("Disabled"), "got {opt2_text}");
    assert!(!opt2_text.contains("src/components/Button.canvas.tsx"), "UI n7: unfiltered export omits file path");

    // Unreadable file rendered outside listbox as a warning row
    let unreadable_key = picker_unreadable_key("src/components/Broken.canvas.tsx");
    assert!(h.by_key(&unreadable_key).is_some());
    assert!(!is_inside_subtree(&h, PICKER_LISTBOX_KEY, &unreadable_key));
    let unreadable_text = subtree_texts(&h, &unreadable_key).join(" ");
    assert!(unreadable_text.contains("Broken.canvas.tsx"));

    // Setup wrapper indicator
    let dialog_text = subtree_texts(&h, PICKER_DIALOG_KEY).join(" ");
    assert!(dialog_text.contains(".aiden/canvas/setup.tsx"));

    // Filter highlights match with role="mark" and ranks Disabled first
    assert!(h.by_role("combobox", "Filter component cards").is_some());
    h.update(|s, _| {
        s.picker.filter.text = "Disab".to_owned();
        s.picker.active = 0;
    });
    let marks = subtree_by_role(&h, PICKER_LISTBOX_KEY, "mark");
    assert!(marks.iter().any(|m| m.info.text.as_deref() == Some("Disab")), "MatchText highlights matched range");

    // Clear filter, arrow down to Primary CTA, Enter places single export
    h.update(|s, _| {
        s.picker.filter.text.clear();
        s.picker.active = 0;
    });
    h.focus(PICKER_FILTER_KEY);
    h.press("ArrowDown");
    h.press("Enter");
    assert_eq!(
        h.state().placed,
        vec![ComponentCardPlaceRequest {
            app_root: ".".to_owned(),
            component_file: "src/components/Button.canvas.tsx".to_owned(),
            export_name: Some("Primary".to_owned()),
        }]
    );
    assert_eq!(h.state().closed, 1);
}

/// ts: ComponentCardPicker places all cards in a file when Add all N cards row is confirmed
#[test]
fn places_all_cards_in_file_when_add_all_row_is_confirmed() {
    let mut host = PickerHost::new();
    let seq = host.picker.open_and_begin_load(None);
    host.picker.finish_load(
        seq,
        ComponentCardsLoadAnswer::Loaded {
            apps: vec![ComponentCardApp { app_root: ".".to_owned(), label: "Vite · workspace root".to_owned() }],
            discovery: ok_discovery(".", default_files(), Some(".aiden/canvas/setup.tsx")),
        },
    );
    host.place_answer = ComponentCardsPlaceAnswer::Placed {
        placed: vec!["f1".to_owned(), "f2".to_owned()],
        already: vec![],
        page_id: "page-1".to_owned(),
        truncated: false,
    };

    let mut h = Harness::mount(host, view, (800.0, 600.0), false);
    assert!(h.by_role("listbox", "Component cards").is_some());
    let add_btn = h.by_role("button", "Add 2 cards").expect("Add 2 cards button");
    h.click_node(&add_btn);
    assert_eq!(
        h.state().placed,
        vec![ComponentCardPlaceRequest {
            app_root: ".".to_owned(),
            component_file: "src/components/Button.canvas.tsx".to_owned(),
            export_name: None,
        }]
    );
}

/// A double click on a card adds it, as Add does with the lit one (`onDoubleClick`).
#[test]
fn a_double_click_on_a_card_adds_it() {
    let mut host = PickerHost::new();
    let seq = host.picker.open_and_begin_load(None);
    host.picker.finish_load(
        seq,
        ComponentCardsLoadAnswer::Loaded {
            apps: vec![ComponentCardApp { app_root: ".".to_owned(), label: "Vite · workspace root".to_owned() }],
            discovery: ok_discovery(".", default_files(), None),
        },
    );
    let mut h = Harness::mount(host, view, (800.0, 600.0), false);
    let [x, y, w, height] = h.by_key(&picker_option_key(2)).expect("the third row").info.rect;
    h.click_at(x + w / 2.0, y + height / 2.0);
    assert!(h.state().placed.is_empty(), "one click only lights it");
    h.click_at(x + w / 2.0, y + height / 2.0);
    assert_eq!(h.state().placed.first().and_then(|placed| placed.export_name.as_deref()), Some("Disabled"));
    assert_eq!(h.state().closed, 1);
}

/// ts: ComponentCardPicker renders untrusted meta.title and exportName strictly as plain text (m9)
#[test]
fn renders_untrusted_meta_title_and_export_name_strictly_as_plain_text() {
    let xss = "<img src=x onerror=\"window.__pwn=1\"><script>alert(1)</script>";
    let mut host = PickerHost::new();
    let seq = host.picker.open_and_begin_load(None);
    host.picker.finish_load(
        seq,
        ComponentCardsLoadAnswer::Loaded {
            apps: vec![ComponentCardApp { app_root: ".".to_owned(), label: "Vite · workspace root".to_owned() }],
            discovery: ok_discovery(
                ".",
                vec![DesignComponentFileEntry {
                    file: "src/components/Evil.canvas.tsx".to_owned(),
                    title: xss.to_owned(),
                    cards: vec![DesignComponentCardEntry {
                        export_name: "SafeName".to_owned(),
                        title: Some(xss.to_owned()),
                        width: None,
                        height: None,
                    }],
                    problem: None,
                }],
                None,
            ),
        },
    );

    let h = Harness::mount(host, view, (800.0, 600.0), false);
    assert!(h.by_role("listbox", "Component cards").is_some());
    // Untrusted HTML is never parsed into image elements; shown verbatim as plain text.
    assert!(subtree_by_role(&h, PICKER_LISTBOX_KEY, "img").is_empty());
    let list_text = subtree_texts(&h, PICKER_LISTBOX_KEY).join(" ");
    assert!(list_text.contains(xss), "verbatim plain text shown: {list_text}");
}

/// ts: ComponentCardPicker shows empty state with Ask Aiden to create cards (adds chip without sending) and handles not-supported / multi-app
#[test]
fn shows_empty_state_with_ask_aiden_and_handles_not_supported_and_multi_app() {
    let apps = vec![
        ComponentCardApp { app_root: "apps/web".to_owned(), label: "Vite · apps/web".to_owned() },
        ComponentCardApp { app_root: "apps/docs".to_owned(), label: "Next.js · apps/docs".to_owned() },
    ];
    let mut host = PickerHost::new();
    host.picker.can_ask_aiden = true;
    let seq = host.picker.open_and_begin_load(None);
    host.picker
        .finish_load(seq, ComponentCardsLoadAnswer::Loaded { apps, discovery: ok_discovery("apps/web", vec![], None) });

    let mut h = Harness::mount(host, view, (800.0, 600.0), false);
    let ask_btn = h.by_role("button", "Ask Aiden to create cards").expect("Ask Aiden button");
    assert_eq!(ask_btn.key(), PICKER_ASK_AIDEN_KEY);
    h.click_node(&ask_btn);
    assert_eq!(h.state().asked, vec!["apps/web".to_owned()]);
    assert_eq!(h.state().closed, 1);

    // Not-supported message renders and disables Add
    let mut host2 = PickerHost::new();
    let seq2 = host2.picker.open_and_begin_load(None);
    host2.picker.finish_load(
        seq2,
        ComponentCardsLoadAnswer::Loaded {
            apps: vec![ComponentCardApp { app_root: "apps/docs".to_owned(), label: "Next.js · apps/docs".to_owned() }],
            discovery: DesignComponentDiscovery::NotSupported {
                app_root: Some("apps/docs".to_owned()),
                message: "Component cards currently require Vite.".to_owned(),
            },
        },
    );
    let h2 = Harness::mount(host2, view, (800.0, 600.0), false);
    assert!(h2.by_label("Component cards currently require Vite.").is_some());
    assert!(h2.by_role("button", "Add").is_some());
    assert!(key_states(&h2, PICKER_CONFIRM_KEY).contains(&"disabled".to_owned()));
}

/// ts: UI m3: switching apps in multi-app picker keeps Select mounted (focus stays inside dialog) and resets filter
#[test]
fn switching_apps_keeps_select_mounted_and_resets_filter() {
    let apps = vec![
        ComponentCardApp { app_root: "apps/web".to_owned(), label: "Vite · apps/web".to_owned() },
        ComponentCardApp { app_root: "apps/admin".to_owned(), label: "Vite · apps/admin".to_owned() },
    ];
    let mut host = PickerHost::new();
    let seq = host.picker.open_and_begin_load(None);
    host.picker.finish_load(
        seq,
        ComponentCardsLoadAnswer::Loaded {
            apps: apps.clone(),
            discovery: ok_discovery("apps/web", default_files(), None),
        },
    );

    let mut h = Harness::mount(host, view, (800.0, 600.0), false);
    assert!(h.by_role("listbox", "Component cards").is_some());
    h.update(|s, _| s.picker.filter.text = "Primary".to_owned());
    assert_eq!(h.state().picker.filter.text, "Primary");

    h.focus(PICKER_APP_SELECT_KEY);
    assert!(h.click(PICKER_APP_SELECT_KEY));
    let admin_opt = h.by_key(&picker_app_option_key("apps/admin")).expect("admin option");
    h.click_node(&admin_opt);

    // While apps/admin discovery is still loading, Select stays mounted and focus stays inside dialog!
    assert!(h.state().picker.loading);
    assert!(h.by_role("combobox", "App").is_some(), "Select remains mounted during app-switch reload");
    let focused_key = h.focused().expect("focus stays inside dialog");
    assert!(is_inside_subtree(&h, PICKER_DIALOG_KEY, &focused_key));

    let second_seq = h.state().switched_roots.last().map(|(s, _)| *s).expect("switch load seq");
    h.update(move |s, _| {
        s.picker.finish_load(
            second_seq,
            ComponentCardsLoadAnswer::Loaded {
                apps: apps.clone(),
                discovery: ok_discovery(
                    "apps/admin",
                    vec![DesignComponentFileEntry {
                        file: "src/Badge.canvas.tsx".to_owned(),
                        title: "Badge".to_owned(),
                        cards: vec![DesignComponentCardEntry {
                            export_name: "AdminBadge".to_owned(),
                            title: None,
                            width: None,
                            height: None,
                        }],
                        problem: None,
                    }],
                    None,
                ),
            },
        );
    });

    let next_list = subtree_texts(&h, PICKER_LISTBOX_KEY).join(" ");
    assert!(next_list.contains("AdminBadge"));
    assert_eq!(h.state().picker.filter.text, "", "stale filter resets on app change");
}

/// ts: componentCardPlacer flushes pending edits first and always passes evenIfRemoved: true (M7)
#[test]
fn component_card_placer_flushes_first_and_passes_even_if_removed() {
    let order = std::cell::RefCell::new(Vec::new());
    let mut placed_requests = Vec::new();

    let ok = component_card_placer(
        ComponentCardPlaceRequest {
            app_root: ".".to_owned(),
            component_file: "src/Button.canvas.tsx".to_owned(),
            export_name: Some("Primary".to_owned()),
        },
        || {
            order.borrow_mut().push("flush");
            true
        },
        || "page-2".to_owned(),
        || Some(PlacerViewSize { w: 1200.0, h: 800.0 }),
        |req| {
            order.borrow_mut().push("place");
            placed_requests.push(req);
            ComponentCardsPlaceAnswer::Placed {
                placed: vec!["c1".to_owned()],
                already: vec![],
                page_id: "page-1".to_owned(),
                truncated: false,
            }
        },
    );

    assert_eq!(order.into_inner(), vec!["flush", "place"]);
    assert_eq!(
        placed_requests,
        vec![ComponentCardPlacerRequest {
            app_root: ".".to_owned(),
            component_file: "src/Button.canvas.tsx".to_owned(),
            export_name: Some("Primary".to_owned()),
            page_id: "page-2".to_owned(),
            view_size: Some(PlacerViewSize { w: 1200.0, h: 800.0 }),
            even_if_removed: true,
        }]
    );
    assert!(matches!(ok, ComponentCardsPlaceAnswer::Placed { .. }));

    let mut place_called = false;
    let unsaved = component_card_placer(
        ComponentCardPlaceRequest {
            app_root: ".".to_owned(),
            component_file: "src/Button.canvas.tsx".to_owned(),
            export_name: None,
        },
        || false,
        || "page-2".to_owned(),
        || None,
        |_| {
            place_called = true;
            ComponentCardsPlaceAnswer::Error(ComponentCardsPlaceError::Unavailable)
        },
    );
    assert!(!place_called, "should not call place when flush fails");
    assert_eq!(unsaved, ComponentCardsPlaceAnswer::Error(ComponentCardsPlaceError::Unsaved));
}
