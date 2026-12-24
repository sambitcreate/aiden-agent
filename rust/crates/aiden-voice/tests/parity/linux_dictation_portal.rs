//! port-of: main/services/linux-dictation-portal.test.ts

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_voice::portal::{
    BindOutcome, LinuxDictationPortal, PortalChild, PortalEvent, PortalKillSignal,
    linux_dictation_desktop_entry_available,
};

fn env(vars: &[(&str, &str)]) -> aiden_core::EnvSnapshot {
    aiden_core::EnvSnapshot::from_pairs(vars.iter().copied())
}

#[derive(Clone, Default)]
struct FakePortalChild {
    killed: Rc<Cell<bool>>,
    exited: Rc<Cell<bool>>,
    signals: Rc<RefCell<Vec<PortalKillSignal>>>,
    ignore_graceful: bool,
}

impl PortalChild for FakePortalChild {
    fn kill(&mut self, signal: PortalKillSignal) {
        self.killed.set(true);
        self.signals.borrow_mut().push(signal);
        if !self.ignore_graceful || signal == PortalKillSignal::SigKill {
            self.exited.set(true);
        }
    }
    fn has_exited(&self) -> bool {
        self.exited.get()
    }
}

fn send(portal: &mut LinuxDictationPortal<FakePortalChild>, gen_id: u64, kind: &str) {
    portal.feed_stdout(gen_id, &format!(r#"{{"type":"{kind}","triggerDescription":"Ctrl+Space"}}"#));
    portal.feed_stdout(gen_id, "\n");
}

/// ts: portal binds explicitly and deduplicates down/up edges
#[test]
fn portal_binds_explicitly_and_deduplicates_down_up_edges() {
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let gen_id = portal.begin_bind(|| Ok(FakePortalChild::default()));
    send(&mut portal, gen_id, "bound");
    assert_eq!(portal.bind_outcome(), &BindOutcome::Bound { trigger_description: Some("Ctrl+Space".into()) });
    send(&mut portal, gen_id, "activated");
    send(&mut portal, gen_id, "activated");
    send(&mut portal, gen_id, "deactivated");
    send(&mut portal, gen_id, "deactivated");
    assert_eq!(portal.drain_events(), vec![PortalEvent::Activated, PortalEvent::Deactivated]);
    portal.close();
}

/// ts: portal accepts an empty desktop trigger description as unknown display text
#[test]
fn portal_accepts_empty_desktop_trigger_description_as_unknown_display_text() {
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let gen_id = portal.begin_bind(|| Ok(FakePortalChild::default()));
    portal.feed_stdout(gen_id, "{\"type\":\"bound\",\"triggerDescription\":\"  \"}\n");
    assert_eq!(portal.bind_outcome(), &BindOutcome::Bound { trigger_description: None });
    assert!(portal.active());
    portal.close();
}

/// ts: portal setup availability requires discoverable installed desktop metadata
#[test]
fn portal_setup_availability_requires_discoverable_installed_desktop_metadata() {
    let mut visited = Vec::new();
    let available = linux_dictation_desktop_entry_available(&env(&[("HOME", "/home/aiden")]), |candidate| {
        visited.push(candidate.to_owned());
        candidate.starts_with("/home/aiden/")
    });
    assert!(available);
    assert_eq!(visited.last().unwrap(), "/home/aiden/.local/share/applications/com.sambitcreate.aiden-agent.desktop");
    assert!(!linux_dictation_desktop_entry_available(&env(&[]), |_| false));
}

/// Every path looked at, in order, when nothing is installed.
fn desktop_entry_candidates(vars: &[(&str, &str)]) -> Vec<String> {
    let mut visited = Vec::new();
    assert!(!linux_dictation_desktop_entry_available(&env(vars), |candidate| {
        visited.push(candidate.to_owned());
        false
    }));
    visited
}

/// rust-only (a main v0.74 title): portal desktop entry lookup honors XDG_DATA_HOME and XDG_DATA_DIRS
#[test]
fn portal_desktop_entry_lookup_honors_xdg_data_home_and_xdg_data_dirs() {
    const ENTRY: &str = "applications/com.sambitcreate.aiden-agent.desktop";
    let under = |dirs: &[&str]| dirs.iter().map(|dir| format!("{dir}/{ENTRY}")).collect::<Vec<_>>();
    assert_eq!(
        desktop_entry_candidates(&[
            ("HOME", "/home/aiden"),
            ("XDG_DATA_HOME", "/home/aiden/custom-data"),
            ("XDG_DATA_DIRS", "/opt/omarchy/share:/var/lib/flatpak/exports/share:/usr/share"),
        ]),
        under(&["/home/aiden/custom-data", "/opt/omarchy/share", "/var/lib/flatpak/exports/share", "/usr/share"])
    );
    // Relative XDG paths are ignored per the XDG Base Directory specification.
    assert_eq!(
        desktop_entry_candidates(&[
            ("HOME", "/home/aiden"),
            ("XDG_DATA_HOME", "relative/share"),
            ("XDG_DATA_DIRS", "relative/dir::/usr/share"),
        ]),
        under(&["/home/aiden/.local/share", "/usr/share"])
    );
    assert_eq!(
        desktop_entry_candidates(&[("HOME", "/home/aiden")]),
        under(&["/home/aiden/.local/share", "/usr/local/share", "/usr/share"])
    );
}

/// ts: cancelled setup cannot activate from delayed stale process messages
#[test]
fn cancelled_setup_cannot_activate_from_delayed_stale_process_messages() {
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let first = portal.begin_bind(|| Ok(FakePortalChild::default()));
    portal.close();
    assert!(matches!(portal.bind_outcome(), BindOutcome::Failed(msg) if msg.contains("cancelled")));

    let second = portal.begin_bind(|| Ok(FakePortalChild::default()));
    send(&mut portal, first, "bound");
    send(&mut portal, first, "activated");
    assert!(!portal.active());
    send(&mut portal, second, "bound");
    portal.on_exit(first);
    assert!(portal.active());
    assert!(portal.drain_events().is_empty());
    portal.close();
}

/// ts: session loss fires once and ignores all following events
#[test]
fn session_loss_fires_once_and_ignores_all_following_events() {
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let gen_id = portal.begin_bind(|| Ok(FakePortalChild::default()));
    send(&mut portal, gen_id, "bound");
    send(&mut portal, gen_id, "activated");
    portal.on_exit(gen_id);
    send(&mut portal, gen_id, "deactivated");
    portal.on_error(gen_id);
    assert_eq!(portal.drain_events(), vec![PortalEvent::Activated, PortalEvent::Lost]);
    assert!(!portal.active());
}

/// ts: unbound events and oversized protocol messages fail closed
#[test]
fn unbound_events_and_oversized_protocol_messages_fail_closed() {
    for input in ["{\"type\":\"activated\"}\n".to_owned(), "x".repeat(4097)] {
        let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
        let gen_id = portal.begin_bind(|| Ok(FakePortalChild::default()));
        portal.feed_stdout(gen_id, &input);
        assert!(matches!(portal.bind_outcome(), BindOutcome::Failed(_)));
        assert!(!portal.active());
        assert!(portal.drain_events().is_empty());
    }
}

/// ts: an unknown informational event keeps the bound shortcut, and an explicit error or close ends it
#[test]
fn unknown_informational_event_keeps_bound_shortcut_and_explicit_error_or_close_ends_it() {
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let gen_id = portal.begin_bind(|| Ok(FakePortalChild::default()));
    send(&mut portal, gen_id, "progress");
    send(&mut portal, gen_id, "bound");
    send(&mut portal, gen_id, "shortcuts-changed");
    send(&mut portal, gen_id, "activated");
    assert!(portal.active());
    assert_eq!(portal.drain_events(), vec![PortalEvent::Activated]);
    portal.feed_stdout(gen_id, "{\"type\":\"error\",\"code\":\"session-closed\"}\n");
    assert!(!portal.active());
    assert_eq!(portal.drain_events(), vec![PortalEvent::Lost]);

    let mut second = LinuxDictationPortal::<FakePortalChild>::new();
    let g2 = second.begin_bind(|| Ok(FakePortalChild::default()));
    send(&mut second, g2, "closed");
    assert!(matches!(second.bind_outcome(), BindOutcome::Failed(m) if m.contains("ended or became unavailable")));
}

/// ts: permission request timeout kills its owner
#[test]
fn permission_request_timeout_kills_its_owner() {
    let child = FakePortalChild::default();
    let killed = Rc::clone(&child.killed);
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let gen_id = portal.begin_bind(|| Ok(child));
    portal.on_timeout(gen_id);
    assert!(matches!(portal.bind_outcome(), BindOutcome::Failed(m) if m.contains("timed out")));
    assert!(killed.get());
    assert!(!portal.active());
}

/// ts: stdin failure ends bound authority without an unhandled stream error
#[test]
fn stdin_failure_ends_bound_authority_without_unhandled_stream_error() {
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let gen_id = portal.begin_bind(|| Ok(FakePortalChild::default()));
    send(&mut portal, gen_id, "bound");
    portal.on_stdin_error(gen_id);
    assert!(!portal.active());
    assert_eq!(portal.drain_events(), vec![PortalEvent::Lost]);
}

/// ts: closing a helper that ignores graceful shutdown escalates to SIGKILL
#[test]
fn closing_helper_that_ignores_graceful_shutdown_escalates_to_sigkill() {
    let child = FakePortalChild { ignore_graceful: true, ..FakePortalChild::default() };
    let signals = Rc::clone(&child.signals);
    let mut portal = LinuxDictationPortal::<FakePortalChild>::new();
    let gen_id = portal.begin_bind(|| Ok(child));
    send(&mut portal, gen_id, "bound");
    portal.close();
    portal.escalate_kill_if_still_running();
    assert_eq!(*signals.borrow(), vec![PortalKillSignal::Default, PortalKillSignal::SigKill]);
}
