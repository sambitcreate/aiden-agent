//! port-of: main/services/bot-connection-setup-core.test.ts

use std::sync::{Arc, Mutex};

use aiden_bots::connection_setup::{
    ConnectionSetupWindow, ConnectionSetupWindows, FocusHistory, connection_setup_target,
};
use aiden_json::{Value, json};

#[derive(Clone)]
struct TestWindow {
    id: i64,
    focused: bool,
    destroyed: bool,
    sent: Arc<Mutex<Vec<(i64, String, Value)>>>,
}

impl ConnectionSetupWindow for TestWindow {
    fn id(&self) -> i64 {
        self.id
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed
    }
    fn is_focused(&self) -> bool {
        self.focused
    }
    fn send(&self, channel: &str, payload: &Value) {
        self.sent.lock().unwrap().push((self.id, channel.to_owned(), payload.clone()));
    }
}

struct Windows {
    all: Vec<Arc<dyn ConnectionSetupWindow>>,
    history: Vec<i64>,
}

impl ConnectionSetupWindows for Windows {
    fn all(&self) -> Vec<Arc<dyn ConnectionSetupWindow>> {
        self.all.clone()
    }
    fn focus_history(&self) -> Vec<i64> {
        self.history.clone()
    }
}

fn windows_of(
    specs: &[(i64, bool, bool)],
) -> (Vec<Arc<dyn ConnectionSetupWindow>>, Arc<Mutex<Vec<(i64, String, Value)>>>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let windows = specs
        .iter()
        .map(|&(id, focused, destroyed)| {
            Arc::new(TestWindow { id, focused, destroyed, sent: sent.clone() }) as Arc<dyn ConnectionSetupWindow>
        })
        .collect();
    (windows, sent)
}

/// ts: setup opens in the focused window only
#[test]
fn setup_opens_in_the_focused_window_only() {
    let (windows, sent) = windows_of(&[(1, false, false), (2, true, false), (3, false, false)]);
    let mut history = FocusHistory::new(32);
    history.focused(3);
    let target = connection_setup_target(&Windows { all: windows, history: history.list() }).unwrap();
    target.send("bots:connections:setup", &json!({ "pluginId": "x" }));
    assert_eq!(*sent.lock().unwrap(), vec![(2, "bots:connections:setup".to_owned(), json!({ "pluginId": "x" }))]);
}

/// ts: with nothing focused, the most recently focused open window gets setup
#[test]
fn with_nothing_focused_the_most_recently_focused_open_window_gets_setup() {
    let (windows, _sent) = windows_of(&[(1, false, false), (2, false, false), (3, false, true)]);
    let mut history = FocusHistory::new(32);
    history.focused(2);
    history.focused(1);
    history.focused(2);
    history.focused(3);
    assert_eq!(connection_setup_target(&Windows { all: windows.clone(), history: history.list() }).unwrap().id(), 2);
    history.closed(2);
    assert_eq!(connection_setup_target(&Windows { all: windows, history: history.list() }).unwrap().id(), 1);
}

/// ts: with no focus history the newest open window is used, and no window means none
#[test]
fn with_no_focus_history_the_newest_open_window_is_used_and_no_window_means_none() {
    let (windows, _sent) = windows_of(&[(4, false, false), (7, false, false), (9, false, true)]);
    assert_eq!(connection_setup_target(&Windows { all: windows, history: vec![] }).unwrap().id(), 7);
    assert!(connection_setup_target(&Windows { all: vec![], history: vec![1] }).is_none());
}
