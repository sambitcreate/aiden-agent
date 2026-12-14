//! port-of: renderer/components/started-chats-chip.test.tsx

use aiden_feature_composer::{
    STARTED_CHATS_CHIP_KEY, STARTED_CHATS_POPOVER_KEY, StartedChatsChipHost, StartedChatsChipState, started_chats_chip,
};
use aiden_rune_test::Harness;
use aiden_shared::child_chats::{
    StartedChatOutcome, StartedChatReason, StartedChatState, StartedChatView, parse_started_chat_views,
};
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Tx, col};

struct FakeHost {
    views: Vec<StartedChatView>,
    state: StartedChatsChipState,
    opened: Vec<String>,
    stopped: Vec<String>,
    stopped_all: usize,
    keep_stopping: bool,
}

impl FakeHost {
    fn new(views: Vec<StartedChatView>) -> Self {
        Self {
            views,
            state: StartedChatsChipState::default(),
            opened: Vec::new(),
            stopped: Vec::new(),
            stopped_all: 0,
            keep_stopping: false,
        }
    }
}

impl StartedChatsChipHost for FakeHost {
    fn started_chats_views(&self) -> &[StartedChatView] {
        &self.views
    }

    fn started_chats_chip_state(&self) -> &StartedChatsChipState {
        &self.state
    }

    fn started_chats_chip_state_mut(&mut self) -> &mut StartedChatsChipState {
        &mut self.state
    }

    fn open_started_chat(&mut self, chat_id: &str, _tx: &mut Tx) {
        self.opened.push(chat_id.to_owned());
    }

    fn stop_started_chat(&mut self, chat_id: &str, _tx: &mut Tx) {
        self.stopped.push(chat_id.to_owned());
        if !self.keep_stopping {
            self.state.stopping.remove(chat_id);
        }
    }

    fn stop_all_started_chats(&mut self, _tx: &mut Tx) {
        self.stopped_all += 1;
        if !self.keep_stopping {
            self.state.stopping.clear();
        }
    }
}

fn render(host: &FakeHost, _cx: &mut Cx<FakeHost>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 12.0);
    let mut bar = col().key("bar").px(12.0).py(12.0);
    if let Some(chip) = started_chats_chip(host, &p, &t) {
        bar = bar.child(chip);
    }
    bar
}

fn find_key(h: &Harness<FakeHost>, key: &str) -> Option<rune::runtime::ElementInfo> {
    h.elements()
        .into_iter()
        .find(|e| !e.inert && e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}

fn mount_chip(host: FakeHost) -> Harness<FakeHost> {
    let mut h = Harness::mount(host, render, (720.0, 600.0), false);
    h.settle();
    h
}

fn running() -> StartedChatView {
    StartedChatView {
        chat_id: "child-1".to_owned(),
        title: "Tests".to_owned(),
        state: StartedChatState::Running,
        took_over: false,
        outcome: None,
        reason: None,
        branch: None,
    }
}

fn approval() -> StartedChatView {
    StartedChatView {
        chat_id: "child-2".to_owned(),
        title: "Docs".to_owned(),
        state: StartedChatState::WaitingForApproval,
        took_over: false,
        outcome: None,
        reason: None,
        branch: Some("aiden/docs".to_owned()),
    }
}

fn finished() -> StartedChatView {
    StartedChatView {
        chat_id: "child-3".to_owned(),
        title: "Changelog".to_owned(),
        state: StartedChatState::Done,
        took_over: false,
        outcome: Some(StartedChatOutcome::Completed),
        reason: None,
        branch: None,
    }
}

/// ts: nothing shows when the chat started no chats
#[test]
fn nothing_shows_when_the_chat_started_no_chats() {
    let h = mount_chip(FakeHost::new(Vec::new()));
    assert!(find_key(&h, STARTED_CHATS_CHIP_KEY).is_none());
}

/// ts: the chip counts working chats, says when one needs you, and lists each state
#[test]
fn the_chip_counts_working_chats_says_when_one_needs_you_and_lists_each_state() {
    let yours = StartedChatView {
        chat_id: "child-4".to_owned(),
        title: "Yours".to_owned(),
        state: StartedChatState::Running,
        took_over: true,
        outcome: None,
        reason: None,
        branch: None,
    };
    let mut h = mount_chip(FakeHost::new(vec![running(), approval(), finished(), yours]));
    let chip = find_key(&h, STARTED_CHATS_CHIP_KEY).expect("chip button");
    assert_eq!(chip.label.as_deref(), Some("3 chats working, 1 needs you"));
    assert!(crate::subtree_texts(&h, STARTED_CHATS_CHIP_KEY).iter().any(|t| t.contains("3 chats working")));

    h.click(STARTED_CHATS_CHIP_KEY);
    h.settle();
    let dialog = find_key(&h, STARTED_CHATS_POPOVER_KEY).expect("Started chats dialog");
    assert_eq!(dialog.role, "dialog");
    assert_eq!(dialog.label.as_deref(), Some("Started chats"));

    let texts = crate::subtree_texts(&h, STARTED_CHATS_POPOVER_KEY);
    assert!(texts.iter().any(|t| t == "Working"));
    assert!(texts.iter().any(|t| t == "Needs your approval · aiden/docs"));
    assert!(texts.iter().any(|t| t == "Done"));
    assert!(texts.iter().any(|t| t == "Yours now"));

    let buttons = crate::button_names(&h, STARTED_CHATS_POPOVER_KEY);
    assert!(buttons.iter().any(|b| b == "Stop “Tests”"));
    assert!(buttons.iter().any(|b| b == "Stop “Docs”"));
    assert!(!buttons.iter().any(|b| b == "Stop “Changelog”"));
    assert!(!buttons.iter().any(|b| b == "Stop “Yours”"));
}

/// ts: once none is working the chip counts the started chats and offers no Stop all
#[test]
fn once_none_is_working_the_chip_counts_the_started_chats_and_offers_no_stop_all() {
    let lint = StartedChatView {
        chat_id: "child-5".to_owned(),
        title: "Lint".to_owned(),
        state: StartedChatState::Failed,
        took_over: false,
        outcome: None,
        reason: Some(StartedChatReason::Interrupted),
        branch: None,
    };
    let mut h = mount_chip(FakeHost::new(vec![finished(), lint]));
    let chip = find_key(&h, STARTED_CHATS_CHIP_KEY).expect("chip button");
    assert_eq!(chip.label.as_deref(), Some("2 started chats"));
    h.click(STARTED_CHATS_CHIP_KEY);
    h.settle();
    let texts = crate::subtree_texts(&h, STARTED_CHATS_POPOVER_KEY);
    assert!(texts.iter().any(|t| t == "Interrupted"));
    let buttons = crate::button_names(&h, STARTED_CHATS_POPOVER_KEY);
    assert!(!buttons.iter().any(|b| b == "Stop all"));
}

/// ts: Open goes to the started chat and closes the list
#[test]
fn open_goes_to_the_started_chat_and_closes_the_list() {
    let mut h = mount_chip(FakeHost::new(vec![running()]));
    let chip = find_key(&h, STARTED_CHATS_CHIP_KEY).expect("chip button");
    assert_eq!(chip.label.as_deref(), Some("1 chat working"));
    h.click(STARTED_CHATS_CHIP_KEY);
    h.settle();
    h.click("started-chat-open-child-1");
    h.settle();
    assert_eq!(h.state().opened, vec!["child-1"]);
    assert!(find_key(&h, STARTED_CHATS_POPOVER_KEY).is_none());
}

/// ts: Stop stops one chat for this lead and Stop all stops the rest
#[test]
fn stop_stops_one_chat_for_this_lead_and_stop_all_stops_the_rest() {
    let mut h = mount_chip(FakeHost::new(vec![running(), approval()]));
    let chip = find_key(&h, STARTED_CHATS_CHIP_KEY).expect("chip button");
    assert_eq!(chip.label.as_deref(), Some("2 chats working, 1 needs you"));
    h.click(STARTED_CHATS_CHIP_KEY);
    h.settle();
    h.click("started-chat-stop-child-1");
    h.settle();
    assert_eq!(h.state().stopped, vec!["child-1"]);

    h.click("started-chats-stop-all");
    h.settle();
    assert_eq!(h.state().stopped_all, 1);
}

/// ts: a failed Stop puts the row back
#[test]
fn a_failed_stop_puts_the_row_back() {
    let mut host = FakeHost::new(vec![running()]);
    host.keep_stopping = true;
    let mut h = mount_chip(host);
    h.click(STARTED_CHATS_CHIP_KEY);
    h.settle();
    h.click("started-chat-stop-child-1");
    h.settle();
    assert!(crate::subtree_texts(&h, STARTED_CHATS_POPOVER_KEY).iter().any(|t| t == "Stopping…"));

    // The host's Stop fails and settles; the chip puts the row back.
    h.update(|s, _| s.state.stop_settled(&["child-1".to_owned()]));
    h.settle();
    assert!(crate::button_names(&h, STARTED_CHATS_POPOVER_KEY).iter().any(|b| b == "Stop “Tests”"));
    assert!(crate::subtree_texts(&h, STARTED_CHATS_POPOVER_KEY).iter().any(|t| t == "Working"));
}

/// ts: the list read from main drops damaged rows and keeps the rest
#[test]
fn the_list_read_from_main_drops_damaged_rows_and_keeps_the_rest() {
    let raw = aiden_json::json!([
        { "chatId": "child-1", "title": "Tests", "state": "running", "reply": "ignored", "runId": "run-1" },
        { "chatId": "", "title": "No id", "state": "running" },
        { "chatId": "child-2", "title": "Odd", "state": "exploded" },
        "garbage",
        { "chatId": "child-3", "title": "Docs", "state": "done", "outcome": "completed", "branch": "aiden/docs" }
    ]);
    let views = parse_started_chat_views(&raw);
    assert_eq!(
        views,
        vec![
            StartedChatView {
                chat_id: "child-1".to_owned(),
                title: "Tests".to_owned(),
                state: StartedChatState::Running,
                took_over: false,
                outcome: None,
                reason: None,
                branch: None,
            },
            StartedChatView {
                chat_id: "child-3".to_owned(),
                title: "Docs".to_owned(),
                state: StartedChatState::Done,
                took_over: false,
                outcome: Some(StartedChatOutcome::Completed),
                reason: None,
                branch: Some("aiden/docs".to_owned()),
            },
        ]
    );
}
