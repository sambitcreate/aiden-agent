//! port-of: renderer/lib/mcp-preset-state.test.ts

use aiden_mcp::catalog::McpPresetAuth;
use aiden_mcp::preset_state::{
    McpCardStatus, McpCardStatusColor, McpLiveStatusView, McpPresetStateView, mcp_connection_changed,
    mcp_preset_card_status, mcp_preset_credential_ready, mcp_server_draft_for_editor, mcp_server_editor_kind,
    mcp_server_tile_status,
};
use aiden_mcp::server::{McpServer, McpTransport};

fn api_key_auth() -> McpPresetAuth {
    McpPresetAuth::ApiKey {
        header_name: "x-consumer-api-key".to_owned(),
        key_label: "API key".to_owned(),
        key_help_url: "https://dashboard.composio.dev".to_owned(),
        header_value_prefix: None,
    }
}

fn state(auth: McpPresetAuth, patch: impl FnOnce(&mut McpPresetStateView)) -> McpPresetStateView {
    let mut state =
        McpPresetStateView { auth, configured: false, enabled: true, ready: false, needs_sign_in: false, error: None };
    patch(&mut state);
    state
}

fn live(state: &str) -> McpLiveStatusView {
    McpLiveStatusView { state: Some(state.to_owned()), ..McpLiveStatusView::default() }
}

fn badge(label: &str, color: McpCardStatusColor) -> Option<McpCardStatus> {
    Some(McpCardStatus { label: label.to_owned(), color })
}

/// ts: API-key presets require a saved or nonblank draft key
#[test]
fn api_key_presets_require_a_saved_or_nonblank_draft_key() {
    assert!(!mcp_preset_credential_ready(&api_key_auth(), false, "   ", false));
    assert!(mcp_preset_credential_ready(&api_key_auth(), false, "new-key", false));
    assert!(mcp_preset_credential_ready(&api_key_auth(), true, "", false));
}

/// ts: OAuth presets require a completed browser authorization
#[test]
fn oauth_presets_require_a_completed_browser_authorization() {
    assert!(!mcp_preset_credential_ready(&McpPresetAuth::OAuth, true, "irrelevant", false));
    assert!(mcp_preset_credential_ready(&McpPresetAuth::OAuth, false, "", true));
}

/// ts: a no-credential preset is ready without a key or sign-in
#[test]
fn a_no_credential_preset_is_ready_without_a_key_or_sign_in() {
    assert!(mcp_preset_credential_ready(&McpPresetAuth::None, false, "", false));
}

/// ts: card status follows the live connection, never saved state alone
#[test]
fn card_status_follows_the_live_connection_never_saved_state_alone() {
    let ready = state(McpPresetAuth::OAuth, |state| {
        state.configured = true;
        state.ready = true;
    });
    assert_eq!(mcp_preset_card_status(&state(api_key_auth(), |_| {}), Some(&live("connected")), true), None);
    assert_eq!(
        mcp_preset_card_status(&state(api_key_auth(), |state| state.configured = true), None, true),
        badge("Needs key", McpCardStatusColor::Warning)
    );
    assert_eq!(
        mcp_preset_card_status(&state(McpPresetAuth::OAuth, |state| state.configured = true), None, true),
        badge("Needs sign-in", McpCardStatusColor::Warning)
    );
    assert_eq!(
        mcp_preset_card_status(
            &state(McpPresetAuth::OAuth, |state| {
                state.configured = true;
                state.ready = true;
                state.error = Some("Invalid identity".to_owned());
            }),
            Some(&live("connected")),
            true
        ),
        badge("Needs repair", McpCardStatusColor::Red)
    );
    assert_eq!(
        mcp_preset_card_status(&McpPresetStateView { enabled: false, ..ready.clone() }, Some(&live("connected")), true),
        badge("Off", McpCardStatusColor::Gray)
    );
    // Saved and signed in, but the connection is failing: never green.
    assert_eq!(
        mcp_preset_card_status(
            &ready,
            Some(&McpLiveStatusView {
                state: Some("failed".to_owned()),
                error: Some("HTTP 500".to_owned()),
                ..McpLiveStatusView::default()
            }),
            true
        ),
        badge("Couldn’t connect", McpCardStatusColor::Red)
    );
    assert_eq!(
        mcp_preset_card_status(
            &ready,
            Some(&McpLiveStatusView {
                state: Some("connected".to_owned()),
                needs_sign_in: true,
                ..McpLiveStatusView::default()
            }),
            true
        ),
        badge("Needs sign-in", McpCardStatusColor::Warning)
    );
    assert_eq!(
        mcp_preset_card_status(&ready, Some(&live("connecting")), true),
        badge("Connecting…", McpCardStatusColor::Gray)
    );
    assert_eq!(mcp_preset_card_status(&ready, None, true), badge("Not connected yet", McpCardStatusColor::Gray));
    // Before main's live snapshot loads, a ready card claims nothing; saved-state problems still show.
    assert_eq!(mcp_preset_card_status(&ready, None, false), None);
    assert_eq!(
        mcp_preset_card_status(&state(api_key_auth(), |state| state.configured = true), None, false),
        badge("Needs key", McpCardStatusColor::Warning)
    );
    assert_eq!(mcp_preset_card_status(&ready, Some(&live("closed")), true), badge("Idle", McpCardStatusColor::Gray));
    assert_eq!(
        mcp_preset_card_status(&ready, Some(&live("connected")), true),
        badge("Connected", McpCardStatusColor::Green)
    );
}

/// ts: preset servers never fall through to the generic editor while queries race
#[test]
fn preset_servers_never_fall_through_to_the_generic_editor_while_queries_race() {
    let server =
        McpServer { id: "preset-notion".to_owned(), preset_id: Some("notion".to_owned()), ..McpServer::default() };
    assert_eq!(
        mcp_server_editor_kind(&McpServer { id: "custom".to_owned(), ..McpServer::default() }, false, &[]),
        "custom"
    );
    assert_eq!(mcp_server_editor_kind(&server, false, &[]), "loading");
    assert_eq!(mcp_server_editor_kind(&server, true, &[]), "missing-preset");
    assert_eq!(mcp_server_editor_kind(&server, true, &[("preset-notion".to_owned(), "notion".to_owned())]), "preset");
}

/// ts: removed presets reopen as custom drafts so save is not origin-locked
#[test]
fn removed_presets_reopen_as_custom_drafts_so_save_is_not_origin_locked() {
    let server = McpServer {
        id: "preset-github".to_owned(),
        name: "GitHub".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://api.githubcopilot.com/mcp/".to_owned()),
        oauth: true,
        preset_id: Some("github".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    let draft = mcp_server_draft_for_editor(&server, "missing-preset");
    assert_eq!(draft.preset_id, None);
    assert_eq!(draft.id, "preset-github");
    assert!(draft.oauth);
    assert_eq!(mcp_server_draft_for_editor(&server, "preset").preset_id.as_deref(), Some("github"));
    assert_eq!(mcp_server_draft_for_editor(&server, "loading").preset_id.as_deref(), Some("github"));
    // The connection-change test reads the same fields the editor compares.
    assert!(!mcp_connection_changed(&server, &draft));
    assert!(mcp_connection_changed(
        &server,
        &McpServer { url: Some("https://other.test/mcp".to_owned()), ..server.clone() }
    ));
}

/// ts: a saved connector's tile shows approval first, then its card or live status
/// rust-only
#[test]
fn tile_status_puts_launch_approval_first_and_follows_preset_or_live_status() {
    let custom = McpServer {
        id: "custom".to_owned(),
        name: "Custom".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://custom.test/mcp".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    let preset_server = McpServer {
        id: "preset-notion".to_owned(),
        name: "Notion".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://mcp.notion.com/mcp".to_owned()),
        oauth: true,
        preset_id: Some("notion".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    let preset_ready = state(McpPresetAuth::OAuth, |s| {
        s.configured = true;
        s.ready = true;
    });
    assert_eq!(
        mcp_server_tile_status(&custom, Some(&live("connected")), true, None, true),
        badge("Needs approval", McpCardStatusColor::Warning)
    );
    assert_eq!(mcp_server_tile_status(&preset_server, Some(&live("connected")), true, None, false), None);
    assert_eq!(
        mcp_server_tile_status(&preset_server, Some(&live("connected")), true, Some(&preset_ready), false),
        badge("Connected", McpCardStatusColor::Green)
    );
    assert_eq!(
        mcp_server_tile_status(
            &McpServer { enabled: false, ..custom.clone() },
            Some(&live("connected")),
            true,
            None,
            false
        ),
        badge("Off", McpCardStatusColor::Gray)
    );
    assert_eq!(mcp_server_tile_status(&custom, None, false, None, false), None);
    assert_eq!(
        mcp_server_tile_status(&custom, Some(&live("failed")), true, None, false),
        badge("Couldn’t connect", McpCardStatusColor::Red)
    );
}
