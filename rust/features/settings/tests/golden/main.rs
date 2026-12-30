//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Every story renders its host light and dark at the manifest viewport under the golden render
//! contract (2x, reduced motion, contract base) and compares the accessibility tree, the rects
//! and the pixels with the React reference captured by `rust/tools/reference-shots`
//! (`.orch/GOLDENS.md`). `AIDEN_SNAP_DIR` writes each render there as
//! `w2-settings-<story>-<variant>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::host::{AppInfo, AppInfoState, DiagnosticsStatusView, UsageDataStatus};
use aiden_feature_settings::shell::SEARCH_KEY;
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story};
use aiden_settings_core::{SectionSet, SettingsCapabilities, SettingsSection};
use aiden_theme::{AppearanceConfig, AppearanceMode};
use rune::{Cx, El};

const SHARD: &str = "settings";

/// Writes the render beside the references when `AIDEN_SNAP_DIR` is set (copy the pattern from
/// `.orch/GOLDENS.md`).
fn snap(h: &mut Harness<FakeSettingsHost>, story: &str, variant: &str) {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    if let Some(out) = env.get("AIDEN_SNAP_DIR") {
        let dir = std::path::Path::new(out);
        std::fs::create_dir_all(dir).expect("AIDEN_SNAP_DIR is creatable");
        h.snap_to(dir.join(format!("w2-settings-{story}-{variant}.png")));
    }
}

/// The shell at the manifest's window, light and dark, with the applied appearance the React
/// story was captured with (`appearanceSeed` stores the variant's mode).
fn each(story: &str, section: SettingsSection, prepare: impl Fn(&mut FakeSettingsHost) + Copy) {
    for window in StoryManifest::load(SHARD, story).windows() {
        for dark in [false, true] {
            let mut host = FakeSettingsHost::new(section);
            host.dark = dark;
            host.system_dark = dark;
            host.appearance = Some(AppearanceConfig {
                mode: if dark { AppearanceMode::Dark } else { AppearanceMode::Light },
                ..AppearanceConfig::default()
            });
            reference_app(&mut host);
            prepare(&mut host);
            let mut h = Harness::mount_golden(host, shell, window.viewport, dark);
            if !h.state().ui.search.text.is_empty() {
                // The capture types the query, so the field has the focus.
                h.focus(SEARCH_KEY);
            }
            h.settle();
            snap(&mut h, story, &window.variant(dark));
            assert_story(&mut h, SHARD, story, &window.variant(dark), false);
        }
    }
}

/// `resources/app-icon.png`, which the React stories draw (`<img src={APP_ICON_URL}>`), decoded
/// the way the app hands it to `app_icon()`.
fn app_icon() -> rune::Pixels {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png");
    let image = image::open(&path).expect("resources/app-icon.png").to_rgba8();
    let pixels = rune::Pixels::new();
    pixels.set(image.width(), image.height(), image.into_raw());
    pixels
}

fn shell(s: &FakeSettingsHost, cx: &mut Cx<FakeSettingsHost>) -> El {
    aiden_feature_settings::view(s, cx)
}

/// `app:getInfo` as the reference stub answers it (`ipc-defaults.mjs` `APP_INFO`), plus the
/// sections the desktop ships (`kernel_features` `PORTED_SETTINGS_SECTIONS`; the references are
/// captured with `--milestone v1.0`, whose `V10_SETTINGS_PAGES` mirrors the same list).
fn reference_app(host: &mut FakeSettingsHost) {
    host.capabilities = SettingsCapabilities {
        ported: SectionSet::of(&[
            SettingsSection::Providers,
            SettingsSection::AgentSlider,
            SettingsSection::SubagentModels,
            SettingsSection::Subagents,
            SettingsSection::SubagentWatchdog,
            SettingsSection::Limits,
            SettingsSection::Skills,
            SettingsSection::Mcp,
            SettingsSection::Hooks,
            SettingsSection::Websearch,
            SettingsSection::ImageGeneration,
            SettingsSection::RemoteAccess,
            SettingsSection::PeerHosts,
            SettingsSection::Approvals,
            SettingsSection::AppControls,
            SettingsSection::Bots,
            SettingsSection::BotBubbles,
            SettingsSection::Appearance,
            SettingsSection::Links,
            SettingsSection::Shortcut,
            SettingsSection::Notifications,
            SettingsSection::Experiments,
            SettingsSection::About,
            SettingsSection::Memory,
            SettingsSection::Voice,
            SettingsSection::Tts,
            SettingsSection::GeminiLive,
            SettingsSection::ScheduledTasks,
            SettingsSection::ComputerUse,
            SettingsSection::BotComputers,
            SettingsSection::Simulator,
            SettingsSection::Storage,
            SettingsSection::OtherApps,
        ]),
        // The stub's `capabilities`: hooks and Computer Use on; Aiden's MCP server, devices, Bots,
        // Bot computers and Aiden Live off (`v0_1()` leaves those off).
        hooks: true,
        computer_use: true,
        ..SettingsCapabilities::v0_1()
    };
    // `ipc-defaults.mjs` `browser:link-preference` (the v0.4 Appearance Links row).
    host.browser_link_opening = Some("ask");
    // `ipc-defaults.mjs` `diagnostics:status`: nothing kept yet, crash capture off.
    host.diagnostics = Some(DiagnosticsStatusView {
        retained_bytes: 0,
        file_count: 0,
        oldest_at: None,
        sink_failed: false,
        dropped_writes: 0,
        quarantined_chats: 0,
        crash_capture_active: false,
        crash_dump_count: 0,
    });
    host.app_icon = Some(app_icon());
    host.info = AppInfoState::Ready(AppInfo {
        name: "Aiden Agent".to_owned(),
        version: "0.0.0-reference".to_owned(),
        environment: "reference".to_owned(),
    });
}

/// No connected model: React hides Auto (`approval-mode-settings.tsx`'s `modes`), and the
/// fixtures answer no `providers:list`.
fn no_model(host: &mut FakeSettingsHost) {
    host.usable = Some(false);
}

/// `analytics:status` for the reference stub (`ipc-defaults.mjs`): off, turned off by the
/// environment, so the switch is disabled.
fn usage_env_disabled(host: &mut FakeSettingsHost) {
    host.usage = Some(UsageDataStatus { enabled: false, env_disabled: true, has_key: false, notice_pending: false });
}

#[test]
fn appearance() {
    // The v0.2 reference offers Inbox (Beta), as the desktop does.
    each("appearance", SettingsSection::Appearance, |host| host.sidebar_inbox = true);
}

#[test]
fn appearance_page() {
    fn page(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = aiden_feature_settings::Look::fallback(s.dark);
        // Mirrors `stories/settings/appearance-page.jsx`: `.settings-responsive` (`w: 760,
        // padding: 24px 20px`) wrapping `<SettingsPage>` (`.settings-page { padding-bottom: 28px }`).
        rune::col().w_full().h_full().fill(look.p.window_base).child(
            rune::col()
                .key("case")
                .w(760.0)
                .px(20.0)
                .py(24.0)
                .fill(look.p.background)
                .child(rune::col().pb(28.0).child(aiden_feature_settings::appearance::page(s, &look))),
        )
    }
    for window in StoryManifest::load(SHARD, "appearance-page").windows() {
        for dark in [false, true] {
            let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
            host.sidebar_inbox = true;
            host.browser_link_opening = Some("ask");
            host.dark = dark;
            host.system_dark = dark;
            host.appearance = Some(AppearanceConfig {
                mode: if dark { AppearanceMode::Dark } else { AppearanceMode::Light },
                ..AppearanceConfig::default()
            });
            let mut h = Harness::mount_golden(host, page, window.viewport, dark);
            h.settle();
            snap(&mut h, "appearance-page", &window.variant(dark));
            assert_story(&mut h, SHARD, "appearance-page", &window.variant(dark), false);
        }
    }
}

#[test]
fn approvals() {
    each("approvals", SettingsSection::Approvals, no_model);
}

#[test]
fn approvals_what_changed() {
    each("approvals-what-changed", SettingsSection::Approvals, |host| {
        no_model(host);
        let settings =
            aiden_json::Value::from(serde_json::json!({ "approvalMode": "ask", "approvalModeOrigin": "upgrade" }));
        host.set_stored(settings.as_object().cloned().unwrap_or_default());
    });
}

#[test]
fn shortcuts() {
    each("shortcuts", SettingsSection::Shortcut, |_| {});
}

#[test]
fn notifications() {
    each("notifications", SettingsSection::Notifications, |_| {});
}

#[test]
fn about() {
    each("about", SettingsSection::About, usage_env_disabled);
}

#[test]
fn settings_search_result() {
    each("settings-search-result", SettingsSection::About, |host| {
        usage_env_disabled(host);
        host.ui.search = rune::TextEdit::new("theme");
    });
}

#[test]
fn search_no_match() {
    for window in StoryManifest::load(SHARD, "search-no-match").windows() {
        for dark in [false, true] {
            let mut host = FakeSettingsHost::new(SettingsSection::About);
            host.dark = dark;
            host.system_dark = dark;
            reference_app(&mut host);
            usage_env_disabled(&mut host);
            host.ui.search = rune::TextEdit::new("zzzz");
            let mut h = Harness::mount_golden(host, shell, window.viewport, dark);
            // The capture types the query, so the field has the focus.
            h.focus(SEARCH_KEY);
            h.settle();
            snap(&mut h, "search-no-match", &window.variant(dark));
            assert_story(&mut h, SHARD, "search-no-match", &window.variant(dark), false);
        }
    }
}
