//! Rust-only until main is merged: the managed-worktree inheritance tests that newer main has in
//! `main/services/approval-rules/rules.test.ts`.
//!
//! port-of: main/services/approval-rules/rules.test.ts

use std::path::Path;

use aiden_approvals::approval_rules::{
    ApprovalRule, ApprovalRuleDecision, ApprovalRuleOwner, ApprovalRuleSubject, ApprovalRuleTarget,
    resolve_approval_rule,
};
use aiden_approvals::gate::PageRule;
use aiden_approvals::source_workspace::{
    WorktreeSource, resolve_page_rule_with_source, resolve_worktree_source, worktree_source_to_record,
};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use ApprovalRuleDecision::{Allow, Ask, Block};

const SOURCE: &str = "ws-source";
const WORKTREE: &str = "ws-wt";

fn rule(target: ApprovalRuleTarget, decision: ApprovalRuleDecision, owner: Option<&str>) -> ApprovalRule {
    let owner = owner.map_or(ApprovalRuleOwner::Mac, |id| ApprovalRuleOwner::Workspace { workspace_id: id.to_owned() });
    ApprovalRule {
        id: format!("{target:?}-{decision:?}-{owner:?}"),
        target,
        decision,
        owner,
        hand_off: false,
        label: None,
        created_at: "2026-11-01T00:00:00.000Z".to_owned(),
    }
}

fn tool(name: &str) -> ApprovalRuleTarget {
    ApprovalRuleTarget::Tool { tool: name.to_owned() }
}

fn site(host: &str) -> ApprovalRuleTarget {
    ApprovalRuleTarget::Site { host: host.to_owned() }
}

fn in_workspace(name: &str, id: &str) -> ApprovalRuleSubject {
    ApprovalRuleSubject {
        tool: Some(name.to_owned()),
        workspace_id: Some(id.to_owned()),
        ..ApprovalRuleSubject::default()
    }
}

fn in_worktree(name: &str) -> ApprovalRuleSubject {
    ApprovalRuleSubject { source_workspace_id: Some(SOURCE.to_owned()), ..in_workspace(name, WORKTREE) }
}

fn decided(rules: &[ApprovalRule], subject: &ApprovalRuleSubject) -> Option<ApprovalRuleDecision> {
    resolve_approval_rule(rules, subject).map(|found| found.decision)
}

/// ts: a managed worktree inherits its source workspace's Block and Ask rules, never its Allow rules
#[test]
fn a_managed_worktree_inherits_block_and_ask_never_allow() {
    let source = |target, decision| rule(target, decision, Some(SOURCE));
    let own = |target, decision| rule(target, decision, Some(WORKTREE));

    let block = [source(tool("run_command"), Block), own(tool("run_command"), Allow)];
    assert_eq!(decided(&block, &in_worktree("run_command")), Some(Block), "source Block beats worktree Allow");

    let ask = [source(tool("read_file"), Ask), own(tool("read_file"), Allow)];
    assert_eq!(decided(&ask, &in_worktree("read_file")), Some(Ask), "source Ask beats worktree Allow");

    // A more specific worktree Allow, and the source's own uninherited Allow, both leave the Ask.
    let click = ApprovalRuleSubject { host: Some("www.example.com".to_owned()), ..in_worktree("browser_click") };
    let click_ask = source(tool("browser_click"), Ask);
    assert_eq!(decided(&[click_ask.clone(), own(site("example.com"), Allow)], &click), Some(Ask));
    assert_eq!(decided(&[click_ask, source(site("example.com"), Allow)], &click), Some(Ask));

    let source_allow = source(tool("read_file"), Allow);
    let read = in_worktree("read_file");
    assert_eq!(decided(&[source_allow.clone(), own(tool("read_file"), Ask)], &read), Some(Ask));
    assert_eq!(decided(std::slice::from_ref(&source_allow), &read), None, "a source Allow never runs here");
    let mac_ask = rule(tool("read_file"), Ask, None);
    let rules = [mac_ask.clone(), source_allow.clone()];
    assert_eq!(resolve_approval_rule(&rules, &read).map(|found| found.rule.id.clone()), Some(mac_ask.id));
    assert_eq!(decided(&[own(tool("read_file"), Allow)], &read), Some(Allow), "its own permissive rule stays");
    assert_eq!(decided(&[source_allow], &in_workspace("read_file", SOURCE)), Some(Allow), "the source keeps its Allow");

    // A source Allow on a consequential connector call doesn't run it here either.
    let send = ApprovalRuleTarget::ConnectorTool { server_id: "gmail".to_owned(), tool: "send_email".to_owned() };
    let sending = ApprovalRuleSubject {
        tool: None,
        connector: Some(("gmail".to_owned(), "send_email".to_owned())),
        ..in_worktree("")
    };
    assert_eq!(decided(&[source(send, Allow)], &sending), None);
}

/// ts: resolvePageRuleWithSource inherits restrictive source rules and fails closed when a worktree root is unresolved
#[test]
fn the_page_rule_inherits_restrictions_and_fails_closed_without_a_root() {
    let rules = [rule(tool("run_command"), Block, Some(SOURCE)), rule(tool("read_file"), Allow, Some(SOURCE))];
    let page = |name: &str, source: WorktreeSource| {
        resolve_page_rule_with_source(&rules, in_workspace(name, WORKTREE), |id| {
            assert_eq!(id, WORKTREE);
            source
        })
    };
    assert_eq!(page("run_command", WorktreeSource::Resolved(SOURCE.to_owned())), Some(PageRule::Block));
    assert_eq!(page("read_file", WorktreeSource::Resolved(SOURCE.to_owned())), None, "Allow is not inherited");
    assert_eq!(page("run_command", WorktreeSource::Unresolved), Some(PageRule::Unreadable), "asks, never assumes");
    assert_eq!(page("run_command", WorktreeSource::NotWorktree), None);
}

fn workspace(id: &str, folder: impl AsRef<Path>) -> Value {
    json!({ "id": id, "name": id, "folderPath": folder.as_ref().to_string_lossy().as_ref(), "permission": "ask" })
}

fn worktree(id: &str, folder: &str, repository: &str, checkout: &str, source: Option<&str>) -> Value {
    let mut managed = json!({
        "repositoryPath": repository, "worktreePath": checkout, "branch": "feat/test", "createdFromHead": "aaaa",
    });
    if let (Some(source), Some(object)) = (source, managed.as_object_mut()) {
        object.insert("sourceWorkspaceId", Value::from(source));
    }
    let mut record = workspace(id, folder);
    record.as_object_mut().unwrap().insert("managedWorktree", managed);
    record
}

fn resolved(id: &str) -> WorktreeSource {
    WorktreeSource::Resolved(id.to_owned())
}

/// ts: resolveWorktreeSourceWorkspace validates persisted ids and falls back to canonical repository matching
#[test]
fn a_saved_source_is_validated_and_a_legacy_record_matches_its_repository() {
    let all = [
        workspace(SOURCE, "/repos/project"),
        worktree("linked", "/worktrees/a", "/repos/moved", "/worktrees/a", Some(SOURCE)),
        worktree("legacy", "/worktrees/legacy", "/repos/project/", "/worktrees/legacy", None),
    ];
    assert_eq!(resolve_worktree_source(SOURCE, &all), WorktreeSource::NotWorktree);
    assert_eq!(resolve_worktree_source("linked", &all), resolved(SOURCE));
    assert_eq!(resolve_worktree_source("legacy", &all), resolved(SOURCE));
}

/// ts: legacy path matching resolves a subdirectory-rooted workspace and never binds to the repository root workspace
#[test]
fn a_legacy_worktree_of_a_subfolder_finds_that_subfolders_workspace() {
    let root = workspace("ws-root", "/repos/project");
    let web = workspace("ws-web", "/repos/project/packages/web");
    let web_worktree = worktree("wt-web", "/worktrees/a/packages/web", "/repos/project/", "/worktrees/a", None);
    let root_worktree = worktree("wt-root", "/worktrees/a", "/repos/project", "/worktrees/a", None);
    let all = [root.clone(), web, web_worktree.clone(), root_worktree];
    assert_eq!(resolve_worktree_source("wt-web", &all), resolved("ws-web"));
    assert_eq!(resolve_worktree_source("wt-root", &all), resolved("ws-root"));
    assert_eq!(resolve_worktree_source("wt-web", &[root, web_worktree]), WorktreeSource::Unresolved);
}

/// ts: nested legacy worktrees, dangling ids, self ids and cycles resolve to the root or fail closed
#[test]
fn nested_dangling_self_and_cyclic_sources_reach_the_root_or_fail_closed() {
    let wt = |id: &str, repository: &str, source: Option<&str>| {
        let folder = format!("/worktrees/{id}");
        worktree(id, &folder, repository, &folder, source)
    };
    let all = [
        workspace("ws-root", "/repos/project"),
        wt("legacy-parent", "/repos/project", None),
        wt("nested-from-legacy", "/repos/project", Some("legacy-parent")),
        wt("nested-legacy", "/repos/project", None),
        wt("dangling-with-root", "/repos/project", Some("ws-gone")),
        wt("dangling", "/repos/other", Some("ws-gone")),
        wt("self", "/repos/other", Some("self")),
        wt("cycle-a", "/repos/cycle", Some("cycle-b")),
        wt("cycle-b", "/repos/cycle", Some("cycle-a")),
    ];
    for id in ["legacy-parent", "nested-from-legacy", "nested-legacy", "dangling-with-root"] {
        assert_eq!(resolve_worktree_source(id, &all), resolved("ws-root"), "{id}");
        assert_eq!(worktree_source_to_record(id, &all).as_deref(), Some("ws-root"), "{id}");
    }
    for id in ["dangling", "self", "cycle-a", "cycle-b"] {
        assert_eq!(resolve_worktree_source(id, &all), WorktreeSource::Unresolved, "{id}");
        assert_eq!(worktree_source_to_record(id, &all), None, "{id}");
    }
    assert_eq!(worktree_source_to_record("ws-root", &all).as_deref(), Some("ws-root"));
}

/// rust-only: a saved id naming a scratch or folderless workspace, or a worktree of another
/// repository, is not a root, and two workspaces on one folder are never guessed between.
#[test]
fn a_source_that_is_not_a_root_project_is_not_trusted() {
    let mut scratch = workspace("scratch", "/scratch");
    scratch.as_object_mut().unwrap().insert("scratch", Value::Bool(true));
    let mut folderless = json!({ "id": "none", "name": "none", "permission": "ask" });
    folderless.as_object_mut().unwrap().insert("noWorkspace", Value::Bool(true));
    let all = [
        scratch,
        folderless,
        workspace("other-root", "/repos/other"),
        worktree("other-wt", "/worktrees/o", "/repos/other", "/worktrees/o", Some("other-root")),
        worktree("from-scratch", "/worktrees/1", "/repos/project", "/worktrees/1", Some("scratch")),
        worktree("from-none", "/worktrees/2", "/repos/project", "/worktrees/2", Some("none")),
        worktree("from-other", "/worktrees/3", "/repos/project", "/worktrees/3", Some("other-wt")),
        workspace("twin-a", "/repos/twin"),
        workspace("twin-b", "/repos/twin/"),
        worktree("from-twin", "/worktrees/4", "/repos/twin", "/worktrees/4", None),
    ];
    for id in ["from-scratch", "from-none", "from-other", "from-twin"] {
        assert_eq!(resolve_worktree_source(id, &all), WorktreeSource::Unresolved, "{id}");
    }
}

/// ts: legacy path matching normalizes symlinks and path spelling for subdirectory workspaces
#[cfg(unix)]
#[test]
fn legacy_matching_follows_symlinks_and_spelling() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let alias = base.path().join("alias");
    let checkout = base.path().join("worktrees/a");
    std::fs::create_dir_all(repo.join("packages/web")).unwrap();
    std::fs::create_dir_all(checkout.join("packages/web")).unwrap();
    std::os::unix::fs::symlink(&repo, &alias).unwrap();
    let folder = checkout.join("packages/web");
    let all = [
        workspace("ws-root", &repo),
        workspace("ws-web", alias.join("packages/web")),
        worktree("wt", folder.to_str().unwrap(), &format!("{}/", alias.display()), checkout.to_str().unwrap(), None),
    ];
    assert_eq!(resolve_worktree_source("wt", &all), resolved("ws-web"));
}
