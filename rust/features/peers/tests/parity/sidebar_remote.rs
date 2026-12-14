//! port-of: renderer/components/sidebar-remote.test.tsx

use aiden_feature_peers::sidebar_remote::{
    machine_badges, machine_filter_chip, remote_host_marker, remote_host_status_list,
};
use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_peer::hosts::sidebar_remote_groups::{SidebarHost, SidebarMachineFilter};
use aiden_peer::types::PeerBlockedReason;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use super::kit;

fn mount_with<S: 'static>(state: S, view: fn(&S, &mut Cx<S>) -> El) -> Harness<S> {
    let mut h = Harness::mount(state, view, (600.0, 400.0), false);
    h.settle();
    h
}

fn hosts() -> Vec<SidebarHost> {
    vec![
        SidebarHost {
            id: "studio".into(),
            label: "Studio".into(),
            availability: HostAvailability::Online,
            blocked_reason: None,
        },
        SidebarHost {
            id: "laptop".into(),
            label: "Laptop".into(),
            availability: HostAvailability::Offline,
            blocked_reason: None,
        },
        SidebarHost {
            id: "mini".into(),
            label: "Mini".into(),
            availability: HostAvailability::Blocked,
            blocked_reason: Some(PeerBlockedReason::Auth),
        },
        SidebarHost {
            id: "air".into(),
            label: "Air".into(),
            availability: HostAvailability::Connecting,
            blocked_reason: None,
        },
    ]
}

/// ts: the globe marker names the host it lives on, and says when that host is offline
#[test]
fn the_globe_marker_names_the_host_it_lives_on_and_says_when_that_host_is_offline() {
    fn view(s: &(String, bool), _: &mut Cx<(String, bool)>) -> El {
        let (p, _, _) = kit();
        remote_host_marker(&s.0, s.1, &p)
    }
    let live = mount_with(("Studio (a1b2)".to_owned(), false), view);
    let imgs: Vec<_> = live.elements().into_iter().filter(|e| e.role == "img").collect();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].label.as_deref(), Some("On Studio (a1b2)"));

    let stale = mount_with(("Studio".to_owned(), true), view);
    let imgs_stale: Vec<_> = stale.elements().into_iter().filter(|e| e.role == "img").collect();
    assert_eq!(imgs_stale[0].label.as_deref(), Some("On Studio, offline"));
}

/// ts: machine badges appear only when a group spans more than one machine
#[test]
fn machine_badges_appear_only_when_a_group_spans_more_than_one_machine() {
    let (p, t, _) = kit();
    assert!(machine_badges(&["This Mac".to_owned()], &p, &t).is_none());

    #[allow(clippy::ptr_arg)]
    fn view(labels: &Vec<String>, _: &mut Cx<Vec<String>>) -> El {
        let (p, t, _) = kit();
        machine_badges(labels, &p, &t).unwrap()
    }
    let h = mount_with(vec!["This Mac".to_owned(), "Studio".to_owned()], view);
    let wrapper = h.elements().into_iter().find(|e| e.label.as_deref() == Some("On This Mac, Studio"));
    assert!(wrapper.is_some());
    let texts: Vec<_> = h.elements().into_iter().filter_map(|e| e.text).collect();
    assert_eq!(texts.join(""), "This MacStudio");
}

/// ts: the filter chip shows the machine and offers a labelled way back to all machines
#[test]
fn the_filter_chip_shows_the_machine_and_offers_a_labelled_way_back_to_all_machines() {
    #[allow(clippy::ptr_arg)]
    fn view(label: &String, _: &mut Cx<String>) -> El {
        let (p, t, _) = kit();
        machine_filter_chip::<String>(label, |_, _| {}, &p, &t)
    }
    let h = mount_with("Laptop".to_owned(), view);
    assert!(h.elements().into_iter().any(|e| e.text.as_deref() == Some("Laptop")));
    let buttons: Vec<_> = h.elements().into_iter().filter(|e| e.role == "button").collect();
    assert_eq!(buttons.len(), 1);
    assert_eq!(buttons[0].label.as_deref(), Some("Show all computers instead of Laptop only"));
}

/// ts: offline and blocked hosts get a status row with the matching recovery action
#[test]
fn offline_and_blocked_hosts_get_a_status_row_with_the_matching_recovery_action() {
    fn view(s: &(Vec<SidebarHost>, SidebarMachineFilter), _: &mut Cx<(Vec<SidebarHost>, SidebarMachineFilter)>) -> El {
        let (p, t, _) = kit();
        remote_host_status_list::<(Vec<SidebarHost>, SidebarMachineFilter)>(
            &s.0,
            &s.1,
            None,
            |_, _, _| {},
            |_, _| {},
            &p,
            &t,
        )
        .unwrap()
    }
    let h = mount_with((hosts(), SidebarMachineFilter::All), view);
    let statuses: Vec<_> = h.elements().into_iter().filter(|e| e.role == "status").collect();
    assert_eq!(statuses.len(), 2);
    assert!(h.by_role("button", "Reconnect to Laptop").is_some());
    assert!(h.by_role("button", "Open Connections to re-pair Mini").is_some());
    let texts: Vec<_> = h.elements().into_iter().filter_map(|e| e.text).collect();
    let joined = texts.join(" ");
    assert!(joined.contains("Laptop") && joined.contains("Offline"));
    assert!(joined.contains("Mini") && joined.contains("Needs re-pairing"));
}

/// ts: status rows follow the machine filter
#[test]
fn status_rows_follow_the_machine_filter() {
    fn view(s: &(Vec<SidebarHost>, SidebarMachineFilter), _: &mut Cx<(Vec<SidebarHost>, SidebarMachineFilter)>) -> El {
        let (p, t, _) = kit();
        remote_host_status_list::<(Vec<SidebarHost>, SidebarMachineFilter)>(
            &s.0,
            &s.1,
            None,
            |_, _, _| {},
            |_, _| {},
            &p,
            &t,
        )
        .unwrap()
    }
    let laptop_only = mount_with((hosts(), SidebarMachineFilter::Host("laptop".into())), view);
    let statuses: Vec<_> = laptop_only.elements().into_iter().filter(|e| e.role == "status").collect();
    assert_eq!(statuses.len(), 1);
    assert!(laptop_only.by_role("button", "Reconnect to Laptop").is_some());

    let (p, t, _) = kit();
    assert!(
        remote_host_status_list::<()>(
            &hosts(),
            &SidebarMachineFilter::Host("studio".into()),
            None,
            |_, _, _| {},
            |_, _| {},
            &p,
            &t
        )
        .is_none()
    );
    assert!(
        remote_host_status_list::<()>(&hosts(), &SidebarMachineFilter::Local, None, |_, _, _| {}, |_, _| {}, &p, &t)
            .is_none()
    );
    let online_only: Vec<_> = hosts().into_iter().filter(|h| h.availability == HostAvailability::Online).collect();
    assert!(
        remote_host_status_list::<()>(&online_only, &SidebarMachineFilter::All, None, |_, _, _| {}, |_, _| {}, &p, &t)
            .is_none()
    );
}
