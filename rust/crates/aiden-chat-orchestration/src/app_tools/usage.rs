//! `aiden_usage` (`aiden-utility-tools.ts`): token usage and spending, read only. A chat reads this
//! computer's totals; a Bot reads only its own.

use std::sync::Arc;

use aiden_json::Value;
use aiden_tools::seam::{ReplayPolicy, ToolSpec};

use super::{Declaration, Record, answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_usage";
/// Its `load_tools` line.
pub const SUMMARY: &str = "Read token usage statistics and spending totals/limits (today, 7d, 30d, or all).";

const RANGES: &[&str] = &["today", "7d", "30d", "all"];

/// Where the numbers come from.
pub trait UsagePort: Send + Sync {
    /// Token use over `range`: `today`, `7d`, `30d` or `all`.
    fn summary(&self, range: &str) -> Result<Value, String>;
    /// What was spent and what the limits are.
    fn spending(&self) -> Result<Value, String>;
}

/// `createAidenUsageTool`.
pub fn aiden_usage_tool(port: Arc<dyn UsagePort>) -> ToolSpec {
    let declaration = Declaration {
        name: TOOL_NAME,
        label: "Usage & spending",
        description:
            "Read local token usage statistics and spending totals/limits for today, 7d, 30d, or all time. Strictly read-only."
                .to_owned(),
        parameters: schema::exact(&[], &[("range", schema::one_of(RANGES))]),
        cancelled: "Usage read cancelled.",
    };
    let mut spec = tool(declaration, move |call| {
        let range = call.text("range").unwrap_or("today");
        if !RANGES.contains(&range) {
            return Err("Usage range must be today, 7d, 30d, or all.".to_owned());
        }
        let (usage, spending) = (port.summary(range)?, port.spending()?);
        call.check()?;
        Ok(answer(&Record::default().with("range", range).with("usage", usage).with("spending", spending).build()))
    });
    spec.replay = Some(ReplayPolicy::Safe);
    spec
}
