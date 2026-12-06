//! rust-only: the desktop send path admits every turn through the process-wide
//! `ChatTurnAdmission` (TS `chatTurnAdmission` in `llm-turn-gates-main.ts`). A chat whose first
//! message commit still holds the append lease refuses a send with TS's copy
//! (`chat-first-message-commit.ts`: "Wait for the previous response to finish saving before
//! sending again."), and the same send is admitted once the lease releases.
//!
//! No TS e2e drives this from the composer: the refusal is a unit-level contract of
//! `beginChatTurn`, so this proves the wired app reaches it.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};

/// TS `chat-first-message-commit.ts`: the refusal a second send sees while a turn holds the chat.
const HELD: &str = "Wait for the previous response to finish saving before sending again.";

#[test]
fn a_send_while_another_turn_holds_the_chat_is_refused_and_admitted_after_release() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let chat_id = app.state().composer_chat_id();
    let lease = app
        .state()
        .services
        .admission
        .try_begin(&chat_id, "turn-held", aiden_desktop::app::DOCUMENT_ID, false)
        .expect("the draft chat is idle, so its lease is admitted");
    assert!(app.state().services.admission.is_admitted(&chat_id));
    assert!(app.state().open_chat_busy(), "a held admission lease marks the open chat busy");

    app.send("First message");
    app.wait_until("the admission refusal", |a| a.role("alert", HELD).is_some());
    assert_eq!(app.state().composer.edit.text, "First message", "the refused send keeps the draft");
    assert!(app.state().turns.live.is_empty(), "no turn started");
    assert!(app.state().open_chat_id().is_none(), "nothing was saved into a chat");
    assert!(
        !app.paths().user_data.join("chats").join(format!("{chat_id}.json")).exists(),
        "the refused send saved no user message"
    );

    // The lease releases (handoff/abort); the restored draft sends and the generation registers.
    lease.release().expect("the held lease releases");
    lease.settle_async_work(false).expect("the held lease settles");
    assert!(!app.state().services.admission.is_admitted(&chat_id));
    assert!(!app.state().open_chat_busy(), "releasing the lease returns the chat to idle");
    app.press("Enter");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let open = app.state().open_chat_id().map(str::to_owned).expect("the send opened its chat");
    let saved = aiden_e2e::read_json(&app.paths().user_data.join("chats").join(format!("{open}.json")));
    let roles: Vec<&str> = saved
        .get("messages")
        .and_then(aiden_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("role").and_then(aiden_json::Value::as_str))
        .collect();
    assert_eq!(roles, vec!["user", "assistant"]);
}
