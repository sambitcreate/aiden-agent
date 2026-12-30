//! `aiden_voice` (`voice-control-tool.ts`): reading replies aloud, voice preferences and the
//! dictation history. It never turns the cloud voice, dictation or Aiden Live on.

use std::sync::Arc;

use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::{Value, json};
use aiden_tools::seam::ToolSpec;

use super::{Call, Declaration, Outcome, Record, answer, outside_answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_voice";
/// Its `load_tools` line.
pub const SUMMARY: &str =
    "Read responses aloud with TTS, stop speech, adjust voice/dictation preferences, and search dictation history.";

const DEFAULT_RESULTS: usize = 10;
const MAX_RESULTS: usize = 20;
const MAX_SNIPPET_CHARS: usize = 240;
const MAX_TOTAL_CHARS: usize = 8 * 1024;

/// One past dictation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DictationEntry {
    /// Its id.
    pub id: String,
    /// When it was made, in milliseconds.
    pub created_at: i64,
    /// What was said.
    pub text: String,
    /// What transcribed it.
    pub provider: String,
    /// How long it took.
    pub duration_seconds: f64,
    /// The person starred it.
    pub starred: bool,
}

/// The app's voice features.
pub trait VoicePort: Send + Sync {
    /// Refuses a change or paid speech unless Controls in chat says "safe".
    fn check_change_allowed(&self) -> Result<(), String>;
    /// Refuses when Controls in chat is off.
    fn check_enabled(&self) -> Result<(), String>;
    /// `{ tts, dictation }`.
    fn status(&self) -> Result<Value, String>;
    /// Reads this reply aloud once it is done.
    fn speak_latest(&self, message_id: Option<&str>) -> Result<Value, String>;
    /// Plays the voice sample.
    fn preview_voice(&self) -> Result<Value, String>;
    /// Stops speech, waiting speech included.
    fn stop_speaking(&self) -> Result<Value, String>;
    /// Saves the named Text to Speech fields: `enabled` (only `false`), `model`, `voiceId`,
    /// `deliveryPreset`, `deliveryNote`, `inlineCode`, `fencedCode`.
    fn update_tts(&self, patch: &Value) -> Result<Value, String>;
    /// Saves the named settings.
    fn update_dictation(&self, patch: &Value) -> Result<Value, String>;
    /// The newest dictations that contain `query`, at most `limit`.
    fn search_dictation(&self, query: Option<&str>, limit: usize) -> Result<Vec<DictationEntry>, String>;
}

/// What the tool is declared with.
#[derive(Debug, Clone, Copy)]
pub struct VoiceLimits {
    /// The speech models there are.
    pub models: &'static [&'static str],
    /// The longest delivery note.
    pub delivery_note_max: usize,
    /// The chat may read the dictation history; one with no access may not.
    pub dictation_history: bool,
}

/// `createAidenVoiceTool`.
pub fn aiden_voice_tool(limits: VoiceLimits, port: Arc<dyn VoicePort>) -> ToolSpec {
    let voice_id = json!({ "anyOf": [schema::text(1, 80), { "type": "null" }] });
    let declaration = Declaration {
        name: TOOL_NAME,
        label: "Voice & Read Aloud",
        description: "Control Aiden's Text-to-Speech (read aloud, voice preview, stop speaking, voice/delivery preferences), adjust safe dictation preferences, or search local dictation history.".to_owned(),
        parameters: schema::exact(
            &[(
                "action",
                schema::one_of(&[
                    "status",
                    "speak_latest",
                    "preview_voice",
                    "stop_speaking",
                    "set_tts_prefs",
                    "set_dictation_prefs",
                    "search_dictation_history",
                ]),
            )],
            &[
                ("messageId", schema::text(1, 120)),
                ("enabled", schema::flag()),
                ("model", schema::text(1, 80)),
                ("voiceId", voice_id),
                ("deliveryPreset", schema::one_of(&["neutral", "conversational", "calm"])),
                ("deliveryNote", schema::short(limits.delivery_note_max)),
                ("inlineCode", schema::flag()),
                ("fencedCode", schema::flag()),
                ("dictationEnabled", schema::flag()),
                ("dictationCleanup", schema::flag()),
                ("dictationSounds", schema::flag()),
                ("dictationSilenceStop", schema::flag()),
                ("aidenLiveEnabled", schema::flag()),
                ("query", schema::short(200)),
                ("limit", schema::integer(1, MAX_RESULTS as i64)),
            ],
        ),
        cancelled: "Voice action was cancelled.",
    };
    tool(declaration, move |call| run(call, limits, port.as_ref()))
}

fn allowed(call: &Call<'_>, port: &dyn VoicePort) -> Result<(), String> {
    port.check_change_allowed()?;
    call.check()
}

/// The named arguments that were given, but only a `false` for the ones in `off_only`.
fn patch(call: &Call<'_>, names: &[&str], off_only: &[&str]) -> Option<Value> {
    let mut patch = Record::default();
    let mut any = false;
    for name in names {
        let value = call.args.get(name).filter(|value| !off_only.contains(name) || **value == Value::Bool(false));
        any |= value.is_some();
        patch = patch.maybe(name, value.cloned());
    }
    any.then(|| patch.build())
}

fn run(call: &Call<'_>, limits: VoiceLimits, port: &dyn VoicePort) -> Outcome {
    match call.text("action") {
        Some("status") => {
            let status = port.status()?;
            call.check()?;
            Ok(answer(&status))
        }
        Some("speak_latest") => {
            allowed(call, port)?;
            Ok(answer(&port.speak_latest(call.text("messageId"))?))
        }
        Some("preview_voice") => {
            allowed(call, port)?;
            Ok(answer(&port.preview_voice()?))
        }
        // Silence is always allowed.
        Some("stop_speaking") => Ok(answer(&port.stop_speaking()?)),
        Some("set_tts_prefs") => {
            if call.flag("enabled") == Some(true) {
                return Err("Enabling cloud Text-to-Speech requires explicit user confirmation. Open Settings → Voice & Speech → Text to Speech with aiden_open instead.".to_owned());
            }
            if let Some(model) = call.text("model").filter(|model| !limits.models.contains(model)) {
                return Err(format!("Unknown TTS model \"{model}\". Supported models: {}.", limits.models.join(", ")));
            }
            let names = ["enabled", "model", "voiceId", "deliveryPreset", "deliveryNote", "inlineCode", "fencedCode"];
            let patch = patch(call, &names, &["enabled"]).ok_or("Provide at least one TTS preference to update.")?;
            allowed(call, port)?;
            Ok(answer(&port.update_tts(&patch)?))
        }
        Some("set_dictation_prefs") => {
            let on = ["dictationEnabled", "aidenLiveEnabled"];
            if on.iter().any(|name| call.flag(name) == Some(true)) {
                return Err("Enabling microphone dictation or Aiden Live requires explicit user confirmation. Open Settings → Voice & Speech → Voice with aiden_open instead.".to_owned());
            }
            let names =
                ["dictationEnabled", "dictationCleanup", "dictationSounds", "dictationSilenceStop", "aidenLiveEnabled"];
            let patch = patch(call, &names, &on).ok_or("Provide at least one dictation preference to update.")?;
            allowed(call, port)?;
            Ok(answer(&port.update_dictation(&patch)?))
        }
        Some("search_dictation_history") => {
            if !limits.dictation_history {
                return Err("Searching dictation history is unavailable in a no-access chat.".to_owned());
            }
            port.check_enabled()?;
            call.check()?;
            search(call, port)
        }
        _ => Err("Unsupported aiden_voice action.".to_owned()),
    }
}

fn search(call: &Call<'_>, port: &dyn VoicePort) -> Outcome {
    let limit = call.count("limit", 1..=MAX_RESULTS, DEFAULT_RESULTS);
    let query = call.text("query").map(str::trim).filter(|query| !query.is_empty());
    let found = port.search_dictation(query, limit)?;
    call.check()?;
    let mut left = MAX_TOTAL_CHARS;
    let mut entries = Vec::new();
    for item in found.iter().take(limit) {
        if left == 0 {
            break;
        }
        let text = utf16_prefix(&item.text, MAX_SNIPPET_CHARS.min(left));
        left -= utf16_len(text);
        entries.push(
            Record::default()
                .with("id", item.id.as_str())
                .with("createdAt", item.created_at)
                .with("text", text)
                .with("provider", item.provider.as_str())
                .with("durationSeconds", item.duration_seconds)
                .maybe("starred", item.starred.then_some(true))
                .build(),
        );
    }
    // Dictations can hold text spoken into other apps.
    let count = entries.len();
    Ok(outside_answer(&json!({ "entries": entries, "count": count })))
}
