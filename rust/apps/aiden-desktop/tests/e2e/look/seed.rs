//! The profile of the walk: the same records React's stubbed app answers with
//! (`rust/parity/fixtures/look/stories/full.json`), written where Aiden keeps them.

use std::path::Path;

use aiden_e2e::{AppHarness, Profile};
use serde_json::{Value, json};

pub(super) fn fixture(name: &str) -> Value {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures/look/stories").join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(file).expect("a fixture of the walk")).expect("JSON")
}

fn change(file: &Path, change: impl FnOnce(&mut Value)) {
    let mut value = std::fs::read_to_string(file)
        .ok()
        .map_or_else(|| json!({}), |raw| serde_json::from_str(&raw).expect("JSON in the profile"));
    change(&mut value);
    std::fs::write(file, value.to_string()).expect("write the profile");
}

/// Restarts the app over a used profile: chats, scheduled tasks, skills, connectors and usage.
pub(super) fn used_profile(app: AppHarness) -> AppHarness {
    let fixture = fixture("full");
    let channels = &fixture["channels"];
    let mut chats: Vec<&Value> =
        channels["chats:get"]["$byArg"].as_object().expect("chats").values().map(|read| &read["chat"]).collect();
    chats.sort_by_key(|chat| chat["createdAt"].as_i64());
    app.relaunch_with(|profile: &Profile| {
        let data = &profile.paths.user_data;
        let runs = channels["schedule:runs"]["$byArg"].as_object().expect("runs");
        change(&data.join("schedules.json"), |file| {
            *file = json!({ "version": 1, "tasks": channels["schedule:list"] });
        });
        change(&data.join("schedule-runs.json"), |file| {
            *file = Value::Array(runs.values().flat_map(|of| of.as_array().cloned().unwrap_or_default()).collect());
        });
        change(&data.join("usage.json"), |file| *file = fixture["usage"].clone());
        change(&profile.paths.config_dir.join("config.json"), |file| {
            file["skills"] = channels["skills:list"].clone();
            file["mcpServers"] = channels["mcp:list"].clone();
        });
        let folder = data.join("chats");
        std::fs::create_dir_all(&folder).expect("the chats folder");
        for chat in &chats {
            let id = chat["id"].as_str().expect("a chat id");
            std::fs::write(folder.join(format!("{id}.json")), chat.to_string()).expect("write a chat");
        }
        change(&folder.join("index.json"), |file| *file = channels["chats:list"].clone());
    })
}

/// Three saved dictations, one of them failed (the `dictation:historyList` answer of the
/// `voice-history` stop).
pub(super) fn dictations(app: &mut AppHarness) {
    use aiden_voice::history::{
        DictationHistoryOutcome, DictationHistoryProvider, DictationHistoryStatus, resolve_dictation_history_policy,
    };
    use aiden_voice::history_store::DictationHistoryRecord;
    let store = aiden_desktop::dictation::history_store(
        &app.paths().user_data,
        app.state().env.clock.clone(),
        resolve_dictation_history_policy(&app.state().services.settings.get_raw().unwrap_or_default()),
    );
    let said = |id: &str, text: &str, outcome| DictationHistoryRecord {
        id: id.to_owned(),
        status: DictationHistoryStatus::Completed,
        text: text.to_owned(),
        raw_text: None,
        error: None,
        provider: DictationHistoryProvider::Openai,
        model_id: Some("gpt-4o-mini-transcribe".to_owned()),
        duration_seconds: 4.0,
        outcome: Some(outcome),
        audio: None,
    };
    let record = |record| assert!(store.record(record).expect("History entry saved"), "history is on");
    record(said("h3", "Buy milk and call the plumber.", DictationHistoryOutcome::Copied));
    app.advance_clock(1_000);
    crate::voice_dictation::seed_failed_dictation(app, "h2");
    app.advance_clock(1_000);
    record(said("h1", "Ask the team to review the launch plan before Friday.", DictationHistoryOutcome::Pasted));
}
