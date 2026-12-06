//! port-of: main/services/mcp-oauth-loopback.test.ts

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use aiden_mcp_oauth::loopback::{
    LoopbackCallback, McpOAuthCallbackPage, aiden_loopback_ports, mcp_oauth_loopback_holder, start_mcp_oauth_loopback,
};
use aiden_mcp_oauth::session::{CallbackResult, McpOAuthAuthorizationFlow, McpOAuthCallbackError};
use aiden_mcp_oauth::signal::{AbortReason, AbortSignal};

use crate::support::sockets_and_spawns as serial;

/// `unusedNonEphemeralPort`: an unbound loopback port below every OS ephemeral range (Linux
/// 32768+, macOS/Windows 49152+). A port taken from `bind(0)` and released can be handed straight
/// to another test's `bind(0)` listener or to a client socket's local end before the test rebinds
/// it, which made these tests fail with "Port … is in use" about one run in four.
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    const MIN: u16 = 18_000;
    const SPAN: u16 = 12_000;
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let seed = (std::process::id() % u32::from(SPAN)) as u16;
    for _ in 0..256 {
        let offset = NEXT.fetch_add(1, Ordering::Relaxed);
        let candidate = MIN + (seed.wrapping_add(offset.wrapping_mul(97)) % SPAN);
        if TcpListener::bind(("127.0.0.1", candidate)).is_ok() {
            return candidate;
        }
    }
    panic!("Could not find an unused non-ephemeral loopback port.");
}

struct TestCallback {
    require_state: String,
}

impl LoopbackCallback for TestCallback {
    fn callback(&self, url: &url::Url) -> Result<CallbackResult, String> {
        let params: std::collections::HashMap<String, String> =
            url.query_pairs().map(|(key, value)| (key.into_owned(), value.into_owned())).collect();
        if params.get("state").map(String::as_str) != Some(self.require_state.as_str()) {
            return Err("bad state".to_owned());
        }
        if let Some(error) = params.get("error") {
            return Ok(CallbackResult::Error(McpOAuthCallbackError::new(
                error,
                params.get("error_description").map(String::as_str),
            )));
        }
        Ok(CallbackResult::Code(params.get("code").cloned().unwrap_or_default()))
    }
}

fn options(port: u16, label: &str) -> aiden_mcp_oauth::loopback::McpOAuthLoopbackOptions {
    aiden_mcp_oauth::loopback::McpOAuthLoopbackOptions {
        port,
        redirect_uri: format!("http://127.0.0.1:{port}/callback"),
        label: label.to_owned(),
        timeout: Duration::from_secs(5),
        authorization: Arc::new(TestCallback { require_state: "expected".to_owned() }),
        signal: None,
        host: "127.0.0.1".to_owned(),
        render_page: None,
    }
}

fn page(port: u16, path: &str) -> Result<(u16, String), std::io::Error> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    let status = status_line.split_whitespace().nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; content_length];
    std::io::Read::read_exact(&mut reader, &mut body)?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// ts: the browser callback delivers the code, waits for the outcome, and closing frees the port
#[test]
fn the_browser_callback_delivers_the_code_waits_for_the_outcome_and_closing_frees_the_port() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    assert_eq!(page(port, "/callback?state=forged&code=x").unwrap().0, 400);
    let browser = std::thread::spawn(move || page(port, "/callback?state=expected&code=abc").unwrap());
    assert_eq!(loopback.wait_for_code().unwrap(), "abc");
    std::thread::park_timeout(Duration::from_millis(20));
    assert_eq!(mcp_oauth_loopback_holder(port), Some("Linear".to_owned()), "the tab is unanswered before the exchange");
    loopback.finish(McpOAuthCallbackPage::Connected);
    let (status, body) = browser.join().unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("Connected"), "{body}");
    loopback.close();
    assert_eq!(mcp_oauth_loopback_holder(port), None);
    let again = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    again.close();
}

/// ts: a second sign-in while one waits names the waiting one instead of a port error
#[test]
fn a_second_sign_in_while_one_waits_names_the_waiting_one_instead_of_a_port_error() {
    let _serial = serial();
    let port = free_port();
    let first = start_mcp_oauth_loopback(options(port, "Notion")).unwrap();
    let error = start_mcp_oauth_loopback(options(port, "Linear")).unwrap_err();
    assert!(error.contains("Another sign-in (“Notion”) is waiting in your browser"), "{error}");
    first.close();
    let second = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    second.close();
}

/// ts: a failed exchange answers the waiting tab with a failure page, escaped
#[test]
fn a_failed_exchange_answers_the_waiting_tab_with_a_failure_page_escaped() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    let browser = std::thread::spawn(move || page(port, "/callback?state=expected&code=abc").unwrap());
    loopback.wait_for_code().unwrap();
    loopback.finish(McpOAuthCallbackPage::Failed("Client <b>secret</b> required.".to_owned()));
    loopback.finish(McpOAuthCallbackPage::Connected);
    let (_, body) = browser.join().unwrap();
    assert!(body.contains("Sign-in failed"), "{body}");
    assert!(!body.contains("Connected"), "{body}");
    assert!(!body.contains("<b>"), "{body}");
    assert!(body.contains("Client &#60;b&#62;secret&#60;/b&#62; required."), "{body}");
    loopback.close();
}

/// ts: a callback carrying an OAuth error is answered with the provider's reason at once
#[test]
fn a_callback_carrying_an_oauth_error_is_answered_with_the_provider_s_reason_at_once() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    let browser = std::thread::spawn(move || {
        page(port, "/callback?state=expected&error=access_denied&error_description=Admin%20approval%20required")
            .unwrap()
    });
    let (_, body) = browser.join().unwrap();
    assert!(body.contains("Sign-in failed"), "{body}");
    assert!(body.contains("denied in the browser: Admin approval required"), "{body}");
    let error = loopback.wait_for_code().unwrap_err();
    assert!(error.contains("Admin approval required"), "{error}");
    loopback.close();
}

/// ts: closing before an outcome answers a waiting tab with a failure page
#[test]
fn closing_before_an_outcome_answers_a_waiting_tab_with_a_failure_page() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    let browser = std::thread::spawn(move || page(port, "/callback?state=expected&code=abc").unwrap());
    loopback.wait_for_code().unwrap();
    loopback.close();
    let (_, body) = browser.join().unwrap();
    assert!(body.contains("Sign-in failed"), "{body}");
    assert_eq!(mcp_oauth_loopback_holder(port), None);
}

/// ts: cancelling rejects the pending code and releases the port immediately
#[test]
fn cancelling_rejects_the_pending_code_and_releases_the_port_immediately() {
    let _serial = serial();
    let port = free_port();
    let signal = AbortSignal::new();
    let mut configured = options(port, "Linear");
    configured.signal = Some(signal.clone());
    let loopback = start_mcp_oauth_loopback(configured).unwrap();
    let code = {
        let loopback = loopback.clone();
        std::thread::spawn(move || loopback.wait_for_code())
    };
    signal.abort(AbortReason::Cancelled);
    let error = code.join().unwrap().unwrap_err();
    assert!(error.to_lowercase().contains("cancelled"), "{error}");
    assert_eq!(mcp_oauth_loopback_holder(port), None);
    let next = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    next.close();
}

/// ts: a port held by another app is reported clearly and leaves no holder behind
#[test]
fn a_port_held_by_another_app_is_reported_clearly_and_leaves_no_holder_behind() {
    let _serial = serial();
    let port = free_port();
    let squatter = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let error = start_mcp_oauth_loopback(options(port, "Linear")).unwrap_err();
    assert!(error.contains(&format!("Port {port} is in use by another app")), "{error}");
    assert_eq!(mcp_oauth_loopback_holder(port), None);
    drop(squatter);
}

/// ts: an already-cancelled sign-in never binds the port
#[test]
fn an_already_cancelled_sign_in_never_binds_the_port() {
    let _serial = serial();
    let port = free_port();
    let signal = AbortSignal::new();
    signal.abort(AbortReason::Cancelled);
    let mut configured = options(port, "Linear");
    configured.signal = Some(signal);
    let error = start_mcp_oauth_loopback(configured).unwrap_err();
    assert!(error.to_lowercase().contains("cancelled"), "{error}");
    assert_eq!(mcp_oauth_loopback_holder(port), None);
    assert_eq!(aiden_loopback_ports().has(port), false);
}

/// ts: the callback port is Aiden's own while the sign-in listens, including a system-chosen one
#[test]
fn the_callback_port_is_aiden_s_own_while_the_sign_in_listens_including_a_system_chosen_one() {
    let _serial = serial();
    let port = free_port();
    let fixed = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    assert_eq!(aiden_loopback_ports().has(port), true);
    fixed.close();
    assert_eq!(aiden_loopback_ports().has(port), false);

    let mut chosen_options = options(0, "Linear");
    chosen_options.redirect_uri = "http://127.0.0.1/callback".to_owned();
    let chosen = start_mcp_oauth_loopback(chosen_options).unwrap();
    let chosen_port = url::Url::parse(chosen.redirect_uri()).unwrap().port().unwrap();
    assert_eq!(aiden_loopback_ports().has(chosen_port), true);
    chosen.close();
    assert_eq!(aiden_loopback_ports().has(chosen_port), false);
    let _ = McpOAuthAuthorizationFlow::with_state(None, "unused");
}
