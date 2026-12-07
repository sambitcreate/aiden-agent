//! port-of: main/services/recent-chat-cache.test.ts

use aiden_chats::recent_cache::RecentChatCache;

/// ts: opening many chats keeps only the most recently used ones
#[test]
fn opening_many_chats_keeps_only_the_most_recently_used_ones() {
    let mut cache = RecentChatCache::new(3).unwrap();
    for index in 1..=200 {
        cache.set(&format!("chat-{index}"), format!("profile-{index}"));
    }

    assert_eq!(cache.len(), 3);
    assert_eq!(cache.get("chat-1"), None);
    assert_eq!(cache.get("chat-197"), None);
    let values: Vec<String> =
        ["chat-198", "chat-199", "chat-200"].iter().map(|chat_id| cache.get(chat_id).unwrap().clone()).collect();
    assert_eq!(values, ["profile-198", "profile-199", "profile-200"]);
}

/// ts: a chat that is read or re-registered survives newer chats
#[test]
fn a_chat_that_is_read_or_re_registered_survives_newer_chats() {
    let mut cache = RecentChatCache::new(2).unwrap();
    cache.set("open", 1u8);
    cache.set("background", 2);
    assert_eq!(cache.get("open"), Some(&1));
    cache.set("new", 3);

    assert_eq!(cache.get("background"), None);
    assert_eq!(cache.get("open"), Some(&1));

    cache.set("open", 4);
    cache.set("newer", 5);
    assert_eq!(cache.get("new"), None);
    assert_eq!(cache.get("open"), Some(&4));
}

/// ts: deleting a chat frees its slot and falsy values are still cached
#[test]
fn deleting_a_chat_frees_its_slot_and_falsy_values_are_still_cached() {
    let mut cache = RecentChatCache::new(2).unwrap();
    cache.set("zero", 0u8);
    cache.set("deleted", 1);
    cache.delete("deleted");
    cache.set("kept", 2);

    assert_eq!(cache.len(), 2);
    assert_eq!(cache.get("zero"), Some(&0));
    assert_eq!(cache.get("deleted"), None);
}

/// ts: a cache without room for a chat is rejected
#[test]
fn a_cache_without_room_for_a_chat_is_rejected() {
    assert_eq!(RecentChatCache::<u8>::new(0).unwrap_err(), "A recent-chat cache needs room for at least one chat.");
}
