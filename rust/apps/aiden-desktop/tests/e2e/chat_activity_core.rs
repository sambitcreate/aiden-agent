//! port-of: main/services/chat-activity-core.test.ts
//!
//! The registry cases run in `crates/aiden-chat-orchestration/tests/parity/chat_activity_core.rs`.

use aiden_e2e::{AppHarness, Options};
use aiden_shared::chat_row_state::ChatRowState;

/// ts: generation ownership wires activity start, settlement, and reload snapshot
#[test]
fn generation_ownership_wires_activity_start_settlement_and_reload_snapshot() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Activity"));
    app.finish_lm_studio_onboarding();
    assert!(app.state().chat_activity.snapshot().active_chat_ids.is_empty());

    let prompt = "Write for a while";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("a streamed reply");
    app.send(prompt);
    reply.push("The first part");
    app.wait_until("the first words", |a| a.has_text_containing("The first part"));

    // The run owns its chat from the start, and the snapshot a window reads says so.
    let chat = app.state().open_chat_id().expect("an open chat").to_owned();
    let running = app.state().chat_activity.snapshot();
    assert_eq!(running.active_chat_ids, std::slice::from_ref(&chat));
    let row = |a: &AppHarness| a.state().sidebar.chats.iter().find(|c| c.id == chat).map(|c| c.state);
    assert_eq!(row(&app), Some(ChatRowState::Working));

    reply.push(" and the last.");
    reply.finish(false);
    app.wait_until("the settled chat", |a| a.state().chat_activity.snapshot().active_chat_ids.is_empty());
    assert!(app.state().chat_activity.snapshot().revision > running.revision);
    assert_eq!(row(&app), Some(ChatRowState::Idle));
}
