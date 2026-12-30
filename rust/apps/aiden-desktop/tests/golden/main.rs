//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Every `--scene` renders full screen (1280x800) in light and dark on the real app, hosted by
//! `aiden-e2e` over a seeded LM Studio profile with the fake provider and a fixed clock.
//! - The accessibility tree is checked against the React `tree.json` under
//!   `rust/parity/reference/desktop/<scene>/<variant>/` when present, falling back to the
//!   Rust-owned `rune-tree.json` (`AIDEN_BLESS_GOLDENS=1` writes a missing fallback).
//! - The scenes whose design changed in v0.75 (`tests/golden/reference/`) are compared with those
//!   newer React captures, and reviewed differences live in `tests/golden/accepted/`.
//! - Pixel parity comes from `reference.png` captured from the React app. All 7 scenes below have
//!   React references (`PIXEL_REFERENCE_PENDING` is empty); `inline-visuals` in `src/scenes.rs`
//!   has no React reference story yet and is not listed here. An unlisted scene without a reference
//!   fails instead of passing silently.
//! - `AIDEN_SNAP_DIR` also writes each render there as `w3-desktop-<scene>-<light|dark>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing goldens")]

use aiden_e2e::{AppHarness, Options};
use aiden_rune_test::golden::{
    assert_scene_pixels, assert_scene_tree, rect_mask, reference_dir, rune_masks, story_reference_dir,
};

const SHARD: &str = "desktop";

/// Scenes whose React `reference.png` is not captured yet, so their pixels are unchecked.
const PIXEL_REFERENCE_PENDING: &[&str] = &[];

/// Fails an unlisted scene with no `reference.png`, and a listed one that has gained it.
#[track_caller]
fn check_reference_status(scene: &str, dir: &std::path::Path) {
    if !aiden_rune_test::pixel_goldens_enabled("pixel") {
        return;
    }
    let captured = dir.join("reference.png").exists();
    let pending = PIXEL_REFERENCE_PENDING.contains(&scene);
    assert!(
        captured || pending,
        "{}/reference.png is missing: capture it from the React app with rust/tools/reference-shots \
         (stories/desktop) or list {scene} in PIXEL_REFERENCE_PENDING",
        dir.display()
    );
    assert!(
        !(captured && pending),
        "{scene} now has a React reference.png: remove it from PIXEL_REFERENCE_PENDING so its pixels are compared"
    );
    if pending {
        println!("aiden-desktop golden: {scene} pixel parity is pending (no React reference.png yet)");
    }
}

/// The scene's readiness predicate: Settings → Appearance has its config (the page is busy,
/// inert and at 0.72 opacity until then), and a chat scene has resolved its selected model (the
/// provider's `/models` fetch is asynchronous; capturing earlier shows "Selected model is
/// unavailable" instead of the model the scene is about).
fn ready(scene: &str, app: &AppHarness) -> bool {
    match scene {
        "settings-appearance" => aiden_feature_settings::host::SettingsHost::appearance_config(app.state()).is_some(),
        "chat-history" => {
            app.starting_with("button", "Selected model:").is_some() && app.button("Set up Aiden Live").is_some()
        }
        "streaming" | "approval-pending" => app.starting_with("button", "Selected model:").is_some(),
        "workspace-picker" => app.role("dialog", "Choose a workspace").is_some(),
        _ => true,
    }
}

/// A clean repository on `main` with one empty commit.
fn init_git_repo(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git").arg("-C").arg(dir).args(args).status().expect("git should run");
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.email=e2e@example.com",
        "-c",
        "user.name=Aiden E2E",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "init",
    ]);
}

fn variant(dark: bool) -> &'static str {
    if dark { "aiden-dark-14-1280x800" } else { "aiden-light-14-1280x800" }
}

fn render(scene: &str) {
    let (_, apply) = aiden_desktop::scenes::SCENES
        .iter()
        .find(|(name, _)| *name == scene)
        .unwrap_or_else(|| panic!("no scene {scene}"));
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_BLESS_GOLDENS", "AIDEN_SNAP_DIR"]);
    for dark in [false, true] {
        // The React stories run with `DESKTOP_APP_INFO` (`platform: "darwin"`, `designMode: false`),
        // so the app renders macOS window chrome on Linux too and keeps Design mode off.
        let mut opts = Options { dark, ..Options::default() }
            .golden()
            .with_platform(aiden_core::Platform::MacOs)
            .with_env("AIDEN_DESIGN_MODE", "0");
        if matches!(scene, "first-launch" | "onboarding") {
            // The React fixtures (`first-launch.json`, `onboarding.json`) have `"providers:list": []`
            // so the Connect AI step shows no seeded LM Studio row.
            opts = opts.empty();
        }
        if matches!(scene, "chat-history" | "streaming" | "approval-pending" | "workspace-picker") {
            opts = opts.with_workspace("Aiden E2E workspace").with_workspace_permission("ask");
        }
        let workspace_scene = matches!(scene, "chat-history" | "streaming" | "approval-pending" | "workspace-picker");
        let mut app = AppHarness::launch(opts);
        if workspace_scene {
            // The React fixture answers `workspaces:gitInfo` with `{ isRepo: true, branch: "main" }`.
            init_git_repo(app.workspace_dir());
        }
        // The fixture's folder is `/Users/me/Aiden`, and the composer shows the folder's name.
        let fixture_folder = app.workspace_dir().join("Aiden");
        app.h.update(|s, _| {
            // Match `appearanceSeed(variant)` in `rust/tools/reference-shots/lib/contract.mjs`,
            // which seeds the variant's explicit Light/Dark mode (not System).
            s.appearance.mode =
                if dark { aiden_theme::AppearanceMode::Dark } else { aiden_theme::AppearanceMode::Light };
            s.apply_appearance();
            apply(s);
            if scene == "chat-history" {
                // `live/chat.rs` requires a stored chat record to mark the chat Live-reachable
                // (`scenes.rs` keeps `--scene` read-only, while this harness runs in a temp dir).
                let workspace_id = s
                    .workspaces
                    .iter()
                    .find(|w| !w.no_workspace)
                    .map(|w| w.id.clone())
                    .unwrap_or_else(|| "default".to_owned());
                s.services
                    .chats
                    .create(aiden_chats::store::NewChat {
                        id: Some(aiden_desktop::scenes::SCENE_CHAT.to_owned()),
                        title: Some("Plan the launch checklist".to_owned()),
                        workspace_id: Some(workspace_id),
                        ..Default::default()
                    })
                    .expect("create the scene chat in the harness temp dir");
            }
            if workspace_scene {
                std::fs::create_dir_all(&fixture_folder).expect("create the workspace folder");
                let workspace = s.workspaces.iter_mut().find(|w| !w.no_workspace).expect("a workspace");
                workspace.folder_path = Some(fixture_folder.to_string_lossy().into_owned());
                s.refresh_workspace_git_probe();
                s.sync();
            }
        });
        for _ in 0..8 {
            app.pump();
        }
        if matches!(scene, "chat-history" | "workspace-picker") {
            // Advance past `LIVE_SWAP_DELAY_MS` (400 ms) so Send swaps to Set up Aiden Live.
            app.advance_clock(500);
        }
        // A scene is captured hydrated, never in its loading state.
        app.wait_until(&format!("{scene} is ready"), |a| ready(scene, a));
        app.h.settle();
        assert!(ready(scene, &app), "{scene} is not ready at capture");

        let dir = story_reference_dir(SHARD, scene, variant(dark));
        let tree = app.h.tree();
        let stored = reference_dir(SHARD, scene, variant(dark)).join("rune-tree.json");
        let expected = match std::fs::read_to_string(&stored).ok().and_then(|s| serde_json::from_str(&s).ok()) {
            Some(v) => v,
            None if env.get("AIDEN_BLESS_GOLDENS").is_some() => {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(&stored, format!("{}\n", serde_json::to_string_pretty(&tree).unwrap())).unwrap();
                tree.clone()
            }
            None => panic!("{} is missing; run with AIDEN_BLESS_GOLDENS=1 to write it", stored.display()),
        };
        assert_scene_tree(tree, scene, &dir, &expected);
        if let Some(snap) = app.h.snap() {
            if let Some(out) = env.get("AIDEN_SNAP_DIR") {
                let theme = if dark { "dark" } else { "light" };
                snap.write_png(&std::path::Path::new(out).join(format!("w3-desktop-{scene}-{theme}.png"))).unwrap();
            }
            // Pixel references are per platform: `linux-<variant>` holds the Linux Chromium capture.
            let platform = aiden_rune_test::golden::platform::platform();
            let pixels = aiden_rune_test::golden::platform::reference_variant(platform, variant(dark));
            check_reference_status(scene, &story_reference_dir(SHARD, scene, &pixels));
            // Apply the same automatic plan §5.6 text and rounded-corner masks that `assert_story`
            // uses across every other golden shard (SSIM still covers every pixel).
            let (vw, vh) = app.h.viewport();
            let masked = rune_masks(&app.h.elements(), [0.0, 0.0, vw, vh]);
            let mask = rect_mask(&masked, snap.width, snap.height, aiden_rune_test::RENDER_SCALE);
            assert_scene_pixels(&snap, SHARD, scene, &pixels, &mask);
        }
    }
}

#[test]
fn first_launch() {
    render("first-launch");
}

#[test]
fn chat_history() {
    render("chat-history");
}

#[test]
fn streaming() {
    render("streaming");
}

#[test]
fn approval_pending() {
    render("approval-pending");
}

#[test]
fn workspace_picker() {
    render("workspace-picker");
}

#[test]
fn settings_appearance() {
    render("settings-appearance");
}

#[test]
fn onboarding() {
    render("onboarding");
}
