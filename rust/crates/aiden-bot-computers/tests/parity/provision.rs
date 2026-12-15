//! port-of: main/services/bot-computers/provision.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_computers::provision::{
    BASE_PROVISION_STEPS, BaseBuildDependencies, LumeSshOutput, ProvisionContext, ProvisionGuestDriver,
    ProvisionStepId, build_base_vm, generate_guest_password, kcpassword_bytes, provision_base,
};
use aiden_bot_computers::types::{BotComputerError, BotComputerGuestCommandResult};
use async_trait::async_trait;

const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenBotComputerTests0123456789 root@guest";

#[derive(Debug, Clone)]
struct Event {
    channel: &'static str,
    command: Option<String>,
    stdin: Option<String>,
    value: Option<String>,
}

struct FakeContext {
    events: Arc<Mutex<Vec<Event>>>,
    counter: AtomicUsize,
    fail_on_sshd: bool,
    fail_all_ssh: bool,
    driver: Option<Arc<dyn ProvisionGuestDriver>>,
}

impl FakeContext {
    fn new(events: Arc<Mutex<Vec<Event>>>) -> Self {
        Self { events, counter: AtomicUsize::new(0), fail_on_sshd: false, fail_all_ssh: false, driver: None }
    }
}

#[async_trait]
impl ProvisionContext for FakeContext {
    async fn lume_ssh(&self, command: &str, _timeout_seconds: u32) -> Result<LumeSshOutput, BotComputerError> {
        self.events.lock().unwrap().push(Event {
            channel: "lume_ssh",
            command: Some(command.to_owned()),
            stdin: None,
            value: None,
        });
        let stdout = if command.contains("ssh_host_ed25519_key.pub") { format!("{HOST_KEY}\n") } else { String::new() };
        Ok(LumeSshOutput { exit_code: Some(0), stdout, stderr: String::new() })
    }

    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        _timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        self.events.lock().unwrap().push(Event {
            channel: "guest_ssh",
            command: Some(command.to_owned()),
            stdin: stdin.map(str::to_owned),
            value: None,
        });
        let exit_code = if self.fail_all_ssh {
            Some(9)
        } else if self.fail_on_sshd && command.contains("sshd_config.d") {
            Some(1)
        } else {
            Some(0)
        };
        Ok(BotComputerGuestCommandResult {
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
        })
    }

    async fn stop_base(&self) -> Result<(), BotComputerError> {
        self.events.lock().unwrap().push(Event { channel: "lume", command: None, stdin: None, value: None });
        Ok(())
    }

    fn public_key(&self) -> &str {
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAidenKeyForBotComputerProvisioningTests012345678"
    }

    async fn write_known_host(&self, line: &str) -> Result<(), BotComputerError> {
        self.events.lock().unwrap().push(Event {
            channel: "known_hosts",
            command: None,
            stdin: None,
            value: Some(line.to_owned()),
        });
        Ok(())
    }

    fn new_password(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        format!("Rotated{n}Password0123456789abcd")
    }

    async fn store_password(&self, password: &str) -> Result<(), BotComputerError> {
        self.events.lock().unwrap().push(Event {
            channel: "store",
            command: None,
            stdin: None,
            value: Some(password.to_owned()),
        });
        Ok(())
    }

    fn guest_driver(&self) -> Option<&dyn ProvisionGuestDriver> {
        self.driver.as_deref()
    }
}

/// ts: the steps run in order: key and host key over lume ssh, the rest over Aiden's ssh, then shut down
#[tokio::test]
async fn the_steps_run_in_order_key_and_host_key_over_lume_ssh_the_rest_over_aiden_s_ssh_then_shut_down() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let ctx = FakeContext::new(Arc::clone(&events));
    let mut steps = Vec::new();
    let mut cb = |s: ProvisionStepId| steps.push(s.as_str());
    provision_base(&ctx, Some(&mut cb)).await.unwrap();
    let expected: Vec<&str> = BASE_PROVISION_STEPS.iter().map(|s| s.as_str()).collect();
    assert_eq!(steps, expected);
    assert_eq!(
        steps,
        vec![
            "install_key",
            "capture_host_key",
            "rotate_password",
            "harden_sshd",
            "disable_updates",
            "suppress_prompts",
            "shared_folder",
            "guest_driver",
            "permissions",
            "shut_down",
        ]
    );
    let evs = events.lock().unwrap();
    let channels: Vec<&str> = evs.iter().map(|e| e.channel).collect();
    assert_eq!(
        channels,
        vec![
            "lume_ssh",
            "lume_ssh",
            "known_hosts",
            "store",
            "guest_ssh",
            "guest_ssh",
            "guest_ssh",
            "guest_ssh",
            "guest_ssh",
            "lume"
        ]
    );
    assert!(evs[0].command.as_deref().unwrap().contains("authorized_keys"));
    assert_eq!(evs[2].value.as_deref(), Some(HOST_KEY));
    assert!(evs.iter().any(|e| {
        e.command.as_deref().is_some_and(|c| c.contains("sshd_config.d") && c.contains("PasswordAuthentication no"))
    }));
    assert!(evs.iter().any(|e| {
        e.command
            .as_deref()
            .is_some_and(|c| c.contains("SoftwareUpdate") && c.contains("AutomaticDownload -bool false"))
    }));
    assert!(
        evs.iter()
            .any(|e| e.command.as_deref().is_some_and(|c| c.contains("My Shared Files") && c.contains("$HOME/Shared")))
    );
}

/// ts: the new password is stored before the guest changes, travels only on stdin, and unlocks sudo afterwards
#[tokio::test]
async fn the_new_password_is_stored_before_the_guest_changes_travels_only_on_stdin_and_unlocks_sudo_afterwards() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let ctx = FakeContext::new(Arc::clone(&events));
    provision_base(&ctx, None).await.unwrap();
    let evs = events.lock().unwrap();
    let store_idx = evs.iter().position(|e| e.channel == "store").unwrap();
    let stored = evs[store_idx].value.clone().unwrap();
    let rotate_idx = evs.iter().position(|e| e.command.as_deref().is_some_and(|c| c.contains("dscl"))).unwrap();
    assert!(store_idx < rotate_idx);
    assert!(evs[rotate_idx].stdin.as_deref().unwrap().starts_with(&format!("lume\n{stored}\n")));
    for ev in evs.iter() {
        assert!(!ev.command.as_deref().is_some_and(|c| c.contains(&stored)));
    }
    let sudo_after: Vec<&Event> =
        evs[rotate_idx + 1..].iter().filter(|e| e.command.as_deref().is_some_and(|c| c.contains("sudo"))).collect();
    assert!(sudo_after.len() >= 3);
    for ev in sudo_after {
        assert_eq!(ev.stdin.as_deref().unwrap().lines().next(), Some(stored.as_str()));
    }
}

/// ts: the guest driver installs and waits for its grants with the rotated password, before the base shuts down
#[tokio::test]
async fn the_guest_driver_installs_and_waits_for_its_grants_with_the_rotated_password_before_the_base_shuts_down() {
    struct FakeDriver {
        events: Arc<Mutex<Vec<Event>>>,
        log: Arc<Mutex<Vec<String>>>,
    }
    #[async_trait]
    impl ProvisionGuestDriver for FakeDriver {
        async fn install(&self, password: &str) -> Result<(), BotComputerError> {
            self.log.lock().unwrap().push(format!("install:{password}"));
            Ok(())
        }
        async fn grant(&self, password: &str) -> Result<(), BotComputerError> {
            self.log.lock().unwrap().push(format!("grant:{password}"));
            assert!(!self.events.lock().unwrap().iter().any(|e| e.channel == "lume"));
            Ok(())
        }
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = FakeContext::new(Arc::clone(&events));
    ctx.driver = Some(Arc::new(FakeDriver { events: Arc::clone(&events), log: Arc::clone(&log) }));
    provision_base(&ctx, None).await.unwrap();
    let evs = events.lock().unwrap();
    let stored = evs.iter().find(|e| e.channel == "store").unwrap().value.clone().unwrap();
    assert_eq!(*log.lock().unwrap(), vec![format!("install:{stored}"), format!("grant:{stored}")]);
    assert_eq!(evs.last().unwrap().channel, "lume");
}

/// ts: a failing step stops provisioning there
#[tokio::test]
async fn a_failing_step_stops_provisioning_there() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = FakeContext::new(Arc::clone(&events));
    ctx.fail_on_sshd = true;
    let err = provision_base(&ctx, None).await.unwrap_err();
    assert!(err.message.contains("harden_sshd"));
    assert!(!events.lock().unwrap().iter().any(|e| e.channel == "lume"));
}

/// ts: the restore image is deleted only after the base is complete
#[tokio::test]
async fn the_restore_image_is_deleted_only_after_the_base_is_complete() {
    struct FakeBuild {
        calls: Arc<Mutex<Vec<&'static str>>>,
        provision_ok: bool,
    }
    #[async_trait]
    impl BaseBuildDependencies for FakeBuild {
        async fn delete_vm(&self) -> Result<(), BotComputerError> {
            self.calls.lock().unwrap().push("delete");
            Ok(())
        }
        async fn create(&self) -> Result<(), BotComputerError> {
            self.calls.lock().unwrap().push("create");
            Ok(())
        }
        async fn start(&self) -> Result<String, BotComputerError> {
            self.calls.lock().unwrap().push("start");
            Ok("192.168.64.10".to_owned())
        }
        fn provision_context(&self, _ip: &str) -> Box<dyn ProvisionContext> {
            let mut ctx = FakeContext::new(Arc::new(Mutex::new(Vec::new())));
            ctx.fail_all_ssh = !self.provision_ok;
            Box::new(ctx)
        }
        async fn stop(&self) -> Result<(), BotComputerError> {
            self.calls.lock().unwrap().push("stop");
            Ok(())
        }
        async fn remove_ipsw(&self) -> Result<(), BotComputerError> {
            self.calls.lock().unwrap().push("remove-ipsw");
            Ok(())
        }
    }

    let calls = Arc::new(Mutex::new(Vec::new()));
    build_base_vm(&FakeBuild { calls: Arc::clone(&calls), provision_ok: true }).await.unwrap();
    assert_eq!(*calls.lock().unwrap(), vec!["delete", "create", "start", "remove-ipsw"]);

    calls.lock().unwrap().clear();
    assert!(build_base_vm(&FakeBuild { calls: Arc::clone(&calls), provision_ok: false }).await.is_err());
    let log = calls.lock().unwrap();
    assert!(!log.contains(&"remove-ipsw"));
    assert_eq!(&log[log.len() - 2..], &["stop", "delete"]);
}

/// ts: guest passwords are 32 unambiguous characters and kcpassword pads with a terminator
#[test]
fn guest_passwords_are_32_unambiguous_characters_and_kcpassword_pads_with_a_terminator() {
    let pw = generate_guest_password(32);
    assert_eq!(pw.len(), 32);
    assert!(pw.chars().all(|c| "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789".contains(c)));
    assert_ne!(pw, generate_guest_password(32));
    let hex: String = kcpassword_bytes("lume").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "11fc3f46d2bcddeaa3b91f7d");
    assert_eq!(kcpassword_bytes(&"x".repeat(12)).len(), 24);
}
