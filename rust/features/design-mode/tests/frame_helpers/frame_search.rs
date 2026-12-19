//! port-of: renderer/design/frame-search.test.ts

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignPage, DesignShapeKind,
    empty_design_canvas,
};
use aiden_feature_design_mode::frame_helpers::frame_search::{FRAME_SEARCH_LIMIT, frame_search_items, search_frames};

fn note_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, "page-1");
    f.w = 200.0;
    f.h = 120.0;
    f.created_by = DesignAuthor::Person;
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.pages = vec![
        DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
        DesignPage { id: "page-2".to_owned(), name: "Checkout".to_owned(), named_for: None },
    ];
    doc.frames = frames;
    doc
}

/// ts: lists frames of every page, the page on screen first, without connectors, strokes or hidden frames
#[test]
fn lists_frames_of_every_page_on_screen_first_excluding_lines_and_hidden() {
    let mut right = note_frame("first page, right");
    right.x = 500.0;
    let mut left = note_frame("first page, left");
    left.x = 0.0;
    let mut lower = note_frame("on screen, lower");
    lower.page_id = "page-2".to_owned();
    lower.y = 400.0;
    let mut upper = note_frame("on screen, upper");
    upper.page_id = "page-2".to_owned();
    upper.y = 0.0;
    let mut arrow = note_frame("arrow");
    arrow.kind = DesignFrameKind::Connector;
    arrow.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: None, side: None },
        DesignConnectorEnd { x: 10.0, y: 10.0, frame_id: None, side: None },
    ]);
    let mut pencil = note_frame("pencil");
    pencil.kind = DesignFrameKind::Stroke;
    pencil.points = Some(vec![[0.0, 0.0], [1.0, 1.0]]);
    let mut hidden = note_frame("tucked away");
    hidden.hidden = Some(true);

    let doc = canvas(vec![right, left, lower, upper, arrow, pencil, hidden]);
    let items = frame_search_items(&doc, "page-2");
    assert_eq!(
        items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
        vec!["on screen, upper", "on screen, lower", "first page, left", "first page, right"]
    );
    assert_eq!(
        items.iter().map(|i| i.page_name.as_str()).collect::<Vec<_>>(),
        vec!["Checkout", "Checkout", "Page 1", "Page 1"]
    );
}

/// ts: an app frame matches by its route and label, a file frame by its path and its file name, a note by its words
#[test]
fn matches_app_route_label_file_path_basename_and_note_words() {
    let mut app = note_frame("app");
    app.kind = DesignFrameKind::App;
    app.title = "Storefront".to_owned();
    app.route = Some("/pricing".to_owned());
    app.label = Some("Dark".to_owned());
    app.app_root = Some(".".to_owned());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.scale = Some(0.25);

    let mut page = note_frame("page");
    page.kind = DesignFrameKind::File;
    page.title = "Hero".to_owned();
    page.path = Some("design/landing/hero.html".to_owned());

    let mut sticky = note_frame("sticky");
    sticky.kind = DesignFrameKind::Note;
    sticky.title = "Note".to_owned();
    sticky.text = Some("Remember the **refund** policy".to_owned());

    let items = frame_search_items(&canvas(vec![app, page, sticky]), "page-1");
    let found = |q: &str| search_frames(&items, q).into_iter().map(|m| m.item.frame_id).collect::<Vec<_>>();
    assert_eq!(found("pricing"), vec!["app"]);
    assert_eq!(found("dark"), vec!["app"]);
    assert_eq!(found("landing"), vec!["page"]);
    assert_eq!(found("hero.html"), vec!["page"]);
    assert_eq!(found("refund"), vec!["sticky"]);

    // Keyword match highlights nothing; title match highlights ranges.
    assert!(search_frames(&items, "pricing")[0].ranges.is_empty());
    assert!(!search_frames(&items, "store")[0].ranges.is_empty());
    assert_eq!(items.iter().find(|i| i.frame_id == "app").expect("app").detail, "/pricing");
    assert_eq!(items.iter().find(|i| i.frame_id == "page").expect("page").detail, "hero.html");
}

/// ts: an untitled shape is named as the side panel names it
#[test]
fn untitled_shape_and_text_use_panel_names() {
    let mut oval = note_frame("oval");
    oval.kind = DesignFrameKind::Shape;
    oval.shape = Some(DesignShapeKind::Oval);
    oval.title = String::new();

    let mut words = note_frame("words");
    words.kind = DesignFrameKind::Text;
    words.title = String::new();
    words.text = Some("Hello there".to_owned());

    let items = frame_search_items(&canvas(vec![oval, words]), "page-1");
    let mut titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(titles, vec!["Hello there", "Oval"]);
    assert_eq!(items.iter().find(|i| i.frame_id == "oval").expect("oval").detail, "Oval");
}

/// ts: a row for another page names that page
#[test]
fn row_for_another_page_names_that_page() {
    let here = note_frame("here");
    let mut there = note_frame("there");
    there.kind = DesignFrameKind::File;
    there.path = Some("a/b.html".to_owned());
    there.page_id = "page-2".to_owned();

    let items = frame_search_items(&canvas(vec![here, there]), "page-1");
    assert_eq!(items.iter().find(|i| i.frame_id == "here").expect("here").detail, "Note");
    assert_eq!(items.iter().find(|i| i.frame_id == "there").expect("there").detail, "Checkout · b.html");
}

/// ts: an empty query lists the first 50; a query never lists more than 50
#[test]
fn empty_query_and_search_capped_at_fifty() {
    let frames: Vec<DesignFrame> = (0..120)
        .map(|index| {
            let mut f = note_frame(&format!("card {index}"));
            f.x = f64::from(index * 300);
            f
        })
        .collect();
    let items = frame_search_items(&canvas(frames), "page-1");
    assert_eq!(items.len(), 120);
    let all = search_frames(&items, "");
    assert_eq!(all.len(), FRAME_SEARCH_LIMIT);
    assert_eq!(all[0].item.title, "card 0");
    assert_eq!(search_frames(&items, "card").len(), FRAME_SEARCH_LIMIT);
}

#[test]
fn strips_diacritics_matches_all_words_across_keywords_and_uses_utf16_ranges_and_cap() {
    let mut cafe = note_frame("cafe");
    cafe.title = "Café Menu".to_owned();

    let mut hero = note_frame("hero");
    hero.kind = DesignFrameKind::App;
    hero.title = "Hero".to_owned();
    hero.route = Some("/pricing".to_owned());
    hero.app_root = Some(".".to_owned());

    let mut emoji = note_frame("emoji");
    emoji.title = "🎨 Hero".to_owned();
    // 100 emoji = 200 UTF-16 code units; "tail" falls past the 200 UTF-16 cap.
    emoji.text = Some(format!("{}tail", "😀".repeat(100)));

    let items = frame_search_items(&canvas(vec![cafe, hero, emoji]), "page-1");

    // NFD diacritic folding: "cafe" finds "Café Menu".
    let cafe_hits = search_frames(&items, "cafe");
    assert_eq!(cafe_hits.len(), 1);
    assert_eq!(cafe_hits[0].item.frame_id, "cafe");
    assert_eq!(cafe_hits[0].ranges, vec![0..4]);

    // All-words tier counts words across title + keywords.
    let all_words = search_frames(&items, "hero pricing");
    assert_eq!(all_words.len(), 1);
    assert_eq!(all_words[0].item.frame_id, "hero");
    assert_eq!(all_words[0].ranges, vec![0..4]);

    // Astral emoji title produces UTF-16 highlight range (🎨 is 2 UTF-16 units + space = 3).
    let emoji_hits = search_frames(&items, "Hero");
    let emoji_match = emoji_hits.iter().find(|m| m.item.frame_id == "emoji").expect("emoji frame matched");
    assert_eq!(emoji_match.ranges, vec![3..7]);

    // Keyword snippet is capped at 200 UTF-16 code units, so "tail" past 100 emoji is not indexed.
    assert!(search_frames(&items, "tail").is_empty());
}
