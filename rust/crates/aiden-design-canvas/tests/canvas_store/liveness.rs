//! port-of: main/services/design-canvas/liveness.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_design_canvas::canvas_store::{BoxFuture, ChatIndexLister, LiveChatMeta, create_design_live_chats};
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
