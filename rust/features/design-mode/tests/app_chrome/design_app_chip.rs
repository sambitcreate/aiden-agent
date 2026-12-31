//! port-of: renderer/design/design-app-chip.test.tsx

use std::collections::VecDeque;
use std::rc::Rc;

use aiden_design_core::design_app::{
    DesignAppCandidate, DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppsSnapshot,
    DesignAppsTarget, FrameworkId, MockRefusal, ToolchainProblem,
};
use aiden_design_core::element_chips::{ChipErrorOrigin, DesignChip};
use aiden_feature_design_mode::app_chrome::app_chip::{
    CHIP_MENU_KEY, CHIP_STATUS_KEY, CHIP_TRIGGER_KEY, ChipMenuCommand, ChipViewHandlers, DesignAppAction,
    DesignAppChipState, DesignAppsSnapshotCache, DesignBoardAction, design_app_chip_view, design_app_sheets_view,
};
use aiden_feature_design_mode::app_chrome::app_logs::LogDrawerKind;
use aiden_feature_design_mode::app_chrome::app_sheets::{
    ChooseSheetHandlers, ConnectSheetHandlers, DesignAppChooseSheetState,
};
use aiden_feature_design_mode::app_chrome::types::{
    DesignAppLogs, DesignAppLogsQuery, DesignAppRunningScan, DesignAppScaffoldResult, DesignAppsUiSnapshot,
    DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus, DesignMockOffer, DesignMockState, DesktopShell,
};
use aiden_feature_design_mode::canvas_core::design_board_client::DesignBoardClientCache;
use aiden_feature_design_mode::canvas_core::element_chip_store::ElementChipStore;
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::toast_view::toaster;
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::LayerStack;
use aiden_ui::motion::Motion;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col};

fn app_status(phase: DesignAppPhase) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: Some(FrameworkId::Vite),
        framework_label: "Vite".to_owned(),
        manager: None,
        script: None,
        phase,
        since: 1,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 1,
    }
}

fn running_app() -> DesignAppStatus {
    let mut s = app_status(DesignAppPhase::Running);
    s.origin = Some("http://127.0.0.1:5173".to_owned());
    s.port = Some(5173);
    s.revision = 4;
    s
}

fn attached_app() -> DesignAppStatus {
    let mut s = app_status(DesignAppPhase::Running);
    s.source = DesignAppSource::Attached;
    s.origin = Some("http://127.0.0.1:5173".to_owned());
    s.port = Some(5173);
    s.revision = 2;
    s
}

fn default_candidate() -> DesignAppCandidate {
    DesignAppCandidate {
        app_root: ".".to_owned(),
        framework: Some(FrameworkId::Vite),
        framework_label: "Vite".to_owned(),
        script: Some("dev".to_owned()),
        name: None,
        mock: None,
    }
}

fn ui_snapshot(apps: Vec<DesignAppStatus>) -> DesignAppsUiSnapshot {
    DesignAppsUiSnapshot::new(DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::Single,
        apps,
        candidates: vec![default_candidate()],
        chosen: Vec::new(),
    })
}

fn no_web_app(mock: Option<DesignMockState>) -> DesignAppsUiSnapshot {
    DesignAppsUiSnapshot::new(DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::None,
        apps: Vec::new(),
        candidates: Vec::new(),
        chosen: Vec::new(),
    })
    .with_mock(mock)
}

fn board_status_running() -> DesignBoardStatus {
    DesignBoardStatus {
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        framework: Some(FrameworkId::Vite),
        framework_label: Some("Vite".to_owned()),
        phase: DesignAppPhase::Running,
        since: 1,
        origin: Some("http://127.0.0.1:5174".to_owned()),
        port: Some(5174),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        runtime: DesignBoardRuntime::AppVite,
        revision: 2,
    }
}

#[derive(Default)]
struct ChipTestHost {
    status_reads: usize,
    action_calls: Vec<(String, String, String)>,
    board_calls: Vec<(String, String, String)>,
    scaffold_calls: Vec<(String, Option<String>)>,
    order_log: Vec<String>,
    logs_opened: Vec<String>,
    board_logs_opened: Vec<String>,
    flush_result: Option<bool>,
    action_answers: VecDeque<Result<DesignAppStatus, String>>,
    defer_actions: bool,
    board_answers: VecDeque<Result<DesignBoardStatus, String>>,
    choose_answers: VecDeque<Result<DesignAppStatus, String>>,
    scaffold_answers: VecDeque<Result<DesignAppScaffoldResult, String>>,
    defer_scaffold: bool,
    scaffold_focuses_not_now: bool,
    show_external_not_now: bool,
    log_response: Option<DesignAppLogs>,
    running_scan: Option<DesignAppRunningScan>,
}

struct ChipHarnessState {
    chip: DesignAppChipState,
    cache: DesignAppsSnapshotCache,
    board_cache: DesignBoardClientCache,
    layers: LayerStack,
    chip_store: ElementChipStore,
    host: ChipTestHost,
}

impl ChipHarnessState {
    fn new(design_live: bool, immediate: Option<DesignAppsUiSnapshot>) -> Self {
        let chip_store = ElementChipStore::new();
        let mut chip = DesignAppChipState::with_chip_store("chat-1", design_live, chip_store.clone());
        let mut cache = DesignAppsSnapshotCache::new();
        let mut host = ChipTestHost::default();
        if design_live {
            host.status_reads += 1;
            if let Some(snap) = immediate {
                let asked = cache.begin_read();
                let settled = cache.settle_read("chat-1", snap, asked);
                chip.apply_snapshot(settled);
            }
        }
        Self { chip, cache, board_cache: DesignBoardClientCache::new(), layers: LayerStack::new(), chip_store, host }
    }

    fn broadcast(&mut self, next: DesignAppsUiSnapshot) {
        if self.cache.on_broadcast(next.clone(), &self.chip.chat_id) {
            self.chip.apply_snapshot(next);
        }
    }

    fn broadcast_board(&mut self, next: DesignBoardSnapshot) {
        self.board_cache.on_broadcast(next);
        if let Some(cur) = self.board_cache.cached_for(&self.chip.chat_id).cloned() {
            self.chip.apply_board_snapshot(cur);
        }
    }
}

fn chip_view(s: &ChipHarnessState, _cx: &mut Cx<ChipHarnessState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    let m = Motion::new(true);

    let handlers = || ChipViewHandlers {
        on_toggle_menu: Rc::new(|st: &mut ChipHarnessState, by_keys: bool, tx: &mut rune::Tx| {
            if st.chip.menu.open {
                if let Some((kind, root)) = st.chip.close_menu(&mut st.layers, false, tx) {
                    match kind {
                        LogDrawerKind::App => st.host.logs_opened.push(root),
                        LogDrawerKind::Board => st.host.board_logs_opened.push(root),
                    }
                }
            } else {
                st.chip.open_menu(&mut st.layers, by_keys);
            }
        }),
        on_dismiss_menu: Rc::new(|st: &mut ChipHarnessState, tx: &mut rune::Tx| {
            if let Some((kind, root)) = st.chip.close_menu(&mut st.layers, false, tx) {
                match kind {
                    LogDrawerKind::App => st.host.logs_opened.push(root),
                    LogDrawerKind::Board => st.host.board_logs_opened.push(root),
                }
            }
        }),
        on_command: Rc::new(|st: &mut ChipHarnessState, cmd: ChipMenuCommand, tx: &mut rune::Tx| {
            let mut external_focus_taken = false;
            match cmd {
                ChipMenuCommand::AppAction { app_root, action } => {
                    let ch = match action {
                        DesignAppAction::Start | DesignAppAction::Connect => "designApp:start",
                        DesignAppAction::Stop | DesignAppAction::Disconnect => "designApp:stop",
                        DesignAppAction::Restart => "designApp:restart",
                        DesignAppAction::Retry => "designApp:retry",
                    };
                    st.host.action_calls.push((ch.to_owned(), st.chip.chat_id.clone(), app_root.clone()));
                    st.chip.begin_action(&app_root, action);
                    if !st.host.defer_actions
                        && let Some(ans) = st.host.action_answers.pop_front()
                    {
                        st.chip.settle_action(&app_root, ans);
                    }
                }
                ChipMenuCommand::AppFixWithAiden { app_root } => {
                    let log_resp = st.host.log_response.clone();
                    st.chip
                        .fix_with_aiden(&app_root, |_q: DesignAppLogsQuery| Some(log_resp.clone().unwrap_or_default()));
                }
                ChipMenuCommand::AppShowLogs { app_root } => {
                    st.chip.logs_for = Some((LogDrawerKind::App, app_root));
                }
                ChipMenuCommand::AppConnectAgain { app_root } => {
                    let read_id = st.chip.connect_sheet.open(&mut st.layers, Some(CHIP_TRIGGER_KEY), Some(app_root));
                    if let Some(scan) = st.host.running_scan.clone() {
                        st.chip.connect_sheet.finish_scan(read_id, Ok(scan));
                    }
                }
                ChipMenuCommand::BoardAction { app_root, action } => {
                    let ch = match action {
                        DesignBoardAction::Start => "designApp:boardStart",
                        DesignBoardAction::Stop => "designApp:boardStop",
                        DesignBoardAction::Restart => "designApp:boardRestart",
                        DesignBoardAction::Retry => "designApp:boardRetry",
                    };
                    let prev_phase = st
                        .chip
                        .board_snapshot
                        .as_ref()
                        .and_then(|bs| bs.boards.iter().find(|b| b.app_root == app_root))
                        .map_or(DesignAppPhase::Stopped, |b| b.phase);
                    st.host.board_calls.push((ch.to_owned(), st.chip.chat_id.clone(), app_root.clone()));
                    st.chip.begin_board_action(&app_root);
                    if let Some(ans) = st.host.board_answers.pop_front() {
                        st.chip.settle_board_action(&app_root, prev_phase, ans);
                    }
                }
                ChipMenuCommand::BoardFixWithAiden { app_root } => {
                    st.chip.fix_board_with_aiden(&app_root);
                }
                ChipMenuCommand::BoardShowLogs { app_root } => {
                    st.chip.logs_for = Some((LogDrawerKind::Board, app_root));
                }
                ChipMenuCommand::Scaffold => {
                    if st.chip.begin_scaffold() {
                        let flushed = match st.host.flush_result {
                            Some(ok) => {
                                st.host.order_log.push("flush".to_owned());
                                ok
                            }
                            None => true,
                        };
                        if !flushed {
                            st.chip.fail_scaffold_flush();
                        } else {
                            st.host.order_log.push("scaffold".to_owned());
                            st.host.scaffold_calls.push((st.chip.chat_id.clone(), st.chip.page_id.clone()));
                            if st.host.scaffold_focuses_not_now {
                                st.host.show_external_not_now = true;
                                tx.focus("scaffold-card-not-now", true);
                                external_focus_taken = true;
                            }
                            if !st.host.defer_scaffold
                                && let Some(ans) = st.host.scaffold_answers.pop_front()
                            {
                                st.chip.finish_scaffold(ans);
                            }
                        }
                    }
                }
                ChipMenuCommand::OpenChoose => {
                    st.chip.choose_sheet.open(&mut st.layers, Some(CHIP_TRIGGER_KEY));
                    external_focus_taken = true;
                }
                ChipMenuCommand::OpenConnect { filter_root } => {
                    let read_id = st.chip.connect_sheet.open(&mut st.layers, Some(CHIP_TRIGGER_KEY), filter_root);
                    if let Some(scan) = st.host.running_scan.clone() {
                        st.chip.connect_sheet.finish_scan(read_id, Ok(scan));
                    }
                    external_focus_taken = true;
                }
            }
            if let Some((kind, root)) = st.chip.close_menu(&mut st.layers, external_focus_taken, tx) {
                match kind {
                    LogDrawerKind::App => st.host.logs_opened.push(root),
                    LogDrawerKind::Board => st.host.board_logs_opened.push(root),
                }
            }
        }),
        choose_handlers: ChooseSheetHandlers {
            on_run: Rc::new(|st: &mut ChipHarnessState, app_root: &str, _| {
                st.chip.choose_sheet.close(&mut st.layers);
                if let Some(ans) = st.host.choose_answers.pop_front()
                    && let Some(outcome) = DesignAppChooseSheetState::settle_choose(app_root, ans)
                {
                    st.chip.handle_choose_outcome(outcome);
                }
            }),
            on_close: Rc::new(|st: &mut ChipHarnessState, tx: &mut rune::Tx| {
                st.chip.choose_sheet.close(&mut st.layers);
                return_closing_focus(Some(CHIP_TRIGGER_KEY), &ClosingFocus::default(), true, tx);
            }),
        },
        connect_handlers: ConnectSheetHandlers {
            on_connect: Rc::new(|_, _, _| {}),
            on_refresh: Rc::new(|_, _| {}),
            on_show_all: Rc::new(|st: &mut ChipHarnessState, _| st.chip.connect_sheet.show_all_servers()),
            on_close: Rc::new(|st: &mut ChipHarnessState, tx: &mut rune::Tx| {
                st.chip.connect_sheet.close(&mut st.layers);
                return_closing_focus(Some(CHIP_TRIGGER_KEY), &ClosingFocus::default(), true, tx);
            }),
        },
    };

    let mut root = col().w_full().h_full().fill(p.window_base);
    root = root.children(design_app_chip_view(&s.chip, handlers(), &p, &t));
    root = root.children(design_app_sheets_view(&s.chip, (800.0, 600.0), handlers(), &m, &p, &t));
    if s.host.show_external_not_now {
        root = root.child(
            Button::<ChipHarnessState>::new("scaffold-card-not-now", "Not now")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .build(&p, &t),
        );
    }
    root.child(toaster(&s.chip.toasts, 800.0, Rc::new(|_: &mut ChipHarnessState, _, _, _| {}), &m, &p, &t))
}

fn open_menu(h: &mut Harness<ChipHarnessState>) {
    h.focus(CHIP_TRIGGER_KEY);
    h.press("Enter");
    assert!(h.by_key(CHIP_MENU_KEY).is_some(), "menu opened");
}

fn close_menu(h: &mut Harness<ChipHarnessState>) {
    h.press("Escape");
    assert!(h.by_key(CHIP_MENU_KEY).is_none(), "menu closed");
}

fn menu_items(h: &Harness<ChipHarnessState>) -> Vec<String> {
    h.all_by_role("menuitem").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn choose_item(h: &mut Harness<ChipHarnessState>, name: &str, index: usize) {
    let matches: Vec<_> = h.all_by_role("menuitem").into_iter().filter(|n| n.name() == Some(name)).collect();
    let target = matches.get(index).expect("menuitem not found").clone();
    h.click_node(&target);
}

fn text_inside_key(h: &Harness<ChipHarnessState>, key: &str) -> String {
    let Some(root) = h.by_key(key) else {
        return String::new();
    };
    let prefix = root.info.path;
    h.elements()
        .into_iter()
        .filter(|e| e.path == prefix || e.path.starts_with(&format!("{prefix}/")))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn trigger_label(h: &Harness<ChipHarnessState>) -> String {
    h.by_key("design-app-chip-label").and_then(|n| n.info.text).unwrap_or_default()
}

fn trigger_aria(h: &Harness<ChipHarnessState>) -> String {
    h.by_key(CHIP_TRIGGER_KEY).and_then(|n| n.info.label).unwrap_or_default()
}

fn menu_text(h: &mut Harness<ChipHarnessState>) -> String {
    open_menu(h);
    let text = text_inside_key(h, CHIP_MENU_KEY);
    close_menu(h);
    text
}

fn items_inside_group(h: &Harness<ChipHarnessState>, group_name: &str) -> Vec<String> {
    let group = h.by_role("group", group_name).expect("group");
    let prefix = group.info.path;
    h.elements()
        .into_iter()
        .filter(|e| e.role == "menuitem" && e.path.starts_with(&format!("{prefix}/")))
        .filter_map(|e| e.label.or(e.text))
        .collect()
}

fn click_item_inside_group(h: &mut Harness<ChipHarnessState>, group_name: &str, item_name: &str) {
    let group = h.by_role("group", group_name).expect("group");
    let prefix = group.info.path;
    let item = h
        .elements()
        .into_iter()
        .find(|e| {
            e.role == "menuitem"
                && e.path.starts_with(&format!("{prefix}/"))
                && e.label.as_deref().or(e.text.as_deref()) == Some(item_name)
        })
        .expect("group menuitem");
    let [x, y, w, h_px] = item.rect;
    h.click_at(x + w / 2.0, y + h_px / 2.0);
}

// ── Visibility (B-M2) ──

/// ts: no chip and no read while designLive is off; no chip for target unavailable
#[test]
fn no_chip_and_no_read_when_design_live_off_or_target_unavailable() {
    let off = Harness::mount(ChipHarnessState::new(false, None), chip_view, (800.0, 600.0), false);
    assert!(off.by_role("group", "Live app").is_none());
    assert_eq!(off.state().host.status_reads, 0, "nothing read with flag off");

    let mut unavail = ui_snapshot(Vec::new());
    unavail.snapshot.target = DesignAppsTarget::Unavailable;
    unavail.snapshot.candidates.clear();
    let h = Harness::mount(ChipHarnessState::new(true, Some(unavail)), chip_view, (800.0, 600.0), false);
    assert!(h.by_role("status", "Reading the live app").is_none());
    assert!(h.by_role("group", "Live app").is_none());
}

/// ts: no chip when the read fails, as for a Bot's chat or a chat with no folder
#[test]
fn no_chip_when_read_fails() {
    let mut h = Harness::mount(ChipHarnessState::new(true, None), chip_view, (800.0, 600.0), false);
    h.update(|s, _| s.chip.fail_initial_read());
    assert!(h.by_role("status", "Reading the live app").is_none());
    assert!(h.by_role("group", "Live app").is_none());
}

/// ts: for target none, a Connect chip whose menu has only Connect running server…
#[test]
fn target_none_connect_chip_menu_has_only_connect_running_server() {
    let mut h = Harness::mount(ChipHarnessState::new(true, Some(no_web_app(None))), chip_view, (800.0, 600.0), false);
    assert_eq!(trigger_label(&h), "Connect");
    open_menu(&mut h);
    assert_eq!(menu_items(&h), vec!["Connect running server…"]);
}

/// ts: a skeleton chip on the first read only, then the label; a later broadcast updates the same chip
#[test]
fn skeleton_on_first_read_only_then_label_and_broadcast_updates_same_chip() {
    let mut h = Harness::mount(ChipHarnessState::new(true, None), chip_view, (800.0, 600.0), false);
    assert!(h.by_role("status", "Reading the live app").is_some());

    h.update(|s, _| {
        let asked = s.cache.begin_read();
        let settled = s.cache.settle_read("chat-1", ui_snapshot(vec![app_status(DesignAppPhase::Stopped)]), asked);
        s.chip.apply_snapshot(settled);
    });
    let trigger_path = h.by_key(CHIP_TRIGGER_KEY).expect("trigger").info.path;
    assert_eq!(trigger_label(&h), "Start");

    h.update(|s, _| s.broadcast(ui_snapshot(vec![running_app()])));
    assert_eq!(trigger_label(&h), "Vite · :5173");
    assert_eq!(h.by_key(CHIP_TRIGGER_KEY).expect("trigger").info.path, trigger_path, "the same element");

    // Remounted for the same chat with the shared cache: shows last snapshot immediately with no skeleton.
    let saved_cache = h.state().cache.clone();
    let mut remount = ChipHarnessState::new(false, None);
    remount.chip.design_live = true;
    remount.cache = saved_cache;
    remount.chip.hydrate_from_cache(&remount.cache, None);
    let h2 = Harness::mount(remount, chip_view, (800.0, 600.0), false);
    assert!(h2.by_role("status", "Reading the live app").is_none());
    assert_eq!(trigger_label(&h2), "Vite · :5173");
}

/// ts: a broadcast for another workspace leaves the chip alone
#[test]
fn broadcast_for_another_workspace_leaves_chip_alone() {
    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![app_status(DesignAppPhase::Stopped)]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    assert_eq!(trigger_label(&h), "Start");
    let mut other = ui_snapshot(vec![running_app()]);
    other.snapshot.workspace_id = "other".to_owned();
    h.update(|s, _| s.broadcast(other));
    assert_eq!(trigger_label(&h), "Start");
}

/// ts: a status read and a broadcast that race keep the higher revision of each app
#[test]
fn status_read_and_broadcast_race_keeps_higher_revision() {
    let mut run_5 = running_app();
    run_5.revision = 5;
    let mut stop_3 = app_status(DesignAppPhase::Stopped);
    stop_3.revision = 3;

    let mut stop_2 = app_status(DesignAppPhase::Stopped);
    stop_2.revision = 2;
    let mut run_4 = running_app();
    run_4.revision = 4;

    for (broadcasted, answered) in [(run_5, stop_3), (stop_2, run_4)] {
        let mut h = Harness::mount(ChipHarnessState::new(true, None), chip_view, (800.0, 600.0), false);
        h.update(|s, _| {
            let asked = s.cache.begin_read();
            s.cache.on_broadcast(ui_snapshot(vec![broadcasted]), "chat-1");
            let merged = s.cache.settle_read("chat-1", ui_snapshot(vec![answered]), asked);
            s.chip.apply_snapshot(merged);
        });
        assert_eq!(trigger_label(&h), "Vite · :5173");
    }
}

/// ts: a status read that a broadcast overtook keeps the broadcast's apps and choices, and an unraced read replaces the cache
#[test]
fn overtaken_read_keeps_broadcast_apps_and_choices_unraced_replaces_cache() {
    let mut docs = app_status(DesignAppPhase::Running);
    docs.app_root = "docs".to_owned();
    docs.framework = Some(FrameworkId::Astro);
    docs.framework_label = "Astro".to_owned();
    docs.origin = Some("http://127.0.0.1:4321".to_owned());
    docs.port = Some(4321);
    docs.revision = 3;

    let candidates = vec![
        default_candidate(),
        DesignAppCandidate {
            app_root: "docs".to_owned(),
            framework: Some(FrameworkId::Astro),
            framework_label: "Astro".to_owned(),
            script: Some("dev".to_owned()),
            name: None,
            mock: None,
        },
    ];
    let mut stop_2 = app_status(DesignAppPhase::Stopped);
    stop_2.revision = 2;
    let mut broadcasted = ui_snapshot(vec![stop_2, docs]);
    broadcasted.snapshot.target = DesignAppsTarget::Choose;
    broadcasted.snapshot.candidates = candidates;

    let mut h = Harness::mount(ChipHarnessState::new(true, None), chip_view, (800.0, 600.0), false);
    h.update(|s, _| {
        let asked = s.cache.begin_read();
        s.cache.on_broadcast(broadcasted, "chat-1");
        let merged = s.cache.settle_read("chat-1", ui_snapshot(vec![app_status(DesignAppPhase::Stopped)]), asked);
        s.chip.apply_snapshot(merged);
    });
    assert_eq!(trigger_label(&h), "2 apps");
    open_menu(&mut h);
    assert!(menu_items(&h).contains(&"Choose apps…".to_owned()));
    close_menu(&mut h);

    // Fresh unraced read replaces cache whole (docs removed).
    let mut fresh_stop = app_status(DesignAppPhase::Stopped);
    fresh_stop.revision = 4;
    h.update(|s, _| {
        let asked = s.cache.begin_read();
        let settled = s.cache.settle_read("chat-1", ui_snapshot(vec![fresh_stop]), asked);
        s.chip.apply_snapshot(settled);
    });
    assert_eq!(trigger_label(&h), "Start");
}

// ── Labels (D2) ──

/// ts: the label follows the snapshot
#[test]
fn label_follows_the_snapshot() {
    let mut attached_url = app_status(DesignAppPhase::Stopped);
    attached_url.source = DesignAppSource::Attached;
    attached_url.url = Some("http://localhost:4321".to_owned());

    let mut attached_no_url = app_status(DesignAppPhase::Stopped);
    attached_no_url.source = DesignAppSource::Attached;

    let mut unsaved = app_status(DesignAppPhase::Stopped);
    unsaved.problem = Some(DesignAppProblem::ChoiceNotSaved);

    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));

    let mut docs = app_status(DesignAppPhase::Stopped);
    docs.app_root = "docs".to_owned();

    let cases: Vec<(Vec<DesignAppStatus>, &str)> = vec![
        (vec![running_app()], "Vite · :5173"),
        (vec![app_status(DesignAppPhase::Starting)], "Starting…"),
        (vec![app_status(DesignAppPhase::Installing)], "Installing…"),
        (vec![app_status(DesignAppPhase::Consent)], "Waiting for approval"),
        (vec![crashed], "Crashed"),
        (vec![app_status(DesignAppPhase::Stopped)], "Start"),
        (vec![attached_url], "Connect"),
        (vec![attached_no_url], "Connect again"),
        (vec![unsaved], "Not running"),
        (vec![running_app(), docs], "2 apps"),
    ];

    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![app_status(DesignAppPhase::Stopped)]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    let mut rev = 100u64;
    for (mut apps, expected) in cases {
        rev += 1;
        for a in &mut apps {
            a.revision = rev;
        }
        h.update(|s, _| s.broadcast(ui_snapshot(apps)));
        assert_eq!(trigger_label(&h), expected);
    }
}

// ── The menu (D3) ──

/// ts: the trigger names the app and its state for screen readers, and Enter opens the menu
#[test]
fn trigger_names_app_and_state_and_enter_opens_menu() {
    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![running_app()]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    assert_eq!(trigger_aria(&h), "Live app: Vite, running at port 5173");
    open_menu(&mut h);
    assert!(text_inside_key(&h, CHIP_MENU_KEY).contains("Running at 127.0.0.1:5173"));
}

/// ts: the menu names the workspace's own folder as the workspace folder, never '.'
#[test]
fn menu_names_workspace_own_folder_as_workspace_folder() {
    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![running_app()]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    let text = menu_text(&mut h);
    assert!(text.contains("Vite · workspace folder"), "got:\n{text}");
    assert!(!text.contains("Vite · ."));
}

/// ts: a running app offers Stop, Restart and Show logs; Show logs opens the drawer for its root
#[test]
fn running_app_offers_stop_restart_show_logs() {
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![running_app()])));
    state.chip.has_show_logs = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert_eq!(menu_items(&h), vec!["Stop", "Restart", "Show logs", "Connect running server…"]);
    choose_item(&mut h, "Show logs", 0);
    assert_eq!(h.state().host.logs_opened, vec!["."]);
}

/// ts: a stopped app offers Start; an install failure offers Retry, which calls retry with its root
#[test]
fn stopped_app_offers_start_and_install_failure_offers_retry() {
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![app_status(DesignAppPhase::Stopped)])));
    let mut retrying = app_status(DesignAppPhase::Starting);
    retrying.revision = 20;
    state.host.action_answers.push_back(Ok(retrying));
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert_eq!(menu_items(&h)[0], "Start");
    close_menu(&mut h);

    let mut failed = app_status(DesignAppPhase::Stopped);
    failed.revision = 11;
    failed.problem = Some(DesignAppProblem::InstallFailed { exit_code: Some(1), tail: "npm ERR!".to_owned() });
    h.update(|s, _| s.broadcast(ui_snapshot(vec![failed])));
    open_menu(&mut h);
    assert!(menu_items(&h).contains(&"Retry".to_owned()));
    choose_item(&mut h, "Retry", 0);
    assert_eq!(h.state().host.action_calls, vec![("designApp:retry".to_owned(), "chat-1".to_owned(), ".".to_owned())]);
}

/// ts: Choose apps… is offered when the workspace has more than one web app
#[test]
fn choose_apps_offered_when_workspace_has_multiple_web_apps() {
    let mut snap = ui_snapshot(vec![running_app()]);
    snap.snapshot.candidates = vec![
        default_candidate(),
        DesignAppCandidate {
            app_root: "docs".to_owned(),
            framework: Some(FrameworkId::Astro),
            framework_label: "Astro".to_owned(),
            script: Some("dev".to_owned()),
            name: None,
            mock: None,
        },
    ];
    let mut h = Harness::mount(ChipHarnessState::new(true, Some(snap)), chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert!(menu_items(&h).contains(&"Choose apps…".to_owned()));
    choose_item(&mut h, "Choose apps…", 0);
    assert!(h.by_role("dialog", "Choose apps").is_some());
    assert!(h.by_role("button", "Run docs").is_some());
}

/// ts: a connected server offers Disconnect only: no Restart, Retry or Show logs
#[test]
fn connected_server_offers_disconnect_only() {
    let mut att = attached_app();
    att.origin = Some("http://[::1]:5173".to_owned());
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![att])));
    state.chip.has_show_logs = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert!(text_inside_key(&h, CHIP_MENU_KEY).contains("Connected to your server at [::1]:5173"));
    assert_eq!(menu_items(&h), vec!["Disconnect", "Connect running server…"]);
}

/// ts: a url root offers Connect, which calls start for it; a disconnected pick offers Connect again, which opens the Connect sheet for its root
#[test]
fn url_root_offers_connect_and_disconnected_pick_opens_connect_sheet_for_root() {
    let mut docs = app_status(DesignAppPhase::Stopped);
    docs.app_root = "docs".to_owned();
    docs.source = DesignAppSource::Attached;
    docs.url = Some("http://localhost:4321".to_owned());

    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![docs])));
    let mut consent = app_status(DesignAppPhase::Consent);
    consent.app_root = "docs".to_owned();
    consent.source = DesignAppSource::Attached;
    consent.revision = 2;
    state.host.action_answers.push_back(Ok(consent));
    state.host.running_scan =
        Some(DesignAppRunningScan { workspace_id: "ws".to_owned(), ok: true, incomplete: false, servers: Vec::new() });

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Connect", 0);
    assert_eq!(
        h.state().host.action_calls,
        vec![("designApp:start".to_owned(), "chat-1".to_owned(), "docs".to_owned())]
    );

    let mut web = app_status(DesignAppPhase::Stopped);
    web.app_root = "web".to_owned();
    web.source = DesignAppSource::Attached;
    web.revision = 50;
    h.update(|s, _| s.broadcast(ui_snapshot(vec![web])));
    open_menu(&mut h);
    choose_item(&mut h, "Connect again", 0);
    assert!(h.by_role("dialog", "Connect running server").is_some());
    assert!(text_inside_key(&h, "design-app-connect-sheet").contains("No server of yours is running for web."));
}

/// ts: a problem shows its fixed message in the menu, never the server's output
#[test]
fn problem_shows_fixed_message_in_menu_never_server_output() {
    let mut st = app_status(DesignAppPhase::Stopped);
    st.problem = Some(DesignAppProblem::NotReady { tail: "SECRET-LOOKING-TAIL".to_owned() });
    let mut h =
        Harness::mount(ChipHarnessState::new(true, Some(ui_snapshot(vec![st]))), chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    let text = text_inside_key(&h, CHIP_MENU_KEY);
    assert!(text.contains("The app's dev server didn't start listening in time, so Aiden stopped it."));
    assert!(menu_items(&h).contains(&"Retry".to_owned()));
    assert!(!text.contains("SECRET-LOOKING-TAIL"));
}

/// ts: 3d: a design app's install that failed on the network names the network hint; another app's doesn't
#[test]
fn design_app_install_network_failure_names_hint_other_app_does_not() {
    let failed = DesignAppProblem::InstallFailed { exit_code: Some(1), tail: "npm ERR! code ECONNREFUSED".to_owned() };
    let mut mock_app = app_status(DesignAppPhase::Stopped);
    mock_app.app_root = "design-app".to_owned();
    mock_app.mock = Some(true);
    mock_app.problem = Some(failed.clone());
    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![mock_app]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    open_menu(&mut h);
    let text = text_inside_key(&h, CHIP_MENU_KEY);
    assert!(text.contains(
        "Installing the app's dependencies failed (exit code 1). The design app's install needs the npm registry."
    ));
    assert!(menu_items(&h).contains(&"Retry".to_owned()));
    assert!(!text.contains("ECONNREFUSED"));
    close_menu(&mut h);

    let mut plain = app_status(DesignAppPhase::Stopped);
    plain.revision = 30;
    plain.problem = Some(failed);
    h.update(|s, _| s.broadcast(ui_snapshot(vec![plain])));
    let plain_text = menu_text(&mut h);
    assert!(plain_text.contains("Installing the app's dependencies failed (exit code 1)."));
    assert!(!plain_text.contains("needs the npm registry"));
}

// ── The instant rule (B-M1) ──

/// ts: Start shows Starting… before the invoke answers, and the answer replaces it
#[test]
fn start_shows_starting_optimistically_and_answer_replaces_it() {
    let mut st = app_status(DesignAppPhase::Stopped);
    st.revision = 2;
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![st])));
    state.host.defer_actions = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Start", 0);
    assert_eq!(trigger_label(&h), "Starting…");

    let mut consent = app_status(DesignAppPhase::Consent);
    consent.revision = 3;
    h.update(|s, _| s.chip.settle_action(".", Ok(consent)));
    assert_eq!(trigger_label(&h), "Waiting for approval");
}

/// ts: a refusal rolls back and shows the problem in the menu, with no toast
#[test]
fn refusal_rolls_back_and_shows_problem_in_menu_with_no_toast() {
    let mut st = app_status(DesignAppPhase::Stopped);
    st.revision = 2;
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![st])));
    let mut refused = app_status(DesignAppPhase::Stopped);
    refused.revision = 2;
    refused.problem = Some(DesignAppProblem::JobLimit);
    state.host.action_answers.push_back(Ok(refused));

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Start", 0);
    assert_eq!(trigger_label(&h), "Start");
    let message = "Design mode already runs 8 apps. Stop one, then try again.";
    assert!(h.state().chip.toast_titles().is_empty(), "no toast");
    assert!(menu_text(&mut h).contains(message));
}

/// ts: a rejected invoke rolls back and shows one toast
#[test]
fn rejected_invoke_rolls_back_and_shows_one_toast() {
    let mut st = app_status(DesignAppPhase::Stopped);
    st.revision = 2;
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![st])));
    state.host.action_answers.push_back(Err("Live apps are not available.".to_owned()));

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Start", 0);
    assert_eq!(trigger_label(&h), "Start");
    assert_eq!(h.state().chip.toast_titles(), vec!["Live apps are not available."]);
}

/// ts: Choose's outcome shows on the chip after its sheet has closed: a refusal in the app's menu line, a rejected call or an unlisted app's refusal as a toast
#[test]
fn choose_outcome_shows_refusal_in_menu_or_error_and_unlisted_as_toast() {
    let limit = "Design mode already runs 8 apps. Stop one, then try again.";
    let mut s1 = app_status(DesignAppPhase::Stopped);
    s1.revision = 2;
    let mut docs = app_status(DesignAppPhase::Stopped);
    docs.app_root = "docs".to_owned();
    docs.framework_label = "Astro".to_owned();
    docs.revision = 2;
    let mut snap = ui_snapshot(vec![s1, docs.clone()]);
    snap.snapshot.target = DesignAppsTarget::Choose;
    snap.snapshot.candidates = vec![
        default_candidate(),
        DesignAppCandidate {
            app_root: "docs".to_owned(),
            framework: Some(FrameworkId::Astro),
            framework_label: "Astro".to_owned(),
            script: Some("dev".to_owned()),
            name: None,
            mock: None,
        },
        DesignAppCandidate {
            app_root: "blog".to_owned(),
            framework: Some(FrameworkId::Astro),
            framework_label: "Astro".to_owned(),
            script: Some("dev".to_owned()),
            name: None,
            mock: None,
        },
    ];
    let mut state = ChipHarnessState::new(true, Some(snap));
    let mut docs_limit = docs;
    docs_limit.problem = Some(DesignAppProblem::JobLimit);
    let mut blog_unsaved = app_status(DesignAppPhase::Stopped);
    blog_unsaved.app_root = "blog".to_owned();
    blog_unsaved.framework_label = "Astro".to_owned();
    blog_unsaved.revision = 0;
    blog_unsaved.problem = Some(DesignAppProblem::ChoiceNotSaved);
    state.host.choose_answers.push_back(Ok(docs_limit));
    state.host.choose_answers.push_back(Err("Live apps are not available.".to_owned()));
    state.host.choose_answers.push_back(Ok(blog_unsaved));

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    let run_root = |h: &mut Harness<ChipHarnessState>, root: &str| {
        open_menu(h);
        choose_item(h, "Choose apps…", 0);
        let btn = h.by_role("button", &format!("Run {root}")).expect("Run button");
        h.click_node(&btn);
        assert!(h.by_role("dialog", "Choose apps").is_none());
    };

    run_root(&mut h, "docs");
    assert!(menu_text(&mut h).contains(limit));
    assert!(h.state().chip.toast_titles().is_empty(), "no toast for listed refusal");

    // Reopening and closing Choose doesn't clear the inline refusal.
    open_menu(&mut h);
    choose_item(&mut h, "Choose apps…", 0);
    h.update(|s, _| s.chip.choose_sheet.close(&mut s.layers));
    assert!(menu_text(&mut h).contains(limit));

    run_root(&mut h, "docs");
    assert_eq!(
        h.state().chip.toast_titles().iter().filter(|t| t.as_str() == "Live apps are not available.").count(),
        1
    );

    run_root(&mut h, "blog");
    let unsaved = "Aiden couldn't save your choice in .aiden/canvas.json (it may be a link, unreadable, or from a newer Aiden), so it didn't start the app.";
    assert_eq!(h.state().chip.toast_titles().iter().filter(|t| t.as_str() == unsaved).count(), 1);
}

/// ts: while an action is pending, an equal or older broadcast for its app keeps the optimistic state and a newer one replaces it
#[test]
fn pending_action_keeps_optimistic_state_on_equal_or_older_broadcast_and_replaces_on_newer() {
    let mut a = app_status(DesignAppPhase::Stopped);
    a.revision = 5;
    let mut docs = app_status(DesignAppPhase::Stopped);
    docs.app_root = "docs".to_owned();
    docs.revision = 1;

    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![a.clone(), docs.clone()])));
    state.host.defer_actions = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Start", 0);
    assert!(menu_text(&mut h).contains("Starting…"));

    let mut docs2 = docs.clone();
    docs2.revision = 2;
    h.update(|s, _| s.broadcast(ui_snapshot(vec![a.clone(), docs2])));
    assert!(menu_text(&mut h).contains("Starting…"), "equal revision keeps optimistic state");

    let mut a_old = a.clone();
    a_old.revision = 4;
    let mut docs3 = docs;
    docs3.revision = 3;
    h.update(|s, _| s.broadcast(ui_snapshot(vec![a_old, docs3.clone()])));
    assert!(menu_text(&mut h).contains("Starting…"), "older revision keeps optimistic state");

    let mut a_new = a;
    a_new.revision = 6;
    a_new.phase = DesignAppPhase::Consent;
    h.update(|s, _| s.broadcast(ui_snapshot(vec![a_new, docs3])));
    let text = menu_text(&mut h);
    assert!(text.contains("Waiting for your approval"));
    assert!(!text.contains("Starting…"));
}

// ── Announcements (B-m5) ──

/// ts: the status region says when a running app crashes and when a connected server goes away, and nothing else
#[test]
fn status_region_announces_crash_and_disconnect_only() {
    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![app_status(DesignAppPhase::Stopped)]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    let mut starting = app_status(DesignAppPhase::Starting);
    starting.revision = 2;
    let mut run = running_app();
    run.revision = 3;
    h.update(|s, _| {
        s.broadcast(ui_snapshot(vec![starting]));
        s.broadcast(ui_snapshot(vec![run]));
    });
    assert_eq!(h.by_key(CHIP_STATUS_KEY).and_then(|n| n.info.text).as_deref(), Some(""));

    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));
    crashed.revision = 4;
    h.update(|s, _| s.broadcast(ui_snapshot(vec![crashed])));
    assert_eq!(h.by_key(CHIP_STATUS_KEY).and_then(|n| n.info.text).as_deref(), Some("Vite crashed."));

    let mut att = attached_app();
    att.revision = 5;
    let mut gone = app_status(DesignAppPhase::Stopped);
    gone.source = DesignAppSource::Attached;
    gone.revision = 6;
    gone.problem = Some(DesignAppProblem::AttachUnreachable);
    h.update(|s, _| {
        s.broadcast(ui_snapshot(vec![att]));
        s.broadcast(ui_snapshot(vec![gone]));
    });
    assert_eq!(
        h.by_key(CHIP_STATUS_KEY).and_then(|n| n.info.text).as_deref(),
        Some("Disconnected from your server at 127.0.0.1:5173.")
    );
}

// ── Keyboard and focus (B-m4) ──

/// ts: Escape closes the menu and focus returns to the chip
#[test]
fn escape_closes_menu_and_returns_focus_to_chip() {
    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![running_app()]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    open_menu(&mut h);
    close_menu(&mut h);
    assert_eq!(h.focused().as_deref(), Some(CHIP_TRIGGER_KEY));
}

/// ts: closing the Connect sheet returns focus to the chip
#[test]
fn closing_connect_sheet_returns_focus_to_chip() {
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![running_app()])));
    state.host.running_scan =
        Some(DesignAppRunningScan { workspace_id: "ws".to_owned(), ok: true, incomplete: false, servers: Vec::new() });
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Connect running server…", 0);
    assert!(h.by_role("dialog", "Connect running server").is_some());
    assert!(
        text_inside_key(&h, "design-app-connect-sheet")
            .contains("No server of yours is running in this workspace's folder.")
    );
    let close = h.by_role("button", "Close").expect("Close");
    h.click_node(&close);
    assert!(h.by_role("dialog", "Connect running server").is_none());
    assert_eq!(h.focused().as_deref(), Some(CHIP_TRIGGER_KEY));
}

// ── 3d: Add design app… (S112) ──

fn starter_mock() -> DesignMockState {
    DesignMockState { offer: DesignMockOffer::Starter { folder: "design-app".to_owned() }, problem: None }
}

/// ts: 3d: no web app: Add design app… comes first, and the chip flushes the canvas before it asks with the page on screen
#[test]
fn no_web_app_add_design_app_comes_first_and_flushes_canvas_before_scaffold() {
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state.chip.page_id = Some("page-2".to_owned());
    state.host.flush_result = Some(true);
    state
        .host
        .scaffold_answers
        .push_back(Ok(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentDeclined }));

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert_eq!(menu_items(&h), vec!["Add design app…", "Connect running server…"]);
    choose_item(&mut h, "Add design app…", 0);
    assert_eq!(h.state().host.scaffold_calls, vec![("chat-1".to_owned(), Some("page-2".to_owned()))]);
    assert_eq!(h.state().host.order_log, vec!["flush", "scaffold"]);
    assert!(h.by_key(CHIP_MENU_KEY).is_none());
    assert!(h.state().chip.toast_titles().is_empty(), "person's own Not now raises no toast");
}

/// ts: 3d: a canvas that can't be saved asks nothing and says why
#[test]
fn unsaved_canvas_asks_nothing_and_says_why() {
    let mock = DesignMockState {
        offer: DesignMockOffer::ReactNonweb {
            folder: "design-app".to_owned(),
            source: ".".to_owned(),
            shell: Some(DesktopShell::Electron),
            react_native: false,
        },
        problem: None,
    };
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(mock))));
    state.chip.page_id = Some("page-1".to_owned());
    state.host.flush_result = Some(false);
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Add design app…", 0);
    assert_eq!(h.state().host.scaffold_calls.len(), 0);
    assert_eq!(h.state().chip.toast_titles().len(), 1);
}

/// ts: 3d: a refused offer shows its message as a row that isn't a menu item
#[test]
fn refused_offer_shows_message_as_non_menuitem_row() {
    let refused = DesignMockState {
        offer: DesignMockOffer::Refused { why: MockRefusal::WorkspaceRunner, folder: None },
        problem: None,
    };
    let mut h =
        Harness::mount(ChipHarnessState::new(true, Some(no_web_app(Some(refused)))), chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert_eq!(menu_items(&h), vec!["Connect running server…"]);
    assert!(text_inside_key(&h, CHIP_MENU_KEY).contains("workspace runner"));
}

/// ts: 3d: node-missing shows the install text with Retry, and Retry asks again
#[test]
fn node_missing_shows_install_text_with_retry_and_retry_asks_again() {
    let mut mock = starter_mock();
    mock.problem = Some(ToolchainProblem::NodeMissing);
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(mock))));
    state.chip.page_id = Some("page-1".to_owned());
    state
        .host
        .scaffold_answers
        .push_back(Ok(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NodeMissing }));
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert!(text_inside_key(&h, CHIP_MENU_KEY).contains("Node"));
    assert_eq!(menu_items(&h), vec!["Retry", "Connect running server…"]);
    choose_item(&mut h, "Retry", 0);
    assert_eq!(h.state().host.scaffold_calls.len(), 1);
}

/// ts: 3d: a scaffold the service refuses shows the refusal in the menu, not a toast; a rejected call is one toast
#[test]
fn scaffold_refusal_shows_in_menu_not_toast_rejected_call_is_one_toast() {
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state.chip.page_id = Some("page-1".to_owned());
    state.host.defer_scaffold = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Add design app…", 0);
    assert!(h.by_key(CHIP_MENU_KEY).is_none());
    h.update(|s, _| {
        s.chip.finish_scaffold(Ok(DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused { why: MockRefusal::InWorkspaces, folder: None },
        }));
    });
    assert!(menu_text(&mut h).contains("!design-app"));
    assert!(h.state().chip.toast_titles().is_empty());

    let mut state2 = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state2.chip.page_id = Some("page-1".to_owned());
    state2.host.scaffold_answers.push_back(Err("That page isn't on this chat's canvas.".to_owned()));
    let mut h2 = Harness::mount(state2, chip_view, (800.0, 600.0), false);
    open_menu(&mut h2);
    choose_item(&mut h2, "Add design app…", 0);
    assert_eq!(h2.state().chip.toast_titles().len(), 1);
}

/// ts: 3d: a newer snapshot replaces a missing Node or a refusal the chip was told about
#[test]
fn newer_snapshot_replaces_missing_node_or_refusal() {
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state.chip.page_id = Some("page-1".to_owned());
    state
        .host
        .scaffold_answers
        .push_back(Ok(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NodeMissing }));
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Add design app…", 0);
    assert!(trigger_aria(&h).contains("can't add a design app"));
    open_menu(&mut h);
    assert_eq!(menu_items(&h), vec!["Retry", "Connect running server…"]);
    close_menu(&mut h);

    h.update(|s, _| s.broadcast(no_web_app(Some(starter_mock()))));
    assert_eq!(trigger_aria(&h), "Live app: connect a running server");
    open_menu(&mut h);
    assert_eq!(menu_items(&h), vec!["Add design app…", "Connect running server…"]);
}

/// ts: 3d: a refusal after Add design app… stays on the closed chip when main's broadcast of it lands ${order} the answer, and goes once the workspace is fixed
#[test]
fn refusal_after_add_design_app_stays_regardless_of_broadcast_order_and_clears_when_fixed() {
    for before in [true, false] {
        let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
        state.chip.page_id = Some("page-1".to_owned());
        state.host.defer_scaffold = true;
        let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
        open_menu(&mut h);
        choose_item(&mut h, "Add design app…", 0);
        assert!(h.by_key(CHIP_MENU_KEY).is_none());

        let refused_snap = no_web_app(Some(DesignMockState {
            offer: DesignMockOffer::Refused { why: MockRefusal::InWorkspaces, folder: Some("design-app-2".to_owned()) },
            problem: None,
        }));
        let answer = Ok(DesignAppScaffoldResult::Problem {
            problem: DesignAppProblem::ScaffoldRefused {
                why: MockRefusal::InWorkspaces,
                folder: Some("design-app-2".to_owned()),
            },
        });
        h.update(|s, _| {
            if before {
                s.broadcast(refused_snap.clone());
            }
            s.chip.finish_scaffold(answer);
            if !before {
                s.broadcast(refused_snap);
            }
        });
        let aria = trigger_aria(&h);
        assert!(aria.starts_with("Live app: can't add a design app.") && aria.contains("!design-app-2"), "got {aria}");
        assert!(h.state().chip.announcement.to_lowercase().contains("design app"));
        assert!(h.state().chip.toast_titles().is_empty(), "no toast");

        h.update(|s, _| s.broadcast(no_web_app(Some(starter_mock()))));
        assert_eq!(trigger_aria(&h), "Live app: connect a running server");
        open_menu(&mut h);
        assert_eq!(menu_items(&h), vec!["Add design app…", "Connect running server…"]);
    }
}

/// ts: 3d: a workspace that loads refused shows the refusal in the menu but no problem on the closed chip
#[test]
fn workspace_loaded_refused_shows_refusal_in_menu_no_problem_on_closed_chip() {
    let refused_1 = DesignMockState {
        offer: DesignMockOffer::Refused { why: MockRefusal::InWorkspaces, folder: Some("design-app".to_owned()) },
        problem: None,
    };
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(refused_1))));
    state.chip.page_id = Some("page-1".to_owned());
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    assert_eq!(trigger_aria(&h), "Live app: connect a running server");

    let refused_2 = DesignMockState {
        offer: DesignMockOffer::Refused { why: MockRefusal::InWorkspaces, folder: Some("design-app-2".to_owned()) },
        problem: None,
    };
    h.update(|s, _| s.broadcast(no_web_app(Some(refused_2))));
    assert_eq!(trigger_aria(&h), "Live app: connect a running server");
    assert!(menu_text(&mut h).contains("!design-app-2"));
}

/// ts: 3d: a Retry that meets the same missing Node is announced again
#[test]
fn retry_meeting_same_missing_node_is_announced_again() {
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state.chip.page_id = Some("page-1".to_owned());
    state.host.defer_scaffold = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Add design app…", 0);
    h.update(|s, _| {
        s.chip.finish_scaffold(Ok(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NodeMissing }));
    });
    assert!(h.state().chip.announcement.contains("Node.js"));
    let said = h.state().chip.announcement.clone();

    open_menu(&mut h);
    choose_item(&mut h, "Retry", 0);
    assert_eq!(h.state().chip.announcement, "", "region empties while Retry runs");
    h.update(|s, _| {
        s.chip.finish_scaffold(Ok(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::NodeMissing }));
    });
    assert_eq!(h.state().chip.announcement, said);
}

/// ts: 3d: the scaffold card that Add design app… raises keeps focus once the menu has closed
#[test]
fn scaffold_card_raised_by_add_design_app_keeps_focus_after_menu_closes() {
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state.chip.page_id = Some("page-1".to_owned());
    state.host.defer_scaffold = true;
    state.host.scaffold_focuses_not_now = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Add design app…", 0);
    assert!(h.by_key(CHIP_MENU_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some("scaffold-card-not-now"), "Not now keeps focus");
    h.update(|s, _| {
        s.chip.finish_scaffold(Ok(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentDeclined }));
    });
}

/// ts: 3d: while a scaffold is on its way, the menu offers neither Add design app… nor Retry, and the trigger says so
#[test]
fn while_scaffold_in_flight_menu_omits_add_and_retry_and_trigger_says_adding() {
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state.chip.page_id = Some("page-1".to_owned());
    state.host.defer_scaffold = true;
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Add design app…", 0);
    assert_eq!(trigger_aria(&h), "Live app: Adding design app…");
    open_menu(&mut h);
    assert_eq!(menu_items(&h), vec!["Connect running server…"]);
    h.update(|s, _| {
        s.chip.finish_scaffold(Ok(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::ConsentDeclined }));
    });
}

/// ts: 3d: once the design app runs, the chip is the ordinary app chip
#[test]
fn once_design_app_runs_chip_is_ordinary_app_chip() {
    let mut state = ChipHarnessState::new(true, Some(no_web_app(Some(starter_mock()))));
    state.chip.page_id = Some("page-1".to_owned());
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    assert_eq!(trigger_label(&h), "Connect");

    let mut running_mock = running_app();
    running_mock.app_root = "design-app".to_owned();
    running_mock.mock = Some(true);
    running_mock.framework_label = "Design app".to_owned();
    running_mock.revision = 3;
    let mut snap = ui_snapshot(vec![running_mock]);
    snap.snapshot.candidates = vec![DesignAppCandidate {
        app_root: "design-app".to_owned(),
        framework: Some(FrameworkId::Vite),
        framework_label: "Design app".to_owned(),
        script: Some("dev".to_owned()),
        name: None,
        mock: Some(true),
    }];
    snap.mock =
        Some(DesignMockState { offer: DesignMockOffer::Existing { folder: "design-app".to_owned() }, problem: None });
    h.update(|s, _| s.broadcast(snap));

    assert_eq!(trigger_label(&h), "Design app · :5173");
    open_menu(&mut h);
    let items = menu_items(&h);
    assert!(!items.contains(&"Add design app…".to_owned()));
    assert!(items.contains(&"Stop".to_owned()));
}

// ── 4b (S161): Fix with Aiden for a crashed app ──

/// ts: 4b: a crashed app's menu has Fix with Aiden, which adds the server chip with its last lines and says so
#[test]
fn crashed_apps_menu_has_fix_with_aiden_adding_server_chip_with_last_lines() {
    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));
    crashed.revision = 6;
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![crashed])));
    state.host.log_response = Some(DesignAppLogs {
        run: Some("r1".to_owned()),
        text: "VITE ready\nError: EADDRINUSE\n".to_owned(),
        from: 0,
        next: 30,
        end: 30,
        truncated: false,
    });
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    assert_eq!(menu_items(&h)[0], "Fix with Aiden");
    choose_item(&mut h, "Fix with Aiden", 0);

    let peeked = h.state().chip_store.peek("chat-1").expect("queued chip in shared ElementChipStore");
    assert_eq!(peeked.chips.len(), 1);
    match &peeked.chips[0] {
        DesignChip::Error(err) => {
            assert_eq!(err.origin, ChipErrorOrigin::Server);
            assert_eq!(err.app_root, ".");
            assert_eq!(err.message, "The app's dev server stopped (exit code 1).");
            assert_eq!(err.logs.as_deref(), Some(&["VITE ready".to_owned(), "Error: EADDRINUSE".to_owned()][..]));
        }
        other => panic!("expected error chip, got {other:?}"),
    }
    assert_eq!(h.state().chip.announcement, "Added the error to your message");
    assert_eq!(h.state().chip.point_used_actions, vec!["ask"]);
}

/// ts: 4b: Fix with Aiden pressed again and again while its chip is queued is heard each time
#[test]
fn fix_with_aiden_pressed_repeatedly_is_heard_each_time() {
    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));
    crashed.revision = 6;
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![crashed])));
    state.host.log_response = Some(DesignAppLogs {
        run: Some("r1".to_owned()),
        text: "Error\n".to_owned(),
        from: 0,
        next: 6,
        end: 6,
        truncated: false,
    });
    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    open_menu(&mut h);
    choose_item(&mut h, "Fix with Aiden", 0);
    assert_eq!(h.state().chip.announcement, "Added the error to your message");

    open_menu(&mut h);
    choose_item(&mut h, "Fix with Aiden", 0);
    assert_eq!(h.state().chip.announcement.trim(), "Already in your message");
    let mutations_after_second = h.state().chip.announcement_mutations;
    let text_after_second = h.state().chip.announcement.clone();

    open_menu(&mut h);
    choose_item(&mut h, "Fix with Aiden", 0);
    assert!(h.state().chip.announcement_mutations > mutations_after_second, "the third press is heard too");
    assert_ne!(h.state().chip.announcement, text_after_second, "text mutates with NBSP toggle so live region speaks");
    assert_eq!(h.state().chip.announcement.trim(), "Already in your message");
}

/// ts: 4b: a running app's menu has no Fix with Aiden
#[test]
fn running_apps_menu_has_no_fix_with_aiden() {
    let mut h = Harness::mount(
        ChipHarnessState::new(true, Some(ui_snapshot(vec![running_app()]))),
        chip_view,
        (800.0, 600.0),
        false,
    );
    open_menu(&mut h);
    assert!(!menu_items(&h).contains(&"Fix with Aiden".to_owned()));
}

// ── 6a (m6): Component cards board fallback & menu section ──

/// ts: 6a (m6, m3-R2): closed chip falls back to Board · :5174 when app is stopped and board runs, and stays on app when app runs
#[test]
fn closed_chip_falls_back_to_board_when_app_stopped_and_stays_on_app_when_running() {
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![app_status(DesignAppPhase::Stopped)])));
    let board_snap = DesignBoardSnapshot { workspace_id: "ws".to_owned(), boards: vec![board_status_running()] };
    let asked = state.board_cache.begin_read();
    let settled = state.board_cache.finish_read("chat-1", board_snap, asked);
    state.chip.apply_board_snapshot(settled);

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    assert_eq!(trigger_label(&h), "Board · :5174");

    h.update(|s, _| s.broadcast(ui_snapshot(vec![running_app()])));
    assert_eq!(trigger_label(&h), "Vite · :5173");
}

/// ts: 6a (m6): Component cards menu section triggers start, stop, restart, retry, and board logs
#[test]
fn component_cards_menu_section_triggers_board_actions_and_handles_phases() {
    let mut stopped_declined = app_status(DesignAppPhase::Stopped);
    stopped_declined.problem = Some(DesignAppProblem::ConsentDeclined);
    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![stopped_declined])));
    state.chip.has_show_board_logs = true;
    let board = board_status_running();
    let board_snap = DesignBoardSnapshot { workspace_id: "ws".to_owned(), boards: vec![board.clone()] };
    let asked = state.board_cache.begin_read();
    let settled = state.board_cache.finish_read("chat-1", board_snap, asked);
    state.chip.apply_board_snapshot(settled);
    let mut restarted = board.clone();
    restarted.revision = 4;
    state.host.board_answers.push_back(Ok(restarted));

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    assert_eq!(trigger_label(&h), "Board · :5174");

    open_menu(&mut h);
    assert_eq!(items_inside_group(&h, "Component cards"), vec!["Stop", "Restart", "Show logs"]);
    click_item_inside_group(&mut h, "Component cards", "Restart");
    assert!(h.state().host.board_calls.iter().any(|(ch, _, _)| ch == "designApp:boardRestart"));

    // Crashed board shows Board · Crashed and offers Fix with Aiden + Retry (no duplicate Restart).
    let mut crashed = board.clone();
    crashed.phase = DesignAppPhase::Crashed;
    crashed.exit_code = Some(Some(1));
    crashed.revision = 6;
    h.update(|s, _| {
        s.broadcast_board(DesignBoardSnapshot { workspace_id: "ws".to_owned(), boards: vec![crashed] });
    });
    assert_eq!(trigger_label(&h), "Board · Crashed");
    open_menu(&mut h);
    let crashed_items = items_inside_group(&h, "Component cards");
    assert!(crashed_items.contains(&"Fix with Aiden".to_owned()));
    assert!(crashed_items.contains(&"Retry".to_owned()));
    assert!(!crashed_items.contains(&"Restart".to_owned()), "no duplicate Restart alongside Retry");
    close_menu(&mut h);

    // Consent phase shows unified Board · Approval with waiting-for-approval aria-label.
    let mut consent = board.clone();
    consent.phase = DesignAppPhase::Consent;
    consent.origin = None;
    consent.port = None;
    consent.revision = 7;
    h.update(|s, _| {
        s.broadcast_board(DesignBoardSnapshot { workspace_id: "ws".to_owned(), boards: vec![consent] });
    });
    assert_eq!(trigger_label(&h), "Board · Approval");
    assert_eq!(trigger_aria(&h), "Live app: Components, waiting for approval");

    // Stopped with problem shows Board · Not running (not Board · Crashed).
    let mut stopped_prob = board;
    stopped_prob.phase = DesignAppPhase::Stopped;
    stopped_prob.origin = None;
    stopped_prob.port = None;
    stopped_prob.problem = Some(DesignAppProblem::ConsentDeclined);
    stopped_prob.revision = 8;
    h.update(|s, _| {
        s.broadcast_board(DesignBoardSnapshot { workspace_id: "ws".to_owned(), boards: vec![stopped_prob] });
    });
    assert_eq!(trigger_label(&h), "Board · Not running");
}

/// ts: 6b (S421): board installing phase shows Board · Installing…, menu status line, and Stop action
#[test]
fn board_installing_phase_shows_installing_label_status_line_and_stop() {
    let mut app = app_status(DesignAppPhase::Stopped);
    app.framework = Some(FrameworkId::Next);
    app.framework_label = "Next.js".to_owned();
    let installing_board = DesignBoardStatus {
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        framework: Some(FrameworkId::Next),
        framework_label: Some("Next.js".to_owned()),
        phase: DesignAppPhase::Installing,
        since: 1,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        runtime: DesignBoardRuntime::BundledVite,
        revision: 2,
    };
    let mut stopped_board = installing_board.clone();
    stopped_board.phase = DesignAppPhase::Stopped;
    stopped_board.revision = 3;

    let mut state = ChipHarnessState::new(true, Some(ui_snapshot(vec![app])));
    let asked = state.board_cache.begin_read();
    let settled = state.board_cache.finish_read(
        "chat-1",
        DesignBoardSnapshot { workspace_id: "ws".to_owned(), boards: vec![installing_board] },
        asked,
    );
    state.chip.apply_board_snapshot(settled);
    state.host.board_answers.push_back(Ok(stopped_board));

    let mut h = Harness::mount(state, chip_view, (800.0, 600.0), false);
    assert_eq!(trigger_label(&h), "Board · Installing…");
    assert_eq!(trigger_aria(&h), "Live app: Components, installing runtime");

    open_menu(&mut h);
    assert!(text_inside_key(&h, "chip-boards-section").contains("Installing component board runtime…"));
    assert_eq!(items_inside_group(&h, "Component cards"), vec!["Stop"]);
    click_item_inside_group(&mut h, "Component cards", "Stop");
    assert!(h.state().host.board_calls.iter().any(|(ch, _, _)| ch == "designApp:boardStop"));
}
