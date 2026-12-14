//! port-of: main/services/browser/core.test.ts

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aiden_browser::core_helpers::{
    BrowserActionQueue, BrowserActionSource, BrowserFillMeasurements, GuestBrand, apply_browser_guest_identity_headers,
    browser_crop_bounds, browser_deadline, browser_display_url, browser_google_sign_in_user_agent,
    browser_guest_brands, browser_guest_user_agent, browser_local_servers, browser_measured_viewport,
    browser_page_capture_bounds, browser_partition, browser_partition_utf16, browser_redact_preview_urls,
    browser_result, browser_url, external_url_value, merge_browser_servers, same_browser_page, saved_link_opening,
};
use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_browser::playwright_source::PLAYWRIGHT_INJECTED_SOURCE;
use aiden_browser::tools::BrowserAbortSignal;
use aiden_browser::types::{BrowserBounds, BrowserServer, BrowserViewport, BrowserViewportMode};
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::oneshot;

/// `Date.UTC(year, monthIndex, day)`.
fn date_utc(year: i32, month_index: u8, day: u8) -> i64 {
    let date = time::Date::from_calendar_date(year, time::Month::try_from(month_index + 1).unwrap(), day).unwrap();
    date.midnight().assume_utc().unix_timestamp() * 1000
}

fn viewport(mode: BrowserViewportMode, width: u32, height: u32) -> BrowserViewport {
    BrowserViewport { mode, width, height, device_name: None, ratio_locked: None }
}

fn bounds(x: f64, y: f64, width: f64, height: f64) -> BrowserBounds {
    BrowserBounds { x, y, width, height }
}

fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn server(url: &str, label: &str) -> BrowserServer {
    BrowserServer { url: url.to_owned(), label: label.to_owned() }
}

fn obj(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// ts: navigation normalizes public and loopback hosts but refuses privileged schemes and credentials
#[test]
fn navigation_normalizes_public_and_loopback_hosts_but_refuses_privileged_schemes_and_credentials() {
    assert_eq!(browser_url("example.com/path").unwrap(), "https://example.com/path");
    assert_eq!(browser_url("localhost:5173").unwrap(), "http://localhost:5173/");
    assert_eq!(browser_url("[::1]:4000/path").unwrap(), "http://[::1]:4000/path");
    assert_eq!(browser_url("localhost:3000?tab=1").unwrap(), "http://localhost:3000/?tab=1");
    assert_eq!(browser_url("localhost:5173#section").unwrap(), "http://localhost:5173/#section");
    assert_eq!(browser_url("127.0.0.1:8080?x=1").unwrap(), "http://127.0.0.1:8080/?x=1");
    assert_eq!(browser_url("example.com:8443?q=1").unwrap(), "https://example.com:8443/?q=1");
    assert_eq!(browser_url("about:blank").unwrap(), "about:blank");
    for url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,test",
        "http://user:pass@example.com",
        "chrome://settings",
        "https://",
    ] {
        assert!(browser_url(url).is_err(), "{url}");
    }
}

/// ts: guest user-agent drops Electron and Aiden product tokens and reduces Chrome to its major
#[test]
fn guest_user_agent_drops_electron_and_aiden_product_tokens_and_reduces_chrome_to_its_major() {
    let electron = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Aiden Agent/0.43.0 Chrome/142.0.7444.175 Electron/43.1.1 Safari/537.36";
    let guest = browser_guest_user_agent(electron);
    assert_eq!(
        guest,
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36"
    );
    assert!(!Regex::new("Electron|Aiden").unwrap().is_match(&guest));
    let linux = browser_guest_user_agent(
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) aiden-agent/0.43.0 Chrome/142.0.0.0 Electron/43.1.1 Safari/537.36",
    );
    assert!(linux.contains("Linux x86_64"));
    assert!(!Regex::new("(?i)Electron|aiden").unwrap().is_match(&linux));
}

/// ts: guest identity headers rewrite Client Hints without dropping preview grants
#[test]
fn guest_identity_headers_rewrite_client_hints_without_dropping_preview_grants() {
    let ua = browser_guest_user_agent(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Aiden Agent/0.43.0 Chrome/142.0.7444.175 Electron/43.1.1 Safari/537.36",
    );
    let now = date_utc(2026, 9, 20);
    let out = apply_browser_guest_identity_headers(
        &headers(&[
            ("User-Agent", "Electron"),
            ("Cookie", "session=1"),
            ("X-Aiden-Preview-Authorization", "grant"),
            ("Sec-CH-UA", "\"Electron\";v=\"43\""),
            ("Sec-CH-UA-Full-Version-List", "\"Electron\";v=\"43.1.1\""),
        ]),
        &ua,
        "https://mail.google.com/",
        "darwin",
        now,
    );
    assert_eq!(out["User-Agent"], ua);
    assert_eq!(out["X-Aiden-Preview-Authorization"], "grant");
    assert_eq!(out["Cookie"], "session=1");
    assert_eq!(out["sec-ch-ua"], "\"Not_A Brand\";v=\"99\", \"Chromium\";v=\"142\"");
    assert_eq!(out["sec-ch-ua-platform"], "\"macOS\"");
    assert_eq!(out["sec-ch-ua-mobile"], "?0");
    let mut hints: Vec<&str> =
        out.keys().map(String::as_str).filter(|name| name.to_ascii_lowercase().starts_with("sec-ch-ua")).collect();
    hints.sort_unstable();
    assert_eq!(hints, ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"]);
    let linux = apply_browser_guest_identity_headers(&BTreeMap::new(), &ua, "http://localhost:3000/", "linux", now);
    assert_eq!(linux["sec-ch-ua-platform"], "\"Linux\"");
    let insecure = apply_browser_guest_identity_headers(
        &headers(&[("sec-ch-ua", "x")]),
        &ua,
        "http://example.com/",
        "darwin",
        now,
    );
    assert_eq!(insecure, headers(&[("User-Agent", ua.as_str())]));
}

/// ts: Google's sign-in host alone gets a current Firefox identity with no Client Hints
#[test]
fn google_s_sign_in_host_alone_gets_a_current_firefox_identity_with_no_client_hints() {
    let ua = browser_guest_user_agent(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.7871.114 Electron/43.1.1 Safari/537.36",
    );
    let now = date_utc(2026, 9, 20);
    let sign_in = apply_browser_guest_identity_headers(
        &headers(&[("Cookie", "SID=1"), ("sec-ch-ua", "\"Chromium\";v=\"150\""), ("User-Agent", ua.as_str())]),
        &ua,
        "https://accounts.google.com/v3/signin/identifier?flowName=GlifWebSignIn",
        "darwin",
        now,
    );
    assert_eq!(
        sign_in,
        headers(&[
            ("Cookie", "SID=1"),
            ("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:157.0) Gecko/20100101 Firefox/157.0"),
        ])
    );
    for url in ["https://www.google.com/", "https://accounts.google.com.example.com/", "http://accounts.google.com/"] {
        assert_eq!(apply_browser_guest_identity_headers(&BTreeMap::new(), &ua, url, "darwin", now)["User-Agent"], ua);
    }
}

/// ts: Google sign-in Firefox version follows the four-week release train without running ahead
#[test]
fn google_sign_in_firefox_version_follows_the_four_week_release_train_without_running_ahead() {
    assert!(
        Regex::new(r"^Mozilla/5\.0 \(X11; Linux x86_64; rv:(\d+)\.0\) Gecko/20100101 Firefox/\d+\.0$")
            .unwrap()
            .captures(&browser_google_sign_in_user_agent("linux", date_utc(2025, 9, 20)))
            .is_some_and(|c| {
                let text = c.get(0).unwrap().as_str();
                text.ends_with(&format!("Firefox/{}.0", &c[1]))
            })
    );
    let version = |when: i64| -> u32 {
        let ua = browser_google_sign_in_user_agent("win32", when);
        Regex::new(r"Firefox/(\d+)").unwrap().captures(&ua).unwrap()[1].parse().unwrap()
    };
    assert!(version(date_utc(2025, 9, 20)) <= 144);
    assert!(version(date_utc(2025, 9, 20)) >= 142);
    assert!(version(date_utc(2026, 9, 20)) > version(date_utc(2025, 9, 20)));
    assert!(browser_google_sign_in_user_agent("win32", date_utc(2026, 9, 20)).contains("Windows NT 10.0; Win64; x64"));
}

/// ts: guest brands follow Chromium's GREASE spelling and order for each major
#[test]
fn guest_brands_follow_chromium_s_grease_spelling_and_order_for_each_major() {
    let brands = |major: u32| browser_guest_brands(&format!("Mozilla/5.0 (X11) Chrome/{major}.0.0.0 Safari/537.36"));
    let brand = |brand: &str, version: &str| GuestBrand { brand: brand.to_owned(), version: version.to_owned() };
    assert_eq!(brands(150), vec![brand("Not;A=Brand", "8"), brand("Chromium", "150")]);
    assert_eq!(brands(120)[0].brand, "Not_A Brand");
    assert_eq!(brands(124)[0], brand("Not-A.Brand", "99"));
    assert_eq!(brands(151).into_iter().map(|b| b.brand).collect::<Vec<_>>(), ["Chromium", "Not=A?Brand"]);
}

/// ts: profile partitions isolate persistent, ephemeral, and unusual identity bytes
#[test]
fn profile_partitions_isolate_persistent_ephemeral_and_unusual_identity_bytes() {
    assert!(browser_partition("one", false).starts_with("persist:aiden-browser-profile-"));
    assert!(!browser_partition("one", true).starts_with("persist:"));
    assert_ne!(browser_partition("one", false), browser_partition("two", false));
    // "p\ud800" (a lone surrogate) vs "p�".
    let lone = [u16::from(b'p'), 0xd800];
    assert_ne!(browser_partition_utf16(&lone, false), browser_partition_utf16(&utf16("p\u{fffd}"), false));
    // "p\\ud800" (a backslash and text) vs the lone surrogate.
    assert_ne!(browser_partition_utf16(&utf16("p\\ud800"), false), browser_partition_utf16(&lone, false));
}

/// ts: local preview capabilities are omitted from exported URLs without changing ordinary queries
#[test]
fn local_preview_capabilities_are_omitted_from_exported_urls_without_changing_ordinary_queries() {
    assert_eq!(
        browser_display_url("http://127.0.0.1:3000/report.html?__aiden_preview=secret&tab=one"),
        "http://127.0.0.1:3000/report.html?tab=one"
    );
    assert_eq!(
        browser_display_url("https://example.com/?__aiden_preview=site-value"),
        "https://example.com/?__aiden_preview=site-value"
    );
}

/// ts: viewport measurements reject unsafe dimensions and retain small fill slots
#[test]
fn viewport_measurements_reject_unsafe_dimensions_and_retain_small_fill_slots() {
    let measured = |value: Value| browser_measured_viewport(&value).map(|v| (v.width, v.height));
    assert_eq!(measured(json!({ "width": 120, "height": 90 })), Some((120, 90)));
    assert_eq!(measured(json!({ "width": 3840, "height": 2160 })), Some((3840, 2160)));
    assert_eq!(measured(json!({ "width": 7680, "height": 4320 })), Some((7680, 4320)));
    // JSON carries NaN and ±Infinity as null, and `undefined` as a missing key.
    let dimensions = [
        Some(json!(0)),
        Some(json!(-1)),
        Some(Value::Null), // NaN
        Some(Value::Null), // Infinity
        Some(Value::Null), // -Infinity
        Some(json!(9_007_199_254_740_992_u64)),
        Some(json!(1e100)),
        Some(json!(1.5)),
        Some(json!("640")),
        Some(Value::Null),
        None,
    ];
    for dimension in dimensions {
        let mut wide = serde_json::Map::new();
        let mut tall = serde_json::Map::new();
        if let Some(value) = dimension {
            wide.insert("width".to_owned(), value.clone());
            tall.insert("height".to_owned(), value);
        }
        wide.insert("height".to_owned(), json!(480));
        tall.insert("width".to_owned(), json!(640));
        assert_eq!(measured(Value::Object(wide)), None);
        assert_eq!(measured(Value::Object(tall)), None);
    }
    assert_eq!(measured(Value::Null), None);
}

/// ts: responsive captures exclude mismatched-aspect native slot letterboxing
#[test]
fn responsive_captures_exclude_mismatched_aspect_native_slot_letterboxing() {
    assert_eq!(
        browser_page_capture_bounds(400.0, 500.0, &viewport(BrowserViewportMode::Responsive, 1280, 720)),
        bounds(0.0, 0.0, 400.0, 225.0)
    );
    assert_eq!(
        browser_page_capture_bounds(900.0, 400.0, &viewport(BrowserViewportMode::Responsive, 390, 844)),
        bounds(0.0, 0.0, 185.0, 400.0)
    );
    assert_eq!(
        browser_page_capture_bounds(400.0, 500.0, &viewport(BrowserViewportMode::Fill, 1280, 720)),
        bounds(0.0, 0.0, 400.0, 500.0)
    );
}

/// ts: fill crops keep their requested size when the page has not laid out a native resize yet
#[test]
fn fill_crops_keep_their_requested_size_when_the_page_has_not_laid_out_a_native_resize_yet() {
    let region = bounds(20.0, 20.0, 60.0, 40.0);
    let page = browser_page_capture_bounds(912.0, 520.0, &viewport(BrowserViewportMode::Fill, 400, 400));
    let stale = json!({ "width": 400, "height": 400 });
    assert_eq!(
        browser_crop_bounds(region, page.width, page.height, BrowserViewportMode::Fill, 1.0, &stale).unwrap(),
        region
    );
    assert_eq!(
        browser_crop_bounds(
            region,
            page.width,
            page.height,
            BrowserViewportMode::Fill,
            1.0,
            &json!({ "width": 912, "height": 520 })
        )
        .unwrap(),
        region
    );
}

/// ts: zoomed fill crops scale by guest zoom and stay inside the native page
#[test]
fn zoomed_fill_crops_scale_by_guest_zoom_and_stay_inside_the_native_page() {
    let measured = json!({ "width": 4000, "height": 2800 });
    let crop = |region| browser_crop_bounds(region, 1000.0, 700.0, BrowserViewportMode::Fill, 0.25, &measured);
    assert_eq!(crop(bounds(20.0, 20.0, 60.0, 40.0)).unwrap(), bounds(5.0, 5.0, 15.0, 10.0));
    assert_eq!(crop(bounds(3980.0, 2780.0, 40.0, 40.0)).unwrap(), bounds(995.0, 695.0, 5.0, 5.0));
    let error = crop(bounds(4020.0, 20.0, 40.0, 40.0)).unwrap_err();
    assert!(error.contains("outside the browser viewport"), "{error}");
}

/// ts: responsive crops map the emulated layout onto its scaled native page
#[test]
fn responsive_crops_map_the_emulated_layout_onto_its_scaled_native_page() {
    let page = browser_page_capture_bounds(400.0, 500.0, &viewport(BrowserViewportMode::Responsive, 1280, 720));
    assert_eq!(
        browser_crop_bounds(
            bounds(640.0, 360.0, 320.0, 160.0),
            page.width,
            page.height,
            BrowserViewportMode::Responsive,
            1.0,
            &json!({ "width": 1280, "height": 720 })
        )
        .unwrap(),
        bounds(200.0, 113.0, 100.0, 50.0)
    );
}

/// ts: crops fail closed when the page size or guest zoom cannot be trusted
#[test]
fn crops_fail_closed_when_the_page_size_or_guest_zoom_cannot_be_trusted() {
    let region = bounds(20.0, 20.0, 60.0, 40.0);
    for measured in [
        Value::Null,
        json!({ "width": 0, "height": 480 }),
        json!({ "width": 640, "height": null }), // NaN
        json!({ "width": "640", "height": 480 }),
        json!({ "width": 1.5, "height": 480 }),
    ] {
        let error = browser_crop_bounds(region, 640.0, 480.0, BrowserViewportMode::Fill, 1.0, &measured).unwrap_err();
        assert!(error.contains("cannot be measured safely"), "{error}");
    }
    for zoom in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let error = browser_crop_bounds(
            region,
            640.0,
            480.0,
            BrowserViewportMode::Fill,
            zoom,
            &json!({ "width": 640, "height": 480 }),
        )
        .unwrap_err();
        assert!(error.contains("cannot be measured safely"), "{error}");
    }
}

/// ts: only the latest fill presentation's measurement is stored, even on the same saved viewport
#[test]
fn only_the_latest_fill_presentation_s_measurement_is_stored_even_on_the_same_saved_viewport() {
    let mut measurements = BrowserFillMeasurements::default();
    let mut saved = viewport(BrowserViewportMode::Fill, 640, 480);
    let first = measurements.begin();
    let second = measurements.begin();
    assert!(measurements.store(second, &mut saved, &json!({ "width": 912, "height": 520 })));
    assert!(!measurements.store(first, &mut saved, &json!({ "width": 400, "height": 400 })));
    assert_eq!(saved, viewport(BrowserViewportMode::Fill, 912, 520));
}

/// ts: a float transition or a switch to a responsive preset drops a fill measurement in flight
#[test]
fn a_float_transition_or_a_switch_to_a_responsive_preset_drops_a_fill_measurement_in_flight() {
    let mut measurements = BrowserFillMeasurements::default();
    let mut saved = viewport(BrowserViewportMode::Fill, 640, 480);
    let docked = measurements.begin();
    measurements.invalidate();
    assert!(!measurements.store(docked, &mut saved, &json!({ "width": 560, "height": 550 })));
    assert_eq!(saved, viewport(BrowserViewportMode::Fill, 640, 480));
    let fill = measurements.begin();
    let mut preset = viewport(BrowserViewportMode::Responsive, 390, 844);
    measurements.begin();
    assert!(!measurements.store(fill, &mut preset, &json!({ "width": 560, "height": 550 })));
    assert_eq!(preset, viewport(BrowserViewportMode::Responsive, 390, 844));
}

/// ts: a fill measurement is stored only when it is a safe reading
#[test]
fn a_fill_measurement_is_stored_only_when_it_is_a_safe_reading() {
    let mut measurements = BrowserFillMeasurements::default();
    let mut saved = viewport(BrowserViewportMode::Fill, 640, 480);
    for measured in [
        json!({ "width": 0, "height": 550 }),
        json!({ "width": 560, "height": null }), // NaN
        json!({ "width": "560", "height": 550 }),
        Value::Null,
    ] {
        let token = measurements.begin();
        assert!(!measurements.store(token, &mut saved, &measured));
    }
    assert_eq!(saved, viewport(BrowserViewportMode::Fill, 640, 480));
    let token = measurements.begin();
    assert!(measurements.store(token, &mut saved, &json!({ "width": 560, "height": 550 })));
    assert_eq!(saved, viewport(BrowserViewportMode::Fill, 560, 550));
}

/// ts: nested accessibility and diagnostic URL properties do not expose preview capabilities
#[test]
fn nested_accessibility_and_diagnostic_url_properties_do_not_expose_preview_capabilities() {
    let source = json!({
        "nodes": [{ "properties": [{ "name": "url", "value": { "value": "http://127.0.0.1:3000/doc.html?__aiden_preview=secret" } }] }],
        "title": "Preview",
    });
    let redacted = browser_redact_preview_urls(&source);
    assert_eq!(redacted["nodes"][0]["properties"][0]["value"]["value"], "http://127.0.0.1:3000/doc.html");
    assert_eq!(redacted["title"], "Preview");
    assert!(source["nodes"][0]["properties"][0]["value"]["value"].as_str().unwrap().contains("secret"));
}

fn interrupted(result: &Result<impl std::fmt::Debug, String>) -> bool {
    result.as_ref().is_err_and(|e| e.contains("interrupted"))
}

fn signal_aborted(queue: &BrowserActionQueue) -> Option<bool> {
    queue.active_signal().map(|token| token.is_cancelled())
}

/// ts: queued actions serialize and human intervention revokes active and already queued work
#[tokio::test]
async fn queued_actions_serialize_and_human_intervention_revokes_active_and_already_queued_work() {
    let queue = Arc::new(BrowserActionQueue::new());
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let first = tokio::spawn({
        let queue = Arc::clone(&queue);
        async move {
            queue
                .run(BrowserActionSource::Agent, None, |check, _| async move {
                    started_tx.send(()).ok();
                    release_rx.await.ok();
                    check()?;
                    Ok(1)
                })
                .await
        }
    });
    started_rx.await.unwrap();
    let second = queue.run(BrowserActionSource::Agent, None, |_, _| async { Ok(2) });
    queue.interrupt();
    assert_eq!(signal_aborted(&queue), Some(true));
    release_tx.send(()).unwrap();
    assert!(interrupted(&first.await.unwrap()));
    assert!(interrupted(&second.await));
    assert_eq!(queue.run(BrowserActionSource::Agent, None, |_, _| async { Ok(3) }).await, Ok(3));
}

/// ts: physical input preserves the person's navigation but cancels agent work
#[tokio::test]
async fn physical_input_preserves_the_person_s_navigation_but_cancels_agent_work() {
    let queue = Arc::new(BrowserActionQueue::new());
    for source in [BrowserActionSource::User, BrowserActionSource::Agent] {
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let (started_tx, started_rx) = oneshot::channel::<()>();
        let pending = tokio::spawn({
            let queue = Arc::clone(&queue);
            async move {
                queue
                    .run(source, None, |check, _| async move {
                        started_tx.send(()).ok();
                        release_rx.await.ok();
                        check()?;
                        Ok("loaded")
                    })
                    .await
            }
        });
        started_rx.await.unwrap();
        queue.interrupt_for_human_input();
        assert_eq!(signal_aborted(&queue), Some(source == BrowserActionSource::Agent));
        release_tx.send(()).unwrap();
        let result = pending.await.unwrap();
        if source == BrowserActionSource::User {
            assert_eq!(result, Ok("loaded"));
        } else {
            assert!(interrupted(&result));
        }
    }
}

/// ts: physical input while a person's command waits behind agent work cancels only agent work
#[tokio::test]
async fn physical_input_while_a_person_s_command_waits_behind_agent_work_cancels_only_agent_work() {
    let queue = Arc::new(BrowserActionQueue::new());
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let agent = tokio::spawn({
        let queue = Arc::clone(&queue);
        async move {
            queue
                .run(BrowserActionSource::Agent, None, |check, _| async move {
                    started_tx.send(()).ok();
                    release_rx.await.ok();
                    check()?;
                    Ok("agent")
                })
                .await
        }
    });
    started_rx.await.unwrap();
    queue.interrupt();
    let person = queue.run(BrowserActionSource::User, None, |check, _| async move {
        check()?;
        Ok("loaded")
    });
    let later_agent = queue.run(BrowserActionSource::Agent, None, |_, _| async { Ok("later agent") });
    queue.interrupt_for_human_input();
    release_tx.send(()).unwrap();
    assert!(interrupted(&agent.await.unwrap()));
    assert_eq!(person.await, Ok("loaded"));
    assert!(interrupted(&later_agent.await));
    assert_eq!(queue.run(BrowserActionSource::Agent, None, |_, _| async { Ok("next") }).await, Ok("next"));
}

/// ts: closing a tab still cancels a user-sourced navigation
#[tokio::test]
async fn closing_a_tab_still_cancels_a_user_sourced_navigation() {
    let queue = Arc::new(BrowserActionQueue::new());
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let pending = tokio::spawn({
        let queue = Arc::clone(&queue);
        async move {
            queue
                .run(BrowserActionSource::User, None, |_, _| async move {
                    started_tx.send(()).ok();
                    release_rx.await.ok();
                    Ok(())
                })
                .await
        }
    });
    started_rx.await.unwrap();
    queue.interrupt();
    release_tx.send(()).unwrap();
    assert!(interrupted(&pending.await.unwrap()));
}

/// ts: action deadlines cancel pending operations and preserve rejection cleanup
#[tokio::test]
async fn action_deadlines_cancel_pending_operations_and_preserve_rejection_cleanup() {
    let controller = BrowserAbortSignal::new();
    let pending = {
        let controller = controller.clone();
        tokio::spawn(async move {
            browser_deadline(std::future::pending::<Result<(), String>>(), 10_000, Some(&controller)).await
        })
    };
    tokio::task::yield_now().await;
    controller.abort("generation stopped");
    let error = pending.await.unwrap().unwrap_err();
    assert!(error.contains("generation stopped"), "{error}");
    let error = browser_deadline(std::future::pending::<Result<(), String>>(), 1, None).await.unwrap_err();
    assert!(error.contains("timed out"), "{error}");
    assert_eq!(browser_deadline(async { Ok(42) }, 10, None).await, Ok(42));
}

/// ts: page evaluations are bounded and Playwright's complete locator runtime ships offline
#[test]
fn page_evaluations_are_bounded_and_playwright_s_complete_locator_runtime_ships_offline() {
    assert_eq!(browser_result(Some(json!({ "ok": true }))).unwrap(), json!({ "ok": true }));
    let error = browser_result(Some(json!({ "text": "x".repeat(300_000) }))).unwrap_err();
    assert!(error.contains("too large"), "{error}");
    assert!(PLAYWRIGHT_INJECTED_SOURCE.encode_utf16().count() > 100_000);
    assert!(PLAYWRIGHT_INJECTED_SOURCE.contains("generateSelectorSimple"));
    assert!(PLAYWRIGHT_INJECTED_SOURCE.contains("querySelector"));
    assert!(PLAYWRIGHT_INJECTED_SOURCE.contains("strictModeViolationError"));
}

/// ts: terminal server discovery recognizes only printed loopback URLs without probing
#[test]
fn terminal_server_discovery_recognizes_only_printed_loopback_urls_without_probing() {
    let servers = browser_local_servers(
        "\u{1b}[32mLocal: http://localhost:5173/\u{1b}[0m\nListening http://0.0.0.0:3000\nRemote: https://example.com:443/\nhttp://[::1]:8080/test",
    );
    assert_eq!(
        servers.iter().map(|s| s.url.as_str()).collect::<Vec<_>>(),
        ["http://localhost:5173/", "http://localhost:3000/", "http://[::1]:8080/test"]
    );
    assert!(browser_local_servers("localhost password=secret 3000").is_empty());
}

/// ts: mergeBrowserServers puts design-mode servers first, then the terminal's
#[test]
fn merge_browser_servers_puts_design_mode_servers_first_then_the_terminal_s() {
    let design = vec![server("http://127.0.0.1:5173/", "Vite · . · design mode")];
    let terminal = vec![server("http://localhost:3000/", "localhost:3000"), server("http://[::1]:8080/", "[::1]:8080")];
    assert_eq!(merge_browser_servers(&design, &terminal), [design.clone(), terminal.clone()].concat());
    assert_eq!(merge_browser_servers(&[], &terminal), terminal);
}

/// ts: mergeBrowserServers keeps one entry per URL, with the design label
#[test]
fn merge_browser_servers_keeps_one_entry_per_url_with_the_design_label() {
    let merged = merge_browser_servers(
        &[server("http://127.0.0.1:5173/", "Vite · apps/web · design mode")],
        &[
            server("http://127.0.0.1:5173/", "127.0.0.1:5173"),
            server("http://localhost:3000/", "localhost:3000"),
            server("http://localhost:3000/", "localhost:3000"),
        ],
    );
    assert_eq!(
        merged.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
        ["Vite · apps/web · design mode", "localhost:3000"]
    );
}

/// ts: mergeBrowserServers caps the list at 12, design servers kept first
#[test]
fn merge_browser_servers_caps_the_list_at_12_design_servers_kept_first() {
    let design: Vec<_> =
        (0..3).map(|i| server(&format!("http://127.0.0.1:{}/", 5_000 + i), &format!("design {i}"))).collect();
    let terminal: Vec<_> =
        (0..20).map(|i| server(&format!("http://localhost:{}/", 6_000 + i), &format!("terminal {i}"))).collect();
    let merged = merge_browser_servers(&design, &terminal);
    assert_eq!(merged.len(), 12);
    assert_eq!(merged[..3], design[..]);
    assert_eq!(merged[11].label, "terminal 8");
}

/// ts: a design server that stopped is gone at the next merge, and the terminal's entries stay
#[test]
fn a_design_server_that_stopped_is_gone_at_the_next_merge_and_the_terminal_s_entries_stay() {
    let terminal =
        vec![server("http://127.0.0.1:5173/", "127.0.0.1:5173"), server("http://localhost:3000/", "localhost:3000")];
    let running = merge_browser_servers(&[server("http://127.0.0.1:4321/", "Astro · docs · design mode")], &terminal);
    assert_eq!(running.len(), 3);
    assert_eq!(merge_browser_servers(&[], &terminal), terminal);
}

/// ts: saved link opening keeps a valid choice and migrates the legacy target
#[test]
fn saved_link_opening_keeps_a_valid_choice_and_migrates_the_legacy_target() {
    assert_eq!(saved_link_opening(&obj(json!({ "linkOpening": "browser" }))), BrowserLinkOpening::Browser);
    assert_eq!(
        saved_link_opening(&obj(json!({ "linkOpening": "external", "linkTarget": "browser" }))),
        BrowserLinkOpening::External
    );
    assert_eq!(saved_link_opening(&obj(json!({ "linkTarget": "external" }))), BrowserLinkOpening::External);
    assert_eq!(saved_link_opening(&obj(json!({ "linkTarget": "browser" }))), BrowserLinkOpening::Ask);
    assert_eq!(saved_link_opening(&obj(json!({}))), BrowserLinkOpening::Ask);
    assert_eq!(saved_link_opening(&obj(json!({ "linkOpening": "sometimes" }))), BrowserLinkOpening::Ask);
}

/// ts: external URLs allow only web pages and mail
#[test]
fn external_urls_allow_only_web_pages_and_mail() {
    assert_eq!(external_url_value(&json!("https://example.com/a?b=1#c")).unwrap(), "https://example.com/a?b=1#c");
    assert_eq!(external_url_value(&json!("http://localhost:5173")).unwrap(), "http://localhost:5173/");
    assert_eq!(external_url_value(&json!("mailto:hi@example.com")).unwrap(), "mailto:hi@example.com");
    for bad in [
        json!("javascript:alert(1)"),
        json!("file:///etc/passwd"),
        json!("https://user:pass@example.com"),
        json!("ftp://example.com"),
        json!("aiden-design://abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstu/design/a.html"),
        json!("not a url"),
        json!(""),
        json!(42),
        Value::Null,
        json!(format!("https://example.com/{}", "a".repeat(9000))),
    ] {
        let error = external_url_value(&bad).unwrap_err();
        assert!(error.contains("can't be opened outside Aiden"), "{bad}: {error}");
    }
}

/// ts: same browser page compares normalized URLs
#[test]
fn same_browser_page_compares_normalized_urls() {
    assert!(same_browser_page("https://Example.com", "https://example.com/"));
    assert!(!same_browser_page("https://example.com/a", "https://example.com/b"));
    assert!(!same_browser_page("https://example.com/#x", "https://example.com/#y"));
    assert!(!same_browser_page("about:blank", "nope"));
}

/// ts: human input while a user action runs keeps epoch stable and cancels only queued agent work
#[tokio::test]
async fn human_input_while_a_user_action_runs_keeps_epoch_stable_and_cancels_only_queued_agent_work() {
    let queue = Arc::new(BrowserActionQueue::new());
    let initial_epoch = queue.epoch();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let user_run = tokio::spawn({
        let queue = Arc::clone(&queue);
        async move {
            queue
                .run(BrowserActionSource::User, None, |check, _| async move {
                    started_tx.send(()).ok();
                    release_rx.await.ok();
                    check()?;
                    Ok("user-ok")
                })
                .await
        }
    });
    let queued_agent_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Joining the queue is synchronous in TS (`run` adds to `pending` before awaiting), so wait
    // until the user action started before queueing the agent's, like the TS microtask order.
    started_rx.await.unwrap();
    let queued_agent = queue.run(BrowserActionSource::Agent, None, {
        let ran = Arc::clone(&queued_agent_ran);
        |_, _| async move {
            ran.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok("agent-ran")
        }
    });

    queue.interrupt_for_human_input();
    assert_eq!(queue.epoch(), initial_epoch);
    assert_eq!(signal_aborted(&queue), Some(false));
    release_tx.send(()).unwrap();

    assert_eq!(user_run.await.unwrap(), Ok("user-ok"));
    assert!(interrupted(&queued_agent.await));
    assert!(!queued_agent_ran.load(std::sync::atomic::Ordering::SeqCst));

    queue.interrupt();
    assert_eq!(queue.epoch(), initial_epoch + 1);
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(5),
            queue.run(BrowserActionSource::Agent, None, |_, _| async { Ok("post-interrupt") })
        )
        .await
        .unwrap(),
        Ok("post-interrupt")
    );
}
