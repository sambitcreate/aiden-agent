//! port-of: main/services/memory-policy.test.ts

use aiden_json::{Object, Value, json};
use aiden_memory::{MemoryPolicyReader, memory_enabled_for_chat};

struct Reader {
    global: Option<bool>,
    workspace: Option<bool>,
}

impl MemoryPolicyReader for Reader {
    fn settings(&self) -> Value {
        self.global.map_or_else(|| json!({}), |enabled| json!({ "memoryEnabled": enabled }))
    }
    fn workspace(&self, _: &str) -> Option<Value> {
        let mut workspace = Object::new();
        workspace.insert("id", "workspace-1".into());
        workspace.insert("name", "Workspace".into());
        workspace.insert("permission", "ask".into());
        if let Some(enabled) = self.workspace {
            workspace.insert("memoryEnabled", enabled.into());
        }
        Some(Value::Object(workspace))
    }
}

fn reader(global: Option<bool>, workspace: Option<bool>) -> Reader {
    Reader { global, workspace }
}

/// ts: memory defaults on and requires both global and workspace policy
#[test]
fn memory_defaults_on_and_requires_both_global_and_workspace_policy() {
    let chat = Some("workspace-1");
    assert!(memory_enabled_for_chat(&reader(None, None), None, chat));
    assert!(!memory_enabled_for_chat(&reader(Some(false), Some(true)), None, chat));
    assert!(!memory_enabled_for_chat(&reader(Some(true), Some(false)), None, chat));
    assert!(memory_enabled_for_chat(&reader(Some(true), Some(true)), None, chat));
}

/// ts: Bot scopes follow global policy rather than an incidental workspace
#[test]
fn bot_scopes_follow_global_policy_rather_than_an_incidental_workspace() {
    let chat = Some("workspace-1");
    assert!(memory_enabled_for_chat(&reader(Some(true), Some(false)), Some("bot-1"), chat));
    assert!(!memory_enabled_for_chat(&reader(Some(false), Some(true)), Some("bot-1"), chat));
}
