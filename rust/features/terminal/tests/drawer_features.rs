//! Behavioral tests for `terminal_drawer`: cursor blink, link hover/click, find bar
//! (search, next/prev, match count, Escape closes & returns focus), OSC 133 prompt marks,
//! the bottom drawer resize handle (drag + keyboard + min/max bounds + hidden in side mode), and
//! screens drawn in islands of their own.

use std::cell::Cell;

use aiden_feature_terminal::{
    DEFAULT_DRAWER_HEIGHT, MIN_DRAWER_HEIGHT, SplitDirection, TERMINAL_FIND_BAR_KEY, TERMINAL_FIND_CLOSE_KEY,
    TERMINAL_FIND_COUNT_KEY, TERMINAL_FIND_INPUT_KEY, TERMINAL_FIND_NEXT_KEY, TERMINAL_FIND_PREV_KEY,
    TERMINAL_INPUT_KEY, TERMINAL_RESIZE_HANDLE_KEY, TerminalColors, TerminalDrawerProps, TerminalFindProps,
    TerminalHost, TerminalPaneExtras, TerminalPaneView, TerminalPlacement, build_grid_rows, clamp_drawer_height,
    max_drawer_height,
    retained::{PaneDrawing, PaneIslands, TERMINAL_IME_KEY},
    terminal_drawer_with,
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
    scheme: Scheme,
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
    /// Draws the screen in an island and redraws only that when the program prints.
    islands: Option<PaneIslands>,
    /// What the program prints next, one entry a frame.
    printing: Vec<Vec<u8>>,
    revision: u64,
    ime_cell: Option<(u16, u16)>,
    views: Cell<u32>,
    more_tabs: usize,
}

impl FakeHost {
    fn new() -> Self {
        let mut vt = VtScreen::new(60, 8);
        vt.write_bytes(
            b"\x1b]133;A\x07$ echo https://example.com/docs\r\nhttps://example.com/docs\r\n\x1b]133;D;0\x07alpha one\r\nalpha two\r\nalpha three\r\n",
            0,
        );
        Self {
            scheme: Scheme::Dark,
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
            islands: None,
            printing: Vec::new(),
            revision: 0,
            ime_cell: None,
            more_tabs: 0,
            views: Cell::new(0),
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
    fn terminal_pane_drawing(&self, pane_id: usize) -> Option<PaneDrawing> {
        (pane_id == 1).then(|| PaneDrawing {
            view: pane_of(self),
            colors: terminal_colors(self.scheme),
            revision: self.revision,
        })
    }
}

/// Prints the next chunk and redraws what changed, as the app's poll does.
fn print_next(h: &mut FakeHost, _now: f64, tx: &mut Tx) -> bool {
    if h.printing.is_empty() {
        return false;
    }
    let bytes = h.printing.remove(0);
    h.vt.write_bytes(&bytes, 0);
    h.revision += 1;
    !h.islands.as_ref().is_some_and(|islands| islands.redraw(&[(1, h.revision)], tx))
}

fn terminal_colors(scheme: Scheme) -> TerminalColors {
    TerminalColors::from_cascade(Cascade::fallback(scheme))
}

fn pane_of(h: &FakeHost) -> TerminalPaneView {
    let (t, colors) = (Type::at(13.0, 12.0), terminal_colors(h.scheme));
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
    TerminalPaneView {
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
    }
}

fn render(h: &FakeHost, _cx: &mut Cx<FakeHost>) -> El {
    h.views.set(h.views.get() + 1);
    let p = Pal::from_cascade(Cascade::fallback(h.scheme));
    let t = Type::at(13.0, 12.0);
    let m = Motion::new(false);
    let props = TerminalDrawerProps {
        placement: h.placement,
        colors: terminal_colors(h.scheme),
        hide_shortcut: None,
        height: h.height,
        window_height: h.window_height,
        closing: false,
        can_open: true,
        split_direction: SplitDirection::Single,
        tabs: (1..=1 + h.more_tabs)
            .map(|id| (id, format!("Terminal {id}"), (id > 1).then(|| "npm run watch".to_owned())))
            .collect(),
        panes: vec![pane_of(h)],
        active_pane_id: Some(1),
        find: TerminalFindProps {
            open: h.find.open,
            edit: &h.find_edit,
            match_count_label: h.find.match_count_label(),
            has_matches: !h.find.matches.is_empty(),
        },
    };
    let extras = TerminalPaneExtras { islands: h.islands.as_ref(), ime_cell: h.ime_cell };
    col().w_full().h_full().child(terminal_drawer_with::<FakeHost>(props, extras, &p, &t, &m))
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

/// `overflow-x-auto` (terminal-drawer.tsx:585): with more tabs than fit, the row scrolls sideways and
/// none runs under the drawer's buttons.
#[test]
fn many_tabs_scroll_beside_the_drawers_buttons() {
    let mut h = Harness::mount(FakeHost { more_tabs: 9, ..FakeHost::new() }, render, (640.0, 800.0), true);
    h.settle();
    let rect = |h: &Harness<FakeHost>, key: &str| h.by_key(key).expect("a control").info.rect;
    let [row_x, _, row_w, _] = rect(&h, "terminal-tabs");
    let [buttons_x, ..] = rect(&h, "terminal-actions");
    assert!(row_x + row_w <= buttons_x + 4.0, "{} is under {buttons_x}", row_x + row_w);
    let last = "terminal-tab-10";
    assert!(rect(&h, last)[0] > buttons_x, "the last tab does not fit");
    h.update(|_, tx| tx.scroll_into_view(last));
    h.settle();
    let [x, _, w, _] = rect(&h, last);
    assert!(x >= row_x && x + w <= row_x + row_w, "the last tab is at {x}");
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

/// Two hosts printing the same thing: one draws its screen in an island, the other in the drawer.
fn printed(chunks: &[&str]) -> [Harness<FakeHost>; 2] {
    [true, false].map(|island| {
        let mut host = FakeHost::new();
        host.islands = island.then(PaneIslands::default);
        let mut h = Harness::mount(host, render, (900.0, 800.0), true);
        h.rt.poll = Some(print_next);
        h.settle();
        h.state().views.set(0);
        h.rt.state.printing = chunks.iter().map(|c| c.as_bytes().to_vec()).collect();
        h.advance(40.0 * chunks.len() as f64);
        h
    })
}

fn output(h: &Harness<FakeHost>) -> String {
    h.by_role("log", "Terminal output").and_then(|n| n.info.text).unwrap_or_default()
}

fn marks(h: &Harness<FakeHost>) -> Vec<(String, [f32; 4])> {
    let mark = |e: &rune::ElementInfo| e.key.as_deref().is_some_and(|k| k.starts_with("terminal-mark-1-"));
    h.elements().into_iter().filter(mark).map(|e| (e.key.unwrap_or_default(), e.rect)).collect()
}

/// rust-only: a program that prints redraws its own screen, scrollback and prompt marks, and the
/// result is what the whole drawer would have drawn.
#[test]
fn printed_lines_redraw_the_screen_alone_and_look_the_same() {
    let _verify = rune::memo::verify::guard_region_verify(rune::memo::MemoVerifyMode::WARN);
    let mut chunks: Vec<String> = (0..20).map(|i| format!("line {i}\r\n")).collect();
    chunks.push("\x1b]133;D;1\x07\x1b]133;A\x07$ next".to_owned());
    let chunks: Vec<&str> = chunks.iter().map(String::as_str).collect();
    let [mut island, mut drawer] = printed(&chunks);

    let stats = island.rt.retained_stats();
    assert_eq!(island.state().views.get(), 0, "no line ran the whole view: {stats:?}");
    assert_eq!((stats.splices, stats.fallbacks), (21, 0), "{stats:?}");
    assert_eq!(drawer.state().views.get(), 21, "without the island each did");
    assert_eq!(island.rt.verify_retained_regions(), Vec::<String>::new());

    assert!(output(&island).contains("$ next") && !output(&island).contains("line 3"), "{}", output(&island));
    assert_eq!(output(&island), output(&drawer));
    assert!(!marks(&island).is_empty(), "the failed command is marked");
    assert_eq!(marks(&island), marks(&drawer));
    // The reader scrolls back, which the island shows as well.
    for h in [&mut island, &mut drawer] {
        h.update(|s, _| assert!(s.vt.scroll_to_top()));
    }
    assert!(output(&island).contains("alpha one"), "{}", output(&island));
    assert_eq!(output(&island), output(&drawer));
    let (Some(island), Some(drawer)) = (island.snap(), drawer.snap()) else { return };
    assert!(island.rgba == drawer.rgba, "the island's pixels differ from the drawer's");
}

/// rust-only: a screen that is not in an island yet, or no longer, takes the whole view, and one
/// that did not change asks for nothing.
#[test]
fn only_a_mounted_screen_is_redrawn_alone() {
    let islands = PaneIslands::default();
    let mut host = FakeHost::new();
    host.islands = Some(islands);
    let mut h = Harness::mount(host, render, (900.0, 800.0), true);
    h.settle();
    let redraw = |h: &mut Harness<FakeHost>, shown: &[(usize, u64)]| {
        let mut alone = false;
        h.rt.update(|s, tx| {
            alone = s.islands.as_ref().is_some_and(|islands| islands.redraw(shown, tx));
            let asked = tx.cold().map_or(0, |cold| cold.retained_invalidations.len());
            s.hidden_count = asked;
        });
        (alone, h.state().hidden_count)
    };
    assert_eq!(redraw(&mut h, &[(1, 0)]), (true, 0), "revision 0 is on screen");
    assert_eq!(redraw(&mut h, &[(1, 1)]), (true, 1));
    assert_eq!(redraw(&mut h, &[(1, 1), (2, 0)]), (false, 0), "pane 2 was never drawn");
    h.update(|s, _| {
        if let Some(islands) = &s.islands {
            islands.retain(|id| id != 1);
        }
        s.islands = None;
    });
    h.update(|s, _| s.islands = Some(PaneIslands::default()));
    assert_eq!(redraw(&mut h, &[(1, 0)]), (true, 0), "mounted again");
}

/// rust-only: the input method composes over the cursor's cell and stays out of the island, so
/// what a program prints under it still redraws alone.
#[test]
fn the_input_method_composes_over_the_cursor() {
    let mut host = FakeHost::new();
    host.islands = Some(PaneIslands::default());
    host.ime_cell = Some((3, 2));
    let mut h = Harness::mount(host, render, (900.0, 800.0), true);
    h.rt.poll = Some(print_next);
    h.settle();
    h.focus(TERMINAL_INPUT_KEY);
    let screen = h.by_key("terminal-screen-1").expect("screen").info.rect;
    let area = h.rt.ime_area().expect("the terminal takes composed text");
    let caret = h.by_key(TERMINAL_IME_KEY).expect("caret").info.rect;
    let (cell_w, cell_h) = (caret[2], caret[3]);
    assert!((area[0] - (screen[0] + 3.0 * cell_w)).abs() < 1.0, "{area:?} in {screen:?}");
    assert!((area[1] - (screen[1] + 2.0 * cell_h)).abs() < 1.0, "{area:?} in {screen:?}");
    assert_eq!(h.rt.ime_purpose(), rune::ImePurpose::Terminal);

    let (views, before) = (h.state().views.get(), h.rt.retained_stats());
    h.rt.state.printing = vec![b"more\r\n".to_vec()];
    h.advance(50.0);
    let after = h.rt.retained_stats();
    assert_eq!((h.state().views.get(), after.splices), (views, before.splices + 1), "{after:?}");
    h.update(|s, _| s.ime_cell = None);
    assert_eq!(h.rt.ime_area(), None);
}

/// How far apart two colours are, by their widest channel.
fn apart(pixel: &[u8], [r, g, b]: [u8; 3]) -> u8 {
    pixel[0].abs_diff(r).max(pixel[1].abs_diff(g)).max(pixel[2].abs_diff(b))
}

/// The colour in the middle of the first printed cell, or `None` where no picture can be drawn.
fn first_cell(h: &mut Harness<FakeHost>) -> Option<[u8; 3]> {
    let screen = h.by_key("terminal-screen-1").map(|screen| screen.info.rect);
    assert!(screen.is_some(), "the pane has a screen");
    let [x, y, _, _] = screen?;
    let snap = h.snap()?;
    let left = (x + 1.5 * aiden_feature_terminal::DEFAULT_CELL_W) as usize;
    let top = (y + 0.5 * aiden_feature_terminal::DEFAULT_CELL_H) as usize;
    let at = (top * snap.width as usize + left) * 4;
    Some([snap.rgba[at], snap.rgba[at + 1], snap.rgba[at + 2]])
}

/// Output without a colour of its own is drawn in `--terminal-foreground`, also after the theme
/// changed under an open terminal (terminal-drawer.tsx:107 hands xterm that `foreground`; its values
/// are those of styles.css:215 and :307).
#[test]
fn plain_output_is_drawn_in_the_themes_foreground() {
    for islands in [false, true] {
        let mut host = FakeHost::new();
        // Solid cells: letters are thinner than a pixel and never reach their full colour.
        host.vt = VtScreen::new(60, 8);
        host.vt.write_bytes("\u{2588}\u{2588}\u{2588}\u{2588}\r\n".as_bytes(), 0);
        host.cursor_on = false;
        host.scheme = Scheme::Light;
        host.islands = islands.then(PaneIslands::default);
        let mut h = Harness::mount(host, render, (900.0, 800.0), false);
        h.settle();
        let (light, dark) = ((Scheme::Light, [0x3d, 0x3f, 0x41]), (Scheme::Dark, [0xd1, 0xd4, 0xda]));
        for (scheme, foreground) in [light, dark, light] {
            h.update(|s, _| s.scheme = scheme);
            h.settle();
            let Some(drawn) = first_cell(&mut h) else { return };
            assert!(apart(&drawn, foreground) <= 2, "{scheme:?}, islands {islands}: {drawn:?}, not {foreground:?}");
        }
    }
}
