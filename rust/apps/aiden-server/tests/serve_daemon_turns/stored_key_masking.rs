//! Rust-only: a stored provider key without a known shape never reaches a chat, `serve.log` or a
//! command's output, also when the provider's answer repeats it.

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;
use aiden_shared::command_output::redact_command_output_line;

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, begin_turn, large_prompt_reply, read_json_file, reply,
};

const KEY: &str = "bramble-salmon-sixteen-clocks";
const NEXT_KEY: &str = "juniper-falcon-thirty-spoons";
const NAMED_KEY: &str = "thistle-badger-seventy-lamps";

/// The gateway refuses the request and repeats the key it was sent.
fn refuse_and_repeat_the_key() -> StepFn {
    Box::new(|stream, _, headers| {
        let sent = headers["authorization"].trim_start_matches("Bearer ").to_owned();
        let body = format!("no account for {sent}");
        let head = format!("HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
        stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes())).ok();
        stream.flush().ok();
    })
}

fn save_key(f: &DaemonFixture, key: &str) {
    let file = f.dir.join("models.json");
    let mut models = read_json_file(&file).as_object().unwrap().clone();
    let mut providers = models.get("providers").and_then(Value::as_object).unwrap().clone();
    let mut provider = providers.get(&f.provider_id).and_then(Value::as_object).unwrap().clone();
    provider.insert("apiKey", Value::from(key));
    providers.insert(f.provider_id.as_str(), Value::Object(provider));
    models.insert("providers", Value::Object(providers));
    atomic_json(&file, &Value::Object(models)).unwrap();
}

async fn turn(f: &DaemonFixture, stream: &str) -> Vec<(String, Value)> {
    let options = BeginTurnOpts { stream_id: Some(stream.to_owned()), create: stream == "1", ..Default::default() };
    let started = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "masked", options).await.unwrap();
    f.daemon.wait_for_chat_idle("masked").await;
    started.owner.all_events()
}

fn text_of(events: &[(String, Value)]) -> String {
    events.iter().map(|(channel, event)| format!("{channel} {}\n", aiden_json::to_string(event))).collect()
}

fn command_shows(text: &str) -> bool {
    redact_command_output_line(&format!("no account for {text}\n")).contains(text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_the_provider_repeats_stays_out_of_the_chat_the_log_and_command_output() {
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let lines = Arc::clone(&log);
    let f = DaemonFixture::new(FixtureOptions {
        on_diagnostic: Some(Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_owned()))),
        ..FixtureOptions::default()
    })
    .await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
    save_key(&f, KEY);

    f.server.push_step(refuse_and_repeat_the_key());
    let refused = text_of(&turn(&f, "1").await);
    assert!(refused.contains("no account for [redacted]"), "the cause stays readable: {refused}");
    assert!(!refused.contains(KEY), "{refused}");
    assert!(!command_shows(KEY));

    // `serve.log` gets the provider's answer when compaction after a reply fails.
    f.server.push_step(reply("Warm."));
    turn(&f, "2").await;
    f.server.push_step(large_prompt_reply("Big."));
    f.server.push_step(refuse_and_repeat_the_key());
    let compacted = text_of(&turn(&f, "3").await);
    let logged = log.lock().unwrap().join("\n");
    assert!(logged.contains("auto-compaction failed"), "{logged}");
    assert!(!logged.contains(KEY) && !compacted.contains(KEY), "{logged}\n{compacted}");

    // A new key takes the old one's place, and a removed provider's key is an ordinary word again.
    save_key(&f, NEXT_KEY);
    f.server.push_step(reply("New key."));
    turn(&f, "4").await;
    assert!(command_shows(KEY) && !command_shows(NEXT_KEY));
    atomic_json(&f.dir.join("models.json"), &json!({ "providers": {} })).unwrap();
    let options = BeginTurnOpts { stream_id: Some("5".to_owned()), create: false, ..Default::default() };
    drop(begin_turn(&f.daemon, &f.workspace, &f.provider_id, "masked", options).await);
    f.daemon.wait_for_chat_idle("masked").await;
    assert!(command_shows(NEXT_KEY));
    f.daemon.stop().await;
}

/// Rust-only: a key that `models.json` only names (`$GATEWAY_PASS`) is masked as the provider got it,
/// until the file names another
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_from_a_named_variable_is_masked_until_it_is_no_longer_configured() {
    let env = Some(EnvSnapshot::from_pairs([("GATEWAY_PASS", NAMED_KEY)]));
    let f = DaemonFixture::new(FixtureOptions { env, ..FixtureOptions::default() }).await;
    save_key(&f, "$GATEWAY_PASS");
    f.server.push_step(refuse_and_repeat_the_key());
    let refused = text_of(&turn(&f, "1").await);
    assert!(refused.contains("no account for [redacted]") && !refused.contains(NAMED_KEY), "{refused}");
    assert!(!command_shows(NAMED_KEY));
    save_key(&f, "another-otter-fifty-drums");
    f.server.push_step(reply("New key."));
    turn(&f, "2").await;
    assert!(command_shows(NAMED_KEY));
    // Joined to text, the variable's value alone is still the secret.
    save_key(&f, "team-${GATEWAY_PASS}");
    f.server.push_step(reply("Joined key."));
    turn(&f, "3").await;
    assert!(!command_shows(NAMED_KEY));
    f.daemon.stop().await;
}
