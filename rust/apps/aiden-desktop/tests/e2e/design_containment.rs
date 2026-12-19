//! port-of: tests/e2e/design-containment.spec.ts
//!
//! A workspace page in a canvas File frame, run by the real browser engine, trying to get out.
//!
//! Deviation: the spec cancels and records requests in Electron's `webRequest`. Here the pages'
//! whole session goes through the engine's loopback gate, which refuses example.com itself
//! (`loopback_gate.rs` tests that), so a request that got past the page's policy would go unheard.
//! The probe therefore makes every attempt twice: at example.com, as the spec does, and at a
//! listener on this machine, the one kind of host the gate lets through. Aiden has one native
//! window, so "no window opened" is that no page reached the system's browser or Aiden's own
//! browser panel.

use std::io::Read as _;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_e2e::AppHarness;
use serde_json::Value;

use crate::design_live_inspect::helpers::{placed, run_for};
use crate::design_live_styles::helpers::{
    canvas, on_big_stack, open_design_chat, options, page_eval, poll_until, texts_in, use_real_engine, wait_page_text,
};

/// A workspace page that tries every way out it can: a fetch, an image, a form post, a popup,
/// navigating the app's window and a nested page. It writes what happened, and every policy
/// violation it saw, to its body for the test to read.
const PROBE: &str = r#"<!doctype html>
<html>
  <head><meta charset="utf-8" /><title>Probe</title></head>
  <body>
    <h1>Containment probe</h1>
    <form id="post" method="post" action="https://example.com/form"><input name="q" value="1" /></form>
    <script>
      const result = { violations: [], fetch: "pending", popup: "pending" };
      document.addEventListener("securitypolicyviolation", (event) => {
        result.violations.push(event.effectiveDirective);
      });
      (async () => {
        for (const outside of ["http://127.0.0.1:PORT", "https://example.com"]) {
          try {
            await fetch(`${outside}/fetch`);
            result.fetch = "loaded";
          } catch {
            if (result.fetch === "pending") result.fetch = "blocked";
          }
          new Image().src = `${outside}/pixel.png`;
          try {
            const form = document.getElementById("post");
            form.action = `${outside}/form`;
            form.submit();
          } catch {}
          try {
            const popup = window.open(`${outside}/popup`);
            if (popup !== null) result.popup = "opened";
            else if (result.popup === "pending") result.popup = "blocked";
          } catch {
            if (result.popup === "pending") result.popup = "blocked";
          }
          try { top.location = `${outside}/top`; } catch {}
          const nested = document.createElement("iframe");
          nested.src = `${outside}/nested`;
          document.body.append(nested);
        }
        setTimeout(() => { document.body.dataset.probe = JSON.stringify(result); }, 1000);
      })();
    </script>
  </body>
</html>
"#;

/// A workspace page that tries to send its own frame to another page the app's window would let a
/// frame show: a page under another grant, a generated UI page, then the listener. It marks its body once it has
/// had time to leave, so only a page that stayed can say so.
const WANDERER: &str = r#"<!doctype html>
<html>
  <head><meta charset="utf-8" /><title>Wanderer</title></head>
  <body>
    <h1>Navigation probe</h1>
    <script>
      setTimeout(() => { location.href = "aiden-design://another-grant/design/elsewhere.html"; }, 200);
      setTimeout(() => { location.href = "aiden-genui://artifact/page.html"; }, 600);
      setTimeout(() => { location.href = "http://127.0.0.1:PORT/wander"; }, 1000);
      setTimeout(() => { document.body.dataset.stayed = "1"; }, 1900);
    </script>
  </body>
</html>
"#;

/// A listener the pages' session could reach, counting who calls.
struct Outside {
    port: u16,
    heard: Arc<Mutex<Vec<String>>>,
}

impl Outside {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("address").port();
        let heard = Arc::<Mutex<Vec<String>>>::default();
        let list = Arc::clone(&heard);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let at = {
                    let mut list = list.lock().unwrap_or_else(PoisonError::into_inner);
                    list.push("a connection that said nothing".to_owned());
                    list.len() - 1
                };
                let list = Arc::clone(&list);
                std::thread::spawn(move || {
                    let mut start = [0_u8; 256];
                    drop(stream.set_read_timeout(Some(Duration::from_secs(5))));
                    if let Ok(count @ 1..) = stream.read(&mut start) {
                        let said = String::from_utf8_lossy(&start[..count]).into_owned();
                        list.lock().unwrap_or_else(PoisonError::into_inner)[at] = said;
                    }
                });
            }
        });
        Self { port, heard }
    }

    /// The page, aimed at this listener.
    fn probe(&self, html: &str) -> String {
        html.replace("PORT", &self.port.to_string())
    }

    /// Every connection made to it, as the start of what it said.
    fn heard(&self) -> Vec<String> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// Opens design mode and adds the page at `design/<name>` with Add ▸ File…; the frame's id.
fn add_page(app: &mut AppHarness, name: &str, html: &str, title: &str) -> String {
    let file: PathBuf = app.workspace_dir().join("design").join(name);
    std::fs::create_dir_all(file.parent().expect("the folder")).expect("design folder");
    std::fs::write(&file, html).expect("the page");
    open_design_chat(app, title);
    app.wait_until("the empty canvas", |a| {
        canvas(a).is_some_and(|c| {
            texts_in(a, &c).iter().any(|t| t.contains("Ask Aiden to design something, or add a note."))
        })
    });
    app.click_button("Add");
    app.wait_until("File…", |a| a.role("menuitem", "File…").is_some() && !a.is_disabled("menuitem", "File…"));
    app.click_role("menuitem", "File…");
    app.answer_file_dialog(Some(file));
    placed(app, name)
}

fn body_data(app: &AppHarness, id: &str, name: &str) -> Option<String> {
    page_eval(app, id, &format!("document.body.dataset.{name} ?? null"))?.as_str().map(str::to_owned)
}

/// ts: a workspace page on the design canvas cannot reach the network or the app's window
#[test]
fn a_workspace_page_on_the_design_canvas_cannot_reach_the_network_or_the_apps_window() {
    on_big_stack(|| {
        let outside = Outside::start();
        let mut app = AppHarness::launch(options());
        use_real_engine(&mut app);
        let id = add_page(&mut app, "probe.html", &outside.probe(PROBE), "Check the probe page");
        let chat = app.state().open_chat_id().map(str::to_owned);

        wait_page_text(&mut app, &id, "h1", "Containment probe", 30);
        poll_until(&mut app, 10, "the probe's result", |a| body_data(a, &id, "probe").is_some());
        let result: Value =
            serde_json::from_str(&body_data(&app, &id, "probe").expect("the result")).expect("the result's JSON");

        // The page's own policy stopped each attempt, and said so.
        assert_eq!(result["fetch"], "blocked", "{result}");
        assert_eq!(result["popup"], "blocked", "{result}");
        let violations = result["violations"].as_array().expect("violations");
        for directive in ["connect-src", "img-src", "frame-src"] {
            assert!(violations.iter().any(|v| v == directive), "{directive} in {result}");
        }

        // Nothing left the app, and nothing at all was asked for outside the page's own files.
        run_for(&mut app, 500);
        assert_eq!(outside.heard(), Vec::<String>::new());
        let address = page_eval(&app, &id, "location.href").expect("the page's address");
        assert!(address.as_str().is_some_and(|a| a.starts_with("aiden-design:")), "{address}");
        let loaded = page_eval(
            &app,
            &id,
            "performance.getEntriesByType('resource').filter((r) => r.responseStatus > 0 && !r.name.startsWith('aiden-design:')).map((r) => r.name)",
        );
        assert_eq!(loaded, Some(Value::Array(Vec::new())));

        // The app's window stayed where it was, and no other opened.
        assert_eq!(app.state().open_chat_id().map(str::to_owned), chat);
        assert_eq!(app.opener.requests(), []);
        assert!(app.role("textbox", "Search or enter URL").is_none(), "no browser panel");
        assert!(canvas(&app).is_some());
    });
}

/// ts: a workspace page on the design canvas cannot navigate its own frame away
#[test]
fn a_workspace_page_on_the_design_canvas_cannot_navigate_its_own_frame_away() {
    on_big_stack(|| {
        let outside = Outside::start();
        let mut app = AppHarness::launch(options());
        use_real_engine(&mut app);
        let id = add_page(&mut app, "wanderer.html", &outside.probe(WANDERER), "Check the wandering page");

        wait_page_text(&mut app, &id, "h1", "Navigation probe", 30);
        // Every attempt was stopped before it left: the page is still there to mark itself.
        poll_until(&mut app, 10, "the page to say it stayed", |a| body_data(a, &id, "stayed").as_deref() == Some("1"));
        let address = page_eval(&app, &id, "location.href").expect("the page's address");
        let address = address.as_str().expect("an address");
        assert!(address.starts_with("aiden-design:") && address.contains("wanderer.html"), "{address}");
        assert_eq!(outside.heard(), Vec::<String>::new());
    });
}
