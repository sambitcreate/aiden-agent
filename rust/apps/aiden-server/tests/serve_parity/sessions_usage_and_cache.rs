//! port-of: packages/cli/tests/parity.test.mjs

use std::fs;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use aiden_agent_runtime::journal::JournalSession;
use aiden_agent_runtime::session::SessionPort as _;
use aiden_server::serve_parity::sessions_usage_cache::{
    PromptCacheResponse, PromptCacheSessionEntry, PromptCacheTelemetry, PromptCacheUsage, SessionManager, UsageIoHooks,
    execute_cli_advisor_attempt, export_session, import_session, live_messages, message_text, pi_detect_cache_miss,
    prompt_cache_warms_since_last_response, record_usage, record_usage_record, record_usages, record_usages_with_hooks,
    usage_summary,
};
use aiden_server::serve_parity::state::atomic_json;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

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

/// ts: source-attributed usage is stored in the desktop ledger format
#[tokio::test]
async fn source_attributed_usage_stored_in_desktop_ledger_format() {
    let dir = temp_dir();
    let msg = json!({
        "role": "assistant",
        "provider": "test",
        "model": "test",
        "timestamp": 1_762_084_800_000i64,
        "stopReason": "stop",
        "content": [],
        "usage": { "input": 10, "output": 5, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 15, "cost": { "input": 0.1, "output": 0.2, "cacheRead": 0, "cacheWrite": 0, "total": 0.3 } }
    });
    let (a, b) =
        tokio::join!(record_usage(dir.path(), "chat", &msg, None), record_usage(dir.path(), "advisor", &msg, None));
    a.unwrap();
    b.unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(dir.path().join("usage.json")).unwrap()).unwrap();
    assert_eq!(raw["version"], 1);
    let mut sources: Vec<&str> =
        raw["buckets"].as_array().unwrap().iter().map(|b| b["source"].as_str().unwrap()).collect();
    sources.sort();
    assert_eq!(sources, vec!["advisor", "chat"]);
    let total_tokens: f64 =
        raw["buckets"].as_array().unwrap().iter().map(|b| b["tokens"]["total"].as_f64().unwrap()).sum();
    assert_eq!(total_tokens, 30.0);
}

/// ts: a turn's usage recorded as one batch leaves the same ledger as recording each message, and skips a message it cannot read
#[tokio::test]
async fn turn_usage_recorded_as_batch_matches_single_and_skips_unreadable() {
    let batched = temp_dir();
    let single = temp_dir();
    let mk = |provider: &str, model: &str, stop_reason: &str, ts: i64, usage: Value| {
        json!({
            "role": "assistant",
            "provider": provider,
            "model": model,
            "timestamp": ts,
            "stopReason": stop_reason,
            "content": [],
            "usage": usage,
        })
    };
    let u_std = json!({ "input": 10, "output": 5, "cacheRead": 2, "cacheWrite": 0, "totalTokens": 17, "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0.3 } });
    let u_zero = json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0.0 } });
    let turn = vec![
        mk("test", "one", "stop", 1_793_620_800_000, u_std.clone()),
        mk("test", "two", "toolUse", 1_793_620_800_000, u_std.clone()),
        Value::Null,
        mk("test", "one", "aborted", 1_793_620_800_000, u_zero),
        mk("ollama", "local", "error", 1_793_620_800_000, u_std.clone()),
        mk("test", "one", "length", 1_793_707_200_000, Value::Null),
        mk("test", "one", "stop", 1_793_620_800_000, u_std),
    ];
    let prior = json!({
        "timestamp": 1_793_534_400_000i64,
        "source": "advisor",
        "providerId": "p",
        "providerLabel": "p",
        "modelId": "m",
        "modelLabel": "m",
        "local": false,
        "status": "failed",
        "tokens": null,
        "costStatus": "unavailable"
    });
    record_usage_record(batched.path(), &prior, Some("attempt")).await.unwrap();
    record_usage_record(single.path(), &prior, Some("attempt")).await.unwrap();

    record_usages(batched.path(), "chat", &turn).await.unwrap();
    for entry in &turn {
        let _ignored = record_usage(single.path(), "chat", entry, None).await;
    }
    let ledger = |d: &std::path::Path| -> Value {
        serde_json::from_str(&fs::read_to_string(d.join("usage.json")).unwrap()).unwrap()
    };
    assert_eq!(ledger(batched.path()), ledger(single.path()));
    assert_eq!(usage_summary(batched.path()).await.unwrap()["totals"]["requests"], 7);
    assert_eq!(ledger(batched.path())["accountedAttempts"].as_array().unwrap().len(), 1);

    let empty = temp_dir();
    record_usages(empty.path(), "chat", &[]).await.unwrap();
    assert!(!empty.path().join("usage.json").exists());
}

/// ts: a turn's usage batch survives a transient ledger failure without losing or doubling records
#[tokio::test]
async fn turn_usage_batch_survives_transient_ledger_failure_without_losing_or_doubling() {
    let mk = |model: &str| {
        json!({
            "role": "assistant",
            "provider": "test",
            "model": model,
            "timestamp": 1_793_620_800_000i64,
            "stopReason": "stop",
            "content": [],
            "usage": { "input": 10, "output": 5, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 15, "cost": { "total": 0.3 } }
        })
    };
    let turn = vec![mk("one"), mk("two"), mk("three")];
    let expected = temp_dir();
    record_usages(expected.path(), "chat", &turn).await.unwrap();
    let ledger = |d: &std::path::Path| -> Value {
        serde_json::from_str(&fs::read_to_string(d.join("usage.json")).unwrap()).unwrap()
    };

    // 1. First read fails -> retried per-record, exact same ledger.
    let read_fails = temp_dir();
    let hooks1 = UsageIoHooks::default();
    hooks1.fail_read_once.store(1, Ordering::SeqCst);
    record_usages_with_hooks(read_fails.path(), "chat", &turn, Some(hooks1.clone())).await.unwrap();
    assert!(hooks1.read_calls.load(Ordering::SeqCst) > 1);
    assert_eq!(ledger(read_fails.path()), ledger(expected.path()));

    // 2. Directory fsync fails after rename -> verified landed, not double-counted.
    let sync_fails = temp_dir();
    let hooks2 = UsageIoHooks::default();
    hooks2.fail_fsync_once.store(1, Ordering::SeqCst);
    record_usages_with_hooks(sync_fails.path(), "chat", &turn, Some(hooks2.clone())).await.unwrap();
    assert_eq!(hooks2.fsync_calls.load(Ordering::SeqCst), 1);
    assert_eq!(ledger(sync_fails.path()), ledger(expected.path()));
    assert_eq!(usage_summary(sync_fails.path()).await.unwrap()["totals"]["requests"], 3);

    // 3. Fsync fails AND verification read fails -> unverifiable, not retried, no doubling.
    let unverifiable = temp_dir();
    let hooks3 = UsageIoHooks::default();
    hooks3.fail_fsync_once.store(1, Ordering::SeqCst);
    hooks3.fail_read_on_call.store(2, Ordering::SeqCst);
    record_usages_with_hooks(unverifiable.path(), "chat", &turn, Some(hooks3.clone())).await.unwrap();
    assert_eq!(hooks3.read_calls.load(Ordering::SeqCst), 2);
    assert_eq!(ledger(unverifiable.path()), ledger(expected.path()));
    assert_eq!(usage_summary(unverifiable.path()).await.unwrap()["totals"]["requests"], 3);

    // 4. Lease release fails after rename -> not retried, no doubling.
    let rel_fails = temp_dir();
    let hooks4 = UsageIoHooks::default();
    hooks4.fail_release_once.store(1, Ordering::SeqCst);
    record_usages_with_hooks(rel_fails.path(), "chat", &turn, Some(hooks4.clone())).await.unwrap();
    assert_eq!(hooks4.release_calls.load(Ordering::SeqCst), 1);
    assert_eq!(ledger(rel_fails.path()), ledger(expected.path()));
    assert_eq!(usage_summary(rel_fails.path()).await.unwrap()["totals"]["requests"], 3);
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

/// ts: advisor attempt accounting keeps recording usage past any number of attempts
#[tokio::test]
async fn advisor_attempt_accounting_keeps_recording_usage_past_any_number_of_attempts() {
    let dir = temp_dir();
    let file = dir.path().join("usage.json");
    let rec = json!({
        "timestamp": 1,
        "source": "advisor",
        "providerId": "p",
        "providerLabel": "p",
        "modelId": "m",
        "modelLabel": "m",
        "local": false,
        "status": "failed",
        "tokens": null,
        "costStatus": "unavailable"
    });
    record_usage_record(dir.path(), &rec, None).await.unwrap();
    let seeded: Vec<String> = (0..100_000u64).map(|i| format!("{i:064x}")).collect();
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    doc["accountedAttempts"] = json!(seeded);
    fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();

    record_usage_record(dir.path(), &rec, Some("fresh-attempt")).await.unwrap();
    record_usage_record(dir.path(), &rec, Some("fresh-attempt")).await.unwrap();
    record_usage_record(dir.path(), &rec, Some("another-attempt")).await.unwrap();
    record_usage_record(dir.path(), &rec, Some("another-attempt")).await.unwrap();

    let summary = usage_summary(dir.path()).await.unwrap();
    assert_eq!(summary["totals"]["requests"], 3);
    let after: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert!(after["accountedAttempts"].as_array().unwrap().len() < 100_000);
}

/// ts: failed advisor attempts retain unknown usage and persist idempotently
#[tokio::test]
async fn failed_advisor_attempts_retain_unknown_usage_and_persist_idempotently() {
    let dir = temp_dir();
    let rec = json!({
        "source": "advisor",
        "providerId": "test",
        "providerLabel": "Test",
        "modelId": "model",
        "modelLabel": "Model",
        "local": false,
        "status": "failed",
        "tokens": null,
        "costStatus": "unavailable"
    });
    let (a, b) = tokio::join!(
        record_usage_record(dir.path(), &rec, Some("attempt-one")),
        record_usage_record(dir.path(), &rec, Some("attempt-one"))
    );
    a.unwrap();
    b.unwrap();
    let mut cancelled = rec.clone();
    cancelled["status"] = json!("cancelled");
    record_usage_record(dir.path(), &cancelled, Some("attempt-two")).await.unwrap();
    let completed = json!({
        "source": "chat",
        "providerId": "test",
        "providerLabel": "Test",
        "modelId": "model",
        "modelLabel": "Model",
        "local": false,
        "status": "completed",
        "tokens": { "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "reasoning": 0, "total": 2 },
        "costStatus": "reported",
        "costUsd": 0.01
    });
    record_usage_record(dir.path(), &completed, None).await.unwrap();
    record_usage_record(dir.path(), &rec, Some("attempt-one")).await.unwrap();

    let summary = usage_summary(dir.path()).await.unwrap();
    assert_eq!(summary["totals"]["requests"], 3);
    assert_eq!(summary["totals"]["failedRequests"], 1);
    assert_eq!(summary["totals"]["cancelledRequests"], 1);
    assert_eq!(summary["totals"]["unmeteredRequests"], 2);
    assert_eq!(summary["totals"]["unpricedHostedRequests"], 2);
}

/// ts: CLI advisor failures and cancellation persist unknown attempts before marking usage
#[tokio::test]
async fn cli_advisor_failures_and_cancellation_persist_unknown_attempts() {
    for mode in ["failed", "cancelled", "persistence-failed"] {
        let dir = temp_dir();
        if mode == "persistence-failed" {
            fs::create_dir(dir.path().join("usage.json")).unwrap();
        }
        let cancel = CancellationToken::new();
        let _ignored = execute_cli_advisor_attempt(dir.path(), "advisor-fixture", "reviewer", cancel, |tok| {
            if mode == "cancelled" {
                tok.cancel();
            }
            Err("Provider failed before response".to_owned())
        })
        .await
        .unwrap();
        let doc: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join("advisor/advisor-attempts.json")).unwrap())
                .unwrap();
        let attempt = &doc["attempts"][0];
        assert_eq!(attempt["state"], if mode == "cancelled" { "cancelled" } else { "failed" });
        assert_eq!(attempt["usageRecorded"], mode != "persistence-failed");
        if mode != "persistence-failed" {
            let summary = usage_summary(dir.path()).await.unwrap();
            assert_eq!(summary["totals"]["requests"], 1);
            assert_eq!(summary["totals"]["unmeteredRequests"], 1);
            assert_eq!(summary["totals"]["unpricedHostedRequests"], 1);
            let ledger: Value =
                serde_json::from_str(&fs::read_to_string(dir.path().join("usage.json")).unwrap()).unwrap();
            assert_eq!(ledger["accountedAttempts"].as_array().unwrap().len(), 1);
        }
    }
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
