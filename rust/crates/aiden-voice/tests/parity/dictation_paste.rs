//! port-of: main/services/dictation-paste.test.ts

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use aiden_voice::paste::{
    ATOMIC_PASTE_SCRIPT, CHECK_FIELD_MESSAGE, DictationCopiedReason, KEYSTROKE_SENT_MARKER, OsascriptError,
    PasteDeliveryResult, PasteDeps, PasteOutcome, PasteTransactionError, SecureInputPrefetch, detect_mac_secure_input,
    paste_transcript, run_atomic_mac_paste,
};
#[cfg(target_os = "macos")]
use aiden_voice::paste::{PASTE_SCRIPT_HANDLERS, SECURE_INPUT_PROBE_SCRIPT};

struct FakePasteDeps {
    clipboard: String,
    clipboard_untouched: bool,
    pasted_text: String,
    accessibility_trusted: bool,
    secure_input_result: Result<bool, String>,
    secure_input_probes: usize,
    paste_attempts: usize,
    paste_handler: Box<dyn FnMut(&str) -> Result<bool, PasteTransactionError>>,
    clipboard_writes: Vec<String>,
    logs: Vec<String>,
}

impl FakePasteDeps {
    fn new() -> Self {
        Self {
            clipboard: "<image+files>".into(),
            clipboard_untouched: true,
            pasted_text: String::new(),
            accessibility_trusted: true,
            secure_input_result: Ok(false),
            secure_input_probes: 0,
            paste_attempts: 0,
            paste_handler: Box::new(|_| Ok(true)),
            clipboard_writes: Vec::new(),
            logs: Vec::new(),
        }
    }
}

impl PasteDeps for FakePasteDeps {
    fn write_clipboard(&mut self, text: &str) {
        self.clipboard_untouched = false;
        self.clipboard = text.to_owned();
        self.clipboard_writes.push(text.to_owned());
    }
    fn is_accessibility_trusted(&self) -> bool {
        self.accessibility_trusted
    }
    fn is_secure_input_active(&mut self) -> Result<bool, String> {
        self.secure_input_probes += 1;
        self.secure_input_result.clone()
    }
    fn paste_with_preserved_clipboard(&mut self, text: &str) -> Result<bool, PasteTransactionError> {
        self.paste_attempts += 1;
        let res = (self.paste_handler)(text);
        if matches!(res, Ok(true)) {
            self.pasted_text = text.to_owned();
        }
        res
    }
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

/// ts: native paste transaction preserves all pasteboard representations and rechecks focus
#[test]
fn native_paste_transaction_preserves_pasteboard_and_rechecks_focus() {
    assert!(ATOMIC_PASTE_SCRIPT.contains("the clipboard as record"));
    assert!(ATOMIC_PASTE_SCRIPT.contains("unix id of currentProcess"));
    assert!(ATOMIC_PASTE_SCRIPT.contains("currentElement is not targetElement"));
    assert!(ATOMIC_PASTE_SCRIPT.contains("clipboard as text"));
    assert!(ATOMIC_PASTE_SCRIPT.contains("transcriptText"));
    assert!(ATOMIC_PASTE_SCRIPT.contains("quietWindow"));
    assert!(ATOMIC_PASTE_SCRIPT.contains("is not transcriptText then return \"pasted\""));
    assert!(ATOMIC_PASTE_SCRIPT.contains("set the clipboard to previousClipboard"));
}

/// ts: the delivery verdict counts only new, case-exact copies of the transcript
#[test]
#[cfg(target_os = "macos")]
fn delivery_verdict_counts_only_new_case_exact_copies() {
    let verdict = |field_value: &str, transcript: &str, prior_count: usize| -> String {
        let script = format!(
            "{PASTE_SCRIPT_HANDLERS}\n\non run argv\nreturn my deliveryVerdict(item 1 of argv, item 2 of argv, (item 3 of argv) as integer)\nend run"
        );
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script, "--", field_value, transcript, &prior_count.to_string()])
            .output()
            .unwrap();
        assert!(out.status.success(), "osascript failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    assert_eq!(verdict("$ yes", "yes", 1), "unconfirmed");
    assert_eq!(verdict("yes and yes", "yes", 1), "confirmed");
    assert_eq!(verdict("first line", "first line", 0), "confirmed");
    assert_eq!(verdict("Hello World", "hello world", 0), "unconfirmed");
    assert_eq!(verdict("", "hello world", 0), "unconfirmed");
    assert_eq!(verdict("hello world", "hello world", 1), "unconfirmed");
}

/// ts: native paste transaction is valid AppleScript
#[test]
#[cfg(target_os = "macos")]
fn native_paste_transaction_is_valid_applescript() {
    let dir = tempfile::Builder::new().prefix("aiden-dictation-script-").tempdir().unwrap();
    let out_path = dir.path().join("paste.scpt");
    let out = std::process::Command::new("/usr/bin/osacompile")
        .args(["-o", out_path.to_str().unwrap(), "-e", ATOMIC_PASTE_SCRIPT])
        .output()
        .unwrap();
    assert!(out.status.success(), "osacompile failed: {}", String::from_utf8_lossy(&out.stderr));
}

/// ts: successful delivery delegates one atomic paste without flattening the clipboard
#[test]
fn successful_delivery_delegates_one_atomic_paste_without_flattening_clipboard() {
    let mut deps = FakePasteDeps::new();
    assert_eq!(
        paste_transcript("hello world", &mut deps),
        PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }
    );
    assert_eq!(deps.pasted_text, "hello world");
    assert!(deps.clipboard_untouched);
}

/// ts: without accessibility access the transcript is copied and paste is not attempted
#[test]
fn without_accessibility_access_transcript_is_copied_and_paste_not_attempted() {
    let mut deps = FakePasteDeps::new();
    deps.accessibility_trusted = false;
    assert_eq!(
        paste_transcript("hello world", &mut deps),
        PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::AccessibilityRequired),
            message: Some("Copied — allow Accessibility to paste automatically.".into()),
        }
    );
    assert_eq!(deps.clipboard, "hello world");
    assert_eq!(deps.paste_attempts, 0);
}

/// ts: focus changes degrade to the clipboard result returned by the native transaction
#[test]
fn focus_changes_degrade_to_clipboard_result_returned_by_native_transaction() {
    let mut deps = FakePasteDeps::new();
    deps.paste_handler = Box::new(|_| Ok(false));
    assert_eq!(
        paste_transcript("hello world", &mut deps),
        PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::PasteUnavailable),
            message: Some(CHECK_FIELD_MESSAGE.into()),
        }
    );
}

/// ts: an unconfirmed paste never tells the user to insert the transcript again
#[test]
fn unconfirmed_paste_never_tells_user_to_insert_transcript_again() {
    let mut deps = FakePasteDeps::new();
    deps.paste_handler = Box::new(|_| Ok(false));
    let result = paste_transcript("Smart quotes may transform this text", &mut deps);
    assert_eq!(deps.paste_attempts, 1);
    assert_eq!(result.outcome, PasteOutcome::Copied);
    let msg = result.message.unwrap();
    assert_eq!(msg, CHECK_FIELD_MESSAGE);
    let lower = msg.to_lowercase();
    assert!(!lower.contains("press") && !msg.contains("⌘V") && !lower.contains("couldn"));
}

/// ts: paste failures leave the transcript on the clipboard instead of throwing
#[test]
fn paste_failures_leave_transcript_on_clipboard_instead_of_throwing() {
    let mut deps = FakePasteDeps::new();
    deps.paste_handler = Box::new(|_| Err(PasteTransactionError::Other("osascript failed".into())));
    assert_eq!(
        paste_transcript("hello world", &mut deps),
        PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::PasteUnavailable),
            message: Some(CHECK_FIELD_MESSAGE.into()),
        }
    );
    assert_eq!(deps.clipboard, "hello world");
}

/// ts: a transaction killed after ⌘V never puts the previous clipboard back, whatever the field shows
#[test]
fn transaction_killed_after_cmd_v_never_puts_previous_clipboard_back() {
    let simulated_clipboard = Rc::new(RefCell::new("hunter2 (a password the person copied)".to_owned()));
    let clip_c = Rc::clone(&simulated_clipboard);
    let mut deps = FakePasteDeps::new();
    deps.paste_handler = Box::new(move |text| {
        run_atomic_mac_paste(text, |_, _| {
            *clip_c.borrow_mut() = text.to_owned();
            Err(OsascriptError {
                message: "Command failed: osascript".into(),
                stderr: format!("{KEYSTROKE_SENT_MARKER}\n"),
            })
        })
    });
    assert_eq!(
        paste_transcript("hello world", &mut deps),
        PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::PasteUnavailable),
            message: Some(CHECK_FIELD_MESSAGE.into()),
        }
    );
    assert_eq!(*simulated_clipboard.borrow(), "hello world");
    assert!(deps.clipboard_writes.is_empty());
}

/// ts: a transaction killed before sending ⌘V still leaves the transcript on the clipboard
#[test]
fn transaction_killed_before_sending_cmd_v_still_leaves_transcript_on_clipboard() {
    let mut deps = FakePasteDeps::new();
    deps.paste_handler = Box::new(|text| {
        run_atomic_mac_paste(text, |_, _| {
            Err(OsascriptError { message: "Command failed: osascript".into(), stderr: String::new() })
        })
    });
    let result = paste_transcript("hello world", &mut deps);
    assert_eq!(result.outcome, PasteOutcome::Copied);
    assert_eq!(deps.clipboard, "hello world");
    let raw = run_atomic_mac_paste("x", |_, _| {
        Err(OsascriptError { message: "Command failed: osascript".into(), stderr: String::new() })
    });
    assert!(matches!(raw, Err(PasteTransactionError::Other(_))));
}

/// ts: active Secure Input keeps the transcript on the clipboard without sending a keystroke
#[test]
fn active_secure_input_keeps_transcript_on_clipboard_without_sending_keystroke() {
    let mut deps = FakePasteDeps::new();
    deps.secure_input_result = Ok(true);
    let result = paste_transcript("my secret note", &mut deps);
    assert_eq!(result.outcome, PasteOutcome::Copied);
    assert_eq!(result.reason, Some(DictationCopiedReason::SecureInput));
    assert!(result.message.unwrap().contains("⌘V"));
    assert_eq!(deps.clipboard, "my secret note");
    assert_eq!(deps.paste_attempts, 0);
}

/// ts: missing Accessibility access takes precedence over Secure Input detection
#[test]
fn missing_accessibility_access_takes_precedence_over_secure_input_detection() {
    let mut deps = FakePasteDeps::new();
    deps.accessibility_trusted = false;
    deps.secure_input_result = Ok(true);
    let result = paste_transcript("hello world", &mut deps);
    assert_eq!(result.reason, Some(DictationCopiedReason::AccessibilityRequired));
    assert_eq!(deps.secure_input_probes, 0);
}

/// ts: a failed Secure Input probe preserves the transcript without attempting paste
#[test]
fn failed_secure_input_probe_preserves_transcript_without_attempting_paste() {
    let mut deps = FakePasteDeps::new();
    deps.secure_input_result = Err("osascript timed out".into());
    assert_eq!(paste_transcript("hello world", &mut deps).outcome, PasteOutcome::Copied);
    assert!(deps.pasted_text.is_empty());
    assert_eq!(deps.clipboard, "hello world");
    assert_eq!(deps.logs.len(), 1);
}

/// ts: Secure Input detection maps probe output and rejects unrecognized output
#[test]
fn secure_input_detection_maps_probe_output_and_rejects_unrecognized_output() {
    assert_eq!(detect_mac_secure_input(|_| Ok("secure\n".into())).unwrap(), true);
    assert_eq!(detect_mac_secure_input(|_| Ok("clear\n".into())).unwrap(), false);
    assert!(detect_mac_secure_input(|_| Ok("execution error: -2700\n".into())).is_err());
    assert!(detect_mac_secure_input(|_| Err("spawn failed".into())).is_err());
}

/// ts: Secure Input probe runs against the documented Carbon API
#[test]
#[cfg(target_os = "macos")]
fn secure_input_probe_runs_against_documented_carbon_api() {
    let out = aiden_voice::paste::run_jxa(SECURE_INPUT_PROBE_SCRIPT).unwrap();
    assert!(out == "secure" || out == "clear", "unexpected output: {out}");
}

/// ts: documented Secure Input probe follows a process-owned enable/disable cycle
#[test]
#[cfg(target_os = "macos")]
fn documented_secure_input_probe_follows_process_owned_enable_disable_cycle() {
    let script = r#"ObjC.import("Carbon");
var before = Boolean($.IsSecureEventInputEnabled());
var status = $.EnableSecureEventInput();
if (status !== 0) throw new Error("Could not enable Secure Input for test");
var enabled;
try { enabled = Boolean($.IsSecureEventInputEnabled()); }
finally { $.DisableSecureEventInput(); }
JSON.stringify({before: before, enabled: enabled, after: Boolean($.IsSecureEventInputEnabled())});"#;
    let out = aiden_voice::paste::run_jxa(script).unwrap();
    let state: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(state["enabled"], true);
    assert_eq!(state["after"], state["before"]);
}

/// ts: a Secure Input probe started at stop answers the paste that follows
#[test]
fn secure_input_probe_started_at_stop_answers_paste_that_follows() {
    let clock = Rc::new(Cell::new(0u64));
    let probes = Rc::new(Cell::new(0usize));
    let answers = Rc::new(RefCell::new(VecDeque::from([true])));
    let c = Rc::clone(&clock);
    let p = Rc::clone(&probes);
    let a = Rc::clone(&answers);
    let mut prefetch = SecureInputPrefetch::new(
        move || {
            p.set(p.get() + 1);
            Ok(a.borrow_mut().pop_front().unwrap_or(false))
        },
        move || c.get(),
        1_000,
    );
    prefetch.prefetch();
    clock.set(300);
    prefetch.prefetch();
    assert!(prefetch.is_secure_input_active().unwrap());
    assert_eq!(probes.get(), 1);
}

/// ts: a stale or already used probe is never trusted for a paste
#[test]
fn stale_or_already_used_probe_is_never_trusted_for_paste() {
    let clock = Rc::new(Cell::new(0u64));
    let probes = Rc::new(Cell::new(0usize));
    let answers = Rc::new(RefCell::new(VecDeque::from([false, true, false])));
    let c = Rc::clone(&clock);
    let p = Rc::clone(&probes);
    let a = Rc::clone(&answers);
    let mut prefetch = SecureInputPrefetch::new(
        move || {
            p.set(p.get() + 1);
            Ok(a.borrow_mut().pop_front().unwrap_or(false))
        },
        move || c.get(),
        1_000,
    );
    prefetch.prefetch();
    clock.set(1_001);
    assert!(prefetch.is_secure_input_active().unwrap());
    assert_eq!(probes.get(), 2);
    assert!(!prefetch.is_secure_input_active().unwrap());
    assert_eq!(probes.get(), 3);
}

/// ts: a failed prefetched probe still keeps the transcript on the clipboard
#[test]
fn failed_prefetched_probe_still_keeps_transcript_on_clipboard() {
    let mut prefetch = SecureInputPrefetch::new(|| Err("osascript timed out".into()), || 0, 1_500);
    prefetch.prefetch();
    let mut deps = FakePasteDeps::new();
    deps.secure_input_result = prefetch.is_secure_input_active();
    let result = paste_transcript("hello", &mut deps);
    assert_eq!(result.outcome, PasteOutcome::Copied);
    assert_eq!(deps.clipboard, "hello");
}
