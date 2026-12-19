//! port-of: renderer/design/element-chip-store.test.ts

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::consistency::{OffScaleExample, OffScaleGroup};
use aiden_design_core::design_tokens::{ScanProperty, TokenSource};
use aiden_design_core::element_chips::{
    AdoptChipDirection, AdoptChipOriginal, ChipErrorOrigin, ChipFrameKind, ConsistencyChipFrame, ConsistencyChipGroup,
    DesignAdoptChip, DesignChip, DesignConsistencyChip, DesignDirectionsChip, DesignDraftChip, DesignDriftChip,
    DesignElementChip, DesignErrorChip, DesignTextEditChip, DesignTokenChip, DriftDirection,
};
use aiden_design_core::schema::{DesignColorScheme, DesignRect};
use aiden_design_core::text_edit::DesignTextChange;
use aiden_feature_design_mode::canvas_core::element_chip_store::{
    AddChipOutcome, AddConsistencyGroupOutcome, ChipRoom, DesignAttachment, DesignAttachmentKind, DesignCropMime,
    ElementChipStore, MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE, design_element_attachments,
};
use pretty_assertions::assert_eq;

const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";
const JPG: &str = "data:image/jpeg;base64,/9j/4AAQ";

fn elem_inner(id: &str, selector: &str) -> DesignElementChip {
    DesignElementChip {
        id: id.into(),
        frame_id: "app-1".into(),
        frame_title: "Pricing".into(),
        frame_kind: ChipFrameKind::App,
        route: Some("/pricing".into()),
        component_file: None,
        export_name: None,
        file: None,
        viewport: Some(AppViewport { width: 1280, height: 800 }),
        design_width: None,
        look: DesignColorScheme::Light,
        component: None,
        owners: vec![],
        source: None,
        selector: selector.into(),
        tag: "section".into(),
        text: id.into(),
    }
}

fn chip(id: &str) -> DesignChip {
    DesignChip::Element(elem_inner(id, &format!("#{id}")))
}

fn chip_sel(id: &str, selector: &str) -> DesignChip {
    DesignChip::Element(elem_inner(id, selector))
}

fn text_edit(id: &str, selector: &str, after: &str) -> DesignChip {
    DesignChip::TextEdit(DesignTextEditChip {
        element: elem_inner(id, selector),
        changes: Some(vec![DesignTextChange { before: "Pro".into(), after: after.into() }]),
        after: None,
    })
}

fn page_error(id: &str, message: &str) -> DesignChip {
    DesignChip::Error(DesignErrorChip {
        id: id.into(),
        origin: ChipErrorOrigin::Page,
        app_root: "web".into(),
        frame_id: Some("app-1".into()),
        frame_title: Some("Pricing".into()),
        route: Some("/pricing".into()),
        component_file: None,
        export_name: None,
        viewport: None,
        look: Some(DesignColorScheme::Light),
        message: message.into(),
        source: None,
        more: None,
        logs: None,
    })
}

fn drift_chip(id: &str, direction: DriftDirection, token: &str) -> DesignChip {
    DesignChip::Drift(DesignDriftChip {
        id: id.into(),
        app_root: "web".into(),
        direction,
        token: token.into(),
        design_value: "#1a1c1e".into(),
        css_var: format!("--{}", token.replace('.', "-")),
        live_value: "#1b1c1e".into(),
        design_md_path: "web/DESIGN.md".into(),
    })
}

fn consistency_chip(id: &str, values: &[&str]) -> DesignChip {
    DesignChip::Consistency(DesignConsistencyChip {
        id: id.into(),
        app_root: "web".into(),
        page_id: "page-1".into(),
        frames: vec![ConsistencyChipFrame {
            frame_id: "app-1".into(),
            route: "/pricing".into(),
            title: "Pricing".into(),
        }],
        groups: values
            .iter()
            .map(|value| ConsistencyChipGroup {
                app_root: "web".into(),
                property: ScanProperty::Padding,
                value: (*value).into(),
                count: 1,
                nearest: None,
                source: TokenSource::DesignMd,
                examples: vec![],
            })
            .collect(),
        drifts: vec![],
        sources: String::new(),
    })
}

fn off_scale_group(value: &str) -> OffScaleGroup {
    OffScaleGroup {
        app_root: "web".into(),
        property: ScanProperty::Padding,
        value: value.into(),
        count: 1,
        source: TokenSource::DesignMd,
        nearest: None,
        examples: vec![OffScaleExample {
            selector: ".odd".into(),
            tag: "div".into(),
            text: String::new(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 },
            frame_id: "app-1".into(),
            route: "/pricing".into(),
        }],
    }
}

fn token_chip(id: &str, name: &str, app_root: &str, value: &str) -> DesignChip {
    DesignChip::Token(DesignTokenChip {
        id: id.into(),
        app_root: app_root.into(),
        token: name.into(),
        value: value.into(),
        design_md_path: format!("{app_root}/DESIGN.md"),
    })
}

fn draft_chip(id: &str, app_root: &str) -> DesignChip {
    DesignChip::Draft(DesignDraftChip {
        id: id.into(),
        app_root: app_root.into(),
        target: format!("{app_root}/DESIGN.md"),
    })
}

fn directions_chip(id: &str, route: &str, app_root: &str) -> DesignChip {
    DesignChip::Directions(DesignDirectionsChip {
        id: id.into(),
        app_root: app_root.into(),
        frame_id: "o".into(),
        route: route.into(),
        title: "Pricing".into(),
    })
}

fn adopt_chip(id: &str, n: i64, original_id: &str) -> DesignChip {
    DesignChip::Adopt(DesignAdoptChip {
        id: id.into(),
        app_root: "web".into(),
        original: AdoptChipOriginal { frame_id: original_id.into(), route: "/pricing".into() },
        direction: AdoptChipDirection { frame_id: format!("v{n}"), route: format!("/pricing-v{n}"), n },
        reason: "layout".into(),
    })
}

fn ids(store: &ElementChipStore, chat_id: &str) -> Vec<String> {
    store.peek(chat_id).map(|p| p.chips.into_iter().map(|c| c.id().to_owned()).collect()).unwrap_or_default()
}

/// ts: addDesignElementChip: added, then already for the same frame and selector, then full at 9
#[test]
fn add_design_element_chip_added_then_already_then_full_at_9() {
    let store = ElementChipStore::new();
    let chat_id = "chat-1";
    assert_eq!(store.add(chat_id, "ws", chip("a"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", chip_sel("again", "#a"), None, None), AddChipOutcome::Already);
    for i in 1..8 {
        assert_eq!(store.add(chat_id, "ws", chip(&format!("c{i}")), None, None), AddChipOutcome::Added);
    }
    assert_eq!(store.add(chat_id, "ws", chip("ninth"), None, None), AddChipOutcome::Full);
    assert_eq!(ids(&store, chat_id).len(), 8);
    store.remove(chat_id, "a");
    assert_eq!(ids(&store, chat_id)[0], "c1");
    assert_eq!(store.peek("other-chat"), None);
}

/// ts: takeDesignElementChips then undo puts them back with chips added meanwhile kept
#[test]
fn take_design_element_chips_then_undo_puts_them_back_with_chips_added_meanwhile_kept() {
    let store = ElementChipStore::new();
    let chat_id = "chat-2";
    assert_eq!(store.add(chat_id, "ws", chip("a"), Some(PNG), None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", chip("b"), None, None), AddChipOutcome::Added);
    let taken = store.take(chat_id, &["a", "b"]).unwrap();
    let taken_ids: Vec<&str> = taken.chips.iter().map(DesignChip::id).collect();
    assert_eq!(taken_ids, vec!["a", "b"]);
    assert_eq!(store.peek(chat_id), None);
    assert_eq!(store.add(chat_id, "ws", chip("c"), None, None), AddChipOutcome::Added);
    taken.undo();
    assert_eq!(ids(&store, chat_id), vec!["c", "a", "b"]);
    assert!(store.peek(chat_id).unwrap().crops.contains_key("a"));
}

/// ts: takeDesignElementChips takes only the ids it is given; a chip added after the peek stays
#[test]
fn take_design_element_chips_takes_only_the_ids_it_is_given_a_chip_added_after_the_peek_stays() {
    let store = ElementChipStore::new();
    let chat_id = "chat-3";
    assert_eq!(store.add(chat_id, "ws", chip("a"), None, None), AddChipOutcome::Added);
    let peeked = ids(&store, chat_id);
    assert_eq!(store.add(chat_id, "ws", chip("late"), None, None), AddChipOutcome::Added);
    let refs: Vec<&str> = peeked.iter().map(String::as_str).collect();
    let taken = store.take(chat_id, &refs).unwrap();
    assert_eq!(taken.chips.iter().map(DesignChip::id).collect::<Vec<_>>(), vec!["a"]);
    assert_eq!(ids(&store, chat_id), vec!["late"]);
    taken.done();
    assert_eq!(ids(&store, chat_id), vec!["late"]);
}

/// ts: noteDesignElementChipsWorkspace clears only when both ids are known and differ
#[test]
fn note_design_element_chips_workspace_clears_only_when_both_ids_are_known_and_differ() {
    let store = ElementChipStore::new();
    let chat_id = "chat-4";
    assert_eq!(store.add(chat_id, "ws-1", chip("a"), None, None), AddChipOutcome::Added);
    store.note_workspace(chat_id, None);
    store.note_workspace(chat_id, Some("ws-1"));
    assert_eq!(ids(&store, chat_id), vec!["a"]);
    store.note_workspace(chat_id, Some("ws-2"));
    assert!(ids(&store, chat_id).is_empty());
}

/// ts: done drops the crops; clearDesignElementChips empties the chat
#[test]
fn done_drops_the_crops_clear_design_element_chips_empties_the_chat() {
    let store = ElementChipStore::new();
    let chat_id = "chat-5";
    assert_eq!(store.add(chat_id, "ws", chip("a"), Some(PNG), None), AddChipOutcome::Added);
    let taken = store.take(chat_id, &["a"]).unwrap();
    taken.done();
    assert_eq!(store.add(chat_id, "ws", chip("a"), None, None), AddChipOutcome::Added);
    assert!(!store.peek(chat_id).unwrap().crops.contains_key("a"));
    store.clear(chat_id);
    assert_eq!(store.peek(chat_id), None);
    assert!(store.take(chat_id, &["a"]).is_none());
}

/// ts: designElementAttachments fits after the comments' attachments and returns null when the text won't fit
#[test]
fn design_element_attachments_fits_after_comments_attachments_and_returns_null_when_text_wont_fit() {
    let store = ElementChipStore::new();
    let chat_id = "chat-6";
    assert_eq!(store.add(chat_id, "ws", chip("a"), Some(PNG), None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", chip("b"), Some(PNG), None), AddChipOutcome::Added);
    let peeked = store.peek(chat_id).unwrap();

    let roomy = design_element_attachments(&peeked.chips, &peeked.crops, &[], true, "send").unwrap();
    let names: Vec<&str> = roomy.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["Design elements.txt", "Design element 1.png", "Design element 2.png"]);
    assert!(roomy[0].text.as_deref().unwrap().contains("\"picture\": \"Design element 1.png\""));

    let no_images = design_element_attachments(&peeked.chips, &peeked.crops, &[], false, "send").unwrap();
    assert_eq!(no_images.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["Design elements.txt"]);

    let make_file = |index: usize, size: usize| DesignAttachment {
        id: format!("f{index}"),
        name: format!("f{index}.txt"),
        kind: DesignAttachmentKind::Text,
        mime_type: "text/plain".into(),
        text: Some("x".repeat(size)),
        data: None,
        size: size as u64,
    };

    let existing_one_left: Vec<DesignAttachment> =
        (0..MAX_ATTACHMENTS_PER_MESSAGE - 1).map(|i| make_file(i, 1)).collect();
    let one_slot = design_element_attachments(&peeked.chips, &peeked.crops, &existing_one_left, true, "send").unwrap();
    assert_eq!(one_slot.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["Design elements.txt"]);
    assert!(!one_slot[0].text.as_deref().unwrap().contains("picture"));

    let existing_full: Vec<DesignAttachment> = (0..MAX_ATTACHMENTS_PER_MESSAGE).map(|i| make_file(i, 1)).collect();
    assert_eq!(design_element_attachments(&peeked.chips, &peeked.crops, &existing_full, true, "send"), None);

    let almost_full_bytes = vec![make_file(0, (MAX_ATTACHMENT_INLINE_BYTES - 10) as usize)];
    assert_eq!(design_element_attachments(&peeked.chips, &peeked.crops, &almost_full_bytes, true, "send"), None);
}

/// ts: a chat cleared while its send is in flight stays cleared when that send fails
#[test]
fn a_chat_cleared_while_its_send_is_in_flight_stays_cleared_when_that_send_fails() {
    let store = ElementChipStore::new();
    let chat_id = "chat-7";
    assert_eq!(store.add(chat_id, "ws", chip("a"), Some(PNG), None), AddChipOutcome::Added);
    let taken = store.take(chat_id, &["a"]).unwrap();
    store.clear(chat_id);
    taken.undo();
    assert_eq!(store.peek(chat_id), None);
}

/// ts: a failed send from one workspace never puts its chips into the chat's chips from another
#[test]
fn a_failed_send_from_one_workspace_never_puts_its_chips_into_the_chats_chips_from_another() {
    let store = ElementChipStore::new();
    assert_eq!(store.add("c1", "ws-1", chip("a"), None, None), AddChipOutcome::Added);
    let taken = store.take("c1", &["a"]).unwrap();
    assert_eq!(store.add("c1", "ws-2", chip("b"), None, None), AddChipOutcome::Added);
    taken.undo();
    assert_eq!(ids(&store, "c1"), vec!["b"]);

    assert_eq!(store.add("c2", "ws-1", chip("c"), None, None), AddChipOutcome::Added);
    let going = store.take("c2", &["c"]).unwrap();
    store.note_workspace("c2", Some("ws-2"));
    going.undo();
    assert_eq!(store.peek("c2"), None);
}

/// ts: a chip added in the chat's new workspace before the move is noted stops an older send from coming back
#[test]
fn a_chip_added_in_new_workspace_before_move_is_noted_stops_older_send_from_coming_back() {
    let store = ElementChipStore::new();
    assert_eq!(store.add("c1", "ws-1", chip("a"), None, None), AddChipOutcome::Added);
    let going = store.take("c1", &["a"]).unwrap();
    assert_eq!(store.add("c1", "ws-2", chip("b"), None, None), AddChipOutcome::Added);
    store.remove("c1", "b");
    going.undo();
    assert_eq!(store.peek("c1"), None);

    assert_eq!(store.add("same", "ws-1", chip("c"), None, None), AddChipOutcome::Added);
    let sending = store.take("same", &["c"]).unwrap();
    assert_eq!(store.add("same", "ws-1", chip("d"), None, None), AddChipOutcome::Added);
    sending.undo();
    assert_eq!(ids(&store, "same"), vec!["d", "c"]);
}

/// ts: an add started before a clear or a workspace move is stale: it adds nothing and leaves the new workspace's chips
#[test]
fn an_add_started_before_a_clear_or_a_workspace_move_is_stale() {
    let store = ElementChipStore::new();
    let ticket = store.ticket("c1");
    store.clear("c1");
    assert_eq!(store.add("c1", "ws-1", chip("a"), None, Some(ticket)), AddChipOutcome::Stale);
    assert_eq!(store.peek("c1"), None);

    store.note_workspace("moved", Some("ws-1"));
    let before = store.ticket("moved");
    store.note_workspace("moved", Some("ws-2"));
    let fresh = store.ticket("moved");
    assert_eq!(store.add("moved", "ws-2", chip("b"), None, Some(fresh)), AddChipOutcome::Added);
    assert_eq!(store.add("moved", "ws-1", chip("a"), None, Some(before)), AddChipOutcome::Stale);
    assert_eq!(ids(&store, "moved"), vec!["b"]);
}

/// ts: a text edit on the same element answers replaced and keeps one chip at the old position, with only the new crop kept
#[test]
fn a_text_edit_on_the_same_element_answers_replaced_and_keeps_one_chip_at_old_position() {
    let store = ElementChipStore::new();
    let chat_id = "chat-te1";
    assert_eq!(store.add(chat_id, "ws", chip("a"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", text_edit("t1", "#hero", "Team"), Some(PNG), None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", chip("b"), None, None), AddChipOutcome::Added);
    assert_eq!(store.room(chat_id, "ws", &text_edit("t2", "#hero", "Team")), ChipRoom::Replace);
    assert_eq!(
        store.add(chat_id, "ws", text_edit("t2", "#hero", "Business"), Some(JPG), None),
        AddChipOutcome::Replaced
    );
    assert_eq!(ids(&store, chat_id), vec!["a", "t2", "b"]);
    let peeked = store.peek(chat_id).unwrap();
    let DesignChip::TextEdit(te) = &peeked.chips[1] else {
        panic!("expected text-edit");
    };
    assert_eq!(te.changes, Some(vec![DesignTextChange { before: "Pro".into(), after: "Business".into() }]));
    assert!(!peeked.crops.contains_key("t1"));
    assert_eq!(peeked.crops.get("t2").map(|c| c.mime_type), Some(DesignCropMime::Jpeg));
}

/// ts: with 8 chips queued, a text edit of a queued element still replaces; a new one is full
#[test]
fn with_8_chips_queued_a_text_edit_of_a_queued_element_still_replaces_a_new_one_is_full() {
    let store = ElementChipStore::new();
    let chat_id = "chat-te2";
    assert_eq!(store.add(chat_id, "ws", text_edit("t1", "#hero", "Team"), None, None), AddChipOutcome::Added);
    for i in 0..7 {
        assert_eq!(store.add(chat_id, "ws", chip(&format!("c{i}")), None, None), AddChipOutcome::Added);
    }
    assert_eq!(store.room(chat_id, "ws", &text_edit("t2", "#hero", "Team")), ChipRoom::Replace);
    assert_eq!(store.add(chat_id, "ws", text_edit("t2", "#hero", "Team"), None, None), AddChipOutcome::Replaced);
    assert_eq!(store.room(chat_id, "ws", &text_edit("t3", "#new", "Team")), ChipRoom::Full);
    assert_eq!(store.add(chat_id, "ws", text_edit("t3", "#new", "Team"), None, None), AddChipOutcome::Full);
    assert_eq!(ids(&store, chat_id).len(), 8);
}

/// ts: an error duplicate answers already
#[test]
fn an_error_duplicate_answers_already() {
    let store = ElementChipStore::new();
    let chat_id = "chat-err";
    assert_eq!(store.add(chat_id, "ws", page_error("x1", "Boom"), None, None), AddChipOutcome::Added);
    assert_eq!(store.room(chat_id, "ws", &page_error("x2", "Boom")), ChipRoom::Already);
    assert_eq!(store.add(chat_id, "ws", page_error("x2", "Boom"), None, None), AddChipOutcome::Already);
    assert_eq!(store.add(chat_id, "ws", page_error("x3", "Other"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", chip("e"), None, None), AddChipOutcome::Added);
}

/// ts: the cap of 8 counts every kind
#[test]
fn the_cap_of_8_counts_every_kind() {
    let store = ElementChipStore::new();
    let chat_id = "chat-cap";
    for i in 0..3 {
        assert_eq!(store.add(chat_id, "ws", chip(&format!("c{i}")), None, None), AddChipOutcome::Added);
    }
    for i in 0..3 {
        assert_eq!(
            store.add(chat_id, "ws", page_error(&format!("x{i}"), &format!("m{i}")), None, None),
            AddChipOutcome::Added
        );
    }
    assert_eq!(store.add(chat_id, "ws", text_edit("t0", "#t0", "Team"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", text_edit("t1", "#t1", "Team"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", page_error("x9", "late"), None, None), AddChipOutcome::Full);
    assert_eq!(store.add(chat_id, "ws", chip("late"), None, None), AddChipOutcome::Full);
}

/// ts: undo after a failed send puts back all kinds
#[test]
fn undo_after_a_failed_send_puts_back_all_kinds() {
    let store = ElementChipStore::new();
    let chat_id = "chat-undo-kinds";
    assert_eq!(store.add(chat_id, "ws", chip("a"), Some(PNG), None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", page_error("x", "Boom"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", text_edit("t", "#t", "Team"), Some(PNG), None), AddChipOutcome::Added);
    let taken = store.take(chat_id, &["a", "x", "t"]).unwrap();
    assert_eq!(store.peek(chat_id), None);
    taken.undo();
    assert_eq!(ids(&store, chat_id), vec!["a", "x", "t"]);
    let peeked = store.peek(chat_id).unwrap();
    assert!(matches!(peeked.chips[0], DesignChip::Element(_)));
    assert!(matches!(peeked.chips[1], DesignChip::Error(_)));
    assert!(matches!(peeked.chips[2], DesignChip::TextEdit(_)));
    assert!(peeked.crops.contains_key("t"));
}

/// ts: a stale text edit replaces nothing
#[test]
fn a_stale_text_edit_replaces_nothing() {
    let store = ElementChipStore::new();
    let chat_id = "chat-stale-te";
    assert_eq!(store.add(chat_id, "ws", text_edit("t1", "#hero", "Team"), None, None), AddChipOutcome::Added);
    let ticket = store.ticket(chat_id);
    store.clear(chat_id);
    assert_eq!(store.add(chat_id, "ws", text_edit("t1", "#hero", "Team"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", text_edit("t2", "#hero", "Team"), None, Some(ticket)), AddChipOutcome::Stale);
    assert_eq!(ids(&store, chat_id), vec!["t1"]);
}

/// ts: Update code twice is already; then Update DESIGN.md replaces it in place
#[test]
fn update_code_twice_is_already_then_update_design_md_replaces_it_in_place() {
    let store = ElementChipStore::new();
    let chat_id = "chat-drift";
    assert_eq!(store.add(chat_id, "ws", chip("a"), None, None), AddChipOutcome::Added);
    assert_eq!(
        store.add(chat_id, "ws", drift_chip("d1", DriftDirection::Code, "colors.primary"), None, None),
        AddChipOutcome::Added
    );
    assert_eq!(store.add(chat_id, "ws", chip("b"), None, None), AddChipOutcome::Added);
    assert_eq!(store.room(chat_id, "ws", &drift_chip("d2", DriftDirection::Code, "colors.primary")), ChipRoom::Already);
    assert_eq!(
        store.add(chat_id, "ws", drift_chip("d2", DriftDirection::Code, "colors.primary"), None, None),
        AddChipOutcome::Already
    );
    assert_eq!(
        store.room(chat_id, "ws", &drift_chip("d3", DriftDirection::DesignMd, "colors.primary")),
        ChipRoom::Replace
    );
    assert_eq!(
        store.add(chat_id, "ws", drift_chip("d3", DriftDirection::DesignMd, "colors.primary"), None, None),
        AddChipOutcome::Replaced
    );
    assert_eq!(ids(&store, chat_id), vec!["a", "d3", "b"]);
}

/// ts: a second Fix all replaces the first consistency chip
#[test]
fn a_second_fix_all_replaces_the_first_consistency_chip() {
    let store = ElementChipStore::new();
    let chat_id = "chat-fix-all";
    assert_eq!(store.add(chat_id, "ws", consistency_chip("c1", &["13px"]), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", chip("a"), None, None), AddChipOutcome::Added);
    assert_eq!(store.add(chat_id, "ws", consistency_chip("c2", &["17px"]), None, None), AddChipOutcome::Replaced);
    assert_eq!(ids(&store, chat_id), vec!["c2", "a"]);
}

/// ts: Add to chat merges one group into the consistency chip, already for a repeat, full past 40
#[test]
fn add_to_chat_merges_one_group_into_the_consistency_chip_already_for_a_repeat_full_past_40() {
    let store = ElementChipStore::new();
    let chat_id = "chat-merge-group";
    let add_group = |value: &str| {
        store.add_consistency_group(
            chat_id,
            "ws",
            &format!("g-{value}"),
            "page-1",
            &off_scale_group(value),
            "",
            |_| "Pricing".into(),
            None,
        )
    };
    assert_eq!(add_group("13px"), AddConsistencyGroupOutcome::Added);
    assert_eq!(add_group("17px"), AddConsistencyGroupOutcome::Merged);
    assert_eq!(add_group("13px"), AddConsistencyGroupOutcome::Already);

    let only = store.peek(chat_id).unwrap().chips;
    assert_eq!(only.len(), 1);
    let DesignChip::Consistency(cc) = &only[0] else {
        panic!("expected consistency chip");
    };
    let values: Vec<&str> = cc.groups.iter().map(|g| g.value.as_str()).collect();
    assert_eq!(values, vec!["13px", "17px"]);

    for index in 3..=40 {
        assert_eq!(add_group(&format!("{}px", index + 100)), AddConsistencyGroupOutcome::Merged);
    }
    assert_eq!(add_group("999px"), AddConsistencyGroupOutcome::Full);
}

/// ts: at 8 chips a new drift chip, or a first group, is full
#[test]
fn at_8_chips_a_new_drift_chip_or_a_first_group_is_full() {
    let store = ElementChipStore::new();
    let chat_id = "chat-full-drift";
    for i in 0..8 {
        assert_eq!(store.add(chat_id, "ws", chip(&format!("e{i}")), None, None), AddChipOutcome::Added);
    }
    assert_eq!(store.room(chat_id, "ws", &drift_chip("d1", DriftDirection::Code, "colors.primary")), ChipRoom::Full);
    assert_eq!(
        store.add(chat_id, "ws", drift_chip("d1", DriftDirection::Code, "colors.primary"), None, None),
        AddChipOutcome::Full
    );
    assert_eq!(
        store.add_consistency_group(
            chat_id,
            "ws",
            "g-13px",
            "page-1",
            &off_scale_group("13px"),
            "",
            |_| "Pricing".into(),
            None,
        ),
        AddConsistencyGroupOutcome::Full
    );
    assert_eq!(ids(&store, chat_id).len(), 8);
}

/// ts: a chip add whose ticket a clear overtook is dropped
#[test]
fn a_chip_add_whose_ticket_a_clear_overtook_is_dropped() {
    let store = ElementChipStore::new();
    let chat_id = "chat-stale-drift";
    let ticket = store.ticket(chat_id);
    store.clear(chat_id);
    assert_eq!(
        store.add(chat_id, "ws", drift_chip("d1", DriftDirection::Code, "colors.primary"), None, Some(ticket)),
        AddChipOutcome::Stale
    );
    assert_eq!(
        store.add_consistency_group(
            chat_id,
            "ws",
            "g-13px",
            "page-1",
            &off_scale_group("13px"),
            "",
            |_| "Pricing".into(),
            Some(ticket),
        ),
        AddConsistencyGroupOutcome::Stale
    );
    assert!(ids(&store, chat_id).is_empty());
}

/// ts: a second press on the same token is already
#[test]
fn a_second_press_on_the_same_token_is_already() {
    let store = ElementChipStore::new();
    let chat_id = "chat-token";
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t1", "colors.primary", "web", "#1A1C1E"), None, None),
        AddChipOutcome::Added
    );
    assert_eq!(store.room(chat_id, "ws", &token_chip("t2", "colors.primary", "web", "#000000")), ChipRoom::Already);
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t2", "colors.primary", "web", "#000000"), None, None),
        AddChipOutcome::Already
    );
    assert_eq!(
        store.add(
            chat_id,
            "ws",
            token_chip("t3", "components.button-primary.backgroundColor", "web", "#1A1C1E"),
            None,
            None
        ),
        AddChipOutcome::Added
    );
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t4", "colors.primary", "docs", "#1A1C1E"), None, None),
        AddChipOutcome::Added
    );
    assert_eq!(ids(&store, chat_id), vec!["t1", "t3", "t4"]);
    let DesignChip::Token(first) = &store.peek(chat_id).unwrap().chips[0] else {
        panic!("expected token chip");
    };
    assert_eq!(first.value, "#1A1C1E");
}

/// ts: a second Draft for one app root is already
#[test]
fn a_second_draft_for_one_app_root_is_already() {
    let store = ElementChipStore::new();
    let chat_id = "chat-draft";
    assert_eq!(store.add(chat_id, "ws", draft_chip("r1", "web"), None, None), AddChipOutcome::Added);
    assert_eq!(store.room(chat_id, "ws", &draft_chip("r2", "web")), ChipRoom::Already);
    assert_eq!(store.add(chat_id, "ws", draft_chip("r2", "web"), None, None), AddChipOutcome::Already);
    assert_eq!(store.add(chat_id, "ws", draft_chip("r3", "docs"), None, None), AddChipOutcome::Added);
    assert_eq!(ids(&store, chat_id), vec!["r1", "r3"]);
}

/// ts: at 8 chips a token chip is full
#[test]
fn at_8_chips_a_token_chip_is_full() {
    let store = ElementChipStore::new();
    let chat_id = "chat-token-full";
    for i in 0..7 {
        assert_eq!(store.add(chat_id, "ws", chip(&format!("e{i}")), None, None), AddChipOutcome::Added);
    }
    assert_eq!(store.add(chat_id, "ws", draft_chip("r1", "web"), None, None), AddChipOutcome::Added);
    assert_eq!(store.room(chat_id, "ws", &token_chip("t1", "colors.primary", "web", "#1A1C1E")), ChipRoom::Full);
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t1", "colors.primary", "web", "#1A1C1E"), None, None),
        AddChipOutcome::Full
    );
    assert_eq!(store.add(chat_id, "ws", draft_chip("r2", "docs"), None, None), AddChipOutcome::Full);
    assert_eq!(store.room(chat_id, "ws", &draft_chip("r3", "web")), ChipRoom::Already);
    assert_eq!(ids(&store, chat_id).len(), 8);
}

/// ts: a token or draft chip add a clear overtook is dropped
#[test]
fn a_token_or_draft_chip_add_a_clear_overtook_is_dropped() {
    let store = ElementChipStore::new();
    let chat_id = "chat-stale-token";
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t0", "rounded.md", "web", "#1A1C1E"), None, None),
        AddChipOutcome::Added
    );
    let ticket = store.ticket(chat_id);
    store.clear(chat_id);
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t1", "colors.primary", "web", "#1A1C1E"), None, Some(ticket)),
        AddChipOutcome::Stale
    );
    assert_eq!(store.add(chat_id, "ws", draft_chip("r1", "web"), None, Some(ticket)), AddChipOutcome::Stale);
    assert!(ids(&store, chat_id).is_empty());
    let fresh = store.ticket(chat_id);
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t1", "colors.primary", "web", "#1A1C1E"), None, Some(fresh)),
        AddChipOutcome::Added
    );
}

/// ts: undo after a failed send puts token and draft chips back
#[test]
fn undo_after_a_failed_send_puts_token_and_draft_chips_back() {
    let store = ElementChipStore::new();
    let chat_id = "chat-undo-token";
    assert_eq!(
        store.add(chat_id, "ws", token_chip("t1", "colors.primary", "web", "#1A1C1E"), None, None),
        AddChipOutcome::Added
    );
    assert_eq!(store.add(chat_id, "ws", draft_chip("r1", "web"), None, None), AddChipOutcome::Added);
    let taken = store.take(chat_id, &["t1", "r1"]).unwrap();
    assert!(ids(&store, chat_id).is_empty());
    taken.undo();
    assert_eq!(ids(&store, chat_id), vec!["t1", "r1"]);
}

/// ts: a second directions chip for the page is already; a second adopt chip for the set replaces the first in place, even at 8
#[test]
fn a_second_directions_chip_is_already_and_a_second_adopt_chip_replaces_in_place_even_at_8() {
    let store = ElementChipStore::new();
    let chat_id = "chat-dir-adopt";
    assert_eq!(store.add(chat_id, "ws", directions_chip("x1", "/pricing", "web"), None, None), AddChipOutcome::Added);
    assert_eq!(store.room(chat_id, "ws", &directions_chip("x2", "/pricing?plan=pro", "web")), ChipRoom::Already);
    assert_eq!(
        store.add(chat_id, "ws", directions_chip("x2", "/pricing?plan=pro", "web"), None, None),
        AddChipOutcome::Already
    );
    assert_eq!(store.add(chat_id, "ws", adopt_chip("a1", 2, "o"), None, None), AddChipOutcome::Added);
    for i in 0..6 {
        assert_eq!(store.add(chat_id, "ws", chip(&format!("e{i}")), None, None), AddChipOutcome::Added);
    }
    assert_eq!(ids(&store, chat_id).len(), 8);

    assert_eq!(store.room(chat_id, "ws", &adopt_chip("a2", 3, "o")), ChipRoom::Replace);
    assert_eq!(store.add(chat_id, "ws", adopt_chip("a2", 3, "o"), None, None), AddChipOutcome::Replaced);
    assert_eq!(ids(&store, chat_id), vec!["x1", "a2", "e0", "e1", "e2", "e3", "e4", "e5"]);
    let DesignChip::Adopt(second) = &store.peek(chat_id).unwrap().chips[1] else {
        panic!("expected adopt chip");
    };
    assert_eq!(second.direction.n, 3);
    assert_eq!(store.add(chat_id, "ws", adopt_chip("a3", 2, "other-original"), None, None), AddChipOutcome::Full);
    assert_eq!(store.add(chat_id, "ws", directions_chip("x3", "/about", "web"), None, None), AddChipOutcome::Full);
}
