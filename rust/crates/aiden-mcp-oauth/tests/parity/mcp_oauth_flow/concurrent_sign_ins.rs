//! Concurrent sign-ins on the fixed loopback port and the `localhost` fallback (main #1148,
//! `mcp-oauth-flow.test.ts`).
//!
//! port-of: main/services/mcp-oauth-flow.test.ts

use std::net::TcpListener;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;

use aiden_mcp_oauth::loopback::{aiden_loopback_ports, mcp_oauth_loopback_holder};

use super::*;

type SignIn = JoinHandle<Result<McpOAuthAuthorizationResult, String>>;

const DONE: Result<McpOAuthAuthorizationResult, String> =
    Ok(McpOAuthAuthorizationResult { authorized: true, connection_error: None });

/// An app on a fixed callback port whose browser tabs open but wait for the test.
struct App {
    runtime: Arc<McpOAuthRuntime>,
    port: u16,
    tabs: Receiver<url::Url>,
}

impl App {
    /// `h`'s app with `publish` around each stored sign-in.
    fn new(h: &Harness, port: u16, publish: aiden_mcp_oauth::provider::Publish) -> Self {
        let (opened, tabs) = channel();
        let opened = Mutex::new(opened);
        let runtime = Arc::new(McpOAuthRuntime {
            store: Arc::clone(&h.store),
            gate: Arc::new(McpOAuthOperationGate::new()),
            status: h.status.clone(),
            http: Arc::clone(&h.runtime.http),
            ids: Arc::new(RandomIds),
            clock: Arc::clone(&h.runtime.clock),
            open_browser: Arc::new(move |url| {
                let url = url::Url::parse(url).map_err(|error| error.to_string())?;
                opened.lock().unwrap().send(url).map_err(|error| error.to_string())
            }),
            connection: Arc::new(McpHttpConnectionPorts::new()),
            client_version: "0.0.0-test".to_owned(),
            loopback: McpOAuthLoopbackConfig {
                port,
                redirect_uri: format!("http://127.0.0.1:{port}/callback"),
                timeout: Duration::from_secs(10),
                host: "127.0.0.1".to_owned(),
            },
            client_metadata_url: None,
            refresh_locks: Arc::new(RefreshLocks::default()),
            publish,
        });
        Self { runtime, port, tabs }
    }

    fn on_free_port(h: &Harness) -> Self {
        Self::new(h, free_port(), Arc::new(|_, operation| operation()))
    }

    /// Start a sign-in and wait for its browser tab.
    fn sign_in(&self, server: &McpServer) -> (url::Url, SignIn) {
        let (runtime, server) = (Arc::clone(&self.runtime), server.clone());
        let running = std::thread::spawn(move || {
            authorize_mcp_server(&runtime, &server, AuthorizeOptions::default()).map_err(|error| error.message)
        });
        (self.tabs.recv_timeout(Duration::from_secs(10)).expect("a browser tab"), running)
    }

    fn assert_released(&self) {
        assert!(!aiden_loopback_ports().has(self.port), "the callback port is free");
        assert_eq!(mcp_oauth_loopback_holder(self.port), None);
    }

    fn redirect(&self, host: &str) -> String {
        format!("http://{host}:{}/callback", self.port)
    }
}

/// An unbound loopback port below every OS ephemeral range, so no `bind(0)` can take it first.
fn free_port() -> u16 {
    let seed = u16::try_from(std::process::id() % 12_000).unwrap();
    (0..256)
        .map(|offset: u16| 30_100 + (seed + offset * 7) % 2_000)
        .find(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok() && TcpListener::bind(("::1", *port)).is_ok())
        .expect("a free port")
}

fn redirect_of(tab: &url::Url) -> String {
    tab.query_pairs().find(|(name, _)| name == "redirect_uri").map(|(_, value)| value.into_owned()).unwrap()
}

fn server(h: &Harness, id: &str) -> McpServer {
    McpServer { id: id.to_owned(), ..h.server.clone() }
}

fn has_tokens(h: &Harness, id: &str) -> bool {
    h.store.get(id, &|| true).unwrap().tokens.is_some()
}

/// ts: two concurrent sign-ins for different servers share one loopback port and route callbacks by state
#[test]
fn sign_ins_for_two_servers_share_the_port_and_finish_in_any_order() {
    let _serial = crate::support::sockets_and_spawns();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    let app = App::on_free_port(&h);
    let (tab_a, sign_in_a) = app.sign_in(&server(&h, "a"));
    let (tab_b, sign_in_b) = app.sign_in(&server(&h, "b"));

    assert!(browse(tab_b.as_str()).contains("Connected"));
    assert_eq!(sign_in_b.join().unwrap(), DONE);
    assert!(has_tokens(&h, "b") && !has_tokens(&h, "a"));
    assert!(aiden_loopback_ports().has(app.port), "the other sign-in still listens");

    assert!(browse(tab_a.as_str()).contains("Connected"));
    assert_eq!(sign_in_a.join().unwrap(), DONE);
    assert!(has_tokens(&h, "a"));
    app.assert_released();
}

/// ts: repeated sign-in for the same server alternates to localhost after an unanswered redirect, commits winner, and aborts sibling
#[test]
fn a_repeated_sign_in_tries_localhost_after_an_unanswered_redirect_and_keeps_the_name_that_worked() {
    let _serial = crate::support::sockets_and_spawns();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    let app = App::on_free_port(&h);
    let (first_tab, first) = app.sign_in(&h.server);
    assert_eq!(redirect_of(&first_tab), app.redirect("127.0.0.1"));
    let (second_tab, second) = app.sign_in(&h.server);
    assert_eq!(redirect_of(&second_tab), app.redirect("localhost"));

    assert!(browse(second_tab.as_str()).contains("Connected"));
    assert_eq!(second.join().unwrap(), DONE);
    assert_eq!(first.join().unwrap(), Err("Sign-in completed in another window.".to_owned()));
    assert!(has_tokens(&h, &h.server.id));
    app.assert_released();

    let (third_tab, third) = app.sign_in(&h.server);
    assert_eq!(redirect_of(&third_tab), app.redirect("localhost"));
    browse(third_tab.as_str());
    assert_eq!(third.join().unwrap(), DONE);
}

/// ts: dynamic client registration retries once with localhost on HTTP 400 or invalid_redirect_uri, never on HTTP 403
#[test]
fn a_refused_redirect_registers_once_more_with_localhost_and_a_refused_app_does_not() {
    let refusing = |hosts: &[&'static str], status, body| {
        Harness::setup(
            FakeOAuthServerOptions {
                refuse_redirect_hosts: Some((hosts.to_vec(), status, body)),
                ..FakeOAuthServerOptions::default()
            },
            Extra::default(),
        )
    };
    let registered = |h: &Harness| h.fake.seen.registrations.lock().unwrap().len();
    let invalid = r#"{"error":"invalid_redirect_uri","error_description":"HTTPS only"}"#;
    for (status, body) in [(400, "{}"), (422, invalid)] {
        let h = refusing(&["127.0.0.1"], status, body);
        assert_eq!(h.authorize_default(), DONE);
        assert_eq!(registered(&h), 2);
        assert!(redirect_of(&h.opened.lock().unwrap()[0]).starts_with("http://localhost:"));
    }
    let both = refusing(&["127.0.0.1", "localhost"], 400, invalid);
    let error = both.authorize_default().unwrap_err();
    assert!(error.contains("rejected OAuth client registration (HTTP 400): HTTPS only"), "{error}");
    assert_eq!(registered(&both), 2);
    for (status, body) in [(403, invalid), (500, "{}")] {
        let h = refusing(&["127.0.0.1"], status, body);
        assert!(h.authorize_default().is_err());
        assert_eq!(registered(&h), 1, "{status}");
    }
}

/// ts: pre-registered OAuth clients never switch away from MCP_OAUTH_REDIRECT_URI even after an unanswered redirect
#[test]
fn a_pre_registered_client_keeps_its_redirect_uri_after_an_unanswered_redirect() {
    let _serial = crate::support::sockets_and_spawns();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            registration: false,
            pre_registered: Some(("pre-client".to_owned(), None)),
            ..FakeOAuthServerOptions::default()
        },
        Extra {
            server: ServerOverrides { oauth_client_id: Some("pre-client".to_owned()), ..ServerOverrides::default() },
            ..Extra::default()
        },
    );
    let app = App::on_free_port(&h);
    for _ in 0..2 {
        let (tab, waiting) = app.sign_in(&h.server);
        assert_eq!(redirect_of(&tab), app.redirect("127.0.0.1"));
        assert!(app.runtime.gate.cancel(&h.server.id));
        assert_eq!(waiting.join().unwrap(), Err("Sign-in was cancelled.".to_owned()));
        app.assert_released();
    }
}

/// ts: cancelling or invalidating a server aborts every active attempt and frees the shared port
#[test]
fn cancelling_or_changing_a_server_ends_its_sign_ins_and_leaves_other_servers_waiting() {
    let _serial = crate::support::sockets_and_spawns();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    let app = App::on_free_port(&h);
    let (other_tab, other) = app.sign_in(&server(&h, "other"));
    let ends: [(fn(&McpOAuthOperationGate, &str), &str); 2] = [
        (|gate, id| assert!(gate.cancel(id)), "Sign-in was cancelled."),
        (McpOAuthOperationGate::invalidate, "superseded by a config change"),
    ];
    for (end, reason) in ends {
        let (late_tab, first) = app.sign_in(&h.server);
        let (_, second) = app.sign_in(&h.server);
        end(&app.runtime.gate, &h.server.id);
        for ended in [first, second] {
            let error = ended.join().unwrap().unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
        let late = browse(late_tab.as_str());
        assert!(late.contains(reason), "a late tab learns why: {late}");
    }
    assert!(browse(other_tab.as_str()).contains("Connected"));
    assert_eq!(other.join().unwrap(), DONE);
    assert!(!has_tokens(&h, &h.server.id));
    app.assert_released();
}

/// ts: a late sibling attempt racing at commit cannot overwrite a newer committed session
#[test]
fn a_sign_in_racing_the_commit_never_overwrites_the_committed_session() {
    let _serial = crate::support::sockets_and_spawns();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    let (entered, publishing) = channel();
    let (release, held): (Sender<()>, Receiver<()>) = channel();
    let (entered, held) = (Mutex::new(entered), Mutex::new(held));
    let app = App::new(
        &h,
        free_port(),
        Arc::new(move |_, operation| {
            entered.lock().unwrap().send(()).unwrap();
            held.lock().unwrap().recv().unwrap();
            operation()
        }),
    );
    let (first_tab, first) = app.sign_in(&h.server);
    let (second_tab, second) = app.sign_in(&h.server);
    let first_page = std::thread::spawn(move || browse(first_tab.as_str()));
    publishing.recv_timeout(Duration::from_secs(10)).expect("the first sign-in stores its session");

    assert_eq!(second.join().unwrap(), Err("Sign-in completed in another window.".to_owned()));
    let late = browse(second_tab.as_str());
    assert!(late.contains("Sign-in completed in another window"), "{late}");

    release.send(()).unwrap();
    assert_eq!(first.join().unwrap(), DONE);
    assert!(first_page.join().unwrap().contains("Connected"));
    assert!(publishing.try_recv().is_err(), "only one sign-in stored a session");
    assert!(has_tokens(&h, &h.server.id));
    app.assert_released();
}
