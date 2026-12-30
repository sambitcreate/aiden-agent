//! Speech a chat asks for (`aiden_voice`'s Text to Speech port in `llm-client.ts`). A reply is read
//! aloud once it is done, by the same player as the footer's Read Aloud button.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_tts::{ReadAloudController, TtsOwner, TtsService, TtsServiceStatus, TtsSettingsV1};

use super::{DesktopTtsState, Nudge, locked};
use crate::app::App;

/// Replies to read aloud when they end, and the message each must be when the chat named one.
type Waiting = Arc<Mutex<HashMap<String, Option<String>>>>;

/// The read-aloud requests of running replies.
#[derive(Default)]
pub(super) struct Queue {
    waiting: Waiting,
    /// The reply that just ended with a request.
    due: Option<(String, Option<String>)>,
}

/// The window's speech, for a tool call's own thread: reading a key can take a while.
pub(crate) struct Speech {
    service: Arc<TtsService>,
    owner: Arc<TtsOwner>,
    chat: Arc<ReadAloudController>,
    preview: Arc<ReadAloudController>,
    nudge: Nudge,
    waiting: Waiting,
}

fn voice_id(settings: &TtsSettingsV1) -> Value {
    settings.selected_voice.as_ref().map_or(Value::Null, |voice| voice.local_voice_id.as_str().into())
}

/// A settings value as it is saved.
fn saved(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).map_or(Value::Null, Value::from)
}

/// `settings`' fields that both answers show.
fn shown(settings: &TtsSettingsV1, credential_ready: bool, synthesis_ready: bool) -> Object {
    let shown = json!({
        "enabled": settings.enabled,
        "model": saved(&settings.model),
        "voiceId": voice_id(settings),
        "deliveryPreset": saved(&settings.delivery.preset),
        "credentialReady": credential_ready,
        "synthesisReady": synthesis_ready,
    });
    shown.as_object().cloned().unwrap_or_default()
}

impl DesktopTtsState {
    /// The speech controls, for another thread.
    pub(crate) fn speech(&self) -> Speech {
        Speech {
            service: Arc::clone(&self.service),
            owner: Arc::clone(&self.owner),
            chat: Arc::clone(&self.chat),
            preview: Arc::clone(&self.preview),
            nudge: self.nudge.clone(),
            waiting: Arc::clone(&self.queue.waiting),
        }
    }
}

impl Speech {
    fn status(&self) -> TtsServiceStatus {
        self.service.status(&self.owner, None)
    }

    /// Refuses speech the person has not set up.
    fn check_ready(&self) -> Result<(), String> {
        let status = self.status();
        if !status.settings.enabled {
            return Err("Text-to-Speech is turned off in Settings → Voice & Speech → Text to Speech.".to_owned());
        }
        if !status.credential_ready {
            return Err(
                "Text-to-Speech needs a Google API key in Settings → Voice & Speech → Text to Speech.".to_owned()
            );
        }
        Ok(())
    }

    /// The settings, whether they can speak, and the voices there are.
    pub(crate) fn describe(&self) -> Value {
        let status = self.status();
        let voices = self.service.list_starter_voices();
        let voices: Vec<Value> = voices
            .iter()
            .map(|voice| json!({ "id": voice.provider_voice_id.as_str(), "label": voice.name.as_str() }))
            .collect();
        let mut out = shown(&status.settings, status.credential_ready, status.synthesis_ready);
        out.insert("starterVoices", Value::from(voices));
        Value::Object(out)
    }

    /// Reads `chat_id`'s running reply aloud when it ends.
    pub(crate) fn read_when_done(&self, chat_id: &str, message_id: Option<&str>) -> Result<(), String> {
        self.check_ready()?;
        locked(&self.waiting).insert(chat_id.to_owned(), message_id.map(str::to_owned));
        Ok(())
    }

    /// Plays the voice sample.
    pub(crate) fn play_sample(&self) -> Result<(), String> {
        self.check_ready()?;
        self.preview.activate(None);
        let failed = self.preview.preview();
        self.nudge.nudge();
        failed.map_or(Ok(()), |error| Err(error.message))
    }

    /// Stops what speaks, and what `chat_id` waits to have read.
    pub(crate) fn silence(&self, chat_id: &str) {
        locked(&self.waiting).remove(chat_id);
        self.chat.stop();
        self.preview.stop();
        self.nudge.nudge();
    }

    /// Saves the named settings, and answers all of them.
    pub(crate) fn update(&self, patch: &Value) -> Result<Value, String> {
        let status = self.status();
        let current = &status.settings;
        let mut next = serde_json::Map::new();
        for name in ["enabled", "model"] {
            if let Some(value) = patch.get(name) {
                next.insert(name.to_owned(), super::to_serde(value));
            }
        }
        if let Some(voice) = patch.get("voiceId") {
            next.insert("selectedVoice".to_owned(), self.voice(voice)?);
        }
        let text = |name: &str| patch.get(name).and_then(Value::as_str);
        let flag = |name: &str| patch.get(name).and_then(Value::as_bool);
        if text("deliveryPreset").is_some() || text("deliveryNote").is_some() {
            let preset =
                text("deliveryPreset").map_or_else(|| super::to_serde(&saved(&current.delivery.preset)), Into::into);
            let note = text("deliveryNote").unwrap_or(&current.delivery.note);
            next.insert("delivery".to_owned(), serde_json::json!({ "preset": preset, "note": note }));
        }
        if flag("inlineCode").is_some() || flag("fencedCode").is_some() {
            let inline = flag("inlineCode").unwrap_or(current.reading.inline_code);
            let fenced = flag("fencedCode").unwrap_or(current.reading.fenced_code);
            next.insert("reading".to_owned(), serde_json::json!({ "inlineCode": inline, "fencedCode": fenced }));
        }
        let settings = self.service.update_settings(&self.owner, &status.settings_revision, &next.into())?.settings;
        let ready = status.credential_ready;
        Ok(Value::Object(shown(&settings, ready, settings.enabled && ready)))
    }

    /// The voice a chat named, by id or name, as a selection; null clears it.
    fn voice(&self, named: &Value) -> Result<serde_json::Value, String> {
        let Some(named) = named.as_str() else { return Ok(serde_json::Value::Null) };
        let voices = self.service.list_starter_voices();
        let is = |other: &str| other.to_lowercase() == named.to_lowercase();
        let Some(voice) = voices.iter().find(|voice| is(&voice.provider_voice_id) || is(&voice.name)) else {
            let names: Vec<&str> = voices.iter().map(|voice| voice.name.as_str()).collect();
            return Err(format!("Unknown TTS voice \"{named}\". Available voices: {}.", names.join(", ")));
        };
        Ok(serde_json::json!({ "kind": "prebuilt", "localVoiceId": voice.provider_voice_id }))
    }
}

/// `chat_id`'s reply ended. One that was stopped or failed is not read.
pub(crate) fn reply_ended(app: &mut App, chat_id: &str, read: bool) {
    let asked = locked(&app.tts.queue.waiting).remove(chat_id);
    if let Some(message_id) = asked.filter(|_| read) {
        app.tts.queue.due = Some((chat_id.to_owned(), message_id));
        app.tts.nudge.nudge();
    }
}

/// Reads the reply that just ended, when its chat is still the open one.
pub(super) fn read_due(app: &mut App) {
    let Some((chat_id, message_id)) = app.tts.queue.due.take() else { return };
    super::sync_transcript(app);
    let (open, reply) = &app.tts.followed;
    if *open != chat_id || reply.is_none() {
        return;
    }
    let (controller, nudge) = (Arc::clone(&app.tts.chat), app.tts.nudge.clone());
    std::thread::spawn(move || {
        controller.refresh_status(Some(&chat_id));
        let source = controller.head().latest_source.and_then(|latest| latest.source);
        let named = |id: &str| message_id.as_ref().is_none_or(|wanted| wanted == id);
        if let Some(source) = source.filter(|source| source.chat_id == chat_id && named(&source.message_id)) {
            // A failure shows on the reply's footer.
            drop(controller.start(source));
        }
        nudge.nudge();
    });
}
