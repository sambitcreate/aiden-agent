//! port-of: renderer/main/remote-new-chat-view.test.tsx

use std::collections::BTreeSet;

use aiden_feature_peers::peer_project_clone_dialog::remote_folder_list;
use aiden_feature_peers::remote_bots_section::{
    RemoteBotLine, RemoteBotLineKind, RemoteBotSeen, remote_bot_groups_matching, remote_bot_line, remote_bots_section,
};
use aiden_feature_peers::remote_new_chat_view::{
    RemoteNewChatHandlers, RemoteNewChatViewSnapshot, SCRATCH_PROJECT, remote_new_chat_view,
};
use aiden_peer::hosts::host_chat_adapter::{HostAvailability, HostChatCapability, HostChatStatus};
use aiden_peer::hosts::host_resources::{
    HostBrowserEntry, HostBrowserLocation, HostBrowserPage, HostBrowserRoot, HostModel, HostModelCatalog,
    HostModelChoice, HostModelDefaults, HostModelProvider,
};
use aiden_peer::hosts::new_chat_targets::{NewChatMachine, RemoteBotChoice, RemoteBotGroup, RemoteProjectChoice};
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
    assert!(h.by_key("remote-new-model-provider-zai-coding-cn").is_some(), "the chip draws the provider's logo");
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

fn remote_bot(id: &str, name: &str, purpose: Option<&str>) -> RemoteBotChoice {
    RemoteBotChoice {
        id: id.into(),
        name: name.into(),
        purpose: purpose.map(str::to_owned),
        avatar: None,
        working: false,
        needs_you: false,
        status: None,
        preview: None,
        last_reply_at: None,
        photo: None,
        summarized: false,
    }
}

struct BotsSectionState {
    groups: Vec<RemoteBotGroup>,
    opening: Option<String>,
}

fn bots_section_view(s: &BotsSectionState, _: &mut Cx<BotsSectionState>) -> El {
    let (p, t, _) = kit();
    let seen = RemoteBotSeen::default();
    let face = |_: &NewChatMachine, bot: &RemoteBotChoice| rune::el().key(format!("face-{}", bot.id));
    remote_bots_section::<BotsSectionState>(
        &s.groups,
        s.opening.as_deref(),
        None,
        &seen,
        &face,
        |_, _, _, _| {},
        &p,
        &t,
    )
    .unwrap_or_else(|| rune::el().key("empty"))
}

fn mount_bots_section(groups: Vec<RemoteBotGroup>, opening: Option<&str>) -> Harness<BotsSectionState> {
    let mut h = Harness::mount(
        BotsSectionState { groups, opening: opening.map(str::to_owned) },
        bots_section_view,
        (600.0, 400.0),
        false,
    );
    h.settle();
    h
}

fn is_busy<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    let suffix = format!("/{key}");
    let tree = h.rt.accessibility_tree();
    tree.nodes
        .iter()
        .find(|(_, n)| n.author_id().is_some_and(|a| a == key || a.ends_with(&suffix)))
        .is_some_and(|(_, n)| n.is_busy())
}

/// `button.textContent`: every text shown inside the button whose accessible name is `label`.
fn button_text_content<S: 'static>(h: &Harness<S>, label: &str) -> String {
    let all = h.elements();
    let Some(root) = all.iter().position(|e| e.role == "button" && e.label.as_deref() == Some(label)) else {
        return String::new();
    };
    (0..all.len())
        .filter(|&i| {
            let mut current = i;
            loop {
                if current == root {
                    return true;
                }
                match all[current].parent {
                    Some(parent) => current = parent,
                    None => return false,
                }
            }
        })
        .filter_map(|i| all[i].text.clone())
        .collect::<Vec<_>>()
        .join("")
}

fn bot_groups() -> Vec<RemoteBotGroup> {
    vec![
        RemoteBotGroup {
            host: studio(),
            bots: vec![
                remote_bot("bot-1", "Reviewer", Some("Reviews pull requests")),
                remote_bot("bot-2", "Scribe", None),
            ],
        },
        RemoteBotGroup { host: laptop(), bots: vec![remote_bot("bot-3", "Planner", None)] },
    ]
}

/// ts: Bots on paired Macs are grouped by Mac, and a Mac that cannot open them says why
#[test]
fn bots_on_paired_macs_are_grouped_by_mac_and_a_mac_that_cannot_open_them_says_why() {
    let h = mount_bots_section(bot_groups(), None);
    let txt = all_text(&h);
    assert!(txt.contains("On Studio"), "got: {txt}");
    // The description is the Bot's instructions in its own words, not a line to show.
    assert!(!txt.contains("Reviews pull requests"), "got: {txt}");
    assert!(txt.contains("On Laptop"), "got: {txt}");
    assert!(txt.contains("Laptop is offline."), "got: {txt}");
    let reviewer = h.by_role("button", "Reviewer, on Studio").expect("Reviewer row");
    assert!(reviewer.info.focusable, "got: {txt}");
    assert!(h.by_role("button", "Planner, on Laptop").is_some(), "got: {txt}");
    assert!(states(&h, "button", "Planner, on Laptop").iter().any(|s| s == "disabled"));
    assert!(!h.by_role("button", "Planner, on Laptop").unwrap().info.focusable);

    let opening = mount_bots_section(bot_groups(), Some("host-b/bot-1"));
    assert!(is_busy(&opening, "remote-bot-row-host-b/bot-1"));
    assert!(
        opening.by_role("button", "Reviewer, on Studio").unwrap().info.focusable,
        "the opening row keeps its focus"
    );
    assert!(opening.by_role("button", "Scribe, on Studio").unwrap().info.focusable, "the other rows stay reachable");

    let empty = mount_bots_section(vec![], None);
    assert!(all_text(&empty).is_empty());
    assert!(empty.all_by_role("button").is_empty());
}

/// ts: a paired Mac's paused, interrupted or model-less Bot says so, never its purpose
#[test]
fn a_paired_macs_paused_interrupted_or_model_less_bot_says_so_never_its_purpose() {
    let mut reviewer = remote_bot("bot-1", "Reviewer", Some("Reviews pull requests"));
    reviewer.status = Some("paused".into());
    let mut scribe = remote_bot("bot-2", "Scribe", Some("Takes notes"));
    scribe.status = Some("interrupted".into());
    let mut planner = remote_bot("bot-3", "Planner", Some("Plans the week"));
    planner.working = true;
    let mut drafter = remote_bot("bot-4", "Drafter", Some("Drafts replies"));
    drafter.status = Some("needs_model".into());
    let h = mount_bots_section(
        vec![RemoteBotGroup { host: studio(), bots: vec![reviewer, scribe, planner, drafter] }],
        None,
    );
    assert!(button_text_content(&h, "Reviewer, on Studio, paused").contains("Paused"));
    assert!(button_text_content(&h, "Scribe, on Studio, interrupted").contains("Interrupted — tap to resume"));
    assert!(button_text_content(&h, "Planner, on Studio, working").contains("Thinking…"));
    assert!(button_text_content(&h, "Drafter, on Studio, needs an AI model").contains("Needs an AI model"));
    let txt = all_text(&h);
    for purpose in ["Reviews pull requests", "Takes notes", "Plans the week", "Drafts replies"] {
        assert!(!txt.contains(purpose), "got: {txt}");
    }
    // A paused Bot's chat still opens.
    assert!(h.by_role("button", "Reviewer, on Studio, paused").unwrap().info.focusable);
}

/// ts: search in the Bots sidebar narrows paired Macs' Bots too, and hides a Mac with no match
#[test]
fn search_in_the_bots_sidebar_narrows_paired_macs_bots_too_and_hides_a_mac_with_no_match() {
    let groups = bot_groups();
    let searched = mount_bots_section(remote_bot_groups_matching(&groups, "pull requests"), None);
    assert!(searched.by_role("button", "Reviewer, on Studio").is_some());
    assert!(searched.by_role("button", "Scribe, on Studio").is_none());
    assert!(!all_text(&searched).contains("On Laptop"));
    let none = mount_bots_section(remote_bot_groups_matching(&groups, "zebra"), None);
    assert!(all_text(&none).is_empty());
    assert!(none.all_by_role("button").is_empty());
}

/// ts: a paired Mac's Bot's last message is its line only when nothing more pressing is
#[test]
fn a_paired_macs_bots_last_message_is_its_line_only_when_nothing_more_pressing_is() {
    let mut bot = remote_bot("b1", "Scout", None);
    bot.preview = Some("Flights are cheaper on Tuesday".into());
    assert_eq!(
        remote_bot_line(&bot),
        Some(RemoteBotLine {
            kind: RemoteBotLineKind::Preview,
            text: "Flights are cheaper on Tuesday".into(),
            spoken: "Flights are cheaper on Tuesday".into(),
        })
    );
    let mut paused = bot.clone();
    paused.status = Some("paused".into());
    assert_eq!(remote_bot_line(&paused).map(|line| line.kind), Some(RemoteBotLineKind::Status));
    let mut working = bot.clone();
    working.working = true;
    assert_eq!(remote_bot_line(&working).map(|line| line.kind), Some(RemoteBotLineKind::Working));
    let mut needing = working.clone();
    needing.needs_you = true;
    assert_eq!(remote_bot_line(&needing).map(|line| line.kind), Some(RemoteBotLineKind::Waiting));
    let quiet = remote_bot("b2", "Quiet", None);
    assert_eq!(remote_bot_line(&quiet), None);
}

/// ts: a paired Mac that lists no Bots for a reason says it under its name, until the person searches
#[test]
fn a_paired_mac_that_lists_no_bots_for_a_reason_says_it_under_its_name_until_the_person_searches() {
    let groups = vec![RemoteBotGroup {
        host: NewChatMachine {
            host: SidebarHost {
                id: "host-c".into(),
                label: "Laptop".into(),
                availability: HostAvailability::Offline,
                blocked_reason: None,
            },
            disabled_reason: Some("To use Laptop's Bots here, pair this Mac with it again.".into()),
        },
        bots: vec![],
    }];
    let shown = |query: &str| mount_bots_section(remote_bot_groups_matching(&groups, query), None);
    let view = shown("");
    let txt = all_text(&view);
    assert!(txt.contains("On Laptop"), "got: {txt}");
    assert!(txt.contains("pair this Mac with it again"), "got: {txt}");
    let searched = shown("planner");
    assert!(all_text(&searched).is_empty());
    assert!(searched.all_by_role("button").is_empty());
}

/// rust-only: a row draws the Bot's own face unless its chat is opening, and its last message is
/// the row's description, not its role.
#[test]
fn a_paired_macs_bot_row_draws_its_face_and_describes_its_last_message() {
    let mut bot = remote_bot("bot-1", "Reviewer", Some("Reviews pull requests"));
    bot.avatar = Some(aiden_json::json!({ "version": 1, "shape": "orb", "color": "sky" }));
    bot.preview = Some("Two reviews left".into());
    let groups = vec![RemoteBotGroup { host: studio(), bots: vec![bot] }];
    let h = mount_bots_section(groups.clone(), None);
    assert!(h.by_key("face-bot-1").is_some());
    let row = h.by_role("button", "Reviewer, on Studio").expect("row");
    assert_eq!(row.info.description.as_deref(), Some("Two reviews left"));
    let opening = mount_bots_section(groups, Some("host-b/bot-1"));
    assert!(opening.by_key("face-bot-1").is_none());
}
