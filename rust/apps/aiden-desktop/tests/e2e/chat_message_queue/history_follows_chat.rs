//! ↑ for sent messages while the chat changes under it (the effect on `reconciledHistory` in
//! `renderer/components/composer.tsx:1373-1385`, and `<Composer key={chatId}>`).

use super::*;

fn draft(a: &AppHarness) -> &str {
    &a.state().composer.edit.text
}

fn history_open(a: &AppHarness) -> bool {
    a.role("listbox", "Message history").is_some()
}

fn answered(app: &mut AppHarness, text: &str) {
    app.send(text);
    app.wait_until("the reply", |a| {
        a.has_text_containing(text) && a.button(STOP).is_none() && a.state().turns.live.is_empty()
    });
}

/// rust-only: messages another device removes leave the open history too, and the box follows.
#[test]
fn open_history_follows_messages_that_leave_the_chat() {
    let mut app = launched();
    answered(&mut app, "First ask");
    answered(&mut app, "Second ask");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert_eq!(draft(&app), "Second ask");
    for (kept, expected) in [(1, "First ask"), (0, "")] {
        app.h.update(|s, _| {
            let mut asked = 0;
            s.transcript.messages.retain(|message| {
                asked += usize::from(message.role == aiden_protocol::ChatRole::User);
                asked <= kept
            });
        });
        app.pump();
        assert_eq!(draft(&app), expected);
        assert_eq!(history_open(&app), kept > 0);
    }
}

/// rust-only: a message that was only being looked at follows nobody into another chat.
#[test]
fn leaving_a_chat_with_history_open_leaves_both_drafts_alone() {
    let mut app = launched();
    answered(&mut app, "First ask");
    let first = app.state().open_chat_id().expect("the first chat").to_owned();
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    answered(&mut app, "Another chat");
    let second = app.state().open_chat_id().expect("the second chat").to_owned();
    app.fill(COMPOSER_INPUT_KEY, "Half a thought");

    let open = |app: &mut AppHarness, id: &str| {
        let chat_id = id.to_owned();
        app.h.update(move |s, _| {
            s.navigate(Route::Chat { chat_id });
            s.sync();
        });
        let id = id.to_owned();
        app.wait_until("the chat", |a| a.state().open_chat_id() == Some(id.as_str()));
    };
    open(&mut app, &first);
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert_eq!((draft(&app), history_open(&app)), ("First ask", true));
    open(&mut app, &second);
    assert_eq!((draft(&app), history_open(&app)), ("Half a thought", false));
    open(&mut app, &first);
    assert_eq!(draft(&app), "");
}

/// Guidance waits for the run to start; `meanwhile` happens, then ↑ opens history and it is refused.
fn refused_behind_open_history(meanwhile: impl Fn(&mut AppHarness)) {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "A message from before");
    let hint = "maximum pending guidance";
    app.h.update(|s, _| {
        s.queue.admission_fault_fallback = Some(AdmissionFault::Refuse(RunInputRejectionReason::RunNotActive));
    });
    app.fill(COMPOSER_INPUT_KEY, "Guidance nobody took");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    meanwhile(&mut app);
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert_eq!((draft(&app), history_open(&app)), ("A message from before", true));
    assert!(!app.has_text_containing(hint));
    app.h.update(|s, _| {
        s.queue.admission_fault_fallback = Some(AdmissionFault::Refuse(RunInputRejectionReason::Capacity));
    });
    app.wait_until("the refusal", |a| a.has_text_containing(hint));
    assert_eq!((draft(&app), history_open(&app)), ("Guidance nobody took", false));
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Escape");
    assert_eq!(draft(&app), "Guidance nobody took");
    release(&app);
}

/// rust-only (`closeHistoryForExternalUpdate` at renderer/components/composer.tsx:708): refused
/// guidance comes back as the draft, not joined to a message that was only being looked at.
#[test]
fn guidance_refused_while_history_is_open_is_not_lost() {
    refused_behind_open_history(|_| {});
}

/// rust-only: the same after the person went to another page and came back before the answer.
#[test]
fn guidance_refused_after_coming_back_to_open_history_is_not_lost() {
    refused_behind_open_history(|app| {
        let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
        app.h.update(|s, _| {
            assert!(s.composer.sending, "the guidance waits for the run to start");
            s.navigate(Route::Home);
            s.sync();
            s.navigate(Route::Chat { chat_id });
            s.sync();
        });
        app.pump();
        assert!(!app.state().composer.sending, "leaving put the guidance aside");
    });
}
