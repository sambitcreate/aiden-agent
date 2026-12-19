//! port-of: main/services/chat-attach-workspace.test.ts

use std::sync::Arc;

use aiden_agent_runtime::session::SessionPort;
use aiden_compaction::PersistentSessions;
use aiden_compaction::visible_projection::project_visible_history_without_skills;
use aiden_compaction::workspace_attached::{WorkspaceAttachedBoundary, WorkspaceAttachedFrom};
use aiden_core::{FakeClock, SequentialIds};
use aiden_generation_core::messages::PiModelRef;
use aiden_json::json;
use aiden_protocol::ChatMessage;
use pretty_assertions::assert_eq;

async fn texts(session: &dyn SessionPort) -> Vec<String> {
    let messages = session.build_context().await.unwrap().messages;
    messages.iter().map(|message| aiden_json::to_string(&aiden_json::to_value(message).unwrap())).collect()
}

fn boundary(id: &str, name: &str, folder: &str) -> WorkspaceAttachedBoundary {
    WorkspaceAttachedBoundary {
        target_workspace_id: id.into(),
        target_workspace_name: name.into(),
        target_folder_path: folder.into(),
        ..WorkspaceAttachedBoundary::default()
    }
}

/// ts: recordPiWorkspaceAttachedBoundary survives both normal context and skill-free projection
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_workspace_boundary_survives_the_normal_context_and_the_skill_free_projection() {
    let root = tempfile::tempdir().unwrap();
    let sessions = || {
        PersistentSessions::new(
            root.path(),
            Arc::new(FakeClock::new(1_767_225_600_000)),
            Arc::new(SequentialIds::new(1, 1)),
        )
    };
    let store = sessions();
    let attached = WorkspaceAttachedBoundary {
        copied_paths: vec!["notes.md".into()],
        ..boundary("ws-proj", "My Repo", "/tmp/my-repo")
    };
    assert!(!store.record_workspace_attached("chat-1", &attached).unwrap(), "a chat without history gets no journal");

    // The chat moved after u1; u2 and u3 came later, so the note stays right after u1.
    let session = store.open("chat-1", Vec::new()).unwrap();
    let mark = |id: &'static str| {
        let session = Arc::clone(&session);
        async move { session.append_custom_entry("aiden.chat-message.v1", json!({ "chatMessageId": id })).await.unwrap() }
    };
    mark("u1").await;
    assert!(store.record_workspace_attached("chat-1", &attached).unwrap());
    mark("u2").await;
    mark("u3").await;

    let normal = texts(session.as_ref()).await;
    assert_eq!(normal.len(), 1);
    assert!(normal[0].contains("My Repo") && normal[0].contains("notes.md"), "{}", normal[0]);

    let visible: Vec<ChatMessage> = aiden_json::from_value(json!([
        { "id": "u1", "role": "user", "content": "first turn", "createdAt": 1 },
        { "id": "u2", "role": "user", "content": "second turn", "createdAt": 2 },
        { "id": "u3", "role": "user", "content": "third turn", "createdAt": 3 },
    ]))
    .unwrap();
    let model = PiModelRef { id: "m".into(), api: "openai-completions".into(), provider: "openai".into() };
    let projected = project_visible_history_without_skills(Arc::clone(&session), &visible, &model).await.unwrap();
    let skill_free = texts(&projected).await;
    assert_eq!(skill_free.len(), 4);
    assert!(skill_free[0].contains("first turn"));
    assert!(skill_free[1].contains("My Repo") && skill_free[1].contains("notes.md"), "{}", skill_free[1]);
    assert!(skill_free[2].contains("second turn"));
    assert!(skill_free[3].contains("third turn"));

    // A replaced folder and a move to a private folder each name the new place, also for a chat
    // whose journal is not open in this process.
    let reopened = sessions();
    let replaced = WorkspaceAttachedBoundary {
        from: WorkspaceAttachedFrom::FolderChanged,
        ..boundary("ws-proj", "My Repo", "/tmp/my-repo-restored")
    };
    let private = WorkspaceAttachedBoundary {
        from: WorkspaceAttachedFrom::Workspace,
        to_private_folder: true,
        ..boundary("nows-9", "No workspace", "/tmp/chat-folders/calm-moon")
    };
    assert!(reopened.record_workspace_attached("chat-1", &replaced).unwrap());
    assert!(reopened.record_workspace_attached("chat-1", &private).unwrap());
    let session = reopened.open("chat-1", Vec::new()).unwrap();
    let later = project_visible_history_without_skills(session, &visible, &model).await.unwrap();
    let later = texts(&later).await;
    for folder in ["/tmp/my-repo-restored", "/tmp/chat-folders/calm-moon"] {
        let naming: Vec<&String> = later.iter().filter(|text| text.contains(folder)).collect();
        assert_eq!(naming.len(), 1, "{folder}");
        assert!(!naming[0].contains("temporary private folder"), "{}", naming[0]);
    }
}
