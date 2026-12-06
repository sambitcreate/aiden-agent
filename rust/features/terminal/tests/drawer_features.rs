//! Behavioral tests for `terminal_drawer`: cursor blink, link hover/click, find bar
//! (search, next/prev, match count, Escape closes & returns focus), OSC 133 prompt marks,
//! and the bottom drawer resize handle (drag + keyboard + min/max bounds + hidden in side mode).

use aiden_feature_terminal::{
    DEFAULT_DRAWER_HEIGHT, MIN_DRAWER_HEIGHT, SplitDirection, TERMINAL_FIND_BAR_KEY, TERMINAL_FIND_CLOSE_KEY,
    TERMINAL_FIND_COUNT_KEY, TERMINAL_FIND_INPUT_KEY, TERMINAL_FIND_NEXT_KEY, TERMINAL_FIND_PREV_KEY,
    TERMINAL_INPUT_KEY, TERMINAL_RESIZE_HANDLE_KEY, TerminalColors, TerminalDrawerProps, TerminalFindProps,
    TerminalHost, TerminalPaneView, TerminalPlacement, build_grid_rows, clamp_drawer_height, max_drawer_height,
    terminal_drawer,
};
use aiden_rune_test::Harness;
use aiden_shell::resize::{DragLens, ResizeDrag, ResizeEvent};
use aiden_terminal::{
    PromptMarkKind, TerminalFindState, TerminalLinkWithRange, VtScreen, is_terminal_link_pointer_gesture,
    terminal_link_at_position,
};
use aiden_theme::config::Scheme;
use aiden_theme::statics::Cascade;
use aiden_ui::Type;
use aiden_ui::motion::Motion;
use aiden_ui::pal::Pal;
use rune::{Cx, El, Key, KeyEvent, Mods, TextEdit, Tx, col};

struct FakeHost {
    placement: TerminalPlacement,
    height: f32,
    window_height: f32,
    resize_drag: Option<ResizeDrag>,
    committed_heights: Vec<f32>,
    hidden_count: usize,
    vt: VtScreen,
    cursor_on: bool,
    find: TerminalFindState,
    find_edit: TextEdit,
    hovered_link: Option<TerminalLinkWithRange>,
    opened_links: Vec<String>,
}

impl FakeHost {
    fn new() -> Self {
        let mut vt = VtScreen::new(60, 8);
        vt.write_bytes(
            b"\x1b]133;A\x07$ echo https://example.com/docs\r\nhttps://example.com/docs\r\n\x1b]133;D;0\x07alpha one\r\nalpha two\r\nalpha three\r\n",
            0,
        );
        Self {
            placement: TerminalPlacement::Bottom,
            height: DEFAULT_DRAWER_HEIGHT,
            window_height: 800.0,
            resize_drag: None,
            committed_heights: Vec::new(),
            hidden_count: 0,
            vt,
            cursor_on: true,
            find: TerminalFindState::default(),
            find_edit: TextEdit::default(),
            hovered_link: None,
            opened_links: Vec::new(),
        }
    }
}

impl TerminalHost for FakeHost {
    fn terminal_select_pane(&mut self, _pane_id: usize, tx: &mut Tx) {
        tx.focus(TERMINAL_INPUT_KEY, false);
    }
    fn terminal_new_tab(&mut self, _tx: &mut Tx) {}
    fn terminal_request_close_pane(&mut self, _pane_id: usize, _label: String, _tx: &mut Tx) {}
    fn terminal_confirm_close(&mut self, _tx: &mut Tx) {}
    fn terminal_dismiss_close(&mut self, _tx: &mut Tx) {}
    fn terminal_split(&mut self, _direction: SplitDirection, _tx: &mut Tx) {}
    fn terminal_clear_active(&mut self, _tx: &mut Tx) {
        self.vt.clear_view();
    }
    fn terminal_move_placement(&mut self, next: TerminalPlacement, _tx: &mut Tx) {
        self.placement = next;
    }
    fn terminal_hide(&mut self, _tx: &mut Tx) {
        self.hidden_count += 1;
    }
    fn terminal_handle_key(&mut self, _ev: &KeyEvent, _tx: &mut Tx) -> bool {
        false
    }
    fn terminal_open_context_menu(&mut self, _pane_id: usize, _x: f32, _y: f32, _tx: &mut Tx) {}
    fn terminal_close_context_menu(&mut self, _tx: &mut Tx) {}
    fn terminal_select_all(&mut self, _pane_id: usize, _tx: &mut Tx) {}
    fn terminal_copy_selection(&mut self, _pane_id: usize, _tx: &mut Tx) {}
    fn terminal_paste(&mut self, _pane_id: usize, _tx: &mut Tx) {}
    fn terminal_add_selection_to_chat(&mut self, _pane_id: usize, _tx: &mut Tx) {}
    fn terminal_resize_pane(&mut self, _pane_id: usize, _width: f32, _height: f32, _tx: &mut Tx) {}
    fn terminal_menu_select(&mut self, _id: &str, _tx: &mut Tx) {}
    fn terminal_menu_highlight(&mut self, _row: Option<usize>) {}
    fn terminal_menu_key(&mut self, _ev: &KeyEvent, _tx: &mut Tx) -> bool {
        false
    }
    fn terminal_resize_drag_lens() -> DragLens<Self> {
        |h: &mut FakeHost| &mut h.resize_drag
    }
    fn terminal_resize_event(&mut self, event: ResizeEvent, tx: &mut Tx) {
        match event {
            ResizeEvent::Resize(h) => self.height = clamp_drawer_height(h, self.window_height),
            ResizeEvent::Commit(h) => {
                let settled = clamp_drawer_height(h, self.window_height);
                self.height = settled;
                self.committed_heights.push(settled);
            }
            ResizeEvent::ToggleCollapse => self.terminal_hide(tx),
            ResizeEvent::Resizing(_) => {}
        }
    }
    fn terminal_find_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.find_edit
    }
    fn terminal_find_changed(&mut self, _tx: &mut Tx) {
        let q = self.find_edit.text.clone();
        self.find.set_query(q, &mut self.vt);
    }
    fn terminal_find_next(&mut self, _tx: &mut Tx) {
        let q = self.find_edit.text.clone();
        if self.find.query != q {
            self.find.set_query(q, &mut self.vt);
        }
        self.find.next(&mut self.vt);
    }
    fn terminal_find_prev(&mut self, _tx: &mut Tx) {
        let q = self.find_edit.text.clone();
        if self.find.query != q {
            self.find.set_query(q, &mut self.vt);
        }
        self.find.prev(&mut self.vt);
    }
    fn terminal_find_close(&mut self, tx: &mut Tx) {
        self.find.close();
        tx.focus(TERMINAL_INPUT_KEY, false);
    }
    fn terminal_click_cell(&mut self, _pane_id: usize, col: usize, row: usize, mods: Mods, _tx: &mut Tx) {
        if !is_terminal_link_pointer_gesture(cfg!(target_os = "macos"), mods.cmd, mods.ctrl) {
            return;
        }
        let rows = self.vt.visible_rows();
        if let Some(link) = terminal_link_at_position(&rows, row, col, |u| u.starts_with("https://")) {
            self.opened_links.push(link.text);
        }
    }
    fn terminal_hover_cell(&mut self, _pane_id: usize, cell: Option<(usize, usize)>, mods: Mods) {
        if is_terminal_link_pointer_gesture(cfg!(target_os = "macos"), mods.cmd, mods.ctrl)
            && let Some((col, row)) = cell
        {
            let rows = self.vt.visible_rows();
            self.hovered_link = terminal_link_at_position(&rows, row, col, |u| u.starts_with("https://"));
        } else {
            self.hovered_link = None;
        }
    }
}

fn render(h: &FakeHost, _cx: &mut Cx<FakeHost>) -> El {
    let cascade = Cascade::fallback(Scheme::Dark);
    let p = Pal::from_cascade(cascade);
    let t = Type::at(13.0, 12.0);
    let m = Motion::new(false);
    let colors = TerminalColors::from_cascade(cascade);
    let first_abs_row = h.vt.scrollback_len().saturating_sub(h.vt.viewport_offset());
    let visible_cursor = h.cursor_on.then(|| h.vt.visible_cursor()).flatten();
    let lines = h.vt.visible_rows();
    let rows = build_grid_rows(&lines, first_abs_row, h.vt.selection(), visible_cursor, t.code, &colors);
    let visible_count = usize::from(h.vt.rows());
    let visible_marks: Vec<(usize, PromptMarkKind)> =
        h.vt.prompt_marks()
            .iter()
            .filter(|m| m.abs_row >= first_abs_row && m.abs_row < first_abs_row + visible_count)
            .map(|m| (m.abs_row - first_abs_row, m.kind))
            .collect();
    let pane = TerminalPaneView {
        id: 1,
        label: "Terminal 1".to_owned(),
        foreground_command: None,
        cols: h.vt.cols(),
        rows,
        visible_cursor,
        visible_text: h.vt.visible_text(),
        first_abs_row,
        selection: h.vt.selection(),
        selection_action_visible: false,
        is_mouse_tracking: false,
        visible_marks,
        hovered_link_cursor: h.hovered_link.is_some(),
    };
    let props = TerminalDrawerProps {
        placement: h.placement,
        colors,
        hide_shortcut: None,
        height: h.height,
        window_height: h.window_height,
        closing: false,
        can_open: true,
        split_direction: SplitDirection::Single,
        tabs: vec![(1, "Terminal 1".to_owned(), None)],
        panes: vec![pane],
        active_pane_id: Some(1),
        find: TerminalFindProps {
            open: h.find.open,
            edit: &h.find_edit,
            match_count_label: h.find.match_count_label(),
            has_matches: !h.find.matches.is_empty(),
        },
    };
    col().w_full().h_full().child(terminal_drawer::<FakeHost>(props, &p, &t, &m))
}

#[test]
fn drawer_resize_handle_supports_keyboard_bounds_collapse_and_hides_in_side_placement() {
    let mut h = Harness::mount(FakeHost::new(), render, (900.0, 800.0), true);
    h.settle();

    let sep = h.by_role("separator", "Resize terminal drawer").expect("resize handle in bottom placement");
    assert_eq!(sep.key(), TERMINAL_RESIZE_HANDLE_KEY);

    // Focus the resize handle and press ArrowUp (grows end-panel drawer by 16 px).
    h.focus(TERMINAL_RESIZE_HANDLE_KEY);
    h.rt.key(KeyEvent { key: Key::Up, mods: Mods::default() });
    h.settle();
    assert_eq!(h.state().height, DEFAULT_DRAWER_HEIGHT + 16.0);
    assert_eq!(h.state().committed_heights.last().copied(), Some(DEFAULT_DRAWER_HEIGHT + 16.0));

    // Shift+ArrowUp grows by 40 px.
    h.rt.key(KeyEvent { key: Key::Up, mods: Mods { shift: true, ..Mods::default() } });
    h.settle();
    assert_eq!(h.state().height, DEFAULT_DRAWER_HEIGHT + 56.0);

    // Home clamps to MIN_DRAWER_HEIGHT (152).
    h.rt.key(KeyEvent { key: Key::Home, mods: Mods::default() });
    h.settle();
    assert_eq!(h.state().height, MIN_DRAWER_HEIGHT);

    // End clamps to max_drawer_height(800) = min(400, 800 - 320) = 400.
    h.rt.key(KeyEvent { key: Key::End, mods: Mods::default() });
    h.settle();
    assert_eq!(h.state().height, max_drawer_height(800.0));
    assert_eq!(h.state().height, 400.0);

    // Enter collapses (hides) the drawer.
    h.rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
    h.settle();
    assert_eq!(h.state().hidden_count, 1);

    // Side placement hides the horizontal resize handle.
    h.update(|s, _| s.placement = TerminalPlacement::Side);
    h.settle();
    assert!(h.by_role("separator", "Resize terminal drawer").is_none());
}

#[test]
fn find_bar_shows_match_count_steps_next_prev_and_escape_returns_focus() {
    let mut h = Harness::mount(FakeHost::new(), render, (900.0, 800.0), true);
    h.settle();
    assert!(h.by_key(TERMINAL_FIND_BAR_KEY).is_none());

    h.update(|s, tx| {
        s.find.open(&mut s.vt);
        s.find_edit.text = "alpha".to_owned();
        s.find.set_query("alpha".to_owned(), &mut s.vt);
        tx.focus(TERMINAL_FIND_INPUT_KEY, true);
    });
    h.settle();

    assert!(h.by_key(TERMINAL_FIND_BAR_KEY).is_some());
    assert_eq!(h.by_key(TERMINAL_FIND_COUNT_KEY).and_then(|n| n.info.text.clone()).as_deref(), Some("1 of 3"));

    assert!(h.click(TERMINAL_FIND_NEXT_KEY));
    h.settle();
    assert_eq!(h.by_key(TERMINAL_FIND_COUNT_KEY).and_then(|n| n.info.text.clone()).as_deref(), Some("2 of 3"));

    assert!(h.click(TERMINAL_FIND_PREV_KEY));
    h.settle();
    assert_eq!(h.by_key(TERMINAL_FIND_COUNT_KEY).and_then(|n| n.info.text.clone()).as_deref(), Some("1 of 3"));

    // Escape in the find input closes find and returns focus to the terminal input.
    h.focus(TERMINAL_FIND_INPUT_KEY);
    h.rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
    h.settle();
    assert!(h.by_key(TERMINAL_FIND_BAR_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some(TERMINAL_INPUT_KEY));

    // Close button also closes find and returns focus.
    h.update(|s, _| s.find.open(&mut s.vt));
    h.settle();
    assert!(h.click(TERMINAL_FIND_CLOSE_KEY));
    h.settle();
    assert!(h.by_key(TERMINAL_FIND_BAR_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some(TERMINAL_INPUT_KEY));
}

#[test]
fn prompt_marks_render_gutter_indicators_and_links_never_auto_open() {
    let mut h = Harness::mount(FakeHost::new(), render, (900.0, 800.0), true);
    h.settle();

    // Links in terminal output never auto-open.
    assert!(h.state().opened_links.is_empty());

    // Prompt marks render subtle gutter indicators on marked rows.
    assert!(h.by_key("terminal-mark-1-0").is_some(), "PromptStart mark on row 0");
    assert!(h.by_key("terminal-mark-1-2").is_some(), "CommandEnd mark on row 2");
}
