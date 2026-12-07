//! port-of: main/services/chat-export.test.ts

use std::fs;
use std::os::unix::fs::PermissionsExt;

use aiden_chats::export::{
    AIDEN_CHAT_EXPORT_VERSION, json_string_bytes_bounded, project_aiden_chat_export, safe_export_file_name,
    write_aiden_chat_export, write_aiden_chat_export_for_renderer,
};
use aiden_json::{Object, Value, json};

use crate::support::Scratch;

fn chat() -> Object {
    json!({
        "id": "private-storage-id",
        "title": "Review: phase/four?",
        "workspaceId": "workspace-one",
        "providerId": "provider-one",
        "model": "model-one",
        "createdAt": 10,
        "updatedAt": 20,
        "messages": [
            { "id": "system", "role": "system", "content": "PRIVATE SYSTEM", "createdAt": 1 },
            {
                "id": "user",
                "role": "user",
                "content": "Review this",
                "createdAt": 2,
                "skill": { "version": 1, "name": "Review", "source": "configured" }
            },
            {
                "id": "assistant",
                "role": "assistant",
                "content": "Visible answer",
                "reasoning": "PRIVATE REASONING",
                "timeline": {
                    "version": 3,
                    "generationId": "generation-private",
                    "status": "completed",
                    "startedAt": 2,
                    "finishedAt": 3,
                    "steps": []
                },
                "createdAt": 3
            }
        ]
    })
    .as_object()
    .cloned()
    .unwrap()
}

/// ts: Aiden export is versioned and projects only visible linear chat fields
#[test]
fn aiden_export_is_versioned_and_projects_only_visible_linear_chat_fields() {
    let projected = project_aiden_chat_export(&chat(), "2026-08-09T00:00:00.000Z").unwrap();
    assert_eq!(projected.get("schema").and_then(Value::as_str), Some("aiden.chat.export"));
    assert_eq!(projected.get("version").and_then(Value::as_f64), Some(f64::from(AIDEN_CHAT_EXPORT_VERSION)));
    let messages = projected.get("chat").and_then(|c| c.get("messages")).and_then(Value::as_array).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages.iter().filter_map(|m| m.get("role").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["user", "assistant"]
    );
    let serialized = aiden_json::to_string(&projected);
    for private in ["PRIVATE SYSTEM", "PRIVATE REASONING", "timeline", "subagents", "private-storage-id"] {
        assert!(!serialized.contains(private), "{private} leaked into the export");
    }
    assert!(serialized.contains(r#""skill":{"version":1,"name":"Review","source":"configured"}"#));
}

/// ts: Aiden export writes one owner-only JSON file through a same-directory stage
#[test]
fn aiden_export_writes_one_owner_only_json_file_through_a_same_directory_stage() {
    let dir = Scratch::new("aiden-export-");
    let chat = chat();
    let name = safe_export_file_name(chat.get("title").and_then(Value::as_str).unwrap(), None, None);
    let target = dir.join(&name);
    write_aiden_chat_export(&target, &chat, "2026-08-09T00:00:00.000Z").unwrap();
    let serialized = fs::read_to_string(&target).unwrap();
    let parsed: Value = serde_json::from_str(&serialized).unwrap();
    assert_eq!(parsed.get("version").and_then(Value::as_f64), Some(1.0));
    assert!(!serialized.contains("PRIVATE REASONING"));
    assert!(!serialized.contains("timeline"));
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(dir.names(), std::slice::from_ref(&name));
    assert_eq!(name, "Review phase four.aiden-chat.json");
}

/// ts: export rejects malformed visible fields and counts JSON escaping exactly
#[test]
fn export_rejects_malformed_visible_fields_and_counts_json_escaping_exactly() {
    let mut malformed = chat();
    malformed.insert(
        "messages",
        json!([{ "id": "bad", "role": "user", "content": "visible", "createdAt": { "reasoning": "PRIVATE" } }]),
    );
    let error = project_aiden_chat_export(&malformed, "2026-08-09T00:00:00.000Z").unwrap_err();
    assert!(error.to_lowercase().contains("timestamp"), "{error}");

    for sample in ["plain", "\0\n\"\\", "\u{FFFD}", "\u{1F600}"] {
        assert_eq!(
            json_string_bytes_bounded(sample, i32::MAX as usize),
            aiden_json::to_string(&Value::String(sample.into())).len()
        );
    }
    assert_eq!(
        safe_export_file_name(&format!("{}{}", " ".repeat(639), "\u{1F600}"), None, None),
        "\u{1F600}.aiden-chat.json"
    );
}

/// ts: renderer-facing export failures never reveal the main-owned save path
#[test]
fn renderer_facing_export_failures_never_reveal_the_main_owned_save_path() {
    let target = std::path::Path::new("/definitely-missing-aiden-parent/private/export.aiden-chat.json");
    let error = write_aiden_chat_export_for_renderer(target, &chat()).unwrap_err();
    assert_eq!(error, "Aiden could not write the exported chat.");
    assert!(!error.contains("/definitely-missing-aiden-parent"));
}

/// ts: suggested export filenames are capped by bytes, not characters, so they always save
#[test]
fn suggested_export_filenames_are_capped_by_bytes_not_characters_so_they_always_save() {
    let name = safe_export_file_name(&"\u{8FDB}".repeat(80), None, None);
    assert!(name.starts_with('\u{8FDB}'));
    assert!(name.ends_with(".aiden-chat.json"));
    assert_eq!(name, format!("{}.aiden-chat.json", "\u{8FDB}".repeat(50)));
    assert_eq!(
        safe_export_file_name(&format!("{}😀", "a".repeat(149)), None, None),
        format!("{}.aiden-chat.json", "a".repeat(149))
    );
    assert_eq!(safe_export_file_name("", Some("Aiden page"), Some(".aiden-page.json")), "Aiden page.aiden-page.json");
}

/// ts: suggested export filenames stay visible for dotfile and normalized-dot titles
#[test]
fn suggested_export_filenames_stay_visible_for_dotfile_and_normalized_dot_titles() {
    for (title, expected) in [
        (".env setup", "env setup.aiden-chat.json"),
        ("  .. .gitignore review  ", "gitignore review.aiden-chat.json"),
        ("\u{FF0E}env setup", "env setup.aiden-chat.json"),
        ("...", "Aiden chat.aiden-chat.json"),
        (" . . ", "Aiden chat.aiden-chat.json"),
        ("\u{2026}", "Aiden chat.aiden-chat.json"),
        ("Review .env and v1.2", "Review .env and v1.2.aiden-chat.json"),
    ] {
        assert_eq!(safe_export_file_name(title, None, None), expected);
    }
}

/// ts: a dotfile-titled chat exports under a visible name without changing its title
#[test]
fn a_dotfile_titled_chat_exports_under_a_visible_name_without_changing_its_title() {
    let dir = Scratch::new("aiden-visible-export-");
    let mut titled = chat();
    titled.insert("title", ".env setup".into());
    let name = safe_export_file_name(".env setup", None, None);
    let target = dir.join(&name);
    write_aiden_chat_export(&target, &titled, "2026-08-09T00:00:00.000Z").unwrap();
    assert_eq!(dir.names(), ["env setup.aiden-chat.json"]);
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(parsed.get("chat").and_then(|c| c.get("title")).and_then(Value::as_str), Some(".env setup"));
}

/// ts: export keeps readable control fallback and strips interactive descriptors
#[test]
fn export_keeps_readable_control_fallback_and_strips_interactive_descriptors() {
    let mut chat = chat();
    chat.insert(
        "messages",
        json!([{
            "id": "panel-message",
            "role": "assistant",
            "content": "Here are your settings.",
            "createdAt": 3,
            "appPanels": [{ "version": 1, "id": "panel", "topic": "memory", "fallback": "Memory controls on this desktop." }]
        }]),
    );
    let exported = project_aiden_chat_export(&chat, "2026-08-09T00:00:00.000Z").unwrap();
    let message = &exported.get("chat").and_then(|c| c.get("messages")).and_then(Value::as_array).unwrap()[0];
    assert_eq!(
        message.get("content").and_then(Value::as_str),
        Some("Here are your settings.\n\nMemory controls on this desktop.")
    );
    assert!(!message.as_object().unwrap().contains_key("appPanels"));
}
