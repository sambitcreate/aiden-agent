//! port-of: renderer/design/design-app-logs.test.tsx

use std::rc::Rc;

use aiden_design_core::design_app::{DesignAppPhase, DesignAppSource, DesignAppStatus, FrameworkId};
use aiden_feature_design_mode::app_chrome::app_logs::{
    DESIGN_APP_LOGS_KEEP, DesignAppLogsState, LOG_NOTE_SKIPPED, LOGS_OUTPUT_KEY, LogDrawerKind, LogsDrawerHandlers,
    design_app_logs_drawer_view,
};
use aiden_feature_design_mode::app_chrome::types::{DesignAppLogs, DesignAppLogsQuery, DesignPane, DesignPaneState};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::{EscapeKey, LayerStack};
use aiden_ui::presence::ExitAnimation;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Key, KeyEvent, col};

const KIB: usize = 1024;

fn running_status(app_root: &str) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: "ws".to_owned(),
        app_root: app_root.to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: Some(FrameworkId::Vite),
        framework_label: "Vite".to_owned(),
        manager: None,
        script: None,
        phase: DesignAppPhase::Running,
        since: 1,
        origin: Some("http://127.0.0.1:5173".to_owned()),
        port: Some(5173),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 1,
    }
}

fn log_read(run: &str, text: &str, from: usize, next: usize, end: usize, truncated: bool) -> DesignAppLogs {
    DesignAppLogs { run: Some(run.to_owned()), text: text.to_owned(), from, next, end, truncated }
}

type LogResponder = Box<dyn FnMut(&DesignAppLogsQuery) -> DesignAppLogs>;

struct ScriptedLogs {
    reads: Vec<(DesignAppLogsQuery, f64)>,
    responder: LogResponder,
}

impl ScriptedLogs {
    fn from_vec(responses: Vec<DesignAppLogs>) -> Self {
        let mut idx = 0usize;
        Self {
            reads: Vec::new(),
            responder: Box::new(move |_| {
                let item = responses[idx.min(responses.len() - 1)].clone();
                idx += 1;
                item
            }),
        }
    }

    fn from_fn(f: impl FnMut(&DesignAppLogsQuery) -> DesignAppLogs + 'static) -> Self {
        Self { reads: Vec::new(), responder: Box::new(f) }
    }

    fn call(&mut self, query: DesignAppLogsQuery, now_ms: f64) -> DesignAppLogs {
        let ans = (self.responder)(&query);
        self.reads.push((query, now_ms));
        ans
    }
}

struct LiveLogServer {
    run: String,
    text: String,
    reads: Vec<(DesignAppLogsQuery, f64)>,
}

impl LiveLogServer {
    fn new(initial: &str) -> Self {
        Self { run: "r1".to_owned(), text: initial.to_owned(), reads: Vec::new() }
    }

    fn read(&mut self, asked: DesignAppLogsQuery, now_ms: f64) -> DesignAppLogs {
        self.reads.push((asked.clone(), now_ms));
        let other_run = asked.run.as_deref().is_some_and(|r| r != self.run);
        let from = if other_run || asked.after > self.text.len() { 0 } else { asked.after };
        let next = self.text.len().min(from + 64 * KIB);
        log_read(&self.run, &self.text[from..next], from, next, self.text.len(), other_run)
    }
}

fn repeat_lines(letter: char, bytes: usize) -> String {
    let line = format!("{}\n", std::iter::repeat_n(letter, 99).collect::<String>());
    let count = bytes.div_ceil(100);
    line.repeat(count)
}

struct LogsHarnessState {
    logs: DesignAppLogsState,
    layers: LayerStack,
    apps: Vec<DesignAppStatus>,
    pane: DesignPaneState,
    reduced: bool,
    now_ms: f64,
    scripted: ScriptedLogs,
}

impl LogsHarnessState {
    fn new(
        initial_open: Option<&str>,
        poll_ms: u64,
        pane: DesignPaneState,
        reduced: bool,
        scripted: ScriptedLogs,
    ) -> Self {
        let mut layers = LayerStack::new();
        let mut logs = DesignAppLogsState::new(poll_ms);
        if let Some(root) = initial_open {
            logs.open_for(root, LogDrawerKind::App, Some("chip-btn"), &mut layers, reduced, 0.0);
        }
        Self { logs, layers, apps: vec![running_status(".")], pane, reduced, now_ms: 0.0, scripted }
    }

    fn target_app(&self) -> Option<&DesignAppStatus> {
        let target = self.logs.shown.as_ref()?;
        self.apps.iter().find(|a| a.app_root == target.app_root)
    }

    fn step_poll(&mut self) -> bool {
        let gone = self.target_app().is_none();
        if !self.logs.poll_due(self.pane, gone, self.now_ms) {
            return false;
        }
        let query = self.logs.next_query();
        let answer = self.scripted.call(query, self.now_ms);
        self.logs.apply_read(answer, self.now_ms);
        true
    }

    fn drain_immediate(&mut self, max_steps: usize) {
        for _ in 0..max_steps {
            if !self.step_poll() {
                break;
            }
        }
    }

    fn advance_time(&mut self, ms: f64) {
        self.now_ms += ms;
        self.drain_immediate(32);
    }
}

fn logs_view(s: &LogsHarnessState, _cx: &mut Cx<LogsHarnessState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    let handlers = LogsDrawerHandlers {
        on_close: Rc::new(|st: &mut LogsHarnessState, tx: &mut rune::Tx| {
            let anims =
                if st.reduced { Vec::new() } else { vec![ExitAnimation { id: 1, end_ms: 120.0, local_ms: 0.0 }] };
            st.logs.close(&mut st.layers, &anims, st.reduced, st.now_ms);
            return_closing_focus(Some("chip-btn"), &ClosingFocus::default(), true, tx);
        }),
        on_jump: Rc::new(|st: &mut LogsHarnessState, _| st.logs.jump_to_latest()),
    };

    let mut root = col()
        .w_full()
        .h_full()
        .fill(p.window_base)
        .on_key(|st: &mut LogsHarnessState, ev: &KeyEvent, tx: &mut rune::Tx| {
            if ev.key == Key::Escape {
                let anims =
                    if st.reduced { Vec::new() } else { vec![ExitAnimation { id: 1, end_ms: 120.0, local_ms: 0.0 }] };
                return st.logs.handle_escape(&mut st.layers, EscapeKey::ESCAPE, &anims, st.reduced, st.now_ms, tx);
            }
            false
        })
        .child(
            Button::<LogsHarnessState>::new("chip-btn", "Chip")
                .variant(Variant::Bar)
                .size(Size::Small)
                .on_press(|st, tx| {
                    st.logs.open_for(".", LogDrawerKind::App, Some("chip-btn"), &mut st.layers, st.reduced, st.now_ms);
                    tx.focus(LOGS_OUTPUT_KEY, true);
                })
                .build(&p, &t),
        );
    if let Some(drawer) = design_app_logs_drawer_view(&s.logs, s.target_app(), None, handlers, &p, &t) {
        root = root.child(drawer);
    }
    root
}

fn mount_logs(scripted: ScriptedLogs, poll_ms: u64) -> Harness<LogsHarnessState> {
    let mut h = Harness::mount(
        LogsHarnessState::new(Some("."), poll_ms, DesignPaneState::default(), true, scripted),
        logs_view,
        (800.0, 500.0),
        false,
    );
    h.focus(LOGS_OUTPUT_KEY);
    h.update(|s, _| s.drain_immediate(32));
    h
}

fn a11y_node_by_key<'a>(tree: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if tree.get("key").and_then(serde_json::Value::as_str) == Some(key) {
        return Some(tree);
    }
    for child in tree.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
        if let Some(found) = a11y_node_by_key(child, key) {
            return Some(found);
        }
    }
    None
}

// ── Reading (B-B2) ──

/// ts: opening probes with after 0; a run of 100 KiB keeps the probe's text and continues from its next
#[test]
fn opening_probes_with_after_0_and_100kib_run_keeps_probe_text() {
    let h = mount_logs(
        ScriptedLogs::from_vec(vec![
            log_read("r1", "hello\n", 0, 6, 100 * KIB, false),
            log_read("r1", "world\n", 6, 12, 12, false),
        ]),
        60_000,
    );
    assert_eq!(h.state().logs.output_text(), "hello\nworld\n");
    assert_eq!(h.state().scripted.reads[0].0, DesignAppLogsQuery { run: None, after: 0 });
    assert_eq!(h.state().scripted.reads[1].0, DesignAppLogsQuery { run: Some("r1".to_owned()), after: 6 });
    assert!(!h.state().logs.output_text().contains("Earlier output was dropped"));
}

/// ts: a run of 1 MiB drops the probe's text, shows Earlier output was dropped, and reads from end − 256 KiB
#[test]
fn run_of_1mib_drops_probe_text_shows_dropped_and_reads_from_end_minus_256kib() {
    let end = 1024 * KIB;
    let h = mount_logs(
        ScriptedLogs::from_vec(vec![
            log_read("r1", "PROBE\n", 0, 6, end, false),
            log_read("r1", "tail\n", end - DESIGN_APP_LOGS_KEEP, end, end, false),
        ]),
        60_000,
    );
    assert_eq!(h.state().logs.output_text(), "Earlier output was droppedtail\n");
    assert_eq!(
        h.state().scripted.reads[1].0,
        DesignAppLogsQuery { run: Some("r1".to_owned()), after: end - 256 * KIB }
    );
}

/// ts: while next is below end the next read is sent at once; a read that doesn't advance waits for the poll
#[test]
fn while_next_below_end_next_read_sent_at_once_stalled_read_waits_for_poll() {
    let mut h = mount_logs(
        ScriptedLogs::from_vec(vec![log_read("r1", "a\n", 0, 2, 100, false), log_read("r1", "", 2, 2, 100, false)]),
        60_000,
    );
    assert_eq!(h.state().scripted.reads.len(), 2);
    h.update(|s, _| s.advance_time(100.0));
    assert_eq!(h.state().scripted.reads.len(), 2, "no read until the next poll");
}

/// ts: then it polls with run and next
#[test]
fn then_it_polls_with_run_and_next() {
    let mut h = mount_logs(
        ScriptedLogs::from_vec(vec![log_read("r1", "a\n", 0, 2, 2, false), log_read("r1", "", 2, 2, 2, false)]),
        20,
    );
    for _ in 0..3 {
        h.update(|s, _| s.advance_time(20.0));
    }
    assert!(h.state().scripted.reads.len() >= 4);
    for (asked, _) in &h.state().scripted.reads[1..] {
        assert_eq!(*asked, DesignAppLogsQuery { run: Some("r1".to_owned()), after: 2 });
    }
}

/// ts: a response for another run adds a New run line and continues from it
#[test]
fn response_for_another_run_adds_new_run_line_and_continues() {
    let mut h = mount_logs(
        ScriptedLogs::from_vec(vec![
            log_read("r1", "old\n", 0, 4, 4, false),
            log_read("r2", "fresh\n", 0, 6, 6, true),
            log_read("r2", "", 6, 6, 6, false),
        ]),
        20,
    );
    h.update(|s, _| s.advance_time(20.0));
    h.update(|s, _| s.advance_time(20.0));
    assert_eq!(h.state().logs.output_text(), "old\nNew runfresh\n");
    assert!(h.state().scripted.reads.len() >= 3);
    assert_eq!(h.state().scripted.reads[2].0, DesignAppLogsQuery { run: Some("r2".to_owned()), after: 6 });
}

/// ts: truncated adds an Earlier output was dropped line
#[test]
fn truncated_adds_earlier_output_was_dropped_line() {
    let mut h = mount_logs(
        ScriptedLogs::from_vec(vec![log_read("r1", "a\n", 0, 2, 2, false), log_read("r1", "b\n", 50, 52, 52, true)]),
        20,
    );
    h.update(|s, _| s.advance_time(20.0));
    assert!(h.state().logs.output_text().starts_with("a\nEarlier output was droppedb\n"));
}

/// ts: past 256 KiB the oldest chunks go, the first kept chunk starts at a line, and one dropped line stays on top
#[test]
fn past_256kib_oldest_chunks_go_first_kept_starts_at_line_and_one_dropped_stays() {
    let chunk = |head: &str, ch: char| format!("{head}\n{}", format!("{}\n", ch.to_string().repeat(99)).repeat(1000));
    let first = chunk("first", 'a');
    let second = chunk("partial", 'b');
    let third = chunk("third", 'c');
    let total = first.len() + second.len() + third.len();
    assert!(first.len() + second.len() <= DESIGN_APP_LOGS_KEEP && total > DESIGN_APP_LOGS_KEEP);

    let mut h = mount_logs(
        ScriptedLogs::from_vec(vec![
            log_read("r1", &first, 0, first.len(), first.len(), false),
            log_read("r1", &second, first.len(), first.len() + second.len(), first.len() + second.len(), false),
            log_read("r1", &third, first.len() + second.len(), total, total, false),
            log_read("r1", "", total, total, total, false),
        ]),
        10,
    );
    for _ in 0..3 {
        h.update(|s, _| s.advance_time(10.0));
    }
    let text = h.state().logs.output_text();
    assert!(text.ends_with(&third));
    assert_eq!(text.matches("Earlier output was dropped").count(), 1, "one dropped line");
    assert!(text.starts_with("Earlier output was dropped"), "on top");
    assert!(!text.contains("first"), "the oldest chunk went");
    assert!(!text.contains("partial"), "the first kept chunk lost its text up to its first line break");
    assert!(text.starts_with(&format!("Earlier output was dropped{}", "b".repeat(10))));
    assert!(text.len() - "Earlier output was dropped".len() <= DESIGN_APP_LOGS_KEEP);
}

/// ts: the 256 KiB the drawer keeps are UTF-8 bytes, not characters
#[test]
fn kept_256kib_are_utf8_bytes_not_characters() {
    let chunk = |head: &str, ch: char| format!("{head}\n{}", format!("{}\n", ch.to_string().repeat(99)).repeat(500));
    let first = chunk("first", '€');
    let second = chunk("second", '₩');
    assert!(first.chars().count() + second.chars().count() < DESIGN_APP_LOGS_KEEP);
    assert!(first.len() + second.len() > DESIGN_APP_LOGS_KEEP);

    let mut h = mount_logs(
        ScriptedLogs::from_vec(vec![
            log_read("r1", &first, 0, first.len(), first.len(), false),
            log_read("r1", &second, first.len(), first.len() + second.len(), first.len() + second.len(), false),
            log_read(
                "r1",
                "",
                first.len() + second.len(),
                first.len() + second.len(),
                first.len() + second.len(),
                false,
            ),
        ]),
        10,
    );
    h.update(|s, _| s.advance_time(10.0));
    let body = &second[second.find('\n').expect("newline") + 1..];
    let text = h.state().logs.output_text();
    assert!(text.ends_with(body));
    assert!(!text.contains("first"));
    assert!(text.starts_with("Earlier output was dropped"));
    assert!(text["Earlier output was dropped".len()..].len() <= DESIGN_APP_LOGS_KEEP);
}

/// ts: after the first read, a log that grew is caught up with 64 KiB reads sent back to back, not one a poll
#[test]
fn after_first_read_grown_log_catches_up_with_back_to_back_64kib_reads() {
    let mut logs = DesignAppLogsState::new(400);
    let mut layers = LayerStack::new();
    let mut server = LiveLogServer::new("start\n");
    let pane = DesignPaneState::default();
    logs.open_for(".", LogDrawerKind::App, None, &mut layers, true, 0.0);

    let ans = server.read(logs.next_query(), 0.0);
    logs.apply_read(ans, 0.0);
    assert_eq!(logs.output_text(), "start\n");

    server.text.push_str(&repeat_lines('a', 200 * KIB));
    let mut now = 400.0;
    while logs.poll_due(pane, false, now) {
        let ans = server.read(logs.next_query(), now);
        let again = logs.apply_read(ans, now);
        if !again {
            break;
        }
        now += 1.0;
    }
    assert_eq!(logs.output_text().len(), server.text.len());
    let catch_up = &server.reads[1..];
    assert!(catch_up.len() >= 4, "at least four reads, saw {}", catch_up.len());
    for pair in catch_up.windows(2) {
        assert!(pair[1].1 - pair[0].1 < 200.0, "the next read went out without the 400 ms wait");
    }
}

/// ts: resumed after a pause more than 256 KiB behind, it drops what it held, says output was skipped, and reads from end − 256 KiB
#[test]
fn resumed_after_pause_over_256kib_behind_skips_and_jumps_to_tail() {
    let mut logs = DesignAppLogsState::new(20);
    let mut layers = LayerStack::new();
    let mut server = LiveLogServer::new("start\n");
    let visible = DesignPaneState::default();
    let hidden_pane = DesignPaneState { stacked: true, pane: DesignPane::Chat };
    logs.open_for(".", LogDrawerKind::App, None, &mut layers, true, 0.0);

    let ans = server.read(logs.next_query(), 0.0);
    logs.apply_read(ans, 0.0);
    assert_eq!(logs.output_text(), "start\n");

    // Paused while stacked on chat pane.
    assert!(!logs.poll_due(hidden_pane, false, 60.0));
    let paused = server.reads.len();
    server.text.push_str(&repeat_lines('b', 1024 * KIB));
    let end = server.text.len();

    // Resumed on canvas pane.
    let mut now = 60.0;
    while logs.poll_due(visible, false, now) {
        let ans = server.read(logs.next_query(), now);
        let again = logs.apply_read(ans, now);
        if !again {
            break;
        }
        now += 1.0;
    }
    let text = logs.output_text();
    assert!(text.ends_with(&server.text[server.text.len() - 1000..]));
    assert!(text.starts_with(LOG_NOTE_SKIPPED), "one line says output was skipped");
    assert!(!text.contains("start"), "what it held went");
    assert!(
        server.reads[paused..].iter().any(|(q, _)| q.after == end - DESIGN_APP_LOGS_KEEP),
        "it jumped to end − 256 KiB"
    );
    assert!(server.reads.len() - paused <= 8, "bounded reads");
    assert!(text.len() - LOG_NOTE_SKIPPED.len() <= DESIGN_APP_LOGS_KEEP);
}

/// ts: a new run longer than 256 KiB drops the old run's text, says output was skipped, and reads from its end − 256 KiB
#[test]
fn new_run_longer_than_256kib_drops_old_text_says_skipped_and_jumps() {
    let mut logs = DesignAppLogsState::new(20);
    let mut layers = LayerStack::new();
    let mut server = LiveLogServer::new("old run\n");
    let pane = DesignPaneState::default();
    logs.open_for(".", LogDrawerKind::App, None, &mut layers, true, 0.0);

    let ans = server.read(logs.next_query(), 0.0);
    logs.apply_read(ans, 0.0);
    assert_eq!(logs.output_text(), "old run\n");

    let before = server.reads.len();
    server.run = "r2".to_owned();
    server.text = repeat_lines('c', 1024 * KIB);
    let end = server.text.len();

    let mut now = 20.0;
    while logs.poll_due(pane, false, now) {
        let ans = server.read(logs.next_query(), now);
        let again = logs.apply_read(ans, now);
        if !again {
            break;
        }
        now += 1.0;
    }
    let text = logs.output_text();
    assert!(text.ends_with(&server.text[server.text.len() - 1000..]));
    assert!(text.starts_with(LOG_NOTE_SKIPPED));
    assert!(!text.contains("old run"));
    assert!(
        server.reads[before..]
            .iter()
            .any(|(q, _)| q.run.as_deref() == Some("r2") && q.after == end - DESIGN_APP_LOGS_KEEP)
    );
    assert!(server.reads.len() - before <= 8);
}

/// ts: the cleaner's carry starts over on a new run and on a truncated read, so an escape split across them hides nothing
#[test]
fn cleaners_carry_resets_on_new_run_and_truncated_read() {
    for second in [
        log_read("r2", "le\u{0007}visible\n", 0, 10, 10, true),
        log_read("r1", "le\u{0007}visible\n", 40, 50, 50, true),
    ] {
        let run = second.run.clone().unwrap_or_default();
        let next = second.next;
        let mut h = mount_logs(
            ScriptedLogs::from_vec(vec![
                log_read("r1", "a\u{001b}]0;tit", 0, 8, 8, false),
                second,
                log_read(&run, "", next, next, next, false),
            ]),
            20,
        );
        h.update(|s, _| s.advance_time(20.0));
        let text = h.state().logs.output_text();
        assert!(text.contains("visible"));
        assert!(text.contains(r"le\u{7}visible"), "expected visible from first byte, got {text:?}");
    }
}

/// ts: polling stops when the canvas isn't shown, when the app leaves the snapshot, and when the drawer closes
#[test]
fn polling_stops_when_canvas_hidden_app_gone_or_drawer_closed() {
    let mut h = Harness::mount(
        LogsHarnessState::new(
            Some("."),
            10,
            DesignPaneState { stacked: true, pane: DesignPane::Chat },
            true,
            ScriptedLogs::from_vec(vec![log_read("r1", "", 0, 0, 0, false)]),
        ),
        logs_view,
        (800.0, 500.0),
        false,
    );
    h.update(|s, _| s.advance_time(60.0));
    assert_eq!(h.state().scripted.reads.len(), 0, "stacked layout shows chat");

    h.update(|s, _| {
        s.pane = DesignPaneState { stacked: true, pane: DesignPane::Canvas };
        s.step_poll();
        s.advance_time(10.0);
    });
    assert!(h.state().scripted.reads.len() >= 2);

    // App leaves snapshot.
    h.update(|s, _| s.apps = vec![running_status("other")]);
    let after_gone = h.state().scripted.reads.len();
    h.update(|s, _| s.advance_time(60.0));
    assert_eq!(h.state().scripted.reads.len(), after_gone, "no reads for gone app");

    // Back again, then closed.
    h.update(|s, _| {
        s.apps = vec![running_status(".")];
        s.advance_time(20.0);
    });
    assert!(h.state().scripted.reads.len() > after_gone);

    let close = h.by_role("button", "Close logs").expect("Close logs");
    h.click_node(&close);
    let after_close = h.state().scripted.reads.len();
    h.update(|s, _| s.advance_time(60.0));
    assert_eq!(h.state().scripted.reads.len(), after_close, "no reads once closed");
}

/// ts: a hidden document with the canvas pane shown keeps polling (B-m1)
#[test]
fn hidden_document_with_canvas_pane_shown_keeps_polling() {
    let mut h = mount_logs(ScriptedLogs::from_vec(vec![log_read("r1", "", 0, 0, 0, false)]), 10);
    h.update(|s, _| {
        s.logs.document_hidden = true;
        for _ in 0..4 {
            s.advance_time(10.0);
        }
    });
    assert!(h.state().scripted.reads.len() >= 4);
}

// ── Text ──

/// ts: ANSI colour codes are gone and an OSC 52 sequence split across two reads leaves nothing
#[test]
fn ansi_colour_codes_stripped_and_split_osc52_leaves_nothing() {
    let mut h = mount_logs(
        ScriptedLogs::from_vec(vec![
            log_read("r1", "\u{001b}[31mred\u{001b}[0m\n\u{001b}]52;c;SGVsbG8", 0, 20, 20, false),
            log_read("r1", "=\u{0007}after\n", 20, 28, 28, false),
            log_read("r1", "", 28, 28, 28, false),
        ]),
        10,
    );
    h.update(|s, _| s.advance_time(10.0));
    assert_eq!(h.state().logs.output_text(), "red\nafter\n");
}

/// ts: an HTML string renders as text, not markup, and no link is made
#[test]
fn html_string_renders_as_text_not_markup_and_no_link_is_made() {
    let h = mount_logs(
        ScriptedLogs::from_vec(vec![log_read(
            "r1",
            "<b>bold</b> <img src=x onerror=alert(1)> https://example.com\n",
            0,
            60,
            60,
            false,
        )]),
        60_000,
    );
    assert!(h.state().logs.output_text().contains("<b>bold</b>"));
    assert!(h.all_by_role("link").is_empty(), "no links made");
    assert!(h.all_by_role("image").is_empty(), "no images rendered");
}

// ── Scrolling ──

/// ts: scrolled up, new output doesn't move the view and Jump to latest appears; pressing it scrolls to the end
#[test]
fn scrolled_up_new_output_does_not_move_view_and_jump_to_latest_scrolls_to_end() {
    let mut h = mount_logs(
        ScriptedLogs::from_fn({
            let mut first = true;
            move |asked| {
                if first {
                    first = false;
                    log_read("r1", "line\n", 0, 5, 5, false)
                } else {
                    log_read("r1", "more\n", asked.after, asked.after + 5, asked.after + 5, false)
                }
            }
        }),
        40,
    );
    h.update(|s, _| {
        s.logs.set_scroll_metrics(100.0, 1020.0);
        s.advance_time(40.0);
    });
    assert_eq!(h.state().logs.scroll_top, 1020.0);

    // Scrolled up.
    h.update(|s, _| s.logs.on_scroll(200.0));
    let jump = h.by_role("button", "Jump to latest").expect("Jump to latest button");
    h.update(|s, _| {
        s.logs.set_scroll_metrics(100.0, 1120.0);
        s.advance_time(40.0);
        s.advance_time(40.0);
    });
    assert_eq!(h.state().logs.scroll_top, 200.0, "new output leaves the view where the person put it");

    h.click_node(&jump);
    assert_eq!(h.state().logs.scroll_top, 1120.0);
    assert!(h.by_role("button", "Jump to latest").is_none());
}

// ── Keyboard ──

/// ts: Escape closes it through the layer stack and focus returns to the chip
#[test]
fn escape_closes_through_layer_stack_and_focus_returns_to_chip() {
    let mut h = mount_logs(ScriptedLogs::from_vec(vec![log_read("r1", "a\n", 0, 2, 2, false)]), 60_000);
    assert!(h.by_key(LOGS_OUTPUT_KEY).is_some());
    h.press("Escape");
    assert!(h.by_key(LOGS_OUTPUT_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some("chip-btn"), "focus returns to chip");
}

/// ts: the log region is focusable by keyboard, has focus when the drawer opens, and isn't announced
#[test]
fn log_region_is_focusable_has_focus_on_open_and_is_not_announced() {
    let h = mount_logs(ScriptedLogs::from_vec(vec![log_read("r1", "a\n", 0, 2, 2, false)]), 60_000);
    let log_el = h.by_key(LOGS_OUTPUT_KEY).expect("log region");
    assert_eq!(log_el.info.role, "log");
    assert_eq!(log_el.info.label.as_deref(), Some("Output of Vite · workspace folder"));
    assert_eq!(h.focused().as_deref(), Some(LOGS_OUTPUT_KEY), "focus is on the output");
    let a11y = h.a11y();
    let node = a11y_node_by_key(&a11y, LOGS_OUTPUT_KEY).expect("a11y log node");
    let live = node.get("live").and_then(serde_json::Value::as_str);
    assert!(live.is_none() || live == Some("off"), "not announced (live={live:?})");
}

/// ts: the header names the app and its state
#[test]
fn header_names_app_and_state() {
    let h = mount_logs(ScriptedLogs::from_vec(vec![log_read("r1", "", 0, 0, 0, false)]), 60_000);
    assert!(h.by_role("heading", "Logs: Vite · workspace folder").is_some());
    assert!(h.by_label("Running at 127.0.0.1:5173").is_some());
}

// ── Motion ──

/// ts: under Reduce Motion it is shown and removed without waiting
#[test]
fn under_reduce_motion_shown_and_removed_without_waiting() {
    let mut h = Harness::mount(
        LogsHarnessState::new(
            None,
            60_000,
            DesignPaneState::default(),
            true,
            ScriptedLogs::from_vec(vec![log_read("r1", "", 0, 0, 0, false)]),
        ),
        logs_view,
        (800.0, 500.0),
        false,
    );
    assert!(h.by_key(LOGS_OUTPUT_KEY).is_none());
    let chip = h.by_role("button", "Chip").expect("Chip");
    h.click_node(&chip);
    assert!(h.by_key(LOGS_OUTPUT_KEY).is_some(), "shown at once");
    let close = h.by_role("button", "Close logs").expect("Close logs");
    h.click_node(&close);
    assert!(h.by_key(LOGS_OUTPUT_KEY).is_none(), "removed at once");
}
