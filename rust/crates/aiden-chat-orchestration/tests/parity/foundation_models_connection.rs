//! port-of: main/services/foundation-models-connection.test.ts

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::foundation_models::{
    Availability, FoundationModels, FoundationModelsError, HelperProcesses, HelperRequest, HelperResponse,
    HelperResult, HostSystem, PendingHelperStops, PlatformGate, parse_foundation_models_response,
    platform_foundation_models_status, stop_recorded_helper_process,
};

fn host(platform: &str, arch: &str, version: &str) -> HostSystem {
    HostSystem { platform: platform.to_owned(), arch: arch.to_owned(), system_version: version.to_owned() }
}

fn state(state: Availability) -> HelperResponse {
    Ok(HelperResult { state: Some(state), title: None })
}

fn helper_error(code: &str, message: &str) -> HelperResponse {
    Err(FoundationModelsError { retryable: true, ..FoundationModelsError::new(code, message) })
}

/// ts: omits the Apple connection away from macOS
#[test]
fn omits_the_apple_connection_away_from_macos() {
    assert_eq!(platform_foundation_models_status(&host("linux", "arm64", "26.0")), PlatformGate::Absent);
}

/// ts: reports OS and hardware gates before invoking the helper
#[test]
fn reports_os_and_hardware_gates_before_invoking_the_helper() {
    let blocked = |arch: &str, version: &str| match platform_foundation_models_status(&host("darwin", arch, version)) {
        PlatformGate::Blocked(status) => Some(status.state),
        _ => None,
    };
    assert_eq!(blocked("arm64", "25.6").as_deref(), Some("unsupported_os"));
    assert_eq!(blocked("x64", "26.0").as_deref(), Some("device_not_eligible"));
    assert_eq!(platform_foundation_models_status(&host("darwin", "arm64", "26.0")), PlatformGate::Open);
}

/// ts: validates the native response envelope
#[test]
fn validates_the_native_response_envelope() {
    assert_eq!(
        parse_foundation_models_response(r#"{"version":1,"ok":true,"result":{"state":"ready"}}"#),
        Ok(state(Availability::Ready))
    );
    for (text, message) in [
        ("not json", "invalid JSON"),
        (r#"{"version":2,"ok":true}"#, "protocol"),
        (r#"{"version":1,"ok":true,"result":{"state":"future"}}"#, "availability state"),
        (r#"{"version":1,"ok":false,"error":{"code":2}}"#, "error details"),
    ] {
        let error = parse_foundation_models_response(text).unwrap_err();
        assert!(error.message.contains(message), "{text}: {}", error.message);
    }
}

/// ts: deduplicates and caches status reads
#[test]
fn deduplicates_and_caches_status_reads() {
    let now = Arc::new(AtomicU64::new(1_000));
    let calls = Arc::new(AtomicUsize::new(0));
    let (started, asking) = channel();
    let (release, blocked) = channel::<()>();
    let (clock, count, blocked) = (Arc::clone(&now), Arc::clone(&calls), Mutex::new(blocked));
    let connection = Arc::new(FoundationModels::new(
        host("darwin", "arm64", "26.0"),
        Arc::new(move || clock.load(SeqCst) as f64),
        Arc::new(move |_, _, _| {
            count.fetch_add(1, SeqCst);
            started.send(()).unwrap();
            // Once released, the sender is gone and later checks answer at once.
            let _ = blocked.lock().unwrap().recv();
            Ok(state(Availability::Ready))
        }),
    ));
    let read = || {
        let connection = Arc::clone(&connection);
        std::thread::spawn(move || connection.status(false).unwrap().state)
    };
    let first = read();
    asking.recv().unwrap();
    let second = read();
    assert!(asking.recv_timeout(Duration::from_millis(50)).is_err(), "the second read asked the helper too");
    drop(release);
    assert_eq!(first.join().unwrap(), "ready");
    assert_eq!(second.join().unwrap(), "ready");
    assert_eq!(calls.load(SeqCst), 1);

    assert_eq!(connection.status(false).unwrap().state, "ready");
    assert_eq!(calls.load(SeqCst), 1);
    now.fetch_add(31_000, SeqCst);
    assert_eq!(connection.status(false).unwrap().state, "ready");
    assert_eq!(calls.load(SeqCst), 2);
}

/// ts: maps helper availability states and title errors
#[test]
fn maps_helper_availability_states_and_title_errors() {
    let responses = Mutex::new(VecDeque::from([
        state(Availability::AppleIntelligenceDisabled),
        helper_error("rate_limited", "Try later."),
    ]));
    let connection = FoundationModels::new(
        host("darwin", "arm64", "26.0"),
        Arc::new(|| 0.0),
        Arc::new(move |_, _, _| Ok(responses.lock().unwrap().pop_front().unwrap())),
    );
    assert_eq!(connection.status(false).unwrap().state, "apple_intelligence_disabled");
    let error = connection.title("Name this chat", None).unwrap_err();
    assert_eq!((error.code.as_str(), error.retryable), ("rate_limited", true));
}

/// ts: downgrades cached readiness after a native availability failure
#[test]
fn downgrades_cached_readiness_after_a_native_availability_failure() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let connection = FoundationModels::new(
        host("darwin", "arm64", "26.0"),
        Arc::new(|| 1_000.0),
        Arc::new(move |request, _, _| {
            count.fetch_add(1, SeqCst);
            Ok(match request {
                HelperRequest::Availability => state(Availability::Ready),
                HelperRequest::GenerateTitle(_) => {
                    helper_error("assets_unavailable", "The on-device model is temporarily unavailable.")
                }
            })
        }),
    );
    assert_eq!(connection.status(false).unwrap().state, "ready");
    let error = connection.title("Name this chat", None).unwrap_err();
    assert!(error.message.contains("temporarily unavailable"));
    assert_eq!(connection.status(false).unwrap().state, "unavailable");
    assert_eq!(calls.load(SeqCst), 2);
}

const HELPER_APP: &str = "/Applications/Aiden.app/Contents/Helpers/Aiden Foundation Models Helper.app";

struct Running {
    executables: HashMap<u32, String>,
    signalled: Mutex<Vec<u32>>,
}

impl HelperProcesses for Running {
    fn executable(&self, pid: u32) -> Option<String> {
        self.executables.get(&pid).cloned()
    }
    fn terminate(&self, pid: u32) -> bool {
        self.signalled.lock().unwrap().push(pid);
        true
    }
}

/// ts: stopping the helper never signals a process that reused its recorded PID
#[test]
fn stopping_the_helper_never_signals_a_process_that_reused_its_recorded_pid() {
    let running = Running {
        executables: HashMap::from([
            (4242, format!("{HELPER_APP}/Contents/MacOS/Aiden Foundation Models Helper")),
            (5151, "/usr/bin/vim".to_owned()),
            (6161, format!("{HELPER_APP}.evil/Contents/MacOS/payload")),
        ]),
        signalled: Mutex::default(),
    };
    assert!(stop_recorded_helper_process("4242\n", HELPER_APP, &running));
    // Another program, a look-alike bundle, an exited helper, launchd, and a damaged file.
    for pid in ["5151", "6161", "7171", "1", "42abc"] {
        assert!(!stop_recorded_helper_process(pid, HELPER_APP, &running), "{pid}");
    }
    assert_eq!(*running.signalled.lock().unwrap(), [4242]);
}

/// ts: quit waits for a helper stop whose identity lookup is still running, within its budget
#[test]
fn quit_waits_for_a_helper_stop_whose_identity_lookup_is_still_running_within_its_budget() {
    struct SlowLookup {
        answer: Mutex<std::sync::mpsc::Receiver<String>>,
        signalled: Arc<Mutex<Vec<u32>>>,
    }
    impl HelperProcesses for SlowLookup {
        fn executable(&self, _: u32) -> Option<String> {
            self.answer.lock().unwrap().recv().ok()
        }
        fn terminate(&self, pid: u32) -> bool {
            self.signalled.lock().unwrap().push(pid);
            true
        }
    }
    let (finish_lookup, answer) = channel();
    let signalled = Arc::new(Mutex::new(Vec::new()));
    let lookup = SlowLookup { answer: Mutex::new(answer), signalled: Arc::clone(&signalled) };
    let stops = PendingHelperStops::default();
    stops.track(move || {
        stop_recorded_helper_process("4242", HELPER_APP, &lookup);
    });
    assert!(!stops.settle_within(Duration::from_millis(20)), "shutdown must not finish before the helper is signalled");
    assert!(signalled.lock().unwrap().is_empty());
    finish_lookup.send(format!("{HELPER_APP}/Contents/MacOS/Aiden Foundation Models Helper")).unwrap();
    assert!(stops.settle_within(Duration::from_secs(5)));
    assert_eq!(*signalled.lock().unwrap(), [4242]);

    let (_never, wedged_lookup) = channel::<()>();
    let wedged = PendingHelperStops::default();
    wedged.track(move || {
        wedged_lookup.recv().ok();
    });
    assert!(
        !wedged.settle_within(Duration::from_millis(20)),
        "a lookup that never answers cannot hold quit past the budget"
    );
    assert!(PendingHelperStops::default().settle_within(Duration::from_millis(20)));
}
