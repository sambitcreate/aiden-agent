//! port-of: main/services/devices/local-ssh-target.test.ts

use std::collections::{HashMap, HashSet};

use aiden_devices::local_ssh_target::{LocalSshTargetDeps, is_local_ssh_target, ssh_config_args};

struct FakeDeps {
    config: Option<String>,
    lookups: HashMap<String, Vec<String>>,
    local: HashSet<String>,
    lookup_calls: Vec<String>,
}

impl FakeDeps {
    fn new(config: Option<String>, lookups: HashMap<String, Vec<String>>) -> Self {
        Self {
            config,
            lookups,
            local: HashSet::from(["192.168.1.20".to_string(), "fe80::1".to_string()]),
            lookup_calls: Vec::new(),
        }
    }
}

impl LocalSshTargetDeps for FakeDeps {
    fn ssh_config(&mut self, _args: &[String]) -> Option<String> {
        self.config.clone()
    }
    fn lookup(&mut self, hostname: &str) -> Result<Vec<String>, String> {
        self.lookup_calls.push(hostname.to_string());
        self.lookups.get(hostname).cloned().ok_or_else(|| "ENOTFOUND".to_string())
    }
    fn local_addresses(&self) -> HashSet<String> {
        self.local.clone()
    }
}

fn resolved(extra: &[(&str, &str)]) -> Option<String> {
    let mut map: HashMap<&str, &str> = HashMap::from([("user", "me"), ("port", "22"), ("proxycommand", "none")]);
    for (k, v) in extra {
        map.insert(k, v);
    }
    Some(map.into_iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join("\n"))
}

/// ts: ssh -G gets the entry's port and identity, and the target after --
#[test]
fn ssh_g_gets_port_identity_and_target() {
    assert_eq!(
        ssh_config_args("mini", Some(2222), Some("~/.ssh/id")),
        vec!["-G", "-p", "2222", "-i", "~/.ssh/id", "--", "mini"]
    );
}

/// ts: a target whose hostname resolves only to this Mac's addresses is local
#[test]
fn target_resolving_only_to_local_is_local() {
    let mut loopback = FakeDeps::new(resolved(&[("hostname", "127.0.0.1")]), HashMap::new());
    assert!(is_local_ssh_target("me@localhost", None, None, &mut loopback));
    assert!(loopback.lookup_calls.is_empty());

    let mut named = FakeDeps::new(
        resolved(&[("hostname", "this-mac.local")]),
        HashMap::from([("this-mac.local".to_string(), vec!["192.168.1.20".to_string(), "::1".to_string()])]),
    );
    assert!(is_local_ssh_target("this-mac", None, None, &mut named));

    let mut ipv6 = FakeDeps::new(resolved(&[("hostname", "[::1]")]), HashMap::new());
    assert!(is_local_ssh_target("[::1]", None, None, &mut ipv6));
}

/// ts: forwarded ports, proxies, other machines, and failures are never treated as this Mac
#[test]
fn forwarded_ports_proxies_and_failures_are_not_local() {
    let mut forwarded = FakeDeps::new(resolved(&[("hostname", "127.0.0.1"), ("port", "2222")]), HashMap::new());
    assert!(!is_local_ssh_target("x", None, None, &mut forwarded));

    let mut jump = FakeDeps::new(resolved(&[("hostname", "127.0.0.1"), ("proxyjump", "bastion")]), HashMap::new());
    assert!(!is_local_ssh_target("x", None, None, &mut jump));

    let mut cmd = FakeDeps::new(resolved(&[("hostname", "127.0.0.1"), ("proxycommand", "nc %h %p")]), HashMap::new());
    assert!(!is_local_ssh_target("x", None, None, &mut cmd));

    let mut mixed = FakeDeps::new(
        resolved(&[("hostname", "both.local")]),
        HashMap::from([("both.local".to_string(), vec!["192.168.1.20".to_string(), "10.0.0.9".to_string()])]),
    );
    assert!(!is_local_ssh_target("both", None, None, &mut mixed));

    let mut missing = FakeDeps::new(resolved(&[("hostname", "nowhere.example")]), HashMap::new());
    assert!(!is_local_ssh_target("x", None, None, &mut missing));

    let mut failed = FakeDeps::new(None, HashMap::new());
    assert!(!is_local_ssh_target("x", None, None, &mut failed));
}
