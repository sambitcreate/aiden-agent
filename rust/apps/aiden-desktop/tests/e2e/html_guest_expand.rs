//! Rust-only: Expand on a live HTML visual (`HtmlArtifactFrame` in
//! renderer/components/html-artifact-frame.tsx; no TS e2e expands a live guest). React moves the
//! same `<iframe>` into the top-layer dialog, so the guest keeps its document and state; the Rune
//! app re-lays out the same offline engine tab into the dialog and back. Real bundled CEF engine,
//! no network (the guest tab only loads `data:`).

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, json};

const HTML: &str = r#"<div style="padding:12px"><h2 style="margin:0">Weekly total</h2><p>1,460 users</p></div>"#;

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

fn guest_tab(app: &AppHarness, media: &str) -> Option<String> {
    app.h.state().html_guests.tab_id(media).map(str::to_owned)
}

/// The width of the newest frame the guest tab painted, in device pixels.
fn painted_width(app: &AppHarness, tab: &str) -> Option<u32> {
    app.h.state().services.browser.latest_frame(tab).map(|f| f.width)
}

#[cfg(target_os = "macos")]
#[test]
fn expanding_a_live_html_visual_moves_its_guest_into_the_dialog_and_back_without_reloading() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));

    let prompt = "Expand scenario: show my weekly total.";
    let mut html_args = Object::new();
    html_args.insert("title", json!("Weekly total"));
    html_args.insert("html", json!(HTML));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "render_artifact".to_owned(), arguments: html_args }],
            final_text: "Here is your weekly total.".to_owned(),
        })
        .expect("enqueue the visual");
    app.send(prompt);
    app.wait_for_reply("Here is your weekly total.");
    app.wait_until("Stop generating hidden", |a| a.button("Stop generating").is_none());
    app.wait_until("the Weekly total guest page", |a| a.role("document", "Weekly total").is_some());
    let media = {
        let mut found = None;
        app.h.update(|s, _| {
            found = s
                .transcript_ui
                .html_frames
                .frames
                .iter()
                .find(|(_, f)| f.title == "Weekly total")
                .map(|(m, _)| m.clone());
        });
        found.expect("a mounted Weekly total frame")
    };
    app.wait_until("the guest tab paints", |a| {
        guest_tab(a, &media).is_some_and(|tab| painted_width(a, &tab).is_some())
    });
    let tab = guest_tab(&app, &media).expect("the guest tab");
    let inline = app.role("document", "Weekly total").expect("inline guest").info.rect;
    let inline_painted = painted_width(&app, &tab).expect("an inline frame");

    app.click_role("button", "Expand Weekly total");
    app.wait_until("the expanded dialog", |a| a.role("dialog", "Weekly total").is_some());
    assert!(app.role("figure", "Weekly total").is_none(), "the section left the reading flow");
    let dialog = app.role("dialog", "Weekly total").expect("dialog").info.rect;
    app.wait_until("the guest page inside the dialog", |a| {
        a.role("document", "Weekly total").is_some_and(|g| {
            let [x, y, w, h] = g.info.rect;
            x >= dialog[0]
                && y >= dialog[1]
                && x + w <= dialog[0] + dialog[2] + 0.5
                && y + h <= dialog[1] + dialog[3] + 0.5
        })
    });
    let expanded = app.role("document", "Weekly total").expect("expanded guest").info.rect;
    assert!(expanded[2] > inline[2] + 1.0 || expanded[3] > inline[3] + 1.0, "{inline:?} -> {expanded:?}");
    assert_eq!(guest_tab(&app, &media).as_deref(), Some(tab.as_str()), "the same guest tab, not a reload");
    let scale = inline_painted as f32 / inline[2].max(1.0);
    app.wait_until("the guest repaints at the dialog's size", |a| {
        painted_width(a, &tab).is_some_and(|w| (w as f32 - expanded[2] * scale).abs() <= 2.0 * scale)
    });

    app.click_role("button", "Close Weekly total");
    app.wait_until("the visual is back inline", |a| {
        a.role("dialog", "Weekly total").is_none() && a.role("figure", "Weekly total").is_some()
    });
    assert_eq!(guest_tab(&app, &media).as_deref(), Some(tab.as_str()), "still the same guest tab");
    app.wait_until("the guest repaints at its inline size", |a| {
        painted_width(a, &tab).is_some_and(|w| w.abs_diff(inline_painted) <= 2)
    });
}
