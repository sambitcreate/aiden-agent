//! LAN browse for the Add device sheet (`browseBonjour` in `main/services/peer-discovery-main.ts`):
//! a private in-process mDNS responder that browses `_aiden-agent._tcp` only while a scan runs and
//! is destroyed when the scan stops. TS uses `bonjour-service`; the Rust port uses `mdns-sd`, the
//! same crate the Linux publisher in `aiden-remote-server` registers with.

use std::sync::Arc;
use std::time::Duration;

use mdns_sd::{IfKind, RecvTimeoutError, ResolvedService, ServiceDaemon, ServiceEvent};

use crate::discovery::{PeerBonjourBrowse, PeerBonjourService};

/// The fully qualified service type the browse asks for (`{ type: "aiden-agent", protocol: "tcp" }`).
pub const PEER_BONJOUR_SERVICE_TYPE: &str = "_aiden-agent._tcp.local.";

/// The service type of this process alone, which a loopback-only build (tests) browses and a test
/// announces under. The system's own responder repeats every service on loopback, so with the
/// product's type a test would list and probe a real Aiden on this computer, and that Aiden would list
/// the test's computer.
pub fn loopback_test_service_type() -> String {
    // At most 15 characters, as DNS-SD allows; a Linux process id has up to 7.
    format!("_aiden-t{}._tcp.local.", std::process::id())
}

/// Which interfaces the private responder listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdnsBrowseInterfaces {
    /// Every interface, as `bonjour-service` does (the app).
    All,
    /// Only 127.0.0.1: tests, which must never reach the real LAN.
    LoopbackOnly,
}

/// Maps one resolved mDNS service to the shape `bonjour-service` hands `onService`: the SRV target
/// host (without the root dot), the port, the A/AAAA addresses (IPv4 first, each family in a stable
/// order) and the TXT records as strings.
pub fn peer_bonjour_service(resolved: &ResolvedService) -> PeerBonjourService {
    let host = resolved.host.trim_end_matches('.');
    let mut addresses: Vec<_> = resolved.addresses.iter().map(mdns_sd::ScopedIp::to_ip_addr).collect();
    addresses.sort_by_key(|address| (address.is_ipv6(), *address));
    addresses.dedup();
    PeerBonjourService {
        host: (!host.is_empty()).then(|| host.to_owned()),
        port: Some(u32::from(resolved.port)),
        addresses: addresses.into_iter().map(|address| address.to_string()).collect(),
        txt: resolved
            .txt_properties
            .iter()
            .map(|property| (property.key().to_owned(), property.val_str().to_owned()))
            .collect(),
    }
}

/// `browseBonjour`: each call starts a private responder and browse; the returned stop function
/// stops the browse and shuts the responder down. Resolved services reach `on_service` from a
/// background thread, so the UI never waits on the network.
pub fn create_mdns_peer_bonjour_browse() -> PeerBonjourBrowse {
    browse_service_type(MdnsBrowseInterfaces::All, PEER_BONJOUR_SERVICE_TYPE.to_owned())
}

/// The browse of a loopback-only build: 127.0.0.1 and [`loopback_test_service_type`] only.
pub fn create_loopback_test_browse() -> PeerBonjourBrowse {
    browse_service_type(MdnsBrowseInterfaces::LoopbackOnly, loopback_test_service_type())
}

fn browse_service_type(interfaces: MdnsBrowseInterfaces, service_type: String) -> PeerBonjourBrowse {
    Arc::new(move |on_service| {
        let daemon = ServiceDaemon::new().map_err(|error| error.to_string())?;
        if interfaces == MdnsBrowseInterfaces::LoopbackOnly {
            let scoped = daemon
                .disable_interface(IfKind::All)
                .and_then(|()| daemon.enable_interface(IfKind::LoopbackV4))
                .and_then(|()| daemon.set_multicast_loop_v4(true));
            if let Err(error) = scoped {
                daemon.shutdown().ok();
                return Err(error.to_string());
            }
        }
        let receiver = match daemon.browse(&service_type) {
            Ok(receiver) => receiver,
            Err(error) => {
                daemon.shutdown().ok();
                return Err(error.to_string());
            }
        };
        // Discovery schedules its probes on the runtime that started the scan; the browse thread
        // enters it so `on_service` can spawn them.
        let runtime = tokio::runtime::Handle::try_current().ok();
        let spawned = std::thread::Builder::new().name("aiden-peer-bonjour".into()).spawn(move || {
            let _entered = runtime.as_ref().map(tokio::runtime::Handle::enter);
            loop {
                match receiver.recv_timeout(Duration::from_millis(250)) {
                    Ok(ServiceEvent::ServiceResolved(resolved)) => on_service(peer_bonjour_service(&resolved)),
                    Ok(ServiceEvent::SearchStopped(_)) | Err(RecvTimeoutError::Disconnected) => break,
                    Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                }
            }
        });
        if let Err(error) = spawned {
            daemon.shutdown().ok();
            return Err(error.to_string());
        }
        let service_type = service_type.clone();
        Ok(Box::new(move || {
            daemon.stop_browse(&service_type).ok();
            daemon.shutdown().ok();
        }))
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// The sheet browses for exactly what Remote Access registers, on macOS (`dns-sd`) and on Linux.
    #[test]
    fn the_app_browses_the_service_type_that_remote_access_registers() {
        use aiden_remote_server::bonjour::{BonjourRecord, dns_sd_arguments, mdns_registration};
        let record = BonjourRecord::new("instance-0123456789abcdef", "Studio Mac", 49_220, None);
        assert_eq!(PEER_BONJOUR_SERVICE_TYPE, mdns_registration(&record).service_type);
        assert_eq!(PEER_BONJOUR_SERVICE_TYPE, dns_sd_arguments(&record)[2..4].join("."));
    }

    /// A responder on loopback announces a computer the way the Remote Access publisher does, under
    /// this test process's own service type; the loopback-only browse finds it with its host, port,
    /// address and TXT, and the resulting LAN endpoints are the ones discovery probes. Never touches
    /// the real LAN, and neither finds a real Aiden on this computer nor shows up in one.
    #[test]
    fn the_private_responder_resolves_an_aiden_service_on_loopback() {
        let responder = ServiceDaemon::new().expect("responder");
        responder.disable_interface(IfKind::All).expect("scope");
        responder.enable_interface(IfKind::LoopbackV4).expect("loopback");
        responder.set_multicast_loop_v4(true).expect("loop");
        let info = mdns_sd::ServiceInfo::new(
            &loopback_test_service_type(),
            "Studio Mac [a1b2c3]",
            "studio-peer-test.local.",
            "127.0.0.1",
            49_220,
            &[("v", "1"), ("instance", "instance-0123456789abcdef"), ("hostname", "studio-peer-test.local")][..],
        )
        .expect("info");
        responder.register(info).expect("register");

        let (found, resolved) = std::sync::mpsc::channel::<PeerBonjourService>();
        let found = Mutex::new(found);
        let browse = create_loopback_test_browse();
        let stop = browse(Arc::new(move |service| drop(found.lock().unwrap().send(service)))).expect("browse");
        let first = resolved.recv_timeout(Duration::from_secs(10));
        stop();
        responder.shutdown().ok();

        let service = first.expect("the loopback service was resolved");
        assert_eq!(service.host.as_deref(), Some("studio-peer-test.local"));
        assert_eq!(service.port, Some(49_220));
        assert!(service.addresses.iter().any(|address| address == "127.0.0.1"), "{:?}", service.addresses);
        assert_eq!(service.txt.get("instance").map(String::as_str), Some("instance-0123456789abcdef"));
        assert_eq!(service.txt.get("v").map(String::as_str), Some("1"));
        assert_eq!(
            crate::discovery::lan_endpoints(&service),
            [
                "https://studio-peer-test.local:49220/api/aiden/v1".to_owned(),
                "https://127.0.0.1:49220/api/aiden/v1".to_owned(),
            ]
        );
    }
}
