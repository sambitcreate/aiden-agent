//! port-of: main/services/generative-ui-artifact-store.test.ts

use std::fs;
use std::sync::Arc;

use aiden_chats::generative_ui_store::{
    ChatHtmlArtifact, GENERATIVE_UI_ARTIFACT_FILE, GenerativeUiArtifactStore, GenerativeUiArtifactStoreOptions,
    RecoveredHtmlMessage, RecoveryChat, RecoveryMessage, StageHtmlInput, StageOutcome, StoreAvailability,
};
use aiden_core::Clock;

const HTML: &str = "<p>hello</p>";

struct FixedClock(i64);
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.0.max(0) as u64)
    }
}

fn artifact(id: &str, title: &str) -> ChatHtmlArtifact {
    ChatHtmlArtifact {
        id: id.to_owned(),
        title: title.to_owned(),
        mime_type: "text/html".to_owned(),
        size: HTML.len() as u64,
        media_id: id.to_owned(),
    }
}

fn make_store(dir: &std::path::Path, fixed_now: Option<i64>) -> GenerativeUiArtifactStore {
    let mut opts = GenerativeUiArtifactStoreOptions::at(dir);
    if let Some(ms) = fixed_now {
        opts.clock = Arc::new(FixedClock(ms));
    }
    GenerativeUiArtifactStore::new(opts)
}

/// ts: staging, commit, recovery, and pending gates
#[test]
fn staging_commit_recovery_and_pending_gates() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store(dir.path(), Some(42));
    store.initialize().unwrap();
    let item = artifact("media-1", "Chart");
    assert_eq!(
        store
            .stage(StageHtmlInput {
                chat_id: "chat-1",
                generation_id: "gen-1",
                model: Some("test-model"),
                artifact: item,
                html: HTML,
            })
            .unwrap(),
        StageOutcome::Inserted
    );
    assert!(store.has_pending("chat-1").unwrap());
    let mut recovered: Vec<RecoveredHtmlMessage> = Vec::new();
    store
        .recover(&[RecoveryChat { id: "chat-1".to_owned(), messages: Vec::new() }], |msg| {
            recovered.push(msg);
            Ok(())
        })
        .unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].html_artifacts[0].media_id, "media-1");
    assert!(!store.has_pending("chat-1").unwrap());
    assert_eq!(store.html_for("chat-1", "media-1").unwrap().as_deref(), Some(HTML));
}

/// ts: chat HTML quotas refuse extra staged artifacts
#[test]
fn chat_html_quotas_refuse_extra_staged_artifacts() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store(dir.path(), None);
    store.initialize().unwrap();
    for index in 0..40 {
        let id = format!("media-{index}");
        store
            .stage(StageHtmlInput {
                chat_id: "chat-1",
                generation_id: &format!("gen-{index}"),
                model: None,
                artifact: artifact(&id, &format!("Title {index}")),
                html: HTML,
            })
            .unwrap();
    }
    let err = store
        .stage(StageHtmlInput {
            chat_id: "chat-1",
            generation_id: "overflow",
            model: None,
            artifact: artifact("overflow", "Overflow"),
            html: HTML,
        })
        .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("artifact limit"), "{err}");
}

/// ts: recovery isolates a failing chat without blocking others
#[test]
fn recovery_isolates_a_failing_chat_without_blocking_others() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store(dir.path(), Some(42));
    store.initialize().unwrap();
    store
        .stage(StageHtmlInput {
            chat_id: "chat-fail",
            generation_id: "gen-1",
            model: None,
            artifact: artifact("fail-1", "Chart"),
            html: HTML,
        })
        .unwrap();
    store
        .stage(StageHtmlInput {
            chat_id: "chat-ok",
            generation_id: "gen-1",
            model: None,
            artifact: artifact("ok-1", "Chart"),
            html: HTML,
        })
        .unwrap();
    let mut recovered = Vec::new();
    let err = store
        .recover(
            &[
                RecoveryChat { id: "chat-fail".to_owned(), messages: Vec::new() },
                RecoveryChat { id: "chat-ok".to_owned(), messages: Vec::new() },
            ],
            |msg| {
                if msg.chat_id == "chat-fail" {
                    return Err("append failed".to_owned());
                }
                recovered.push(msg.chat_id);
                Ok(())
            },
        )
        .unwrap_err();
    assert!(err.to_string().contains("append failed"), "{err}");
    assert_eq!(recovered, vec!["chat-ok"]);
    assert!(!store.has_pending("chat-ok").unwrap());
    assert!(store.has_pending("chat-fail").unwrap());
}

/// ts: reconcilePersisted commits staged rows already on the chat
#[test]
fn reconcile_persisted_commits_staged_rows_already_on_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store(dir.path(), Some(42));
    store.initialize().unwrap();
    let item = artifact("media-1", "Chart");
    store
        .stage(StageHtmlInput {
            chat_id: "chat-1",
            generation_id: "gen-1",
            model: None,
            artifact: item.clone(),
            html: HTML,
        })
        .unwrap();
    store
        .reconcile_persisted(&RecoveryChat {
            id: "chat-1".to_owned(),
            messages: vec![RecoveryMessage { role: "assistant".to_owned(), html_artifacts: vec![item] }],
        })
        .unwrap();
    assert!(!store.has_pending("chat-1").unwrap());
}

/// ts: prepared chat copies recover to committed artifacts after chat installation
#[test]
fn prepared_chat_copies_recover_to_committed_artifacts_after_chat_installation() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store(dir.path(), Some(42));
    store.initialize().unwrap();
    let item = artifact("media-1", "Chart");
    store
        .stage(StageHtmlInput {
            chat_id: "source-chat",
            generation_id: "generation-1",
            model: None,
            artifact: item.clone(),
            html: HTML,
        })
        .unwrap();
    store.commit("source-chat", &[&item.media_id]).unwrap();

    let copies = store.prepare_selected_copy("source-chat", "target-chat", &[&item.media_id]).unwrap();
    let copy = copies[0].clone();
    assert!(store.has_pending("target-chat").unwrap());

    let restarted = make_store(dir.path(), None);
    restarted.initialize().unwrap();
    restarted
        .recover(
            &[RecoveryChat {
                id: "target-chat".to_owned(),
                messages: vec![RecoveryMessage { role: "assistant".to_owned(), html_artifacts: vec![copy.clone()] }],
            }],
            |_| panic!("A prepared copy already referenced by chat must not append a message."),
        )
        .unwrap();

    assert!(!restarted.has_pending("target-chat").unwrap());
    assert_eq!(restarted.html_for("target-chat", &copy.media_id).unwrap().as_deref(), Some(HTML));
}

/// ts: prepared chat copies are discarded when chat installation never happened
#[test]
fn prepared_chat_copies_are_discarded_when_chat_installation_never_happened() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store(dir.path(), Some(42));
    store.initialize().unwrap();
    let item = artifact("media-1", "Chart");
    store
        .stage(StageHtmlInput {
            chat_id: "source-chat",
            generation_id: "generation-1",
            model: None,
            artifact: item.clone(),
            html: HTML,
        })
        .unwrap();
    store.commit("source-chat", &[&item.media_id]).unwrap();
    let copies = store.prepare_selected_copy("source-chat", "target-chat", &[&item.media_id]).unwrap();
    let copy = copies[0].clone();

    let restarted = make_store(dir.path(), None);
    restarted.initialize().unwrap();
    restarted.recover(&[], |_| panic!("An orphaned copy must not be recovered.")).unwrap();

    assert!(!restarted.has_pending("target-chat").unwrap());
    assert_eq!(restarted.html_for("target-chat", &copy.media_id).unwrap(), None);
    assert_eq!(restarted.html_for("source-chat", &item.media_id).unwrap().as_deref(), Some(HTML));
}

/// ts: preparing a copy fails atomically when any source artifact is missing
#[test]
fn preparing_a_copy_fails_atomically_when_any_source_artifact_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store(dir.path(), None);
    store.initialize().unwrap();
    let item = artifact("media-1", "Chart");
    store
        .stage(StageHtmlInput {
            chat_id: "source-chat",
            generation_id: "generation-1",
            model: None,
            artifact: item.clone(),
            html: HTML,
        })
        .unwrap();
    store.commit("source-chat", &[&item.media_id]).unwrap();

    let err = store.prepare_selected_copy("source-chat", "target-chat", &[&item.media_id, "missing"]).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("could not be copied"), "{err}");
    assert!(!store.has_pending("target-chat").unwrap());
}

/// ts: unreadable durable HTML storage remains in place and blocks mutations
#[test]
fn unreadable_durable_html_storage_remains_in_place_and_blocks_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(GENERATIVE_UI_ARTIFACT_FILE);
    fs::write(&file, "{").unwrap();
    let store = make_store(dir.path(), None);

    store.initialize().unwrap();
    assert_eq!(
        store.availability().unwrap(),
        StoreAvailability::Unavailable { reason: "Generative UI artifact staging is unreadable.".to_owned() }
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    assert!(store.has_pending("chat-1").unwrap());
    let err = store
        .stage(StageHtmlInput {
            chat_id: "chat-1",
            generation_id: "generation-1",
            model: None,
            artifact: artifact("media-1", "Chart"),
            html: HTML,
        })
        .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("unreadable"), "{err}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
}

/// ts: unsupported durable HTML storage is never replaced with an empty database
#[test]
fn unsupported_durable_html_storage_is_never_replaced_with_an_empty_database() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(GENERATIVE_UI_ARTIFACT_FILE);
    let unsupported = r#"{"version":99,"revision":0,"records":[]}"#;
    fs::write(&file, unsupported).unwrap();
    let store = make_store(dir.path(), None);

    store.initialize().unwrap();
    assert_eq!(
        store.availability().unwrap(),
        StoreAvailability::Unavailable {
            reason: "Generative UI artifact staging has an unsupported shape.".to_owned()
        }
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), unsupported);
    let err = store.html_for("chat-1", "media-1").unwrap_err();
    assert!(err.to_string().to_lowercase().contains("unsupported shape"), "{err}");
}

struct AtomicClock(std::sync::atomic::AtomicI64);
impl Clock for AtomicClock {
    fn now_ms(&self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.now_ms().max(0) as u64)
    }
}

fn store_with_visual(
    dir: &std::path::Path,
    chat_id: &str,
    media_id: &str,
    clock: Option<Arc<AtomicClock>>,
) -> GenerativeUiArtifactStore {
    let mut opts = GenerativeUiArtifactStoreOptions::at(dir);
    if let Some(c) = clock {
        opts.clock = c;
    }
    let store = GenerativeUiArtifactStore::new(opts);
    store.initialize().unwrap();
    store
        .stage(StageHtmlInput {
            chat_id,
            generation_id: "gen-1",
            model: None,
            artifact: artifact(media_id, "Chart"),
            html: HTML,
        })
        .unwrap();
    store.commit(chat_id, &[media_id]).unwrap();
    store
}

/// rust-only: v0.74's `generative-ui-artifact-store.test.ts:265`, a visual's settled height is kept beside it and survives a restart
#[test]
fn a_visual_s_settled_height_is_kept_beside_it_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicClock(std::sync::atomic::AtomicI64::new(1_000)));
    let store = store_with_visual(dir.path(), "chat-1", "media-1", Some(Arc::clone(&clock)));
    assert_eq!(store.height_for("chat-1", "media-1"), None);
    assert!(store.remember_height("chat-1", "media-1", 640).unwrap());
    clock.0.fetch_add(60_000, std::sync::atomic::Ordering::Relaxed);
    assert!(store.remember_height("chat-1", "media-1", 512).unwrap());

    let reopened = make_store(dir.path(), None);
    reopened.initialize().unwrap();
    assert_eq!(reopened.height_for("chat-1", "media-1"), Some(512));
}

/// rust-only: v0.74's `generative-ui-artifact-store.test.ts:295`, only a height the frame could measure, for a visual the chat holds, is kept
#[test]
fn only_a_height_the_frame_could_measure_for_a_visual_the_chat_holds_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_visual(dir.path(), "chat-1", "media-1", None);
    for height in [0, 63, 1601, 10_000] {
        assert!(!store.remember_height("chat-1", "media-1", height).unwrap(), "height {height}");
    }
    assert!(!store.remember_height("chat-2", "media-1", 300).unwrap());
    assert!(!store.remember_height("chat-1", "missing", 300).unwrap());
    assert_eq!(store.height_for("chat-1", "media-1"), None);
    assert_eq!(store.height_for("chat-2", "media-1"), None);
}

/// rust-only: v0.74's `generative-ui-artifact-store.test.ts:307`, heights from before this release, an unreadable file or a newer shape never block visuals
#[test]
fn heights_from_before_this_release_an_unreadable_file_or_a_newer_shape_never_block_visuals() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_visual(dir.path(), "chat-1", "media-1", None);
    assert_eq!(store.height_for("chat-1", "media-1"), None);

    let heights = dir.path().join("generative-ui-artifact-heights.json");
    fs::write(&heights, "{").unwrap();
    let torn = make_store(dir.path(), None);
    torn.initialize().unwrap();
    assert_eq!(torn.availability().unwrap(), StoreAvailability::Available);
    assert_eq!(torn.height_for("chat-1", "media-1"), None);
    assert!(torn.remember_height("chat-1", "media-1", 360).unwrap());
    assert_eq!(torn.height_for("chat-1", "media-1"), Some(360));

    fs::write(
        &heights,
        r#"{"version":2,"heights":[{"chatId":"chat-1","mediaId":"media-1","height":480,"extra":true},{"chatId":"chat-1","mediaId":"media-2","height":"tall"},"junk"]}"#,
    )
    .unwrap();
    let newer = make_store(dir.path(), None);
    newer.initialize().unwrap();
    assert_eq!(newer.height_for("chat-1", "media-1"), Some(480));
    assert_eq!(newer.height_for("chat-1", "media-2"), None);
}

/// rust-only: v0.74's `generative-ui-artifact-store.test.ts:341` and `:386`, a visual whose height keeps changing rewrites the file at most once every 5 s, and heights go with their chat and follow a copied visual
#[test]
fn a_visual_s_height_throttles_rewrites_to_five_seconds_and_follows_delete_and_copy() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicClock(std::sync::atomic::AtomicI64::new(0)));
    let store = store_with_visual(dir.path(), "chat-1", "media-1", Some(Arc::clone(&clock)));
    assert!(store.remember_height("chat-1", "media-1", 300).unwrap());
    clock.0.store(1_000, std::sync::atomic::Ordering::Relaxed);
    assert!(!store.remember_height("chat-1", "media-1", 310).unwrap());
    assert_eq!(store.height_for("chat-1", "media-1"), Some(300));
    // Unchanged height always returns true without rewriting.
    assert!(store.remember_height("chat-1", "media-1", 300).unwrap());
    clock.0.store(5_000, std::sync::atomic::Ordering::Relaxed);
    assert!(store.remember_height("chat-1", "media-1", 320).unwrap());
    assert_eq!(store.height_for("chat-1", "media-1"), Some(320));

    // Copy carries height to target chat's remapped mediaId.
    let copied = store.duplicate_selected("chat-1", "chat-2", &["media-1"]).unwrap();
    assert_eq!(copied.len(), 1);
    assert_eq!(store.height_for("chat-2", &copied[0].media_id), Some(320));

    // Delete chat removes its heights without touching other chats.
    store.delete_chat("chat-1").unwrap();
    assert_eq!(store.height_for("chat-1", "media-1"), None);
    assert_eq!(store.height_for("chat-2", &copied[0].media_id), Some(320));
}

/// rust-only: v0.74's `generative-ui-artifact-store.test.ts:359`, a height written as its chat is deleted never outlives the chat
#[test]
fn a_height_written_as_its_chat_is_deleted_never_outlives_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_visual(dir.path(), "chat-1", "media-1", None);
    // The frame's unmount write races the delete; whichever runs first, none is left.
    std::thread::scope(|scope| {
        let write = scope.spawn(|| store.remember_height("chat-1", "media-1", 420).unwrap());
        store.delete_chat("chat-1").unwrap();
        write.join().unwrap();
    });
    assert_eq!(store.height_for("chat-1", "media-1"), None);

    let again = StageHtmlInput {
        chat_id: "chat-1",
        generation_id: "gen-2",
        model: None,
        artifact: artifact("media-1", "Chart"),
        html: HTML,
    };
    store.stage(again).unwrap();
    store.delete_chat("chat-1").unwrap();
    assert!(!store.remember_height("chat-1", "media-1", 420).unwrap(), "the visual is gone by the time the write runs");
    assert_eq!(store.height_for("chat-1", "media-1"), None);
    drop(store);
    let reopened = make_store(dir.path(), None);
    reopened.initialize().unwrap();
    assert_eq!(reopened.height_for("chat-1", "media-1"), None);
}

/// rust-only: a chat's saved visuals count by the sizes in its replies (`displayedAssistantHtmlUsage`,
/// `displayedAssistantUiCount`)
#[test]
fn saved_visuals_are_counted_by_the_sizes_in_the_chats_replies() {
    use aiden_chats::chat_artifacts::{displayed_assistant_html_usage, displayed_assistant_ui_count};
    use aiden_json::json;

    let messages = [
        json!({ "role": "user", "htmlArtifacts": [{ "size": 900 }], "uiVisuals": [{}] }),
        json!({ "role": "assistant", "htmlArtifacts": [{ "size": 100 }, { "size": 1.5 }, { "size": 0 }, {}] }),
        json!({ "role": "assistant", "htmlArtifacts": [{ "size": 20 }], "uiVisuals": [{}, {}] }),
    ];
    assert_eq!(displayed_assistant_html_usage(&messages), (120, 2));
    assert_eq!(displayed_assistant_ui_count(&messages), 2);
}
