//! port-of: main/services/aiden-app-navigation.test.ts

use aiden_core::{FakeClock, SequentialIds};
use aiden_shell_core::app_navigation::{
    AidenAppNavigation, AidenDestination, NavigationError, NavigationOwner, NavigationResult, NavigationStatus,
    OpenOutcome,
};

fn owner(id: u64) -> NavigationOwner {
    NavigationOwner { id, document_id: "doc".into(), remote: false, destroyed: false }
}

/// ts: navigation acknowledges only its requesting live document and closed destination
#[test]
fn acknowledges_only_requesting_document() {
    let (clock, ids) = (FakeClock::new(0), SequentialIds::new(1, 0));
    let mut navigation = AidenAppNavigation::new();
    let owner = owner(7);
    let OpenOutcome::Pending(payload) = navigation.open("web-search", Some(&owner), false, &clock, &ids).unwrap()
    else {
        panic!("sent to the document")
    };
    assert_eq!(payload.path, "/settings?section=websearch");
    let other = NavigationOwner { document_id: "other".into(), ..owner.clone() };
    assert_eq!(navigation.acknowledge(Some(&payload.request_id), "opened", &other), None);
    assert_eq!(
        navigation.acknowledge(Some(&payload.request_id), "opened", &owner),
        Some(NavigationResult { status: NavigationStatus::Opened, destination: AidenDestination::WebSearch })
    );
    assert_eq!(navigation.acknowledge(Some(&payload.request_id), "opened", &owner), None);
    assert_eq!(
        navigation.open("https://example.test", Some(&owner), false, &clock, &ids).unwrap_err(),
        NavigationError::UnknownDestination
    );
    assert!(NavigationError::UnknownDestination.to_string().contains("Unknown"));
    let remote = NavigationOwner { remote: true, ..owner };
    assert_eq!(
        navigation.open("memory", Some(&remote), false, &clock, &ids).unwrap(),
        OpenOutcome::Done(NavigationResult {
            status: NavigationStatus::Unavailable,
            destination: AidenDestination::Memory
        })
    );
}

/// ts: the limits destination opens Context & Limits and extended destinations map to exact Settings sections
#[test]
fn limits_opens_context_and_limits() {
    let (clock, ids) = (FakeClock::new(0), SequentialIds::new(1, 0));
    let mut navigation = AidenAppNavigation::new();
    let owner = owner(8);
    let OpenOutcome::Pending(payload) = navigation.open("limits", Some(&owner), false, &clock, &ids).unwrap() else {
        panic!("sent to the document")
    };
    assert_eq!(payload.path, "/settings?section=limits");
    assert_eq!(
        navigation.acknowledge(Some(&payload.request_id), "opened", &owner),
        Some(NavigationResult { status: NavigationStatus::Opened, destination: AidenDestination::Limits })
    );
}

/// ts: document invalidation cannot be reported as successful navigation
#[test]
fn invalidation_is_unavailable() {
    let (clock, ids) = (FakeClock::new(0), SequentialIds::new(1, 0));
    let mut navigation = AidenAppNavigation::new();
    let owner = owner(1);
    let OpenOutcome::Pending(payload) = navigation.open("appearance", Some(&owner), false, &clock, &ids).unwrap()
    else {
        panic!("sent to the document")
    };
    assert_eq!(
        navigation.invalidate(1, "doc"),
        vec![NavigationResult { status: NavigationStatus::Unavailable, destination: AidenDestination::Appearance }]
    );
    assert_eq!(navigation.acknowledge(Some(&payload.request_id), "opened", &owner), None);
}

/// main `aiden-app-navigation.test.ts:47`: the newer destinations open their Settings sections, and
/// every one of them is a section Settings has.
#[test]
fn every_destination_opens_its_settings_section() {
    let (clock, ids) = (FakeClock::new(0), SequentialIds::new(1, 0));
    let owner = owner(9);
    let mut navigation = AidenAppNavigation::new();
    for (destination, section) in [
        ("mcp", "mcp"),
        ("aiden-live", "geminiLive"),
        ("scheduled-tasks", "scheduledTasks"),
        ("computer-use", "computerUse"),
        ("bot-bubbles", "botBubbles"),
        ("approvals", "approvals"),
    ] {
        let OpenOutcome::Pending(request) = navigation.open(destination, Some(&owner), false, &clock, &ids).unwrap()
        else {
            panic!("sent to the document")
        };
        assert_eq!(request.path, format!("/settings?section={section}"));
        assert!(navigation.acknowledge(Some(&request.request_id), "opened", &owner).is_some());
    }
    assert_eq!(AidenDestination::ALL.len(), 31);
    assert!(AidenDestination::ALL.iter().all(|d| AidenDestination::parse(d.as_str()) == Some(*d)));
}
