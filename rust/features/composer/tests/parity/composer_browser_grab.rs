//! port-of: renderer/components/composer-browser-grab.test.tsx
//!
//! The TS file's last case ("Edit-in-Fork seeds and cancelled-worktree restore …") needs the
//! desktop's per-chat composer drafts (chat switching); it is ported in
//! `apps/aiden-desktop/tests/e2e/browser_grab.rs`.

use aiden_composer_core::submission::BusySendMode;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::grab::{give_back_grabbed_elements, receive_grabbed_element};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, SendMode};
use aiden_rune_test::Harness;
use aiden_shared::browser_element_grab::{
    GRABBED_ELEMENT_SCHEMA_VERSION, GrabbedElementBoundingBox, GrabbedElementCapture, GrabbedElementContextV1,
    GrabbedElementFramework, GrabbedElementThumbnail, grabbed_element_thumbnail_id,
};
use pretty_assertions::assert_eq;

use super::{all_texts, mount, states};

const ONE_PIXEL_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

/// `makeCapture(overrides, options)`.
fn make_capture(
    id: &str,
    overrides: impl FnOnce(&mut GrabbedElementContextV1),
    with_thumbnail: bool,
    keep_active: Option<bool>,
) -> GrabbedElementCapture {
    let mut element = GrabbedElementContextV1 {
        version: GRABBED_ELEMENT_SCHEMA_VERSION,
        id: id.to_owned(),
        label: "<LandingHeroClient />".to_owned(),
        framework: GrabbedElementFramework::React,
        component_name: Some("LandingHeroClient".to_owned()),
        tag_name: "section".to_owned(),
        selector: "main > section.hero".to_owned(),
        html_snippet: r#"<section class="hero"><h1>Hero</h1></section>"#.to_owned(),
        bounding_box: GrabbedElementBoundingBox { x: 10.0, y: 20.0, width: 640.0, height: 240.0 },
        page_url: "http://localhost:3000/".to_owned(),
        captured_at: 1_700_000_000_000.0,
        component_stack: None,
        source: None,
        props: None,
        role: None,
        accessible_name: None,
        text_preview: None,
        attributes: None,
        computed_styles: None,
        page_title: None,
        viewport: None,
        in_iframe: None,
        thumbnail_attachment_id: None,
    };
    overrides(&mut element);
    GrabbedElementCapture {
        element,
        thumbnail: with_thumbnail.then(|| GrabbedElementThumbnail {
            data: ONE_PIXEL_PNG_B64.to_owned(),
            mime_type: "image/png".to_owned(),
            width: 320,
            height: 120,
        }),
        keep_active,
    }
}

fn capture(id: &str) -> GrabbedElementCapture {
    make_capture(id, |_| {}, true, None)
}

/// `mountComposer`: a chat composer with messages, ready to send.
fn mount_composer(configure: impl FnOnce(&mut FakeComposerHost)) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.chat_id = "chat-grab-1".to_owned();
    configure(&mut host);
    mount(host)
}

/// `deliverGrab`: the workspace's mounted composer takes the capture (its own delivery fence).
fn deliver_grab(h: &mut Harness<FakeComposerHost>, capture: &GrabbedElementCapture) -> bool {
    let mut delivered = false;
    h.update(|host, _| delivered = receive_grabbed_element(&mut host.state, capture, true).delivered);
    h.settle();
    delivered
}

/// `container.querySelectorAll("[data-grabbed-element-chip]")`: the chip ids on screen.
fn chip_ids(h: &Harness<FakeComposerHost>) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && e.role == "listitem")
        .filter_map(|e| e.key)
        .filter_map(|k| {
            k.rsplit('/').next().and_then(|last| last.strip_prefix("grabbed-element-chip-")).map(str::to_owned)
        })
        .collect()
}

fn send_button_disabled(h: &Harness<FakeComposerHost>) -> bool {
    states(h, "button", "Send message").contains(&"disabled".to_owned())
}

fn click_send(h: &mut Harness<FakeComposerHost>) {
    let send = h.by_role("button", "Send message").expect("the Send message button");
    h.click_node(&send);
    h.settle();
}

/// ts: delivers grabbed element chip, deduplicates in place, hides raw thumbnail card, and sends with empty text
#[test]
fn delivers_grabbed_element_chip_deduplicates_in_place_hides_raw_thumbnail_card_and_sends_with_empty_text() {
    let mut h = mount_composer(|_| {});

    let delivered = deliver_grab(&mut h, &capture("el-1"));
    assert_eq!(delivered, true);

    // Chip renders once; linked grab-thumb_* is NOT duplicated in the generic attachment strip.
    assert_eq!(chip_ids(&h).len(), 1);
    assert!(h.by_role("button", "Remove LandingHeroClient.png").is_none());

    // Re-grabbing same element dedup key refreshes in place instead of duplicating.
    let delivered = deliver_grab(
        &mut h,
        &make_capture(
            "el-2",
            |e| e.html_snippet = r#"<section class="hero updated"></section>"#.to_owned(),
            true,
            None,
        ),
    );
    assert_eq!(delivered, true);
    assert_eq!(chip_ids(&h).len(), 1);
    assert!(chip_ids(&h).contains(&"el-2".to_owned()));

    // Empty-text send is allowed and includes both grabbedElements and linked thumbnail attachment.
    assert_eq!(send_button_disabled(&h), false);
    click_send(&mut h);

    let sent = &h.state().sent;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.text, "");
    assert_eq!(sent[0].0.grabbed_elements.len(), 1);
    assert_eq!(sent[0].0.grabbed_elements[0].id, "el-2");
    assert_eq!(sent[0].0.attachments.len(), 1);
    assert_eq!(sent[0].0.attachments[0].id, grabbed_element_thumbnail_id("el-2").unwrap());
    assert_eq!(h.state().state.grabbed_elements.len(), 0, "in-memory draft clears on send");
}

/// ts: text-only models show non-blocking note and still allow sending grabbed elements
#[test]
fn text_only_models_show_non_blocking_note_and_still_allow_sending_grabbed_elements() {
    let mut h = mount_composer(|host| host.snap.text_only_model = true);

    deliver_grab(&mut h, &capture("el-text-only"));

    assert!(all_texts(&h).iter().any(|t| t == "Text context only for this model"));
    assert_eq!(send_button_disabled(&h), false);

    click_send(&mut h);

    assert_eq!(h.state().sent.len(), 1, "text-only model sends grabbed element without blocking");
    assert_eq!(h.state().sent[0].0.grabbed_elements[0].id, "el-text-only");
}

/// ts: delivery fence rejects grabs while firstMessageSaving is active
#[test]
fn delivery_fence_rejects_grabs_while_first_message_saving_is_active() {
    let mut h = mount_composer(|host| host.defer_next_send = true);
    // The chat's first message is still being saved: the send is in flight.
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("First message");
    h.press("Enter");
    assert!(h.state().state.sending, "the first message is still saving");

    let delivered = deliver_grab(&mut h, &capture("el-blocked"));
    assert_eq!(delivered, false, "delivery fence blocks grab during first-message save");
}

/// ts: Backspace at caret offset 0 removes last grabbed chip and its linked thumbnail
#[test]
fn backspace_at_caret_offset_0_removes_last_grabbed_chip_and_its_linked_thumbnail() {
    let mut h = mount_composer(|_| {});

    deliver_grab(
        &mut h,
        &make_capture(
            "el-a",
            |e| {
                e.label = "<CardA />".to_owned();
                e.selector = ".a".to_owned();
                e.component_name = Some("CardA".to_owned());
            },
            true,
            None,
        ),
    );
    deliver_grab(
        &mut h,
        &make_capture(
            "el-b",
            |e| {
                e.label = "<CardB />".to_owned();
                e.selector = ".b".to_owned();
                e.component_name = Some("CardB".to_owned());
            },
            true,
            None,
        ),
    );
    assert_eq!(chip_ids(&h).len(), 2);

    h.focus(COMPOSER_INPUT_KEY);
    h.update(|host, _| host.state.edit.set_caret(0));
    h.press("Backspace");
    h.settle();
    assert_eq!(chip_ids(&h).len(), 1);
    assert!(chip_ids(&h).contains(&"el-a".to_owned()));

    // Sending confirms el-b's thumbnail was removed along with el-b.
    click_send(&mut h);
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(
        h.state().sent[0].0.attachments.iter().map(|a| a.id.clone()).collect::<Vec<_>>(),
        vec![grabbed_element_thumbnail_id("el-a").unwrap()],
    );
}

/// ts: failed send restores grabbed elements and linked thumbnails; localStorage never stores them
#[test]
fn failed_send_restores_grabbed_elements_and_linked_thumbnails_local_storage_never_stores_them() {
    let mut h = mount_composer(|host| host.fail_next_send = Some("network down".to_owned()));

    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Fix padding");
    deliver_grab(&mut h, &capture("el-retry"));

    // Ensure the persisted draft has zero base64 or grabbed element metadata.
    let raw_stored = h.state().persisted_drafts.join("\n");
    assert_eq!(raw_stored.contains(ONE_PIXEL_PNG_B64), false);
    assert_eq!(raw_stored.contains("el-retry"), false);

    click_send(&mut h);

    assert_eq!(h.state().send_attempts, 1);
    assert_eq!(h.state().state.edit.text, "Fix padding", "draft text restored");
    assert!(chip_ids(&h).contains(&"el-retry".to_owned()), "chip restored on failure");

    // Retry succeeds and still carries the restored element + thumbnail.
    click_send(&mut h);
    assert_eq!(h.state().send_attempts, 2);
    let sent = &h.state().sent;
    assert_eq!(sent[0].0.grabbed_elements[0].id, "el-retry");
    assert_eq!(sent[0].0.attachments[0].id, grabbed_element_thumbnail_id("el-retry").unwrap());
}

/// rust-only (`mergeFailedSendGrabbedElements`, renderer/components/composer.tsx:573): the same
/// element, grabbed again while the message was on its way, has one chip and one picture.
#[test]
fn a_refused_message_leaves_no_picture_without_its_element() {
    let taken = |grabs: &[GrabbedElementCapture]| {
        let mut h = mount_composer(|_| {});
        for grab in grabs {
            deliver_grab(&mut h, grab);
        }
        (h.state().state.grabbed_elements.clone(), h.state().state.attachments.clone())
    };
    let other = make_capture("el-other", |e| e.selector = "main > section.footer".to_owned(), true, None);
    let (sent, sent_files) = taken(&[capture("el-sent")]);
    let (mut elements, since) = taken(&[capture("el-again"), other]);
    let mut files = [sent_files, since].concat();
    assert_eq!(files.len(), 3);
    give_back_grabbed_elements(&sent, &mut elements, &mut files);
    let ids: Vec<_> = elements.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["el-sent", "el-other"]);
    let pictures: Vec<_> = ids.iter().map(|id| grabbed_element_thumbnail_id(id).expect("its id")).collect();
    assert_eq!(files.iter().map(|a| a.id.clone()).collect::<Vec<_>>(), pictures);
}

/// ts: grabbed elements disable Steer when generating and block /btw side questions
#[test]
fn grabbed_elements_disable_steer_when_generating_and_block_btw_side_questions() {
    let mut h = mount_composer(|host| {
        host.snap.is_generating = true;
        host.snap.steer_available = true;
        host.snap.busy_mode = BusySendMode::Steer;
        host.supports_argument_slash_commands = true;
        host.slash_commands_enabled = true;
    });

    deliver_grab(&mut h, &capture("el-busy"));
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Update header");

    // Submitting while generating with a grabbed element queues rather than steering.
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(
        h.state().sent[0].1,
        SendMode::Queue,
        "busy send queues instead of steering when grabbed elements attached"
    );
    assert_eq!(h.state().sent[0].0.grabbed_elements[0].id, "el-busy");

    // /btw is blocked when grabbed elements are attached.
    deliver_grab(&mut h, &capture("el-btw"));
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("/btw why is this misaligned?");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1, "/btw did not send while grabbed element attached");
    assert!(h.state().slash_runs.iter().all(|(name, _)| name != "btw"), "/btw did not run");
    assert!(
        h.state()
            .toasts
            .iter()
            .any(|t| t
                == "Remove attachments, review comments, browser elements, and the selected skill before asking a side question."),
        "the side question asks for the browser element to go first",
    );
}
