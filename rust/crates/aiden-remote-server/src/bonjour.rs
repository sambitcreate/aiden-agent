//! Local discovery (`AidenRemoteBonjourPublisher` in `main/services/aiden-remote-service.ts`):
//! the `_aiden-agent._tcp` record macOS publishes through `/usr/bin/dns-sd`, and the name/TXT
//! rules both backends share. Publishing starts only when the person enables Remote Access.

use std::process::Stdio;

use aiden_remote_host::{HostError, HostResult};
use sha2::Digest as _;

/// The Bonjour service type.
pub const BONJOUR_SERVICE_TYPE: &str = "_aiden-agent._tcp";
/// The domain macOS registers in (`local.` on the dns-sd command line).
pub const BONJOUR_DOMAIN: &str = "local.";
/// A DNS label's byte ceiling.
pub const MAX_SERVICE_NAME_BYTES: usize = 63;

/// `aidenRemoteBonjourServiceName`: `<displayName> [<sha256(instanceId)[0..6]>]`, truncated to
/// 63 UTF-8 bytes without splitting a scalar; `Aiden` when the name has no room.
pub fn aiden_remote_bonjour_service_name(display_name: &str, instance_id: &str) -> String {
    let digest = sha2::Sha256::digest(instance_id.as_bytes());
    let public = digest.iter().take(3).map(|byte| format!("{byte:02x}")).collect::<String>();
    let suffix = format!(" [{public}]");
    let mut label = display_name.to_owned();
    while label.len() + suffix.len() > MAX_SERVICE_NAME_BYTES {
        label.pop();
    }
    format!("{}{suffix}", if label.is_empty() { "Aiden" } else { label.as_str() })
}

/// What discovery publishes: the name, type, port and TXT records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BonjourRecord {
    /// The service instance name.
    pub name: String,
    /// `_aiden-agent._tcp`.
    pub service_type: String,
    /// The port paired phones connect to.
    pub port: u16,
    /// `v=1`, `instance=<id>`, and `hostname=<name>` when known.
    pub txt: Vec<(String, String)>,
}

impl BonjourRecord {
    /// The record for one running listener.
    pub fn new(instance_id: &str, display_name: &str, port: u16, hostname: Option<&str>) -> Self {
        let mut txt = vec![("v".to_owned(), "1".to_owned()), ("instance".to_owned(), instance_id.to_owned())];
        if let Some(hostname) = hostname.filter(|host| !host.is_empty()) {
            txt.push(("hostname".to_owned(), hostname.to_owned()));
        }
        Self {
            name: aiden_remote_bonjour_service_name(display_name, instance_id),
            service_type: BONJOUR_SERVICE_TYPE.to_owned(),
            port,
            txt,
        }
    }
}

/// `aidenRemoteBonjourBackend`: macOS spawns `dns-sd`; other platforms use the in-process
/// publisher (`bonjour-service` in TS; `mdns-sd` in the Rust port).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BonjourBackend {
    /// `/usr/bin/dns-sd -R ...`.
    DnsSd,
    /// In-process mDNS.
    InProcess,
}

/// `publishBonjour`'s hostname hint: `localDnsName(hostname)` (a bare name gains `.local`), kept
/// only when it is a valid `.local` DNS name of at most 253 bytes.
pub fn discovery_hostname_hint(hostname: &str) -> Option<String> {
    let name = if hostname.contains('.') { hostname.to_owned() } else { format!("{hostname}.local") };
    let label = name.strip_suffix(".local")?;
    let bytes = label.as_bytes();
    let valid = name.len() <= 253
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'.' || *b == b'-');
    valid.then_some(name)
}

/// Whether a connection mode publishes on the local network (`lan` or `both`).
pub fn publishes_on_lan(connection_mode: &str) -> bool {
    matches!(connection_mode, "lan" | "both")
}

/// The backend for `platform` (`process.platform`).
pub fn aiden_remote_bonjour_backend(platform: &str) -> BonjourBackend {
    if platform == "darwin" { BonjourBackend::DnsSd } else { BonjourBackend::InProcess }
}

/// The `/usr/bin/dns-sd` arguments (`-R name _aiden-agent._tcp local. port key=value…`).
pub fn dns_sd_arguments(record: &BonjourRecord) -> Vec<String> {
    let mut args = vec![
        "-R".to_owned(),
        record.name.clone(),
        record.service_type.clone(),
        BONJOUR_DOMAIN.to_owned(),
        record.port.to_string(),
    ];
    for (key, value) in &record.txt {
        args.push(format!("{key}={value}"));
    }
    args
}

/// The fields an in-process mDNS registration publishes: the full service type, the instance
/// name, the host name, the port and the TXT records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsRegistration {
    /// `_aiden-agent._tcp.local.`
    pub service_type: String,
    /// The same instance name the macOS backend registers.
    pub instance_name: String,
    /// The fully qualified `.local.` host name (mdns-sd refuses a name without the trailing
    /// dot): the record's hostname hint, else `aiden.local.`.
    pub host_name: String,
    /// The paired-device port.
    pub port: u16,
    /// `v=1`, `instance=<id>`, and `hostname=<name>` when known.
    pub txt: Vec<(String, String)>,
}

/// `mdnsRegistration(record)`: the pure mapping from the shared Bonjour record to the
/// in-process publisher's fields. No socket is opened.
pub fn mdns_registration(record: &BonjourRecord) -> MdnsRegistration {
    let hostname = record
        .txt
        .iter()
        .find(|(key, _)| key == "hostname")
        .map(|(_, value)| value.clone())
        .filter(|value| discovery_hostname_hint(value).is_some());
    MdnsRegistration {
        service_type: format!("{}.{}", record.service_type, BONJOUR_DOMAIN),
        instance_name: record.name.clone(),
        host_name: format!("{}.", hostname.as_deref().unwrap_or("aiden.local")),
        port: record.port,
        txt: record.txt.clone(),
    }
}

/// A started registration; dropping it stops publishing.
pub struct BonjourRegistration {
    child: Option<std::process::Child>,
    #[cfg(target_os = "linux")]
    daemon: Option<(mdns_sd::ServiceDaemon, String)>,
}

impl BonjourRegistration {
    fn child(child: std::process::Child) -> Self {
        Self {
            child: Some(child),
            #[cfg(target_os = "linux")]
            daemon: None,
        }
    }

    #[cfg(target_os = "linux")]
    fn daemon(daemon: mdns_sd::ServiceDaemon, fullname: String) -> Self {
        Self { child: None, daemon: Some((daemon, fullname)) }
    }

    /// Stops announcing the service.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            child.kill().ok();
            child.wait().ok();
        }
        #[cfg(target_os = "linux")]
        if let Some((daemon, fullname)) = self.daemon.take() {
            daemon.unregister(&fullname).ok();
            daemon.shutdown().ok();
        }
    }
}

impl Drop for BonjourRegistration {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Spawns `/usr/bin/dns-sd -R` for the record, the macOS publisher.
pub fn publish_dns_sd(record: &BonjourRecord) -> HostResult<BonjourRegistration> {
    let mut command = std::process::Command::new("/usr/bin/dns-sd");
    command.args(dns_sd_arguments(record)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let child = aiden_core::spawn_lock::spawn(&mut command)
        .map_err(|error| HostError::msg(format!("Aiden could not start local discovery: {error}")))?;
    Ok(BonjourRegistration::child(child))
}

/// Publishes the record on the platform's backend. Only called when Remote Access is enabled and
/// the connection mode is `lan` or `both`.
pub fn publish(record: &BonjourRecord) -> HostResult<BonjourRegistration> {
    match aiden_remote_bonjour_backend(std::env::consts::OS) {
        BonjourBackend::DnsSd => publish_dns_sd(record),
        BonjourBackend::InProcess => publish_in_process(record),
    }
}

/// The in-process publisher: mDNS announces `_aiden-agent._tcp` with the record's instance name,
/// port and TXT. The daemon binds `5353` and returns as soon as the registration is queued.
#[cfg(target_os = "linux")]
fn publish_in_process(record: &BonjourRecord) -> HostResult<BonjourRegistration> {
    let fields = mdns_registration(record);
    let daemon = mdns_sd::ServiceDaemon::new()
        .map_err(|error| HostError::msg(format!("Aiden could not start local discovery: {error}")))?;
    let failure = |error: mdns_sd::Error| {
        daemon.shutdown().ok();
        HostError::msg(format!("Aiden could not announce this computer: {error}"))
    };
    let txt: Vec<(&str, &str)> = fields.txt.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
    let info = mdns_sd::ServiceInfo::new(
        &fields.service_type,
        &fields.instance_name,
        &fields.host_name,
        "",
        fields.port,
        &txt[..],
    )
    .map(mdns_sd::ServiceInfo::enable_addr_auto)
    .map_err(failure)?;
    let fullname = info.get_fullname().to_owned();
    daemon.register(info).map_err(failure)?;
    Ok(BonjourRegistration::daemon(daemon, fullname))
}

/// No in-process publisher exists off Linux: macOS uses `dns-sd`, and other platforms keep the
/// LAN endpoint reachable by address.
#[cfg(not(target_os = "linux"))]
fn publish_in_process(_record: &BonjourRecord) -> HostResult<BonjourRegistration> {
    Ok(BonjourRegistration { child: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The in-process registration carries the same name, port and TXT the macOS `dns-sd`
    /// argument list does; only the service type gains its `local.` domain.
    #[test]
    fn the_linux_mdns_registration_matches_the_shared_bonjour_record() {
        let instance = "instance-0123456789abcdef";
        let record = BonjourRecord::new(instance, "Studio Mac", 49_220, Some("studio.local"));
        let registration = mdns_registration(&record);
        assert_eq!(registration.service_type, "_aiden-agent._tcp.local.");
        assert_eq!(registration.instance_name, record.name);
        assert_eq!(registration.host_name, "studio.local.");
        assert_eq!(registration.port, 49_220);
        assert_eq!(
            registration.txt,
            [
                ("v".to_owned(), "1".to_owned()),
                ("instance".to_owned(), instance.to_owned()),
                ("hostname".to_owned(), "studio.local".to_owned()),
            ]
        );
        let arguments = dns_sd_arguments(&record);
        assert_eq!(arguments[1], registration.instance_name);
        assert_eq!(arguments[3], BONJOUR_DOMAIN);
        assert_eq!(arguments[4], registration.port.to_string());
        assert_eq!(
            arguments[5..],
            ["v=1".to_owned(), format!("instance={instance}"), "hostname=studio.local".to_owned()]
        );
    }

    /// Without a usable hostname hint the registration announces `aiden.local.`, and an invalid
    /// hint is ignored rather than rejected.
    #[test]
    fn the_linux_mdns_registration_falls_back_to_the_local_host_name() {
        let instance = "instance-0123456789abcdef";
        let plain = mdns_registration(&BonjourRecord::new(instance, "Studio Mac", 49_220, None));
        assert_eq!(plain.host_name, "aiden.local.");
        assert_eq!(plain.txt.len(), 2);
        let invalid =
            mdns_registration(&BonjourRecord::new(instance, "Studio Mac", 49_220, Some("studio.example.com")));
        assert_eq!(invalid.host_name, "aiden.local.");
    }

    /// Publishing is gated by the connection mode, so a tailnet-only host never announces.
    #[test]
    fn only_lan_connection_modes_announce_on_the_local_network() {
        assert!(publishes_on_lan("lan"));
        assert!(publishes_on_lan("both"));
        assert!(!publishes_on_lan("tailscale"));
    }
}
