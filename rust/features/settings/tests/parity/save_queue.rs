//! port-of: renderer/lib/use-settings-save.test.tsx
//!
//! The queue of writes that are more than a settings patch, and one banner over two scopes. The
//! single-patch cases are in `features/settings/src/save_banner.rs`.

use std::rc::Rc;

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::save_banner::{SaveOptions, retry_scope, save_banner_over, save_patch, save_task};
use aiden_json::json;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col, el};

use crate::has_text;

const APP: &str = "app";
const DOMAIN: &str = "domain";

/// The banner of both scopes over a page taller than its window.
fn view(host: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
    let look = host.settings_look();
    let retry = |h: &mut FakeSettingsHost, scope| {
        retry_scope(h, scope);
    };
    let banner = save_banner_over(host, "queue", vec![APP, DOMAIN], 28.0, retry, &look);
    col()
        .key("port")
        .w_full()
        .h(300.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(col().w_full().children(banner).child(el().key("tall").w_full().h(2000.0)))
}

fn mount() -> Harness<FakeSettingsHost> {
    Harness::mount(FakeSettingsHost::new(SettingsSection::Hooks), view, (800.0, 300.0), false)
}

/// Saves `value` as the link choice, or fails while the fake says so, and records the order.
fn enqueue(h: &mut Harness<FakeSettingsHost>, key: &'static str, order: &Rc<std::cell::RefCell<Vec<&'static str>>>) {
    let order = order.clone();
    h.update(move |s, _| {
        let failure = if key == "alpha" { "Could not save Alpha." } else { "Could not save Beta." };
        save_task(s, DOMAIN, &[key], failure, move |host| {
            order.borrow_mut().push(key);
            if key == "alpha" { host.set_browser_link_opening("ask") } else { Ok(()) }
        });
    });
    h.settle();
}

/// ts: useSettingsSaveQueue serializes writes in FIFO order, rolls back only failed keys, retains unrelated failures, and supports Retry and Dismiss
#[test]
fn the_queue_keeps_a_failure_through_other_saves_pins_its_banner_and_retries_only_what_failed() {
    let order = Rc::default();
    let mut h = mount();
    h.update(|s, _| s.fail_link_save = Some("read-only store".to_owned()));
    enqueue(&mut h, "alpha", &order);
    enqueue(&mut h, "beta", &order);
    assert_eq!(*order.borrow(), ["alpha", "beta"]);
    assert_eq!(h.state().browser_link_opening, None);
    let said = "Could not save Alpha. read-only store";
    assert!(has_text(&h, said), "Beta's save does not hide Alpha's failure");

    // The page scrolls under the banner, which stays at the top of it.
    let top = |h: &Harness<FakeSettingsHost>, key: &str| h.by_key(key).expect("shown").info.rect[1];
    let tall = top(&h, "tall");
    assert!(h.wheel("port", -900.0));
    h.settle();
    let at = |k: &str| h.by_key(k).map(|n| n.info.rect);
    assert!(top(&h, "tall") < tall - 200.0, "the page scrolled: {:?} {:?}", at("port"), at("tall"));
    assert!((0.0..=1.0).contains(&top(&h, "settings-save-banner-queue-pin")));

    h.update(|s, _| s.fail_link_save = None);
    assert!(h.click("settings-save-banner-queue-retry"));
    h.settle();
    assert_eq!(*order.borrow(), ["alpha", "beta", "alpha"]);
    assert_eq!(h.state().browser_link_opening, Some("ask"));
    assert!(!has_text(&h, said));
}

/// ts: combineSettingsSaveControllers merges useSettingsSave and useSettingsSaveQueue errors, Retry, and Dismiss
#[test]
fn one_banner_over_settings_patches_and_other_writes_retries_and_dismisses_both() {
    let order = Rc::default();
    let mut h = mount();
    let fail = |h: &mut Harness<FakeSettingsHost>, on: bool| {
        h.update(move |s, _| {
            s.fail_settings_save = on;
            s.fail_link_save = on.then(|| "links offline".to_owned());
        });
    };
    let save_app = |h: &mut Harness<FakeSettingsHost>| {
        h.update(|s, _| {
            let patch = json!({ "cacheWarmingEnabled": true });
            save_patch(s, APP, patch, "Could not save cache.", SaveOptions::default());
        });
    };
    fail(&mut h, true);
    save_app(&mut h);
    enqueue(&mut h, "alpha", &order);
    assert!(has_text(&h, "Could not save cache."));
    assert!(has_text(&h, "Could not save Alpha. links offline"));

    fail(&mut h, false);
    assert!(h.click("settings-save-banner-queue-retry"));
    h.settle();
    assert!(h.by_key("settings-save-banner-queue").is_none());
    assert_eq!(h.state().settings_save_attempts.len(), 2);
    assert_eq!(h.state().browser_link_opening, Some("ask"));

    fail(&mut h, true);
    save_app(&mut h);
    enqueue(&mut h, "alpha", &order);
    assert!(h.click("settings-save-banner-queue-dismiss"));
    h.settle();
    assert!(h.by_key("settings-save-banner-queue").is_none());
}
