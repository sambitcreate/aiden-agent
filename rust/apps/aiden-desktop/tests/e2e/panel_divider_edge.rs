//! port-of: tests/e2e/workspace-panel.spec.ts
//!
//! The right panels resize from anywhere along their edge (main #1276), with main's probe
//! (`tests/e2e/panel-divider-edge.ts`). The Bot panel's half of it is in `bots_sidebar_panel`.

use aiden_desktop::environment_ui::{ENVIRONMENT_PANEL_KEY, ENVIRONMENT_RESIZE_KEY, ENVIRONMENT_SURFACE_MODE_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::panel::BROWSER_VIEWPORT_SLOT_KEY;
use rune::Pick;

use crate::workspace_panel::{
    LoopbackHttpBrowserEngine, fill_launcher_url_and_enter, open_environment_panel, separator_valuenow,
    spawn_fixture_http_server,
};

/// How a panel's divider takes a press down the panel's height (`DividerEdge`).
#[derive(Debug)]
pub(crate) struct DividerEdge {
    pub panel_left: f32,
    pub left: f32,
    /// Points of the divider where a press would reach something else.
    pub misses: Vec<(f32, f32, String)>,
    /// The fewest columns a probed row offers a press, the browser's page left out.
    pub narrowest_row: usize,
    pub page_left: Option<f32>,
    /// The probed rows: beside the panel's top, its middle and its bottom.
    pub rows: [f32; 3],
}

/// Probes the divider `resize` of the panel `panel` (`probeDividerEdge`). A press can't land where
/// the browser's page covers the panel: it sits above the whole window. Rune's window-drag areas
/// need no rule of their own, since a control over one takes the press.
pub(crate) fn probe_divider_edge(app: &AppHarness, panel: &str, resize: &str) -> DividerEdge {
    let node = app.h.by_key(resize).expect("the divider");
    let [left, _, width, _] = node.info.target;
    let [px, py, _, ph] = app.h.by_key(panel).expect("the panel").info.rect;
    let page = app.h.by_key(BROWSER_VIEWPORT_SLOT_KEY).map(|slot| slot.info.rect).filter(|page| page[2] > 0.0);
    let covered =
        |x: f32, y: f32| page.is_some_and(|[bx, by, bw, bh]| x >= bx && x < bx + bw && y >= by && y < by + bh);
    let rows = [py + 8.0, py + ph / 2.0, py + ph - 8.0];
    let mut misses = Vec::new();
    let mut narrowest_row = usize::MAX;
    for y in rows {
        let mut offered = 0;
        let mut x = left.ceil();
        while x < left + width {
            if !covered(x, y) {
                offered += 1;
                let hit = app.h.rt.element_at_with(x, y, Pick::new().interactive(true));
                let hit = hit.map_or_else(|| "nothing".to_owned(), |hit| hit.path().to_owned());
                if hit != node.info.path && !hit.starts_with(&format!("{}/", node.info.path)) {
                    misses.push((x, y, hit));
                }
            }
            x += 1.0;
        }
        narrowest_row = narrowest_row.min(offered);
    }
    DividerEdge { panel_left: px, left, misses, narrowest_row, page_left: page.map(|page| page[0]), rows }
}

fn surface_mode(app: &AppHarness) -> Option<String> {
    app.h.by_key(ENVIRONMENT_SURFACE_MODE_KEY)?.info.description
}

fn edge(app: &AppHarness) -> DividerEdge {
    probe_divider_edge(app, ENVIRONMENT_PANEL_KEY, ENVIRONMENT_RESIZE_KEY)
}

fn drag(app: &mut AppHarness, from: (f32, f32), dx: f32) {
    app.h.hover_at(from.0, from.1);
    app.h.rt.pointer_down(from.0, from.1);
    for step in 1..=4 {
        app.h.rt.pointer_move(from.0 + dx * step as f32 / 4.0, from.1);
        app.h.rt.frame(0.0);
    }
    app.h.rt.pointer_up(from.0 + dx, from.1);
    app.pump();
}

/// ts: the Environment panel resizes from anywhere along its edge, beside a browser page too
#[test]
fn the_environment_panel_resizes_from_anywhere_along_its_edge_beside_a_browser_page_too() {
    let (port, stop) =
        spawn_fixture_http_server(|_| "<title>Edge fixture</title><h1>Edge fixture page</h1>".to_owned());
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| s.services.browser.set_engine_for_tests(std::sync::Arc::new(LoopbackHttpBrowserEngine)));
    app.resize((1600.0, 900.0));
    open_environment_panel(&mut app);
    assert_eq!(surface_mode(&app).as_deref(), Some("tools-pinned"));
    fill_launcher_url_and_enter(&mut app, &format!("http://127.0.0.1:{port}"));
    app.wait_until("the page's tab", |a| a.role("tab", "Edge fixture").is_some());
    app.h.settle();

    // The target straddles the edge, so part of it is over the chat, clear of the browser's page.
    let pinned = edge(&app);
    assert!(pinned.left <= pinned.panel_left - 3.0, "{pinned:?}");
    assert!(pinned.page_left.expect("the page's area") >= pinned.panel_left, "{pinned:?}");
    assert!(pinned.misses.is_empty(), "{pinned:?}");
    assert!(pinned.narrowest_row >= 4, "{pinned:?}");

    // A drag that starts over the chat, beside the tab strip and beside the page, resizes.
    assert_eq!(separator_valuenow(&app), Some(560.0));
    let [top, middle, _] = pinned.rows;
    drag(&mut app, (pinned.panel_left - 2.0, top), -40.0);
    assert_eq!(separator_valuenow(&app), Some(600.0));
    let moved = edge(&app).panel_left - 2.0;
    drag(&mut app, (moved, middle), 40.0);
    assert_eq!(separator_valuenow(&app), Some(560.0));

    // Floating over a narrow window, the whole rounded edge still takes a press.
    app.resize((1000.0, 900.0));
    app.h.settle();
    assert_eq!(surface_mode(&app).as_deref(), Some("tools-floating"));
    let floating = edge(&app);
    assert!(floating.misses.is_empty() && floating.narrowest_row >= 4, "{floating:?}");
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
}
