//! port-of: renderer/lib/remote-pairing-lifecycle.test.ts

use aiden_feature_settings::remote_access::{
    PairingBadgeTone, RemoteDeviceView, RemotePairingLifecycle, RemotePairingPresentation, RemotePairingStatusState,
    RemotePairingStatusView, effective_remote_pairing_lifecycle, evaluate_remote_pairing_lifecycle,
    remote_pairing_presentation,
};

fn device(id: &str, last_seen_at: i64, revoked_at: Option<i64>) -> RemoteDeviceView {
    RemoteDeviceView {
        id: id.to_owned(),
        name: id.to_owned(),
        device_type: "iphone".to_owned(),
        client_version: "1".to_owned(),
        capabilities: vec![],
        created_at: 10,
        last_seen_at,
        revoked_at,
    }
}

/// ts: only the exact main-owned pairing session and issued device can complete a dialog
#[test]
fn only_the_exact_main_owned_pairing_session_and_issued_device_can_complete_a_dialog() {
    let unrelated_device = device("device_other", 20, None);
    assert_eq!(
        evaluate_remote_pairing_lifecycle(
            "pairing_current",
            Some(&RemotePairingStatusView {
                session_id: "pairing_other".to_owned(),
                state: RemotePairingStatusState::Finishing,
                device_id: Some(unrelated_device.id.clone()),
            }),
            std::slice::from_ref(&unrelated_device),
        ),
        RemotePairingLifecycle::Unrelated
    );

    assert_eq!(
        evaluate_remote_pairing_lifecycle(
            "pairing_current",
            Some(&RemotePairingStatusView {
                session_id: "pairing_current".to_owned(),
                state: RemotePairingStatusState::Finishing,
                device_id: Some("device_expected".to_owned()),
            }),
            std::slice::from_ref(&unrelated_device),
        ),
        RemotePairingLifecycle::Finishing { device: None }
    );

    let pending = device("device_expected", 0, None);
    assert!(matches!(
        evaluate_remote_pairing_lifecycle(
            "pairing_current",
            Some(&RemotePairingStatusView {
                session_id: "pairing_current".to_owned(),
                state: RemotePairingStatusState::Finishing,
                device_id: Some(pending.id.clone()),
            }),
            &[pending, unrelated_device.clone()],
        ),
        RemotePairingLifecycle::Finishing { .. }
    ));

    let connected = device("device_expected", 21, None);
    assert_eq!(
        evaluate_remote_pairing_lifecycle(
            "pairing_current",
            Some(&RemotePairingStatusView {
                session_id: "pairing_current".to_owned(),
                state: RemotePairingStatusState::Finishing,
                device_id: Some(connected.id.clone()),
            }),
            &[connected.clone(), unrelated_device],
        ),
        RemotePairingLifecycle::Connected { device: connected }
    );
}

/// ts: failed, expired, absent, and revoked pairing states never report connected
#[test]
fn failed_expired_absent_and_revoked_pairing_states_never_report_connected() {
    let revoked = device("device_expected", 20, Some(21));
    for (status_state, expected) in [
        (RemotePairingStatusState::Failed, RemotePairingLifecycle::Failed),
        (RemotePairingStatusState::Expired, RemotePairingLifecycle::Expired),
    ] {
        assert_eq!(
            evaluate_remote_pairing_lifecycle(
                "pairing_current",
                Some(&RemotePairingStatusView {
                    session_id: "pairing_current".to_owned(),
                    state: status_state,
                    device_id: None,
                }),
                std::slice::from_ref(&revoked),
            ),
            expected
        );
    }
    assert_eq!(
        evaluate_remote_pairing_lifecycle("pairing_current", None, std::slice::from_ref(&revoked)),
        RemotePairingLifecycle::Unrelated
    );
    assert!(matches!(
        evaluate_remote_pairing_lifecycle(
            "pairing_current",
            Some(&RemotePairingStatusView {
                session_id: "pairing_current".to_owned(),
                state: RemotePairingStatusState::Finishing,
                device_id: Some(revoked.id.clone()),
            }),
            &[revoked],
        ),
        RemotePairingLifecycle::Cancelled { .. }
    ));
}

/// ts: finishing presentation retains a disabled QR and ignores the elapsed bootstrap clock
#[test]
fn finishing_presentation_retains_a_disabled_qr_and_ignores_the_elapsed_bootstrap_clock() {
    assert_eq!(
        remote_pairing_presentation(&RemotePairingLifecycle::Finishing { device: None }, 0),
        RemotePairingPresentation {
            badge: "Finishing connection".to_owned(),
            tone: PairingBadgeTone::Blue,
            qr_disabled: true,
        }
    );
    assert_eq!(
        remote_pairing_presentation(&RemotePairingLifecycle::AwaitingScan, 61),
        RemotePairingPresentation {
            badge: "Expires in 1:01".to_owned(),
            tone: PairingBadgeTone::Blue,
            qr_disabled: false,
        }
    );
}

/// ts: an elapsed unconsumed pairing becomes expired without changing finishing work
#[test]
fn an_elapsed_unconsumed_pairing_becomes_expired_without_changing_finishing_work() {
    assert_eq!(
        effective_remote_pairing_lifecycle(RemotePairingLifecycle::AwaitingScan, 0),
        RemotePairingLifecycle::Expired
    );
    assert_eq!(
        effective_remote_pairing_lifecycle(RemotePairingLifecycle::AwaitingScan, -1),
        RemotePairingLifecycle::Expired
    );
    assert_eq!(
        effective_remote_pairing_lifecycle(RemotePairingLifecycle::AwaitingScan, 1),
        RemotePairingLifecycle::AwaitingScan
    );
    assert_eq!(
        effective_remote_pairing_lifecycle(RemotePairingLifecycle::Finishing { device: None }, 0),
        RemotePairingLifecycle::Finishing { device: None }
    );
}
