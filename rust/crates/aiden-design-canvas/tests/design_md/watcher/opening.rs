//! Rust-only: the folders open one after the other, and no watch tells of a change made before it was open.

use super::*;

/// The Styles frame read "no DESIGN.md" when it asked for the watch; the file came before the folder's watch was open.
#[tokio::test]
async fn a_file_that_came_while_the_folders_opened_is_reported_once() {
    let (_g, ws) = workspace(&[("apps/web/index.html", f("x")), (".aiden", dir())]);
    let root = ws.clone();
    let fake = FakeWatch::new(Some(Arc::new(move |_opening: &Recorded, before: usize| {
        if before == 0 {
            // The file system's clock may be some milliseconds behind.
            std::thread::sleep(std::time::Duration::from_millis(20));
            fs::write(root.join("apps/web/DESIGN.md"), DOC).expect("write DESIGN.md");
        }
    })));
    let h = harness(&ws, HarnessOverrides { watch: Some(Arc::clone(&fake.watch_fn)), ..Default::default() });
    let answer = h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(answer, WatchSetResult { failed: vec![] });
    until(|| !h.events().is_empty()).await;
    settle().await;
    assert_eq!(h.events(), vec![changed("ws-1", "apps/web")]);
    h.watcher.close_all();
    assert!(fake.open().is_empty());
}
