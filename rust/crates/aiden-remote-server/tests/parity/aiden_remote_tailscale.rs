//! port-of: main/services/aiden-remote-tailscale.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use aiden_json::{Object, Value};
use aiden_remote_host::state::TailscaleOwnership;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::tailscale::{
    ConnectionStatus, ControllerOptions, PendingRouteOutcome, SystemTailscaleRunner, TailscaleCommandRunner,
    TailscaleController, TailscaleOutcomeStore, TailscaleStatus, TailscaleTcpListener, TailscaleWebListener,
    tailscale_binary_candidates, tailscale_command_error_code, with_route_lock,
};
use tokio::sync::oneshot;

const TARGET: &str = "http://127.0.0.1:43177/api/aiden/v1";
const INCUMBENT: &str = "http://127.0.0.1:43179/api/aiden/v1";

/// The two Node timeout shapes (a `code: "ETIMEDOUT"` error and a `killed: true` error) both
/// arrive at the runner as its timeout result; `killed:` covers a signal-terminated process.
const TIMEOUT_ERRORS: [&str; 2] = ["ETIMEDOUT", "killed:true"];

/// Every controller under test takes the real kernel route lock. The production port sits in the
/// OS ephemeral range, so the tests pin one private loopback port for the whole file (TS isolates
/// once through `isolatedRouteLockPort`).
fn isolated_route_lock_port() -> u16 {
    static PORT: OnceLock<u16> = OnceLock::new();
    *PORT.get_or_init(|| {
        let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).expect("reserve a loopback port");
        socket.local_addr().expect("bound address").port()
    })
}

fn free_port() -> u16 {
    let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).expect("reserve a loopback port");
    socket.local_addr().expect("bound address").port()
}

fn handler(proxy: &str) -> Value {
    let mut object = Object::new();
    object.insert("Proxy", Value::from(proxy));
    Value::Object(object)
}

fn listeners(handlers: &[(&str, &str)]) -> Value {
    let mut object = Object::new();
    for (path, proxy) in handlers {
        object.insert(*path, handler(proxy));
    }
    Value::Object(object)
}

fn serve_json(tcp_443: bool, handlers: &[(&str, &str)], funnel: bool) -> String {
    let mut web = Object::new();
    let mut listener = Object::new();
    listener.insert("Handlers", listeners(handlers));
    if funnel {
        listener.insert("Funnel", Value::from(true));
    }
    web.insert("aiden.tailnet.ts.net:443", Value::Object(listener));
    let mut root = Object::new();
    if tcp_443 {
        let mut tcp = Object::new();
        let mut entry = Object::new();
        entry.insert("HTTPS", Value::from(true));
        tcp.insert("443", Value::Object(entry));
        root.insert("TCP", Value::Object(tcp));
    }
    root.insert("Web", Value::Object(web));
    aiden_json::to_string(&Value::Object(root))
}

fn node_json() -> String {
    let mut self_node = Object::new();
    self_node.insert("DNSName", Value::from("aiden.tailnet.ts.net."));
    self_node.insert("Online", Value::from(true));
    let mut root = Object::new();
    root.insert("BackendState", Value::from("Running"));
    root.insert("Self", Value::Object(self_node));
    root.insert("CertDomains", Value::Array(vec![Value::from("aiden.tailnet.ts.net")]));
    aiden_json::to_string(&Value::Object(root))
}

/// A runner over an owned-argument closure; every fixture's fake CLI.
struct ScriptRunner(Arc<dyn Fn(&[String]) -> BoxFut<'static, Result<String, String>> + Send + Sync>);

impl ScriptRunner {
    #[allow(clippy::new_ret_no_self, reason = "the fake is only ever used as the runner trait object")]
    fn new<F>(script: F) -> Arc<dyn TailscaleCommandRunner>
    where
        F: Fn(&[String]) -> BoxFut<'static, Result<String, String>> + Send + Sync + 'static,
    {
        Arc::new(Self(Arc::new(script)))
    }
}

impl TailscaleCommandRunner for ScriptRunner {
    fn run<'a>(&'a self, args: &[&str]) -> BoxFut<'a, Result<String, String>> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        (self.0)(&args)
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn controller(runner: Option<Arc<dyn TailscaleCommandRunner>>) -> Arc<TailscaleController> {
    TailscaleController::new(
        runner,
        ControllerOptions { route_lock_port: Some(isolated_route_lock_port()), ..Default::default() },
    )
}

/// `fixture({ emptyServeStatus, certDomains })`: the connected/disconnected Serve document.
struct BasicFixture {
    calls: Vec<Vec<String>>,
    connected: bool,
    empty_serve_status: bool,
    cert_domains: Vec<String>,
}

fn basic_fixture(
    empty_serve_status: bool,
    cert_domains: Vec<String>,
) -> (Arc<TailscaleController>, Arc<Mutex<Vec<Vec<String>>>>) {
    let state =
        Arc::new(Mutex::new(BasicFixture { calls: Vec::new(), connected: false, empty_serve_status, cert_domains }));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&calls);
    let runner_state = Arc::clone(&state);
    let runner = ScriptRunner::new(move |args| {
        let mut state = runner_state.lock().unwrap();
        state.calls.push(args.to_vec());
        recorder.lock().unwrap().push(args.to_vec());
        let command = args.first().map(String::as_str);
        if command == Some("status") {
            let certs = state.cert_domains.clone();
            return Box::pin(async move {
                tokio::task::yield_now().await;
                let mut self_node = Object::new();
                self_node.insert("DNSName", Value::from("aiden.tailnet.ts.net."));
                self_node.insert("Online", Value::from(true));
                let mut root = Object::new();
                root.insert("BackendState", Value::from("Running"));
                root.insert("Self", Value::Object(self_node));
                root.insert("CertDomains", Value::Array(certs.into_iter().map(Value::from).collect()));
                Ok(aiden_json::to_string(&Value::Object(root)))
            });
        }
        if command == Some("serve") && args.get(1).map(String::as_str) == Some("status") {
            if state.empty_serve_status && !state.connected {
                return Box::pin(async { Ok("{}".to_owned()) });
            }
            let connected = state.connected;
            let empty = state.empty_serve_status;
            let mut handlers: Vec<(&str, &str)> = Vec::new();
            if connected {
                handlers.push(("/api/aiden/v1", TARGET));
            }
            if !empty {
                handlers.push(("/other", "http://127.0.0.1:9"));
            }
            return Box::pin(async move {
                tokio::task::yield_now().await;
                Ok(serve_json(true, &handlers, false))
            });
        }
        state.connected = !args.iter().any(|arg| arg == "off");
        let connected = state.connected;
        let empty = state.empty_serve_status;
        let mut handlers: Vec<(&str, &str)> = Vec::new();
        if connected {
            handlers.push(("/api/aiden/v1", TARGET));
        }
        if !empty {
            handlers.push(("/other", "http://127.0.0.1:9"));
        }
        Box::pin(async move { Ok(serve_json(true, &handlers, false)) })
    });
    (controller(Some(runner)), calls)
}

/// `takeoverFixture(...)`: the mutable Serve document and the durable outcome store.
#[derive(Default)]
struct TakeoverState {
    calls: Vec<Vec<String>>,
    serve: Serve,
    healthy: bool,
    now: i64,
    monotonic_now: i64,
    fail_mutation: bool,
    fail_after_mutation: bool,
    drop_tcp_after_mutation: bool,
    post_mutation_status_failures: usize,
    mutation_applied: bool,
    mutate_after_next_status_read: Option<String>,
    pending_outcome: Option<PendingRouteOutcome>,
    reconciled_ownership: Option<TailscaleOwnership>,
}

#[derive(Clone)]
struct Serve {
    tcp_443: bool,
    handlers: BTreeMap<String, String>,
    funnel: bool,
    allow_funnel_443: bool,
    extra_tcp: BTreeMap<String, bool>,
    extra_web: BTreeMap<String, BTreeMap<String, String>>,
    newer_field: bool,
}

impl Default for Serve {
    fn default() -> Self {
        let mut handlers = BTreeMap::new();
        handlers.insert("/api/aiden/v1".to_owned(), INCUMBENT.to_owned());
        handlers.insert("/other".to_owned(), "http://127.0.0.1:9".to_owned());
        Self {
            tcp_443: true,
            handlers,
            funnel: false,
            allow_funnel_443: false,
            extra_tcp: BTreeMap::new(),
            extra_web: BTreeMap::new(),
            newer_field: false,
        }
    }
}

impl Serve {
    fn set_route(&mut self, proxy: Option<&str>) {
        match proxy {
            Some(proxy) => {
                self.handlers.insert("/api/aiden/v1".to_owned(), proxy.to_owned());
            }
            None => {
                self.handlers.remove("/api/aiden/v1");
            }
        }
    }

    fn json(&self) -> String {
        let mut root = Object::new();
        let mut tcp = Object::new();
        if self.tcp_443 {
            let mut entry = Object::new();
            entry.insert("HTTPS", Value::from(true));
            tcp.insert("443", Value::Object(entry));
        }
        for (authority, https) in &self.extra_tcp {
            let mut entry = Object::new();
            entry.insert("HTTPS", Value::from(*https));
            tcp.insert(authority.as_str(), Value::Object(entry));
        }
        if !tcp.is_empty() {
            root.insert("TCP", Value::Object(tcp));
        }
        let mut web = Object::new();
        let mut listener = Object::new();
        let mut handlers = Object::new();
        for (path, proxy) in &self.handlers {
            handlers.insert(path.as_str(), handler(proxy));
        }
        listener.insert("Handlers", Value::Object(handlers));
        if self.funnel {
            listener.insert("Funnel", Value::from(true));
        }
        web.insert("aiden.tailnet.ts.net:443", Value::Object(listener));
        for (authority, handlers) in &self.extra_web {
            let mut entry = Object::new();
            let mut object = Object::new();
            for (path, proxy) in handlers {
                object.insert(path.as_str(), handler(proxy));
            }
            entry.insert("Handlers", Value::Object(object));
            web.insert(authority.as_str(), Value::Object(entry));
        }
        root.insert("Web", Value::Object(web));
        if self.allow_funnel_443 {
            let mut allow = Object::new();
            allow.insert("aiden.tailnet.ts.net:443", Value::from(true));
            root.insert("AllowFunnel", Value::Object(allow));
        }
        if self.newer_field {
            let mut newer = Object::new();
            newer.insert("enabled", Value::from(true));
            root.insert("NewerReleaseField", Value::Object(newer));
        }
        aiden_json::to_string(&Value::Object(root))
    }

    /// `editUnrelatedServeRoutes`: the owner edits their routes and a newer Tailscale adds a field.
    fn edit_unrelated(&mut self) {
        self.handlers.insert("/other".to_owned(), "http://127.0.0.1:10".to_owned());
        self.extra_tcp.insert("8443".to_owned(), true);
        let mut handlers = BTreeMap::new();
        handlers.insert("/".to_owned(), "http://127.0.0.1:3000".to_owned());
        self.extra_web.insert("aiden.tailnet.ts.net:8443".to_owned(), handlers);
        self.newer_field = true;
    }

    fn serve_mutation_count(calls: &[Vec<String>]) -> usize {
        calls
            .iter()
            .filter(|args| {
                args.first().map(String::as_str) == Some("serve") && args.get(1).map(String::as_str) != Some("status")
            })
            .count()
    }
}

struct HarnessOutcomeStore(Arc<Mutex<TakeoverState>>);

impl TailscaleOutcomeStore for HarnessOutcomeStore {
    fn begin(&self, outcome: PendingRouteOutcome) -> BoxFut<'_, Result<(), String>> {
        self.0.lock().unwrap().pending_outcome = Some(outcome);
        Box::pin(async { Ok(()) })
    }

    fn snapshot(&self) -> BoxFut<'_, Result<Option<PendingRouteOutcome>, String>> {
        let pending = self.0.lock().unwrap().pending_outcome.clone();
        Box::pin(async move { Ok(pending) })
    }

    fn commit(&self, ownership: Option<TailscaleOwnership>) -> BoxFut<'_, Result<(), String>> {
        let mut state = self.0.lock().unwrap();
        state.reconciled_ownership = ownership;
        state.pending_outcome = None;
        Box::pin(async { Ok(()) })
    }

    fn clear(&self) -> BoxFut<'_, Result<(), String>> {
        self.0.lock().unwrap().pending_outcome = None;
        Box::pin(async { Ok(()) })
    }
}

struct TakeoverFixture {
    controller: Arc<TailscaleController>,
    runner: Arc<dyn TailscaleCommandRunner>,
    state: Arc<Mutex<TakeoverState>>,
}

impl TakeoverFixture {
    fn new(incumbent: &str, healthy: bool, now: i64, fail_mutation: bool, token: &str) -> Self {
        let mut serve = Serve::default();
        serve.set_route(Some(incumbent));
        let state = Arc::new(Mutex::new(TakeoverState {
            serve,
            healthy,
            now,
            monotonic_now: now,
            fail_mutation,
            ..Default::default()
        }));
        let runner_state = Arc::clone(&state);
        let runner = ScriptRunner::new(move |args| {
            let mut state = runner_state.lock().unwrap();
            state.calls.push(args.to_vec());
            let command = args.first().map(String::as_str);
            if command == Some("status") {
                return Box::pin(async { Ok(node_json()) });
            }
            if command == Some("serve") && args.get(1).map(String::as_str) == Some("status") {
                if state.mutation_applied && state.post_mutation_status_failures > 0 {
                    state.post_mutation_status_failures -= 1;
                    return Box::pin(async { Err("tailscaled status unavailable".to_owned()) });
                }
                let serialized = state.serve.json();
                if let Some(target) = state.mutate_after_next_status_read.take() {
                    state.serve.set_route(Some(&target));
                }
                return Box::pin(async move { Ok(serialized) });
            }
            if state.fail_mutation {
                return Box::pin(async { Err("command failed".to_owned()) });
            }
            let next_target = args.last().cloned().unwrap_or_default();
            if next_target == "off" {
                state.serve.set_route(None);
            } else {
                state.serve.set_route(Some(&next_target));
            }
            state.mutation_applied = true;
            if state.drop_tcp_after_mutation {
                state.serve.tcp_443 = false;
            }
            if state.fail_after_mutation {
                return Box::pin(async { Err("command outcome unknown".to_owned()) });
            }
            Box::pin(async { Ok(String::new()) })
        });
        let options_state = Arc::clone(&state);
        let probe_state = Arc::clone(&state);
        let token = token.to_owned();
        let controller = TailscaleController::new(
            Some(Arc::clone(&runner)),
            ControllerOptions {
                now: {
                    let state = Arc::clone(&options_state);
                    Arc::new(move || state.lock().unwrap().now)
                },
                monotonic_now: {
                    let state = Arc::clone(&options_state);
                    Arc::new(move || state.lock().unwrap().monotonic_now)
                },
                probe_health: Some(Arc::new(move |_target| {
                    let healthy = probe_state.lock().unwrap().healthy;
                    Box::pin(async move { healthy })
                })),
                random_token: Some(Arc::new(move || token.clone())),
                outcome_store: Some(Arc::new(HarnessOutcomeStore(Arc::clone(&options_state)))),
                on_status_read_failure: None,
                route_lock_port: Some(isolated_route_lock_port()),
            },
        );
        Self { controller, runner, state }
    }

    fn default_fixture() -> Self {
        Self::new(INCUMBENT, false, 1_000, false, &"A".repeat(32))
    }

    fn set_healthy(&self, value: bool) {
        self.state.lock().unwrap().healthy = value;
    }

    fn set_now(&self, value: i64) {
        let mut state = self.state.lock().unwrap();
        state.now = value;
        state.monotonic_now = value;
    }

    fn set_wall_clock(&self, value: i64) {
        self.state.lock().unwrap().now = value;
    }

    fn pending_operation(&self) -> Option<String> {
        self.state.lock().unwrap().pending_outcome.as_ref().map(|pending| pending.operation.clone())
    }

    fn reconciled_target(&self) -> Option<String> {
        self.state.lock().unwrap().reconciled_ownership.as_ref().map(|ownership| ownership.target.clone())
    }

    fn handler_proxy(&self, path: &str) -> Option<String> {
        self.state.lock().unwrap().serve.handlers.get(path).cloned()
    }

    fn has_serve_mutation(&self) -> bool {
        self.state.lock().unwrap().calls.iter().any(|args| args.iter().any(|arg| arg == "--set-path=/api/aiden/v1"))
    }
}

fn assert_rejects(result: Result<impl std::fmt::Debug, String>, expected: &str) {
    match result {
        Ok(value) => panic!("expected an error containing {expected:?}, got {value:?}"),
        Err(error) => assert!(error.contains(expected), "expected {error:?} to contain {expected:?}"),
    }
}

/// ts: system Tailscale runner forces CLI mode for Finder-style production launches
#[tokio::test]
async fn system_tailscale_runner_forces_cli_mode_for_finder_style_production_launches() {
    let executions: Arc<Mutex<Vec<(String, Vec<String>, BTreeMap<String, String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&executions);
    let mut environment = BTreeMap::new();
    environment.insert("HOME".to_owned(), "/test-home".to_owned());
    environment.insert("TAILSCALE_BE_CLI".to_owned(), "0".to_owned());
    let runner = SystemTailscaleRunner::with_hooks(
        "darwin",
        environment,
        Some(Arc::new(|_platform| Some("/Applications/Tailscale.app/Contents/MacOS/Tailscale".to_owned()))),
        Some(Arc::new(move |binary, args, environment| {
            recorded.lock().unwrap().push((binary.to_owned(), args.to_vec(), environment.clone()));
            let cli = environment.get("TAILSCALE_BE_CLI").map(String::as_str) == Some("1");
            let args = args.to_vec();
            Box::pin(async move {
                if !cli {
                    return Ok("The Tailscale GUI failed to start.".to_owned());
                }
                if args.first().map(String::as_str) == Some("status") { Ok(node_json()) } else { Ok("{}".to_owned()) }
            })
        })),
    )
    .expect("the injected resolver names a binary");

    let inspection = controller(Some(runner)).inspect_route(TARGET, None).await;
    assert_eq!(inspection.connection_status.dns_name.as_deref(), Some("aiden.tailnet.ts.net"));
    assert_eq!(inspection.assessment.state, "available");
    let executions = executions.lock().unwrap();
    assert_eq!(executions.len(), 2);
    for (binary, _, environment) in executions.iter() {
        assert_eq!(binary, "/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        assert_eq!(environment.get("HOME").map(String::as_str), Some("/test-home"));
        assert_eq!(environment.get("TERM"), None);
        assert_eq!(environment.get("TAILSCALE_BE_CLI").map(String::as_str), Some("1"));
    }
}

/// ts: Tailscale discovery uses fixed platform-specific executable locations
#[test]
fn tailscale_discovery_uses_fixed_platform_specific_executable_locations() {
    assert_eq!(
        tailscale_binary_candidates("linux"),
        vec!["/usr/bin/tailscale", "/usr/local/bin/tailscale", "/run/current-system/sw/bin/tailscale"]
    );
    assert_eq!(
        tailscale_binary_candidates("darwin"),
        vec![
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/usr/local/bin/tailscale",
            "/opt/homebrew/bin/tailscale",
        ]
    );
    assert!(tailscale_binary_candidates("win32").is_empty());
}

/// ts: Linux Tailscale runner does not force the packaged macOS CLI environment
#[tokio::test]
async fn linux_tailscale_runner_does_not_force_the_packaged_macos_cli_environment() {
    let environment = Arc::new(Mutex::new(None::<BTreeMap<String, String>>));
    let recorded = Arc::clone(&environment);
    let mut base = BTreeMap::new();
    base.insert("AIDEN_TEST".to_owned(), "1".to_owned());
    let runner = SystemTailscaleRunner::with_hooks(
        "linux",
        base,
        Some(Arc::new(|_platform| Some("/usr/bin/tailscale".to_owned()))),
        Some(Arc::new(move |_binary, _args, environment| {
            *recorded.lock().unwrap() = Some(environment.clone());
            Box::pin(async { Ok("{}".to_owned()) })
        })),
    )
    .expect("the injected resolver names a binary");
    runner.run(&["status", "--json"]).await.unwrap();
    let environment = environment.lock().unwrap().clone().expect("the runner ran");
    assert_eq!(environment.get("AIDEN_TEST").map(String::as_str), Some("1"));
    assert_eq!(environment.get("TAILSCALE_BE_CLI"), None);
}

/// ts: Linux operator denial maps to an actionable stable code
#[test]
fn linux_operator_denial_maps_to_an_actionable_stable_code() {
    assert_eq!(
        tailscale_command_error_code("Access denied: serve config denied; run tailscale set --operator=$USER"),
        Some("tailscale_permission_denied")
    );
    assert_eq!(tailscale_command_error_code("tailscale_permission_denied"), Some("tailscale_permission_denied"));
    assert_eq!(
        tailscale_command_error_code("Error: Access denied: serve config denied; run tailscale set --operator=$USER"),
        Some("tailscale_permission_denied")
    );
    assert_eq!(tailscale_command_error_code("permission denied"), None);
}

/// ts: a named but offline Tailscale node remains disconnected
#[tokio::test]
async fn a_named_but_offline_tailscale_node_remains_disconnected() {
    let runner = ScriptRunner::new(|args| {
        if args.first().map(String::as_str) == Some("status") {
            Box::pin(async {
                let mut self_node = Object::new();
                self_node.insert("DNSName", Value::from("aiden.tailnet.ts.net."));
                self_node.insert("Online", Value::from(false));
                let mut root = Object::new();
                root.insert("BackendState", Value::from("Stopped"));
                root.insert("Self", Value::Object(self_node));
                root.insert("CertDomains", Value::Array(vec![Value::from("aiden.tailnet.ts.net")]));
                Ok(aiden_json::to_string(&Value::Object(root)))
            })
        } else {
            Box::pin(async { Ok("{}".to_owned()) })
        }
    });
    let status = controller(Some(runner)).status().await;
    assert_eq!(status.error_code.as_deref(), Some("not_connected"));
}

/// ts: Tailscale controller connects and verifies only Aiden's route
#[tokio::test]
async fn tailscale_controller_connects_and_verifies_only_aidens_route() {
    let (controller, calls) = basic_fixture(false, vec!["aiden.tailnet.ts.net".to_owned()]);
    let ownership = controller.connect(TARGET, None, None).await.unwrap();
    assert_eq!(ownership, TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() });
    {
        let calls = calls.lock().unwrap();
        let mutation = calls
            .iter()
            .find(|args| {
                args.iter().any(|arg| arg == "--set-path=/api/aiden/v1") && !args.iter().any(|arg| arg == "off")
            })
            .expect("the connect mutation runs");
        assert_eq!(mutation, &args(&["serve", "--yes", "--bg", "--https=443", "--set-path=/api/aiden/v1", TARGET]));
        assert!(!calls.iter().any(|args| args.iter().any(|arg| arg == "reset")));
        assert!(!calls.iter().any(|args| args.iter().any(|arg| arg == "funnel")));
    }

    controller.disconnect(TARGET, Some(ownership), None).await.unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls[calls.len() - 2], args(&["serve", "--https=443", "--set-path=/api/aiden/v1", "off"]));
}

/// ts: Linux operator denial leaves the route untouched with a typed permission code
#[tokio::test]
async fn linux_operator_denial_leaves_the_route_untouched_with_a_typed_permission_code() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let runner = ScriptRunner::new(move |args| {
        recorded.lock().unwrap().push(args.to_vec());
        let command = args.first().map(String::as_str);
        if command == Some("status") {
            return Box::pin(async { Ok(node_json()) });
        }
        if command == Some("serve") && args.get(1).map(String::as_str) == Some("status") {
            return Box::pin(async { Ok("{}".to_owned()) });
        }
        Box::pin(async { Err("Access denied: serve config denied; run tailscale set --operator=$USER".to_owned()) })
    });
    let outcomes: Arc<Mutex<Vec<PendingRouteOutcome>>> = Arc::new(Mutex::new(Vec::new()));
    struct Store(Arc<Mutex<Vec<PendingRouteOutcome>>>);
    impl TailscaleOutcomeStore for Store {
        fn begin(&self, outcome: PendingRouteOutcome) -> BoxFut<'_, Result<(), String>> {
            self.0.lock().unwrap().push(outcome);
            Box::pin(async { Ok(()) })
        }
        fn snapshot(&self) -> BoxFut<'_, Result<Option<PendingRouteOutcome>, String>> {
            Box::pin(async { Ok(None) })
        }
        fn commit(&self, _ownership: Option<TailscaleOwnership>) -> BoxFut<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn clear(&self) -> BoxFut<'_, Result<(), String>> {
            self.0.lock().unwrap().clear();
            Box::pin(async { Ok(()) })
        }
    }
    let controller = TailscaleController::new(
        Some(runner),
        ControllerOptions {
            now: Arc::new(|| 0),
            monotonic_now: Arc::new(|| 0),
            outcome_store: Some(Arc::new(Store(Arc::clone(&outcomes)))),
            route_lock_port: Some(isolated_route_lock_port()),
            ..Default::default()
        },
    );
    assert_rejects(controller.connect(TARGET, None, None).await, "tailscale_permission_denied");
    assert!(outcomes.lock().unwrap().is_empty());
    assert!(
        calls.lock().unwrap().iter().any(
            |args| args.iter().any(|arg| arg == "--set-path=/api/aiden/v1") && !args.iter().any(|arg| arg == "off")
        )
    );
}

/// ts: Tailscale controller reports stable URL identity without mutating configuration
#[tokio::test]
async fn tailscale_controller_reports_stable_url_identity_without_mutating_configuration() {
    let (controller, calls) = basic_fixture(false, vec!["aiden.tailnet.ts.net".to_owned()]);
    let status = controller.status().await;
    let mut tcp = BTreeMap::new();
    tcp.insert("443".to_owned(), TailscaleTcpListener { https: Some(true) });
    let mut handlers = BTreeMap::new();
    handlers.insert(
        "/other".to_owned(),
        aiden_remote_server::tailscale::TailscaleHandler { proxy: Some("http://127.0.0.1:9".to_owned()) },
    );
    let mut web = BTreeMap::new();
    web.insert("aiden.tailnet.ts.net:443".to_owned(), TailscaleWebListener { handlers, funnel: None });
    assert_eq!(
        status,
        ConnectionStatus {
            installed: true,
            dns_name: Some("aiden.tailnet.ts.net".to_owned()),
            https_available: Some(true),
            error_code: None,
            serve_status: Some(TailscaleStatus { tcp, web, allow_funnel: BTreeMap::new() }),
        }
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls.iter().find(|args| args.first().map(String::as_str) == Some("status")).unwrap(),
        &args(&["status", "--json", "--peers=false"])
    );
}

/// ts: combined route inspection uses one coherent node and Serve snapshot
#[tokio::test]
async fn combined_route_inspection_uses_one_coherent_node_and_serve_snapshot() {
    let fixture = TakeoverFixture::new(TARGET, true, 1_000, false, &"A".repeat(32));
    let inspection = fixture.controller.inspect_route(TARGET, None).await;
    assert_eq!(inspection.connection_status.dns_name.as_deref(), Some("aiden.tailnet.ts.net"));
    assert_eq!(inspection.assessment.state, "other_aiden_live");
    assert_eq!(
        fixture.state.lock().unwrap().calls,
        vec![args(&["status", "--json", "--peers=false"]), args(&["serve", "status", "--json"])]
    );
}

/// ts: combined route inspection retries a transient CLI read and recovers
#[tokio::test]
async fn combined_route_inspection_retries_a_transient_cli_read_and_recovers() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let attempts = Arc::new(Mutex::new(0));
    let runner = ScriptRunner::new(move |args| {
        recorded.lock().unwrap().push(args.to_vec());
        if args.first().map(String::as_str) == Some("status") {
            let mut attempts = attempts.lock().unwrap();
            *attempts += 1;
            if *attempts == 1 {
                return Box::pin(async { Err("transient node status failure".to_owned()) });
            }
            return Box::pin(async { Ok(node_json()) });
        }
        Box::pin(async { Ok("{}".to_owned()) })
    });
    let inspection = controller(Some(runner)).inspect_route(TARGET, None).await;
    assert_eq!(inspection.connection_status.dns_name.as_deref(), Some("aiden.tailnet.ts.net"));
    assert_eq!(inspection.assessment.state, "available");
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            args(&["status", "--json", "--peers=false"]),
            args(&["status", "--json", "--peers=false"]),
            args(&["serve", "status", "--json"]),
        ]
    );
}

type Diagnostics = Arc<Mutex<Vec<(String, usize, bool, String)>>>;

fn diagnostic_controller(
    runner: Arc<dyn TailscaleCommandRunner>,
    diagnostics: Diagnostics,
) -> Arc<TailscaleController> {
    TailscaleController::new(
        Some(runner),
        ControllerOptions {
            now: Arc::new(|| 0),
            monotonic_now: Arc::new(|| 0),
            on_status_read_failure: Some(Arc::new(move |phase, attempt, last, category| {
                diagnostics.lock().unwrap().push((phase.to_owned(), attempt, last, category.to_owned()));
            })),
            route_lock_port: Some(isolated_route_lock_port()),
            ..Default::default()
        },
    )
}

/// ts: combined route inspection fails closed after bounded CLI retries
#[tokio::test]
async fn combined_route_inspection_fails_closed_after_bounded_cli_retries() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let runner = ScriptRunner::new(move |args| {
        recorded.lock().unwrap().push(args.to_vec());
        if args.first().map(String::as_str) == Some("status") {
            return Box::pin(async { Err("transient node status failure".to_owned()) });
        }
        Box::pin(async { Ok("{}".to_owned()) })
    });
    let diagnostics: Diagnostics = Arc::new(Mutex::new(Vec::new()));
    let inspection = diagnostic_controller(runner, Arc::clone(&diagnostics)).inspect_route(TARGET, None).await;
    assert_eq!(
        inspection.connection_status,
        ConnectionStatus { installed: true, error_code: Some("status_unavailable".to_owned()), ..Default::default() }
    );
    assert_eq!(inspection.assessment.state, "unavailable");
    assert_eq!(inspection.assessment.error_code.as_deref(), Some("status_unavailable"));
    assert_eq!(calls.lock().unwrap().len(), 3);
    assert_eq!(
        *diagnostics.lock().unwrap(),
        vec![
            ("node".to_owned(), 1, false, "command-failed".to_owned()),
            ("node".to_owned(), 2, false, "command-failed".to_owned()),
            ("node".to_owned(), 3, true, "command-failed".to_owned()),
        ]
    );
}

/// ts: combined route inspection categorizes zero-exit non-JSON CLI output without retaining it
#[tokio::test]
async fn combined_route_inspection_categorizes_zero_exit_non_json_cli_output_without_retaining_it() {
    let runner = ScriptRunner::new(|_args| {
        Box::pin(async { Ok("The Tailscale GUI failed to start with private details.".to_owned()) })
    });
    let diagnostics: Diagnostics = Arc::new(Mutex::new(Vec::new()));
    let inspection = diagnostic_controller(runner, Arc::clone(&diagnostics)).inspect_route(TARGET, None).await;
    assert_eq!(inspection.assessment.error_code.as_deref(), Some("status_unavailable"));
    assert_eq!(
        *diagnostics.lock().unwrap(),
        vec![
            ("node".to_owned(), 1, false, "invalid-response".to_owned()),
            ("node".to_owned(), 2, false, "invalid-response".to_owned()),
            ("node".to_owned(), 3, true, "invalid-response".to_owned()),
        ]
    );
    assert!(!format!("{:?}", diagnostics.lock().unwrap()).contains("private details"));
}

/// ts: combined route inspection categorizes both Node CLI timeout shapes
#[tokio::test]
async fn combined_route_inspection_categorizes_both_node_cli_timeout_shapes() {
    for timeout_error in TIMEOUT_ERRORS {
        let runner = ScriptRunner::new(move |_args| Box::pin(async move { Err(timeout_error.to_owned()) }));
        let diagnostics: Diagnostics = Arc::new(Mutex::new(Vec::new()));
        let inspection = diagnostic_controller(runner, Arc::clone(&diagnostics)).inspect_route(TARGET, None).await;
        assert_eq!(inspection.assessment.error_code.as_deref(), Some("status_unavailable"));
        assert_eq!(
            *diagnostics.lock().unwrap(),
            vec![
                ("node".to_owned(), 1, false, "timed-out".to_owned()),
                ("node".to_owned(), 2, false, "timed-out".to_owned()),
                ("node".to_owned(), 3, true, "timed-out".to_owned()),
            ]
        );
        assert!(!format!("{:?}", diagnostics.lock().unwrap()).contains("deadline exceeded"));
        assert!(!format!("{:?}", diagnostics.lock().unwrap()).contains("process terminated"));
    }
}

/// ts: concurrent settings reads share one node and Serve snapshot
#[tokio::test]
async fn concurrent_settings_reads_share_one_node_and_serve_snapshot() {
    let (controller, calls) = basic_fixture(false, vec!["aiden.tailnet.ts.net".to_owned()]);
    let (status, inspection) = tokio::join!(controller.status(), controller.inspect_route(TARGET, None));
    assert_eq!(status.dns_name.as_deref(), Some("aiden.tailnet.ts.net"));
    assert_eq!(inspection.connection_status.dns_name.as_deref(), Some("aiden.tailnet.ts.net"));
    assert_eq!(calls.lock().unwrap().len(), 2);
}

/// ts: Tailscale controller creates the first HTTPS listener only after exact certificate-domain proof
#[tokio::test]
async fn tailscale_controller_creates_the_first_https_listener_only_after_exact_certificate_domain_proof() {
    let (controller, calls) = basic_fixture(true, vec!["aiden.tailnet.ts.net".to_owned()]);
    let ownership = controller.connect(TARGET, None, None).await.unwrap();
    assert_eq!(ownership, TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() });
    let calls = calls.lock().unwrap();
    let mutation = calls
        .iter()
        .find(|args| args.iter().any(|arg| arg == "--set-path=/api/aiden/v1") && !args.iter().any(|arg| arg == "off"))
        .expect("the connect mutation runs");
    assert_eq!(mutation, &args(&["serve", "--yes", "--bg", "--https=443", "--set-path=/api/aiden/v1", TARGET]));
}

/// ts: first-listener verification rejects a route without explicit TCP 443 HTTPS state
#[tokio::test]
async fn first_listener_verification_rejects_a_route_without_explicit_tcp_443_https_state() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let broken = Arc::new(Mutex::new(
        aiden_json::parse(r#"{"Web":{"aiden.tailnet.ts.net:443":{"Handlers":{}}}}"#).expect("valid fixture"),
    ));
    let broken_state = Arc::clone(&broken);
    let runner = ScriptRunner::new(move |args| {
        recorded.lock().unwrap().push(args.to_vec());
        let command = args.first().map(String::as_str);
        if command == Some("status") {
            return Box::pin(async { Ok(node_json()) });
        }
        if command == Some("serve") && args.get(1).map(String::as_str) == Some("status") {
            let mutated =
                recorded.lock().unwrap().iter().any(|call| call.iter().any(|arg| arg == "--set-path=/api/aiden/v1"));
            if !mutated {
                return Box::pin(async { Ok("{}".to_owned()) });
            }
            let serialized = aiden_json::to_string(&broken_state.lock().unwrap());
            return Box::pin(async move { Ok(serialized) });
        }
        let next_target = args.last().cloned().unwrap_or_default();
        if next_target != "off" {
            let mut value = broken_state.lock().unwrap();
            let Value::Object(root) = &mut *value else { panic!("fixture object") };
            let Some(Value::Object(web)) = root.get_mut("Web") else { panic!("fixture web") };
            let Some(Value::Object(listener)) = web.get_mut("aiden.tailnet.ts.net:443") else {
                panic!("fixture listener")
            };
            let Some(Value::Object(handlers)) = listener.get_mut("Handlers") else { panic!("fixture handlers") };
            handlers.insert("/api/aiden/v1".to_owned(), handler(&next_target));
        }
        Box::pin(async { Ok(String::new()) })
    });
    let controller = controller(Some(runner));
    let persist_calls = Arc::new(Mutex::new(0_usize));
    let persisted = Arc::clone(&persist_calls);
    let persist: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(move |_| {
            *persisted.lock().unwrap() += 1;
            Box::pin(async { Ok(()) })
        });
    assert_rejects(controller.connect(TARGET, None, Some(persist)).await, "tailscale_route_");
    assert_eq!(*persist_calls.lock().unwrap(), 0);
}

/// ts: Tailscale controller refuses first-listener mutation without exact HTTPS eligibility
#[tokio::test]
async fn tailscale_controller_refuses_first_listener_mutation_without_exact_https_eligibility() {
    for cert_domains in
        [Vec::new(), vec!["other.tailnet.ts.net".to_owned()], vec!["aiden.tailnet.ts.net.evil".to_owned()]]
    {
        let (controller, calls) = basic_fixture(true, cert_domains);
        assert_rejects(controller.connect(TARGET, None, None).await, "tailscale_https_unavailable");
        assert!(!calls.lock().unwrap().iter().any(|args| args.iter().any(|arg| arg == "--set-path=/api/aiden/v1")));
    }
}

/// ts: an owned handler without TCP 443 HTTPS is never accepted as a connected no-op
#[tokio::test]
async fn an_owned_handler_without_tcp_443_https_is_never_accepted_as_a_connected_no_op() {
    let fixture = TakeoverFixture::new(TARGET, false, 1_000, false, &"A".repeat(32));
    fixture.state.lock().unwrap().serve.tcp_443 = false;
    let ownership = TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() };
    let assessment = fixture.controller.assess_route(TARGET, Some(&ownership)).await;
    assert_eq!(assessment.state, "unrelated_conflict");
    assert_rejects(fixture.controller.connect(TARGET, Some(ownership), None).await, "tailscale_route_conflict");
}

/// ts: missing Tailscale is explicit and cannot mutate routes
#[tokio::test]
async fn missing_tailscale_is_explicit_and_cannot_mutate_routes() {
    let controller = controller(None);
    assert_eq!(
        controller.status().await,
        ConnectionStatus { installed: false, error_code: Some("not_installed".to_owned()), ..Default::default() }
    );
    assert_rejects(controller.connect(TARGET, None, None).await, "tailscale_not_installed");
}

/// ts: live Aiden route is classified and cannot produce a takeover review
#[tokio::test]
async fn live_aiden_route_is_classified_and_cannot_produce_a_takeover_review() {
    let fixture = TakeoverFixture::new(INCUMBENT, true, 1_000, false, &"A".repeat(32));
    assert_eq!(fixture.controller.assess_route(TARGET, None).await.state, "other_aiden_live");
    assert_rejects(fixture.controller.review_takeover(TARGET, None).await, "tailscale_route_live");
    assert!(!fixture.has_serve_mutation());
}

/// ts: unrelated handlers and Funnel conflicts never offer takeover
#[tokio::test]
async fn unrelated_handlers_and_funnel_conflicts_never_offer_takeover() {
    let unrelated = TakeoverFixture::default_fixture();
    unrelated.state.lock().unwrap().serve.set_route(Some("http://127.0.0.1:43179/private"));
    assert_eq!(unrelated.controller.assess_route(TARGET, None).await.state, "unrelated_conflict");
    assert_rejects(unrelated.controller.review_takeover(TARGET, None).await, "tailscale_takeover_unavailable");

    let funnel = TakeoverFixture::default_fixture();
    funnel.state.lock().unwrap().serve.funnel = true;
    assert_eq!(funnel.controller.assess_route(TARGET, None).await.state, "funnel_conflict");
    assert_rejects(funnel.controller.review_takeover(TARGET, None).await, "tailscale_takeover_unavailable");
    assert!(!funnel.has_serve_mutation());

    // The same exposure as Tailscale actually reports it: connect refuses without touching Serve.
    let allowed = TakeoverFixture::default_fixture();
    allowed.state.lock().unwrap().serve.allow_funnel_443 = true;
    assert_eq!(allowed.controller.assess_route(TARGET, None).await.state, "funnel_conflict");
    assert!(allowed.controller.connect(TARGET, None, None).await.is_err());
    assert!(!allowed.has_serve_mutation());
}

/// ts: stale Aiden route requires a one-use review and preserves unrelated Serve state
#[tokio::test]
async fn stale_aiden_route_requires_a_one_use_review_and_preserves_unrelated_serve_state() {
    let fixture = TakeoverFixture::default_fixture();
    assert_eq!(fixture.controller.assess_route(TARGET, None).await.state, "other_aiden_stale");
    let unrelated_before = fixture.state.lock().unwrap().serve.handlers.get("/other").cloned();
    let review = fixture.controller.review_takeover(TARGET, None).await.unwrap();
    assert_eq!(review.token, "A".repeat(32));
    let persisted = Arc::new(Mutex::new(None::<TailscaleOwnership>));
    let recorded = Arc::clone(&persisted);
    fixture
        .controller
        .take_over(
            TARGET,
            &review.token,
            Arc::new(move |ownership| {
                *recorded.lock().unwrap() = Some(ownership);
                Box::pin(async { Ok(()) })
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        *persisted.lock().unwrap(),
        Some(TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() })
    );
    assert_eq!(fixture.handler_proxy("/api/aiden/v1").as_deref(), Some(TARGET));
    assert_eq!(fixture.state.lock().unwrap().serve.handlers.get("/other").cloned(), unrelated_before);
    assert!(
        !fixture
            .state
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|args| args.iter().any(|arg| arg == "reset" || arg == "funnel"))
    );
    let noop: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    assert_rejects(fixture.controller.take_over(TARGET, &review.token, noop).await, "tailscale_takeover_expired");
}

/// ts: takeover fails closed when Serve state or incumbent health changes after review
#[tokio::test]
async fn takeover_fails_closed_when_serve_state_or_incumbent_health_changes_after_review() {
    let changed = TakeoverFixture::default_fixture();
    let review = changed.controller.review_takeover(TARGET, None).await.unwrap();
    changed.state.lock().unwrap().serve.handlers.insert("/other".to_owned(), "http://127.0.0.1:10".to_owned());
    let noop: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    assert_rejects(changed.controller.take_over(TARGET, &review.token, noop).await, "tailscale_takeover_changed");
    assert!(!changed.has_serve_mutation());

    let revived = TakeoverFixture::default_fixture();
    let review = revived.controller.review_takeover(TARGET, None).await.unwrap();
    revived.set_healthy(true);
    let noop: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    assert_rejects(revived.controller.take_over(TARGET, &review.token, noop).await, "tailscale_route_live");
    assert!(!revived.has_serve_mutation());
}

/// ts: expired takeover reviews and failed commands never persist ownership
#[tokio::test]
async fn expired_takeover_reviews_and_failed_commands_never_persist_ownership() {
    let expired = TakeoverFixture::new(INCUMBENT, false, 10, false, &"A".repeat(32));
    let review = expired.controller.review_takeover(TARGET, None).await.unwrap();
    expired.set_now(review.expires_at);
    let noop: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    assert_rejects(expired.controller.take_over(TARGET, &review.token, noop).await, "tailscale_takeover_expired");

    let failed = TakeoverFixture::new(INCUMBENT, false, 1_000, true, &"A".repeat(32));
    let review = failed.controller.review_takeover(TARGET, None).await.unwrap();
    let persist_calls = Arc::new(Mutex::new(0_usize));
    let recorded = Arc::clone(&persist_calls);
    let persist: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(move |_| {
            *recorded.lock().unwrap() += 1;
            Box::pin(async { Ok(()) })
        });
    assert_rejects(
        failed.controller.take_over(TARGET, &review.token, persist).await,
        "tailscale_route_outcome_unknown",
    );
    assert_eq!(*persist_calls.lock().unwrap(), 0);
}

/// ts: ownership persistence failure restores the exact stale incumbent route
#[tokio::test]
async fn ownership_persistence_failure_restores_the_exact_stale_incumbent_route() {
    let fixture = TakeoverFixture::default_fixture();
    let review = fixture.controller.review_takeover(TARGET, None).await.unwrap();
    let persist: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Err("disk full".to_owned()) }));
    assert_rejects(
        fixture.controller.take_over(TARGET, &review.token, persist).await,
        "tailscale_ownership_commit_failed",
    );
    assert_eq!(fixture.handler_proxy("/api/aiden/v1").as_deref(), Some(INCUMBENT));
}

/// ts: persistence rollback never overwrites a route changed by an external successor
#[tokio::test]
async fn persistence_rollback_never_overwrites_a_route_changed_by_an_external_successor() {
    const SUCCESSOR: &str = "http://127.0.0.1:43183/api/aiden/v1";

    let connect = TakeoverFixture::default_fixture();
    connect.state.lock().unwrap().serve.set_route(None);
    let runner = Arc::clone(&connect.runner);
    let persist: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(move |_| {
            let runner = Arc::clone(&runner);
            Box::pin(async move {
                runner
                    .run(&["serve", "--yes", "--bg", "--https=443", "--set-path=/api/aiden/v1", SUCCESSOR])
                    .await
                    .unwrap();
                Err("disk full".to_owned())
            })
        });
    assert_rejects(connect.controller.connect(TARGET, None, Some(persist)).await, "tailscale_route_recovery_failed");
    assert_eq!(connect.handler_proxy("/api/aiden/v1").as_deref(), Some(SUCCESSOR));

    let takeover = TakeoverFixture::default_fixture();
    let review = takeover.controller.review_takeover(TARGET, None).await.unwrap();
    let runner = Arc::clone(&takeover.runner);
    let persist: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(move |_| {
            let runner = Arc::clone(&runner);
            Box::pin(async move {
                runner
                    .run(&["serve", "--yes", "--bg", "--https=443", "--set-path=/api/aiden/v1", SUCCESSOR])
                    .await
                    .unwrap();
                Err("disk full".to_owned())
            })
        });
    assert_rejects(
        takeover.controller.take_over(TARGET, &review.token, persist).await,
        "tailscale_route_recovery_failed",
    );
    assert_eq!(takeover.handler_proxy("/api/aiden/v1").as_deref(), Some(SUCCESSOR));

    let disconnect = TakeoverFixture::new(TARGET, false, 1_000, false, &"A".repeat(32));
    let runner = Arc::clone(&disconnect.runner);
    let clear: Arc<dyn Fn() -> BoxFut<'static, Result<(), String>> + Send + Sync> = Arc::new(move || {
        let runner = Arc::clone(&runner);
        Box::pin(async move {
            runner
                .run(&["serve", "--yes", "--bg", "--https=443", "--set-path=/api/aiden/v1", SUCCESSOR])
                .await
                .unwrap();
            Err("disk full".to_owned())
        })
    });
    assert_rejects(
        disconnect
            .controller
            .disconnect(
                TARGET,
                Some(TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() }),
                Some(clear),
            )
            .await,
        "tailscale_route_recovery_failed",
    );
    assert_eq!(disconnect.handler_proxy("/api/aiden/v1").as_deref(), Some(SUCCESSOR));
}

/// ts: an ambiguous CLI error is reconciled when the exact route was safely applied
#[tokio::test]
async fn an_ambiguous_cli_error_is_reconciled_when_the_exact_route_was_safely_applied() {
    let fixture = TakeoverFixture::default_fixture();
    let review = fixture.controller.review_takeover(TARGET, None).await.unwrap();
    fixture.state.lock().unwrap().fail_after_mutation = true;
    let persisted = Arc::new(Mutex::new(false));
    let recorded = Arc::clone(&persisted);
    fixture
        .controller
        .take_over(
            TARGET,
            &review.token,
            Arc::new(move |_| {
                *recorded.lock().unwrap() = true;
                Box::pin(async { Ok(()) })
            }),
        )
        .await
        .unwrap();
    assert!(*persisted.lock().unwrap());
    assert_eq!(fixture.handler_proxy("/api/aiden/v1").as_deref(), Some(TARGET));
}

/// ts: post-mutation status retries transient failures and durably reconciles an unknown exact outcome
#[tokio::test]
async fn post_mutation_status_retries_transient_failures_and_durably_reconciles_an_unknown_exact_outcome() {
    let transient = TakeoverFixture::default_fixture();
    let review = transient.controller.review_takeover(TARGET, None).await.unwrap();
    transient.state.lock().unwrap().post_mutation_status_failures = 2;
    let persisted = Arc::new(Mutex::new(false));
    let recorded = Arc::clone(&persisted);
    transient
        .controller
        .take_over(
            TARGET,
            &review.token,
            Arc::new(move |_| {
                *recorded.lock().unwrap() = true;
                Box::pin(async { Ok(()) })
            }),
        )
        .await
        .unwrap();
    assert!(*persisted.lock().unwrap());

    let unknown = TakeoverFixture::default_fixture();
    let review = unknown.controller.review_takeover(TARGET, None).await.unwrap();
    unknown.state.lock().unwrap().post_mutation_status_failures = 3;
    let persist_calls = Arc::new(Mutex::new(0_usize));
    let recorded = Arc::clone(&persist_calls);
    let persist: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(move |_| {
            *recorded.lock().unwrap() += 1;
            Box::pin(async { Ok(()) })
        });
    assert_rejects(
        unknown.controller.take_over(TARGET, &review.token, persist).await,
        "tailscale_route_outcome_unknown",
    );
    assert_eq!(*persist_calls.lock().unwrap(), 0);
    assert_eq!(unknown.pending_operation().as_deref(), Some("takeover"));
    unknown.set_healthy(true);
    assert_eq!(unknown.controller.reconcile_pending_outcome().await.unwrap(), "connected");
    assert_eq!(unknown.reconciled_target().as_deref(), Some(TARGET));
    assert!(unknown.state.lock().unwrap().pending_outcome.is_none());
}

/// ts: not-applied reconciliation retains its durable record when a delayed mutation appears
#[tokio::test]
async fn not_applied_reconciliation_retains_its_durable_record_when_a_delayed_mutation_appears() {
    let fixture = TakeoverFixture::default_fixture();
    let review = fixture.controller.review_takeover(TARGET, None).await.unwrap();
    fixture.state.lock().unwrap().post_mutation_status_failures = 3;
    let noop: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    assert_rejects(fixture.controller.take_over(TARGET, &review.token, noop).await, "tailscale_route_outcome_unknown");
    fixture.state.lock().unwrap().serve.set_route(Some(INCUMBENT));
    fixture.state.lock().unwrap().mutate_after_next_status_read = Some(TARGET.to_owned());
    assert_rejects(fixture.controller.reconcile_pending_outcome().await, "tailscale_reconciliation_conflict");
    assert_eq!(fixture.pending_operation().as_deref(), Some("takeover"));
}

/// ts: applied-disconnect reconciliation retains its record when a route reappears
#[tokio::test]
async fn applied_disconnect_reconciliation_retains_its_record_when_a_route_reappears() {
    let fixture = TakeoverFixture::new(TARGET, false, 1_000, false, &"A".repeat(32));
    fixture.state.lock().unwrap().post_mutation_status_failures = 3;
    let ownership = TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() };
    assert_rejects(
        fixture.controller.disconnect(TARGET, Some(ownership), None).await,
        "tailscale_route_outcome_unknown",
    );
    fixture.state.lock().unwrap().mutate_after_next_status_read = Some(TARGET.to_owned());
    assert_rejects(fixture.controller.reconcile_pending_outcome().await, "tailscale_reconciliation_conflict");
    assert_eq!(fixture.pending_operation().as_deref(), Some("disconnect"));
}

/// ts: reconciliation settles Aiden's applied route after unrelated Serve edits
#[tokio::test]
async fn reconciliation_settles_aidens_applied_route_after_unrelated_serve_edits() {
    let fixture = TakeoverFixture::default_fixture();
    fixture.state.lock().unwrap().serve.set_route(None);
    fixture.state.lock().unwrap().post_mutation_status_failures = 3;
    assert_rejects(fixture.controller.connect(TARGET, None, None).await, "tailscale_route_outcome_unknown");
    assert_eq!(fixture.pending_operation().as_deref(), Some("connect"));
    fixture.state.lock().unwrap().serve.edit_unrelated();
    fixture.set_healthy(true);
    let mutations = Serve::serve_mutation_count(&fixture.state.lock().unwrap().calls);

    // A Funnel on the shared listener is genuinely ambiguous: keep refusing.
    fixture.state.lock().unwrap().serve.funnel = true;
    assert_rejects(fixture.controller.reconcile_pending_outcome().await, "tailscale_reconciliation_conflict");
    assert_eq!(fixture.pending_operation().as_deref(), Some("connect"));

    fixture.state.lock().unwrap().serve.funnel = false;
    // Tailscale reports public exposure in the top-level AllowFunnel map, keyed by host:port.
    fixture.state.lock().unwrap().serve.allow_funnel_443 = true;
    assert_rejects(fixture.controller.reconcile_pending_outcome().await, "tailscale_reconciliation_conflict");
    assert_eq!(fixture.pending_operation().as_deref(), Some("connect"));
    fixture.state.lock().unwrap().serve.allow_funnel_443 = false;
    assert_eq!(fixture.controller.reconcile_pending_outcome().await.unwrap(), "connected");
    assert_eq!(fixture.reconciled_target().as_deref(), Some(TARGET));
    assert!(fixture.state.lock().unwrap().pending_outcome.is_none());
    assert_eq!(Serve::serve_mutation_count(&fixture.state.lock().unwrap().calls), mutations);
    assert_eq!(fixture.handler_proxy("/other").as_deref(), Some("http://127.0.0.1:10"));
}

/// ts: reconciliation discards an unapplied route after unrelated Serve edits and allows a new connect
#[tokio::test]
async fn reconciliation_discards_an_unapplied_route_after_unrelated_serve_edits_and_allows_a_new_connect() {
    let fixture = TakeoverFixture::default_fixture();
    fixture.state.lock().unwrap().serve.set_route(None);
    fixture.state.lock().unwrap().post_mutation_status_failures = 3;
    assert_rejects(fixture.controller.connect(TARGET, None, None).await, "tailscale_route_outcome_unknown");
    // The daemon restarted without Aiden's route while the owner edited theirs.
    fixture.state.lock().unwrap().serve.set_route(None);
    fixture.state.lock().unwrap().serve.edit_unrelated();

    assert_eq!(fixture.controller.reconcile_pending_outcome().await.unwrap(), "not_applied");
    assert!(fixture.state.lock().unwrap().pending_outcome.is_none());
    assert!(fixture.reconciled_target().is_none());

    let ownership = fixture.controller.connect(TARGET, None, None).await.unwrap();
    assert_eq!(ownership, TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() });
    assert_eq!(fixture.handler_proxy("/api/aiden/v1").as_deref(), Some(TARGET));
    assert_eq!(fixture.handler_proxy("/other").as_deref(), Some("http://127.0.0.1:10"));
}

/// ts: reconciliation settles an unknown disconnect from Aiden's route alone
#[tokio::test]
async fn reconciliation_settles_an_unknown_disconnect_from_aidens_route_alone() {
    let removed = TakeoverFixture::new(TARGET, false, 1_000, false, &"A".repeat(32));
    removed.state.lock().unwrap().post_mutation_status_failures = 3;
    let ownership = TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() };
    assert_rejects(
        removed.controller.disconnect(TARGET, Some(ownership.clone()), None).await,
        "tailscale_route_outcome_unknown",
    );
    removed.state.lock().unwrap().serve.edit_unrelated();
    assert_eq!(removed.controller.reconcile_pending_outcome().await.unwrap(), "disconnected");
    assert!(removed.state.lock().unwrap().pending_outcome.is_none());

    let retained = TakeoverFixture::new(TARGET, false, 1_000, false, &"A".repeat(32));
    retained.state.lock().unwrap().post_mutation_status_failures = 3;
    assert_rejects(
        retained.controller.disconnect(TARGET, Some(ownership), None).await,
        "tailscale_route_outcome_unknown",
    );
    // The owned route is back exactly as it was; ownership must stand.
    retained.state.lock().unwrap().serve.set_route(Some(TARGET));
    retained.state.lock().unwrap().serve.edit_unrelated();
    assert_eq!(retained.controller.reconcile_pending_outcome().await.unwrap(), "not_applied");
    assert!(retained.state.lock().unwrap().pending_outcome.is_none());
    assert_eq!(retained.handler_proxy("/api/aiden/v1").as_deref(), Some(TARGET));
}

/// ts: takeover verification rejects removal of TCP 443 needed by unrelated handlers
#[tokio::test]
async fn takeover_verification_rejects_removal_of_tcp_443_needed_by_unrelated_handlers() {
    let fixture = TakeoverFixture::default_fixture();
    let review = fixture.controller.review_takeover(TARGET, None).await.unwrap();
    fixture.state.lock().unwrap().drop_tcp_after_mutation = true;
    let persist_calls = Arc::new(Mutex::new(0_usize));
    let recorded = Arc::clone(&persist_calls);
    let persist: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(move |_| {
            *recorded.lock().unwrap() += 1;
            Box::pin(async { Ok(()) })
        });
    assert_rejects(fixture.controller.take_over(TARGET, &review.token, persist).await, "tailscale_route_");
    assert_eq!(*persist_calls.lock().unwrap(), 0);
}

/// ts: takeover re-reads Serve immediately after the health probe
#[tokio::test]
async fn takeover_re_reads_serve_immediately_after_the_health_probe() {
    const SUCCESSOR: &str = "http://127.0.0.1:43183/api/aiden/v1";
    let fixture = TakeoverFixture::default_fixture();
    let probes = Arc::new(Mutex::new(0_usize));
    let state = Arc::clone(&fixture.state);
    let counted = Arc::clone(&probes);
    let controller = TailscaleController::new(
        Some(Arc::clone(&fixture.runner)),
        ControllerOptions {
            now: {
                let state = Arc::clone(&state);
                Arc::new(move || state.lock().unwrap().now)
            },
            monotonic_now: {
                let state = Arc::clone(&state);
                Arc::new(move || state.lock().unwrap().monotonic_now)
            },
            probe_health: Some(Arc::new(move |_target| {
                let mut probes = counted.lock().unwrap();
                *probes += 1;
                if *probes == 2 {
                    state.lock().unwrap().serve.set_route(Some(SUCCESSOR));
                }
                Box::pin(async { false })
            })),
            random_token: Some(Arc::new(|| "C".repeat(32))),
            outcome_store: Some(Arc::new(HarnessOutcomeStore(Arc::clone(&fixture.state)))),
            on_status_read_failure: None,
            route_lock_port: Some(isolated_route_lock_port()),
        },
    );
    let review = controller.review_takeover(TARGET, None).await.unwrap();
    let noop: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    assert_rejects(controller.take_over(TARGET, &review.token, noop).await, "tailscale_takeover_changed");
    assert_eq!(fixture.handler_proxy("/api/aiden/v1").as_deref(), Some(SUCCESSOR));
}

/// ts: takeover expiry uses monotonic time even when the wall clock moves backward
#[tokio::test]
async fn takeover_expiry_uses_monotonic_time_even_when_the_wall_clock_moves_backward() {
    let fixture = TakeoverFixture::new(INCUMBENT, false, 5_000, false, &"A".repeat(32));
    let review = fixture.controller.review_takeover(TARGET, None).await.unwrap();
    fixture.set_wall_clock(-50_000);
    fixture.set_now(review.expires_at);
    fixture.set_wall_clock(-50_000);
    let noop: Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    assert_rejects(fixture.controller.take_over(TARGET, &review.token, noop).await, "tailscale_takeover_expired");
}

/// ts: an old owner cannot disconnect a successor route
#[tokio::test]
async fn an_old_owner_cannot_disconnect_a_successor_route() {
    const SUCCESSOR: &str = "http://127.0.0.1:43179/api/aiden/v1";
    let fixture = TakeoverFixture::new(SUCCESSOR, false, 1_000, false, &"A".repeat(32));
    let ownership = TailscaleOwnership { path: "/api/aiden/v1".to_owned(), target: TARGET.to_owned() };
    assert_rejects(fixture.controller.disconnect(TARGET, Some(ownership), None).await, "tailscale_route_conflict");
    assert_eq!(fixture.handler_proxy("/api/aiden/v1").as_deref(), Some(SUCCESSOR));
}

/// ts: separate Aiden controllers serialize competing takeovers across the Mac
#[tokio::test]
async fn separate_aiden_controllers_serialize_competing_takeovers_across_the_mac() {
    const SECOND_TARGET: &str = "http://127.0.0.1:43181/api/aiden/v1";
    let fixture = TakeoverFixture::default_fixture();
    let second = TailscaleController::new(
        Some(Arc::clone(&fixture.runner)),
        ControllerOptions {
            now: Arc::new(|| 1_000),
            monotonic_now: Arc::new(|| 1_000),
            probe_health: Some(Arc::new(|_| Box::pin(async { false }))),
            random_token: Some(Arc::new(|| "B".repeat(32))),
            outcome_store: None,
            on_status_read_failure: None,
            route_lock_port: Some(isolated_route_lock_port()),
        },
    );
    let (first_review, second_review) =
        tokio::join!(fixture.controller.review_takeover(TARGET, None), second.review_takeover(SECOND_TARGET, None));
    let first_review = first_review.unwrap();
    let second_review = second_review.unwrap();
    let persisted: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let first_persisted = Arc::clone(&persisted);
    let second_persisted = Arc::clone(&persisted);
    let (first, second_result) = tokio::join!(
        fixture.controller.take_over(
            TARGET,
            &first_review.token,
            Arc::new(move |ownership| {
                first_persisted.lock().unwrap().push(ownership.target);
                Box::pin(async { Ok(()) })
            })
        ),
        second.take_over(
            SECOND_TARGET,
            &second_review.token,
            Arc::new(move |ownership| {
                second_persisted.lock().unwrap().push(ownership.target);
                Box::pin(async { Ok(()) })
            })
        )
    );
    assert_eq!([first.is_ok(), second_result.is_ok()].iter().filter(|ok| **ok).count(), 1);
    assert_eq!([first.is_ok(), second_result.is_ok()].iter().filter(|ok| !**ok).count(), 1);
    let persisted = persisted.lock().unwrap();
    assert_eq!(persisted.len(), 1);
    assert_eq!(fixture.handler_proxy("/api/aiden/v1").as_deref(), Some(persisted[0].as_str()));
}

/// ts: kernel-owned route lock blocks concurrent owners and releases cleanly
#[tokio::test]
async fn kernel_owned_route_lock_blocks_concurrent_owners_and_releases_cleanly() {
    let port = free_port();
    let (release, held) = oneshot::channel();
    let (acquired, did_acquire) = oneshot::channel();
    let holder = tokio::spawn(async move {
        with_route_lock(port, 1, 1, async move {
            acquired.send(()).ok();
            held.await.ok();
            Ok(())
        })
        .await
    });
    did_acquire.await.unwrap();
    let busy = with_route_lock(port, 1, 1, async { Ok(()) }).await.unwrap_err();
    assert_eq!(busy, "tailscale_route_busy");
    release.send(()).ok();
    holder.await.unwrap().unwrap();
    with_route_lock(port, 1, 1, async { Ok(()) }).await.unwrap();
}

/// ts: route lock cannot collide with a retained Aiden TCP listener on the same port
#[tokio::test]
async fn route_lock_cannot_collide_with_a_retained_aiden_tcp_listener_on_the_same_port() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    with_route_lock(port, 1, 1, async { Ok(()) }).await.unwrap();
    drop(listener);
}

/// ts: a busy route lock closes every socket whose bind failed
#[tokio::test]
async fn a_busy_route_lock_closes_every_socket_whose_bind_failed() {
    let port = free_port();
    let holder = std::net::UdpSocket::bind(("127.0.0.1", port)).unwrap();
    // `UdpSocket::bind` drops (closes) the candidate socket on every failed attempt, so three
    // attempts leave no descriptor behind; a fourth probe while the holder lives still cannot bind.
    let busy = with_route_lock(port, 3, 1, async { Ok(()) }).await.unwrap_err();
    assert_eq!(busy, "tailscale_route_busy");
    let probe = std::net::UdpSocket::bind(("127.0.0.1", port));
    assert!(probe.is_err());
    drop(holder);
    with_route_lock(port, 3, 1, async { Ok(()) }).await.unwrap();
}
