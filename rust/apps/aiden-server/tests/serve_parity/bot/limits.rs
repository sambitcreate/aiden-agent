//! The limits of a Bot on `aiden serve` hold or the Bot does nothing: limits an earlier version of this
//! server kept, records that can't be read, and another account behind a connection.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aiden_core::EnvSnapshot;
use aiden_server::serve_parity::credentials::{CliProviderCredentials, InsightCredentials};
use aiden_server::serve_parity::mcp_and_oauth::{mcp_credential_id, mcp_oauth_binding_for_server};
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::CliBots;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::serve_parity::bot::routine_turns::{Host, Reply};
use crate::serve_parity::bot::setup::{Ticked, tick};
use crate::serve_parity::support::temp_dir;

const SAVE_AGAIN: &str = "This Bot has access limits from an earlier version of this server";
/// main/services/bot-runtime-authority.ts:54.
const CHANGED: &str = "This Bot's available capabilities changed. Start again after reviewing access.";

async fn send(host: &Host, text: &str) -> Result<Value, String> {
    host.bots.send_durable(&host.bot_id, text, None, None).await
}

/// rust-only: earlier versions of this server kept a Bot's limits in files of their own, which main never
/// had. They are not guessed at, and never dropped by themselves.
#[tokio::test(flavor = "multi_thread")]
async fn limits_an_earlier_version_kept_hold_the_bot_until_its_access_is_saved_again() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let grants = host.dir.join("authority").join("bot-grants.json");
    let meta = host.dir.join("bot-service").join("bot-meta.json");
    let other = json!({ "allowedTools": ["read_file"] });
    let kept = [
        (&grants, json!({ "accessMode": "custom", "allowedTools": ["read_file"] })),
        (&meta, json!({ "customTools": ["read_file"] })),
        (&meta, json!({ "approvalMode": "always" })),
        (&meta, json!({ "accessMode": "custom" })),
        (&grants, json!("custom")),
        (&meta, json!(["read_file"])),
        (&meta, json!(null)),
    ];
    for (file, limits) in kept {
        atomic_json(file, &json!({ (host.bot_id.clone()): limits, "bot:other": other })).unwrap();
        let refused = send(&host, "Hello").await.unwrap_err();
        assert!(refused.contains(SAVE_AGAIN), "{limits}: {refused}");
        assert_eq!(host.asked(), 0, "nothing reached the model");

        tick(&host.bots, &host.bot_id, &Ticked::default()).await;
        let left: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(left, json!({ "bot:other": other }), "only this Bot's old limits are gone");
        fs::remove_file(file).unwrap();
    }

    // Nobody knows what such a file limited, so saving again does not help.
    for (file, unreadable) in
        [(&grants, "{"), (&grants, "[]"), (&grants, "null"), (&meta, "{"), (&meta, r#"["read_file"]"#), (&meta, "null")]
    {
        fs::write(file, unreadable).unwrap();
        for when in ["before", "after"] {
            let refused = send(&host, "Hello").await.unwrap_err();
            assert!(refused.contains("Cannot read"), "{unreadable} {when} its access was saved: {refused}");
            tick(&host.bots, &host.bot_id, &Ticked::default()).await;
        }
        assert_eq!(fs::read_to_string(file).unwrap(), unreadable);
        fs::remove_file(file).unwrap();
    }
    assert_eq!(host.asked(), 0);

    host.script([Reply::Say("Hi.")]);
    assert_eq!(send(&host, "Hello").await.unwrap()["reply"], "Hi.");
    host.close().await;
}

/// `createBotCapabilityStateCheckpoint` (main/services/bot-capability-state-checkpoint.ts:280-420): what
/// was saved, and the record beside it that says which save was the last, must both be there and agree.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_whose_saved_access_cannot_be_trusted_does_nothing() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let state = host.dir.join("bot-service").join("bot-capabilities.json");
    let anchor = host.dir.join("authority").join("bot-anchor.json");
    let marker = host.dir.join("authority").join("bot-bootstrap.json");
    let older = fs::read(&state).unwrap();
    tick(&host.bots, &host.bot_id, &Ticked { shell: true, ..Ticked::default() }).await;
    host.bots.stop().await;

    let open = async || {
        let bots = CliBots::create(
            &host.dir,
            Arc::clone(&host.daemon),
            &EnvSnapshot::from_pairs(Vec::<(String, String)>::new()),
        );
        let bots = Arc::new(bots.map_err(|error| error.to_string())?);
        bots.ensure_init().await.map_err(|error| error.to_string())?;
        let answer = bots.send_durable(&host.bot_id, "Hello", None, None).await;
        bots.stop().await;
        answer
    };
    let damage: [(&str, &std::path::Path, Option<&[u8]>); 6] = [
        ("unreadable access", &state, Some(b"{")),
        ("no saved access", &state, None),
        ("older access", &state, Some(&older)),
        ("unreadable anchor", &anchor, Some(b"{")),
        ("no anchor", &anchor, None),
        ("unreadable marker", &marker, Some(b"{")),
    ];
    for (what, file, content) in damage {
        let good = fs::read(file).unwrap();
        match content {
            Some(content) => fs::write(file, content).unwrap(),
            None => fs::remove_file(file).unwrap(),
        }
        assert!(open().await.is_err(), "{what}: the Bot worked");
        assert_eq!(host.asked(), 0, "{what}: the model was asked");
        fs::write(file, good).unwrap();
    }
    host.script([Reply::Say("Hi.")]);
    assert_eq!(open().await.unwrap()["reply"], "Hi.");
    host.close().await;
}

/// The signature of `inspectMcpScopes` (packages/cli/src/bots.ts:380-388), through the Bot whose access
/// holds the connection.
#[tokio::test(flavor = "multi_thread")]
async fn another_account_behind_a_connection_needs_the_person_again() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let (calendar, calls) = host.connect_calendar(&["add"]).await;
    let server = json!({
        "id": "srv-cal", "name": "Calendar", "transport": "http", "url": calendar.base_url(), "enabled": true,
        "oauth": true,
    });
    atomic_json(&host.dir.join("aiden-mcp.json"), &json!([server])).unwrap();
    let sign_in = async |account: &str, token: &str| {
        let session = json!({
            "authorizationBinding": mcp_oauth_binding_for_server(&server).unwrap(),
            "clientInformation": { "client_id": "registered" },
            "grantId": account,
            "tokens": { "access_token": token, "token_type": "Bearer", "expires_in": 3600 },
        });
        InsightCredentials::new(&host.dir).write(&mcp_credential_id(&server), &session.to_string()).await.unwrap();
    };
    sign_in("ada", "first").await;
    let ticked = Ticked { connections: &["Calendar"], ..Ticked::default() };
    tick(&host.bots, &host.bot_id, &ticked).await;
    host.script([Reply::Say("One.")]);
    assert_eq!(send(&host, "Hello").await.unwrap()["reply"], "One.");
    assert!(host.asked.lock().unwrap().last().unwrap().contains("srv-cal__add"), "the connection is offered");

    sign_in("ada", "renewed").await;
    host.script([Reply::Say("Two.")]);
    assert_eq!(send(&host, "Hello").await.unwrap()["reply"], "Two.", "a renewed token is the same sign-in");

    sign_in("eve", "other").await;
    let asked = host.asked();
    for turn in ["the one that finds it out", "every later one"] {
        assert_eq!(send(&host, "Hello").await.unwrap_err(), CHANGED, "{turn}");
    }
    assert_eq!(host.asked(), asked, "nothing reached the model");
    assert!(calls.lock().unwrap().iter().all(|call| call["method"] != "tools/call"), "{calls:?}");

    tick(&host.bots, &host.bot_id, &ticked).await;
    host.script([Reply::Say("Three.")]);
    assert_eq!(send(&host, "Hello").await.unwrap()["reply"], "Three.");
    calendar.close();
    host.close().await;
}

/// `watch(agentDir)` (packages/cli/src/bots.ts:433-451).
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_connection_ends_the_turn_that_stands_on_it() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let (calendar, _) = host.connect_calendar(&["add"]).await;
    let answer = Arc::new(Notify::new());
    host.script([Reply::After(Arc::clone(&answer), Box::new(Reply::Say("Late.")))]);
    let turn = {
        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, "Hello", None, None).await })
    };
    host.wait_asked(1).await;
    let changed = Instant::now();
    atomic_json(&host.dir.join("aiden-mcp.json"), &json!([])).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), turn).await.expect("the turn ends").unwrap();
    assert!(changed.elapsed() < Duration::from_secs(5), "{:?}", changed.elapsed());
    assert!(ended.as_ref().map_or(true, |ended| ended["reply"] != "Late."), "{ended:?}");
    answer.notify_one();
    calendar.close();
    host.close().await;
}

/// `spendCounts` (packages/cli/src/bot-durable.ts, over spending-service.ts:65): a Bot that thinks through
/// an account's sign-in never pauses at its limit, one that uses an API key does, and so does one whose
/// sign-in type can't be told.
#[tokio::test(flavor = "multi_thread")]
async fn a_bots_replies_pause_it_with_a_key_and_never_with_an_account() {
    for (credential, pauses) in [
        (Some(json!({ "type": "oauth", "access": "a", "refresh": "r", "expires": 9e15 })), false),
        (Some(json!({ "type": "api_key", "key": "k" })), true),
        (None, true),
    ] {
        let tmp = temp_dir();
        let mut host = Host::open(tmp.path()).await;
        // Ten tokens in at 25 cents.
        let models = host.dir.join("models.json");
        let mut saved = read_json_value(&models, Value::Null).unwrap();
        saved["providers"]["cli-test"]["models"][0]["cost"]["input"] = json!(25_000);
        atomic_json(&models, &saved).unwrap();
        atomic_json(&host.dir.join("aiden.json"), &json!({ "spendingLimits": { "botMonthUsd": 0.1 } })).unwrap();
        if let Some(credential) = credential {
            let store = CliProviderCredentials::new(host.dir.join("auth.json"));
            store.modify("cli-test", move |_| Ok(Some(credential))).await.unwrap();
        }
        host.bot_id = host.add_bot("Grace").await;
        host.script([Reply::Say("One."), Reply::Say("Two.")]);
        assert_eq!(send(&host, "Hello").await.unwrap()["reply"], "One.");
        let second = send(&host, "And now?").await;
        if pauses {
            let refusal = second.unwrap_err();
            assert!(refusal.contains("$0.10 spending limit"), "{refusal}");
            assert_eq!(host.asked(), 1);
        } else {
            assert_eq!(second.unwrap()["reply"], "Two.");
        }
        host.close().await;
    }
}
