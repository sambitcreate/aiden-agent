//! port-of: main/services/design-canvas/liveness.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_design_canvas::canvas_store::{
    BoxFuture, ChatCanvasesStoreBackend, ChatIndexLister, ChatSaveOptions, DesignCanvasStore, DesignChatCanvases,
    DesignChatCanvasesOptions, LiveChatMeta, UpdateOptions, create_design_live_chats,
};
use aiden_design_core::chat_pages::add_chat_page;
use aiden_design_core::pages::delete_page;
use pretty_assertions::assert_eq;

struct StubChatIndex {
    reads: Arc<AtomicUsize>,
}

impl ChatIndexLister for StubChatIndex {
    fn list(&self, workspace_id: Option<&str>) -> BoxFuture<'_, Result<Vec<LiveChatMeta>, String>> {
        let reads = Arc::clone(&self.reads);
        let ws = workspace_id.map(str::to_owned);
        Box::pin(async move {
            reads.fetch_add(1, Ordering::SeqCst);
            let all = [("chat-1", "ws-1"), ("chat-2", "ws-2"), ("chat-3", "ws-1")];
            Ok(all
                .into_iter()
                .filter(|(_, w)| ws.as_deref().is_none_or(|target| target == *w))
                .map(|(id, _)| LiveChatMeta { id: id.to_owned() })
                .collect())
        })
    }
}

/// ts: which chats are live takes one index read for any number of chats; a gone chat or one in another workspace is not live
#[tokio::test]
async fn live_chats_takes_one_index_read_and_filters_by_workspace() {
    let reads = Arc::new(AtomicUsize::new(0));
    let live_chats = create_design_live_chats(Arc::new(StubChatIndex { reads: Arc::clone(&reads) }));

    let mut found: Vec<String> =
        live_chats(vec!["chat-1".into(), "chat-2".into(), "chat-3".into(), "chat-gone".into()], "ws-1".into())
            .await
            .unwrap()
            .into_iter()
            .collect();
    found.sort();
    assert_eq!(found, vec!["chat-1", "chat-3"]);
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    let empty = live_chats(Vec::new(), "ws-1".into()).await.unwrap();
    assert!(empty.is_empty());
    assert_eq!(reads.load(Ordering::SeqCst), 1, "nothing to check reads nothing");
}

/// rust-only (`designChatIsLive` throws, `main/services/design-canvas/main.ts:118`): an undo while the chats cannot be
/// read fails, so the page's chat is not taken for a deleted one
#[tokio::test]
async fn an_undo_while_the_chats_cannot_be_read_fails_and_keeps_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()));
    let readable = Arc::new(AtomicBool::new(false));
    let readable_c = Arc::clone(&readable);
    let chats = DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: Some(Arc::new(move |_, _| {
            let readable = readable_c.load(Ordering::SeqCst);
            Box::pin(async move { if readable { Ok(true) } else { Err("The chats could not be read.".to_owned()) } })
        })),
    });
    let before = store
        .update(
            "ws-1",
            |current| add_chat_page(&current, "A", "Landing", "pa", None, None).unwrap(),
            UpdateOptions::default(),
        )
        .await
        .unwrap();
    chats.save("chat-x", &delete_page(&before, "pa"), before.revision, ChatSaveOptions::default()).await.unwrap();
    let revision = store.get("ws-1").await.unwrap().revision;

    assert!(chats.save("chat-x", &before, revision, ChatSaveOptions::default()).await.is_err());
    readable.store(true, Ordering::SeqCst);
    chats.save("chat-x", &before, revision, ChatSaveOptions::default()).await.unwrap();
    let stored = store.get("ws-1").await.unwrap();
    assert_eq!(stored.pages.iter().find(|p| p.id == "pa").unwrap().named_for.as_deref(), Some("A"));
}
