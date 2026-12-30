//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each story renders light and dark at 2x through `Harness::mount_golden` and is compared by
//! `assert_story` with the React references captured from the real renderer under
//! `rust/parity/reference/models-ui/<story>/<variant>/` (`tree.json`, `rects.json`,
//! `reference.png`). `AIDEN_SNAP_DIR` writes each render there as
//! `w2-models-ui-<story>-<variant>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_feature_providers::fake::FakeProvidersHost;
use aiden_feature_providers::page::UPDATE_CATALOGS_KEY;
use aiden_feature_providers::{
    CatalogUpdate, ChooserMethod, Look, ProvidersReply, Runtime, dialogs, providers_overlays, providers_page,
};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story, story_fixture, variant_name};
use rune::{Cx, El, TextEdit};

const SHARD: &str = "models-ui";

/// Checks one converted story against its React reference (`tree.json`, `rects.json`,
/// `reference.png`) at 2x contract scale, and writes the PNG to `AIDEN_SNAP_DIR` when set.
fn check_story<S: 'static>(h: &mut Harness<S>, story: &str, dark: bool) {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let variant = variant_name(dark, 14, None);
    if let (Some(out), Some(snap)) = (env.get("AIDEN_SNAP_DIR"), h.snap()) {
        std::fs::create_dir_all(out).unwrap();
        snap.write_png(&std::path::Path::new(out).join(format!("w2-models-ui-{story}-{variant}.png"))).unwrap();
    }
    assert_story(h, SHARD, story, &variant, false);
}

fn host_from_fixture(story: &str) -> FakeProvidersHost {
    let fixture = story_fixture(SHARD, story);
    let channels = fixture.get("channels");
    let providers: Vec<aiden_provider_prefs::types::Provider> = channels
        .and_then(|c| c.get("providers:list"))
        .map(|v| serde_json::from_str(&serde_json::to_string(v).unwrap()).unwrap())
        .unwrap_or_default();
    let mut host = FakeProvidersHost::with_providers(providers);
    // The desktop always answers a title choice; the stub's settings hold none (Automatic), and its
    // `appleFoundationModels` is off.
    host.chat_title_provider_id = Some("automatic".to_owned());
    if let Some(cs) = channels.and_then(|c| c.get("providers:catalogStatus")) {
        if let Some(source) = cs.get("source").and_then(|s| s.as_str()) {
            host.catalog.source = source.to_owned();
        }
        host.catalog.fetched_at = cs.get("fetchedAt").and_then(|f| f.as_str()).map(str::to_owned);
    }
    host
}

fn mount_story(story: &str, mut host: FakeProvidersHost, dark: bool) -> Harness<FakeProvidersHost> {
    let manifest = StoryManifest::load(SHARD, story);
    let viewport = manifest.windows()[0].viewport;
    host.viewport = viewport;
    let mut h = Harness::mount_golden(host, if dark { view::<true> } else { view::<false> }, viewport, dark);
    h.update(|_, _| {});
    h.settle();
    h
}

fn view<const DARK: bool>(s: &FakeProvidersHost, _: &mut Cx<FakeProvidersHost>) -> El {
    let look = Look::fallback(DARK);
    let mut root = rune::el().key("case").w_full().h_full().fill(look.p.window_base).child(
        rune::col().w_full().h_full().padding(32.0).scroll(rune::ScrollSpec::default()).child(providers_page(s, &look)),
    );
    for overlay in providers_overlays(s, &look) {
        root = root.child(overlay);
    }
    root
}

fn golden(story: &str, dark: bool, setup: impl Fn(&mut Harness<FakeProvidersHost>)) {
    let mut h = mount_story(story, host_from_fixture(story), dark);
    setup(&mut h);
    check_story(&mut h, story, dark);
}

#[test]
fn page_empty() {
    for dark in [false, true] {
        let mut h = mount_story("providers-empty", host_from_fixture("providers-empty"), dark);
        check_story(&mut h, "providers-empty", dark);
    }
}

#[test]
fn page_with_connections() {
    for dark in [false, true] {
        let mut h = mount_story("providers-connections", host_from_fixture("providers-connections"), dark);
        check_story(&mut h, "providers-connections", dark);
    }
}

#[test]
fn page_advanced_open() {
    for dark in [false, true] {
        golden("providers-advanced", dark, |h| {
            // Open via state (as `custom_endpoint_editor` and `aiden-shell` do) so `ADVANCED_KEY`
            // does not retain a hover fill that React's parked pointer never has.
            h.update(|s, _| s.ui.advanced_open = true);
            h.settle();
        });
    }
}

#[test]
fn advanced_catalogs() {
    for dark in [false, true] {
        golden("providers-advanced-catalogs", dark, |h| {
            h.update(|s, _| s.ui.advanced_open = true);
            h.settle();
            let at = h.by_key(UPDATE_CATALOGS_KEY).map(|n| n.info.rect);
            assert!(h.click(UPDATE_CATALOGS_KEY));
            h.settle();
            assert!(h.state().ui.catalog_pending.is_some(), "the click reached Update model catalogs at {at:?}");
            h.update(|s, tx| {
                s.catalog.source = "device-cache".into();
                s.catalog.fetched_at = Some("1700000000000".into());
                s.respond(ProvidersReply::Catalogs(Ok(CatalogUpdate { inventory_ok: true, models_dev_ok: true })), tx);
            });
            // The capture's pointer rests in the corner (`lib/stories.mjs`).
            let (w, hh) = h.viewport();
            h.hover_at(w - 1.0, hh - 1.0);
            h.advance(300.0);
            h.settle();
        });
    }
}

#[test]
fn connection_chooser() {
    for dark in [false, true] {
        golden("providers-chooser", dark, |h| {
            h.update(|s, _| s.ui.chooser_open = true);
            h.settle();
        });
    }
}

#[test]
fn key_dialog() {
    for dark in [false, true] {
        golden("providers-key-dialog", dark, |h| {
            h.update(|s, tx| {
                s.ui.chooser_open = true;
                s.ui.chooser.method = Some(ChooserMethod::ApiKey);
                let target = s.providers.as_ref().unwrap()[0].clone();
                dialogs::choose_builtin(s, &target, Some("api_key"), tx);
            });
            h.settle();
        });
    }
}

#[test]
fn key_dialog_filled() {
    for dark in [false, true] {
        golden("providers-key-dialog-filled", dark, |h| {
            h.update(|s, tx| {
                s.ui.chooser_open = true;
                s.ui.chooser.method = Some(ChooserMethod::ApiKey);
                let target = s.providers.as_ref().unwrap()[0].clone();
                dialogs::choose_builtin(s, &target, Some("api_key"), tx);
                if let Some(d) = s.ui.key_dialog.as_mut() {
                    d.key = TextEdit::new("sk-ant-test-key-0123456789".to_owned()).secure();
                }
            });
            h.settle();
        });
    }
}

#[test]
fn local_dialog() {
    for dark in [false, true] {
        golden("providers-local-dialog", dark, |h| {
            h.update(|s, tx| {
                s.ui.chooser_open = true;
                s.ui.chooser.method = Some(ChooserMethod::Local);
                dialogs::open_local(s, Runtime::LmStudio, tx);
            });
            h.settle();
        });
    }
}

#[test]
fn builtin_setup_dialog() {
    for dark in [false, true] {
        golden("providers-builtin-dialog", dark, |h| {
            h.update(|s, tx| {
                s.ui.chooser_open = true;
                s.ui.chooser.method = Some(ChooserMethod::ApiKey);
                let target = s.providers.as_ref().unwrap()[0].clone();
                dialogs::open_builtin_setup(s, &target, Some("api_key"), tx);
            });
            h.settle();
        });
    }
}

#[test]
fn custom_endpoint_editor() {
    for dark in [false, true] {
        golden("providers-editor", dark, |h| {
            h.update(|s, tx| {
                s.ui.advanced_open = true;
                dialogs::open_custom_editor(s, None, tx);
            });
            h.settle();
        });
    }
}

#[test]
fn remove_dialog() {
    for dark in [false, true] {
        golden("providers-remove-dialog", dark, |h| {
            h.update(|s, tx| {
                let target = s.providers.as_ref().unwrap()[2].clone();
                dialogs::open_remove(s, target, tx);
            });
            h.settle();
        });
    }
}
