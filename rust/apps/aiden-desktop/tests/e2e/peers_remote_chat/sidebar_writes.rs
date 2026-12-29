//! rust-only: what the sidebar and the Inbox write to a computer that takes its time
//! (`markRemoteChatRead`, `commitRemoteRename`, `useInboxTriageActions`): the row changes at once,
//! this window goes on, and the answer settles the row or says why not.

use aiden_e2e::AppHarness;
use aiden_shell::host::{ShellUiAccess as _, SidebarHost as _};
use aiden_shell_core::inbox::InboxTriageKind;

use super::slow_host::{Stalled, leave};
use super::{launch, paired_chat, remote_chat_id, wait_both};

fn title_on(app: &AppHarness, chat_id: &str) -> String {
    let chat = app.state().services.chats.get(chat_id).ok().flatten().expect("the chat");
    chat.get("title").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned()
}

/// Whether Mac A's row is of the chat as Mac B has it now. A rename names the row's revision, so
/// one sent from a row that is still behind is refused until the newer row comes.
fn row_is_current(a: &AppHarness, b: &AppHarness, host_id: &str, chat_id: &str) -> bool {
    let row = aiden_desktop::peer_sidebar::remote_chat(a.state(), host_id, chat_id).and_then(|chat| chat.revision);
    let chat = b.state().services.chats.get(chat_id).ok().flatten().expect("the chat");
    row == Some(aiden_chats::chat_summary_revision(&chat))
}

fn write_in_the_composer(app: &mut AppHarness, note: &str) {
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, note);
    assert_eq!(app.state().composer.edit.text, note, "the window takes what the person types");
}

fn open_rename(app: &mut AppHarness, title: &str) {
    let row = app
        .state()
        .remote_sidebar()
        .and_then(|remote| remote.chats.iter().find(|chat| chat.title == title).map(|chat| chat.id.clone()));
    let (row, title) = (row.expect("the chat's row"), title.to_owned());
    app.h.update(move |s, tx| aiden_shell::dialogs::open_rename(s, &row, &title, false, None, tx));
    app.wait_until("the rename dialog", |a| a.button("Save").is_some());
}

#[test]
fn sidebar_and_inbox_writes_to_a_slow_mac_never_hold_this_window() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let chat_id = remote_chat_id(&mac_a);
    leave(&mut mac_a);
    let title = title_on(&mac_b, &chat_id);
    let listed = |a: &AppHarness, title: &str| {
        a.state().remote_sidebar().is_some_and(|remote| remote.chats.iter().any(|chat| chat.title == title))
    };
    // With its last reply: the title alone is there since the first one.
    wait_both(&mut mac_a, &mut mac_b, "the chat in the sidebar", |a, b| {
        listed(a, &title) && row_is_current(a, b, &host_id, &chat_id)
    });

    // Pin and mark read: asked, and the window goes on.
    let stalled = Stalled::new(&mac_b);
    let (host, chat) = (host_id.clone(), chat_id.clone());
    mac_a.h.update(move |s, tx| {
        s.triage_remote_chat(&host, &chat, InboxTriageKind::Pin, None, tx);
        s.mark_remote_chat_read(&host, &chat, tx);
    });
    write_in_the_composer(&mut mac_a, "While Mac B thinks");
    let pinned = |b: &AppHarness| {
        b.state().inbox.triage_store.get(&chat_id).unwrap().is_some_and(|entry| entry.pinned_at.is_some())
    };
    assert!(!pinned(&mac_b));

    // Rename: the dialog waits for the answer, the window does not.
    open_rename(&mut mac_a, &title);
    mac_a.h.update(|s, _| s.ui_mut().rename_edit = rune::TextEdit::new("Release plan"));
    mac_a.click_button("Save");
    assert!(mac_a.state().ui().dialog_state.busy && mac_a.is_disabled("button", "Save"), "one answer at a time");
    assert_eq!(title_on(&mac_b, &chat_id), title);
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "Mac B's answers", |a, b| {
        a.state().ui().dialog.is_none() && title_on(b, &chat_id) == "Release plan" && pinned(b)
    });
    wait_both(&mut mac_a, &mut mac_b, "the new name in the sidebar", |a, _| listed(a, "Release plan"));
    assert!(mac_a.state().live_toasts().iter().all(|toast| !toast.contains("rename")));

    // Undo of the pin goes the same way, once this window has heard that it is pinned.
    wait_both(&mut mac_a, &mut mac_b, "the offer to undo", |a, _| {
        a.state().inbox.ctrl.triage_toast.as_ref().is_some_and(|toast| toast.has_undo)
    });
    let stalled = Stalled::new(&mac_b);
    mac_a.h.update(|s, _| aiden_desktop::dock_badge::undo_triage(s));
    write_in_the_composer(&mut mac_a, "While Mac B thinks again");
    assert!(pinned(&mac_b));
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "the pin is gone", |_, b| !pinned(b));

    // A chat that is gone from Mac B meanwhile: the dialog says so.
    open_rename(&mut mac_a, "Release plan");
    mac_b.h.update(|s, _| {
        s.services
            .remote
            .set_enabled(&s.services.background.as_ref().expect("Mac B started").runtime, false)
            .map(drop)
            .expect("Mac B stops serving")
    });
    mac_a.h.update(|s, _| s.ui_mut().rename_edit = rune::TextEdit::new("Another name"));
    mac_a.click_button("Save");
    wait_both(&mut mac_a, &mut mac_b, "why it was not renamed", |a, _| {
        !a.state().ui().dialog_state.busy && !a.state().live_toasts().is_empty()
    });
    assert!(mac_a.button("Save").is_some(), "the person can try again");
    assert_eq!(title_on(&mac_b, &chat_id), "Release plan");
}
