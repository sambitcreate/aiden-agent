//! port-of: renderer/components/scheduled-task-editor-models.test.tsx
//!
//! Provider logos are keyed `provider-icon-<id>` (React's `data-provider-icon`); Select options are
//! `menuitemradio` rows carrying the logo glyph.

use std::collections::HashMap;

use aiden_feature_scheduled::task_view::EditorProvider;
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};
use pretty_assertions::assert_eq;

use crate::support::{click_named, mount_editor, subtree_texts};

fn providers() -> Vec<EditorProvider> {
    vec![
        EditorProvider {
            id: "zai-coding-cn".to_owned(),
            label: "Z.AI Coding CN".to_owned(),
            models: vec!["glm-5.3".to_owned(), "glm-5.3-flash".to_owned()],
            default_model: None,
            needs_key: true,
            has_key: true,
            attended_only: false,
        },
        EditorProvider {
            id: "anthropic".to_owned(),
            label: "Anthropic".to_owned(),
            models: vec!["claude-opus-4-1".to_owned()],
            default_model: None,
            needs_key: true,
            has_key: true,
            attended_only: false,
        },
    ]
}

fn task() -> ScheduledTaskInput {
    ScheduledTaskInput {
        name: "Morning brief".to_owned(),
        enabled: Some(true),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * 1-5".to_owned(),
        timezone: Some("UTC".to_owned()),
        provider_id: Some("zai-coding-cn".to_owned()),
        model: Some("glm-5.3".to_owned()),
        prompt: Some("Summarize my day.".to_owned()),
        script: Some(String::new()),
        permission: Some(ScheduledTaskPermission::ReadOnly),
        mcp_server_ids: Some(Vec::new()),
        web_search_enabled: Some(false),
        notify: Some(true),
        ..ScheduledTaskInput::default()
    }
}

/// ts: the provider and model choices show each provider's logo, and models read by the names the chat model picker uses
#[test]
fn the_provider_and_model_choices_show_each_providers_logo_and_models_read_by_the_names_the_chat_model_picker_uses() {
    let mut h = mount_editor(task(), |host| {
        host.preview = Vec::new();
        host.state.providers = providers();
        // The device-local catalog knows one model's official name; the other is named from its id.
        host.state.model_names = HashMap::from([(
            "zai-coding-cn".to_owned(),
            HashMap::from([("glm-5.3".to_owned(), "GLM-5.3".to_owned())]),
        )]);
    });
    assert!(h.by_role("combobox", "Scheduled task provider").is_some());
    assert!(
        subtree_texts(&h, "sched-editor-provider-field").iter().any(|t| t == "Z.AI Coding CN"),
        "the provider trigger shows the pinned provider"
    );
    assert!(h.by_key("provider-icon-zai-coding-cn").is_some(), "the chosen provider shows its logo");
    let model = h.by_role("combobox", "Scheduled task model").expect("the model select");
    assert!(subtree_texts(&h, model.key()).iter().any(|t| t == "GLM-5.3"));

    click_named(&mut h, "combobox", "Scheduled task model");
    let labels: Vec<String> =
        h.all_by_role("menuitemradio").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(labels, ["GLM-5.3", "GLM 5.3 Flash"]);
    h.press("Escape");
    h.settle();

    click_named(&mut h, "combobox", "Scheduled task provider");
    assert!(h.all_by_role("menuitemradio").iter().any(|n| n.name() == Some("Anthropic")));
}
