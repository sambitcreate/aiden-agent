//! `create_images_studio` (`aiden-utility-tools.ts`): the Images studio's workflows and runs. A run
//! costs money, so only the person can approve one, for the revision the card named.

use std::sync::Arc;

use aiden_json::Value;
use aiden_tools::seam::ToolSpec;

use super::{Declaration, Record, answer, schema, tool};
use aiden_approvals::coordinator::AbortSignal;

/// Its name.
pub const TOOL_NAME: &str = "create_images_studio";
/// Its `load_tools` line.
pub const SUMMARY: &str = "List, inspect, or run Create Images Studio node-graph workflows and runs.";

/// The studio.
pub trait StudioPort: Send + Sync {
    /// The saved workflows.
    fn workflows(&self) -> Result<Value, String>;
    /// One workflow's document.
    fn workflow(&self, workflow_id: &str) -> Result<Value, String>;
    /// The newest runs of a workflow, or the newest generated images of all of them.
    fn runs(&self, workflow_id: Option<&str>) -> Result<Value, String>;
    /// Starts exactly what the person approved for this call.
    fn run(&self, workflow_id: &str, call_id: &str, signal: Option<&AbortSignal>) -> Result<Value, String>;
}

/// `createCreateImagesStudioTool`.
pub fn create_images_studio_tool(port: Arc<dyn StudioPort>) -> ToolSpec {
    let declaration = Declaration {
        name: TOOL_NAME,
        label: "Create Images Studio",
        description: "List or inspect Create Images Studio node workflows and runs, or trigger a workflow run (running a workflow requires explicit user confirmation).".to_owned(),
        parameters: schema::exact(
            &[("action", schema::one_of(&["list_workflows", "get_workflow", "list_runs", "run_workflow"]))],
            &[("workflowId", schema::text(1, 160))],
        ),
        cancelled: "Studio action cancelled.",
    };
    tool(declaration, move |call| {
        let one = |name: &str, value: Value| Ok(answer(&Record::default().with(name, value).build()));
        match call.text("action") {
            Some("list_workflows") => one("workflows", port.workflows()?),
            Some("get_workflow") => {
                let id = call.need("workflowId", "Provide workflowId to inspect a workflow.")?;
                one("workflow", port.workflow(id)?)
            }
            Some("list_runs") => one("runs", port.runs(call.text("workflowId").filter(|id| !id.is_empty()))?),
            Some("run_workflow") => {
                let id = call.need("workflowId", "Provide workflowId to run a workflow.")?;
                one("run", port.run(id, call.id, call.signal)?)
            }
            _ => Err("Unsupported create_images_studio action.".to_owned()),
        }
    })
}
