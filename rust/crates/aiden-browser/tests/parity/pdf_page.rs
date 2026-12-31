//! Rust-only: a PDF in the real engine's viewer, which reaches nothing but the bytes it was given.

#![cfg(target_os = "macos")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine, UserAction};
use aiden_browser::guest_page::{PdfPage, clicked_pdf_links};
use aiden_testkit::pdf::{PdfWriter, pdf};
use serde_json::{Value, json};

use crate::generative_ui_containment::{Page, Reply, Site, TAB};

const VIEWER: &str = "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/";
/// The page number in the viewer's toolbar, once the PDF is there.
const PAGE_NUMBER: &str = "(() => {
    const bar = document.querySelector('pdf-viewer').shadowRoot.querySelector('viewer-toolbar');
    if (!bar.docLength) return null;
    return bar.shadowRoot.querySelector('viewer-page-selector').shadowRoot.querySelector('input').value;
})()";

fn open(page: &Page, name: &str, bytes: Vec<u8>) {
    let pdf = PdfPage { tab_id: TAB.to_owned(), name: name.to_owned(), bytes, width: 900.0, height: 600.0, scale: 1.0 };
    page.engine.create_pdf_page(&pdf).expect("open a PDF in the real engine");
}

fn address(page: &Page) -> Value {
    page.frames().first().map_or(Value::Null, |frame| frame["url"].clone())
}

/// `expression` in the viewer, once it is there and gives something.
fn in_viewer(page: &Page, expression: &str) -> Value {
    page.poll(
        "the PDF viewer",
        || {
            let at = page.frames().iter().position(|f| f["url"].as_str().is_some_and(|url| url.starts_with(VIEWER)));
            at.and_then(|at| page.eval_in_frame(at, expression)).unwrap_or(Value::Null)
        },
        |value| !value.is_null(),
    )
}

fn settle() {
    std::thread::park_timeout(Duration::from_millis(700));
}

/// Dark pixels where the first page's text is.
fn ink(page: &Page) -> usize {
    let Some(frame) = page.engine.latest_frame(TAB) else { return 0 };
    let (width, height) = (frame.width as usize, frame.height as usize);
    let scale = width / 900;
    (60 * scale..height)
        .flat_map(|y| (310 * scale..890 * scale).map(move |x| (y * width + x) * 4))
        .filter(|at| frame.bgra.get(*at..at + 3).is_some_and(|pixel| pixel.iter().all(|part| *part < 90)))
        .count()
}

#[test]
fn a_pdf_is_drawn_from_its_bytes_with_its_name_and_without_buttons_that_do_nothing() {
    let page = Page::unopened();
    open(&page, "Plan 1.pdf", pdf(&["Hello page one", "Second page"]));
    assert_eq!(in_viewer(&page, PAGE_NUMBER), "1");
    page.poll("the first page's text", || json!(ink(&page)), |ink| ink.as_u64().is_some_and(|ink| ink > 20));
    assert_eq!(address(&page), "https://pdf.aiden.invalid/1/Plan%201.pdf");
    let toolbar = in_viewer(
        &page,
        "(() => {
            const bar = document.querySelector('pdf-viewer').shadowRoot.querySelector('viewer-toolbar').shadowRoot;
            const shown = (id) => bar.querySelector(id).getClientRects().length > 0;
            if (shown('#print')) return null;
            return [bar.querySelector('#title').textContent, shown('#zoom-controls'), shown('#downloads'), shown('#annotate-controls')];
        })()",
    );
    assert_eq!(toolbar, json!(["Plan 1.pdf", true, false, false]));

    page.engine.close_page(TAB).expect("close the page");
    assert!(page.frames().is_empty(), "the page is gone");
}

/// A PDF of two pages that tries to get out: with an action and a script on opening, a remote
/// image, and links and buttons that lie one below the other on the first page.
fn hostile(site: &str) -> Vec<u8> {
    let mut pdf = PdfWriter::default();
    let script = format!(
        "this.pageNum = 1; app.launchURL('{site}/script', true); this.getURL('{site}/script-get'); \
         this.submitForm('{site}/script-form');"
    );
    pdf.object(format!(
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [8 0 R 12 0 R] >> \
         /OpenAction << /S /URI /URI ({site}/open) /Next << /S /SubmitForm /F ({site}/open-form) >> >> \
         /Names << /EmbeddedFiles << /Names [(notes.txt) 14 0 R] >> /JavaScript << /Names [(go) << /S /JavaScript /JS ({}) >>] >> >> >>",
        script.replace('(', "\\(").replace(')', "\\)")
    ));
    pdf.object("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>");
    pdf.object(format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
         /Resources << /XObject << /Far 6 0 R >> >> /Annots [7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R] \
         /AA << /O << /S /URI /URI ({site}/page-open) >> >> >>"
    ));
    pdf.object("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>");
    pdf.stream("", b"q 200 0 0 60 20 20 cm /Far Do Q");
    pdf.stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 \
             /F << /FS /URL /F ({site}/image) >>"
        ),
        b"",
    );
    let link = |top: u32, action: &str| {
        format!("<< /Type /Annot /Subtype /Link /Border [0 0 0] /Rect [0 {} 612 {top}] /A << {action} >> >>", top - 90)
    };
    pdf.object(link(790, &format!("/S /URI /URI ({site}/link)")));
    pdf.object(format!(
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /F 4 /MK << /BG [0.9 0.9 0.9] >> /Rect [0 600 612 690] \
         /A << /S /SubmitForm /F ({site}/form) >> >>"
    ));
    pdf.object(link(590, "/S /URI /URI (file:///etc/hosts)"));
    pdf.object(link(490, "/S /Launch /F (/etc/hosts)"));
    pdf.object(link(390, "/S /GoToR /F (/etc/hosts) /D [0 /Fit]"));
    pdf.object(
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (turn) /F 4 /Rect [0 200 612 290] /MK << /BG [0.9 0.9 0.9] >> \
         /A << /S /JavaScript /JS (this.pageNum = 1;) >> >>",
    );
    pdf.stream("/Type /EmbeddedFile /Subtype /text#2Fplain /Params << /Size 14 >>", b"embedded words");
    pdf.object("<< /Type /Filespec /F (notes.txt) /UF (notes.txt) /EF << /F 13 0 R /UF 13 0 R >> >>");
    pdf.finish()
}

/// Where the links are in a window of 900 by 600.
const LINKS: [f32; 6] = [103.0, 201.0, 298.0, 394.0, 491.0, 586.0];

#[test]
fn a_pdf_page_shares_no_cookies_or_storage_with_a_tab_or_with_the_next_pdf() {
    const ORIGIN: &str = "https://pdf.aiden.invalid/";
    let page = Page::new();
    let cookie = json!({
        "url": ORIGIN, "domain": "", "path": "/", "name": "tab", "value": "secret",
        "secure": true, "httpOnly": false, "sameSite": "lax",
    });
    assert_eq!(page.engine.import_cookies("default", vec![cookie]).expect("a cookie of the ordinary tab"), 1);
    page.poll(
        "the tab's cookie",
        || page.engine.cookies_list(Some(ORIGIN)).expect("the cookies"),
        |kept| kept.to_string().contains("secret"),
    );
    page.engine.close_page(TAB).expect("close the ordinary tab");

    let stored = "[document.cookie, localStorage.getItem('left')]";
    open(&page, "one.pdf", pdf(&["One"]));
    in_viewer(&page, PAGE_NUMBER);
    assert_eq!(page.eval(stored), json!(["", null]));
    page.eval("(document.cookie = 'left=1; Secure; path=/', localStorage.setItem('left', '1'), 1)");
    assert_eq!(page.eval(stored), json!(["left=1", "1"]), "it can store something for itself");
    page.engine.close_page(TAB).expect("close the first PDF");

    open(&page, "two.pdf", pdf(&["Two"]));
    in_viewer(&page, PAGE_NUMBER);
    assert_eq!(page.eval(stored), json!(["", null]), "the next PDF finds nothing");
}

#[test]
fn a_pdf_that_tries_to_get_out_reaches_nothing_and_stays_where_it_is() {
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let served: Arc<Mutex<Vec<u8>>> = Arc::default();
    let site = Site::listen({
        let (asked, served) = (Arc::clone(&asked), Arc::clone(&served));
        move |path, _| {
            if path.starts_with("/hostile.pdf") {
                return Reply::bytes("application/pdf", served.lock().expect("the PDF").clone());
            }
            asked.lock().expect("the list").push(path.to_owned());
            Reply::html("reached")
        }
    });
    *served.lock().expect("the PDF") = hostile(&site.origin);
    let asked = || asked.lock().expect("the list").clone();

    let page = Page::with_test_hooks();
    open(&page, "hostile.pdf", hostile(&site.origin));
    assert_eq!(in_viewer(&page, PAGE_NUMBER), "1", "its script did not turn the page");
    let here = address(&page);
    settle();
    for y in LINKS {
        for (button, modifiers) in [("primary", 0), ("primary", 8), ("middle", 0)] {
            for kind in ["move", "down", "up"] {
                page.engine.send_mouse(TAB, kind, 600.0, y, button, modifiers, 1).expect("click");
            }
            settle();
        }
        assert_eq!(address(&page), here, "the link at {y}");
        assert_eq!(in_viewer(&page, PAGE_NUMBER), "1", "the link at {y}");
    }
    // The viewer's own way to save, which has no button here.
    let save = "(() => {
        const bar = document.querySelector('pdf-viewer').shadowRoot.querySelector('viewer-toolbar').shadowRoot;
        bar.querySelector('viewer-download-controls').shadowRoot.querySelector('cr-icon-button').click();
        return 'clicked';
    })()";
    assert_eq!(in_viewer(&page, save), "clicked");
    settle();
    let windows = page.engine.test_hook("test_windows", json!({})).expect("the engine's windows");
    assert_eq!(windows["onScreen"], 0, "no window asks where to save");
    // What a script in the page itself could try.
    for attempt in [
        format!("fetch('{}/fetch').catch(() => 0) && 1", site.origin),
        format!("(new Image().src = '{}/pixel') && 1", site.origin),
        format!("(location.href = '{}/location') && 1", site.origin),
        format!("(window.open('{}/window'), 1)", site.origin),
    ] {
        page.eval(&attempt);
        settle();
    }
    for closed in ["file:///etc/hosts", "https://pdf.aiden.invalid/2/other.pdf"] {
        let read = page.eval(&format!("fetch('{closed}').then(() => 'read', () => 'refused')"));
        assert_eq!(read, "refused", "{closed}");
    }
    assert_eq!(address(&page), here);
    assert_eq!(asked(), Vec::<String>::new(), "nothing asked for anything");
    drop(page);

    // In an ordinary tab the same PDF's script turns the page and its link is followed, so the
    // checks above would have seen both.
    let page = Page::unopened();
    page.engine
        .create_page(UserAction::explicit(), "w", TAB, "default", Some(&format!("{}/hostile.pdf", site.origin)))
        .expect("open an ordinary page");
    page.engine.resize(TAB, 900.0, 600.0, 1.0).expect("size the page");
    in_viewer(&page, PAGE_NUMBER);
    let click = |y: f32| {
        for kind in ["move", "down", "up"] {
            page.engine.send_mouse(TAB, kind, 600.0, y, "primary", 0, 1).expect("click");
        }
        settle();
    };
    settle();
    click(LINKS[5]);
    page.poll("the script", || in_viewer(&page, PAGE_NUMBER), |number| number == "2");
    page.engine.navigate(TAB, &format!("{}/hostile.pdf?again", site.origin)).expect("open it again");
    page.poll("the first page", || in_viewer(&page, PAGE_NUMBER), |number| number == "1");
    settle();
    click(LINKS[0]);
    page.poll("the link", || json!(asked()), |asked| asked.as_array().is_some_and(|all| all.contains(&json!("/link"))));
}

/// The engine still follows no link; it only says which web or mail link was clicked.
#[test]
fn a_clicked_web_link_is_told_and_nothing_else_is() {
    let page = Page::unopened();
    open(&page, "hostile.pdf", hostile("https://example.org"));
    in_viewer(&page, PAGE_NUMBER);
    let here = address(&page);
    let links = || clicked_pdf_links(&page.engine, TAB).expect("ask the viewer");
    settle();
    assert_eq!(links(), Vec::<String>::new(), "what the PDF does by itself is no click");
    for y in LINKS {
        for kind in ["move", "down", "up"] {
            page.engine.send_mouse(TAB, kind, 600.0, y, "primary", 0, 1).expect("click");
        }
        settle();
        let told = links();
        if y == LINKS[0] {
            assert_eq!(told, ["https://example.org/link"]);
        } else {
            assert_eq!(told, Vec::<String>::new(), "the link at {y}");
        }
        assert_eq!(links(), Vec::<String>::new(), "each click is told once");
    }
    assert_eq!(address(&page), here);
}
