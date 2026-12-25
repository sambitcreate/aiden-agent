//! macOS dictation auto-paste (`main/services/dictation-paste.ts`):
//! atomic AppleScript paste transaction, Secure Input detection & prefetch,
//! and clipboard-preserving delivery with fallback.

use std::collections::BTreeMap;

/// Delivery outcome of pasting a finished dictation transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    /// Pasted into the focused field.
    Pasted,
    /// Left on the clipboard instead.
    Copied,
}

/// Reason a dictation was copied instead of pasted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationCopiedReason {
    /// macOS Accessibility permission is not granted.
    AccessibilityRequired,
    /// macOS Secure Event Input is active.
    SecureInput,
    /// Auto-paste could not confirm or failed.
    PasteUnavailable,
}

/// Result of attempting to paste a finished dictation transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteDeliveryResult {
    /// Pasted or copied.
    pub outcome: PasteOutcome,
    /// Present when copied.
    pub reason: Option<DictationCopiedReason>,
    /// User-facing status banner message when copied.
    pub message: Option<String>,
}

/// Banner shown when Secure Input is active or its probe failed.
pub const SECURE_INPUT_COPIED_MESSAGE: &str = "Transcript copied — press ⌘V to paste.";
/// Banner shown when paste could not be confirmed.
pub const CHECK_FIELD_MESSAGE: &str = "Check the field — transcript copied.";
/// Marker logged to stderr right after ⌘V is sent.
pub const KEYSTROKE_SENT_MARKER: &str = "aiden-paste:keystroke-sent";
/// Maximum age of a prefetched Secure Input probe (ms).
pub const SECURE_INPUT_PROBE_MAX_AGE_MS: u64 = 1_500;

/// AppleScript helper handlers shared by the paste transaction.
pub const PASTE_SCRIPT_HANDLERS: &str = r#"on countOccurrences(haystack, needle)
	if haystack is "" or needle is "" then return 0
	set savedDelimiters to AppleScript's text item delimiters
	considering case
		set AppleScript's text item delimiters to needle
		set itemCount to count of text items of haystack
	end considering
	set AppleScript's text item delimiters to savedDelimiters
	return itemCount - 1
end countOccurrences

on deliveryVerdict(fieldValue, transcriptText, originalCount)
	if (my countOccurrences(fieldValue, transcriptText)) is greater than originalCount then return "confirmed"
	return "unconfirmed"
end deliveryVerdict"#;

/// Full atomic macOS paste AppleScript transaction.
pub const ATOMIC_PASTE_SCRIPT: &str = r#"on countOccurrences(haystack, needle)
	if haystack is "" or needle is "" then return 0
	set savedDelimiters to AppleScript's text item delimiters
	considering case
		set AppleScript's text item delimiters to needle
		set itemCount to count of text items of haystack
	end considering
	set AppleScript's text item delimiters to savedDelimiters
	return itemCount - 1
end countOccurrences

on deliveryVerdict(fieldValue, transcriptText, originalCount)
	if (my countOccurrences(fieldValue, transcriptText)) is greater than originalCount then return "confirmed"
	return "unconfirmed"
end deliveryVerdict

on run argv
	set transcriptText to item 1 of argv
	set previousClipboard to the clipboard as record
	set originalValue to missing value
	tell application "System Events"
		try
			set targetProcess to first process whose frontmost is true
			set targetPid to unix id of targetProcess
			set targetElement to value of attribute "AXFocusedUIElement" of targetProcess
			set targetRole to role of targetElement as text
			try
				set originalValue to value of attribute "AXValue" of targetElement as text
			end try
		on error
			set the clipboard to transcriptText
			return "copied"
		end try
	end tell
	if targetRole is not in {"AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"} then
		set the clipboard to transcriptText
		return "copied"
	end if
	set originalCount to "unknown"
	if originalValue is not missing value then set originalCount to my countOccurrences(originalValue, transcriptText)
	delay 0.08
	tell application "System Events"
		try
			set currentProcess to first process whose frontmost is true
			set currentElement to value of attribute "AXFocusedUIElement" of currentProcess
			if (unix id of currentProcess) is not targetPid or currentElement is not targetElement then
				set the clipboard to transcriptText
				return "copied"
			end if
			set currentRole to role of currentElement as text
			if currentRole is not in {"AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"} then
				set the clipboard to transcriptText
				return "copied"
			end if
	set the clipboard to transcriptText
			keystroke "v" using command down
		on error
			set the clipboard to transcriptText
			return "copied"
		end try
	end tell
	log "aiden-paste:keystroke-sent"
	set quietWindow to 0.2
	set elapsed to 0
	repeat while elapsed is less than 8
		delay 0.05
		set elapsed to elapsed + 0.05
		try
			if (the clipboard as text) is not transcriptText then return "pasted"
		on error
			return "pasted"
		end try
		if elapsed is greater than or equal to quietWindow then
			if originalValue is missing value then return "copied"
			try
				tell application "System Events"
					set deliveredValue to value of attribute "AXValue" of targetElement as text
				end tell
				if (my deliveryVerdict(deliveredValue, transcriptText, originalCount)) is not "confirmed" then return "copied"
				on error
				return "copied"
			end try
			try
				if (the clipboard as text) is transcriptText then set the clipboard to previousClipboard
			end try
			return "pasted"
		end if
	end repeat
	return "pasted"
end run"#;

/// JXA snippet querying Carbon `IsSecureEventInputEnabled`.
pub const SECURE_INPUT_PROBE_SCRIPT: &str = r#"ObjC.import("Carbon");
ObjC.bindFunction("IsSecureEventInputEnabled", ["bool", []]);
$.IsSecureEventInputEnabled() ? "secure" : "clear";"#;

/// Error returned when the paste transaction failed after posting ⌘V.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("The paste transaction failed after sending the keystroke: {original}")]
pub struct PasteAfterKeystrokeError {
    /// Underlying failure message.
    pub original: String,
}

/// Error from running `osascript`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsascriptError {
    /// Error summary.
    pub message: String,
    /// Captured stderr.
    pub stderr: String,
}

/// Error from `paste_with_preserved_clipboard`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasteTransactionError {
    /// Failed after sending ⌘V (clipboard must NOT be rewritten).
    AfterKeystroke(PasteAfterKeystrokeError),
    /// Failed before sending ⌘V (transcript should be written to clipboard).
    Other(String),
}

/// Classify a macOS atomic paste script execution result.
///
/// # Errors
/// Maps stderr containing `KEYSTROKE_SENT_MARKER` to `PasteTransactionError::AfterKeystroke`.
pub fn run_atomic_mac_paste<F>(text: &str, run: F) -> Result<bool, PasteTransactionError>
where
    F: FnOnce(&str, &[&str]) -> Result<String, OsascriptError>,
{
    match run(ATOMIC_PASTE_SCRIPT, &[text]) {
        Ok(stdout) => Ok(stdout.trim() == "pasted"),
        Err(err) => {
            if err.stderr.contains(KEYSTROKE_SENT_MARKER) {
                Err(PasteTransactionError::AfterKeystroke(PasteAfterKeystrokeError { original: err.message }))
            } else {
                Err(PasteTransactionError::Other(err.message))
            }
        }
    }
}

/// Parse output from the macOS Secure Event Input JXA probe.
///
/// # Errors
/// Rejects unrecognized probe output or probe execution errors.
pub fn detect_mac_secure_input<F>(run: F) -> Result<bool, String>
where
    F: FnOnce(&str) -> Result<String, String>,
{
    let output = run(SECURE_INPUT_PROBE_SCRIPT)?;
    match output.trim() {
        "secure" => Ok(true),
        "clear" => Ok(false),
        other => {
            let preview: String = other.chars().take(80).collect();
            Err(format!("Unexpected Secure Input probe output: {preview}"))
        }
    }
}

/// Single-use prefetch cache for macOS Secure Input probes.
pub struct SecureInputPrefetch<P, N> {
    probe: P,
    now: N,
    max_age_ms: u64,
    latest: Option<(u64, Result<bool, String>)>,
}

impl<P, N> SecureInputPrefetch<P, N>
where
    P: FnMut() -> Result<bool, String>,
    N: Fn() -> u64,
{
    /// Create a prefetch cache with `max_age_ms` TTL.
    #[must_use]
    pub const fn new(probe: P, now: N, max_age_ms: u64) -> Self {
        Self { probe, now, max_age_ms, latest: None }
    }

    fn is_fresh(&self) -> bool {
        self.latest.as_ref().is_some_and(|(at, _)| (self.now)().saturating_sub(*at) <= self.max_age_ms)
    }

    /// Start a probe now unless a fresh one is already cached.
    pub fn prefetch(&mut self) {
        if !self.is_fresh() {
            let at = (self.now)();
            let res = (self.probe)();
            self.latest = Some((at, res));
        }
    }

    /// Consume the fresh prefetched answer, or run a new probe.
    ///
    /// # Errors
    /// Propagates probe failure.
    pub fn is_secure_input_active(&mut self) -> Result<bool, String> {
        let result = if self.is_fresh() {
            self.latest.take().map_or_else(|| (self.probe)(), |(_, res)| res)
        } else {
            self.latest = None;
            (self.probe)()
        };
        self.latest = None;
        result
    }
}

/// Dependencies for [`paste_transcript`].
pub trait PasteDeps {
    /// Write plain text to the system clipboard.
    fn write_clipboard(&mut self, text: &str);
    /// Whether macOS Accessibility access is trusted.
    fn is_accessibility_trusted(&self) -> bool;
    /// Whether macOS Secure Event Input is currently active.
    ///
    /// # Errors
    /// Propagates probe errors.
    fn is_secure_input_active(&mut self) -> Result<bool, String>;
    /// Run the atomic clipboard-preserving paste transaction.
    ///
    /// # Errors
    /// Propagates pre- or post-keystroke transaction failures.
    fn paste_with_preserved_clipboard(&mut self, text: &str) -> Result<bool, PasteTransactionError>;
    /// Optional diagnostic logger.
    fn log(&mut self, _message: &str) {}
}

/// Deliver a finished transcript on macOS with Accessibility + Secure Input checks and clipboard fallback.
pub fn paste_transcript<D: PasteDeps>(text: &str, deps: &mut D) -> PasteDeliveryResult {
    if !deps.is_accessibility_trusted() {
        deps.write_clipboard(text);
        return PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::AccessibilityRequired),
            message: Some("Copied — allow Accessibility to paste automatically.".into()),
        };
    }
    let secure_input = match deps.is_secure_input_active() {
        Ok(v) => v,
        Err(_) => {
            deps.log("Secure Input detection failed; transcript left on the clipboard.");
            deps.write_clipboard(text);
            return PasteDeliveryResult {
                outcome: PasteOutcome::Copied,
                reason: Some(DictationCopiedReason::PasteUnavailable),
                message: Some(SECURE_INPUT_COPIED_MESSAGE.into()),
            };
        }
    };
    if secure_input {
        deps.write_clipboard(text);
        return PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::SecureInput),
            message: Some(SECURE_INPUT_COPIED_MESSAGE.into()),
        };
    }
    match deps.paste_with_preserved_clipboard(text) {
        Ok(true) => PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None },
        Ok(false) => PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::PasteUnavailable),
            message: Some(CHECK_FIELD_MESSAGE.into()),
        },
        Err(PasteTransactionError::AfterKeystroke(_)) => {
            deps.log("Dictation paste timed out after the keystroke; the transcript stays on the clipboard.");
            PasteDeliveryResult {
                outcome: PasteOutcome::Copied,
                reason: Some(DictationCopiedReason::PasteUnavailable),
                message: Some(CHECK_FIELD_MESSAGE.into()),
            }
        }
        Err(PasteTransactionError::Other(_)) => {
            deps.write_clipboard(text);
            deps.log("Dictation paste failed; transcript left on the clipboard.");
            PasteDeliveryResult {
                outcome: PasteOutcome::Copied,
                reason: Some(DictationCopiedReason::PasteUnavailable),
                message: Some(CHECK_FIELD_MESSAGE.into()),
            }
        }
    }
}

/// Run `/usr/bin/osascript` with JavaScript for Automation on macOS.
///
/// # Errors
/// Returns an error on spawn failure or non-zero exit.
#[cfg(target_os = "macos")]
pub fn run_jxa(script: &str) -> Result<String, String> {
    let mut osascript = std::process::Command::new("/usr/bin/osascript");
    osascript.args(["-l", "JavaScript", "-e", script]);
    let out = aiden_core::bounded_output(&mut osascript, std::time::Duration::from_secs(2), 1024 * 1024)
        .map_err(|e| e.to_string())?;
    if !out.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Pure helper for building an env map cleanly.
pub type EnvMap = BTreeMap<String, String>;
