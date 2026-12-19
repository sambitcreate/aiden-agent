//! port-of: renderer/components/assistant/assistant-ui.test.tsx
//!
//! The case about who owns the audio player; the views are in `aiden-feature-live`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_live::assistant_live_controller::PcmPlayerPort;

use crate::use_assistant_live::{Options, mount_hook, settle, settle_until_ready_to_start};

/// ts: Live audio player ownership survives asynchronous capability refresh
#[tokio::test]
async fn live_audio_player_ownership_survives_asynchronous_capability_refresh() {
    let options = Options::default();
    let player = options.world.player();
    let made = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&made);
    let shared = Arc::clone(&player);
    let fixture = mount_hook(Options {
        create_player: Some(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            Arc::clone(&shared) as Arc<dyn PcmPlayerPort>
        })),
        ..options
    })
    .await;
    settle_until_ready_to_start(&fixture).await;
    let mounted = made.load(Ordering::SeqCst);
    assert_eq!(mounted, 1);
    fixture.refresh_availability().await;
    fixture.controller().start().await;
    settle().await;
    assert!(fixture.controller().active());
    fixture.refresh_availability().await;
    assert_eq!(made.load(Ordering::SeqCst), mounted, "the window keeps the player it has");
    assert!(fixture.controller().active(), "and the session that is playing through it");
    fixture.unmount().await;
}
