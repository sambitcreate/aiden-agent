//! port-of: main/services/design-canvas/components/place-component-cards.test.ts

use aiden_design_canvas::components::place_component_cards::{
    ComponentGridCardSpec, PlaceComponentCardGridInput, PlaceComponentCardGridResult, place_component_card_grid,
};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::schema::{DesignAuthor, DesignCanvasLimits, DesignFrame, DesignFrameKind, empty_design_canvas};

fn make_spec(i: usize) -> ComponentGridCardSpec {
    ComponentGridCardSpec {
        app_root: ".".to_owned(),
        component_file: "src/Button.canvas.tsx".to_owned(),
        export_name: format!("Card{i}"),
        title: format!("Card{i}"),
        viewport: AppViewport { width: 400, height: 240 },
        scale: 1.0,
    }
}

fn make_existing_notes(count: usize, page_id: &str) -> Vec<DesignFrame> {
    (0..count)
        .map(|i| {
            let mut f = DesignFrame::new(format!("existing-{i}"), DesignFrameKind::Note, format!("N{i}"), page_id);
            f.text = Some("x".to_owned());
            f.x = (i * 10) as f64;
            f.y = 0.0;
            f.w = 200.0;
            f.h = 100.0;
            f.created_by = DesignAuthor::Person;
            f
        })
        .collect()
}

/// ts: enforces framesPerPage cap and reports truncated: true without exceeding the page limit (Main m5)
#[test]
fn enforces_frames_per_page_cap_and_reports_truncated_without_exceeding_page_limit() {
    let mut doc = empty_design_canvas();
    let page_id = doc.pages[0].id.clone();
    doc.frames = make_existing_notes(DesignCanvasLimits::FRAMES_PER_PAGE - 4, &page_id);

    let cards: Vec<ComponentGridCardSpec> = (0..6).map(make_spec).collect();
    let mut seq = 0usize;
    let res = place_component_card_grid(
        &doc,
        PlaceComponentCardGridInput {
            cards: &cards,
            page_id: &page_id,
            view: DesignBox { x: 0.0, y: 0.0, w: 1200.0, h: 800.0 },
            created_by: DesignAuthor::Person,
            group_title: Some("Button"),
        },
        || {
            seq += 1;
            format!("new-{seq}")
        },
    );

    let PlaceComponentCardGridResult::Placed { doc: next_doc, placed_ids, group_id, truncated } = res else {
        panic!("expected Placed");
    };
    assert!(truncated, "must report truncated when framesPerPage stops placement");
    assert_eq!(placed_ids.len(), 3, "places 1 group + 3 cards = 4 slots");
    assert!(group_id.is_some(), "creates group when room >= 3");
    assert_eq!(
        next_doc.frames.iter().filter(|f| f.page_id == page_id).count(),
        DesignCanvasLimits::FRAMES_PER_PAGE,
        "never exceeds framesPerPage"
    );
}

/// ts: skips group when only 2 slots remain and returns full when 0 slots remain
#[test]
fn skips_group_when_only_2_slots_remain_and_returns_full_when_0_slots_remain() {
    let mut doc = empty_design_canvas();
    let page_id = doc.pages[0].id.clone();
    doc.frames = make_existing_notes(DesignCanvasLimits::FRAMES_PER_PAGE - 2, &page_id);

    let cards = [make_spec(1), make_spec(2), make_spec(3)];
    let mut seq = 0usize;
    let two_left = place_component_card_grid(
        &doc,
        PlaceComponentCardGridInput {
            cards: &cards,
            page_id: &page_id,
            view: DesignBox { x: 0.0, y: 0.0, w: 1200.0, h: 800.0 },
            created_by: DesignAuthor::Aiden,
            group_title: Some("Button"),
        },
        || {
            seq += 1;
            format!("new-{seq}")
        },
    );

    let PlaceComponentCardGridResult::Placed { doc: next_doc, placed_ids, group_id, truncated } = two_left else {
        panic!("expected Placed");
    };
    assert_eq!(group_id, None);
    assert_eq!(placed_ids.len(), 2);
    assert!(truncated);
    assert_eq!(next_doc.frames.len(), DesignCanvasLimits::FRAMES_PER_PAGE);

    let zero_left = place_component_card_grid(
        &next_doc,
        PlaceComponentCardGridInput {
            cards: &[make_spec(4)],
            page_id: &page_id,
            view: DesignBox { x: 0.0, y: 0.0, w: 1200.0, h: 800.0 },
            created_by: DesignAuthor::Aiden,
            group_title: None,
        },
        || {
            seq += 1;
            format!("new-{seq}")
        },
    );
    assert_eq!(zero_left, PlaceComponentCardGridResult::Full);
}
