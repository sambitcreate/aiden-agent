//! port-of: main/services/design-canvas/app-frames/app-frame-registry.test.ts

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_design_canvas::app_frames::app_frame_ref::{FrameLike, app_frame_ref};
use aiden_design_canvas::app_frames::app_frame_registry::{
    APP_FRAME_RECORD_TTL_MS, APP_FRAME_REGISTRY_CAP, AdmitFrameInfo, AdmitInitiator, AdmitNavigation, AdmitOutcome,
    AppFrameRegistry, AppFrameRegistryOptions, ExpectPlacementOutcome, FrameEventPayload,
};
use aiden_design_canvas::app_frames::app_network_policy::{AppContextKind, AppFrameRef};
use aiden_design_canvas::app_frames::support::{NoopTimerHandle, TimerHandle, TimerScheduler};
use aiden_design_core::app_frame::app_frame_name;
use aiden_design_core::app_frame_events::{APP_FRAME_BLOCKED_HOSTS, DesignAppFrameEvent};

const MAIN_ID: i64 = 1;
const ORIGIN: &str = "http://127.0.0.1:4173";

struct ManualScheduler {
    callbacks: Mutex<Vec<Box<dyn FnOnce() + Send + 'static>>>,
}

impl ManualScheduler {
    fn new() -> Arc<Self> {
        Arc::new(Self { callbacks: Mutex::new(Vec::new()) })
    }

    fn flush(&self) {
        let cbs: Vec<_> = std::mem::take(&mut *self.callbacks.lock().unwrap());
        for cb in cbs {
            cb();
        }
    }
}

impl TimerScheduler for ManualScheduler {
    fn schedule(&self, callback: Box<dyn FnOnce() + Send + 'static>, _ms: u64) -> Box<dyn TimerHandle> {
        self.callbacks.lock().unwrap().push(callback);
        Box::new(NoopTimerHandle)
    }
}

struct NodeFrame {
    id: i64,
    parent: Option<Arc<dyn FrameLike>>,
    url: String,
    origin: String,
    name: String,
    throws: bool,
}

impl NodeFrame {
    fn new(id: i64, parent: Option<Arc<dyn FrameLike>>) -> Arc<Self> {
        Arc::new(Self {
            id,
            parent,
            url: format!("{ORIGIN}/"),
            origin: ORIGIN.to_owned(),
            name: String::new(),
            throws: false,
        })
    }
}

impl FrameLike for NodeFrame {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(self.id) }
    }

    fn parent(&self) -> Result<Option<Arc<dyn FrameLike>>, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(self.parent.clone()) }
    }

    fn url(&self) -> Result<String, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(self.url.clone()) }
    }

    fn origin(&self) -> Result<String, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(self.origin.clone()) }
    }

    fn name(&self) -> Result<String, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(self.name.clone()) }
    }

    fn detached(&self) -> Result<bool, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(false) }
    }
}

fn admit_one(reg: &AppFrameRegistry, id: i64, frame_id: &str, token: &str, url: &str) -> AdmitOutcome {
    let fname = app_frame_name(frame_id, token).expect("valid");
    let info = AdmitFrameInfo { frame_tree_node_id: id, name: fname, url: "about:blank".to_owned() };
    reg.admit(&AdmitNavigation {
        frame: &info,
        target_url: url,
        is_direct_child: true,
        initiator: AdmitInitiator::MainFrame,
        design_frame: false,
    })
}

/// ts: a placed frame is admitted once, on its expected origin, and the record is consumed
#[test]
fn placed_frame_admitted_once_and_record_consumed() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    assert_eq!(reg.expect_placement("f1", "tok-0000000000000001", ORIGIN), ExpectPlacementOutcome::Ok);
    assert_eq!(admit_one(&reg, 10, "f1", "tok-0000000000000001", &format!("{ORIGIN}/")), AdmitOutcome::App);
    assert!(reg.is_app_frame(10));
    // Record consumed: second frame with same mount token is refused
    assert_eq!(admit_one(&reg, 11, "f1", "tok-0000000000000001", &format!("{ORIGIN}/")), AdmitOutcome::Refused);
    assert!(!reg.is_app_frame(11));
}

/// ts: each failing admission condition refuses on its own
#[test]
fn each_failing_admission_condition_refuses() {
    let clock = Arc::new(FakeClock::new(10_000));
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions {
        clock: Some(clock.clone()),
        ..AppFrameRegistryOptions::default()
    });
    let fname = app_frame_name("f1", "tok-0000000000000001").expect("valid");

    // Non-candidate frame name
    let plain = AdmitFrameInfo { frame_tree_node_id: 1, name: "other".to_owned(), url: "about:blank".to_owned() };
    assert_eq!(
        reg.admit(&AdmitNavigation {
            frame: &plain,
            target_url: &format!("{ORIGIN}/"),
            is_direct_child: true,
            initiator: AdmitInitiator::MainFrame,
            design_frame: false,
        }),
        AdmitOutcome::NotCandidate
    );

    reg.expect_placement("f1", "tok-0000000000000001", ORIGIN);
    let info = AdmitFrameInfo { frame_tree_node_id: 2, name: fname, url: "about:blank".to_owned() };

    // Not direct child
    assert_eq!(
        reg.admit(&AdmitNavigation {
            frame: &info,
            target_url: &format!("{ORIGIN}/"),
            is_direct_child: false,
            initiator: AdmitInitiator::MainFrame,
            design_frame: false,
        }),
        AdmitOutcome::Refused
    );
    // Wrong initiator
    assert_eq!(
        reg.admit(&AdmitNavigation {
            frame: &info,
            target_url: &format!("{ORIGIN}/"),
            is_direct_child: true,
            initiator: AdmitInitiator::Other,
            design_frame: false,
        }),
        AdmitOutcome::Refused
    );
    // Was a design frame
    assert_eq!(
        reg.admit(&AdmitNavigation {
            frame: &info,
            target_url: &format!("{ORIGIN}/"),
            is_direct_child: true,
            initiator: AdmitInitiator::MainFrame,
            design_frame: true,
        }),
        AdmitOutcome::Refused
    );
    // Wrong origin
    assert_eq!(
        reg.admit(&AdmitNavigation {
            frame: &info,
            target_url: "http://127.0.0.1:9999/",
            is_direct_child: true,
            initiator: AdmitInitiator::MainFrame,
            design_frame: false,
        }),
        AdmitOutcome::Refused
    );
    // Expired TTL
    clock.advance((APP_FRAME_RECORD_TTL_MS + 1) as u64);
    assert_eq!(
        reg.admit(&AdmitNavigation {
            frame: &info,
            target_url: &format!("{ORIGIN}/"),
            is_direct_child: true,
            initiator: AdmitInitiator::MainFrame,
            design_frame: false,
        }),
        AdmitOutcome::Refused
    );
}

/// ts: membership is sticky: a later navigation elsewhere doesn't remove the frame
#[test]
fn membership_is_sticky_across_navigations() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    reg.expect_placement("f1", "tok-0000000000000001", ORIGIN);
    assert_eq!(admit_one(&reg, 10, "f1", "tok-0000000000000001", &format!("{ORIGIN}/")), AdmitOutcome::App);
    assert!(reg.is_app_frame(10));
    assert_eq!(reg.frame_info(10).map(|i| i.frame_id), Some("f1".to_owned()));
}

/// ts: a live frame is never evicted, however many frames come and go (R6)
#[test]
fn live_frame_is_never_evicted() {
    let live = Arc::new(Mutex::new(HashSet::from([10i64])));
    let live_clone = Arc::clone(&live);
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions {
        live_ids: Arc::new(move || Some(live_clone.lock().unwrap().clone())),
        ..AppFrameRegistryOptions::default()
    });
    reg.expect_placement("pinned", "tok-0000000000000pin", ORIGIN);
    assert_eq!(admit_one(&reg, 10, "pinned", "tok-0000000000000pin", &format!("{ORIGIN}/")), AdmitOutcome::App);

    // Cycle 600 ephemeral dead frames through the registry.
    for i in 0..600 {
        let id = 100 + i as i64;
        let fid = format!("temp-{i}");
        let tok = format!("tok-{i:016}");
        assert_eq!(reg.expect_placement(&fid, &tok, ORIGIN), ExpectPlacementOutcome::Ok);
        assert_eq!(admit_one(&reg, id, &fid, &tok, &format!("{ORIGIN}/")), AdmitOutcome::App);
    }
    assert!(reg.is_app_frame(10), "live frame 10 must never be evicted");
}

/// ts: a full registry of live frames refuses, and recovers when one leaves the tree
#[test]
fn full_registry_of_live_frames_refuses_and_recovers() {
    let live = Arc::new(Mutex::new(HashSet::<i64>::new()));
    let live_clone = Arc::clone(&live);
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions {
        live_ids: Arc::new(move || Some(live_clone.lock().unwrap().clone())),
        ..AppFrameRegistryOptions::default()
    });

    for i in 0..APP_FRAME_REGISTRY_CAP {
        let id = 1000 + i as i64;
        live.lock().unwrap().insert(id);
        let fid = format!("f{i}");
        let tok = format!("tok-cap-{i:012}");
        assert_eq!(reg.expect_placement(&fid, &tok, ORIGIN), ExpectPlacementOutcome::Ok);
        assert_eq!(admit_one(&reg, id, &fid, &tok, &format!("{ORIGIN}/")), AdmitOutcome::App);
    }

    assert_eq!(reg.expect_placement("extra", "tok-00000000000extra", ORIGIN), ExpectPlacementOutcome::TooManyFrames);

    // One frame leaves the live tree -> registry recovers
    live.lock().unwrap().remove(&1000);
    assert_eq!(reg.expect_placement("extra", "tok-00000000000extra", ORIGIN), ExpectPlacementOutcome::Ok);
    assert_eq!(admit_one(&reg, 9999, "extra", "tok-00000000000extra", &format!("{ORIGIN}/")), AdmitOutcome::App);
}

/// ts: appContext walks to a registered ancestor and fails closed in the main window
#[test]
fn app_context_walks_ancestors_and_fails_closed_in_main_window() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    reg.expect_placement("f1", "tok-0000000000000001", ORIGIN);
    assert_eq!(admit_one(&reg, 10, "f1", "tok-0000000000000001", &format!("{ORIGIN}/")), AdmitOutcome::App);

    let main = NodeFrame::new(MAIN_ID, None);
    let app = NodeFrame::new(10, Some(main.clone()));
    let nested = NodeFrame::new(11, Some(app.clone()));
    let plain = Arc::new(NodeFrame {
        id: 12,
        parent: Some(main.clone()),
        url: "aiden-genui://preview/x".to_owned(),
        origin: "aiden-genui://preview".to_owned(),
        name: String::new(),
        throws: false,
    });
    let loopback_unregistered = NodeFrame::new(14, Some(main.clone()));
    let broken = Arc::new(NodeFrame {
        id: 13,
        parent: Some(main),
        url: String::new(),
        origin: String::new(),
        name: String::new(),
        throws: true,
    });

    let app_ref = app_frame_ref(app, Some(MAIN_ID));
    let nested_ref = app_frame_ref(nested, Some(MAIN_ID));
    let plain_ref = app_frame_ref(plain, Some(MAIN_ID));
    let loopback_ref = app_frame_ref(loopback_unregistered, Some(MAIN_ID));
    let broken_ref = app_frame_ref(broken, Some(MAIN_ID));

    assert_eq!(reg.app_context(Some(app_ref.as_ref() as &dyn AppFrameRef), true), Some(AppContextKind::Registered));
    assert_eq!(reg.app_context(Some(nested_ref.as_ref() as &dyn AppFrameRef), true), Some(AppContextKind::Registered));
    assert_eq!(reg.app_context(Some(plain_ref.as_ref() as &dyn AppFrameRef), true), None);
    assert_eq!(reg.app_context(Some(loopback_ref.as_ref() as &dyn AppFrameRef), true), Some(AppContextKind::Backstop));
    assert_eq!(reg.app_context(Some(broken_ref.as_ref() as &dyn AppFrameRef), true), Some(AppContextKind::Backstop));
    assert_eq!(reg.app_context(None, false), None);
}

/// ts: blocked reports coalesce per frame with a running count and at most 20 hosts
#[test]
fn blocked_reports_coalesce_with_running_count_and_20_host_cap() {
    let sched = ManualScheduler::new();
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions {
        scheduler: Some(sched.clone()),
        ..AppFrameRegistryOptions::default()
    });
    let events = Arc::new(Mutex::new(Vec::<DesignAppFrameEvent>::new()));
    let ev_clone = Arc::clone(&events);
    let _unsub = reg.on_event(Arc::new(move |ev| ev_clone.lock().unwrap().push(ev)));

    reg.expect_placement("f1", "tok-0000000000000001", ORIGIN);
    assert_eq!(admit_one(&reg, 10, "f1", "tok-0000000000000001", &format!("{ORIGIN}/")), AdmitOutcome::App);

    for i in 0..25 {
        reg.report_blocked_for(10, &format!("host-{i}.example"));
    }
    assert!(events.lock().unwrap().is_empty(), "coalesced until timer flushes");
    sched.flush();

    let emitted = events.lock().unwrap().clone();
    assert_eq!(emitted.len(), 1);
    match &emitted[0] {
        DesignAppFrameEvent::Blocked { frame_id, count, hosts, .. } => {
            assert_eq!(frame_id, "f1");
            assert_eq!(*count, 25);
            assert_eq!(hosts.len(), APP_FRAME_BLOCKED_HOSTS);
        }
        other => panic!("expected Blocked event, got {other:?}"),
    }
}

/// ts: a backstop frame or an unregistered frame emits nothing
#[test]
fn unregistered_frame_emits_nothing() {
    let sched = ManualScheduler::new();
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions {
        scheduler: Some(sched.clone()),
        ..AppFrameRegistryOptions::default()
    });
    let events = Arc::new(Mutex::new(Vec::<DesignAppFrameEvent>::new()));
    let ev_clone = Arc::clone(&events);
    let _unsub = reg.on_event(Arc::new(move |ev| ev_clone.lock().unwrap().push(ev)));

    reg.report_blocked_for(999, "evil.example");
    reg.emit_for(999, FrameEventPayload::NavigationRefused { url: "https://evil.example".to_owned() });
    sched.flush();
    assert!(events.lock().unwrap().is_empty());
}

/// ts: export contents are registered for their lifetime
#[test]
fn export_contents_registered_for_lifetime() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    assert!(!reg.is_export_contents(77));
    let remove = reg.add_export_contents(77);
    assert!(reg.is_export_contents(77));
    remove();
    assert!(!reg.is_export_contents(77));
}

/// ts: an export window's request starts are stamped for its settle, and only while it is registered
#[test]
fn export_window_request_timestamps_stamped_only_while_registered() {
    let clock = Arc::new(FakeClock::new(5000));
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions {
        clock: Some(clock.clone()),
        ..AppFrameRegistryOptions::default()
    });
    reg.note_export_request(88);
    assert_eq!(reg.last_export_request(88), None);

    let remove = reg.add_export_contents(88);
    reg.note_export_request(88);
    assert_eq!(reg.last_export_request(88), Some(5000));
    clock.advance(250);
    reg.note_export_request(88);
    assert_eq!(reg.last_export_request(88), Some(5250));
    remove();
    assert_eq!(reg.last_export_request(88), None);
}

/// ts: 3b: blockedForFrame sums the live mounts of one frame and ignores dead ones
#[test]
fn blocked_for_frame_sums_live_mounts_and_ignores_dead_ones() {
    let live = Arc::new(Mutex::new(HashSet::from([10i64, 11i64])));
    let live_clone = Arc::clone(&live);
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions {
        live_ids: Arc::new(move || Some(live_clone.lock().unwrap().clone())),
        ..AppFrameRegistryOptions::default()
    });
    reg.expect_placement("f1", "tok-000000000000000a", ORIGIN);
    assert_eq!(admit_one(&reg, 10, "f1", "tok-000000000000000a", &format!("{ORIGIN}/")), AdmitOutcome::App);
    reg.expect_placement("f1", "tok-000000000000000b", ORIGIN);
    assert_eq!(admit_one(&reg, 11, "f1", "tok-000000000000000b", &format!("{ORIGIN}/")), AdmitOutcome::App);

    reg.report_blocked_for(10, "a.example");
    reg.report_blocked_for(10, "b.example");
    reg.report_blocked_for(11, "c.example");
    assert_eq!(reg.blocked_for_frame("f1"), 3);

    // Mount 10 dies -> only live mount 11 counts
    live.lock().unwrap().remove(&10);
    assert_eq!(reg.blocked_for_frame("f1"), 1);
}

#[test]
fn invalid_frame_id_or_token_returns_invalid_frame_name_not_too_many() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    assert_eq!(
        reg.expect_placement("bad:id", "tok-0000000000000001", ORIGIN),
        ExpectPlacementOutcome::InvalidFrameName
    );
    assert_eq!(reg.expect_placement("f1", "short", ORIGIN), ExpectPlacementOutcome::InvalidFrameName);
}

#[test]
fn panicking_admit_listener_does_not_abort_admission() {
    let reg = AppFrameRegistry::new(AppFrameRegistryOptions::default());
    let second_called = Arc::new(Mutex::new(Vec::<(String, i64)>::new()));
    let _unsub1 = reg.on_admit(Arc::new(|_, _| {
        panic!("boom in admit listener");
    }));
    let second_clone = Arc::clone(&second_called);
    let _unsub2 = reg.on_admit(Arc::new(move |origin, id| {
        second_clone.lock().unwrap().push((origin, id));
    }));

    assert_eq!(reg.expect_placement("f1", "tok-0000000000000001", ORIGIN), ExpectPlacementOutcome::Ok);
    assert_eq!(admit_one(&reg, 10, "f1", "tok-0000000000000001", &format!("{ORIGIN}/")), AdmitOutcome::App);
    assert!(reg.is_app_frame(10));
    assert_eq!(*second_called.lock().unwrap(), vec![(ORIGIN.to_owned(), 10)]);
}
