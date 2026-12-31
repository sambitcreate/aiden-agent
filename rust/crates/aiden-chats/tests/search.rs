//! Behavioral tests for cross-workspace chat search, ranking, workspace labeling, copyable chat
//! links, and ChatStore-backed search/deep-link admission (`command-palette-chat-search.test.ts`,
//! `deep-link.test.ts`, `chat-metadata-update.test.ts`).
//!
//! port-of: renderer/lib/command-palette-chat-search.test.ts

use std::sync::Arc;

use aiden_chats::{
    ChatSearchKey, ChatSearchWorkspace, ChatStore, ChatStoreOptions, NO_WORKSPACE_GROUP_LABEL, NewChat,
    apply_chat_meta_list_update, format_copyable_chat_deep_link, rank_chat_search_results, workspace_search_names,
};
use aiden_core::{FakeClock, SequentialIds};
use aiden_json::{Value, json};

#[derive(Debug, Clone)]
struct Row {
    id: String,
    title: String,
    workspace_id: String,
    workspace_name: String,
    updated_at: f64,
}

fn row(id: &str, title: &str, workspace_id: &str, workspace_name: &str, updated_at: f64) -> Row {
    Row {
        id: id.to_owned(),
        title: title.to_owned(),
        workspace_id: workspace_id.to_owned(),
        workspace_name: workspace_name.to_owned(),
        updated_at,
    }
}

fn rank_ids(rows: &[Row], query: &str, active_workspace_id: Option<&str>) -> Vec<String> {
    rank_chat_search_results(rows, query, active_workspace_id, |r| ChatSearchKey {
        id: &r.id,
        title: &r.title,
        workspace_id: &r.workspace_id,
        workspace_name: &r.workspace_name,
        updated_at: r.updated_at,
    })
    .into_iter()
    .map(|hit| hit.item.id)
    .collect()
}

/// ts: ranks active-workspace chats ahead of other workspaces when query scores tie
#[test]
fn ranks_active_workspace_ahead_of_other_workspaces_on_ties() {
    let rows = vec![
        row("other-newer", "Deploy checklist", "ws-other", "Backend", 200.0),
        row("active-older", "Deploy checklist", "ws-active", "Frontend", 100.0),
    ];

    assert_eq!(rank_ids(&rows, "", Some("ws-active")), ["active-older", "other-newer"]);
    assert_eq!(rank_ids(&rows, "deploy", Some("ws-active")), ["active-older", "other-newer"]);
}

/// ts: still ranks stronger title matches ahead of weaker active-workspace matches
#[test]
fn stronger_title_match_beats_weaker_active_workspace_match() {
    let rows = vec![
        row("active-contains", "Notes about deploy", "ws-active", "Frontend", 200.0),
        row("other-prefix", "Deploy checklist", "ws-other", "Backend", 100.0),
    ];

    assert_eq!(rank_ids(&rows, "deploy", Some("ws-active")), ["other-prefix", "active-contains"]);
}

/// ts: matches by workspace display name and combined workspace + title words
#[test]
fn matches_by_workspace_display_name_and_combined_workspace_plus_title_words() {
    let rows = vec![
        row("c1", "Release plan", "ws-1", "Frontend", 100.0),
        row("c2", "Release plan", "ws-2", "Payments", 200.0),
    ];

    assert_eq!(rank_ids(&rows, "payments", Some("ws-1")), ["c2"]);
    assert_eq!(rank_ids(&rows, "payments release", Some("ws-1")), ["c2"]);
}

/// ts: matches exact and prefix chat IDs without matching mid-string substrings
#[test]
fn matches_exact_and_four_char_prefix_chat_ids_without_mid_string_substrings() {
    let rows = vec![
        row("chat-9f8e7d", "Weekly review", "ws-1", "Frontend", 100.0),
        row("c11", "Trip planning", "ws-2", "Backend", 200.0),
    ];

    assert_eq!(rank_ids(&rows, "chat-9f8e7d", Some("ws-1")), ["chat-9f8e7d"]);
    assert_eq!(rank_ids(&rows, "chat-9f", Some("ws-1")), ["chat-9f8e7d"]);
    // "11" is a suffix/substring of "c11", not a prefix, so it must not match.
    assert!(rank_ids(&rows, "11", Some("ws-1")).is_empty());
}

/// ts: a short query does not match an ID prefix over a title match
#[test]
fn short_query_does_not_match_id_prefix_over_title_match() {
    let rows = vec![
        row("de-1234", "Weekly review", "ws-1", "Frontend", 200.0),
        row("other", "Deploy checklist", "ws-2", "Backend", 100.0),
    ];

    assert_eq!(rank_ids(&rows, "de", Some("ws-1")), ["other"]);
    assert_eq!(rank_ids(&rows, "de-1", Some("ws-1")), ["de-1234"]);
}

/// ts: matches pasted aiden://chat/<id> deep links immediately
#[test]
fn matches_pasted_aiden_deep_links_immediately() {
    let rows =
        vec![row("chat-alpha", "Alpha", "ws-1", "Frontend", 100.0), row("chat-beta", "Beta", "ws-2", "Backend", 200.0)];

    assert_eq!(rank_ids(&rows, "  aiden://chat/chat-beta  ", Some("ws-1")), ["chat-beta"]);
    assert!(rank_ids(&rows, "aiden://chat/missing-chat", Some("ws-1")).is_empty());
}

#[test]
fn workspace_search_names_labels_hidden_no_workspace_as_chats_and_disambiguates_visible_dups() {
    let workspaces = vec![
        ChatSearchWorkspace { id: "ws-a-1111".into(), name: "Project".into(), no_workspace: false },
        ChatSearchWorkspace { id: "ws-b-2222".into(), name: "Project".into(), no_workspace: false },
        ChatSearchWorkspace { id: "nows-a-0001".into(), name: "No workspace".into(), no_workspace: true },
        ChatSearchWorkspace { id: "nows-b-0002".into(), name: "No workspace".into(), no_workspace: true },
    ];
    let names = workspace_search_names(&workspaces);
    assert_eq!(names.get("ws-a-1111").map(String::as_str), Some("Project · 1111"));
    assert_eq!(names.get("ws-b-2222").map(String::as_str), Some("Project · 2222"));
    assert_eq!(names.get("nows-a-0001").map(String::as_str), Some(NO_WORKSPACE_GROUP_LABEL));
    assert_eq!(names.get("nows-b-0002").map(String::as_str), Some(NO_WORKSPACE_GROUP_LABEL));
}

#[test]
fn format_copyable_chat_deep_link_allows_only_ordinary_saved_chats_in_existing_workspaces() {
    let obj = |v: Value| v.as_object().unwrap().clone();
    assert_eq!(
        format_copyable_chat_deep_link(Some(&obj(json!({ "id": "chat-regular", "workspaceId": "ws-1" }))), true)
            .as_deref(),
        Some("aiden://chat/chat-regular")
    );
    assert_eq!(
        format_copyable_chat_deep_link(
            Some(&obj(json!({ "id": "chat-temp", "workspaceId": "ws-1", "ephemeral": true }))),
            true
        ),
        None
    );
    assert_eq!(
        format_copyable_chat_deep_link(Some(&obj(json!({ "id": "chat-assistant", "workspaceId": "assistant" }))), true),
        None
    );
    assert_eq!(
        format_copyable_chat_deep_link(
            Some(&obj(json!({ "id": "chat-bot", "workspaceId": "ws-1", "botId": "bot-1" }))),
            true
        ),
        None
    );
    assert_eq!(
        format_copyable_chat_deep_link(
            Some(&obj(json!({
                "id": "chat-feature",
                "workspaceId": "ws-1",
                "owner": { "kind": "design-project", "projectId": "project-1" }
            }))),
            true
        ),
        None
    );
    assert_eq!(
        format_copyable_chat_deep_link(Some(&obj(json!({ "id": "chat-orphan", "workspaceId": "removed" }))), false),
        None
    );
    assert_eq!(format_copyable_chat_deep_link(None, true), None);
}

#[test]
fn chat_store_cross_workspace_search_filters_assistant_temp_bot_feature_and_removed_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let ids = Arc::new(SequentialIds::new(100, 1));
    let store = ChatStore::new(
        dir.path(),
        ChatStoreOptions { clock: Some(clock.clone()), ids: Some(ids), ..ChatStoreOptions::default() },
    );

    let ws_a = store
        .create(NewChat {
            workspace_id: Some("ws-project".into()),
            title: Some("Deploy checklist".into()),
            ..NewChat::default()
        })
        .unwrap();
    let ws_a_id = ws_a.get("id").and_then(Value::as_str).unwrap().to_owned();

    clock.advance(1_000);
    let ws_b = store
        .create(NewChat {
            workspace_id: Some("ws-payments".into()),
            title: Some("Deploy checklist".into()),
            ..NewChat::default()
        })
        .unwrap();
    let ws_b_id = ws_b.get("id").and_then(Value::as_str).unwrap().to_owned();

    clock.advance(1_000);
    let no_ws = store
        .create(NewChat {
            workspace_id: Some("nows-1".into()),
            title: Some("Scratch note".into()),
            ..NewChat::default()
        })
        .unwrap();
    let no_ws_id = no_ws.get("id").and_then(Value::as_str).unwrap().to_owned();

    // Non-openable chats that MUST stay out of cross-workspace search and deep links:
    let temp = store
        .create(NewChat {
            workspace_id: Some("ws-project".into()),
            title: Some("Temporary deploy".into()),
            ephemeral: true,
            ..NewChat::default()
        })
        .unwrap();
    let temp_id = temp.get("id").and_then(Value::as_str).unwrap().to_owned();

    let assistant = store
        .create(NewChat {
            workspace_id: Some("assistant".into()),
            title: Some("Assistant deploy".into()),
            ..NewChat::default()
        })
        .unwrap();
    let assistant_id = assistant.get("id").and_then(Value::as_str).unwrap().to_owned();

    let bot = store
        .create(NewChat {
            workspace_id: Some("ws-project".into()),
            title: Some("Bot deploy".into()),
            bot_id: Some("bot-1".into()),
            ..NewChat::default()
        })
        .unwrap();
    let bot_id = bot.get("id").and_then(Value::as_str).unwrap().to_owned();

    let feature = store
        .create(NewChat {
            workspace_id: Some("ws-project".into()),
            title: Some("Design deploy".into()),
            owner: Some(json!({ "kind": "design-project", "projectId": "proj-1" })),
            ..NewChat::default()
        })
        .unwrap();
    let feature_id = feature.get("id").and_then(Value::as_str).unwrap().to_owned();

    let orphan = store
        .create(NewChat {
            workspace_id: Some("removed-ws".into()),
            title: Some("Removed workspace deploy".into()),
            ..NewChat::default()
        })
        .unwrap();
    let orphan_id = orphan.get("id").and_then(Value::as_str).unwrap().to_owned();

    let workspaces = vec![
        ChatSearchWorkspace { id: "ws-project".into(), name: "Project".into(), no_workspace: false },
        ChatSearchWorkspace { id: "ws-payments".into(), name: "Payments".into(), no_workspace: false },
        ChatSearchWorkspace { id: "nows-1".into(), name: "No workspace".into(), no_workspace: true },
    ];
    let live_ids = ["ws-project", "ws-payments", "nows-1"];

    // Active workspace wins ties for "deploy", and every non-openable chat is filtered out.
    let deploy_hits = store.search_regular_chats("deploy", &workspaces, Some("ws-project")).unwrap();
    let deploy_ids: Vec<&str> = deploy_hits.iter().map(|h| h.item.id.as_str()).collect();
    assert_eq!(deploy_ids, [ws_a_id.as_str(), ws_b_id.as_str()]);
    assert_eq!(deploy_hits[0].item.workspace_name, "Project");
    assert_eq!(deploy_hits[1].item.workspace_name, "Payments");

    // Hidden no-workspace chats appear under "Chats".
    let scratch_hits = store.search_regular_chats("Chats", &workspaces, Some("ws-project")).unwrap();
    assert_eq!(scratch_hits.len(), 1);
    assert_eq!(scratch_hits[0].item.id, no_ws_id);
    assert_eq!(scratch_hits[0].item.workspace_name, "Chats");

    // Deep-link paste matches openable chats and rejects all excluded categories.
    let link_hits =
        store.search_regular_chats(&format!("aiden://chat/{ws_b_id}"), &workspaces, Some("ws-project")).unwrap();
    assert_eq!(link_hits.len(), 1);
    assert_eq!(link_hits[0].item.id, ws_b_id);

    assert!(store.is_openable_regular_chat_id(&ws_a_id, &live_ids).unwrap());
    assert!(store.is_openable_regular_chat_id(&ws_b_id, &live_ids).unwrap());
    assert!(store.is_openable_regular_chat_id(&no_ws_id, &live_ids).unwrap());
    for excluded in [&temp_id, &assistant_id, &bot_id, &feature_id, &orphan_id] {
        assert!(!store.is_openable_regular_chat_id(excluded, &live_ids).unwrap(), "must reject {excluded}");
        let hits =
            store.search_regular_chats(&format!("aiden://chat/{excluded}"), &workspaces, Some("ws-project")).unwrap();
        assert!(hits.is_empty(), "deep-link search must reject {excluded}");
    }
}

#[test]
fn apply_chat_meta_list_update_preserves_workspace_id_when_absent_from_patch() {
    let rows = vec![json!({ "id": "c1", "workspaceId": "w1", "title": "Initial", "updatedAt": 10 })];
    let update = json!({ "chatId": "c1", "title": "Auto-titled", "updatedAt": 40 }).as_object().unwrap().clone();
    let next = apply_chat_meta_list_update(&rows, &update);
    assert_eq!(next[0].get("id").and_then(Value::as_str), Some("c1"));
    assert_eq!(next[0].get("workspaceId").and_then(Value::as_str), Some("w1"));
    assert_eq!(next[0].get("title").and_then(Value::as_str), Some("Auto-titled"));
}
