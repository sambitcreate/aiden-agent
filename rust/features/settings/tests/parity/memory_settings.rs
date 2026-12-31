//! port-of: renderer/components/settings/memory-settings.test.tsx
//!
//! All four cases port; the fourth renders `CompactionBudgetSettings` (the Context & Limits
//! compaction budget controls, `aiden_feature_settings::limits::compaction_budget_group`).

use aiden_feature_settings::MemoryWorkspaceSwitchView;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::memory::{MEMORY_GLOBAL_HINT_KEY, MEMORY_WORKSPACES_HINT_KEY};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;

use crate::{has_text, mount_memory, states, text_under};

const GLOBAL: &str = "settings-memory-global";
const WORKSPACE: &str = "settings-memory-workspace-w1";

fn workspace() -> MemoryWorkspaceSwitchView {
    MemoryWorkspaceSwitchView { id: "w1".to_owned(), name: "Notes".to_owned(), memory_enabled: true, saving: false }
}

fn host(memory_enabled: bool) -> FakeSettingsHost {
    let mut host = FakeSettingsHost::new(SettingsSection::Memory);
    host.set_stored(aiden_json::json!({ "memoryEnabled": memory_enabled }).as_object().unwrap().clone());
    host.memory_switches = vec![workspace()];
    host
}

fn checked(h: &Harness<FakeSettingsHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "checked")
}

fn disabled(h: &Harness<FakeSettingsHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "disabled")
}

fn tooltip_text(h: &Harness<FakeSettingsHost>) -> String {
    h.all_by_role("tooltip").first().map(|node| text_under(h, node)).unwrap_or_default()
}

/// ts: the global switch saves memoryEnabled and leaves workspace switches as stored preferences
#[test]
fn the_global_switch_saves_memoryenabled_and_leaves_workspace_switches_as_stored_preferences() {
    let mut h = mount_memory(host(true));
    assert!(h.by_role("switch", "Use memory globally").is_some());
    assert!(checked(&h, GLOBAL));
    assert!(h.by_role("switch", "Use memory in Notes").is_some());
    assert!(!disabled(&h, WORKSPACE));
    assert!(h.click(GLOBAL));
    h.settle();
    assert_eq!(
        h.state().settings_saves.first(),
        Some(&aiden_json::json!({ "memoryEnabled": false })),
        "the global switch saves only memoryEnabled"
    );
    assert!(disabled(&h, WORKSPACE), "workspace switches lock while memory is off");
    assert!(checked(&h, WORKSPACE), "a workspace's stored preference is left as it was");
}

/// ts: a workspace switch updates that workspace alone
#[test]
fn a_workspace_switch_updates_that_workspace_alone() {
    let mut h = mount_memory(host(true));
    assert!(!disabled(&h, WORKSPACE));
    assert!(h.click(WORKSPACE));
    h.settle();
    assert_eq!(h.state().workspace_memory_updates, vec![("w1".to_owned(), false)]);
    assert!(h.state().settings_saves.is_empty(), "no global settings save");
    assert!(!checked(&h, WORKSPACE));
}

/// ts: Memory says what its switches keep, and leaves compaction to Context & Limits
#[test]
fn memory_says_what_its_switches_keep_and_leaves_compaction_to_context_limits() {
    let mut h = mount_memory(host(true));
    assert!(h.by_role("switch", "Use memory globally").is_some());
    assert!(h.click(MEMORY_GLOBAL_HINT_KEY));
    h.settle();
    let hint = tooltip_text(&h);
    assert!(hint.contains("Approved facts stay on this device"), "{hint}");
    h.press("Escape");
    h.settle();
    assert!(h.by_role("tooltip", "About turning memory off").is_none());
    assert!(h.click(MEMORY_WORKSPACES_HINT_KEY));
    h.settle();
    let hint = tooltip_text(&h);
    assert!(hint.contains("Bot memory has its own scope"), "{hint}");
    assert!(h.by_role("radiogroup", "Automatic compaction engine").is_none());
    assert!(h.by_role("switch", "Warm prompt caches during active chats").is_none());
    assert!(!has_text(&h, "Model compaction budgets"));
}

/// ts: model budget controls expose exact model suggestions, token limits and reset
#[test]
fn model_budget_controls_expose_exact_model_suggestions_token_limits_and_reset() {
    use aiden_feature_settings::SettingsHost;
    use aiden_feature_settings::limits::{
        BUDGET_MODEL_KEY, BUDGET_RECENT_KEY, BUDGET_RESERVED_KEY, LimitsProviderView, compaction_budget_group,
    };
    use rune::{Cx, El, col};

    let mut host = FakeSettingsHost::new(SettingsSection::Limits).with_settings(&aiden_json::json!({
        "compactionModelOverrides": { "provider/saved-model": { "reserveTokens": 5000 } }
    }));
    host.limits_providers = Some(vec![LimitsProviderView {
        id: "provider".into(),
        base_url: None,
        deployment: None,
        has_key: true,
        credential_type: None,
        models: vec!["new-model".into()],
    }]);

    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        let settings = s.app_settings().map(|a| a.to_object()).unwrap_or_default();
        col().w_full().fill(look.p.window_base).padding(24.0).child(compaction_budget_group(s, &settings, &look))
    }
    let mut h = Harness::mount(host, view, (900.0, 1600.0), false);
    assert!(has_text(&h, "Model compaction budgets"));
    assert!(h.by_role("spinbutton", "Compaction reserved tokens").is_some());
    // `min="2"` / `min="0"` (with `max={10000000}`, `step={1}`).
    let range = |h: &Harness<FakeSettingsHost>, key: &str| {
        crate::a11y_node(h, key).and_then(|n| n.get("range").cloned()).expect("token field range")
    };
    assert_eq!(range(&h, BUDGET_RESERVED_KEY)[1], serde_json::json!(2.0));
    assert_eq!(range(&h, BUDGET_RESERVED_KEY)[2], serde_json::json!(10_000_000.0));
    assert!(h.by_role("spinbutton", "Compaction recent tokens").is_some());
    assert_eq!(range(&h, BUDGET_RECENT_KEY)[1], serde_json::json!(0.0));
    assert_eq!(range(&h, BUDGET_RECENT_KEY)[3], serde_json::json!(1.0));
    assert!(has_text(&h, "provider/saved-model"));
    // The model field's `<datalist>` offers saved and connected exact keys.
    h.focus(BUDGET_MODEL_KEY);
    assert!(h.by_role("option", "provider/saved-model").is_some());
    assert!(h.by_role("option", "provider/new-model").is_some());
    assert!(h.by_role("button", "Reset model").is_some());
    assert!(h.state().settings_saves.is_empty(), "Rendering must not save settings");
    assert!(h.state().compaction_budget_saves.is_empty(), "Rendering must not save settings");
}

/// `disabled={!globallyEnabled || workspaceSaving.has(workspace.id)}` (memory-settings.tsx:92).
#[test]
fn a_workspaces_switch_is_locked_while_its_change_is_saved() {
    let mut host = host(true);
    host.memory_switches[0].saving = true;
    let mut h = mount_memory(host);
    assert!(disabled(&h, WORKSPACE) && !disabled(&h, GLOBAL));
    h.click(WORKSPACE);
    assert!(h.state().workspace_memory_updates.is_empty());
}
