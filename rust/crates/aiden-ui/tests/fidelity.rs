//! Rune-side fidelity checks for the v0.1 component catalog: behaviour the React components get
//! from Radix, cmdk and the stylesheet that no single TS test pins, measured on the rendered
//! Rune tree.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_theme::generated::{CODE_FONT_STACKS, UI_FONT_STACKS};
use aiden_ui::components::button::{Button, Size};
use aiden_ui::components::command::{CommandItem, CommandState};
use aiden_ui::components::controls::{self, Choice, ChoiceCard};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, MenuKey, MenuNav, MenuState};
use aiden_ui::layers::LayerStack;
use aiden_ui::typo::{code_family, ui_family, weight};
use aiden_ui::{Pal, Type};
use rune::{Family, Key};

fn kit() -> (Pal, Type) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0))
}

fn open_menu() -> (MenuState, LayerStack) {
    let mut layers = LayerStack::new();
    let mut menu = MenuState::new();
    menu.set_open(&mut layers, true, false);
    (menu, layers)
}

/// The React sink's menu rows: a label, Rename, a disabled Share, Pinned, a separator, two
/// radios, a submenu, a separator and Delete.
fn sink_entries() -> Vec<MenuEntry> {
    vec![
        MenuEntry::Label("Chat".into()),
        MenuItem::new("rename", "Rename").into(),
        MenuItem::new("share", "Share (unavailable)").disabled(true).into(),
        MenuEntry::Checkbox { item: MenuItem::new("pinned", "Pinned"), checked: true, sublabel: None },
        MenuEntry::Separator,
        MenuEntry::Radio { item: MenuItem::new("recent", "Recent first"), checked: true },
        MenuEntry::Radio { item: MenuItem::new("name", "By name"), checked: false },
        MenuEntry::Sub { item: MenuItem::new("move", "Move to"), open: false },
        MenuEntry::Separator,
        MenuItem::new("delete", "Delete").into(),
    ]
}

#[test]
fn menu_arrows_skip_labels_separators_and_disabled_rows_and_stop_at_the_ends() {
    let entries = sink_entries();
    let rows = MenuNav::of(&entries);
    let (mut menu, mut layers) = open_menu();
    let mut down = |menu: &mut MenuState| menu.key(&mut layers, &Key::Down, &rows, 0.0);
    down(&mut menu);
    assert_eq!(menu.highlighted, Some(1), "first enabled row (the label is skipped)");
    down(&mut menu);
    assert_eq!(menu.highlighted, Some(3), "the disabled Share row is skipped");
    for _ in 0..10 {
        down(&mut menu);
    }
    assert_eq!(menu.highlighted, Some(9), "Radix menus do not loop: Down stops on Delete");
    let (mut looping, mut layers) = open_menu();
    looping.loop_ = true;
    looping.highlighted = Some(9);
    looping.key(&mut layers, &Key::Down, &rows, 0.0);
    assert_eq!(looping.highlighted, Some(1), "with `loop` Down wraps to the first enabled row");
}

#[test]
fn menu_keeps_tab_and_moves_by_typeahead() {
    let entries = sink_entries();
    let rows = MenuNav::of(&entries);
    let (mut menu, mut layers) = open_menu();
    assert_eq!(menu.key(&mut layers, &Key::Tab, &rows, 0.0), MenuKey::Kept, "Tab is consumed");
    assert!(menu.open, "and the menu stays open");
    assert_eq!(menu.key(&mut layers, &Key::Text("b".into()), &rows, 0.0), MenuKey::Moved);
    assert_eq!(menu.highlighted, Some(6), "typeahead: “By name”");
    menu.key(&mut layers, &Key::Text("r".into()), &rows, 1000.0);
    assert_eq!(menu.highlighted, Some(1), "searches on from the highlight and wraps: Rename");
    menu.key(&mut layers, &Key::Text("r".into()), &rows, 1100.0);
    assert_eq!(menu.highlighted, Some(5), "the next row starting with r: Recent first");
    let mut letter = |text: &str, now: f64| menu.key(&mut layers, &Key::Text(text.into()), &rows, now);
    assert_eq!(letter("s", 3000.0), MenuKey::Ignored, "the only s row is disabled");
}

#[test]
fn menu_typeahead_joins_letters_typed_within_a_second() {
    let entries = sink_entries();
    let rows = MenuNav::of(&entries);
    let (mut menu, mut layers) = open_menu();
    for (letter, now) in [("r", 0.0), ("e", 200.0), ("c", 400.0)] {
        menu.key(&mut layers, &Key::Text(letter.into()), &rows, now);
    }
    assert_eq!(menu.highlighted, Some(5), "“rec” is Recent first, not Rename");
}

#[test]
fn menu_pointer_and_keys_share_one_highlight() {
    let entries = sink_entries();
    let rows = MenuNav::of(&entries);
    let (mut menu, mut layers) = open_menu();
    menu.hover(Some(7));
    menu.key(&mut layers, &Key::Up, &rows, 0.0);
    assert_eq!(menu.highlighted, Some(6), "keys move on from the hovered row");
    assert_eq!(menu.key(&mut layers, &Key::Enter, &rows, 0.0), MenuKey::Activate(6));
    assert!(!menu.open, "activating closes the menu");
}

fn command_items() -> Vec<CommandItem> {
    let item = |id: &str, label: &str, group: &str| CommandItem {
        group: Some(group.to_owned()),
        ..CommandItem::new(id, label)
    };
    vec![
        item("new-chat", "New chat", "Chats"),
        item("search-chats", "Search chats", "Chats"),
        item("appearance", "Appearance", "Settings"),
        CommandItem { disabled: true, ..item("unavailable", "Unavailable", "Settings") },
    ]
}

#[test]
fn command_groups_order_by_their_best_match_and_keys_skip_disabled_items() {
    let items = command_items();
    let mut state = CommandState::new();
    state.query.text = "a".into();
    let ids: Vec<&str> = state.visible(&items).iter().map(|i| i.id.as_str()).collect();
    // “Appearance” matches at 0, so Settings leads; inside Chats, “Search chats” (a at 3) ranks
    // above “New chat” (a at 6). Each group's heading shows once.
    assert_eq!(ids, ["appearance", "unavailable", "search-chats", "new-chat"]);

    state.query.text.clear();
    state.selected = 2;
    assert_eq!(state.key(&Key::Down, &items), None);
    assert_eq!(state.selected, 2, "Down from the last enabled item stops (no `loop`)");
    state.selected = 3;
    // A disabled item never shows as selected, so Enter runs the row that does: the first
    // enabled one.
    assert_eq!(state.key(&Key::Enter, &items).as_deref(), Some("new-chat"), "a disabled item never runs");
    state.loop_ = true;
    state.selected = 2;
    state.key(&Key::Down, &items);
    assert_eq!(state.selected, 0, "with `loop`, Down skips the disabled item and wraps");
}

/// rust: typing moves the selection to the top match, as cmdk does, so Enter after a search
/// runs the best-ranked item rather than whatever now sits at the old index.
#[test]
fn typing_moves_the_selection_to_the_top_match() {
    let items = command_items();
    let mut state = CommandState::new();
    state.key(&Key::Down, &items);
    state.key(&Key::Down, &items);
    assert_eq!(state.selected, 2);
    state.query.text = "chat".into();
    state.query_changed();
    assert_eq!(state.key(&Key::Enter, &items).as_deref(), Some("new-chat"));
    assert_eq!(state.selected_row_key("palette", &items).as_deref(), Some("palette-new-chat"));
}

/// rust: the command input resets the selection when its text changes.
#[test]
fn the_command_input_resets_the_selection_when_its_text_changes() {
    #[derive(Default)]
    struct S {
        command: CommandState,
    }
    let mut h = Harness::mount(
        S::default(),
        |s: &S, _| {
            let (p, t) = kit();
            aiden_ui::components::command::command_input(
                "search",
                "Search",
                &s.command,
                |s: &mut S| &mut s.command,
                &p,
                &t,
            )
        },
        (300.0, 60.0),
        false,
    );
    h.update(|s, _| s.command.selected = 3);
    h.click("search");
    h.type_text("a");
    assert_eq!(h.state().command.query.text, "a");
    assert_eq!(h.state().command.selected, 0);
}

#[test]
fn segmented_and_radio_cards_are_one_tab_stop_landing_on_the_checked_option() {
    let mut h = Harness::mount(
        (),
        |_: &(), _| {
            let (p, t) = kit();
            let card = |v: &str| ChoiceCard {
                value: v.to_owned(),
                title: v.to_owned(),
                description: String::new(),
                badge: None,
            };
            rune::col().gap(8.0).children([
                Button::<()>::new("before", "Before").build(&p, &t),
                controls::segmented(
                    "seg",
                    "Mode",
                    &[Choice::new("a", "A"), Choice::new("b", "B"), Choice::new("c", "C")],
                    "b",
                    |_: &mut (), _: &str| {},
                    &p,
                    &t,
                ),
                controls::radio_cards("cards", "Plan", &[card("x"), card("y")], "y", |_: &mut (), _: &str| {}, &p, &t),
                Button::<()>::new("after", "After").build(&p, &t),
            ])
        },
        (400.0, 400.0),
        false,
    );
    h.focus("before");
    let mut stops = Vec::new();
    for _ in 0..3 {
        h.press("Tab");
        stops.push(h.focused().unwrap_or_default());
    }
    let stops: Vec<&str> = stops.iter().map(|k| k.rsplit('/').next().unwrap_or(k)).collect();
    assert_eq!(stops, ["seg-b", "cards-y", "after"], "Radix's roving tabindex: one stop per group");
}

#[test]
fn button_labels_use_the_button_weight() {
    let h = Harness::mount(
        (),
        |_: &(), _| {
            let (p, t) = kit();
            rune::col().children([
                Button::<()>::new("default", "Save").build(&p, &t),
                Button::<()>::new("small", "Undo").size(Size::Small).build(&p, &t),
            ])
        },
        (300.0, 200.0),
        false,
    );
    for label in ["Save", "Undo"] {
        let text = h.elements().into_iter().find(|e| e.text.as_deref() == Some(label)).expect(label);
        let style = text.text_style.expect("text style");
        assert_eq!(style.weight, weight::REGULAR, "`.button` sets font-weight 400 ({label})");
    }
}

#[test]
fn the_font_family_settings_reach_the_rendered_text() {
    assert_eq!(ui_family(UI_FONT_STACKS[0]), Family::Sans, "system stack is the sans slot");
    assert_eq!(ui_family(UI_FONT_STACKS[1]), Family::Named("SF Pro Rounded"));
    assert_eq!(
        code_family(CODE_FONT_STACKS[0]),
        Family::Named("Menlo, Monaco, Consolas"),
        "Chromium has no `ui-monospace` and does not find SF Mono, so the stack draws in Menlo"
    );
    let h = Harness::mount(
        (),
        |_: &(), _| {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0).with_families(ui_family(UI_FONT_STACKS[2]), code_family(CODE_FONT_STACKS[1]));
            rune::col().children([rune::text("Body").font(t.regular).color(p.text), rune::text("let x").font(t.code)])
        },
        (300.0, 200.0),
        false,
    );
    let family = |label: &str| {
        let e = h.elements().into_iter().find(|e| e.text.as_deref() == Some(label)).expect(label);
        e.text_style.and_then(|s| s.family).unwrap_or_default()
    };
    assert!(family("Body").contains("Avenir Next"), "UI text in the humanist stack, got {}", family("Body"));
    assert!(family("let x").contains("Menlo"), "code text in the Menlo stack, got {}", family("let x"));
}

#[test]
fn reduce_motion_buttons_do_not_move_when_pressed() {
    for reduced in [false, true] {
        let mut h = Harness::mount(
            reduced,
            |reduced: &bool, _| {
                let (p, t) = kit();
                rune::col().padding(20.0).child(
                    Button::<bool>::new("b", "Save").reduced(*reduced).on_press(|_: &mut bool, _| {}).build(&p, &t),
                )
            },
            (300.0, 200.0),
            false,
        );
        let rest = h.by_key("b").expect("button").info.rect;
        let (x, y) = h.by_key("b").expect("button").center();
        h.rt.pointer_move(x, y);
        h.rt.pointer_down(x, y);
        for _ in 0..60 {
            h.rt.frame(1.0 / 120.0);
        }
        let held = h.by_key("b").expect("button").info.rect;
        h.rt.pointer_up(x, y);
        let moved = (held[1] - rest[1]).abs();
        if reduced {
            assert!(moved < 1e-3, "reduced: no :active translate, moved {moved}");
        } else {
            assert!((moved - 1.0).abs() < 1e-2, "--motion-press-distance: 1 px down, moved {moved}");
        }
    }
}

#[test]
fn slider_range_and_thumb_sit_at_the_value() {
    let h = Harness::mount(
        (),
        |_: &(), _| {
            let (p, t) = kit();
            // The mounted root fills the viewport; the slider fills a 300 pt column inside it.
            rune::col().items_start().child(rune::col().w(300.0).child(controls::slider(
                "s",
                "Rows",
                25.0,
                (0.0, 100.0, 1.0),
                None,
                false,
                |_: &mut (), _| {},
                &p,
                &t,
            )))
        },
        (400.0, 200.0),
        false,
    );
    let track = h.by_key("s-track").expect("track").info.rect;
    let range = h.by_key("s-range").expect("range").info.rect;
    let thumb = h.by_key("s").expect("thumb").info.rect;
    assert!((track[2] - 300.0).abs() < 0.5, "the root is full width");
    assert!((range[2] - 75.0).abs() < 0.5, "range covers 25 %: {}", range[2]);
    let free = track[2] - thumb[2];
    assert!(((thumb[0] - track[0]) - free * 0.25).abs() < 0.5, "thumb at 25 % of the free width");
    let value = h.elements().into_iter().find(|e| e.text.as_deref() == Some("25"));
    assert!(value.is_some(), "the value label defaults to the value");
}

#[derive(Default)]
struct Alert {
    open: bool,
    dismissed: u32,
    busy: bool,
}

fn alert_view(s: &Alert, _: &mut rune::Cx<Alert>) -> rune::El {
    use aiden_ui::components::overlay::{self, AlertFrame, DialogLayer, DialogState};
    let (p, t) = kit();
    let mut root = rune::col().size(800.0, 600.0).child(rune::text("Behind"));
    if s.open {
        let mut state = DialogState::new();
        state.busy = s.busy;
        root = root.child(overlay::alert_dialog(
            AlertFrame {
                key: "alert",
                title: "Delete this chat?",
                description: Some("This can't be undone."),
                layer: DialogLayer::Modal,
                viewport: (800.0, 600.0),
            },
            &state,
            None,
            Button::<Alert>::new("alert-cancel", "Cancel").build(&p, &t),
            |s: &mut Alert, _: &mut rune::Tx| {
                s.dismissed += 1;
                s.open = false;
            },
            &aiden_ui::Motion::new(true),
            &p,
            &t,
        ));
    }
    root
}

/// rust: AlertDialog is an `alertdialog` 420 pt wide that an outside click never closes; Escape
/// closes it unless busy (Radix AlertDialog).
#[test]
fn alert_dialog_ignores_outside_clicks_and_escape_closes_unless_busy() {
    let mut h = Harness::mount(Alert { open: true, ..Alert::default() }, alert_view, (800.0, 600.0), false);
    let dialog = h.by_role("alertdialog", "Delete this chat?").expect("a named alertdialog");
    assert_eq!(dialog.info.rect[2], 420.0);
    assert!(h.all_by_role("dialog").is_empty(), "no nested dialog");
    h.click_at(10.0, 590.0);
    assert!(h.state().open, "an outside click never dismisses an alert");
    h.update(|s, _| s.busy = true);
    h.press("Escape");
    assert!(h.state().open, "Escape is refused while busy");
    h.update(|s, _| s.busy = false);
    h.press("Escape");
    assert!(!h.state().open);
    assert_eq!(h.state().dismissed, 1);
}

/// rust: a disabled Checkbox dims its box only, keeps its label at full ink, and is no Tab stop.
#[test]
fn a_disabled_checkbox_dims_only_its_box() {
    let h = Harness::mount(
        false,
        |on: &bool, _| {
            let (p, t) = kit();
            rune::col().child(controls::checkbox("c", "Disabled", *on, true, |s: &mut bool| *s = !*s, &p, &t))
        },
        (300.0, 60.0),
        false,
    );
    let row = h.by_key("c").expect("checkbox");
    assert!(!row.info.focusable);
    assert_eq!(row.info.opacity, 1.0);
    assert!((h.by_key("c-box").expect("box").info.opacity - 0.45).abs() < 1e-3);
}

#[derive(Clone)]
struct Split {
    view: aiden_ui::components::shell::SplitView,
    layers: LayerStack,
}

fn split_view(s: &Split, _: &mut rune::Cx<Split>) -> rune::El {
    let (p, _) = kit();
    s.view.view(
        "split",
        rune::col().child(rune::text("Sidebar")),
        rune::col().child(rune::text("Page")),
        std::rc::Rc::new(|s: &mut Split, event, _: &mut rune::Tx| {
            s.view.step(&mut s.layers, event);
        }),
        &aiden_ui::Motion::new(true),
        &p,
    )
}

/// rust: the split view draws a focusable `Resize sidebar` separator whose keys resize the
/// sidebar within the call site's limits, and Return collapses it.
#[test]
fn the_split_view_divider_resizes_with_keys_within_its_limits() {
    use aiden_ui::components::shell::{SidebarLimits, SplitView};
    let state =
        Split { view: SplitView::with_limits(SidebarLimits::APP, false, f32::NAN, 1200.0), layers: LayerStack::new() };
    let mut h = Harness::mount(state, split_view, (1200.0, 600.0), false);
    assert_eq!(h.state().view.width(), 272.0);
    assert_eq!(h.by_key("split-sidebar").expect("sidebar").info.rect[2], 272.0);
    assert!(h.by_role("separator", "Resize sidebar").is_some());
    h.focus("split-divider");
    h.press("Right");
    assert_eq!(h.state().view.width(), 288.0);
    h.press("shift+Left");
    assert_eq!(h.state().view.width(), 248.0);
    h.press("Home");
    assert_eq!(h.state().view.width(), 236.0);
    h.press("Enter");
    assert!(h.state().view.state().collapsed);
}

/// rust: a compact window floats the open sidebar over a `Close sidebar` scrim that closes it.
#[test]
fn a_compact_split_floats_the_sidebar_over_a_closing_scrim() {
    use aiden_ui::components::shell::{SidebarLimits, SplitView};
    let mut state =
        Split { view: SplitView::with_limits(SidebarLimits::APP, true, f32::NAN, 600.0), layers: LayerStack::new() };
    state.view.set_compact_open(&mut state.layers, true);
    let mut h = Harness::mount(state, split_view, (600.0, 500.0), false);
    assert_eq!(h.by_key("split-sidebar").expect("sidebar").info.rect[2], 272.0);
    assert!(h.by_role("separator", "Resize sidebar").is_none_or(|n| !n.info.focusable));
    h.click_at(590.0, 250.0);
    assert!(!h.state().view.compact_open(), "the scrim closes the compact sidebar");
}

/// rust: a closed SettingsDisclosure keeps its body mounted but out of the tree and inert.
#[test]
fn a_closed_settings_disclosure_keeps_its_body_mounted_but_hidden() {
    use aiden_ui::components::settings::{self, Chrome};
    let mut h = Harness::mount(
        false,
        |open: &bool, _| {
            let (p, t) = kit();
            settings::settings_disclosure(
                "fold",
                "Folded group",
                Some("Two rows inside"),
                None,
                *open,
                rune::text("Inside the fold").key("inside"),
                |s: &mut bool| *s = !*s,
                Chrome::Settings,
                &p,
                &t,
            )
        },
        (500.0, 300.0),
        false,
    );
    let inside = h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("inside")))
        .expect("the body stays mounted");
    assert!(inside.inert);
    assert!(h.by_key("inside").is_none(), "an inert body is out of reach");
    assert!(!h.tree().to_string().contains("Inside the fold"));
    h.click("fold");
    assert!(*h.state());
    assert!(!h.by_key("inside").expect("body").info.inert);
    assert!(h.tree().to_string().contains("Inside the fold"));
}
