//! port-of: main/services/browser/bot-profile.test.ts

use aiden_bots::browser::{
    bot_browser_partition, bot_browser_profile_id, bot_id_for_browser_workspace, bot_id_of_browser_profile,
    browser_partition, browser_workspaces_of_bot, forget_bot_browser_workspace, is_bot_browser_profile_id,
    register_bot_browser_workspace,
};

/// ts: a Bot's browser profile round-trips its id and never looks like a person's profile
#[test]
fn a_bots_browser_profile_round_trips_its_id_and_never_looks_like_a_persons_profile() {
    let id = bot_browser_profile_id("bot:2f1c").unwrap();
    assert_eq!(is_bot_browser_profile_id(&id), true);
    assert_eq!(bot_id_of_browser_profile(&id), Some("bot:2f1c"));
    for personal in ["default", "private", "profile-0b6d0d2f-8e47-4d61-9f43-3d4f0b9a1e2c"] {
        assert_eq!(is_bot_browser_profile_id(personal), false, "{personal}");
        assert_eq!(bot_id_of_browser_profile(personal), None, "{personal}");
    }
    assert_eq!(is_bot_browser_profile_id("bot:"), false);
}

/// ts: each Bot gets its own persistent partition, apart from every workspace profile
#[test]
fn each_bot_gets_its_own_persistent_partition_apart_from_every_workspace_profile() {
    let first = bot_browser_partition("bot:2f1c").unwrap();
    let second = bot_browser_partition("bot:9a77").unwrap();
    assert_ne!(first, second);
    for partition in [&first, &second] {
        assert!(partition.starts_with("persist:"), "{partition}");
        let rest = &partition["persist:".len()..];
        assert!(!rest.contains('/') && !rest.contains('\\') && !rest.contains(':'), "{partition}");
    }
    for profile in ["default", "private", "profile-1"] {
        assert_ne!(first, browser_partition(profile, false));
        assert_ne!(first, browser_partition(&bot_browser_profile_id("bot:2f1c").unwrap(), false));
    }
}

/// ts: a Bot id that can't name a directory has no browser profile
#[test]
fn a_bot_id_that_cant_name_a_directory_has_no_browser_profile() {
    assert!(bot_browser_profile_id("bot:../x/y").is_err());
    assert!(bot_browser_partition("").is_err());
}

/// ts: the admission registry maps a managed workspace to exactly one Bot until it is forgotten
#[test]
fn the_admission_registry_maps_a_managed_workspace_to_exactly_one_bot_until_it_is_forgotten() {
    register_bot_browser_workspace("managed-a", "bot:a").unwrap();
    register_bot_browser_workspace("managed-a", "bot:a").unwrap();
    register_bot_browser_workspace("managed-a2", "bot:a").unwrap();
    register_bot_browser_workspace("managed-b", "bot:b").unwrap();
    assert_eq!(bot_id_for_browser_workspace("managed-a").as_deref(), Some("bot:a"));
    assert_eq!(bot_id_for_browser_workspace("workspace-of-the-person"), None);
    assert!(register_bot_browser_workspace("managed-a", "bot:b").unwrap_err().contains("another Bot"));
    let mut workspaces = browser_workspaces_of_bot("bot:a");
    workspaces.sort();
    assert_eq!(workspaces, vec!["managed-a", "managed-a2"]);
    forget_bot_browser_workspace("bot:a");
    assert_eq!(bot_id_for_browser_workspace("managed-a"), None);
    assert!(browser_workspaces_of_bot("bot:a").is_empty());
    assert_eq!(bot_id_for_browser_workspace("managed-b").as_deref(), Some("bot:b"));
    forget_bot_browser_workspace("bot:b");
}
