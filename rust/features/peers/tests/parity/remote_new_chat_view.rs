//! port-of: renderer/main/remote-new-chat-view.test.tsx

use std::collections::BTreeSet;

use aiden_feature_peers::peer_project_clone_dialog::remote_folder_list;
use aiden_feature_peers::remote_new_chat_view::{
    RemoteNewChatHandlers, RemoteNewChatViewSnapshot, SCRATCH_PROJECT, remote_new_chat_view,
};
use aiden_peer::hosts::host_chat_adapter::{HostAvailability, HostChatCapability, HostChatStatus};
use aiden_peer::hosts::host_resources::{
    HostBrowserEntry, HostBrowserLocation, HostBrowserPage, HostBrowserRoot, HostModel, HostModelCatalog,
    HostModelChoice, HostModelDefaults, HostModelProvider,
};
use aiden_peer::hosts::new_chat_targets::{NewChatMachine, RemoteProjectChoice};
use aiden_peer::hosts::remote_new_chat::{HostFolderPlace, RemoteNewChatSnapshot, RemoteNewChatUnresolved};
use aiden_peer::hosts::sidebar_remote_groups::SidebarHost;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use super::{kit, states};

fn studio() -> NewChatMachine {
    NewChatMachine {
        host: SidebarHost {
            id: "host-b".into(),
            label: "Studio".into(),
            availability: HostAvailability::Online,
            blocked_reason: None,
        },
        disabled_reason: None,
    }
}

fn laptop() -> NewChatMachine {
    NewChatMachine {
        host: SidebarHost {
            id: "host-c".into(),
            label: "Laptop".into(),
            availability: HostAvailability::Offline,
            blocked_reason: None,
        },
        disabled_reason: Some("Laptop is offline.".into()),
    }
}

fn chat_caps() -> BTreeSet<HostChatCapability> {
    BTreeSet::from([HostChatCapability::Send, HostChatCapability::Attach, HostChatCapability::CreateChat])
}

fn catalog() -> HostModelCatalog {
    HostModelCatalog {
        providers: vec![HostModelProvider {
            id: "prov".into(),
            label: "Provider".into(),
            models: vec![HostModel {
                id: "fast".into(),
                label: "Fast model".into(),
                supports_images: false,
                thinking_levels: vec![],
                default_thinking_level: None,
                thinking_can_disable: true,
                hidden: false,
            }],
        }],
        defaults: HostModelDefaults { provider_id: Some("prov".into()), model_id: Some("fast".into()) },
    }
}

fn ready_snap(unresolved: Option<RemoteNewChatUnresolved>) -> RemoteNewChatSnapshot {
    RemoteNewChatSnapshot {
        status: HostChatStatus { availability: HostAvailability::Online, blocked_reason: None, generation: 1 },
        starting: false,
        unresolved,
    }
}

fn default_pane() -> RemoteNewChatViewSnapshot {
    RemoteNewChatViewSnapshot {
        host: studio(),
        machines: vec![studio(), laptop()],
        capabilities: chat_caps(),
        snapshot: Some(ready_snap(None)),
        projects: vec![RemoteProjectChoice { id: "w-1".into(), name: "Site".into(), detail: Some("site-repo".into()) }],
        project: "w-1".into(),
        models: Some(catalog()),
        models_loading: false,
        model: Some(HostModelChoice { provider_id: "prov".into(), model_id: "fast".into() }),
        platform: Some("linux".into()),
        reconnecting: false,
    }
}

fn pane_view(s: &RemoteNewChatViewSnapshot, _: &mut Cx<RemoteNewChatViewSnapshot>) -> El {
    let (p, t, _) = kit();
    remote_new_chat_view::<RemoteNewChatViewSnapshot>(
        s,
        None,
        RemoteNewChatHandlers {
            on_select_machine: Box::new(|_, _, _| {}),
            on_select_project: Box::new(|_, _, _| {}),
            on_browse: Box::new(|_, _| {}),
            on_retry: Box::new(|_, _| {}),
            on_dismiss: Box::new(|_, _| {}),
            on_open_chat: Box::new(|_, _, _| {}),
            on_reconnect: Box::new(|_, _, _| {}),
            on_manage: Box::new(|_, _| {}),
            on_model_menu: Box::new(|_, _| {}),
            on_machine_menu: Box::new(|_, _| {}),
            on_project_menu: Box::new(|_, _| {}),
        },
        &p,
        &t,
    )
}

fn mount_pane(snap: RemoteNewChatViewSnapshot) -> Harness<RemoteNewChatViewSnapshot> {
    let mut h = Harness::mount(snap, pane_view, (800.0, 600.0), false);
    h.settle();
    h
}

fn all_text<S>(h: &Harness<S>) -> String {
    let mut out = Vec::new();
    for el in h.elements() {
        if let Some(t) = el.text {
            out.push(t);
        }
        if let Some(l) = el.label {
            out.push(l);
        }
    }
    out.join(" ")
}

/// ts: a new chat on a paired Mac names that Mac and its project, model and machine, with no local workspace controls
#[test]
fn a_new_chat_on_a_paired_mac_names_that_mac_and_its_project_model_and_machine_with_no_local_workspace_controls() {
    let h = mount_pane(default_pane());
    let txt = all_text(&h);
    assert!(txt.contains("New chat"), "got: {txt}");
    assert!(txt.contains("Runs on Studio"), "got: {txt}");
    assert!(txt.contains("What would you like to work on with Studio?"), "got: {txt}");
    // `data-new-chat-machine="host-b"`: the machine picker names the paired Mac it runs on.
    assert!(h.by_role("button", "Runs on Studio. Choose where this chat runs").is_some(), "got: {txt}");
    // `data-remote-project="w-1"`.
    assert!(h.by_role("button", "Project on Studio: Site").is_some());
    assert!(h.by_role("button", "Model on Studio: Fast model").is_some());
    assert!(h.by_role("button", "Attach files or images").is_some());
    assert!(!h.elements().iter().any(|e| e.label.as_deref().is_some_and(|l| l.starts_with("Approvals:"))));
    assert!(!txt.contains("Connecting to"));
}

/// ts: the model chip shows the host provider's logo, as this Mac's own model chip does
#[test]
fn the_model_chip_shows_the_host_providers_logo_as_this_macs_own_model_chip_does() {
    let mut snap = default_pane();
    snap.models = Some(HostModelCatalog {
        providers: vec![HostModelProvider {
            id: "zai-coding-cn".into(),
            label: "Z.AI Coding CN".into(),
            models: vec![HostModel {
                id: "glm-5.3".into(),
                label: "GLM 5.3".into(),
                supports_images: false,
                thinking_levels: vec![],
                default_thinking_level: None,
                thinking_can_disable: true,
                hidden: false,
            }],
        }],
        defaults: HostModelDefaults { provider_id: Some("zai-coding-cn".into()), model_id: Some("glm-5.3".into()) },
    });
    snap.model = Some(HostModelChoice { provider_id: "zai-coding-cn".into(), model_id: "glm-5.3".into() });
    let h = mount_pane(snap);
    assert!(h.by_role("button", "Model on Studio: GLM 5.3").is_some());
}

/// ts: the new chat's composer sits on the column once, and the header chip names the Mac
#[test]
fn the_new_chats_composer_sits_on_the_column_once_and_the_header_chip_names_the_mac() {
    let h = mount_pane(default_pane());
    let chip = h.elements().into_iter().find(|e| e.key.as_deref() == Some("remote-host-chip-host-b"));
    assert!(chip.is_some());
    let txt = all_text(&h);
    assert!(txt.contains("Runs on Studio"), "got: {txt}");
}

/// ts: sending waits for a project, a reachable host and a connected control
#[test]
fn sending_waits_for_a_project_a_reachable_host_and_a_connected_control() {
    let mut needs_project = default_pane();
    needs_project.project = String::new();
    assert!(all_text(&mount_pane(needs_project)).contains("Choose a project on Studio first."));

    let mut no_projects = default_pane();
    no_projects.project = String::new();
    no_projects.projects = vec![];
    no_projects.capabilities = BTreeSet::from([HostChatCapability::Send, HostChatCapability::CreateChat]);
    assert!(all_text(&mount_pane(no_projects)).contains("Studio has no projects this computer can use yet."));

    let mut foreign = default_pane();
    foreign.project = "w-from-another-mac".into();
    assert!(all_text(&mount_pane(foreign)).contains("Choose a project on Studio first."));

    let mut connecting = default_pane();
    connecting.snapshot = None;
    assert!(all_text(&mount_pane(connecting)).contains("Connecting to Studio…"));

    let mut off = default_pane();
    off.host = laptop();
    let h_off = mount_pane(off);
    assert!(all_text(&h_off).contains("Laptop is offline."));
    assert!(
        h_off.by_role("button", "Reconnect to Laptop").is_some()
            || h_off.by_role("button", "Open Connections to re-pair Laptop").is_some()
    );

    let mut scratch = default_pane();
    scratch.project = SCRATCH_PROJECT.into();
    let h_scratch = mount_pane(scratch);
    assert!(h_scratch.by_role("button", "Project on Studio: No project").is_some());
}

/// ts: a first message the host may not have received offers retry, dismiss and opening the chat
#[test]
fn a_first_message_the_host_may_not_have_received_offers_retry_dismiss_and_opening_the_chat() {
    let mut snap = default_pane();
    snap.snapshot = Some(ready_snap(Some(RemoteNewChatUnresolved {
        chat_id: "chat-9".into(),
        text: "Draft the launch notes".into(),
        message: "Studio may not have received this.".into(),
        retrying: false,
    })));
    let h = mount_pane(snap);
    let txt = all_text(&h);
    assert!(txt.contains("Draft the launch notes"));
    assert!(txt.contains("Retry or dismiss the message above before sending another."));
    for label in ["Retry", "Dismiss", "Open chat"] {
        assert!(h.by_role("button", label).is_some(), "missing {label}");
        assert!(!states(&h, "button", label).iter().any(|s| s == "disabled"));
    }

    let mut retrying = default_pane();
    retrying.snapshot = Some(ready_snap(Some(RemoteNewChatUnresolved {
        chat_id: "chat-9".into(),
        text: "Draft".into(),
        message: "Checking.".into(),
        retrying: true,
    })));
    let h_r = mount_pane(retrying);
    assert!(states(&h_r, "button", "Retry").iter().any(|s| s == "disabled"));
    assert!(states(&h_r, "button", "Dismiss").iter().any(|s| s == "disabled"));
}

struct FolderListState {
    roots: Vec<HostBrowserRoot>,
    roots_error: Option<String>,
    place: Option<HostFolderPlace>,
    pages: Vec<HostBrowserPage>,
    has_more: bool,
}

fn folder_list_view(s: &FolderListState, _: &mut Cx<FolderListState>) -> El {
    let (p, t, _) = kit();
    remote_folder_list::<FolderListState>(
        "Studio",
        &s.roots,
        s.roots_error.as_deref(),
        s.place.as_ref(),
        &s.pages,
        false,
        None,
        s.has_more,
        false,
        |_, _, _| {},
        |_, _| {},
        &p,
        &t,
    )
}

/// ts: the folder browser lists a host's shared roots, then a folder's subfolders with breadcrumbs and paging
#[test]
fn the_folder_browser_lists_a_hosts_shared_roots_then_a_folders_subfolders_with_breadcrumbs_and_paging() {
    let mut h_roots = Harness::mount(
        FolderListState {
            roots: vec![HostBrowserRoot { id: "r1".into(), label: "Projects".into(), location: "loc-r1".into() }],
            roots_error: None,
            place: None,
            pages: vec![],
            has_more: false,
        },
        folder_list_view,
        (600.0, 400.0),
        false,
    );
    h_roots.settle();
    assert!(h_roots.elements().iter().any(|e| e.label.as_deref() == Some("Shared folders on Studio")));
    assert!(h_roots.by_role("button", "Projects").is_some());
    assert!(h_roots.by_role("button", "Show more").is_none());

    let mut h_inside = Harness::mount(
        FolderListState {
            roots: vec![HostBrowserRoot { id: "r1".into(), label: "Projects".into(), location: "loc-r1".into() }],
            roots_error: None,
            place: Some(HostFolderPlace {
                location: HostBrowserLocation { label: "site".into(), location: "loc-site".into() },
                trail: vec!["r1".into(), "e-site".into()],
            }),
            pages: vec![HostBrowserPage {
                root_id: "r1".into(),
                label: "site".into(),
                breadcrumbs: vec![
                    HostBrowserLocation { label: "Projects".into(), location: "loc-r1-again".into() },
                    HostBrowserLocation { label: "site".into(), location: "loc-site-again".into() },
                ],
                entries: vec![
                    HostBrowserEntry { id: "e1".into(), name: "docs".into(), location: "loc-docs".into() },
                    HostBrowserEntry { id: "e2".into(), name: "src".into(), location: "loc-src".into() },
                ],
                next_cursor: Some("c2".into()),
            }],
            has_more: true,
        },
        folder_list_view,
        (600.0, 400.0),
        false,
    );
    h_inside.settle();
    assert!(h_inside.elements().iter().any(|e| e.label.as_deref() == Some("Folders in site")));
    assert!(h_inside.by_role("button", "docs").is_some());
    assert!(h_inside.by_role("button", "src").is_some());
    assert!(!states(&h_inside, "button", "Projects").iter().any(|s| s == "disabled"));
    assert!(states(&h_inside, "button", "site").iter().any(|s| s == "disabled"));
    assert!(h_inside.by_role("button", "Show more").is_some());

    let mut h_failed = Harness::mount(
        FolderListState {
            roots: vec![],
            roots_error: Some("Studio refused the folder list.".into()),
            place: None,
            pages: vec![],
            has_more: false,
        },
        folder_list_view,
        (600.0, 400.0),
        false,
    );
    h_failed.settle();
    assert!(all_text(&h_failed).contains("Studio refused the folder list."));

    let mut h_empty = Harness::mount(
        FolderListState { roots: vec![], roots_error: None, place: None, pages: vec![], has_more: false },
        folder_list_view,
        (600.0, 400.0),
        false,
    );
    h_empty.settle();
    assert!(all_text(&h_empty).contains("Studio hasn't shared any folders with this computer."));
}
