//! port-of: tests/e2e/settings-unification.spec.ts
//!
//! The v0.1 Settings pages are Providers, Approvals, Appearance, Keyboard shortcuts and About
//! (`SettingsCapabilities::v0_1`). All 7 v0.1 cases run end-to-end against the real desktop app
//! (`Open chat links in` is M2 / v0.2 Links and intentionally omitted in v0.1). The 9 v0.2 cases
//! (Live audio, Skills, Voice & Speech text field, Voice & Speech merged tabs, Context & Limits
//! budgets and paid cache warming, Inline visuals, Bot messaging, and Settings search across v0.2
//! targets) stay excluded in the desktop ledger shard (`milestone: v0.2`).

use std::collections::BTreeMap;

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_feature_composer::COMPOSER_KEY;
use aiden_feature_settings::appearance::{
    BUSY_SEND_KEY, COLLAPSE_KEY, CONTEXT_USAGE_KEY, MODE_GROUP_KEY, THEME_GROUP_KEY, WIDTH_GROUP_KEY, WORK_DETAILS_KEY,
};
use aiden_feature_settings::shell::CONTENT_KEY;
use aiden_feature_transcript::list::{SCROLL_KEY, STACK_KEY};
use aiden_json::{Object, Value};
use aiden_theme::WorkspacePathFormat;

/// The ten theme presets, in grid order (`PRESETS`).
const PRESETS: [&str; 10] =
    ["Aiden", "Slate", "Berry", "Moss", "Paper", "Calm", "Graphite", "Dusk", "Midnight", "Monochrome"];

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// `openAppearance`: Settings → Appearance.
fn opened_appearance(app: &mut AppHarness) {
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Appearance");
    app.wait_until("Themes", |a| a.role("radiogroup", "Themes").is_some());
}

/// The persisted appearance settings (`settings.json` → `settings.appearance`).
fn saved_appearance(app: &AppHarness) -> Option<Value> {
    let document = aiden_e2e::read_optional_json(&app.paths().user_data.join("settings.json"))?;
    document.get("settings").and_then(|s| s.get("appearance")).cloned()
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
fn reveal(app: &mut AppHarness, key: &str) {
    let Some(node) = app.h.by_key(key) else { return };
    let (_, y) = node.center();
    let (_, height) = app.options().viewport;
    if y > height - 160.0 || y < 60.0 {
        app.h.wheel(CONTENT_KEY, -(y - height / 2.0));
        app.pump();
    }
}

/// Clicks a control by key after revealing it.
fn click_revealed(app: &mut AppHarness, key: &str) {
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

/// ts: all Settings pages fit narrow and wide windows; Telegram toggles stay on the right
///
/// The Telegram half is 8.2 (Bots); every v0.1 page is exercised at all three widths.
#[test]
fn all_settings_pages_fit_narrow_and_wide_windows() {
    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let destinations: Vec<String> =
        keyed(&app, "button", "settings-nav-").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(destinations, ["Providers", "Approvals", "Appearance", "Keyboard shortcuts", "About"]);

    for destination in &destinations {
        app.resize((1280.0, 800.0));
        if app.button("Show sidebar").is_some() {
            app.click_button("Show sidebar");
        }
        app.click_button(destination);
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
/// No v0.1 page declares tabs, so the merged-page half has no v0.1 tab to switch; the page half
/// runs at a short window where every page scrolls.
#[test]
fn a_settings_page_opens_at_the_top_not_at_the_last_pages_offset() {
    let mut app = launched();
    app.resize((1100.0, 560.0));
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());

    app.click_button("Appearance");
    app.wait_until("the Appearance heading", |a| a.role("heading", "Appearance").is_some());
    // Scroll the page away from its top.
    app.h.wheel(CONTENT_KEY, -600.0);
    app.pump();
    app.wait_until("a scrolled page", |a| !in_viewport(a, "heading", "Appearance"));

    app.click_button("Approvals");
    app.wait_until("the Approvals heading", |a| a.role("heading", "Approvals").is_some());
    assert!(in_viewport(&app, "heading", "Approvals"), "a page opens at its top");

    // Reopening the previously scrolled page starts at the top too, not its old offset.
    app.click_button("Appearance");
    app.wait_until("the Appearance heading", |a| a.role("heading", "Appearance").is_some());
    assert!(in_viewport(&app, "heading", "Appearance"), "reopened page starts at its top");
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
    let mut app = app.relaunch();
    app.resize((1800.0, 900.0));
    app.wait_until("chat row in sidebar", |a| a.starting_with("button", "Chat width geometry probe").is_some());
    app.click_starting("button", "Chat width geometry probe");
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
        let kernel = s.kernel.clone();
        assert!(kernel.commands.dispatch(aiden_keymap::CommandId::SettingsOpen, s, tx), "settings.open ran");
    });
    app.wait_until("Settings", |a| a.role("heading", "Settings").is_some());
    assert!(a_hidden_settings_sidebar(&app), "Settings opens with the chat sidebar hidden");
}

fn a_hidden_settings_sidebar(app: &AppHarness) -> bool {
    app.button("Show sidebar").is_some() && app.role("navigation", "Settings").is_none_or(|nav| nav.info.rect[2] <= 0.5)
}
