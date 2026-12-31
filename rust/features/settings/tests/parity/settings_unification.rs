//! port-of: tests/e2e/settings-unification.spec.ts
//!
//! Settings unification and responsive layout parity cases driven through `Harness`.

use aiden_feature_settings::appearance::{
    self, BUSY_SEND_KEY, CHAT_DETAILS_KEY, COLLAPSE_KEY, CONTEXT_USAGE_KEY, MODE_GROUP_KEY, SAVE_DEBOUNCE_MS,
    THEME_GROUP_KEY, WIDTH_GROUP_KEY, WORK_DETAILS_KEY,
};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::host::SettingsUi;
use aiden_feature_settings::registry::PageRegistry;
use aiden_feature_settings::shell::{
    BACK_KEY, CONTENT_KEY, EMPTY_KEY, PAGE_HEADING_TITLE_KEY, PANEL_KEY, SEARCH_KEY, SEARCH_LISTBOX_KEY,
    SEARCH_LIVE_KEY, TABS_KEY, nav_key, search_option_key, set_viewport,
};
use aiden_feature_settings::{Look, SettingsHost, UsageDataStatus, appearance as app_page, shortcuts};
use aiden_rune_test::Harness;
use aiden_settings_core::section::available_settings_pages;
use aiden_settings_core::{SettingsCapabilities, SettingsPageId, SettingsSection};
use aiden_theme::{
    AppearanceConfig, BusySend, ChatWidth, CollapseTiming, PRESETS, PresetId, Scheme, ThemeSelection, WorkDetails,
    WorkspacePathFormat,
};
use rune::{Color, Cx, El, col, text};

use crate::{checked_in, field, has_text, mount_appearance, mount_shell, radios_in, states};

fn same_color(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01 && (a.a - b.a).abs() < 0.01
}

fn info(h: &Harness<FakeSettingsHost>, key: &str) -> rune::ElementInfo {
    h.by_key(key).unwrap_or_else(|| panic!("missing element `{key}`")).info
}

fn tile_key(id: PresetId) -> String {
    format!("{THEME_GROUP_KEY}-{}", id.as_str())
}

fn width_key(w: ChatWidth) -> String {
    format!("{WIDTH_GROUP_KEY}-{}", w.as_str())
}

fn tab_key(s: SettingsSection) -> String {
    format!("{TABS_KEY}-{}", s.id())
}

fn shell_view(s: &FakeSettingsHost, cx: &mut Cx<FakeSettingsHost>) -> El {
    aiden_feature_settings::view(s, cx)
}

/// Distinct tile columns in the Themes grid (TS counts distinct `left`s).
fn tile_columns(h: &Harness<FakeSettingsHost>) -> usize {
    let mut lefts: Vec<i32> = PRESETS.iter().map(|p| info(h, &tile_key(p.id)).rect[0].round() as i32).collect();
    lefts.sort_unstable();
    lefts.dedup();
    lefts.len()
}

/// Whether the System mode card draws its glyph.
fn mode_icon_shown(h: &Harness<FakeSettingsHost>) -> bool {
    let prefix = h.by_key(&format!("{MODE_GROUP_KEY}-system")).expect("System mode card").info.path;
    h.elements().into_iter().any(|e| e.path.starts_with(&prefix) && e.role == "icon" && e.rect[2] > 0.0)
}

fn flush_saves(h: &mut Harness<FakeSettingsHost>) {
    h.update(|s, _| {
        s.now += SAVE_DEBOUNCE_MS;
        appearance::tick(s);
    });
}

fn saved_presets(h: &Harness<FakeSettingsHost>) -> (ThemeSelection, ThemeSelection) {
    let saved = h.state().appearance_saves.last().expect("a durable save");
    (saved.variant(Scheme::Light).preset, saved.variant(Scheme::Dark).preset)
}

/// Component check (TS: theme tiles select a preset for both schemes, persist it, and reflow to the content width).
#[test]
fn theme_tiles_select_preset_for_both_schemes_persist_and_reflow_to_content_width() {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.appearance = Some(AppearanceConfig::default());
    host.ui = SettingsUi::with_sidebar(SettingsSection::Appearance, 1280.0, false, 272.0);
    let mut h = mount_shell(host);
    h.settle();
    assert_eq!(radios_in(&h, THEME_GROUP_KEY).len(), 10);
    assert_eq!(radios_in(&h, MODE_GROUP_KEY).len(), 3);

    // One click picks a preset for both schemes.
    assert!(h.click(&tile_key(PresetId::Dusk)));
    h.settle();
    assert_eq!(checked_in(&h, THEME_GROUP_KEY).as_deref(), Some("Dusk"));
    let checked = h
        .all_by_role("radio")
        .into_iter()
        .filter(|n| n.key().contains(&format!("{THEME_GROUP_KEY}-")))
        .filter(|n| states(&h, n.key()).iter().any(|s| s == "checked"))
        .count();
    assert_eq!(checked, 1);
    assert!(has_text(&h, "Current theme: Dusk"));
    flush_saves(&mut h);
    let dusk = ThemeSelection::Preset(PresetId::Dusk);
    assert_eq!(saved_presets(&h), (dusk, dusk));

    // Roving focus: arrow keys move focus and selection together.
    h.focus(&tile_key(PresetId::Dusk));
    h.press("ArrowRight");
    h.settle();
    assert!(h.focused().is_some_and(|k| k.ends_with(&tile_key(PresetId::Midnight))), "focus {:?}", h.focused());
    assert_eq!(checked_in(&h, THEME_GROUP_KEY).as_deref(), Some("Midnight"));
    flush_saves(&mut h);
    let midnight = ThemeSelection::Preset(PresetId::Midnight);
    assert_eq!(saved_presets(&h), (midnight, midnight));

    // Relaunch: the saved config comes back checked.
    let saved = h.state().appearance_saves.last().unwrap().clone();
    let mut again = FakeSettingsHost::new(SettingsSection::Appearance);
    again.appearance = Some(saved);
    again.ui = SettingsUi::with_sidebar(SettingsSection::Appearance, 1280.0, false, 272.0);
    let mut h = mount_shell(again);
    h.settle();
    assert_eq!(checked_in(&h, THEME_GROUP_KEY).as_deref(), Some("Midnight"));

    // 1280 wide: five columns and the mode glyphs; 390 wide: two columns and no glyphs.
    assert_eq!(tile_columns(&h), 5);
    assert!(mode_icon_shown(&h));
    h.update(|s, tx| set_viewport(s, 390.0, tx));
    h.rt.set_viewport((390.0, 900.0), 1.0);
    h.settle();
    assert_eq!(tile_columns(&h), 2);
    assert!(!mode_icon_shown(&h));
}

/// Component check (TS: chat width setting resizes the transcript and composer together and persists).
///
/// The Settings half: the four widths, live preview and the durable save (end-to-end column
/// geometry runs in `apps/aiden-desktop/tests/e2e/settings_unification.rs`).
#[test]
fn chat_width_setting_drives_transcript_and_composer_width_and_persists() {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.appearance = Some(AppearanceConfig::default());
    host.ui = SettingsUi::with_sidebar(SettingsSection::Appearance, 1280.0, false, 272.0);
    let mut h = Harness::mount(host, shell_view, (1280.0, 2400.0), false);
    h.settle();
    assert_eq!(radios_in(&h, WIDTH_GROUP_KEY), vec!["Narrow", "Default", "Wide", "Full"]);

    for width in ChatWidth::ALL {
        assert!(h.click(&width_key(*width)));
        h.settle();
        assert_eq!(checked_in(&h, WIDTH_GROUP_KEY).as_deref(), Some(width.label()));
        assert_eq!(h.state().previews.last().unwrap().chat_width, *width);
    }

    // The preference is durable.
    assert!(h.click(&width_key(ChatWidth::Wide)));
    h.settle();
    flush_saves(&mut h);
    assert_eq!(h.state().appearance_saves.last().unwrap().chat_width, ChatWidth::Wide);
    assert_eq!(
        h.state().appearance_saves.last().unwrap().to_value().get("chatWidth").and_then(|v| v.as_str()),
        Some("wide")
    );

    // Narrow content (390px) reflows the four cards to two by two.
    h.update(|s, tx| set_viewport(s, 390.0, tx));
    h.rt.set_viewport((390.0, 1200.0), 1.0);
    h.settle();
    let w0 = info(&h, &width_key(ChatWidth::Narrow)).rect;
    let w1 = info(&h, &width_key(ChatWidth::Default)).rect;
    let w2 = info(&h, &width_key(ChatWidth::Wide)).rect;
    assert!((w0[1] - w1[1]).abs() < 1.0);
    assert!(w2[1] > w0[1] + 20.0, "narrow width picker must wrap to 2 columns");
    assert!(w1[0] + w1[2] <= 390.0 + 0.5);
}

/// Component check (TS: text fields rest on a fill and deepen it on focus without an accent edge).
#[test]
fn text_fields_rest_on_a_fill_and_deepen_on_focus_without_accent_edge() {
    let host = FakeSettingsHost::new(SettingsSection::Shortcut);
    let look = Look::fallback(false);
    let mut h = mount_shell(host);
    h.settle();

    // Settings sidebar search field rests on p.input and deepens to p.control on focus with no border.
    let rest_field = info(&h, SEARCH_KEY);
    assert!(same_color(rest_field.fill, look.p.input), "rest fill should be p.input");
    assert!(rest_field.border_color.is_none());

    h.focus(&format!("{SEARCH_KEY}-input"));
    h.settle();
    let focused_field = info(&h, SEARCH_KEY);
    assert!(same_color(focused_field.fill, look.p.control), "focused fill should deepen to p.control");
    assert!(focused_field.border_color.is_none());
    let focused_input = info(&h, &format!("{SEARCH_KEY}-input"));
    assert!(focused_input.border_color.is_none(), "input itself must not draw an accent border");

    // Shortcuts search field behaves identically.
    let s_rest = info(&h, shortcuts::SEARCH_KEY);
    assert!(same_color(s_rest.fill, look.p.input));
    assert!(s_rest.border_color.is_none());
    h.focus(&format!("{}-input", shortcuts::SEARCH_KEY));
    h.settle();
    let s_focused = info(&h, shortcuts::SEARCH_KEY);
    assert!(same_color(s_focused.fill, look.p.control));
    assert!(s_focused.border_color.is_none());
}

fn render_all_pages_at_width(width: f32) {
    let caps = SettingsCapabilities::electron(true, true, true, true, true);
    let pages = available_settings_pages(&caps);
    for page in &pages {
        let mut host = FakeSettingsHost::new(page.tabs[0]);
        host.capabilities = caps;
        host.appearance = Some(AppearanceConfig::default());
        host.usage = Some(UsageDataStatus { enabled: true, env_disabled: false, has_key: true, notice_pending: false });
        host.ui = SettingsUi::with_sidebar(page.tabs[0], width, false, 272.0);
        let mut h = Harness::mount(host, shell_view, (width, 1600.0), false);
        h.settle();

        // Check visible interactive controls & switches stay within viewport bounds with no horizontal overflow.
        for el in h.elements() {
            if el.inert || el.exiting || el.rect[2] == 0.0 {
                continue;
            }
            if matches!(el.role, "button" | "radio" | "switch" | "combobox" | "tab") {
                assert!(
                    el.rect[0] >= -0.5 && el.rect[0] + el.rect[2] <= width + 1.0,
                    "page `{}` at width={width}: control {:?} ({}) overflowed bounds {:?}",
                    page.title,
                    el.key,
                    el.role,
                    el.rect
                );
            }
            if el.role == "switch" {
                // Switches stay trailing on the right side cleanly even on narrow windows.
                assert!(el.rect[0] > width * 0.45, "switch {:?} left={} should stay trailing", el.key, el.rect[0]);
            }
        }
    }
}

/// ts: all Settings pages fit narrow and wide windows
/// Component check (TS: all Settings pages fit narrow and wide windows; Telegram toggles stay on the right).
#[test]
fn all_settings_pages_fit_narrow_and_wide_windows() {
    for width in [1280.0, 600.0, 390.0] {
        render_all_pages_at_width(width);
    }

    // Verify FieldLayout::Split rows in Appearance stack vertically below 540px and sit side-by-side at 1280px.
    let mut wide_host = FakeSettingsHost::new(SettingsSection::Appearance);
    wide_host.appearance = Some(AppearanceConfig::default());
    wide_host.ui = SettingsUi::with_sidebar(SettingsSection::Appearance, 1280.0, false, 272.0);
    let h_wide = mount_shell(wide_host);
    let wd_wide_row = info(&h_wide, &format!("{WORK_DETAILS_KEY}-row")).rect;
    let wd_wide_ctrl = info(&h_wide, WORK_DETAILS_KEY).rect;
    assert!(wd_wide_ctrl[1] < wd_wide_row[1] + wd_wide_row[3] * 0.75);

    let mut narrow_host = FakeSettingsHost::new(SettingsSection::Appearance);
    narrow_host.appearance = Some(AppearanceConfig::default());
    narrow_host.ui = SettingsUi::with_sidebar(SettingsSection::Appearance, 390.0, false, 272.0);
    let mut h_narrow = Harness::mount(narrow_host, shell_view, (390.0, 1200.0), false);
    h_narrow.settle();
    let wd_narrow_row = info(&h_narrow, &format!("{WORK_DETAILS_KEY}-row")).rect;
    let wd_narrow_ctrl = info(&h_narrow, WORK_DETAILS_KEY).rect;
    assert!(
        wd_narrow_ctrl[1] > wd_narrow_row[1] + 20.0,
        "split select row should stack vertically on 390px content ({wd_narrow_ctrl:?} in {wd_narrow_row:?})"
    );
}

fn tall_voice_body(_: &FakeSettingsHost, section: SettingsSection, _look: &Look) -> El {
    let label = format!("Body for {}", section.id());
    col()
        .key(format!("voice-body-{}", section.id()))
        .w_full()
        .child(text(label).key(format!("voice-top-{}", section.id())))
        .child(col().h(1600.0))
}

fn merged_host(section: SettingsSection) -> FakeSettingsHost {
    let mut host = FakeSettingsHost::new(section);
    host.capabilities = SettingsCapabilities::electron(true, true, true, true, true);
    host.appearance = Some(AppearanceConfig::default());
    let mut reg = PageRegistry::new();
    reg.register(SettingsPageId::VoiceSpeech, tall_voice_body);
    host.registry = Some(reg);
    host
}

/// Component check (TS: a merged Settings page switches tabs in place and Back to app leaves in one step; v0.2 Voice & Speech).
#[test]
fn merged_settings_page_switches_tabs_in_place_and_back_leaves_in_one_step() {
    let mut h = mount_shell(merged_host(SettingsSection::Voice));
    h.settle();

    assert!(h.by_key("voice-body-voice").is_some());
    assert_eq!(field(&h, &nav_key(SettingsPageId::VoiceSpeech), "current").as_deref(), Some("page"));

    assert!(h.click(&tab_key(SettingsSection::Tts)));
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Tts);
    assert!(h.by_key("voice-body-tts").is_some());
    assert!(h.by_key(PANEL_KEY).is_some());
    assert_eq!(field(&h, &nav_key(SettingsPageId::VoiceSpeech), "current").as_deref(), Some("page"));
    assert_eq!(h.state().navigations.len(), 1);
    assert!(h.state().navigations[0].replace);

    // Back to app leaves Settings in one step regardless of tab switches.
    assert!(h.click(BACK_KEY));
    assert_eq!(h.state().left, 1);
}

/// Component check (TS: a Settings page or tab opens at the top, not at the last page's offset).
#[test]
fn settings_page_or_tab_opens_at_the_top() {
    let mut h = mount_shell(merged_host(SettingsSection::Appearance));
    h.settle();
    let appearance_top = info(&h, app_page::PAGE_KEY).rect[1];

    // Appearance scrolled down, then Voice & Speech opens at the top.
    assert!(h.wheel(CONTENT_KEY, -600.0));
    h.settle();
    assert!(info(&h, app_page::PAGE_KEY).rect[1] < appearance_top - 200.0, "Appearance must scroll first");
    // (A pointer press right after a wheel only stops the scroll, so navigate by keyboard.)
    h.focus(&nav_key(SettingsPageId::VoiceSpeech));
    h.press(" ");
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Voice);
    let voice_top = info(&h, "voice-top-voice").rect[1];
    let mut fresh = mount_shell(merged_host(SettingsSection::Voice));
    fresh.settle();
    let unscrolled_voice_top = info(&fresh, "voice-top-voice").rect[1];
    assert!(
        (voice_top - unscrolled_voice_top).abs() < 2.0,
        "Voice opened at {voice_top}, top is {unscrolled_voice_top}"
    );

    // A tab on a merged page starts at the top too, and the chosen tab keeps focus.
    assert!(h.wheel(CONTENT_KEY, -400.0));
    h.settle();
    assert!(info(&h, "voice-top-voice").rect[1] < unscrolled_voice_top - 50.0);
    // The tab strip scrolled out of view with the page; choose the tab from the keyboard.
    h.focus(&tab_key(SettingsSection::Tts));
    h.press(" ");
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Tts);
    let tts_top = info(&h, "voice-top-tts").rect[1];
    assert!((tts_top - unscrolled_voice_top).abs() < 2.0, "Text to Speech opened at {tts_top}");
    assert!(h.focused().is_some_and(|k| k.ends_with(&tab_key(SettingsSection::Tts))), "focus {:?}", h.focused());

    // Back to Preferences (Appearance) from a scrolled page: the page itself starts at the top.
    assert!(h.wheel(CONTENT_KEY, -400.0));
    h.settle();
    h.focus(&nav_key(SettingsPageId::Preferences));
    h.press(" ");
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Appearance);
    let app_top = info(&h, app_page::PAGE_KEY).rect[1];
    assert!((app_top - appearance_top).abs() < 2.0, "Appearance opened at {app_top}, top is {appearance_top}");
}

/// Component check (TS: settings search opens the tab that matched, the Links row on Appearance and Bot messaging on Approvals).
#[test]
fn settings_search_opens_matched_tab() {
    let mut h = mount_shell(merged_host(SettingsSection::Appearance));
    h.settle();

    // Searching "read aloud" narrows navigation to Voice & Speech pointing at Tts.
    h.focus(&format!("{SEARCH_KEY}-input"));
    h.type_text("read aloud");
    h.settle();
    assert!(h.by_key(&nav_key(SettingsPageId::VoiceSpeech)).is_some());
    assert!(h.by_key(&nav_key(SettingsPageId::StorageAbout)).is_none());
    assert!(h.click(&nav_key(SettingsPageId::VoiceSpeech)));
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Tts);

    // Escape clears search and restores navigation; searching "approval" opens Approvals tab.
    h.focus(&format!("{SEARCH_KEY}-input"));
    h.press("Escape");
    h.settle();
    assert!(h.by_key(&nav_key(SettingsPageId::StorageAbout)).is_some());

    h.focus(&format!("{SEARCH_KEY}-input"));
    h.type_text("approval");
    h.settle();
    assert!(h.click(&nav_key(SettingsPageId::Approvals)));
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Approvals);

    // Unmatched search shows empty status.
    h.focus(&format!("{SEARCH_KEY}-input"));
    h.press("Escape");
    h.focus(&format!("{SEARCH_KEY}-input"));
    h.type_text("zzq-no-match");
    h.settle();
    assert!(h.by_key(EMPTY_KEY).is_some());
}

/// Component check (TS: composer context usage visibility updates immediately from Appearance).
#[test]
fn composer_context_usage_switch_previews_and_persists() {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.appearance = Some(AppearanceConfig::default());
    let mut h = mount_appearance(host);
    h.settle();
    assert!(h.click(CHAT_DETAILS_KEY));
    h.settle();
    let initial = h.state().appearance_config().unwrap().show_composer_context_usage;
    for enabled in [!initial, initial] {
        assert!(h.click(CONTEXT_USAGE_KEY));
        h.settle();
        assert_eq!(states(&h, CONTEXT_USAGE_KEY).iter().any(|s| s == "checked"), enabled);
        // The preview reaches the app at once (the composer reads it on its next frame).
        assert_eq!(h.state().previews.last().unwrap().show_composer_context_usage, enabled);
    }
}

/// Component check (TS: chat detail, collapse, busy-send and shared link preferences persist without overflowing).
///
/// `Open chat links in` is not a v0.1 Appearance row in Rust; the other three are.
#[test]
fn composer_context_usage_chat_detail_collapse_and_busy_send_persist_without_overflow() {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.appearance = Some(AppearanceConfig::default());
    host.ui = SettingsUi::with_sidebar(SettingsSection::Appearance, 1280.0, false, 272.0);
    let mut h = Harness::mount(host, shell_view, (1280.0, 2400.0), false);
    h.settle();
    assert!(h.click(CHAT_DETAILS_KEY));
    h.settle();

    for (key, value, label) in [
        (WORK_DETAILS_KEY, "verbose", "Verbose"),
        (COLLAPSE_KEY, "next-input", CollapseTiming::NextInput.label()),
        (BUSY_SEND_KEY, "steer", "Steer"),
    ] {
        assert!(h.click(key));
        h.settle();
        assert!(h.click(&format!("{key}-menu-{value}")), "missing option {key}-menu-{value}");
        h.settle();
        assert!(
            texts_under(&h, key).iter().any(|t| t == label),
            "{key} shows {:?}, expected {label}",
            texts_under(&h, key)
        );
    }

    for width in [1280.0, 600.0, 390.0] {
        h.update(|s, tx| set_viewport(s, width, tx));
        h.rt.set_viewport((width, 2400.0), 1.0);
        h.settle();
        for key in [WORK_DETAILS_KEY, COLLAPSE_KEY, BUSY_SEND_KEY] {
            let r = info(&h, key).rect;
            assert!(r[0] >= 0.0 && r[0] + r[2] <= width, "{key} at {width}px overflows: {r:?}");
        }
    }

    flush_saves(&mut h);
    let saved = h.state().appearance_saves.last().unwrap().clone();
    assert_eq!(saved.work_details, WorkDetails::Verbose);
    assert_eq!(saved.work_details_collapse_timing, CollapseTiming::NextInput);
    assert_eq!(saved.busy_send_behavior, BusySend::Steer);

    // Relaunch shows the saved choices.
    let mut again = FakeSettingsHost::new(SettingsSection::Appearance);
    again.appearance = Some(saved);
    let mut h = mount_appearance(again);
    h.settle();
    assert!(h.click(CHAT_DETAILS_KEY));
    h.settle();
    assert!(texts_under(&h, WORK_DETAILS_KEY).iter().any(|t| t == "Verbose"));
    assert!(texts_under(&h, COLLAPSE_KEY).iter().any(|t| t == CollapseTiming::NextInput.label()));
    assert!(texts_under(&h, BUSY_SEND_KEY).iter().any(|t| t == "Steer"));
}

/// Text runs inside the element keyed `key`.
fn texts_under(h: &Harness<FakeSettingsHost>, key: &str) -> Vec<String> {
    let prefix = info(h, key).path;
    h.elements().into_iter().filter(|e| e.path.starts_with(&prefix)).filter_map(|e| e.text).collect()
}

/// Component check (TS: workspace paths default hidden, change live, and survive relaunch).
#[test]
fn workspace_paths_default_hidden_and_round_trip_through_host() {
    // Per docs/settings-design-system.md, v0.1 Appearance intentionally omits Workspace paths
    // controls from the UI, while AppearanceConfig preserves the preference across saves/JSON.
    let default_cfg = AppearanceConfig::default();
    assert!(!default_cfg.show_workspace_paths);
    assert_eq!(default_cfg.workspace_path_format, WorkspacePathFormat::Middle);

    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.appearance = Some(AppearanceConfig {
        show_workspace_paths: true,
        workspace_path_format: WorkspacePathFormat::End,
        ..AppearanceConfig::default()
    });
    let mut h = mount_appearance(host);
    h.settle();
    assert!(h.by_key("appearance-workspace-paths").is_none());

    // Saving another preference preserves show_workspace_paths + workspace_path_format.
    assert!(h.click(CONTEXT_USAGE_KEY));
    h.update(|s, _| {
        s.now += SAVE_DEBOUNCE_MS;
        appearance::tick(s);
    });
    let saved = h.state().appearance_saves.last().unwrap();
    assert!(saved.show_workspace_paths);
    assert_eq!(saved.workspace_path_format, WorkspacePathFormat::End);
    let round_trip = aiden_theme::normalize(&saved.to_value());
    assert!(round_trip.show_workspace_paths);
    assert_eq!(round_trip.workspace_path_format, WorkspacePathFormat::End);
}

#[test]
fn links_search_anchor_scrolls_to_links_row_and_plain_appearance_resets_to_top() {
    let mut host = FakeSettingsHost::new(SettingsSection::About);
    host.capabilities.ported = aiden_settings_core::SectionSet::ALL;
    host.browser_link_opening = Some("ask");
    let mut h = mount_shell(host);
    h.settle();

    // Searching "open links" targets `SettingsSection::Links` under Preferences and scrolls the
    // "Open chat links in" row into the viewport.
    h.update(|s, _| s.ui.search.text = "open links".to_owned());
    h.settle();
    assert!(h.click(&aiden_feature_settings::shell::nav_key(aiden_settings_core::SettingsPageId::Preferences)));
    h.settle();
    assert_eq!(h.state().ui.section, SettingsSection::Links);
    assert!(h.state().ui.anchor.is_some());
    let content = h.by_key(aiden_feature_settings::shell::CONTENT_KEY).expect("settings-content");
    let links = h.by_key(appearance::BROWSER_LINK_OPENING_KEY).expect("Open chat links in combobox");
    assert!(
        links.info.rect[1] >= content.info.rect[1]
            && links.info.rect[1] + links.info.rect[3] <= content.info.rect[1] + content.info.rect[3],
        "Links row should be scrolled into viewport: links={:?}, content={:?}",
        links.info.rect,
        content.info.rect
    );
    let scrolled_y = info(&h, "settings-page").rect[1];
    assert!(scrolled_y < content.info.rect[1], "content scrolled past top: page_y={scrolled_y}");

    // Clearing search and clicking Preferences resets back to the top.
    h.update(|s, _| s.ui.search.clear());
    h.settle();
    h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -600.0);
    h.settle();
    assert!(h.click(&aiden_feature_settings::shell::nav_key(aiden_settings_core::SettingsPageId::Preferences)));
    h.settle();
    assert_eq!(h.state().ui.section, SettingsSection::Appearance);
    let top_y = info(&h, "settings-page").rect[1];
    assert!(top_y > scrolled_y, "clearing anchor returns page to top: top_y={top_y}, scrolled_y={scrolled_y}");
}

#[test]
fn settings_search_shows_nested_tabs_and_anchors_with_keyboard_listbox_and_live_count() {
    let mut h = mount_shell(merged_host(SettingsSection::Providers));
    h.settle();

    // Searching "bot" matches Devices & Bots with nested Bots tab, Bot computers tab, and Bot bubbles anchor.
    h.focus(&format!("{SEARCH_KEY}-input"));
    h.type_text("bot");
    h.settle();

    assert!(h.by_key(SEARCH_LISTBOX_KEY).is_some(), "search results render inside a listbox");
    let bots_opt = search_option_key(SettingsPageId::DevicesBots, SettingsSection::Bots);
    let bubbles_opt = search_option_key(SettingsPageId::DevicesBots, SettingsSection::BotBubbles);
    assert!(h.by_key(&bots_opt).is_some(), "nested Bots tab option renders");
    assert!(h.by_key(&bubbles_opt).is_some(), "nested Bot bubbles section option renders");
    assert!(has_text(&h, "Tab"));
    assert!(has_text(&h, "Section"));

    // Live region announces the matching option count.
    let live = h.by_key(SEARCH_LIVE_KEY).expect("live status region");
    assert!(
        live.info.text.as_deref().is_some_and(|t| t.ends_with("matching settings")),
        "live status={:?}",
        live.info.text
    );

    // ArrowDown / Home / End walk options while keeping search focus, and Enter opens the active option.
    let initial_idx = h.state().settings_ui().search_active_index;
    h.press("ArrowDown");
    h.settle();
    assert_eq!(h.state().settings_ui().search_active_index, initial_idx + 1);
    h.press("Home");
    h.settle();
    assert_eq!(h.state().settings_ui().search_active_index, 0);
    h.press("Enter");
    h.settle();
    assert_ne!(h.state().settings_ui().section, SettingsSection::Providers);

    // Quiet search subtitles disambiguate Skills & Connectors and Connections.
    h.focus(&format!("{SEARCH_KEY}-input"));
    h.press("Escape");
    h.focus(&format!("{SEARCH_KEY}-input"));
    h.type_text("connect");
    h.settle();
    assert!(has_text(&h, "Skills, MCP connectors & hooks"));
    assert!(has_text(&h, "Paired devices & local apps"));
}

/// rust-only: main's sidebar list takes its keys from `useRovingRows`
/// (`renderer/components/settings/settings-sidebar.tsx`, `renderer/lib/roving-rows.ts`).
#[test]
fn the_sidebar_list_moves_by_arrows_ends_and_first_letters() {
    let mut h = Harness::mount(merged_host(SettingsSection::Providers), shell_view, (1200.0, 1200.0), false);
    h.settle();
    let at = |h: &Harness<FakeSettingsHost>, page: SettingsPageId| {
        assert!(h.focused().is_some_and(|k| k.ends_with(&nav_key(page))), "{page:?}: {:?}", h.focused());
    };
    h.focus(&nav_key(SettingsPageId::Models));
    h.press("ArrowDown");
    at(&h, SettingsPageId::Subagents);
    h.press("End");
    at(&h, SettingsPageId::StorageAbout);
    h.press("Home");
    at(&h, SettingsPageId::Models);
    // One letter steps past the current row; a longer query stays on a row it still names.
    h.press("s");
    at(&h, SettingsPageId::Subagents);
    h.press("k");
    at(&h, SettingsPageId::SkillsConnectors);
    assert_eq!(h.state().settings_ui().section, SettingsSection::Providers, "moving opens nothing");
    h.press("End");
    h.press("Space");
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Storage);
}

#[test]
fn compact_sidebar_selection_closes_drawer_and_focuses_page_heading() {
    let mut host = merged_host(SettingsSection::Providers);
    host.ui = SettingsUi::with_sidebar(SettingsSection::Providers, 600.0, false, 272.0);
    let mut h = Harness::mount(host, shell_view, (600.0, 900.0), false);
    h.settle();
    h.update(|s, tx| {
        aiden_feature_settings::shell::split_event(s, aiden_ui::components::shell::SplitEvent::SetCollapsed(false), tx);
    });
    h.settle();
    assert!(h.state().settings_ui().split.compact_open(), "compact sidebar opens as overlay");

    assert!(h.click(&nav_key(SettingsPageId::Approvals)));
    h.settle();
    assert_eq!(h.state().settings_ui().section, SettingsSection::Approvals);
    assert!(!h.state().settings_ui().split.compact_open(), "compact drawer closes on selection");
    assert!(
        h.focused().is_some_and(|k| k.ends_with(PAGE_HEADING_TITLE_KEY)),
        "focus moves to page heading, got {:?}",
        h.focused()
    );
}

#[test]
fn unified_search_reaches_row_hits_when_pages_also_match_and_sets_autocomplete() {
    let mut h = mount_shell(merged_host(SettingsSection::Providers));
    h.settle();

    h.focus(&format!("{SEARCH_KEY}-input"));
    h.type_text("bot");
    h.settle();

    // m2: searchbox declares aria-autocomplete="list" while searching.
    assert_eq!(field(&h, &format!("{SEARCH_KEY}-input"), "autoComplete").as_deref(), Some("list"));

    // M5: End jumps past page/tab/anchor options to the final deduplicated row hit, and Enter reveals it.
    let pages = available_settings_pages(&h.state().settings_capabilities());
    let page_opts = aiden_feature_settings::shell::sidebar_search_options(&pages, "bot", h.state().platform);
    assert!(!page_opts.is_empty());
    h.press("End");
    h.settle();
    let end_idx = h.state().settings_ui().search_active_index;
    assert!(
        end_idx >= page_opts.len(),
        "End must reach row hits beyond page options ({end_idx} vs {})",
        page_opts.len()
    );
    h.press("Enter");
    h.settle();
    assert!(
        !h.state().settings_ui().reveal.is_idle(),
        "Enter on an active row hit reveals it (section={:?}, active_idx={}, focused={:?}, search_focused={}, query={:?})",
        h.state().settings_ui().section,
        h.state().settings_ui().search_active_index,
        h.focused(),
        h.state().settings_ui().search_focused,
        h.state().settings_ui().search.text
    );
}

#[test]
fn workspace_return_bridge_labels_back_button_and_clears_on_section_change() {
    use aiden_feature_settings::workspace_settings::{WorkspaceSettingsReturnContext, WorkspaceSettingsTab};

    let mut host = merged_host(SettingsSection::Skills);
    host.ui.workspace_return = Some(WorkspaceSettingsReturnContext {
        workspace_id: "ws-1".to_owned(),
        workspace_name: "Demo Repo".to_owned(),
        tab: WorkspaceSettingsTab::Skills,
    });
    let mut h = mount_shell(host);
    h.settle();

    let back = h.by_key(BACK_KEY).expect("back button");
    assert_eq!(back.name(), Some("Back to Demo Repo"));

    // Navigating to another Settings page clears the workspace return bridge back to "Back to app".
    assert!(h.click(&nav_key(SettingsPageId::Approvals)));
    h.settle();
    assert!(h.state().settings_ui().workspace_return.is_none());
    assert_eq!(h.by_key(BACK_KEY).expect("back button").name(), Some("Back to app"));
}
