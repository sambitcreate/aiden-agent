//! port-of: tests/e2e/chat-shell-interactions.spec.ts
//!
//! Shell interaction parity cases driven through `Harness` over `chat_shell` and `aiden-shell` views.

use aiden_rune_test::Harness;
use aiden_shell::dialogs::DELETE_KEY;
use aiden_shell::fake::{Call, FakeShell};
use aiden_shell::focus_regions::RegionSpec;
use aiden_shell::look::Look;
use aiden_shell::sidebar::{
    GROUP_MENU, LIST_KEY, ORGANIZE_KEY, ORGANIZE_MENU, SHORTCUT_REVEAL_DELAY_MS, SIDEBAR_KEY, modifiers_changed,
    tick_shortcut_reveal,
};
use aiden_shell::split::chat_shell;
use aiden_shell::top_bar_presence::{
    CHOOSE_EDITOR_KEY, Editor, EditorAccess, OPEN_IN_EDITOR_BUTTON_KEY, OPEN_IN_EDITOR_GROUP_KEY, open_in_editor,
};
use aiden_shell_core::focus::FocusRegion;
use aiden_shell_core::sidebar::SidebarProjectSort;
use aiden_theme::color::contrast_ratio;
use aiden_ui::platform::Host;
use rune::{Color, Cx, El, Key, Mods, col, el, row};

use crate::support::{
    WIDE, chat, cmd, f6, focused, host, key, look_of, menu_items, mount, one_workspace, send, shift, states,
};

fn shortcut_label(index: usize) -> String {
    if host() == Host::MacOs { format!("⌘{index}") } else { format!("Ctrl+{index}") }
}

fn menu_row(h: &Harness<FakeShell>, id: &str) -> rune::ElementInfo {
    h.elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == id || k.ends_with(&format!("/{id}"))))
        .unwrap_or_else(|| panic!("missing menu row `{id}`"))
}

fn menu_row_text_color(h: &Harness<FakeShell>, id: &str) -> Color {
    let prefix = menu_row(h, id).path;
    h.elements()
        .into_iter()
        .find(|e| e.path.starts_with(&prefix) && e.role == "text" && e.text_color.is_some())
        .and_then(|e| e.text_color)
        .unwrap_or_else(|| panic!("missing text child color under `{id}`"))
}

fn same_color(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01 && (a.a - b.a).abs() < 0.01
}

fn hex_of(c: Color) -> String {
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", ch(c.r), ch(c.g), ch(c.b))
}

fn contrast(a: Color, b: Color) -> f64 {
    contrast_ratio(&hex_of(a), &hex_of(b))
}

/// The shortcut hints on screen, top to bottom (TS `[data-chat-shortcut-hint="true"]`).
fn shortcut_hints(h: &Harness<FakeShell>) -> Vec<String> {
    let prefix = if host() == Host::MacOs { "⌘" } else { "Ctrl+" };
    let mut hints: Vec<(f32, String)> = h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| {
            let t = e.text.clone()?;
            let digit = t.strip_prefix(prefix)?;
            (digit.len() == 1 && digit.chars().all(|c| c.is_ascii_digit())).then_some((e.rect[1], t))
        })
        .collect();
    hints.sort_by(|a, b| a.0.total_cmp(&b.0));
    hints.into_iter().map(|(_, t)| t).collect()
}

/// Polls the reveal timer the way the app's poll does, at the harness clock.
fn poll_reveal(h: &mut Harness<FakeShell>) {
    h.update(|s, tx| {
        tick_shortcut_reveal(s, tx.clock() * 1000.0);
    });
    h.settle();
}

/// ts: holding Command reveals chat shortcuts and typing outside a field lands in the composer
///
/// The sidebar half (the hints); the composer redirect belongs to the composer port.
#[test]
fn holding_command_reveals_shortcut_hints_without_flashing_on_chords() {
    let mut h = mount(one_workspace(&["First", "Second"]));

    // Holding the primary modifier reveals one hint per chat, ⌘1 then ⌘2, after the delay.
    h.update(|s, tx| modifiers_changed(s, cmd(), tx));
    h.advance(SHORTCUT_REVEAL_DELAY_MS - 100.0);
    poll_reveal(&mut h);
    assert!(shortcut_hints(&h).is_empty(), "hints appear only after {SHORTCUT_REVEAL_DELAY_MS} ms");
    h.advance(150.0);
    poll_reveal(&mut h);
    assert_eq!(shortcut_hints(&h), vec![shortcut_label(1), shortcut_label(2)]);
    // A hint takes the row's overflow button's place.
    assert!(h.by_key("chat-c1-more").is_none());

    // Shift held with it is not a tracked modifier: the hints stay.
    h.update(|s, tx| modifiers_changed(s, Mods { cmd: true, shift: true, ..Mods::default() }, tx));
    h.settle();
    assert_eq!(shortcut_hints(&h).len(), 2);

    // Releasing the modifier hides them at once.
    h.update(|s, tx| modifiers_changed(s, Mods::default(), tx));
    h.settle();
    assert!(shortcut_hints(&h).is_empty());

    // A quick chord must not flash the badges: ⌘ goes up before the delay ends.
    h.update(|s, tx| modifiers_changed(s, cmd(), tx));
    send(&mut h, key(Key::Text("1".into()), cmd()));
    h.advance(100.0);
    h.update(|s, tx| modifiers_changed(s, Mods::default(), tx));
    h.advance(SHORTCUT_REVEAL_DELAY_MS);
    poll_reveal(&mut h);
    assert!(shortcut_hints(&h).is_empty());
    assert!(h.state().ui.shortcut_reveal_due_ms.is_none());
}

/// ts: chats can be moved between, opened from their menu and deleted from the keyboard alone
#[test]
fn chats_move_between_open_from_menu_and_delete_from_keyboard_alone() {
    let mut h = mount(one_workspace(&["First", "Second", "Third"]));

    // Move to the second row with ArrowDown without opening it, then open its menu via Shift+F10.
    h.focus("chat-c1");
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));
    assert_eq!(h.state().data.open_chat.as_deref(), Some("c1"));

    send(&mut h, key(Key::Function(10), shift()));
    h.settle();
    assert_eq!(menu_items(&h), vec!["Rename", "Delete"]);
    assert_eq!(focused(&h).as_deref(), Some("chat-menu-rename"));

    // Escape closes the menu and returns focus to the chat row.
    h.press("Escape");
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));

    // Tab to the row's ••• button, open the menu with Enter, arrow down to Delete, open dialog.
    h.press("Tab");
    assert_eq!(focused(&h).as_deref(), Some("chat-c2-more"));
    assert_eq!(field_label(&h, "chat-c2-more").as_deref(), Some("More for Second"));
    h.press("Enter");
    h.settle();
    assert_eq!(menu_items(&h), vec!["Rename", "Delete"]);
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-menu-delete"));
    h.press("Enter");
    h.settle();

    assert!(h.by_key(DELETE_KEY).is_some(), "expected Delete this chat dialog");
    assert_eq!(focused(&h).as_deref(), Some("delete-chat-cancel"));

    // Escape cancels and returns focus to the chat row without deleting it.
    h.press("Escape");
    assert!(h.by_key(DELETE_KEY).is_none());
    assert!(h.state().data.chats.iter().any(|c| c.id == "c2"));
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));

    // Re-open Delete via ContextMenu key, move focus to Confirm, press Space -> deletes c2 and moves focus.
    send(&mut h, key(Key::ContextMenu, Mods::default()));
    h.settle();
    h.press("ArrowDown");
    h.press("Enter");
    h.settle();
    h.press("Tab");
    assert_eq!(focused(&h).as_deref(), Some("delete-chat-confirm"));
    h.press(" ");
    h.settle();

    assert!(h.state().calls.contains(&Call::Delete("c2".into())));
    assert!(!h.state().data.chats.iter().any(|c| c.id == "c2"));
    assert_eq!(focused(&h).as_deref(), Some("chat-c3"));

    // Enter on the newly focused row opens that chat.
    h.press("Enter");
    assert!(h.state().calls.contains(&Call::Open("c3".into())));
    assert_eq!(h.state().data.open_chat.as_deref(), Some("c3"));
}

fn areas_view(s: &FakeShell, cx: &mut Cx<FakeShell>) -> El {
    let page = col()
        .w_full()
        .h_full()
        .child(el().key("conversation").role("main").label("Conversation").focusable(true).grow(1.0).w_full())
        .child(el().key("composer").role("textbox").label("Message").focusable(true).h(48.0).w_full());
    chat_shell(s, cx, page)
}

/// The chat shell around a conversation and a message box, both F6 areas.
fn mount_areas(mut s: FakeShell) -> Harness<FakeShell> {
    s.extra_regions = vec![
        RegionSpec::new(FocusRegion::Chat, "conversation", "conversation"),
        RegionSpec::new(FocusRegion::Composer, "composer", "composer"),
    ];
    let (viewport, dark) = (s.ui.viewport, s.ui.dark);
    let mut h = Harness::mount(s, areas_view, viewport, dark);
    h.settle();
    h
}

/// ts: F6 moves between areas, arrows move through the chat list, and Command+F finds text in the chat
#[test]
fn f6_and_arrows_move_between_areas_and_rows() {
    let mut s = one_workspace(&["First", "Second", "Third"]);
    s.extra_regions = vec![
        RegionSpec::new(FocusRegion::Chat, "conversation", "conversation"),
        RegionSpec::new(FocusRegion::Composer, "composer", "composer"),
    ];
    let (viewport, dark) = (s.ui.viewport, s.ui.dark);
    let mut h = Harness::mount(s, areas_view, viewport, dark);
    h.settle();

    h.focus("chat-c1");
    send(&mut h, f6(false));
    assert_eq!(focused(&h).as_deref(), Some("conversation"));

    send(&mut h, f6(false));
    assert_eq!(focused(&h).as_deref(), Some("composer"));

    send(&mut h, f6(false));
    assert_eq!(focused(&h).as_deref(), Some("chat-c1"));

    // Shift+F6 reverses back to composer -> conversation -> sidebar.
    send(&mut h, f6(true));
    assert_eq!(focused(&h).as_deref(), Some("composer"));
    send(&mut h, f6(true));
    assert_eq!(focused(&h).as_deref(), Some("conversation"));
    send(&mut h, f6(true));
    assert_eq!(focused(&h).as_deref(), Some("chat-c1"));

    // Arrows move through rows without opening; Enter opens the focused chat.
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));
    assert_eq!(h.state().data.open_chat.as_deref(), Some("c1"));
    h.press("Enter");
    assert!(h.state().calls.contains(&Call::Open("c2".into())));
}

/// The selection bar's status text, when shown.
fn selection_status(h: &Harness<FakeShell>) -> Option<String> {
    h.by_key("selection-bar-count").and_then(|n| n.info.text.clone())
}

/// ts: the chat list searches by typing, selects a run with Shift+arrows and deletes it from the bulk bar
#[test]
fn list_searches_by_typing_selects_with_shift_arrows_and_deletes_from_bulk_bar() {
    let mut h = mount_areas(one_workspace(&["Kilo plan", "Lima notes", "Mike draft", "Nova review"]));

    // From the message box to the conversation, then the sidebar's open chat.
    h.focus("composer");
    send(&mut h, f6(true));
    send(&mut h, f6(true));
    assert_eq!(focused(&h).as_deref(), Some("chat-c1"));

    // Typing a title's first letter moves to it; nothing opens and the search field stays empty.
    h.press("m");
    assert_eq!(focused(&h).as_deref(), Some("chat-c3"));
    assert_eq!(h.state().data.open_chat.as_deref(), Some("c1"));
    assert!(h.state().ui.search.text.is_empty());

    // ⇧↓ selects from the focused chat; two or more show the bar, Esc clears it.
    h.press("Shift+ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c4"));
    assert_eq!(selection_status(&h).as_deref(), Some("2 selected"));
    assert_eq!(field_label(&h, "selection-bar").as_deref(), Some("Selected chats"));
    h.press("Escape");
    assert!(h.by_key("selection-bar").is_none());
    h.press("Shift+ArrowUp");
    assert_eq!(selection_status(&h).as_deref(), Some("2 selected"));
    assert_eq!(h.state().ui.selection.ids, vec!["c3", "c4"]);

    assert!(h.click("selection-bar-delete"));
    h.settle();
    let dialog = h.by_key(DELETE_KEY).expect("Delete 2 chats? dialog");
    assert_eq!(dialog.info.label.as_deref(), Some("Delete 2 chats?"));
    let listed: Vec<String> =
        h.elements().into_iter().filter(|e| e.role == "listitem").filter_map(|e| e.text.clone()).collect();
    assert_eq!(listed, vec!["Mike draft", "Nova review"]);
    assert!(h.click(&format!("{DELETE_KEY}-confirm")));
    h.settle();

    assert!(h.by_key(DELETE_KEY).is_none());
    assert!(h.state().calls.contains(&Call::Delete("c3".into())));
    assert!(h.state().calls.contains(&Call::Delete("c4".into())));
    assert!(h.by_key("chat-c3").is_none() && h.by_key("chat-c4").is_none());
    assert!(h.by_key("selection-bar").is_none());
    // The deleted run was last, so focus lands on the chat before it.
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));
}

fn field_label(h: &Harness<FakeShell>, key: &str) -> Option<String> {
    h.by_key(key).and_then(|n| n.info.label.clone())
}

fn three_workspaces_shell(order: Vec<String>, manual: bool) -> FakeShell {
    let mut s = FakeShell::new(host(), WIDE);
    s.data.now = 10_000_000.0;
    s.data.workspaces = vec![
        FakeShell::workspace("w1", "Alpha", 30.0),
        FakeShell::workspace("w2", "Beta", 20.0),
        FakeShell::workspace("w3", "Gamma", 10.0),
    ];
    s.data.chats = vec![
        chat("c1", "w1", "Alpha chat", 3_000.0),
        chat("c2", "w2", "Beta chat", 2_000.0),
        chat("c3", "w3", "Gamma chat", 1_000.0),
    ];
    for id in ["w1", "w2", "w3"] {
        s.ui.expanded.insert(id.into());
    }
    if manual {
        s.ui.project_sort = SidebarProjectSort::Manual;
        s.ui.project_order = order;
    }
    s
}

/// ts: manual workspace order moves by keyboard and drag and persists
#[test]
fn manual_workspace_order_moves_by_keyboard_and_drag_and_persists() {
    let mut h = mount(three_workspaces_shell(Vec::new(), false));

    // Switch workspace sort to Manual via the Organize menu.
    assert!(h.click(ORGANIZE_KEY));
    h.settle();
    assert!(h.click(&format!("{ORGANIZE_MENU}-project-sort-manual")));
    h.settle();
    assert_eq!(h.state().ui.project_sort, SidebarProjectSort::Manual);
    assert!(h.state().calls.contains(&Call::Persist("aiden-agent.sidebar.v1:projectSort".into(), "manual".into())));

    // First workspace menu: Move up is disabled, Move down is enabled and moves Alpha below Beta.
    assert!(h.click("ws-w1-more"));
    h.settle();
    assert!(states(&h, &format!("{GROUP_MENU}-move-up")).iter().any(|s| s == "disabled"));
    assert!(!states(&h, &format!("{GROUP_MENU}-move-down")).iter().any(|s| s == "disabled"));
    assert!(h.click(&format!("{GROUP_MENU}-move-down")));
    h.settle();
    assert_eq!(h.state().ui.project_order, vec!["local:w2", "local:w1", "local:w3"]);
    assert!(
        h.state().calls.contains(&Call::Persist(
            "aiden-agent.sidebar.v1:projectOrder".into(),
            "local:w2,local:w1,local:w3".into()
        ))
    );

    // Last workspace menu: Move down is disabled.
    assert!(h.click("ws-w3-more"));
    h.settle();
    assert!(states(&h, &format!("{GROUP_MENU}-move-down")).iter().any(|s| s == "disabled"));
    h.press("Escape");

    // Drag Gamma ("ws-w3-head") onto the top half of Beta ("ws-w2-head") -> ["local:w3", "local:w2", "local:w1"].
    let src = h.by_key("ws-w3-head").unwrap().center();
    let dst_rect = h.by_key("ws-w2-head").unwrap().info.rect;
    let dst = (dst_rect[0] + dst_rect[2] * 0.5, dst_rect[1] + 2.0);
    h.rt.pointer_move(src.0, src.1);
    h.rt.pointer_down(src.0, src.1);
    h.rt.frame(0.0);
    h.rt.pointer_move(src.0, src.1 - 8.0);
    h.rt.frame(0.0);
    h.rt.pointer_move(dst.0, dst.1);
    h.rt.frame(0.0);
    h.rt.pointer_up(dst.0, dst.1);
    h.settle();

    assert_eq!(h.state().ui.project_order, vec!["local:w3", "local:w2", "local:w1"]);
    let persisted = h.state().ui.project_order.clone();

    // Fresh mount with persisted order keeps the exact rendered order.
    let h2 = mount(three_workspaces_shell(persisted, true));
    let headers: Vec<f32> =
        ["ws-w3-head", "ws-w2-head", "ws-w1-head"].into_iter().map(|k| h2.by_key(k).unwrap().info.rect[1]).collect();
    assert!(headers[0] < headers[1] && headers[1] < headers[2]);
}

/// ts: sidebar overflow menus stay to the right of the sidebar
#[test]
fn sidebar_overflow_menus_stay_right_of_the_sidebar() {
    let mut s = FakeShell::new(host(), (1280.0, 560.0));
    s.data.now = 10_000_000.0;
    for i in 1..=12 {
        let id = format!("w{i}");
        s.data.workspaces.push(FakeShell::workspace(&id, &format!("Project {i}"), (20 - i) as f64));
        s.data.chats.push(chat(&format!("c{i}"), &id, &format!("Chat {i}"), (20 - i) as f64 * 1000.0));
        s.ui.expanded.insert(id);
    }
    let mut h = mount(s);

    // Widen the sidebar to its 340px maximum via the divider.
    h.focus("shell-divider");
    h.press("End");
    h.settle();
    let sidebar_rect = h.by_key(SIDEBAR_KEY).unwrap().info.rect;
    let sidebar_right = sidebar_rect[0] + sidebar_rect[2];
    assert!(sidebar_right >= 339.0);

    // Organize menu opens to the right of the sidebar and within viewport height.
    assert!(h.click(ORGANIZE_KEY));
    h.settle();
    let org_rect = h.by_key(ORGANIZE_MENU).unwrap().info.rect;
    assert!(org_rect[0] >= sidebar_right - 0.5, "organize left={} < right={}", org_rect[0], sidebar_right);
    assert!(org_rect[1] >= 0.0 && org_rect[1] + org_rect[3] <= 560.0);
    h.press("Escape");

    // Jump to the end of the virtualized list so the bottom workspace header scrolls into view.
    h.focus("ws-w1-toggle");
    h.press("End");
    h.settle();
    if h.by_key("ws-w12-more").is_none() {
        let scroll_key = format!("{LIST_KEY}-scroll");
        for _ in 0..8 {
            if h.by_key("ws-w12-more").is_some() {
                break;
            }
            h.wheel(&scroll_key, -240.0);
            h.settle();
        }
    }
    assert!(h.click("ws-w12-more"));
    h.settle();
    let group_rect = h.by_key(GROUP_MENU).unwrap().info.rect;
    assert!(group_rect[0] >= sidebar_right - 0.5, "group menu left={} < right={}", group_rect[0], sidebar_right);
    assert!(group_rect[1] >= 0.0 && group_rect[1] + group_rect[3] <= 560.0);

    h.update(|s, _| s.ui.viewport = (1280.0, 320.0));
    h.rt.set_viewport((1280.0, 320.0), 1.0);
    h.settle();
    let resized_rect = h.by_key(GROUP_MENU).unwrap().info.rect;
    assert!(resized_rect[0] >= sidebar_right - 0.5);
    assert!(resized_rect[1] >= 0.0 && resized_rect[1] + resized_rect[3] <= 320.0);
}

/// The icon colours drawn inside a menu row (its glyph and, for a checked radio, the check).
fn menu_row_icon_colors(h: &Harness<FakeShell>, id: &str) -> Vec<Color> {
    let prefix = menu_row(h, id).path;
    h.elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&prefix) && e.role == "icon")
        .filter_map(|e| e.text_color)
        .collect()
}

/// ts: highlighted menu rows keep readable content and destructive rows stay red
#[test]
fn highlighted_menu_rows_stay_readable_and_destructive_rows_stay_red() {
    let white = Color::WHITE;
    for dark in [false, true] {
        // Two workspaces, so the first one's menu offers Remove.
        let mut s = three_workspaces_shell(Vec::new(), false);
        s.ui.dark = dark;
        let look: Look = look_of(&s);
        let p = &look.p;
        let mut h = mount(s);

        // Organize sidebar ▸ Recent under the pointer: the accent fill with readable content.
        assert!(h.click(ORGANIZE_KEY));
        h.settle();
        let recent = format!("{ORGANIZE_MENU}-view-recent");
        assert!(h.hover(&recent));
        h.settle();
        let row = menu_row(&h, &recent);
        let ink = menu_row_text_color(&h, &recent);
        assert!(same_color(row.fill, p.fill_accent.rest), "dark={dark}: Recent fill {:?}", row.fill);
        assert!(contrast(ink, row.fill) >= 4.5, "dark={dark}: Recent contrast {:.2}", contrast(ink, row.fill));
        if dark {
            assert!(same_color(ink, white), "dark highlighted ink must be white, got {ink:?}");
        }
        // Icons inside the row follow the row's content colour.
        let icons = menu_row_icon_colors(&h, &recent);
        assert!(!icons.is_empty(), "Recent row draws its glyph");
        assert!(icons.iter().all(|c| same_color(*c, ink)), "dark={dark}: icons {icons:?} != ink {ink:?}");
        h.press("Escape");
        h.settle();
        assert!(h.by_key(ORGANIZE_MENU).is_none());

        // Actions for a workspace ▸ Remove “…” stays red at rest and takes the danger fill
        // under the pointer, still readable.
        h.focus("ws-w1-more");
        h.press("Enter");
        h.settle();
        let remove = format!("{GROUP_MENU}-remove");
        assert_eq!(field_label(&h, &remove).as_deref(), Some("Remove “Alpha”"));
        assert!(same_color(menu_row_text_color(&h, &remove), p.support[0].fill), "dark={dark}: rest ink red");
        assert!(h.hover(&remove));
        h.settle();
        let row = menu_row(&h, &remove);
        let ink = menu_row_text_color(&h, &remove);
        assert!(same_color(row.fill, p.fill_danger.rest), "dark={dark}: Remove fill {:?}", row.fill);
        assert!(contrast(ink, row.fill) >= 4.5, "dark={dark}: Remove contrast {:.2}", contrast(ink, row.fill));
        if dark {
            assert!(same_color(ink, white), "dark destructive ink must be white, got {ink:?}");
        }
        h.press("Escape");
        h.settle();
        assert!(h.by_key(GROUP_MENU).is_none());
    }
}

struct JoinedGroupState {
    host: Host,
    dark: bool,
    menu_opened: usize,
    opened: usize,
}

/// The header's real `Open` control (`top_bar_presence::open_in_editor`) with Finder as the
/// only editor, as the TS case overrides `workspaces:externalEditors`.
fn joined_group_view(s: &JoinedGroupState, _cx: &mut Cx<JoinedGroupState>) -> El {
    let look = Look::new(s.dark, s.host, false, false);
    let access = EditorAccess {
        workspace_id: Some("w1".into()),
        folder_path: Some("/Users/me/Aiden".into()),
        editors: vec![Editor::new("finder", "Finder")],
        preferred: Some("finder".into()),
        shortcut: None,
    };
    let picker = open_in_editor(
        &access,
        |s: &mut JoinedGroupState, _| s.opened += 1,
        |s: &mut JoinedGroupState, _| s.menu_opened += 1,
        &look.p,
        &look.t,
    )
    .expect("editor picker should render");
    row().w_full().h_full().fill(look.p.window_base).px(20.0).py(20.0).child(picker)
}

fn last_segment(h: &Harness<JoinedGroupState>) -> Option<String> {
    h.focused().map(|k| k.rsplit('/').next().unwrap_or_default().to_owned())
}

/// ts: joined editor actions keep square hover seams and visible keyboard focus
///
/// The hover fill and the square seams are read from pixels (`ElementInfo::fill` reports the
/// rest fill only, and per-corner radii are not exposed), on the pixel-golden lane.
#[test]
fn joined_editor_actions_keep_square_hover_seams_and_visible_keyboard_focus() {
    let mut h = Harness::mount(
        JoinedGroupState { host: host(), dark: false, menu_opened: 0, opened: 0 },
        joined_group_view,
        (600.0, 200.0),
        false,
    );
    h.settle();

    let group = h.by_key(OPEN_IN_EDITOR_GROUP_KEY).expect("Open workspace in editor group").info;
    assert_eq!(group.role, "group");
    assert_eq!(group.label.as_deref(), Some("Open workspace in editor"));
    assert_eq!(group.radius, 16.0, "border-radius 16px");
    assert!(!group.clips, "overflow visible: the halves' rings are not clipped");
    let open = h.by_key(OPEN_IN_EDITOR_BUTTON_KEY).unwrap().info;
    let choose = h.by_key(CHOOSE_EDITOR_KEY).unwrap().info;
    assert_eq!(open.label.as_deref(), Some("Open workspace in Finder"));
    assert_eq!(choose.label.as_deref(), Some("Choose editor"));
    assert!(open.rect[0] + open.rect[2] <= choose.rect[0], "Open sits before Choose editor");

    // Hovered, each half fills, and its seam side stays square: the pixel just inside the seam
    // corners is the hover fill, while the outer corners round off to the page.
    if aiden_rune_test::pixel_goldens_enabled("joined editor seams") {
        for (key, seam_right) in [(OPEN_IN_EDITOR_BUTTON_KEY, true), (CHOOSE_EDITOR_KEY, false)] {
            assert!(h.hover(key));
            h.settle();
            let r = h.by_key(key).unwrap().info.rect;
            let snap = h.snap().unwrap_or_else(|| panic!("no GPU for the joined editor seams"));
            let scale = snap.width as f32 / 600.0;
            let px = |x: f32, y: f32| {
                let (x, y) = ((x * scale) as usize, (y * scale) as usize);
                let at = (y * snap.width as usize + x) * 4;
                [snap.rgba[at], snap.rgba[at + 1], snap.rgba[at + 2]]
            };
            let (left, right, top, bottom) = (r[0] + 0.75, r[0] + r[2] - 0.75, r[1] + 0.75, r[1] + r[3] - 0.75);
            let centre = px(r[0] + r[2] / 2.0, r[1] + 2.0);
            let page = px(5.0, 5.0);
            assert_ne!(centre, page, "{key}: hovered, it fills");
            let (seam_x, outer_x) = if seam_right { (right, left) } else { (left, right) };
            for y in [top, bottom] {
                assert_eq!(px(seam_x, y), centre, "{key}: the seam corner is square");
                assert_eq!(px(outer_x, y), page, "{key}: the outer corner is round");
            }
        }
    }

    // Tab reaches Open and then Choose editor, each with a visible keyboard ring.
    h.press("Tab");
    assert_eq!(last_segment(&h).as_deref(), Some(OPEN_IN_EDITOR_BUTTON_KEY));
    assert!(h.by_key(OPEN_IN_EDITOR_BUTTON_KEY).unwrap().info.focus_visible);
    h.press("Tab");
    assert_eq!(last_segment(&h).as_deref(), Some(CHOOSE_EDITOR_KEY));
    assert!(h.by_key(CHOOSE_EDITOR_KEY).unwrap().info.focus_visible);

    // Choose editor asks for the editor menu from the keyboard; Open was never pressed.
    h.press("Enter");
    assert_eq!(h.state().menu_opened, 1);
    assert_eq!(h.state().opened, 0);
}

/// main: `sidebar-modals.tsx:84` and `:230`: a rename or a delete that fails stands inside its
/// dialog, which stays open for another try (`useConfirmGuard`); Enter anywhere in the rename form
/// but on Cancel saves it.
#[test]
fn a_rename_or_delete_that_fails_says_so_in_its_dialog_and_can_be_tried_again() {
    let mut h = mount(one_workspace(&["First", "Second"]));
    h.update(|s, tx| {
        s.rename_error = Some("The chat store is busy".to_owned());
        aiden_shell::dialogs::open_rename(s, "c2", "Second", false, Some("chat-c2"), tx);
    });
    h.settle();
    h.type_text("Shipped");
    h.press("Enter");
    h.settle();
    assert!(h.by_role("dialog", "Rename chat").is_some());
    assert!(h.by_role("alert", "The chat store is busy").is_some());
    assert!(h.state().ui.notice.is_none());
    h.update(|s, _| s.rename_error = None);
    h.press("Enter");
    h.settle();
    assert!(h.by_role("dialog", "Rename chat").is_none());
    assert!(h.state().data.chats.iter().any(|c| c.title == "Shipped"));

    h.update(|s, tx| {
        s.failing_deletes = vec![("c2".to_owned(), "The chat is still running".to_owned())];
        aiden_shell::dialogs::open_delete(s, vec![("c2".into(), "Shipped".into())], None, Some("chat-c2"), tx);
    });
    h.settle();
    assert!(h.by_role("alert", "The chat store is busy").is_none(), "an old failure is gone");
    assert!(h.click(&format!("{DELETE_KEY}-confirm")));
    h.settle();
    assert!(h.by_key(DELETE_KEY).is_some());
    assert!(h.by_role("alert", "The chat is still running").is_some());
    assert!(h.state().ui.notice.is_none());
    h.update(|s, _| s.failing_deletes.clear());
    assert!(h.click(&format!("{DELETE_KEY}-confirm")));
    h.settle();
    assert!(h.by_key(DELETE_KEY).is_none());
    assert!(h.state().data.chats.iter().all(|c| c.id != "c2"));
}
