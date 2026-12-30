//! port-of: renderer/lib/sidebar-remote-groups.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_shell_core::sidebar::organize::{
    SidebarChatSort, SidebarChatSummary, SidebarOrganizeInput, SidebarProjectSort, SidebarProjectSummary, SidebarView,
    organize_sidebar,
};

use aiden_json::{Value, json};
use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_peer::hosts::peer_host_feed_state::{FeedApplyOutcome, apply_peer_host_feed_message};
use aiden_peer::hosts::sidebar_remote_groups::{
    LocalSidebarChat, LocalSidebarProject, RemoteSidebarRows, SidebarChatMember, SidebarHost, SidebarMachineFilter,
    SidebarProjectGrouping, SidebarProjectMember, combine_sidebar_rows, effective_machine_filter, machine_filter_label,
    project_entry_machine_labels, remote_sidebar_rows, sidebar_hosts,
};
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionState, PeerFeedState, PeerHostFeedChange, PeerHostFeedMessage,
    PeerHostFeedSnapshot, PeerHostStatus, PeerHostView, PeerRepositoryIdentity, PeerRunState, PeerSupervisorState,
};
use aiden_shared::chat_row_state::ChatRowState;

const T0: i64 = 1_780_272_000_000; // 2026-06-01T00:00:00.000Z

fn iso(offset_hours: f64) -> String {
    let ms = T0 + (offset_hours * 3_600_000.0) as i64;
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos((ms as i128) * 1_000_000).unwrap();
    dt.format(&time::format_description::well_known::Rfc3339).unwrap()
}

fn view(id: &str, name: &str, enabled: bool) -> PeerHostView {
    PeerHostView {
        id: id.to_owned(),
        name: name.to_owned(),
        enabled,
        state: PeerConnectionState::Connected,
        features: Vec::new(),
        capabilities: Vec::new(),
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    }
}

fn status(host_id: &str, state: PeerSupervisorState) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation: 1,
        state,
        feed: PeerFeedState::Live,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn host(id: &str, label: &str, availability: HostAvailability) -> SidebarHost {
    SidebarHost { id: id.to_owned(), label: label.to_owned(), availability, blocked_reason: None }
}

fn ws_row(id: &str, name: &str, extra: Value) -> Value {
    let mut obj = json!({
        "id": id,
        "name": name,
        "createdAt": iso(0.0),
        "updatedAt": iso(1.0),
        "revision": "r1",
    });
    if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    obj
}

fn summary_row(id: &str, workspace_id: &str, extra: Value) -> Value {
    let mut obj = json!({
        "id": id,
        "workspaceId": workspace_id,
        "title": format!("Chat {id}"),
        "titlePending": false,
        "createdAt": iso(0.0),
        "updatedAt": iso(2.0),
        "revision": "r1",
        "activity": "idle",
    });
    if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    obj
}

fn snap(host_id: &str, workspaces: Vec<Value>, summaries: Vec<Value>, runs: Vec<PeerRunState>) -> PeerHostFeedSnapshot {
    PeerHostFeedSnapshot {
        host_id: host_id.to_owned(),
        epoch: Some("e1".to_owned()),
        sequence: 1,
        stale: false,
        summaries,
        workspaces,
        bots: Vec::new(),
        runs,
    }
}

fn local_projects() -> Vec<LocalSidebarProject> {
    vec![
        LocalSidebarProject {
            key: "ws-1".to_owned(),
            name: "aiden".to_owned(),
            search_text: Some("aiden".to_owned()),
            created_at: Some(5),
            last_activity_at: Some(50),
            workspace_id: "ws-1".to_owned(),
        },
        LocalSidebarProject {
            key: "ws-2".to_owned(),
            name: "notes".to_owned(),
            search_text: Some("notes".to_owned()),
            created_at: Some(6),
            last_activity_at: Some(40),
            workspace_id: "ws-2".to_owned(),
        },
    ]
}

fn local_chats() -> Vec<LocalSidebarChat> {
    vec![LocalSidebarChat {
        key: "chat-1".to_owned(),
        project_key: "ws-1".to_owned(),
        title: "Local one".to_owned(),
        created_at: Some(7),
        last_activity_at: Some(60),
        chat_id: "chat-1".to_owned(),
    }]
}

/// ts: hosts list only enabled hosts and suffix names shared with another host or this Mac
#[test]
fn hosts_list_only_enabled_hosts_and_suffix_names_shared_with_another_host_or_this_mac() {
    let hosts = sidebar_hosts(
        &[
            view("host-aaaa1111", "Studio", true),
            view("host-bbbb2222", "studio", true),
            view("host-cccc3333", "Laptop", true),
            view("host-dddd4444", "Laptop", false),
            view("host-eeee5555", "This Mac", true),
            view("host-ffff6666", "  ", true),
        ],
        &[
            status("host-aaaa1111", PeerSupervisorState::Connected { since: T0 }),
            status("host-bbbb2222", PeerSupervisorState::Backoff { attempt: 2, retry_at: T0 }),
            status("host-cccc3333", PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth }),
        ],
    );
    let summary: Vec<_> =
        hosts.iter().map(|h| (h.id.as_str(), h.label.as_str(), h.availability, h.blocked_reason)).collect();
    assert_eq!(
        summary,
        vec![
            ("host-aaaa1111", "Studio (1111)", HostAvailability::Online, None),
            ("host-bbbb2222", "studio (2222)", HostAvailability::Offline, None),
            ("host-cccc3333", "Laptop", HostAvailability::Blocked, Some(PeerBlockedReason::Auth)),
            ("host-eeee5555", "This Mac (5555)", HostAvailability::Connecting, None),
            ("host-ffff6666", "Paired computer", HostAvailability::Connecting, None),
        ]
    );
}

/// ts: identical workspace and chat IDs and names on two hosts and this Mac stay separate rows
#[test]
fn identical_workspace_and_chat_ids_and_names_on_two_hosts_and_this_mac_stay_separate_rows() {
    let hosts =
        vec![host("studio", "Studio", HostAvailability::Online), host("laptop", "Laptop", HostAvailability::Online)];
    let remote: Vec<RemoteSidebarRows> = hosts
        .iter()
        .map(|h| {
            let s = snap(
                &h.id,
                vec![ws_row("ws-1", "aiden", json!({}))],
                vec![summary_row("chat-1", "ws-1", json!({ "title": "Local one" }))],
                Vec::new(),
            );
            remote_sidebar_rows(h, Some(&s), |_, _| false)
        })
        .collect();
    let combined = combine_sidebar_rows(
        &local_projects(),
        &local_chats(),
        &remote,
        &hosts,
        &SidebarMachineFilter::All,
        SidebarProjectGrouping::Separate,
        |_| None,
    );
    let aiden_projects: Vec<_> = combined.projects.iter().filter(|p| p.name == "aiden").collect();
    assert_eq!(aiden_projects.len(), 3);
    let project_keys: BTreeSet<&str> = aiden_projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(project_keys.len(), 3);
    let chat_keys: BTreeSet<&str> = combined
        .chats
        .iter()
        .map(|c| match c {
            SidebarChatMember::Local(l) => l.key.as_str(),
            SidebarChatMember::Remote(r) => r.key.as_str(),
        })
        .collect();
    assert_eq!(chat_keys.len(), 3);
    for proj in aiden_projects {
        let matching: Vec<_> = combined.chats.iter().filter(|c| c.project_key() == proj.key).collect();
        assert_eq!(matching.len(), 1);
        match (matching[0], &proj.primary) {
            (SidebarChatMember::Remote(rc), SidebarProjectMember::Remote(rp)) => {
                assert_eq!(rc.host_id, rp.host_id);
                assert_eq!(rc.chat_id, "chat-1");
            }
            (SidebarChatMember::Local(lc), SidebarProjectMember::Local(_)) => {
                assert_eq!(lc.key, "chat-1");
            }
            _ => panic!("mismatched local/remote grouping"),
        }
    }
}

/// ts: with no paired host the combined rows reproduce the local projection exactly
#[test]
fn with_no_paired_host_the_combined_rows_reproduce_the_local_projection_exactly() {
    let lp = local_projects();
    let lc = local_chats();
    let combined = combine_sidebar_rows(
        &lp,
        &lc,
        &[],
        &[],
        &SidebarMachineFilter::Host("gone".to_owned()),
        SidebarProjectGrouping::Repository,
        |_| Some(PeerRepositoryIdentity { canonical_key: "github.com/a/b".to_owned(), relative_path: String::new() }),
    );
    assert_eq!(combined.projects.len(), lp.len());
    assert_eq!(combined.projects[0].key, lp[0].key);
    assert_eq!(combined.projects[1].key, lp[1].key);
    assert_eq!(combined.chats.len(), 1);
    assert_eq!(combined.chats[0], SidebarChatMember::Local(lc[0].clone()));
}

/// ts: the machine filter narrows rows and an unknown host falls back to all machines
#[test]
fn the_machine_filter_narrows_rows_and_an_unknown_host_falls_back_to_all_machines() {
    let hosts =
        vec![host("studio", "Studio", HostAvailability::Online), host("laptop", "Laptop", HostAvailability::Online)];
    let remote: Vec<RemoteSidebarRows> = hosts
        .iter()
        .map(|h| {
            let ws_id = format!("{}-ws", h.id);
            let s = snap(
                &h.id,
                vec![ws_row(&ws_id, &h.label, json!({}))],
                vec![summary_row(&format!("{}-chat", h.id), &ws_id, json!({}))],
                Vec::new(),
            );
            remote_sidebar_rows(h, Some(&s), |_, _| false)
        })
        .collect();
    let run = |filter: SidebarMachineFilter| {
        let c = combine_sidebar_rows(
            &local_projects(),
            &local_chats(),
            &remote,
            &hosts,
            &filter,
            SidebarProjectGrouping::Separate,
            |_| None,
        );
        (c.projects.into_iter().map(|p| p.name).collect::<Vec<_>>(), c.chats.len())
    };
    assert_eq!(
        run(SidebarMachineFilter::All),
        (vec!["aiden".into(), "notes".into(), "Studio".into(), "Laptop".into()], 3)
    );
    assert_eq!(run(SidebarMachineFilter::Local), (vec!["aiden".into(), "notes".into()], 1));
    assert_eq!(run(SidebarMachineFilter::Host("laptop".into())), (vec!["Laptop".into()], 1));
    assert_eq!(run(SidebarMachineFilter::Host("unpaired".into())), run(SidebarMachineFilter::All));
    assert_eq!(
        effective_machine_filter(&SidebarMachineFilter::Host("unpaired".into()), &hosts),
        SidebarMachineFilter::All
    );
    assert_eq!(effective_machine_filter(&SidebarMachineFilter::Local, &[]), SidebarMachineFilter::All);
    assert_eq!(machine_filter_label(&SidebarMachineFilter::Host("laptop".into()), &hosts, Some("darwin")), "Laptop");
    assert_eq!(machine_filter_label(&SidebarMachineFilter::Local, &hosts, Some("darwin")), "This Mac");
}

/// ts: grouping merges by repository, optionally by path, one workspace per machine
#[test]
fn grouping_merges_by_repository_optionally_by_path_one_workspace_per_machine() {
    let hosts =
        vec![host("studio", "Studio", HostAvailability::Online), host("laptop", "Laptop", HostAvailability::Online)];
    let remote = vec![
        remote_sidebar_rows(
            &hosts[0],
            Some(&snap(
                "studio",
                vec![
                    ws_row(
                        "s-aiden",
                        "aiden-studio",
                        json!({ "repository": { "canonicalKey": "github.com/acme/aiden", "relativePath": "" } }),
                    ),
                    ws_row(
                        "s-aiden-docs",
                        "aiden docs",
                        json!({ "repository": { "canonicalKey": "github.com/acme/aiden", "relativePath": "docs" } }),
                    ),
                    ws_row("s-scratch", "scratch", json!({})),
                ],
                vec![summary_row("c-studio", "s-aiden", json!({}))],
                Vec::new(),
            )),
            |_, _| false,
        ),
        remote_sidebar_rows(
            &hosts[1],
            Some(&snap(
                "laptop",
                vec![
                    ws_row(
                        "l-aiden",
                        "aiden",
                        json!({ "repository": { "canonicalKey": "github.com/acme/aiden", "relativePath": "" } }),
                    ),
                    ws_row("l-scratch", "scratch", json!({})),
                ],
                Vec::new(),
                Vec::new(),
            )),
            |_, _| false,
        ),
    ];
    let lp = local_projects();
    let lc = local_chats();
    let local_repo = |p: &LocalSidebarProject| {
        (p.workspace_id == "ws-1").then(|| PeerRepositoryIdentity {
            canonical_key: "github.com/acme/aiden".to_owned(),
            relative_path: String::new(),
        })
    };

    assert_eq!(
        combine_sidebar_rows(
            &lp,
            &lc,
            &remote,
            &hosts,
            &SidebarMachineFilter::All,
            SidebarProjectGrouping::Separate,
            local_repo
        )
        .projects
        .len(),
        7
    );

    let by_repo = combine_sidebar_rows(
        &lp,
        &lc,
        &remote,
        &hosts,
        &SidebarMachineFilter::All,
        SidebarProjectGrouping::Repository,
        local_repo,
    );
    let merged = by_repo.projects.iter().find(|e| e.members.len() > 1).unwrap();
    assert_eq!(merged.key, lp[0].key);
    assert_eq!(merged.name, "aiden");
    assert_eq!(project_entry_machine_labels(merged, Some("darwin")), vec!["This Mac", "Studio", "Laptop"]);
    assert_eq!(by_repo.projects.len(), 5);
    assert!(by_repo.projects.iter().any(|e| e.primary.name() == "aiden docs" && e.members.len() == 1));
    assert_eq!(by_repo.projects.iter().filter(|e| e.name == "scratch").count(), 2);
    let mut merged_chat_keys: Vec<&str> = by_repo
        .chats
        .iter()
        .filter(|c| c.project_key() == merged.key)
        .map(|c| match c {
            SidebarChatMember::Local(l) => l.key.as_str(),
            SidebarChatMember::Remote(r) => r.key.as_str(),
        })
        .collect();
    merged_chat_keys.sort();
    assert_eq!(merged_chat_keys, vec!["chat-1", "studio:c-studio"]);
    assert_eq!(merged.created_at, Some(5));
    assert_eq!(merged.last_activity_at, Some(T0 + 3_600_000));
    assert!(merged.search_text.contains("Studio"));

    let by_path = combine_sidebar_rows(
        &lp,
        &lc,
        &remote,
        &hosts,
        &SidebarMachineFilter::All,
        SidebarProjectGrouping::RepositoryPath,
        local_repo,
    );
    let path_merged: Vec<_> = by_path.projects.iter().filter(|e| e.members.len() > 1).collect();
    assert_eq!(path_merged.len(), 1);
    assert_eq!(project_entry_machine_labels(path_merged[0], Some("darwin")), vec!["This Mac", "Studio", "Laptop"]);
    assert!(by_path.projects.iter().any(|e| e.primary.name() == "aiden docs" && e.members.len() == 1));
}

/// ts: remote rows without this Mac merge under the first host's key
#[test]
fn remote_rows_without_this_mac_merge_under_the_first_hosts_key() {
    let hosts =
        vec![host("studio", "Studio", HostAvailability::Online), host("laptop", "Laptop", HostAvailability::Online)];
    let remote: Vec<_> = hosts
        .iter()
        .map(|h| {
            let s = snap(
                &h.id,
                vec![ws_row(
                    "w",
                    &format!("api on {}", h.label),
                    json!({ "repository": { "canonicalKey": "github.com/acme/api", "relativePath": "" } }),
                )],
                Vec::new(),
                Vec::new(),
            );
            remote_sidebar_rows(h, Some(&s), |_, _| false)
        })
        .collect();
    let combined = combine_sidebar_rows(
        &local_projects(),
        &local_chats(),
        &remote,
        &hosts,
        &SidebarMachineFilter::All,
        SidebarProjectGrouping::Repository,
        |_| None,
    );
    let merged = combined.projects.iter().find(|e| e.members.len() == 2).unwrap();
    assert_eq!(merged.key, "studio:w");
    assert_eq!(merged.name, "api on Studio");
}

/// ts: run state and row hints drive row state, and the open chat is never unread
#[test]
fn run_state_and_row_hints_drive_row_state_and_the_open_chat_is_never_unread() {
    let runs = vec![
        PeerRunState {
            chat_id: "approval".into(),
            run_id: "r1".into(),
            state: "done".into(),
            unread: false,
            attention_summary: None,
        },
        PeerRunState {
            chat_id: "approval".into(),
            run_id: "r2".into(),
            state: "needs_approval".into(),
            unread: false,
            attention_summary: None,
        },
        PeerRunState {
            chat_id: "question".into(),
            run_id: "r3".into(),
            state: "needs_input".into(),
            unread: false,
            attention_summary: None,
        },
        PeerRunState {
            chat_id: "finished".into(),
            run_id: "r4".into(),
            state: "working".into(),
            unread: false,
            attention_summary: None,
        },
        PeerRunState {
            chat_id: "finished".into(),
            run_id: "r5".into(),
            state: "done".into(),
            unread: true,
            attention_summary: None,
        },
        PeerRunState {
            chat_id: "open".into(),
            run_id: "r6".into(),
            state: "done".into(),
            unread: true,
            attention_summary: None,
        },
    ];
    let s = snap(
        "studio",
        vec![ws_row("w", "api", json!({}))],
        vec![
            summary_row("approval", "w", json!({})),
            summary_row("question", "w", json!({})),
            summary_row("finished", "w", json!({})),
            summary_row("open", "w", json!({})),
            summary_row("busy", "w", json!({ "activity": "active" })),
            summary_row("hinted", "w", json!({ "rowState": "needs_input", "unread": true })),
            summary_row("broke", "w", json!({ "unread": true, "lastRunFailed": true })),
            summary_row("broke-seen", "w", json!({ "unread": false, "lastRunFailed": true })),
            summary_row("quiet", "w", json!({})),
            summary_row("orphan", "", json!({})),
        ],
        runs,
    );
    let rows = remote_sidebar_rows(&host("studio", "Studio", HostAvailability::Online), Some(&s), |h, c| {
        h == "studio" && c == "open"
    });
    let states: BTreeMap<&str, (ChatRowState, bool, bool)> =
        rows.chats.iter().map(|c| (c.chat_id.as_str(), (c.row_state, c.unread, c.last_run_failed))).collect();
    assert_eq!(states.get("approval"), Some(&(ChatRowState::NeedsApproval, false, false)));
    assert_eq!(states.get("question"), Some(&(ChatRowState::NeedsInput, false, false)));
    assert_eq!(states.get("finished"), Some(&(ChatRowState::Idle, true, false)));
    assert_eq!(states.get("open"), Some(&(ChatRowState::Idle, false, false)));
    assert_eq!(states.get("busy"), Some(&(ChatRowState::Working, false, false)));
    assert_eq!(states.get("hinted"), Some(&(ChatRowState::NeedsInput, true, false)));
    assert_eq!(states.get("broke"), Some(&(ChatRowState::Idle, true, true)));
    assert_eq!(states.get("broke-seen"), Some(&(ChatRowState::Idle, false, true)));
    assert_eq!(states.get("quiet"), Some(&(ChatRowState::Idle, false, false)));
    assert!(!states.contains_key("orphan"));
}

/// ts: reading a chat on its host clears the unread left by its finished run
#[test]
fn reading_a_chat_on_its_host_clears_the_unread_left_by_its_finished_run() {
    let studio = host("studio", "Studio", HostAvailability::Online);
    let mut unread_feed = snap(
        "studio",
        vec![ws_row("w", "api", json!({}))],
        vec![summary_row("done", "w", json!({ "unread": true }))],
        vec![PeerRunState {
            chat_id: "done".into(),
            run_id: "r1".into(),
            state: "done".into(),
            unread: true,
            attention_summary: None,
        }],
    );
    unread_feed.sequence = 4;
    assert!(remote_sidebar_rows(&studio, Some(&unread_feed), |_, _| false).chats[0].unread);

    let FeedApplyOutcome::Snapshot(read) = apply_peer_host_feed_message(
        &unread_feed,
        &PeerHostFeedMessage {
            host_id: "studio".into(),
            epoch: Some("e1".into()),
            sequence: 5,
            change: PeerHostFeedChange::ChatUpsert {
                row: summary_row("done", "w", json!({ "unread": false, "revision": "r2" })),
            },
        },
    ) else {
        panic!("expected snapshot");
    };
    assert!(!remote_sidebar_rows(&studio, Some(&read), |_, _| false).chats[0].unread);
}

/// ts: an offline host's rows stay listed, stale, and stop claiming work in progress
#[test]
fn an_offline_hosts_rows_stay_listed_stale_and_stop_claiming_work_in_progress() {
    let feed = snap(
        "studio",
        vec![ws_row("w", "api", json!({}))],
        vec![
            summary_row("busy", "w", json!({ "activity": "active" })),
            summary_row("approval", "w", json!({ "rowState": "needs_approval" })),
        ],
        Vec::new(),
    );
    let offline = remote_sidebar_rows(&host("studio", "Studio", HostAvailability::Offline), Some(&feed), |_, _| false);
    assert_eq!(offline.projects.len(), 1);
    assert!(offline.projects.iter().all(|p| p.stale));
    assert!(offline.chats.iter().all(|c| c.stale));
    let states: Vec<_> = offline.chats.iter().map(|c| (c.chat_id.as_str(), c.row_state)).collect();
    assert_eq!(states, vec![("busy", ChatRowState::Idle), ("approval", ChatRowState::NeedsApproval)]);

    let online = remote_sidebar_rows(&host("studio", "Studio", HostAvailability::Online), Some(&feed), |_, _| false);
    assert!(online.chats.iter().all(|c| !c.stale));
    assert_eq!(online.chats[0].row_state, ChatRowState::Working);

    let mut stale_feed = feed.clone();
    stale_feed.stale = true;
    assert!(
        remote_sidebar_rows(&host("studio", "Studio", HostAvailability::Online), Some(&stale_feed), |_, _| false)
            .chats
            .iter()
            .all(|c| c.stale)
    );
    let wrong_host =
        remote_sidebar_rows(&host("laptop", "Laptop", HostAvailability::Online), Some(&feed), |_, _| false);
    assert!(wrong_host.projects.is_empty() && wrong_host.chats.is_empty());
}

/// ts: malformed feed rows fall back to safe titles and drop unusable dates
#[test]
fn malformed_feed_rows_fall_back_to_safe_titles_and_drop_unusable_dates() {
    let rows = remote_sidebar_rows(
        &host("studio", "Studio", HostAvailability::Online),
        Some(&snap(
            "studio",
            vec![json!({ "id": "w", "name": 7, "createdAt": "not a date", "repository": { "canonicalKey": "" } })],
            vec![json!({ "id": "c", "workspaceId": "w", "title": "", "updatedAt": 12 })],
            Vec::new(),
        )),
        |_, _| false,
    );
    assert_eq!(rows.projects[0].name, "Untitled project");
    assert_eq!(rows.projects[0].created_at, None);
    assert_eq!(rows.projects[0].repository, None);
    assert_eq!(rows.chats[0].title, "New chat");
    assert_eq!(rows.chats[0].last_activity_at, None);
    assert_eq!(rows.chats[0].row_state, ChatRowState::Idle);
}

/// ts: a chat row carries the host's revision for a rename, and an older host's row carries none
#[test]
fn a_chat_row_carries_the_hosts_revision_for_a_rename_and_an_older_hosts_row_carries_none() {
    let mut legacy = summary_row("old", "w", json!({}));
    legacy.as_object_mut().unwrap().remove("revision");
    let rows = remote_sidebar_rows(
        &host("studio", "Studio", HostAvailability::Online),
        Some(&snap(
            "studio",
            vec![ws_row("w", "App", json!({}))],
            vec![summary_row("current", "w", json!({ "revision": "r2" })), legacy],
            Vec::new(),
        )),
        |_, _| false,
    );
    let by_id: BTreeMap<_, _> = rows.chats.iter().map(|c| (c.chat_id.as_str(), c)).collect();
    assert_eq!(by_id.get("current").and_then(|c| c.revision.as_deref()), Some("r2"));
    assert_eq!(by_id.get("old").and_then(|c| c.revision.as_deref()), None);
}

/// ts: a revision-50 row carries its run times, triage and the waiting ask; an older host's row carries none
#[test]
fn a_revision_50_row_carries_its_run_times_triage_and_the_waiting_ask_an_older_hosts_row_carries_none() {
    let rows = remote_sidebar_rows(
        &host("studio", "Studio", HostAvailability::Online),
        Some(&snap(
            "studio",
            vec![ws_row("w", "App", json!({}))],
            vec![
                summary_row(
                    "waiting",
                    "w",
                    json!({
                        "activity": "active",
                        "attentionSince": iso(3.0),
                        "runStartedAt": iso(2.5),
                        "lastAssistantAt": iso(2.75),
                        "triageRevision": 4,
                        "pinnedAt": iso(1.0),
                        "snoozedUntil": iso(30.0),
                    }),
                ),
                summary_row("cleared", "w", json!({ "triageRevision": 2 })),
                summary_row("busy", "w", json!({ "activity": "active", "runStartedAt": iso(2.0) })),
                summary_row("old", "w", json!({ "pinnedAt": iso(1.0), "attentionSince": "yesterday" })),
            ],
            vec![
                PeerRunState {
                    chat_id: "waiting".into(),
                    run_id: "r1".into(),
                    state: "needs_approval".into(),
                    unread: false,
                    attention_summary: Some("Run npm test".into()),
                },
                PeerRunState {
                    chat_id: "busy".into(),
                    run_id: "r2".into(),
                    state: "working".into(),
                    unread: false,
                    attention_summary: Some("Stale ask".into()),
                },
            ],
        )),
        |_, _| false,
    );
    let by_id: BTreeMap<_, _> = rows.chats.iter().map(|c| (c.chat_id.as_str(), c)).collect();
    let waiting = by_id["waiting"];
    assert_eq!(waiting.row_state, ChatRowState::NeedsApproval);
    assert_eq!(waiting.attention_since, Some(T0 + 3 * 3_600_000));
    assert_eq!(waiting.run_started_at, Some(T0 + 9_000_000));
    assert_eq!(waiting.last_assistant_at, Some(T0 + 9_900_000));
    assert_eq!(waiting.attention_summary.as_deref(), Some("Run npm test"));
    let wt = waiting.triage.as_ref().unwrap();
    assert_eq!(
        (wt.revision, wt.pinned_at, wt.snoozed_until, wt.done_at),
        (4, Some(T0 + 3_600_000), Some(T0 + 30 * 3_600_000), None)
    );

    let cleared = by_id["cleared"];
    assert_eq!(cleared.triage.as_ref().map(|t| (t.revision, t.pinned_at)), Some((2, None)));
    assert_eq!(by_id["busy"].attention_summary, None);
    assert_eq!(by_id["old"].triage, None);
    assert_eq!(by_id["old"].attention_since, None);
}

/// ts: organizing ${hostCount} host(s) of 2,000 chats stays near-linear and shows every chat once
#[test]
fn organizing_host_count_hosts_of_2000_chats_stays_near_linear_and_shows_every_chat_once() {
    let chats_per_host = 2_000usize;
    let projects_per_host = 40usize;
    for host_count in [1usize, 5, 10] {
        let views: Vec<_> = (0..host_count).map(|i| view(&format!("host_{i}"), &format!("Mac {i}"), true)).collect();
        let statuses: Vec<_> =
            views.iter().map(|v| status(&v.id, PeerSupervisorState::Connected { since: T0 })).collect();
        let hosts = sidebar_hosts(&views, &statuses);
        let remote: Vec<_> = hosts
            .iter()
            .map(|h| {
                let workspaces = (0..projects_per_host)
                    .map(|p| ws_row(&format!("w{p}"), &format!("Project {p}"), json!({ "repository": { "canonicalKey": format!("github.com/acme/repo-{p}"), "relativePath": "" } })))
                    .collect();
                let summaries = (0..chats_per_host)
                    .map(|c| {
                        let ms = T0 + (((c * 7_919) % chats_per_host) as i64) * 60_000 + (h.id.len() as i64);
                        let dt = time::OffsetDateTime::from_unix_timestamp_nanos((ms as i128) * 1_000_000).unwrap();
                        summary_row(
                            &format!("c{c}"),
                            &format!("w{}", c % projects_per_host),
                            json!({ "updatedAt": dt.format(&time::format_description::well_known::Rfc3339).unwrap() }),
                        )
                    })
                    .collect();
                let f = snap(&h.id, workspaces, summaries, Vec::new());
                remote_sidebar_rows(h, Some(&f), |_, _| false)
            })
            .collect();
        let total = host_count * chats_per_host;
        for grouping in [SidebarProjectGrouping::Separate, SidebarProjectGrouping::Repository] {
            let combined =
                combine_sidebar_rows(&[], &[], &remote, &hosts, &SidebarMachineFilter::All, grouping, |_| None);
            assert_eq!(
                combined.projects.len(),
                if grouping == SidebarProjectGrouping::Repository {
                    projects_per_host
                } else {
                    projects_per_host * host_count
                }
            );
            assert_eq!(combined.chats.len(), total);
            let unique_keys: BTreeSet<&str> = combined
                .chats
                .iter()
                .map(|c| match c {
                    SidebarChatMember::Local(l) => l.key.as_str(),
                    SidebarChatMember::Remote(r) => r.key.as_str(),
                })
                .collect();
            assert_eq!(unique_keys.len(), total);

            // `organizeSidebar` over the combined rows, both views. Rust has no property-read
            // proxies (TS `countingReads`); the budget here counts each copy the organizing pass
            // makes of a chat row's payload ([`Counted`] clones), so a pass that copies rows
            // per pair overshoots it as a quadratic read pass does in TS.
            let budget = 12.0 * total as f64 * (total as f64).log2();
            for view in [SidebarView::Projects, SidebarView::Recent] {
                let reads = Arc::new(AtomicUsize::new(0));
                let projects: Vec<SidebarProjectSummary<()>> = combined
                    .projects
                    .iter()
                    .map(|p| SidebarProjectSummary {
                        key: p.key.clone(),
                        name: p.name.clone(),
                        search_text: Some(p.search_text.clone()),
                        created_at: p.created_at.map(|t| t as f64),
                        last_activity_at: p.last_activity_at.map(|t| t as f64),
                        data: (),
                    })
                    .collect();
                let chats: Vec<SidebarChatSummary<Counted>> = combined
                    .chats
                    .iter()
                    .map(|c| {
                        let SidebarChatMember::Remote(r) = c else { unreachable!("no local rows") };
                        SidebarChatSummary {
                            key: r.key.clone(),
                            project_key: r.project_key.clone(),
                            title: r.title.clone(),
                            created_at: r.created_at.map(|t| t as f64),
                            last_activity_at: r.last_activity_at.map(|t| t as f64),
                            data: Counted(Arc::clone(&reads)),
                        }
                    })
                    .collect();
                reads.store(0, Ordering::SeqCst);
                let organized = organize_sidebar(&SidebarOrganizeInput {
                    projects: &projects,
                    chats: &chats,
                    search: "",
                    view,
                    chat_sort: SidebarChatSort::LastActivity,
                    project_sort: SidebarProjectSort::LastActivity,
                    project_order: &[],
                    now: (T0 + chats_per_host as i64 * 60_000) as f64,
                    utc_offset_ms: 0,
                });
                let counted = reads.load(Ordering::SeqCst) as f64;
                assert!(
                    counted <= budget,
                    "{view:?}/{grouping:?}: {counted} row reads for {total} chats exceeds {}",
                    budget.round()
                );
                // Same-repository projects merge across machines; separate keeps one per host.
                assert_eq!(
                    organized.project_groups.len(),
                    if grouping == SidebarProjectGrouping::Repository {
                        projects_per_host
                    } else {
                        projects_per_host * host_count
                    }
                );
                let shown: Vec<&SidebarChatSummary<Counted>> = if view == SidebarView::Projects {
                    organized.project_groups.iter().flat_map(|g| g.chats.iter()).collect()
                } else {
                    organized.chat_sections.iter().flat_map(|s| s.chats.iter()).collect()
                };
                assert_eq!(shown.len(), total);
                assert_eq!(shown.iter().map(|c| c.key.as_str()).collect::<BTreeSet<_>>().len(), total);
                if view == SidebarView::Recent {
                    let times: Vec<f64> = shown.iter().map(|c| c.last_activity_at.unwrap_or(0.0)).collect();
                    assert!(times.windows(2).all(|w| w[0] >= w[1]), "newest first");
                }
            }
        }
    }
}

/// A chat row payload that counts each copy the organizing pass makes of it.
struct Counted(Arc<AtomicUsize>);

impl Clone for Counted {
    fn clone(&self) -> Self {
        self.0.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(&self.0))
    }
}
