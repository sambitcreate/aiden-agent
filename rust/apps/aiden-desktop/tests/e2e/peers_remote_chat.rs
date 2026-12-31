//! port-of: renderer/main/remote-chat-view.test.tsx
//!
//! Fork / rename / delete through the app.
//!
//! Two real desktop apps on loopback (`AIDEN_REMOTE_LOOPBACK_ONLY=1`): Mac A pairs with Mac B,
//! starts a chat that runs on Mac B, then works it from Mac A's remote chat pane exactly as
//! `RemoteChatPane` does: Rename… and Delete… from the Chat actions menu, Fork from here and Edit
//! in fork in the shared transcript (the fork opens with its lineage and, for Edit, the prompt as
//! the draft), and the host's model picker in the composer. No fakes in the app path; never the
//! real network or Keychain.

mod approval;
mod queue;
mod sidebar_writes;
pub(crate) mod slow_host;

use aiden_core::Clock as _;
use aiden_core::SystemClock;
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::E2E_ASSISTANT_RESPONSE;
use aiden_feature_settings::remote_access::{
    PEER_ADD_DEVICE_BTN_KEY, PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, RemoteBeginPairingResult,
    RemotePairingTransport,
};

pub(super) fn launch(workspace: &str) -> AppHarness {
    launch_with(Options::default().with_workspace(workspace))
}

fn launch_with(options: Options) -> AppHarness {
    let mut app =
        AppHarness::launch(options.with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"));
    let delta_ms = SystemClock::new().now_ms() - app.clock.now_ms();
    if delta_ms > 0 {
        app.clock.advance(delta_ms as u64);
    }
    app.finish_lm_studio_onboarding();
    app
}

pub(super) fn wait_both(
    a: &mut AppHarness,
    b: &mut AppHarness,
    what: &str,
    pred: impl Fn(&AppHarness, &AppHarness) -> bool,
) {
    for _ in 0..3000 {
        a.pump();
        b.pump();
        if pred(a, b) {
            return;
        }
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}\nMac A toasts: {:?}\nMac A tree: {}", a.state().toasts, a.h.tree());
}

fn buttons_named(app: &AppHarness, name: &str) -> Vec<aiden_e2e::Node> {
    app.all("button").into_iter().filter(|n| n.name() == Some(name)).collect()
}

pub(super) fn remote_chat_id(app: &AppHarness) -> String {
    let route = app.state().route().path();
    route.rsplit('/').next().unwrap_or_default().to_owned()
}

/// Pairs Mac A with Mac B and starts a two-prompt chat that runs on Mac B. Returns the host id.
pub(super) fn paired_chat(mac_a: &mut AppHarness, mac_b: &mut AppHarness) -> String {
    let (endpoint, manual_code) = {
        let mut out = (String::new(), String::new());
        mac_b.h.update(|state, _| {
            let runtime = &state.services.background.as_ref().expect("Mac B started").runtime;
            let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables on Mac B");
            out.0 = format!("https://127.0.0.1:{}/api/aiden/v1", enabled.status.lan_port);
            let RemoteBeginPairingResult::Bootstrap(bootstrap) =
                state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("pairing window")
            else {
                panic!("a loopback host always builds a bootstrap");
            };
            out.1 = bootstrap.manual_code;
        });
        out
    };
    mac_a.click_button("Settings");
    mac_a.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    mac_a.click_button("Connections");
    mac_a.click_role("tab", "Control other devices");
    mac_a.wait_until("No computers yet", |a| a.has_text("No computers yet"));
    mac_a.click_key(PEER_ADD_DEVICE_BTN_KEY);
    mac_a.click_button("Enter setup code");
    mac_a.fill(PEER_SETUP_ADDRESS_KEY, &endpoint);
    mac_a.fill(PEER_SETUP_CODE_KEY, &manual_code);
    mac_a.click_button("Pair");
    wait_both(mac_a, mac_b, "Mac A pairs with Mac B", |a, _| !a.state().peers.cached_hosts.is_empty());
    let host_id = mac_a.state().peers.cached_hosts[0].id.clone();
    if mac_a.button("Done").is_some() {
        mac_a.click_button("Done");
    }
    mac_a.click_button("Back to app");
    wait_both(mac_a, mac_b, "Mac B can run a new chat", |a, _| {
        a.h.by_key(aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY).is_some()
            && a.state().peers.live_statuses().iter().any(|s| {
                s.host_id == host_id && matches!(s.state, aiden_peer::types::PeerSupervisorState::Connected { .. })
            })
    });
    // React's way to a new chat on Mac B: the composer's machine picker, then Mac B's row.
    mac_a.click_key(aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY);
    let host_label = mac_a
        .state()
        .peers
        .sidebar_store
        .data
        .hosts
        .iter()
        .find(|h| h.id == host_id)
        .map(|h| h.label.clone())
        .expect("Mac B is listed");
    mac_a.wait_until("Run this chat on menu", |a| a.role("menuitemradio", &host_label).is_some());
    mac_a.click_role("menuitemradio", &host_label);
    wait_both(mac_a, mac_b, "Mac B's project is chosen", |a, _| {
        let tree = a.h.tree().to_string();
        a.h.by_key(aiden_desktop::peers::REMOTE_COMPOSER_KEY).is_some()
            && tree.contains("\"Project on ")
            && tree.contains(": Studio project\"")
    });
    mac_a.send("Plan the release from the laptop");
    wait_both(mac_a, mac_b, "Mac A follows Mac B's reply", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && a.has_text(E2E_ASSISTANT_RESPONSE)
    });
    mac_a.send("And the changelog too");
    wait_both(mac_a, mac_b, "the follow-up's reply arrives", |a, _| {
        a.has_text("And the changelog too") && buttons_named(a, "Fork from here").len() == 2
    });
    host_id
}

/// ts: a listed chat on a Mac that forks offers Fork from here on replies and Edit in fork past the first prompt
#[test]
fn a_remote_chat_is_renamed_forked_edited_in_a_fork_and_deleted_on_its_host_from_this_mac() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let source_id = remote_chat_id(&mac_a);

    // Replies offer Fork from here; only the prompt past the first offers Edit in fork.
    assert_eq!(buttons_named(&mac_a, "Fork from here").len(), 2);
    assert_eq!(buttons_named(&mac_a, "Edit in fork").len(), 1, "the chat's first prompt is not forkable");

    // The composer shows the host's model picker.
    wait_both(&mut mac_a, &mut mac_b, "the host's model picker", |a, _| {
        a.all("button").into_iter().any(|n| n.name().is_some_and(|name| name.starts_with("Model on ")))
    });

    // Rename… saves the new name on Mac B.
    mac_a.click_button("Chat actions");
    mac_a.click_role("menuitem", "Rename…");
    mac_a.wait_until("Rename chat dialog", |a| a.has_text_containing("The new name is saved on "));
    mac_a.h.update(|s, _| s.peers.remote_ui.rename_edit = rune::TextEdit::new("Release plan"));
    mac_a.click_button("Save");
    wait_both(&mut mac_a, &mut mac_b, "Mac B saved the name", |_, b| {
        b.state()
            .services
            .chats
            .get(&source_id)
            .ok()
            .flatten()
            .is_some_and(|c| c.get("title").and_then(aiden_json::Value::as_str) == Some("Release plan"))
    });
    wait_both(&mut mac_a, &mut mac_b, "the header shows the new name", |a, _| {
        a.has_text("Release plan") && !buttons_named(a, "Fork from here").is_empty()
    });

    // Fork from here on the first reply: the fork opens on Mac B with its lineage.
    let fork = buttons_named(&mac_a, "Fork from here").remove(0);
    mac_a.h.click_node(&fork);
    wait_both(&mut mac_a, &mut mac_b, "the fork opens", |a, _| remote_chat_id(a) != source_id);
    let fork_id = remote_chat_id(&mac_a);
    let forked = mac_b.state().services.chats.get(&fork_id).ok().flatten().expect("the fork is a chat on Mac B");
    assert_eq!(
        forked.get("forkedFrom").and_then(|f| f.get("chatId")).and_then(aiden_json::Value::as_str),
        Some(source_id.as_str())
    );
    wait_both(&mut mac_a, &mut mac_b, "the fork's lineage line", |a, _| {
        a.has_text_containing("Forked from “Release plan”")
    });
    assert!(mac_a.has_text("Chat forked"));

    // Edit in fork from the source's second prompt hands the prompt back as the draft.
    // The lineage line opens the source chat.
    mac_a.click_button("Forked from “Release plan”");
    wait_both(&mut mac_a, &mut mac_b, "the source chat again", |a, _| {
        remote_chat_id(a) == source_id && buttons_named(a, "Edit in fork").len() == 1
    });
    // Edit in fork shows on hover; the keyboard reaches it as `chat_fork` does.
    let edit_key = buttons_named(&mac_a, "Edit in fork").remove(0).info.key.clone().expect("Edit in fork key");
    mac_a.h.focus(&edit_key);
    mac_a.h.press("Space");
    wait_both(&mut mac_a, &mut mac_b, "the edit fork opens", |a, _| {
        let id = remote_chat_id(a);
        id != source_id && id != fork_id
    });
    assert_eq!(mac_a.state().composer.edit.text, "And the changelog too");
    assert!(mac_a.has_text("Forked — edit your message and send"));
    let edit_id = remote_chat_id(&mac_a);
    let edit_fork = mac_b.state().services.chats.get(&edit_id).ok().flatten().expect("the edit fork is on Mac B");
    assert_eq!(
        edit_fork.get("forkedFrom").and_then(|f| f.get("position")).and_then(aiden_json::Value::as_str),
        Some("before")
    );

    // Delete… removes the fork on Mac B and leaves its view (once its window has loaded).
    wait_both(&mut mac_a, &mut mac_b, "the edit fork's window", |a, _| {
        a.state().peers.remote_ui.pane.as_ref().is_some_and(|p| p.transcript.revision.is_some())
    });
    mac_a.click_button("Chat actions");
    mac_a.click_role("menuitem", "Delete…");
    mac_a.wait_until("Delete this chat?", |a| a.has_text("Delete this chat?"));
    assert!(mac_a.has_text_containing("will be permanently removed from "));
    mac_a.click_button("Delete");
    wait_both(&mut mac_a, &mut mac_b, "Mac B removed the chat", |_, b| {
        b.state().services.chats.get(&edit_id).ok().flatten().is_none()
    });
    wait_both(&mut mac_a, &mut mac_b, "the pane left the deleted chat", |a, _| {
        !a.state().route().path().contains(&edit_id)
    });
    let words = mac_a.paths().user_data.join(aiden_desktop::composer::drafts::DRAFTS_FILE);
    wait_both(&mut mac_a, &mut mac_b, "the prompt waiting in the fork's box is forgotten", |_, _| {
        !std::fs::read_to_string(&words).unwrap_or_default().contains(&edit_id)
    });

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        drop(std::fs::create_dir_all(&dir));
        mac_a.h.update(|s, tx| {
            aiden_shell::host::SidebarHost::open_remote_chat(s, &host_id, &fork_id, tx);
        });
        wait_both(&mut mac_a, &mut mac_b, "the fork for the shot", |a, _| {
            a.has_text_containing("Forked from")
                && a.has_text(E2E_ASSISTANT_RESPONSE)
                && a.has_text_containing("Aiden E2E")
        });
        mac_a.advance_clock(6_000);
        for (mode, suffix) in
            [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")]
        {
            mac_a.h.update(|s, _| {
                s.appearance.mode = mode;
                s.apply_appearance();
                s.sync();
            });
            mac_a.advance_clock(400);
            mac_a.pump();
            drop(mac_a.h.snap_to(std::path::Path::new(&dir).join(format!("peers-remote-fork-{suffix}.png"))));
        }
    }

    // A source Mac B no longer lists: the lineage says so and cannot open it.
    mac_a.h.update(|s, tx| {
        aiden_shell::host::SidebarHost::open_remote_chat(s, &host_id, &source_id, tx);
    });
    wait_both(&mut mac_a, &mut mac_b, "the source's window", |a, _| {
        remote_chat_id(a) == source_id
            && a.state().peers.remote_ui.pane.as_ref().is_some_and(|p| p.transcript.revision.is_some())
    });
    mac_a.click_button("Chat actions");
    mac_a.click_role("menuitem", "Delete…");
    mac_a.wait_until("Delete this chat?", |a| a.has_text("Delete this chat?"));
    mac_a.click_button("Delete");
    wait_both(&mut mac_a, &mut mac_b, "Mac B removed the source", |_, b| {
        b.state().services.chats.get(&source_id).ok().flatten().is_none()
    });
    mac_a.h.update(|s, tx| {
        aiden_shell::host::SidebarHost::open_remote_chat(s, &host_id, &fork_id, tx);
    });
    wait_both(&mut mac_a, &mut mac_b, "the fork of an unlisted source", |a, _| {
        a.has_text_containing("Forked from another chat")
    });
    assert!(mac_a.starting_with("button", "Forked from").is_none(), "a source the host doesn't list can't be opened");
    assert!(!mac_a.has_text_containing("waiting for its summary"));

    // With older messages above the window, the oldest prompt shown isn't the chat's first, so
    // it offers Edit in fork too. Mac B's fork grows past one window (50 messages).
    for index in 0..25 {
        for (role, content) in [("user", format!("Prompt {index}")), ("assistant", format!("Answer {index}"))] {
            mac_b
                .state()
                .services
                .chats
                .append_message(&fork_id, &aiden_json::json!({ "role": role, "content": content }), Default::default())
                .expect("Mac B saves the message");
        }
    }
    // Opened again, the pane's first window read is Mac B's newest 50 messages.
    mac_a.h.update(|s, _| s.new_chat(None));
    mac_a.pump();
    mac_a.h.update(|s, tx| {
        aiden_shell::host::SidebarHost::open_remote_chat(s, &host_id, &fork_id, tx);
    });
    wait_both(&mut mac_a, &mut mac_b, "the fork's newest window, with older messages above", |a, _| {
        a.has_text("Answer 24") && a.state().peers.remote_ui.pane.as_ref().is_some_and(|p| p.transcript.has_older)
    });
    assert!(!mac_a.has_text("Plan the release from the laptop"), "the chat's first prompt is above the window");
    // Scrolled up to the oldest loaded prompt: it is the first of the window, not of the chat.
    let oldest = mac_a
        .state()
        .peers
        .remote_ui
        .pane
        .as_ref()
        .and_then(|p| p.transcript.messages.iter().find(|m| m.role == aiden_protocol::ChatRole::User))
        .map(|m| m.content.to_string())
        .expect("a loaded prompt");
    assert!(oldest.starts_with("Prompt "), "{oldest}");
    scroll_up_to(&mut mac_a, &mut mac_b, &oldest);
    assert!(mac_a.state().peers.remote_ui.pane.as_ref().is_some_and(|p| p.transcript.has_older));
    assert!(offers_edit_in_fork(&mac_a, &oldest), "{oldest} is not the chat's first prompt");

    // With every message loaded, the chat's first prompt is on screen and does not offer it.
    for _ in 0..10 {
        if mac_a.state().peers.remote_ui.pane.as_ref().is_some_and(|p| !p.transcript.has_older) {
            break;
        }
        let loaded = mac_a.state().peers.remote_ui.pane.as_ref().map_or(0, |p| p.transcript.messages.len());
        scroll_up_until(&mut mac_a, &mut mac_b, "Load older messages", |a| {
            a.button("Load older messages").is_some_and(|button| a.hittable(&button))
        });
        mac_a.click_button("Load older messages");
        wait_both(&mut mac_a, &mut mac_b, "older messages", |a, _| {
            a.state().peers.remote_ui.pane.as_ref().is_some_and(|p| p.transcript.messages.len() > loaded)
        });
    }
    scroll_up_to(&mut mac_a, &mut mac_b, "Plan the release from the laptop");
    assert!(mac_a.button("Load older messages").is_none(), "nothing older is left");
    assert!(!offers_edit_in_fork(&mac_a, "Plan the release from the laptop"), "the host refuses to fork before it");
    scroll_up_to(&mut mac_a, &mut mac_b, "Prompt 0");
    assert!(offers_edit_in_fork(&mac_a, "Prompt 0"));
    let fork_key = buttons_named(&mac_a, "Fork from here").remove(0).info.key.clone().expect("Fork from here key");
    assert!(!states_of(&mac_a, &fork_key).iter().any(|state| state == "disabled"), "a settled reply forks");
}

/// Scrolls the transcript up until `found` holds.
fn scroll_up_until(a: &mut AppHarness, b: &mut AppHarness, what: &str, found: impl Fn(&AppHarness) -> bool) {
    for _ in 0..200 {
        a.pump();
        b.pump();
        if found(a) {
            return;
        }
        a.h.wheel(aiden_feature_transcript::list::SCROLL_KEY, 200.0);
    }
    panic!("scrolled to the top without finding {what}\nMac A tree: {}", a.h.tree());
}

/// Scrolls up until the prompt `text` is drawn, clear of the top bar.
fn scroll_up_to(a: &mut AppHarness, b: &mut AppHarness, text: &str) {
    scroll_up_until(a, b, text, |a| {
        a.all("text").iter().any(|n| n.name() == Some(text) && n.info.rect[1] > 80.0)
            && buttons_named(a, "Fork from here").iter().any(|n| n.info.rect[1] > 80.0)
    });
}

/// Whether the prompt `text` offers "Edit in fork" (its actions sit right below it).
fn offers_edit_in_fork(app: &AppHarness, text: &str) -> bool {
    let prompt = app.all("text").into_iter().find(|n| n.name() == Some(text)).expect("the prompt is drawn");
    let bottom = prompt.info.rect[1] + prompt.info.rect[3];
    buttons_named(app, "Edit in fork").iter().any(|n| (bottom - 1.0..bottom + 48.0).contains(&n.info.rect[1]))
}

/// A live button's AccessKit states, by key.
fn states_of(app: &AppHarness, key: &str) -> Vec<String> {
    let name = app.h.by_key(key).and_then(|n| n.name().map(str::to_owned));
    app.h
        .tree()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n.get("name").and_then(|v| v.as_str()) == name.as_deref())
        .filter_map(|n| n.get("states").and_then(|s| s.as_array()).cloned())
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

/// ts: forking waits while a run on the host is still going
#[test]
fn forking_waits_while_a_run_on_the_host_is_still_going() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    paired_chat(&mut mac_a, &mut mac_b);

    // A run on Mac B that has not finished: every fork offer waits, saying why.
    mac_b.provider.hold_completions();
    mac_a.send("Keep going on the studio");
    wait_both(&mut mac_a, &mut mac_b, "the run is going on Mac B", |a, _| {
        a.has_text("Keep going on the studio")
            && a.is_disabled("button", "Fork from here")
            && !buttons_named(a, "Fork from here").is_empty()
    });
    for fork in buttons_named(&mac_a, "Fork from here") {
        let key = fork.info.key.clone().expect("Fork from here key");
        assert!(states_of(&mac_a, &key).iter().any(|s| s == "disabled"), "{key} waits for the run");
    }
    let key = buttons_named(&mac_a, "Fork from here").remove(0).info.key.clone().expect("Fork from here key");
    mac_a.h.hover(&key);
    let delay = mac_a.h.rt.help_delay;
    mac_a.h.rt.frame(delay + 0.1);
    let tip = mac_a.h.rt.help_tooltip().map(|(text, _)| text.to_owned()).unwrap_or_default();
    assert_eq!(tip, "Finish the current response or approval before forking");

    // Once the reply lands, forking is offered again.
    mac_b.provider.release_completions();
    wait_both(&mut mac_a, &mut mac_b, "the run settles", |a, _| {
        buttons_named(a, "Fork from here").len() == 3 && !a.is_disabled("button", "Fork from here")
    });
}

/// ts: a fork shows where it came from, and a pending summary holds the composer
#[test]
fn a_fork_shows_where_it_came_from_and_a_pending_summary_holds_the_composer() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let source_id = remote_chat_id(&mac_a);

    // Fork with summary… from the first reply's context menu; Mac B's summary is held pending.
    mac_b.provider.hold_completions();
    let reply = mac_a
        .h
        .elements()
        .iter()
        .filter(|e| !e.inert)
        .find(|e| e.text.as_deref().or(e.label.as_deref()) == Some(E2E_ASSISTANT_RESPONSE))
        .map(|e| e.rect)
        .expect("the first reply");
    let (x, y) = (reply[0] + reply[2] / 2.0, reply[1] + reply[3] / 2.0);
    mac_a.h.rt.secondary_down(x, y);
    mac_a.h.rt.secondary_up(x, y);
    mac_a.pump();
    mac_a.wait_until("the fork menu", |a| a.role("menuitem", "Fork with summary…").is_some());
    mac_a.click_role("menuitem", "Fork with summary…");
    mac_a.wait_until("the Fork with summary dialog", |a| {
        a.has_text_containing("Focus the summary on (optional)") && a.button("Fork").is_some()
    });
    mac_a.h.focus(aiden_desktop::chat_copy_export::FORK_SUMMARY_INSTRUCTIONS_KEY);
    mac_a.type_text("the parser");
    mac_a.click_button("Fork");
    wait_both(&mut mac_a, &mut mac_b, "the fork opens", |a, _| remote_chat_id(a) != source_id);
    let fork_id = remote_chat_id(&mac_a);
    let forked = mac_b.state().services.chats.get(&fork_id).ok().flatten().expect("the fork is on Mac B");
    let summary = forked.get("forkedFrom").and_then(|f| f.get("summary")).cloned().expect("a summary on Mac B");
    assert_eq!(summary.get("state").and_then(aiden_json::Value::as_str), Some("pending"), "{summary:?}");
    assert_eq!(summary.get("instructions").and_then(aiden_json::Value::as_str), Some("the parser"));
    wait_both(&mut mac_a, &mut mac_b, "the fork summarizing", |a, _| {
        a.has_text_containing("Summarizing the original chat…")
    });
    // The pending summary card follows the reply the fork was made after.
    let tree = mac_a.h.tree().to_string();
    let card = tree.find("Summarizing the original chat…").expect("the pending summary card");
    let after = tree.find(E2E_ASSISTANT_RESPONSE).expect("the reply the fork follows");
    assert!(card > after, "the pending summary sits after the message it summarizes up to");

    // The source opens from the lineage row; the pending summary holds the composer's Send.
    wait_both(&mut mac_a, &mut mac_b, "the lineage row", |a, _| a.starting_with("button", "Forked from “").is_some());
    assert!(mac_a.has_text_containing("This fork is waiting for its summary."));
    mac_a.h.focus("composer-input");
    mac_a.type_text("Next step");
    assert!(mac_a.is_disabled("button", "Send message"), "a pending summary holds Send");

    // Mac B settles the summary once its model answers.
    mac_b.provider.release_completions();
    wait_both(&mut mac_a, &mut mac_b, "Mac B writes the summary", |_, b| {
        b.state()
            .services
            .chats
            .get(&fork_id)
            .ok()
            .flatten()
            .and_then(|c| c.get("forkedFrom").and_then(|f| f.get("summary")).and_then(|s| s.get("state")).cloned())
            .and_then(|s| s.as_str().map(str::to_owned))
            .as_deref()
            == Some("ready")
    });
    // Mac B's settled summary moves its feed row on Mac A (`revision` follows the host's chat).
    let settled_revision = mac_b
        .state()
        .services
        .chats
        .get(&fork_id)
        .ok()
        .flatten()
        .and_then(|c| c.get("summaryRevision").and_then(aiden_json::Value::as_str).map(str::to_owned))
        .expect("the settled fork's revision on Mac B");
    wait_both(&mut mac_a, &mut mac_b, "Mac A's feed row moves", |a, _| {
        a.state()
            .peers
            .manager
            .feed_snapshot(&host_id)
            .ok()
            .flatten()
            .and_then(|feed| {
                feed.summaries.into_iter().find(|row| row.get("id").and_then(|v| v.as_str()) == Some(fork_id.as_str()))
            })
            .and_then(|row| row.get("revision").and_then(|v| v.as_str()).map(str::to_owned))
            .as_deref()
            == Some(settled_revision.as_str())
    });
    // Mac B's settled summary moves its feed row: Mac A's pane reads the ready summary and
    // offers Send again. The pending card and the hold message go together, in the same frame
    // (`remote-chat-view.tsx:868`).
    wait_both(&mut mac_a, &mut mac_b, "Mac A reads the settled summary", |a, _| {
        let pending = a.has_text_containing("Summarizing the original chat…");
        assert_eq!(a.has_text_containing("This fork is waiting for its summary."), pending, "card and hold agree");
        !pending && a.has_text_containing(aiden_feature_transcript::fork_summary::FORK_SUMMARY_TITLE)
    });
    assert!(!mac_a.has_text_containing("This fork is waiting for its summary."), "the composer is no longer held");
    assert!(!mac_a.is_disabled("button", "Send message"), "a ready summary releases Send");
}
