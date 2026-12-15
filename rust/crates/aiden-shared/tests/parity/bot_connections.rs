//! port-of: renderer/shared/bot-connections.test.ts

use aiden_shared::bots::connections::{BotConnectionSetupEntry, connection_suggestion_for};
use aiden_shared::bots::connector_catalog::{COMPOSIO_APPS, get_connector_catalog_entry, is_connector_available};

/// ts: a directly connectable catalog plugin opens its own preset setup
#[test]
fn a_directly_connectable_catalog_plugin_opens_its_own_preset_setup() {
    let notion = connection_suggestion_for("notion").unwrap();
    assert_eq!(notion.plugin_id, "notion");
    assert_eq!(notion.name, "Notion");
    assert_eq!(notion.icon_id, "notion");
    assert_eq!(notion.setup_entry, BotConnectionSetupEntry::McpPreset { preset_id: "notion".into() });
    let composio = connection_suggestion_for("composio").unwrap();
    assert_eq!(composio.setup_entry, BotConnectionSetupEntry::McpPreset { preset_id: "composio".into() });
}

/// ts: apps Aiden cannot sign in to directly are set up through Composio
#[test]
fn apps_aiden_cannot_sign_in_to_directly_are_set_up_through_composio() {
    let gmail = connection_suggestion_for("gmail").unwrap();
    assert_eq!(gmail.name, "Gmail");
    assert_eq!(
        gmail.setup_entry,
        BotConnectionSetupEntry::Composio { preset_id: "composio".into(), app_name: "Gmail".into() }
    );
    // The entry point must be a preset that the settings flow can actually finish.
    let composio = get_connector_catalog_entry("composio").expect("composio entry");
    assert!(is_connector_available(composio));
    assert_eq!(get_connector_catalog_entry("gmail"), None);
    for (id, _) in COMPOSIO_APPS {
        assert_eq!(connection_suggestion_for(id).unwrap().setup_entry.kind(), "composio", "{id}");
    }
}

/// ts: unknown and unavailable connectors have no suggestion
#[test]
fn unknown_and_unavailable_connectors_have_no_suggestion() {
    assert_eq!(connection_suggestion_for("not-a-plugin"), None);
    assert_eq!(connection_suggestion_for(""), None);
    // A connector that cannot be set up yet is never suggested; its alternative is.
    assert_eq!(connection_suggestion_for("figma"), None);
    assert_eq!(
        connection_suggestion_for("figma-desktop").unwrap().setup_entry,
        BotConnectionSetupEntry::McpPreset { preset_id: "figma-desktop".into() }
    );
    assert_eq!(connection_suggestion_for("__proto__"), None);
    // A Mac app connector is set up in Settings on a Mac, never from a Bot's card.
    assert_eq!(connection_suggestion_for("imcp"), None);
}
