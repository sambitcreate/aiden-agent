//! `aiden-remote-lan-hostname.ts`: the LAN name phones connect to.

use crate::util::BoxFut;

/// `AidenRemoteLanHostnames`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanHostnames {
    /// The name phones are told to connect to on the local network.
    pub endpoint: String,
    /// Every name the server certificate must cover, endpoint first.
    pub certificate: Vec<String>,
}

/// Host platform as `process.platform` names it (only darwin is special).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanPlatform {
    /// `darwin`.
    Darwin,
    /// `linux` and everything else.
    Other,
}

/// Reads the macOS Bonjour name (`scutil --get LocalHostName`); the app wires the real reader.
pub type ReadLocalHostName<'a> = &'a (dyn Fn() -> BoxFut<'static, Result<String, String>> + Send + Sync);

/// `MDNS_LABEL`: `^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$`.
fn is_mdns_label(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let alnum = |b: &u8| b.is_ascii_alphanumeric();
    alnum(&bytes[0]) && bytes.last().is_some_and(alnum) && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// `aidenRemoteLanHostnames({ platform, osHostname, readLocalHostName })`.
pub async fn lan_hostnames(
    platform: LanPlatform,
    unix_name: &str,
    read_local_host_name: ReadLocalHostName<'_>,
) -> LanHostnames {
    if platform == LanPlatform::Darwin {
        let local = read_local_host_name().await.map(|name| name.trim().to_owned()).unwrap_or_default();
        if is_mdns_label(&local) {
            let endpoint = format!("{}.local", local.to_lowercase());
            let mut certificate = vec![endpoint.clone()];
            if !unix_name.is_empty() && unix_name != endpoint {
                certificate.push(unix_name.to_owned());
            }
            return LanHostnames { endpoint, certificate };
        }
    }
    LanHostnames {
        endpoint: unix_name.to_owned(),
        certificate: if unix_name.is_empty() { Vec::new() } else { vec![unix_name.to_owned()] },
    }
}
