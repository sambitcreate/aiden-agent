//! port-of: renderer/lib/browser-floating-layout.test.ts

use aiden_browser::ui_state::{
    BrowserFloatingEdge, BrowserFloatingFrame, BrowserFloatingSize, browser_floating_content_bounds,
    browser_floating_frame, resize_browser_floating_frame,
};

const SOURCE: BrowserFloatingSize = BrowserFloatingSize { width: 1280.0, height: 720.0 };
const CONTAINER: BrowserFloatingSize = BrowserFloatingSize { width: 780.0, height: 650.0 };
const CHROME_HEIGHT: f64 = 114.0;

/// ts: floating browser preserves source aspect ratio and anchors above chat
#[test]
fn floating_browser_preserves_source_aspect_ratio_and_anchors_above_chat() {
    assert_eq!(
        browser_floating_frame(SOURCE, CONTAINER, CHROME_HEIGHT, None, None),
        BrowserFloatingFrame { x: 448.0, y: 12.0, width: 320.0, height: 294.0 }
    );
}

/// ts: dragging clamps every edge to the chat column and window shrink fits saved size
#[test]
fn dragging_clamps_every_edge_to_the_chat_column_and_window_shrink_fits_saved_size() {
    assert_eq!(
        browser_floating_frame(SOURCE, CONTAINER, CHROME_HEIGHT, Some(320.0), Some((-100.0, 9999.0))),
        BrowserFloatingFrame { x: 12.0, y: 344.0, width: 320.0, height: 294.0 }
    );
    let smaller = browser_floating_frame(
        SOURCE,
        BrowserFloatingSize { width: 220.0, height: 320.0 },
        CHROME_HEIGHT,
        Some(900.0),
        Some((500.0, 400.0)),
    );
    assert_eq!(smaller.width, 196.0);
    assert_eq!(smaller.x, 12.0);
    assert!(smaller.y + smaller.height <= 308.0);
    assert_eq!(browser_floating_frame(SOURCE, CONTAINER, CHROME_HEIGHT, Some(900.0), None).width, 756.0);
}

/// ts: all resize edges preserve opposite anchors, page ratio and container bounds
#[test]
fn all_resize_edges_preserve_opposite_anchors_page_ratio_and_container_bounds() {
    let start = browser_floating_frame(SOURCE, CONTAINER, CHROME_HEIGHT, Some(320.0), Some((230.0, 160.0)));
    for edge in [
        BrowserFloatingEdge::North,
        BrowserFloatingEdge::South,
        BrowserFloatingEdge::East,
        BrowserFloatingEdge::West,
        BrowserFloatingEdge::Northwest,
        BrowserFloatingEdge::Northeast,
        BrowserFloatingEdge::Southwest,
        BrowserFloatingEdge::Southeast,
    ] {
        let west =
            matches!(edge, BrowserFloatingEdge::West | BrowserFloatingEdge::Northwest | BrowserFloatingEdge::Southwest);
        let north = matches!(
            edge,
            BrowserFloatingEdge::North | BrowserFloatingEdge::Northwest | BrowserFloatingEdge::Northeast
        );
        let next = resize_browser_floating_frame(
            start,
            edge,
            (if west { -90.0 } else { 90.0 }, if north { -70.0 } else { 70.0 }),
            SOURCE,
            CONTAINER,
            CHROME_HEIGHT,
        );
        assert!(next.x >= 12.0 && next.y >= 12.0, "{edge:?}");
        assert!(
            next.x + next.width <= CONTAINER.width - 12.0 && next.y + next.height <= CONTAINER.height - 12.0,
            "{edge:?}"
        );
        assert!(((next.height - CHROME_HEIGHT) - next.width * SOURCE.height / SOURCE.width).abs() < 1.0, "{edge:?}");
        if west {
            assert_eq!(next.x + next.width, start.x + start.width, "{edge:?}");
        }
        if north {
            assert_eq!(next.y + next.height, start.y + start.height, "{edge:?}");
        }
    }
}

/// ts: portrait pages and constrained windows never grow beyond their source
#[test]
fn portrait_pages_and_constrained_windows_never_grow_beyond_their_source() {
    let portrait = browser_floating_frame(
        BrowserFloatingSize { width: 390.0, height: 844.0 },
        CONTAINER,
        CHROME_HEIGHT,
        None,
        None,
    );
    assert!(portrait.height <= CONTAINER.height - 24.0);
    assert!(portrait.width <= 390.0);
    let huge = browser_floating_frame(
        BrowserFloatingSize { width: 320.0, height: 180.0 },
        BrowserFloatingSize { width: 2000.0, height: 2000.0 },
        CHROME_HEIGHT,
        Some(1000.0),
        None,
    );
    assert_eq!(huge.width, 320.0);
}

/// ts: floating over chat cannot cover the app toolbar or an overlaid Environment close button
#[test]
fn floating_over_chat_cannot_cover_the_app_toolbar_or_an_overlaid_environment_close_button() {
    let content = browser_floating_content_bounds(
        BrowserFloatingFrame { x: 272.0, y: 0.0, width: 1008.0, height: 800.0 },
        Some(BrowserFloatingFrame { x: 272.0, y: 0.0, width: 1008.0, height: 52.0 }),
        None,
        &[BrowserFloatingFrame { x: 708.0, y: 12.0, width: 560.0, height: 776.0 }],
    );
    assert_eq!(content, BrowserFloatingFrame { x: 272.0, y: 52.0, width: 436.0, height: 748.0 });
    let container = BrowserFloatingSize { width: content.width, height: content.height };
    let player = browser_floating_frame(SOURCE, container, CHROME_HEIGHT, None, None);
    assert!(content.x + player.x + player.width < 708.0);
    assert!(content.y + player.y > 52.0);
    let dragged = browser_floating_frame(SOURCE, container, CHROME_HEIGHT, Some(9999.0), Some((9999.0, -1000.0)));
    assert!(content.x + dragged.x + dragged.width < 708.0);
    assert!(content.y + dragged.y > 52.0);
}

/// ts: closing side surfaces expands usable chat bounds while terminal and composer stay excluded
#[test]
fn closing_side_surfaces_expands_usable_chat_bounds_while_terminal_and_composer_stay_excluded() {
    let viewport = BrowserFloatingFrame { x: 272.0, y: 0.0, width: 1008.0, height: 600.0 };
    let toolbar = BrowserFloatingFrame { x: 272.0, y: 0.0, width: 1008.0, height: 52.0 };
    let composer = BrowserFloatingFrame { x: 350.0, y: 420.0, width: 700.0, height: 180.0 };
    let closed = browser_floating_content_bounds(viewport, Some(toolbar), Some(composer), &[]);
    assert_eq!(closed, BrowserFloatingFrame { x: 272.0, y: 52.0, width: 1008.0, height: 368.0 });
    let quick_view = browser_floating_content_bounds(
        viewport,
        Some(toolbar),
        Some(composer),
        &[BrowserFloatingFrame { x: 960.0, y: 56.0, width: 300.0, height: 200.0 }],
    );
    assert_eq!(quick_view.width, 688.0);
    let pinned = browser_floating_content_bounds(
        BrowserFloatingFrame { width: 448.0, ..viewport },
        Some(BrowserFloatingFrame { width: 448.0, ..toolbar }),
        Some(composer),
        &[BrowserFloatingFrame { x: 720.0, y: 0.0, width: 560.0, height: 800.0 }],
    );
    assert_eq!(pinned.width, 448.0);
}

/// ts: an empty chat composer reserves space before a tall page is fitted or resized
#[test]
fn an_empty_chat_composer_reserves_space_before_a_tall_page_is_fitted_or_resized() {
    let composer = BrowserFloatingFrame { x: 400.0, y: 625.0, width: 800.0, height: 124.0 };
    let content = browser_floating_content_bounds(
        BrowserFloatingFrame { x: 272.0, y: 0.0, width: 1008.0, height: 780.0 },
        Some(BrowserFloatingFrame { x: 272.0, y: 0.0, width: 1008.0, height: 52.0 }),
        Some(composer),
        &[],
    );
    let container = BrowserFloatingSize { width: content.width, height: content.height };
    let tall = BrowserFloatingSize { width: 560.0, height: 1200.0 };
    let player = browser_floating_frame(tall, container, CHROME_HEIGHT, None, None);
    assert!(content.y + player.y + player.height <= composer.y - 12.0);
    let expanded = resize_browser_floating_frame(
        player,
        BrowserFloatingEdge::Southeast,
        (1000.0, 1000.0),
        tall,
        container,
        CHROME_HEIGHT,
    );
    assert!(content.y + expanded.y + expanded.height <= composer.y - 12.0);
}
