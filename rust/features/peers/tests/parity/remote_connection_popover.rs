//! port-of: renderer/components/remote-connection-popover.test.tsx
//!
//! The `DeviceRow` cases. The sidebar trigger case runs in the real app, through its own device
//! grouping: `apps/aiden-desktop/tests/e2e/remote_connection_popover.rs`.

use aiden_feature_peers::remote_connection_popover::{PopoverRemoteDevice, device_row};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use super::kit;

fn make_device(device_type: &str, last_seen_at: i64) -> PopoverRemoteDevice {
    PopoverRemoteDevice {
        id: "device_1".to_owned(),
        name: "Travel device".to_owned(),
        device_type: device_type.to_owned(),
        last_seen_at,
        revoked_at: None,
    }
}

fn mount_with<S: 'static>(state: S, view: fn(&S, &mut Cx<S>) -> El) -> Harness<S> {
    let mut h = Harness::mount(state, view, (600.0, 400.0), false);
    h.settle();
    h
}

fn all_text<S>(h: &Harness<S>) -> String {
    let mut parts = Vec::new();
    for node in h.elements() {
        if let Some(t) = node.text {
            parts.push(t);
        }
        if let Some(l) = node.label {
            parts.push(l);
        }
    }
    parts.join(" ")
}

/// ts: a pending device explains first contact without showing an epoch timestamp
#[test]
fn a_pending_device_explains_first_contact_without_showing_an_epoch_timestamp() {
    fn view(d: &PopoverRemoteDevice, _: &mut Cx<PopoverRemoteDevice>) -> El {
        let (p, t, _) = kit();
        device_row(d, "pending", 1_800_000_000_000, &p, &t)
    }
    let h = mount_with(make_device("iphone", 0), view);
    let txt = all_text(&h);
    assert!(txt.contains("Finishing connection"), "got: {txt}");
    assert!(txt.contains("Waiting for the first authenticated connection"), "got: {txt}");
    assert!(!txt.contains("1970") && !txt.contains("Last seen"), "got: {txt}");
}

/// ts: Android and desktop pairings have their own accessible device identity
#[test]
fn android_and_desktop_pairings_have_their_own_accessible_device_identity() {
    fn view(d: &PopoverRemoteDevice, _: &mut Cx<PopoverRemoteDevice>) -> El {
        let (p, t, _) = kit();
        device_row(d, "pending", 1_800_000_000_000, &p, &t)
    }
    let android = all_text(&mount_with(make_device("android", 0), view));
    assert!(android.contains("Android device"), "got: {android}");
    assert!(!android.contains("iPhone") && !android.contains("iPad"), "got: {android}");

    let linux = all_text(&mount_with(make_device("linux", 0), view));
    assert!(linux.contains("Linux"), "got: {linux}");
}
