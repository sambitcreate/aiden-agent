//! port-of: renderer/components/ui-primitives.test.tsx

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::components::button::Button;
use aiden_ui::components::command;
use aiden_ui::components::controls::{self, Choice, ChoiceCard};
use aiden_ui::components::data::{self, Column};
use aiden_ui::components::field::{self, Density, Focus, ListSearch, SelectSize};
use aiden_ui::components::overlay::{self, MenuHandlers, MenuItem, MenuState};
use aiden_ui::components::settings::{self, Chrome, FIELD_ROW_SHAPE};
use aiden_ui::components::text::{self, BadgeColor, Ink, Step};
use aiden_ui::layers::LayerStack;
use aiden_ui::tooltip::TooltipState;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, TextEdit, col};

fn kit() -> (Pal, Type) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0))
}

fn root(children: Vec<El>) -> El {
    col().items_start().gap(8.0).padding(8.0).children(children)
}

#[derive(Default)]
struct Choose {
    value: String,
    changes: Vec<String>,
}

/// ts: Segmented is a labelled single-choice group that follows arrow keys
#[test]
fn segmented_is_a_labelled_single_choice_group_that_follows_arrow_keys() {
    let mut h = Harness::mount(
        Choose { value: "all".into(), ..Choose::default() },
        |s: &Choose, _| {
            let (p, t) = kit();
            let opts = [Choice::new("all", "All"), Choice::new("active", "Active"), Choice::new("paused", "Paused")];
            root(vec![controls::segmented(
                "seg",
                "Filter tasks",
                &opts,
                &s.value,
                |s: &mut Choose, v: &str| {
                    s.changes.push(v.to_owned());
                    s.value = v.to_owned();
                },
                &p,
                &t,
            )])
        },
        (400.0, 200.0),
        false,
    );
    assert!(h.by_role("radiogroup", "Filter tasks").is_some());
    assert!(h.by_role("radio", "All").is_some());
    assert_eq!(h.state().value, "all", "All is checked");
    h.focus("seg-all");
    h.press("ArrowRight");
    assert_eq!(
        h.focused().as_deref().map(|k| k.ends_with("seg-active")),
        Some(true),
        "focus moves to Active: {:?}",
        h.focused()
    );
    h.click("seg-paused");
    assert_eq!(h.state().changes.last().map(String::as_str), Some("paused"));
    assert_eq!(h.state().value, "paused");
}

/// ts: Tabs exposes the selected tab and supports Home and End
#[test]
fn tabs_exposes_the_selected_tab_and_supports_home_and_end() {
    let mut h = Harness::mount(
        Choose { value: "a".into(), ..Choose::default() },
        |s: &Choose, _| {
            let (p, t) = kit();
            let items = [Choice::new("a", "Alpha"), Choice::new("b", "Beta"), Choice::new("c", "Gamma")];
            root(vec![controls::tabs(
                "tabs",
                "Sections",
                &items,
                &s.value,
                |s: &mut Choose, v: &str| s.value = v.to_owned(),
                &p,
                &t,
            )])
        },
        (400.0, 200.0),
        false,
    );
    assert!(h.by_role("tab", "Alpha").is_some());
    assert_eq!(h.state().value, "a");
    h.focus("tabs-a");
    h.press("End");
    assert_eq!(h.focused().as_deref().map(|k| k.ends_with("tabs-c")), Some(true), "End focuses the last tab");
    h.click("tabs-b");
    assert_eq!(h.state().value, "b");
}

/// ts: Checkbox toggles by click and is named by its label
#[test]
fn checkbox_toggles_by_click_and_is_named_by_its_label() {
    let mut h = Harness::mount(
        false,
        |on: &bool, _| {
            let (p, t) = kit();
            root(vec![controls::checkbox("bill", "Bill annually", *on, false, |s: &mut bool| *s = !*s, &p, &t)])
        },
        (300.0, 100.0),
        false,
    );
    assert!(h.by_role("checkbox", "Bill annually").is_some());
    assert!(!*h.state());
    h.click("bill");
    assert!(*h.state());
}

/// ts: Slider moves by its step from the keyboard and shows its value
#[test]
fn slider_moves_by_its_step_from_the_keyboard_and_shows_its_value() {
    let mut h = Harness::mount(
        3.0_f64,
        |v: &f64, _| {
            let (p, t) = kit();
            let label = format!("{v} rows");
            root(vec![controls::slider(
                "rows",
                "Rows",
                *v,
                (1.0, 5.0, 1.0),
                Some(&label),
                false,
                |s: &mut f64, n| *s = n,
                &p,
                &t,
            )])
        },
        (300.0, 100.0),
        false,
    );
    assert!(h.by_role("slider", "Rows").is_some());
    assert_eq!(*h.state(), 3.0);
    h.focus("rows");
    h.press("ArrowRight");
    assert_eq!(*h.state(), 4.0);
    assert!(h.by_label("4 rows").is_some());
}

/// ts: Progress is a named progressbar with its value, or indeterminate
#[test]
fn progress_is_a_named_progressbar_with_its_value_or_indeterminate() {
    let mut h = Harness::mount(
        Some(42.0_f64),
        |v: &Option<f64>, _| {
            let p = kit().0;
            root(vec![controls::progress(
                "progress",
                if v.is_some() { "Update download progress" } else { "Working" },
                *v,
                &p,
            )])
        },
        (300.0, 100.0),
        false,
    );
    let bar = h.by_role("progressbar", "Update download progress").expect("progressbar");
    let indicator = h.by_key("progress-indicator").expect("indicator");
    assert!((indicator.info.rect[2] - 0.42 * bar.info.rect[2]).abs() < 0.01);
    assert_eq!(controls::progress_transform(Some(42.0)).as_deref(), Some("scaleX(0.42)"));
    h.update(|s, _| *s = None);
    assert!(h.by_role("progressbar", "Working").is_some());
    assert_eq!(controls::progress_transform(None), None, "indeterminate has no value");
}

/// ts: Disclosure toggles its content and reports its state
#[test]
fn disclosure_toggles_its_content_and_reports_its_state() {
    let mut h = Harness::mount(
        false,
        |open: &bool, _| {
            let (p, t) = kit();
            root(vec![data::disclosure(
                "disc",
                "Show the code",
                *open,
                rune::text("secret body"),
                |s: &mut bool| *s = !*s,
                &p,
                &t,
            )])
        },
        (300.0, 200.0),
        false,
    );
    assert!(h.by_role("button", "Show the code").is_some());
    assert!(h.by_label("secret body").is_none());
    h.click("disc");
    assert!(*h.state());
    assert!(h.by_label("secret body").is_some());
}

/// ts: DataTable renders column headers and rows as a real table
#[test]
fn data_table_renders_column_headers_and_rows_as_a_real_table() {
    let h = Harness::mount(
        (),
        |_: &(), _| {
            let (p, t) = kit();
            let cols = [
                Column { key: "region".into(), label: "Region".into(), align_end: false },
                Column { key: "revenue".into(), label: "Revenue".into(), align_end: true },
            ];
            let rows = vec![vec!["EMEA".to_owned(), "$2,400".to_owned()], vec!["AMER".to_owned(), "$3,100".to_owned()]];
            root(vec![data::data_table("Revenue by region", &cols, &rows, &p, &t)])
        },
        (400.0, 200.0),
        false,
    );
    assert!(h.by_role("table", "Revenue by region").is_some());
    let headers: Vec<String> =
        h.all_by_role("columnheader").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(headers, ["Region", "Revenue"]);
    assert_eq!(h.all_by_role("row").len(), 3);
}

/// ts: Stat and Kbd present their content accessibly
#[test]
fn stat_and_kbd_present_their_content_accessibly() {
    let h = Harness::mount(
        (),
        |_: &(), _| {
            let (p, t) = kit();
            root(vec![data::stat("Total", "$6,930", Some(0.12), Some("vs Q2"), &p, &t), text::kbd("⌘K", &p, &t)])
        },
        (300.0, 200.0),
        false,
    );
    assert!(h.by_label("$6,930").is_some());
    assert!(h.by_label("Total").is_some());
    assert!(h.elements().iter().any(|e| e.text.as_deref().is_some_and(|s| s.contains("12%"))));
    assert!(h.by_role("code", "⌘K").is_some(), "Kbd is a keycap (KBD)");
}

#[derive(Default)]
struct Composed {
    layers: LayerStack,
    menu: MenuState,
    picked: bool,
    name: TextEdit,
    notes: TextEdit,
    notifications: bool,
    command: command::CommandState,
}

/// ts: shared UI primitives attach direct React 19 refs and compose Radix asChild triggers
#[test]
fn shared_ui_primitives_attach_direct_react_19_refs_and_compose_radix_as_child_triggers() {
    let state = Composed { name: TextEdit::new("Ada"), notes: TextEdit::new("Hello"), ..Composed::default() };
    let mut h = Harness::mount(
        state,
        |s: &Composed, _| {
            let (p, t) = kit();
            let mut kids = vec![
                Button::<Composed>::new("plain", "Plain action").build(&p, &t),
                Button::<Composed>::new("slotted", "Slotted link").as_link().build(&p, &t),
                overlay::menu_trigger(
                    Button::<Composed>::new("trigger", "Menu trigger")
                        .on_press(|s: &mut Composed, _| {
                            let open = !s.menu.open;
                            s.menu.set_open(&mut s.layers, open, false);
                        })
                        .build(&p, &t),
                    s.menu.open,
                ),
                text::label("name-label", "Name", &p, &t),
                field::input(
                    "name",
                    "Name",
                    &s.name,
                    |s: &mut Composed| &mut s.name,
                    "",
                    (false, false),
                    Focus { focused: false, set: |_, _| {} },
                    &p,
                    &t,
                ),
                field::textarea(
                    "notes",
                    "Notes",
                    &s.notes,
                    |s: &mut Composed| &mut s.notes,
                    "",
                    (false, false),
                    Density::Default,
                    Focus { focused: false, set: |_, _| {} },
                    &p,
                    &t,
                ),
                text::separator(&p),
                controls::switch(
                    "notifications",
                    "Notifications",
                    s.notifications,
                    |s: &mut Composed| s.notifications = !s.notifications,
                    &p,
                ),
                field::select_trigger(
                    "choice",
                    "Choice",
                    "One",
                    false,
                    (SelectSize::Default, false),
                    |_: &mut Composed| {},
                    &p,
                    &t,
                ),
                command::command_input(
                    "command",
                    "Search commands",
                    &s.command,
                    |s: &mut Composed| &mut s.command,
                    &p,
                    &t,
                ),
            ];
            if s.menu.open {
                kids.push(overlay::menu(
                    "menu",
                    "trigger",
                    &[MenuItem::new("first", "First item").into()],
                    s.menu.highlighted,
                    MenuHandlers {
                        select: std::rc::Rc::new(|s: &mut Composed, id: &str, _tx: &mut rune::Tx| {
                            if id == "first" {
                                s.picked = true;
                            }
                            s.menu.set_open(&mut s.layers, false, false);
                        }),
                        highlight: std::rc::Rc::new(|s: &mut Composed, row| s.menu.hover(row)),
                        dismiss: Box::new(|s: &mut Composed, _tx: &mut rune::Tx| {
                            s.menu.set_open(&mut s.layers, false, false)
                        }),
                    },
                    &Motion::new(false),
                    &p,
                    &t,
                ));
            }
            root(kids)
        },
        (500.0, 700.0),
        false,
    );
    assert!(h.by_role("button", "Plain action").is_some());
    assert!(h.by_role("link", "Slotted link").is_some(), "the slotted link keeps the button chrome");
    assert!(h.by_role("button", "Menu trigger").is_some());
    h.click("trigger");
    assert!(h.state().menu.open);
    assert!(h.by_role("menuitem", "First item").is_some());
    h.click("menu-first");
    assert!(h.state().picked);

    assert!(h.by_role("label", "Name").is_some());
    assert!(h.by_role("textbox", "Name").is_some());
    assert!(h.by_role("textbox", "Notes").is_some());
    assert!(!h.all_by_role("separator").is_empty(), "a horizontal separator");
    assert!(h.by_role("switch", "Notifications").is_some());
    assert!(h.by_role("combobox", "Choice").is_some());
    assert!(h.by_role("combobox", "Search commands").is_some());
}

/// ts: RadioChoiceCard selects its RadioGroup option when the card label is clicked and forwards ref
#[test]
fn radio_choice_card_selects_its_radio_group_option_when_the_card_label_is_clicked_and_forwards_ref() {
    let mut h = Harness::mount(
        Choose { value: "ask".into(), ..Choose::default() },
        |s: &Choose, _| {
            let (p, t) = kit();
            let cards = [
                ChoiceCard {
                    value: "ask".into(),
                    title: "Ask first".into(),
                    description: "Confirm before running commands.".into(),
                    badge: Some(("Default".into(), BadgeColor::Blue)),
                },
                ChoiceCard {
                    value: "auto".into(),
                    title: "Auto-approve".into(),
                    description: "Run workspace actions automatically.".into(),
                    badge: None,
                },
            ];
            root(vec![controls::radio_cards(
                "approval",
                "Approval mode",
                &cards,
                &s.value,
                |s: &mut Choose, v: &str| {
                    s.changes.push(v.to_owned());
                    s.value = v.to_owned();
                },
                &p,
                &t,
            )])
        },
        (500.0, 300.0),
        false,
    );
    assert_eq!(h.all_by_role("radio").len(), 2);
    assert_eq!(h.state().value, "ask");
    let label = h.by_label("Auto-approve").expect("card text");
    h.click_node(&label);
    assert_eq!(h.state().changes.last().map(String::as_str), Some("auto"));
    assert_eq!(h.state().value, "auto");
}

/// ts: FieldRowButton renders a flush clickable row inside FieldSet and fires onClick
#[test]
fn field_row_button_renders_a_flush_clickable_row_inside_field_set_and_fires_on_click() {
    let mut h = Harness::mount(
        0_u32,
        |_: &u32, _| {
            let (p, t) = kit();
            let row = settings::field_row_button(
                "digest",
                None,
                "Morning digest",
                Some("Every weekday at 9:00 AM"),
                Some((text::badge("Active", BadgeColor::Green, true, &p, &t), "Active")),
                |s: &mut u32| *s += 1,
                &p,
                &t,
            );
            root(vec![settings::field_set("routines", "Routines", None, vec![row], Chrome::Default, &p, &t)])
        },
        (500.0, 300.0),
        false,
    );
    let row = h
        .all_by_role("button")
        .into_iter()
        .find(|n| n.name().is_some_and(|s| s.contains("Morning digest")))
        .expect("row");
    assert_eq!(FIELD_ROW_SHAPE, "flush");
    assert_eq!(row.info.radius, 0.0, "flush");
    h.click("digest");
    assert_eq!(*h.state(), 1);
}

#[derive(Default)]
struct Search {
    edit: TextEdit,
    focused: bool,
}

/// ts: ListSearchField updates value, clears, and returns focus to the input
#[test]
fn list_search_field_updates_value_clears_and_returns_focus_to_the_input() {
    let mut h = Harness::mount(
        Search::default(),
        |s: &Search, _| {
            let (p, t) = kit();
            root(vec![
                ListSearch {
                    key: "skills",
                    noun: "skills",
                    edit: &s.edit,
                    access: |s: &mut Search| &mut s.edit,
                    full_width: true,
                    clearable: true,
                    clear_label: Some("Clear skill search"),
                    placeholder: None,
                    aria_label: None,
                    focus: Focus { focused: s.focused, set: |s: &mut Search, on| s.focused = on },
                }
                .build(&p, &t),
            ])
        },
        (400.0, 100.0),
        false,
    );
    assert!(h.by_role("searchbox", "Search skills").is_some());
    assert!(h.by_role("button", "Clear skill search").is_none());
    h.focus("skills-input");
    h.type_text("review");
    assert_eq!(h.state().edit.text, "review");
    assert!(h.by_role("button", "Clear skill search").is_some());
    h.focus("skills-clear");
    assert_eq!(h.focused().as_deref().map(|k| k.ends_with("skills-clear")), Some(true));
    h.click("skills-clear");
    assert_eq!(h.state().edit.text, "");
    assert!(h.by_role("button", "Clear skill search").is_none());
    assert_eq!(
        h.focused().as_deref().map(|k| k.ends_with("skills-input")),
        Some(true),
        "focus returns to the input: {:?}",
        h.focused()
    );
}

/// ts: Badge compact size, Status error, Text scale variants, and Tooltip content render cleanly
#[test]
fn badge_compact_size_status_error_text_scale_variants_and_tooltip_content_render_cleanly() {
    let mut h = Harness::mount(
        TooltipState::default(),
        |tip: &TooltipState, _| {
            let (p, t) = kit();
            let mut kids = vec![
                text::heading("Section", 2, Step::Heading2, &p, &t),
                text::heading("Subsection", 3, Step::LargeStrong, &p, &t),
                text::styled("Alert", Step::Mini, Ink::Red, &p, &t),
                text::badge("Needs you", BadgeColor::Warning, true, &p, &t),
                text::status("Offline", true, &p, &t),
                Button::<TooltipState>::new("run", "Run")
                    .size(aiden_ui::components::button::Size::Small)
                    .build(&p, &t)
                    .on_focus_change(|s: &mut TooltipState, on: bool, _tx: &mut rune::Tx| {
                        if on {
                            s.focus(false);
                        }
                    }),
            ];
            if tip.is_open() {
                kids.push(overlay::tooltip("tooltip-content", "run", "Shortcut hint", &p, &t));
            }
            root(kids)
        },
        (400.0, 300.0),
        false,
    );
    assert!(h.by_role("heading", "Section").is_some());
    assert!(h.by_role("heading", "Subsection").is_some());
    assert!(h.by_label("Needs you").is_some());
    assert!(h.by_label("Offline").is_some());
    h.focus("run");
    let tip = h.by_role("tooltip", "Shortcut hint").expect("tooltip");
    assert_eq!(tip.key(), "tooltip-content");
}

/// A focused button presses on Return and on Space, as a `<button>` does; a disabled one never.
#[test]
fn a_focused_button_presses_on_return_and_space() {
    let mut h = Harness::mount(
        0_u32,
        |_: &u32, _| {
            let (p, t) = kit();
            root(vec![
                Button::<u32>::new("run", "Run").on_press(|count: &mut u32, _| *count += 1).build(&p, &t),
                Button::<u32>::new("off", "Off")
                    .disabled(true)
                    .on_press(|count: &mut u32, _| *count += 100)
                    .build(&p, &t),
            ])
        },
        (300.0, 200.0),
        false,
    );
    h.focus("run");
    h.press("Enter");
    assert_eq!(*h.state(), 1);
    h.type_text(" ");
    assert_eq!(*h.state(), 2);
    h.focus("off");
    assert_ne!(h.focused().as_deref(), Some("off"), "a disabled button takes no focus");
    h.click("off");
    assert_eq!(*h.state(), 2);
}

#[derive(Default)]
struct Pick {
    open: bool,
    highlighted: Option<usize>,
    chosen: Option<String>,
    on: bool,
    unfolded: bool,
}

fn picker(s: &Pick, _: &mut rune::Cx<Pick>) -> El {
    let (p, t) = kit();
    let motion = Motion::new(true);
    let toggle = |s: &mut Pick| s.open = !s.open;
    let value = s.chosen.as_deref().unwrap_or("Weekly");
    let mut kids = vec![
        controls::switch("live", "Live", s.on, |s: &mut Pick| s.on = !s.on, &p),
        settings::settings_disclosure(
            "fold",
            "More",
            None,
            None,
            s.unfolded,
            col(),
            |s: &mut Pick| s.unfolded = !s.unfolded,
            Chrome::Settings,
            &p,
            &t,
        ),
        field::select_trigger("every", "Every", value, s.open, (SelectSize::Small, false), toggle, &p, &t),
    ];
    if s.open {
        let entries: Vec<_> = ["Daily", "Hourly", "Weekly", "Monthly", "Never"]
            .into_iter()
            .map(|name| overlay::MenuEntry::Option {
                item: MenuItem::new(name, name).disabled(name == "Monthly"),
                checked: name == value,
            })
            .collect();
        let handlers = MenuHandlers {
            select: std::rc::Rc::new(|s: &mut Pick, id: &str, _| (s.open, s.chosen) = (false, Some(id.to_owned()))),
            highlight: std::rc::Rc::new(|s: &mut Pick, row| s.highlighted = row),
            dismiss: Box::new(|s: &mut Pick, _| s.open = false),
        };
        kids.push(overlay::menu("every-list", "every", &entries, s.highlighted, handlers, &motion, &p, &t));
    }
    root(kids)
}

/// A switch, a fold and a select open and change on Return, as their `<button>`s do.
#[test]
fn switches_folds_and_selects_press_on_return() {
    let mut h = Harness::mount(Pick::default(), picker, (400.0, 500.0), false);
    for (role, name) in [("switch", "Live"), ("button", "More"), ("combobox", "Every")] {
        let key = h.by_role(role, name).unwrap_or_else(|| panic!("{role} {name}")).key().to_owned();
        h.focus(&key);
        h.press("Enter");
    }
    assert!(h.state().on && h.state().unfolded && h.state().open);
}

/// A select's popup is a listbox of options; arrows start at the chosen one, skip disabled rows and
/// stop at the ends, a letter jumps, and Return chooses.
#[test]
fn a_selects_list_is_a_listbox_the_keys_walk() {
    let mut h = Harness::mount(Pick { open: true, ..Pick::default() }, picker, (400.0, 500.0), false);
    assert_eq!(h.all_by_role("option").len(), 5);
    assert_eq!(h.all_by_role("listbox").len(), 1);
    let focused = |h: &Harness<Pick>| h.focused_node().and_then(|node| node.name().map(str::to_owned));
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("Never"), "from Weekly, past the disabled Monthly");
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("Never"));
    h.press("Home");
    assert_eq!(focused(&h).as_deref(), Some("Daily"));
    h.type_text("h");
    assert_eq!(focused(&h).as_deref(), Some("Hourly"));
    h.press("Enter");
    assert_eq!(h.state().chosen.as_deref(), Some("Hourly"));
    assert!(!h.state().open);
}

/// Radix's `Select` calls `onValueChange` on a change only: choosing the option already shown closes
/// the list and nothing else.
#[test]
fn choosing_the_option_already_shown_only_closes_the_list() {
    for by_keys in [false, true] {
        let mut h = Harness::mount(Pick { open: true, ..Pick::default() }, picker, (400.0, 500.0), false);
        if by_keys {
            h.focus("every-list-Weekly");
            h.press("Enter");
        } else {
            assert!(h.click("every-list-Weekly"));
        }
        assert!(!h.state().open, "by keys: {by_keys}");
        assert_eq!(h.state().chosen, None, "by keys: {by_keys}");
    }
}

/// The same for a menu whose keys `MenuState` reads.
#[test]
fn return_on_the_menu_choice_already_made_only_closes_it() {
    use aiden_ui::components::overlay::{MenuKey, MenuNav, MenuState};
    let mut layers = aiden_ui::layers::LayerStack::new();
    let entries = ["Phone", "Tablet"]
        .map(|name| overlay::MenuEntry::Radio { item: MenuItem::new(name, name), checked: name == "Phone" });
    for (row, expected) in [(0, MenuKey::Closed), (1, MenuKey::Activate(1))] {
        let mut menu = MenuState::new();
        menu.set_open(&mut layers, true, true);
        menu.highlighted = Some(row);
        assert_eq!(menu.key(&mut layers, &rune::Key::Enter, &MenuNav::of(&entries), 0.0), expected);
        assert!(!menu.open);
    }
}

/// Letters typed within a second make one prefix, so options that share a first letter are told apart.
#[test]
fn a_list_finds_the_option_whose_name_starts_with_every_letter_typed() {
    let mut h = Harness::mount(
        (),
        |(): &(), _| {
            let (p, t) = kit();
            let entries: Vec<_> = ["Default", "Marin", "Maple", "Vale"]
                .into_iter()
                .map(|name| overlay::MenuEntry::Option { item: MenuItem::new(name, name), checked: name == "Default" })
                .collect();
            let handlers = MenuHandlers {
                select: std::rc::Rc::new(|(): &mut (), _: &str, _| {}),
                highlight: std::rc::Rc::new(|(): &mut (), _| {}),
                dismiss: Box::new(|(): &mut (), _| {}),
            };
            let toggle = |(): &mut ()| {};
            root(vec![
                field::select_trigger("voice", "Voice", "Default", true, (SelectSize::Small, false), toggle, &p, &t),
                overlay::menu("voices", "voice", &entries, None, handlers, &Motion::new(true), &p, &t),
            ])
        },
        (400.0, 500.0),
        false,
    );
    for letter in ["m", "a", "p"] {
        h.type_text(letter);
    }
    assert_eq!(h.focused_node().and_then(|node| node.name().map(str::to_owned)).as_deref(), Some("Maple"));
}

/// A `RadioGroup` calls `onValueChange` on a change only: pressing the chosen card saves nothing.
#[test]
fn pressing_the_card_already_chosen_does_nothing() {
    let mut h = Harness::mount(
        Vec::<String>::new(),
        |_: &Vec<String>, _| {
            let (p, t) = kit();
            let cards = ["one", "two"].map(|value| controls::ChoiceCard {
                value: value.to_owned(),
                title: value.to_owned(),
                description: String::new(),
                badge: None,
            });
            let select = |s: &mut Vec<String>, value: &str| s.push(value.to_owned());
            root(vec![controls::radio_cards("cards", "Cards", &cards, "one", select, &p, &t)])
        },
        (400.0, 500.0),
        false,
    );
    assert!(h.click("cards-one"));
    assert!(h.state().is_empty());
    assert!(h.click("cards-two"));
    assert_eq!(h.state().as_slice(), ["two"]);
}

/// `BotPageSkeleton` (bot-page-shell.tsx:63-94): a named status whose bars breathe while the page
/// loads, and hold still at full strength under Reduce Motion.
#[test]
fn a_page_skeleton_is_a_named_status_whose_bars_breathe_unless_motion_is_reduced() {
    use aiden_ui::components::skeleton::{page_skeleton, pulsing};
    let mut h = Harness::mount(
        (),
        |(): &(), _| {
            let (p, _) = kit();
            root(vec![
                page_skeleton("sk", "Loading connections", &[2, 2], Chrome::Settings, &p),
                pulsing(rune::el().key("bar").size(40.0, 10.0).fill(p.control)),
            ])
        },
        (640.0, 480.0),
        false,
    );
    assert!(h.by_role("status", "Loading connections").is_some());
    // Two groups of two 64 pt rows, a 14 pt title bar 12 pt above each, 28 pt between them.
    let height = h.by_key("sk").expect("skeleton").info.rect[3];
    assert!((height - (2.0 * (14.0 + 12.0 + 128.0) + 28.0)).abs() < 0.5, "height {height}");

    let strength = |h: &Harness<()>| h.by_key("bar").expect("bar").info.opacity;
    h.advance(1000.0);
    let low = strength(&h);
    assert!((low - 0.5).abs() < 0.05, "half strength mid-breath: {low}");
    h.advance(1000.0);
    assert!(strength(&h) > 0.95, "full strength again");
}

struct Fields {
    account: TextEdit,
    bio: TextEdit,
    invalid: bool,
}

fn fields_view(s: &Fields, _: &mut rune::Cx<Fields>) -> El {
    use settings::{FieldError, FieldLayout, field_with_error};
    let (p, t) = kit();
    let focus = || Focus { focused: false, set: |_: &mut Fields, _| {} };
    let flags = (s.invalid, false);
    let row = |key: &str, label: &str, description: Option<&str>, control_key: &str, message: &str, control: El| {
        let error = s.invalid.then_some(FieldError { control: control_key, message });
        field_with_error(key, label, None, description, error, control, FieldLayout::Vertical, Chrome::Settings, &p, &t)
    };
    let account = field::input("account", "Account ID", &s.account, |s| &mut s.account, "", flags, focus(), &p, &t);
    let bio = field::textarea("bio", "Bio", &s.bio, |s| &mut s.bio, "", flags, Density::Default, focus(), &p, &t);
    let bounds = rune::row()
        .child(Button::<Fields>::new("min", "Min").build(&p, &t))
        .child(Button::<Fields>::new("max", "Max").build(&p, &t));
    root(vec![
        row("account-row", "Account ID", Some("32 hex characters."), "account", "Must be 32 hex characters.", account),
        row("bio-row", "Bio", None, "bio", "Bio is required.", bio),
        row("bounds-row", "Bounds", Some("Min and max values."), "bounds-row", "Max must exceed min.", bounds),
    ])
}

fn a11y_node(h: &Harness<Fields>, key: &str) -> serde_json::Value {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        match v {
            serde_json::Value::Object(map) => {
                if map.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k.rsplit('/').next() == Some(key))
                {
                    return Some(v.clone());
                }
                map.values().find_map(|v| walk(v, key))
            }
            serde_json::Value::Array(items) => items.iter().find_map(|v| walk(v, key)),
            _ => None,
        }
    }
    walk(&h.a11y(), key).unwrap_or_else(|| panic!("no accessible node {key}"))
}

fn invalid(node: &serde_json::Value) -> bool {
    node["states"].as_array().is_some_and(|s| s.iter().any(|s| s == "invalid"))
}

fn fields(invalid: bool) -> Harness<Fields> {
    let state = Fields { account: TextEdit::new("bad"), bio: TextEdit::new(""), invalid };
    Harness::mount(state, fields_view, (640.0, 480.0), false)
}

/// ts: Field wires error alerts, merges errorId before descriptionId, and defaults aria-invalid for single controls
///
/// A Rune element names one described-by target: the error is the field's own, and the row reads
/// the error and then its description.
#[test]
fn field_wires_error_alerts_merges_error_id_before_description_id_and_defaults_aria_invalid_for_single_controls() {
    let mut h = fields(true);
    for (control, message) in [("account", "Must be 32 hex characters."), ("bio", "Bio is required.")] {
        assert!(h.by_role("alert", message).is_some(), "{message} is read out");
        let node = a11y_node(&h, control);
        assert!(invalid(&node), "{control} is invalid: {node}");
        assert_eq!(node["description"], message, "{control} is read with its error");
    }
    assert!(h.by_role("alert", "Max must exceed min.").is_some());
    assert!(!invalid(&a11y_node(&h, "min")), "no control of a group is marked");

    h.update(|s, _| s.invalid = false);
    h.settle();
    assert!(h.all_by_role("alert").is_empty());
    assert!(!invalid(&a11y_node(&h, "account")));
}

/// ts: Field static markup attaches errorId before descriptionId on the outer group
#[test]
fn field_static_markup_attaches_error_id_before_description_id_on_the_outer_group() {
    let h = fields(true);
    let group = |key: &str| a11y_node(&h, key)["description"].clone();
    assert_eq!(group("bounds-row"), "Max must exceed min. Min and max values.");
    assert_eq!(group("account-row"), "Must be 32 hex characters. 32 hex characters.");
    assert_eq!(group("bio-row"), "Bio is required.");
}
