//! port-of: main/services/bot-messages/courier.test.ts
//!
//! Replies that only look like `[SILENT]` (`main/services/bot-messages/courier.test.ts:1605`).

use super::*;

/// rust-only: v0.75.0 "marker-shaped silent lookalikes resolve as silent while genuine short replies deliver"
#[test]
fn marker_shaped_silent_lookalikes_resolve_as_silent_while_genuine_short_replies_deliver() {
    let f = Harness::setup();
    assert_eq!(f.post().status(), "sent");
    f.until(|| f.sends_len() == 1);
    f.finish(0, "[NO_UPDATE]");
    f.until(|| f.notices_len() == 1);
    assert_eq!(notice_outcome(&f.notices()[0]).as_deref(), Some("silent"));
    assert_eq!(f.sends_len(), 1);

    let second = f.post();
    assert_eq!(second.status(), "sent");
    f.until(|| f.sends_len() == 2);
    f.finish(1, "No reply.");
    f.until(|| f.sends_len() == 3);
    assert_eq!(
        f.ledger_get(&sent_id(&second))
            .unwrap()
            .outcome
            .map(|outcome| format!("{outcome:?}").to_lowercase())
            .as_deref(),
        Some("replied")
    );
}
