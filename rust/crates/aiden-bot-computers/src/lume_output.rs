//! Parsing Lume CLI JSON output and error diagnostics (`main/services/bot-computers/lume-output.ts`).

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::IpAddr;
use std::sync::LazyLock;

/// VM state reported by `lume get` / `lume ls`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LumeVmState {
    Stopped,
    Running,
    Provisioning,
    Unknown,
}

/// The guest's own OS, as Lume names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LumeVmOs {
    #[serde(rename = "macOS")]
    MacOs,
    #[serde(rename = "linux")]
    Linux,
}

/// VNC host + port parsed from Lume's `vncUrl` (password deliberately stripped).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LumeVncEndpoint {
    pub host: String,
    pub port: u16,
}

/// Parsed Lume VM info (`LumeVmInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LumeVmInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<LumeVmOs>,
    pub state: LumeVmState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vnc: Option<LumeVncEndpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_allocated_bytes: Option<u64>,
}

/// Classified Lume stderr error (`LumeErrorKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LumeErrorKind {
    VmLimit,
    LowDisk,
    NotFound,
    Stale,
    NotRunning,
    Other,
}

static LOG_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[\d{4}-\d{2}-\d{2}T[^\]]*\] (?:DEBUG|INFO|WARN|WARNING|ERROR): ").expect("log line regex")
});
static NO_VMS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^No virtual machines found").expect("no vms regex"));
static VM_LIMIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)VZErrorDomain\W+Code=6\b|virtual machines? exceeds? the limit|maximum supported number of active virtual machines|virtualMachineLimitExceeded|host limit of \d+ running macOS guests reached")
        .expect("vm limit regex")
});
static LOW_DISK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Not enough free space on host volume\b|Not enough host free space\b").expect("low disk regex")
});
static NOT_FOUND_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Virtual machine not found\b|\bVM '[^'\n]*' not found\b").expect("not found regex"));
static STALE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)still being provisioned|provisioning \(stale\)").expect("stale regex"));
static NOT_RUNNING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Virtual machine not running\b|\bis not running\b").expect("not running regex"));

fn json_payload(stdout: &str) -> Result<Value, String> {
    let body: String = stdout.lines().filter(|line| !LOG_LINE_RE.is_match(line)).collect::<Vec<_>>().join("\n");
    let body = body.trim();
    if body.is_empty() {
        return Err("Lume printed no VM details.".to_owned());
    }
    serde_json::from_str(body).map_err(|_| "Lume printed VM details Aiden can't read.".to_owned())
}

fn parse_vnc(value: Option<&Value>) -> Option<LumeVncEndpoint> {
    let raw = value?.as_str()?;
    let rest = raw.strip_prefix("vnc://")?;
    let parsed = url::Url::parse(&format!("http://{rest}")).ok()?;
    let port = parsed.port()?;
    let host = parsed.host_str()?;
    let bare = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(host);
    if bare.is_empty() {
        return None;
    }
    Some(LumeVncEndpoint { host: bare.to_owned(), port })
}

fn parse_entry(value: &Value) -> Result<LumeVmInfo, String> {
    let obj = value.as_object().ok_or_else(|| "Lume VM details were not an object.".to_owned())?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Lume VM details had no name.".to_owned())?;
    let status = obj.get("status").and_then(Value::as_str).unwrap_or("");
    let (state, stale) = match status {
        "running" => (LumeVmState::Running, None),
        "stopped" => (LumeVmState::Stopped, None),
        "provisioning" => (LumeVmState::Provisioning, None),
        "provisioning (stale)" => (LumeVmState::Provisioning, Some(true)),
        _ => (LumeVmState::Unknown, None),
    };
    let os = match obj.get("os").and_then(Value::as_str).map(|os| os.trim().to_ascii_lowercase()).as_deref() {
        Some("macos") => Some(LumeVmOs::MacOs),
        Some("linux") => Some(LumeVmOs::Linux),
        _ => None,
    };
    let ip = obj.get("ipAddress").and_then(Value::as_str).filter(|s| s.parse::<IpAddr>().is_ok()).map(str::to_owned);
    let ssh_available = obj.get("sshAvailable").and_then(Value::as_bool);
    let vnc = parse_vnc(obj.get("vncUrl"));
    let disk_allocated_bytes = value.pointer("/diskSize/allocated").and_then(Value::as_u64);
    Ok(LumeVmInfo { name: name.to_owned(), os, state, ip, vnc, stale, ssh_available, disk_allocated_bytes })
}

/// Parse `lume ls --format json` output (`parseLumeVmList`).
pub fn parse_lume_vm_list(stdout: &str) -> Result<Vec<LumeVmInfo>, String> {
    if NO_VMS_RE.is_match(stdout) && !stdout.contains('[') {
        return Ok(Vec::new());
    }
    let payload = json_payload(stdout)?;
    let arr = payload.as_array().ok_or_else(|| "Lume's VM list was not an array.".to_owned())?;
    arr.iter().map(parse_entry).collect()
}

/// Parse `lume get --format json` output (`parseLumeVmInfo`).
pub fn parse_lume_vm_info(stdout: &str) -> Result<LumeVmInfo, String> {
    let payload = json_payload(stdout)?;
    if let Some(arr) = payload.as_array() {
        if arr.len() != 1 {
            return Err("Lume returned details for more than one VM.".to_owned());
        }
        parse_entry(&arr[0])
    } else {
        parse_entry(&payload)
    }
}

/// Classify Lume stderr diagnostics (`classifyLumeError`).
pub fn classify_lume_error(stderr: &str, exit_code: Option<i32>) -> LumeErrorKind {
    if exit_code == Some(0) {
        return LumeErrorKind::Other;
    }
    let tail = if stderr.len() > 16_384 {
        let mut idx = stderr.len() - 16_384;
        while !stderr.is_char_boundary(idx) {
            idx += 1;
        }
        &stderr[idx..]
    } else {
        stderr
    };
    if VM_LIMIT_RE.is_match(tail) {
        return LumeErrorKind::VmLimit;
    }
    if LOW_DISK_RE.is_match(tail) {
        return LumeErrorKind::LowDisk;
    }
    if NOT_FOUND_RE.is_match(tail) {
        return LumeErrorKind::NotFound;
    }
    if STALE_RE.is_match(tail) {
        return LumeErrorKind::Stale;
    }
    if NOT_RUNNING_RE.is_match(tail) {
        return LumeErrorKind::NotRunning;
    }
    LumeErrorKind::Other
}

/// Whether a VNC host is a loopback address (`isLoopbackHost`).
pub fn is_loopback_host(host: &str) -> bool {
    let bare = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(host);
    bare.eq_ignore_ascii_case("127.0.0.1") || bare.eq_ignore_ascii_case("::1") || bare.eq_ignore_ascii_case("localhost")
}
