//! port-of: tests/e2e/settings-unification.spec.ts
//!
//! Every case runs end-to-end against the real desktop app except the settings-search one, which
//! stays excluded in the desktop ledger shard: Appearance has no search anchor for its Links row.

use std::collections::BTreeMap;

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_feature_composer::COMPOSER_KEY;
use aiden_feature_settings::appearance::{
    BUSY_SEND_KEY, CHAT_DETAILS_KEY, COLLAPSE_KEY, CONTEXT_USAGE_KEY, INLINE_VISUALS_KEY, MODE_GROUP_KEY,
    THEME_GROUP_KEY, WIDTH_GROUP_KEY, WORK_DETAILS_KEY,
};
use aiden_feature_settings::shell::{CONTENT_KEY, SIDEBAR_SCROLL_KEY, nav_key};
use aiden_feature_transcript::list::{SCROLL_KEY, STACK_KEY};
use aiden_json::{Object, Value};
use aiden_settings_core::{SettingsPageId, SettingsSection};
use aiden_theme::WorkspacePathFormat;

mod folds;
mod info_buttons;
mod leaving;
mod notification_clicks;
mod notification_previews;
mod save_banners;
mod subpages;

/// The ten theme presets, in grid order (`PRESETS`).
const PRESETS: [&str; 10] =
    ["Aiden", "Slate", "Berry", "Moss", "Paper", "Calm", "Graphite", "Dusk", "Midnight", "Monochrome"];

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// `openAppearance`: Settings → Preferences → Appearance.
fn opened_appearance(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Appearance);
    app.wait_until("Themes", |a| a.role("radiogroup", "Themes").is_some());
}

/// The persisted appearance settings (`settings.json` → `settings.appearance`).
fn saved_appearance(app: &AppHarness) -> Option<Value> {
    let document = aiden_e2e::read_optional_json(&app.paths().user_data.join("settings.json"))?;
    document.get("settings").and_then(|s| s.get("appearance")).cloned()
}

/// Waits until `settings.json` holds settings that `pred` accepts.
fn wait_for_settings(app: &mut AppHarness, what: &str, pred: impl Fn(&Value) -> bool) {
    app.wait_until(what, |a| {
        aiden_e2e::read_optional_json(&a.paths().user_data.join("settings.json"))
            .is_some_and(|document| document.get("settings").is_some_and(&pred))
    });
}

/// Lets the Appearance page's 220 ms save debounce run and waits for the durable write.
fn wait_for_saved(app: &mut AppHarness, what: &str, pred: impl Fn(&Value) -> bool) {
    app.advance_clock(400);
    app.wait_until(what, |a| saved_appearance(a).is_some_and(|saved| pred(&saved)));
}

/// Live elements of `role` whose Rune key starts with `prefix` (the nav and theme radios carry
/// no common path, only a key prefix).
fn keyed(app: &AppHarness, role: &str, prefix: &str) -> Vec<aiden_rune_test::Node> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == role && e.key.as_deref().is_some_and(|k| k.starts_with(prefix)))
        .map(|info| aiden_rune_test::Node { info })
        .collect()
}

/// Brings `key` into the window by wheeling the Settings content, as Playwright scrolls a control
/// into view before clicking it.
pub(crate) fn reveal(app: &mut AppHarness, key: &str) {
    let Some(node) = app.h.by_key(key) else { return };
    let (_, y) = node.center();
    let (_, height) = app.options().viewport;
    if y > height - 160.0 || y < 60.0 {
        app.h.wheel(CONTENT_KEY, -(y - height / 2.0));
        app.pump();
    }
}

/// `locator.fill` after revealing the field.
fn fill_revealed(app: &mut AppHarness, key: &str, text: &str) {
    reveal(app, key);
    app.fill(key, text);
}

/// Clicks a control by key after revealing it.
pub(crate) fn click_revealed(app: &mut AppHarness, key: &str) {
    reveal(app, key);
    app.click_key(key);
}

/// Rounded left edges of the theme tiles, as a set: the grid's column count.
fn tile_columns(app: &AppHarness) -> usize {
    let mut lefts: Vec<i32> =
        keyed(app, "radio", THEME_GROUP_KEY).iter().map(|n| n.info.rect[0].round() as i32).collect();
    lefts.sort_unstable();
    lefts.dedup();
    lefts.len()
}

/// Icons drawn inside the element `key` (the mode cards' glyphs).
fn icons_inside(app: &AppHarness, key: &str) -> usize {
    let Some(outer) = app.h.by_key(key) else { return 0 };
    let prefix = format!("{}/", outer.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == "icon" && e.path.starts_with(&prefix) && e.rect[2] > 0.0)
        .count()
}

/// Whether `role`/`name` sits inside the window (Playwright's `toBeInViewport`).
fn in_viewport(app: &AppHarness, role: &str, name: &str) -> bool {
    let Some(node) = app.role(role, name) else { return false };
    let [x, y, w, h] = node.info.rect;
    let (width, height) = app.options().viewport;
    x >= 0.0 && y >= 0.0 && x + w <= width + 1.0 && y + h <= height + 1.0
}

/// ts: theme tiles select a preset for both schemes, persist it, and reflow to the content width
#[test]
fn theme_tiles_select_a_preset_for_both_schemes_persist_it_and_reflow_to_the_content_width() {
    let mut app = launched();
    opened_appearance(&mut app);

    // Ten preset tiles and three mode cards.
    assert_eq!(keyed(&app, "radio", THEME_GROUP_KEY).len(), 10);
    assert_eq!(keyed(&app, "radio", MODE_GROUP_KEY).len(), 3);

    // Clicking Dusk checks it and only it, shows the current theme and persists both schemes.
    click_revealed(&mut app, &format!("{THEME_GROUP_KEY}-dusk"));
    app.wait_until("Dusk checked", |a| a.has_state("radio", "Dusk", "checked"));
    let checked: Vec<&str> = PRESETS.iter().copied().filter(|name| app.has_state("radio", name, "checked")).collect();
    assert_eq!(checked, vec!["Dusk"], "one theme tile is checked");
    assert!(app.has_text("Current theme: Dusk"));
    wait_for_saved(&mut app, "Dusk persisted", |appearance| {
        appearance.get("light").and_then(|l| l.get("preset")).and_then(Value::as_str) == Some("dusk")
            && appearance.get("dark").and_then(|d| d.get("preset")).and_then(Value::as_str) == Some("dusk")
    });

    // Roving focus: ArrowRight moves focus and selection together.
    app.h.focus(&format!("{THEME_GROUP_KEY}-dusk"));
    app.pump();
    app.press("ArrowRight");
    app.wait_until("Midnight checked", |a| a.has_state("radio", "Midnight", "checked"));
    assert!(app.h.focused().is_some_and(|key| key.ends_with(&format!("{THEME_GROUP_KEY}-midnight"))));
    wait_for_saved(&mut app, "Midnight persisted", |appearance| {
        appearance.get("light").and_then(|l| l.get("preset")).and_then(Value::as_str) == Some("midnight")
            && appearance.get("dark").and_then(|d| d.get("preset")).and_then(Value::as_str) == Some("midnight")
    });

    // The choice survives a relaunch.
    let mut app = app.relaunch();
    opened_appearance(&mut app);
    assert!(app.has_state("radio", "Midnight", "checked"));

    // The grid reflows: five columns at 1280, two in a narrow window, and the mode glyphs hide.
    app.resize((1280.0, 900.0));
    app.wait_until("five theme columns", |a| tile_columns(a) == 5);
    assert!(icons_inside(&app, &format!("{MODE_GROUP_KEY}-system")) > 0, "the mode glyphs show");
    app.resize((390.0, 900.0));
    app.wait_until("two theme columns", |a| tile_columns(a) == 2);
    assert_eq!(icons_inside(&app, &format!("{MODE_GROUP_KEY}-system")), 0, "the mode glyphs hide");
}

/// rust-only: a case main had until v0.75.0, "all Settings pages fit narrow and wide windows; Telegram toggles stay on the right"
///
/// The Telegram half is 8.2 (Bots); every ported page is exercised at all three widths.
#[test]
fn all_settings_pages_fit_narrow_and_wide_windows() {
    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let destinations: Vec<String> =
        keyed(&app, "button", "settings-nav-").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    // Canonical 4-group / 12-page Settings map (`UI-08`, #1140).
    let expected: Vec<&str> = vec![
        "Models & Providers",
        "Subagents",
        "Memory",
        "Skills & Connectors",
        "Web & Media",
        "Voice & Speech",
        "Approvals & Automation",
        "Devices & Bots",
        "Connections",
        "Preferences",
        "Notifications",
        "Storage & About",
    ];
    assert_eq!(destinations, expected);

    for destination in &destinations {
        app.resize((1280.0, 800.0));
        if app.button("Show sidebar").is_some() {
            app.click_button("Show sidebar");
        }
        click_nav(&mut app, destination);
        app.wait_until("the page heading", |a| a.role("heading", destination).is_some());
        let heading_count = app
            .h
            .elements()
            .into_iter()
            .filter(|e| !e.inert && !e.exiting && e.role == "heading")
            .filter(|e| e.label.as_deref().or(e.text.as_deref()) == Some(destination.as_str()))
            .count();
        assert_eq!(heading_count, 1, "expected exactly one `{destination}` heading");
        for width in [1280.0, 600.0, 390.0] {
            app.resize((width, 650.0));
            if width < 700.0 {
                app.wait_until("compact settings sidebar collapsed", a_hidden_settings_sidebar);
            }
            // Every element in the content column stays inside the window: the page never
            // scrolls sideways (TS measures `.settings-page` scrollWidth - clientWidth <= 2).
            let overflowing: Vec<String> = app
                .h
                .elements()
                .into_iter()
                .filter(|e| !e.inert && !e.exiting && e.path.starts_with(&format!("{CONTENT_KEY}/")))
                .filter(|e| {
                    let [x, _, w, _] = e.rect;
                    x < -1.0 || x + w > width + 2.0
                })
                .take(3)
                .map(|e| format!("{} {:?}", e.path, e.rect))
                .collect();
            assert!(overflowing.is_empty(), "{destination} overflows at {width}px: {overflowing:?}");
        }
    }
}

/// ts: a Settings page or tab opens at the top, not at the last page's offset
///
/// Runs at a short window where every page scrolls. The Links-row step stays with the excluded
/// settings-search case: Appearance has no search anchor yet.
#[test]
fn a_settings_page_opens_at_the_top_not_at_the_last_pages_offset() {
    let mut app = launched();
    app.resize((1100.0, 560.0));
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());

    click_nav(&mut app, "Preferences");
    app.wait_until("the Preferences heading", |a| a.role("heading", "Preferences").is_some());
    // Scroll the page away from its top.
    app.h.wheel(CONTENT_KEY, -600.0);
    app.pump();
    app.wait_until("a scrolled page", |a| !in_viewport(a, "heading", "Preferences"));

    click_nav(&mut app, "Approvals & Automation");
    app.wait_until("the Approvals & Automation heading", |a| a.role("heading", "Approvals & Automation").is_some());
    assert!(in_viewport(&app, "heading", "Approvals & Automation"), "a page opens at its top");

    // Reopening the previously scrolled page starts at the top too, not its old offset.
    click_nav(&mut app, "Preferences");
    app.wait_until("the Preferences heading", |a| a.role("heading", "Preferences").is_some());
    assert!(in_viewport(&app, "heading", "Preferences"), "reopened page starts at its top");

    // A tab on a merged page starts at the top too, and the chosen tab keeps focus.
    click_nav(&mut app, "Voice & Speech");
    app.wait_until("the Voice & Speech heading", |a| a.role("heading", "Voice & Speech").is_some());
    let tab_top = |a: &AppHarness| a.role("tab", "Text to Speech").map(|tab| tab.info.rect[1]);
    let top = tab_top(&app).expect("Text to Speech tab");
    app.h.wheel(CONTENT_KEY, -40.0);
    app.pump();
    app.wait_until("a scrolled tab row", |a| tab_top(a).is_some_and(|y| y < top - 1.0));
    app.click_role("tab", "Text to Speech");
    app.wait_until("Text to Speech selected", |a| a.has_state("tab", "Text to Speech", "selected"));
    app.wait_until("the tab opens at its top", |a| tab_top(a).is_some_and(|y| (y - top).abs() <= 1.0));
    let tab = app.role("tab", "Text to Speech").and_then(|tab| tab.info.key).expect("the tab's key");
    assert!(app.h.focused().is_some_and(|key| key.ends_with(&tab)), "the chosen tab keeps focus");
}

/// Clicks a Settings nav destination, first bringing it into view as Playwright's `click()`
/// scrolls an element into view: a short window shows only part of the nav.
#[track_caller]
fn click_nav(app: &mut AppHarness, name: &str) {
    // The sidebar slides open after "Show sidebar"; a person waits for it before reaching for a
    // destination near its foot, then scrolls the nav (it scrolls on its own when the list is
    // taller than the window) to bring that destination into view.
    app.h.settle();
    if app.button(name).is_some_and(|n| !app.hittable(&n)) {
        app.h.wheel(SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button(name);
}

fn workspace_row_texts(app: &AppHarness, workspace_name: &str) -> (String, Vec<String>) {
    let expand = format!("Expand {workspace_name}");
    let collapse = format!("Collapse {workspace_name}");
    let row = app
        .starting_with("button", &expand)
        .or_else(|| app.starting_with("button", &collapse))
        .unwrap_or_else(|| panic!("missing workspace row button for `{workspace_name}`"));
    let prefix = format!("{}/", row.info.path);
    let texts = app
        .h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect();
    (row.name().unwrap_or_default().to_owned(), texts)
}

fn column_geometry(app: &AppHarness) -> Option<(f32, f32, f32, f32, f32, f32, f32)> {
    let stack = app.h.by_key(STACK_KEY)?.info.rect;
    let composer = app.h.by_key("chat-footer-column")?.info.rect;
    let scroll = app.h.by_key(SCROLL_KEY)?.info.rect;
    let center_offset = ((stack[0] + stack[2] / 2.0) - (composer[0] + composer[2] / 2.0)).abs();
    Some((stack[2], composer[2], center_offset, stack[0], stack[0] + stack[2], scroll[0], scroll[0] + scroll[2]))
}

fn combobox_shows(app: &AppHarness, key: &str, expected: &str) -> bool {
    let Some(trigger) = app.h.by_key(key) else { return false };
    let prefix = trigger.info.path;
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .any(|t| t == expected)
}

/// ts: workspace paths default hidden, change live, and survive relaunch
#[test]
fn workspace_paths_default_hidden_change_live_and_survive_relaunch() {
    let mut app = launched();
    let workspace_name = "Aiden E2E workspace";
    let (_, initial_texts) = workspace_row_texts(&app, workspace_name);
    assert_eq!(initial_texts, vec![workspace_name.to_owned()], "path label defaults hidden");

    opened_appearance(&mut app);
    assert!(!app.state().appearance.show_workspace_paths);
    assert_eq!(app.state().appearance.workspace_path_format, WorkspacePathFormat::Middle);

    let make_patch = |a: &AppHarness, show: bool, fmt: &str| {
        let ap = a.state().appearance.to_value();
        let mut obj = ap.as_object().cloned().unwrap_or_default();
        obj.insert("showWorkspacePaths", Value::Bool(show));
        obj.insert("workspacePathFormat", Value::from(fmt));
        let mut root = Object::new();
        root.insert("appearance", Value::Object(obj));
        Value::Object(root)
    };

    let enable_patch = make_patch(&app, true, "end");
    app.h.update(|s, _| {
        aiden_feature_settings::SettingsHost::save_settings(s, &enable_patch).unwrap();
    });
    app.pump();
    assert!(app.state().appearance.show_workspace_paths);
    assert_eq!(app.state().appearance.workspace_path_format, WorkspacePathFormat::End);

    // Live change reaches the sidebar without relaunching.
    app.click_button("Back to app");
    app.wait_until("workspace path shown live", |a| {
        workspace_row_texts(a, workspace_name).1.iter().any(|t| t.contains("…/"))
    });
    assert!(workspace_row_texts(&app, workspace_name).0.contains("…/"));

    // Persists across relaunch.
    let mut app = app.relaunch();
    let (name, texts) = workspace_row_texts(&app, workspace_name);
    assert!(texts.iter().any(|t| t.contains("…/")), "path survived relaunch: {texts:?}");
    assert!(name.contains("…/"), "accessible name survived relaunch: {name}");

    opened_appearance(&mut app);
    assert!(app.state().appearance.show_workspace_paths);
    assert_eq!(app.state().appearance.workspace_path_format, WorkspacePathFormat::End);

    let reset_patch = make_patch(&app, false, "middle");
    app.h.update(|s, _| {
        aiden_feature_settings::SettingsHost::save_settings(s, &reset_patch).unwrap();
    });
    app.pump();

    let app = app.relaunch();
    let (_, reset_texts) = workspace_row_texts(&app, workspace_name);
    assert_eq!(reset_texts, vec![workspace_name.to_owned()], "path hidden after reset");
}

/// ts: chat width setting resizes the transcript and composer together and persists
#[test]
fn chat_width_setting_resizes_the_transcript_and_composer_together_and_persists() {
    let mut app = launched();
    app.resize((1800.0, 900.0));
    app.send("Chat width geometry probe");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    let choose_width = |app: &mut AppHarness, slug: &str, label: &str| {
        opened_appearance(app);
        click_revealed(app, &format!("{WIDTH_GROUP_KEY}-{slug}"));
        app.wait_until("width radio checked", |a| a.has_state("radio", label, "checked"));
        app.click_button("Back to app");
        app.wait_until("transcript and composer column", |a| column_geometry(a).is_some());
        // Returning from Settings revives the chat page from exit and runs Rune's layout reflow
        // spring toward the newly chosen max-width; let that transition settle before measuring.
        app.h.settle();
        app.pump();
    };

    let mut measured: BTreeMap<&str, f32> = BTreeMap::new();
    for (slug, label) in [("narrow", "Narrow"), ("default", "Default"), ("wide", "Wide"), ("full", "Full")] {
        choose_width(&mut app, slug, label);
        app.wait_until("transcript and composer geometry matches", |a| {
            column_geometry(a).is_some_and(|(t, c, offset, ..)| (t - c).abs() <= 1.0 && offset <= 1.0)
        });
        let (transcript_w, _, _, content_left, transcript_right, scroll_left, scroll_right) =
            column_geometry(&app).unwrap();
        measured.insert(label, transcript_w);
        if label == "Full" {
            assert!(content_left >= scroll_left - 1.0, "left overflow: {content_left} < {scroll_left}");
            assert!(transcript_right <= scroll_right + 1.0, "right overflow: {transcript_right} > {scroll_right}");
        }
    }
    assert!(measured["Narrow"] < measured["Default"], "{measured:?}");
    assert!(measured["Default"] < measured["Wide"], "{measured:?}");
    assert!(measured["Wide"] < measured["Full"], "{measured:?}");

    // In a narrow window the column's side padding yields before the composer shrinks.
    choose_width(&mut app, "default", "Default");
    app.resize((900.0, 900.0));
    app.wait_until("narrow window composer gutters", |a| {
        let Some(outer) = a.h.by_key("chat-footer-column").map(|n| n.info.rect) else { return false };
        let Some(inner) = a.h.by_key(COMPOSER_KEY).map(|n| n.info.rect) else { return false };
        let left = (inner[0] - outer[0]).round();
        let right = ((outer[0] + outer[2]) - (inner[0] + inner[2])).round();
        (left - right).abs() <= 1.0 && right <= 24.0
    });
    app.resize((1800.0, 900.0));

    // Durable across relaunch.
    choose_width(&mut app, "wide", "Wide");
    wait_for_saved(&mut app, "Wide chatWidth persisted", |ap| {
        ap.get("chatWidth").and_then(Value::as_str) == Some("wide")
    });
    // The generated title is the fake reply normalized as a title (no trailing period).
    let generated_title = E2E_ASSISTANT_RESPONSE.trim_end_matches('.');
    app.wait_until("the generated title is saved", |a| a.starting_with("button", generated_title).is_some());
    let mut app = app.relaunch();
    app.resize((1800.0, 900.0));
    // `chatTitleService.startForFirstTurn` replaces the seed title with the model's title; the
    // fake provider answers the tool-free title request with the deterministic reply.
    app.wait_until("chat row in sidebar", |a| a.starting_with("button", generated_title).is_some());
    app.click_starting("button", generated_title);
    app.wait_until("restored transcript column", |a| {
        column_geometry(a).is_some_and(|(t, ..)| (t - measured["Wide"]).abs() <= 1.0)
    });
}

/// ts: composer context usage visibility updates immediately from Appearance
#[test]
fn composer_context_usage_visibility_updates_immediately_from_appearance() {
    let mut app = launched();
    assert!(
        !app.state().composer_snap.show_context_meter && app.starting_with("button", "Context usage,").is_none(),
        "draft chat hides the context meter without reserving an empty trailing slot"
    );
    app.send("Check composer context preference");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("context usage meter visible", |a| a.starting_with("button", "Context usage,").is_some());
    assert!(app.button("Open memory").is_none(), "chat toolbar has no Open memory button");

    for enabled in [false, true] {
        opened_appearance(&mut app);
        crate::open_settings_card(&mut app, CHAT_DETAILS_KEY);
        click_revealed(&mut app, CONTEXT_USAGE_KEY);
        app.wait_until("context switch updated", |a| {
            a.has_state("switch", "Show context usage in composer", "checked") == enabled
        });
        app.click_button("Back to app");
        if enabled {
            app.wait_until("context meter visible", |a| a.starting_with("button", "Context usage,").is_some());
        } else {
            app.wait_until("context meter hidden", |a| a.starting_with("button", "Context usage,").is_none());
        }
    }
}

/// ts: chat detail, collapse, busy-send and shared link preferences persist without overflowing
///
/// `"Open chat links in"` is an M2 (`v0.2`) Links row intentionally omitted in v0.1
/// (`docs/plans/rust-rune-port/settings.md` §5.3); the three v0.1 selects are exercised here.
#[test]
fn chat_detail_collapse_busy_send_and_shared_link_preferences_persist_without_overflowing() {
    let mut app = launched();
    opened_appearance(&mut app);
    crate::open_settings_card(&mut app, CHAT_DETAILS_KEY);

    for (key, name, option_id, expected_label) in [
        (WORK_DETAILS_KEY, "Work details", "verbose", "Verbose"),
        (COLLAPSE_KEY, "When to collapse work details", "next-input", "On next message"),
        (BUSY_SEND_KEY, "Send behavior while busy", "steer", "Steer"),
    ] {
        click_revealed(&mut app, key);
        app.wait_until("select menu open", |a| a.h.by_key(&format!("{key}-menu-{option_id}")).is_some());
        app.click_key(&format!("{key}-menu-{option_id}"));
        app.wait_until(name, |a| combobox_shows(a, key, expected_label));
    }

    for width in [1280.0, 600.0, 390.0] {
        app.resize((width, 900.0));
        if width < 700.0 {
            app.wait_until("compact settings sidebar collapsed", a_hidden_settings_sidebar);
        }
        app.h.settle();
        app.pump();
        for (key, name) in [
            (WORK_DETAILS_KEY, "Work details"),
            (COLLAPSE_KEY, "When to collapse work details"),
            (BUSY_SEND_KEY, "Send behavior while busy"),
        ] {
            reveal(&mut app, key);
            let box_rect = app.role("combobox", name).unwrap_or_else(|| panic!("missing combobox `{name}`")).info.rect;
            assert!(
                box_rect[0] >= 0.0 && box_rect[0] + box_rect[2] <= width + 1.0,
                "{name} at {width}px overflows: {box_rect:?}"
            );
        }
    }

    wait_for_saved(&mut app, "chat detail preferences persisted", |ap| {
        ap.get("workDetails").and_then(Value::as_str) == Some("verbose")
            && ap.get("workDetailsCollapseTiming").and_then(Value::as_str) == Some("next-input")
            && ap.get("busySendBehavior").and_then(Value::as_str) == Some("steer")
    });

    app.resize((1280.0, 900.0));
    let mut app = app.relaunch();
    opened_appearance(&mut app);
    assert!(combobox_shows(&app, WORK_DETAILS_KEY, "Verbose"));
    let details = "Chat details On next message · Tool activity off · Context usage shown";
    assert!(app.button(details).is_some(), "the closed card says what is set");
    crate::open_settings_card(&mut app, CHAT_DETAILS_KEY);
    assert!(combobox_shows(&app, COLLAPSE_KEY, "On next message"));
    assert!(combobox_shows(&app, BUSY_SEND_KEY, "Steer"));
}

/// The stored sidebar preferences (`<userData>/rust-ui-state.json`, D12).
fn ui_state(app: &AppHarness) -> Value {
    aiden_e2e::read_optional_json(&app.paths().user_data.join("rust-ui-state.json")).unwrap_or(Value::Null)
}

// Rust-only (no TS case; TS covers it through `useSidebarView` and the Settings `SplitView`
// remounting from localStorage): Appearance → Sidebar and the chat sidebar share one stored view,
// and Settings opens with the chat sidebar's collapsed flag.
#[test]
fn appearance_sidebar_view_and_the_chat_sidebar_share_one_setting() {
    let mut app = launched();
    opened_appearance(&mut app);
    assert!(app.has_state("radio", "By workspace", "checked"));
    click_revealed(&mut app, "appearance-sidebar-recent");
    app.wait_until("Recent only checked", |a| a.has_state("radio", "Recent only", "checked"));
    assert_eq!(app.state().shell.view.as_str(), "recent", "the chat sidebar switched views");
    assert_eq!(
        ui_state(&app).get("aiden-agent.sidebar.v1:view").and_then(Value::as_str),
        Some("recent"),
        "the view is stored under the sidebar's own key"
    );

    // The sidebar's Organize menu switches the same setting back.
    app.click_button("Back to app");
    app.wait_until("the chat shell", |a| a.button("Organize sidebar").is_some());
    app.click_button("Organize sidebar");
    app.click_role("menuitemradio", "Workspaces");
    app.wait_until("the Workspaces view", |a| a.state().shell.view.as_str() == "projects");

    // Hiding the chat sidebar hides it in Settings too.
    app.click_button("Hide sidebar");
    app.wait_until("a hidden sidebar", |a| a.button("Show sidebar").is_some());
    // `settings.open` (⌘,): the sidebar's Settings button is hidden with it.
    app.h.update(|s, tx| {
        assert!(aiden_desktop::commands::run(s, aiden_keymap::CommandId::SettingsOpen, tx), "settings.open ran");
    });
    app.wait_until("Settings", |a| a.role("heading", "Settings").is_some());
    assert!(a_hidden_settings_sidebar(&app), "Settings opens with the chat sidebar hidden");
}

fn a_hidden_settings_sidebar(app: &AppHarness) -> bool {
    app.button("Show sidebar").is_some() && app.role("navigation", "Settings").is_none_or(|nav| nav.info.rect[2] <= 0.5)
}

fn open_context_and_limits(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Limits);
    app.wait_until("Context & Limits page", |a| a.h.by_key("settings-limits-page").is_some());
}

/// ts: model compaction budgets validate, survive relaunch and reset to defaults
#[test]
fn model_compaction_budgets_validate_survive_relaunch_and_reset_to_defaults() {
    let mut app = launched();
    open_context_and_limits(&mut app);
    click_revealed(&mut app, aiden_desktop::limits_settings::BUDGETS_KEY);
    app.wait_until("budget model input", |a| a.role("combobox", "Model for compaction budget").is_some());

    fill_revealed(&mut app, aiden_desktop::limits_settings::BUDGET_MODEL_KEY, "fixture/exact-model");
    assert!(app.role("spinbutton", "Compaction reserved tokens").is_some());
    fill_revealed(&mut app, aiden_desktop::limits_settings::BUDGET_RESERVED_KEY, "-1");
    click_revealed(&mut app, "limits-save-budget");
    app.wait_until("validation alert", |a| {
        a.all("alert").iter().any(|n| n.name().is_some_and(|name| name.contains("whole numbers")))
    });

    fill_revealed(&mut app, aiden_desktop::limits_settings::BUDGET_RESERVED_KEY, "8192");
    fill_revealed(&mut app, aiden_desktop::limits_settings::BUDGET_RECENT_KEY, "0");
    // `fill("fixture/exact")` then `pressSequentially("-model")`: typing a new model key keeps
    // the numbers typed for it.
    fill_revealed(&mut app, aiden_desktop::limits_settings::BUDGET_MODEL_KEY, "fixture/exact");
    app.type_text("-model");
    assert_eq!(app.state().settings_ui.limits.model.text, "fixture/exact-model");
    assert_eq!(app.state().settings_ui.limits.reserved.text, "8192");
    assert_eq!(app.state().settings_ui.limits.recent.text, "0");
    click_revealed(&mut app, "limits-save-budget");
    app.wait_until("saved model button", |a| a.button("fixture/exact-model").is_some());

    let mut app = app.relaunch();
    open_context_and_limits(&mut app);
    click_revealed(&mut app, "limits-saved-fixture/exact-model");
    assert_eq!(app.state().settings_ui.limits.reserved.text, "8192");
    assert_eq!(app.state().settings_ui.limits.recent.text, "0");

    click_revealed(&mut app, "limits-reset-budget");
    app.wait_until("saved model removed", |a| a.button("fixture/exact-model").is_none());
    assert_eq!(app.state().settings_ui.limits.reserved.text, "");
    assert_eq!(app.state().settings_ui.limits.recent.text, "");

    let mut app = app.relaunch();
    open_context_and_limits(&mut app);
    assert!(app.button("fixture/exact-model").is_none());
}

/// ts: paid cache warming stays off until explicitly enabled and can be disabled after relaunch
#[test]
fn paid_cache_warming_stays_off_until_explicitly_enabled_and_can_be_disabled_after_relaunch() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.fill("onboarding-name", aiden_e2e::E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("Connect your AI", |a| a.role("heading", "Connect your AI").is_some());
    app.click_starting("button", "Privacy & billing notes");
    app.wait_until("the prompt cache paragraph", |a| a.has_text_containing("optional prompt cache warming"));
    assert!(
        app.h.elements().iter().any(|e| !e.inert
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("optional prompt cache warming") && t.contains("off by default"))),
        "onboarding says prompt cache warming is off by default"
    );
    app.connect_onboarding_lm_studio();
    app.click_button("Start using Aiden");
    app.wait_until("the setup dialog to close", |a| a.role("dialog", "Set up Aiden").is_none());
    open_context_and_limits(&mut app);
    assert!(!app.has_state("switch", "Warm prompt caches during active chats", "checked"));
    assert!(app.has_text_containing("Optional paid one-token requests"));

    app.click_role("switch", "Warm prompt caches during active chats");
    app.wait_until("cache warming checked", |a| {
        a.has_state("switch", "Warm prompt caches during active chats", "checked")
    });

    let mut app = app.relaunch();
    open_context_and_limits(&mut app);
    assert!(app.has_state("switch", "Warm prompt caches during active chats", "checked"));
    app.click_role("switch", "Warm prompt caches during active chats");
    app.wait_until("cache warming unchecked", |a| {
        !a.has_state("switch", "Warm prompt caches during active chats", "checked")
    });
    assert!(
        app.provider.requests().iter().all(|r| !r.url.ends_with("/chat/completions")),
        "no paid completion requests fired"
    );
}

#[test]
fn usage_and_spending_limit_groups_render_and_persist() {
    let mut app = launched();
    open_context_and_limits(&mut app);

    // Usage limits group is rendered with default "Up to 6 hours".
    assert!(app.has_text("Usage limits"));
    assert!(app.has_text("Wait for a limit to clear"));
    assert!(combobox_shows(&app, aiden_desktop::limits_settings::WAIT_HOURS_KEY, "Up to 6 hours"));

    // Only local LM Studio is connected -> "Nothing here costs money yet".
    assert!(app.has_text("Spending limits"));
    assert!(app.has_text("Nothing here costs money yet"));
    assert!(app.h.by_key(aiden_desktop::limits_settings::CHAT_LIMIT_KEY).is_none());

    // Changing Usage limit wait hours saves to settings.
    reveal(&mut app, aiden_desktop::limits_settings::WAIT_HOURS_KEY);
    app.click_key(aiden_desktop::limits_settings::WAIT_HOURS_KEY);
    app.wait_until("wait hours menu open", |a| a.role("option", "Up to 12 hours").is_some());
    app.click_role("option", "Up to 12 hours");
    app.wait_until("wait hours updated", |a| {
        combobox_shows(a, aiden_desktop::limits_settings::WAIT_HOURS_KEY, "Up to 12 hours")
    });
    assert_eq!(
        app.state().settings.as_ref().and_then(|s| s.extra.get("usageLimitWaitHours")).and_then(Value::as_i64),
        Some(12)
    );

    // Connecting a metered hosted provider with an API key reveals the 4 Spending limit pickers.
    app.h.update(|s, _| {
        s.providers.list.push(aiden_provider_prefs::types::Provider {
            id: "openai".to_owned(),
            kind: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            models: vec!["gpt-5".to_owned()],
            needs_key: true,
            deployment: Some("hosted".to_owned()),
            has_key: true,
            credential_type: Some("api_key".to_owned()),
            ..Default::default()
        });
        s.sync();
    });
    app.pump();
    assert!(app.h.by_key(aiden_desktop::limits_settings::CHAT_LIMIT_KEY).is_some());
    assert!(app.h.by_key(aiden_desktop::limits_settings::BOT_MONTH_LIMIT_KEY).is_some());
    assert!(app.h.by_key(aiden_desktop::limits_settings::ROUTINE_RUN_LIMIT_KEY).is_some());
    assert!(app.h.by_key(aiden_desktop::limits_settings::MONTH_START_DAY_KEY).is_some());
    assert!(combobox_shows(&app, aiden_desktop::limits_settings::CHAT_LIMIT_KEY, "No limit"));
    assert!(combobox_shows(&app, aiden_desktop::limits_settings::MONTH_START_DAY_KEY, "The 1st"));

    // Pick "$10.00" for Each chat and verify persistence.
    reveal(&mut app, aiden_desktop::limits_settings::CHAT_LIMIT_KEY);
    app.click_key(aiden_desktop::limits_settings::CHAT_LIMIT_KEY);
    app.wait_until("chat limit menu open", |a| a.role("option", "$10.00").is_some());
    app.click_role("option", "$10.00");
    app.wait_until("chat limit updated", |a| {
        combobox_shows(a, aiden_desktop::limits_settings::CHAT_LIMIT_KEY, "$10.00")
    });
    assert_eq!(
        app.state()
            .settings
            .as_ref()
            .and_then(|s| s.extra.get("spendingLimits"))
            .and_then(|v| v.get("chatUsd"))
            .and_then(Value::as_f64),
        Some(10.0)
    );

    // Both choices were written to the settings store, not just the in-memory copy.
    let app = app.relaunch();
    let saved = app.state().settings.as_ref().expect("settings after relaunch");
    assert_eq!(saved.extra.get("usageLimitWaitHours").and_then(Value::as_i64), Some(12));
    assert_eq!(saved.extra.get("spendingLimits").and_then(|v| v.get("chatUsd")).and_then(Value::as_f64), Some(10.0));
}

/// ts: disabling Skills removes hidden instructions from the next provider request
#[test]
fn disabling_skills_removes_hidden_instructions_from_the_next_provider_request() {
    let mut app = launched();
    app.h.update(|s, _| {
        aiden_desktop::turns::skills::save_skill(
            s,
            &aiden_json::json!({
                "id": "skills-off-fixture",
                "name": "Review fixture",
                "description": "A deterministic review skill",
                "instructions": "PRIVATE_SKILL_INSTRUCTION_MARKER: Review the supplied code.",
                "enabled": true,
            }),
        )
        .expect("skills:save succeeds");
        s.sync();
    });
    let mut app = app.relaunch();

    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "$");
    app.wait_until("Skills listbox", |a| a.role("listbox", "Skills").is_some());
    let listbox = app.role("listbox", "Skills").expect("Skills listbox");
    let option = app
        .within(&listbox.info.path, "option")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.contains("Review fixture")))
        .expect("Review fixture option");
    app.h.click_node(&option);
    app.pump();

    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Review the fixture code.");
    app.click_button("Send message");
    app.wait_until("first turn copy buttons", |a| {
        a.all("button").into_iter().filter(|n| n.name() == Some("Copy message")).count() == 2
    });
    assert!(
        app.provider
            .requests()
            .iter()
            .any(|req| aiden_json::to_string(&req.body).contains("PRIVATE_SKILL_INSTRUCTION_MARKER")),
        "first turn provider request must contain the private skill instruction marker"
    );

    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let nav = app.role("navigation", "Settings").expect("Settings navigation");
    let skills_nav = app
        .within(&nav.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Skills & Connectors"))
        .expect("Skills & Connectors nav button");
    app.h.click_node(&skills_nav);
    app.pump();
    app.wait_until("Use skills globally switch", |a| a.role("switch", "Use skills globally").is_some());
    app.click_role("switch", "Use skills globally");
    app.wait_until("Use skills globally unchecked", |a| !a.has_state("switch", "Use skills globally", "checked"));
    app.click_button("Back to app");
    app.wait_until("composer visible", |a| a.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY).is_some());

    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Continue after disabling skills.");
    app.click_button("Send message");
    app.wait_until("second turn copy buttons", |a| {
        a.all("button").into_iter().filter(|n| n.name() == Some("Copy message")).count() == 4
    });

    let requests = app.provider.requests();
    let next = requests.iter().rev().find(|req| {
        req.body.get("stream").and_then(Value::as_bool) == Some(true)
            && aiden_json::to_string(&req.body).contains("Continue after disabling skills.")
    });
    let next = next.expect("second turn streaming provider request");
    let next_body = aiden_json::to_string(&next.body);
    assert!(
        !next_body.contains("PRIVATE_SKILL_INSTRUCTION_MARKER"),
        "disabling Skills must remove hidden instructions from the next provider request"
    );

    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "$");
    app.wait_until("Skills listbox", |a| a.role("listbox", "Skills").is_some());
    let listbox = app.role("listbox", "Skills").expect("Skills listbox");
    assert_eq!(app.within(&listbox.info.path, "option").len(), 0);
}

/// The value a select trigger shows (`toHaveText`): the text drawn inside the combobox.
fn select_shows(app: &AppHarness, key: &str) -> Option<String> {
    let trigger = app.h.by_key(key)?.info.rect;
    app.h
        .elements()
        .into_iter()
        .filter(|e| {
            e.role != "combobox"
                && e.text.is_some()
                && e.rect[0] >= trigger[0]
                && e.rect[1] >= trigger[1]
                && e.rect[0] + e.rect[2] <= trigger[0] + trigger[2] + 0.5
                && e.rect[1] + e.rect[3] <= trigger[1] + trigger[3] + 0.5
        })
        .find_map(|e| e.text)
}

/// ts: inline visuals preference is chosen in Appearance and survives relaunch
#[test]
fn inline_visuals_preference_is_chosen_in_appearance_and_survives_relaunch() {
    let mut app = launched();
    opened_appearance(&mut app);
    reveal(&mut app, INLINE_VISUALS_KEY);
    let control = app.role("combobox", "Inline visuals").expect("Inline visuals combobox");
    assert_eq!(control.info.key.as_deref(), Some(INLINE_VISUALS_KEY));
    assert_eq!(select_shows(&app, INLINE_VISUALS_KEY).as_deref(), Some("Automatic"));

    click_revealed(&mut app, INLINE_VISUALS_KEY);
    app.wait_until("Inline visuals options", |a| a.role("option", "Off").is_some());
    app.click_role("option", "Off");
    app.wait_until("Inline visuals shows Off", |a| select_shows(a, INLINE_VISUALS_KEY).as_deref() == Some("Off"));
    wait_for_saved(&mut app, "inlineVisuals saved as off", |saved| {
        saved.get("inlineVisuals").and_then(Value::as_str) == Some("off")
    });

    let mut reopened = app.relaunch();
    opened_appearance(&mut reopened);
    reveal(&mut reopened, INLINE_VISUALS_KEY);
    assert!(reopened.role("combobox", "Inline visuals").is_some());
    assert_eq!(select_shows(&reopened, INLINE_VISUALS_KEY).as_deref(), Some("Off"));
}

/// ts: text fields rest on a fill and deepen it on focus without an accent edge
#[test]
fn text_fields_rest_on_a_fill_and_deepen_it_on_focus_without_an_accent_edge() {
    let mut app = launched();
    app.click_button("Settings");
    app.click_button("Voice & Speech");
    app.wait_until("Vocabulary fold", |a| a.starting_with("button", "Vocabulary").is_some());
    click_revealed(&mut app, "dictation-vocabulary-group");
    app.h.settle();
    app.wait_until("the Heard as field", |a| a.role("textbox", "Heard as").is_some());
    let shell = |app: &AppHarness| {
        app.h
            .elements()
            .into_iter()
            .find(|e| {
                !e.inert
                    && e.key.as_deref().is_some_and(|k| k == "dict-heard-shell" || k.ends_with("/dict-heard-shell"))
            })
            .expect("the Heard as field's box")
    };
    let rest = shell(&app);
    assert!(rest.fill.a > 0.0, "the field rests on a fill");
    assert!(rest.border_color.is_some_and(|c| c.a > 0.0), "a 1 px border at rest");
    app.h.focus("dict-heard");
    app.pump();
    app.wait_until("the fill deepens on focus", |a| shell(a).fill != rest.fill);
    let focused = shell(&app);
    assert_eq!(focused.border_color, rest.border_color, "focus never changes the border");
    assert!(app.role("textbox", "Heard as").expect("the field").info.focused, "the field holds focus");
}

/// ts: Live audio selectors keep long labels and chevrons inside their bounds
#[test]
fn live_audio_selectors_keep_long_labels_and_chevrons_inside_their_bounds() {
    let mut app = launched();
    app.live_audio.plug_in(&[
        ("audioinput", "fixture-mic", "MacBook Pro Microphone (Built-in) with a deliberately very long device name"),
        ("audiooutput", "fixture-speaker", "MacBook Pro Speakers (Built-in) with a deliberately very long device name"),
    ]);
    app.h.update(|s, _| {
        use aiden_feature_live::settings::LiveAudioDevices;
        s.live.settings_page.audio.value =
            LiveAudioDevices { input: "fixture-mic".to_owned(), output: "fixture-speaker".to_owned() };
    });
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Voice & Speech");
    app.wait_until("Aiden Live tab", |a| a.role("tab", "Aiden Live").is_some());
    app.click_role("tab", "Aiden Live");
    app.wait_until("Audio devices fold", |a| a.starting_with("button", "Audio devices").is_some());
    click_revealed(&mut app, "live-audio-group");
    app.h.settle();
    app.wait_until("Live input device", |a| a.role("combobox", "Live input device").is_some());

    for width in [1280.0_f32, 600.0, 390.0] {
        app.resize((width, 900.0));
        app.pump();
        for name in ["Live input device", "Live output device"] {
            let trigger = app.role("combobox", name).expect(name);
            let outer = trigger.info.rect;
            assert!(outer[2] > 0.0 && outer[3] > 0.0, "{name} has non-zero bounds at {width}");
            let prefix = format!("{}/", trigger.info.path);
            let children: Vec<_> = app
                .h
                .elements()
                .into_iter()
                .filter(|e| !e.inert && !e.exiting && e.path.starts_with(&prefix) && e.rect[2] > 0.0)
                .collect();
            assert!(
                children.iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("MacBook Pro"))),
                "{name} contains MacBook Pro label at {width}"
            );
            for child in &children {
                assert!(
                    child.rect[0] + child.rect[2] <= outer[0] + outer[2] + 1.5
                        && child.rect[1] + child.rect[3] <= outer[1] + outer[3] + 1.5,
                    "{name} child stays inside trigger bounds at {width}"
                );
            }
        }
    }
}

/// rust-only: Aiden Live's audio settings say when the test sound or a saved device choice fails
#[test]
fn aiden_lives_audio_settings_say_when_the_test_sound_or_a_saved_choice_fails() {
    let mut app = launched();
    let user_data = app.paths().user_data.clone();
    app.live_audio.plug_in(&[("audioinput", "fixture-mic", "Desk microphone")]);
    // A speaker that is not there any more.
    app.h.update(|s, _| s.live.settings_page.audio.value.output = "gone-speaker".to_owned());
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Voice & Speech");
    app.wait_until("Aiden Live tab", |a| a.role("tab", "Aiden Live").is_some());
    app.click_role("tab", "Aiden Live");
    // A missing device opens the group by itself.
    app.wait_until("the open devices", |a| a.role("combobox", "Live output device").is_some());
    click_revealed(&mut app, "live-audio-test");
    app.wait_until("the test sound failure", |a| {
        a.has_text("Could not play the test sound. Reconnect your speaker or choose System default.")
    });
    assert!(app.role("button", "Test speaker").is_some(), "it can be tried again");

    let layout = user_data.join(aiden_desktop::ui_state::RUST_UI_STATE_FILE);
    std::fs::remove_file(&layout).ok();
    std::fs::create_dir_all(layout.join("taken")).unwrap();
    click_revealed(&mut app, "live-audio-input-select");
    app.h.settle();
    app.click_role("option", "Desk microphone");
    app.wait_until("the save failure", |a| a.has_text("Could not save the audio device selection. Try again."));
    assert_eq!(app.state().live.settings_page.audio.value.input, "default", "the saved choice still shows");
}

/// ts: the Bot messaging switch persists through the real settings handler
#[test]
fn the_bot_messaging_switch_persists_through_the_real_settings_handler() {
    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Devices & Bots");
    app.wait_until("Bots tab", |a| a.role("tab", "Bots").is_some());
    app.click_role("tab", "Bots");
    app.wait_until("Bot messaging switch", |a| a.role("switch", "Bot messaging").is_some());
    assert!(app.has_state("switch", "Bot messaging", "checked"));

    let toggle = app.role("switch", "Bot messaging").expect("Bot messaging switch");
    if let Some(key) = toggle.info.key.as_deref() {
        click_revealed(&mut app, key);
    } else {
        app.click_role("switch", "Bot messaging");
    }
    app.wait_until("Bot messaging unchecked", |a| !a.has_state("switch", "Bot messaging", "checked"));
    let saved = app.state().services.settings.get_raw().unwrap_or_default();
    assert_eq!(saved.get("botMessaging").and_then(Value::as_bool), Some(false));

    // Persists across relaunch.
    let mut reopened = app.relaunch();
    reopened.click_button("Settings");
    reopened.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    reopened.click_button("Devices & Bots");
    reopened.wait_until("Bots tab", |a| a.role("tab", "Bots").is_some());
    reopened.click_role("tab", "Bots");
    reopened.wait_until("Bot messaging switch", |a| a.role("switch", "Bot messaging").is_some());
    assert!(!reopened.has_state("switch", "Bot messaging", "checked"));

    // Invalid patch is rejected by the real settings handler.
    let invalid = reopened
        .state()
        .services
        .settings
        .set(&aiden_json::json!({ "botMessaging": "false" }))
        .unwrap_err()
        .to_string();
    assert!(invalid.contains("Invalid Bot messaging setting"), "got {invalid}");

    // Turning back on clears `botMessaging: false`.
    let toggle = reopened.role("switch", "Bot messaging").expect("Bot messaging switch");
    if let Some(key) = toggle.info.key.as_deref() {
        click_revealed(&mut reopened, key);
    } else {
        reopened.click_role("switch", "Bot messaging");
    }
    reopened.wait_until("Bot messaging re-checked", |a| a.has_state("switch", "Bot messaging", "checked"));
    let saved = reopened.state().services.settings.get_raw().unwrap_or_default();
    let shown = aiden_settings_service::runtime_settings::runtime_settings_from(&saved);
    assert!(shown.get("botMessaging").is_none(), "`settings:get` leaves the default out");
}

/// Rust-only: a Live device choice is this computer's own (`aiden.live.audio-devices.v1` in
/// `localStorage`), never a synced setting, and it is still chosen after a relaunch.
#[test]
fn a_live_device_choice_stays_out_of_settings_and_survives_relaunch() {
    const KEY: &str = "aiden.live.audio-devices.v1";
    let mut app = launched();
    app.h.update(|s, _| aiden_desktop::ui_state::persist(s, KEY, r#"{"input":"fixture-mic","output":"default"}"#));
    let mut app = app.relaunch();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Voice & Speech");
    app.click_role("tab", "Aiden Live");
    // Main's Audio devices fold (`live-voice-settings.tsx`, #1136) holds the two selects.
    app.wait_until("Audio devices fold", |a| a.starting_with("button", "Audio devices").is_some());
    click_revealed(&mut app, "live-audio-group");
    app.h.settle();
    app.wait_until("Live input device", |a| a.role("combobox", "Live input device").is_some());
    let input = app.role("combobox", "Live input device").and_then(|n| n.info.key).expect("the input select");
    // No device names itself here, so the choice is kept without claiming it is gone
    // (`live-audio-settings.tsx:48-55`).
    assert!(combobox_shows(&app, &input, "Saved device"), "the saved choice is read back");

    click_revealed(&mut app, &input);
    app.wait_until("the device list", |a| a.role("option", "System default").is_some());
    app.click_role("option", "System default");
    app.wait_until("System default chosen", |a| combobox_shows(a, &input, "System default"));
    assert_eq!(ui_state(&app).get(KEY).and_then(Value::as_str), Some(r#"{"input":"default","output":"default"}"#));
    let settings = aiden_e2e::read_optional_json(&app.paths().user_data.join("settings.json")).unwrap_or(Value::Null);
    assert!(!aiden_json::to_string(&settings).contains("DeviceId"), "settings.json holds no device");
}

/// Whether the Settings nav button `name` carries `aria-current="page"`.
fn is_current_page(app: &AppHarness, name: &str) -> bool {
    fn walk(node: &serde_json::Value, key: &str) -> bool {
        let field = |name: &str| node.get(name).and_then(serde_json::Value::as_str);
        if field("key") == Some(key) {
            return field("current") == Some("page");
        }
        node.get("children").and_then(serde_json::Value::as_array).is_some_and(|all| all.iter().any(|n| walk(n, key)))
    }
    app.button(name).and_then(|node| node.info.key).is_some_and(|key| walk(&app.h.a11y(), &key))
}

/// ts: a merged Settings page switches tabs in place and Back to app leaves in one step
#[test]
fn a_merged_settings_page_switches_tabs_in_place_and_back_to_app_leaves_in_one_step() {
    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Voice & Speech");
    app.wait_until("Voice tab selected", |a| a.has_state("tab", "Voice", "selected"));

    for name in ["Text to Speech", "Aiden Live", "Voice"] {
        app.click_role("tab", name);
        app.wait_until(&format!("{name} tab selected"), |a| a.has_state("tab", name, "selected"));
        assert!(app.role("tabpanel", name).is_some(), "{name} panel shows");
        assert!(is_current_page(&app, "Voice & Speech"), "the nav keeps its page");
        assert!(app.role("heading", "Voice & Speech").is_some(), "Voice & Speech heading stays visible");
    }

    app.click_button("Back to app");
    app.wait_until("Settings closed in one step", |a| a.role("navigation", "Settings").is_none());
}

/// ts: settings search opens the tab that matched, the Links row on Appearance and Bot messaging on Bots
#[test]
fn settings_search_opens_the_tab_that_matched_the_links_row_on_appearance_and_bot_messaging_on_approvals() {
    let mut app = launched();
    app.resize((1100.0, 560.0));
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let search_key =
        app.role("combobox", "Search settings").and_then(|n| n.info.key).expect("Search settings combobox");

    app.fill(&search_key, "read aloud");
    app.click_role("option", "Voice & Speech: Text to Speech, Tab");
    app.wait_until("Text to Speech tab selected", |a| a.has_state("tab", "Text to Speech", "selected"));

    app.fill(&search_key, "open links");
    app.click_role("option", "Preferences: Links, Section");
    app.wait_until("Links combobox in viewport", |a| in_viewport(a, "combobox", "Open chat links in"));
    let pref_headings = app.all("heading").into_iter().filter(|n| n.name() == Some("Preferences")).count();
    assert_eq!(pref_headings, 1, "one Preferences heading");

    // Asking again brings the row back after the page was scrolled away from it.
    app.h.wheel(CONTENT_KEY, 2000.0);
    app.pump();
    assert!(!in_viewport(&app, "combobox", "Open chat links in"), "Links row scrolled out of viewport");
    app.click_role("option", "Preferences: Links, Section");
    app.wait_until("Links combobox back in viewport", |a| in_viewport(a, "combobox", "Open chat links in"));

    // Bot messaging lives on Devices & Bots → Bots (#1140).
    app.fill(&search_key, "message each other");
    // A page with tabs lists the tab (`settings-sidebar.tsx:69`, `:373`); only the lone Bots page of Linux reads
    // "Bots: Bot messaging, Section".
    app.click_role("option", "Devices & Bots: Bots, Tab");
    app.wait_until("Bots tab selected", |a| a.has_state("tab", "Bots", "selected"));
    app.wait_until("Bot messaging in viewport", |a| in_viewport(a, "switch", "Bot messaging"));
}

/// Rust-only: the sidebar's keys (`renderer/lib/roving-rows.ts`): letters find a page, and Return
/// opens it as a click would.
#[test]
fn the_settings_sidebar_opens_a_page_from_the_keyboard() {
    use aiden_feature_settings::SettingsHost as _;

    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.h.focus(&nav_key(SettingsPageId::Models));
    for key in ["ArrowDown", "s", "k"] {
        app.press(key);
    }
    assert_eq!(app.state().settings_ui().section, SettingsSection::Providers, "moving opens nothing");
    app.press("Enter");
    app.wait_until("Skills & Connectors", |a| a.role("heading", "Skills & Connectors").is_some());
    assert_eq!(app.state().settings_ui().section, SettingsSection::Skills);
}

/// Every indexed row opens in the real app: its page draws the row (or, while its state hides
/// it, the row's stand-in), any disclosure around it opens, and the light lands on it in view.
/// A renamed row key or a row that moved to another page fails here.
#[test]
fn every_searchable_setting_opens_lit_and_in_view() {
    use aiden_feature_settings::SettingsHost as _;
    use aiden_feature_settings::reveal;

    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let index = aiden_feature_settings::search::search_index(app.state());
    let entries: Vec<_> = index.entries().cloned().collect();
    assert!(entries.len() > 150, "only {} rows are searchable", entries.len());

    let find = |app: &AppHarness, key: &str| {
        app.h
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
    };
    let lit_on = |app: &AppHarness, key: &str| {
        let wash = find(app, &reveal::wash_key(app.state()));
        // A closed disclosure keeps its rows laid out but inert.
        wash.zip(find(app, key).filter(|row| !row.inert)).is_some_and(|(wash, row)| {
            let mut sides = wash.rect.iter().zip(row.rect);
            sides.all(|(a, b)| (a - b).abs() < 1.0)
        })
    };
    let in_view = |app: &AppHarness| {
        let Some(wash) = find(app, &reveal::wash_key(app.state())).map(|e| e.rect) else { return false };
        let content = find(app, CONTENT_KEY).expect("the content").rect;
        // A section taller than the page opens at its top.
        let middle = wash[1] + wash[3].min(content[3]) / 2.0;
        (content[1]..content[1] + content[3]).contains(&middle)
    };
    let mut problems = Vec::new();
    let mut stand_ins = Vec::new();
    for entry in entries {
        let target = entry.clone();
        app.h.update(move |s, tx| reveal::reveal_row(s, &target, tx));
        assert_eq!(app.state().settings_ui().section, entry.section);
        // The light lasts longer than this wait, and a jump on the open page glides.
        let landed = app.try_wait_until(1_500, &|a| {
            in_view(a) && (lit_on(a, &entry.row_key) || entry.fallback_key.is_some_and(|key| lit_on(a, key)))
        });
        if !landed {
            let wash = find(&app, &reveal::wash_key(app.state())).map(|e| e.rect);
            let row = find(&app, &entry.row_key).map(|e| e.rect);
            problems.push(format!("{} on {:?}: light {wash:?}, row {row:?}", entry.id, entry.section));
        } else if !lit_on(&app, &entry.row_key) {
            stand_ins.push(entry.id.to_string());
        }
    }
    println!("stand-ins: {stand_ins:?}");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
