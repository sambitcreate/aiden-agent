//! port-of: main/services/design-canvas/canvas-snapshots.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::canvas_store::{
    DesignCanvasSnapshotRequest, DesignCanvasSnapshots, DesignSnapshot, SnapshotOwner, SnapshotOwnerIdentity,
    SnapshotOwnerKind,
};
use pretty_assertions::assert_eq;

struct FakeWindowOwner {
    id: u64,
    document_id: String,
    kind: SnapshotOwnerKind,
    sent: Arc<Mutex<Vec<(String, DesignCanvasSnapshotRequest)>>>,
}

impl FakeWindowOwner {
    fn new(id: u64, document_id: &str, kind: SnapshotOwnerKind) -> Arc<Self> {
        Arc::new(Self { id, document_id: document_id.to_owned(), kind, sent: Arc::new(Mutex::new(Vec::new())) })
    }

    fn identity(&self) -> SnapshotOwnerIdentity {
        SnapshotOwnerIdentity { id: self.id, document_id: self.document_id.clone(), is_destroyed: false }
    }
}

impl SnapshotOwner for FakeWindowOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn kind(&self) -> SnapshotOwnerKind {
        self.kind
    }

    fn is_destroyed(&self) -> bool {
        false
    }

    fn send(&self, channel: &str, payload: DesignCanvasSnapshotRequest) -> Result<(), String> {
        self.sent.lock().unwrap().push((channel.to_owned(), payload));
        Ok(())
    }

    fn on_invalidated(&self, _callback: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";

/// ts: the window that owns the reply answers with a PNG of its canvas
#[tokio::test]
async fn owning_window_answers_with_png_of_its_canvas() {
    let snapshots = DesignCanvasSnapshots::default();
    let window = FakeWindowOwner::new(3, "doc", SnapshotOwnerKind::Window);
    let other = FakeWindowOwner::new(4, "doc", SnapshotOwnerKind::Window);

    let snaps_c = snapshots.clone();
    let win_c = Arc::clone(&window);
    let pending = tokio::spawn(async move { snaps_c.request("chat-1", Some(win_c), None).await });

    // Wait for send to fire.
    let (channel, payload) = loop {
        if let Some(first) = window.sent.lock().unwrap().first().cloned() {
            break first;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(channel, "designCanvas:snapshot");
    assert_eq!(payload.chat_id, "chat-1");
    assert!(!snapshots.answer(&payload.request_id, Some(PNG), &other.identity()), "another window cannot answer");
    assert!(snapshots.answer(&payload.request_id, Some(PNG), &window.identity()));
    assert_eq!(
        pending.await.unwrap(),
        Some(DesignSnapshot { data: "iVBORw0KGgo=".to_owned(), mime_type: "image/png".to_owned() }),
    );
}

/// ts: anything but a PNG data URL, an off-screen canvas or no answer gives no picture
#[tokio::test]
async fn non_png_offscreen_timeout_or_remote_gives_no_picture() {
    let snapshots = DesignCanvasSnapshots::new(15);
    let answers: [Option<&str>; 4] = [
        None,
        Some("data:image/svg+xml;base64,PHN2Zz4="),
        Some("data:image/png;base64,not base64!"),
        Some("https://example.com/x.png"),
    ];
    for answer in answers {
        let window = FakeWindowOwner::new(3, "doc", SnapshotOwnerKind::Window);
        let snaps_c = snapshots.clone();
        let win_c = Arc::clone(&window);
        let pending = tokio::spawn(async move { snaps_c.request("chat-1", Some(win_c), None).await });
        let req_id = loop {
            if let Some(first) = window.sent.lock().unwrap().first() {
                break first.1.request_id.clone();
            }
            tokio::task::yield_now().await;
        };
        snapshots.answer(&req_id, answer, &window.identity());
        assert_eq!(pending.await.unwrap(), None, "expected None for {answer:?}");
    }

    let timeout_win = FakeWindowOwner::new(3, "doc", SnapshotOwnerKind::Window);
    assert_eq!(snapshots.request("chat-1", Some(timeout_win), None).await, None, "timed out");

    let remote_win = FakeWindowOwner::new(3, "doc", SnapshotOwnerKind::Remote);
    assert_eq!(snapshots.request("chat-1", Some(remote_win), None).await, None);
}

#[tokio::test]
async fn dropped_snapshot_requests_release_pending_slots() {
    let snapshots = DesignCanvasSnapshots::new(5_000);
    let window = FakeWindowOwner::new(7, "doc", SnapshotOwnerKind::Window);

    // Drop 64 in-flight requests after 1 ms each (far past the 8-pending limit).
    for _ in 0..64 {
        let timed = tokio::time::timeout(
            Duration::from_millis(1),
            snapshots.request("chat-1", Some(Arc::clone(&window) as Arc<dyn SnapshotOwner>), None),
        )
        .await;
        assert!(timed.is_err());
    }
    assert_eq!(window.sent.lock().unwrap().len(), 64, "every dropped request should have released its slot");

    // Request 65 must still reach the window and succeed when answered.
    let snaps_c = snapshots.clone();
    let win_c = Arc::clone(&window);
    let pending = tokio::spawn(async move { snaps_c.request("chat-1", Some(win_c), None).await });
    let req_id = loop {
        if let Some(entry) = window.sent.lock().unwrap().get(64) {
            break entry.1.request_id.clone();
        }
        tokio::task::yield_now().await;
    };
    assert!(snapshots.answer(&req_id, Some(PNG), &window.identity()));
    assert_eq!(
        pending.await.unwrap(),
        Some(DesignSnapshot { data: "iVBORw0KGgo=".to_owned(), mime_type: "image/png".to_owned() }),
    );
}
