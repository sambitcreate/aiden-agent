//! `aiden_window`: the main window, Quick Chat and the Bot Bubbles.

use std::sync::Arc;

use aiden_chat_orchestration::app_tools::app_window::WindowPort;
use aiden_feature_bot_bubbles::core::BubbleOptions;
use aiden_json::{Value, json};

use super::super::host::{AppAction, Host};
use crate::bots::bubbles::state_to_value;

/// This app's own window.
pub struct MainWindow {
    pub host: Arc<Host>,
}

impl WindowPort for MainWindow {
    fn check_change_allowed(&self) -> Result<(), String> {
        self.host.check(AppAction::Change)
    }

    fn state(&self) -> Result<Value, String> {
        self.host.window.call(|s| {
            Ok(s.window_now().map_or(Value::Null, |state| {
                json!({
                    "maximized": state.maximized,
                    "fullScreen": state.full_screen,
                    "minimized": state.minimized,
                })
            }))
        })
    }

    fn minimize(&self) -> Result<bool, String> {
        self.host.window.call(|s| Ok(s.ask_minimize()))
    }

    fn maximize(&self) -> Result<Value, String> {
        self.host.window.call(|s| Ok(s.ask_maximize()))
    }

    fn restore(&self) -> Result<Value, String> {
        self.host.window.call(|s| Ok(s.ask_restore()))
    }

    fn open_quick_chat(&self) -> Result<bool, String> {
        self.host.window.call(|s| {
            crate::quick_chat::show(s);
            Ok(true)
        })
    }

    fn bot_bubbles(&self) -> Result<Value, String> {
        state_to_value(&self.host.bots.bubbles.service.state())
    }

    fn toggle_bot_bubble(&self, bot_id: &str, open: bool) -> Result<Value, String> {
        let bot_id = bot_id.to_owned();
        self.host.window.call(move |s| {
            let bubbles = &s.services.bots.bubbles;
            let state = if open {
                bubbles.service.bubble(&bot_id, BubbleOptions::default()).map_err(|error| error.to_string())?
            } else {
                bubbles.service.close(&bot_id)
            };
            bubbles.sync_overlays();
            state_to_value(&state)
        })
    }
}
