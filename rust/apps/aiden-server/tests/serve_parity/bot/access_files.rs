//! The files a person gives `aiden bots create`, `access` and `chat-access`. What such a file says and
//! this version does not know may be a limit, so it is refused, never left out
//! (`parseBotAccessUpdate` and `parseBotChatAccessUpdate`, renderer/shared/bot-capabilities.ts:348-448).

use std::collections::BTreeSet;
use std::fs;

use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::Host;
use crate::serve_parity::bot::setup::{Ticked, create_bot_chat, custom_access, full_access, save_access, with_file};
use crate::serve_parity::support::temp_dir;

const FULL_REFUSED: &str = "Full Access requires foreground confirmation.";
const REFUSED: &str = "Invalid Bot access update.";
const CUSTOM_REFUSED: &str = "Invalid Bot Custom access selection.";

fn with(access: &Value, changes: &[(&str, Value)]) -> Value {
    let mut access = access.clone();
    for (key, value) in changes {
        access[*key] = value.clone();
    }
    access
}

fn without(access: &Value, key: &str) -> Value {
    let mut access = access.clone();
    access.as_object_mut().unwrap().remove(key).unwrap();
    access
}

/// Access files that main refuses, with what it says.
async fn refused_files(host: &Host) -> Vec<(Value, &'static str)> {
    let full = full_access(&host.bots, "cli-test", "Test").await;
    let custom = custom_access(&host.bots, &Ticked::default()).await;
    let alias = with(&without(&full, "accessMode"), &[("mode", json!("full"))]);
    let selection = with(&custom["custom"], &[("readOnly", json!(true))]);
    vec![
        // The keys earlier versions of this server had for limits.
        (with(&full, &[("readOnly", json!(true))]), FULL_REFUSED),
        (with(&full, &[("approvalRequired", json!(["run_command"]))]), FULL_REFUSED),
        (with(&full, &[("custom", custom["custom"].clone())]), FULL_REFUSED),
        (with(&full, &[("webSearchEnabled", json!("false"))]), FULL_REFUSED),
        (with(&full, &[("confirmedForeground", json!("true"))]), FULL_REFUSED),
        (without(&full, "confirmedForeground"), FULL_REFUSED),
        (without(&full, "modelId"), FULL_REFUSED),
        (alias, REFUSED),
        (with(&custom, &[("allowedTools", json!(["read_file"]))]), REFUSED),
        (with(&custom, &[("custom", selection)]), CUSTOM_REFUSED),
        (without(&custom, "custom"), CUSTOM_REFUSED),
        (json!("full"), REFUSED),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn an_access_file_with_anything_unknown_changes_nothing() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let grants = host.dir.join("authority").join("bot-grants.json");
    let meta = host.dir.join("bot-service").join("bot-meta.json");
    let limits = json!({ (host.bot_id.clone()): { "readOnly": true, "approvalRequired": ["run_command"] } });
    for file in [&grants, &meta] {
        fs::write(file, limits.to_string()).unwrap();
    }
    let access = ["access".to_owned(), host.bot_id.clone()];
    let before = host.bots.command(&access).await.unwrap();

    for (file, why) in refused_files(&host).await {
        let refused = save_access(&host.bots, &host.bot_id, file.clone()).await;
        assert_eq!(refused.unwrap_err(), why, "{file}");
        assert_eq!(host.bots.command(&access).await.unwrap(), before, "{file}");
        for kept in [&grants, &meta] {
            assert_eq!(fs::read_to_string(kept).unwrap(), limits.to_string(), "{file} took the old limits away");
        }
        assert!(host.bots.send_durable(&host.bot_id, "Hello", None, None).await.is_err(), "{file}");
    }

    let web = with(&full_access(&host.bots, "cli-test", "Test").await, &[("webSearchEnabled", json!(false))]);
    let _ = save_access(&host.bots, &host.bot_id, web).await.unwrap();
    assert!(!host.bots.capability_store.get_bot_web_search_enabled(&host.bot_id).unwrap());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_bot_is_made_from_such_a_file() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let avatar = json!({ "version": 1, "shape": "wisp", "color": "lilac" });
    let bot = json!({ "name": "Eve", "instructions": "Help", "avatar": avatar });
    for (file, why) in refused_files(&host).await {
        let refused = with_file(&host.bots, &["create"], &json!({ "bot": bot, "access": file })).await;
        assert_eq!(refused.unwrap_err(), why, "{file}");
        assert_eq!(host.bots.list_bots().unwrap().len(), 1, "{file} made a Bot");
    }
    host.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chats_access_file_with_anything_unknown_changes_nothing() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;
    let policy = || host.bots.capability_store.get_chat_policy(&chat_id).unwrap();
    let before = policy();
    let custom = custom_access(&host.bots, &Ticked::default()).await;
    let inherit = json!({
        "mode": "inherit",
        "catalogRevision": custom["catalogRevision"],
        "expectedBotPolicyRevision": before.bot_policy_revision,
    });
    let reduced = with(&inherit, &[("mode", json!("custom")), ("custom", custom["custom"].clone())]);
    let selection = with(&custom["custom"], &[("readOnly", json!(true))]);
    let save = async |access: &Value| {
        let file = json!({
            "botId": host.bot_id, "chatId": chat_id, "expectedRevision": before.revision, "access": access,
        });
        with_file(&host.bots, &["chat-access"], &file).await
    };
    let inherit_refused = "Invalid inherited Bot chat access update.";
    let custom_refused = "Invalid Custom Bot chat access update.";
    for (file, why) in [
        (with(&inherit, &[("readOnly", json!(true))]), inherit_refused),
        (with(&inherit, &[("custom", custom["custom"].clone())]), inherit_refused),
        (with(&reduced, &[("allowedTools", json!(["read_file"]))]), custom_refused),
        (without(&reduced, "custom"), custom_refused),
        (with(&reduced, &[("custom", selection)]), CUSTOM_REFUSED),
        (with(&without(&reduced, "mode"), &[("accessMode", json!("custom"))]), custom_refused),
    ] {
        assert_eq!(save(&file).await.unwrap_err(), why, "{file}");
        assert_eq!(policy(), before, "{file}");
    }
    let saved = save(&reduced).await.unwrap();
    assert_eq!((&saved["mode"], &saved["custom"]), (&json!("custom"), &custom["custom"]));
    host.close().await;
}

/// `listCliProviders` (packages/cli/src/providers.ts:90-104): only what the model runtime can use, which
/// reads `auth.json`, `models.json` and the environment.
#[tokio::test(flavor = "multi_thread")]
async fn only_models_the_server_can_ask_are_offered() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let old = json!({ "providers": [{ "id": "old", "label": "Only config.json", "models": ["m1"] }] });
    fs::write(host.dir.join("config.json"), old.to_string()).unwrap();
    let file = host.dir.join("models.json");
    let mut models: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    models["providers"]["no-key"] = without(&models["providers"]["cli-test"], "apiKey");
    fs::write(&file, models.to_string()).unwrap();
    let offered = async || {
        let catalog = host.bots.command(&["catalog".into()]).await.unwrap();
        let providers = catalog["providers"].as_array().unwrap().iter();
        providers.map(|provider| provider["label"].as_str().unwrap().to_owned()).collect::<BTreeSet<_>>()
    };
    let named = |labels: &[&str]| labels.iter().map(|&label| label.to_owned()).collect::<BTreeSet<_>>();
    assert_eq!(offered().await, named(&["cli-test"]));
    let key = json!({ "no-key": { "type": "api_key", "key": "test-only" } });
    fs::write(host.dir.join("auth.json"), key.to_string()).unwrap();
    assert_eq!(offered().await, named(&["cli-test", "no-key"]));
    host.close().await;
}

/// rust-only: main leaves out what stands beside `access` (packages/cli/src/bots.ts:931-973). Earlier
/// versions of this server had limits there
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_beside_the_access_is_refused_too() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;
    let current = async || host.bots.command(&["access".into(), host.bot_id.clone()]).await.unwrap();
    let chat = || host.bots.capability_store.get_chat_policy(&chat_id).unwrap();
    let (before, chat_before) = (current().await, chat());
    let full = full_access(&host.bots, "cli-test", "Test").await;
    let avatar = json!({ "version": 1, "shape": "wisp", "color": "lilac" });
    let bot = json!({ "name": "Eve", "instructions": "Help", "avatar": avatar });
    let inherit = json!({
        "mode": "inherit",
        "catalogRevision": full["catalogRevision"],
        "expectedBotPolicyRevision": chat_before.bot_policy_revision,
    });
    let chat_file = json!({
        "botId": host.bot_id, "chatId": chat_id, "expectedRevision": chat_before.revision, "access": inherit,
    });
    let files: [(&[&str], Value); 3] = [
        (&["create"], json!({ "bot": bot, "access": full })),
        (&["chat-access"], chat_file),
        (&["access", &host.bot_id], json!({ "expectedRevision": before["revision"], "access": full })),
    ];
    for (command, file) in &files {
        for (key, limit) in [("allowedTools", json!(["read_file"])), ("readOnly", json!(true)), ("note", json!(null))] {
            let refused = with_file(&host.bots, command, &with(file, &[(key, limit)])).await.unwrap_err();
            assert!(refused.contains(&format!("unsupported fields ({key})")), "{command:?}: {refused}");
        }
    }
    assert_eq!(host.bots.list_bots().unwrap().len(), 1, "no Bot was made");
    assert_eq!((current().await, chat()), (before, chat_before), "nothing was saved");
    // Without the limit each is saved.
    for (command, file) in &files {
        let _ = with_file(&host.bots, command, file).await.unwrap();
    }
    host.close().await;
}
