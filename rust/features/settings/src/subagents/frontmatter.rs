//! `formatFrontmatterSummary` (`subagent-agents-settings.tsx`): what an agent file declares, as the
//! person reads it before approving the file.

use super::SubagentAgentItem;

pub(super) fn summary(item: &SubagentAgentItem) -> String {
    let mut lines = vec![
        format!("name: {}", item.name),
        format!("baseRole: {}", item.base_role),
        format!(
            "source: {}{}",
            item.source.as_str(),
            item.relative_path.as_deref().map_or_else(String::new, |p| format!(" ({p})"))
        ),
    ];
    if !item.description.is_empty() {
        lines.push(format!("description: {}", item.description));
    }
    if let Some(max_turns) = item.max_turns {
        lines.push(format!("maxTurns: {max_turns}"));
    }
    if let Some(ctx) = &item.default_context {
        lines.push(format!("defaultContext: {ctx}"));
    }
    if let Some(model) = &item.model {
        lines.push(format!("model: {model}"));
    }
    if let Some(effort) = &item.effort {
        lines.push(format!("effort: {effort}"));
    }
    if !item.tools.is_empty() {
        lines.push(format!("tools: [{}]", item.tools.join(", ")));
    }
    if !item.capabilities.is_empty() {
        let flags: Vec<String> = item.capabilities.iter().map(|(name, on)| format!("{name}={on}")).collect();
        lines.push(format!("capabilities: {}", flags.join(", ")));
    }
    if let Some(digest) = &item.digest {
        lines.push(format!("sha256: {digest}"));
    }
    lines.join("\n")
}
