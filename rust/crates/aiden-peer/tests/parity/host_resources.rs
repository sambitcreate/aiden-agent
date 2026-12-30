//! port-of: renderer/lib/hosts/host-resources.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_peer::hosts::host_chat_adapter::HostChatAttachmentUpload;
use aiden_peer::hosts::host_resources::{
    HostModelChoice, default_host_model, find_host_model, find_offered_host_model, map_host_browser_page,
    map_host_created_chat, map_host_model_catalog,
};
use aiden_peer::hosts::remote_attachments::{
    DecodedImage, prepare_remote_attachment_uploads, remote_attachment_uploads,
};
use aiden_protocol::{Attachment, AttachmentKind, Extra};
use aiden_shared::attachment_contract::{MAX_ATTACHMENT_INLINE_BYTES, MAX_INLINE_IMAGE_BYTES};
use base64::Engine as _;
use serde_json::json;

fn catalog_json() -> serde_json::Value {
    json!({
        "providers": [
            {
                "id": "acme",
                "label": "Acme",
                "models": [
                    { "id": "old", "label": "Old", "supportsImages": false, "hidden": true },
                    { "id": "fast", "label": "Fast", "supportsImages": true },
                ],
            },
            { "id": "empty", "label": "Only hidden", "models": [{ "id": "x", "label": "X", "supportsImages": false, "hidden": true }] },
            { "id": "zen", "label": "Zen", "models": [{ "id": "calm", "label": "Calm", "supportsImages": false }] },
        ],
        "defaults": { "providerId": "zen", "modelId": "calm" },
    })
}

fn choice(provider: &str, model: &str) -> HostModelChoice {
    HostModelChoice { provider_id: provider.to_owned(), model_id: model.to_owned() }
}

/// ts: a host's model catalog offers only models it allows for new chats, and keeps hidden ones for chats already on them
#[test]
fn a_hosts_model_catalog_offers_only_models_it_allows_for_new_chats_and_keeps_hidden_ones_for_chats_already_on_them() {
    let mapped = map_host_model_catalog(&catalog_json());
    assert_eq!(
        find_offered_host_model(Some(&mapped), Some(&choice("acme", "fast"))).map(|m| m.supports_images),
        Some(true)
    );
    assert_eq!(find_offered_host_model(Some(&mapped), Some(&choice("acme", "old"))), None);
    assert_eq!(find_offered_host_model(Some(&mapped), Some(&choice("empty", "x"))), None);
    assert_eq!(find_host_model(Some(&mapped), Some(&choice("acme", "old"))).map(|m| m.label.as_str()), Some("Old"));
}

/// ts: a host model carries the effort levels the host runs it at
#[test]
fn a_host_model_carries_the_effort_levels_the_host_runs_it_at() {
    let mapped = map_host_model_catalog(&json!({
        "providers": [{
            "id": "acme",
            "label": "Acme",
            "models": [
                {
                    "id": "deep",
                    "label": "Deep",
                    "supportsImages": false,
                    "thinkingLevels": ["low", "high", "bogus"],
                    "defaultThinkingLevel": "high",
                    "thinkingCanDisable": false,
                },
                { "id": "plain", "label": "Plain", "supportsImages": false, "defaultThinkingLevel": "high" },
            ],
        }],
        "defaults": {},
    }));
    let deep = find_host_model(Some(&mapped), Some(&choice("acme", "deep"))).unwrap();
    assert_eq!(deep.thinking_levels, vec!["low", "high"]);
    assert_eq!(deep.default_thinking_level.as_deref(), Some("high"));
    assert!(!deep.thinking_can_disable);
    let plain = find_host_model(Some(&mapped), Some(&choice("acme", "plain"))).unwrap();
    assert!(plain.thinking_levels.is_empty());
    assert_eq!(plain.default_thinking_level, None);
}

/// ts: the host default is preselected only while the host still offers it
#[test]
fn the_host_default_is_preselected_only_while_the_host_still_offers_it() {
    assert_eq!(default_host_model(Some(&map_host_model_catalog(&catalog_json()))), Some(choice("zen", "calm")));
    let mut hidden_default = catalog_json();
    hidden_default["defaults"] = json!({ "providerId": "acme", "modelId": "old" });
    assert_eq!(default_host_model(Some(&map_host_model_catalog(&hidden_default))), Some(choice("acme", "fast")));
    assert_eq!(default_host_model(Some(&map_host_model_catalog(&json!({ "providers": [], "defaults": {} })))), None);
}

/// Unlike main (host-resources.ts:152-190), a provider the host names is never exchanged for another one.
#[test]
fn a_named_default_provider_that_cannot_answer_is_no_reason_to_take_another() {
    let default_of = |defaults: serde_json::Value| {
        let mut catalog = catalog_json();
        catalog["defaults"] = defaults;
        default_host_model(Some(&map_host_model_catalog(&catalog)))
    };
    assert_eq!(default_of(json!({ "providerId": "gone" })), None);
    assert_eq!(default_of(json!({ "providerId": "gone", "modelId": "calm" })), None);
    assert_eq!(default_of(json!({ "providerId": "empty", "modelId": "x" })), None);
    assert_eq!(default_of(json!({ "providerId": "zen" })), Some(choice("zen", "calm")));
    assert_eq!(default_of(json!({})), Some(choice("acme", "fast")), "nothing was chosen there");
}

/// ts: browser pages keep the host's opaque locations and refuse an entry without one
#[test]
fn browser_pages_keep_the_hosts_opaque_locations_and_refuse_an_entry_without_one() {
    let page = map_host_browser_page(&json!({
        "rootId": "home",
        "label": "Projects",
        "breadcrumbs": [{ "label": "Home", "location": "loc_home" }],
        "entries": [{ "id": "e1", "name": "site", "location": "loc_site" }],
        "nextCursor": "cur_2",
    }))
    .unwrap();
    assert_eq!(page.entries[0].location, "loc_site");
    assert_eq!(page.next_cursor.as_deref(), Some("cur_2"));
    assert!(
        map_host_browser_page(&json!({
            "rootId": "home",
            "breadcrumbs": [],
            "entries": [{ "id": "e1", "name": "site" }],
        }))
        .is_err()
    );
}

/// ts: a created chat must name its project on the host
#[test]
fn a_created_chat_must_name_its_project_on_the_host() {
    let created = map_host_created_chat(&json!({ "id": "c1", "workspaceId": "w1", "title": "New" })).unwrap();
    assert_eq!(created.id, "c1");
    assert_eq!(created.workspace_id, "w1");
    assert!(map_host_created_chat(&json!({ "id": "c1" })).is_err());
}

fn text_att(name: &str, mime: &str, text: &str) -> Attachment {
    Attachment {
        id: name.to_owned(),
        name: name.into(),
        mime_type: mime.to_owned(),
        kind: AttachmentKind::Text,
        size: text.len() as f64,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: Some(text.into()),
        extra: Extra::default(),
    }
}

fn img_att(name: &str, mime: &str, data: &str, size: usize) -> Attachment {
    Attachment {
        id: name.to_owned(),
        name: name.into(),
        mime_type: mime.to_owned(),
        kind: AttachmentKind::Image,
        size: size as f64,
        data: Some(data.to_owned()),
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: None,
        extra: Extra::default(),
    }
}

/// ts: attachments become uploads the host accepts
#[test]
fn attachments_become_uploads_the_host_accepts() {
    let uploads = remote_attachment_uploads(&[
        text_att("../secret/plan.md", "text/markdown", "# Notes"),
        text_att("build.sh", "application/x-sh", "echo hi"),
        img_att("shot.PNG", "image/PNG", "iVBORw0KGgo=", 9),
    ])
    .unwrap();
    assert_eq!(
        uploads,
        vec![
            HostChatAttachmentUpload::Text {
                name: ".._secret_plan.md".to_owned(),
                mime_type: "text/markdown".to_owned(),
                text: "# Notes".to_owned(),
            },
            HostChatAttachmentUpload::Text {
                name: "build.sh".to_owned(),
                mime_type: "text/plain".to_owned(),
                text: "echo hi".to_owned(),
            },
            HostChatAttachmentUpload::Image {
                name: "shot.PNG".to_owned(),
                mime_type: "image/png".to_owned(),
                data: "iVBORw0KGgo=".to_owned(),
            },
        ]
    );
    let long = remote_attachment_uploads(&[text_att("notes.md", "text/markdown", &"x".repeat(100_005))]).unwrap();
    match &long[0] {
        HostChatAttachmentUpload::Text { text, .. } => assert_eq!(text.len(), 100_000),
        _ => panic!("expected text upload"),
    }
}

/// ts: attachments the host would refuse are explained before anything is uploaded
#[test]
fn attachments_the_host_would_refuse_are_explained_before_anything_is_uploaded() {
    assert!(remote_attachment_uploads(&[img_att("a.gif", "image/gif", "R0lG", 4)]).is_err());
    assert!(
        remote_attachment_uploads(&[img_att("big.png", "image/png", "x", (MAX_INLINE_IMAGE_BYTES as usize) + 1)])
            .is_err()
    );
    let pdf = Attachment { kind: AttachmentKind::Document, ..img_att("plan.pdf", "application/pdf", "JVBERi0=", 5) };
    assert_eq!(
        remote_attachment_uploads(&[pdf]).unwrap_err().0,
        "plan.pdf can't be sent to another computer. It takes photos and text files."
    );
    let eleven: Vec<_> = (0..11).map(|_| text_att("notes.md", "text/markdown", "# Notes")).collect();
    assert!(remote_attachment_uploads(&eleven).is_err());
}

struct FakeDecodedImage {
    width: u32,
    height: u32,
    png_bpp: f64,
    jpeg_bpp: f64,
}

impl DecodedImage for FakeDecodedImage {
    fn width(&self) -> u32 {
        self.width
    }
    fn height(&self) -> u32 {
        self.height
    }
    fn encode(&mut self, width: u32, height: u32, mime_type: &str) -> Option<Vec<u8>> {
        let bpp = if mime_type == "image/png" { self.png_bpp } else { self.jpeg_bpp };
        Some(vec![0u8; ((width as f64) * (height as f64) * bpp).ceil() as usize])
    }
}

type TestDecoder = Box<dyn FnMut(&[u8], &str) -> Option<Box<dyn DecodedImage>>>;

fn fake_decoder(size: Option<(u32, u32)>, png_bpp: f64, jpeg_bpp: f64) -> (TestDecoder, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let count_c = Arc::clone(&count);
    let decoder: TestDecoder = Box::new(move |_bytes, _mime| {
        count_c.fetch_add(1, Ordering::SeqCst);
        size.map(|(width, height)| {
            Box::new(FakeDecodedImage { width, height, png_bpp, jpeg_bpp }) as Box<dyn DecodedImage>
        })
    });
    (decoder, count)
}

fn pixels(kb: usize) -> String {
    base64::engine::general_purpose::STANDARD.encode(vec![b'x'; kb * 1024])
}

fn decoded_len(b64: &str) -> usize {
    base64::engine::general_purpose::STANDARD.decode(b64).unwrap().len()
}

/// ts: images another Mac would refuse are redrawn as PNG or JPEG before they are sent
#[test]
fn images_another_mac_would_refuse_are_redrawn_as_png_or_jpeg_before_they_are_sent() {
    let (decode, _) = fake_decoder(Some((40, 30)), 4.0, 1.0);
    let uploads = prepare_remote_attachment_uploads(
        &[
            img_att("wave.gif", "image/gif", &pixels(1), 1024),
            img_att("scan.bmp", "image/bmp", &pixels(1), 1024),
            img_att("shot.png", "image/png", "iVBORw0KGgo=", 8),
        ],
        decode,
    )
    .unwrap();
    assert_eq!(uploads.len(), 3);
    match &uploads[0] {
        HostChatAttachmentUpload::Image { name, mime_type, data } => {
            assert_eq!(name, "wave.png");
            assert_eq!(mime_type, "image/png");
            assert_eq!(decoded_len(data), 40 * 30 * 4);
        }
        _ => panic!("expected image"),
    }
    match &uploads[1] {
        HostChatAttachmentUpload::Image { name, mime_type, data } => {
            assert_eq!(name, "scan.png");
            assert_eq!(mime_type, "image/png");
            assert_eq!(decoded_len(data), 40 * 30 * 4);
        }
        _ => panic!("expected image"),
    }
    assert_eq!(
        uploads[2],
        HostChatAttachmentUpload::Image {
            name: "shot.png".to_owned(),
            mime_type: "image/png".to_owned(),
            data: "iVBORw0KGgo=".to_owned(),
        }
    );
}

/// ts: a picture too large for another Mac is sent at the largest size that fits, as a JPEG when no PNG of that size fits
#[test]
fn a_picture_too_large_for_another_mac_is_sent_at_the_largest_size_that_fits_as_a_jpeg_when_no_png_of_that_size_fits() {
    let (decode, _) = fake_decoder(Some((3000, 2000)), 4.0, 2.0);
    let uploads =
        prepare_remote_attachment_uploads(&[img_att("board.webp", "image/webp", &pixels(4), 4096)], decode).unwrap();
    match &uploads[0] {
        HostChatAttachmentUpload::Image { name, mime_type, data } => {
            assert_eq!(mime_type, "image/jpeg");
            assert_eq!(name, "board.jpg");
            assert_eq!(decoded_len(data), 2250 * 1500 * 2);
        }
        _ => panic!("expected image"),
    }
}

/// ts: pictures that grow when redrawn still go together within the host's limit for one message
#[test]
fn pictures_that_grow_when_redrawn_still_go_together_within_the_hosts_limit_for_one_message() {
    let (decode, _) = fake_decoder(Some((1024, 1536)), 4.0, 1.0);
    let inputs: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|name| img_att(&format!("{name}.webp"), "image/webp", &pixels(1), 1024))
        .collect();
    let uploads = prepare_remote_attachment_uploads(&inputs, decode).unwrap();
    let total: usize = uploads
        .iter()
        .map(|u| match u {
            HostChatAttachmentUpload::Image { data, .. } => decoded_len(data),
            _ => 0,
        })
        .sum();
    assert!(total <= MAX_ATTACHMENT_INLINE_BYTES as usize);
    let mimes: Vec<&str> = uploads
        .iter()
        .map(|u| match u {
            HostChatAttachmentUpload::Image { mime_type, .. } => mime_type.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(mimes, vec!["image/png", "image/png", "image/jpeg"]);
}

/// ts: a picture this Mac cannot decode is explained instead of sent
#[test]
fn a_picture_this_mac_cannot_decode_is_explained_instead_of_sent() {
    let (decode, _) = fake_decoder(None, 4.0, 1.0);
    let err = prepare_remote_attachment_uploads(&[img_att("broken.webp", "image/webp", &pixels(1), 1024)], decode)
        .unwrap_err();
    assert_eq!(err.0, "broken.webp can't be sent to another computer. Save it as a PNG or JPEG and attach it again.");
}

/// ts: a HEIC photo is explained without trying to redraw it
#[test]
fn a_heic_photo_is_explained_without_trying_to_redraw_it() {
    let (decode, count) = fake_decoder(Some((40, 30)), 4.0, 1.0);
    let err = prepare_remote_attachment_uploads(&[img_att("IMG_0043.HEIC", "image/heic", &pixels(1), 1024)], decode)
        .unwrap_err();
    assert!(err.0.contains("IMG_0043.HEIC is a HEIC photo"));
    assert_eq!(count.load(Ordering::SeqCst), 0);
}
