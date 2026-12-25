//! port-of: packages/cli/tests/parity.test.mjs

use std::fs;
use std::sync::Arc;

use aiden_agent_runtime::journal::JournalSession;
use aiden_agent_runtime::session::SessionPort as _;
use aiden_server::serve_parity::sessions_usage_cache::{
    PromptCacheResponse, PromptCacheSessionEntry, PromptCacheTelemetry, PromptCacheUsage, SessionManager,
    export_session, import_session, live_messages, message_text, pi_detect_cache_miss,
    prompt_cache_warms_since_last_response,
};
use aiden_server::serve_parity::state::atomic_json;
use serde_json::{Value, json};

use super::support::temp_dir;

/// ts: portable export and context projection include only the active branch
#[test]
fn portable_export_and_context_projection_include_only_active_branch() {
    let dir = temp_dir();
    let mut mgr = SessionManager::in_memory(dir.path()).unwrap();
    let first = mgr.append_message(json!({ "role": "user", "content": "Keep this", "timestamp": 100 }));
    mgr.append_message(json!({ "role": "user", "content": "Abandoned secret", "timestamp": 200 }));
    mgr.branch(&first);
    mgr.append_message(json!({ "role": "user", "content": "Active branch", "timestamp": 300 }));
    mgr.append_session_info("Test title");
    let target = dir.path().join("chat.aiden-chat.json");
    export_session(&mgr, &target).unwrap();

    let result: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(result["schema"], "aiden.chat.export");
    assert_eq!(result["version"], 1);
    assert_eq!(result["chat"]["title"], "Test title");
    let exported_contents: Vec<&str> =
        result["chat"]["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap()).collect();
    assert_eq!(exported_contents, vec!["Keep this", "Active branch"]);

    let live: Vec<String> = live_messages(&mgr).iter().map(|m| message_text(&m["content"])).collect();
    assert_eq!(live, vec!["Keep this", "Active branch"]);
}

/// ts: portable chat import persists user-only conversations and never changes its source
#[tokio::test]
async fn portable_chat_import_persists_user_only_conversations_and_never_changes_source() {
    let dir = temp_dir();
    let source = dir.path().join("source.aiden-chat.json");
    atomic_json(
        &source,
        &json!({
            "schema": "aiden.chat.export",
            "version": 1,
            "chat": { "title": "Imported chat", "messages": [{ "id": "one", "role": "user", "content": "Hello", "createdAt": 100 }] }
        }),
    )
    .unwrap();
    let before = fs::read(&source).unwrap();
    let result = import_session(&dir.path().join("agent"), dir.path(), &source).await.unwrap();
    assert_eq!(result["messages"], 1);
    let imported_path = std::path::PathBuf::from(result["path"].as_str().unwrap());
    assert_ne!(imported_path, source);
    let imported = SessionManager::open(&imported_path).unwrap();
    assert_eq!(imported.get_session_name().as_deref(), Some("Imported chat"));
    assert_eq!(message_text(&imported.build_session_context_messages()[0]["content"]), "Hello");
    assert_eq!(fs::read(&source).unwrap(), before);
}

/// ts: portable chat import keeps assistant attachments through a CLI export round trip
#[tokio::test]
async fn portable_chat_import_keeps_assistant_attachments_through_export_round_trip() {
    let dir = temp_dir();
    let source = dir.path().join("source.aiden-chat.json");
    let target = dir.path().join("again.aiden-chat.json");
    let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let image = json!({
        "id": "generated-dot",
        "kind": "image",
        "name": "Generated image.png",
        "mimeType": "image/png",
        "size": 70,
        "data": data
    });
    atomic_json(
        &source,
        &json!({
            "schema": "aiden.chat.export",
            "version": 1,
            "chat": {
                "title": "Images",
                "messages": [
                    { "id": "one", "role": "user", "content": "Draw a dot", "createdAt": 100 },
                    { "id": "two", "role": "assistant", "content": "Here it is", "createdAt": 200, "attachments": [image] },
                    { "id": "three", "role": "user", "content": "Thanks", "createdAt": 300 },
                ]
            }
        }),
    )
    .unwrap();
    let result = import_session(&dir.path().join("agent"), dir.path(), &source).await.unwrap();
    assert_eq!(result["messages"], 3);
    let imported_path = std::path::PathBuf::from(result["path"].as_str().unwrap());
    let mut imported = SessionManager::open(&imported_path).unwrap();
    let ctx: Vec<(String, String)> = imported
        .build_session_context_messages()
        .iter()
        .map(|m| (m["role"].as_str().unwrap().to_owned(), message_text(&m["content"])))
        .collect();
    assert_eq!(
        ctx,
        vec![
            ("user".into(), "Draw a dot".into()),
            ("assistant".into(), "Here it is".into()),
            ("user".into(), "Thanks".into())
        ]
    );
    export_session(&imported, &target).unwrap();
    let exported: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(exported["chat"]["messages"][1]["attachments"], json!([image]));

    // Re-importing the CLI journal keeps the assistant's attachment, outside model context.
    let journal_before = fs::read(&imported_path).unwrap();
    let again = import_session(&dir.path().join("agent"), dir.path(), &imported_path).await.unwrap();
    assert_eq!(fs::read(&imported_path).unwrap(), journal_before);
    let reimported = SessionManager::open(std::path::Path::new(again["path"].as_str().unwrap())).unwrap();
    assert!(
        !reimported
            .build_session_context_messages()
            .iter()
            .any(|m| { m["content"].as_array().is_some_and(|a| a.iter().any(|p| p["type"] == "image")) })
    );
    let second = dir.path().join("second.aiden-chat.json");
    export_session(&reimported, &second).unwrap();
    let second_val: Value = serde_json::from_str(&fs::read_to_string(&second).unwrap()).unwrap();
    assert_eq!(second_val["chat"]["messages"][1]["attachments"], json!([image]));

    // Branching at the assistant keeps its attachment; abandoned continuation is gone.
    let assistant_id = imported
        .get_branch()
        .into_iter()
        .find(|e| e["type"] == "message" && e["message"]["role"] == "assistant")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    imported.branch(&assistant_id);
    imported.append_message(json!({ "role": "user", "content": "Make it bigger", "timestamp": 400 }));
    let branched = dir.path().join("branched.aiden-chat.json");
    export_session(&imported, &branched).unwrap();
    let bval: Value = serde_json::from_str(&fs::read_to_string(&branched).unwrap()).unwrap();
    let contents: Vec<&str> =
        bval["chat"]["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap()).collect();
    assert_eq!(contents, vec!["Draw a dot", "Here it is", "Make it bigger"]);
    assert_eq!(bval["chat"]["messages"][1]["attachments"], json!([image]));
}

/// ts: desktop v4 import reads through the repository port into an independent CLI journal
#[tokio::test]
async fn desktop_v4_import_reads_into_independent_cli_journal() {
    let dir = temp_dir();
    let desktop_journal = dir.path().join("desktop-chat.jsonl");
    let session = JournalSession::create(
        &desktop_journal,
        "desktop-chat",
        dir.path().display().to_string(),
        100.0,
        Some(aiden_json::parse(r#"{"title":"Desktop chat"}"#).unwrap()),
        Arc::new(aiden_core::SystemClock::new()),
        Arc::new(aiden_core::RandomIds),
    )
    .unwrap();
    for message in [
        json!({ "role": "user", "content": "From desktop", "timestamp": 100 }),
        json!({ "role": "system", "content": "", "sections": { "design-canvas-status": "Design canvas right now: The canvas has 1 frame." }, "timestamp": 101 }),
    ] {
        session.append_message(&serde_json::from_value(message).unwrap()).await.unwrap();
    }
    drop(session);
    let before = fs::read(&desktop_journal).unwrap();
    let imported = import_session(&dir.path().join("agent"), dir.path(), &desktop_journal).await.unwrap();
    assert_eq!(imported["messages"], 1);
    let opened = SessionManager::open(std::path::Path::new(imported["path"].as_str().unwrap())).unwrap();
    assert_eq!(opened.get_session_name().as_deref(), Some("Desktop chat"));
    assert_eq!(message_text(&opened.build_session_context_messages()[0]["content"]), "From desktop");
    assert_eq!(fs::read(&desktop_journal).unwrap(), before);
}

/// ts: prompt-cache miss detection agrees with Pi's detectCacheMiss over a mixed session
#[test]
fn prompt_cache_miss_detection_agrees_with_pi_over_mixed_session() {
    let catalog = |provider: &str, id: &str| -> f64 {
        match (provider, id) {
            ("acme", "large") => 0.3,
            ("acme", "small") => 0.1,
            _ => 0.0,
        }
    };
    let mut seed: u64 = 7;
    let mut next = |n: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut telemetry = PromptCacheTelemetry::new();
    let mut entries: Vec<PromptCacheSessionEntry> = Vec::new();
    let mut clock: i64 = 1_000_000;
    let mut size: i64 = 4_000;
    let mut compared = 0usize;
    let mut misses = 0usize;

    for turn in 0..200 {
        let roll = next(20);
        clock += if roll == 0 { 6 * 60_000 } else { 1_000 + (next(60_000) as i64) };
        if roll == 1 {
            entries.push(PromptCacheSessionEntry::Compaction);
            telemetry.reset("chat");
            size = 3_000;
            continue;
        }
        let id = if next(10) == 0 { "small" } else { "large" };
        if roll == 2 {
            let warm = PromptCacheResponse {
                provider: "acme".to_owned(),
                model: id.to_owned(),
                timestamp: clock,
                usage: PromptCacheUsage {
                    input: 1,
                    cache_read: size,
                    cache_write: 0,
                    cost_input: 0.0,
                    cost_cache_read: (size as f64) * 0.3e-6,
                    cost_cache_write: 0.0,
                },
            };
            entries.push(PromptCacheSessionEntry::CacheWarm(warm));
            continue;
        }
        size += next(3_000) as i64;
        let shape = next(4);
        let cache_read = match shape {
            0 => 0,
            1 => size - (next(2_000) as i64),
            _ => (size - 500 - (next(500) as i64)).max(0),
        };
        let cache_write = if shape == 3 { 0 } else { (next(2) * next(4_000)) as i64 };
        let mut input = (size - cache_read).max(0) + if roll == 3 { 0 } else { next(200) as i64 };
        let (cr, cw) = if roll == 4 {
            input = 0;
            (0, 0)
        } else {
            (cache_read, cache_write)
        };
        let msg = PromptCacheResponse {
            provider: "acme".to_owned(),
            model: id.to_owned(),
            timestamp: clock,
            usage: PromptCacheUsage {
                input,
                cache_read: cr,
                cache_write: cw,
                cost_input: (input as f64) * 3e-6,
                cost_cache_read: (cr as f64) * 0.3e-6,
                cost_cache_write: (cw as f64) * 3.75e-6,
            },
        };
        let expected = pi_detect_cache_miss(&entries, &msg, &catalog);
        // Feed warms twice (idempotent, as `aiden serve` does).
        for warm in prompt_cache_warms_since_last_response(&entries) {
            telemetry.observe_warm("chat", &warm);
        }
        for warm in prompt_cache_warms_since_last_response(&entries) {
            telemetry.observe_warm("chat", &warm);
        }
        let actual = telemetry.complete_request("chat", Some(catalog("acme", id)), &msg);
        entries.push(PromptCacheSessionEntry::AssistantMessage(msg));
        compared += 1;
        if expected.is_some() {
            misses += 1;
        }
        assert_eq!(actual, expected, "mismatch on turn {turn}");
    }
    assert!(compared > 100 && misses > 10, "misses={misses}, compared={compared}");
}
