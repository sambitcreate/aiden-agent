//! The app tools' ports over the running desktop app (`llm.ts`).
//!
//! Reads, git and the network run on the tool call's own thread. A change goes through the window,
//! so it takes the same path as the person's own click.

mod automation;
mod bots;
mod chats;
mod git;
mod mcp;
mod providers;
mod pull_request;
mod skill;
mod system;
mod workspaces;

pub use automation::AutomationPort;
pub use bots::BotPort;
pub use chats::ChatPort;
pub use git::{GitPins, GitPort, git_approval};
pub use mcp::McpPort;
pub use providers::ProviderPort;
pub use pull_request::PullRequests;
pub use skill::SkillPort;
pub use system::SystemPort;
pub use workspaces::WorkspacePort;

use aiden_json::Object;

/// An object built field by field, leaving out what is absent.
fn record(fields: impl IntoIterator<Item = (&'static str, Option<aiden_json::Value>)>) -> aiden_json::Value {
    let mut out = Object::new();
    for (name, value) in fields {
        if let Some(value) = value {
            out.insert(name, value);
        }
    }
    aiden_json::Value::Object(out)
}
