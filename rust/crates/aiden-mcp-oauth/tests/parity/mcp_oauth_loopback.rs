//! port-of: main/services/mcp-oauth-loopback.test.ts

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use aiden_mcp_oauth::loopback::{
    LoopbackCallback, McpOAuthCallbackPage, McpOAuthLoopbackOptions, aiden_loopback_ports, mcp_oauth_loopback_holder,
    start_mcp_oauth_loopback,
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

fn options(port: u16, label: &str) -> McpOAuthLoopbackOptions {
    options_for(port, label, "expected")
}

fn options_for(port: u16, label: &str, state: &str) -> McpOAuthLoopbackOptions {
    McpOAuthLoopbackOptions {
        port,
        redirect_uri: format!("http://127.0.0.1:{port}/callback"),
        label: label.to_owned(),
        timeout: Duration::from_secs(5),
        state: state.to_owned(),
        authorization: Arc::new(TestCallback { require_state: state.to_owned() }),
        signal: None,
        host: "127.0.0.1".to_owned(),
        render_page: None,
    }
}

fn page(port: u16, path: &str) -> Result<(u16, String), std::io::Error> {
    page_from("127.0.0.1", port, path, &format!("127.0.0.1:{port}"))
}

/// `GET path` over the `address` loopback with this `Host` header.
fn page_from(address: &str, port: u16, path: &str, host: &str) -> Result<(u16, String), std::io::Error> {
    send(address, port, &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"))
}

fn send(address: &str, port: u16, request: &str) -> Result<(u16, String), std::io::Error> {
    let mut stream = TcpStream::connect((address, port))?;
    stream.write_all(request.as_bytes())?;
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

/// ts: concurrent sign-ins share one loopback listener, route by state, and close only after the last attempt finishes
/// Main #1148: concurrent sign-ins share one listener, routed by `state`, until the last one ends.
#[test]
fn concurrent_sign_ins_share_one_listener_and_each_tab_gets_its_own_outcome() {
    let _serial = serial();
    let port = free_port();
    let first = start_mcp_oauth_loopback(options_for(port, "Notion", "state-notion")).unwrap();
    let second = start_mcp_oauth_loopback(options_for(port, "Linear", "state-linear")).unwrap();
    assert_eq!(page(port, "/callback?state=unknown&code=bad").unwrap().0, 400);
    assert_eq!(page(port, "/callback?state=state-linear&state=state-notion&code=bad").unwrap().0, 400);
    assert_eq!(page(port, "/callback?code=bad").unwrap().0, 400);

    let second_tab = std::thread::spawn(move || {
        page_from("127.0.0.1", port, "/callback?state=state-linear&code=code-linear", &format!("localhost:{port}"))
            .unwrap()
    });
    let first_tab = std::thread::spawn(move || page(port, "/callback?state=state-notion&code=code-notion").unwrap());
    assert_eq!(second.wait_for_code().unwrap(), "code-linear");
    assert_eq!(first.wait_for_code().unwrap(), "code-notion");
    std::thread::park_timeout(Duration::from_millis(20));
    assert!(!second_tab.is_finished(), "a tab stays open until its own sign-in finishes");

    second.finish(McpOAuthCallbackPage::Connected);
    assert!(second_tab.join().unwrap().1.contains("Connected"));
    second.close();
    assert_eq!(aiden_loopback_ports().has(port), true, "another sign-in still listens");
    assert_eq!(mcp_oauth_loopback_holder(port), Some("Notion".to_owned()));

    first.finish(McpOAuthCallbackPage::Failed("Token exchange failed.".to_owned()));
    assert!(first_tab.join().unwrap().1.contains("Token exchange failed."));
    first.close();
    assert_eq!(aiden_loopback_ports().has(port), false);
    assert_eq!(mcp_oauth_loopback_holder(port), None);
    drop(TcpListener::bind(("127.0.0.1", port)).expect("the port is free"));
}

/// ts: requests with a non-loopback Host header receive HTTP 403 without affecting waiting attempts
/// Main #1148: a page whose DNS points at this machine cannot reach a sign-in.
#[test]
fn only_this_listener_s_own_loopback_names_reach_a_sign_in() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    let callback = "/callback?state=expected&code=x";
    for host in [
        format!("evil.example:{port}"),
        "127.0.0.1".to_owned(),
        format!("localhost:{}", port + 1),
        format!("127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}"),
    ] {
        assert_eq!(page_from("127.0.0.1", port, callback, &host).unwrap().0, 403, "{host}");
    }
    assert_eq!(send("127.0.0.1", port, &format!("GET {callback} HTTP/1.1\r\n\r\n")).unwrap().0, 403);
    assert!(!loopback.callback_received());
    let tab = std::thread::spawn(move || {
        page_from("127.0.0.1", port, "/callback?state=expected&code=good", &format!("LOCALHOST:{port}")).unwrap()
    });
    assert_eq!(loopback.wait_for_code().unwrap(), "good");
    loopback.finish(McpOAuthCallbackPage::Connected);
    assert_eq!(tab.join().unwrap().0, 200);
}

/// ts: malformed or absolute-form request targets get 400 without crashing or reaching callback
/// Main #1148: a request target that names another server is refused before it is parsed as ours.
#[test]
fn malformed_and_absolute_request_targets_never_reach_the_callback() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    for target in [
        "http://[",
        "http://evil.example/callback?state=expected&code=stolen",
        "//evil.example/callback?state=expected&code=stolen",
        "@evil.example/callback?state=expected&code=stolen",
    ] {
        assert_eq!(page(port, target).unwrap().0, 400, "{target}");
    }
    assert_eq!(page(port, "/other?state=expected&code=x").unwrap().0, 404);
    let post = format!("POST /callback?state=expected&code=x HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    assert_eq!(send("127.0.0.1", port, &post).unwrap().0, 404);
    assert!(!loopback.callback_received());
}

/// ts: timing out one attempt keeps the shared listener for the remaining attempt and explains a late callback
/// Main #1148: one sign-in timing out leaves the others listening, and its late tab learns why.
#[test]
fn a_timed_out_sign_in_leaves_the_others_waiting_and_explains_its_late_callback() {
    let _serial = serial();
    let port = free_port();
    let short = start_mcp_oauth_loopback(McpOAuthLoopbackOptions {
        timeout: Duration::from_millis(30),
        ..options_for(port, "Short", "state-short")
    })
    .unwrap();
    let long = start_mcp_oauth_loopback(options_for(port, "Long", "state-long")).unwrap();
    assert!(short.wait_for_code().unwrap_err().contains("timed out"));
    assert_eq!(mcp_oauth_loopback_holder(port), Some("Long".to_owned()));
    short.finish(McpOAuthCallbackPage::Failed("Sign-in timed out.".to_owned()));
    assert!(page(port, "/callback?state=state-short&code=late").unwrap().1.contains("Sign-in timed out."));

    let tab = std::thread::spawn(move || page(port, "/callback?state=state-long&code=still-waiting").unwrap());
    assert_eq!(long.wait_for_code().unwrap(), "still-waiting");
    long.finish(McpOAuthCallbackPage::Connected);
    assert!(tab.join().unwrap().1.contains("Connected"));

    let last = start_mcp_oauth_loopback(McpOAuthLoopbackOptions {
        timeout: Duration::from_millis(30),
        ..options_for(port, "Last", "state-last")
    })
    .unwrap();
    long.close();
    assert!(last.wait_for_code().unwrap_err().contains("timed out"));
    assert_eq!(aiden_loopback_ports().has(port), false, "the last timeout frees the port");
}

/// ts: a replayed callback for a state that already delivered a code gets 400 without disturbing other attempts
/// Main #1148: a delivered callback cannot be replayed, during the exchange or after it.
#[test]
fn a_replayed_callback_is_refused_without_disturbing_the_other_sign_in() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options_for(port, "Linear", "state-replay")).unwrap();
    let other = start_mcp_oauth_loopback(options_for(port, "Other", "state-other")).unwrap();
    let tab = std::thread::spawn(move || page(port, "/callback?state=state-replay&code=first").unwrap());
    assert_eq!(loopback.wait_for_code().unwrap(), "first");
    let refused = |code: &str| {
        let (status, body) = page(port, &format!("/callback?state=state-replay&code={code}")).unwrap();
        assert_eq!(status, 400);
        assert!(body.contains("Invalid OAuth callback"), "{body}");
    };
    refused("second");
    loopback.finish(McpOAuthCallbackPage::Connected);
    assert_eq!(tab.join().unwrap().0, 200);
    loopback.close();
    refused("third");
    assert_eq!(loopback.wait_for_code().unwrap(), "first");
    assert_eq!(mcp_oauth_loopback_holder(port), Some("Other".to_owned()));
    other.close();
}

/// ts: a sibling cancelled by another sign-in gets an accurate page when its callback arrives late
/// Main #1148: a sibling settled by another sign-in explains itself to a tab that arrives late.
#[test]
fn a_late_callback_of_a_settled_sibling_reads_as_completed_elsewhere() {
    let _serial = serial();
    let port = free_port();
    let signal = AbortSignal::new();
    let sibling = start_mcp_oauth_loopback(McpOAuthLoopbackOptions {
        signal: Some(signal.clone()),
        ..options_for(port, "Sibling", "state-sibling")
    })
    .unwrap();
    let active = start_mcp_oauth_loopback(options_for(port, "Other", "state-active")).unwrap();
    signal.abort(AbortReason::CompletedElsewhere);
    sibling.finish(McpOAuthCallbackPage::CompletedElsewhere);
    let (status, body) = page(port, "/callback?state=state-sibling&code=late").unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("Sign-in completed in another window"), "{body}");
    assert!(!active.callback_received());
}

/// ts: localhost callbacks work over the IPv6 loopback and the Host allowlist accepts [::1]
/// Main #1148: a `localhost` redirect that resolves to `::1` arrives too.
#[test]
fn callbacks_over_the_ipv6_loopback_reach_their_sign_in() {
    let _serial = serial();
    if TcpListener::bind(("::1", 0)).is_err() {
        return;
    }
    let port = free_port();
    for host in [format!("localhost:{port}"), format!("[::1]:{port}")] {
        let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
        let callback = "/callback?state=expected&code=v6";
        for refused in [format!("evil.example:{port}"), format!("[::1]:{}", port + 1)] {
            assert_eq!(page_from("::1", port, callback, &refused).unwrap().0, 403, "{refused}");
        }
        let tab = std::thread::spawn(move || page_from("::1", port, callback, &host).unwrap());
        assert_eq!(loopback.wait_for_code().unwrap(), "v6");
        loopback.finish(McpOAuthCallbackPage::Connected);
        assert_eq!(tab.join().unwrap().0, 200);
    }
    // Another app's IPv6 listener would swallow a `localhost` redirect.
    let squatter = TcpListener::bind(("::1", port)).unwrap();
    let error = start_mcp_oauth_loopback(options(port, "Linear")).unwrap_err();
    assert!(error.contains(&format!("Port {port} is in use by another app")), "{error}");
    drop(squatter);
    drop(TcpListener::bind(("127.0.0.1", port)).expect("the failed start holds nothing"));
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

/// rust-only: a handle is shared by cloning, so only the last one to go ends the sign-in.
#[test]
fn dropping_one_handle_leaves_a_sign_in_that_another_still_waits_for() {
    let _serial = serial();
    let port = free_port();
    let loopback = start_mcp_oauth_loopback(options(port, "Linear")).unwrap();
    let waiting = {
        let loopback = loopback.clone();
        std::thread::spawn(move || {
            let code = loopback.wait_for_code();
            loopback.finish(McpOAuthCallbackPage::Connected);
            code
        })
    };
    drop(loopback);
    assert!(mcp_oauth_loopback_holder(port).is_some(), "the sign-in still listens");
    let (_, body) = page(port, "/callback?state=expected&code=abc").unwrap();
    assert!(body.contains("Connected"), "{body}");
    assert_eq!(waiting.join().unwrap().as_deref(), Ok("abc"));
    assert_eq!(mcp_oauth_loopback_holder(port), None, "the last handle released the port");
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
