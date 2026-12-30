//! port-of: renderer/main/peer-project-clone-dialog.test.tsx

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_feature_peers::peer_project_clone_dialog::{
    PEER_CLONE_DIALOG_KEY, PeerCloneTransferIpc, PeerCloneTransferOutcome, PeerCloneTransferRefs,
    PeerProjectCloneDialogState, PeerProjectCloneHandlers, peer_project_clone_dialog, peer_project_environment_files,
    run_peer_clone_transfer,
};
use aiden_json::{Value, json};
use aiden_peer::hosts::host_resources::HostBrowserRoot;
use aiden_peer::types::PeerOperationOutcome;
use aiden_peer::types::{
    PEER_PROJECT_CLONE_FEATURE, PeerConnectionState, PeerFeedState, PeerHostStatus, PeerHostView, PeerProjectFileInfo,
    PeerProjectSource, PeerSupervisorState,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, el};
use tokio::sync::oneshot;

use super::{kit, states};

fn source() -> PeerProjectSource {
    PeerProjectSource {
        name: "Widget".to_owned(),
        repository_name: "widget".to_owned(),
        url: "https://example.invalid/widget.git".to_owned(),
        files: vec![
            PeerProjectFileInfo { name: ".env".to_owned(), bytes: 42 },
            PeerProjectFileInfo { name: ".dev.vars".to_owned(), bytes: 5 },
        ],
    }
}

fn studio_host() -> PeerHostView {
    PeerHostView {
        id: "studio".to_owned(),
        name: "Studio".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec![PEER_PROJECT_CLONE_FEATURE.to_owned()],
        capabilities: vec!["workspace:manage".to_owned(), "workspace:browse".to_owned()],
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    }
}

fn studio_status() -> PeerHostStatus {
    PeerHostStatus {
        host_id: "studio".to_owned(),
        generation: 1,
        state: PeerSupervisorState::Connected { since: 1 },
        feed: PeerFeedState::Live,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

struct EnvFilesState {
    source: PeerProjectSource,
    selected: BTreeSet<String>,
    disabled: bool,
}

fn env_files_view(s: &EnvFilesState, _: &mut Cx<EnvFilesState>) -> El {
    let (p, t, _) = kit();
    peer_project_environment_files::<EnvFilesState>(Some(&s.source), &s.selected, s.disabled, |_, _| {}, &p, &t)
}

/// ts: environment-file consent starts unchecked, names the secret risk, and disables edits during a clone
#[test]
fn environment_file_consent_starts_unchecked_names_the_secret_risk_and_disables_edits_during_a_clone() {
    let mut h_initial = Harness::mount(
        EnvFilesState { source: source(), selected: BTreeSet::new(), disabled: false },
        env_files_view,
        (600.0, 400.0),
        false,
    );
    h_initial.settle();
    let cbs: Vec<_> = h_initial.elements().into_iter().filter(|e| e.role == "checkbox").collect();
    assert_eq!(cbs.len(), 2);
    assert!(!states(&h_initial, "checkbox", ".env").iter().any(|s| s == "checked"));
    assert!(!states(&h_initial, "checkbox", ".dev.vars").iter().any(|s| s == "checked"));
    let texts: String = h_initial.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ");
    assert!(texts.contains("may contain secrets"), "got: {texts}");
    assert!(texts.contains("Nothing is selected by default"), "got: {texts}");

    let mut h_disabled = Harness::mount(
        EnvFilesState { source: source(), selected: BTreeSet::from([".dev.vars".to_owned()]), disabled: true },
        env_files_view,
        (600.0, 400.0),
        false,
    );
    h_disabled.settle();
    assert!(states(&h_disabled, "checkbox", ".dev.vars").iter().any(|s| s == "checked"));
    assert!(states(&h_disabled, "checkbox", ".env").iter().any(|s| s == "disabled"));
    assert!(states(&h_disabled, "checkbox", ".dev.vars").iter().any(|s| s == "disabled"));
}

/// The dialog's IPC as the TS test installs it (`installBotTestIpc`): `selectFolder` answers at
/// once or waits on `selection_gate`, `workspaces:peerClone` records its input and answers at
/// once or waits on `finish`, `workspaces:peerCloneCancel` counts.
#[derive(Default)]
struct FakeCloneIpc {
    select_calls: AtomicUsize,
    selection_gate: Mutex<Option<oneshot::Receiver<()>>>,
    transfer: Mutex<Vec<Value>>,
    finish: Mutex<Option<oneshot::Receiver<PeerOperationOutcome>>>,
    cancel: AtomicUsize,
}

#[async_trait::async_trait]
impl PeerCloneTransferIpc for FakeCloneIpc {
    async fn select_folder(&self, _location: &str) -> Result<String, String> {
        self.select_calls.fetch_add(1, Ordering::SeqCst);
        let gate = self.selection_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            drop(gate.await);
        }
        Ok(format!("sel_{}", "a".repeat(43)))
    }
    async fn peer_clone(&self, input: Value) -> Result<PeerOperationOutcome, String> {
        self.transfer.lock().unwrap().push(input);
        let finish = self.finish.lock().unwrap().take();
        match finish {
            Some(finish) => finish.await.map_err(|_| "dropped".to_owned()),
            None => Ok(PeerOperationOutcome::ok(json!({ "id": "cloned", "name": "Widget" }))),
        }
    }
    fn cancel_peer_clone(&self, _clone_id: &str) {
        self.cancel.fetch_add(1, Ordering::SeqCst);
    }
}

struct DialogHarnessState {
    dialog: Option<PeerProjectCloneDialogState>,
    hosts: Vec<PeerHostView>,
    statuses: Vec<PeerHostStatus>,
    refs: Arc<PeerCloneTransferRefs>,
    ipc: Arc<FakeCloneIpc>,
    rt: tokio::runtime::Handle,
    settled: Arc<Mutex<Vec<(String, PeerCloneTransferOutcome)>>>,
    created: Vec<String>,
}

fn dialog_view(s: &DialogHarnessState, _: &mut Cx<DialogHarnessState>) -> El {
    let (p, t, m) = kit();
    let Some(dialog) = s.dialog.as_ref() else { return el() };
    peer_project_clone_dialog::<DialogHarnessState>(
        dialog,
        &s.hosts,
        &s.statuses,
        (800.0, 600.0),
        PeerProjectCloneHandlers {
            on_select_host: Box::new(|s, id, _| {
                if let Some(d) = s.dialog.as_mut() {
                    d.target_host_id = Some(id.to_owned());
                }
            }),
            on_open_place: Box::new(|s, place, _| {
                if let Some(d) = s.dialog.as_mut() {
                    d.place = place;
                }
            }),
            on_load_more: Box::new(|_, _| {}),
            on_toggle_file: Box::new(|s, name| {
                if let Some(d) = s.dialog.as_mut() {
                    d.toggle_file(name);
                }
            }),
            // `submit`: the shared transfer, spawned as the desktop spawns it.
            on_submit: Box::new(|s, _| {
                let clone_id = "clone_0000000001".to_owned();
                let Some(request) = s.dialog.as_mut().and_then(|d| d.start_transfer(&s.refs, &clone_id, &s.hosts))
                else {
                    return;
                };
                let (ipc, refs, settled) = (Arc::clone(&s.ipc), Arc::clone(&s.refs), Arc::clone(&s.settled));
                s.rt.spawn(async move {
                    let outcome = run_peer_clone_transfer(&*ipc, &refs, request).await;
                    settled.lock().unwrap().push((clone_id, outcome));
                });
            }),
            on_stop: Box::new(|s, _| {
                if let Some(d) = s.dialog.as_mut() {
                    d.stop_requested = true;
                }
                s.refs.stop(&*s.ipc);
            }),
            on_close: Box::new(|s, _| s.dialog = None),
        },
        &m,
        &p,
        &t,
    )
    .unwrap_or_else(el)
}

fn mount_dialog(rt: &tokio::runtime::Runtime, ipc: Arc<FakeCloneIpc>) -> Harness<DialogHarnessState> {
    let mut dialog = PeerProjectCloneDialogState::open_for("local");
    dialog.target_host_id = Some("studio".to_owned());
    dialog.source_loading = false;
    dialog.source = Some(source());
    dialog.roots = vec![HostBrowserRoot { id: "root".into(), label: "Projects".into(), location: "loc_root".into() }];
    let state = DialogHarnessState {
        dialog: Some(dialog),
        hosts: vec![studio_host()],
        statuses: vec![studio_status()],
        refs: Arc::new(PeerCloneTransferRefs::default()),
        ipc,
        rt: rt.handle().clone(),
        settled: Arc::default(),
        created: Vec::new(),
    };
    let mut h = Harness::mount(state, dialog_view, (800.0, 600.0), false);
    h.settle();
    h
}

/// Drives the current-thread runtime until the spawned transfer has run as far as it can
/// (`await act(...)`), then lands what settled as the app's background poll does: `onCreated`
/// records `host/workspace` and closes the dialog.
fn settle(rt: &tokio::runtime::Runtime, h: &mut Harness<DialogHarnessState>) {
    rt.block_on(async {
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
    });
    h.update(|s, _| {
        let settled: Vec<_> = s.settled.lock().unwrap().drain(..).collect();
        for (clone_id, outcome) in settled {
            let Some(d) = s.dialog.as_mut() else { continue };
            if let Some((host_id, workspace_id, _)) = d.finish_transfer(&clone_id, outcome) {
                s.created.push(format!("{host_id}/{workspace_id}"));
                s.dialog = None;
            }
        }
    });
    h.settle();
}

fn alert_text(h: &Harness<DialogHarnessState>) -> String {
    h.elements().into_iter().find(|e| e.role == "alert").and_then(|e| e.text).unwrap_or_default()
}

fn click(h: &mut Harness<DialogHarnessState>, role: &str, name: &str) {
    let mut node = h.by_role(role, name).unwrap_or_else(|| panic!("{role} {name}"));
    // A control below the dialog body's fold is scrolled to first, as a person would.
    if !h.hittable(&node) {
        assert!(h.wheel(&format!("{PEER_CLONE_DIALOG_KEY}-body"), -2_000.0));
        h.settle();
        node = h.by_role(role, name).unwrap_or_else(|| panic!("{role} {name}"));
        assert!(h.hittable(&node), "{role} {name} is reachable after scrolling the dialog body");
    }
    h.click_node(&node);
    h.settle();
}

/// ts: the real clone dialog waits for folder approval and sends only explicit environment choices
#[test]
fn the_real_clone_dialog_waits_for_folder_approval_and_sends_only_explicit_environment_choices() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    for stopped in [false, true] {
        let ipc = Arc::new(FakeCloneIpc::default());
        let (finish, finished) = oneshot::channel();
        *ipc.finish.lock().unwrap() = Some(finished);
        let mut h = mount_dialog(&rt, Arc::clone(&ipc));
        assert!(h.by_role("button", "Projects").is_some());
        assert!(states(&h, "button", "Clone project").iter().any(|s| s == "disabled"));
        assert!(!states(&h, "checkbox", ".env").iter().any(|s| s == "checked"));
        click(&mut h, "button", "Projects");
        settle(&rt, &mut h);
        assert!(!states(&h, "button", "Clone project").iter().any(|s| s == "disabled"));
        click(&mut h, "checkbox", ".dev.vars");
        click(&mut h, "button", "Clone project");
        settle(&rt, &mut h);
        let transfer = ipc.transfer.lock().unwrap().clone();
        assert_eq!(transfer.len(), 1);
        assert_eq!(transfer[0].get("files"), Some(&json!([".dev.vars"])));
        assert!(states(&h, "checkbox", ".env").iter().any(|s| s == "disabled"), "the fieldset is disabled");
        if stopped {
            click(&mut h, "button", "Stop");
            settle(&rt, &mut h);
            assert_eq!(ipc.cancel.load(Ordering::SeqCst), 1);
        }
        finish.send(PeerOperationOutcome::ok(json!({ "id": "cloned", "name": "Widget" }))).unwrap();
        settle(&rt, &mut h);
        let expected: Vec<String> = if stopped { Vec::new() } else { vec!["studio/cloned".to_owned()] };
        assert_eq!(h.state().created, expected);
        if stopped {
            assert!(alert_text(&h).contains("finished before cancellation"), "{}", alert_text(&h));
        }
        assert_eq!(ipc.select_calls.load(Ordering::SeqCst), 1);
    }
}

/// ts: Stop or unmount during folder selection never starts a later clone
#[test]
fn stop_or_unmount_during_folder_selection_never_starts_a_later_clone() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    for cancel in ["stop", "unmount"] {
        let ipc = Arc::new(FakeCloneIpc::default());
        let (release_selection, selection) = oneshot::channel();
        *ipc.selection_gate.lock().unwrap() = Some(selection);
        let mut h = mount_dialog(&rt, Arc::clone(&ipc));
        click(&mut h, "button", "Projects");
        settle(&rt, &mut h);
        assert!(!states(&h, "button", "Clone project").iter().any(|s| s == "disabled"));
        click(&mut h, "button", "Clone project");
        settle(&rt, &mut h);
        assert_eq!(ipc.select_calls.load(Ordering::SeqCst), 1, "selection started");
        if cancel == "stop" {
            click(&mut h, "button", "Stop");
        } else {
            // The dialog goes away (`mounted.unmount()`).
            h.update(|s, _| {
                s.dialog = None;
                s.refs.unmount(&*s.ipc);
            });
        }
        release_selection.send(()).unwrap();
        settle(&rt, &mut h);
        assert_eq!(ipc.cancel.load(Ordering::SeqCst), 1);
        assert_eq!(ipc.transfer.lock().unwrap().len(), 0, "{cancel}");
        assert!(h.state().created.is_empty());
        if cancel == "stop" {
            assert!(alert_text(&h).contains("transfer stopped"), "{}", alert_text(&h));
        }
    }
}
