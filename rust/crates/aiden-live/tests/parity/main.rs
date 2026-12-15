//! Ported TS parity tests for `aiden-live`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::useless_conversion,
    reason = "tests"
)]

mod acceptance_evidence;
mod aiden_live_settings;
mod app_control_provider;
mod app_control_screen;
mod assistant_live_handlers;
mod assistant_live_parse;
mod assistant_live_status;
mod computer_use_bridge;
mod debugger_port;
mod display_capture_acceptance_core;
mod display_media_contract;
mod display_source_picker;
mod feature_flag;
mod gemini_live_media_core;
mod live_activity;
mod live_app_control;
mod live_chat_approvals;
mod live_chat_controller;
mod live_chat_notes;
mod live_chat_tools_main;
mod live_chat_tools_renderer;
mod live_chat_tools_shared;
mod live_open_chat;
mod live_pcm_capture;
mod live_session_bus;
mod live_speech_onsets;
mod live_thread_store;
mod live_time_stretch;
mod live_tool_providers;
mod live_tools;
mod live_voice_phrases;
mod local_speech_live_core;
mod media_recorder_stop;
mod pcm_recorder;
mod protocol;
mod remote_live_voice_desktop;
mod sdk_contract;
mod service;
mod transcription_core;
mod use_assistant_live;
mod use_live_chat_voice_approvals;
mod wav_audio;

use aiden_json::Value;
use aiden_live::live_session_bus::{BoxFuture, LiveNoteOptions, LiveRendererToolResult, LiveSessionTransport};

/// A transport recording tool results and notes.
#[derive(Default)]
pub struct RecordingTransport {
    pub log: std::sync::Mutex<Vec<Value>>,
    pub notes: std::sync::Mutex<Vec<String>>,
    pub note_answer: std::sync::Mutex<Option<bool>>,
}

impl RecordingTransport {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    pub fn log(&self) -> Vec<Value> {
        self.log.lock().unwrap().clone()
    }

    pub fn notes(&self) -> Vec<String> {
        self.notes.lock().unwrap().clone()
    }
}

impl LiveSessionTransport for RecordingTransport {
    fn tool_result(&self, session_id: String, request_id: String, response: LiveRendererToolResult) -> BoxFuture<bool> {
        self.log.lock().unwrap().push(Value::from(serde_json::json!({
            "sessionId": session_id, "requestId": request_id, "response": response
        })));
        Box::pin(async { true })
    }

    fn note(&self, _session_id: String, text: String, _options: LiveNoteOptions) -> BoxFuture<bool> {
        self.notes.lock().unwrap().push(text);
        let answer = self.note_answer.lock().unwrap().unwrap_or(true);
        Box::pin(async move { answer })
    }
}
