//! The Browser menu (`browser-panel.tsx` "Browser menu"): what can be done with the page, its look and
//! zoom, and its profile's data.

use std::rc::Rc;

use aiden_browser::engine::BrowsingData;
use aiden_browser::types::{BrowserAppearance, BrowserState, BrowserTab, BrowserViewport, BrowserViewportMode};
use aiden_ui::Motion;
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::{Pal, Type};
use rune::{El, Tx};

use crate::host::{BrowserHost, BrowserPanelCommand};
use crate::panel::{BROWSER_MORE_MENU_BTN_KEY, BROWSER_MORE_MENU_KEY};

const ZOOM_STEPS: [f64; 17] =
    [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];

pub(crate) fn browser_more_menu<H: BrowserHost>(
    tab: Option<&BrowserTab>,
    state: Option<&BrowserState>,
    bot: bool,
    highlighted: Option<usize>,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let has_url = tab.is_some_and(|tb| !tb.url.is_empty());
    let zoom = tab.map(|tb| tb.zoom).unwrap_or(1.0);
    let mut entries = vec![
        MenuEntry::Item(MenuItem::new("open_external", "Open in system browser").disabled(!has_url)),
        MenuEntry::Item(MenuItem::new("hard_reload", "Hard reload").disabled(!has_url)),
    ];
    if !bot {
        let recording = tab.is_some_and(|tb| tb.recording);
        let floating = tab.is_some_and(|tb| tb.floating);
        // NOTE O-browser5a2: `pageItem("Open DevTools", …)`.
        entries.push(MenuEntry::Item(MenuItem::new("devtools", "Open DevTools").disabled(!has_url)));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item(MenuItem::new("screenshot", "Capture screenshot").disabled(!has_url)));
        entries.push(MenuEntry::Item(
            MenuItem::new("record", if recording { "Stop recording" } else { "Record browser" })
                .disabled(!recording && !has_url),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new("float", if floating { "Return to Environment" } else { "Float browser over chat" })
                .disabled(!has_url),
        ));
        // NOTE O-browser9: `pageItem(tab?.pictureInPicture ? "Close separate preview window" : …)`.
        let pip = tab.is_some_and(|tb| tb.picture_in_picture == Some(true));
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "picture_in_picture",
                if pip { "Close separate preview window" } else { "Open separate preview window" },
            )
            .disabled(!has_url),
        ));
    }
    let responsive = tab.is_some_and(|tb| tb.viewport.mode == BrowserViewportMode::Responsive);
    entries.push(MenuEntry::Item(
        MenuItem::new("device_toolbar", if responsive { "Hide device toolbar" } else { "Show device toolbar" })
            .disabled(!has_url),
    ));
    entries.push(MenuEntry::Item(MenuItem::new("find", "Find in page…").disabled(!has_url)));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Label("Page appearance".to_owned()));
    entries.push(MenuEntry::Item(MenuItem::new("appearance:system", "Match app").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("appearance:light", "Light").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("appearance:dark", "Dark").disabled(!has_url)));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Label(format!("Zoom · {}%", (zoom * 100.0).round() as u32)));
    entries.push(MenuEntry::Item(MenuItem::new("zoom_out", "Zoom out").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("zoom_reset", "Reset zoom").disabled(!has_url)));
    entries.push(MenuEntry::Item(MenuItem::new("zoom_in", "Zoom in").disabled(!has_url)));
    // The profile whose data the two Clear items clear.
    let profile_id = tab
        .map(|tb| tb.profile_id.as_str())
        .or_else(|| state.map(|s| s.defaults.profile_id.as_str()))
        .unwrap_or("default")
        .to_owned();
    if !bot {
        let profile = state.and_then(|s| s.profiles.iter().find(|profile| profile.id == profile_id));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Label(format!("Profile: {}", profile.map_or("Default", |profile| &profile.name))));
        entries.push(MenuEntry::Item(MenuItem::new("clear_cookies", "Clear cookies")));
        entries.push(MenuEntry::Item(MenuItem::new("clear_cache", "Clear cache")));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item(MenuItem::new("settings", "Browser settings…")));
    }

    let tab_snapshot = tab.cloned();
    menu::<H>(
        BROWSER_MORE_MENU_KEY,
        BROWSER_MORE_MENU_BTN_KEY,
        &entries,
        highlighted,
        MenuHandlers {
            select: Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                h.browser_ui_mut().more_menu_open = false;
                if id == "settings" {
                    h.browser_ui_mut().settings_open = true;
                    return;
                }
                let clears = match id {
                    "clear_cookies" => Some(BrowsingData::Sites),
                    "clear_cache" => Some(BrowsingData::Cache),
                    _ => None,
                };
                if let Some(data) = clears {
                    let profile_id = profile_id.clone();
                    h.on_browser_command(BrowserPanelCommand::ClearBrowsingData { profile_id, data }, tx);
                    return;
                }
                let Some(tb) = &tab_snapshot else { return };
                match id {
                    "open_external" => {
                        h.on_browser_command(BrowserPanelCommand::OpenExternal { tab_id: tb.id.clone() }, tx)
                    }
                    "hard_reload" => h.on_browser_command(
                        BrowserPanelCommand::Reload { tab_id: tb.id.clone(), ignore_cache: true },
                        tx,
                    ),
                    "screenshot" => h.on_browser_command(BrowserPanelCommand::Screenshot { tab_id: tb.id.clone() }, tx),
                    "devtools" => h.on_browser_command(BrowserPanelCommand::DevTools { tab_id: tb.id.clone() }, tx),
                    "record" => h.on_browser_command(
                        BrowserPanelCommand::Record { tab_id: tb.id.clone(), start: !tb.recording },
                        tx,
                    ),
                    "float" => h.on_browser_command(
                        BrowserPanelCommand::Float { tab_id: tb.id.clone(), floating: !tb.floating },
                        tx,
                    ),
                    "picture_in_picture" => h.on_browser_command(
                        BrowserPanelCommand::PictureInPicture {
                            tab_id: tb.id.clone(),
                            enabled: tb.picture_in_picture != Some(true),
                        },
                        tx,
                    ),
                    "device_toolbar" => {
                        let next_mode = if tb.viewport.mode == BrowserViewportMode::Fill {
                            BrowserViewportMode::Responsive
                        } else {
                            BrowserViewportMode::Fill
                        };
                        h.on_browser_command(
                            BrowserPanelCommand::Viewport {
                                tab_id: tb.id.clone(),
                                viewport: BrowserViewport { mode: next_mode, ..tb.viewport.clone() },
                            },
                            tx,
                        );
                    }
                    "find" => {
                        h.browser_ui_mut().find_open = true;
                        tx.focus("browser-find-input", false);
                    }
                    "appearance:system" => h.on_browser_command(
                        BrowserPanelCommand::Appearance {
                            tab_id: tb.id.clone(),
                            appearance: BrowserAppearance::System,
                        },
                        tx,
                    ),
                    "appearance:light" => h.on_browser_command(
                        BrowserPanelCommand::Appearance { tab_id: tb.id.clone(), appearance: BrowserAppearance::Light },
                        tx,
                    ),
                    "appearance:dark" => h.on_browser_command(
                        BrowserPanelCommand::Appearance { tab_id: tb.id.clone(), appearance: BrowserAppearance::Dark },
                        tx,
                    ),
                    "zoom_out" => {
                        if let Some(&step) = ZOOM_STEPS.iter().rev().find(|&&s| s < tb.zoom - 0.001) {
                            h.on_browser_command(BrowserPanelCommand::Zoom { tab_id: tb.id.clone(), zoom: step }, tx);
                        }
                    }
                    "zoom_reset" => {
                        h.on_browser_command(BrowserPanelCommand::Zoom { tab_id: tb.id.clone(), zoom: 1.0 }, tx);
                    }
                    "zoom_in" => {
                        if let Some(&step) = ZOOM_STEPS.iter().find(|&&s| s > tb.zoom + 0.001) {
                            h.on_browser_command(BrowserPanelCommand::Zoom { tab_id: tb.id.clone(), zoom: step }, tx);
                        }
                    }
                    _ => {}
                }
            }),
            highlight: Rc::new(|h: &mut H, idx| h.browser_ui_mut().more_menu_highlighted = idx),
            dismiss: Box::new(|h: &mut H, _| h.browser_ui_mut().more_menu_open = false),
        },
        &Motion::new(reduced),
        p,
        t,
    )
}
