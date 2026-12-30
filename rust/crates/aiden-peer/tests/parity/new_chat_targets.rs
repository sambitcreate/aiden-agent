//! port-of: renderer/lib/hosts/new-chat-targets.test.ts

use std::collections::BTreeMap;

use aiden_json::{Value, json};
use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_peer::hosts::new_chat_targets::{
    CreatedProjectsEvent, RemoteBotPhotoAsset, RemoteProjectChoice, created_projects, new_chat_machines,
    parse_remote_new_chat_search, reduce_created_projects, remote_bot_groups, remote_project_choices,
};
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionState, PeerFeedState, PeerHostFeedSnapshot, PeerHostStatus, PeerHostView,
    PeerSupervisorState,
};

fn chat_grants() -> Vec<String> {
    vec!["chat:read".to_owned(), "chat:write".to_owned(), "workspace:read".to_owned()]
}

fn view(id: &str, name: &str, capabilities: Vec<String>, enabled: bool) -> PeerHostView {
    PeerHostView {
        id: id.to_owned(),
        name: name.to_owned(),
        enabled,
        state: PeerConnectionState::Connected,
        features: Vec::new(),
        capabilities,
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    }
}

fn connected(host_id: &str) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation: 1,
        state: PeerSupervisorState::Connected { since: 1 },
        feed: PeerFeedState::Live,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn backoff(host_id: &str) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation: 1,
        state: PeerSupervisorState::Backoff { attempt: 2, retry_at: 10 },
        feed: PeerFeedState::Off,
        stale: true,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn blocked(host_id: &str, reason: PeerBlockedReason) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation: 1,
        state: PeerSupervisorState::Blocked { reason },
        feed: PeerFeedState::Off,
        stale: true,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn feed(host_id: &str, workspaces: Vec<Value>, bots: Vec<Value>, stale: bool) -> PeerHostFeedSnapshot {
    PeerHostFeedSnapshot {
        host_id: host_id.to_owned(),
        epoch: Some("e1".to_owned()),
        sequence: 1,
        stale,
        summaries: Vec::new(),
        workspaces,
        bots,
        runs: Vec::new(),
    }
}

/// ts: an online host that granted chat writes can start a new chat
#[test]
fn an_online_host_that_granted_chat_writes_can_start_a_new_chat() {
    let machines =
        new_chat_machines(&[view("host-b", "Studio", chat_grants(), true)], &[connected("host-b")], Some("darwin"));
    assert_eq!(machines[0].host.label, "Studio");
    assert_eq!(machines[0].host.availability, HostAvailability::Online);
    assert_eq!(machines[0].disabled_reason, None);
}

/// ts: a host that cannot take a new chat stays listed with a reason naming it
#[test]
fn a_host_that_cannot_take_a_new_chat_stays_listed_with_a_reason_naming_it() {
    let machines = new_chat_machines(
        &[
            view("host-b", "Studio", chat_grants(), true),
            view("host-c", "Laptop", vec!["chat:read".to_owned()], true),
            view("host-d", "Spare", chat_grants(), true),
            view("host-e", "Off", chat_grants(), false),
        ],
        &[backoff("host-b"), connected("host-c")],
        Some("darwin"),
    );
    let ids: Vec<_> = machines.iter().map(|m| m.host.id.as_str()).collect();
    assert_eq!(ids, vec!["host-b", "host-c", "host-d"]);
    assert!(machines[0].disabled_reason.as_deref().unwrap_or_default().starts_with("Studio is offline"));
    assert_eq!(machines[1].disabled_reason.as_deref(), Some("Laptop hasn't allowed this Mac to start chats."));
    assert!(machines[2].disabled_reason.as_deref().unwrap_or_default().starts_with("Still connecting to Spare"));
}

/// ts: a reason names the paired computer throughout and this computer by its platform
#[test]
fn a_reason_names_the_paired_computer_throughout_and_this_computer_by_its_platform() {
    let machines = new_chat_machines(
        &[
            view("host-b", "Studio", chat_grants(), true),
            view("host-c", "Lab $& box", chat_grants(), true),
            view("host-d", "Laptop", vec!["chat:read".to_owned()], true),
        ],
        &[
            blocked("host-b", PeerBlockedReason::Protocol),
            blocked("host-c", PeerBlockedReason::Auth),
            connected("host-d"),
        ],
        Some("linux"),
    );
    assert_eq!(
        machines[0].disabled_reason.as_deref(),
        Some("Studio runs an incompatible version of Aiden. Update Aiden on both computers to control it.")
    );
    assert_eq!(
        machines[1].disabled_reason.as_deref(),
        Some("Lab $& box needs to be paired again before it can be controlled.")
    );
    assert_eq!(machines[2].disabled_reason.as_deref(), Some("Laptop hasn't allowed this computer to start chats."));
}

/// ts: a host's projects are offered most recently used first, with a name even when the host sent none
#[test]
fn a_hosts_projects_are_offered_most_recently_used_first_with_a_name_even_when_the_host_sent_none() {
    let rows = vec![
        json!({ "id": "w-old", "name": "Archive", "updatedAt": "2026-01-01T00:00:00.000Z" }),
        json!({ "id": "w-new", "name": "  ", "repositoryName": "aiden-agent", "updatedAt": "2026-03-01T00:00:00.000Z" }),
        json!({ "id": "w-undated", "name": "Notes" }),
        json!({ "id": "w-mid", "name": "Site", "updatedAt": "2026-02-01T00:00:00.000Z" }),
    ];
    assert_eq!(
        remote_project_choices(Some(&feed("host-b", rows, Vec::new(), false)), &[]),
        vec![
            RemoteProjectChoice {
                id: "w-new".to_owned(),
                name: "Untitled project".to_owned(),
                detail: Some("aiden-agent".to_owned())
            },
            RemoteProjectChoice { id: "w-mid".to_owned(), name: "Site".to_owned(), detail: None },
            RemoteProjectChoice { id: "w-old".to_owned(), name: "Archive".to_owned(), detail: None },
            RemoteProjectChoice { id: "w-undated".to_owned(), name: "Notes".to_owned(), detail: None },
        ]
    );
    assert!(remote_project_choices(None, &[]).is_empty());
}

/// ts: a project just created on the host is offered at once, and only once after its feed catches up
#[test]
fn a_project_just_created_on_the_host_is_offered_at_once_and_only_once_after_its_feed_catches_up() {
    let listed = vec![json!({ "id": "w-site", "name": "Site", "updatedAt": "2026-02-01T00:00:00.000Z" })];
    let created = vec![RemoteProjectChoice { id: "w-launch".to_owned(), name: "launch".to_owned(), detail: None }];
    let names: Vec<_> = remote_project_choices(Some(&feed("host-b", listed.clone(), Vec::new(), false)), &created)
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, vec!["launch", "Site"]);
    assert_eq!(remote_project_choices(None, &created), created);

    let mut caught_up = listed;
    caught_up.push(json!({ "id": "w-launch", "name": "launch", "repositoryName": "launch-repo", "updatedAt": "2026-03-01T00:00:00.000Z" }));
    assert_eq!(
        remote_project_choices(Some(&feed("host-b", caught_up, Vec::new(), false)), &created),
        vec![
            RemoteProjectChoice {
                id: "w-launch".to_owned(),
                name: "launch".to_owned(),
                detail: Some("launch-repo".to_owned())
            },
            RemoteProjectChoice { id: "w-site".to_owned(), name: "Site".to_owned(), detail: None },
        ]
    );
}

enum Step {
    Created(&'static str),
    Feed(Vec<Value>),
}

fn offered(steps: Vec<Step>) -> Vec<Vec<String>> {
    let mut state = created_projects("host-b");
    let mut latest: Option<PeerHostFeedSnapshot> = None;
    steps
        .into_iter()
        .map(|step| {
            match step {
                Step::Created(id) => {
                    state = reduce_created_projects(
                        &state,
                        CreatedProjectsEvent::Created {
                            host_id: "host-b",
                            project: RemoteProjectChoice { id: id.to_owned(), name: id.to_owned(), detail: None },
                        },
                    );
                }
                Step::Feed(rows) => {
                    latest = Some(feed("host-b", rows, Vec::new(), false));
                    state = reduce_created_projects(
                        &state,
                        CreatedProjectsEvent::Feed { host_id: "host-b", feed: latest.as_ref() },
                    );
                }
            }
            remote_project_choices(latest.as_ref(), &state.pending).into_iter().map(|p| p.id).collect()
        })
        .collect()
}

/// ts: a created project the feed has listed is retired, so the host deleting it later removes it
#[test]
fn a_created_project_the_feed_has_listed_is_retired_so_the_host_deleting_it_later_removes_it() {
    let site = json!({ "id": "w-site", "name": "Site", "updatedAt": "2026-02-01T00:00:00.000Z" });
    let launch = json!({ "id": "w-launch", "name": "launch", "updatedAt": "2026-03-01T00:00:00.000Z" });

    assert_eq!(
        offered(vec![
            Step::Feed(vec![site.clone()]),
            Step::Created("w-launch"),
            Step::Feed(vec![site.clone(), launch.clone()]),
            Step::Feed(vec![site.clone()]),
        ]),
        vec![vec!["w-site"], vec!["w-launch", "w-site"], vec!["w-launch", "w-site"], vec!["w-site"]]
    );
    assert_eq!(
        offered(vec![
            Step::Feed(vec![site.clone()]),
            Step::Feed(vec![site.clone(), launch]),
            Step::Created("w-launch"),
            Step::Feed(vec![site.clone()]),
        ]),
        vec![vec!["w-site"], vec!["w-launch", "w-site"], vec!["w-launch", "w-site"], vec!["w-site"]]
    );
    assert_eq!(
        offered(vec![Step::Created("w-launch"), Step::Created("w-scratch"), Step::Feed(vec![site])]),
        vec![vec!["w-launch"], vec!["w-scratch", "w-launch"], vec!["w-scratch", "w-launch", "w-site"]]
    );
}

/// ts: Bots are grouped by host, without hosts that have none
#[test]
fn bots_are_grouped_by_host_without_hosts_that_have_none() {
    let mut bot_grants = chat_grants();
    bot_grants.push("bot:read".to_owned());
    bot_grants.push("bot:write".to_owned());
    let mut feeds = BTreeMap::new();
    feeds.insert(
        "host-b".to_owned(),
        Some(feed(
            "host-b",
            Vec::new(),
            vec![
                json!({ "id": "bot-1", "name": "Reviewer", "purpose": "Reviews pull requests" }),
                json!({ "id": "bot-4" }),
                json!({ "id": "bot-6", "name": "Paused one", "sessionState": "paused", "paused": true }),
                json!({ "id": "bot-7", "name": "Stopped one", "sessionState": "interrupted" }),
                json!({ "id": "bot-8", "name": "Busy one", "sessionState": "running" }),
                json!({ "id": "bot-9", "name": "Older host's paused one", "sessionState": "unavailable" }),
            ],
            false,
        )),
    );
    feeds.insert("host-c".to_owned(), Some(feed("host-c", Vec::new(), Vec::new(), false)));
    feeds.insert(
        "host-d".to_owned(),
        Some(feed("host-d", Vec::new(), vec![json!({ "id": "bot-5", "name": "Scribe" })], false)),
    );

    let groups = remote_bot_groups(
        &[
            view("host-b", "Studio", bot_grants.clone(), true),
            view("host-c", "Laptop", bot_grants, true),
            view("host-d", "Spare", chat_grants(), true),
        ],
        &[connected("host-b"), connected("host-c"), connected("host-d")],
        &feeds,
        Some("darwin"),
    );
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].host.host.id, "host-b");
    assert_eq!(groups[0].host.disabled_reason, None);
    assert_eq!(groups[0].bots.len(), 6);
    assert_eq!(groups[0].bots[0].purpose.as_deref(), Some("Reviews pull requests"));
    assert_eq!(groups[0].bots[1].name, "Untitled Bot");
    assert_eq!(groups[0].bots[2].status.as_deref(), Some("paused"));
    assert_eq!(groups[0].bots[3].status.as_deref(), Some("interrupted"));
    assert!(groups[0].bots[4].working);
    assert_eq!(groups[0].bots[5].status, None);

    assert_eq!(groups[1].host.host.id, "host-d");
    assert_eq!(groups[1].host.disabled_reason.as_deref(), Some("Spare hasn't allowed this Mac to start Bot chats."));
}

/// ts: a Mac paired before it could use another Mac's Bots is told to pair again, instead of seeing nothing
#[test]
fn a_mac_paired_before_it_could_use_another_macs_bots_is_told_to_pair_again_instead_of_seeing_nothing() {
    let mut b = view("host-b", "Studio", chat_grants(), true);
    b.features.push("bot-durable-session-v1".to_owned());
    let mut c_grants = chat_grants();
    c_grants.extend(["bot:read".to_owned(), "bot:write".to_owned()]);
    let mut c = view("host-c", "Laptop", c_grants, true);
    c.features.push("bot-durable-session-v1".to_owned());
    let d = view("host-d", "Spare", chat_grants(), true);
    let mut feeds = BTreeMap::new();
    feeds.insert("host-b".to_owned(), Some(feed("host-b", Vec::new(), Vec::new(), false)));
    feeds.insert("host-c".to_owned(), Some(feed("host-c", Vec::new(), Vec::new(), false)));
    feeds.insert("host-d".to_owned(), Some(feed("host-d", Vec::new(), Vec::new(), false)));
    let groups = remote_bot_groups(
        &[b, c, d],
        &[connected("host-b"), connected("host-c"), connected("host-d")],
        &feeds,
        Some("darwin"),
    );
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].host.host.id, "host-b");
    assert_eq!(
        groups[0].host.disabled_reason.as_deref(),
        Some("To use Studio's Bots here, pair this Mac with it again.")
    );
    assert!(groups[0].bots.is_empty());
}

/// ts: a remote Bot keeps its avatar and says it needs the person, as its own Mac does
#[test]
fn a_remote_bot_keeps_its_avatar_and_says_it_needs_the_person_as_its_own_mac_does() {
    let mut bot_grants = chat_grants();
    bot_grants.extend(["bot:read".to_owned(), "bot:write".to_owned()]);
    let avatar = json!({ "version": 1, "shape": "hex", "color": "rose" });
    let rows = vec![
        json!({ "id": "bot-1", "name": "Chief of Staff", "avatar": { "semantic": avatar.clone() }, "sessionState": "running", "needsYou": true }),
        json!({ "id": "bot-2", "name": "Jester", "avatar": { "semantic": { "version": 9, "shape": "hex", "color": "rose" } }, "sessionState": "running" }),
        json!({ "id": "bot-3", "name": "Modelless", "sessionState": "needs_model", "failed": true }),
    ];
    let mut online_feeds = BTreeMap::new();
    online_feeds.insert("host-b".to_owned(), Some(feed("host-b", Vec::new(), rows.clone(), false)));
    let online = remote_bot_groups(
        &[view("host-b", "Studio", bot_grants.clone(), true)],
        &[connected("host-b")],
        &online_feeds,
        Some("darwin"),
    );
    assert_eq!(online[0].bots[0].avatar, Some(avatar));
    assert!(online[0].bots[0].working && online[0].bots[0].needs_you);
    assert_eq!(online[0].bots[1].avatar, None);
    assert!(online[0].bots[1].working);
    assert_eq!(online[0].bots[2].status.as_deref(), Some("needs_model"));

    let mut offline_feeds = BTreeMap::new();
    offline_feeds.insert("host-b".to_owned(), Some(feed("host-b", Vec::new(), rows, true)));
    let offline = remote_bot_groups(
        &[view("host-b", "Studio", bot_grants, true)],
        &[backoff("host-b")],
        &offline_feeds,
        Some("darwin"),
    );
    assert!(offline[0].bots.iter().all(|b| !b.working));
    assert!(offline[0].bots[0].needs_you);
}

fn remote_photo_for(row: Value) -> Option<RemoteBotPhotoAsset> {
    let mut bot_grants = chat_grants();
    bot_grants.extend(["bot:read".to_owned(), "bot:write".to_owned()]);
    let mut feeds = BTreeMap::new();
    feeds.insert("host-b".to_owned(), Some(feed("host-b", Vec::new(), vec![row], false)));
    let groups = remote_bot_groups(
        &[view("host-b", "Studio", bot_grants, true)],
        &[connected("host-b")],
        &feeds,
        Some("darwin"),
    );
    groups[0].bots[0].photo.clone()
}

/// Not in the TS suite: `remote-bot-photo-asset.test.ts` does not exist, so the parser is pinned
/// through `remoteBotGroups` against the exact `avatar.asset` shape a paired host sends.
#[test]
fn remote_bot_photos_resolve_from_the_avatar_asset_and_reject_malformed_ones() {
    let revision = format!("avatar_revision_{}", "a".repeat(32));
    let valid = json!({
        "assetRevision": revision,
        "mimeType": "image/png",
        "width": 512,
        "height": 512,
        "byteSize": 4
    });
    assert_eq!(
        remote_photo_for(json!({
            "id": "bot-1",
            "name": "Reviewer",
            "avatar": { "semantic": { "version": 1, "shape": "hex", "color": "rose" }, "asset": valid }
        })),
        Some(RemoteBotPhotoAsset { asset_revision: revision.clone(), byte_size: 4 })
    );
    assert_eq!(
        remote_photo_for(json!({
            "id": "bot-1",
            "avatar": { "asset": { "assetRevision": "A._:-1", "mimeType": "image/png", "byteSize": 8_388_608 } }
        })),
        Some(RemoteBotPhotoAsset { asset_revision: "A._:-1".to_owned(), byte_size: 8_388_608 })
    );

    for bad in [
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": revision, "mimeType": "image/jpeg", "byteSize": 4 } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": revision, "mimeType": "image/png", "byteSize": 0 } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": revision, "mimeType": "image/png", "byteSize": 8_388_609 } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": revision, "mimeType": "image/png", "byteSize": 1.5 } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": revision, "mimeType": "image/png", "byteSize": "4" } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": "", "mimeType": "image/png", "byteSize": 4 } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": "a".repeat(129), "mimeType": "image/png", "byteSize": 4 } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": "../avatar", "mimeType": "image/png", "byteSize": 4 } } }),
        json!({ "id": "bot-1", "avatar": { "asset": { "assetRevision": revision, "mimeType": "image/png" } } }),
        json!({ "id": "bot-1", "avatar": { "photo": { "assetId": "asset-1", "sha256": "0".repeat(64) } } }),
        json!({ "id": "bot-1", "avatar": {} }),
        json!({ "id": "bot-1" }),
    ] {
        assert_eq!(remote_photo_for(bad.clone()), None, "{bad:?}");
    }
}

/// ts: the new remote chat route keeps only a well-formed project identifier
#[test]
fn the_new_remote_chat_route_keeps_only_a_well_formed_project_identifier() {
    assert_eq!(
        parse_remote_new_chat_search(&json!({ "workspaceId": "ws_01:abc.def-1" })).as_deref(),
        Some("ws_01:abc.def-1")
    );
    assert_eq!(parse_remote_new_chat_search(&json!({ "workspaceId": "../etc/passwd" })), None);
    assert_eq!(parse_remote_new_chat_search(&json!({ "workspaceId": "a".repeat(161) })), None);
    assert_eq!(parse_remote_new_chat_search(&json!({ "workspaceId": 7 })), None);
    assert_eq!(parse_remote_new_chat_search(&json!({})), None);
}
