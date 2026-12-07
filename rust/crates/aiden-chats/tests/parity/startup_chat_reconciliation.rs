//! port-of: main/services/startup-chat-reconciliation.test.ts

use std::collections::BTreeSet;
use std::sync::Mutex;

use aiden_chats::NewChat;
use aiden_chats::startup::{ChatScopedStore, reconcile_chat_scoped_stores};
use aiden_json::json;

use crate::support::{Scratch, id, store};

#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<Vec<String>>>,
}

impl ChatScopedStore for Recorder {
    fn reconcile_chats(&self, valid_chat_ids: &BTreeSet<String>) -> Result<(), String> {
        self.seen.lock().unwrap().push(valid_chat_ids.iter().cloned().collect());
        Ok(())
    }
}

/// ts: hidden feature chats stay in the startup reconciliation set
#[test]
fn hidden_feature_chats_stay_in_the_startup_reconciliation_set() {
    let dir = Scratch::new("aiden-startup-reconcile-");
    let chat_store = store(dir.path());
    let regular = chat_store.create(NewChat { workspace_id: Some("default".into()), ..Default::default() }).unwrap();
    let bot = chat_store
        .create(NewChat { workspace_id: Some("default".into()), bot_id: Some("bot-1".into()), ..Default::default() })
        .unwrap();
    let owned = chat_store
        .create(NewChat {
            owner: Some(json!({ "kind": "design-project", "projectId": "project-1" })),
            ..Default::default()
        })
        .unwrap();

    let recorder = Recorder::default();
    let restarted = store(dir.path());
    let ids = reconcile_chat_scoped_stores(&restarted, &[&recorder, &recorder]).unwrap();

    let expected: Vec<String> =
        [id(&regular), id(&bot), id(&owned)].into_iter().collect::<BTreeSet<_>>().into_iter().collect();
    let seen: Vec<String> = ids.iter().cloned().collect();
    assert_eq!(seen, expected);
    // Every chat-scoped store (effects, compaction sessions) keeps state for hidden chats.
    let seen = recorder.seen.lock().unwrap().clone();
    assert_eq!(seen, [expected.clone(), expected]);
}
