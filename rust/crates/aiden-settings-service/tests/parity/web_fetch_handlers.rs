//! port-of: main/handlers/web-fetch.test.ts

use std::cell::RefCell;

use aiden_json::{Value, json};
use aiden_settings_service::runtime_settings::{
    default_web_fetch_settings, parse_web_fetch_settings, web_fetch_renderer_snapshot,
};
use aiden_settings_service::web_fetch_commands::{WEB_FETCH_CHANNELS, WebFetchCommandHost, WebFetchCommands};

const ACCOUNT_ID: &str = "0123456789abcdef0123456789abcdef";

struct Host {
    settings: Value,
    key_count: usize,
}

impl WebFetchCommandHost for Host {
    fn snapshot(&mut self) -> Result<Value, String> {
        Ok(web_fetch_renderer_snapshot(&self.settings, true, self.key_count))
    }

    fn update(
        &mut self,
        mutation: &mut dyn FnMut(Value) -> Value,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let next = mutation(self.settings.clone());
        if is_current() {
            self.settings = parse_web_fetch_settings(&next).unwrap_or(next);
        }
        Ok(())
    }
}

struct Registered {
    host: RefCell<Host>,
    destroyed: bool,
}

impl Registered {
    fn register(options: (usize, bool)) -> Self {
        Self {
            host: RefCell::new(Host { settings: default_web_fetch_settings(), key_count: options.0 }),
            destroyed: options.1,
        }
    }

    fn invoke(&self, channel: &str, args: &[Value]) -> Result<Value, String> {
        let mut host = self.host.borrow_mut();
        WebFetchCommands::new(&mut *host, self.destroyed).invoke(channel, args)
    }

    fn current(&self) -> Value {
        self.host.borrow().settings.clone()
    }
}

/// ts: every channel is registered
#[test]
fn every_channel_is_registered() {
    let registered = Registered::register((0, false));
    let mut seen = Vec::new();
    for channel in WEB_FETCH_CHANNELS {
        let args = match channel {
            "webSearch:pages:setEnabled" => vec![Value::Bool(true)],
            "webSearch:pages:setExtractEnabled" => vec![Value::Bool(false)],
            "webSearch:pages:setExtractAccountId" => vec![Value::Null],
            _ => Vec::new(),
        };
        assert!(registered.invoke(channel, &args).is_ok(), "{channel}");
        seen.push(channel);
    }
    seen.sort_unstable();
    let mut expected = WEB_FETCH_CHANNELS.to_vec();
    expected.sort_unstable();
    assert_eq!(seen, expected);
}

/// ts: page reading turns off and on and returns the new snapshot
#[test]
fn page_reading_turns_off_and_on_and_returns_the_new_snapshot() {
    let registered = Registered::register((0, false));
    let snapshot = registered.invoke("webSearch:pages:setEnabled", &[Value::Bool(false)]).unwrap();
    assert_eq!(snapshot.get("settings").and_then(|s| s.get("enabled")).and_then(Value::as_bool), Some(false));
    assert_eq!(registered.current().get("enabled").and_then(Value::as_bool), Some(false));
    assert!(registered.invoke("webSearch:pages:setEnabled", &[Value::from("off")]).is_err());
}

/// ts: extract mode turns on only once the account ID and a key are saved
#[test]
fn extract_mode_turns_on_only_once_the_account_id_and_a_key_are_saved() {
    let without = Registered::register((1, false));
    let error = without.invoke("webSearch:pages:setExtractEnabled", &[Value::Bool(true)]).unwrap_err();
    assert!(error.contains("account ID and at least one API key"), "{error}");
    assert_eq!(without.current().get("extract").and_then(|e| e.get("enabled")).and_then(Value::as_bool), Some(false));

    let ready = Registered::register((1, false));
    ready
        .invoke("webSearch:pages:setExtractAccountId", &[Value::from(format!(" {} ", ACCOUNT_ID.to_uppercase()))])
        .unwrap();
    assert_eq!(
        ready.current().get("extract").and_then(|e| e.get("accountId")).and_then(Value::as_str),
        Some(ACCOUNT_ID)
    );
    let snapshot = ready.invoke("webSearch:pages:setExtractEnabled", &[Value::Bool(true)]).unwrap();
    assert_eq!(snapshot.get("extract").and_then(|e| e.get("active")).and_then(Value::as_bool), Some(true));
    // Turning it off never needs the model.
    ready.invoke("webSearch:pages:setExtractAccountId", &[Value::Null]).unwrap();
    assert_eq!(ready.current().get("extract").and_then(|e| e.get("accountId")), None);
    ready.invoke("webSearch:pages:setExtractEnabled", &[Value::Bool(false)]).unwrap();
    assert_eq!(ready.current().get("extract").and_then(|e| e.get("enabled")).and_then(Value::as_bool), Some(false));
}

/// ts: a malformed account ID is refused and nothing changes
#[test]
fn a_malformed_account_id_is_refused_and_nothing_changes() {
    let registered = Registered::register((0, false));
    let error = registered.invoke("webSearch:pages:setExtractAccountId", &[Value::from("acct-123")]).unwrap_err();
    assert!(error.contains("32 letters and digits"), "{error}");
    let error = registered.invoke("webSearch:pages:setExtractAccountId", &[json!(42)]).unwrap_err();
    assert!(error.contains("must be text"), "{error}");
    assert_eq!(registered.current(), default_web_fetch_settings());
}

/// ts: a closed window cannot read or change settings
#[test]
fn a_closed_window_cannot_read_or_change_settings() {
    let registered = Registered::register((0, true));
    let error = registered.invoke("webSearch:pages:get", &[]).unwrap_err();
    assert!(error.contains("no longer active"), "{error}");
    let error = registered.invoke("webSearch:pages:setEnabled", &[Value::Bool(false)]).unwrap_err();
    assert!(error.contains("no longer active"), "{error}");
    assert_eq!(registered.current().get("enabled").and_then(Value::as_bool), Some(true));
}
