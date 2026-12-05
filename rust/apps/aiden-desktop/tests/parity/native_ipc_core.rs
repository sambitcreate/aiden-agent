//! port-of: main/native-ipc-core.test.ts

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use aiden_desktop::core::native_ipc::{
    BroadcastReceiver, BroadcastReceivers, MediaRequestType, MediaStatusType, parse_media_request_type,
    parse_media_status_type,
};
use aiden_json::{Value, json};

/// ts: media status accepts the three macOS privacy types and nothing else
#[test]
fn media_status_accepts_the_three_macos_privacy_types_and_nothing_else() {
    assert_eq!(parse_media_status_type(&json!("microphone")), Ok(MediaStatusType::Microphone));
    assert_eq!(parse_media_status_type(&json!("camera")), Ok(MediaStatusType::Camera));
    assert_eq!(parse_media_status_type(&json!("screen")), Ok(MediaStatusType::Screen));
    for value in [json!("Microphone"), json!("location"), json!(""), Value::Null, json!(1), json!({ "type": "camera" })]
    {
        let error = parse_media_status_type(&value).unwrap_err();
        assert!(error.contains("Invalid media type"), "{value:?}: {error}");
    }
}

/// ts: media requests cannot ask for screen recording, which has no prompt API
#[test]
fn media_requests_cannot_ask_for_screen_recording_which_has_no_prompt_api() {
    assert_eq!(parse_media_request_type(&json!("microphone")), Ok(MediaRequestType::Microphone));
    assert_eq!(parse_media_request_type(&json!("camera")), Ok(MediaRequestType::Camera));
    assert!(parse_media_request_type(&json!("screen")).unwrap_err().contains("Invalid media type"));
    assert!(parse_media_request_type(&Value::Null).unwrap_err().contains("Invalid media type"));
}

#[derive(Default)]
struct Fake {
    name: &'static str,
    destroyed: RefCell<bool>,
    received: RefCell<Vec<(String, Value)>>,
    fails: Option<&'static str>,
}

#[derive(Clone)]
struct Receiver(Rc<Fake>);

impl Receiver {
    fn new(name: &'static str) -> Self {
        Self(Rc::new(Fake { name, ..Fake::default() }))
    }
}

impl BroadcastReceiver for Receiver {
    fn is_destroyed(&self) -> bool {
        *self.0.destroyed.borrow()
    }
    fn send(&self, channel: &str, payload: &Value) -> Result<(), String> {
        if let Some(error) = self.0.fails {
            return Err(error.to_owned());
        }
        self.0.received.borrow_mut().push((channel.to_owned(), payload.clone()));
        Ok(())
    }
}

fn names(targets: Vec<Receiver>) -> Vec<&'static str> {
    targets.iter().map(|r| r.0.name).collect()
}

fn only(channel: &str) -> Option<BTreeSet<String>> {
    Some(BTreeSet::from([channel.to_owned()]))
}

/// ts: broadcasts reach only windows that subscribed to the channel
#[test]
fn broadcasts_reach_only_windows_that_subscribed_to_the_channel() {
    let mut receivers = BroadcastReceivers::new();
    receivers.register("main", Receiver::new("main"), None);
    receivers.register("pill", Receiver::new("pill"), only("dictation:state"));
    assert_eq!(names(receivers.targets("chat:delta")), vec!["main"]);
    assert_eq!(names(receivers.targets("dictation:state")), vec!["main", "pill"]);
    assert_eq!(names(receivers.targets("anything")), vec!["main"]);
}

/// ts: closed and unregistered windows stop receiving broadcasts
#[test]
fn closed_and_unregistered_windows_stop_receiving_broadcasts() {
    let mut receivers = BroadcastReceivers::new();
    let pill = Receiver::new("pill");
    receivers.register("main", Receiver::new("main"), None);
    receivers.register("pill", pill.clone(), None);
    *pill.0.destroyed.borrow_mut() = true;
    assert_eq!(names(receivers.targets("dictation:state")), vec!["main"]);
    // A destroyed receiver is dropped for good, even if the flag were to flip back.
    *pill.0.destroyed.borrow_mut() = false;
    assert_eq!(names(receivers.targets("dictation:state")), vec!["main"]);
    receivers.unregister(&"main");
    assert!(receivers.targets("dictation:state").is_empty());
}

/// ts: a recreated window replaces its earlier registration
#[test]
fn a_recreated_window_replaces_its_earlier_registration() {
    let mut receivers = BroadcastReceivers::new();
    receivers.register("pill", Receiver::new("first"), only("dictation:state"));
    receivers.register("pill", Receiver::new("second"), only("voice:stream-text"));
    assert!(receivers.targets("dictation:state").is_empty());
    assert_eq!(names(receivers.targets("voice:stream-text")), vec!["second"]);
}

/// ts: a window whose send throws does not stop the broadcast reaching the others
#[test]
fn a_window_whose_send_throws_does_not_stop_the_broadcast_reaching_the_others() {
    let mut receivers = BroadcastReceivers::new();
    let failing =
        Receiver(Rc::new(Fake { name: "closing", fails: Some("Render frame was disposed"), ..Fake::default() }));
    let main = Receiver::new("main");
    receivers.register("closing", failing, None);
    receivers.register("main", main.clone(), None);
    let mut errors = Vec::new();
    receivers.deliver("chat:delta", &json!({ "text": "hi" }), |e| errors.push(e));
    assert_eq!(*main.0.received.borrow(), vec![("chat:delta".to_owned(), json!({ "text": "hi" }))]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("Render frame was disposed"));
}
