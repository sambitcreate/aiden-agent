//! port-of: tests/e2e/inbox-sidebar.spec.ts
//!
//! Runs through the real generation service, approval gate, loopback paired-phone Remote API,
//! `aiden_shell::inbox_view`, `chat-triage.json`, `chat-read-markers.json`, and Settings / Organize
//! menus. The TS spec's `schedule_task` (Scheduled is not in v0.2) becomes `write_file` /
//! `run_command` in an "ask" workspace: both park the run on a real tool approval.

use std::path::Path;
use std::process::Command;

use aiden_core::Platform;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value, json};
use aiden_shell::inbox_view::{inbox_row_button_key, inbox_row_status_key, inbox_row_wrapper_key};
use aiden_shell::sidebar::INBOX_VIEW_KEY;

const API: &str = "/api/aiden/v1";

fn launched_asking() -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    app
}

/// `switchToInbox`.
fn switch_to_inbox(app: &mut AppHarness) {
    app.click_button("Organize sidebar");
    app.wait_until("Organize menu", |a| a.role("menuitemradio", "Inbox (Beta)").is_some());
    app.click_role("menuitemradio", "Inbox (Beta)");
    app.wait_until("Organize menu closed", |a| a.role("menuitemradio", "Inbox (Beta)").is_none());
    assert!(app.h.by_key(INBOX_VIEW_KEY).is_some(), "the Inbox view shows");
    assert!(app.h.by_key("inbox-beta-badge").is_some(), "the Inbox header shows the Beta badge");
}

fn local_row_key(chat_id: &str) -> String {
    format!("local:{chat_id}")
}

/// The Inbox section `group` holds a row for `chat_id`.
fn in_section_by_id(app: &AppHarness, section: &str, chat_id: &str) -> bool {
    let row_key = inbox_row_wrapper_key(&local_row_key(chat_id));
    app.role("group", section)
        .is_some_and(|group| app.h.by_key(&row_key).is_some_and(|row| row.info.path.starts_with(&group.info.path)))
}

/// Concatenated non-inert text inside the row's `[data-inbox-status]` element.
fn row_status_text(app: &AppHarness, chat_id: &str) -> String {
    let key = inbox_row_status_key(&local_row_key(chat_id));
    let Some(el) = app.h.by_key(&key) else { return String::new() };
    app.h
        .elements()
        .iter()
        .filter(|e| !e.inert && e.path.starts_with(&el.info.path))
        .filter_map(|e| e.text.as_deref())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Concatenated non-inert text drawn anywhere inside the row wrapper.
fn row_inline_text(app: &AppHarness, chat_id: &str) -> String {
    let key = inbox_row_wrapper_key(&local_row_key(chat_id));
    let Some(el) = app.h.by_key(&key) else { return String::new() };
    app.h
        .elements()
        .iter()
        .filter(|e| !e.inert && e.path.starts_with(&el.info.path))
        .filter_map(|e| e.text.as_deref())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The row button's `aria-description`.
fn row_description(app: &AppHarness, chat_id: &str) -> Option<String> {
    let key = inbox_row_button_key(&local_row_key(chat_id));
    a11y_node(app, &key).and_then(|node| node.get("description").and_then(serde_json::Value::as_str).map(str::to_owned))
}

/// The AccessKit node keyed `key` (its description and `aria-current` live there, not on the
/// layout element).
fn a11y_node(app: &AppHarness, key: &str) -> Option<serde_json::Value> {
    fn walk(node: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if node.get("key").and_then(serde_json::Value::as_str) == Some(key) {
            return Some(node.clone());
        }
        node.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|child| walk(child, key))
    }
    walk(&app.h.a11y(), key)
}

/// Whether the row button carries `aria-current="page"`.
fn row_is_current(app: &AppHarness, chat_id: &str) -> bool {
    let key = inbox_row_button_key(&local_row_key(chat_id));
    a11y_node(app, &key).is_some_and(|node| node.get("current").and_then(serde_json::Value::as_str) == Some("page"))
}

/// `regularChatIds`: `chats/index.json` ids that are not Bot or Assistant chats, oldest first.
fn regular_chat_ids(user_data: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(user_data.join("chats").join("index.json")) else { return Vec::new() };
    let Ok(serde_json::Value::Array(chats)) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let mut regular: Vec<(f64, String)> = chats
        .iter()
        .filter(|c| c.get("botId").is_none_or(serde_json::Value::is_null))
        .filter(|c| c.get("workspaceId").and_then(serde_json::Value::as_str) != Some("assistant"))
        .filter_map(|c| {
            let id = c.get("id")?.as_str()?.to_owned();
            Some((c.get("createdAt").and_then(serde_json::Value::as_f64).unwrap_or(0.0), id))
        })
        .collect();
    regular.sort_by(|a, b| a.0.total_cmp(&b.0));
    regular.into_iter().map(|(_, id)| id).collect()
}

/// `inboxRow(page, chatId)` anywhere in the sidebar (`toHaveCount(0)` when `false`).
fn row_exists(app: &AppHarness, chat_id: &str) -> bool {
    // An exiting row is inert while it animates out; it is no longer in the list.
    let key = inbox_row_wrapper_key(&local_row_key(chat_id));
    app.h.elements().iter().any(|e| !e.inert && !e.exiting && e.key.as_deref() == Some(key.as_str()))
}

/// `group.locator("[data-inbox-row]")`: the number of rows in the Inbox section `section`.
fn rows_in_section(app: &AppHarness, section: &str) -> usize {
    let Some(group) = app.role("group", section) else { return 0 };
    let prefix = inbox_row_wrapper_key("");
    let button_prefix = inbox_row_button_key("");
    app.h
        .elements()
        .iter()
        .filter(|e| !e.inert && e.path.starts_with(&group.info.path))
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with(&prefix) && !k.starts_with(&button_prefix)))
        .count()
}

fn stored_snooze(user_data: &Path, chat_id: &str) -> Option<f64> {
    let raw = std::fs::read_to_string(user_data.join("chat-triage.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value.get("chats")?.get(chat_id)?.get("snoozedUntil")?.as_f64()
}

fn write_scenario(prompt: &str, final_text: &str) -> ToolScenario {
    let mut arguments = Object::new();
    arguments.insert("path", Value::from("brief.md"));
    arguments.insert("content", Value::from("Weekday workspace brief"));
    ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall { name: "write_file".to_owned(), arguments }],
        final_text: final_text.to_owned(),
    }
}

fn slow_command_scenario(prompt: &str, final_text: &str) -> ToolScenario {
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("sleep 0.6"));
    arguments.insert("description", Value::from("Delete the build folder"));
    ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
        final_text: final_text.to_owned(),
    }
}

/// [`slow_command_scenario`] whose command runs until the test creates `release`: the row stays
/// in Working for as long as the test needs to see it, however slow the machine.
fn held_command_scenario(prompt: &str, final_text: &str, release: &std::path::Path) -> ToolScenario {
    let mut scenario = slow_command_scenario(prompt, final_text);
    let folder = release.parent().expect("a file in the test's folder");
    let wait = format!("while [ ! -e '{}' ] && [ -d '{}' ]; do sleep 0.05; done", release.display(), folder.display());
    scenario.calls[0].arguments.insert("command", Value::from(wait));
    scenario
}

fn open_chat_id(app: &AppHarness) -> String {
    app.state().open_chat_id().map(str::to_owned).expect("a chat is open")
}

fn chat_title(app: &AppHarness, chat_id: &str) -> String {
    app.state().sidebar.chats.iter().find(|c| c.id == chat_id).map(|c| c.title.clone()).expect("the chat is listed")
}

/// `pointerToPane`: moves the pointer off the sidebar, so the Inbox isn't frozen in place.
fn pointer_to_pane(app: &mut AppHarness) {
    let (w, h) = app.state().shell.viewport;
    app.h.rt.pointer_move(w * 0.7, h / 2.0);
    app.pump();
}

/// Opens the row's ••• menu (`More for <title>`) and chooses `item`. Rows are found by chat id:
/// the fake provider's chats can share a title.
fn row_menu(app: &mut AppHarness, chat_id: &str, item: &str) {
    let row_key = local_row_key(chat_id);
    // `row.hover()` first: the ••• button is revealed on hover.
    app.h.hover(&inbox_row_button_key(&row_key));
    app.pump();
    let title = chat_title(app, chat_id);
    let more_key = format!("inbox-more-{row_key}");
    let more = app.h.by_key(&more_key).expect("the row's ••• button");
    assert_eq!(more.name(), Some(format!("More for {title}").as_str()), "the ••• button names its row");
    app.h.click(&more_key);
    app.wait_until("the row menu", |a| a.role("menuitem", item).is_some());
    app.click_role("menuitem", item);
}

/// One loopback HTTPS request to the desktop Remote API.
fn loopback_request(url: &str, method: &str, headers: &[(String, String)], body: Option<&str>) -> (u16, String) {
    let mut command = Command::new("curl");
    command.args(["-s", "-k", "--max-time", "30", "-X", method, "-w", "\n%{http_code}"]);
    for (name, value) in headers {
        command.arg("-H").arg(format!("{name}: {value}"));
    }
    if let Some(body) = body {
        command.args(["--data-binary", body]);
    }
    command.arg(url);
    let output = command.output().expect("curl runs");
    assert!(output.status.success(), "curl {method} {url} failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').expect("curl writes the status last");
    (status.trim().parse().expect("numeric status"), body.to_owned())
}

/// Pair a loopback phone against the running desktop Remote Access server.
fn pair_loopback_phone(app: &mut AppHarness) -> (u32, String) {
    let mut port = 0u32;
    let mut secret = String::new();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        port = enabled.status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload
            .get("bootstrap")
            .and_then(|b| b.get("secret"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
    });
    let mut exchange = Object::new();
    exchange.insert("secret", secret.as_str().into());
    exchange.insert("deviceName", "Test phone".into());
    exchange.insert("deviceType", "iphone".into());
    exchange.insert("clientVersion", "1.0".into());
    let (status, paired) = loopback_request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    let credential = paired.get("credential").and_then(Value::as_str).expect("pairing credential").to_owned();
    (port, credential)
}

/// ts: an approval waits in Needs you, and leaving the chat mid-approval leaves an Unavailable row
#[test]
fn an_approval_waits_in_needs_you_and_leaving_the_chat_mid_approval_leaves_an_unavailable_row() {
    let mut app = launched_asking();
    switch_to_inbox(&mut app);
    let prompt = "Make me a weekday workspace brief";
    let _run =
        app.provider.enqueue_tool_scenario(write_scenario(prompt, "This reply never arrives.")).expect("scenario");
    app.send(prompt);
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    let user_data = app.paths().user_data.clone();
    app.wait_until("one regular chat saved", |_| regular_chat_ids(&user_data).len() == 1);
    let chat_id = regular_chat_ids(&user_data).remove(0);
    assert_eq!(open_chat_id(&app), chat_id);

    app.wait_until("the row in Needs you", |a| in_section_by_id(a, "Needs you", &chat_id));
    let status = row_status_text(&app, &chat_id);
    assert!(status.starts_with("Approval"), "status reads Approval: {status:?}");
    // The request is only in the row's description, never drawn in the row.
    let desc = row_description(&app, &chat_id).unwrap_or_default();
    assert!(desc.starts_with("Approve: ") && desc.contains("brief.md"), "description names request: {desc:?}");
    let inline = row_inline_text(&app, &chat_id);
    assert!(!inline.contains("brief.md"), "request is never drawn inline: {inline:?}");
    if app.state().inbox.badge_surface.is_some() {
        assert_eq!(app.state().inbox.badge_count, 1, "the Dock badge counts the approval");
    }

    // Leaving the chat settles its prompt, so it can't be answered from here.
    app.click_button("New Agent");
    app.wait_until("Unavailable status", |a| row_status_text(a, &chat_id).starts_with("Unavailable"));
    let unavail_desc = row_description(&app, &chat_id).unwrap_or_default();
    assert!(
        unavail_desc.starts_with("Approval unavailable — return to retry: ") && unavail_desc.contains("brief.md"),
        "Unavailable description names request: {unavail_desc:?}"
    );
    let btn_key = inbox_row_button_key(&local_row_key(&chat_id));
    // `rowButton.hover()` then `getByRole("tooltip")`: Rune shows `.help` after resting past
    // its help delay.
    // `hover()` waits for a still element; the row may be sliding to its new place.
    app.h.settle();
    app.h.hover(&btn_key);
    let delay = app.h.rt.help_delay;
    app.h.rt.frame(delay + 0.1);
    let tip = app.h.rt.help_tooltip().map(|(text, _)| text.to_owned()).unwrap_or_default();
    assert!(tip.contains("Approval unavailable — return to retry"), "the tooltip reads Unavailable: {tip:?}");

    // Returning to the chat dismisses the Unavailable row.
    app.h.click(&btn_key);
    app.wait_until("the chat reopens", |a| a.state().open_chat_id() == Some(chat_id.as_str()) && a.has_text(prompt));
    pointer_to_pane(&mut app);
    app.wait_until("row leaves Needs you for Earlier", |a| {
        !in_section_by_id(a, "Needs you", &chat_id) && in_section_by_id(a, "Earlier", &chat_id)
    });
}

/// ts: a remote-origin approval opens from its row or ⌘1 with Deny focused, and Approve moves it to Working
#[test]
fn a_remote_origin_approval_opens_from_its_row_or_cmd_1_with_deny_focused_and_approve_moves_it_to_working() {
    let mut app = launched_asking();
    let (port, credential) = pair_loopback_phone(&mut app);
    switch_to_inbox(&mut app);

    let prompt = "Check the release notes";
    app.send(prompt);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = open_chat_id(&app);
    app.click_button("New Agent");
    app.wait_until("a new chat", |a| a.state().open_chat_id().is_none());

    // A paired phone starts a run in this chat that parks on a tool approval.
    let remote_prompt = "Clean up the build folder";
    // Inside the workspace folder, where the command's sandbox can see it.
    let folder = app.state().workspaces.iter().find_map(|w| w.folder_path.clone()).expect("workspace folder");
    let release = std::path::Path::new(&folder).join(".release-remote-run");
    let run = app
        .provider
        .enqueue_tool_scenario(held_command_scenario(remote_prompt, "Cleaned the build folder.", &release))
        .expect("scenario");
    let (status, started) = loopback_request(
        &format!("https://127.0.0.1:{port}{API}/chats/{chat_id}/turns"),
        "POST",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("idempotency-key".to_owned(), "remote-inbox-approval-1".to_owned()),
        ],
        Some(&aiden_json::to_string(&json!({"text": remote_prompt}))),
    );
    assert!(status == 200 || status == 201 || status == 202, "phone start turn: {status} {started}");

    app.wait_until("the remote approval row in Needs you", |a| {
        in_section_by_id(a, "Needs you", &chat_id) && row_status_text(a, &chat_id).starts_with("Approval")
    });

    // ⌘1 opens the first Inbox row from an idle position, with Deny focused.
    pointer_to_pane(&mut app);
    app.h.update(|_, tx| tx.blur());
    app.pump();
    let jump1 = if Platform::current() == Platform::MacOs { "Cmd+1" } else { "Ctrl+1" };
    app.press(jump1);
    app.wait_until("⌘1 opens the chat with Deny focused", |a| {
        a.state().open_chat_id() == Some(chat_id.as_str())
            && a.has_text(prompt)
            && a.h.focused().as_deref() == Some("approval-deny")
    });

    // So does clicking the row.
    app.click_button("New Agent");
    app.wait_until("the approval leaves with its chat", |a| a.starting_with("button", "Deny").is_none());
    let btn_key = inbox_row_button_key(&local_row_key(&chat_id));
    app.h.click(&btn_key);
    app.wait_until("clicking the row focuses Deny", |a| {
        a.state().open_chat_id() == Some(chat_id.as_str()) && a.h.focused().as_deref() == Some("approval-deny")
    });

    // Answering a paired-phone approval with the wrong chat id is rejected by StreamService's
    // chat-id check and leaves the approval live.
    let approval_id = app.state().approvals.pending.as_ref().expect("pending phone approval").approval_id.clone();
    assert!(
        !app.state().services.remote.respond_approval_from_host(
            "wrong-chat-id",
            &approval_id,
            aiden_remote_proto::dto::ApprovalDecision::Allow,
            None,
        ),
        "wrong chat id must not resolve a paired-phone approval"
    );
    assert!(app.starting_with("button", "Deny").is_some(), "approval stays live after wrong-chat attempt");

    // Approving resolves the remote-origin approval through StreamService and moves the row to Working.
    pointer_to_pane(&mut app);
    app.click_button("Allow once");
    app.wait_until("the approval resolves", |a| a.starting_with("button", "Deny").is_none());
    app.wait_until("the row moves to Working", |a| {
        in_section_by_id(a, "Working", &chat_id) && a.role("group", "Needs you").is_none()
    });

    std::fs::write(&release, "").expect("release the remote run");
    app.wait_until("remote run finishes", |_| run.state().completed);
}

/// ts: Snooze hides a chat, even the open one, and an approval in it brings it back and ends the snooze
#[test]
fn snooze_hides_a_chat_even_the_open_one_and_an_approval_in_it_brings_it_back_and_ends_the_snooze() {
    let mut app = launched_asking();
    let user_data = app.paths().user_data.clone();
    switch_to_inbox(&mut app);
    app.send("Check the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = open_chat_id(&app);
    app.wait_until("the row in Earlier", |a| in_section_by_id(a, "Earlier", &chat_id));

    // Snooze for an hour from the row's ••• menu (opens Snooze as a submenu with separate time span).
    // The row goes at once, though its chat stays open.
    row_menu(&mut app, &chat_id, "Snooze");
    app.wait_until("the snooze presets submenu", |a| a.starting_with("menuitem", "1 hour").is_some());
    assert!(app.h.by_key("sidebar-snooze-submenu").is_some(), "Snooze opens as a submenu");
    assert!(
        app.h.by_key("sidebar-snooze-submenu-snooze-hour-detail").is_some(),
        "Snooze preset time renders in a separate span"
    );
    app.click_starting("menuitem", "1 hour");
    app.wait_until("the row leaves", |a| !row_exists(a, &chat_id));
    assert_eq!(app.state().open_chat_id(), Some(chat_id.as_str()), "the chat stays open");
    app.wait_until("the Snoozed until toast", |a| {
        a.h.elements().iter().any(|e| !e.inert && e.text.as_deref().is_some_and(|t| t.starts_with("Snoozed until ")))
    });
    assert!(app.button("Undo").is_some(), "the toast offers Undo");
    let now = app.state().now() as f64;
    app.wait_until("chat-triage.json holds the snooze", |_| {
        stored_snooze(&user_data, &chat_id).is_some_and(|until| until > now)
    });

    // A run in the snoozed chat that waits on an approval brings it back to Needs you.
    let prompt = "Make me a weekday workspace brief";
    let run =
        app.provider.enqueue_tool_scenario(write_scenario(prompt, "Scheduled the workspace brief.")).expect("scenario");
    app.send(prompt);
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    pointer_to_pane(&mut app);
    app.wait_until("the row in Needs you", |a| {
        in_section_by_id(a, "Needs you", &chat_id) && row_status_text(a, &chat_id).starts_with("Approval")
    });

    // The host ended the snooze, so once answered the chat stays listed rather than hiding again.
    app.wait_until("the snooze ended on disk", |_| stored_snooze(&user_data, &chat_id).is_none());
    app.click_button("Allow once");
    app.wait_for_reply("Scheduled the workspace brief.");
    assert!(run.state().completed);
    app.wait_until("the row back in Earlier", |a| in_section_by_id(a, "Earlier", &chat_id));
}

/// ts: after Mark done on the open chat, next and previous chat step from where it was
#[test]
fn after_mark_done_on_the_open_chat_next_and_previous_chat_step_from_where_it_was() {
    let mut app = launched_asking();
    switch_to_inbox(&mut app);
    let mut ids = Vec::new();
    for (index, prompt) in
        ["Plan the alpha launch", "Draft the bravo notes", "Review the charlie tests"].iter().enumerate()
    {
        if index > 0 {
            app.click_button("New Agent");
            app.wait_until("a new chat", |a| a.state().open_chat_id().is_none());
        }
        app.send(prompt);
        app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
        ids.push(open_chat_id(&app));
    }

    // The three chats in the order the Inbox shows them.
    pointer_to_pane(&mut app);
    app.wait_until("three rows in Earlier", |a| {
        rows_in_section(a, "Earlier") == 3 && ids.iter().all(|id| in_section_by_id(a, "Earlier", id))
    });
    let mut shown: Vec<(f32, String)> = ids
        .iter()
        .filter_map(|id| {
            let key = inbox_row_wrapper_key(&local_row_key(id));
            app.h.by_key(&key).map(|e| (e.info.rect[1], id.clone()))
        })
        .collect();
    shown.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(shown.len(), 3, "three rows in Earlier");
    let [first, middle, last] = [shown[0].1.clone(), shown[1].1.clone(), shown[2].1.clone()];

    // Open the middle chat and mark it done from its row: it leaves the list.
    app.h.click(&inbox_row_button_key(&local_row_key(&middle)));
    app.wait_until("the middle chat opens", |a| row_is_current(a, &middle));
    row_menu(&mut app, &middle, "Mark done");
    pointer_to_pane(&mut app);
    app.wait_until("the row leaves", |a| !row_exists(a, &middle));

    // Next opens the chat that was below it, not the top of the list.
    app.h.update(|_, tx| tx.blur());
    app.pump();
    let next_key = if Platform::current() == Platform::MacOs { "Cmd+Shift+]" } else { "Ctrl+Shift+]" };
    let prev_key = if Platform::current() == Platform::MacOs { "Cmd+Shift+[" } else { "Ctrl+Shift+[" };
    app.press(next_key);
    app.wait_until("the next chat opens", |a| row_is_current(a, &last));

    // From a listed chat, previous steps up as usual.
    app.press(prev_key);
    app.wait_until("the previous chat opens", |a| row_is_current(a, &first));
}

/// ts: Settings → Appearance → Sidebar switches the view, and the Organize menu agrees
#[test]
fn settings_appearance_sidebar_switches_the_view_and_the_organize_menu_agrees() {
    let mut app = launched_asking();
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Appearance);
    app.wait_until("the Sidebar picker", |a| a.role("radiogroup", "Sidebar").is_some());
    assert!(app.has_state("radio", "By workspace", "checked"));
    app.click_role("radio", "Inbox (Beta)");
    app.wait_until("Inbox checked", |a| a.has_state("radio", "Inbox (Beta)", "checked"));
    assert!(app.role("radio", "By workspace").is_some(), "the By workspace radio is still offered");
    assert!(!app.has_state("radio", "By workspace", "checked"));

    // `InboxDockBadgeSetting` shows under the cards while Inbox is the view, on by default.
    let badge = if cfg!(target_os = "macos") {
        "Show Needs you count on the Dock icon"
    } else {
        "Show Needs you count on the app icon"
    };
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        assert!(app.has_state("switch", badge, "checked"), "the badge switch is on by default");
        app.click_role("switch", badge);
        app.wait_until("the badge switch off", |a| !a.has_state("switch", badge, "checked"));
        assert!(!app.state().inbox.dock_badge);
        let saved = aiden_e2e::read_json(&app.paths().user_data.join("rust-ui-state.json"));
        assert_eq!(saved.get("aiden-agent.sidebar.v1:dockBadge").and_then(Value::as_str), Some("false"));
        app.click_role("switch", badge);
        app.wait_until("the badge switch on", |a| a.has_state("switch", badge, "checked"));
    }

    app.click_button("Back to app");
    app.wait_until("the Inbox view", |a| a.h.by_key(INBOX_VIEW_KEY).is_some());
    app.click_button("Organize sidebar");
    app.wait_until("Organize menu", |a| a.role("menuitemradio", "Inbox (Beta)").is_some());
    assert!(app.has_state("menuitemradio", "Inbox (Beta)", "checked"));
    // Switching back from the menu shows in Settings too.
    app.click_role("menuitemradio", "Recent");
    app.wait_until("the Inbox view leaves", |a| a.h.by_key(INBOX_VIEW_KEY).is_none());
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Appearance);
    app.wait_until("the Sidebar picker", |a| a.role("radiogroup", "Sidebar").is_some());
    assert!(app.has_state("radio", "Recent only", "checked"));
    assert!(app.role("switch", badge).is_none(), "the badge switch shows only in the Inbox view");
}

/// Rust-only (Radix `DropdownMenuSub` keys behind the TS Snooze submenu): ArrowRight on Snooze
/// opens the presets with the first one focused, ArrowLeft closes them back to Snooze, and Escape
/// in the submenu closes both menus and hands focus back to the row's ••• button.
#[test]
fn the_snooze_submenu_opens_with_arrow_right_closes_with_arrow_left_and_escape_returns_to_the_row() {
    let mut app = launched_asking();
    switch_to_inbox(&mut app);
    app.send("Check the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = open_chat_id(&app);
    app.wait_until("the row in Earlier", |a| in_section_by_id(a, "Earlier", &chat_id));

    let row_key = local_row_key(&chat_id);
    let more_key = format!("inbox-more-{row_key}");
    app.h.hover(&inbox_row_button_key(&row_key));
    app.pump();
    app.h.click(&more_key);
    app.wait_until("the row menu", |a| a.role("menuitem", "Snooze").is_some());

    let snooze = "chat-menu-inbox-snooze";
    for _ in 0..8 {
        if app.h.focused().as_deref() == Some(snooze) {
            break;
        }
        app.press("ArrowDown");
    }
    assert_eq!(app.h.focused().as_deref(), Some(snooze), "arrows reach Snooze");
    app.press("ArrowRight");
    app.wait_until("ArrowRight opens the presets with the first focused", |a| {
        a.h.by_key("sidebar-snooze-submenu").is_some()
            && a.h.focused().as_deref() == Some("sidebar-snooze-submenu-snooze-hour")
    });
    assert!(app.role("menu", "Snooze").is_some(), "the presets are a menu named Snooze");

    app.press("ArrowLeft");
    app.wait_until("ArrowLeft closes the presets back to Snooze", |a| {
        a.h.by_key("sidebar-snooze-submenu").is_none()
            && a.role("menuitem", "Snooze").is_some()
            && a.h.focused().as_deref() == Some(snooze)
    });
    app.press("ArrowDown");
    assert_ne!(app.h.focused().as_deref(), Some(snooze), "the highlight moves on from Snooze, not from the top");

    app.press("ArrowUp");
    app.press("ArrowRight");
    app.wait_until("the presets again", |a| a.h.by_key("sidebar-snooze-submenu").is_some());
    app.press("Escape");
    app.wait_until("Escape closes both menus and returns to the ••• button", |a| {
        a.h.by_key("sidebar-snooze-submenu").is_none()
            && a.role("menuitem", "Snooze").is_none()
            && a.h.focused().as_deref() == Some(more_key.as_str())
    });
    assert_eq!(stored_snooze(&app.paths().user_data, &chat_id), None, "no preset was chosen");
}

/// Rust-only (`remote:respondApprovalFromHost` + `chat-pane.tsx` `decideApproval`): a paired
/// phone's approval answered on the desktop after it expired is refused by the stream service;
/// the card goes, "This approval is no longer available." is toasted, and the expired approval
/// settles as denied rather than allowed.
#[test]
fn an_expired_paired_phone_approval_answered_on_the_desktop_drops_its_card_and_says_it_is_no_longer_available() {
    let mut app = launched_asking();
    let (port, credential) = pair_loopback_phone(&mut app);
    switch_to_inbox(&mut app);

    app.send("Check the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = open_chat_id(&app);

    let remote_prompt = "Clean up the build folder";
    let run = app
        .provider
        .enqueue_tool_scenario(slow_command_scenario(remote_prompt, "Left the build folder alone."))
        .expect("scenario");
    let (status, started) = loopback_request(
        &format!("https://127.0.0.1:{port}{API}/chats/{chat_id}/turns"),
        "POST",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("idempotency-key".to_owned(), "remote-inbox-approval-expired".to_owned()),
        ],
        Some(&aiden_json::to_string(&json!({"text": remote_prompt}))),
    );
    assert!(status == 200 || status == 201 || status == 202, "phone start turn: {status} {started}");
    app.wait_until("the phone's approval card", |a| a.button("Allow once").is_some());

    // Past `APPROVAL_LIFETIME_MS` (5 minutes) on the host clock.
    app.advance_clock(5 * 60 * 1_000 + 1_000);
    pointer_to_pane(&mut app);
    app.click_button("Allow once");
    app.wait_until("the expired approval's toast", |a| {
        a.h.elements().iter().any(|e| !e.inert && e.text.as_deref() == Some("This approval is no longer available."))
    });
    app.wait_until("the card goes", |a| {
        a.button("Allow once").is_none() && a.starting_with("button", "Deny").is_none()
    });
    app.wait_until("the run ends", |_| run.state().completed);
    assert_eq!(
        run.state().results,
        vec![("run_command".to_owned(), Value::from("The user denied this action."))],
        "the expired approval settled as denied, never allowed"
    );
}

/// ts: Bots that need you or have news sit in the Inbox, open there, and the Bots button still reaches the Bot list
#[test]
fn bots_that_need_you_or_have_news_sit_in_the_inbox_open_there_and_the_bots_button_still_reaches_the_bot_list() {
    use aiden_bots::types::BotCreateInput;
    use aiden_desktop::bots::ui::BotInboxSummary;
    use aiden_shell::inbox_view::inbox_row_button_key;
    use aiden_shell_core::inbox::bot_inbox_key;

    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Inbox E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    let updated_at = app.state().now() as f64;
    let replied_at = updated_at + 60.0 * 60_000.0;
    app.h.update(|s, _| {
        let mut asker_in = BotCreateInput::new("Trip Planner", "You plan trips.");
        asker_in.description = Some("Plans trips".to_owned());
        // Startup refuses a Bot without saved access, so this one is added once it is over.
        s.services.bots.runtime.app_service.initialize().expect("Bots start");
        s.services.bots.runtime.bot_store.create_with_id("bot-asker", &asker_in).expect("seed bot-asker");

        let mut writer_in = BotCreateInput::new("News Digest", "You summarize morning news.");
        writer_in.description = Some("Morning news".to_owned());
        s.services.bots.runtime.bot_store.create_with_id("bot-writer", &writer_in).expect("seed bot-writer");

        s.sync();
    });
    // The app reads both new Bots itself first; what they say is set after that.
    app.wait_until("both Bots are read", |a| {
        ["bot-asker", "bot-writer"].iter().all(|id| a.state().bots_ui.inbox_summaries.contains_key(*id))
    });
    app.h.update(|s, _| {
        s.bots_ui.inbox_summaries.insert(
            "bot-asker".to_owned(),
            BotInboxSummary {
                preview: "Which dates work?".to_owned(),
                updated_at,
                state_kind: "idle".to_owned(),
                needs_you: true,
                last_reply_at: None,
            },
        );
        s.bots_ui.inbox_summaries.insert(
            "bot-writer".to_owned(),
            BotInboxSummary {
                preview: "Here’s today’s digest.".to_owned(),
                updated_at,
                state_kind: "idle".to_owned(),
                needs_you: false,
                last_reply_at: Some(replied_at),
            },
        );
        s.sync();
    });
    app.pump();

    switch_to_inbox(&mut app);

    let asker_key = bot_inbox_key("bot-asker");
    let writer_key = bot_inbox_key("bot-writer");
    let asker_btn = inbox_row_button_key(&asker_key);
    let writer_btn = inbox_row_button_key(&writer_key);

    app.wait_until("Bot Inbox rows appear", |a| a.h.by_key(&asker_btn).is_some() && a.h.by_key(&writer_btn).is_some());
    assert!(app.has_text("Trip Planner"), "Trip Planner is listed in Inbox");
    assert!(app.has_text("News Digest"), "News Digest is listed in Inbox");
    assert!(app.has_text("Needs you"), "Needs you section/status is visible");
    assert!(app.has_text("Updates"), "Updates section is visible");
    assert!(app.has_text("Bot"), "Bot project label is visible");

    // Mark read clears News Digest from Inbox without recording a visit (`last_viewed`).
    app.h.hover(&writer_btn);
    app.pump();
    app.wait_until("Mark read button for News Digest", |a| a.button("Mark read: News Digest").is_some());
    app.click_button("Mark read: News Digest");
    assert!(
        app.state().bots_ui.seen_reply_at.contains_key("bot-writer"),
        "seen_reply_at recorded for bot-writer immediately after Mark read click: {:?}",
        app.state().bots_ui.seen_reply_at
    );
    app.wait_until("News Digest leaves Inbox", |a| a.h.by_key(&writer_btn).is_none());
    assert!(app.h.by_key(&asker_btn).is_some(), "Trip Planner remains in Inbox");
    assert!(!app.state().bots_ui.last_viewed.contains_key("bot-writer"), "last_viewed not recorded on Mark read");

    // Opening a Bot from its Inbox row keeps Inbox visible and marks the row as the open page.
    app.click_key(&asker_btn);
    app.wait_until("Trip Planner chat opens", |a| {
        a.state().bots_ui.active_bot_id.as_deref() == Some("bot-asker")
            && a.h.by_key("sidebar-inbox-view").is_some()
            && a.role("navigation", "Bots").is_none()
    });
    assert!(
        a11y_node(&app, &asker_btn)
            .is_some_and(|node| node.get("current").and_then(serde_json::Value::as_str) == Some("page")),
        "Trip Planner Inbox row is marked aria-current=\"page\""
    );

    // The Bots button in primary nav still reaches the Bot list.
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation opens", |a| a.role("navigation", "Bots").is_some());
    assert!(app.button("Trip Planner").is_some(), "Trip Planner is in Bots list");
    assert!(app.button("News Digest").is_some(), "News Digest is in Bots list");
}
