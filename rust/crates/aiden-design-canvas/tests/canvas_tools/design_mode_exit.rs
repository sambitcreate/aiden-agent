//! port-of: main/services/design-canvas/design-mode-exit.test.ts

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_tools::design_mode_exit::{
    DesignGrantRevoker, DesignModeChatStore, DesignModeExitDeps, DesignStylesWatchClearer, exit_design_mode,
};

struct RecordingStore {
    design_mode: Arc<Mutex<BTreeMap<String, bool>>>,
    steps: Arc<Mutex<Vec<String>>>,
    fail: Option<String>,
}

impl DesignModeChatStore for RecordingStore {
    fn set_design_mode<'a>(
        &'a self,
        chat_id: &'a str,
        enabled: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            if let Some(err) = &self.fail {
                return Err(err.clone());
            }
            self.design_mode.lock().unwrap().insert(chat_id.to_owned(), enabled);
            self.steps.lock().unwrap().push(format!("store {chat_id}"));
            Ok(())
        })
    }
}

struct RecordingGrants(Arc<Mutex<Vec<String>>>);
impl DesignGrantRevoker for RecordingGrants {
    fn revoke_chat(&self, chat_id: &str) {
        self.0.lock().unwrap().push(format!("grants {chat_id}"));
    }
}

struct RecordingWatches(Arc<Mutex<Vec<String>>>);
impl DesignStylesWatchClearer for RecordingWatches {
    fn clear_chat(&self, chat_id: &str) {
        self.0.lock().unwrap().push(format!("watches {chat_id}"));
    }
}

/// ts: exit turns design mode off, revokes the chat's grants, clears its style watches and broadcasts the change, for that chat only
#[tokio::test]
async fn exit_turns_design_mode_off_and_cleans_up_that_chat_only() {
    let steps = Arc::new(Mutex::new(Vec::<String>::new()));
    let design_mode = Arc::new(Mutex::new(BTreeMap::from([("chat-1".to_owned(), true), ("chat-2".to_owned(), true)])));
    let store = RecordingStore { design_mode: Arc::clone(&design_mode), steps: Arc::clone(&steps), fail: None };
    let grants = RecordingGrants(Arc::clone(&steps));
    let watches = RecordingWatches(Arc::clone(&steps));
    let b_steps = Arc::clone(&steps);
    let broadcast = move |event: aiden_design_canvas::canvas_tools::design_mode_exit::DesignModeChangedEvent| {
        b_steps.lock().unwrap().push(format!("broadcast {} {}", event.chat_id, event.design_mode));
    };
    let deps = DesignModeExitDeps {
        chat_store: &store,
        design_grants: &grants,
        styles_watch: &watches,
        broadcast: &broadcast,
    };

    exit_design_mode(&deps, "chat-1").await.unwrap();
    assert_eq!(
        *steps.lock().unwrap(),
        vec!["store chat-1", "grants chat-1", "watches chat-1", "broadcast chat-1 false"]
    );
    assert_eq!(
        *design_mode.lock().unwrap(),
        BTreeMap::from([("chat-1".to_owned(), false), ("chat-2".to_owned(), true)])
    );
}

/// ts: a store that refuses leaves the grants, the watches and the windows as they were
#[tokio::test]
async fn store_refusal_leaves_grants_watches_and_windows_alone() {
    let steps = Arc::new(Mutex::new(Vec::<String>::new()));
    let design_mode = Arc::new(Mutex::new(BTreeMap::new()));
    let store = RecordingStore { design_mode, steps: Arc::clone(&steps), fail: Some("chat is gone".to_owned()) };
    let grants = RecordingGrants(Arc::clone(&steps));
    let watches = RecordingWatches(Arc::clone(&steps));
    let b_steps = Arc::clone(&steps);
    let broadcast = move |event: aiden_design_canvas::canvas_tools::design_mode_exit::DesignModeChangedEvent| {
        b_steps.lock().unwrap().push(format!("broadcast {}", event.chat_id));
    };
    let deps = DesignModeExitDeps {
        chat_store: &store,
        design_grants: &grants,
        styles_watch: &watches,
        broadcast: &broadcast,
    };

    let err = exit_design_mode(&deps, "chat-1").await.unwrap_err();
    assert!(err.contains("chat is gone"), "unexpected error: {err}");
    assert!(steps.lock().unwrap().is_empty());
}
