//! port-of: renderer/main/bots/bot-chat-places.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::chat_places::{
    BotAvailableWorkspace, BotChatPlace, BotChatPlaceApproval, BotChatPlaceEntry, BotChatPlacesAction,
    BotChatPlacesDialogState, BotChatPlacesView, StartedChatView, bot_chat_places_dialog, bot_chat_places_summary,
    started_chat_status, started_chat_working,
};
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with};

fn workspaces() -> Vec<BotAvailableWorkspace> {
    vec![
        BotAvailableWorkspace {
            workspace_id: "ws-site".to_owned(),
            name: "Website".to_owned(),
            folder_path: "/Users/me/site".to_owned(),
        },
        BotAvailableWorkspace {
            workspace_id: "ws-api".to_owned(),
            name: "API".to_owned(),
            folder_path: "/Users/me/api".to_owned(),
        },
    ]
}

fn make_view(places: &[BotChatPlace], enabled: bool) -> BotChatPlacesView {
    let all = workspaces();
    let resolved: Vec<BotChatPlaceEntry> = places
        .iter()
        .filter_map(|p| {
            let ws = all.iter().find(|w| w.workspace_id == p.workspace_id)?;
            Some(BotChatPlaceEntry {
                workspace_id: ws.workspace_id.clone(),
                name: ws.name.clone(),
                folder_path: ws.folder_path.clone(),
                approval: p.approval,
            })
        })
        .collect();
    let available = all.into_iter().filter(|w| !places.iter().any(|p| p.workspace_id == w.workspace_id)).collect();
    BotChatPlacesView { places: resolved, available, enabled }
}

struct State {
    select: PanelSelect,
    dialog: BotChatPlacesDialogState,
    saves: Vec<Vec<BotChatPlace>>,
    stops: Vec<String>,
    fail_saves: bool,
    retry_started_data: Option<Vec<StartedChatView>>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, m) = kit();
    bot_chat_places_dialog(
        &s.dialog,
        (&s.select, |st: &mut State| &mut st.select),
        Rc::new(|st: &mut State, action: BotChatPlacesAction| match action {
            BotChatPlacesAction::Save(places) => {
                if st.fail_saves {
                    st.dialog.error = Some("disk full".to_owned());
                    return;
                }
                st.dialog.error = None;
                let enabled = st.dialog.view.as_ref().is_none_or(|v| v.enabled);
                st.saves.push(places.clone());
                st.dialog.view = Some(make_view(&places, enabled));
                st.dialog.candidate.clear();
            }
            BotChatPlacesAction::SelectCandidate(id) => st.dialog.candidate = id,
            BotChatPlacesAction::StopChat(chat_id) => {
                st.stops.push(chat_id.clone());
                if let Some(list) = st.dialog.started.as_mut() {
                    for chat in list.iter_mut() {
                        if chat.chat_id == chat_id {
                            chat.state = "done".to_owned();
                            chat.outcome = Some("stopped".to_owned());
                        }
                    }
                }
            }
            BotChatPlacesAction::RetryStarted => {
                if let Some(data) = st.retry_started_data.take() {
                    st.dialog.started = Some(data);
                    st.dialog.started_error = false;
                }
            }
            _ => {}
        }),
        PanelLook { m: &m, p: &p, t: &t },
    )
}

/// ts: adding a workspace saves it as Ask each time and offers only the ones not on the list
#[test]
fn adding_a_workspace_saves_it_as_ask_each_time_and_offers_only_the_ones_not_on_the_list() {
    let mut h = mount_with(
        State {
            select: PanelSelect::default(),
            dialog: BotChatPlacesDialogState {
                bot_name: "COS".to_owned(),
                view: Some(make_view(&[], true)),
                ..Default::default()
            },
            saves: Vec::new(),
            stops: Vec::new(),
            fail_saves: false,
            retry_started_data: None,
        },
        view,
    );
    assert!(all_text(&h).contains("No workspaces yet."));
    h.click("bot-chat-places-picker");
    h.settle();
    assert!(has_role_name(&h, "option", "Website"));
    assert!(has_role_name(&h, "option", "API"));
    let website = h.by_role("option", "Website").expect("Website option");
    h.click_node(&website);
    h.settle();
    h.click("bot-chat-places-add");
    h.settle();

    assert_eq!(
        h.state().saves.last().unwrap(),
        &vec![BotChatPlace { workspace_id: "ws-site".to_owned(), approval: BotChatPlaceApproval::Ask }]
    );
    assert!(all_text(&h).contains("/Users/me/site"));
    let available: Vec<&str> =
        h.state().dialog.view.as_ref().unwrap().available.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(available, vec!["API"]);
    h.click("bot-chat-places-picker");
    h.settle();
    assert!(!has_role_name(&h, "option", "Website"), "an added workspace leaves the picker");
    assert!(has_role_name(&h, "option", "API"));
}

/// ts: a workspace can be switched to Always allow, or removed
#[test]
fn a_workspace_can_be_switched_to_always_allow_or_removed() {
    let initial = vec![
        BotChatPlace { workspace_id: "ws-site".to_owned(), approval: BotChatPlaceApproval::Ask },
        BotChatPlace { workspace_id: "ws-api".to_owned(), approval: BotChatPlaceApproval::Ask },
    ];
    let mut h = mount_with(
        State {
            select: PanelSelect::default(),
            dialog: BotChatPlacesDialogState {
                bot_name: "COS".to_owned(),
                view: Some(make_view(&initial, true)),
                ..Default::default()
            },
            saves: Vec::new(),
            stops: Vec::new(),
            fail_saves: false,
            retry_started_data: None,
        },
        view,
    );
    assert!(has_role_name(&h, "combobox", "When COS starts a chat in Website"));
    h.click("bot-chat-place-approval-ws-site");
    h.settle();
    let always = h.by_role("option", "Always allow").expect("Always allow option");
    h.click_node(&always);
    h.settle();
    assert_eq!(
        h.state().saves.last().unwrap(),
        &vec![
            BotChatPlace { workspace_id: "ws-site".to_owned(), approval: BotChatPlaceApproval::Always },
            BotChatPlace { workspace_id: "ws-api".to_owned(), approval: BotChatPlaceApproval::Ask },
        ]
    );
    assert!(all_text(&h).contains("Always allow"));

    h.click("bot-chat-place-remove-ws-api");
    h.settle();
    assert_eq!(
        h.state().saves.last().unwrap(),
        &vec![BotChatPlace { workspace_id: "ws-site".to_owned(), approval: BotChatPlaceApproval::Always }]
    );
}

/// ts: a failed save says so and keeps the list as it was
#[test]
fn a_failed_save_says_so_and_keeps_the_list_as_it_was() {
    let initial = vec![BotChatPlace { workspace_id: "ws-site".to_owned(), approval: BotChatPlaceApproval::Ask }];
    let mut h = mount_with(
        State {
            select: PanelSelect::default(),
            dialog: BotChatPlacesDialogState {
                bot_name: "COS".to_owned(),
                view: Some(make_view(&initial, true)),
                ..Default::default()
            },
            saves: Vec::new(),
            stops: Vec::new(),
            fail_saves: true,
            retry_started_data: None,
        },
        view,
    );
    h.click("bot-chat-place-remove-ws-site");
    h.settle();
    assert!(all_text(&h).contains("disk full"));
    assert!(has_role_name(&h, "button", "Remove Website"));
}

/// ts: while chats can't start other chats, the dialog says where to turn it on
#[test]
fn while_chats_cant_start_other_chats_the_dialog_says_where_to_turn_it_on() {
    let h = mount_with(
        State {
            select: PanelSelect::default(),
            dialog: BotChatPlacesDialogState {
                bot_name: "COS".to_owned(),
                view: Some(make_view(&[], false)),
                ..Default::default()
            },
            saves: Vec::new(),
            stops: Vec::new(),
            fail_saves: false,
            retry_started_data: None,
        },
        view,
    );
    assert!(all_text(&h).contains("Settings → Approvals & Automation → Approvals → Advanced"));
}

/// ts: the Permissions row sums up the list
#[test]
fn the_permissions_row_sums_up_the_list() {
    let place = |name: &str| BotChatPlaceEntry {
        workspace_id: name.to_owned(),
        name: name.to_owned(),
        folder_path: format!("/{name}"),
        approval: BotChatPlaceApproval::Ask,
    };
    assert_eq!(
        bot_chat_places_summary(Some(&BotChatPlacesView { places: vec![], available: vec![], enabled: true })),
        "Nowhere yet"
    );
    assert_eq!(
        bot_chat_places_summary(Some(&BotChatPlacesView {
            places: vec![place("Website")],
            available: vec![],
            enabled: true
        })),
        "Website"
    );
    assert_eq!(
        bot_chat_places_summary(Some(&BotChatPlacesView {
            places: vec![place("a"), place("b")],
            available: vec![],
            enabled: true
        })),
        "2 workspaces"
    );
    assert!(
        bot_chat_places_summary(Some(&BotChatPlacesView {
            places: vec![place("a")],
            available: vec![],
            enabled: false
        }))
        .starts_with("Off")
    );
}

/// ts: the chats a Bot started are listed with their state; a working one can be stopped
#[test]
fn the_chats_a_bot_started_are_listed_with_their_state_a_working_one_can_be_stopped() {
    let mut h = mount_with(
        State {
            select: PanelSelect::default(),
            dialog: BotChatPlacesDialogState {
                bot_name: "COS".to_owned(),
                view: Some(make_view(&[], true)),
                started: Some(vec![
                    StartedChatView {
                        chat_id: "c-1".to_owned(),
                        title: "Fix the footer".to_owned(),
                        state: "running".to_owned(),
                        reason: None,
                        outcome: None,
                        branch: Some("bot/footer".to_owned()),
                        took_over: false,
                    },
                    StartedChatView {
                        chat_id: "c-2".to_owned(),
                        title: "Update docs".to_owned(),
                        state: "done".to_owned(),
                        reason: None,
                        outcome: Some("completed".to_owned()),
                        branch: None,
                        took_over: false,
                    },
                ]),
                ..Default::default()
            },
            saves: Vec::new(),
            stops: Vec::new(),
            fail_saves: false,
            retry_started_data: None,
        },
        view,
    );
    let txt = all_text(&h);
    assert!(txt.contains("Chats it started"));
    assert!(txt.contains("Working · bot/footer"));
    assert!(txt.contains("Done"));
    assert!(!has_role_name(&h, "button", "Stop Update docs"));

    h.click("bot-started-stop-c-1");
    h.settle();
    assert_eq!(h.state().stops, vec!["c-1"]);
    assert!(all_text(&h).contains("Stopped · bot/footer"));
    assert!(has_role_name(&h, "button", "Open Fix the footer"));
}

/// ts: when the chats it started can't be read, the dialog says so and can try again
#[test]
fn when_the_chats_it_started_cant_be_read_the_dialog_says_so_and_can_try_again() {
    let mut h = mount_with(
        State {
            select: PanelSelect::default(),
            dialog: BotChatPlacesDialogState {
                bot_name: "COS".to_owned(),
                view: Some(make_view(&[], true)),
                started: None,
                started_error: true,
                ..Default::default()
            },
            saves: Vec::new(),
            stops: Vec::new(),
            fail_saves: false,
            retry_started_data: Some(vec![StartedChatView {
                chat_id: "chat-1".to_owned(),
                title: "Fix the footer".to_owned(),
                state: "done".to_owned(),
                reason: None,
                outcome: Some("completed".to_owned()),
                branch: None,
                took_over: false,
            }]),
        },
        view,
    );
    h.click("bot-started-chats-retry");
    h.settle();
    assert!(all_text(&h).contains("Fix the footer"));
}

/// Every state reads as `startedChatStatus` words it, and only live chats count as working.
#[test]
fn each_started_chat_state_reads_as_the_chat_chip_words_it() {
    let chat = |state: &str, outcome: Option<&str>, reason: Option<&str>, took_over: bool| StartedChatView {
        chat_id: "c-1".to_owned(),
        title: "Fix the footer".to_owned(),
        state: state.to_owned(),
        outcome: outcome.map(str::to_owned),
        reason: reason.map(str::to_owned),
        branch: None,
        took_over,
    };
    for (view, status, working) in [
        (chat("running", None, None, false), "Working", true),
        (chat("waiting_for_approval", None, None, false), "Needs your approval", true),
        (chat("waiting_for_input", None, None, false), "Needs your answer", true),
        (chat("done", Some("stopped"), None, false), "Stopped", false),
        (chat("done", Some("completed"), None, false), "Done", false),
        (chat("failed", None, Some("interrupted"), false), "Interrupted", false),
        (chat("failed", None, None, false), "Stopped with an error", false),
        (chat("idle", None, None, false), "Idle", false),
        (chat("running", None, None, true), "Yours now", true),
    ] {
        assert_eq!(started_chat_status(&view), status);
        assert_eq!(started_chat_working(&view), working, "{status}");
    }
}
