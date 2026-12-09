//! port-of: main/services/generative-ui-placements.test.ts

use aiden_genui_core::placements::{
    ArtifactPlacementLedger, ChatImagePlacementV1, HtmlArtifactLayout, HtmlArtifactPlacementV1,
    image_attachment_placements, present_placed_image,
};

/// ts: placements use the timeline's public call ids, not raw provider ids
#[test]
fn placements_use_the_timelines_public_call_ids_not_raw_provider_ids() {
    let mut ledger = ArtifactPlacementLedger::new();
    ledger.record("media-a", "toolu_01RAWPROVIDERID", HtmlArtifactLayout::Column);
    ledger.set_resolver(|raw| (raw == "toolu_01RAWPROVIDERID").then(|| "call-3".to_owned()));
    assert_eq!(ledger.public_id_for("media-a").as_deref(), Some("call-3"));
    assert_eq!(
        ledger.placements_for(&["media-a"]),
        Some(vec![HtmlArtifactPlacementV1 {
            media_id: "media-a".to_owned(),
            tool_call_id: "call-3".to_owned(),
            layout: None,
        }])
    );
}

/// ts: the first producing call wins and unresolvable calls are omitted
#[test]
fn the_first_producing_call_wins_and_unresolvable_calls_are_omitted() {
    let mut ledger = ArtifactPlacementLedger::new();
    ledger.set_resolver(|raw| match raw {
        "first" => Some("call-1".to_owned()),
        "second" => Some("call-2".to_owned()),
        _ => None,
    });
    ledger.record("media-a", "first", HtmlArtifactLayout::Column);
    ledger.record("media-a", "second", HtmlArtifactLayout::Column);
    ledger.record("media-b", "unknown", HtmlArtifactLayout::Column);
    assert_eq!(ledger.public_id_for("media-a").as_deref(), Some("call-1"));
    assert_eq!(ledger.public_id_for("media-b"), None);
    assert_eq!(
        ledger.placements_for(&["media-a", "media-b"]),
        Some(vec![HtmlArtifactPlacementV1 {
            media_id: "media-a".to_owned(),
            tool_call_id: "call-1".to_owned(),
            layout: None,
        }])
    );
    assert_eq!(ledger.placements_for(&[]), None);
}

/// ts: a revision keeps the first call's position but takes the latest layout
#[test]
fn a_revision_keeps_the_first_calls_position_but_takes_the_latest_layout() {
    let mut ledger = ArtifactPlacementLedger::new();
    ledger.set_resolver(|raw| match raw {
        "first" => Some("call-1".to_owned()),
        "second" => Some("call-2".to_owned()),
        "third" => Some("call-3".to_owned()),
        _ => None,
    });
    ledger.record("media-a", "first", HtmlArtifactLayout::Column);
    ledger.record("media-a", "second", HtmlArtifactLayout::Wide);
    ledger.record("media-b", "third", HtmlArtifactLayout::Column);
    assert_eq!(ledger.layout_for("media-a"), HtmlArtifactLayout::Wide);
    assert_eq!(
        ledger.placements_for(&["media-a", "media-b"]),
        Some(vec![
            HtmlArtifactPlacementV1 {
                media_id: "media-a".to_owned(),
                tool_call_id: "call-1".to_owned(),
                layout: Some("wide".to_owned()),
            },
            HtmlArtifactPlacementV1 { media_id: "media-b".to_owned(), tool_call_id: "call-3".to_owned(), layout: None },
        ])
    );
    ledger.record("media-a", "third", HtmlArtifactLayout::Column);
    assert_eq!(
        ledger.placements_for(&["media-a"]),
        Some(vec![HtmlArtifactPlacementV1 {
            media_id: "media-a".to_owned(),
            tool_call_id: "call-1".to_owned(),
            layout: None,
        }])
    );
}

/// ts: generated image placements persist only kept attachments with resolvable calls
#[test]
fn generated_image_placements_persist_only_kept_attachments_with_resolvable_calls() {
    let mut ledger = ArtifactPlacementLedger::new();
    ledger.set_resolver(|raw| match raw {
        "toolu_a" => Some("call-1".to_owned()),
        "toolu_b" => Some("call-2".to_owned()),
        _ => None,
    });
    ledger.record("img-a", "toolu_a", HtmlArtifactLayout::Column);
    ledger.record("img-b", "toolu_b", HtmlArtifactLayout::Column);
    ledger.record("img-lost", "toolu_unknown", HtmlArtifactLayout::Column);
    let placements = image_attachment_placements(&ledger, &["img-b", "img-lost", "upload"]);
    assert_eq!(
        placements,
        Some(vec![ChatImagePlacementV1 { attachment_id: "img-b".to_owned(), tool_call_id: "call-2".to_owned() }])
    );
    assert_eq!(image_attachment_placements(&ledger, &["upload"]), None);
}

/// ts: every presented image is placed and announced at its own call, whatever tool produced it
#[test]
fn every_presented_image_is_placed_and_announced_at_its_own_call_whatever_tool_produced_it() {
    let mut ledger = ArtifactPlacementLedger::new();
    ledger.set_resolver(|raw| match raw {
        "toolu_show" => Some("call-1".to_owned()),
        "toolu_share" => Some("call-2".to_owned()),
        "toolu_generate" => Some("call-3".to_owned()),
        _ => None,
    });
    let mut events = Vec::new();
    present_placed_image(&mut ledger, "shown", "toolu_show", |id| events.push(("shown", id)));
    present_placed_image(&mut ledger, "shared_a", "toolu_share", |id| events.push(("shared_a", id)));
    present_placed_image(&mut ledger, "generated", "toolu_generate", |id| events.push(("generated", id)));
    assert_eq!(
        events,
        vec![
            ("shown", Some("call-1".to_owned())),
            ("shared_a", Some("call-2".to_owned())),
            ("generated", Some("call-3".to_owned())),
        ]
    );
    assert_eq!(
        image_attachment_placements(&ledger, &["shared_a", "shown", "generated"]),
        Some(vec![
            ChatImagePlacementV1 { attachment_id: "shared_a".to_owned(), tool_call_id: "call-2".to_owned() },
            ChatImagePlacementV1 { attachment_id: "shown".to_owned(), tool_call_id: "call-1".to_owned() },
            ChatImagePlacementV1 { attachment_id: "generated".to_owned(), tool_call_id: "call-3".to_owned() },
        ])
    );
}

/// ts: an image presented before its call resolves is announced without a call id and placed once it does
#[test]
fn an_image_presented_before_its_call_resolves_is_announced_without_a_call_id_and_placed_once_it_does() {
    let mut ledger = ArtifactPlacementLedger::new();
    let mut announced = None;
    present_placed_image(&mut ledger, "shown", "toolu_late", |id| announced = Some(id));
    assert_eq!(announced, Some(None));
    ledger.set_resolver(|raw| (raw == "toolu_late").then(|| "call-4".to_owned()));
    assert_eq!(
        image_attachment_placements(&ledger, &["shown"]),
        Some(vec![ChatImagePlacementV1 { attachment_id: "shown".to_owned(), tool_call_id: "call-4".to_owned() }])
    );
}
