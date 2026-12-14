//! port-of: renderer/main/remote-chat-images.test.tsx

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_peer::hosts::host_chat_adapter::{HostChatError, PeerAttachmentContent};
use aiden_peer::hosts::remote_chat_mapper::map_remote_message;
use aiden_peer::hosts::remote_images::{
    ExpectedRemoteImage, REMOTE_IMAGE_READS_PER_HOST, RemoteImageLoader, accept_remote_image, with_remote_image_data,
};
use aiden_protocol::{AgentStep, Attachment, AttachmentKind, ChatMessage, ChatRole};
use base64::Engine as _;
use serde_json::json;

const PIXEL_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn pixel_bytes() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(PIXEL_B64).unwrap()
}

fn image_attachment(id: &str, name: &str, size: f64) -> Attachment {
    Attachment {
        id: id.to_owned(),
        name: name.into(),
        mime_type: "image/png".to_owned(),
        kind: AttachmentKind::Image,
        size,
        text: None,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        extra: Default::default(),
    }
}

fn msg(id: &str, role: ChatRole, content: &str, created_at: f64, atts: Vec<Attachment>) -> ChatMessage {
    ChatMessage {
        id: id.to_owned(),
        role,
        content: content.into(),
        created_at,
        reasoning: None,
        attachments: Some(atts),
        timeline: None,
        model: None,
        provider_failure: None,
        skill: None,
        hook_blocked: None,
        turn_stats: None,
        extra: Default::default(),
    }
}

fn two_images() -> Vec<ChatMessage> {
    let size = pixel_bytes().len() as f64;
    vec![
        msg("m1", ChatRole::User, "Here is the mockup", 1.0, vec![image_attachment("att-1", "mockup.png", size)]),
        msg(
            "m2",
            ChatRole::Assistant,
            "I drew a cleaner version",
            2.0,
            vec![image_attachment("att-2", "cleaner.png", size)],
        ),
    ]
}

/// ts: images in another Mac's chat draw here once their bytes are read from that Mac
#[tokio::test]
async fn images_in_another_macs_chat_draw_here_once_their_bytes_are_read_from_that_mac() {
    let msgs = two_images();
    let loader = RemoteImageLoader::new();
    let reads = Arc::new(Mutex::new(Vec::<String>::new()));
    let bytes = pixel_bytes();
    let mut loaded = BTreeMap::new();
    for m in &msgs {
        for att in m.attachments.as_deref().unwrap_or(&[]) {
            let reads_c = Arc::clone(&reads);
            let bytes_c = bytes.clone();
            let expected = ExpectedRemoteImage { id: att.id.clone(), mime_type: att.mime_type.clone(), size: att.size };
            if let Ok(b64) = loader
                .load_one("host-b", &expected, move |id| {
                    let reads_c = Arc::clone(&reads_c);
                    let bytes_c = bytes_c.clone();
                    async move {
                        reads_c.lock().unwrap().push(id);
                        Ok(PeerAttachmentContent { mime_type: "image/png".into(), bytes: bytes_c })
                    }
                })
                .await
            {
                loaded.insert(att.id.clone(), b64);
            }
        }
    }
    let hydrated = with_remote_image_data(&msgs, &loaded);
    assert_eq!(hydrated[0].attachments.as_ref().unwrap()[0].data.as_deref(), Some(PIXEL_B64));
    assert_eq!(hydrated[1].attachments.as_ref().unwrap()[0].data.as_deref(), Some(PIXEL_B64));
    let mut r = reads.lock().unwrap().clone();
    r.sort();
    assert_eq!(r, vec!["att-1", "att-2"]);
}

/// ts: an image the other Mac cannot hand over, or hands over changed, stays a named file
#[tokio::test]
async fn an_image_the_other_mac_cannot_hand_over_or_hands_over_changed_stays_a_named_file() {
    let msgs = two_images();
    let bytes = pixel_bytes();
    let loader = RemoteImageLoader::new();
    let mut loaded = BTreeMap::new();

    let exp1 = ExpectedRemoteImage { id: "att-1".into(), mime_type: "image/png".into(), size: bytes.len() as f64 };
    let res1 = loader
        .load_one("host-b", &exp1, |_| async {
            Err(HostChatError {
                code: "not_found".into(),
                message: "This attachment is unavailable.".into(),
                status: Some(404),
                remote_code: Some("not_found".into()),
                retryable: Some(false),
            })
        })
        .await;
    assert!(res1.is_err());

    let truncated = PeerAttachmentContent { mime_type: "image/png".into(), bytes: bytes[1..].to_vec() };
    assert!(accept_remote_image("image/png", bytes.len() as f64, &truncated).is_none());
    let exp2 = ExpectedRemoteImage { id: "att-2".into(), mime_type: "image/png".into(), size: bytes.len() as f64 };
    let res2 = loader
        .load_one("host-b", &exp2, move |_| {
            let truncated = truncated.clone();
            async move { Ok(truncated) }
        })
        .await;
    assert!(res2.is_err());
    if let Ok(d) = res1 {
        loaded.insert("att-1".to_owned(), d);
    }
    if let Ok(d) = res2 {
        loaded.insert("att-2".to_owned(), d);
    }
    let hydrated = with_remote_image_data(&msgs, &loaded);
    assert_eq!(hydrated[0].attachments.as_ref().unwrap()[0].name.as_str(), "mockup.png");
    assert!(hydrated[0].attachments.as_ref().unwrap()[0].data.is_none());
    assert_eq!(hydrated[1].attachments.as_ref().unwrap()[0].name.as_str(), "cleaner.png");
    assert!(hydrated[1].attachments.as_ref().unwrap()[0].data.is_none());
}

/// ts: a paired Mac's generated image appears beneath its step and before the explanation
#[test]
fn a_paired_macs_generated_image_appears_beneath_its_step_and_before_the_explanation() {
    let bytes = pixel_bytes();
    let message = map_remote_message(&json!({
        "id": "generated-reply",
        "role": "assistant",
        "text": "Explanation after the generated image.",
        "createdAt": "2026-11-02T00:00:00Z",
        "attachments": [{
            "id": "generated-photo",
            "name": "Generated.png",
            "mimeType": "image/png",
            "kind": "image",
            "size": bytes.len(),
            "toolCallId": "call-1",
        }],
        "timeline": {
            "version": 3,
            "generationId": "generation-image",
            "status": "completed",
            "startedAt": 1,
            "finishedAt": 2,
            "steps": [{
                "id": "tool-1",
                "order": 0,
                "kind": "tool",
                "toolCallId": "call-1",
                "toolName": "generate_image",
                "label": "Generate image",
                "status": "completed",
                "startedAt": 1,
                "updatedAt": 2,
                "finishedAt": 2,
                "contentOffset": 0,
            }],
        },
    }))
    .unwrap();
    assert_eq!(
        message.extra["imagePlacements"],
        aiden_json::json!([{ "attachmentId": "generated-photo", "toolCallId": "call-1" }])
    );
    let loaded = BTreeMap::from([("generated-photo".to_owned(), PIXEL_B64.to_owned())]);
    let hydrated = with_remote_image_data(&[message], &loaded);
    assert_eq!(hydrated[0].attachments.as_ref().unwrap()[0].data.as_deref(), Some(PIXEL_B64));
    match &hydrated[0].timeline.as_ref().unwrap().steps[0] {
        AgentStep::Tool(t) => assert_eq!(t.content_offset, Some(0.0)),
        other => panic!("expected tool step, got {other:?}"),
    }
}

/// ts: a chat full of pictures reads them from the other Mac a few at a time, so the host never refuses one
#[tokio::test]
async fn a_chat_full_of_pictures_reads_them_from_the_other_mac_a_few_at_a_time_so_the_host_never_refuses_one() {
    let bytes = pixel_bytes();
    let loader = RemoteImageLoader::new();
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for i in 0..8usize {
        let loader = Arc::clone(&loader);
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        let reads = Arc::clone(&reads);
        let bytes = bytes.clone();
        handles.push(tokio::spawn(async move {
            let exp = ExpectedRemoteImage {
                id: format!("shot-{i}"),
                mime_type: "image/png".into(),
                size: bytes.len() as f64,
            };
            loader
                .load_one("host-b", &exp, move |_| {
                    let active = Arc::clone(&active);
                    let peak = Arc::clone(&peak);
                    let reads = Arc::clone(&reads);
                    let bytes = bytes.clone();
                    async move {
                        reads.fetch_add(1, Ordering::SeqCst);
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(PeerAttachmentContent { mime_type: "image/png".into(), bytes })
                    }
                })
                .await
        }));
    }
    for h in handles {
        assert_eq!(h.await.unwrap().unwrap(), PIXEL_B64);
    }
    assert_eq!(reads.load(Ordering::SeqCst), 8);
    assert!(peak.load(Ordering::SeqCst) <= REMOTE_IMAGE_READS_PER_HOST);
}
