//! `aiden_voice`: Read Aloud, voice settings and the dictation history.

use std::sync::Arc;

use aiden_chat_orchestration::app_tools::voice::{DictationEntry, VoicePort};
use aiden_feature_settings::SettingsHost as _;
use aiden_json::{Object, Value, json};
use aiden_settings_service::app_controls::app_control_policy;
use aiden_voice::history::{DictationHistoryItem, DictationHistoryStatus, resolve_dictation_history_policy};

use super::super::host::{AppAction, Host};
use crate::tts::agent::Speech;

/// Speech and dictation, seen from one chat.
pub struct VoiceControls {
    pub host: Arc<Host>,
    pub chat_id: String,
}

fn dictation(settings: &Object) -> Value {
    let flag = |name: &str| settings.get(name).and_then(Value::as_bool);
    json!({
        "enabled": flag("dictationEnabled") == Some(true),
        "cleanup": flag("dictationCleanup") != Some(false),
        "sounds": flag("dictationSounds") != Some(false),
        "silenceStop": flag("dictationSilenceStop") != Some(false),
        "aidenLiveEnabled": flag("aidenLiveEnabled") != Some(false),
    })
}

fn entry(item: DictationHistoryItem) -> DictationEntry {
    DictationEntry {
        id: item.id,
        created_at: i64::try_from(item.created_at).unwrap_or(i64::MAX),
        text: item.text,
        provider: serde_json::to_value(item.provider)
            .ok()
            .and_then(|provider| provider.as_str().map(str::to_owned))
            .unwrap_or_default(),
        duration_seconds: item.duration_seconds,
        starred: item.starred,
    }
}

impl VoiceControls {
    fn speech(&self) -> Result<Speech, String> {
        self.host.window.call(|s| Ok(s.tts.speech()))
    }
}

impl VoicePort for VoiceControls {
    fn check_change_allowed(&self) -> Result<(), String> {
        match app_control_policy(&self.host.settings()?) {
            "safe" => Ok(()),
            "disabled" => {
                Err("App control is turned off in Settings. Ask the user to change voice settings directly.".to_owned())
            }
            _ => Err("App control policy is set to \"Ask\". Open Settings → Voice & Speech → Voice with aiden_open or let the user \
                      trigger read-aloud directly."
                .to_owned()),
        }
    }

    fn check_enabled(&self) -> Result<(), String> {
        self.host.check(AppAction::Open)
    }

    fn status(&self) -> Result<Value, String> {
        let speech = self.speech()?.describe();
        Ok(json!({ "tts": speech, "dictation": dictation(&self.host.settings()?) }))
    }

    fn speak_latest(&self, message_id: Option<&str>) -> Result<Value, String> {
        self.speech()?.read_when_done(&self.chat_id, message_id)?;
        Ok(json!({
            "queued": true,
            "message": "Queued read-aloud playback. The Aiden window will speak this response aloud as soon as the reply finishes.",
        }))
    }

    fn preview_voice(&self) -> Result<Value, String> {
        self.speech()?.play_sample()?;
        Ok(json!({ "triggered": true, "message": "Started voice preview playback in the active Aiden window." }))
    }

    fn stop_speaking(&self) -> Result<Value, String> {
        self.speech()?.silence(&self.chat_id);
        Ok(json!({ "stopped": true }))
    }

    fn update_tts(&self, patch: &Value) -> Result<Value, String> {
        Ok(json!({ "updated": true, "settings": self.speech()?.update(patch)? }))
    }

    fn update_dictation(&self, patch: &Value) -> Result<Value, String> {
        let patch = patch.clone();
        self.host.window.call(move |s| s.save_settings(&patch))?;
        Ok(json!({ "updated": true, "dictation": dictation(&self.host.settings()?) }))
    }

    fn search_dictation(&self, query: Option<&str>, limit: usize) -> Result<Vec<DictationEntry>, String> {
        let policy = resolve_dictation_history_policy(&self.host.settings()?);
        let store = crate::dictation::history_store(&self.host.user_data, Arc::clone(&self.host.clock), policy);
        let query = query.map(str::to_lowercase);
        let said = |item: &DictationHistoryItem| {
            (item.status != DictationHistoryStatus::Failed || !item.text.is_empty())
                && query.as_ref().is_none_or(|query| item.text.to_lowercase().contains(query))
        };
        Ok(store.list()?.into_iter().filter(said).take(limit).map(entry).collect())
    }
}
