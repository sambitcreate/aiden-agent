//! port-of: main/services/gemini-live/app-control/debugger-port.test.ts

use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_live::gemini_live::app_control::debugger_port::{DebuggableContents, create_shared_debugger_port};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AttachedBy {
    Live,
    Other,
}

#[derive(Default)]
struct FakeState {
    dev_tools_open: bool,
    destroyed: bool,
    attached_by: Option<AttachedBy>,
    sent: Vec<String>,
    devtools_listeners: Vec<Arc<dyn Fn() + Send + Sync>>,
    navigate_listeners: Vec<Arc<dyn Fn() + Send + Sync>>,
    detach_listeners: Vec<Arc<dyn Fn() + Send + Sync>>,
}

struct FakeContents {
    state: Mutex<FakeState>,
}

impl FakeContents {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(FakeState::default()) })
    }

    fn open_dev_tools(&self) {
        let listeners = {
            let mut state = self.state.lock().unwrap();
            state.dev_tools_open = true;
            state.devtools_listeners.clone()
        };
        for listener in listeners {
            listener();
        }
    }

    fn set_dev_tools_open(&self, open: bool) {
        self.state.lock().unwrap().dev_tools_open = open;
    }

    fn set_attached_by(&self, by: Option<AttachedBy>) {
        self.state.lock().unwrap().attached_by = by;
    }

    fn attached_by(&self) -> Option<AttachedBy> {
        self.state.lock().unwrap().attached_by
    }

    fn sent(&self) -> Vec<String> {
        self.state.lock().unwrap().sent.clone()
    }
}

impl DebuggableContents for FakeContents {
    fn is_destroyed(&self) -> bool {
        self.state.lock().unwrap().destroyed
    }

    fn is_dev_tools_opened(&self) -> bool {
        self.state.lock().unwrap().dev_tools_open
    }

    fn on_dev_tools_opened(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.state.lock().unwrap().devtools_listeners.push(listener);
    }

    fn remove_dev_tools_opened(&self, listener: &Arc<dyn Fn() + Send + Sync>) {
        self.state.lock().unwrap().devtools_listeners.retain(|l| !Arc::ptr_eq(l, listener));
    }

    fn on_navigate(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.state.lock().unwrap().navigate_listeners.push(listener);
    }

    fn remove_navigate(&self, listener: &Arc<dyn Fn() + Send + Sync>) {
        self.state.lock().unwrap().navigate_listeners.retain(|l| !Arc::ptr_eq(l, listener));
    }

    fn debugger_attached(&self) -> bool {
        self.state.lock().unwrap().attached_by.is_some()
    }

    fn debugger_attach(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.attached_by.is_some() {
            return Err("Another debugger is already attached".to_owned());
        }
        state.attached_by = Some(AttachedBy::Live);
        Ok(())
    }

    fn debugger_detach(&self) -> Result<(), String> {
        let listeners = {
            let mut state = self.state.lock().unwrap();
            if state.attached_by.is_none() {
                return Err("Not attached".to_owned());
            }
            state.attached_by = None;
            state.detach_listeners.clone()
        };
        for listener in listeners {
            listener();
        }
        Ok(())
    }

    fn debugger_send(
        &self,
        method: &str,
        _params: Option<Value>,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send>> {
        let result = {
            let mut state = self.state.lock().unwrap();
            if state.attached_by != Some(AttachedBy::Live) {
                Err("Not attached".to_owned())
            } else {
                state.sent.push(method.to_owned());
                Ok(Value::from(json!({})))
            }
        };
        Box::pin(async move { result })
    }

    fn on_detach(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.state.lock().unwrap().detach_listeners.push(listener);
    }

    fn remove_detach(&self, listener: &Arc<dyn Fn() + Send + Sync>) {
        self.state.lock().unwrap().detach_listeners.retain(|l| !Arc::ptr_eq(l, listener));
    }
}

/// ts: sessions share one attachment: a new session never sees the old one's debugger as an inspector
#[tokio::test]
async fn sessions_share_one_attachment_a_new_session_never_sees_the_old_ones_debugger_as_an_inspector() {
    let contents = FakeContents::new();
    let dyn_contents: Arc<dyn DebuggableContents> = contents.clone();
    let first = create_shared_debugger_port(Arc::clone(&dyn_contents)).unwrap();
    first.call("Accessibility.enable", None).await.unwrap();
    let second = create_shared_debugger_port(Arc::clone(&dyn_contents)).unwrap();
    second.call("Accessibility.getRootAXNode", None).await.unwrap();
    first.close();
    assert_eq!(contents.attached_by(), Some(AttachedBy::Live), "the open session keeps the window");
    second.call("Accessibility.getRootAXNode", None).await.unwrap();
    second.close();
    assert_eq!(contents.attached_by(), None, "the last session to close detaches");
    let third = create_shared_debugger_port(Arc::clone(&dyn_contents)).unwrap();
    third.call("Accessibility.enable", None).await.unwrap();
    third.close();
    assert_eq!(
        contents.sent(),
        vec![
            "Accessibility.enable",
            "Accessibility.getRootAXNode",
            "Accessibility.getRootAXNode",
            "Accessibility.enable",
        ]
    );
}

/// ts: DevTools open, or another debugger, means the window is inspected; Live lets go and comes back after
#[tokio::test]
async fn devtools_open_or_another_debugger_means_the_window_is_inspected_live_lets_go_and_comes_back_after() {
    let contents = FakeContents::new();
    let dyn_contents: Arc<dyn DebuggableContents> = contents.clone();
    let port = create_shared_debugger_port(Arc::clone(&dyn_contents)).unwrap();
    port.call("Accessibility.enable", None).await.unwrap();
    contents.open_dev_tools();
    assert_eq!(contents.attached_by(), None, "Live let go of the window when DevTools opened");
    let err = port.call("Accessibility.enable", None).await.unwrap_err();
    assert_eq!(err, "inspected");
    contents.set_dev_tools_open(false);
    port.call("Accessibility.enable", None).await.unwrap();
    assert_eq!(contents.attached_by(), Some(AttachedBy::Live));
    port.close();

    contents.set_attached_by(Some(AttachedBy::Other));
    let blocked = create_shared_debugger_port(Arc::clone(&dyn_contents)).unwrap();
    let err = blocked.call("Accessibility.enable", None).await.unwrap_err();
    assert_eq!(err, "inspected");
    blocked.close();
    assert_eq!(contents.attached_by(), Some(AttachedBy::Other), "a stranger's debugger is never detached");
}
