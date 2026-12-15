//! Ported from main/services/gemini-live/display-capture-acceptance-core.test.ts (implementation: `main/services/gemini-live/display-capture-acceptance-core.ts`)

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Acceptance env flag.
pub const GEMINI_LIVE_CAPTURE_ACCEPTANCE_ENV: &str = "AIDEN_GEMINI_LIVE_DISPLAY_CAPTURE_ACCEPTANCE";
/// Acceptance token env.
pub const GEMINI_LIVE_CAPTURE_ACCEPTANCE_TOKEN_ENV: &str = "AIDEN_GEMINI_LIVE_DISPLAY_CAPTURE_ACCEPTANCE_TOKEN";
/// Acceptance profile env.
pub const GEMINI_LIVE_CAPTURE_ACCEPTANCE_PROFILE_ENV: &str = "AIDEN_GEMINI_LIVE_DISPLAY_CAPTURE_ACCEPTANCE_PROFILE";
/// Acceptance switch prefix.
pub const GEMINI_LIVE_CAPTURE_ACCEPTANCE_SWITCH: &str = "aiden-gemini-live-display-capture-acceptance";
/// Acceptance receipt filename.
pub const GEMINI_LIVE_CAPTURE_ACCEPTANCE_RECEIPT: &str = "gemini-live-display-capture-acceptance.json";

/// Launch inputs for the acceptance parser.
#[derive(Clone, Debug)]
pub struct CaptureAcceptanceLaunchInput {
    /// Process argv.
    pub argv: Vec<String>,
    /// Environment.
    pub environment: HashMap<String, String>,
    /// Executable path.
    pub executable_path: String,
    /// app.asar path.
    pub app_path: String,
    /// Packaged build.
    pub is_packaged: bool,
    /// Platform name (`darwin`, `linux`).
    pub platform: String,
    /// userData path.
    pub user_data_path: String,
}

/// Result of parsing the acceptance launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureAcceptanceLaunch {
    /// Not requested.
    NotRequested,
    /// Requested but rejected.
    Rejected(String),
    /// Requested and accepted.
    Accepted { profile_path: String, token: String },
}

fn valid_token(token: &str) -> bool {
    token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from("/") } else { out }
}

fn resolve(path: &str) -> PathBuf {
    let raw = Path::new(path);
    if raw.is_absolute() {
        lexical_normalize(raw)
    } else {
        lexical_normalize(&std::env::current_dir().unwrap_or_default().join(raw))
    }
}

fn basename(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Parses the capture acceptance launch opt-ins.
pub fn parse_capture_acceptance_launch(input: &CaptureAcceptanceLaunchInput) -> CaptureAcceptanceLaunch {
    let enabled = input
        .environment
        .get(GEMINI_LIVE_CAPTURE_ACCEPTANCE_ENV)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let environment_token = input
        .environment
        .get(GEMINI_LIVE_CAPTURE_ACCEPTANCE_TOKEN_ENV)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let profile = input
        .environment
        .get(GEMINI_LIVE_CAPTURE_ACCEPTANCE_PROFILE_ENV)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let prefix = format!("--{GEMINI_LIVE_CAPTURE_ACCEPTANCE_SWITCH}=");
    let argument_token = input.argv.iter().find_map(|arg| arg.strip_prefix(&prefix)).map(str::to_owned);
    if enabled.is_none() && environment_token.is_none() && profile.is_none() && argument_token.is_none() {
        return CaptureAcceptanceLaunch::NotRequested;
    }
    let reject = |error: &str| CaptureAcceptanceLaunch::Rejected(error.to_owned());
    if enabled.as_deref() != Some("1") {
        return reject("acceptance_flag_missing");
    }
    let token = environment_token.unwrap_or_default();
    if !valid_token(&token) || argument_token.as_deref() != Some(token.as_str()) {
        return reject("acceptance_token_mismatch");
    }
    if input.platform != "darwin" {
        return reject("macos_required");
    }
    if !input.is_packaged {
        return reject("packaged_app_required");
    }
    let Some(profile) = profile else {
        return reject("isolated_profile_mismatch");
    };
    if !Path::new(&profile).is_absolute() || resolve(&profile) != resolve(&input.user_data_path) {
        return reject("isolated_profile_mismatch");
    }
    let executable = resolve(&input.executable_path);
    let bundle_root = resolve(&executable.join("../../..").to_string_lossy());
    let expected_app = bundle_root.join("Contents/Resources/app.asar");
    if basename(&executable) != "Aiden Agent"
        || basename(&bundle_root) != "Aiden Agent.app"
        || resolve(&input.app_path) != expected_app
    {
        return reject("aiden_bundle_identity_required");
    }
    CaptureAcceptanceLaunch::Accepted { profile_path: resolve(&profile).to_string_lossy().into_owned(), token }
}

/// Evidence collected for display capture acceptance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayCaptureAcceptanceEvidence {
    /// The display permission path was exercised.
    pub display_permission_path: bool,
    /// The external source ended.
    pub external_source_ended: bool,
    /// Native fallback requests.
    pub native_fallback_requests: u32,
    /// Navigation rejected.
    pub navigation_rejected: bool,
    /// Picker cancellation error name.
    pub picker_cancellation_error_name: Option<String>,
    /// Picker was cancelled.
    pub picker_cancelled: bool,
    /// Replacement chooser fallback requests.
    pub replacement_chooser_fallback_requests: u32,
    /// Replacement document denied.
    pub replacement_document_denied: bool,
}

/// Evaluates display capture acceptance evidence.
pub fn evaluate_display_capture_acceptance(evidence: &DisplayCaptureAcceptanceEvidence) -> (bool, Vec<String>) {
    let mut checks: Vec<String> = Vec::new();
    if evidence.display_permission_path {
        checks.push("display_permission_path".to_owned());
    }
    if evidence.external_source_ended {
        checks.push("external_source_ended".to_owned());
    }
    if evidence.native_fallback_requests == 0 {
        checks.push("native_picker_without_handler_fallback".to_owned());
    }
    if evidence.picker_cancelled {
        checks.push("picker_cancelled".to_owned());
    }
    if matches!(evidence.picker_cancellation_error_name.as_deref(), Some("AbortError" | "NotAllowedError")) {
        checks.push("picker_cancellation_rejected".to_owned());
    }
    if evidence.navigation_rejected {
        checks.push("replacement_navigation_rejected".to_owned());
    }
    if evidence.replacement_document_denied {
        checks.push("replacement_document_denied".to_owned());
    }
    if evidence.replacement_chooser_fallback_requests == 0 {
        checks.push("replacement_without_chooser_fallback".to_owned());
    }
    (checks.len() == 8, checks)
}
