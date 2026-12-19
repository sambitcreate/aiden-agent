//! port-of: renderer/components/assistant-image-actions.test.tsx

use aiden_feature_transcript::AttachmentImage;
use aiden_feature_transcript::fakes::solid_image;
use aiden_transcript_core::effects::{ImageAction, TranscriptEffect};
use serde_json::{Value, json};

use super::support::{H, change, host, mount, texts};

const NAME: &str = "Generated image.png";
const OPEN: &str = "Open Generated image.png preview";

/// `PNG` from the TS test (one pixel), or the same file claiming another size in its header.
fn png(width: u8, height: u8) -> String {
    // Only the header is read; the sizes sit at bytes 16..24.
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
    bytes.extend([0, 0, 0, width, 0, 0, 0, height, 8, 6, 0, 0, 0]);
    bytes.resize(66, 0);
    encode(&bytes)
}

fn encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    assert_eq!(bytes.len() % 3, 0, "whole groups only");
    bytes
        .chunks(3)
        .flat_map(|group| {
            let bits = group.iter().fold(0_usize, |bits, byte| bits << 8 | usize::from(*byte));
            [18, 12, 6, 0].map(|shift| char::from(ALPHABET[bits >> shift & 63]))
        })
        .collect()
}

fn image(data: &str) -> Value {
    json!({ "id": "img-1", "name": NAME, "mimeType": "image/png", "kind": "image", "size": 68, "data": data })
}

fn settled(data: &str) -> Value {
    json!([{
        "id": "assistant-1", "role": "assistant", "content": "Here it is.", "createdAt": 1,
        "attachments": [image(data)],
    }])
}

fn list() -> H {
    let mut host = host(settled(&png(1, 1)));
    host.reduced = true;
    host.images.insert("img-1".to_owned(), Some(solid_image(1, 1)));
    mount(host)
}

fn figure_buttons(h: &H) -> Vec<String> {
    ["Expand", "Copy", "Save"]
        .into_iter()
        .filter(|name| h.all_by_role("button").iter().any(|b| b.name() == Some(name) && b.key().contains("img-1")))
        .map(str::to_owned)
        .collect()
}

fn click(h: &mut H, name: &str) {
    let button = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name() == Some(name) && b.key().contains("img-1"))
        .unwrap_or_else(|| panic!("no {name} button"));
    h.click_node(&button);
    h.settle();
}

/// What the image's actions asked the app to do.
fn asked(h: &H) -> Vec<(String, String, ImageAction)> {
    h.state()
        .effects
        .iter()
        .filter_map(|effect| match effect {
            TranscriptEffect::Image { chat_id, attachment_id, action } => {
                Some((chat_id.clone(), attachment_id.clone(), *action))
            }
            _ => None,
        })
        .collect()
}

/// ts: a settled generated image stands alone with its name, size and actions below it
#[test]
fn a_settled_generated_image_stands_alone_with_its_name_size_and_actions_below_it() {
    let mut h = list();
    let open = h.by_role("button", OPEN).expect("the image opens");
    assert!(texts(&h).iter().any(|text| text == "Generated image.png · 68 B"));
    // Every action sits below the image, so no control covers it.
    let bottom = open.info.rect[1] + open.info.rect[3];
    for name in ["Expand", "Copy", "Save"] {
        let button = h.by_role("button", name).expect(name);
        assert!(button.info.rect[1] >= bottom, "{name} overlays the image");
    }

    click(&mut h, "Save");
    assert_eq!(asked(&h), [("chat-1".to_owned(), "img-1".to_owned(), ImageAction::SaveToDownloads)]);

    click(&mut h, "Expand");
    assert!(h.by_role("dialog", NAME).is_some());
    assert!(h.by_key(&format!("{}-image", aiden_feature_transcript::attachments::IMAGE_FULL_VIEW_KEY)).is_some());
}

/// ts: the caption's Copy button copies the stored image without a pointer menu
#[test]
fn the_captions_copy_button_copies_the_stored_image_without_a_pointer_menu() {
    let mut h = list();
    assert_eq!(figure_buttons(&h), ["Expand", "Copy", "Save"]);
    click(&mut h, "Copy");
    assert_eq!(asked(&h), [("chat-1".to_owned(), "img-1".to_owned(), ImageAction::Copy)]);
    assert!(h.by_role("menu", "Image actions").is_none());
}

/// ts: a history image loads lazily into a box reserved from its header size
#[test]
fn a_history_image_loads_lazily_into_a_box_reserved_from_its_header_size() {
    // 240 × 160, still decoding: the fake host has no pixels for it yet.
    let mut pending = host(settled(&png(240, 160)));
    pending.reduced = true;
    let mut h = mount(pending);
    let size = |h: &H| {
        let rect = h.by_role("image", NAME).expect("the image's box").info.rect;
        (rect[2], rect[3])
    };
    let figure = |h: &H| {
        let key = h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("img-1-figure")));
        key.expect("figure").rect
    };
    assert_eq!(size(&h), (240.0, 160.0));
    let before = figure(&h);

    // Decoding fills that box and moves nothing.
    change(&mut h, |s| {
        s.images.insert("img-1".to_owned(), Some(solid_image(240, 160)));
    });
    h.settle();
    assert!(h.by_role("button", OPEN).is_some());
    assert_eq!(size(&h), (240.0, 160.0));
    assert_eq!(figure(&h), before);
    assert!(!matches!(AttachmentImage::default(), AttachmentImage::Ready(_)), "nothing draws before it decodes");
}

/// ts: right-click offers save, copy and the full view
#[test]
fn right_click_offers_save_copy_and_the_full_view() {
    let mut h = list();
    let open = h.by_role("button", OPEN).expect("the image");
    assert!(h.context_click(open.key()));
    h.settle();
    let items: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(items, ["Save to Downloads", "Copy image", "Open full view"]);
    let copy = h.by_role("menuitem", "Copy image").expect("Copy image");
    h.click_node(&copy);
    h.settle();
    assert_eq!(asked(&h), [("chat-1".to_owned(), "img-1".to_owned(), ImageAction::Copy)]);
}

/// ts: an image still streaming in can be expanded but not yet saved
#[test]
fn an_image_still_streaming_in_can_be_expanded_but_not_yet_saved() {
    let mut live = host(json!([]));
    live.reduced = true;
    live.images.insert("img-1".to_owned(), Some(solid_image(1, 1)));
    live.snapshot.streaming_text = Some("Here it is.".to_owned());
    live.snapshot.streaming_artifacts = vec![serde_json::from_value(image(&png(1, 1))).expect("artifact")];
    let h = mount(live);
    assert_eq!(figure_buttons(&h), ["Expand"]);
}
