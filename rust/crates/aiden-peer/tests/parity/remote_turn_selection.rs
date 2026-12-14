//! port-of: renderer/lib/hosts/remote-turn-selection.test.ts

use aiden_peer::hosts::host_resources::{
    HostModel, HostModelCatalog, HostModelChoice, HostModelDefaults, HostModelProvider,
};
use aiden_peer::hosts::remote_turn_selection::{RemoteTurnPick, resolve_remote_turn_selection};

fn catalog() -> HostModelCatalog {
    HostModelCatalog {
        providers: vec![HostModelProvider {
            id: "acme".to_owned(),
            label: "Acme".to_owned(),
            models: vec![
                HostModel {
                    id: "deep".to_owned(),
                    label: "Deep".to_owned(),
                    supports_images: false,
                    thinking_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                    default_thinking_level: Some("medium".to_owned()),
                    thinking_can_disable: false,
                    hidden: false,
                },
                HostModel {
                    id: "fast".to_owned(),
                    label: "Fast".to_owned(),
                    supports_images: true,
                    thinking_levels: Vec::new(),
                    default_thinking_level: None,
                    thinking_can_disable: true,
                    hidden: false,
                },
                HostModel {
                    id: "old".to_owned(),
                    label: "Old".to_owned(),
                    supports_images: false,
                    thinking_levels: Vec::new(),
                    default_thinking_level: None,
                    thinking_can_disable: true,
                    hidden: true,
                },
            ],
        }],
        defaults: HostModelDefaults::default(),
    }
}

fn choice(provider: &str, model: &str) -> HostModelChoice {
    HostModelChoice { provider_id: provider.to_owned(), model_id: model.to_owned() }
}

/// ts: with no pick, the chat shows its own model and the host's default effort, and a turn sends neither
#[test]
fn with_no_pick_the_chat_shows_its_own_model_and_the_hosts_default_effort_and_a_turn_sends_neither() {
    let cat = catalog();
    let deep = choice("acme", "deep");
    let sel = resolve_remote_turn_selection(Some(&cat), Some(&deep), &RemoteTurnPick::default());
    assert_eq!(sel.model.as_ref(), Some(&deep));
    assert_eq!(sel.host_model.as_ref().map(|m| m.label.as_str()), Some("Deep"));
    assert_eq!(sel.levels, vec!["low", "medium", "high"]);
    assert_eq!(sel.thinking_level.as_deref(), Some("medium"));
    assert!(!sel.can_disable);
    assert!(sel.extras.model.is_none());
    assert!(sel.extras.thinking_level.is_none());
}

/// ts: a picked model and effort go with the next turn; picking the chat's own model sends no change
#[test]
fn a_picked_model_and_effort_go_with_the_next_turn_picking_the_chats_own_model_sends_no_change() {
    let cat = catalog();
    let deep = choice("acme", "deep");
    let fast = choice("acme", "fast");
    let picked = resolve_remote_turn_selection(
        Some(&cat),
        Some(&fast),
        &RemoteTurnPick { model: Some(deep.clone()), thinking_level: Some("high".to_owned()) },
    );
    assert_eq!(
        picked.extras.model.as_ref().map(|m| (&m.provider_id, &m.model_id)),
        Some((&deep.provider_id, &deep.model_id))
    );
    assert_eq!(picked.extras.thinking_level.as_deref(), Some("high"));

    let same = resolve_remote_turn_selection(
        Some(&cat),
        Some(&deep),
        &RemoteTurnPick { model: Some(deep.clone()), thinking_level: None },
    );
    assert!(same.extras.model.is_none());
    assert!(same.extras.thinking_level.is_none());
}

/// ts: an effort the shown model doesn't run at is dropped, and a model without levels hides the control
#[test]
fn an_effort_the_shown_model_doesnt_run_at_is_dropped_and_a_model_without_levels_hides_the_control() {
    let cat = catalog();
    let deep = choice("acme", "deep");
    let fast = choice("acme", "fast");
    let switched = resolve_remote_turn_selection(
        Some(&cat),
        Some(&deep),
        &RemoteTurnPick { model: Some(fast.clone()), thinking_level: Some("high".to_owned()) },
    );
    assert!(switched.levels.is_empty());
    assert_eq!(switched.thinking_level, None);
    assert_eq!(switched.extras.model.as_ref().map(|m| m.model_id.as_str()), Some("fast"));
    assert!(switched.extras.thinking_level.is_none());

    let unknown_level = resolve_remote_turn_selection(
        Some(&cat),
        Some(&deep),
        &RemoteTurnPick { model: None, thinking_level: Some("max".to_owned()) },
    );
    assert_eq!(unknown_level.thinking_level.as_deref(), Some("medium"));
    assert!(unknown_level.extras.model.is_none());
    assert!(unknown_level.extras.thinking_level.is_none());
}

/// ts: a pick the host no longer lists falls back to the chat's model; a hidden model still shows for its chat
#[test]
fn a_pick_the_host_no_longer_lists_falls_back_to_the_chats_model_a_hidden_model_still_shows_for_its_chat() {
    let cat = catalog();
    let deep = choice("acme", "deep");
    let gone = resolve_remote_turn_selection(
        Some(&cat),
        Some(&deep),
        &RemoteTurnPick { model: Some(choice("acme", "removed")), thinking_level: None },
    );
    assert_eq!(gone.model.as_ref(), Some(&deep));
    assert!(gone.extras.model.is_none());

    let hidden = resolve_remote_turn_selection(Some(&cat), Some(&choice("acme", "old")), &RemoteTurnPick::default());
    assert_eq!(hidden.host_model.as_ref().map(|m| m.label.as_str()), Some("Old"));
}

/// ts: before the host's models arrive, or on a host that doesn't say the chat's model, nothing is guessed
#[test]
fn before_the_hosts_models_arrive_or_on_a_host_that_doesnt_say_the_chats_model_nothing_is_guessed() {
    let cat = catalog();
    let deep = choice("acme", "deep");
    let loading = resolve_remote_turn_selection(
        None,
        Some(&deep),
        &RemoteTurnPick { model: None, thinking_level: Some("high".to_owned()) },
    );
    assert_eq!(loading.model.as_ref(), Some(&deep));
    assert!(loading.levels.is_empty());
    assert!(loading.extras.model.is_none());
    assert!(loading.extras.thinking_level.is_none());

    let unknown_chat = resolve_remote_turn_selection(Some(&cat), None, &RemoteTurnPick::default());
    assert!(unknown_chat.model.is_none());
    assert!(unknown_chat.extras.model.is_none());
    assert!(unknown_chat.extras.thinking_level.is_none());
}
