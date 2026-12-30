//! Renderer-safe status and UI helpers for ACP harness providers (`renderer/shared/acp-harness.ts`).

use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;
use serde::{Deserialize, Serialize};

pub const ACP_HARNESS_STATUS_CHANNEL: &str = "providers:harness:changed";
pub const ACP_HARNESS_PROVIDER_IDS: [&str; 1] = ["antigravity"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpHarnessRuntimeStatus {
    Unsupported,
    NotInstalled,
    Installing,
    Installed,
    UpdateAvailable,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpHarnessInstallPhase {
    Downloading,
    Verifying,
    Extracting,
    Validating,
    Activating,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpHarnessRuntimeView {
    pub status: AcpHarnessRuntimeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<AcpHarnessInstallPhase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_host: Option<String>,
}

impl AcpHarnessRuntimeView {
    pub fn with_status(status: AcpHarnessRuntimeStatus) -> Self {
        Self {
            status,
            version: None,
            installed_version: None,
            download_bytes: None,
            required_bytes: None,
            phase: None,
            received_bytes: None,
            total_bytes: None,
            message: None,
            download_host: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpHarnessStatus {
    pub provider_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    pub runtime: AcpHarnessRuntimeView,
    pub signed_in: bool,
    pub busy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpHarnessBlockedSurface {
    Assistant,
    Bot,
}

#[derive(Debug, Clone, Copy)]
pub struct AcpProviderReadiness<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub has_key: bool,
    pub needs_key: bool,
}

static RE_PROVIDER_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9-]+$").unwrap_or_else(|_| unreachable!()));
static RE_HOSTNAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)*$")
        .unwrap_or_else(|_| unreachable!())
});

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn count(value: Option<&Value>) -> Option<u64> {
    let v = value?;
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= MAX_SAFE_INTEGER as f64
    {
        return Some(f as u64);
    }
    None
}

fn text(value: Option<&Value>, limit: usize) -> Option<String> {
    let s = value?.as_str()?;
    let utf16_len = s.encode_utf16().count();
    if utf16_len > 0 && utf16_len <= limit { Some(s.to_owned()) } else { None }
}

fn hostname(value: Option<&Value>) -> Option<String> {
    let host = text(value, 253)?;
    RE_HOSTNAME.is_match(&host).then_some(host)
}

fn parse_status(s: &str) -> Option<AcpHarnessRuntimeStatus> {
    match s {
        "unsupported" => Some(AcpHarnessRuntimeStatus::Unsupported),
        "not_installed" => Some(AcpHarnessRuntimeStatus::NotInstalled),
        "installing" => Some(AcpHarnessRuntimeStatus::Installing),
        "installed" => Some(AcpHarnessRuntimeStatus::Installed),
        "update_available" => Some(AcpHarnessRuntimeStatus::UpdateAvailable),
        "failed" => Some(AcpHarnessRuntimeStatus::Failed),
        _ => None,
    }
}

fn parse_phase(s: &str) -> Option<AcpHarnessInstallPhase> {
    match s {
        "downloading" => Some(AcpHarnessInstallPhase::Downloading),
        "verifying" => Some(AcpHarnessInstallPhase::Verifying),
        "extracting" => Some(AcpHarnessInstallPhase::Extracting),
        "validating" => Some(AcpHarnessInstallPhase::Validating),
        "activating" => Some(AcpHarnessInstallPhase::Activating),
        _ => None,
    }
}

/// `parseAcpHarnessStatus`.
pub fn parse_acp_harness_status(value: &Value) -> Option<AcpHarnessStatus> {
    let input = value.as_object()?;
    let runtime = input.get("runtime")?.as_object()?;
    let provider_id = text(input.get("providerId"), 64)?;
    if !RE_PROVIDER_ID.is_match(&provider_id) {
        return None;
    }
    let status = parse_status(runtime.get("status")?.as_str()?)?;
    let signed_in = input.get("signedIn")?.as_bool()?;
    let busy = input.get("busy")?.as_bool()?;
    let phase = runtime.get("phase").and_then(Value::as_str).and_then(parse_phase);
    let publisher = text(input.get("publisher"), 64);

    Some(AcpHarnessStatus {
        provider_id,
        publisher,
        runtime: AcpHarnessRuntimeView {
            status,
            version: text(runtime.get("version"), 32),
            installed_version: text(runtime.get("installedVersion"), 32),
            download_bytes: count(runtime.get("downloadBytes")),
            required_bytes: count(runtime.get("requiredBytes")),
            phase,
            received_bytes: count(runtime.get("receivedBytes")),
            total_bytes: count(runtime.get("totalBytes")),
            message: text(runtime.get("message"), 400),
            download_host: hostname(runtime.get("downloadHost")),
        },
        signed_in,
        busy,
    })
}

/// "111 MB", "1.2 GB". Decimal units (`formatHarnessBytes`).
pub fn format_harness_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    } else {
        let mb = ((bytes as f64) / 1_000_000.0).round() as u64;
        format!("{} MB", mb.max(1))
    }
}

pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDER_IDS.contains(&provider_id)
}

pub fn is_acp_harness_api(api: &str) -> bool {
    api == crate::antigravity::ANTIGRAVITY_API
}

pub fn harness_phase_label(phase: Option<AcpHarnessInstallPhase>) -> &'static str {
    match phase {
        Some(AcpHarnessInstallPhase::Downloading) => "Downloading",
        Some(AcpHarnessInstallPhase::Verifying) => "Checking the download",
        Some(AcpHarnessInstallPhase::Extracting) => "Extracting",
        Some(AcpHarnessInstallPhase::Validating) => "Starting it once to confirm it works",
        Some(AcpHarnessInstallPhase::Activating) => "Finishing",
        None => "Installing",
    }
}

pub fn harness_runtime_summary(status: &AcpHarnessRuntimeView) -> String {
    match status.status {
        AcpHarnessRuntimeStatus::Unsupported => {
            status.message.clone().unwrap_or_else(|| "Not available for this computer.".to_owned())
        }
        AcpHarnessRuntimeStatus::NotInstalled => "Not installed.".to_owned(),
        AcpHarnessRuntimeStatus::Installing => {
            let phase = harness_phase_label(status.phase);
            if status.phase == Some(AcpHarnessInstallPhase::Downloading)
                && let Some(total) = status.total_bytes
                && total > 0
            {
                let received = status.received_bytes.unwrap_or(0);
                return format!("{phase} {} of {}…", format_harness_bytes(received), format_harness_bytes(total));
            }
            format!("{phase}…")
        }
        AcpHarnessRuntimeStatus::Installed => match &status.version {
            Some(version) if !version.is_empty() => format!("Version {version} installed."),
            _ => "Installed.".to_owned(),
        },
        AcpHarnessRuntimeStatus::UpdateAvailable => format!(
            "Version {} installed. This version of Aiden needs {}.",
            status.installed_version.as_deref().unwrap_or("?"),
            status.version.as_deref().unwrap_or("a newer one"),
        ),
        AcpHarnessRuntimeStatus::Failed => {
            status.message.clone().unwrap_or_else(|| "The last installation did not finish.".to_owned())
        }
    }
}

pub fn harness_sign_in_hint(status: Option<&AcpHarnessRuntimeView>) -> Option<&'static str> {
    match status.map(|s| s.status) {
        None | Some(AcpHarnessRuntimeStatus::Installed) => None,
        Some(AcpHarnessRuntimeStatus::Unsupported) => {
            Some("Sign-in needs the runtime, which isn't available for this computer.")
        }
        Some(AcpHarnessRuntimeStatus::Installing) => Some("You can sign in when the installation finishes."),
        Some(AcpHarnessRuntimeStatus::UpdateAvailable) => Some("Update the runtime above before signing in."),
        Some(AcpHarnessRuntimeStatus::NotInstalled | AcpHarnessRuntimeStatus::Failed) => {
            Some("Install the runtime above before signing in.")
        }
    }
}

pub fn acp_harness_unavailable_reason(provider_id: Option<&str>) -> Option<String> {
    let id = provider_id?;
    if !is_acp_harness_provider(id) {
        return None;
    }
    let label = match id {
        "antigravity" => "Google Antigravity",
        _ => "This provider",
    };
    Some(format!("{label} runs only in chats you have open on this computer. Choose another model here."))
}

pub fn acp_harness_chat_reason(
    provider_id: Option<&str>,
    provider_label: &str,
    surface: Option<AcpHarnessBlockedSurface>,
) -> Option<String> {
    let surface = surface?;
    let id = provider_id?;
    if !is_acp_harness_provider(id) {
        return None;
    }
    let where_str = match surface {
        AcpHarnessBlockedSurface::Assistant => "Assistant chats",
        AcpHarnessBlockedSurface::Bot => "Bot chats",
    };
    Some(format!(
        "{provider_label} runs only in ordinary chats in Aiden Agent, not in {where_str}. Choose another model."
    ))
}

pub fn acp_harness_readiness_message(
    provider: AcpProviderReadiness<'_>,
    surface: Option<AcpHarnessBlockedSurface>,
) -> Option<String> {
    if !is_acp_harness_provider(provider.id) {
        return None;
    }
    if let Some(blocked) = acp_harness_chat_reason(Some(provider.id), provider.label, surface) {
        return Some(blocked);
    }
    if provider.needs_key && !provider.has_key {
        return Some(format!("Sign in to {} in Settings → Models & Providers → Providers to use it.", provider.label));
    }
    None
}

pub fn unattended_fallback_provider_id(last_provider_id: Option<&str>) -> Option<&str> {
    match last_provider_id {
        Some(id) if !id.is_empty() && !is_acp_harness_provider(id) => Some(id),
        _ => None,
    }
}
