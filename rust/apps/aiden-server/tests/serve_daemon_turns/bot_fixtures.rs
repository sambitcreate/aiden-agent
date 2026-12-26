//! Bots for the turns of a Bot chat that is not durable.

use std::sync::Arc;

use aiden_json::json;
use aiden_server::daemon_turns::{DaemonBotAdmission, DaemonBotTurn, DaemonCustomTool};

/// A tool that takes nothing and does nothing.
pub fn plain_tool(name: &str) -> DaemonCustomTool {
    DaemonCustomTool {
        name: name.to_owned(),
        label: None,
        description: name.to_owned(),
        parameters: json!({ "type": "object", "properties": {} }),
        sequential: true,
        execute: Arc::new(|_, _, _| Box::pin(async { Ok(String::new()) })),
    }
}

/// A Bot that may work until the turn is over.
pub fn brief_bot(tools: Vec<DaemonCustomTool>) -> DaemonBotTurn {
    DaemonBotTurn {
        instructions: "Be brief.".to_owned(),
        working_directory: std::path::PathBuf::from("no-hooks-here"),
        tools: Arc::new(move || Box::pin(std::future::ready(Ok(tools.clone())))),
        revalidate_before_effect: Arc::new(|| Box::pin(async { Ok(()) })),
        ended: Arc::new(|| Box::pin(std::future::pending())),
    }
}

/// Admits `bot` to every turn.
pub fn admitting(bot: DaemonBotTurn) -> DaemonBotAdmission {
    Arc::new(move |_| Ok(bot.clone()))
}
