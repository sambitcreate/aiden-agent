//! A sent PDF opened from its card, in the real browser engine (`message-attachments.tsx`,
//! `previewDocumentSource`).

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_testkit::pdf::{PdfWriter, pdf};
use serde_json::json;

use super::*;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

fn install_engine(app: &mut AppHarness) {
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(binary.is_file(), "the browser engine is missing at {}", binary.display());
    let engine: Arc<dyn BrowserEngine> = Arc::new(SidecarBrowserEngine::with_binary(binary).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
}

/// The engine's tab for the PDF on screen.
fn pdf_tab(app: &AppHarness) -> Option<String> {
    let state = app.state();
    let id = &state.transcript_ui.expanded_image.as_ref()?.attachment_id;
    state.html_guests.tab_id(&format!("pdf-preview:{id}")).map(str::to_owned)
}

/// The address of the tab's page, once it has painted dark text.
fn painted(app: &AppHarness) -> Option<String> {
    let engine = app.state().services.browser.engine();
    let tab = pdf_tab(app)?;
    let frame = engine.latest_frame(&tab)?;
    let page = frame.bgra.as_chunks::<4>().0.iter().filter(|p| p[..3].iter().all(|part| *part > 250)).count();
    let frames = engine.interact(&tab, "frames", json!({})).ok()?;
    let address = frames["frames"][0]["url"].as_str()?.to_owned();
    (page * 4 > frame.bgra.len() / 4).then_some(address)
}

/// Light and dark pictures when `AIDEN_SNAP_DIR` is set.
fn picture(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    std::fs::create_dir_all(&dir).expect("snap dir");
    for (mode, suffix) in [(aiden_theme::AppearanceMode::Dark, "dark"), (aiden_theme::AppearanceMode::Light, "light")] {
        app.h.update(move |s, _| {
            let mut appearance = s.appearance.clone();
            appearance.mode = mode;
            drop(aiden_feature_settings::SettingsHost::save_appearance(s, &appearance));
        });
        app.advance_clock(600);
        app.pump();
        drop(app.h.snap_to(Path::new(&dir).join(format!("{name}-{suffix}.png"))));
    }
}

/// The PDF is read from its file beside the chat after a restart; the dialog goes on to the image
/// and back with buttons and arrow keys, and each page closes when it leaves the screen.
#[test]
fn a_sent_pdf_opens_from_its_card_and_the_dialog_walks_to_the_image_and_back() {
    let mut app = launch();
    let report = write(&app, "report.pdf", pdf(&["The plan for the spring", "What it costs"]));
    let chart = write(&app, "chart.png", base64::engine::general_purpose::STANDARD.decode(PNG).expect("a picture"));
    drop_on_composer(&mut app, vec![report, chart]);
    app.wait_until("both files", |a| attached(a).len() == 2);
    app.send("Read these");
    app.wait_until("the reply", |a| saved(a, "Read these").is_some() && a.button("Stop generating").is_none());
    let chat = app.state().open_chat_id().expect("the chat").to_owned();
    let mut app = app.relaunch();
    install_engine(&mut app);
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: chat }));

    app.wait_until("the card", |a| a.button("Open report.pdf preview").is_some());
    assert!(app.has_text_containing(" · PDF"));
    picture(&mut app, "card");
    app.click_button("Open report.pdf preview");
    app.wait_until("the PDF is drawn", |a| painted(a).is_some());
    assert_eq!(painted(&app).as_deref(), Some("https://pdf.aiden.invalid/1/report.pdf"));
    assert!(app.role("dialog", "report.pdf").is_some() && app.has_text_containing("1 of 2 · "));
    picture(&mut app, "preview");
    let first = pdf_tab(&app).expect("its tab");

    app.click_button("Next file");
    app.wait_until("the image", |a| a.role("dialog", "chart.png").is_some() && a.role("image", "chart.png").is_some());
    app.wait_until("its page is closed", |a| a.state().services.browser.engine().latest_frame(&first).is_none());
    picture(&mut app, "image");
    app.press("Left");
    app.wait_until("the PDF again", |a| a.role("dialog", "report.pdf").is_some() && painted(a).is_some());
    let second = pdf_tab(&app).expect("its tab");

    // The PDF has the keyboard once it is clicked; Escape still closes the dialog.
    let page = app.role("dialog", "report.pdf").expect("the dialog").center();
    app.h.click_at(page.0, page.1);
    app.pump();
    app.press("Escape");
    app.wait_until("the dialog is closed", |a| a.role("dialog", "report.pdf").is_none());
    app.wait_until("the page is closed", |a| a.state().services.browser.engine().latest_frame(&second).is_none());
}

#[test]
fn a_pdf_that_cannot_be_shown_says_why() {
    let mut app = launch();
    let report = write(&app, "report.pdf", pdf(&["The plan"]));
    drop_on_composer(&mut app, vec![report]);
    app.wait_until("the file", |a| attached(a).len() == 1);
    app.send("Read this");
    app.wait_until("the reply", |a| saved(a, "Read this").is_some() && a.button("Stop generating").is_none());

    // The tests' own engine is one that isn't installed.
    app.click_button("Open report.pdf preview");
    app.wait_until("the reason", |a| a.has_text_containing("Could not show this PDF. "));
    app.press("Escape");
    app.wait_until("closed", |a| a.role("dialog", "report.pdf").is_none());

    // Its file is gone.
    install_engine(&mut app);
    let kept = app.paths().user_data.join("chats").join("images");
    std::fs::remove_dir_all(kept).expect("remove the kept files");
    app.click_button("Open report.pdf preview");
    app.wait_until("the reason", |a| a.has_text("Could not show this PDF. Its file is no longer on this computer."));
}

/// The file leaves the chat again: a new one in Downloads each time, which "Show in Finder" reveals.
#[test]
fn a_pdf_open_in_the_dialog_is_saved_to_downloads() {
    let mut app = launch();
    let bytes = pdf(&["The plan"]);
    let report = write(&app, "report.pdf", bytes.clone());
    drop_on_composer(&mut app, vec![report]);
    app.wait_until("the file", |a| attached(a).len() == 1);
    app.send("Read this");
    app.wait_until("the reply", |a| saved(a, "Read this").is_some() && a.button("Stop generating").is_none());

    // Saving needs no engine, and the tests' own is one that isn't installed.
    app.click_button("Open report.pdf preview");
    app.wait_until("the dialog", |a| a.role("dialog", "report.pdf").is_some());
    let downloads = app.paths().home.join("Downloads");
    let says = |app: &AppHarness, words: &str| app.state().live_toasts().iter().any(|toast| toast.contains(words));
    for name in ["report.pdf", "report (1).pdf"] {
        app.click_button("Save to Downloads");
        app.wait_until("the file in Downloads", |a| downloads.join(name).is_file() && says(a, "Saved to Downloads"));
        assert_eq!(std::fs::read(downloads.join(name)).expect("the saved file"), bytes);
    }
    assert!(app.button("Copy").is_none(), "a PDF is no picture");

    // Nothing is left to save once the kept file is gone.
    std::fs::remove_dir_all(app.paths().user_data.join("chats").join("images")).expect("remove the kept files");
    app.click_button("Save to Downloads");
    app.wait_until("the reason", |a| says(a, "Its file is no longer on this computer."));
    assert_eq!(std::fs::read_dir(&downloads).expect("Downloads").count(), 2);
}

/// A PDF of one page that is one link.
fn linking(url: &str) -> Vec<u8> {
    let mut pdf = PdfWriter::default();
    pdf.object("<< /Type /Catalog /Pages 2 0 R >>");
    pdf.object("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    pdf.object("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>");
    pdf.object(format!(
        "<< /Type /Annot /Subtype /Link /Border [0 0 0] /Rect [0 0 612 792] /A << /S /URI /URI ({url}) >> >>"
    ));
    pdf.finish()
}

#[test]
fn a_link_in_a_pdf_shows_its_address_and_opens_in_the_browser_once_the_person_agrees() {
    let mut app = launch();
    install_engine(&mut app);
    let report = write(&app, "report.pdf", linking("https://example.org/terms"));
    drop_on_composer(&mut app, vec![report]);
    app.wait_until("the file", |a| attached(a).len() == 1);
    app.send("Read this");
    app.wait_until("the reply", |a| saved(a, "Read this").is_some() && a.button("Stop generating").is_none());
    app.click_button("Open report.pdf preview");
    app.wait_until("the PDF is drawn", |a| painted(a).is_some());

    let page = app.role("dialog", "report.pdf").expect("the dialog").center();
    app.h.click_at(page.0, page.1);
    app.wait_until("the question", |a| a.role("dialog", "Open this link?").is_some());
    assert!(app.has_text("https://example.org/terms"));
    assert_eq!(app.opener.requests(), Vec::new());
    picture(&mut app, "link");
    app.click_button("Open in system browser");
    app.wait_until("the browser", |a| !a.opener.requests().is_empty());
    assert_eq!(app.opener.requests(), [aiden_core::OpenRequest::Url("https://example.org/terms".to_owned())]);
    assert!(app.role("dialog", "report.pdf").is_some(), "the PDF is still open");
}
