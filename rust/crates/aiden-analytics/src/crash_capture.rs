//! The local crash-dump writer behind Settings → About → Crash capture.
//!
//! TS starts Electron's Crashpad (`crashReporter.start({ uploadToServer: false, ... })`). This
//! build has no native crash handler, so a process-wide panic hook writes the dump instead: while a
//! [`CrashCapture`] is held, every Rust panic on any thread leaves one bounded, private `.dmp`
//! record (JSON text: time, process, thread, panic message and location, backtrace) in the
//! profile's Crashpad directory, where the status, retention, export and delete code in
//! [`crate::diagnostic_support`] finds it. Nothing is logged or sent.
//!
//! What it cannot see: a death that is not a Rust panic (`SIGKILL`, `SIGSEGV`, stack overflow,
//! `abort`). A panic that the app catches and survives is recorded too, because the hook runs
//! before anyone can know whether it will be caught.

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};

use aiden_core::Clock as _;
use aiden_json::{Object, Value};

use crate::diagnostic_contract::iso_from_ms;
use crate::diagnostic_journal::{JournalError, JournalProfile};
use crate::diagnostic_support::{MAX_CRASH_DUMP_BYTES, create_private_directory, prune_expired_diagnostic_crash_dumps};

/// The record's `format`.
pub const CRASH_DUMP_FORMAT: &str = "aiden-panic-dump";
const CRASH_DUMP_VERSION: i64 = 1;
/// JSON escaping can grow text six times, so these keep a whole record under
/// [`MAX_CRASH_DUMP_BYTES`].
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_BACKTRACE_BYTES: usize = 1024 * 1024;
const MAX_LABEL_BYTES: usize = 4 * 1024;
const TEMPORARY_PREFIX: &str = ".aiden-panic-";
const TEMPORARY_SUFFIX: &str = ".tmp";

static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static TARGETS: Mutex<Vec<Arc<CrashTarget>>> = Mutex::new(Vec::new());
static INSTALL_HOOK: Once = Once::new();

/// Where dumps go and what each one says about the app (`globalExtra`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashTarget {
    /// The profile's Crashpad directory.
    pub dumps_path: PathBuf,
    pub app_version: String,
    pub runtime_profile: JournalProfile,
}

/// One panic, as the hook reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrashRecord {
    pub message: String,
    /// `file:line:column`.
    pub location: Option<String>,
    pub thread: Option<String>,
    pub backtrace: String,
}

/// Capture is on while this is held; dropping it (the app quitting) turns it off.
#[derive(Debug)]
pub struct CrashCapture {
    target: Arc<CrashTarget>,
}

impl CrashCapture {
    /// Check that a dump can be written, then start recording panics. An error means capture is
    /// not on.
    pub fn start(target: CrashTarget) -> Result<Self, JournalError> {
        if std::thread::panicking() {
            // The standard library refuses to change the hook here, by panicking again.
            return Err(JournalError::UnusablePath("Crash capture cannot start during a panic.".to_owned()));
        }
        create_private_directory(&target.dumps_path)?;
        let probe = target.dumps_path.join(temporary_name(&next_stem(now_ms())));
        let written = create_private_file(&probe).map(drop);
        drop(std::fs::remove_file(&probe));
        written?;
        INSTALL_HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                record_panic(info);
                previous(info);
            }));
        });
        let target = Arc::new(target);
        targets().push(Arc::clone(&target));
        Ok(Self { target })
    }
}

impl Drop for CrashCapture {
    fn drop(&mut self) {
        targets().retain(|target| !Arc::ptr_eq(target, &self.target));
    }
}

fn targets() -> MutexGuard<'static, Vec<Arc<CrashTarget>>> {
    TARGETS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    aiden_core::SystemClock::new().now_ms()
}

/// The hook's half. A second panic in here would abort the process, so every failure is dropped
/// and the previous hook still runs.
fn record_panic(info: &PanicHookInfo<'_>) {
    drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let active = targets().clone();
        if active.is_empty() {
            return;
        }
        let mut backtrace = BoundedText::new(MAX_BACKTRACE_BYTES);
        let _ignored = write!(backtrace, "{}", Backtrace::force_capture());
        let record = CrashRecord {
            message: bounded(info.payload_as_str().unwrap_or("The panic carried no text."), MAX_MESSAGE_BYTES),
            location: info.location().map(ToString::to_string),
            thread: std::thread::current().name().map(str::to_owned),
            backtrace: backtrace.text,
        };
        for target in active {
            drop(write_crash_dump(&target, &record));
        }
    })));
}

/// Write one dump (0600, complete or absent), then keep only the newest three of the last seven
/// days.
pub fn write_crash_dump(target: &CrashTarget, record: &CrashRecord) -> Result<PathBuf, JournalError> {
    create_private_directory(&target.dumps_path)?;
    let at_ms = now_ms();
    let contents = dump_text(target, record, at_ms);
    if contents.len() as u64 > MAX_CRASH_DUMP_BYTES {
        return Err(JournalError::UnusablePath("A crash dump exceeds its budget.".to_owned()));
    }
    let stem = next_stem(at_ms);
    let destination = target.dumps_path.join(format!("{stem}.dmp"));
    let temporary = target.dumps_path.join(temporary_name(&stem));
    let written = create_private_file(&temporary).and_then(|mut file| {
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &destination)
    });
    if let Err(error) = written {
        drop(std::fs::remove_file(&temporary));
        return Err(JournalError::Io(error));
    }
    // The dump is safe; retention is tried again at the next status read or launch.
    drop(prune_expired_diagnostic_crash_dumps(&target.dumps_path));
    Ok(destination)
}

/// A dump this module had not finished writing when the process died.
pub(crate) fn is_unfinished_dump(name: &str) -> bool {
    name.starts_with(TEMPORARY_PREFIX) && name.ends_with(TEMPORARY_SUFFIX)
}

fn next_stem(at_ms: i64) -> String {
    format!("aiden-panic-{at_ms}-{}-{:06}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed))
}

fn temporary_name(stem: &str) -> String {
    format!(".{stem}{TEMPORARY_SUFFIX}")
}

fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn dump_text(target: &CrashTarget, record: &CrashRecord, at_ms: i64) -> String {
    let label = |text: &Option<String>| {
        text.as_deref().map_or(Value::Null, |text| Value::from(bounded(text, MAX_LABEL_BYTES).as_str()))
    };
    let mut dump = Object::new();
    dump.insert("format", Value::from(CRASH_DUMP_FORMAT));
    dump.insert("version", Value::from(CRASH_DUMP_VERSION));
    dump.insert("at", Value::from(iso_from_ms(at_ms).as_str()));
    dump.insert("pid", Value::from(f64::from(std::process::id())));
    dump.insert("appVersion", Value::from(bounded(&target.app_version, MAX_LABEL_BYTES).as_str()));
    dump.insert("os", Value::from(std::env::consts::OS));
    dump.insert("arch", Value::from(std::env::consts::ARCH));
    dump.insert("runtimeProfile", Value::from(target.runtime_profile.as_str()));
    dump.insert("diagnosticMode", Value::from("explicit"));
    dump.insert("thread", label(&record.thread));
    dump.insert("location", label(&record.location));
    dump.insert("message", Value::from(bounded(&record.message, MAX_MESSAGE_BYTES).as_str()));
    dump.insert("backtrace", Value::from(bounded(&record.backtrace, MAX_BACKTRACE_BYTES).as_str()));
    let mut text = aiden_json::to_string_pretty(&Value::Object(dump));
    text.push('\n');
    text
}

fn bounded(text: &str, limit: usize) -> String {
    let mut out = BoundedText::new(limit);
    let _ignored = out.write_str(text);
    out.text
}

/// Text that stops growing at its limit, on a character boundary.
struct BoundedText {
    text: String,
    limit: usize,
}

impl BoundedText {
    const fn new(limit: usize) -> Self {
        Self { text: String::new(), limit }
    }
}

impl std::fmt::Write for BoundedText {
    fn write_str(&mut self, part: &str) -> std::fmt::Result {
        let room = self.limit.saturating_sub(self.text.len());
        let kept = part.floor_char_boundary(room);
        self.text.push_str(part.get(..kept).unwrap_or_default());
        if kept < part.len() { Err(std::fmt::Error) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use aiden_testkit::TempRoot;

    use super::*;
    use crate::diagnostic_support::{
        DiagnosticModeSession, MAX_CRASH_DUMPS, SupportRoots, create_diagnostic_export, delete_all_diagnostic_data,
        diagnostic_support_status, read_diagnostic_export,
    };

    fn target(dumps_path: &Path) -> CrashTarget {
        CrashTarget {
            dumps_path: dumps_path.to_path_buf(),
            app_version: "1.2.3".to_owned(),
            runtime_profile: JournalProfile::Development,
        }
    }

    fn record(message: &str) -> CrashRecord {
        CrashRecord {
            message: message.to_owned(),
            location: Some("src/view.rs:10:5".to_owned()),
            thread: Some("main".to_owned()),
            backtrace: "0: aiden::view".to_owned(),
        }
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    fn set_age(path: &Path, age: Duration) {
        let then = Duration::from_millis(now_ms() as u64) - age;
        std::fs::File::options().write(true).open(path).unwrap().set_modified(UNIX_EPOCH + then).unwrap();
    }

    #[test]
    fn a_dump_is_private_bounded_and_readable() {
        let root = TempRoot::new();
        let dumps = root.path().join("Crashpad");
        let mut crash = record(&"\u{1}é".repeat(MAX_MESSAGE_BYTES));
        crash.backtrace = "\u{1}".repeat(MAX_BACKTRACE_BYTES * 2);
        let path = write_crash_dump(&target(&dumps), &crash).unwrap();
        let metadata = std::fs::metadata(&path).unwrap();
        assert!(metadata.len() <= MAX_CRASH_DUMP_BYTES, "{}", metadata.len());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&dumps).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let dump = aiden_json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let text = |key: &str| dump.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        assert_eq!(text("format"), "aiden-panic-dump");
        assert_eq!(text("appVersion"), "1.2.3");
        assert_eq!(text("runtimeProfile"), "development");
        assert_eq!(text("diagnosticMode"), "explicit");
        assert_eq!(text("location"), "src/view.rs:10:5");
        assert!(text("message").starts_with("\u{1}é"));
        assert!(crate::diagnostic_contract::ms_from_iso(&text("at")).is_some());
        assert_eq!(dump.get("pid").and_then(Value::as_f64), Some(f64::from(std::process::id())));
        // Nothing half-written stays beside it.
        assert_eq!(names(&dumps).len(), 1);
    }

    #[test]
    fn writing_keeps_the_newest_three_of_seven_days_and_only_touches_dumps() {
        let root = TempRoot::new();
        let dumps = root.path().join("Crashpad");
        std::fs::create_dir_all(&dumps).unwrap();
        std::fs::write(dumps.join("settings.dat"), "keep").unwrap();
        let outside = root.path().join("outside.dmp");
        std::fs::write(&outside, "keep").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, dumps.join("link.dmp")).unwrap();
        let expired = write_crash_dump(&target(&dumps), &record("expired")).unwrap();
        set_age(&expired, Duration::from_secs(8 * 24 * 60 * 60));
        // Cut off by the process's death an hour ago, and one another thread is still writing.
        let cut_off = dumps.join(temporary_name("aiden-panic-1-1-000000"));
        let in_progress = dumps.join(temporary_name("aiden-panic-2-1-000000"));
        std::fs::write(&cut_off, "{").unwrap();
        std::fs::write(&in_progress, "{").unwrap();
        set_age(&cut_off, Duration::from_secs(60 * 60));

        let written: Vec<PathBuf> =
            (0..5).map(|index| write_crash_dump(&target(&dumps), &record(&index.to_string())).unwrap()).collect();

        assert!(!expired.exists() && !cut_off.exists());
        assert!(in_progress.exists());
        let kept: Vec<bool> = written.iter().map(|path| path.exists()).collect();
        assert_eq!(kept, [false, false, true, true, true], "the newest {MAX_CRASH_DUMPS} stay");
        assert_eq!(std::fs::read_to_string(dumps.join("settings.dat")).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        #[cfg(unix)]
        assert!(std::fs::symlink_metadata(dumps.join("link.dmp")).is_ok());
    }

    #[test]
    fn capture_that_cannot_write_is_not_reported_as_on() {
        let root = TempRoot::new();
        let blocked = root.path().join("Crashpad");
        std::fs::write(&blocked, "not a directory").unwrap();
        let session = DiagnosticModeSession::new();
        assert!(session.enable(|| CrashCapture::start(target(&blocked))).is_err());
        assert!(!session.status().enabled);
        // The person fixes the folder and asks again.
        std::fs::remove_file(&blocked).unwrap();
        assert!(session.enable(|| CrashCapture::start(target(&blocked))).unwrap().enabled);
        assert!(names(&blocked).is_empty(), "checking the folder leaves nothing behind");
        // A restart is a new session.
        drop(session);
        assert!(!DiagnosticModeSession::<CrashCapture>::new().status().enabled);
    }

    #[test]
    fn written_dumps_are_counted_exported_only_when_asked_and_deleted() {
        use crate::diagnostic_health::{DiagnosticHealth, HealthOptions};
        use crate::diagnostic_journal::{Journal, JournalOptions};
        use crate::diagnostic_support::ExportOptions;
        let root = TempRoot::new();
        let (logs, dumps) = (root.path().join("logs"), root.path().join("Crashpad"));
        let clock = Arc::new(aiden_core::SystemClock::new());
        let journal =
            Journal::open(JournalOptions::new(logs.join("aiden.log"), JournalProfile::Production, clock.clone()));
        let health = DiagnosticHealth::open(HealthOptions::new(logs.join("diagnostic-health.json"), clock).disabled());
        let roots = SupportRoots { logs_path: &logs, crash_dumps_path: &dumps };
        let path = write_crash_dump(&target(&dumps), &record("at /Users/jane/secret")).unwrap();
        let contents = std::fs::read(&path).unwrap();
        let count = || diagnostic_support_status(&journal, &health, &roots).unwrap().diagnostic_mode.crash_dump_count;
        assert_eq!(count(), 1);

        let export = |include_crash_dumps: bool| {
            let destination = root.path().join(format!("export-{include_crash_dumps}.json.gz"));
            let options = ExportOptions {
                destination: &destination,
                app_name: "Aiden Agent",
                app_version: "1.2.3",
                runtime_profile: JournalProfile::Production,
                now_ms: now_ms(),
                crash_dumps_path: Some(&dumps),
                include_crash_dumps,
            };
            create_diagnostic_export(&journal, &health, &logs, &options).unwrap();
            read_diagnostic_export(&destination).unwrap()
        };
        assert!(export(false).get("crashDumps").is_none());
        let bundle = export(true);
        let exported = bundle.get("crashDumps").and_then(Value::as_array).and_then(|dumps| dumps.first()).unwrap();
        let encoded = exported.get("base64").and_then(Value::as_str).unwrap();
        let decoded = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded).unwrap();
        assert_eq!(decoded, contents);

        std::fs::write(dumps.join(temporary_name("aiden-panic-1-1-000000")), "{").unwrap();
        delete_all_diagnostic_data(&journal, &health, &roots).unwrap();
        assert!(names(&dumps).is_empty(), "a half-written dump goes too");
        assert_eq!(count(), 0);
    }

    const CHILD_MARKER: &str = "crash-capture-child";

    /// The real hook changes the whole process, so it runs in a copy of this test binary whose
    /// working directory holds the marker.
    #[test]
    fn a_real_panic_is_captured_only_while_capture_is_on() {
        let root = TempRoot::new();
        std::fs::write(root.path().join(CHILD_MARKER), "").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_capture::tests::real_panic_child", "--nocapture"])
            .current_dir(root.path())
            .output()
            .unwrap();
        let log = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "{log}");
        assert_eq!(std::fs::read_to_string(root.path().join("finished")).unwrap_or_default(), "yes", "{log}");
    }

    #[test]
    fn real_panic_child() {
        if !Path::new(CHILD_MARKER).exists() {
            return;
        }
        static PREVIOUS_CALLS: AtomicU64 = AtomicU64::new(0);
        std::panic::set_hook(Box::new(|_| {
            PREVIOUS_CALLS.fetch_add(1, Ordering::SeqCst);
        }));
        let crash = |message: &'static str| {
            let worker = std::thread::Builder::new().name("crashing-worker".to_owned());
            assert!(worker.spawn(move || panic!("{message}")).unwrap().join().is_err());
        };
        let dumps = std::env::current_dir().unwrap().join("Crashpad");
        crash("before");
        assert!(names(&dumps).is_empty());

        let session = DiagnosticModeSession::new();
        session.enable(|| CrashCapture::start(target(&dumps))).unwrap();
        crash("while on");
        let written = names(&dumps);
        assert_eq!(written.len(), 1, "{written:?}");
        let dump = aiden_json::parse(&std::fs::read_to_string(dumps.join(&written[0])).unwrap()).unwrap();
        let text = |key: &str| dump.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        assert_eq!(text("message"), "while on");
        assert_eq!(text("thread"), "crashing-worker");
        assert!(text("location").contains("crash_capture.rs:"), "{}", text("location"));
        assert!(!text("backtrace").is_empty());

        // A folder that stopped working costs the dump, never the previous hook.
        std::fs::remove_dir_all(&dumps).unwrap();
        std::fs::write(&dumps, "").unwrap();
        crash("unwritable");
        std::fs::remove_file(&dumps).unwrap();

        drop(session);
        crash("after");
        assert!(names(&dumps).is_empty());
        assert_eq!(PREVIOUS_CALLS.load(Ordering::SeqCst), 4, "the previous hook saw every panic");
        std::fs::write("finished", "yes").unwrap();
    }
}
