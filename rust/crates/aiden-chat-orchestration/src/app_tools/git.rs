//! `aiden_git` (`git-manage-tool.ts`): this workspace's repository.

use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::{Value, json};
use aiden_tools::seam::{ToolError, ToolSpec};

use super::{Call, Declaration, Outcome, answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_git";
/// Its `load_tools` line.
pub const SUMMARY: &str = "Inspect git status/diff/branches/compare or create branches, checkout, commit, and push.";

const MAX_DIFF_CHARS: usize = 16_000;
const MAX_COMPARE_FILES: usize = 200;

/// A comparison with another ref.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct Comparison {
    pub base_ref: String,
    pub ahead: usize,
    pub behind: usize,
    /// `{ path, status }` each.
    pub files: Vec<Value>,
}

/// What the tool needs from the app, for one repository. `commit` and `push` act on exactly what
/// the person approved, which the approval pinned under the call's id.
pub trait GitManagePort: Send + Sync {
    /// `{ branch, upstream?, ahead, behind, staged, unstaged, untracked }`.
    fn status(&self, signal: Option<&AbortSignal>) -> Result<Value, String>;
    /// One file against HEAD, and whether it was cut.
    fn diff(&self, path: &str, signal: Option<&AbortSignal>) -> Result<(String, bool), String>;
    /// Local branches.
    fn branches(&self, signal: Option<&AbortSignal>) -> Result<Vec<String>, String>;
    /// The current branch against `target`.
    fn compare(&self, target: &str, signal: Option<&AbortSignal>) -> Result<Comparison, String>;
    /// `{ branch }`.
    fn create_branch(&self, name: &str, signal: Option<&AbortSignal>) -> Result<Value, String>;
    /// `{ branch }`.
    fn checkout(&self, name: &str, signal: Option<&AbortSignal>) -> Result<Value, String>;
    /// `{ commitSha?, summary }`.
    fn commit(
        &self,
        call_id: &str,
        message: &str,
        stage_all: bool,
        signal: Option<&AbortSignal>,
    ) -> Result<Value, String>;
    /// `{ pushed, summary }`.
    fn push(&self, call_id: &str, set_upstream: bool, signal: Option<&AbortSignal>) -> Result<Value, String>;
}

fn relative_path(raw: &str) -> Result<String, String> {
    let path = raw.trim().replace('\\', "/");
    if path.is_empty() || path.starts_with('/') || path.contains('\0') || path.split('/').any(|part| part == "..") {
        return Err(format!("Invalid workspace-relative path: \"{raw}\"."));
    }
    Ok(path)
}

fn ref_name(raw: &str, label: &str) -> Result<String, String> {
    let name = raw.trim();
    let safe = !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'@' | b'-'));
    if safe { Ok(name.to_owned()) } else { Err(format!("Invalid {label}: \"{raw}\".")) }
}

fn run(call: &Call<'_>, call_id: &str, can_mutate: bool, port: &dyn GitManagePort) -> Outcome {
    let signal = call.signal;
    let action = call.text("action").unwrap_or_default();
    if matches!(action, "create_branch" | "checkout" | "commit" | "push") && !can_mutate {
        return Err("Git mutations are not permitted in a read-only workspace.".to_owned());
    }
    match action {
        "status" => Ok(answer(&port.status(signal)?)),
        "diff" => {
            let path = relative_path(call.need("path", "Provide a workspace-relative path for diff.")?)?;
            let (diff, cut) = port.diff(&path, signal)?;
            let truncated = cut || utf16_len(&diff) > MAX_DIFF_CHARS;
            Ok(answer(&json!({
                "path": path,
                "diff": utf16_prefix(&diff, MAX_DIFF_CHARS),
                "truncated": truncated,
            })))
        }
        "branches" => Ok(answer(&json!({ "branches": port.branches(signal)? }))),
        "compare" => {
            let target = ref_name(call.text("targetRef").unwrap_or("main"), "targetRef")?;
            let Comparison { base_ref, ahead, behind, files } = port.compare(&target, signal)?;
            let total = files.len();
            Ok(answer(&json!({
                "baseRef": base_ref,
                "ahead": ahead,
                "behind": behind,
                "totalFiles": total,
                "truncated": total > MAX_COMPARE_FILES,
                "files": files.into_iter().take(MAX_COMPARE_FILES).collect::<Vec<_>>(),
            })))
        }
        "create_branch" => {
            let name = ref_name(call.need("branch", "Provide a branch name to create.")?, "branch")?;
            Ok(answer(&port.create_branch(&name, signal)?))
        }
        "checkout" => {
            let name = ref_name(call.need("branch", "Provide a branch name to checkout.")?, "branch")?;
            Ok(answer(&port.checkout(&name, signal)?))
        }
        "commit" => {
            let message = call.text("message").unwrap_or_default().trim();
            if message.is_empty() {
                return Err("Provide a non-empty commit message.".to_owned());
            }
            Ok(answer(&port.commit(call_id, message, call.flag("stageAll") == Some(true), signal)?))
        }
        "push" => Ok(answer(&port.push(call_id, call.flag("setUpstream") == Some(true), signal)?)),
        _ => Err("Unsupported aiden_git action.".to_owned()),
    }
}

/// `createAidenGitTool`.
pub fn aiden_git_tool(can_mutate: bool, port: Arc<dyn GitManagePort>) -> ToolSpec {
    const CANCELLED: &str = "Git operation was cancelled.";
    let parameters = schema::exact(
        &[(
            "action",
            schema::one_of(&["status", "diff", "branches", "compare", "create_branch", "checkout", "commit", "push"]),
        )],
        &[
            ("path", schema::text(1, 512)),
            ("branch", schema::text(1, 160)),
            ("targetRef", schema::text(1, 160)),
            ("message", schema::text(1, 4000)),
            ("stageAll", schema::flag()),
            ("setUpstream", schema::flag()),
        ],
    );
    let mut spec = tool(
        Declaration {
            name: TOOL_NAME,
            label: "Git operations",
            description: "Inspect repository status, file diffs (HEAD vs working tree), local branches, or base comparisons, and create branches, checkout, commit (staged changes only or stageAll), or push (mutating actions require workspace permission and approval; push always asks explicitly).".to_owned(),
            parameters,
            cancelled: CANCELLED,
        },
        |_| Err(CANCELLED.to_owned()),
    );
    // A commit or push answers for the change approved under this call's id, so the id matters here.
    spec.execute = Arc::new(move |tool_call, signal| {
        let call = Call { id: &tool_call.id, args: &tool_call.arguments, signal, cancelled: CANCELLED };
        call.check().and_then(|()| run(&call, &tool_call.id, can_mutate, &*port)).map_err(ToolError::new)
    });
    spec
}
