//! port-of: main/services/aiden-remote-pairing-request-host.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_remote_host::pairing_requests::{
    PAIRING_REQUEST_SETTINGS_FILE, PairingRequestDeviceType, PairingRequestNotificationContent, PairingRequestNotifier,
    PairingRequestNotifierDependencies, PairingRequestNotifierSystem, PairingRequestPrompt,
    PairingRequestSettingsStore, PairingRequestTransport,
};

fn prompt(request_id: &str, device_name: &str) -> PairingRequestPrompt {
    PairingRequestPrompt {
        request_id: request_id.to_owned(),
        device_name: device_name.to_owned(),
        device_type: PairingRequestDeviceType::Mac,
        transport: PairingRequestTransport::Lan,
        match_code: "123456".to_owned(),
        expires_at: "1970-01-01T00:00:00.000Z".to_owned(),
        approving: false,
    }
}

struct Shown {
    title: String,
    body: String,
    click: Arc<dyn Fn() + Send + Sync>,
}

struct FakeSystem {
    supported: bool,
    fail_create: bool,
    shown: Mutex<Vec<Shown>>,
}

impl PairingRequestNotifierSystem for FakeSystem {
    fn is_supported(&self) -> bool {
        self.supported
    }

    fn notify(
        &self,
        content: &PairingRequestNotificationContent,
        click: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), ()> {
        if self.fail_create {
            return Err(());
        }
        self.shown.lock().unwrap().push(Shown { title: content.title.clone(), body: content.body.clone(), click });
        Ok(())
    }
}

struct Harness {
    notifier: PairingRequestNotifier,
    prompts: Arc<Mutex<Vec<PairingRequestPrompt>>>,
    system: Arc<FakeSystem>,
    broadcasts: Arc<AtomicUsize>,
    focused: Arc<AtomicUsize>,
    errors: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn new(supported: bool, fail_create: bool) -> Self {
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let system = Arc::new(FakeSystem { supported, fail_create, shown: Mutex::new(Vec::new()) });
        let broadcasts = Arc::new(AtomicUsize::new(0));
        let focused = Arc::new(AtomicUsize::new(0));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let notifier = PairingRequestNotifier::new(PairingRequestNotifierDependencies {
            list: {
                let prompts = prompts.clone();
                Arc::new(move || prompts.lock().unwrap().clone())
            },
            broadcast: {
                let broadcasts = broadcasts.clone();
                Arc::new(move || {
                    broadcasts.fetch_add(1, Ordering::SeqCst);
                })
            },
            system: system.clone(),
            focus_app: {
                let focused = focused.clone();
                Arc::new(move || {
                    focused.fetch_add(1, Ordering::SeqCst);
                })
            },
            host_noun: "Mac".to_owned(),
            on_error: {
                let errors = errors.clone();
                Some(Arc::new(move |stage: &str| errors.lock().unwrap().push(stage.to_owned())))
            },
        });
        Self { notifier, prompts, system, broadcasts, focused, errors }
    }

    fn set_prompts(&self, next: Vec<PairingRequestPrompt>) {
        *self.prompts.lock().unwrap() = next;
    }

    fn notify(&self) {
        self.notifier.notify();
    }

    fn broadcasts(&self) -> usize {
        self.broadcasts.load(Ordering::SeqCst)
    }

    fn focused(&self) -> usize {
        self.focused.load(Ordering::SeqCst)
    }

    fn errors(&self) -> Vec<String> {
        self.errors.lock().unwrap().clone()
    }

    fn shown(&self) -> &Mutex<Vec<Shown>> {
        &self.system.shown
    }
}

fn shown_pairs(harness: &Harness) -> Vec<(String, String)> {
    harness.shown().lock().unwrap().iter().map(|shown| (shown.title.clone(), shown.body.clone())).collect()
}

/// ts: connection requests are disabled on first run and a saved choice survives a restart
#[test]
fn connection_requests_are_disabled_on_first_run_and_a_saved_choice_survives_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    assert!(!PairingRequestSettingsStore::new(directory.path()).load().unwrap());

    PairingRequestSettingsStore::new(directory.path()).save(false).unwrap();
    assert!(!PairingRequestSettingsStore::new(directory.path()).load().unwrap());

    PairingRequestSettingsStore::new(directory.path()).save(true).unwrap();
    assert!(PairingRequestSettingsStore::new(directory.path()).load().unwrap());
}

/// ts: a damaged or unfamiliar settings file keeps connection requests off until the person chooses
#[test]
fn a_damaged_or_unfamiliar_settings_file_keeps_connection_requests_off_until_the_person_chooses() {
    for contents in [
        "{ not json".to_owned(),
        r#"{"version":2,"acceptPairingRequests":true}"#.to_owned(),
        r#"{"version":1,"acceptPairingRequests":"yes"}"#.to_owned(),
        r#"{"version":1,"acceptPairingRequests":true,"extra":1}"#.to_owned(),
        "[true]".to_owned(),
    ] {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(PAIRING_REQUEST_SETTINGS_FILE), &contents).unwrap();
        let store = PairingRequestSettingsStore::new(directory.path());
        assert!(!store.load().unwrap(), "{contents}");
        // Choosing again replaces the damaged file.
        store.save(true).unwrap();
        assert!(PairingRequestSettingsStore::new(directory.path()).load().unwrap(), "{contents}");
    }
}

/// ts: each connection request is announced once, by device name and without its code
#[test]
fn each_connection_request_is_announced_once_by_device_name_and_without_its_code() {
    let harness = Harness::new(true, false);
    harness.set_prompts(vec![prompt("pairreq_a", "Travel MacBook")]);
    harness.notify();
    harness.notify();
    harness.set_prompts(vec![prompt("pairreq_a", "Travel MacBook"), prompt("pairreq_b", "Studio Linux")]);
    harness.notify();

    assert_eq!(harness.broadcasts(), 3);
    assert_eq!(
        shown_pairs(&harness),
        vec![
            (
                "Connection request".to_owned(),
                "Travel MacBook wants to control this Mac. Open Aiden to compare the code.".to_owned()
            ),
            (
                "Connection request".to_owned(),
                "Studio Linux wants to control this Mac. Open Aiden to compare the code.".to_owned()
            ),
        ]
    );
    assert!(harness.shown().lock().unwrap().iter().all(|shown| !shown.body.contains("123456")));

    let click = {
        let shown = harness.shown().lock().unwrap();
        shown[0].click.clone()
    };
    click();
    assert_eq!(harness.focused(), 1);
}

/// ts: a request that closes and a new one that arrives are told apart
#[test]
fn a_request_that_closes_and_a_new_one_that_arrives_are_told_apart() {
    let harness = Harness::new(true, false);
    harness.set_prompts(vec![prompt("pairreq_a", "Travel MacBook")]);
    harness.notify();
    harness.set_prompts(vec![]);
    harness.notify();
    harness.set_prompts(vec![prompt("pairreq_c", "Travel MacBook")]);
    harness.notify();
    assert_eq!(harness.shown().lock().unwrap().len(), 2);
}

/// ts: notification failures still refresh the app and report only the phase
#[test]
fn notification_failures_still_refresh_the_app_and_report_only_the_phase() {
    let unsupported = Harness::new(false, false);
    unsupported.set_prompts(vec![prompt("pairreq_a", "Travel MacBook")]);
    unsupported.notify();
    assert_eq!(unsupported.broadcasts(), 1);
    assert_eq!(unsupported.shown().lock().unwrap().len(), 0);

    let failing = Harness::new(true, true);
    failing.set_prompts(vec![prompt("pairreq_a", "Travel MacBook")]);
    failing.notify();
    assert_eq!(failing.broadcasts(), 1);
    assert_eq!(failing.errors(), vec!["delivery".to_owned()]);
}
