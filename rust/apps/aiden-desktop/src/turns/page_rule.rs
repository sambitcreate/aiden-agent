//! Settings → Approvals' rule for one workspace tool call (`approval-rules/resolve-main.ts`).

use std::sync::Arc;

use aiden_approvals::approval_rules::{ApprovalRule, ApprovalRuleOwner, ApprovalRuleSubject, approval_rule_host_of};
use aiden_approvals::gate::PageRule;
use aiden_approvals::rules_page::{ApprovalRuleBook, file_approval_rule_store};
use aiden_approvals::source_workspace::{WorktreeSource, resolve_page_rule_with_source, resolve_worktree_source};
use aiden_approvals::workspace_tool_approval::{file_write_rule_tool, shell_rule_tool, stricter_page_rule};
use aiden_config::PortableConfigStores;
use aiden_json::Value;

/// Every rule on Settings → Approvals (`approvalRules.list`); an error when they can't be read.
pub(crate) fn approval_rules(stores: &PortableConfigStores) -> Result<Vec<ApprovalRule>, String> {
    let root = stores.roots().user_data.clone();
    let book = ApprovalRuleBook::new(Arc::new(file_approval_rule_store(move || root.clone(), || 0)));
    book.list().map_err(|error| error.to_string())
}

/// Reads [`approval_rules`] for one Bot: the ones for everything on this computer and its own.
pub(crate) fn bot_approval_rules(
    stores: Arc<PortableConfigStores>,
) -> aiden_bot_runtime::bot_tool_assembly::BotPageRulesFn {
    Arc::new(move |bot_id| {
        let mut rules = approval_rules(&stores)?;
        rules.retain(|rule| match &rule.owner {
            ApprovalRuleOwner::Mac => true,
            ApprovalRuleOwner::Bot { bot_id: own } => own == bot_id,
            ApprovalRuleOwner::Workspace { .. } => false,
        });
        Ok(rules)
    })
}

/// The rules page's answer for this call, read from `approval-rules.json` (plan §3.5). A managed
/// worktree also answers to its project's Block and Ask rules.
///
/// Anything that can't be read (the rules file, the workspaces, or a worktree's project) asks once
/// in every mode: the Block it can't show may be the one that should refuse the call. A question
/// to the person never reaches here.
///
/// A call that writes a workspace file answers to `write_file`'s Block and Ask as well, and one
/// that reaches a Terminal panel shell to `run_command`'s.
pub(super) fn page_rule_for(
    stores: &PortableConfigStores,
    tool_name: &str,
    args: &Value,
    workspace_id: Option<&str>,
) -> Option<PageRule> {
    let own = rule_for_tool(stores, tool_name, args, workspace_id);
    [file_write_rule_tool(tool_name, args), shell_rule_tool(tool_name, args)]
        .into_iter()
        .flatten()
        .fold(own, |own, also| stricter_page_rule(own, rule_for_tool(stores, also, &Value::Null, workspace_id)))
}

fn rule_for_tool(
    stores: &PortableConfigStores,
    tool_name: &str,
    args: &Value,
    workspace_id: Option<&str>,
) -> Option<PageRule> {
    let connector = tool_name.split_once("__").and_then(|(server_id, tool)| {
        (!server_id.is_empty() && !tool.is_empty()).then(|| (server_id.to_owned(), tool.to_owned()))
    });
    let subject = ApprovalRuleSubject {
        tool: Some(tool_name.to_owned()),
        connector,
        host: approval_rule_host_of(args),
        workspace_id: workspace_id.map(str::to_owned),
        ..ApprovalRuleSubject::default()
    };
    page_rule_of(stores, subject)
}

/// `pageRuleFor`: the rules page's answer for one subject.
pub(crate) fn page_rule_of(stores: &PortableConfigStores, subject: ApprovalRuleSubject) -> Option<PageRule> {
    let Ok(rules) = approval_rules(stores) else { return Some(PageRule::Unreadable) };
    resolve_page_rule_with_source(&rules, subject, |id| match stores.list_workspaces() {
        Ok(workspaces) => resolve_worktree_source(id, &workspaces),
        Err(_) => WorktreeSource::Unresolved,
    })
}

#[cfg(test)]
mod tests {
    use aiden_approvals::approval_rules::{
        ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleOwner, ApprovalRuleTarget,
    };
    use aiden_config::{ConfigRoots, StoreHooks};
    use aiden_json::json;

    use super::*;

    /// rust-only: the desktop's lookup over real files (main covers this in
    /// `tests/e2e/worktree-folder-deleted.spec.ts`).
    #[test]
    fn a_worktree_call_answers_to_its_projects_block_and_ask_but_not_its_allow() {
        let temp = tempfile::tempdir().unwrap();
        let roots = ["aiden", "userData", "home"].map(|name| temp.path().join(name));
        for root in &roots {
            std::fs::create_dir_all(root).unwrap();
        }
        let [portable, user_data, home] = roots;
        let stores = PortableConfigStores::new(ConfigRoots { portable, user_data, home }, StoreHooks::default());
        assert_eq!(stores.ensure_migrated(), aiden_config::Migration::Complete);
        let folder = |name: &str| {
            let path = temp.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            path.to_string_lossy().into_owned()
        };
        let (project, checkout, lost) = (folder("project"), folder("checkout"), folder("lost"));
        let save = |id: &str, folder: &str, repository: Option<&str>| {
            let mut record = json!({
                "id": id, "name": id, "folderPath": folder, "permission": "full", "createdAt": 1, "updatedAt": 1,
            });
            if let (Some(repository), Some(fields)) = (repository, record.as_object_mut()) {
                fields.insert(
                    "managedWorktree",
                    json!({
                        "repositoryPath": repository, "worktreePath": folder, "branch": "b", "createdFromHead": "a",
                    }),
                );
            }
            stores.save_workspace(&record, None).unwrap();
        };
        save("project", &project, None);
        save("worktree", &checkout, Some(&project));
        save("lost", &lost, Some("/nowhere/repository"));

        let root = stores.roots().user_data.clone();
        let book = ApprovalRuleBook::new(Arc::new(file_approval_rule_store(move || root.clone(), || 0)));
        for (tool, decision) in [
            ("run_command", ApprovalRuleDecision::Block),
            ("web_fetch", ApprovalRuleDecision::Ask),
            ("read_file", ApprovalRuleDecision::Allow),
        ] {
            book.add(&ApprovalRuleAddInput {
                target: ApprovalRuleTarget::Tool { tool: tool.to_owned() },
                decision,
                owner: Some(ApprovalRuleOwner::Workspace { workspace_id: "project".to_owned() }),
                hand_off: false,
                label: None,
            })
            .unwrap();
        }
        let rule = |workspace: &str, tool: &str| page_rule_for(&stores, tool, &json!({}), Some(workspace));
        assert_eq!(rule("worktree", "run_command"), Some(PageRule::Block));
        assert_eq!(rule("worktree", "web_fetch"), Some(PageRule::Ask));
        assert_eq!(rule("worktree", "read_file"), None, "the project's Allow stays with the project");
        assert_eq!(rule("project", "read_file"), Some(PageRule::Allow));
        let terminal =
            |action: &str| page_rule_for(&stores, "terminal_panel", &json!({ "action": action }), Some("project"));
        assert_eq!(terminal("send"), Some(PageRule::Block), "a terminal is a shell too");
        assert_eq!(terminal("list"), None);
        assert_eq!(rule("lost", "read_file"), Some(PageRule::Unreadable), "no project to ask: the person decides");
    }
}
