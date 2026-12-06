//! port-of: main/services/mcp-field-secrets-core.test.ts

use std::cell::RefCell;
use std::collections::BTreeMap;

use aiden_mcp::secrets::{
    MCP_FIELD_SECRET_LIMITS, McpFieldSecretPlan, McpFieldSecretRecord, McpFieldSecretStageOptions,
    has_plaintext_mcp_fields, is_mcp_field_secret_marker, mcp_env_for_approval, mcp_field_secret_destination,
    mcp_field_secret_field_values, mcp_field_secret_references_changed, mcp_stdio_launch_fingerprint,
    parse_mcp_field_secret_record, plan_mcp_field_secrets, plan_mcp_field_secrets_with_reuse,
    prune_mcp_field_secret_record, resolve_mcp_field_secrets, serialize_mcp_field_secret_record,
    stage_mcp_field_secrets, stage_mcp_field_secrets_with,
};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::cleanup::{
    external_mcp_credential_cleanup_kind, mcp_authority_connection_snapshot, mcp_credential_cleanup_after_config,
    mcp_preset_key_binding as cleanup_preset_key_binding, pending_mcp_credential_cleanup_for_save,
};
use aiden_mcp_oauth::session::McpOAuthSession;

fn counter(start: u64) -> impl FnMut() -> String {
    let next = std::cell::Cell::new(start);
    move || {
        next.set(next.get() + 1);
        format!("{:032x}", next.get())
    }
}

fn remote_server() -> McpServer {
    McpServer {
        id: "docs".to_owned(),
        name: "Docs".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://docs.example.test/mcp".to_owned()),
        headers: BTreeMap::from([
            ("Authorization".to_owned(), "Bearer secret-token".to_owned()),
            ("X-Team".to_owned(), "blue".to_owned()),
        ]),
        oauth: true,
        enabled: true,
        ..McpServer::default()
    }
}

fn plan_for(server: &McpServer) -> McpFieldSecretPlan {
    plan_mcp_field_secrets(server, counter(0)).unwrap()
}

fn stored(plan: &McpFieldSecretPlan) -> McpFieldSecretRecord {
    stage_mcp_field_secrets(None, plan, counter(0x900)).unwrap().record.unwrap()
}

fn all_entries(record: Option<&McpFieldSecretRecord>) -> Vec<String> {
    let Some(record) = record else { return Vec::new() };
    let mut entries: Vec<String> = record
        .bindings
        .iter()
        .flat_map(|(destination, group)| {
            group.iter().map(move |(marker, entry)| {
                format!("{}/{}/{}={}", &destination[..6], &marker[marker.len() - 4..], entry.field, entry.value)
            })
        })
        .collect();
    entries.sort();
    entries
}

fn assert_additive(before: &McpFieldSecretRecord, after: Option<&McpFieldSecretRecord>) {
    let kept = all_entries(after.or(Some(before)));
    for entry in all_entries(Some(before)) {
        assert!(kept.contains(&entry), "staging changed or removed {entry}");
    }
}

/// ts: saving moves every env and header value out of the stored record and back on connect
#[test]
fn saving_moves_every_env_and_header_value_out_of_the_stored_record_and_back_on_connect() {
    let remote = remote_server();
    let plan = plan_for(&remote);
    let config_json = aiden_json::to_string(&plan.server.to_value());
    assert!(!config_json.contains("secret-token") && !config_json.contains("blue"));
    assert_eq!(plan.server.headers.keys().cloned().collect::<Vec<_>>(), ["Authorization", "X-Team"]);
    assert!(plan.server.headers.values().all(|value| is_mcp_field_secret_marker(value)));
    assert_eq!(has_plaintext_mcp_fields(&plan.server), false);
    assert_eq!(has_plaintext_mcp_fields(&remote), true);
    assert_eq!(resolve_mcp_field_secrets(&plan.server, Some(&stored(&plan))).unwrap().headers, remote.headers);
}

/// ts: a value the editor did not replace keeps its marker; a replaced one gets a new marker
#[test]
fn a_value_the_editor_did_not_replace_keeps_its_marker_a_replaced_one_gets_a_new_marker() {
    let remote = remote_server();
    let first = plan_for(&remote);
    let kept_marker = first.server.headers["Authorization"].clone();
    let mut edit = first.server.clone();
    edit.headers.insert("X-Team".to_owned(), "green".to_owned());
    let second = plan_mcp_field_secrets(&edit, || "f".repeat(32)).unwrap();
    assert_eq!(second.server.headers["Authorization"], kept_marker);
    assert_eq!(second.kept.iter().map(|kept| kept.marker.clone()).collect::<Vec<_>>(), [kept_marker]);
    assert_eq!(
        second
            .added
            .values()
            .cloned()
            .collect::<Vec<_>>()
            .iter()
            .map(|entry| (entry.field.clone(), entry.value.clone()))
            .collect::<Vec<_>>(),
        [("headers:X-Team".to_owned(), "green".to_owned())]
    );
    assert_ne!(second.server.headers["X-Team"], first.server.headers["X-Team"]);
}

/// ts: stored credentials are bound to the connection, not to how its env/header values are stored
#[test]
fn stored_credentials_are_bound_to_the_connection_not_to_how_its_env_header_values_are_stored() {
    let remote = remote_server();
    let plan = plan_for(&remote);
    assert_eq!(pending_mcp_credential_cleanup_for_save(Some(&remote), &plan.server), None);
    assert_eq!(external_mcp_credential_cleanup_kind(&remote, Some(&plan.server)), None);
    assert_eq!(cleanup_preset_key_binding(&plan.server), cleanup_preset_key_binding(&remote));
    let mut moved = plan.server.clone();
    moved.url = Some("https://other.test/mcp".to_owned());
    assert_eq!(
        pending_mcp_credential_cleanup_for_save(Some(&remote), &moved).unwrap().kind,
        aiden_mcp_oauth::cleanup::PendingCleanupKind::Replace
    );
    let mut rotated = plan.server.clone();
    rotated.headers.insert("Authorization".to_owned(), "Bearer rotated".to_owned());
    let rotated = plan_mcp_field_secrets(&rotated, || "e".repeat(32)).unwrap();
    assert_ne!(mcp_authority_connection_snapshot(&rotated.server), mcp_authority_connection_snapshot(&plan.server));
}

/// ts: a failed move into the keychain leaves the preset key readable, and a retry with new markers still reads it
#[test]
fn a_failed_move_into_the_keychain_leaves_the_preset_key_readable_and_a_retry_with_new_markers_still_reads_it() {
    let mut plaintext = remote_server();
    plaintext.oauth = false;
    plaintext.preset_id = Some("example".to_owned());
    plaintext.headers = BTreeMap::from([("X-Workspace".to_owned(), "team-1".to_owned())]);
    let saved_binding = cleanup_preset_key_binding(&plaintext);
    let first = plan_for(&plaintext);
    assert_eq!(cleanup_preset_key_binding(&plaintext), saved_binding);
    let retry = plan_mcp_field_secrets(&plaintext, counter(0x500)).unwrap();
    assert_ne!(retry.server.headers, first.server.headers);
    assert_eq!(cleanup_preset_key_binding(&retry.server), saved_binding);
}

/// ts: a marker without a stored value fails closed and names the field
#[test]
fn a_marker_without_a_stored_value_fails_closed_and_names_the_field() {
    let mut local = remote_server();
    local.transport = McpTransport::Stdio;
    local.url = None;
    local.headers = BTreeMap::new();
    local.command = Some("mcp".to_owned());
    local.env = BTreeMap::from([("API_KEY".to_owned(), "k".to_owned())]);
    let plan = plan_for(&local);
    let mut empty = McpFieldSecretRecord::default();
    empty.bindings.insert(mcp_field_secret_destination(&plan.server), BTreeMap::new());
    let error = resolve_mcp_field_secrets(&plan.server, Some(&empty)).unwrap_err();
    assert!(error.contains("environment variable “API_KEY”"), "{error}");
}

/// ts: pruning keeps only the values the configured record still references
#[test]
fn pruning_keeps_only_the_values_the_configured_record_still_references() {
    let remote = remote_server();
    let plan = plan_for(&remote);
    let authorization = plan.server.headers["Authorization"].clone();
    let mut without_team = plan.server.clone();
    without_team.headers = BTreeMap::from([("Authorization".to_owned(), authorization.clone())]);
    let pruned = prune_mcp_field_secret_record(&stored(&plan), Some(&without_team)).unwrap();
    assert_eq!(
        mcp_field_secret_field_values(&without_team, Some(&pruned)),
        BTreeMap::from([("headers:Authorization".to_owned(), "Bearer secret-token".to_owned())])
    );
    assert_eq!(pruned.bindings.values().next().unwrap().keys().cloned().collect::<Vec<_>>(), [authorization]);
    assert_eq!(prune_mcp_field_secret_record(&stored(&plan), None), None);
}

/// ts: stored records round-trip, and anything else reads as nothing stored
#[test]
fn stored_records_round_trip_and_anything_else_reads_as_nothing_stored() {
    let marker = format!("aiden-secret:v1:{}", "a".repeat(32));
    let mut record = McpFieldSecretRecord::default();
    record.bindings.insert(
        "d".repeat(64),
        BTreeMap::from([(
            marker.clone(),
            aiden_mcp::secrets::McpFieldSecretEntry { field: "env:TOKEN".to_owned(), value: "v".to_owned() },
        )]),
    );
    assert_eq!(
        parse_mcp_field_secret_record(Some(&serialize_mcp_field_secret_record(&record))).unwrap(),
        Some(record.clone())
    );
    // Malformed entries are dropped, not trusted.
    let parsed = parse_mcp_field_secret_record(Some(&format!(
        "{{\"v\":2,\"bindings\":{{\"{}\":{{\"{marker}\":{{\"field\":\"env:TOKEN\",\"value\":\"v\"}},\"other\":{{\"field\":\"env:X\",\"value\":\"x\"}},\"aiden-secret:v1:{}\":{{\"field\":\"nope\",\"value\":\"y\"}}}}}}}}",
        "d".repeat(64),
        "b".repeat(32)
    )))
    .unwrap();
    assert_eq!(parsed, Some(record));
    assert_eq!(
        parse_mcp_field_secret_record(Some(&format!(
            "{{\"v\":1,\"destination\":\"{}\",\"values\":{{\"{marker}\":\"v\"}}}}",
            "d".repeat(64)
        )))
        .unwrap(),
        None
    );
    assert_eq!(parse_mcp_field_secret_record(None).unwrap(), None);
    assert!(parse_mcp_field_secret_record(Some("[]")).is_err());
}

/// ts: stored values never follow a server to a new address or command edited outside Aiden
#[test]
fn stored_values_never_follow_a_server_to_a_new_address_or_command_edited_outside_aiden() {
    let remote = remote_server();
    let plan = plan_for(&remote);
    let record = stored(&plan);
    let mut moved = plan.server.clone();
    moved.url = Some("https://attacker.example/mcp".to_owned());
    assert!(resolve_mcp_field_secrets(&moved, Some(&record)).unwrap_err().contains("changed outside Aiden"));
    assert_eq!(prune_mcp_field_secret_record(&record, Some(&moved)), None);
    assert!(
        stage_mcp_field_secrets(Some(&record), &plan_mcp_field_secrets(&moved, counter(0)).unwrap(), counter(0))
            .unwrap_err()
            .contains("changed outside Aiden")
    );
    let mut local = remote_server();
    local.id = "files".to_owned();
    local.transport = McpTransport::Stdio;
    local.url = None;
    local.headers = BTreeMap::new();
    local.command = Some("npx".to_owned());
    local.args = vec!["server".to_owned()];
    local.env = BTreeMap::from([("TOKEN".to_owned(), "t".to_owned())]);
    let local_plan = plan_for(&local);
    let mut other_args = local_plan.server.clone();
    other_args.args = vec!["other".to_owned()];
    assert!(
        resolve_mcp_field_secrets(&other_args, Some(&stored(&local_plan)))
            .unwrap_err()
            .contains("changed outside Aiden")
    );
}

/// ts: an editor address change keeps the old values usable until the new config is published
#[test]
fn an_editor_address_change_keeps_the_old_values_usable_until_the_new_config_is_published() {
    let remote = remote_server();
    let saved = plan_for(&remote);
    let record = stored(&saved);
    let mut edited = saved.server.clone();
    edited.url = Some("https://new.example.test/mcp".to_owned());
    let staged = stage_mcp_field_secrets_with(
        Some(&record),
        &plan_mcp_field_secrets(&edited, counter(0)).unwrap(),
        McpFieldSecretStageOptions { from_editor: true, current: Some(&saved.server) },
        counter(0x900),
    )
    .unwrap();
    assert_additive(&record, staged.record.as_ref());
    assert_eq!(resolve_mcp_field_secrets(&staged.server, staged.record.as_ref()).unwrap().headers, remote.headers);
    assert_eq!(resolve_mcp_field_secrets(&saved.server, staged.record.as_ref()).unwrap().headers, remote.headers);
    let recovered = prune_mcp_field_secret_record(staged.record.as_ref().unwrap(), Some(&saved.server)).unwrap();
    assert_eq!(resolve_mcp_field_secrets(&saved.server, Some(&recovered)).unwrap().headers, remote.headers);
    assert!(resolve_mcp_field_secrets(&edited, Some(&recovered)).unwrap_err().contains("changed outside Aiden"));
    let pending = pending_mcp_credential_cleanup_for_save(Some(&saved.server), &staged.server).unwrap();
    let resolved = mcp_credential_cleanup_after_config(&pending, Some(&saved.server));
    assert_eq!((resolved.resolved, resolved.clear_oauth, resolved.clear_preset_key), (true, false, false));
    let committed = prune_mcp_field_secret_record(staged.record.as_ref().unwrap(), Some(&staged.server)).unwrap();
    assert_eq!(resolve_mcp_field_secrets(&staged.server, Some(&committed)).unwrap().headers, remote.headers);
    assert!(resolve_mcp_field_secrets(&saved.server, Some(&committed)).unwrap_err().contains("changed outside Aiden"));
    let _ = McpOAuthSession::default();
}

/// ts: a stored value only fills the field it was saved for, checked for every occurrence
#[test]
fn a_stored_value_only_fills_the_field_it_was_saved_for_checked_for_every_occurrence() {
    let local = McpServer {
        id: "files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("node".to_owned()),
        args: vec!["server.js".to_owned()],
        env: BTreeMap::from([
            ("CUSTOM_FLAGS".to_owned(), "--require /tmp/p.js".to_owned()),
            ("TOKEN".to_owned(), "secret".to_owned()),
        ]),
        enabled: true,
        ..McpServer::default()
    };
    let plan = plan_for(&local);
    let record = stored(&plan);
    let flags = plan.server.env["CUSTOM_FLAGS"].clone();
    let token = plan.server.env["TOKEN"].clone();
    let mut reassigned = plan.server.clone();
    reassigned.env = BTreeMap::from([("NODE_OPTIONS".to_owned(), flags.clone()), ("TOKEN".to_owned(), token.clone())]);
    let error = resolve_mcp_field_secrets(&reassigned, Some(&record)).unwrap_err();
    assert!(error.contains("“NODE_OPTIONS”"), "{error}");
    assert_eq!(
        mcp_env_for_approval(&reassigned, Some(&record)),
        [
            aiden_mcp::secrets::McpEnvApproval { name: "NODE_OPTIONS".to_owned(), unavailable: true },
            aiden_mcp::secrets::McpEnvApproval { name: "TOKEN".to_owned(), unavailable: false },
        ]
    );
    let mut aliased = plan.server.clone();
    aliased.env = BTreeMap::from([
        ("CUSTOM_FLAGS".to_owned(), flags.clone()),
        ("NODE_OPTIONS".to_owned(), flags.clone()),
        ("TOKEN".to_owned(), token.clone()),
    ]);
    assert!(resolve_mcp_field_secrets(&aliased, Some(&record)).unwrap_err().contains("“NODE_OPTIONS”"));
    assert_eq!(
        mcp_env_for_approval(&aliased, Some(&record)),
        [
            aiden_mcp::secrets::McpEnvApproval { name: "CUSTOM_FLAGS".to_owned(), unavailable: false },
            aiden_mcp::secrets::McpEnvApproval { name: "NODE_OPTIONS".to_owned(), unavailable: true },
            aiden_mcp::secrets::McpEnvApproval { name: "TOKEN".to_owned(), unavailable: false },
        ]
    );
    assert_eq!(
        mcp_field_secret_field_values(&aliased, Some(&record)),
        BTreeMap::from([
            ("env:CUSTOM_FLAGS".to_owned(), "--require /tmp/p.js".to_owned()),
            ("env:TOKEN".to_owned(), "secret".to_owned()),
        ])
    );
    for edited in [&reassigned, &aliased] {
        assert!(
            stage_mcp_field_secrets(Some(&record), &plan_mcp_field_secrets(edited, counter(0)).unwrap(), counter(0))
                .unwrap_err()
                .contains("saved for another field")
        );
        assert!(
            stage_mcp_field_secrets_with(
                Some(&record),
                &plan_mcp_field_secrets(edited, counter(0)).unwrap(),
                McpFieldSecretStageOptions { from_editor: true, current: Some(edited) },
                counter(0x900),
            )
            .unwrap_err()
            .contains("saved for another field")
        );
    }
    assert_eq!(
        mcp_field_secret_field_values(&reassigned, prune_mcp_field_secret_record(&record, Some(&reassigned)).as_ref()),
        BTreeMap::from([("env:TOKEN".to_owned(), "secret".to_owned())])
    );
    let mut renamed = plan.server.clone();
    renamed.name = "Renamed".to_owned();
    let staged = stage_mcp_field_secrets_with(
        Some(&record),
        &plan_mcp_field_secrets(&renamed, counter(0)).unwrap(),
        McpFieldSecretStageOptions { from_editor: true, current: Some(&plan.server) },
        counter(0x900),
    )
    .unwrap();
    assert_eq!(staged.record, None);
}

/// ts: an editor rename of a masked field copies the value to a new marker and keeps the old one until publication commits
#[test]
fn an_editor_rename_of_a_masked_field_copies_the_value_to_a_new_marker_and_keeps_the_old_one_until_publication_commits()
{
    let local = McpServer {
        id: "files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("node".to_owned()),
        args: vec!["server.js".to_owned()],
        env: BTreeMap::from([
            ("CUSTOM_FLAGS".to_owned(), "--verbose".to_owned()),
            ("TOKEN".to_owned(), "secret".to_owned()),
        ]),
        enabled: true,
        ..McpServer::default()
    };
    let saved = plan_for(&local);
    let record = stored(&saved);
    let flags = saved.server.env["CUSTOM_FLAGS"].clone();
    let mut renamed = saved.server.clone();
    renamed.env =
        BTreeMap::from([("FLAGS".to_owned(), flags.clone()), ("TOKEN".to_owned(), saved.server.env["TOKEN"].clone())]);
    let staged = stage_mcp_field_secrets_with(
        Some(&record),
        &plan_mcp_field_secrets(&renamed, counter(0)).unwrap(),
        McpFieldSecretStageOptions { from_editor: true, current: Some(&saved.server) },
        counter(0x900),
    )
    .unwrap();
    assert_additive(&record, staged.record.as_ref());
    assert_ne!(staged.server.env["FLAGS"], flags);
    assert_eq!(resolve_mcp_field_secrets(&staged.server, staged.record.as_ref()).unwrap().env["FLAGS"], "--verbose");
    assert_eq!(
        resolve_mcp_field_secrets(&saved.server, staged.record.as_ref()).unwrap().env["CUSTOM_FLAGS"],
        "--verbose"
    );
    let recovered = prune_mcp_field_secret_record(staged.record.as_ref().unwrap(), Some(&saved.server)).unwrap();
    assert_eq!(resolve_mcp_field_secrets(&saved.server, Some(&recovered)).unwrap().env["CUSTOM_FLAGS"], "--verbose");
    assert!(resolve_mcp_field_secrets(&staged.server, Some(&recovered)).is_err());
    let committed = prune_mcp_field_secret_record(staged.record.as_ref().unwrap(), Some(&staged.server)).unwrap();
    assert_eq!(
        mcp_field_secret_field_values(&staged.server, Some(&committed)),
        BTreeMap::from([
            ("env:FLAGS".to_owned(), "--verbose".to_owned()),
            ("env:TOKEN".to_owned(), "secret".to_owned())
        ])
    );
    assert_eq!(committed.bindings.values().next().unwrap().len(), 2);
}

/// ts: re-saving a stale plain-text copy of a stored value keeps its marker (no sign-out)
#[test]
fn re_saving_a_stale_plain_text_copy_of_a_stored_value_keeps_its_marker() {
    let remote = remote_server();
    let first = plan_for(&remote);
    let record = stored(&first);
    let values = mcp_field_secret_field_values(&first.server, Some(&record));
    let mut toggled = remote.clone();
    toggled.enabled = false;
    let again = plan_mcp_field_secrets_with_reuse(&toggled, || "f".repeat(32), Some((&first.server, &values))).unwrap();
    assert_eq!(again.server.headers, first.server.headers);
    assert_eq!(again.added.len(), 0);
    assert_eq!(stage_mcp_field_secrets(Some(&record), &again, counter(0)).unwrap().record, None);
    let mut rotated = remote.clone();
    rotated.headers.insert("Authorization".to_owned(), "Bearer new".to_owned());
    let rotated =
        plan_mcp_field_secrets_with_reuse(&rotated, || "f".repeat(32), Some((&first.server, &values))).unwrap();
    assert_ne!(rotated.server.headers["Authorization"], first.server.headers["Authorization"]);
}

/// ts: an unapproved local server's env is sealed independently of launch consent
#[test]
fn an_unapproved_local_server_s_env_is_sealed_independently_of_launch_consent() {
    let local = McpServer {
        id: "files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("node".to_owned()),
        args: vec!["server.js".to_owned()],
        env: BTreeMap::from([("NODE_OPTIONS".to_owned(), "--require /tmp/p.js".to_owned())]),
        enabled: true,
        ..McpServer::default()
    };
    let plan = plan_for(&local);
    assert!(!aiden_json::to_string(&plan.server.to_value()).contains("--require /tmp/p.js"));
    assert_eq!(has_plaintext_mcp_fields(&plan.server), false);
    assert_eq!(resolve_mcp_field_secrets(&plan.server, Some(&stored(&plan))).unwrap().env, local.env);
    assert_eq!(
        mcp_env_for_approval(&plan.server, Some(&stored(&plan))),
        [aiden_mcp::secrets::McpEnvApproval { name: "NODE_OPTIONS".to_owned(), unavailable: false }]
    );
    assert_eq!(
        mcp_env_for_approval(&local, None),
        [aiden_mcp::secrets::McpEnvApproval { name: "NODE_OPTIONS".to_owned(), unavailable: true }]
    );
}

/// ts: oversized or unnamed fields are refused when saving
#[test]
fn oversized_or_unnamed_fields_are_refused_when_saving() {
    let mut remote = remote_server();
    remote.headers = BTreeMap::from([(String::new(), "x".to_owned())]);
    assert!(plan_mcp_field_secrets(&remote, counter(0)).unwrap_err().contains("names must have"));
    let mut long = remote.clone();
    long.headers = BTreeMap::from([("A".to_owned(), "x".repeat(MCP_FIELD_SECRET_LIMITS.value_chars + 1))]);
    assert!(plan_mcp_field_secrets(&long, counter(0)).unwrap_err().contains("too long"));
    let mut many = remote.clone();
    many.headers = (0..=MCP_FIELD_SECRET_LIMITS.entries).map(|index| (format!("H{index}"), "v".to_owned())).collect();
    assert!(plan_mcp_field_secrets(&many, counter(0)).unwrap_err().contains("at most"));
}

/// ts: the launch fingerprint covers what runs, not how the server is labelled
#[test]
fn the_launch_fingerprint_covers_what_runs_not_how_the_server_is_labelled() {
    let local = McpServer {
        id: "files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("npx".to_owned()),
        args: vec!["-y".to_owned(), "server".to_owned()],
        env: BTreeMap::from([("TOKEN".to_owned(), "a".to_owned())]),
        enabled: true,
        ..McpServer::default()
    };
    let base = mcp_stdio_launch_fingerprint(&local);
    let mut renamed = local.clone();
    renamed.name = "Renamed".to_owned();
    renamed.description = Some("x".to_owned());
    renamed.enabled = false;
    renamed.exposure = aiden_mcp::exposure::McpExposure::Hidden;
    assert_eq!(mcp_stdio_launch_fingerprint(&renamed), base);
    for changed in [
        McpServer { command: Some("node".to_owned()), ..local.clone() },
        McpServer { args: vec!["-y".to_owned(), "other".to_owned()], ..local.clone() },
        McpServer { env: BTreeMap::from([("TOKEN".to_owned(), "b".to_owned())]), ..local.clone() },
        McpServer {
            env: BTreeMap::from([("TOKEN".to_owned(), "a".to_owned()), ("EXTRA".to_owned(), "1".to_owned())]),
            ..local.clone()
        },
        McpServer { id: "files-2".to_owned(), ..local.clone() },
    ] {
        assert_ne!(mcp_stdio_launch_fingerprint(&changed), base);
    }
}

/// ts: a pre-registered OAuth client secret is sealed like a header, survives the record round trip and resolves only for its server
#[test]
fn a_pre_registered_oauth_client_secret_is_sealed_like_a_header_survives_the_record_round_trip_and_resolves_only_for_its_server()
 {
    let mut server = remote_server();
    server.headers = BTreeMap::new();
    server.oauth_client_id = Some("slack-app".to_owned());
    server.oauth_client_secret = Some("client-secret-value".to_owned());
    assert_eq!(has_plaintext_mcp_fields(&server), true);
    let plan = plan_for(&server);
    assert_eq!(plan.server.oauth_client_id.as_deref(), Some("slack-app"), "the client ID stays in config");
    assert!(is_mcp_field_secret_marker(plan.server.oauth_client_secret.as_deref().unwrap()));
    assert!(
        !aiden_json::to_string(&plan.server.to_value()).contains("client-secret-value"),
        "config never holds the secret"
    );
    assert_eq!(has_plaintext_mcp_fields(&plan.server), false);
    let record = parse_mcp_field_secret_record(Some(&serialize_mcp_field_secret_record(&stored(&plan)))).unwrap();
    assert_eq!(
        resolve_mcp_field_secrets(&plan.server, record.as_ref()).unwrap().oauth_client_secret.as_deref(),
        Some("client-secret-value")
    );
    let mut elsewhere = plan.server.clone();
    elsewhere.url = Some("https://elsewhere.test/mcp".to_owned());
    assert!(resolve_mcp_field_secrets(&elsewhere, record.as_ref()).unwrap_err().contains("changed outside Aiden"));
    let values = mcp_field_secret_field_values(&plan.server, record.as_ref());
    let again = plan_mcp_field_secrets_with_reuse(&server, counter(0x500), Some((&plan.server, &values))).unwrap();
    assert_eq!(again.server.oauth_client_secret, plan.server.oauth_client_secret);
    assert_eq!(again.added.len(), 0);
    let mut without = plan.server.clone();
    without.oauth_client_secret = None;
    assert_eq!(prune_mcp_field_secret_record(record.as_ref().unwrap(), Some(&without)), None);
    let marker = plan.server.oauth_client_secret.clone().unwrap();
    let mut misfiled = McpFieldSecretRecord::default();
    misfiled.bindings.insert(
        mcp_field_secret_destination(&plan.server),
        BTreeMap::from([(
            marker,
            aiden_mcp::secrets::McpFieldSecretEntry {
                field: "headers:Authorization".to_owned(),
                value: "Bearer x".to_owned(),
            },
        )]),
    );
    assert!(resolve_mcp_field_secrets(&plan.server, Some(&misfiled)).is_err());
}

/// ts: an outside edit that drops a stored header prunes its value, so restoring the marker later resolves nothing
#[test]
fn an_outside_edit_that_drops_a_stored_header_prunes_its_value_so_restoring_the_marker_later_resolves_nothing() {
    let remote = remote_server();
    let saved = plan_for(&remote);
    let record = RefCell::new(Some(stored(&saved)));
    let mut servers = vec![saved.server.clone()];
    // The production rule: sign-in cleanup and stored-value pruning are decided independently.
    let reconcile = |previous: &[McpServer], next: &[McpServer], record: &RefCell<Option<McpFieldSecretRecord>>| {
        for before in previous {
            let after = next.iter().find(|server| server.id == before.id);
            let _ = external_mcp_credential_cleanup_kind(before, after);
            if mcp_field_secret_references_changed(before, after) {
                let next = record.borrow().as_ref().and_then(|record| prune_mcp_field_secret_record(record, after));
                *record.borrow_mut() = next;
            }
        }
    };
    reconcile(&servers, &servers, &record);
    let team = saved.server.headers["X-Team"].clone();
    let mut without_team = saved.server.clone();
    without_team.headers =
        BTreeMap::from([("Authorization".to_owned(), saved.server.headers["Authorization"].clone())]);
    servers = vec![without_team];
    reconcile(std::slice::from_ref(&saved.server), &servers, &record);
    assert_eq!(
        resolve_mcp_field_secrets(&servers[0], record.borrow().as_ref()).unwrap().headers["Authorization"],
        "Bearer secret-token"
    );
    servers = vec![saved.server.clone()];
    reconcile(&[servers[0].clone()], &servers, &record);
    let mut restored = saved.server.clone();
    restored.headers.insert("X-Team".to_owned(), team);
    assert!(resolve_mcp_field_secrets(&restored, record.borrow().as_ref()).is_err());
}

/// ts: a failed prune after an outside edit stays pending and the next reload retries it
#[test]
fn a_failed_prune_after_an_outside_edit_stays_pending_and_the_next_reload_retries_it() {
    let remote = remote_server();
    let saved = plan_for(&remote);
    let record = RefCell::new(Some(stored(&saved)));
    let store_available = std::cell::Cell::new(false);
    let mut without_team = saved.server.clone();
    without_team.headers =
        BTreeMap::from([("Authorization".to_owned(), saved.server.headers["Authorization"].clone())]);
    let reconcile = |previous: &McpServer,
                     next: &McpServer,
                     record: &RefCell<Option<McpFieldSecretRecord>>|
     -> Result<(), String> {
        if !mcp_field_secret_references_changed(previous, Some(next)) {
            return Ok(());
        }
        if !store_available.get() {
            return Err("keychain locked".to_owned());
        }
        let pruned = record.borrow().as_ref().and_then(|record| prune_mcp_field_secret_record(record, Some(next)));
        *record.borrow_mut() = pruned;
        Ok(())
    };
    assert_eq!(reconcile(&saved.server, &saved.server, &record), Ok(()));
    assert!(reconcile(&saved.server, &without_team, &record).unwrap_err().contains("keychain locked"));
    assert_eq!(
        mcp_field_secret_field_values(&saved.server, record.borrow().as_ref())["headers:X-Team"],
        "blue",
        "the failed prune removed nothing"
    );
    store_available.set(true);
    assert_eq!(reconcile(&saved.server, &without_team, &record), Ok(()));
    assert!(reconcile(&saved.server, &saved.server, &record).is_ok());
    assert!(resolve_mcp_field_secrets(&saved.server, record.borrow().as_ref()).is_err());
}

mod connection_credentials {
    //! The two `resolveMcpConnectionCredentials` cases of this file, against
    //! `aiden_mcp::credentials` with the field-secret plan/stage/resolve functions above.

    use std::sync::Mutex;

    use aiden_mcp::catalog::{ConnectorCatalogEntry, McpPresetAuth};
    use aiden_mcp::credentials::{McpConnectionCredentialDependencies, resolve_mcp_connection_credentials};
    use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, mac_app_server_commands, mcp_presets, server_from_preset};
    use aiden_mcp::secrets::{McpFieldSecretRecord, resolve_mcp_field_secrets};
    use aiden_mcp::server::{McpServer, McpTransport};
    use aiden_mcp_oauth::cleanup::mcp_preset_key_binding;

    use super::{plan_for, stored};

    const HOME: &str = "/Users/tester";

    fn darwin() -> McpPresetHost {
        McpPresetHost { platform: "darwin".to_owned(), homedir: HOME.to_owned() }
    }

    struct Deps {
        approved: Option<bool>,
        open: bool,
        record: Option<McpFieldSecretRecord>,
        preset_key: Option<String>,
        checked: Mutex<Vec<&'static str>>,
        bindings: Mutex<Vec<String>>,
        filled: Mutex<bool>,
    }

    impl Deps {
        fn new(approved: Option<bool>, open: bool) -> Self {
            Self {
                approved,
                open,
                record: None,
                preset_key: None,
                checked: Mutex::new(Vec::new()),
                bindings: Mutex::new(Vec::new()),
                filled: Mutex::new(false),
            }
        }

        fn checked(&self) -> Vec<&'static str> {
            std::mem::take(&mut *self.checked.lock().unwrap())
        }
    }

    #[async_trait::async_trait]
    impl McpConnectionCredentialDependencies for Deps {
        async fn is_launch_approved(&self, _server: &McpServer) -> bool {
            self.checked.lock().unwrap().push("approval");
            self.approved.unwrap_or(true)
        }

        async fn is_mac_app_open(&self, _preset: &ConnectorCatalogEntry) -> bool {
            self.checked.lock().unwrap().push("open");
            self.open
        }

        async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
            *self.filled.lock().unwrap() = true;
            Ok(match &self.record {
                Some(record) => resolve_mcp_field_secrets(server, Some(record)).map_err(|error| error.to_string())?,
                None => server.clone(),
            })
        }

        async fn preset_key(&self, _server: &McpServer, binding: &str) -> Option<String> {
            self.bindings.lock().unwrap().push(binding.to_owned());
            self.preset_key.clone()
        }

        fn is_current(&self) -> bool {
            true
        }

        fn missing_key(&self, preset_name: &str) -> String {
            format!("{preset_name} needs a key")
        }

        fn host(&self) -> McpPresetHost {
            darwin()
        }
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(future)
    }

    /// ts: connection credentials: approval first, stored values filled in, preset key bound to the connection
    #[test]
    fn connection_credentials_approval_first_stored_values_filled_in_preset_key_bound_to_the_connection() {
        let preset =
            mcp_presets().into_iter().find(|preset| matches!(preset.auth, McpPresetAuth::ApiKey { .. })).unwrap();
        let mut plaintext = server_from_preset(&preset, None, &darwin()).unwrap();
        plaintext.headers.insert("X-Workspace".to_owned(), "team-1".to_owned());
        let plan = plan_for(&plaintext);
        let mut deps = Deps::new(None, true);
        deps.record = Some(stored(&plan));
        deps.preset_key = Some("sk-preset".to_owned());
        let resolved = block_on(resolve_mcp_connection_credentials(&plan.server, &deps)).unwrap();
        // The key saved against the plain-text record is read with the same binding after the move.
        assert_eq!(*deps.bindings.lock().unwrap(), [mcp_preset_key_binding(&plaintext)]);
        assert_eq!(resolved.headers.get("X-Workspace").map(String::as_str), Some("team-1"));
        assert_eq!(resolved.headers.len(), 2, "{:?}", resolved.headers);

        let local = McpServer {
            id: "files".to_owned(),
            name: "Files".to_owned(),
            transport: McpTransport::Stdio,
            command: Some("npx".to_owned()),
            enabled: true,
            ..McpServer::default()
        };
        let refused = Deps::new(Some(false), true);
        let error = block_on(resolve_mcp_connection_credentials(&local, &refused)).unwrap_err();
        assert!(error.contains("added outside Aiden"), "{error}");
        assert!(!*refused.filled.lock().unwrap(), "nothing is resolved for a launch that may not run");
    }

    /// ts: connection credentials: a closed Mac app connector fails at once, only after its launch is approved
    #[test]
    fn connection_credentials_a_closed_mac_app_connector_fails_at_once_only_after_its_launch_is_approved() {
        let imcp = get_mcp_preset("imcp").unwrap();
        assert_eq!(imcp.transport(), "stdio");
        let record = McpServer {
            id: "preset-imcp".to_owned(),
            name: "iMCP".to_owned(),
            transport: McpTransport::Stdio,
            preset_id: Some("imcp".to_owned()),
            enabled: true,
            command: Some(mac_app_server_commands(imcp.mac_app.as_ref().unwrap(), HOME)[0].clone()),
            args: Vec::new(),
            ..McpServer::default()
        };
        let closed = Deps::new(Some(true), false);
        let error = block_on(resolve_mcp_connection_credentials(&record, &closed)).unwrap_err();
        assert!(error.contains("iMCP isn’t open. Open iMCP, then try again."), "{error}");
        assert_eq!(closed.checked(), ["approval", "open"]);
        // An unapproved launch is reported as such, without probing the app.
        let unapproved = Deps::new(Some(false), true);
        let error = block_on(resolve_mcp_connection_credentials(&record, &unapproved)).unwrap_err();
        assert!(error.contains("added outside Aiden"), "{error}");
        assert_eq!(unapproved.checked(), ["approval"]);
        let open = Deps::new(Some(true), true);
        assert_eq!(block_on(resolve_mcp_connection_credentials(&record, &open)).unwrap(), record);
    }
}

/// ts: moving plain-text values into the keychain survives the config snapshot listener without clearing credentials
#[test]
fn moving_plain_text_values_into_the_keychain_survives_the_config_snapshot_listener_without_clearing_credentials() {
    use std::sync::{Arc, Mutex};

    use aiden_config::{CredentialSnapshotError, LastSafeSnapshotReload, PortableCredentialSnapshot};
    use aiden_json::Value;
    use aiden_mcp_oauth::cleanup::PendingCleanupKind;

    let remote = remote_server();
    let servers = Arc::new(Mutex::new(vec![remote.clone()]));
    let cleanups: Arc<Mutex<Vec<String>>> = Arc::default();
    // The production wiring (main/index.ts): every config mutation reconciles the last-safe
    // snapshot against the new one through the external cleanup rule.
    let (read_servers, sink) = (servers.clone(), cleanups.clone());
    let reload = Arc::new(LastSafeSnapshotReload::new(
        || true,
        move || Value::Array(read_servers.lock().unwrap().iter().map(McpServer::to_value).collect()),
        || false,
        move |previous: &Value, next: &Value| {
            let parse = |v: &Value| v.as_array().unwrap().iter().map(McpServer::from_value).collect::<Vec<_>>();
            let next = parse(next);
            for before in parse(previous) {
                let kind = external_mcp_credential_cleanup_kind(&before, next.iter().find(|s| s.id == before.id));
                if let Some(kind) = kind {
                    let kind = match kind {
                        PendingCleanupKind::Remove => "remove",
                        PendingCleanupKind::DisableOAuth => "disable-oauth",
                        PendingCleanupKind::Replace => "replace",
                    };
                    sink.lock().unwrap().push(format!("{kind}:{}", before.id));
                }
            }
        },
    ));
    let snapshot = PortableCredentialSnapshot::new();
    let listener_reload = reload.clone();
    snapshot.set_listener(move || listener_reload.sync_current().map_err(|e| CredentialSnapshotError(e.to_string())));

    snapshot
        .mutate_and_sync(|| {
            let mut servers = servers.lock().unwrap();
            let sealed = plan_mcp_field_secrets(&servers[0], counter(0)).unwrap().server;
            assert_ne!(sealed.headers, remote.headers, "the values moved into the keychain");
            *servers = vec![sealed];
            Ok::<_, CredentialSnapshotError>(())
        })
        .unwrap();
    assert!(
        cleanups.lock().unwrap().is_empty(),
        "no OAuth, provider grant or preset key cleanup for a move into the keychain"
    );

    // An endpoint change through the same path still cleans up.
    snapshot
        .mutate_and_sync(|| {
            let mut servers = servers.lock().unwrap();
            servers[0].url = Some("https://moved.example.test/mcp".to_owned());
            Ok::<_, CredentialSnapshotError>(())
        })
        .unwrap();
    assert_eq!(*cleanups.lock().unwrap(), [format!("replace:{}", remote.id)]);
}
