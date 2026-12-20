//! `main/services/foundation-models-connection.ts`: the native helper runner, over a scratch
//! script standing in for `/usr/bin/open`. No test launches the real helper.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::foundation_models::{
    Availability, FoundationModels, HelperProcesses, HelperRequest, HostSystem,
};
use aiden_chat_orchestration::foundation_models_helper::{
    FoundationModelsHelper, HELPER_APP_NAME, HelperLaunch, SystemHelperProcesses, helper_app_path, helper_environment,
};
use aiden_pi_ai::AbortHandle;

const READY: &str = r#"printf '{"version":1,"ok":true,"result":{"state":"ready"}}' > "$RESPONSE""#;
/// Records its PID, says it runs, and waits to be stopped. It ends with the scratch folder, so a
/// failed test leaves nothing behind.
const WAITS: &str = r#"printf '4242\n' > "$PROCESS"
touch "$SCRATCH/running"
while [ -d "$SCRATCH" ]; do sleep 0.02; done"#;
const LONG: Duration = Duration::from_secs(20);

/// Processes that only exist in the test.
struct FakeProcesses {
    executable: Box<dyn Fn(u32) -> Option<String> + Send + Sync>,
    signalled: Arc<Mutex<Vec<u32>>>,
}

impl HelperProcesses for FakeProcesses {
    fn executable(&self, pid: u32) -> Option<String> {
        (self.executable)(pid)
    }
    fn terminate(&self, pid: u32) -> bool {
        self.signalled.lock().unwrap().push(pid);
        true
    }
}

struct Scratch {
    root: tempfile::TempDir,
    signalled: Arc<Mutex<Vec<u32>>>,
}

impl Scratch {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("tmp")).unwrap();
        std::fs::create_dir(root.path().join(HELPER_APP_NAME)).unwrap();
        Self { root, signalled: Arc::default() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn launch(&self, body: &str) -> HelperLaunch {
        let open = self.path("open");
        let script = format!(
            "#!/bin/sh\nSCRATCH='{}'\ntouch \"$SCRATCH/launched\"\nREQUEST=\"$6\"\nRESPONSE=\"$8\"\nPROCESS=\"${{10}}\"\nCANCELLATION=\"${{12}}\"\n{body}\n",
            self.root.path().display()
        );
        std::fs::write(&open, script).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o700)).unwrap();
        HelperLaunch {
            open_program: open,
            helper_app: self.path(HELPER_APP_NAME),
            temp_dir: self.path("tmp"),
            env: helper_environment(|name| (name == "HOME").then(|| "/Users/ada".to_owned())),
        }
    }

    /// A runner whose recorded PID runs `executable`.
    fn helper_over(
        &self,
        body: &str,
        executable: impl Fn(u32) -> Option<String> + Send + Sync + 'static,
    ) -> FoundationModelsHelper {
        let processes = FakeProcesses { executable: Box::new(executable), signalled: Arc::clone(&self.signalled) };
        FoundationModelsHelper::with_processes(self.launch(body), Arc::new(processes))
    }

    fn helper(&self, body: &str) -> FoundationModelsHelper {
        let executable = self.helper_executable();
        self.helper_over(body, move |_| Some(executable.clone()))
    }

    fn helper_executable(&self) -> String {
        self.path(HELPER_APP_NAME).join("Contents/MacOS/Aiden Foundation Models Helper").display().to_string()
    }

    fn exchange_folders(&self) -> usize {
        std::fs::read_dir(self.path("tmp")).unwrap().count()
    }

    fn signalled(&self) -> Vec<u32> {
        self.signalled.lock().unwrap().clone()
    }
}

/// Waits for a file the script writes.
fn wait_for(path: &Path) {
    let (_never, tick) = channel::<()>();
    for _ in 0..1_000 {
        if path.exists() {
            return;
        }
        tick.recv_timeout(Duration::from_millis(10)).unwrap_err();
    }
    panic!("{} never appeared", path.display());
}

fn code(helper: &FoundationModelsHelper, timeout: Duration) -> String {
    helper.run(HelperRequest::Availability, timeout, None).unwrap_err().code
}

#[test]
fn asks_the_helper_through_private_files_and_a_minimal_environment() {
    let scratch = Scratch::new();
    let helper = scratch.helper(&format!(
        r#"printf '%s\n' "$@" > "$SCRATCH/args"
/usr/bin/env > "$SCRATCH/env"
ls -ld "$(dirname "$REQUEST")" "$REQUEST" | cut -c1-10 > "$SCRATCH/modes"
cp "$REQUEST" "$SCRATCH/request"
{READY}"#
    ));
    let answer = helper.run(HelperRequest::GenerateTitle("Plan \"Rome\""), LONG, None).unwrap().unwrap();
    assert_eq!(answer.state, Some(Availability::Ready));

    let read = |name: &str| std::fs::read_to_string(scratch.path(name)).unwrap();
    let args = read("args");
    let args: Vec<&str> = args.lines().collect();
    let folder = Path::new(args[5]).parent().unwrap().display().to_string();
    assert!(folder.contains("/tmp/aiden-foundation-models-"), "{folder}");
    assert_eq!(
        args,
        [
            "-W",
            "-n",
            scratch.path(HELPER_APP_NAME).to_str().unwrap(),
            "--args",
            "--request-file",
            &format!("{folder}/request.json"),
            "--response-file",
            &format!("{folder}/response.json"),
            "--process-file",
            &format!("{folder}/process-id"),
            "--cancellation-file",
            &format!("{folder}/cancelled"),
        ]
    );
    assert_eq!(read("request"), r#"{"version":1,"method":"generateTitle","prompt":"Plan \"Rome\""}"#);
    assert_eq!(read("modes"), "drwx------\n-rw-------\n");
    let env = read("env");
    // The shell adds PWD, SHLVL and _ itself.
    let mut given: Vec<&str> =
        env.lines().filter(|line| !["PWD=", "SHLVL=", "_="].iter().any(|own| line.starts_with(own))).collect();
    given.sort_unstable();
    assert_eq!(given, ["HOME=/Users/ada", "PATH=/usr/bin:/bin:/usr/sbin:/sbin"]);
    assert_eq!(scratch.exchange_folders(), 0, "the exchange folder must go with the request");
}

#[test]
fn a_bad_answer_fails_the_request_and_leaves_no_files() {
    let too_long = r#"head -c 70000 /dev/zero > "$RESPONSE""#;
    for (body, expected) in [
        ("exit 3", "helper_failed"),
        ("exit 0", "helper_failed"),
        (r#"printf 'not json' > "$RESPONSE""#, "invalid_response"),
        (too_long, "output_too_large"),
        (&format!("head -c 70000 /dev/zero\n{WAITS}"), "output_too_large"),
        (&format!("head -c 9000 /dev/zero >&2\n{WAITS}"), "output_too_large"),
    ] {
        let scratch = Scratch::new();
        assert_eq!(code(&scratch.helper(body), LONG), expected, "{body}");
        assert_eq!(scratch.exchange_folders(), 0, "{body}");
    }
}

#[test]
fn output_within_the_limits_is_ignored() {
    let scratch = Scratch::new();
    let helper = scratch.helper(&format!("head -c 65536 /dev/zero\nhead -c 8192 /dev/zero >&2\n{READY}"));
    assert!(helper.run(HelperRequest::Availability, LONG, None).is_ok());
}

#[test]
fn a_missing_helper_is_an_unavailable_connection_and_launches_nothing() {
    let scratch = Scratch::new();
    let mut launch = scratch.launch(READY);
    launch.helper_app = scratch.path("Missing.app");
    let helper = FoundationModelsHelper::new(launch);
    let host =
        HostSystem { platform: "darwin".to_owned(), arch: "arm64".to_owned(), system_version: "26.1".to_owned() };
    let connection = FoundationModels::new(host, Arc::new(|| 0.0), helper.requests());
    let status = connection.status(false).unwrap();
    assert_eq!((status.state.as_str(), status.retryable), ("helper_unavailable", false));
    assert_eq!(status.detail, "The native helper is not included in this build.");
    assert!(!scratch.path("launched").exists());

    let mut launch = scratch.launch(READY);
    launch.open_program = scratch.path("no-open");
    assert_eq!(code(&FoundationModelsHelper::new(launch), LONG), "helper_missing");
}

#[test]
fn an_oversized_request_is_refused_before_anything_starts() {
    let scratch = Scratch::new();
    let helper = scratch.helper(READY);
    let error = helper.run(HelperRequest::GenerateTitle(&"a".repeat(20_000)), LONG, None).unwrap_err();
    assert_eq!(error.code, "invalid_request");
    assert!(!scratch.path("launched").exists());
}

#[test]
fn a_timeout_leaves_the_cancellation_file_and_stops_the_helper_and_open() {
    let scratch = Scratch::new();
    let helper =
        scratch.helper(&format!("trap 'test -f \"$CANCELLATION\" && touch \"$SCRATCH/told\"; exit 0' TERM\n{WAITS}"));
    let error = helper.run(HelperRequest::Availability, Duration::from_secs(1), None).unwrap_err();
    assert_eq!((error.code.as_str(), error.retryable), ("timeout", true));
    assert!(scratch.path("told").exists(), "the cancellation file was not there when `open` was ended");
    assert!(helper.settle_stops(Duration::from_secs(5)));
    assert_eq!(scratch.signalled(), [4242]);
    assert_eq!(scratch.exchange_folders(), 0);
}

#[test]
fn a_recorded_pid_that_now_runs_something_else_is_never_signalled() {
    let scratch = Scratch::new();
    let helper = scratch.helper_over(WAITS, |_| Some("/usr/bin/vim".to_owned()));
    assert_eq!(code(&helper, Duration::from_secs(1)), "timeout");
    assert!(helper.settle_stops(Duration::from_secs(5)));
    assert!(scratch.signalled().is_empty());
}

#[test]
fn a_stop_is_answered_even_when_open_will_not_end() {
    let scratch = Scratch::new();
    let helper = scratch.helper(&format!("trap '' TERM\n{WAITS}"));
    assert_eq!(code(&helper, Duration::from_millis(300)), "timeout");
    assert_eq!(scratch.exchange_folders(), 0);
}

#[test]
fn an_aborted_title_is_cancelled() {
    let scratch = Scratch::new();
    let helper = scratch.helper(WAITS);
    let abort = AbortHandle::default();
    let running = {
        let (helper, abort) = (helper.clone(), abort.clone());
        std::thread::spawn(move || helper.run(HelperRequest::GenerateTitle("Rome"), LONG, Some(&abort)))
    };
    wait_for(&scratch.path("running"));
    abort.abort();
    assert_eq!(running.join().unwrap().unwrap_err().code, "cancelled");
    assert!(helper.settle_stops(Duration::from_secs(5)));
    assert_eq!(scratch.signalled(), [4242]);

    std::fs::remove_file(scratch.path("launched")).unwrap();
    let error = helper.run(HelperRequest::GenerateTitle("Rome"), LONG, Some(&abort)).unwrap_err();
    assert_eq!(error.code, "cancelled");
    assert!(!scratch.path("launched").exists(), "an already aborted title must not launch the helper");
}

#[test]
fn disposing_cancels_the_running_request_and_refuses_later_ones() {
    let scratch = Scratch::new();
    let (finish_lookup, lookup): (_, Receiver<()>) = channel();
    let (lookup, executable, looked_up) =
        (Mutex::new(lookup), scratch.helper_executable(), Arc::new(AtomicBool::new(false)));
    let seen = Arc::clone(&looked_up);
    // `open` ignores SIGTERM, so only the disposal itself can end the request.
    let helper = scratch.helper_over(&format!("trap '' TERM\n{WAITS}"), move |_| {
        lookup.lock().unwrap().recv().ok();
        seen.store(true, SeqCst);
        Some(executable.clone())
    });
    let (answered, answer) = channel();
    {
        let helper = helper.clone();
        std::thread::spawn(move || answered.send(helper.run(HelperRequest::Availability, LONG, None)));
    }
    wait_for(&scratch.path("running"));
    helper.dispose();
    assert_eq!(scratch.exchange_folders(), 0);
    assert_eq!(answer.recv_timeout(Duration::from_secs(10)).unwrap().unwrap_err().code, "cancelled");

    // Quitting waits for the PID's owner to be looked up, but not past its budget.
    assert!(!helper.settle_stops(Duration::from_millis(20)));
    assert!(!looked_up.load(SeqCst) && scratch.signalled().is_empty());
    finish_lookup.send(()).unwrap();
    assert!(helper.settle_stops(Duration::from_secs(5)));
    assert_eq!(scratch.signalled(), [4242]);

    std::fs::remove_file(scratch.path("launched")).unwrap();
    assert_eq!(code(&helper, LONG), "cancelled");
    assert!(!scratch.path("launched").exists(), "no helper may launch once the connection is disposed");
}

#[test]
fn the_system_lookup_names_a_running_process_and_ends_it() {
    let processes = SystemHelperProcesses { env: helper_environment(|_| None) };
    let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let executable = processes.executable(child.id()).unwrap();
    assert!(executable.ends_with("sleep"), "{executable}");
    assert!(processes.terminate(child.id()));
    assert!(!child.wait().unwrap().success());
    assert_eq!(processes.executable(child.id()), None);
}

#[test]
fn the_helper_sits_in_the_app_bundle_or_the_native_build_folder() {
    let resources = Path::new("/Applications/Aiden.app/Contents/Resources");
    let checkout = Path::new("/src/aiden");
    assert_eq!(
        helper_app_path(true, resources, checkout),
        Path::new("/Applications/Aiden.app/Contents/Helpers/Aiden Foundation Models Helper.app")
    );
    assert_eq!(
        helper_app_path(false, resources, checkout),
        Path::new("/src/aiden/build/native/Aiden Foundation Models Helper.app")
    );
}
