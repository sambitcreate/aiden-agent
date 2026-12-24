//! port-of: renderer/main/remote-chat-images.test.tsx
//!
//! Pictures in another Mac's chat, through the app: Mac A starts a chat on Mac B with a pasted
//! picture (uploaded to Mac B), then Mac A's remote chat pane reads the picture's bytes back from
//! Mac B (`RemoteImageLoader`, `peer:attachment-content`) and draws it. Two real desktop apps on
//! loopback; never the real network or Keychain.

use aiden_chats::AppendMeta;
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_fake_provider::E2E_ASSISTANT_RESPONSE;
use aiden_json::{Value, json};

use super::peers_remote_new_chat::{PASTED, launch, new_chat_on_mac_b, png_bytes, snap_pair, wait_both};

/// The 1×1 PNG the TS cases use.
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn pixel_len() -> usize {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(PIXEL).expect("PIXEL is base64").len()
}

/// A picture Mac B stores in the message itself (`data`), as a chat saved before content storage.
fn stored_picture(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "mimeType": "image/png", "kind": "image", "size": pixel_len(), "data": PIXEL })
}

/// Pairs the Macs, starts a chat on Mac B from Mac A, and returns `(host id, chat id)`.
fn chat_on_mac_b(mac_a: &mut AppHarness, mac_b: &mut AppHarness) -> (String, String) {
    let (host_id, _) = new_chat_on_mac_b(mac_a, mac_b);
    mac_a.send("Here is the mockup");
    wait_both(mac_a, mac_b, "the chat runs on Mac B", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && a.has_text(E2E_ASSISTANT_RESPONSE)
    });
    (host_id, open_chat_id(mac_a))
}

fn open_chat_id(app: &AppHarness) -> String {
    app.state().route().path().rsplit('/').next().unwrap_or_default().to_owned()
}

/// Mac B saves `message` into its chat, as its own run does with a reply's pictures. Waits
/// first for Mac B's run in the chat to settle, so the two writes never race.
fn mac_b_appends(mac_b: &mut AppHarness, chat_id: &str, message: Value) {
    mac_b.wait_until("Mac B's run settles", |b| !b.state().turns.live.contains_key(chat_id));
    mac_b
        .state()
        .services
        .chats
        .append_message(chat_id, &message, AppendMeta::default())
        .expect("Mac B saves the message");
    mac_b.pump();
}

/// Mac A leaves the chat and opens it again from its host, so the pane's first window read
/// carries what Mac B saved meanwhile (an open pane re-reads after a run it observes, not
/// after a bare write on the host).
fn reopen(mac_a: &mut AppHarness, mac_b: &mut AppHarness, host_id: &str, chat_id: &str) {
    mac_a.h.update(|s, _| s.new_chat(None));
    mac_a.pump();
    let (host, chat) = (host_id.to_owned(), chat_id.to_owned());
    mac_a.h.update(move |s, tx| {
        aiden_shell::host::SidebarHost::open_remote_chat(s, &host, &chat, tx);
    });
    wait_both(mac_a, mac_b, "the chat opens again", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && open_chat_id(a) == chat_id
    });
}

fn tree_position(app: &AppHarness, needle: &str) -> Option<usize> {
    app.h.tree().to_string().find(needle)
}

/// ts: images in another Mac's chat draw here once their bytes are read from that Mac
#[test]
fn images_in_another_macs_chat_draw_here_once_their_bytes_are_read_from_that_mac() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let (host_id, _) = new_chat_on_mac_b(&mut mac_a, &mut mac_b);

    mac_a.h.focus("composer-input");
    let image = rune::ClipboardImage::from_png(png_bytes()).expect("a PNG clipboard image");
    mac_a.h.rt.paste_content(rune::ClipboardContent::new("").with_image(image));
    mac_a.wait_until("the pasted picture", |a| a.button(&format!("Remove {PASTED}")).is_some());
    mac_a.send("What does this mockup show?");
    wait_both(&mut mac_a, &mut mac_b, "the chat runs on Mac B", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && a.has_text(E2E_ASSISTANT_RESPONSE)
    });

    // The transcript lists the picture by id; its bytes are read from Mac B, then it draws.
    wait_both(&mut mac_a, &mut mac_b, "the picture read from Mac B", |a, _| {
        a.button(&format!("Open {PASTED} preview")).is_some()
    });
    // The sent picture opens here; Save and Copy read chats this Mac stores, so they are not offered.
    assert!(mac_a.button(&format!("Open {PASTED} preview")).is_some());

    // A reply's picture (Mac B's run saved it with the reply) is read from Mac B too, and Expand opens it.
    let chat_id = open_chat_id(&mac_a);
    mac_b_appends(
        &mut mac_b,
        &chat_id,
        json!({ "role": "assistant", "content": "I drew a cleaner version", "attachments": [stored_picture("att-2", "cleaner.png")] }),
    );
    reopen(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the reply's picture read from Mac B", |a, _| {
        a.button("Open cleaner.png preview").is_some()
    });
    assert!(mac_a.role("image", "cleaner.png").is_some());
    assert!(mac_a.button("Expand").is_some(), "Expand opens the reply's picture here");
    assert!(mac_a.button("Save").is_none(), "no Save on another Mac's image");
    assert!(mac_a.button("Copy").is_none(), "no Copy on another Mac's image");
    assert_eq!(mac_a.state().peers.remote_ui.image_reads().0, 2, "each picture is read from Mac B once");
    snap_pair(&mut mac_a, "peers-remote-chat-images");
}

/// rust-only: a turn that another device starts saves its visuals with the reply, as the window's own
/// turns do (`persistAssistant` serves both, main/services/llm-client.ts). Left staged, they would
/// block the chat's next message or land in the next reply.
#[test]
fn visuals_from_a_turn_another_mac_started_are_saved_with_its_reply() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let (_, chat_id) = chat_on_mac_b(&mut mac_a, &mut mac_b);

    let prompt = "Show my plan and the weekly total";
    let args = |fields: Value| fields.as_object().cloned().expect("arguments");
    let markup = r#"<Visual title="Plan"><Stat label="Price" value={12} format="currency" /></Visual>"#;
    let scenario = mac_b
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                ScriptedCall {
                    name: "render_ui".to_owned(),
                    arguments: args(json!({ "title": "Plan", "markup": markup })),
                },
                ScriptedCall {
                    name: "render_artifact".to_owned(),
                    arguments: args(json!({ "title": "Weekly total", "html": "<p>1,460 users</p>" })),
                },
            ],
            final_text: "Here are both.".to_owned(),
        })
        .expect("script Mac B's model");
    mac_a.send(prompt);
    wait_both(&mut mac_a, &mut mac_b, "the reply", |a, _| a.has_text("Here are both."));
    assert_eq!(scenario.state().error, None);
    assert_eq!(scenario.state().issued_tool_names, ["render_ui", "render_artifact"]);

    let chat = mac_b.state().services.chats.get(&chat_id).unwrap().expect("the chat on Mac B");
    let reply = chat.get("messages").and_then(Value::as_array).and_then(|all| all.last()).cloned().expect("the reply");
    let count = |key: &str| reply.get(key).and_then(Value::as_array).map_or(0, |items| items.len());
    assert_eq!((count("uiVisuals"), count("htmlArtifacts"), count("htmlArtifactPlacements")), (1, 1, 1), "{reply:?}");
    let pages = std::sync::Arc::clone(mac_b.state().services.extensions.generative_ui_artifacts());
    wait_both(&mut mac_a, &mut mac_b, "nothing stays staged on Mac B", |_, _| !pages.has_pending(&chat_id).unwrap());
    assert!(!aiden_desktop::turns::recovery::image_recovery_state(mac_b.state(), &chat_id).pending);
}

/// ts: an image the other Mac cannot hand over, or hands over changed, stays a named file
#[test]
fn an_image_the_other_mac_cannot_hand_over_or_hands_over_changed_stays_a_named_file() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let (host_id, chat_id) = chat_on_mac_b(&mut mac_a, &mut mac_b);

    // mockup.png points at content Mac B no longer has; cleaner.png's bytes are not the PNG its
    // listing names. Mac B refuses both reads, so both stay named files here.
    mac_b_appends(
        &mut mac_b,
        &chat_id,
        json!({
            "role": "assistant",
            "content": "Two pictures",
            "attachments": [
                { "id": "att-1", "name": "mockup.png", "mimeType": "image/png", "kind": "image", "size": 68, "sha256": "0".repeat(64) },
                { "id": "att-2", "name": "cleaner.png", "mimeType": "image/jpeg", "kind": "image", "size": pixel_len(), "data": PIXEL },
            ],
        }),
    );
    reopen(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "both reads come back from Mac B", |a, _| {
        a.has_text("mockup.png") && a.has_text("cleaner.png") && a.state().peers.remote_ui.image_reads().0 >= 2
    });
    // Let the refused reads settle and the pane re-project.
    for _ in 0..40 {
        mac_a.pump();
        mac_b.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    assert!(mac_a.has_text("mockup.png"));
    assert!(mac_a.has_text("cleaner.png"));
    assert!(mac_a.role("image", "mockup.png").is_none(), "no picture for an unreadable image");
    assert!(mac_a.role("image", "cleaner.png").is_none(), "no picture for bytes that differ from the listing");
}

/// ts: a paired Mac's generated image appears beneath its step and before the explanation
#[test]
fn a_paired_macs_generated_image_appears_beneath_its_step_and_before_the_explanation() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let (host_id, chat_id) = chat_on_mac_b(&mut mac_a, &mut mac_b);

    let explanation = "Explanation after the generated image.";
    mac_b_appends(
        &mut mac_b,
        &chat_id,
        json!({
            "role": "assistant",
            "content": explanation,
            "attachments": [stored_picture("generated-photo", "Generated.png")],
            "imagePlacements": [{ "attachmentId": "generated-photo", "toolCallId": "call-1" }],
            "timeline": {
                "version": 3, "generationId": "generation-image", "status": "completed", "startedAt": 1, "finishedAt": 2,
                "steps": [{
                    "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "generate_image",
                    "label": "Generate image", "status": "completed", "startedAt": 1, "updatedAt": 2, "finishedAt": 2,
                    "contentOffset": 0,
                }],
            },
        }),
    );
    reopen(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the generated picture read from Mac B", |a, _| {
        a.button("Open Generated.png preview").is_some() && a.has_text(explanation)
    });
    let photo = tree_position(&mac_a, "\"name\":\"Generated.png\"").expect("the picture");
    let prose = tree_position(&mac_a, explanation).expect("the explanation");
    assert!(photo < prose, "the generated image precedes the prose written after its call");
}

/// ts: a chat full of pictures reads them from the other Mac a few at a time, so the host never refuses one
#[test]
fn a_chat_full_of_pictures_reads_them_from_the_other_mac_a_few_at_a_time() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let (host_id, chat_id) = chat_on_mac_b(&mut mac_a, &mut mac_b);

    for index in 0..8 {
        mac_b_appends(
            &mut mac_b,
            &chat_id,
            json!({
                "role": "assistant",
                "content": format!("Screen {index}"),
                "attachments": [stored_picture(&format!("shot-{index}"), &format!("screen-{index}.png"))],
            }),
        );
    }
    reopen(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "all eight pictures read from Mac B", |a, _| {
        (0..8).all(|index| a.button(&format!("Open screen-{index}.png preview")).is_some())
    });
    let (sent, most_at_once) = mac_a.state().peers.remote_ui.image_reads();
    assert_eq!(sent, 8, "each picture is read once");
    // The host takes 8 requests from a Mac at once; pictures leave room for sends and approvals.
    assert!(most_at_once <= 3, "read {most_at_once} at once");
}
